#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod download;
mod folders;
mod models;
mod persistence;
mod queue;
mod ui;
mod window;

use eframe::egui;

fn main() -> eframe::Result {
    let startup = folders::data_dir()
        .ok_or(persistence::Fault(
            "Cannot locate Windows Local AppData. Check your Windows profile.",
        ))
        .and_then(persistence::Journal::start);
    let prefs = startup
        .as_ref()
        .map(|(j, _)| j.prefs.clone())
        .unwrap_or_default();
    let fonts = ui::theme::fonts();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(prefs.size.unwrap_or([1200.0, 750.0]))
            .with_maximized(prefs.maximized)
            .with_min_inner_size([900.0, 600.0])
            .with_resizable(true)
            .with_icon(ui::window_icon()),
        renderer: eframe::Renderer::Glow,
        centered: false,
        window_builder: Some(Box::new(move |b| {
            window::fit_to_work_area(b, prefs.position)
        })),
        ..Default::default()
    };
    eframe::run_native(
        "Ethoria",
        options,
        Box::new(move |cc| Ok(Box::new(app::Ethoria::new(&cc.egui_ctx, fonts, startup)))),
    )
}
