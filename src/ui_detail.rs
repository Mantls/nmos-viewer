//! Central panel: details of the selected tree node.

use std::sync::Arc;

use eframe::egui::{self, RichText};
use serde_json::Value;

use crate::app::{Action, App, DetailTab};
use crate::http::Method;
use crate::nmos::{ResKind, ResourceIndex, Role, compact, str_field, urn_tail};
use crate::tree::{LoadState, Tree};
use crate::ui_tree::display_name;
use crate::widgets::{JsonCtx, exchange_view, json_tree, kind_badge, resource_link, status_color};

impl App {
    pub fn detail_ui(&mut self, ui: &mut egui::Ui) {
        let Some(sel) = self.selected.filter(|&s| !self.tree.nodes[s].removed) else {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.heading("NMOS Viewer");
                ui.label("IS-04 / IS-05 / IS-08 graphical debugging tool");
                ui.add_space(10.0);
                ui.weak("Connect to a device and select an element in the tree.");
            });
            return;
        };

        self.detail_header(ui, sel);
        ui.separator();

        let role = self.tree.nodes[sel].role.clone();
        let is05 = self.is05_endpoint_for(sel);
        let is08 = self.is08_base_for(sel);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.detail_tab, DetailTab::Properties, "Properties");
            if matches!(role, Role::Is04Collection(_)) {
                ui.selectable_value(&mut self.detail_tab, DetailTab::Table, "Table");
            }
            if is05.is_some() {
                ui.selectable_value(
                    &mut self.detail_tab,
                    DetailTab::Connection,
                    "IS-05 Connection",
                );
            }
            if is08.is_some() {
                ui.selectable_value(
                    &mut self.detail_tab,
                    DetailTab::ChannelMap,
                    "IS-08 Channel Map",
                );
            }
            ui.selectable_value(&mut self.detail_tab, DetailTab::Raw, "Raw / HTTP");
        });
        ui.separator();

        // Fall back if the current tab does not apply to this node.
        let tab = match self.detail_tab {
            DetailTab::Table if !matches!(role, Role::Is04Collection(_)) => DetailTab::Properties,
            DetailTab::Connection if is05.is_none() => DetailTab::Properties,
            DetailTab::ChannelMap if is08.is_none() => DetailTab::Properties,
            t => t,
        };
        match tab {
            DetailTab::Properties => self.properties_ui(ui, sel),
            DetailTab::Raw => self.raw_ui(ui, sel),
            DetailTab::Table => {
                if let Role::Is04Collection(kind) = role {
                    self.table_ui(ui, sel, kind);
                }
            }
            DetailTab::Connection => {
                if let Some(ep) = is05 {
                    self.is05_ui(ui, &ep);
                }
            }
            DetailTab::ChannelMap => {
                if let Some(base) = is08 {
                    self.is08_ui(ui, &base);
                }
            }
        }
    }

    fn detail_header(&mut self, ui: &mut egui::Ui, sel: usize) {
        // Breadcrumb
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let path = self.tree.path(sel);
            for (k, &p) in path.iter().enumerate() {
                if k > 0 {
                    ui.weak("/");
                }
                let (name, _) = display_name(&self.tree.nodes[p], &self.index);
                if p == sel {
                    ui.strong(name);
                } else if ui.link(name).clicked() {
                    self.actions.push(Action::Select(p));
                }
            }
        });
        let ep05 = self.is05_endpoint_for(sel);
        let base08 = self.is08_base_for(sel);
        let n = &self.tree.nodes[sel];
        ui.horizontal_wrapped(|ui| {
            if let Some(b) = crate::ui_tree::role_badge(&n.role) {
                crate::widgets::badge(ui, b);
            }
            let (name, extra) = display_name(n, &self.index);
            ui.heading(name);
            if let Some(e) = extra {
                ui.weak(e);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&n.url).monospace());
            if ui.small_button("Copy").on_hover_text("Copy URL").clicked() {
                ui.ctx().copy_text(n.url.clone());
            }
        });
        ui.horizontal(|ui| {
            if ui.button("⟳ Refresh").clicked() {
                self.actions.push(Action::Load(sel, 0));
                if let Some(ep) = ep05.clone() {
                    self.actions.push(Action::Is05Refresh(ep));
                }
                if let Some(b) = base08.clone() {
                    self.actions.push(Action::Is08Refresh(b));
                }
            }
            if ui
                .button("Console")
                .on_hover_text("Open URL in the request console")
                .clicked()
            {
                self.actions
                    .push(Action::ToConsole(Method::Get, n.url.clone(), None));
            }
            match &n.state {
                LoadState::Loading => {
                    ui.add(egui::Spinner::new());
                }
                LoadState::Failed(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                _ => {}
            }
            if let Some(ex) = &n.last {
                ui.label(
                    RichText::new(format!("HTTP {}", ex.status_text())).color(status_color(ui, ex)),
                );
                ui.weak(format!(
                    "{:.1} ms · {}",
                    ex.elapsed.as_secs_f64() * 1000.0,
                    crate::widgets::time_of_day(ex.started)
                ));
            }
        });
    }

    fn properties_ui(&mut self, ui: &mut egui::Ui, sel: usize) {
        let has_children = {
            let n = &self.tree.nodes[sel];
            !n.children.is_empty() && !n.leaf
        };
        if has_children {
            // Listings can have tens of thousands of entries: only lay out
            // the rows that are on screen.
            let children = self.ordered_children(sel);
            ui.strong(format!("{} children", children.len()));
            let row_h = ui.spacing().interact_size.y;
            let (tree, index, actions) = (&self.tree, &self.index, &mut self.actions);
            egui::ScrollArea::both()
                .id_salt(("children", sel))
                .auto_shrink([false, false])
                .show_rows(ui, row_h, children.len(), |ui, range| {
                    for &c in &children[range] {
                        let cn = &tree.nodes[c];
                        ui.horizontal(|ui| {
                            if let Some(b) = crate::ui_tree::role_badge(&cn.role) {
                                crate::widgets::badge(ui, b);
                            }
                            let (name, extra) = display_name(cn, index);
                            if ui.link(name).clicked() {
                                actions.push(Action::Select(c));
                            }
                            if let Some(e) = extra {
                                ui.weak(e);
                            }
                        });
                    }
                });
            return;
        }
        let n = &self.tree.nodes[sel];
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Quick relations for IS-04 resources
                if let Role::Is04Resource(kind, _) = &n.role
                    && let Some(d) = &n.data
                {
                    relations(ui, *kind, d, &self.index, &mut self.actions);
                    ui.separator();
                }
                if let Some(d) = &n.data {
                    let mut ctx = JsonCtx {
                        index: &self.index,
                        actions: &mut self.actions,
                        current: Some(sel),
                    };
                    json_tree(ui, d, &format!("props{sel}"), &mut ctx);
                } else if let Some(t) = &n.text {
                    let (shown, cut) = crate::widgets::truncate_for_display(t);
                    if cut {
                        ui.weak(format!(
                            "Showing the first {} KiB of {} KiB.",
                            shown.len() >> 10,
                            t.len() >> 10
                        ));
                    }
                    ui.add(
                        egui::TextEdit::multiline(&mut &*shown)
                            .code_editor()
                            .desired_width(f32::INFINITY),
                    );
                } else if n.state == LoadState::Unloaded {
                    ui.weak("Not loaded yet.");
                } else if n.leaf || n.state == LoadState::Loaded {
                    ui.weak("(empty)");
                }
            });
    }

    /// Rows of the collection table: sorted (if enabled) and filtered (cached).
    fn table_rows(&mut self, sel: usize) -> Arc<Vec<usize>> {
        let filter = self.table_filter.trim().to_lowercase();
        let key = (
            sel,
            self.tree.generation,
            self.index.generation,
            self.settings.sort_alpha,
            filter.clone(),
        );
        if let Some((k, v)) = &self.caches.table
            && *k == key
        {
            return Arc::clone(v);
        }
        let children = self.ordered_children(sel);
        let rows: Vec<usize> = children
            .iter()
            .copied()
            .filter(|&c| {
                let Some(d) = self.tree.nodes[c].data.as_deref() else {
                    return false;
                };
                filter.is_empty()
                    || crate::nmos::label_of(d).is_some_and(|l| l.to_lowercase().contains(&filter))
                    || str_field(d, "id").is_some_and(|i| i.contains(&filter))
                    || str_field(d, "description")
                        .is_some_and(|l| l.to_lowercase().contains(&filter))
            })
            .collect();
        let rows = Arc::new(rows);
        self.caches.table = Some((key, Arc::clone(&rows)));
        rows
    }

    fn table_ui(&mut self, ui: &mut egui::Ui, sel: usize, kind: ResKind) {
        let rows = self.table_rows(sel);
        let total = self.tree.nodes[sel].children.len();
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.table_filter)
                    .hint_text("Filter label / id / description…")
                    .desired_width(260.0),
            );
            if ui.small_button("✖").clicked() {
                self.table_filter.clear();
            }
            if rows.len() == total {
                ui.weak(format!("{total} {}", kind.plural()));
            } else {
                ui.weak(format!("{} of {total} {}", rows.len(), kind.plural()));
            }
        });
        if total == 0 {
            ui.weak("Empty collection.");
            return;
        }
        collection_table(
            ui,
            &self.tree,
            &self.index,
            sel,
            kind,
            &rows,
            &mut self.actions,
        );
    }

    fn raw_ui(&mut self, ui: &mut egui::Ui, sel: usize) {
        let n = &self.tree.nodes[sel];
        let Some(ex) = &n.last else {
            ui.weak("No request made yet.");
            return;
        };
        // Pre-loaded IS-04 children: show the element, not the whole collection
        // (the reply itself caches its own pretty form).
        let element = n.url != ex.request.url;
        let key = (sel, ex.started);
        if element && self.raw_cache.as_ref().is_none_or(|(k, _)| *k != key) {
            let pretty = n
                .data
                .as_deref()
                .and_then(|d| serde_json::to_string_pretty(d).ok())
                .unwrap_or_default();
            self.raw_cache = Some((key, pretty));
        }
        let pretty = if element {
            self.raw_cache.as_ref().map(|(_, s)| s.as_str())
        } else {
            None
        };
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if element {
                    ui.weak("Content was taken from the parent collection listing:");
                }
                exchange_view(ui, ex, pretty, &format!("raw{sel}"));
            });
    }
}

fn relations(
    ui: &mut egui::Ui,
    kind: ResKind,
    d: &Value,
    index: &ResourceIndex,
    actions: &mut Vec<Action>,
) {
    let link_row = |ui: &mut egui::Ui, name: &str, id: Option<&str>, actions: &mut Vec<Action>| {
        if let Some(id) = id {
            ui.label(RichText::new(name).strong());
            resource_link(ui, index, id, actions);
            ui.end_row();
        }
    };
    egui::Grid::new("relations")
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            ui.label(RichText::new("Type").strong());
            ui.horizontal(|ui| {
                kind_badge(ui, kind);
                ui.label(kind.name());
                if let Some(f) = str_field(d, "format") {
                    ui.weak(urn_tail(f));
                }
                if let Some(t) = str_field(d, "transport") {
                    ui.weak(urn_tail(t));
                }
            });
            ui.end_row();
            if let Some(desc) = str_field(d, "description").filter(|s| !s.is_empty()) {
                ui.label(RichText::new("Description").strong());
                ui.label(desc);
                ui.end_row();
            }
            link_row(ui, "Node", str_field(d, "node_id"), actions);
            link_row(ui, "Device", str_field(d, "device_id"), actions);
            link_row(ui, "Source", str_field(d, "source_id"), actions);
            link_row(ui, "Flow", str_field(d, "flow_id"), actions);
            if let Some(sub) = d.get("subscription") {
                let active = sub.get("active").and_then(Value::as_bool);
                ui.label(RichText::new("Subscription").strong());
                ui.horizontal(|ui| {
                    match active {
                        Some(true) => ui.colored_label(crate::widgets::ok_color(ui), "active"),
                        Some(false) => ui.weak("inactive"),
                        None => ui.weak("?"),
                    };
                    let other =
                        str_field(sub, "sender_id").or_else(|| str_field(sub, "receiver_id"));
                    if let Some(o) = other {
                        ui.label("→");
                        resource_link(ui, index, o, actions);
                    }
                });
                ui.end_row();
            }
            if kind == ResKind::Device {
                for (ty, href) in crate::nmos::device_controls(d) {
                    ui.label(RichText::new("Control").strong());
                    ui.horizontal(|ui| {
                        ui.weak(urn_tail(&ty));
                        if ui.link(&href).on_hover_text(&ty).clicked() {
                            actions.push(Action::SelectUrl(href.clone()));
                        }
                    });
                    ui.end_row();
                }
            }
            if let Some(href) = str_field(d, "manifest_href").filter(|s| !s.is_empty()) {
                ui.label(RichText::new("Manifest").strong());
                if ui.link(href).on_hover_text("Open in console").clicked() {
                    actions.push(Action::ToConsole(Method::Get, href.to_owned(), None));
                }
                ui.end_row();
            }
        });
}

fn collection_table(
    ui: &mut egui::Ui,
    tree: &Tree,
    index: &ResourceIndex,
    sel: usize,
    kind: ResKind,
    rows: &[usize],
    actions: &mut Vec<Action>,
) {
    use egui_extras::{Column, TableBuilder};
    let extra: &[&str] = match kind {
        ResKind::Node => &["hostname", "api"],
        ResKind::Device => &["type", "senders", "receivers"],
        ResKind::Source => &["format", "device"],
        ResKind::Flow => &["format", "media_type", "source"],
        ResKind::Sender => &["transport", "flow", "device", "subscription"],
        ResKind::Receiver => &["format", "transport", "device", "subscription"],
        ResKind::Subscription => &["resource_path", "persist", "ws_href"],
    };
    let row_h = ui.spacing().interact_size.y;
    let mut table = TableBuilder::new(ui)
        .id_salt(("coll", sel))
        .striped(true)
        .resizable(true)
        .auto_shrink([false, false])
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(220.0).at_least(60.0).clip(true))
        .column(Column::initial(270.0).at_least(60.0).clip(true));
    for _ in extra {
        table = table.column(Column::initial(140.0).at_least(40.0).clip(true));
    }
    table = table.column(Column::remainder().at_least(60.0).clip(true));
    table
        .header(row_h, |mut h| {
            h.col(|ui| {
                ui.strong("Label");
            });
            h.col(|ui| {
                ui.strong("ID");
            });
            for e in extra {
                h.col(|ui| {
                    ui.strong(*e);
                });
            }
            h.col(|ui| {
                ui.strong("version");
            });
        })
        .body(|body| {
            body.rows(row_h, rows.len(), |mut row| {
                let c = rows[row.index()];
                let Some(d) = tree.nodes[c].data.as_deref() else {
                    return;
                };
                row.col(|ui| {
                    let label = crate::nmos::label_of(d).unwrap_or("(no label)");
                    if ui.link(label).clicked() {
                        actions.push(Action::Select(c));
                    }
                });
                row.col(|ui| {
                    ui.label(
                        RichText::new(str_field(d, "id").unwrap_or(""))
                            .monospace()
                            .small(),
                    );
                });
                for h in extra {
                    row.col(|ui| table_cell(ui, h, d, index, actions));
                }
                row.col(|ui| {
                    ui.weak(str_field(d, "version").unwrap_or(""));
                });
            });
        });
}

fn table_cell(
    ui: &mut egui::Ui,
    h: &str,
    d: &Value,
    index: &ResourceIndex,
    actions: &mut Vec<Action>,
) {
    match h {
        "device" => resource_link(ui, index, str_field(d, "device_id").unwrap_or(""), actions),
        "source" => resource_link(ui, index, str_field(d, "source_id").unwrap_or(""), actions),
        "flow" => resource_link(ui, index, str_field(d, "flow_id").unwrap_or(""), actions),
        "format" | "transport" | "type" => {
            ui.label(str_field(d, h).map(urn_tail).unwrap_or("—"));
        }
        "senders" | "receivers" => {
            let n = d.get(h).and_then(Value::as_array).map_or(0, Vec::len);
            ui.label(n.to_string());
        }
        "api" => {
            let v = d
                .get("api")
                .and_then(|a| a.get("versions"))
                .map(compact)
                .unwrap_or_default();
            ui.label(v);
        }
        "subscription" => {
            let sub = d.get("subscription");
            let active = sub
                .and_then(|s| s.get("active"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let other =
                sub.and_then(|s| str_field(s, "sender_id").or_else(|| str_field(s, "receiver_id")));
            if active {
                ui.colored_label(crate::widgets::ok_color(ui), "●");
            } else {
                ui.weak("○");
            }
            if let Some(o) = other {
                resource_link(ui, index, o, actions);
            }
        }
        key => {
            ui.label(d.get(key).map(compact).unwrap_or_else(|| "—".into()));
        }
    }
}
