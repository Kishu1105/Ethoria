use eframe::egui::{
    Align2, CursorIcon, Frame, Id, Margin, Rect, Response, Role, Sense, Stroke, StrokeKind,
    TextEdit, Ui, WidgetInfo, vec2,
};

use super::{
    icons::Icon,
    theme::{self, Palette, RADIUS},
};
use crate::models::DownloadMode;

pub fn button(ui: &Ui, rect: Rect, label: &str, colors: Palette) -> Response {
    let response = ui
        .interact(rect, ui.scope_id().with(label), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.),
            RADIUS,
            Stroke::new(1., colors.muted),
            StrokeKind::Outside,
        );
    }
    response
}

pub fn action(
    ui: &Ui,
    rect: Rect,
    label: &str,
    icon: Option<Icon>,
    primary: bool,
    colors: Palette,
) -> bool {
    let response = button(ui, rect, label, colors);
    let p = ui.painter();
    let (bg, fg) = if primary {
        (
            if response.hovered() {
                colors.secondary
            } else {
                colors.text
            },
            colors.base,
        )
    } else {
        (
            if response.hovered() {
                colors.hover
            } else {
                colors.surface
            },
            colors.text,
        )
    };
    p.rect_filled(rect, RADIUS, bg);
    if !primary {
        p.rect_stroke(
            rect,
            RADIUS,
            Stroke::new(1., colors.border),
            StrokeKind::Inside,
        );
    }
    let center = rect.center();
    if let Some(icon) = icon {
        icon.paint(p, rect.left_center() + vec2(23., 0.), fg);
    }
    let offset = if icon.is_some() { 11. } else { 0. };
    p.text(
        center + vec2(offset, 0.),
        Align2::CENTER_CENTER,
        label,
        theme::strong(theme::BUTTON),
        fg,
    );
    response.clicked()
}

pub fn icon_button(ui: &Ui, rect: Rect, label: &str, icon: Icon, colors: Palette) -> bool {
    let response = button(ui, rect, label, colors);
    if response.hovered() {
        ui.painter().rect_filled(rect, RADIUS, colors.hover);
    }
    icon.paint(ui.painter(), rect.center(), colors.text);
    response.on_hover_text(label).clicked()
}

pub fn segments<T: Copy + PartialEq>(
    ui: &Ui,
    bounds: Rect,
    value: &mut T,
    options: [(T, &str, Icon); 2],
    colors: Palette,
) {
    let p = ui.painter();
    p.rect_filled(bounds, RADIUS + 2, colors.hover);
    p.rect_stroke(
        bounds,
        RADIUS + 2,
        Stroke::new(1., colors.line),
        StrokeKind::Inside,
    );
    let inner = bounds.shrink(3.);
    let size = vec2(inner.width() * 0.5, inner.height());
    for (i, (option, label, icon)) in options.into_iter().enumerate() {
        let rect = Rect::from_min_size(inner.min + vec2(size.x * i as f32, 0.), size);
        let response = button(ui, rect, label, colors);
        if response.clicked() {
            *value = option;
        }
        let fg = if option == *value {
            p.rect_filled(rect, RADIUS, colors.text);
            colors.base
        } else if response.hovered() {
            p.rect_filled(rect, RADIUS, colors.selected);
            colors.text
        } else {
            colors.secondary
        };
        let galley = p.layout_no_wrap(label.into(), theme::strong(theme::BUTTON), fg);
        let start = rect.center() - vec2((galley.size().x + 24.) * 0.5, 0.);
        icon.paint(p, start + vec2(8., 0.), fg);
        p.galley(start + vec2(24., -galley.size().y * 0.5), galley, fg);
    }
}

pub fn modes(ui: &Ui, bounds: Rect, mode: &mut DownloadMode, colors: Palette) {
    let options = DownloadMode::ALL.map(|mode| {
        let icon = match mode {
            DownloadMode::Normal => Icon::Normal,
            DownloadMode::Prism => Icon::Prism,
        };
        (mode, mode.label(), icon)
    });
    segments(ui, bounds, mode, options, colors);
}

pub fn field(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    text: &mut String,
    hint: &'static str,
    colors: Palette,
) -> bool {
    let focused = ui.memory(|m| m.has_focus(id));
    let border = if focused {
        colors.secondary
    } else {
        colors.border
    };
    let frame = Frame::new()
        .fill(colors.base)
        .stroke(Stroke::new(1., border))
        .corner_radius(RADIUS)
        .inner_margin(Margin::symmetric(12, 0));
    ui.place(
        rect,
        TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .font(theme::BODY)
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY)
            .frame(frame),
    )
    .changed()
}

/// Keep single-line text within its column, with the full value available on hover.
pub fn clipped(
    ui: &Ui,
    rect: Rect,
    value: &str,
    font: eframe::egui::FontId,
    color: eframe::egui::Color32,
    tip: &str,
) {
    use eframe::egui::text::LayoutJob;
    let mut job = LayoutJob::simple_singleline(value.to_owned(), font, color);
    job.wrap.max_width = rect.width().max(1.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    ui.painter().with_clip_rect(rect).galley(
        rect.left_center() - vec2(0., galley.size().y / 2.),
        galley,
        color,
    );
    if !tip.is_empty() {
        ui.interact(
            rect,
            ui.scope_id().with(("tip", rect.top().to_bits())),
            Sense::hover(),
        )
        .on_hover_text(tip);
    }
}
