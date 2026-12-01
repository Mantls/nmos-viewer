//! NMOS Viewer – a graphical debugging tool for AMWA NMOS devices.
//!
//! Browses the IS-04 (Discovery & Registration), IS-05 (Device Connection
//! Management) and IS-08 (Audio Channel Mapping) APIs of a device or
//! registry as a lazily loaded tree.

#![forbid(unsafe_code)]
// No console window for Windows release builds (debug builds keep it for logs).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod http;
mod nmos;
mod tree;
mod ui_bottom;
mod ui_detail;
mod ui_is05;
mod ui_is08;
mod ui_tree;
mod widgets;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("NMOS Viewer")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        "nmos-viewer",
        options,
        Box::new(|cc| {
            let mut app = app::App::new(cc)?;
            // Allow `nmos-viewer <url>...` on the command line.
            for arg in std::env::args().skip(1) {
                app.connect(&arg, None);
            }
            Ok(Box::new(app))
        }),
    )
}
