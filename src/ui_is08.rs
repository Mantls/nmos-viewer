//! IS-08 Channel Mapping view: a crosspoint matrix of output channels
//! (rows) against input channels (columns).
//!
//! Devices can have hundreds of channels per side, i.e. 100 000+
//! crosspoints, so the matrix is a single custom-painted widget that only
//! draws the cells inside the visible viewport (cost per frame is bounded by
//! the window size, not the device size). Row and column headers stay
//! pinned while scrolling.

use std::collections::HashMap;

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use serde_json::{Map, Value, json};

use crate::app::{Action, App, Is08State};
use crate::nmos::{ResourceIndex, str_field};
use crate::widgets::{exchange_view, ok_color};

/// output id → channel index → (input id, input channel), `None` = unroute
type Changes =
    std::collections::BTreeMap<String, std::collections::BTreeMap<usize, Option<(String, usize)>>>;

const CELL: f32 = 18.0;
const HEADER_H: f32 = 36.0;
const NAME_W: f32 = 170.0;
const CH_W: f32 = 50.0;
const ROW_W: f32 = NAME_W + CH_W;

pub struct Io {
    id: String,
    name: String,
    channels: Vec<String>,
    /// For outputs: inputs that may be routed (None = any).
    routable: Option<Vec<Option<String>>>,
    /// IS-04 source / parent reference.
    reference: Option<String>,
}

/// Parsed `io` + `map/active`, cached in [`Is08State`].
pub struct Matrix {
    inputs: Vec<Io>,
    outputs: Vec<Io>,
    /// Column → (input index, channel)
    cols: Vec<(usize, usize)>,
    /// Row → (output index, channel)
    rows: Vec<(usize, usize)>,
    /// First column / row of each input / output.
    col_start: Vec<usize>,
    row_start: Vec<usize>,
    /// Row → active column (None = unrouted or unknown input)
    active: Vec<Option<usize>>,
    /// Output index → allowed input indices (None = any)
    allowed: Vec<Option<Vec<bool>>>,
    row_of: HashMap<(String, usize), usize>,
    col_of: HashMap<(String, usize), usize>,
    activation: Option<String>,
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

impl Matrix {
    fn build(io: &Value, active: Option<&Value>) -> Matrix {
        let inputs = parse_ios(io, "inputs");
        let outputs = parse_ios(io, "outputs");
        let mut cols = Vec::new();
        let mut col_start = Vec::new();
        let mut col_of = HashMap::new();
        for (i, inp) in inputs.iter().enumerate() {
            col_start.push(cols.len());
            for ch in 0..inp.channels.len() {
                col_of.insert((inp.id.clone(), ch), cols.len());
                cols.push((i, ch));
            }
        }
        let input_idx: HashMap<&str, usize> = inputs
            .iter()
            .enumerate()
            .map(|(i, x)| (x.id.as_str(), i))
            .collect();
        let mut rows = Vec::new();
        let mut row_start = Vec::new();
        let mut row_of = HashMap::new();
        let mut active_cols = Vec::new();
        let map = active.and_then(|a| a.get("map"));
        for (o, out) in outputs.iter().enumerate() {
            row_start.push(rows.len());
            for ch in 0..out.channels.len() {
                row_of.insert((out.id.clone(), ch), rows.len());
                rows.push((o, ch));
                let route = map
                    .and_then(|m| m.get(&out.id))
                    .and_then(|m| m.get(ch.to_string()));
                let col = route.and_then(|e| {
                    let input = str_field(e, "input")?.to_owned();
                    let idx = usize::try_from(e.get("channel_index")?.as_u64()?).ok()?;
                    col_of.get(&(input, idx)).copied()
                });
                active_cols.push(col);
            }
        }
        let allowed = outputs
            .iter()
            .map(|out| {
                out.routable.as_ref().map(|r| {
                    let mut v = vec![false; inputs.len()];
                    for id in r.iter().flatten() {
                        if let Some(&i) = input_idx.get(id.as_str()) {
                            v[i] = true;
                        }
                    }
                    v
                })
            })
            .collect();
        let activation = active
            .and_then(|a| a.get("activation"))
            .map(|a| serde_json::to_string(a).unwrap_or_default());
        Matrix {
            inputs,
            outputs,
            cols,
            rows,
            col_start,
            row_start,
            active: active_cols,
            allowed,
            row_of,
            col_of,
            activation,
        }
    }

    fn is_allowed(&self, row: usize, col: usize) -> bool {
        let (o, _) = self.rows[row];
        let (i, _) = self.cols[col];
        self.allowed[o].as_ref().is_none_or(|a| a[i])
    }

    fn input_target(&self, col: usize) -> (String, usize) {
        let (i, ch) = self.cols[col];
        (self.inputs[i].id.clone(), ch)
    }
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
    if st.matrix.is_none() {
        let Some(io) = &st.io else {
            ui.weak("Loading io/ …");
            return;
        };
        st.matrix = Some(Matrix::build(io, st.active.as_ref()));
    }
    let Some(m) = &st.matrix else { return };

    ui.horizontal_wrapped(|ui| {
        ui.weak(format!(
            "{} outputs / {} channels  ×  {} inputs / {} channels",
            m.outputs.len(),
            m.rows.len(),
            m.inputs.len(),
            m.cols.len()
        ));
        if let Some(a) = &m.activation {
            ui.weak(format!("· active map activation: {a}"));
        }
    });
    ui.horizontal(|ui| {
        ui.colored_label(ok_color(ui), "■ routed");
        ui.colored_label(pending_color(ui), "■ pending");
        ui.colored_label(unroute_color(ui), "■ pending unroute");
        ui.weak("· click a crosspoint to route, an active one to unroute");
    });
    if let Some(ex) = &st.last_activation {
        egui::CollapsingHeader::new(format!("Last activation response ({})", ex.status_text()))
            .id_salt(("is08last", base))
            .default_open(false)
            .show(ui, |ui| exchange_view(ui, ex, None, &format!("is08{base}")));
    }
    ui.separator();
    if m.rows.is_empty() || m.cols.is_empty() {
        ui.weak("No inputs or outputs.");
        return;
    }

    // Pending changes by row: Some(col) = route, None = unroute.
    let mut pending: HashMap<usize, Option<usize>> = HashMap::new();
    for (out, chans) in &st.pending {
        for (ch, target) in chans {
            if let Some(&row) = m.row_of.get(&(out.clone(), *ch)) {
                let col = target.as_ref().and_then(|t| m.col_of.get(t).copied());
                pending.insert(row, col);
            }
        }
    }

    let clicked = matrix_widget(ui, base, m, &pending, index);

    if let Some((row, col)) = clicked {
        let (o, ch) = m.rows[row];
        let out_id = m.outputs[o].id.clone();
        let target = if m.active[row] == Some(col) {
            None
        } else {
            Some(m.input_target(col))
        };
        if st.immediate {
            let mut one = Changes::new();
            one.insert(out_id, [(ch, target)].into_iter().collect());
            actions.push(Action::Is08Activate(base.to_owned(), pending_body(&one)));
        } else {
            let e = st.pending.entry(out_id).or_default();
            if e.get(&ch) == Some(&target) {
                e.remove(&ch);
            } else {
                e.insert(ch, target);
            }
        }
    }
}

fn pending_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(200, 150, 30)
    } else {
        Color32::from_rgb(230, 170, 40)
    }
}

fn unroute_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(180, 60, 60)
    } else {
        Color32::from_rgb(230, 110, 110)
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Visible index range `[start, end)` of cells along one axis, given the
/// viewport span in content coordinates and the pinned header size.
fn visible_range(view_min: f32, view_max: f32, header: f32, n: usize) -> (usize, usize) {
    let start = (view_min / CELL).floor().max(0.0) as usize;
    let end = ((view_max - header) / CELL).ceil().max(0.0) as usize + 1;
    (start.min(n), end.min(n))
}

/// Draw the matrix; returns a clicked (row, column).
fn matrix_widget(
    ui: &mut egui::Ui,
    base: &str,
    m: &Matrix,
    pending: &HashMap<usize, Option<usize>>,
    index: &ResourceIndex,
) -> Option<(usize, usize)> {
    let v = ui.visuals().clone();
    let bg = v.panel_fill;
    let cell_a = v.widgets.inactive.bg_fill;
    let cell_b = mix(cell_a, v.text_color(), 0.06);
    let disabled = mix(bg, cell_a, 0.35);
    let routed = ok_color(ui);
    let pend = pending_color(ui);
    let unroute = unroute_color(ui);
    let hover_band = v.selection.bg_fill.gamma_multiply(0.25);
    let grid_line = Stroke::new(1.0, mix(bg, v.text_color(), 0.35));
    let text = v.text_color();
    let weak = v.weak_text_color();
    let font = FontId::proportional(12.0);
    let small = FontId::monospace(10.0);

    let (nr, nc) = (m.rows.len(), m.cols.len());
    let total = Vec2::new(ROW_W + nc as f32 * CELL, HEADER_H + nr as f32 * CELL);
    let mut clicked = None;

    egui::ScrollArea::both()
        .id_salt(("is08matrix", base))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, vp| {
            let (rect, resp) = ui.allocate_exact_size(total, Sense::click());
            let o = rect.min;
            let painter = ui.painter().clone();
            let (c0, c1) = visible_range(vp.min.x, vp.max.x, ROW_W, nc);
            let (r0, r1) = visible_range(vp.min.y, vp.max.y, HEADER_H, nr);

            // Pinned header areas (screen coordinates).
            let left = o.x + vp.min.x;
            let top = o.y + vp.min.y;
            let col_hdr = Rect::from_min_max(
                Pos2::new(left + ROW_W, top),
                Pos2::new(o.x + vp.max.x, top + HEADER_H),
            );
            let row_hdr = Rect::from_min_max(
                Pos2::new(left, top + HEADER_H),
                Pos2::new(left + ROW_W, o.y + vp.max.y),
            );
            let cells_area = Rect::from_min_max(
                Pos2::new(left + ROW_W, top + HEADER_H),
                Pos2::new(o.x + vp.max.x, o.y + vp.max.y),
            );
            let cell_x = |c: usize| o.x + ROW_W + c as f32 * CELL;
            let cell_y = |r: usize| o.y + HEADER_H + r as f32 * CELL;

            // What is under the pointer?
            let mut hover_cell = None;
            let mut hover_col = None;
            let mut hover_row = None;
            if let Some(p) = resp.hover_pos() {
                let c = ((p.x - o.x - ROW_W) / CELL).floor();
                let r = ((p.y - o.y - HEADER_H) / CELL).floor();
                let c = (c >= 0.0 && (c as usize) < nc).then_some(c as usize);
                let r = (r >= 0.0 && (r as usize) < nr).then_some(r as usize);
                if cells_area.contains(p) {
                    if let (Some(r), Some(c)) = (r, c) {
                        hover_cell = Some((r, c));
                    }
                } else if col_hdr.contains(p) {
                    hover_col = c;
                } else if row_hdr.contains(p) {
                    hover_row = r;
                }
            }
            let (hr, hc) = match hover_cell {
                Some((r, c)) => (Some(r), Some(c)),
                None => (hover_row, hover_col),
            };

            // ---- cells (visible only) ----
            let cells_painter = painter.with_clip_rect(cells_area.intersect(painter.clip_rect()));
            for r in r0..r1 {
                let y = cell_y(r);
                let (oi, _) = m.rows[r];
                for c in c0..c1 {
                    let x = cell_x(c);
                    let (ii, _) = m.cols[c];
                    let cr = Rect::from_min_size(Pos2::new(x, y), Vec2::splat(CELL)).shrink(1.0);
                    let is_active = m.active[r] == Some(c);
                    let fill = match pending.get(&r) {
                        Some(Some(pc)) if *pc == c => pend,
                        Some(None) if is_active => unroute,
                        // being re-routed elsewhere: dim the old route
                        Some(_) if is_active => mix(routed, cell_a, 0.6),
                        _ if is_active => routed,
                        _ if !m.is_allowed(r, c) => disabled,
                        _ if (ii + oi) % 2 == 0 => cell_a,
                        _ => cell_b,
                    };
                    cells_painter.rect_filled(cr, 2.0, fill);
                }
            }
            // crosshair
            if let Some(r) = hr {
                let band = Rect::from_min_size(
                    Pos2::new(cells_area.min.x, cell_y(r)),
                    Vec2::new(cells_area.width(), CELL),
                );
                cells_painter.rect_filled(band, 0.0, hover_band);
            }
            if let Some(c) = hc {
                let band = Rect::from_min_size(
                    Pos2::new(cell_x(c), cells_area.min.y),
                    Vec2::new(CELL, cells_area.height()),
                );
                cells_painter.rect_filled(band, 0.0, hover_band);
            }
            if let Some((r, c)) = hover_cell {
                let cr = Rect::from_min_size(Pos2::new(cell_x(c), cell_y(r)), Vec2::splat(CELL));
                cells_painter.rect_stroke(cr, 2.0, Stroke::new(1.5, text), StrokeKind::Inside);
            }
            // group separators
            for &s in m.col_start.iter().skip(1) {
                if (c0..=c1).contains(&s) {
                    cells_painter.vline(cell_x(s), cells_area.y_range(), grid_line);
                }
            }
            for &s in m.row_start.iter().skip(1) {
                if (r0..=r1).contains(&s) {
                    cells_painter.hline(cells_area.x_range(), cell_y(s), grid_line);
                }
            }

            // ---- pinned column header ----
            let hp = painter.with_clip_rect(col_hdr.intersect(painter.clip_rect()));
            hp.rect_filled(col_hdr, 0.0, bg);
            for (i, inp) in m.inputs.iter().enumerate() {
                let start = m.col_start[i];
                let end = start + inp.channels.len();
                if end <= c0 || start >= c1 || inp.channels.is_empty() {
                    continue;
                }
                let group = Rect::from_min_max(
                    Pos2::new(cell_x(start), top),
                    Pos2::new(cell_x(end), top + HEADER_H / 2.0),
                );
                let x = group.min.x.max(col_hdr.min.x) + 3.0;
                hp.with_clip_rect(group.intersect(hp.clip_rect())).text(
                    Pos2::new(x, group.center().y),
                    Align2::LEFT_CENTER,
                    &inp.name,
                    font.clone(),
                    if hc.is_some_and(|c| m.cols[c].0 == i) {
                        text
                    } else {
                        weak
                    },
                );
                hp.vline(cell_x(start), col_hdr.y_range(), grid_line);
            }
            for c in c0..c1 {
                let (i, ch) = m.cols[c];
                let label = &m.inputs[i].channels[ch];
                let pos = Pos2::new(cell_x(c) + CELL / 2.0, top + HEADER_H * 0.75);
                let color = if hc == Some(c) { text } else { weak };
                let cell_clip = Rect::from_center_size(pos, Vec2::new(CELL, HEADER_H / 2.0));
                hp.with_clip_rect(cell_clip.intersect(hp.clip_rect())).text(
                    pos,
                    Align2::CENTER_CENTER,
                    label,
                    small.clone(),
                    color,
                );
            }
            hp.hline(col_hdr.x_range(), col_hdr.max.y - 0.5, grid_line);

            // ---- pinned row header ----
            let rp = painter.with_clip_rect(row_hdr.intersect(painter.clip_rect()));
            rp.rect_filled(row_hdr, 0.0, bg);
            for (oi, out) in m.outputs.iter().enumerate() {
                let start = m.row_start[oi];
                let end = start + out.channels.len();
                if end <= r0 || start >= r1 || out.channels.is_empty() {
                    continue;
                }
                let group = Rect::from_min_max(
                    Pos2::new(left, cell_y(start)),
                    Pos2::new(left + NAME_W, cell_y(end)),
                );
                let y = group.min.y.max(row_hdr.min.y) + CELL / 2.0;
                rp.with_clip_rect(group.intersect(rp.clip_rect())).text(
                    Pos2::new(left + 4.0, y),
                    Align2::LEFT_CENTER,
                    &out.name,
                    font.clone(),
                    if hr.is_some_and(|r| m.rows[r].0 == oi) {
                        text
                    } else {
                        weak
                    },
                );
                rp.hline(row_hdr.x_range(), cell_y(start), grid_line);
            }
            for r in r0..r1 {
                let (oi, ch) = m.rows[r];
                let label = &m.outputs[oi].channels[ch];
                let color = if hr == Some(r) { text } else { weak };
                rp.text(
                    Pos2::new(left + ROW_W - 4.0, cell_y(r) + CELL / 2.0),
                    Align2::RIGHT_CENTER,
                    label,
                    small.clone(),
                    color,
                );
            }
            rp.vline(row_hdr.max.x - 0.5, row_hdr.y_range(), grid_line);

            // ---- corner ----
            let corner = Rect::from_min_size(Pos2::new(left, top), Vec2::new(ROW_W, HEADER_H));
            painter.rect_filled(corner, 0.0, bg);
            painter.text(
                Pos2::new(left + 4.0, top + HEADER_H * 0.25),
                Align2::LEFT_CENTER,
                "Inputs →",
                font.clone(),
                weak,
            );
            painter.text(
                Pos2::new(left + 4.0, top + HEADER_H * 0.75),
                Align2::LEFT_CENTER,
                "Outputs ↓",
                font.clone(),
                weak,
            );

            // ---- interaction (tooltip built only for the hovered cell) ----
            if let Some((r, c)) = hover_cell {
                let resp = resp.on_hover_ui_at_pointer(|ui| {
                    let (oi, och) = m.rows[r];
                    let (ii, ich) = m.cols[c];
                    let (out, inp) = (&m.outputs[oi], &m.inputs[ii]);
                    ui.label(format!(
                        "{} : {}  ←  {} : {}",
                        out.name, out.channels[och], inp.name, inp.channels[ich]
                    ));
                    ui.weak(format!(
                        "{} channel_index {och}  ←  {} channel_index {ich}",
                        out.id, inp.id
                    ));
                    let current = match m.active[r] {
                        Some(ac) => {
                            let (ai, ach) = m.cols[ac];
                            let a = &m.inputs[ai];
                            format!("currently: {} : {}", a.name, a.channels[ach])
                        }
                        None => "currently: unrouted".to_owned(),
                    };
                    ui.weak(current);
                    if !m.is_allowed(r, c) {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            "input not in routable_inputs of this output",
                        );
                    }
                });
                if resp.clicked() && m.is_allowed(r, c) {
                    clicked = Some((r, c));
                }
            } else if let Some(c) = hover_col {
                let (i, ch) = m.cols[c];
                let inp = &m.inputs[i];
                resp.on_hover_ui_at_pointer(|ui| {
                    ui.label(format!(
                        "input {} ({}) channel_index {ch}: {}",
                        inp.name, inp.id, inp.channels[ch]
                    ));
                    if let Some(r) = &inp.reference {
                        ui.weak(format!("parent: {}", index.describe(r)));
                    }
                });
            } else if let Some(r) = hover_row {
                let (oi, ch) = m.rows[r];
                let out = &m.outputs[oi];
                resp.on_hover_ui_at_pointer(|ui| {
                    ui.label(format!(
                        "output {} ({}) channel_index {ch}: {}",
                        out.name, out.id, out.channels[ch]
                    ));
                    if let Some(s) = &out.reference {
                        ui.weak(format!("source: {}", index.describe(s)));
                    }
                });
            }
        });
    clicked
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_matrix() {
        let io = json!({
            "inputs": {
                "a": { "channels": [{"label": "L"}, {"label": "R"}] },
                "b": { "channels": [{"label": "1"}] }
            },
            "outputs": {
                "x": { "channels": [{}, {}], "caps": { "routable_inputs": ["b", null] } },
                "y": { "channels": [{}] }
            }
        });
        let active = json!({ "map": {
            "x": { "0": { "input": "b", "channel_index": 0 }, "1": { "input": null, "channel_index": null } },
            "y": { "0": { "input": "a", "channel_index": 1 } }
        }});
        let m = Matrix::build(&io, Some(&active));
        assert_eq!(m.cols.len(), 3);
        assert_eq!(m.rows.len(), 3);
        assert_eq!(m.active, vec![Some(2), None, Some(1)]);
        assert!(!m.is_allowed(0, 0)); // x may only take b
        assert!(m.is_allowed(0, 2));
        assert!(m.is_allowed(2, 0)); // y: any
        assert_eq!(m.input_target(1), ("a".to_owned(), 1));
    }

    #[test]
    fn visible_cells() {
        assert_eq!(visible_range(0.0, 216.0, HEADER_H, 1000), (0, 11));
        assert_eq!(visible_range(180.0, 396.0, HEADER_H, 1000), (10, 21));
        assert_eq!(visible_range(0.0, 1e6, HEADER_H, 5), (0, 5));
    }
}
