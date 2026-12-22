use super::{
    components,
    icons::Icon,
    theme::{self, CONTROL, PANEL_RADIUS, Palette, RADIUS},
};
use crate::{
    app::{AppState, Confirm, Exit},
    download::filename,
    folders::Action,
    models::{Category, DownloadMode},
};
use eframe::egui::{
    Align2, Button, Context, Frame, Id, Modal, Rect, RichText, Sense, Stroke, ViewportCommand, vec2,
};

const URL_FIELD: &str = "download-url";

fn category_hint(url: &str) -> Option<Category> {
    let parsed = filename::parse_url(url).ok()?;
    Category::from_filename(&filename::suggestion(&parsed))
}

fn modal(id: &str, colors: Palette) -> Modal {
    Modal::new(Id::unique(id))
        .backdrop_color(theme::BLACK.gamma_multiply(0.68))
        .frame(
            Frame::new()
                .fill(colors.surface)
                .inner_margin(26)
                .corner_radius(PANEL_RADIUS)
                .stroke(Stroke::new(1., colors.border)),
        )
}

pub fn show(ctx: &Context, state: &mut AppState, colors: Palette, opening: bool) {
    let busy = state.library.active();
    let pending = state.pending.is_some();
    let Some(draft) = &mut state.draft else {
        return;
    };
    let mut start = false;
    let mut browse = false;
    let response = modal("new-download", colors).show(ctx, |ui| {
        let (body, _) = ui.allocate_exact_size(vec2(464., 456.), Sense::hover());
        let at = |x, y| body.min + vec2(x, y);
        let field = |y| Rect::from_min_size(at(0., y), vec2(body.width(), CONTROL));
        ui.painter().text(
            at(0., 13.),
            Align2::LEFT_CENTER,
            "New Download",
            theme::strong(theme::TITLE),
            colors.text,
        );
        if components::icon_button(
            ui,
            Rect::from_center_size(at(450., 13.), vec2(30., 30.)),
            "Close dialog",
            Icon::Close,
            colors,
        ) {
            ui.close();
        }
        for (text, y) in [
            ("URL", 59.),
            ("Filename", 140.),
            ("Destination", 221.),
            ("Download mode", 309.),
        ] {
            ui.painter().text(
                at(0., y),
                Align2::LEFT_CENTER,
                text,
                theme::SMALL,
                colors.secondary,
            );
        }
        if components::field(
            ui,
            field(76.),
            Id::unique(URL_FIELD),
            &mut draft.url,
            "https://",
            colors,
        ) {
            draft.suggest();
        }
        if components::field(
            ui,
            field(157.),
            Id::unique("filename"),
            &mut draft.name,
            "Suggested from URL",
            colors,
        ) {
            draft.edited = true;
        }
        let hint = if draft.edited {
            Category::from_filename(&draft.name)
        } else {
            category_hint(&draft.url)
        };
        if let Some(kind) = hint {
            ui.painter().text(
                at(body.width(), 140.),
                Align2::RIGHT_CENTER,
                kind.label(),
                theme::CAPTION,
                colors.muted,
            );
        }
        let folder = draft
            .folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Choose a folder".into());
        Icon::Folder.paint(ui.painter(), at(9., 251.), colors.muted);
        components::clipped(
            ui,
            Rect::from_min_max(at(27., 236.), at(349., 266.)),
            &folder,
            theme::BODY,
            colors.text,
            &folder,
        );
        let pick = Rect::from_min_size(at(361., 229.), vec2(103., CONTROL));
        if !pending {
            browse = components::action(ui, pick, "Browse", None, false, colors);
        } else {
            ui.painter().text(
                pick.center(),
                Align2::CENTER_CENTER,
                "Waiting…",
                theme::BODY,
                colors.muted,
            );
        }
        components::modes(
            ui,
            Rect::from_min_size(at(253., 289.), vec2(211., CONTROL)),
            &mut draft.mode,
            colors,
        );
        let validation = draft.validate();
        let message = if busy {
            "One download at a time. Wait for the active transfer or cancel it."
        } else if let Some(message) = state.folder_error {
            message
        } else if draft.mode == DownloadMode::Prism {
            "Prism acceleration is unavailable. Select Normal to download."
        } else if let Err(message) = validation {
            message
        } else if draft.edited {
            "Your filename will be used. Existing files will be kept."
        } else {
            "The server may suggest a filename. Edit it here to keep your choice."
        };
        components::clipped(
            ui,
            Rect::from_min_max(at(0., 348.), at(464., 384.)),
            message,
            theme::SMALL,
            colors.secondary,
            message,
        );

        let cancel = Rect::from_min_size(at(206., 416.), vec2(92., CONTROL));
        if components::action(ui, cancel, "Cancel", None, false, colors) {
            ui.close();
        }
        let submit = Rect::from_min_size(at(308., 416.), vec2(156., CONTROL));
        if !busy && !pending && validation.is_ok() {
            start = components::action(ui, submit, "Start Download", None, true, colors);
        } else {
            ui.disable();
            ui.place(
                submit,
                Button::new(RichText::new("Start Download").font(theme::strong(theme::BUTTON)))
                    .fill(colors.selected)
                    .stroke(Stroke::NONE)
                    .corner_radius(RADIUS),
            );
        }
    });
    if opening {
        ctx.memory_mut(|m| m.request_focus(Id::unique(URL_FIELD)));
    }
    if response.should_close() {
        state.draft = None;
        state.folder_error = None;
    } else if browse {
        let folder = draft.folder.clone();
        state.folder_action(Action::Browse(folder), ctx);
    } else if start
        && let Some(request) = draft.request()
        && state.library.start(request)
    {
        state.mode = draft.mode;
        state.destination = draft.folder.clone();
        state.draft = None;
        state.category = Category::All;
        state.search = None;
        state.folder_error = None;
        ctx.request_repaint();
    }
}

pub fn confirm(ctx: &Context, state: &mut AppState, colors: Palette, action: Confirm) {
    let (title, desc, button) = match action {
        Confirm::Restart(_) => (
            "Restart download?",
            "Discard saved progress and download the file from the beginning?",
            "Restart Download",
        ),
        Confirm::Remove(_) => (
            "Remove paused download?",
            "Removing this download discards its saved progress.",
            "Discard and remove",
        ),
    };
    let mut accepted = false;
    let response = modal("confirm-progress", colors).show(ctx, |ui| {
        ui.set_width(430.);
        ui.label(
            RichText::new(title)
                .font(theme::strong(theme::TITLE))
                .color(colors.text),
        );
        ui.add_space(12.);
        ui.label(
            RichText::new(desc)
                .font(theme::BODY)
                .color(colors.secondary),
        );
        ui.add_space(24.);
        let (area, _) = ui.allocate_exact_size(vec2(430., CONTROL), Sense::hover());
        if components::action(
            ui,
            Rect::from_min_size(area.min + vec2(108., 0.), vec2(116., CONTROL)),
            "Keep paused",
            None,
            false,
            colors,
        ) {
            ui.close();
        }
        accepted = components::action(
            ui,
            Rect::from_min_size(area.min + vec2(234., 0.), vec2(196., CONTROL)),
            button,
            None,
            true,
            colors,
        );
    });
    if response.should_close() {
        state.confirm = None;
    } else if accepted {
        state.confirm = None;
        match action {
            Confirm::Restart(id) => super::download_row::continue_download(state, id, true),
            Confirm::Remove(id) => state.library.discard(id, true),
        }
        ctx.request_repaint();
    }
}

pub fn exit(ctx: &Context, state: &mut AppState, colors: Palette) {
    let response = modal("confirm-exit", colors).show(ctx, |ui| {
        let (body, _) = ui.allocate_exact_size(vec2(408., 142.), Sense::hover());
        let at = |x, y| body.min + vec2(x, y);
        let waiting = matches!(state.exit, Exit::Waiting(_));
        let slow = matches!(state.exit,Exit::Waiting(t) if t.elapsed().as_secs()>=10);
        let (title, description) = if slow {
            (
                "Still cancelling",
                "Exiting now may leave a partial file in the folder.",
            )
        } else if waiting {
            (
                "Cancelling download…",
                "Finishing cleanup before closing Ethoria.",
            )
        } else if state.library.has_paused() {
            (
                "Discard unfinished downloads?",
                "Paused progress cannot be recovered after you exit.",
            )
        } else {
            (
                "Download in progress",
                "Cancelling discards the partial file. Retry starts from zero.",
            )
        };
        ui.painter().text(
            at(0., 13.),
            Align2::LEFT_CENTER,
            title,
            theme::strong(theme::TITLE),
            colors.text,
        );
        ui.painter().text(
            at(0., 59.),
            Align2::LEFT_CENTER,
            description,
            theme::SMALL,
            colors.secondary,
        );
        if !waiting
            && components::action(
                ui,
                Rect::from_min_size(at(32., 102.), vec2(178., CONTROL)),
                if state.library.has_paused() {
                    "Return to Ethoria"
                } else {
                    "Keep downloading"
                },
                None,
                false,
                colors,
            )
        {
            state.exit = Exit::Open;
        }
        if (!waiting || slow)
            && components::action(
                ui,
                Rect::from_min_size(at(220., 102.), vec2(188., CONTROL)),
                if slow {
                    "Exit now"
                } else if state.library.has_paused() {
                    "Discard all and exit"
                } else {
                    "Cancel and exit"
                },
                None,
                true,
                colors,
            )
        {
            if slow {
                state.exit = Exit::Force;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                state.library.discard_all();
                ctx.request_repaint();
                state.exit = Exit::Waiting(std::time::Instant::now());
            }
        }
    });
    if response.should_close() && matches!(state.exit, Exit::Confirm) {
        state.exit = Exit::Open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_uses_the_path_and_ignores_the_host_query_and_fragment() {
        assert_eq!(
            category_hint("https://example.org/a.ZIP?name=b.rar#c.mp4"),
            Some(Category::Zip)
        );
        assert_eq!(category_hint("https://example.zip"), None);
        assert_eq!(category_hint("https://example.org/?name=a.zip"), None);
    }
}
