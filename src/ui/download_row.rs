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
        allocation::Priority,
        progress::{size, time},
    },
    folders,
    models::Category,
    queue::{Action, Scheduler},
};
use eframe::egui::{Align2, Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

#[derive(Clone)]
enum Command {
    Priority(u64, Priority),
    Speed(u64, super::speed::Choice),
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
        let msg = if !filter.is_empty() {
            "No matching downloads"
        } else {
            match state.category {
                Category::Active => "No active downloads",
                Category::Queued => "Your queue is empty",
                Category::Paused => "No paused downloads",
                Category::Completed => "No completed downloads",
                _ => "No matching downloads",
            }
        };
        ui.painter().text(
            bounds.center(),
            Align2::CENTER_CENTER,
            msg,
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
        .show_viewport(&mut child, |ui, viewport| {
            let origin = ui.max_rect().min;
            let width = ui.available_width() - 10.;
            let mut y = 0.;
            for i in 0..count {
                let record = matches.as_ref().map_or_else(|| &records[i], |rows| rows[i]);
                let h = height(record.current.status);
                let top = y;
                y += h;
                if y <= viewport.top() || top >= viewport.bottom() {
                    continue;
                }
                next = i + 1 == count;
                let rect = Rect::from_min_size(origin + vec2(0., top), vec2(width, h));
                let row_ui = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(record.id));
                if let Some(action) = row(
                    &row_ui,
                    rect,
                    record,
                    colors,
                    &state.library.schedule,
                    state.library.resume_pending(record.id),
                    state.library.speed_limit(record.id),
                ) {
                    command = Some(action)
                }
            }
            ui.set_min_height(y);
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
        Some(Command::Priority(id, priority)) => {
            if !state.library.set_priority(id, priority) {
                state.folder_error = Some("Download changed or history is busy. Try again.");
            }
        }
        Some(Command::Speed(id, choice)) => super::speed::choose(state, id, choice),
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
        Some(Command::Discard(id)) => state.confirm = Some(Confirm::Cancel(id, true)),
        Some(Command::Cancel(id)) => state.confirm = Some(Confirm::Cancel(id, false)),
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

fn height(status: Status) -> f32 {
    if status.active() || matches!(status, Status::Paused(_)) {
        theme::ROW
    } else {
        theme::SHORT_ROW
    }
}

fn row(
    ui: &Ui,
    rect: Rect,
    record: &Record,
    c: Palette,
    schedule: &Scheduler,
    pending: bool,
    limit: crate::download::bandwidth::Limit,
) -> Option<Command> {
    use eframe::egui::{Id, Popup};
    let id = record.id;
    let s = &record.current;
    let status = s.status;
    let stats = s.progress;
    let p = ui.painter();
    let y = rect.top();
    let x = rect.right();
    let center = rect.center().y;
    let mut left = rect.left() + 48.;
    let configurable = status.configurable();
    let cell = |column: f32| {
        Rect::from_center_size(
            pos2(x - 20. - column * 36., center),
            vec2(theme::TOOL, theme::TOOL),
        )
    };
    let surface = ui.interact(rect, Id::unique(("row", id)), Sense::click());
    if surface.hovered() {
        p.rect_filled(rect, theme::COMPACT, c.base.lerp_to_gamma(c.text, 0.036));
    }
    p.hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(theme::HAIR, c.line),
    );
    let icon = Category::from_filename(&s.name)
        .map(category_icon)
        .unwrap_or_else(|| {
            if s.name
                .rsplit('.')
                .next()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("iso"))
            {
                Icon::Disc
            } else {
                Icon::File
            }
        });
    icon.draw(
        p,
        pos2(rect.left() + 20., center),
        c.secondary,
        theme::FILE_ICON / 17.,
    );
    let mut indicator = |icon: Icon, key: &str, label: &str| {
        let center = pos2(left + 8., y + 19.);
        icon.paint(p, center, c.secondary);
        let response = ui.interact(
            Rect::from_center_size(center, vec2(20., 22.)),
            ui.scope_id().with(key),
            Sense::hover(),
        );
        response.widget_info(|| {
            eframe::egui::WidgetInfo::labeled(eframe::egui::Role::Label, true, label)
        });
        response.on_hover_text(label);
        left += 22.;
    };
    if configurable {
        match record.priority {
            Priority::High => indicator(
                Icon::High,
                "priority",
                "High priority · Shares bandwidth when a global speed limit is enabled.",
            ),
            Priority::Low => indicator(
                Icon::Low,
                "priority",
                "Low priority · Shares bandwidth when a global speed limit is enabled.",
            ),
            Priority::Normal => {}
        }
        if limit.bytes() != 0 {
            indicator(
                Icon::Gauge,
                "file-limit",
                &format!("Individual speed limit · {}", limit.label()),
            );
        }
    }
    let more = components::tool(ui, cell(0.), "More download actions", Icon::More, true, c);
    let mut command = None;
    let wait = s.server_wait();
    if wait > 0 && matches!(status, Status::Paused(_) | Status::Failed(_)) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(1));
    }
    let can_cancel = matches!(
        status,
        Status::Connecting
            | Status::Downloading
            | Status::Resuming
            | Status::Verifying
            | Status::Waiting(..)
            | Status::Paused(_)
    );
    let primary_enabled = wait == 0 || matches!(status, Status::Waiting(..));
    let primary = match status {
        Status::Downloading | Status::Waiting(..) => {
            Some(("Pause download", Icon::Pause, Command::Pause(id)))
        }
        Status::Paused(_) if pending => Some(("Stay paused", Icon::Pause, Command::KeepPaused(id))),
        Status::Paused(PauseReason::Restart(_)) => {
            Some(("Restart download", Icon::Retry, Command::Restart(id)))
        }
        Status::Paused(reason) => Some((
            match reason {
                PauseReason::Unavailable => "Retry recovery",
                PauseReason::Finish => "Finish saving",
                _ => "Resume download",
            },
            Icon::Play,
            Command::Resume(id),
        )),
        Status::Completed | Status::Missing => Some((
            "Open containing folder",
            Icon::Folder,
            Command::Explore(record.request.folder.clone()),
        )),
        Status::Failed(_) | Status::Cancelled => {
            Some(("Retry download", Icon::Retry, Command::Retry(id)))
        }
        Status::Locked | Status::Interrupted => {
            Some(("New download", Icon::Plus, Command::Again(id)))
        }
        _ => None,
    };
    let primary_cell = cell(if can_cancel { 2. } else { 1. });
    let with_bar = height(status) == theme::ROW;
    let end = if with_bar {
        cell(2.).left()
    } else if primary.is_some() {
        primary_cell.left()
    } else {
        cell(0.).left()
    } - 12.;
    let title = Rect::from_min_max(
        pos2(left, y + 5.),
        pos2(end - if with_bar { 66. } else { 0. }, y + 32.),
    );
    components::clipped(
        ui,
        title,
        &s.name,
        theme::strong(15.),
        c.text,
        &format!(
            "{}\nNormal mode",
            record.request.folder.join(&s.name).display()
        ),
    );
    let queue = schedule.position(id);
    let detail = match status {
        Status::Queued => format!(
            "Queued   ·   {} of {}{}",
            queue?,
            schedule.len(),
            stats
                .total
                .map_or_else(String::new, |b| format!("   ·   {}", size(b)))
        ),
        Status::Completed => format!("Completed   ·   {}", size(stats.bytes)),
        Status::Missing => "File missing or unavailable".into(),
        Status::Cancelled => format!("Cancelled   ·   {} received", size(stats.bytes)),
        Status::Failed(message) => format!("Failed   ·   {message}"),
        Status::Locked => "Cannot unlock source. Use a new URL.".into(),
        Status::Interrupted => "Interrupted · Start a new copy. Old partial left untouched.".into(),
        Status::Saving => "Saving pause…".into(),
        Status::Discarding => "Discarding saved file…".into(),
        Status::Unsaved(e) => e.to_owned(),
        Status::Paused(_) if wait > 0 => format!("Wait {wait}s before resuming"),
        Status::Paused(_) if pending => "Resume pending · Waiting for a slot".into(),
        Status::Paused(reason) => match reason {
            PauseReason::Ready if s.persistent => "Paused · Saved",
            PauseReason::Ready => "Paused until exit",
            PauseReason::Recovered => "Interrupted · Verified, ready to resume",
            PauseReason::Finish => "Verified · Finish saving",
            PauseReason::Start => "Interrupted · No data saved",
            PauseReason::Unavailable => "Recovery required · Check destination",
            PauseReason::Restart(e) | PauseReason::Retry(e) => e,
        }
        .to_owned(),
        Status::Connecting => "Connecting…".into(),
        Status::Verifying => "Verifying saved bytes…".into(),
        Status::Finalizing => "Finishing file…".into(),
        Status::Resuming => "Requesting remaining bytes…".into(),
        Status::Pausing => "Pausing…".into(),
        Status::Cancelling => "Cancelling…".into(),
        Status::Waiting(0, _) => "Retry ready · Waiting for a slot".into(),
        Status::Waiting(n, _) => format!("Connection lost · Retrying in {n}s"),
        Status::Downloading => format!(
            "{}/s    ETA {}",
            size(stats.rate),
            stats.eta().map(time).unwrap_or_else(|| "—".into())
        ),
    };
    if with_bar {
        let track = Rect::from_min_max(pos2(left, y + 36.), pos2(end, y + 36. + theme::TRACK));
        p.rect_filled(track, 2, c.border);
        if let Some(f) = stats.fraction() {
            let mut done = track;
            done.set_width(track.width() * f as f32);
            p.rect_filled(
                done,
                2,
                if matches!(status, Status::Paused(_)) {
                    c.muted
                } else {
                    c.text
                },
            );
            p.text(
                pos2(end, title.center().y),
                Align2::RIGHT_CENTER,
                format!("{:.1}%", (f * 1000.).floor() / 10.),
                theme::CAPTION,
                c.secondary,
            );
        } else {
            for dx in (2..track.width() as usize).step_by(9) {
                p.circle_filled(track.left_center() + vec2(dx as f32, 0.), 1.3, c.secondary);
            }
        }
        let amount = format!(
            "{} / {}",
            size(stats.bytes),
            stats.total.map(size).unwrap_or_else(|| "unknown".into())
        );
        let split = left + (track.width() * 0.44).min(230.);
        components::clipped(
            ui,
            Rect::from_min_max(pos2(left, y + 45.), pos2(split - 6., y + 68.)),
            &amount,
            theme::CAPTION,
            c.secondary,
            &amount,
        );
        let font = if status == Status::Downloading {
            theme::CAPTION
        } else {
            theme::META
        };
        let width = p
            .layout_no_wrap(detail.clone(), font.clone(), c.secondary)
            .size()
            .x;
        components::clipped(
            ui,
            Rect::from_min_max(
                pos2(split.max(end - width - 1.), y + 45.),
                pos2(end, y + 68.),
            ),
            &detail,
            font,
            c.secondary,
            &detail,
        );
    } else {
        components::clipped(
            ui,
            Rect::from_min_max(pos2(left, y + 30.), pos2(end, y + 52.)),
            &detail,
            theme::META,
            c.secondary,
            &detail,
        );
    }
    let cancel = || {
        if matches!(status, Status::Paused(_)) {
            Command::Discard(id)
        } else {
            Command::Cancel(id)
        }
    };
    if can_cancel
        && components::tool(
            ui,
            cell(1.),
            "Cancel download and discard progress",
            Icon::Stop,
            true,
            c,
        )
        .clicked()
    {
        command = Some(cancel())
    }
    let actions = |ui: &mut Ui| {
        let mut selected = None;
        if configurable {
            if let Some(choice) =
                super::speed::submenu(ui, "Speed limit", |ui| super::speed::presets(ui, limit))
            {
                ui.close();
                return Some(Command::Speed(id, choice));
            }
            if let Some(priority) = super::speed::submenu(ui, "Priority", |ui| {
                super::speed::priorities(ui, record.priority)
            }) {
                ui.close();
                return Some(Command::Priority(id, priority));
            }
        }
        if let Some(pos) = queue {
            for (name, op, enabled) in [
                ("Start Next", Action::Next, true),
                ("Move Up", Action::Up, pos > 1),
                ("Move Down", Action::Down, pos < schedule.len()),
                ("Move to Top", Action::Top, pos > 1),
                ("Move to Bottom", Action::Bottom, pos < schedule.len()),
                ("Remove from Queue", Action::Remove, true),
            ] {
                if op == Action::Remove {
                    ui.separator();
                }
                if components::item(ui, name, enabled) {
                    selected = Some(Command::Queue(id, op))
                }
            }
            return selected;
        }
        if let Some((label, _, op)) = &primary
            && components::item(ui, label, primary_enabled)
        {
            selected = Some(op.clone())
        }
        if matches!(status, Status::Waiting(_, false)) && components::item(ui, "Retry now", true) {
            selected = Some(Command::RetryNow(id))
        }
        if matches!(status, Status::Paused(_))
            && !pending
            && stats.bytes > 0
            && s.receipt
                .as_ref()
                .is_some_and(|r| !r.sealed && r.resumable())
            && components::item(ui, "Replace URL", true)
        {
            selected = Some(Command::Replace(id))
        }
        if matches!(status, Status::Completed | Status::Missing)
            && components::item(ui, "Download again", true)
        {
            selected = Some(Command::Again(id))
        }
        if can_cancel {
            ui.separator();
            if components::item(ui, "Cancel download…", true) {
                selected = Some(cancel())
            }
        }
        if !status.active()
            && !matches!(
                status,
                Status::Saving | Status::Discarding | Status::Unsaved(_)
            )
            && components::item(ui, "Remove from history", true)
        {
            selected = Some(Command::Remove(id))
        }
        if selected.is_none() && primary.is_none() && !can_cancel {
            ui.label(&detail);
        }
        selected
    };
    for popup in [
        Popup::menu(&more).id(Id::unique(("options", id))),
        Popup::context_menu(&surface).id(Id::unique(("context", id))),
    ] {
        if let Some(response) = popup.show(actions)
            && response.inner.is_some()
        {
            command = response.inner
        }
    }
    if let Some((label, icon, op)) = primary {
        let tip = if primary_enabled {
            label
        } else {
            "Wait for the server retry timer to finish"
        };
        if components::tool(ui, primary_cell, tip, icon, primary_enabled, c).clicked()
            && primary_enabled
        {
            command = Some(op)
        }
    }
    command
}
#[test]
fn mixed_rows_keep_metadata_inside_minimum_width() {
    use crate::download::Request;
    use eframe::egui::{Context, RawInput, Shape, Theme};
    let mut state = AppState::default();
    let dir = tempfile::tempdir().unwrap();
    state
        .library
        .enqueue(
            vec![Request {
                url: "http://127.0.0.1:1/sample.iso".parse().unwrap(),
                edited: None,
                folder: dir.path().into(),
            }],
            false,
        )
        .unwrap();
    let ctx = Context::default();
    theme::install(&ctx, Theme::Dark, theme::fonts());
    let mut out = ctx.run_ui(RawInput::default(), |ui| {
        let mut r = state.library.records()[0].clone();
        r.current.name = "Desktop-".repeat(25) + ".iso";
        r.current.progress.total = Some(u64::MAX);
        r.current.progress.bytes = 1 << 48;
        r.current.progress.rate = 1 << 34;
        let mut y = 0.;
        for (i, status) in [
            Status::Downloading,
            Status::Downloading,
            Status::Downloading,
            Status::Paused(PauseReason::Recovered),
            Status::Interrupted,
            Status::Completed,
        ]
        .into_iter()
        .enumerate()
        {
            r.id = i as u64 + 10;
            r.current.status = status;
            let rect = Rect::from_min_size(pos2(0., y), vec2(610., height(status)));
            let child = ui.new_child(UiBuilder::new().id_salt(i).max_rect(rect));
            assert!(
                row(
                    &child,
                    rect,
                    &r,
                    Palette::new(Theme::Dark),
                    &state.library.schedule,
                    false,
                    crate::download::bandwidth::Limit::Unlimited
                )
                .is_none()
            );
            y += rect.height();
        }
    });
    out.textures_delta.clear();
    let mut labels = Vec::new();
    for shape in out.shapes {
        if let Shape::Text(t) = shape.shape {
            assert!(t.pos.x + t.galley.size().x <= 611.);
            labels.push(t.galley.text().to_owned());
        }
    }
    assert_eq!(labels.iter().filter(|s| s.contains("ETA")).count(), 3);
    assert!(labels.iter().any(|s| s.starts_with("Completed")));
    assert_eq!(
        labels
            .iter()
            .filter(|s| s.starts_with("Interrupted"))
            .count(),
        2
    );
}
