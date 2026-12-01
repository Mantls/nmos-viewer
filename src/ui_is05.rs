//! IS-05 Connection API view: staged vs. active parameters, quick
//! activation, receiver → sender connection and a raw PATCH editor.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, Color32, RichText};
use serde_json::{Map, Value, json};

use crate::app::{Action, App, Is05State};
use crate::http::Method;
use crate::nmos::{
    ResKind, ResourceIndex, Role, compact, describe_constraint, join, natural_cmp, short_id,
    str_field, urn_tail,
};
use crate::tree::Tree;
use crate::widgets::{exchange_view, ok_color, resource_link};

pub struct SenderCandidate {
    pub id: String,
    pub label: String,
    pub sdp_url: Option<String>,
    pub source: &'static str,
}

/// Senders we could connect a receiver to: IS-05 sender endpoints in the
/// tree (SDP via `transportfile/`) and IS-04 senders (SDP via `manifest_href`).
pub fn sender_candidates(tree: &Tree, index: &ResourceIndex) -> Vec<SenderCandidate> {
    let mut out: Vec<SenderCandidate> = Vec::new();
    let mut pos: HashMap<String, usize> = HashMap::new();
    for (_, n) in tree.live() {
        if let Role::Is05Endpoint(true, id) = &n.role
            && !pos.contains_key(id)
        {
            pos.insert(id.clone(), out.len());
            out.push(SenderCandidate {
                id: id.clone(),
                label: index.label(id).unwrap_or("").to_owned(),
                sdp_url: Some(join(&n.url, "transportfile/")),
                source: "IS-05",
            });
        }
    }
    for (id, e) in index.of_kind(ResKind::Sender) {
        match pos.get(id) {
            Some(&p) => {
                if out[p].label.is_empty() {
                    out[p].label = e.label().to_owned();
                }
            }
            None => {
                let manifest = str_field(&e.data, "manifest_href")
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                pos.insert(id.clone(), out.len());
                out.push(SenderCandidate {
                    id: id.clone(),
                    label: e.label().to_owned(),
                    sdp_url: manifest,
                    source: "IS-04",
                });
            }
        }
    }
    out.sort_by(|a, b| natural_cmp(&a.label, &b.label).then(a.id.cmp(&b.id)));
    out
}

impl App {
    /// Connectable senders, rebuilt only when the tree or index changed.
    fn cached_sender_candidates(&mut self) -> Arc<Vec<SenderCandidate>> {
        let key = (self.tree.generation, self.index.generation);
        if let Some((k, v)) = &self.caches.senders
            && *k == key
        {
            return Arc::clone(v);
        }
        let v = Arc::new(sender_candidates(&self.tree, &self.index));
        self.caches.senders = Some((key, Arc::clone(&v)));
        v
    }

    pub fn is05_ui(&mut self, ui: &mut egui::Ui, ep: &str) {
        let (is_sender, id) = match Role::classify(ep) {
            Role::Is05Endpoint(s, id) => (s, id),
            _ => return,
        };
        let candidates = if is_sender {
            Arc::new(Vec::new())
        } else {
            self.cached_sender_candidates()
        };
        let Some(st) = self.is05.get_mut(ep) else {
            self.actions.push(Action::Is05Refresh(ep.to_owned()));
            ui.spinner();
            return;
        };
        let index = &self.index;
        let actions = &mut self.actions;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                is05_view(ui, ep, is_sender, &id, st, index, &candidates, actions);
            });
    }
}

#[allow(clippy::too_many_arguments)]
fn is05_view(
    ui: &mut egui::Ui,
    ep: &str,
    is_sender: bool,
    id: &str,
    st: &mut Is05State,
    index: &ResourceIndex,
    candidates: &[SenderCandidate],
    actions: &mut Vec<Action>,
) {
    let activate = json!({ "activation": { "mode": "activate_immediate" } });

    // ---- Header -------------------------------------------------------
    ui.horizontal_wrapped(|ui| {
        ui.strong(if is_sender { "Sender" } else { "Receiver" });
        resource_link(ui, index, id, actions);
        ui.weak(RichText::new(id).monospace().small());
        if let Some(t) = &st.transport_type {
            ui.separator();
            ui.label(format!("transport: {}", urn_tail(t)));
        }
        if st.busy > 0 {
            ui.spinner();
        }
        if ui.button("⟳ Refresh").clicked() {
            actions.push(Action::Is05Refresh(ep.to_owned()));
        }
    });
    let active_enabled = st
        .active
        .as_ref()
        .and_then(|a| a.get("master_enable"))
        .and_then(Value::as_bool);
    let active_peer = st.active.as_ref().and_then(|a| {
        str_field(
            a,
            if is_sender {
                "receiver_id"
            } else {
                "sender_id"
            },
        )
        .map(str::to_owned)
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Active state:");
        match active_enabled {
            Some(true) => ui.colored_label(ok_color(ui), RichText::new("● ENABLED").strong()),
            Some(false) => ui.colored_label(
                ui.visuals().weak_text_color(),
                RichText::new("○ disabled").strong(),
            ),
            None => ui.weak("unknown"),
        };
        if let Some(peer) = &active_peer {
            ui.label(if is_sender {
                "→ receiver"
            } else {
                "← sender"
            });
            resource_link(ui, index, peer, actions);
        }
    });

    // ---- Quick actions --------------------------------------------------
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if ui
            .button("Activate staged")
            .on_hover_text("PATCH staged {activation: activate_immediate}")
            .clicked()
        {
            actions.push(Action::Is05Patch(ep.to_owned(), activate.clone()));
        }
        if ui.button("Enable").on_hover_text("master_enable = true, activate now").clicked() {
            actions.push(Action::Is05Patch(
                ep.to_owned(),
                json!({ "master_enable": true, "activation": { "mode": "activate_immediate" } }),
            ));
        }
        if ui.button("Disable").on_hover_text("master_enable = false, activate now").clicked() {
            actions.push(Action::Is05Patch(
                ep.to_owned(),
                json!({ "master_enable": false, "activation": { "mode": "activate_immediate" } }),
            ));
        }
        if !is_sender
            && ui
                .button("Disconnect")
                .on_hover_text("sender_id = null, master_enable = false, activate now")
                .clicked()
        {
            actions.push(Action::Is05Patch(
                ep.to_owned(),
                json!({ "sender_id": null, "master_enable": false, "activation": { "mode": "activate_immediate" } }),
            ));
        }
    });

    // ---- Receiver: connect ---------------------------------------------
    if !is_sender {
        ui.add_space(4.0);
        connect_picker(ui, ep, st, candidates, actions);
    }

    if !st.errors.is_empty() {
        ui.add_space(4.0);
        for (part, e) in &st.errors {
            ui.colored_label(ui.visuals().error_fg_color, format!("{part}: {e}"));
        }
    }

    // ---- Staged vs active ---------------------------------------------
    ui.add_space(6.0);
    ui.heading("Parameters");
    params_grid(ui, ep, is_sender, st, index, actions);

    // ---- Transport file -------------------------------------------------
    let sdp = if is_sender {
        st.transport_file.clone()
    } else {
        st.active
            .as_ref()
            .and_then(|a| a.get("transport_file"))
            .and_then(|t| str_field(t, "data"))
            .map(str::to_owned)
    };
    ui.add_space(6.0);
    egui::CollapsingHeader::new(if is_sender {
        "Transport file (SDP)"
    } else {
        "Active transport file (SDP)"
    })
    .id_salt(("sdp", ep))
    .default_open(true)
    .show(ui, |ui| match &sdp {
        Some(s) => {
            if ui.small_button("Copy").clicked() {
                ui.ctx().copy_text(s.clone());
            }
            ui.add(
                egui::TextEdit::multiline(&mut s.as_str())
                    .code_editor()
                    .desired_width(f32::INFINITY),
            );
        }
        None => {
            ui.weak("none");
        }
    });

    // ---- PATCH editor ---------------------------------------------------
    ui.add_space(6.0);
    egui::CollapsingHeader::new("PATCH staged (JSON editor)")
        .id_salt(("editor", ep))
        .default_open(false)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Load staged").clicked()
                    && let Some(s) = &st.staged
                {
                    st.editor = serde_json::to_string_pretty(&strip_readonly(s)).unwrap_or_default();
                }
                if ui.button("Template: activate").clicked() {
                    st.editor = serde_json::to_string_pretty(&activate).unwrap_or_default();
                }
                if ui.button("Template: scheduled (relative)").clicked() {
                    st.editor = serde_json::to_string_pretty(&json!({
                        "activation": { "mode": "activate_scheduled_relative", "requested_time": "2:0" }
                    }))
                    .unwrap_or_default();
                }
                if ui.button("Template: transport params").clicked() {
                    let legs = st
                        .staged
                        .as_ref()
                        .and_then(|s| s.get("transport_params"))
                        .cloned()
                        .unwrap_or_else(|| json!([{}]));
                    st.editor = serde_json::to_string_pretty(&json!({
                        "transport_params": legs,
                        "activation": { "mode": "activate_immediate" }
                    }))
                    .unwrap_or_default();
                }
            });
            ui.add(
                egui::TextEdit::multiline(&mut st.editor)
                    .code_editor()
                    .desired_rows(12)
                    .desired_width(f32::INFINITY),
            );
            let parsed = serde_json::from_str::<Value>(&st.editor);
            ui.horizontal(|ui| {
                match &parsed {
                    Ok(body) => {
                        if ui.button("PATCH").clicked() {
                            actions.push(Action::Is05Patch(ep.to_owned(), body.clone()));
                        }
                        if ui.button("Open in console").clicked() {
                            actions.push(Action::ToConsole(
                                Method::Patch,
                                join(ep, "staged/"),
                                Some(st.editor.clone()),
                            ));
                        }
                    }
                    Err(e) => {
                        ui.add_enabled(false, egui::Button::new("PATCH"));
                        ui.colored_label(ui.visuals().error_fg_color, format!("invalid JSON: {e}"));
                    }
                }
            });
        });

    if let Some(ex) = &st.last_patch {
        ui.add_space(6.0);
        egui::CollapsingHeader::new(format!("Last PATCH response ({})", ex.status_text()))
            .id_salt(("lastpatch", ep))
            .default_open(ex.error_summary().is_some())
            .show(ui, |ui| exchange_view(ui, ex, None, &format!("patch{ep}")));
    }
}

/// Searchable sender list (virtualised: registries list tens of thousands).
fn connect_picker(
    ui: &mut egui::Ui,
    ep: &str,
    st: &mut Is05State,
    candidates: &[SenderCandidate],
    actions: &mut Vec<Action>,
) {
    let chosen = st
        .connect_sender
        .as_ref()
        .and_then(|s| candidates.iter().find(|c| c.id == *s));
    let header = match chosen {
        Some(c) => format!("Connect to sender: {}", candidate_text(c)),
        None => format!("Connect to sender ({} known)", candidates.len()),
    };
    egui::CollapsingHeader::new(RichText::new(header).strong())
        .id_salt(("connect", ep))
        .default_open(true)
        .show(ui, |ui| {
            if candidates.is_empty() {
                ui.weak("No senders known – connect to the sender's device or a registry.");
                return;
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut st.sender_filter)
                        .hint_text("Search label / id…")
                        .desired_width(260.0),
                );
                let hover = match chosen.and_then(|c| c.sdp_url.as_deref()) {
                    Some(u) => format!("GET SDP from {u}, then PATCH staged with transport_file, master_enable=true, activate immediately"),
                    None => "No SDP available: PATCH sender_id + master_enable only".to_owned(),
                };
                if ui
                    .add_enabled(chosen.is_some(), egui::Button::new("Connect"))
                    .on_hover_text(hover)
                    .clicked()
                    && let Some(c) = chosen
                {
                    actions.push(Action::Is05Connect {
                        receiver: ep.to_owned(),
                        sender_id: c.id.clone(),
                        sdp_url: c.sdp_url.clone(),
                    });
                }
            });
            let filter = st.sender_filter.trim().to_lowercase();
            let shown: Vec<&SenderCandidate> = candidates
                .iter()
                .filter(|c| {
                    filter.is_empty()
                        || c.label.to_lowercase().contains(&filter)
                        || c.id.contains(&filter)
                })
                .collect();
            if shown.len() != candidates.len() {
                ui.weak(format!("{} of {} senders", shown.len(), candidates.len()));
            }
            let row_h = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical()
                .id_salt(("connect_list", ep))
                .max_height(row_h * 8.0)
                .auto_shrink([false, true])
                .show_rows(ui, row_h, shown.len(), |ui, range| {
                    for c in &shown[range] {
                        let selected = st.connect_sender.as_deref() == Some(c.id.as_str());
                        if ui.selectable_label(selected, candidate_text(c)).clicked() {
                            st.connect_sender = Some(c.id.clone());
                        }
                    }
                });
        });
}

fn candidate_text(c: &SenderCandidate) -> String {
    let label = if c.label.is_empty() {
        "(no label)"
    } else {
        c.label.as_str()
    };
    let sdp = if c.sdp_url.is_some() {
        ""
    } else {
        " – no SDP"
    };
    format!("{label}  [{}] {}{sdp}", short_id(&c.id), c.source)
}

/// Remove fields that cannot be PATCHed (activation times are read-only).
fn strip_readonly(staged: &Value) -> Value {
    let mut v = staged.clone();
    if let Some(a) = v.get_mut("activation").and_then(Value::as_object_mut) {
        a.remove("activation_time");
    }
    v
}

fn params_grid(
    ui: &mut egui::Ui,
    ep: &str,
    is_sender: bool,
    st: &Is05State,
    index: &ResourceIndex,
    actions: &mut Vec<Action>,
) {
    let empty = Value::Object(Map::new());
    let staged = st.staged.as_ref().unwrap_or(&empty);
    let active = st.active.as_ref().unwrap_or(&empty);
    let diff_color = ui.visuals().warn_fg_color;
    let peer_key = if is_sender {
        "receiver_id"
    } else {
        "sender_id"
    };

    egui::Grid::new(("params", ep))
        .striped(true)
        .num_columns(4)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            ui.strong("Parameter");
            ui.strong("Staged");
            ui.strong("Active");
            ui.strong("Constraints");
            ui.end_row();

            let row = |ui: &mut egui::Ui,
                       name: &str,
                       s: Option<&Value>,
                       a: Option<&Value>,
                       c: Option<String>| {
                // Staged activation always differs from active once activated.
                let differs = s != a && !name.starts_with("activation.");
                let name_text = RichText::new(name).monospace();
                ui.label(if differs {
                    name_text.color(diff_color)
                } else {
                    name_text
                });
                value_cell(ui, s, differs.then_some(diff_color));
                value_cell(ui, a, None);
                match c {
                    Some(c) => ui.weak(c),
                    None => ui.label(""),
                };
                ui.end_row();
            };

            // Peer id with label lookup
            ui.label(RichText::new(peer_key).monospace());
            for v in [staged.get(peer_key), active.get(peer_key)] {
                match v.and_then(Value::as_str) {
                    Some(id) => resource_link(ui, index, id, actions),
                    None => {
                        ui.weak("null");
                    }
                }
            }
            ui.label("");
            ui.end_row();

            row(
                ui,
                "master_enable",
                staged.get("master_enable"),
                active.get("master_enable"),
                None,
            );
            for k in ["mode", "requested_time", "activation_time"] {
                row(
                    ui,
                    &format!("activation.{k}"),
                    staged.get("activation").and_then(|a| a.get(k)),
                    active.get("activation").and_then(|a| a.get(k)),
                    None,
                );
            }

            let legs_s = staged.get("transport_params").and_then(Value::as_array);
            let legs_a = active.get("transport_params").and_then(Value::as_array);
            let legs_c = st.constraints.as_ref().and_then(Value::as_array);
            let n = legs_s.map_or(0, Vec::len).max(legs_a.map_or(0, Vec::len));
            for leg in 0..n {
                let s = legs_s.and_then(|l| l.get(leg));
                let a = legs_a.and_then(|l| l.get(leg));
                let c = legs_c.and_then(|l| l.get(leg));
                let mut keys: Vec<String> = Vec::new();
                for obj in [s, a].into_iter().flatten() {
                    if let Some(m) = obj.as_object() {
                        for k in m.keys() {
                            if !keys.contains(k) {
                                keys.push(k.clone());
                            }
                        }
                    }
                }
                ui.label(RichText::new(format!("transport_params[{leg}]")).strong());
                ui.end_row();
                for k in keys {
                    let constraint = c.and_then(|c| c.get(&k)).map(describe_constraint);
                    row(
                        ui,
                        &format!("  {k}"),
                        s.and_then(|s| s.get(&k)),
                        a.and_then(|a| a.get(&k)),
                        constraint,
                    );
                }
            }
        });
}

fn value_cell(ui: &mut egui::Ui, v: Option<&Value>, color: Option<Color32>) {
    let text = v.map(compact).unwrap_or_else(|| "—".into());
    let mut rt = RichText::new(text).monospace();
    if let Some(c) = color {
        rt = rt.color(c);
    }
    ui.label(rt);
}
