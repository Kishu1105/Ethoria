use eframe::egui::{Align2, Rect, Stroke, Theme, Ui, pos2, vec2};

use super::{
    components,
    icons::{self, Icon},
    theme::{self, CONTROL, INSET, Palette, RADIUS},
};
use crate::{app::AppState, models::Category};

pub fn category_icon(category: Category) -> Icon {
    match category {
        Category::All => Icon::Grid,
        Category::Active => Icon::Download,
        Category::Queued => Icon::Queue,
        Category::Paused => Icon::Pause,
        Category::Completed => Icon::Check,
        Category::Software => Icon::Box,
        Category::Archives => Icon::Archive,
        Category::Zip => Icon::Zip,
        Category::Videos => Icon::Video,
        Category::Documents => Icon::Document,
    }
}

pub fn show(ui: &mut Ui, bounds: Rect, state: &mut AppState, colors: Palette) {
    let p = ui.painter();
    p.rect_filled(bounds, 0, colors.base);
    p.line_segment(
        [bounds.right_top(), bounds.right_bottom()],
        Stroke::new(1., colors.line),
    );
    let left = bounds.left() + INSET;
    let width = bounds.width() - 2. * INSET;
    let bottom = bounds.bottom() - CONTROL - 20.;
    let brand = bounds.min + vec2(38., 49.);
    icons::logo(p, brand, 3.9, colors.text);
    p.text(
        brand + vec2(26., 0.),
        Align2::LEFT_CENTER,
        "Ethoria",
        theme::strong(theme::BRAND),
        colors.text,
    );

    let counts = state.counts();
    let settings = Rect::from_min_size(pos2(left, bottom - 48.), vec2(width, 36.));
    let response = components::button(ui, settings, "Settings", colors);
    if response.hovered() {
        p.rect_filled(settings, RADIUS, colors.hover);
    }
    Icon::Gear.paint(p, settings.left_center() + vec2(18., 0.), colors.secondary);
    p.text(
        settings.left_center() + vec2(38., 0.),
        Align2::LEFT_CENTER,
        "Settings",
        theme::BODY,
        colors.secondary,
    );
    if response.clicked() {
        state.settings = true;
    }
    let nav = Rect::from_min_max(
        pos2(left, bounds.top() + 84.),
        pos2(left + width, settings.top() - 8.),
    );
    let pitch = ((nav.height() - 64.) / 10.).clamp(32., 38.);
    let mut child = ui.new_child(eframe::egui::UiBuilder::new().max_rect(nav));
    child.set_clip_rect(nav);
    eframe::egui::ScrollArea::vertical()
        .id_salt("categories")
        .show(&mut child, |ui| {
            ui.set_min_height(pitch * 10. + 64.);
            let p = ui.painter();
            let mut y = ui.max_rect().top() + 10.;
            for (title, items) in [
                ("LIBRARY", Category::LIBRARY.as_slice()),
                ("FILE TYPES", Category::FILE_TYPES.as_slice()),
            ] {
                p.text(
                    pos2(left + 12., y),
                    Align2::LEFT_CENTER,
                    title,
                    theme::CAPTION,
                    colors.muted,
                );
                y += 20.;
                for &category in items {
                    let row = Rect::from_min_size(pos2(left, y), vec2(width, pitch - 3.));
                    let response = components::button(ui, row, category.label(), colors);
                    if response.clicked() {
                        state.category = category;
                    }
                    let selected = state.category == category;
                    let color = if selected {
                        p.rect_filled(row, RADIUS, colors.selected);

                        colors.text
                    } else if response.hovered() {
                        p.rect_filled(row, RADIUS, colors.hover);
                        colors.text
                    } else {
                        colors.secondary
                    };
                    let count = match category {
                        Category::All => Some(counts.total),
                        Category::Active => Some(counts.active),
                        Category::Queued => Some(state.library.schedule.len()),
                        Category::Paused => Some(counts.paused),
                        Category::Completed => Some(counts.completed),
                        _ => None,
                    };
                    if let Some(count) = count {
                        p.text(
                            row.right_center() - vec2(8., 0.),
                            Align2::RIGHT_CENTER,
                            count,
                            theme::CAPTION,
                            if selected { colors.text } else { colors.muted },
                        );
                    } else if selected {
                        p.circle_filled(row.right_center() - vec2(15., 0.), 2.4, colors.text);
                    }
                    category_icon(category).paint(p, row.left_center() + vec2(18., 0.), color);
                    let font = if selected {
                        theme::strong(14.)
                    } else {
                        theme::SMALL
                    };
                    p.text(
                        row.left_center() + vec2(38., 0.),
                        Align2::LEFT_CENTER,
                        category.label(),
                        font,
                        color,
                    );
                    y += pitch;
                }
                y += 14.;
            }
        });

    let old_theme = state.theme;
    components::segments(
        ui,
        Rect::from_min_size(pos2(left, bottom), vec2(width, CONTROL)),
        &mut state.theme,
        [
            (Theme::Light, "Light", Icon::Sun),
            (Theme::Dark, "Dark", Icon::Moon),
        ],
        colors,
    );
    if state.theme != old_theme {
        theme::apply(ui.ctx(), state.theme);
    }
}
