//! Left panel: the endpoint tree.

use eframe::egui::{self, RichText};
use serde_json::Value;

use std::sync::Arc;

use crate::app::{Action, App, RowsKey};
use crate::http::Method;
use crate::nmos::{Api, ResKind, ResourceIndex, Role, natural_cmp, short_id};
use crate::tree::{LoadState, SortFn, Tree, TreeNode};
use crate::widgets::{badge, ok_color};

const INDENT: f32 = 14.0;

pub fn role_badge(role: &Role) -> Option<&'static str> {
    Some(match role {
        Role::ApiList => "NMOS",
        Role::Api(Api::Node | Api::Query | Api::Registration) => "IS-04",
        Role::Api(Api::Connection) => "IS-05",
        Role::Api(Api::ChannelMapping) => "IS-08",
        Role::Is04Resource(k, _) => k.badge(),
        Role::Is05Endpoint(true, _) => "TX",
        Role::Is05Endpoint(false, _) => "RX",
        Role::Is08Io(true, _) => "IN",
        Role::Is08Io(false, _) => "OUT",
        _ => return None,
    })
}

/// Display name: resolved labels for ids, API names for API roots.
pub fn display_name(n: &TreeNode, index: &ResourceIndex) -> (String, Option<String>) {
    match &n.role {
        Role::Is04Resource(ResKind::Node, id) if id.is_empty() => {
            let label = n
                .data
                .as_deref()
                .and_then(crate::nmos::label_of)
                .map(str::to_owned);
            ("self".into(), label)
        }
        Role::Is04Resource(_, id) | Role::Is05Endpoint(_, id) => {
            let label = n
                .data
                .as_deref()
                .and_then(crate::nmos::label_of)
                .or_else(|| index.label(id));
            match label {
                Some(l) => (l.to_owned(), Some(short_id(id).to_owned())),
                None => (id.clone(), None),
            }
        }
        Role::Api(api) if *api != Api::Other => (n.name.clone(), Some(api.spec().to_owned())),
        _ => (n.name.clone(), None),
    }
}

/// Connection state indicator for senders / receivers, from IS-04 data.
fn active_state(n: &TreeNode, index: &ResourceIndex) -> Option<bool> {
    let data = match &n.role {
        Role::Is04Resource(ResKind::Sender | ResKind::Receiver, _) => n.data.as_deref(),
        Role::Is05Endpoint(_, id) => index.get(id).map(|e| &*e.data),
        _ => None,
    }?;
    data.get("subscription")?
        .get("active")
        .and_then(Value::as_bool)
}

/// Sort node ids by display name (natural order), then URL for stability.
pub fn sort_by_name(tree: &Tree, index: &ResourceIndex, ids: &mut [usize]) {
    let mut keyed: Vec<(String, usize)> = ids
        .iter()
        .map(|&i| (display_name(&tree.nodes[i], index).0, i))
        .collect();
    keyed.sort_by(|(a, i), (b, j)| {
        natural_cmp(a, b).then_with(|| tree.nodes[*i].url.cmp(&tree.nodes[*j].url))
    });
    for (slot, (_, i)) in ids.iter_mut().zip(keyed) {
        *slot = i;
    }
}

impl App {
    /// Visible rows, rebuilt only when the tree, the index, the sort mode
    /// or the filter changed (not every frame: with 100 000 nodes sorting
    /// and filtering take far longer than a frame).
    fn tree_rows(&mut self, filter: &str) -> Arc<Vec<(usize, usize)>> {
        let key = RowsKey {
            tree_gen: self.tree.generation,
            index_gen: self.index.generation,
            sort: self.settings.sort_alpha,
            filter: filter.to_owned(),
        };
        if let Some((k, rows)) = &self.caches.rows
            && *k == key
        {
            return Arc::clone(rows);
        }
        let (tree, index) = (&self.tree, &self.index);
        let sort = |ids: &mut [usize]| sort_by_name(tree, index, ids);
        let sort: Option<SortFn<'_>> = self.settings.sort_alpha.then_some(&sort);
        let rows: Vec<(usize, usize)> = if filter.is_empty() {
            tree.visible_rows(sort)
        } else {
            let mut hits: Vec<usize> = tree
                .live()
                .filter(|(_, n)| {
                    let (name, extra) = display_name(n, index);
                    name.to_lowercase().contains(filter)
                        || extra.is_some_and(|e| e.to_lowercase().contains(filter))
                        || n.url.to_lowercase().contains(filter)
                })
                .map(|(i, _)| i)
                .collect();
            if let Some(sort) = sort {
                sort(&mut hits);
            }
            hits.into_iter().map(|i| (i, 0)).collect()
        };
        let rows = Arc::new(rows);
        self.caches.rows = Some((key, Arc::clone(&rows)));
        rows
    }

    /// Children of `node`, sorted if enabled (cached).
    pub fn ordered_children(&mut self, node: usize) -> Arc<Vec<usize>> {
        let key = (
            node,
            self.tree.generation,
            self.index.generation,
            self.settings.sort_alpha,
        );
        if let Some((k, v)) = &self.caches.children
            && *k == key
        {
            return Arc::clone(v);
        }
        let mut children = self.tree.nodes[node].children.clone();
        if self.settings.sort_alpha {
            sort_by_name(&self.tree, &self.index, &mut children);
        }
        let v = Arc::new(children);
        self.caches.children = Some((key, Arc::clone(&v)));
        v
    }

    pub fn tree_ui(&mut self, ui: &mut egui::Ui) {
        let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(
            row,
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.toggle_value(&mut self.settings.sort_alpha, "A→Z")
                    .on_hover_text("Sort entries alphanumerically by name / label\n(off: order as returned by the device)");
                if ui.small_button("✖").on_hover_text("Clear filter").clicked() {
                    self.tree_filter.clear();
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.tree_filter)
                        .hint_text("Filter (label, id, path)…")
                        .desired_width(f32::INFINITY),
                );
            },
        );
        ui.separator();

        if self.tree.roots.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.weak("No device connected.");
                ui.weak("Enter a Node API / Connection API / registry URL above.");
            });
            return;
        }

        let filter = self.tree_filter.trim().to_lowercase();
        let rows = self.tree_rows(&filter);

        let row_height = ui.spacing().interact_size.y;
        let tree = &self.tree;
        let index = &self.index;
        let selected = self.selected;
        let actions = &mut self.actions;
        let filtered = !filter.is_empty();
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for &(i, depth) in &rows[range] {
                    tree_row(ui, tree, index, i, depth, selected, filtered, actions);
                }
            });
    }
}

#[allow(clippy::too_many_arguments)]
fn tree_row(
    ui: &mut egui::Ui,
    tree: &Tree,
    index: &ResourceIndex,
    i: usize,
    depth: usize,
    selected: Option<usize>,
    filtered: bool,
    actions: &mut Vec<Action>,
) {
    let n = &tree.nodes[i];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.add_space(depth as f32 * INDENT);
        if n.state == LoadState::Loading {
            ui.add(egui::Spinner::new().size(12.0));
        } else if n.leaf || filtered {
            ui.add_space(14.0);
        } else {
            let icon = if n.expanded { "⏷" } else { "⏵" };
            if ui
                .add(egui::Button::new(icon).frame(false).small())
                .clicked()
            {
                actions.push(Action::Toggle(i));
            }
        }
        if let Some(b) = role_badge(&n.role) {
            badge(ui, b);
        }
        if let Some(active) = active_state(n, index) {
            let (c, t) = if active {
                (ok_color(ui), "active")
            } else {
                (ui.visuals().weak_text_color(), "inactive")
            };
            ui.label(RichText::new("●").color(c).small())
                .on_hover_text(format!("subscription {t}"));
        }

        let (name, extra) = if filtered {
            let path: Vec<String> = tree
                .path(i)
                .into_iter()
                .map(|p| display_name(&tree.nodes[p], index).0)
                .collect();
            (path.join(" / "), None)
        } else {
            display_name(n, index)
        };
        let mut text = RichText::new(name);
        if n.parent.is_none() {
            text = text.strong();
        }
        if let LoadState::Failed(_) = n.state {
            text = text.color(ui.visuals().error_fg_color);
        }
        let resp = ui.selectable_label(selected == Some(i), text);
        if let Some(e) = &extra {
            ui.weak(RichText::new(e).small());
        }
        if let Some(from) = &n.discovered_from {
            ui.weak(RichText::new("(discovered)").small())
                .on_hover_text(format!("Advertised in IS-04 device controls of {from}"));
        }
        let mut hover = n.url.clone();
        if let LoadState::Failed(e) = &n.state {
            hover.push_str("\n\n");
            hover.push_str(e);
        }
        let resp = resp.on_hover_text(hover);
        if resp.clicked() {
            actions.push(Action::Select(i));
        }
        if resp.double_clicked() && !n.leaf {
            actions.push(Action::Toggle(i));
        }
        resp.context_menu(|ui| {
            if ui.button("Refresh").clicked() {
                actions.push(Action::Load(i, 0));
                ui.close();
            }
            if !n.leaf && ui.button("Expand & load subtree").clicked() {
                actions.push(Action::Load(i, 8));
                ui.close();
            }
            if ui.button("Collapse subtree").clicked() {
                actions.push(Action::CollapseAll(i));
                ui.close();
            }
            ui.separator();
            if ui.button("Open in console").clicked() {
                actions.push(Action::ToConsole(Method::Get, n.url.clone(), None));
                ui.close();
            }
            if ui.button("Copy URL").clicked() {
                ui.ctx().copy_text(n.url.clone());
                ui.close();
            }
            if let Some(id) = n.role.resource_id()
                && ui.button("Copy ID").clicked()
            {
                ui.ctx().copy_text(id.to_owned());
                ui.close();
            }
            if n.parent.is_none() {
                ui.separator();
                if ui.button("Remove").clicked() {
                    actions.push(Action::RemoveRoot(i));
                    ui.close();
                }
            }
        });
    });
}
