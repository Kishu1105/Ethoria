use super::{
    components,
    icons::Icon,
    sidebar::category_icon,
    theme::{self, Palette},
};
use crate::{
    app::AppState,
    download::{
        Record, Status,
        progress::{size, time},
    },
    folders,
    models::Category,
};
use eframe::egui::{Align2, Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

enum Command {
    Cancel,
    Retry(u64),
    Remove(u64),
    Explore(std::path::PathBuf),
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
    match command {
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

    let active = current.status.active();
    let end = right - if active { 100. } else { 138. };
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
            if status != Status::Cancelling
                && components::action(ui, action, "Cancel", None, false, colors)
            {
                command = Some(Command::Cancel);
            }
            let bar = Rect::from_min_max(pos2(left, top + 67.), pos2(end, top + 70.));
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
    let detail = Rect::from_min_max(pos2(left, top + 35.), pos2(end, top + 63.));
    components::clipped(
        ui,
        detail,
        &details,
        theme::SMALL,
        colors.secondary,
        &details,
    );
    let remove = Rect::from_center_size(pos2(right - 16., top + 41.), vec2(32., 34.));
    if !active && components::icon_button(ui, remove, "Remove from list", Icon::Close, colors) {
        command = Some(Command::Remove(record.id));
    }
    command
}
