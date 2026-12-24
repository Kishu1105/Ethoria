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

pub(super) fn modal(id: &str, colors: Palette) -> Modal {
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
    let immediate = state.library.can_start_now();
    let mut add = false;
    let mut switch = false;
    let pending = state.pending.is_some();
    let Some(draft) = &mut state.draft else {
        return;
    };
    let mut start = false;
    let mut browse = false;
    let response = modal("new-download", colors).show(ctx, |ui| {
        let (body, _) = ui.allocate_exact_size(vec2(464., 440.), Sense::hover());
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
        let multi = state.multiple.is_some();
        if components::action(
            ui,
            Rect::from_min_size(at(284., 0.), vec2(140., 30.)),
            if multi { "Single URL" } else { "Multiple URLs" },
            None,
            false,
            colors,
        ) {
            switch = true;
            if multi {
                state.multiple = None;
            } else {
                let text = draft.url.clone();
                let parsed = crate::queue::Batch::parse(&text);
                state.multiple = Some(crate::app::MultiInput { text, parsed });
            }
            state.folder_error = None;
        }
        for (text, y) in [
            (
                if state.multiple.is_some() {
                    "URLs · one per line"
                } else {
                    "URL"
                },
                59.,
            ),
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
        let mut details = String::new();
        if let Some(input) = state.multiple.as_mut() {
            let area = Rect::from_min_size(at(0., 76.), vec2(464., 120.));
            let mut child = ui.new_child(eframe::egui::UiBuilder::new().max_rect(area));
            child.set_clip_rect(area);
            eframe::egui::ScrollArea::vertical()
                .max_height(120.)
                .auto_shrink([false, false])
                .show(&mut child, |ui| {
                    if ui
                        .add(
                            eframe::egui::TextEdit::multiline(&mut input.text)
                                .id(Id::unique("multi-links"))
                                .desired_width(444.)
                                .frame(
                                    Frame::new()
                                        .fill(colors.base)
                                        .inner_margin(8)
                                        .corner_radius(theme::RADIUS)
                                        .stroke(Stroke::new(
                                            1.,
                                            if ui.memory(|m| m.has_focus(Id::unique("multi-links")))
                                            {
                                                colors.secondary
                                            } else {
                                                colors.border
                                            },
                                        )),
                                )
                                .desired_rows(5)
                                .hint_text("https://")
                                .font(theme::BODY),
                        )
                        .changed()
                    {
                        input.parsed = crate::queue::Batch::parse(&input.text);
                        state.folder_error = None;
                    }
                });
            let batch = &input.parsed;
            let issues = batch.issues.len();
            let count = format!(
                "{} valid  ·  {issues} {}",
                batch.urls.len(),
                if issues == 1 { "issue" } else { "issues" }
            );
            ui.painter().text(
                at(464., 59.),
                Align2::RIGHT_CENTER,
                count,
                theme::CAPTION,
                colors.secondary,
            );
            if let Some((line, why)) = batch.issues.first() {
                details = format!("Line {line} · {why}");
            } else if batch.urls.is_empty() {
                details = "Paste one HTTP or HTTPS link per line.".into();
            } else {
                details = "Each file will use its own name when the transfer starts.".into();
            }
        } else {
            ui.painter().text(
                at(0., 140.),
                Align2::LEFT_CENTER,
                "Filename",
                theme::SMALL,
                colors.secondary,
            );
            if components::field(
                ui,
                field(76.),
                Id::unique(URL_FIELD),
                &mut draft.url,
                "https://",
                colors,
            ) {
                state.folder_error = None;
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
                state.folder_error = None;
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
        let validation = if let Some(input) = &state.multiple {
            if draft.folder.is_none() {
                Err("Choose a destination folder.")
            } else if draft.mode == DownloadMode::Prism {
                Err("Prism acceleration is unavailable. Select Normal to download.")
            } else if !input.parsed.issues.is_empty() || input.parsed.urls.is_empty() {
                Err(details.as_str())
            } else {
                Ok(())
            }
        } else {
            draft.validate()
        };
        let message = if let Some(message) = state.folder_error {
            message
        } else if draft.mode == DownloadMode::Prism {
            "Prism acceleration is unavailable. Select Normal to download."
        } else if let Err(message) = validation {
            message
        } else if state.multiple.is_some() {
            details.as_str()
        } else if draft.edited {
            "Your filename will be used. Existing files will be kept."
        } else {
            "The server may suggest a filename. Edit it here to keep your choice."
        };
        components::clipped(
            ui,
            Rect::from_min_max(at(0., 340.), at(464., 380.)),
            message,
            theme::META,
            colors.secondary,
            message,
        );

        let cancel = Rect::from_min_size(at(206., 400.), vec2(92., CONTROL));
        if components::action(ui, cancel, "Cancel", None, false, colors) {
            ui.close();
        }
        let valid = !pending && validation.is_ok();
        let submit = Rect::from_min_size(at(308., 400.), vec2(156., CONTROL));
        let label = if !immediate {
            "Add to Queue"
        } else if state.multiple.is_some() {
            "Start Queue"
        } else {
            "Start Download"
        };
        if valid {
            if immediate
                && components::action(
                    ui,
                    Rect::from_min_size(at(0., 400.), vec2(150., CONTROL)),
                    "Add to Queue",
                    None,
                    false,
                    colors,
                )
            {
                add = true;
            }
            if components::action(ui, submit, label, None, true, colors) {
                if immediate { start = true } else { add = true }
            }
        } else {
            ui.disable();
            ui.place(
                submit,
                Button::new(RichText::new(label).font(theme::strong(theme::BUTTON)))
                    .fill(colors.selected)
                    .stroke(Stroke::NONE)
                    .corner_radius(RADIUS),
            );
        }
    });
    if opening || switch {
        let field = if state.multiple.is_some() {
            "multi-links"
        } else {
            URL_FIELD
        };
        ctx.memory_mut(|m| m.request_focus(Id::unique(field)));
    }
    if response.should_close() {
        state.draft = None;
        state.multiple = None;
        state.folder_error = None;
    } else if browse {
        let folder = draft.folder.clone();
        state.folder_action(Action::Browse(folder), ctx);
    } else if start || add {
        let Some(folder) = &draft.folder else { return };
        let result = if let Some(input) = &state.multiple {
            let requests = input
                .parsed
                .urls
                .iter()
                .map(|url| crate::download::Request {
                    url: url.clone(),
                    folder: folder.clone(),
                    edited: None,
                })
                .collect();
            state.library.enqueue(requests, start)
        } else if let Some(request) = draft.request() {
            if add || !state.library.fits(&request.url) {
                state.library.enqueue(vec![request], start)
            } else if state.library.start(request) {
                Ok(())
            } else {
                Err("Could not start the download.")
            }
        } else {
            return;
        };
        if let Err(message) = result {
            state.folder_error = Some(message);
            return;
        }
        state.multiple = None;
        state.mode = draft.mode;
        state.destination = draft.folder.clone();
        state.draft = None;
        state.category = if add { Category::Queued } else { Category::All };
        state.search = None;
        state.folder_error = None;
        ctx.request_repaint();
    }
}

pub fn confirm(ctx: &Context, state: &mut AppState, colors: Palette, action: Confirm) {
    let (title, desc, button) = match action {
        Confirm::Cancel(..) => (
            "Cancel download?",
            "Cancelling discards unfinished progress.",
            "Cancel download",
        ),
        Confirm::Clear(all) => (
            if all {
                "Clear inactive history?"
            } else {
                "Clear completed history?"
            },
            if all {
                "Remove completed, cancelled and failed records? Files and paused downloads stay untouched."
            } else {
                "Remove all completed records, including missing files? Downloaded files stay on disk."
            },
            "Clear history",
        ),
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
        if let Confirm::Clear(mut all) = action
            && ui
                .checkbox(&mut all, "Include cancelled and failed downloads")
                .changed()
        {
            state.confirm = Some(Confirm::Clear(all))
        }
        ui.add_space(24.);
        let (area, _) = ui.allocate_exact_size(vec2(430., CONTROL), Sense::hover());
        if components::action(
            ui,
            Rect::from_min_size(area.min + vec2(108., 0.), vec2(116., CONTROL)),
            if matches!(action, Confirm::Clear(_)) {
                "Keep history"
            } else if matches!(action, Confirm::Cancel(..)) {
                "Go back"
            } else {
                "Keep paused"
            },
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
            Confirm::Cancel(id, true) => state.library.discard(id, false),
            Confirm::Cancel(id, false) => state.library.cancel_id(id),
            Confirm::Clear(all) => state.library.clear(all),
            Confirm::Restart(id) => super::download_row::continue_download(state, id, true),
            Confirm::Remove(id) => state.library.discard(id, true),
        }
        ctx.request_repaint();
    }
}

pub fn exit(ctx: &Context, state: &mut AppState, colors: Palette) {
    if state.library.journal.is_some() {
        persistent_exit(ctx, state, colors);
        return;
    }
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
                "Downloads in progress",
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

fn persistent_exit(ctx: &Context, state: &mut AppState, colors: Palette) {
    let waiting = matches!(state.exit, Exit::Waiting(_));
    let allow = state.library.can_pause_exit();
    let slow = matches!(state.exit,Exit::Waiting(t) if t.elapsed().as_secs()>10);
    let response = modal("save-and-close", colors).show(ctx, |ui| {
        ui.set_width(475.);
        ui.label(
            RichText::new(if waiting {
                "Saving before exit…".to_owned()
            } else {
                format!(
                    "{} active   ·   {} queued   ·   {} paused",
                    state.library.attempts(),
                    state.library.schedule.len(),
                    state.counts().paused
                )
            })
            .font(theme::strong(theme::TITLE))
            .color(colors.text),
        );
        ui.add_space(12.);
        ui.label(if slow {
            "Saving is taking longer than expected. Return to check progress."
        } else if waiting {
            "Waiting for files and history to finish saving."
        } else if allow {
            "Resume depends on the server still providing the same file."
        } else {
            "Some files cannot safely pause. Cancelling discards active progress."
        });
        ui.add_space(20.);
        if !waiting || slow {
            ui.horizontal(|ui| {
                if ui.button("Keep Ethoria open").clicked() {
                    ui.close()
                }
                if !waiting && allow && ui.button("Pause and exit").clicked() {
                    state.pause_exit = state.library.active_ids();
                    for &id in &state.pause_exit {
                        state.library.pause_id(id)
                    }
                    state.exit = Exit::Waiting(std::time::Instant::now());
                }
                if !waiting && ui.button("Cancel active and exit").clicked() {
                    state.library.cancel();
                    state.pause_exit.clear();
                    state.exit = Exit::Waiting(std::time::Instant::now());
                }
            });
        }
    });
    if response.should_close() {
        state.exit = Exit::Open;
        state.pause_exit.clear()
    }
    if matches!(state.exit, Exit::Waiting(_)) {
        ctx.request_repaint_after(std::time::Duration::from_millis(80))
    }
}

pub fn unsaved(ctx: &Context, state: &mut AppState, colors: Palette, id: u64, error: &str) {
    modal("file-error", colors).show(ctx, |ui| {
        ui.set_width(410.);
        ui.label("The partial file could not be saved safely.");
        ui.label(error);
        ui.horizontal(|ui| {
            if ui.button("Retry saving").clicked() {
                state.library.retry_save(id);
                ctx.request_repaint()
            }
            if ui.button("Cancel and discard").clicked() {
                state.library.cancel_unsaved(id);
                ctx.request_repaint()
            }
        });
    });
}

pub fn storage_error(ctx: &Context, state: &mut AppState, colors: Palette, message: &str) {
    modal("storage-error", colors).show(ctx, |ui| {
        ui.set_width(410.);
        ui.label(
            RichText::new("History unavailable")
                .font(theme::strong(theme::TITLE))
                .color(colors.text),
        );
        ui.add_space(12.);
        ui.label(message);
        ui.add_space(12.);
        let can_close = !state.library.active()
            && !state.library.cleaning()
            && state.library.unsaved().is_none()
            && !state
                .library
                .records()
                .iter()
                .any(|r| r.current.status == crate::download::Status::Saving);
        if let Some(j) = &mut state.library.journal {
            ui.label("Changes are not saved. Keep Ethoria open while you resolve this.");
            if ui.button("Retry saving").clicked() {
                j.retry();
                ctx.request_repaint()
            }
            if can_close && ui.button("Exit without saving pending changes").clicked() {
                state.exit = Exit::Force;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            if let Some(id) = j.failed_pause()
                && ui
                    .button("Discard this pause and cancel download")
                    .clicked()
            {
                j.cancel_failed();
                state.library.cancel_unsaved(id);
                ctx.request_repaint();
            }
        } else {
            ui.label("Check the Ethoria folder under Local AppData, then reopen the application.");
            if ui.button("Close Ethoria").clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Close)
            }
        }
    });
}
pub fn replacement(ctx: &Context, state: &mut AppState, colors: Palette) {
    let Some((id, raw)) = state.replacement.as_mut() else {
        return;
    };
    let mut apply = false;
    let mut fresh = false;
    let response=modal("replace-link",colors).show(ctx,|ui|{
        ui.set_width(465.);
        ui.label(RichText::new("Replace URL").font(theme::strong(theme::TITLE)).color(colors.text));
        ui.add_space(10.);
        ui.label("Use a refreshed link for the same address. Ethoria rechecks the saved bytes against the server before continuing. This uses additional data.");
        ui.add_space(12.);
        let (rect,_)=ui.allocate_exact_size(vec2(465.,CONTROL),Sense::hover());
        components::field(ui,rect,Id::unique("replacement-url"),raw,"https://",colors);
        let valid=filename::parse_url(raw).is_ok();
        ui.label(if !valid{"Enter an HTTP or HTTPS link without login details."}else{"A separate copy keeps the current partial untouched."});
        ui.add_space(14.);
        ui.horizontal(|ui|{
            if ui.button("Cancel").clicked(){ui.close()}
            fresh=ui.add_enabled(valid,Button::new("New download")).clicked();
            apply=ui.add_enabled(valid,Button::new("Verify and resume")).clicked();
        });
    });
    let id = *id;
    if response.should_close() {
        state.replacement = None
    } else if fresh {
        let url = std::mem::take(raw);
        state.replacement = None;
        state.new_download();
        if let Some(d) = state.draft.as_mut() {
            d.url = url;
            d.suggest()
        }
    } else if apply {
        if state.library.replace_url(id, raw) {
            state.category = Category::All;
            state.search = None;
            state.folder_error = None;
        } else {
            state.folder_error =
                Some("Wait for the active operation or server delay before trying again.");
        }
        state.replacement = None;
        ctx.request_repaint();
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
