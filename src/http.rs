//! Non-blocking HTTP client for the UI.
//!
//! Requests are executed by a small pool of worker threads sharing a
//! `ureq::Agent`; results are delivered back through a channel and the UI is
//! woken up with `request_repaint`. Non-2xx responses are *not* treated as
//! errors, because seeing the body of a 400/404/500 is exactly what a
//! debugging tool is for.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub const ALL: [Method; 5] = [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }

    pub fn has_body(self) -> bool {
        matches!(self, Method::Post | Method::Put | Method::Patch)
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub body: Option<String>,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: Method::Get,
            url: url.into(),
            body: None,
        }
    }

    pub fn with_json(method: Method, url: impl Into<String>, body: &Value) -> Self {
        Self {
            method,
            url: url.into(),
            body: Some(serde_json::to_string_pretty(body).unwrap_or_default()),
        }
    }
}

/// A completed exchange (successful or not).
#[derive(Clone, Debug)]
pub struct Exchange {
    pub request: Request,
    pub started: SystemTime,
    pub elapsed: Duration,
    pub result: Result<Reply, String>,
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub json: Option<Value>,
}

impl Reply {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn content_type(&self) -> &str {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }
}

impl Exchange {
    pub fn status_text(&self) -> String {
        match &self.result {
            Ok(r) => r.status.to_string(),
            Err(_) => "ERR".to_owned(),
        }
    }

    pub fn json(&self) -> Option<&Value> {
        self.result.as_ref().ok().and_then(|r| r.json.as_ref())
    }

    pub fn ok_body(&self) -> Option<&str> {
        self.result
            .as_ref()
            .ok()
            .filter(|r| r.is_success())
            .map(|r| r.body.as_str())
    }

    /// Short human readable error summary, if this exchange failed.
    pub fn error_summary(&self) -> Option<String> {
        match &self.result {
            Err(e) => Some(e.clone()),
            Ok(r) if !r.is_success() => {
                let detail = r
                    .json
                    .as_ref()
                    .and_then(|j| j.get("error").or_else(|| j.get("debug")))
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| r.body.chars().take(200).collect());
                Some(format!("HTTP {}: {}", r.status, detail))
            }
            Ok(_) => None,
        }
    }
}

pub struct HttpClient {
    agent: ureq::Agent,
    jobs: Sender<Job>,
    rx: Receiver<(u64, Exchange)>,
    next_id: u64,
    in_flight: usize,
}

struct Job {
    id: u64,
    request: Request,
    agent: ureq::Agent,
}

/// Maximum number of concurrent requests. Embedded NMOS devices often have
/// tiny listen backlogs, so a tree walk must not open dozens of sockets.
const WORKERS: usize = 6;

impl HttpClient {
    pub fn new(ctx: eframe::egui::Context, timeout: Duration) -> Self {
        let (tx, rx) = channel();
        let (jobs, job_rx) = channel::<Job>();
        let job_rx = Arc::new(Mutex::new(job_rx));
        for n in 0..WORKERS {
            let job_rx = Arc::clone(&job_rx);
            let tx = tx.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name(format!("http-{n}"))
                .spawn(move || worker(&job_rx, &tx, &ctx))
                .expect("failed to spawn HTTP worker thread");
        }
        Self {
            agent: Self::make_agent(timeout),
            jobs,
            rx,
            next_id: 1,
            in_flight: 0,
        }
    }

    fn make_agent(timeout: Duration) -> ureq::Agent {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .max_redirects(5)
            .user_agent(concat!("nmos-viewer/", env!("CARGO_PKG_VERSION")))
            .build();
        ureq::Agent::new_with_config(config)
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.agent = Self::make_agent(timeout);
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Queue a request; returns a ticket identifying the response later.
    pub fn send(&mut self, request: Request) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.in_flight += 1;
        let job = Job {
            id,
            request,
            agent: self.agent.clone(),
        };
        // Workers live as long as `self.jobs`, so this cannot fail.
        let _ = self.jobs.send(job);
        id
    }

    /// Collect all responses that arrived since the last call.
    pub fn poll(&mut self) -> Vec<(u64, Exchange)> {
        let out: Vec<_> = self.rx.try_iter().collect();
        self.in_flight = self.in_flight.saturating_sub(out.len());
        out
    }
}

fn worker(jobs: &Mutex<Receiver<Job>>, tx: &Sender<(u64, Exchange)>, ctx: &eframe::egui::Context) {
    loop {
        // Hold the lock only while waiting for the next job.
        let job = match jobs.lock() {
            Ok(rx) => rx.recv(),
            Err(_) => return,
        };
        let Ok(Job { id, request, agent }) = job else {
            return; // sender dropped: app is shutting down
        };
        let started = SystemTime::now();
        let t0 = Instant::now();
        let result = perform(&agent, &request);
        let exchange = Exchange {
            request,
            started,
            elapsed: t0.elapsed(),
            result,
        };
        if tx.send((id, exchange)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

fn perform(agent: &ureq::Agent, req: &Request) -> Result<Reply, String> {
    let body = req.body.clone().unwrap_or_default();
    let response = match req.method {
        Method::Get => agent
            .get(&req.url)
            .header("Accept", "application/json, */*")
            .call(),
        Method::Delete => agent.delete(&req.url).call(),
        Method::Post => agent
            .post(&req.url)
            .header("Content-Type", "application/json")
            .send(body.as_str()),
        Method::Put => agent
            .put(&req.url)
            .header("Content-Type", "application/json")
            .send(body.as_str()),
        Method::Patch => agent
            .patch(&req.url)
            .header("Content-Type", "application/json")
            .send(body.as_str()),
    };
    let mut response = response.map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_owned(),
                v.to_str().unwrap_or("<binary>").to_owned(),
            )
        })
        .collect();
    let body = response
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("reading body: {e}"))?;
    let json = serde_json::from_str::<Value>(&body).ok();
    Ok(Reply {
        status,
        headers,
        body,
        json,
    })
}
