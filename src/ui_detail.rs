//! Central panel: details of the selected tree node.

use eframe::egui::{self, RichText};
use serde_json::Value;

use crate::app::{Action, App, DetailTab};
use crate::http::Method;
use crate::nmos::{ResKind, ResourceIndex, Role, compact, str_field, urn_tail};
use crate::tree::{LoadState, Tree};
use crate::ui_tree::{display_name, sort_by_name};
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
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            collection_table(
                                ui,
                                &self.tree,
                                &self.index,
                                sel,
                                kind,
                                self.settings.sort_alpha,
                                &mut self.actions,
                            )
                        });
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
                if !n.children.is_empty() && !n.leaf {
                    ui.strong(format!("{} children", n.children.len()));
                    let mut children = n.children.clone();
                    if self.settings.sort_alpha {
                        sort_by_name(&self.tree, &self.index, &mut children);
                    }
                    for c in children {
                        let cn = &self.tree.nodes[c];
                        ui.horizontal(|ui| {
                            if let Some(b) = crate::ui_tree::role_badge(&cn.role) {
                                crate::widgets::badge(ui, b);
                            }
                            let (name, extra) = display_name(cn, &self.index);
                            if ui.link(name).clicked() {
                                self.actions.push(Action::Select(c));
                            }
                            if let Some(e) = extra {
                                ui.weak(e);
                            }
                        });
                    }
                    return;
                }
                if let Some(d) = &n.data {
                    let mut ctx = JsonCtx {
                        index: &self.index,
                        actions: &mut self.actions,
                        current: Some(sel),
                    };
                    json_tree(ui, d, &format!("props{sel}"), &mut ctx);
                } else if let Some(t) = &n.text {
                    ui.add(
                        egui::TextEdit::multiline(&mut t.as_str())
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

    fn raw_ui(&mut self, ui: &mut egui::Ui, sel: usize) {
        let n = &self.tree.nodes[sel];
        let Some(ex) = &n.last else {
            ui.weak("No request made yet.");
            return;
        };
        let key = (sel, ex.started);
        if self.raw_cache.as_ref().is_none_or(|(k, _)| *k != key) {
            // For pre-loaded IS-04 children show the element, not the whole collection.
            let pretty = match &n.data {
                Some(d) => serde_json::to_string_pretty(d).unwrap_or_default(),
                None => ex
                    .result
                    .as_ref()
                    .map(|r| r.body.clone())
                    .unwrap_or_default(),
            };
            self.raw_cache = Some((key, pretty));
        }
        let pretty = self.raw_cache.as_ref().map(|(_, s)| s.as_str());
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if n.url != ex.request.url {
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
    sort: bool,
    actions: &mut Vec<Action>,
) {
    let mut children = tree.nodes[sel].children.clone();
    if sort {
        sort_by_name(tree, index, &mut children);
    }
    if children.is_empty() {
        ui.weak("Empty collection.");
        return;
    }
    let extra: &[&str] = match kind {
        ResKind::Node => &["hostname", "api"],
        ResKind::Device => &["type", "senders", "receivers"],
        ResKind::Source => &["format", "device"],
        ResKind::Flow => &["format", "media_type", "source"],
        ResKind::Sender => &["transport", "flow", "device", "subscription"],
        ResKind::Receiver => &["format", "transport", "device", "subscription"],
        ResKind::Subscription => &["resource_path", "persist", "ws_href"],
    };
    egui::Grid::new(("coll", sel))
        .striped(true)
        .spacing([14.0, 4.0])
        .show(ui, |ui| {
            ui.strong("Label");
            ui.strong("ID");
            for h in extra {
                ui.strong(*h);
            }
            ui.strong("version");
            ui.end_row();
            for &c in &children {
                let Some(d) = tree.nodes[c].data.as_ref() else {
                    continue;
                };
                let label = crate::nmos::label_of(d).unwrap_or("(no label)");
                if ui.link(label).clicked() {
                    actions.push(Action::Select(c));
                }
                let id = str_field(d, "id").unwrap_or("");
                ui.label(RichText::new(id).monospace().small());
                for h in extra {
                    match *h {
                        "device" => resource_link(
                            ui,
                            index,
                            str_field(d, "device_id").unwrap_or(""),
                            actions,
                        ),
                        "source" => resource_link(
                            ui,
                            index,
                            str_field(d, "source_id").unwrap_or(""),
                            actions,
                        ),
                        "flow" => {
                            resource_link(ui, index, str_field(d, "flow_id").unwrap_or(""), actions)
                        }
                        "format" | "transport" | "type" => {
                            ui.label(str_field(d, h).map(urn_tail).unwrap_or("—"));
                        }
                        "senders" | "receivers" => {
                            let n = d.get(*h).and_then(Value::as_array).map_or(0, Vec::len);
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
                            let other = sub.and_then(|s| {
                                str_field(s, "sender_id").or_else(|| str_field(s, "receiver_id"))
                            });
                            ui.horizontal(|ui| {
                                if active {
                                    ui.colored_label(crate::widgets::ok_color(ui), "●");
                                } else {
                                    ui.weak("○");
                                }
                                if let Some(o) = other {
                                    resource_link(ui, index, o, actions);
                                }
                            });
                        }
                        key => {
                            ui.label(d.get(key).map(compact).unwrap_or_else(|| "—".into()));
                        }
                    }
                }
                ui.weak(str_field(d, "version").unwrap_or(""));
                ui.end_row();
            }
        });
}
