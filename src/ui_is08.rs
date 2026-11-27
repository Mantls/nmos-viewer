//! IS-08 Channel Mapping view: a crosspoint matrix of output channels
//! (rows) against input channels (columns).

use eframe::egui::{self, Color32, RichText, Vec2};
use serde_json::{Map, Value, json};

use crate::app::{Action, App, Is08State};
use crate::nmos::{ResourceIndex, str_field};
use crate::widgets::{exchange_view, ok_color, resource_link};

/// output id → channel index → (input id, input channel), `None` = unroute
type Changes =
    std::collections::BTreeMap<String, std::collections::BTreeMap<usize, Option<(String, usize)>>>;

struct Io {
    id: String,
    name: String,
    channels: Vec<String>,
    /// For outputs: inputs that may be routed (None = any).
    routable: Option<Vec<Option<String>>>,
    /// IS-04 source / parent reference.
    reference: Option<String>,
}

fn parse_ios(io: &Value, key: &str) -> Vec<Io> {
    let Some(map) = io.get(key).and_then(Value::as_object) else {
        return Vec::new();
    };
    map.iter()
        .map(|(id, v)| {
            let name = v
                .get("properties")
                .and_then(|p| str_field(p, "name"))
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_owned();
            let channels = v
                .get("channels")
                .and_then(Value::as_array)
                .map(|chs| {
                    chs.iter()
                        .enumerate()
                        .map(|(i, c)| {
                            str_field(c, "label")
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .unwrap_or_else(|| i.to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();
            let routable = v
                .get("caps")
                .and_then(|c| c.get("routable_inputs"))
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|x| x.as_str().map(str::to_owned)).collect());
            let reference = str_field(v, "source_id").map(str::to_owned).or_else(|| {
                v.get("parent")
                    .and_then(|p| str_field(p, "id"))
                    .map(str::to_owned)
            });
            Io {
                id: id.clone(),
                name,
                channels,
                routable,
                reference,
            }
        })
        .collect()
}

/// Active route of an output channel: (input id, input channel).
fn route_of(active: Option<&Value>, out: &str, ch: usize) -> Option<(String, usize)> {
    let e = active?.get("map")?.get(out)?.get(ch.to_string())?;
    let input = str_field(e, "input")?.to_owned();
    let idx = e.get("channel_index")?.as_u64()? as usize;
    Some((input, idx))
}

impl App {
    pub fn is08_ui(&mut self, ui: &mut egui::Ui, base: &str) {
        let Some(st) = self.is08.get_mut(base) else {
            self.actions.push(Action::Is08Refresh(base.to_owned()));
            ui.spinner();
            return;
        };
        let index = &self.index;
        let actions = &mut self.actions;
        is08_view(ui, base, st, index, actions);
    }
}

fn is08_view(
    ui: &mut egui::Ui,
    base: &str,
    st: &mut Is08State,
    index: &ResourceIndex,
    actions: &mut Vec<Action>,
) {
    ui.horizontal_wrapped(|ui| {
        if ui.button("⟳ Refresh").clicked() {
            actions.push(Action::Is08Refresh(base.to_owned()));
        }
        if st.busy > 0 {
            ui.spinner();
        }
        ui.checkbox(&mut st.immediate, "Activate immediately on click");
        let n_pending: usize = st.pending.values().map(|m| m.len()).sum();
        if n_pending > 0 {
            if ui
                .button(RichText::new(format!("Activate {n_pending} change(s)")).strong())
                .clicked()
            {
                actions.push(Action::Is08Activate(
                    base.to_owned(),
                    pending_body(&st.pending),
                ));
            }
            if ui.button("Discard").clicked() {
                st.pending.clear();
            }
        }
    });
    for (part, e) in &st.errors {
        ui.colored_label(ui.visuals().error_fg_color, format!("{part}: {e}"));
    }
    let Some(io) = st.io.clone() else {
        ui.weak("Loading io/ …");
        return;
    };
    let inputs = parse_ios(&io, "inputs");
    let outputs = parse_ios(&io, "outputs");
    if inputs.is_empty() || outputs.is_empty() {
        ui.weak("No inputs or outputs.");
    }
    let active = st.active.clone();
    if let Some(act) = active.as_ref().and_then(|a| a.get("activation")) {
        ui.weak(format!(
            "Active map activation: {}",
            serde_json::to_string(act).unwrap_or_default()
        ));
    }
    ui.weak("Rows: output channels · Columns: input channels · click a crosspoint to route, click an active one to unroute.");
    ui.separator();

    let dark = ui.visuals().dark_mode;
    let routed_fill = if dark {
        Color32::from_rgb(40, 150, 60)
    } else {
        Color32::from_rgb(90, 200, 110)
    };
    let pending_fill = if dark {
        Color32::from_rgb(170, 130, 20)
    } else {
        Color32::from_rgb(240, 200, 80)
    };
    let unroute_fill = if dark {
        Color32::from_rgb(150, 50, 50)
    } else {
        Color32::from_rgb(240, 130, 130)
    };
    let cell = Vec2::new(22.0, 18.0);

    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new(("is08", base))
                .spacing([2.0, 2.0])
                .show(ui, |ui| {
                    // Header row 1: input names
                    ui.label("");
                    ui.label("");
                    for inp in &inputs {
                        for (k, _) in inp.channels.iter().enumerate() {
                            if k == 0 {
                                let r =
                                    ui.label(RichText::new(short(&inp.name, 6)).small().strong());
                                let mut tip = format!("input {} ({})", inp.name, inp.id);
                                if let Some(r) = &inp.reference {
                                    tip.push_str(&format!("\nparent: {}", index.describe(r)));
                                }
                                r.on_hover_text(tip);
                            } else {
                                ui.label("");
                            }
                        }
                    }
                    ui.end_row();
                    // Header row 2: channel labels
                    ui.label(RichText::new("Output").strong());
                    ui.label(RichText::new("Ch").strong());
                    for inp in &inputs {
                        for (k, label) in inp.channels.iter().enumerate() {
                            ui.label(RichText::new(short(label, 3)).small().monospace())
                                .on_hover_text(format!("{} ch {k}: {label}", inp.name));
                        }
                    }
                    ui.end_row();

                    for out in &outputs {
                        for (ch, ch_label) in out.channels.iter().enumerate() {
                            if ch == 0 {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&out.name).strong())
                                        .on_hover_text(format!("output {}", out.id));
                                    if let Some(src) = &out.reference {
                                        resource_link(ui, index, src, actions);
                                    }
                                });
                            } else {
                                ui.label("");
                            }
                            ui.label(RichText::new(ch_label).monospace().small());
                            let current = route_of(active.as_ref(), &out.id, ch);
                            let pending = st.pending.get(&out.id).and_then(|m| m.get(&ch)).cloned();
                            for inp in &inputs {
                                let allowed = out.routable.as_ref().is_none_or(|r| {
                                    r.iter().any(|x| x.as_deref() == Some(inp.id.as_str()))
                                });
                                for k in 0..inp.channels.len() {
                                    let here = Some((inp.id.clone(), k));
                                    let is_active = current == here;
                                    let is_pending = pending.as_ref() == Some(&here);
                                    let is_unroute = is_active && matches!(pending, Some(None));
                                    let (text, fill) = if is_unroute {
                                        ("✕", Some(unroute_fill))
                                    } else if is_pending {
                                        ("◐", Some(pending_fill))
                                    } else if is_active && pending.is_none() {
                                        ("●", Some(routed_fill))
                                    } else if is_active {
                                        ("●", None)
                                    } else {
                                        ("", None)
                                    };
                                    let mut b = egui::Button::new(RichText::new(text).small())
                                        .min_size(cell);
                                    if let Some(f) = fill {
                                        b = b.fill(f);
                                    }
                                    let resp = ui
                                        .add_enabled(allowed, b)
                                        .on_hover_text(format!(
                                            "{} ch {ch} ({ch_label})  ←  {} ch {k} ({})",
                                            out.name, inp.name, inp.channels[k]
                                        ))
                                        .on_disabled_hover_text(
                                            "input not routable to this output",
                                        );
                                    if resp.clicked() {
                                        let target = if is_active { None } else { here.clone() };
                                        if st.immediate {
                                            let mut one = std::collections::BTreeMap::new();
                                            one.insert(
                                                out.id.clone(),
                                                [(ch, target)].into_iter().collect(),
                                            );
                                            actions.push(Action::Is08Activate(
                                                base.to_owned(),
                                                pending_body(&one),
                                            ));
                                        } else {
                                            let m = st.pending.entry(out.id.clone()).or_default();
                                            if m.get(&ch) == Some(&target) {
                                                m.remove(&ch);
                                            } else {
                                                m.insert(ch, target);
                                            }
                                        }
                                    }
                                }
                            }
                            ui.end_row();
                        }
                    }
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.colored_label(ok_color(ui), "● routed");
                ui.label("◐ pending");
                ui.label("✕ pending unroute");
            });
            if let Some(ex) = &st.last_activation {
                egui::CollapsingHeader::new(format!(
                    "Last activation response ({})",
                    ex.status_text()
                ))
                .id_salt(("is08last", base))
                .default_open(ex.error_summary().is_some())
                .show(ui, |ui| exchange_view(ui, ex, None, &format!("is08{base}")));
            }
        });
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(n).collect();
        t.push('…');
        t
    }
}

/// Build a `map/activations` POST body for the given changes.
fn pending_body(pending: &Changes) -> Value {
    let mut action = Map::new();
    for (out, chans) in pending {
        let mut m = Map::new();
        for (ch, target) in chans {
            let v = match target {
                Some((input, idx)) => json!({ "input": input, "channel_index": idx }),
                None => json!({ "input": null, "channel_index": null }),
            };
            m.insert(ch.to_string(), v);
        }
        if !m.is_empty() {
            action.insert(out.clone(), Value::Object(m));
        }
    }
    json!({
        "activation": { "mode": "activate_immediate" },
        "action": action,
    })
}
