//! Edits the same live state as the dashboard. AppState saves these preferences.
use super::{
    components, dialog,
    icons::Icon,
    theme::{self, CONTROL, Palette, TOOL},
};
use crate::{app::AppState, folders::Action};
use eframe::egui::{Align2, Context, Rect, Sense, Theme, vec2};

pub fn show(ctx: &Context, state: &mut AppState, c: Palette) {
    let before = state.theme;
    let response = dialog::modal("settings", c).show(ctx, |ui| {
        let (body, _) = ui.allocate_exact_size(vec2(440., 456.), Sense::hover());
        let at = |x, y| body.min + vec2(x, y);
        let field = |y| Rect::from_min_size(at(228., y), vec2(212., CONTROL));
        let label = |y, text: &str, font, color| {
            ui.painter()
                .text(at(0., y), Align2::LEFT_CENTER, text, font, color);
        };
        label(14., "Settings", theme::strong(theme::TITLE), c.text);
        if components::icon_button(
            ui,
            Rect::from_center_size(at(424., 14.), vec2(TOOL, TOOL)),
            "Close settings",
            Icon::Close,
            c,
        ) {
            ui.close()
        }
        label(59., "GENERAL", theme::CAPTION, c.muted);
        label(89., "Default destination", theme::SMALL, c.text);
        let path = state
            .destination
            .as_ref()
            .map_or_else(|| "Choose a folder".to_owned(), |p| p.display().to_string());
        components::clipped(
            ui,
            Rect::from_min_max(at(0., 102.), at(314., 130.)),
            &path,
            theme::META,
            c.secondary,
            &path,
        );
        let browse = Rect::from_min_size(at(332., 86.), vec2(108., CONTROL));
        if state.pending.is_none()
            && components::action(ui, browse, "Browse", Some(Icon::Folder), false, c)
        {
            state.folder_action(Action::Browse(state.destination.clone()), ctx)
        }
        label(161., "Concurrent downloads", theme::SMALL, c.text);
        components::limit(
            ui,
            Rect::from_min_size(at(340., 145.), vec2(100., TOOL)),
            &mut state.library,
            c,
        );
        label(207., "Global speed limit", theme::SMALL, c.text);
        super::speed::control(
            ui,
            Rect::from_min_size(at(282., 191.), vec2(158., TOOL)),
            state,
            c,
        );
        label(255., "Default mode", theme::SMALL, c.text);
        components::modes(ui, field(235.), &mut state.mode, c);
        if state.mode == crate::models::DownloadMode::Prism {
            label(
                281.,
                "Prism is a preview. Select Normal to download.",
                theme::META,
                c.secondary,
            );
        }
        label(314., "APPEARANCE", theme::CAPTION, c.muted);
        label(349., "Theme", theme::SMALL, c.text);
        components::segments(
            ui,
            field(329.),
            &mut state.theme,
            [
                (Theme::Light, "Light", Icon::Sun),
                (Theme::Dark, "Dark", Icon::Moon),
            ],
            c,
        );
        label(398., "ABOUT", theme::CAPTION, c.muted);
        label(
            430.,
            concat!("Ethoria Download Manager  ·  v", env!("CARGO_PKG_VERSION")),
            theme::SMALL,
            c.secondary,
        );
        if components::action(
            ui,
            Rect::from_min_size(at(346., 410.), vec2(94., CONTROL)),
            "Done",
            None,
            true,
            c,
        ) {
            ui.close()
        }
    });
    if before != state.theme {
        theme::apply(ctx, state.theme)
    }
    if response.should_close() {
        state.settings = false
    }
}
