#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod download;
mod folders;
mod models;
mod ui;
mod window;

use eframe::egui;

fn main() -> eframe::Result {
    let fonts = ui::theme::fonts();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 750.0])
            .with_min_inner_size([900.0, 600.0])
            .with_resizable(true)
            .with_icon(ui::window_icon()),
        renderer: eframe::Renderer::Glow,
        centered: true,
        window_builder: Some(Box::new(window::fit_to_work_area)),
        ..Default::default()
    };
    eframe::run_native(
        "Ethoria",
        options,
        Box::new(move |cc| Ok(Box::new(app::Ethoria::new(&cc.egui_ctx, fonts)))),
    )
}
