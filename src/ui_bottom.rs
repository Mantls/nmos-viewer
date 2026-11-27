//! Bottom panel: HTTP request log and a free-form request console.

use eframe::egui::{self, RichText};

use crate::app::{App, BottomTab};
use crate::http::Method;
use crate::widgets::{exchange_view, status_color, time_of_day};

impl App {
    pub fn bottom_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.bottom_tab,
                BottomTab::Log,
                format!("Request log ({})", self.log.len()),
            );
            ui.selectable_value(&mut self.bottom_tab, BottomTab::Console, "Console");
        });
        ui.separator();
        match self.bottom_tab {
            BottomTab::Log => self.log_ui(ui),
            BottomTab::Console => self.console_ui(ui),
        }
    }

    fn log_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.log_filter)
                    .hint_text("Filter URL…")
                    .desired_width(240.0),
            );
            ui.checkbox(&mut self.log_errors_only, "Errors only");
            ui.checkbox(&mut self.log_autoscroll, "Follow");
            if ui.button("Clear").clicked() {
                self.log.clear();
                self.log_selected = None;
            }
        });
        let filter = self.log_filter.to_lowercase();
        let rows: Vec<usize> = self
            .log
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                (!self.log_errors_only || e.exchange.error_summary().is_some())
                    && (filter.is_empty()
                        || e.exchange.request.url.to_lowercase().contains(&filter))
            })
            .map(|(i, _)| i)
            .collect();

        let show_detail = self.log_selected.is_some_and(|s| s < self.log.len());
        if show_detail
            && let Some(sel) = self.log_selected
            && let Some(entry) = self.log.get(sel)
        {
            let width = ui.available_width();
            egui::Panel::right("log_detail_panel")
                .resizable(true)
                .default_size(width * 0.5)
                .size_range(200.0..=(width * 0.8).max(250.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("Resend in console").clicked() {
                            self.console.method = entry.exchange.request.method;
                            self.console.url = entry.exchange.request.url.clone();
                            if let Some(b) = &entry.exchange.request.body {
                                self.console.body = b.clone();
                            }
                            self.bottom_tab = BottomTab::Console;
                        }
                        if ui.button("Close").clicked() {
                            self.log_selected = None;
                        }
                    });
                    let pretty = entry
                        .exchange
                        .json()
                        .and_then(|j| serde_json::to_string_pretty(j).ok());
                    egui::ScrollArea::both()
                        .id_salt("log_detail")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            exchange_view(ui, &entry.exchange, pretty.as_deref(), "logdetail");
                        });
                });
        }
        let row_h = ui.spacing().interact_size.y;
        egui::ScrollArea::both()
            .id_salt("log_list")
            .auto_shrink([false, false])
            .stick_to_bottom(self.log_autoscroll)
            .show_rows(ui, row_h, rows.len(), |ui, range| {
                for &i in &rows[range] {
                    let e = &self.log[i];
                    let ex = &e.exchange;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(time_of_day(ex.started)).monospace().small());
                        ui.label(
                            RichText::new(format!("{:>4}", ex.status_text()))
                                .monospace()
                                .color(status_color(ui, ex)),
                        );
                        ui.label(
                            RichText::new(format!("{:<6}", ex.request.method.as_str())).monospace(),
                        );
                        ui.label(
                            RichText::new(format!("{:>7.1}ms", ex.elapsed.as_secs_f64() * 1000.0))
                                .monospace()
                                .small(),
                        );
                        ui.weak(RichText::new(e.purpose).small());
                        let r = ui.selectable_label(
                            self.log_selected == Some(i),
                            RichText::new(&ex.request.url).monospace(),
                        );
                        if r.clicked() {
                            self.log_selected = if self.log_selected == Some(i) {
                                None
                            } else {
                                Some(i)
                            };
                        }
                        if let Some(err) = ex.error_summary() {
                            r.on_hover_text(err);
                        }
                    });
                }
            });
    }

    fn console_ui(&mut self, ui: &mut egui::Ui) {
        let mut send = false;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("console_method")
                .selected_text(self.console.method.as_str())
                .width(80.0)
                .show_ui(ui, |ui| {
                    for m in Method::ALL {
                        ui.selectable_value(&mut self.console.method, m, m.as_str());
                    }
                });
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.console.url)
                    .hint_text("http://host:port/x-nmos/…")
                    .code_editor()
                    .desired_width(ui.available_width() - 80.0),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                send = true;
            }
            if ui
                .add_enabled(!self.console.busy, egui::Button::new("Send"))
                .clicked()
            {
                send = true;
            }
            if self.console.busy {
                ui.spinner();
            }
        });
        if send {
            self.send_console();
        }
        ui.columns(2, |cols| {
            cols[0].label("Request body (JSON)");
            egui::ScrollArea::vertical()
                .id_salt("console_body")
                .auto_shrink([false, false])
                .show(&mut cols[0], |ui| {
                    ui.add_enabled(
                        self.console.method.has_body(),
                        egui::TextEdit::multiline(&mut self.console.body)
                            .code_editor()
                            .desired_rows(8)
                            .desired_width(f32::INFINITY),
                    );
                });
            cols[1].label("Response");
            egui::ScrollArea::both()
                .id_salt("console_resp")
                .auto_shrink([false, false])
                .show(&mut cols[1], |ui| match &self.console.last {
                    Some(ex) => {
                        let pretty = ex.json().and_then(|j| serde_json::to_string_pretty(j).ok());
                        exchange_view(ui, ex, pretty.as_deref(), "console");
                    }
                    None => {
                        ui.weak("No request sent yet.");
                    }
                });
        });
    }
}
