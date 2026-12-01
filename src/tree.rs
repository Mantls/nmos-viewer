//! Lazily loaded tree of REST endpoints.
//!
//! NMOS APIs are self-describing: every "directory" URL ending in `/`
//! returns a JSON array of child path segments. IS-04 collections return
//! arrays of resource objects instead, which become pre-loaded children.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
    pub data: Option<Arc<Value>>,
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
    /// Bumped on every structural / content change; UI caches key on it.
    pub generation: u64,
    /// Live nodes by URL (without trailing slash).
    by_url: HashMap<String, usize>,
    /// Nodes by resource id (IS-04 resources, IS-05 endpoints, …).
    by_id: HashMap<String, Vec<usize>>,
}

/// What a listing response contained.
pub enum Listing<'a> {
    /// Array of path strings → navigable children.
    Paths(Vec<String>),
    /// Array of resource objects (IS-04 collection).
    Resources(&'a [Value]),
    /// Anything else: this is a content endpoint.
    Content,
}

pub fn classify_body(v: &Value) -> Listing<'_> {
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
            Listing::Resources(items)
        }
        Value::Array(items) if items.is_empty() => Listing::Paths(Vec::new()),
        _ => Listing::Content,
    }
}

fn url_key(url: &str) -> &str {
    url.trim_end_matches('/')
}

impl Tree {
    pub fn get(&self, i: usize) -> Option<&TreeNode> {
        self.nodes.get(i)
    }

    pub fn touch(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn set_expanded(&mut self, i: usize, expanded: bool) {
        if let Some(n) = self.nodes.get_mut(i)
            && n.expanded != expanded
        {
            n.expanded = expanded;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn push(&mut self, node: TreeNode) -> usize {
        let idx = self.nodes.len();
        self.by_url.insert(url_key(&node.url).to_owned(), idx);
        if let Some(id) = node.role.resource_id().filter(|id| !id.is_empty()) {
            let v = self.by_id.entry(id.to_owned()).or_default();
            v.retain(|&o| !self.nodes[o].removed);
            v.push(idx);
        }
        self.nodes.push(node);
        self.touch();
        idx
    }

    pub fn add_root(&mut self, url: String, name: String) -> usize {
        let mut n = TreeNode::new(url, name, None);
        n.expanded = true;
        let idx = self.push(n);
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
        self.by_url
            .get(url_key(url))
            .copied()
            .filter(|&i| !self.nodes[i].removed)
    }

    /// Live nodes whose role carries this resource id.
    pub fn nodes_for_id<'a>(&'a self, id: &str) -> impl Iterator<Item = usize> + 'a {
        self.by_id
            .get(id)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&i| !self.nodes[i].removed)
    }

    pub fn remove_root(&mut self, root: usize) {
        self.roots.retain(|&r| r != root);
        self.mark_removed(root);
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

    /// Replace the children of `parent` by `wanted`, keeping existing nodes
    /// (and their expansion state) where the URL matches. Linear in the
    /// number of children, so refreshing 50 000 receivers stays cheap.
    fn set_children(&mut self, parent: usize, wanted: Vec<(String, String)>) -> Vec<usize> {
        let old = std::mem::take(&mut self.nodes[parent].children);
        let mut existing: HashMap<&str, usize> = HashMap::with_capacity(old.len());
        for &c in &old {
            existing.insert(self.nodes[c].url.as_str(), c);
        }
        let mut new_children = Vec::with_capacity(wanted.len());
        let mut to_create = Vec::new();
        for (k, (url, _)) in wanted.iter().enumerate() {
            match existing.get(url.as_str()) {
                Some(&c) => new_children.push(c),
                None => {
                    new_children.push(usize::MAX);
                    to_create.push(k);
                }
            }
        }
        drop(existing);
        let mut wanted: Vec<Option<(String, String)>> = wanted.into_iter().map(Some).collect();
        for k in to_create {
            if let Some((url, name)) = wanted[k].take() {
                new_children[k] = self.push(TreeNode::new(url, name, Some(parent)));
            }
        }
        if old != new_children {
            let keep: HashSet<usize> = new_children.iter().copied().collect();
            for o in old {
                if !keep.contains(&o) {
                    self.mark_removed(o);
                }
            }
            self.touch();
        }
        self.nodes[parent].children = new_children.clone();
        new_children
    }

    fn mark_removed(&mut self, i: usize) {
        let mut stack = vec![i];
        while let Some(i) = stack.pop() {
            let n = &mut self.nodes[i];
            n.removed = true;
            n.data = None;
            n.text = None;
            n.last = None;
            if self.by_url.get(url_key(&n.url)) == Some(&i) {
                self.by_url.remove(url_key(&n.url));
            }
            stack.extend(n.children.iter().copied());
        }
        self.touch();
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
        self.touch();
        let mut children = Vec::new();
        let node_url = self.nodes[i].url.clone();
        if let Some(err) = ex.error_summary() {
            let n = &mut self.nodes[i];
            n.state = LoadState::Failed(err);
            n.data = ex.json_arc();
            n.text = ex.result.as_ref().ok().map(|r| r.body.clone());
            n.last = Some(ex);
            return children;
        }
        let json = ex.json_arc();
        match json.as_deref().map(classify_body) {
            Some(Listing::Paths(paths)) => {
                let wanted = paths
                    .iter()
                    .map(|p| (join(&node_url, p), p.trim_end_matches('/').to_owned()))
                    .collect();
                children = self.set_children(i, wanted);
                let n = &mut self.nodes[i];
                n.leaf = false;
                n.text = None;
            }
            Some(Listing::Resources(items)) => {
                let wanted: Vec<(String, String)> = items
                    .iter()
                    .filter_map(|o| str_field(o, "id"))
                    .map(|id| (join(&node_url, id), id.to_owned()))
                    .collect();
                children = self.set_children(i, wanted);
                let with_id = items.iter().filter(|o| str_field(o, "id").is_some());
                for (c, item) in children.iter().zip(with_id) {
                    let child = &mut self.nodes[*c];
                    child.leaf = true;
                    child.state = LoadState::Loaded;
                    // Skip the deep copy when the resource did not change.
                    if child.data.as_deref() != Some(item) {
                        child.data = Some(Arc::new(item.clone()));
                    }
                    child.last = Some(ex.clone());
                }
                let n = &mut self.nodes[i];
                n.leaf = false;
                n.text = None;
            }
            Some(Listing::Content) => {
                self.nodes[i].leaf = true;
                self.nodes[i].text = None;
                self.set_children(i, Vec::new());
            }
            None => {
                let n = &mut self.nodes[i];
                n.leaf = true;
                n.text = ex.result.as_ref().ok().map(|r| r.body.clone());
                self.set_children(i, Vec::new());
            }
        }
        let n = &mut self.nodes[i];
        n.data = json;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Exchange, Reply, Request};
    use std::time::{Duration, SystemTime};

    fn listing(url: &str, body: Value) -> Exchange {
        Exchange {
            request: Request::get(url),
            started: SystemTime::now(),
            elapsed: Duration::ZERO,
            result: Ok(Arc::new(Reply::test(200, body))),
        }
    }

    #[test]
    fn large_collection_refresh() {
        let mut t = Tree::default();
        let url = "http://h/x-nmos/node/v1.3/receivers/";
        let r = t.add_root(url.into(), "rx".into());
        let n = 50_000;
        let items: Vec<Value> = (0..n)
            .map(|k| serde_json::json!({"id": format!("{k:08}-0000-4000-8000-000000000000"), "label": format!("rx {k}")}))
            .collect();
        let kids = t.apply(r, listing(url, Value::Array(items.clone())));
        assert_eq!(kids.len(), n);
        // Refresh with one removed and one added: existing nodes are kept.
        let mut items2 = items[1..].to_vec();
        items2.push(serde_json::json!({"id": "ffffffff-0000-4000-8000-000000000000"}));
        let t0 = std::time::Instant::now();
        let kids2 = t.apply(r, listing(url, Value::Array(items2)));
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(kids2[0], kids[1]);
        assert!(t.nodes[kids[0]].removed);
        assert_eq!(
            t.find_url(&format!("{url}{}", "00000005-0000-4000-8000-000000000000")),
            Some(kids[5])
        );
        assert_eq!(
            t.nodes_for_id("00000007-0000-4000-8000-000000000000")
                .count(),
            1
        );
    }
}
