//! The default eframe centering calculation uses the full screen and
//! client size. Account for the taskbar and native frame on primary display.
use eframe::egui::{self, Vec2, pos2, vec2};
use windows_sys::Win32::{
    Foundation::RECT,
    UI::{
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem},
        WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW, WS_OVERLAPPEDWINDOW},
    },
};

pub fn fit_to_work_area(builder: egui::ViewportBuilder) -> egui::ViewportBuilder {
    let mut work = RECT::default();
    let mut frame = RECT::default();
    // SAFETY: winit has initialized DPI awareness at this point. These calls
    // only read display information and write to valid stack-allocated RECTs.
    let dpi = unsafe {
        let dpi = GetDpiForSystem();
        if dpi == 0
            || SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut work).cast(), 0) == 0
            || AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, 0, 0, dpi) == 0
        {
            return builder;
        }
        dpi
    };
    let scale = dpi as f32 / 96.;
    let dimensions = |r: RECT| vec2((r.right - r.left) as f32, (r.bottom - r.top) as f32) / scale;
    let origin = pos2(work.left as f32 / scale, work.top as f32 / scale);
    let room = dimensions(work) - dimensions(frame);
    fit(builder, origin, room)
}

fn fit(builder: egui::ViewportBuilder, origin: egui::Pos2, room: Vec2) -> egui::ViewportBuilder {
    let Some(preferred) = builder.inner_size else {
        return builder;
    };
    let min = builder.min_inner_size.unwrap_or_default();
    if room.x < min.x || room.y < min.y {
        return builder.with_maximized(true);
    }
    let size = preferred.min(room.floor());
    builder
        .with_inner_size(size)
        .with_position(origin + (room - size) * 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stays_inside_work_area_at_multiple_display_scales() {
        for scale in [1., 1.25, 1.5] {
            let room = vec2(1920., 1032.) / scale - vec2(16., 39.);
            let builder = egui::ViewportBuilder::default()
                .with_inner_size([1200., 750.])
                .with_min_inner_size([900., 600.]);
            let origin = pos2(0., 10.);
            let result = fit(builder, origin, room);
            let size = result.inner_size.unwrap();
            let offset = result.position.unwrap() - origin;
            assert!(offset.x >= 0. && offset.y >= 0.);
            assert!(offset.x + size.x <= room.x && offset.y + size.y <= room.y);
            if scale == 1. {
                assert_eq!(size, vec2(1200., 750.));
            }
        }
    }
}
