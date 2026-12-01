//! Application state, request bookkeeping and the top-level layout.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::{Exchange, HttpClient, Method, Request};
use crate::nmos::{Api, ApiPath, ResKind, ResourceIndex, Role, device_controls, normalize_root};
use crate::tree::{LoadState, Tree};

const MAX_LOG: usize = 2000;

/// Default depth of the automatic tree walk after connecting:
/// x-nmos → api → version → collection → endpoint → endpoint listing.
const CONNECT_WALK: u8 = 5;

/// Key of the cached tree rows: recomputed only when one of these changes.
#[derive(Clone, PartialEq, Eq)]
pub struct RowsKey {
    pub tree_gen: u64,
    pub index_gen: u64,
    pub sort: bool,
    pub filter: String,
}

/// Derived data that is expensive with tens of thousands of resources and
/// therefore only rebuilt when the tree or the index changed.
#[derive(Default)]
pub struct Caches {
    pub rows: Cached<RowsKey, Vec<(usize, usize)>>,
    /// (node, tree gen, index gen, sort) → ordered children
    pub children: Cached<(usize, u64, u64, bool), Vec<usize>>,
    /// (tree gen, index gen) → connectable senders
    pub senders: Cached<(u64, u64), Vec<crate::ui_is05::SenderCandidate>>,
    /// (node, tree gen, index gen, sort, filter) → table rows after filtering
    pub table: Cached<(usize, u64, u64, bool, String), Vec<usize>>,
}

/// A value together with the key it was computed for.
pub type Cached<K, V> = Option<(K, Arc<V>)>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub roots: Vec<String>,
    pub timeout_s: f32,
    pub auto_refresh: bool,
    pub refresh_s: f32,
    pub auto_discover: bool,
    pub walk_depth: u8,
    /// Listings with more entries than this are not walked automatically.
    pub walk_max_children: usize,
    /// Maximum number of simultaneous HTTP requests.
    pub max_concurrent: usize,
    pub accept_invalid_certs: bool,
    /// Sort tree entries / tables alphanumerically by display name.
    pub sort_alpha: bool,
    pub recent: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            timeout_s: 5.0,
            auto_refresh: false,
            refresh_s: 2.0,
            auto_discover: true,
            walk_depth: CONNECT_WALK,
            walk_max_children: 64,
            max_concurrent: 8,
            accept_invalid_certs: false,
            sort_alpha: false,
            recent: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Is05Part {
    Staged,
    Active,
    Constraints,
    TransportFile,
    TransportType,
}

impl Is05Part {
    pub fn path(self) -> &'static str {
        match self {
            Is05Part::Staged => "staged/",
            Is05Part::Active => "active/",
            Is05Part::Constraints => "constraints/",
            Is05Part::TransportFile => "transportfile/",
            Is05Part::TransportType => "transporttype/",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Is08Part {
    Io,
    Active,
}

/// Why a request was made, so its response can be routed.
#[derive(Clone, Debug)]
enum Purpose {
    Load { node: usize, walk: u8 },
    Is05 { endpoint: String, part: Is05Part },
    Is05Patch { endpoint: String },
    Is05Sdp { receiver: String, sender_id: String },
    Is08 { base: String, part: Is08Part },
    Is08Activate { base: String },
    Console,
}

/// UI → state changes, collected while drawing and applied afterwards.
#[derive(Clone, Debug)]
pub enum Action {
    Select(usize),
    SelectUrl(String),
    Toggle(usize),
    Load(usize, u8),
    CollapseAll(usize),
    RemoveRoot(usize),
    ToConsole(Method, String, Option<String>),
    Is05Refresh(String),
    Is05Patch(String, Value),
    Is05Connect {
        receiver: String,
        sender_id: String,
        sdp_url: Option<String>,
    },
    Is08Refresh(String),
    Is08Activate(String, Value),
    CancelAll,
}

#[derive(Default)]
pub struct Is05State {
    pub staged: Option<Value>,
    pub active: Option<Value>,
    pub constraints: Option<Value>,
    pub transport_file: Option<String>,
    pub transport_type: Option<String>,
    pub errors: BTreeMap<&'static str, String>,
    pub editor: String,
    pub last_patch: Option<Exchange>,
    pub connect_sender: Option<String>,
    pub sender_filter: String,
    pub loaded_once: bool,
    pub busy: usize,
}

#[derive(Default)]
pub struct Is08State {
    pub io: Option<Value>,
    pub active: Option<Value>,
    pub errors: BTreeMap<&'static str, String>,
    /// output id → channel index → (input id, input channel) or unroute
    pub pending: BTreeMap<String, BTreeMap<usize, Option<(String, usize)>>>,
    pub immediate: bool,
    pub last_activation: Option<Exchange>,
    pub loaded_once: bool,
    pub busy: usize,
    /// Parsed matrix, rebuilt only when `io` or `active` change.
    pub matrix: Option<crate::ui_is08::Matrix>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailTab {
    Properties,
    Raw,
    Table,
    Connection,
    ChannelMap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomTab {
    Log,
    Console,
}

pub struct Console {
    pub method: Method,
    pub url: String,
    pub body: String,
    pub last: Option<Exchange>,
    pub busy: bool,
}

pub struct LogEntry {
    pub exchange: Exchange,
    pub purpose: &'static str,
}

pub struct App {
    pub http: HttpClient,
    pub tree: Tree,
    pub index: ResourceIndex,
    pending: HashMap<u64, Purpose>,
    pub log: VecDeque<LogEntry>,
    pub log_filter: String,
    pub log_errors_only: bool,
    pub log_selected: Option<usize>,
    pub log_autoscroll: bool,
    pub selected: Option<usize>,
    pub settings: Settings,
    pub url_input: String,
    pub tree_filter: String,
    pub table_filter: String,
    pub caches: Caches,
    pub detail_tab: DetailTab,
    pub bottom_tab: BottomTab,
    pub console: Console,
    pub is05: HashMap<String, Is05State>,
    pub is08: HashMap<String, Is08State>,
    pub raw_cache: Option<((usize, std::time::SystemTime), String)>,
    pub status: Option<(String, bool)>,
    last_refresh: f64,
    pub actions: Vec<Action>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, String> {
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        let mut http = HttpClient::new(
            cc.egui_ctx.clone(),
            Duration::from_secs_f32(settings.timeout_s.max(0.5)),
            settings.max_concurrent,
        )?;
        if settings.accept_invalid_certs {
            http.set_accept_invalid_certs(true)?;
        }
        let mut app = Self {
            http,
            tree: Tree::default(),
            index: ResourceIndex::default(),
            pending: HashMap::new(),
            log: VecDeque::new(),
            log_filter: String::new(),
            log_errors_only: false,
            log_selected: None,
            log_autoscroll: true,
            selected: None,
            url_input: settings.recent.first().cloned().unwrap_or_default(),
            settings,
            tree_filter: String::new(),
            table_filter: String::new(),
            caches: Caches::default(),
            detail_tab: DetailTab::Properties,
            bottom_tab: BottomTab::Log,
            console: Console {
                method: Method::Get,
                url: String::new(),
                body: String::new(),
                last: None,
                busy: false,
            },
            is05: HashMap::new(),
            is08: HashMap::new(),
            raw_cache: None,
            status: None,
            last_refresh: 0.0,
            actions: Vec::new(),
        };
        for url in std::mem::take(&mut app.settings.roots) {
            app.connect(&url, None);
        }
        Ok(app)
    }

    pub fn set_status(&mut self, msg: impl Into<String>, error: bool) {
        self.status = Some((msg.into(), error));
    }

    // ------------------------------------------------------------------
    // Connections / tree loading
    // ------------------------------------------------------------------

    /// Add a root for the given user input (or refresh it if present).
    pub fn connect(&mut self, input: &str, discovered_from: Option<String>) {
        let url = match normalize_root(input) {
            Ok(u) => u,
            Err(e) => {
                self.set_status(format!("Cannot connect to '{input}': {e}"), true);
                return;
            }
        };
        if let Some(r) = self.tree.find_root(&url) {
            self.load(r, self.settings.walk_depth);
            self.selected = Some(r);
            return;
        }
        let name = url::Url::parse(&url)
            .ok()
            .map(|u| {
                let hp = match u.port() {
                    Some(p) => format!("{}:{p}", u.host_str().unwrap_or("?")),
                    None => u.host_str().unwrap_or("?").to_owned(),
                };
                let path = u.path().trim_start_matches('/').trim_end_matches('/');
                if path == "x-nmos" {
                    hp
                } else {
                    format!("{hp}/{}", path.trim_start_matches("x-nmos/"))
                }
            })
            .unwrap_or_else(|| url.clone());
        let root = self.tree.add_root(url.clone(), name);
        self.tree.nodes[root].discovered_from = discovered_from.clone();
        if discovered_from.is_none() {
            self.settings.recent.retain(|r| r != input.trim());
            self.settings.recent.insert(0, input.trim().to_owned());
            self.settings.recent.truncate(15);
            self.selected = Some(root);
        }
        self.load(root, self.settings.walk_depth);
    }

    pub fn load(&mut self, node: usize, walk: u8) {
        let Some(n) = self.tree.nodes.get_mut(node) else {
            return;
        };
        if n.removed {
            return;
        }
        n.state = LoadState::Loading;
        // Query API collections may be paged; fetch and merge all pages.
        let paged = matches!(n.role, Role::Is04Collection(_))
            && ApiPath::parse(&n.url)
                .and_then(|p| p.api)
                .is_some_and(|a| a.0 == Api::Query);
        let ticket = self.http.send(Request::get(n.url.clone()).paged(paged));
        self.pending.insert(ticket, Purpose::Load { node, walk });
    }

    fn send(&mut self, request: Request, purpose: Purpose) {
        let ticket = self.http.send(request);
        self.pending.insert(ticket, purpose);
    }

    fn handle_responses(&mut self) {
        for (ticket, ex) in self.http.poll() {
            let Some(purpose) = self.pending.remove(&ticket) else {
                continue;
            };
            self.log.push_back(LogEntry {
                exchange: ex.clone(),
                purpose: match &purpose {
                    Purpose::Load { .. } => "tree",
                    Purpose::Is05 { .. } => "IS-05",
                    Purpose::Is05Patch { .. } => "IS-05 patch",
                    Purpose::Is05Sdp { .. } => "IS-05 sdp",
                    Purpose::Is08 { .. } => "IS-08",
                    Purpose::Is08Activate { .. } => "IS-08 activate",
                    Purpose::Console => "console",
                },
            });
            while self.log.len() > MAX_LOG {
                self.log.pop_front();
                self.log_selected = self.log_selected.and_then(|s| s.checked_sub(1));
            }
            match purpose {
                Purpose::Load { node, walk } => self.on_loaded(node, walk, ex),
                Purpose::Is05 { endpoint, part } => self.on_is05(&endpoint, part, ex),
                Purpose::Is05Patch { endpoint } => self.on_is05_patch(&endpoint, ex),
                Purpose::Is05Sdp {
                    receiver,
                    sender_id,
                } => self.on_is05_sdp(&receiver, &sender_id, ex),
                Purpose::Is08 { base, part } => self.on_is08(&base, part, ex),
                Purpose::Is08Activate { base } => self.on_is08_activate(&base, ex),
                Purpose::Console => {
                    self.console.busy = false;
                    self.console.last = Some(ex);
                }
            }
        }
    }

    fn on_loaded(&mut self, node: usize, walk: u8, ex: Exchange) {
        if self.tree.nodes.get(node).is_none_or(|n| n.removed) {
            return;
        }
        let failed = ex.error_summary().is_some();
        let children = self.tree.apply(node, ex);
        if self.selected == Some(node) {
            self.raw_cache = None;
        }
        let role = self.tree.nodes[node].role.clone();

        if failed {
            // Some devices do not serve `/x-nmos/` itself; probe the usual APIs.
            if role == Role::ApiList && self.tree.nodes[node].parent.is_none() {
                let probes = self.tree.add_probe_children(
                    node,
                    &["node/", "connection/", "channelmapping/", "query/"],
                );
                for c in probes {
                    self.load(c, walk.max(3).saturating_sub(1));
                }
            }
            return;
        }

        self.index_node(node);

        if matches!(role, Role::ApiList | Role::Api(_)) {
            self.tree.set_expanded(node, true);
        }
        if walk == 0 {
            return;
        }
        // Do not fan out into huge listings (e.g. 20 000 IS-05 receivers):
        // their entries are loaded on demand when selected or expanded.
        let unloaded = children
            .iter()
            .filter(|&&c| self.tree.nodes[c].state == LoadState::Unloaded)
            .count();
        if unloaded > self.settings.walk_max_children {
            self.set_status(
                format!(
                    "Not walking {} entries of {} automatically (limit {} in Settings); they load on demand",
                    unloaded, self.tree.nodes[node].url, self.settings.walk_max_children
                ),
                false,
            );
            return;
        }
        let to_walk: Vec<usize> = match role {
            // Only walk the newest version of each API.
            Role::Api(_) => newest_version(&self.tree, &children).into_iter().collect(),
            _ => children
                .iter()
                .copied()
                .filter(|&c| {
                    let n = &self.tree.nodes[c];
                    n.state == LoadState::Unloaded && n.name != "bulk"
                })
                .collect(),
        };
        if matches!(role, Role::Api(_)) {
            for &c in &to_walk {
                self.tree.set_expanded(c, true);
            }
        }
        for c in to_walk {
            self.load(c, walk - 1);
        }
    }

    /// Record IS-04 resources and discover IS-05 / IS-08 control endpoints.
    fn index_node(&mut self, node: usize) {
        let role = self.tree.nodes[node].role.clone();
        let mut devices = Vec::new();
        match role {
            Role::Is04Resource(kind, _) => {
                if let Some(d) = self.tree.nodes[node].data.clone() {
                    if kind == ResKind::Device {
                        devices.push(d.clone());
                    }
                    self.index.insert(kind, d, node);
                }
            }
            Role::Is04Collection(kind) => {
                for &c in &self.tree.nodes[node].children {
                    if let Some(d) = self.tree.nodes[c].data.clone() {
                        if kind == ResKind::Device {
                            devices.push(d.clone());
                        }
                        self.index.insert(kind, d, c);
                    }
                }
                // Forget resources that disappeared from the collection.
                let tree = &self.tree;
                self.index.remove_nodes(|n| tree.nodes[n].removed);
            }
            _ => {}
        }
        if !self.settings.auto_discover {
            return;
        }
        // Only auto-discover from Node APIs: a registry may list hundreds of devices.
        let api = ApiPath::parse(&self.tree.nodes[node].url).and_then(|p| p.api.map(|a| a.0));
        if api != Some(Api::Node) {
            return;
        }
        let origin = self.tree.nodes[self.tree.root_of(node)].url.clone();
        for d in devices {
            for (ty, href) in device_controls(&d) {
                if !(ty.contains("sr-ctrl") || ty.contains("cm-ctrl")) {
                    continue;
                }
                let Some(p) = ApiPath::parse(&href) else {
                    continue;
                };
                let covered = self.tree.roots.iter().any(|&r| {
                    let u = &self.tree.nodes[r].url;
                    href.starts_with(u.as_str()) || *u == p.base
                });
                if !covered {
                    self.set_status(format!("Discovered control endpoint {href}"), false);
                    self.connect(&p.base, Some(origin.clone()));
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // IS-05
    // ------------------------------------------------------------------

    pub fn fetch_is05(&mut self, endpoint: &str) {
        let is_sender = matches!(Role::classify(endpoint), Role::Is05Endpoint(true, _));
        let mut parts = vec![Is05Part::Staged, Is05Part::Active, Is05Part::Constraints];
        if is_sender {
            parts.push(Is05Part::TransportFile);
        }
        // `transporttype` exists from IS-05 v1.1
        if !endpoint.contains("/v1.0/") {
            parts.push(Is05Part::TransportType);
        }
        let st = self.is05.entry(endpoint.to_owned()).or_default();
        st.loaded_once = true;
        st.busy += parts.len();
        for part in parts {
            self.send(
                Request::get(crate::nmos::join(endpoint, part.path())),
                Purpose::Is05 {
                    endpoint: endpoint.to_owned(),
                    part,
                },
            );
        }
    }

    fn on_is05(&mut self, endpoint: &str, part: Is05Part, ex: Exchange) {
        let st = self.is05.entry(endpoint.to_owned()).or_default();
        st.busy = st.busy.saturating_sub(1);
        let key = part.path().trim_end_matches('/');
        match ex.error_summary() {
            Some(e) => {
                st.errors.insert(key, e);
                if part == Is05Part::TransportFile {
                    st.transport_file = None;
                }
            }
            None => {
                st.errors.remove(key);
                let json = ex.json().cloned();
                match part {
                    Is05Part::Staged => {
                        if st.editor.trim().is_empty()
                            && let Some(j) = &json
                        {
                            st.editor = serde_json::to_string_pretty(j).unwrap_or_default();
                        }
                        st.staged = json;
                    }
                    Is05Part::Active => st.active = json,
                    Is05Part::Constraints => st.constraints = json,
                    Is05Part::TransportFile => st.transport_file = ex.ok_body().map(str::to_owned),
                    Is05Part::TransportType => {
                        st.transport_type = json.as_ref().and_then(Value::as_str).map(str::to_owned)
                    }
                }
            }
        }
    }

    pub fn patch_is05(&mut self, endpoint: &str, body: Value) {
        let st = self.is05.entry(endpoint.to_owned()).or_default();
        st.busy += 1;
        self.send(
            Request::with_json(Method::Patch, crate::nmos::join(endpoint, "staged/"), &body),
            Purpose::Is05Patch {
                endpoint: endpoint.to_owned(),
            },
        );
    }

    fn on_is05_patch(&mut self, endpoint: &str, ex: Exchange) {
        let err = ex.error_summary();
        {
            let st = self.is05.entry(endpoint.to_owned()).or_default();
            st.busy = st.busy.saturating_sub(1);
            if err.is_none() {
                st.staged = ex.json().cloned();
            }
            st.last_patch = Some(ex);
        }
        match err {
            Some(e) => self.set_status(format!("PATCH failed: {e}"), true),
            None => {
                self.set_status("PATCH staged succeeded", false);
                self.fetch_is05(endpoint);
                self.refresh_is04_for(endpoint);
            }
        }
    }

    /// After a connection change, reload the matching IS-04 resource so its
    /// `subscription` reflects the new state.
    fn refresh_is04_for(&mut self, endpoint: &str) {
        let Some(id) = Role::classify(endpoint).resource_id().map(str::to_owned) else {
            return;
        };
        if let Some(node) = self.index.get(&id).map(|e| e.node)
            && self.tree.nodes.get(node).is_some_and(|n| !n.removed)
        {
            self.load(node, 0);
        }
    }

    fn on_is05_sdp(&mut self, receiver: &str, sender_id: &str, ex: Exchange) {
        match ex.ok_body() {
            Some(sdp) => {
                let body = json!({
                    "sender_id": sender_id,
                    "master_enable": true,
                    "activation": { "mode": "activate_immediate" },
                    "transport_file": { "data": sdp, "type": "application/sdp" },
                });
                self.patch_is05(receiver, body);
            }
            None => {
                let e = ex.error_summary().unwrap_or_default();
                self.set_status(format!("Could not fetch sender SDP: {e}"), true);
            }
        }
    }

    // ------------------------------------------------------------------
    // IS-08
    // ------------------------------------------------------------------

    pub fn fetch_is08(&mut self, base: &str) {
        let st = self.is08.entry(base.to_owned()).or_default();
        if !st.loaded_once {
            st.immediate = true;
        }
        st.loaded_once = true;
        st.busy += 2;
        for (part, path) in [(Is08Part::Io, "io/"), (Is08Part::Active, "map/active/")] {
            self.send(
                Request::get(crate::nmos::join(base, path)),
                Purpose::Is08 {
                    base: base.to_owned(),
                    part,
                },
            );
        }
    }

    fn on_is08(&mut self, base: &str, part: Is08Part, ex: Exchange) {
        let st = self.is08.entry(base.to_owned()).or_default();
        st.busy = st.busy.saturating_sub(1);
        let key = match part {
            Is08Part::Io => "io",
            Is08Part::Active => "map/active",
        };
        match ex.error_summary() {
            Some(e) => {
                st.errors.insert(key, e);
            }
            None => {
                st.errors.remove(key);
                match part {
                    Is08Part::Io => st.io = ex.json().cloned(),
                    Is08Part::Active => st.active = ex.json().cloned(),
                }
                st.matrix = None;
            }
        }
    }

    pub fn activate_is08(&mut self, base: &str, body: Value) {
        let st = self.is08.entry(base.to_owned()).or_default();
        st.busy += 1;
        self.send(
            Request::with_json(
                Method::Post,
                crate::nmos::join(base, "map/activations/"),
                &body,
            ),
            Purpose::Is08Activate {
                base: base.to_owned(),
            },
        );
    }

    fn on_is08_activate(&mut self, base: &str, ex: Exchange) {
        let err = ex.error_summary();
        {
            let st = self.is08.entry(base.to_owned()).or_default();
            st.busy = st.busy.saturating_sub(1);
            if err.is_none() {
                st.pending.clear();
            }
            st.last_activation = Some(ex);
        }
        match err {
            Some(e) => self.set_status(format!("IS-08 activation failed: {e}"), true),
            None => {
                self.set_status("IS-08 activation succeeded", false);
                self.fetch_is08(base);
            }
        }
    }

    // ------------------------------------------------------------------
    // Context helpers
    // ------------------------------------------------------------------

    /// The IS-05 endpoint URL relevant to a node (directly, or via IS-04 id).
    pub fn is05_endpoint_for(&self, node: usize) -> Option<String> {
        let n = self.tree.get(node)?;
        match &n.role {
            Role::Is05Endpoint(..) => Some(n.url.clone()),
            Role::Is05Part(..) => n.parent.map(|p| self.tree.nodes[p].url.clone()),
            Role::Is04Resource(ResKind::Sender | ResKind::Receiver, id) => self
                .tree
                .nodes_for_id(id)
                .find(|&c| matches!(self.tree.nodes[c].role, Role::Is05Endpoint(..)))
                .map(|c| self.tree.nodes[c].url.clone()),
            _ => None,
        }
    }

    pub fn is08_base_for(&self, node: usize) -> Option<String> {
        let n = self.tree.get(node)?;
        let p = ApiPath::parse(&n.url)?;
        if p.api.as_ref()?.0 == Api::ChannelMapping {
            p.version_url()
        } else {
            None
        }
    }

    fn default_tab_for(&self, node: usize) -> DetailTab {
        let role = &self.tree.nodes[node].role;
        match role {
            Role::Is05Endpoint(..) | Role::Is05Part(..) => DetailTab::Connection,
            Role::Version(Api::ChannelMapping) => DetailTab::ChannelMap,
            Role::Is04Collection(_) => DetailTab::Table,
            _ => DetailTab::Properties,
        }
    }

    fn select(&mut self, node: usize) {
        if self.tree.get(node).is_none_or(|n| n.removed) {
            return;
        }
        if self.selected != Some(node) {
            self.detail_tab = self.default_tab_for(node);
            self.raw_cache = None;
        }
        self.selected = Some(node);
        // Make sure the node is visible.
        for p in self.tree.path(node) {
            if p != node {
                self.tree.set_expanded(p, true);
            }
        }
        if self.tree.nodes[node].state == LoadState::Unloaded {
            self.load(node, 0);
        }
        if let Some(ep) = self.is05_endpoint_for(node)
            && !self.is05.get(&ep).is_some_and(|s| s.loaded_once)
        {
            self.fetch_is05(&ep);
        }
        if let Some(base) = self.is08_base_for(node)
            && !self.is08.get(&base).is_some_and(|s| s.loaded_once)
        {
            self.fetch_is08(&base);
        }
    }

    fn refresh_selected(&mut self) {
        let Some(sel) = self.selected else { return };
        if self.tree.nodes[sel].state != LoadState::Loading {
            self.load(sel, 0);
        }
        match self.detail_tab {
            DetailTab::Connection => {
                if let Some(ep) = self.is05_endpoint_for(sel)
                    && self.is05.get(&ep).is_none_or(|s| s.busy == 0)
                {
                    self.fetch_is05(&ep);
                }
            }
            DetailTab::ChannelMap => {
                if let Some(base) = self.is08_base_for(sel)
                    && self.is08.get(&base).is_none_or(|s| s.busy == 0)
                {
                    self.fetch_is08(&base);
                }
            }
            _ => {}
        }
    }

    fn apply_actions(&mut self) {
        for action in std::mem::take(&mut self.actions) {
            match action {
                Action::Select(i) => self.select(i),
                Action::SelectUrl(url) => match self.tree.find_url(&url) {
                    Some(i) => self.select(i),
                    None => self.set_status(format!("{url} is not in the tree"), true),
                },
                Action::Toggle(i) => {
                    let expanded = !self.tree.nodes[i].expanded;
                    self.tree.set_expanded(i, expanded);
                    if expanded && self.tree.nodes[i].state == LoadState::Unloaded {
                        self.load(i, 0);
                    }
                }
                Action::Load(i, walk) => {
                    if walk > 0 {
                        self.tree.set_expanded(i, true);
                    }
                    self.load(i, walk);
                }
                Action::CollapseAll(i) => {
                    let mut stack = vec![i];
                    while let Some(j) = stack.pop() {
                        self.tree.set_expanded(j, false);
                        stack.extend(self.tree.nodes[j].children.iter().copied());
                    }
                }
                Action::CancelAll => self.cancel_all(),
                Action::RemoveRoot(r) => {
                    self.tree.remove_root(r);
                    let tree = &self.tree;
                    self.index.remove_nodes(|n| tree.nodes[n].removed);
                    if self.selected.is_some_and(|s| self.tree.nodes[s].removed) {
                        self.selected = None;
                    }
                }
                Action::ToConsole(method, url, body) => {
                    self.console.method = method;
                    self.console.url = url;
                    if let Some(b) = body {
                        self.console.body = b;
                    }
                    self.bottom_tab = BottomTab::Console;
                }
                Action::Is05Refresh(ep) => self.fetch_is05(&ep),
                Action::Is05Patch(ep, body) => self.patch_is05(&ep, body),
                Action::Is05Connect {
                    receiver,
                    sender_id,
                    sdp_url,
                } => match sdp_url {
                    Some(url) => self.send(
                        Request::get(url),
                        Purpose::Is05Sdp {
                            receiver,
                            sender_id,
                        },
                    ),
                    None => self.patch_is05(
                        &receiver,
                        json!({
                            "sender_id": sender_id,
                            "master_enable": true,
                            "activation": { "mode": "activate_immediate" },
                        }),
                    ),
                },
                Action::Is08Refresh(base) => self.fetch_is08(&base),
                Action::Is08Activate(base, body) => self.activate_is08(&base, body),
            }
        }
    }

    pub fn send_console(&mut self) {
        let url = self.console.url.trim().to_owned();
        if url.is_empty() {
            return;
        }
        let method = self.console.method;
        let body = if method.has_body() {
            let b = self.console.body.trim().to_owned();
            if !b.is_empty() && serde_json::from_str::<Value>(&b).is_err() {
                self.set_status("Console body is not valid JSON (sent anyway)", true);
            }
            Some(b)
        } else {
            None
        };
        self.console.busy = true;
        self.send(Request::new(method, url, body), Purpose::Console);
    }

    /// Abort all outstanding requests and reset the state waiting on them.
    pub fn cancel_all(&mut self) {
        let cancelled = self.http.cancel_all();
        let n = cancelled.len();
        for ticket in cancelled {
            match self.pending.remove(&ticket) {
                Some(Purpose::Load { node, .. }) => {
                    if let Some(n) = self.tree.nodes.get_mut(node)
                        && n.state == LoadState::Loading
                    {
                        n.state = if n.last.is_some() {
                            LoadState::Loaded
                        } else {
                            LoadState::Unloaded
                        };
                    }
                }
                Some(Purpose::Console) => self.console.busy = false,
                _ => {}
            }
        }
        self.pending.clear();
        for st in self.is05.values_mut() {
            st.busy = 0;
        }
        for st in self.is08.values_mut() {
            st.busy = 0;
        }
        self.tree.touch();
        self.set_status(format!("Cancelled {n} request(s)"), false);
    }

    // ------------------------------------------------------------------
    // Layout
    // ------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("NMOS Viewer");
            ui.separator();
            ui.label("Device / registry URL:");
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.url_input)
                    .hint_text("http://192.168.1.10:8080  or  host:port")
                    .desired_width(320.0),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Connect").clicked() || enter {
                let input = self.url_input.clone();
                self.connect(&input, None);
            }
            if !self.settings.recent.is_empty() {
                egui::ComboBox::from_id_salt("recent")
                    .selected_text("Recent")
                    .width(70.0)
                    .show_ui(ui, |ui| {
                        for r in self.settings.recent.clone() {
                            if ui.selectable_label(false, &r).clicked() {
                                self.url_input = r.clone();
                                self.connect(&r, None);
                            }
                        }
                    });
            }
            ui.separator();
            ui.checkbox(&mut self.settings.auto_refresh, "Auto refresh");
            ui.add_enabled(
                self.settings.auto_refresh,
                egui::DragValue::new(&mut self.settings.refresh_s)
                    .range(0.5..=60.0)
                    .speed(0.1)
                    .suffix(" s"),
            );
            ui.separator();
            ui.menu_button("Settings", |ui| {
                ui.horizontal(|ui| {
                    ui.label("HTTP timeout");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.settings.timeout_s)
                                .range(0.5..=60.0)
                                .speed(0.1)
                                .suffix(" s"),
                        )
                        .changed()
                    {
                        self.http
                            .set_timeout(Duration::from_secs_f32(self.settings.timeout_s));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Concurrent requests");
                    if ui
                        .add(egui::DragValue::new(&mut self.settings.max_concurrent).range(1..=64))
                        .on_hover_text("Requests on the wire at once; the rest are queued.\nKeep low for small embedded devices.")
                        .changed()
                    {
                        self.http.set_max_concurrent(self.settings.max_concurrent);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Walk depth on connect");
                    ui.add(egui::DragValue::new(&mut self.settings.walk_depth).range(0..=10));
                });
                ui.horizontal(|ui| {
                    ui.label("Don't auto-walk listings with more than");
                    ui.add(
                        egui::DragValue::new(&mut self.settings.walk_max_children)
                            .range(1..=100_000),
                    );
                    ui.label("entries");
                });
                if ui
                    .checkbox(
                        &mut self.settings.accept_invalid_certs,
                        "Accept invalid / self-signed TLS certificates",
                    )
                    .changed()
                    && let Err(e) = self
                        .http
                        .set_accept_invalid_certs(self.settings.accept_invalid_certs)
                {
                    self.set_status(e, true);
                }
                ui.checkbox(
                    &mut self.settings.auto_discover,
                    "Follow IS-04 device controls (auto-add IS-05/IS-08 endpoints)",
                );
                ui.separator();
                if ui.button("Clear request log").clicked() {
                    self.log.clear();
                    self.log_selected = None;
                }
                if ui.button("Clear recent URLs").clicked() {
                    self.settings.recent.clear();
                }
                ui.separator();
                egui::widgets::global_theme_preference_buttons(ui);
            });
        });
    }
}

impl App {
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let n = self.http.in_flight();
            if n > 0 {
                ui.add(egui::Spinner::new().size(12.0));
                let running = self.http.running();
                ui.label(format!("{running} running · {} queued", n - running));
                if ui
                    .small_button("Cancel")
                    .on_hover_text("Abort all outstanding requests")
                    .clicked()
                {
                    self.actions.push(Action::CancelAll);
                }
            } else {
                ui.weak("idle");
            }
            ui.separator();
            ui.weak(format!(
                "{} roots · {} IS-04 resources indexed",
                self.tree.roots.len(),
                self.index.entries.len()
            ));
            if let Some((msg, err)) = &self.status {
                ui.separator();
                let color = if *err {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().text_color()
                };
                let r = ui
                    .add(egui::Label::new(egui::RichText::new(msg).color(color)).truncate())
                    .on_hover_text("Click to dismiss");
                if r.clicked() {
                    self.status = None;
                }
            }
        });
    }
}

fn newest_version(tree: &Tree, children: &[usize]) -> Option<usize> {
    fn parse(v: &str) -> (u32, u32) {
        let v = v.trim_start_matches('v');
        let mut it = v.split('.').map(|p| p.parse().unwrap_or(0));
        (it.next().unwrap_or(0), it.next().unwrap_or(0))
    }
    children
        .iter()
        .copied()
        .max_by_key(|&c| parse(&tree.nodes[c].name))
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_responses();
        let now = ctx.input(|i| i.time);
        if self.settings.auto_refresh {
            let interval = f64::from(self.settings.refresh_s.max(0.5));
            if now - self.last_refresh >= interval {
                self.last_refresh = now;
                self.refresh_selected();
            }
            ctx.request_repaint_after(Duration::from_secs_f64(interval / 2.0));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(3.0);
            self.top_bar(ui);
            ui.add_space(3.0);
        });
        egui::Panel::bottom("status")
            .resizable(false)
            .show(ui, |ui| self.status_bar(ui));
        egui::Panel::bottom("bottom")
            .resizable(true)
            .default_size(220.0)
            .show(ui, |ui| self.bottom_ui(ui));
        let width = ui.available_width();
        egui::Panel::left("tree")
            .resizable(true)
            .default_size(380.0)
            .size_range(200.0..=(width * 0.7).max(250.0))
            .show(ui, |ui| self.tree_ui(ui));
        egui::CentralPanel::default().show(ui, |ui| self.detail_ui(ui));
        self.apply_actions();
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let mut s = self.settings.clone();
        s.roots = self
            .tree
            .roots
            .iter()
            .filter(|&&r| self.tree.nodes[r].discovered_from.is_none())
            .map(|&r| self.tree.nodes[r].url.clone())
            .collect();
        eframe::set_value(storage, eframe::APP_KEY, &s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Headless frame timing against `MOCK_SCALE=20000 python3 tools/mock_nmos.py`:
    /// `cargo test --release -- --ignored frame_times --nocapture`
    #[test]
    #[ignore = "needs tools/mock_nmos.py running"]
    fn frame_times() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut frame = eframe::Frame::_new_kittest();
        let mut app = App::new(&cc).unwrap();
        app.settings.walk_depth = 6;
        let mut run = |app: &mut App, label: &str, frames: usize| -> Duration {
            let mut worst = Duration::ZERO;
            let mut total = Duration::ZERO;
            for _ in 0..frames {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400.0, 900.0),
                    )),
                    ..Default::default()
                };
                let t0 = Instant::now();
                eframe::App::logic(app, &ctx, &mut frame);
                let out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
                let _ = ctx.tessellate(out.shapes, out.pixels_per_point);
                let dt = t0.elapsed();
                worst = worst.max(dt);
                total += dt;
            }
            if !label.is_empty() {
                println!(
                    "{label:<40} avg {:>7.2} ms  worst {:>7.2} ms",
                    total.as_secs_f64() * 1000.0 / frames as f64,
                    worst.as_secs_f64() * 1000.0
                );
            }
            worst
        };
        let t0 = Instant::now();
        app.connect("127.0.0.1:12345", None);
        app.connect("127.0.0.1:12347", None);
        let mut worst = Duration::ZERO;
        while app.http.in_flight() > 0 || t0.elapsed() < Duration::from_millis(500) {
            worst = worst.max(run(&mut app, "", 1));
            std::thread::sleep(Duration::from_millis(10));
            assert!(t0.elapsed() < Duration::from_secs(120));
        }
        println!(
            "loaded in {:?} (worst frame {worst:?}): {} nodes, {} indexed",
            t0.elapsed(),
            app.tree.nodes.len(),
            app.index.entries.len()
        );
        run(&mut app, "idle", 20);
        let find = |app: &App, suffix: &str| {
            app.tree
                .live()
                .find(|(_, n)| n.url.ends_with(suffix))
                .map(|(i, _)| i)
                .unwrap_or_else(|| panic!("{suffix} not in tree"))
        };
        // Expand every big listing in the tree.
        for suffix in [
            "node/v1.3/senders/",
            "node/v1.3/receivers/",
            "query/v1.3/receivers/",
            "single/receivers/",
        ] {
            let i = find(&app, suffix);
            app.tree.set_expanded(i, true);
        }
        run(&mut app, "tree: 80k rows expanded", 20);
        app.settings.sort_alpha = true;
        run(&mut app, "tree: sorted A→Z", 20);
        app.tree_filter = "receiver 1999".into();
        run(&mut app, "tree: filtered", 20);
        app.tree_filter.clear();
        let rx = find(&app, "query/v1.3/receivers/");
        app.actions.push(Action::Select(rx));
        run(&mut app, "query receivers: table", 20);
        app.detail_tab = DetailTab::Properties;
        run(&mut app, "query receivers: children list", 20);
        app.detail_tab = DetailTab::Raw;
        run(&mut app, "query receivers: raw", 20);
        let dev = find(
            &app,
            "node/v1.3/devices/1b4c3e8a-0000-4000-8000-000000000002",
        );
        app.actions.push(Action::Select(dev));
        run(&mut app, "device (40k ids): properties", 20);
        let ep = find(
            &app,
            "single/receivers/7ec00000-0000-4000-8000-000000000042/",
        );
        app.actions.push(Action::Select(ep));
        let t0 = Instant::now();
        while app.http.in_flight() > 0 || t0.elapsed() < Duration::from_millis(200) {
            run(&mut app, "", 1);
            std::thread::sleep(Duration::from_millis(5));
        }
        run(&mut app, "IS-05 receiver (20k sender picker)", 20);
        app.is05
            .values_mut()
            .for_each(|s| s.sender_filter = "sender 77".into());
        run(&mut app, "IS-05 receiver, picker filtered", 20);
        app.bottom_tab = BottomTab::Log;
        app.log_selected = Some(0);
        run(&mut app, "log detail", 20);
    }
}
