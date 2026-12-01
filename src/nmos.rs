//! NMOS specific knowledge: URL classification of IS-04 / IS-05 / IS-08
//! endpoints and an index of IS-04 resources (for label lookup and
//! cross-linking).

use std::collections::HashMap;

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Api {
    /// IS-04 Node API
    Node,
    /// IS-04 Query API (registry)
    Query,
    /// IS-04 Registration API (registry)
    Registration,
    /// IS-05 Connection API
    Connection,
    /// IS-08 Channel Mapping API
    ChannelMapping,
    Other,
}

impl Api {
    pub fn from_segment(s: &str) -> Api {
        match s {
            "node" => Api::Node,
            "query" => Api::Query,
            "registration" => Api::Registration,
            "connection" => Api::Connection,
            "channelmapping" => Api::ChannelMapping,
            _ => Api::Other,
        }
    }

    pub fn spec(self) -> &'static str {
        match self {
            Api::Node => "IS-04 Node API",
            Api::Query => "IS-04 Query API",
            Api::Registration => "IS-04 Registration API",
            Api::Connection => "IS-05 Connection API",
            Api::ChannelMapping => "IS-08 Channel Mapping API",
            Api::Other => "",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResKind {
    Node,
    Device,
    Source,
    Flow,
    Sender,
    Receiver,
    Subscription,
}

impl ResKind {
    pub fn from_collection(s: &str) -> Option<ResKind> {
        Some(match s {
            "self" | "nodes" => ResKind::Node,
            "devices" => ResKind::Device,
            "sources" => ResKind::Source,
            "flows" => ResKind::Flow,
            "senders" => ResKind::Sender,
            "receivers" => ResKind::Receiver,
            "subscriptions" => ResKind::Subscription,
            _ => return None,
        })
    }

    pub fn badge(self) -> &'static str {
        match self {
            ResKind::Node => "NODE",
            ResKind::Device => "DEV",
            ResKind::Source => "SRC",
            ResKind::Flow => "FLOW",
            ResKind::Sender => "TX",
            ResKind::Receiver => "RX",
            ResKind::Subscription => "SUB",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ResKind::Node => "Node",
            ResKind::Device => "Device",
            ResKind::Source => "Source",
            ResKind::Flow => "Flow",
            ResKind::Sender => "Sender",
            ResKind::Receiver => "Receiver",
            ResKind::Subscription => "Subscription",
        }
    }

    pub fn plural(self) -> &'static str {
        match self {
            ResKind::Node => "nodes",
            ResKind::Device => "devices",
            ResKind::Source => "sources",
            ResKind::Flow => "flows",
            ResKind::Sender => "senders",
            ResKind::Receiver => "receivers",
            ResKind::Subscription => "subscriptions",
        }
    }
}

/// An URL split into its NMOS components:
/// `<base>/x-nmos/<api>/<version>/<rest...>`
#[derive(Clone, Debug)]
pub struct ApiPath {
    /// Everything up to and including `x-nmos/`.
    pub base: String,
    pub api: Option<(Api, String)>,
    pub version: Option<String>,
    pub rest: Vec<String>,
}

impl ApiPath {
    pub fn parse(url: &str) -> Option<ApiPath> {
        let pos = url
            .find("/x-nmos/")
            .map(|p| p + "/x-nmos/".len())
            .or_else(|| url.strip_suffix("/x-nmos").map(|_| url.len()))?;
        let base = format!("{}/", url[..pos].trim_end_matches('/'));
        let tail = url.get(pos..).unwrap_or("");
        let tail = tail.split(['?', '#']).next().unwrap_or("");
        let mut segs = tail.split('/').filter(|s| !s.is_empty()).map(str::to_owned);
        let api = segs.next().map(|s| (Api::from_segment(&s), s));
        let version = segs.next();
        Some(ApiPath {
            base,
            api,
            version,
            rest: segs.collect(),
        })
    }

    /// URL of `<base>/<api>/<version>/`
    pub fn version_url(&self) -> Option<String> {
        let (_, api) = self.api.as_ref()?;
        let v = self.version.as_ref()?;
        Some(format!("{}{}/{}/", self.base, api, v))
    }
}

/// What a tree node represents, derived from its URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Generic,
    /// `/x-nmos/` – list of APIs
    ApiList,
    /// `/x-nmos/<api>/` – list of versions
    Api(Api),
    /// `/x-nmos/<api>/<version>/`
    Version(Api),
    /// IS-04 resource collection (`senders/`, ...)
    Is04Collection(ResKind),
    /// IS-04 single resource
    Is04Resource(ResKind, String),
    /// IS-05 `single/senders/` or `single/receivers/`
    Is05Collection(bool),
    /// IS-05 `single/senders/{id}/` (bool: is sender)
    Is05Endpoint(bool, String),
    /// IS-05 `single/senders/{id}/<part>/`
    Is05Part(bool, String, String),
    /// IS-08 `inputs/{id}/` or `outputs/{id}/` (bool: is input)
    Is08Io(bool, String),
}

impl Role {
    pub fn classify(url: &str) -> Role {
        let Some(p) = ApiPath::parse(url) else {
            return Role::Generic;
        };
        let Some((api, _)) = p.api else {
            return Role::ApiList;
        };
        if p.version.is_none() {
            return Role::Api(api);
        }
        let r: Vec<&str> = p.rest.iter().map(String::as_str).collect();
        if r.is_empty() {
            return Role::Version(api);
        }
        match api {
            Api::Node | Api::Query => match r.as_slice() {
                ["self"] => Role::Is04Resource(ResKind::Node, String::new()),
                [c] => ResKind::from_collection(c)
                    .map(Role::Is04Collection)
                    .unwrap_or(Role::Generic),
                [c, id] => ResKind::from_collection(c)
                    .map(|k| Role::Is04Resource(k, (*id).to_owned()))
                    .unwrap_or(Role::Generic),
                _ => Role::Generic,
            },
            Api::Connection => match r.as_slice() {
                ["single", t] if *t == "senders" || *t == "receivers" => {
                    Role::Is05Collection(*t == "senders")
                }
                ["single", t, id] if *t == "senders" || *t == "receivers" => {
                    Role::Is05Endpoint(*t == "senders", (*id).to_owned())
                }
                ["single", t, id, part] if *t == "senders" || *t == "receivers" => {
                    Role::Is05Part(*t == "senders", (*id).to_owned(), (*part).to_owned())
                }
                _ => Role::Generic,
            },
            Api::ChannelMapping => match r.as_slice() {
                [t, id] if *t == "inputs" || *t == "outputs" => {
                    Role::Is08Io(*t == "inputs", (*id).to_owned())
                }
                _ => Role::Generic,
            },
            _ => Role::Generic,
        }
    }

    /// Resource id this node refers to, if any.
    pub fn resource_id(&self) -> Option<&str> {
        match self {
            Role::Is04Resource(_, id)
            | Role::Is05Endpoint(_, id)
            | Role::Is05Part(_, id, _)
            | Role::Is08Io(_, id) => Some(id.as_str()).filter(|s| !s.is_empty()),
            _ => None,
        }
    }
}

/// Join a listing entry (`"senders/"`, or an absolute URL) to its parent.
pub fn join(parent: &str, child: &str) -> String {
    if child.starts_with("http://") || child.starts_with("https://") {
        return child.to_owned();
    }
    let mut s = parent.to_owned();
    if !s.ends_with('/') {
        s.push('/');
    }
    s.push_str(child.trim_start_matches('/'));
    s
}

/// Turn user input into a root URL.
///
/// * `host:port` → `http://host:port/x-nmos/`
/// * `http://host:port/` → `http://host:port/x-nmos/`
/// * anything containing `/x-nmos` is kept (with a trailing slash)
pub fn normalize_root(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("empty URL".into());
    }
    let with_scheme = if input.contains("://") {
        input.to_owned()
    } else {
        format!("http://{input}")
    };
    let parsed = url::Url::parse(&with_scheme).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("unsupported scheme '{}'", parsed.scheme()));
    }
    if parsed.host_str().is_none() {
        return Err("URL has no host".into());
    }
    let mut s = parsed.to_string();
    if !s.contains("/x-nmos") {
        s = format!("{}/x-nmos/", s.trim_end_matches('/'));
    }
    if !s.ends_with('/') {
        s.push('/');
    }
    Ok(s)
}

/// Natural, case-insensitive ordering: digit runs compare numerically, so
/// `in2` < `in10` and `Mic 9` < `Mic 10`.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut run = String::new();
                    while let Some(c) = it.next_if(char::is_ascii_digit) {
                        run.push(c);
                    }
                    run
                };
                let (rx, ry) = (take(&mut x), take(&mut y));
                let (tx, ty) = (rx.trim_start_matches('0'), ry.trim_start_matches('0'));
                let ord = tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(c), Some(d)) => {
                let ord = c.to_lowercase().cmp(d.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Short display version of a UUID.
pub fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

pub fn looks_like_uuid(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

pub fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

pub fn label_of(v: &Value) -> Option<&str> {
    str_field(v, "label").filter(|s| !s.is_empty())
}

/// Last path component of a URN like `urn:x-nmos:format:video` → `video`.
pub fn urn_tail(s: &str) -> &str {
    s.rsplit([':', '/']).next().unwrap_or(s)
}

#[derive(Clone, Debug)]
pub struct IndexEntry {
    pub kind: ResKind,
    pub data: std::sync::Arc<Value>,
    /// Tree node showing this resource.
    pub node: usize,
}

impl IndexEntry {
    pub fn label(&self) -> &str {
        label_of(&self.data).unwrap_or("")
    }
}

/// All IS-04 resources seen so far, keyed by id.
#[derive(Default)]
pub struct ResourceIndex {
    pub entries: HashMap<String, IndexEntry>,
    /// Bumped whenever labels may have changed.
    pub generation: u64,
}

impl ResourceIndex {
    pub fn insert(&mut self, kind: ResKind, data: std::sync::Arc<Value>, node: usize) {
        if let Some(id) = str_field(&data, "id") {
            let unchanged = self
                .entries
                .get(id)
                .is_some_and(|e| e.node == node && std::sync::Arc::ptr_eq(&e.data, &data));
            if unchanged {
                return;
            }
            self.entries
                .insert(id.to_owned(), IndexEntry { kind, data, node });
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn get(&self, id: &str) -> Option<&IndexEntry> {
        self.entries.get(id)
    }

    pub fn label(&self, id: &str) -> Option<&str> {
        self.get(id)
            .map(IndexEntry::label)
            .filter(|s| !s.is_empty())
    }

    /// "label (1234abcd)" or just the short id.
    pub fn describe(&self, id: &str) -> String {
        match self.get(id) {
            Some(e) if !e.label().is_empty() => {
                format!("{} {} ({})", e.kind.badge(), e.label(), short_id(id))
            }
            Some(e) => format!("{} {}", e.kind.badge(), id),
            None => id.to_owned(),
        }
    }

    pub fn of_kind(&self, kind: ResKind) -> impl Iterator<Item = (&String, &IndexEntry)> {
        self.entries.iter().filter(move |(_, e)| e.kind == kind)
    }

    pub fn remove_nodes(&mut self, removed: impl Fn(usize) -> bool) {
        let before = self.entries.len();
        self.entries.retain(|_, e| !removed(e.node));
        if self.entries.len() != before {
            self.generation = self.generation.wrapping_add(1);
        }
    }
}

/// Control endpoints advertised by IS-04 devices (`devices[].controls[]`).
pub fn device_controls(device: &Value) -> Vec<(String, String)> {
    device
        .get("controls")
        .and_then(Value::as_array)
        .map(|controls| {
            controls
                .iter()
                .filter_map(|c| {
                    Some((
                        str_field(c, "type")?.to_owned(),
                        str_field(c, "href")?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Human readable description of a constraint object from IS-05 `constraints/`.
pub fn describe_constraint(c: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(e) = c.get("enum").and_then(Value::as_array) {
        let vals: Vec<String> = e.iter().map(compact).collect();
        parts.push(format!("one of [{}]", vals.join(", ")));
    }
    if let Some(m) = c.get("minimum") {
        parts.push(format!("min {}", compact(m)));
    }
    if let Some(m) = c.get("maximum") {
        parts.push(format!("max {}", compact(m)));
    }
    if let Some(p) = c.get("pattern") {
        parts.push(format!("pattern {}", compact(p)));
    }
    if parts.is_empty() {
        "any".to_owned()
    } else {
        parts.join(", ")
    }
}

/// Compact single-line rendering of a JSON value (strings without quotes).
pub fn compact(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_urls() {
        let b = "http://h:1/x-nmos/";
        assert_eq!(Role::classify(b), Role::ApiList);
        assert_eq!(Role::classify(&format!("{b}node/")), Role::Api(Api::Node));
        assert_eq!(
            Role::classify(&format!("{b}node/v1.3/")),
            Role::Version(Api::Node)
        );
        assert_eq!(
            Role::classify(&format!("{b}node/v1.3/senders/")),
            Role::Is04Collection(ResKind::Sender)
        );
        assert_eq!(
            Role::classify(&format!("{b}query/v1.3/flows/abc")),
            Role::Is04Resource(ResKind::Flow, "abc".into())
        );
        assert_eq!(
            Role::classify(&format!("{b}connection/v1.1/single/receivers/abc/")),
            Role::Is05Endpoint(false, "abc".into())
        );
        assert_eq!(
            Role::classify(&format!("{b}connection/v1.1/single/senders/abc/staged/")),
            Role::Is05Part(true, "abc".into(), "staged".into())
        );
        assert_eq!(
            Role::classify(&format!("{b}channelmapping/v1.0/outputs/o1/")),
            Role::Is08Io(false, "o1".into())
        );
        assert_eq!(Role::classify("http://h/foo"), Role::Generic);
    }

    #[test]
    fn normalize() {
        assert_eq!(
            normalize_root("10.0.0.1:80").unwrap(),
            "http://10.0.0.1/x-nmos/"
        );
        assert_eq!(
            normalize_root("http://h:8080").unwrap(),
            "http://h:8080/x-nmos/"
        );
        assert_eq!(
            normalize_root("http://h:8080/x-nmos/node/v1.3").unwrap(),
            "http://h:8080/x-nmos/node/v1.3/"
        );
        assert!(normalize_root("ftp://h").is_err());
    }

    #[test]
    fn api_path() {
        let p = ApiPath::parse("http://h:1/x-nmos/connection/v1.1/single/").unwrap();
        assert_eq!(p.base, "http://h:1/x-nmos/");
        assert_eq!(p.api.as_ref().unwrap().0, Api::Connection);
        assert_eq!(
            p.version_url().as_deref(),
            Some("http://h:1/x-nmos/connection/v1.1/")
        );
        assert_eq!(join("http://h/x/", "a/"), "http://h/x/a/");
        assert_eq!(join("http://h/x", "/a/"), "http://h/x/a/");
    }

    #[test]
    fn natural_order() {
        use std::cmp::Ordering::*;
        assert_eq!(natural_cmp("in2", "in10"), Less);
        assert_eq!(natural_cmp("Mic 10", "mic 9"), Greater);
        assert_eq!(natural_cmp("a", "B"), Less);
        assert_eq!(natural_cmp("ch007", "ch7"), Less); // tie broken by raw string
        assert_eq!(natural_cmp("v1.10", "v1.3"), Greater);
        let mut v = vec!["out10", "Out2", "out1", "aux"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["aux", "out1", "Out2", "out10"]);
    }

    #[test]
    fn uuid() {
        assert!(looks_like_uuid("3b8be755-08ff-452b-b217-c9151eb21193"));
        assert!(!looks_like_uuid("3b8be755"));
    }
}
