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
};
use eframe::egui::{Align2, Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

enum Command {
    Pause,
    Resume(u64),
    Restart(u64),
    Discard(u64),
    Cancel,
    Retry(u64),
    Remove(u64),
    Explore(std::path::PathBuf),
}

pub fn continue_download(state: &mut AppState, id: u64, restart: bool) {
    if state.library.active() {
        state.folder_error = Some("Pause or finish the active transfer first.");
    } else if state.library.continue_download(id, restart) {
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
    let count = matches.as_ref().map_or(records.len(), Vec::len);
    if count == 0 {
        ui.painter().text(
            bounds.center(),
            Align2::CENTER_CENTER,
            "No matching downloads",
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
            for i in range {
                let record = matches.as_ref().map_or_else(|| &records[i], |rows| rows[i]);
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 82.), Sense::hover());
                let row_ui = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(record.id));
                if let Some(action) = row(&row_ui, rect.shrink2(vec2(6., 0.)), record, colors) {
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
        Some(Command::Pause) => state.library.pause(),
        Some(Command::Resume(id)) => continue_download(state, id, false),
        Some(Command::Restart(_)) if state.library.active() => {
            state.folder_error = Some("Pause or finish the active transfer first.")
        }
        Some(Command::Restart(id)) => state.confirm = Some(Confirm::Restart(id)),
        Some(Command::Discard(_)) if state.library.cleaning() => {
            state.folder_error = Some("Finishing the previous cancellation. Please try again.")
        }
        Some(Command::Discard(id)) => state.library.discard(id, false),
        Some(Command::Cancel) => state.library.cancel(),
        Some(Command::Retry(_)) if state.library.active() => {
            state.folder_error = Some("Finish the active transfer before retrying.")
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
        None => return,
    }
    ui.ctx().request_repaint();
}

fn row(ui: &Ui, rect: Rect, record: &Record, colors: Palette) -> Option<Command> {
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
    let end = right - if paused { 222. } else { 138. };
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

    let action = Rect::from_center_size(pos2(right - 43., top + 41.), vec2(86., 34.));
    let mut command = None;
    let details = match current.status {
        Status::Completed => {
            if components::icon_button(
                ui,
                action.translate(vec2(-35., 0.)),
                "Open containing folder",
                Icon::Folder,
                colors,
            ) {
                command = Some(Command::Explore(record.request.folder.clone()));
            }
            format!("Completed   ·   {}", size(stats.bytes))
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
                Status::Connecting | Status::Downloading | Status::Resuming
            ) && components::action(ui, action, "Cancel", None, false, colors)
            {
                command = Some(Command::Cancel)
            }
            let icon = Rect::from_center_size(pos2(right - 126., top + 41.), vec2(34., 34.));
            if status == Status::Downloading
                && components::icon_button(ui, icon, "Pause download", Icon::Pause, colors)
            {
                command = Some(Command::Pause)
            }
            if let Status::Paused(reason) = status {
                let resume = Rect::from_min_size(pos2(right - 214., top + 24.), vec2(97., 34.));
                if matches!(reason, PauseReason::Restart(_)) {
                    if components::action(ui, resume, "Restart", None, false, colors) {
                        command = Some(Command::Restart(record.id))
                    }
                } else if components::action(ui, resume, "Resume", Some(Icon::Play), false, colors)
                {
                    command = Some(Command::Resume(record.id))
                }
                if components::action(
                    ui,
                    Rect::from_min_size(pos2(right - 110., top + 24.), vec2(72., 34.)),
                    "Cancel",
                    None,
                    false,
                    colors,
                ) {
                    command = Some(Command::Discard(record.id))
                }
                let info = match reason {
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
                Status::Resuming => "Checking saved file…".into(),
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
