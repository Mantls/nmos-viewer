//! Non-blocking HTTP client for the UI, built on tokio + reqwest.
//!
//! Every request is a tokio task on a small multi-threaded runtime. A
//! semaphore bounds how many requests hit the network at once (embedded NMOS
//! devices often have tiny listen backlogs), so walking a device with tens of
//! thousands of resources queues work instead of flooding the device.
//! Results come back through a channel and the UI is woken with
//! `request_repaint`. Non-2xx responses are *not* treated as errors, because
//! seeing the body of a 400/404/500 is exactly what a debugging tool is for.
//!
//! Large bodies are decoded / parsed on tokio's blocking pool, and replies
//! are reference counted, so a 30 MB IS-04 collection is never copied when
//! it is shared between the tree, the request log and the detail views.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;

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

    fn to_reqwest(self) -> reqwest::Method {
        match self {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Patch => reqwest::Method::PATCH,
            Method::Delete => reqwest::Method::DELETE,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub body: Option<String>,
    /// Follow IS-04 Query API paging and merge all pages into one array.
    pub paged: bool,
}

impl Request {
    pub fn new(method: Method, url: impl Into<String>, body: Option<String>) -> Self {
        Self {
            method,
            url: url.into(),
            body,
            paged: false,
        }
    }

    pub fn get(url: impl Into<String>) -> Self {
        Self::new(Method::Get, url, None)
    }

    pub fn with_json(method: Method, url: impl Into<String>, body: &Value) -> Self {
        Self::new(
            method,
            url,
            Some(serde_json::to_string_pretty(body).unwrap_or_default()),
        )
    }

    pub fn paged(mut self, paged: bool) -> Self {
        self.paged = paged;
        self
    }
}

/// A completed exchange (successful or not). Cheap to clone.
#[derive(Clone, Debug)]
pub struct Exchange {
    pub request: Request,
    pub started: SystemTime,
    pub elapsed: Duration,
    pub result: Result<Arc<Reply>, String>,
}

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub json: Option<Arc<Value>>,
    /// Number of Query API pages merged into this reply (1 if not paged).
    pub pages: u32,
    pretty: OnceLock<String>,
}

impl Reply {
    fn new(status: u16, headers: Vec<(String, String)>, body: String, json: Option<Value>) -> Self {
        Self {
            status,
            headers,
            body,
            json: json.map(Arc::new),
            pages: 1,
            pretty: OnceLock::new(),
        }
    }

    #[cfg(test)]
    pub fn test(status: u16, json: Value) -> Self {
        Self::new(status, Vec::new(), json.to_string(), Some(json))
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn content_type(&self) -> &str {
        self.header("content-type").unwrap_or("")
    }

    /// Pretty-printed JSON (or the raw body), computed once and cached.
    pub fn pretty(&self) -> &str {
        self.pretty.get_or_init(|| match &self.json {
            Some(j) => serde_json::to_string_pretty(&**j).unwrap_or_default(),
            None => String::new(),
        });
        match self.pretty.get() {
            Some(p) if !p.is_empty() => p,
            _ => &self.body,
        }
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
        self.result.as_ref().ok().and_then(|r| r.json.as_deref())
    }

    pub fn json_arc(&self) -> Option<Arc<Value>> {
        self.result.as_ref().ok().and_then(|r| r.json.clone())
    }

    pub fn ok_body(&self) -> Option<&str> {
        self.result
            .as_ref()
            .ok()
            .filter(|r| r.is_success())
            .map(|r| r.body.as_str())
    }

    /// Transport error or non-2xx status (no allocation).
    pub fn is_error(&self) -> bool {
        self.result.as_ref().is_ok_and(|r| !r.is_success()) || self.result.is_err()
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

/// Settings that apply to requests started after they change.
#[derive(Clone)]
struct Shared {
    client: reqwest::Client,
    limit: Arc<Semaphore>,
    timeout: Duration,
}

pub struct HttpClient {
    rt: tokio::runtime::Runtime,
    shared: Shared,
    max_concurrent: usize,
    ctx: eframe::egui::Context,
    tx: Sender<(u64, Exchange)>,
    rx: Receiver<(u64, Exchange)>,
    tasks: HashMap<u64, AbortHandle>,
    next_id: u64,
}

/// Bodies larger than this are rejected (protects against runaway servers).
const MAX_BODY: usize = 512 * 1024 * 1024;
/// Bodies larger than this are decoded / parsed on the blocking pool.
const BLOCKING_PARSE: usize = 256 * 1024;
/// Page size requested from IS-04 Query APIs (servers clamp it to their maximum).
const PAGE_LIMIT: &str = "1000";
/// Safety stop for paging loops.
const MAX_PAGES: u32 = 100_000;

impl HttpClient {
    pub fn new(
        ctx: eframe::egui::Context,
        timeout: Duration,
        max_concurrent: usize,
    ) -> Result<Self, String> {
        // reqwest is built without a bundled crypto provider; use ring (pure
        // Rust + asm, cross compiles cleanly to Windows). Ignore "already set".
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("nmos-http")
            .enable_all()
            .build()
            .map_err(|e| format!("cannot start async runtime: {e}"))?;
        let (tx, rx) = channel();
        let max_concurrent = max_concurrent.max(1);
        Ok(Self {
            rt,
            shared: Shared {
                client: make_client(false)?,
                limit: Arc::new(Semaphore::new(max_concurrent)),
                timeout,
            },
            max_concurrent,
            ctx,
            tx,
            rx,
            tasks: HashMap::new(),
            next_id: 1,
        })
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.shared.timeout = timeout;
    }

    /// Change the concurrency limit (applies to requests queued from now on).
    pub fn set_max_concurrent(&mut self, n: usize) {
        let n = n.max(1);
        if n != self.max_concurrent {
            self.max_concurrent = n;
            self.shared.limit = Arc::new(Semaphore::new(n));
        }
    }

    pub fn set_accept_invalid_certs(&mut self, accept: bool) -> Result<(), String> {
        self.shared.client = make_client(accept)?;
        Ok(())
    }

    /// Requests not yet answered (running + queued).
    pub fn in_flight(&self) -> usize {
        self.tasks.len()
    }

    /// Requests currently on the wire.
    pub fn running(&self) -> usize {
        self.max_concurrent
            .saturating_sub(self.shared.limit.available_permits())
            .min(self.tasks.len())
    }

    /// Queue a request; returns a ticket identifying the response later.
    pub fn send(&mut self, request: Request) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let shared = self.shared.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let handle = self.rt.spawn(async move {
            // The semaphore is never closed, so this only fails on shutdown.
            let Ok(_permit) = shared.limit.clone().acquire_owned().await else {
                return;
            };
            let started = SystemTime::now();
            let t0 = Instant::now();
            let result = if request.paged && request.method == Method::Get {
                fetch_paged(&shared, &request.url).await
            } else {
                fetch(
                    &shared,
                    request.method,
                    &request.url,
                    request.body.as_deref(),
                )
                .await
            };
            let exchange = Exchange {
                request,
                started,
                elapsed: t0.elapsed(),
                result: result.map(Arc::new),
            };
            if tx.send((id, exchange)).is_ok() {
                ctx.request_repaint();
            }
        });
        self.tasks.insert(id, handle.abort_handle());
        id
    }

    /// Collect all responses that arrived since the last call.
    pub fn poll(&mut self) -> Vec<(u64, Exchange)> {
        let out: Vec<_> = self.rx.try_iter().collect();
        for (id, _) in &out {
            self.tasks.remove(id);
        }
        out
    }

    /// Abort every outstanding request; returns their tickets.
    pub fn cancel_all(&mut self) -> Vec<u64> {
        let ids: Vec<u64> = self.tasks.keys().copied().collect();
        for (_, h) in self.tasks.drain() {
            h.abort();
        }
        // Drop responses that raced with the abort.
        while self.rx.try_recv().is_ok() {}
        ids
    }
}

fn make_client(accept_invalid_certs: bool) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("nmos-viewer/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::limited(5))
        // NMOS devices live on the local media network: never use a proxy.
        .no_proxy()
        .tcp_nodelay(true)
        .pool_idle_timeout(Duration::from_secs(30))
        .tls_danger_accept_invalid_certs(accept_invalid_certs)
        .build()
        .map_err(|e| error_chain(&e))
}

/// Full error text including the source chain (reqwest's top-level message
/// alone, "error sending request", is not very helpful when debugging).
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(c) = src {
        let t = c.to_string();
        if !s.contains(&t) {
            s.push_str(": ");
            s.push_str(&t);
        }
        src = c.source();
    }
    s
}

async fn fetch(
    shared: &Shared,
    method: Method,
    url: &str,
    body: Option<&str>,
) -> Result<Reply, String> {
    let mut rb = shared
        .client
        .request(method.to_reqwest(), url)
        .timeout(shared.timeout)
        .header(reqwest::header::ACCEPT, "application/json, */*");
    if method.has_body() {
        rb = rb
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.unwrap_or_default().to_owned());
    }
    let mut response = rb.send().await.map_err(|e| error_chain(&e))?;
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
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("reading body: {}", error_chain(&e)))?
    {
        if bytes.len() + chunk.len() > MAX_BODY {
            return Err(format!("body larger than {} MiB", MAX_BODY >> 20));
        }
        bytes.extend_from_slice(&chunk);
    }
    let (body, json) = if bytes.len() > BLOCKING_PARSE {
        tokio::task::spawn_blocking(move || decode(bytes))
            .await
            .map_err(|e| format!("decoding body: {e}"))?
    } else {
        decode(bytes)
    };
    Ok(Reply::new(status, headers, body, json))
}

fn decode(bytes: Vec<u8>) -> (String, Option<Value>) {
    let json = serde_json::from_slice::<Value>(&bytes).ok();
    let body = String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    (body, json)
}

/// GET an IS-04 Query API collection, following `paging` until every
/// resource has been fetched. Servers without paging simply ignore the
/// query parameters and answer with the full list in one go.
async fn fetch_paged(shared: &Shared, url: &str) -> Result<Reply, String> {
    let mut page_url = with_paging(url, "0:0");
    let mut items: Vec<Value> = Vec::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    let mut first: Option<Reply> = None;
    let mut pages = 0u32;
    loop {
        let mut reply = fetch(shared, Method::Get, &page_url, None).await?;
        if !reply.is_success() {
            if pages == 0 {
                // The server may reject paging parameters: retry plainly.
                return fetch(shared, Method::Get, url, None).await;
            }
            return Err(format!(
                "page {} ({page_url}) failed with HTTP {}",
                pages + 1,
                reply.status
            ));
        }
        let page = match reply.json.take().map(Arc::unwrap_or_clone) {
            Some(Value::Array(page)) => page,
            other => {
                if pages == 0 {
                    reply.json = other.map(Arc::new);
                    return Ok(reply);
                }
                return Err(format!("page {} is not a JSON array", pages + 1));
            }
        };
        pages += 1;
        let n = page.len();
        for item in page {
            // Resources updated while paging may show up twice: keep the latest.
            match item.get("id").and_then(Value::as_str).map(str::to_owned) {
                Some(id) => match position.get(&id) {
                    Some(&p) => items[p] = item,
                    None => {
                        position.insert(id, items.len());
                        items.push(item);
                    }
                },
                None => items.push(item),
            }
        }
        let limit: Option<usize> = reply
            .header("x-paging-limit")
            .and_then(|l| l.trim().parse().ok());
        let next = next_page(&reply, &page_url);
        if first.is_none() {
            first = Some(reply);
        }
        let Some(limit) = limit else { break }; // no paging support
        if n == 0 || n < limit || pages >= MAX_PAGES {
            break;
        }
        match next {
            Some(next) if next != page_url => page_url = next,
            _ => break,
        }
    }
    let first = first.ok_or("no response")?;
    let merged = Value::Array(items);
    let (merged, body) = tokio::task::spawn_blocking(move || {
        let body = serde_json::to_string(&merged).unwrap_or_default();
        (merged, body)
    })
    .await
    .map_err(|e| format!("merging pages: {e}"))?;
    let mut reply = Reply::new(first.status, first.headers, body, Some(merged));
    reply.pages = pages;
    Ok(reply)
}

/// `url` with `paging.since` / `paging.limit` set (other parameters kept).
fn with_paging(url: &str, since: &str) -> String {
    let Ok(mut u) = url::Url::parse(url) else {
        return url.to_owned();
    };
    let kept: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| !k.starts_with("paging."))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut q = u.query_pairs_mut();
        q.clear();
        for (k, v) in &kept {
            q.append_pair(k, v);
        }
        q.append_pair("paging.since", since);
        q.append_pair("paging.limit", PAGE_LIMIT);
    }
    u.to_string()
}

/// The next page: the `Link: <…>; rel="next"` header, or `since` = the
/// `X-Paging-Until` of the current page.
fn next_page(reply: &Reply, current: &str) -> Option<String> {
    if let Some(link) = reply.header("link") {
        for part in link.split(',') {
            let mut segs = part.split(';');
            let target = segs.next()?.trim();
            let is_next = segs.any(|p| {
                let p = p.trim().replace(' ', "");
                p == "rel=\"next\"" || p == "rel=next"
            });
            if is_next {
                let target = target.trim_start_matches('<').trim_end_matches('>');
                return url::Url::parse(current)
                    .and_then(|base| base.join(target))
                    .map(|u| u.to_string())
                    .ok();
            }
        }
    }
    reply
        .header("x-paging-until")
        .map(|until| with_paging(current, until.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(headers: &[(&str, &str)]) -> Reply {
        Reply::new(
            200,
            headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            String::new(),
            None,
        )
    }

    #[test]
    fn paging_urls() {
        let u = with_paging("http://h:1/x-nmos/query/v1.3/senders?label=a", "0:0");
        assert_eq!(
            u,
            "http://h:1/x-nmos/query/v1.3/senders?label=a&paging.since=0%3A0&paging.limit=1000"
        );
        let r = reply(&[(
            "Link",
            "<http://h:1/q?paging.since=5:0&paging.limit=10>; rel=\"next\", <http://h:1/q?paging.until=1:0>; rel=\"prev\"",
        )]);
        assert_eq!(
            next_page(&r, &u).as_deref(),
            Some("http://h:1/q?paging.since=5:0&paging.limit=10")
        );
        let r = reply(&[("X-Paging-Until", "7:5")]);
        assert!(next_page(&r, &u).unwrap().contains("paging.since=7%3A5"));
        assert_eq!(next_page(&reply(&[]), &u), None);
    }

    /// Run with `MOCK_SCALE=20000 python3 tools/mock_nmos.py` in the background:
    /// `cargo test --release -- --ignored mock`
    #[test]
    #[ignore = "needs tools/mock_nmos.py running"]
    fn mock_paging_and_queue() {
        let scale: usize = std::env::var("MOCK_SCALE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(20000);
        let mut c = HttpClient::new(Default::default(), Duration::from_secs(30), 8).unwrap();
        let wait = |c: &mut HttpClient, n: usize| {
            let mut got = Vec::new();
            let t0 = Instant::now();
            while got.len() < n {
                got.extend(c.poll());
                assert!(t0.elapsed() < Duration::from_secs(300), "timeout");
                std::thread::sleep(Duration::from_millis(5));
            }
            got
        };
        // Query API: 100 resources per page -> scale/100 pages merged.
        let t0 = Instant::now();
        c.send(Request::get("http://127.0.0.1:12347/x-nmos/query/v1.3/receivers/").paged(true));
        let (_, ex) = wait(&mut c, 1).pop().unwrap();
        let r = ex.result.unwrap();
        let n = r.json.as_ref().unwrap().as_array().unwrap().len();
        println!(
            "query: {n} receivers in {} pages, {:?}",
            r.pages,
            t0.elapsed()
        );
        assert_eq!(n, scale + 1);
        // Node API: one big response.
        let t0 = Instant::now();
        c.send(Request::get(
            "http://127.0.0.1:12345/x-nmos/node/v1.3/senders/",
        ));
        let (_, ex) = wait(&mut c, 1).pop().unwrap();
        let r = ex.result.unwrap();
        println!("node: {} bytes in {:?}", r.body.len(), t0.elapsed());
        // Many small requests through the bounded queue.
        let t0 = Instant::now();
        for k in 0..2000 {
            c.send(Request::get(format!(
                "http://127.0.0.1:12346/x-nmos/connection/v1.1/single/receivers/7ec00000-0000-4000-8000-{k:012}/staged/"
            )));
        }
        assert!(c.running() <= 8);
        let got = wait(&mut c, 2000);
        assert!(got.iter().all(|(_, ex)| !ex.is_error()));
        println!("2000 IS-05 GETs in {:?}", t0.elapsed());
        // Cancelling drops everything queued.
        for _ in 0..500 {
            c.send(Request::get(
                "http://127.0.0.1:12346/x-nmos/connection/v1.1/single/receivers/",
            ));
        }
        assert_eq!(c.cancel_all().len(), 500);
        assert_eq!(c.in_flight(), 0);
    }
}
