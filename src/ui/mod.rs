mod components;
mod dashboard;
mod dialog;
mod download_row;
mod icons;
mod settings;
mod sidebar;
pub mod speed;
#[cfg(test)]
mod tests;
pub mod theme;
mod waveform;

use eframe::egui::{Rect, Ui, vec2};

use crate::app::{AppState, Exit};

pub use icons::window_icon;
pub use waveform::Waveform;

pub fn show(ui: &mut Ui, state: &mut AppState, waveform: &mut Waveform) {
    let bounds = ui.max_rect();
    let colors = theme::Palette::new(state.theme);
    let sidebar = Rect::from_min_size(bounds.min, vec2(theme::SIDEBAR, bounds.height()));
    let content = Rect::from_min_max(sidebar.right_top(), bounds.max);
    ui.painter().rect_filled(bounds, 0, colors.surface);

    if let Some(error) = state
        .startup_error
        .or_else(|| state.library.journal.as_ref().and_then(|j| j.error))
    {
        dialog::storage_error(ui.ctx(), state, colors, error.0);
        return;
    }
    if let Some((id, error)) = state.library.unsaved() {
        dialog::unsaved(ui.ctx(), state, colors, id, error);
        return;
    }
    sidebar::show(ui, sidebar, state, colors);
    let opening = state.draft.is_none();
    dashboard::show(ui, content, state, colors, waveform);
    if matches!(state.exit, Exit::Confirm | Exit::Waiting(_)) {
        dialog::exit(ui.ctx(), state, colors);
    } else if state.replacement.is_some() {
        dialog::replacement(ui.ctx(), state, colors);
    } else if let Some(action) = state.confirm {
        dialog::confirm(ui.ctx(), state, colors, action);
    } else if state.speed_editor.is_some() {
        speed::editor(ui.ctx(), state, colors);
    } else if state.settings {
        settings::show(ui.ctx(), state, colors);
    } else if state.draft.is_some() {
        dialog::show(ui.ctx(), state, colors, opening);
    }
}
