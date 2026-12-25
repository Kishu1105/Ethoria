//! One preset menu and editor for the toolbar, Settings and individual files.
use super::{
    components, dialog,
    icons::Icon,
    theme::{self, Palette},
};
use crate::{
    app::AppState,
    download::{allocation::Priority, bandwidth::Limit},
};
use eframe::egui::{self, Align2, Id, Popup, Rect, Sense, Ui, vec2};

pub struct Editor {
    id: u64,
    text: String,
    mb: bool,
    focus: bool,
}
#[derive(Clone, Copy)]
pub enum Choice {
    Set(Limit),
    Custom,
}

pub fn choose(state: &mut AppState, id: u64, choice: Choice) {
    match choice {
        Choice::Set(limit) => {
            if !state.library.set_speed_limit(id, limit) {
                state.folder_error = Some("Download changed or history is busy. Try again.");
            }
        }
        Choice::Custom => {
            let current = state.library.speed_limit(id);
            let (text, mb) = if current == Limit::Unlimited {
                (String::new(), true)
            } else {
                current.display_parts()
            };
            state.speed_editor = Some(Editor {
                id,
                text,
                mb,
                focus: true,
            });
        }
    }
}

// Keep egui's focus, event and popup handling. Draw just the directional
// marker, using the measured popup position whenever the menu is open.
pub fn submenu<T>(
    ui: &mut Ui,
    label: &'static str,
    content: impl FnOnce(&mut Ui) -> Option<T>,
) -> Option<T> {
    let button = egui::Button::new(label)
        .right_text("    ")
        .min_size(vec2(186., 30.))
        .frame(false);
    let (anchor, popup) =
        egui::containers::menu::SubMenuButton::from_button(button).ui(ui, content);
    let left = popup.as_ref().map_or_else(
        || ui.ctx().content_rect().right() - anchor.rect.right() < 184.,
        |menu| menu.response.rect.center().x < anchor.rect.center().x,
    );
    let sign = if left { -1. } else { 1. };
    let at = anchor.rect.right_center() - vec2(12., 0.);
    let stroke = egui::Stroke::new(1.35, ui.visuals().text_color());
    for dy in [-4., 4.] {
        ui.painter().line_segment(
            [at + vec2(-2. * sign, dy), at + vec2(2. * sign, 0.)],
            stroke,
        );
    }
    popup.and_then(|p| p.inner)
}
pub fn priorities(ui: &mut Ui, current: Priority) -> Option<Priority> {
    let mut selected = None;
    for (priority, label) in [
        (Priority::High, "High"),
        (Priority::Normal, "Normal"),
        (Priority::Low, "Low"),
    ] {
        if entry(ui,label,priority==current)
            .on_hover_text("Priority shares bandwidth when a global speed limit is enabled. Queue order stays the same.")
            .clicked(){
            selected=Some(priority);
            ui.close();
        }
    }
    selected
}

pub fn presets(ui: &mut Ui, current: Limit) -> Option<Choice> {
    let mut choice = None;
    for n in Limit::PRESETS {
        let limit = Limit::stored(n);
        if entry(ui, &limit.label(), current == limit).clicked() {
            choice = Some(Choice::Set(limit));
        }
    }
    ui.separator();
    if entry(ui, "Custom…", !Limit::PRESETS.contains(&current.bytes())).clicked() {
        choice = Some(Choice::Custom);
    }
    if choice.is_some() {
        ui.close()
    }
    choice
}
fn entry(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let button = egui::Button::new(egui::RichText::new(label).font(theme::SMALL)).frame(false);
    let response = ui.add_sized(vec2(160., 26.), button);
    if selected {
        Icon::Check.paint(
            ui.painter(),
            response.rect.right_center() - vec2(14., 0.),
            ui.visuals().text_color(),
        );
    }
    response
}

pub fn control(ui: &Ui, area: Rect, state: &mut AppState, c: Palette) {
    let current = state.library.speed_limit(0);
    let label = current.label();
    let r = components::button(ui, area, "Global speed limit", c).on_hover_text(format!(
        "Global speed limit · {label}\nPriority applies when a global speed limit is enabled."
    ));
    let p = ui.painter();
    p.rect_filled(
        area,
        theme::COMPACT,
        if r.hovered() { c.selected } else { c.hover },
    );
    Icon::Gauge.paint(p, area.left_center() + vec2(17., 0.), c.text);
    let text = Rect::from_min_max(area.min + vec2(34., 0.), area.max - vec2(24., 0.));
    components::clipped(ui, text, &label, theme::SMALL, c.text, "");
    Icon::Down.paint(p, area.right_center() - vec2(14., 0.), c.secondary);
    if let Some(choice) = Popup::menu(&r)
        .show(|ui| presets(ui, current))
        .and_then(|r| r.inner)
    {
        choose(state, 0, choice);
    }
}
pub fn editor(ctx: &egui::Context, state: &mut AppState, c: Palette) {
    let Some(edit) = &mut state.speed_editor else {
        return;
    };
    let target = state
        .library
        .records()
        .iter()
        .find(|r| r.id == edit.id)
        .map(|r| r.current.name.as_str());
    let mut apply = None;
    let response = dialog::modal("speed-editor", c).show(ctx, |ui| {
        let (area, _) = ui.allocate_exact_size(vec2(364., 184.), Sense::hover());
        let at = |x, y| area.min + vec2(x, y);
        let title = if edit.id == 0 {
            "Global speed limit"
        } else {
            "Download speed limit"
        };
        ui.painter().text(
            at(0., 12.),
            Align2::LEFT_CENTER,
            title,
            theme::strong(theme::TITLE),
            c.text,
        );
        if edit.id != 0 {
            let name = target.unwrap_or("Download unavailable");
            components::clipped(
                ui,
                Rect::from_min_size(at(0., 25.), vec2(364., 21.)),
                name,
                theme::SMALL,
                c.secondary,
                name,
            );
        }
        let id = Id::unique("custom-speed");
        let typing = ui.memory(|m| m.has_focus(id));
        components::field(
            ui,
            Rect::from_min_size(at(0., 49.), vec2(194., 40.)),
            id,
            &mut edit.text,
            "Enter speed",
            c,
        );
        if std::mem::take(&mut edit.focus) {
            ui.memory_mut(|m| m.request_focus(id));
        }
        for (i, label) in ["KB/s", "MB/s"].into_iter().enumerate() {
            let mb = i == 1;
            if components::action(
                ui,
                Rect::from_min_size(at(206. + i as f32 * 82., 49.), vec2(76., 40.)),
                label,
                None,
                edit.mb == mb,
                c,
            ) {
                edit.mb = mb;
            }
        }
        let parsed = Limit::parse(&edit.text, edit.mb);
        let hint = parsed
            .err()
            .unwrap_or("Decimal units · Up to three decimal places");
        ui.painter().text(
            at(0., 111.),
            Align2::LEFT_CENTER,
            hint,
            theme::META,
            c.secondary,
        );
        if components::action(
            ui,
            Rect::from_min_size(at(152., 144.), vec2(96., 40.)),
            "Cancel",
            None,
            false,
            c,
        ) {
            ui.close()
        }
        let submit = Rect::from_min_size(at(260., 144.), vec2(104., 40.));
        if let Ok(limit) = parsed {
            if components::action(ui, submit, "Apply", None, true, c)
                || typing && ui.input(|i| i.key_pressed(egui::Key::Enter))
            {
                apply = Some((edit.id, limit));
            }
        } else {
            ui.disable();
            ui.place(submit, egui::Button::new("Apply"));
        }
    });
    if response.should_close() {
        state.speed_editor = None
    } else if let Some((id, limit)) = apply {
        state.speed_editor = None;
        choose(state, id, Choice::Set(limit));
    }
}
