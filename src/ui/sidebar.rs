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

pub fn show(ui: &Ui, bounds: Rect, state: &mut AppState, colors: Palette) {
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
    let mut y = bounds.top() + 102.;
    let pitch = ((bottom - y - 90.) / 10.).min(38.);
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
                    row.right_center() - vec2(11., 0.),
                    Align2::RIGHT_CENTER,
                    count,
                    theme::CAPTION,
                    if selected { colors.text } else { colors.muted },
                );
            } else if selected {
                p.circle_filled(row.right_center() - vec2(15., 0.), 2.4, colors.text);
            }
            category_icon(category).paint(p, row.left_center() + vec2(21., 0.), color);
            let font = if selected {
                theme::strong(theme::BODY.size)
            } else {
                theme::BODY
            };
            p.text(
                row.left_center() + vec2(43., 0.),
                Align2::LEFT_CENTER,
                category.label(),
                font,
                color,
            );
            y += pitch;
        }
        y += 32.;
    }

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
