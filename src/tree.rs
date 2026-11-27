//! Lazily loaded tree of REST endpoints.
//!
//! NMOS APIs are self-describing: every "directory" URL ending in `/`
//! returns a JSON array of child path segments. IS-04 collections return
//! arrays of resource objects instead, which become pre-loaded children.

use serde_json::Value;

use crate::http::Exchange;
use crate::nmos::{Role, join, str_field};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    Unloaded,
    Loading,
    Loaded,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct TreeNode {
    pub url: String,
    /// Path segment (without trailing slash) or a root display name.
    pub name: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub state: LoadState,
    pub expanded: bool,
    /// Known to have no children (content endpoint).
    pub leaf: bool,
    pub role: Role,
    /// Parsed content (for content endpoints / IS-04 resources).
    pub data: Option<Value>,
    /// Non-JSON body (e.g. SDP transport files).
    pub text: Option<String>,
    /// The exchange that produced the current content.
    pub last: Option<Exchange>,
    pub removed: bool,
    /// For roots discovered through IS-04 device controls.
    pub discovered_from: Option<String>,
}

impl TreeNode {
    fn new(url: String, name: String, parent: Option<usize>) -> Self {
        let role = Role::classify(&url);
        Self {
            url,
            name,
            parent,
            children: Vec::new(),
            state: LoadState::Unloaded,
            expanded: false,
            leaf: false,
            role,
            data: None,
            text: None,
            last: None,
            removed: false,
            discovered_from: None,
        }
    }
}

/// Reorders a list of sibling node ids in place.
pub type SortFn<'a> = &'a dyn Fn(&mut [usize]);

#[derive(Default)]
pub struct Tree {
    pub nodes: Vec<TreeNode>,
    pub roots: Vec<usize>,
}

/// What a listing response contained.
pub enum Listing {
    /// Array of path strings → navigable children.
    Paths(Vec<String>),
    /// Array of resource objects (IS-04 collection).
    Resources(Vec<Value>),
    /// Anything else: this is a content endpoint.
    Content,
}

pub fn classify_body(v: &Value) -> Listing {
    match v {
        Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_string) => {
            Listing::Paths(
                items
                    .iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect(),
            )
        }
        Value::Array(items)
            if !items.is_empty() && items.iter().all(|o| str_field(o, "id").is_some()) =>
        {
            Listing::Resources(items.clone())
        }
        Value::Array(items) if items.is_empty() => Listing::Paths(Vec::new()),
        _ => Listing::Content,
    }
}

impl Tree {
    pub fn get(&self, i: usize) -> Option<&TreeNode> {
        self.nodes.get(i)
    }

    pub fn add_root(&mut self, url: String, name: String) -> usize {
        let idx = self.nodes.len();
        let mut n = TreeNode::new(url, name, None);
        n.expanded = true;
        self.nodes.push(n);
        self.roots.push(idx);
        idx
    }

    pub fn find_root(&self, url: &str) -> Option<usize> {
        self.roots
            .iter()
            .copied()
            .find(|&r| self.nodes[r].url == url)
    }

    /// Find a live node by URL (ignoring trailing slash differences).
    pub fn find_url(&self, url: &str) -> Option<usize> {
        let want = url.trim_end_matches('/');
        self.nodes
            .iter()
            .position(|n| !n.removed && n.url.trim_end_matches('/') == want)
    }

    pub fn remove_root(&mut self, root: usize) {
        self.roots.retain(|&r| r != root);
        let mut stack = vec![root];
        while let Some(i) = stack.pop() {
            if let Some(n) = self.nodes.get_mut(i) {
                n.removed = true;
                stack.extend(n.children.iter().copied());
            }
        }
    }

    pub fn root_of(&self, mut i: usize) -> usize {
        while let Some(p) = self.nodes[i].parent {
            i = p;
        }
        i
    }

    /// Breadcrumb path from the root to `i`.
    pub fn path(&self, mut i: usize) -> Vec<usize> {
        let mut v = vec![i];
        while let Some(p) = self.nodes[i].parent {
            v.push(p);
            i = p;
        }
        v.reverse();
        v
    }

    fn child_by_url(&self, parent: usize, url: &str) -> Option<usize> {
        self.nodes[parent]
            .children
            .iter()
            .copied()
            .find(|&c| self.nodes[c].url == url)
    }

    fn ensure_child(&mut self, parent: usize, url: String, name: String) -> usize {
        if let Some(c) = self.child_by_url(parent, &url) {
            return c;
        }
        let idx = self.nodes.len();
        self.nodes.push(TreeNode::new(url, name, Some(parent)));
        idx
    }

    /// Replace the children of `parent` by `wanted`, keeping existing nodes
    /// (and their expansion state) where the URL matches.
    fn set_children(&mut self, parent: usize, wanted: Vec<(String, String)>) -> Vec<usize> {
        let mut new_children = Vec::with_capacity(wanted.len());
        for (url, name) in wanted {
            new_children.push(self.ensure_child(parent, url, name));
        }
        for &old in &self.nodes[parent].children.clone() {
            if !new_children.contains(&old) {
                self.mark_removed(old);
            }
        }
        self.nodes[parent].children = new_children.clone();
        new_children
    }

    fn mark_removed(&mut self, i: usize) {
        let mut stack = vec![i];
        while let Some(i) = stack.pop() {
            self.nodes[i].removed = true;
            stack.extend(self.nodes[i].children.iter().copied());
        }
    }

    /// Add synthetic children (used when a root does not answer `/x-nmos/`).
    pub fn add_probe_children(&mut self, parent: usize, segments: &[&str]) -> Vec<usize> {
        let base = self.nodes[parent].url.clone();
        let wanted = segments
            .iter()
            .map(|s| (join(&base, s), s.trim_end_matches('/').to_owned()))
            .collect();
        self.set_children(parent, wanted)
    }

    /// Apply a GET response to a node. Returns the (possibly new) children.
    pub fn apply(&mut self, i: usize, ex: Exchange) -> Vec<usize> {
        let mut children = Vec::new();
        let node_url = self.nodes[i].url.clone();
        if let Some(err) = ex.error_summary() {
            let n = &mut self.nodes[i];
            n.state = LoadState::Failed(err);
            n.data = ex.json().cloned();
            n.text = ex.result.as_ref().ok().map(|r| r.body.clone());
            n.last = Some(ex);
            return children;
        }
        let reply = ex.result.as_ref().ok();
        let json = reply.and_then(|r| r.json.clone());
        match json.as_ref().map(classify_body) {
            Some(Listing::Paths(paths)) => {
                let wanted = paths
                    .iter()
                    .map(|p| (join(&node_url, p), p.trim_end_matches('/').to_owned()))
                    .collect();
                children = self.set_children(i, wanted);
                let n = &mut self.nodes[i];
                n.leaf = false;
                n.data = json;
                n.text = None;
            }
            Some(Listing::Resources(items)) => {
                let wanted: Vec<(String, String)> = items
                    .iter()
                    .filter_map(|o| str_field(o, "id"))
                    .map(|id| (join(&node_url, id), id.to_owned()))
                    .collect();
                children = self.set_children(i, wanted);
                for (c, item) in children.iter().zip(items) {
                    let child = &mut self.nodes[*c];
                    child.leaf = true;
                    child.state = LoadState::Loaded;
                    child.data = Some(item);
                    child.last = Some(ex.clone());
                }
                let n = &mut self.nodes[i];
                n.leaf = false;
                n.data = json;
                n.text = None;
            }
            Some(Listing::Content) => {
                let n = &mut self.nodes[i];
                n.leaf = true;
                n.data = json;
                n.text = None;
                self.set_children(i, Vec::new());
            }
            None => {
                let n = &mut self.nodes[i];
                n.leaf = true;
                n.data = None;
                n.text = reply.map(|r| r.body.clone());
                self.set_children(i, Vec::new());
            }
        }
        let n = &mut self.nodes[i];
        n.state = LoadState::Loaded;
        n.last = Some(ex);
        children
    }

    /// Visible rows (node index, depth) honouring the expansion state.
    /// `sort` (if given) reorders each sibling list, roots included.
    pub fn visible_rows(&self, sort: Option<SortFn<'_>>) -> Vec<(usize, usize)> {
        let ordered = |ids: &[usize]| {
            let mut v = ids.to_vec();
            if let Some(sort) = sort {
                sort(&mut v);
            }
            v
        };
        let mut out = Vec::new();
        let mut stack: Vec<(usize, usize)> = ordered(&self.roots)
            .into_iter()
            .rev()
            .map(|r| (r, 0))
            .collect();
        while let Some((i, d)) = stack.pop() {
            let n = &self.nodes[i];
            if n.removed {
                continue;
            }
            out.push((i, d));
            if n.expanded {
                for c in ordered(&n.children).into_iter().rev() {
                    stack.push((c, d + 1));
                }
            }
        }
        out
    }

    pub fn live(&self) -> impl Iterator<Item = (usize, &TreeNode)> {
        self.nodes.iter().enumerate().filter(|(_, n)| !n.removed)
    }
}
