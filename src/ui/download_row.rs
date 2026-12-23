use super::{
    components,
    icons::Icon,
    sidebar::category_icon,
    theme::{self, Palette},
};
use crate::{
    app::{AppState, Confirm},
    download::{
        PauseReason, Record, Status,
        progress::{size, time},
    },
    folders,
    models::Category,
    queue::{Action, Scheduler},
};
use eframe::egui::{Align2, Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

enum Command {
    Queue(u64, Action),
    Pause(u64),
    RetryNow(u64),
    Replace(u64),
    Resume(u64),
    KeepPaused(u64),
    Restart(u64),
    Discard(u64),
    Cancel(u64),
    Retry(u64),
    Again(u64),
    Remove(u64),
    Explore(std::path::PathBuf),
}

pub fn continue_download(state: &mut AppState, id: u64, restart: bool) {
    let started = if restart {
        state.library.continue_download(id, true)
    } else {
        state.library.request_resume(id)
    };
    if !started {
        state.folder_error = Some(if state.library.resume_pending(id) {
            "Resume pending until a slot opens in the running queue."
        } else {
            "Check available slots, the retry timer and saved progress."
        });
    } else {
        state.mode = crate::models::DownloadMode::Normal;
        state.destination = state
            .library
            .records()
            .first()
            .map(|r| r.request.folder.clone());
        state.folder_error = None;
        state.category = Category::All;
        state.search = None;
    }
}

pub fn list(ui: &mut Ui, bounds: Rect, state: &mut AppState, colors: Palette) {
    let filter = state
        .search
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    // All Downloads can render directly from the library, including long lists.
    let records = state.library.records();
    let matches = (state.category != Category::All || !filter.is_empty()).then(|| {
        records
            .iter()
            .filter(|record| record.matches(state.category, &filter))
            .collect::<Vec<_>>()
    });
    let queued = state.category == Category::Queued;
    let count = matches.as_ref().map_or(records.len(), Vec::len);
    let mut next = false;
    if count == 0 {
        if !queued && state.library.more() {
            state.library.load_more();
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(40));
            return;
        }
        ui.painter().text(
            bounds.center(),
            Align2::CENTER_CENTER,
            if queued && filter.is_empty() {
                "No queued downloads"
            } else {
                "No matching downloads"
            },
            theme::strong(theme::TITLE),
            colors.muted,
        );
        return;
    }

    let mut command = None;
    let mut child = ui.new_child(UiBuilder::new().id_salt("download-list").max_rect(bounds));
    child.set_clip_rect(bounds);
    child.spacing_mut().item_spacing.y = 0.;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(&mut child, 82., count, |ui, range| {
            next = range.end >= count;
            for i in range {
                let record = matches.as_ref().map_or_else(|| &records[i], |rows| rows[i]);
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 82.), Sense::hover());
                let row_ui = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(record.id));
                if let Some(action) = row(
                    &row_ui,
                    rect.shrink2(vec2(6., 0.)),
                    record,
                    colors,
                    &state.library.schedule,
                    state.library.resume_pending(record.id),
                ) {
                    command = Some(action);
                }
            }
        });
    // A double-click can span two states. Do not apply its second click
    // to a new control that just appeared under the pointer.
    if command.is_some()
        && ui.input(|i| {
            i.pointer.any_click()
                && i.pointer
                    .button_double_clicked(eframe::egui::PointerButton::Primary)
        })
    {
        return;
    }
    match command {
        Some(Command::Again(id)) => {
            if let Some(r) = records.iter().find(|r| r.id == id) {
                let known = r.current.status != Status::Locked;
                state.multiple = None;
                state.draft = Some(crate::app::Draft {
                    url: if known {
                        r.request.url.to_string()
                    } else {
                        String::new()
                    },
                    name: r.current.name.clone(),
                    edited: true,
                    mode: state.mode,
                    folder: if known {
                        Some(r.request.folder.clone())
                    } else {
                        state.destination.clone()
                    },
                });
            }
        }
        Some(Command::Queue(id, action)) => {
            if !state.library.queue_action(id, action) {
                state.folder_error = Some("Queue busy or changed. Check its order and try again.");
            }
        }
        Some(Command::RetryNow(id)) => state.library.retry_now_id(id),
        Some(Command::Replace(id)) => state.replacement = Some((id, String::new())),
        Some(Command::Pause(id)) => state.library.pause_id(id),
        Some(Command::KeepPaused(id)) => {
            state.library.cancel_resume(id);
            state.folder_error = None;
        }
        Some(Command::Resume(id)) => continue_download(state, id, false),
        Some(Command::Restart(id)) if !state.library.can_launch(id) => {
            state.folder_error = Some("All available slots are in use. Try again when one opens.")
        }
        Some(Command::Restart(id)) => state.confirm = Some(Confirm::Restart(id)),
        Some(Command::Discard(_)) if state.library.cleaning() => {
            state.folder_error = Some("Finishing the previous cancellation. Please try again.")
        }
        Some(Command::Discard(id)) => state.library.discard(id, false),
        Some(Command::Cancel(id)) => state.library.cancel_id(id),
        Some(Command::Retry(id)) if !state.library.can_launch(id) => {
            state.folder_error = Some("All available slots are in use. Try again when one opens.")
        }
        Some(Command::Retry(id)) => {
            state.library.retry(id);
            state.mode = crate::models::DownloadMode::Normal;
            state.destination = state
                .library
                .records()
                .first()
                .map(|r| r.request.folder.clone());
            state.folder_error = None;
            state.category = Category::All;
            state.search = None;
        }
        Some(Command::Remove(id))
            if records
                .iter()
                .any(|r| r.id == id && matches!(r.current.status, Status::Paused(_))) =>
        {
            state.confirm = Some(Confirm::Remove(id))
        }
        Some(Command::Remove(id)) => state.library.remove(id),
        Some(Command::Explore(path)) => {
            state.folder_action(folders::Action::Explore(path), ui.ctx())
        }
        None => {
            if next && !queued && state.library.more() && !state.library.saving() {
                state.library.load_more();
                ui.ctx().request_repaint()
            }
            return;
        }
    }
    ui.ctx().request_repaint();
}

fn row(
    ui: &Ui,
    rect: Rect,
    record: &Record,
    colors: Palette,
    schedule: &Scheduler,
    pending_resume: bool,
) -> Option<Command> {
    let current = &record.current;
    let stats = current.progress;
    let p = ui.painter();
    let left = rect.left() + 36.;
    let right = rect.right();
    let top = rect.top();
    let icon = Category::from_filename(&current.name)
        .map(category_icon)
        .unwrap_or(Icon::Document);
    icon.paint(p, rect.left_center() + vec2(11., 0.), colors.secondary);
    p.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1., colors.line),
    );

    let active = current.status.active() || current.status == Status::Discarding;
    let paused = matches!(current.status, Status::Paused(_));
    let server_wait = current.server_wait();
    let waiting = matches!(current.status, Status::Waiting(..));
    let end = right
        - if waiting {
            244.
        } else if paused {
            222.
        } else if matches!(current.status, Status::Completed | Status::Missing) {
            180.
        } else {
            138.
        };
    let title = Rect::from_min_max(pos2(left, top + 9.), pos2(end - 68., top + 36.));
    let path = record.request.folder.join(&current.name);
    components::clipped(
        ui,
        title,
        &current.name,
        theme::strong(theme::BODY.size),
        colors.text,
        &format!("{}\nNormal mode", path.display()),
    );

    if current.status == Status::Queued {
        let position = schedule.position(record.id)?;
        let mut detail = format!("Queued   ·   {position} of {}", schedule.len());
        if let Some(bytes) = stats.total {
            detail.push_str(&format!("   ·   {}", size(bytes)))
        }
        p.text(
            pos2(left, top + 52.),
            Align2::LEFT_CENTER,
            detail,
            theme::SMALL,
            colors.secondary,
        );
        let rect = Rect::from_center_size(pos2(right - 51., top + 41.), vec2(102., 34.));
        let response = components::button(ui, rect, "Queue actions", colors);
        p.rect_filled(
            rect,
            theme::RADIUS,
            if response.hovered() {
                colors.selected
            } else {
                colors.hover
            },
        );
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Actions  ···",
            theme::BODY,
            colors.text,
        );
        let mut selected = None;
        eframe::egui::Popup::menu(&response).show(|ui| {
            ui.set_min_width(166.);
            for (label, action, enabled) in [
                ("Start Next", Action::Next, true),
                ("Move Up", Action::Up, position > 1),
                ("Move Down", Action::Down, position < schedule.len()),
                ("Move to Top", Action::Top, position > 1),
                ("Move to Bottom", Action::Bottom, position < schedule.len()),
                ("Remove from Queue", Action::Remove, true),
            ] {
                if action == Action::Remove {
                    ui.separator();
                }
                if ui
                    .add_enabled(enabled, eframe::egui::Button::new(label))
                    .clicked()
                {
                    selected = Some(Command::Queue(record.id, action));
                    ui.close();
                }
            }
        });
        return selected;
    }

    let action = Rect::from_center_size(pos2(right - 43., top + 41.), vec2(86., 34.));
    let mut command = None;
    let details = match current.status {
        Status::Saving => "Saving pause…".into(),
        Status::Locked | Status::Interrupted => {
            let locked = current.status == Status::Locked;
            if components::action(
                ui,
                action.translate(vec2(-39., 0.)),
                if locked { "New URL" } else { "Again" },
                None,
                false,
                colors,
            ) {
                command = Some(Command::Again(record.id))
            }
            if locked {
                "Cannot unlock source. Use a new URL for a fresh download."
            } else {
                "Interrupted · Start a new copy. Old partial left untouched."
            }
            .into()
        }
        Status::Completed | Status::Missing => {
            if components::action(
                ui,
                action.translate(vec2(-77., 0.)),
                "Again",
                None,
                false,
                colors,
            ) {
                command = Some(Command::Again(record.id))
            }
            if components::icon_button(
                ui,
                Rect::from_center_size(pos2(right - 53., top + 41.), vec2(34., 34.)),
                "Open containing folder",
                Icon::Folder,
                colors,
            ) {
                command = Some(Command::Explore(record.request.folder.clone()));
            }
            if current.status == Status::Missing {
                "File missing or unavailable".to_owned()
            } else {
                format!("Completed   ·   {}", size(stats.bytes))
            }
        }
        Status::Cancelled | Status::Failed(_) => {
            if components::action(
                ui,
                action.translate(vec2(-39., 0.)),
                "Retry",
                None,
                false,
                colors,
            ) {
                command = Some(Command::Retry(record.id));
            }
            match current.status {
                Status::Failed(message) => format!("Failed   ·   {message}"),
                _ => format!("Cancelled   ·   {} received", size(stats.bytes)),
            }
        }
        status => {
            if matches!(
                status,
                Status::Connecting
                    | Status::Downloading
                    | Status::Resuming
                    | Status::Verifying
                    | Status::Waiting(..)
            ) && components::action(ui, action, "Cancel", None, false, colors)
            {
                command = Some(Command::Cancel(record.id))
            }
            let icon = Rect::from_center_size(pos2(right - 126., top + 41.), vec2(34., 34.));
            if matches!(status, Status::Waiting(_, false))
                && components::action(
                    ui,
                    action.translate(vec2(-148., 0.)),
                    "Retry now",
                    None,
                    false,
                    colors,
                )
            {
                command = Some(Command::RetryNow(record.id))
            }
            if (status == Status::Downloading || waiting)
                && components::icon_button(ui, icon, "Pause download", Icon::Pause, colors)
            {
                command = Some(Command::Pause(record.id))
            }
            if let Status::Paused(reason) = status {
                let replace = current
                    .receipt
                    .as_ref()
                    .is_some_and(|r| !r.sealed && r.resumable())
                    && stats.bytes > 0;
                let y = if replace { top + 6. } else { top + 24. };
                if replace
                    && !pending_resume
                    && components::action(
                        ui,
                        Rect::from_min_size(pos2(right - 214., top + 44.), vec2(176., 26.)),
                        "Replace URL",
                        None,
                        false,
                        colors,
                    )
                {
                    command = Some(Command::Replace(record.id))
                }
                let resume = Rect::from_min_size(pos2(right - 214., y), vec2(97., 34.));
                if server_wait > 0 {
                    p.text(
                        resume.center(),
                        Align2::CENTER_CENTER,
                        format!("Wait {server_wait}s"),
                        theme::CAPTION,
                        colors.secondary,
                    );
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs(1));
                } else if pending_resume {
                    if components::action(ui, resume, "Stay paused", None, false, colors) {
                        command = Some(Command::KeepPaused(record.id))
                    }
                } else if matches!(reason, PauseReason::Restart(_)) {
                    if components::action(ui, resume, "Restart", None, false, colors) {
                        command = Some(Command::Restart(record.id))
                    }
                } else if components::action(
                    ui,
                    resume,
                    if reason == PauseReason::Finish {
                        "Finish"
                    } else if reason == PauseReason::Unavailable {
                        "Retry"
                    } else {
                        "Resume"
                    },
                    Some(Icon::Play),
                    false,
                    colors,
                ) {
                    command = Some(Command::Resume(record.id))
                }
                if components::action(
                    ui,
                    Rect::from_min_size(pos2(right - 110., y), vec2(72., 34.)),
                    "Cancel",
                    None,
                    false,
                    colors,
                ) {
                    command = Some(Command::Discard(record.id))
                }
                let info = match reason {
                    _ if pending_resume => "Resume pending · Waiting for a queue slot.",
                    PauseReason::Recovered => "Interrupted · Saved data verified. Ready to resume.",
                    PauseReason::Finish => "Verified · Finish saving without downloading again.",
                    PauseReason::Start => "Interrupted before any data arrived. Resume to retry.",
                    PauseReason::Unavailable => {
                        "Destination unavailable. Reconnect or unlock it and retry."
                    }
                    PauseReason::Ready if current.persistent => "Saved · Resume when ready.",
                    PauseReason::Ready => "Saved until you exit Ethoria.",
                    PauseReason::Restart(msg) | PauseReason::Retry(msg) => msg,
                };
                components::clipped(
                    ui,
                    Rect::from_min_max(pos2(left, top + 49.), pos2(end, top + 70.)),
                    info,
                    theme::CAPTION,
                    colors.secondary,
                    info,
                );
            }
            let y = top + if paused { 73. } else { 67. };
            let bar = Rect::from_min_max(pos2(left, y), pos2(end, y + 3.));
            p.rect_filled(bar, 2, colors.border);
            if let Some(fraction) = stats.fraction() {
                let mut done = bar;
                done.set_width(bar.width() * fraction as f32);
                p.rect_filled(done, 2, colors.text);
                let percent = (fraction * 1000.).floor() / 10.;
                p.text(
                    pos2(end, top + 22.),
                    Align2::RIGHT_CENTER,
                    format!("{percent:.1}%"),
                    theme::CAPTION,
                    colors.secondary,
                );
            } else {
                // A static dotted track distinguishes an unknown length from 0%.
                for x in (0..bar.width() as usize).step_by(9) {
                    p.circle_filled(
                        bar.left_center() + vec2(x as f32, 0.),
                        1.4,
                        colors.secondary,
                    );
                }
            }
            match status {
                Status::Paused(_) => format!(
                    "Paused   ·   {} / {}   ·   0 B/s",
                    size(stats.bytes),
                    stats.total.map(size).unwrap_or_else(|| "unknown".into())
                ),
                Status::Pausing => "Pausing…".into(),
                Status::Resuming => "Requesting remaining bytes…".into(),
                Status::Verifying => "Verifying downloaded data…".into(),
                Status::Finalizing => "Finishing file…".into(),
                Status::Waiting(0, _) => "Retry ready · Waiting for a free slot".into(),
                Status::Waiting(n, _) => format!(
                    "Connection lost · Retrying in {n}s · {} saved",
                    size(stats.bytes)
                ),
                Status::Discarding => "Discarding saved file…".into(),
                Status::Connecting => "Connecting…".into(),
                Status::Cancelling => "Cancelling…".into(),
                _ => {
                    let total = stats.total.map(size).unwrap_or_else(|| "unknown".into());
                    let eta = stats.eta().map(time).unwrap_or_else(|| "unknown".into());
                    format!(
                        "Downloading   ·   {} / {total}   ·   {}/s   ·   ETA {eta}",
                        size(stats.bytes),
                        size(stats.rate)
                    )
                }
            }
        }
    };
    let detail = if paused {
        Rect::from_min_max(pos2(left, top + 30.), pos2(end, top + 50.))
    } else {
        Rect::from_min_max(pos2(left, top + 35.), pos2(end, top + 63.))
    };
    components::clipped(
        ui,
        detail,
        &details,
        theme::SMALL,
        colors.secondary,
        &details,
    );
    let remove = Rect::from_center_size(pos2(right - 16., top + 41.), vec2(32., 34.));
    if !active
        && current.status != Status::Saving
        && components::icon_button(
            ui,
            remove,
            if paused {
                "Remove and discard saved progress"
            } else {
                "Remove from list"
            },
            Icon::Close,
            colors,
        )
    {
        command = Some(Command::Remove(record.id));
    }
    command
}
