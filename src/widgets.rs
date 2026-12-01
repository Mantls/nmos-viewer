//! Reusable UI pieces: JSON property tree, raw exchange view, badges.

use eframe::egui::{self, Color32, RichText};
use serde_json::Value;

use crate::app::Action;
use crate::http::{Exchange, Method};
use crate::nmos::{ResKind, ResourceIndex, looks_like_uuid};

pub fn badge_color(text: &str, dark: bool) -> Color32 {
    let (d, l) = match text {
        "TX" | "OUT" => (
            Color32::from_rgb(255, 170, 80),
            Color32::from_rgb(190, 100, 0),
        ),
        "RX" | "IN" => (
            Color32::from_rgb(110, 190, 255),
            Color32::from_rgb(0, 100, 190),
        ),
        "NODE" | "NMOS" => (
            Color32::from_rgb(200, 160, 255),
            Color32::from_rgb(120, 60, 190),
        ),
        "DEV" => (
            Color32::from_rgb(160, 220, 160),
            Color32::from_rgb(40, 130, 40),
        ),
        "SRC" | "FLOW" => (
            Color32::from_rgb(230, 210, 120),
            Color32::from_rgb(140, 110, 0),
        ),
        "IS-04" | "IS-05" | "IS-08" => (
            Color32::from_rgb(120, 220, 220),
            Color32::from_rgb(0, 120, 120),
        ),
        _ => (Color32::GRAY, Color32::DARK_GRAY),
    };
    if dark { d } else { l }
}

pub fn badge(ui: &mut egui::Ui, text: &str) {
    let dark = ui.visuals().dark_mode;
    ui.label(
        RichText::new(text)
            .monospace()
            .small()
            .strong()
            .color(badge_color(text, dark)),
    );
}

pub fn ok_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(100, 220, 100)
    } else {
        Color32::from_rgb(0, 140, 0)
    }
}

pub fn warn_color(ui: &egui::Ui) -> Color32 {
    ui.visuals().warn_fg_color
}

pub fn status_color(ui: &egui::Ui, ex: &Exchange) -> Color32 {
    match &ex.result {
        Err(_) => ui.visuals().error_fg_color,
        Ok(r) if r.status >= 400 => ui.visuals().error_fg_color,
        Ok(r) if r.status >= 300 => warn_color(ui),
        Ok(_) => ok_color(ui),
    }
}

/// Context handed through the recursive JSON view.
pub struct JsonCtx<'a> {
    pub index: &'a ResourceIndex,
    pub actions: &'a mut Vec<Action>,
    /// Tree node being shown (no self links).
    pub current: Option<usize>,
}

/// Containers with more entries than this are shown in collapsed groups
/// ("[0 … 99]", "[100 … 199]", …) so that opening a device with 20 000
/// receiver ids does not lay out 20 000 rows every frame.
const CHUNK: usize = 100;

/// Text bodies longer than this are cut for display (copy gets everything).
pub const MAX_SHOWN: usize = 256 * 1024;

/// Prefix of `s` that is cheap to lay out, and whether it was cut.
pub fn truncate_for_display(s: &str) -> (&str, bool) {
    if s.len() <= MAX_SHOWN {
        (s, false)
    } else {
        (&s[..s.floor_char_boundary(MAX_SHOWN)], true)
    }
}

fn container_len(v: &Value) -> usize {
    match v {
        Value::Object(m) => m.len(),
        Value::Array(a) => a.len(),
        _ => 0,
    }
}

/// Render entries `range` of a container.
fn container_entries(
    ui: &mut egui::Ui,
    v: &Value,
    range: std::ops::Range<usize>,
    path: &str,
    depth: usize,
    ctx: &mut JsonCtx<'_>,
) {
    let len = range.len();
    match v {
        Value::Object(m) => {
            for (k, c) in m.iter().skip(range.start).take(len) {
                json_entry(ui, k, c, &format!("{path}/{k}"), depth, ctx);
            }
        }
        Value::Array(a) => {
            for (i, c) in a.iter().enumerate().skip(range.start).take(len) {
                json_entry(ui, &format!("[{i}]"), c, &format!("{path}/{i}"), depth, ctx);
            }
        }
        _ => {}
    }
}

/// Entries of a container, grouped into chunks when it is large.
fn container_body(ui: &mut egui::Ui, v: &Value, path: &str, depth: usize, ctx: &mut JsonCtx<'_>) {
    let len = container_len(v);
    if len <= CHUNK {
        container_entries(ui, v, 0..len, path, depth, ctx);
        return;
    }
    for start in (0..len).step_by(CHUNK) {
        let end = (start + CHUNK).min(len);
        egui::CollapsingHeader::new(RichText::new(format!("[{start} … {}]", end - 1)).weak())
            .id_salt(format!("{path}#{start}"))
            .default_open(false)
            .show(ui, |ui| {
                container_entries(ui, v, start..end, path, depth, ctx)
            });
    }
}

/// Ember-style collapsible property tree.
pub fn json_tree(ui: &mut egui::Ui, value: &Value, id_salt: &str, ctx: &mut JsonCtx<'_>) {
    match value {
        Value::Object(map) if map.is_empty() => {
            ui.weak("{} (empty object)");
        }
        Value::Array(items) if items.is_empty() => {
            ui.weak("[] (empty array)");
        }
        Value::Object(_) | Value::Array(_) => container_body(ui, value, id_salt, 0, ctx),
        other => {
            ui.horizontal_wrapped(|ui| leaf_value(ui, "", other, ctx));
        }
    }
}

fn summary(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let hint = ["label", "name", "id"]
                .iter()
                .find_map(|k| m.get(*k).and_then(Value::as_str))
                .map(|s| format!("  {s}"))
                .unwrap_or_default();
            format!("{{{}}}{hint}", m.len())
        }
        Value::Array(a) => format!("[{}]", a.len()),
        _ => String::new(),
    }
}

fn json_entry(
    ui: &mut egui::Ui,
    key: &str,
    v: &Value,
    path: &str,
    depth: usize,
    ctx: &mut JsonCtx<'_>,
) {
    let len = container_len(v);
    if len > 0 {
        let header = RichText::new(format!("{key}  {}", summary(v)));
        let small = match v {
            Value::Object(_) => len <= 12,
            _ => len <= 4,
        };
        egui::CollapsingHeader::new(header)
            .id_salt(path)
            .default_open(len <= CHUNK && (depth < 1 || (depth < 3 && small)))
            .show(ui, |ui| container_body(ui, v, path, depth + 1, ctx));
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(ui.spacing().indent);
            leaf_value(ui, key, v, ctx);
        });
    }
}

fn leaf_value(ui: &mut egui::Ui, key: &str, v: &Value, ctx: &mut JsonCtx<'_>) {
    let dark = ui.visuals().dark_mode;
    if !key.is_empty() {
        ui.label(RichText::new(format!("{key}:")).strong());
    }
    let (text, color) = match v {
        Value::String(s) => (
            format!("\"{s}\""),
            if dark {
                Color32::from_rgb(206, 145, 120)
            } else {
                Color32::from_rgb(163, 21, 21)
            },
        ),
        Value::Number(n) => (
            n.to_string(),
            if dark {
                Color32::from_rgb(181, 206, 168)
            } else {
                Color32::from_rgb(9, 134, 88)
            },
        ),
        Value::Bool(b) => (
            b.to_string(),
            if dark {
                Color32::from_rgb(86, 156, 214)
            } else {
                Color32::from_rgb(0, 0, 255)
            },
        ),
        Value::Null => ("null".into(), ui.visuals().weak_text_color()),
        Value::Object(_) => ("{}".into(), ui.visuals().weak_text_color()),
        Value::Array(_) => ("[]".into(), ui.visuals().weak_text_color()),
    };
    let resp = ui.add(
        egui::Label::new(RichText::new(&text).monospace().color(color)).sense(egui::Sense::click()),
    );
    let plain = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    resp.context_menu(|ui| {
        if ui.button("Copy value").clicked() {
            ui.ctx().copy_text(plain.clone());
            ui.close();
        }
    });
    if let Value::String(s) = v {
        if looks_like_uuid(s)
            && let Some(e) = ctx.index.get(s)
            && ctx.current != Some(e.node)
        {
            let label = if e.label().is_empty() {
                "→"
            } else {
                e.label()
            };
            if ui
                .link(format!("→ {} {label}", e.kind.badge()))
                .on_hover_text(format!("Go to {} {s}", e.kind.name()))
                .clicked()
            {
                ctx.actions.push(Action::Select(e.node));
            }
        }
        if s.starts_with("http://") || s.starts_with("https://") {
            if ui
                .small_button("GET")
                .on_hover_text("Open in the request console")
                .clicked()
            {
                ctx.actions
                    .push(Action::ToConsole(Method::Get, s.clone(), None));
            }
            if ui
                .small_button("Go")
                .on_hover_text("Select in tree (if loaded)")
                .clicked()
            {
                ctx.actions.push(Action::SelectUrl(s.clone()));
            }
        }
    }
}

/// Request/response details with headers and body. `pretty_body`
/// overrides the body text; by default the reply's cached pretty JSON is used.
pub fn exchange_view(ui: &mut egui::Ui, ex: &Exchange, pretty_body: Option<&str>, id_salt: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(ex.request.method.as_str())
                .strong()
                .monospace(),
        );
        ui.label(RichText::new(&ex.request.url).monospace());
        if ui.small_button("📋").on_hover_text("Copy URL").clicked() {
            ui.ctx().copy_text(ex.request.url.clone());
        }
    });
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Status {}", ex.status_text()))
                .strong()
                .color(status_color(ui, ex)),
        );
        ui.label(format!("{:.1} ms", ex.elapsed.as_secs_f64() * 1000.0));
        ui.label(crate::widgets::time_of_day(ex.started));
        if let Ok(r) = &ex.result {
            ui.label(format_bytes(r.body.len()));
            if r.pages > 1 {
                ui.label(format!("{} pages merged", r.pages))
                    .on_hover_text("IS-04 Query API paging was followed to fetch every resource");
            }
            ui.weak(r.content_type());
        }
    });
    if let Some(body) = &ex.request.body {
        egui::CollapsingHeader::new("Request body")
            .id_salt(format!("{id_salt}/reqbody"))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut body.as_str())
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            });
    }
    match &ex.result {
        Err(e) => {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        Ok(r) => {
            egui::CollapsingHeader::new(format!("Response headers ({})", r.headers.len()))
                .id_salt(format!("{id_salt}/headers"))
                .show(ui, |ui| {
                    egui::Grid::new(format!("{id_salt}/hgrid"))
                        .striped(true)
                        .show(ui, |ui| {
                            for (k, v) in &r.headers {
                                ui.label(RichText::new(k).monospace().strong());
                                ui.label(RichText::new(v).monospace());
                                ui.end_row();
                            }
                        });
                });
            let body = pretty_body.unwrap_or_else(|| r.pretty());
            let (shown, cut) = truncate_for_display(body);
            ui.horizontal(|ui| {
                ui.strong("Response body");
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(body.to_owned());
                }
                if cut {
                    ui.weak(format!(
                        "showing the first {} of {} (Copy gets everything)",
                        format_bytes(shown.len()),
                        format_bytes(body.len())
                    ));
                }
            });
            ui.add(
                egui::TextEdit::multiline(&mut &*shown)
                    .code_editor()
                    .desired_width(f32::INFINITY),
            );
        }
    }
}

pub fn format_bytes(n: usize) -> String {
    match n {
        n if n >= 1 << 20 => format!("{:.1} MiB", n as f64 / f64::from(1u32 << 20)),
        n if n >= 1 << 10 => format!("{:.1} KiB", n as f64 / 1024.0),
        n => format!("{n} bytes"),
    }
}

/// UTC wall clock time of day.
pub fn time_of_day(t: std::time::SystemTime) -> String {
    let d = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() % 86_400;
    format!(
        "{:02}:{:02}:{:02}.{:03}Z",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60,
        d.subsec_millis()
    )
}

/// Link to a resource in the index; falls back to the plain id.
pub fn resource_link(
    ui: &mut egui::Ui,
    index: &ResourceIndex,
    id: &str,
    actions: &mut Vec<Action>,
) {
    match index.get(id) {
        Some(e) => {
            let text = if e.label().is_empty() {
                id.to_owned()
            } else {
                e.label().to_owned()
            };
            if ui.link(text).on_hover_text(id).clicked() {
                actions.push(Action::Select(e.node));
            }
        }
        None if id.is_empty() => {
            ui.weak("—");
        }
        None => {
            ui.label(RichText::new(crate::nmos::short_id(id)).monospace())
                .on_hover_text(id);
        }
    }
}

pub fn kind_badge(ui: &mut egui::Ui, kind: ResKind) {
    badge(ui, kind.badge());
}
