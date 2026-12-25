use eframe::egui::{Align2, Id, Key, Modifiers, Rect, Stroke, StrokeKind, Theme, Ui, pos2, vec2};

use super::{
    Waveform, components, download_row,
    icons::{self, Icon},
    theme::{self, CONTROL, GAP, GUTTER, INSET, PANEL_RADIUS, Palette, RADIUS},
};
use crate::{
    app::AppState,
    download::progress,
    models::{Category, DownloadMode},
};

const NEW_WIDTH: f32 = 158.;

pub fn show(ui: &mut Ui, bounds: Rect, state: &mut AppState, colors: Palette, wave: &mut Waveform) {
    let inset = bounds.shrink2(vec2(GUTTER, 0.));
    let top = Rect::from_min_size(inset.min + vec2(0., 24.), vec2(inset.width(), CONTROL));
    header(ui, top, state, colors);

    let speed_height = (bounds.height() * 0.228).clamp(156., theme::PANEL);
    let speed_panel = Rect::from_min_size(
        top.left_bottom() + vec2(0., 20.),
        vec2(top.width(), speed_height),
    );
    speed(ui, speed_panel, &mut state.mode, wave, state.library.rate());
    let footer = Rect::from_min_max(bounds.left_bottom() - vec2(0., theme::STATUS), bounds.max);
    status(ui, footer, state, colors);

    let mut list = Rect::from_min_max(speed_panel.left_bottom(), pos2(inset.right(), footer.top()));
    queue_bar(ui, list, state, colors);
    list.min.y += theme::TOOLBAR;
    if !state.library.records().is_empty()
        || state.category != Category::All
        || state.search.as_ref().is_some_and(|s| !s.is_empty())
    {
        download_row::list(ui, list, state, colors);
        return;
    }
    let center = list.center();
    icons::logo(ui.painter(), center - vec2(0., 50.), 5.1, colors.muted);
    ui.painter().text(
        center + vec2(0., 3.),
        Align2::CENTER_CENTER,
        "No downloads yet",
        theme::strong(theme::TITLE),
        colors.text,
    );
    let create = Rect::from_center_size(center + vec2(0., 53.), vec2(NEW_WIDTH, CONTROL));
    ui.push_id("empty-list", |ui| {
        if components::action(ui, create, "New Download", Some(Icon::Plus), false, colors) {
            state.new_download();
        }
    });
}

fn queue_bar(ui: &Ui, bounds: Rect, state: &mut AppState, c: Palette) {
    use crate::{
        download::{PauseReason, Status},
        queue::Processing,
    };
    let y = bounds.top() + theme::TOOLBAR / 2.;
    let p = ui.painter();
    // Keep the middle of the toolbar clear in narrow windows.
    let caption = if bounds.width() >= 720. {
        "Concurrent downloads"
    } else {
        "Concurrent"
    };
    let label = p.text(
        pos2(bounds.left(), y),
        Align2::LEFT_CENTER,
        caption,
        theme::SMALL,
        c.secondary,
    );
    components::limit(
        ui,
        Rect::from_min_size(
            pos2(label.right() + theme::INSET, y - theme::TOOL / 2.),
            vec2(100., theme::TOOL),
        ),
        &mut state.library,
        c,
    );
    let start = label.right() + theme::INSET * 2. + 100.;
    let width = (bounds.right() - start - 244.).min(158.);
    super::speed::control(
        ui,
        Rect::from_min_size(pos2(start, y - theme::TOOL / 2.), vec2(width, theme::TOOL)),
        state,
        c,
    );
    let lib = &mut state.library;
    let right = bounds.right();
    let cell = |x| Rect::from_center_size(pos2(right - x, y), vec2(theme::TOOL, theme::TOOL));
    let queue = Rect::from_center_size(pos2(right - 74., y), vec2(148., theme::TOOL));
    let mode = lib.schedule.processing;
    let (caption, action) = match mode {
        Processing::Ready => ("Queue ready", "Start Queue"),
        Processing::Paused => ("Queue paused", "Resume Queue"),
        Processing::Running => ("Queue running", "Pause Queue"),
    };
    let toggle = components::button(ui, queue, "Queue controls", c).on_hover_text(match mode {
        Processing::Ready => "Start the queue to download waiting files",
        Processing::Paused => "Resume the queue to download waiting files",
        Processing::Running => "Pause the queue without stopping active downloads",
    });
    p.rect_filled(
        queue,
        theme::COMPACT,
        if toggle.hovered() {
            c.selected
        } else {
            c.hover
        },
    );
    p.text(
        queue.left_center() + vec2(12., 0.),
        Align2::LEFT_CENTER,
        caption,
        theme::strong(13.),
        c.text,
    );
    Icon::Down.paint(p, queue.right_center() - vec2(16., 0.), c.secondary);
    eframe::egui::Popup::menu(&toggle).show(|ui| {
        if components::item(ui, action, true) {
            if mode == Processing::Running {
                lib.pause_queue()
            } else if !lib.run_queue() {
                state.folder_error = Some("Saving history. Try again shortly.")
            }
            ui.ctx().request_repaint()
        }
    });
    let pause = lib.active()
        || (lib.schedule.running() && lib.schedule.len() > 0)
        || lib
            .records()
            .iter()
            .any(|r| matches!(r.current.status, Status::Paused(_)) && lib.resume_pending(r.id));
    let resume = (!lib.schedule.running() && lib.schedule.len() > 0)
        || lib.records().iter().any(|r| {
            matches!(
                r.current.status,
                Status::Paused(PauseReason::Ready | PauseReason::Start | PauseReason::Retry(_))
            ) && r.current.server_wait() == 0
        });
    if components::tool(
        ui,
        cell(212.),
        "Pause all eligible downloads and the queue",
        Icon::Pause,
        pause,
        c,
    )
    .clicked()
        && pause
    {
        let n = lib.pause_all();
        state.folder_error =
            (n > 0).then_some("Some transfers cannot safely pause yet and will continue.");
        ui.ctx().request_repaint()
    }
    if components::tool(
        ui,
        cell(172.),
        "Resume eligible downloads and run the queue",
        Icon::Play,
        resume,
        c,
    )
    .clicked()
        && resume
    {
        lib.resume_all();
        ui.ctx().request_repaint()
    }
    p.hline(
        bounds.x_range(),
        bounds.top() + theme::TOOLBAR,
        Stroke::new(theme::HAIR, c.line),
    );
}
fn header(ui: &mut Ui, rect: Rect, state: &mut AppState, colors: Palette) {
    let title = match state.category {
        Category::All => "Downloads",
        category => category.label(),
    };
    let heading = ui.painter().text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        title,
        theme::strong(theme::HEADING),
        colors.text,
    );
    let create = Rect::from_min_size(
        rect.right_top() - vec2(NEW_WIDTH, 0.),
        vec2(NEW_WIDTH, CONTROL),
    );
    let more = Rect::from_min_size(create.min - vec2(CONTROL + GAP, 0.), vec2(CONTROL, CONTROL));
    let search = more.translate(vec2(-CONTROL - GAP, 0.));
    let menu = components::tool(ui, more, "History options", Icon::More, true, colors);
    eframe::egui::Popup::menu(&menu).show(|ui| {
        let counts = state.counts();
        let saved = state.library.journal.is_some() && !state.library.saving();
        for (label, all, enabled) in [
            ("Clear completed history", false, counts.completed > 0),
            (
                "Clear inactive history",
                true,
                counts.completed > 0
                    || state.library.records().iter().any(|r| {
                        matches!(
                            r.current.status,
                            crate::download::Status::Cancelled | crate::download::Status::Failed(_)
                        )
                    }),
            ),
        ] {
            if components::item(ui, label, saved && enabled) {
                state.confirm = Some(crate::app::Confirm::Clear(all))
            }
        }
    });
    if state.search.is_none() && state.category == Category::All && state.library.journal.is_some()
    {
        let recovery = state.library.recoveries();
        if recovery > 0 {
            let review =
                Rect::from_center_size(search.left_center() - vec2(76., 0.), vec2(138., CONTROL));
            if components::button(ui, review, "Review recoveries", colors).clicked() {
                state.category = Category::Paused
            }
            ui.painter().text(
                review.center(),
                Align2::CENTER_CENTER,
                format!("Review saved ({recovery})"),
                theme::SMALL,
                colors.text,
            );
        }
    }
    let search_id = Id::unique("search-input");
    let shortcuts = state.speed_editor.is_none()
        && !state.settings
        && !eframe::egui::Popup::is_any_open(ui.ctx())
        && state.confirm.is_none()
        && state.replacement.is_none()
        && state.draft.is_none()
        && matches!(state.exit, crate::app::Exit::Open);
    let mut focus_search = shortcuts && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F));
    let escape = shortcuts && ui.input(|i| i.key_pressed(Key::Escape));
    if state.search.is_none() {
        ui.painter().rect_stroke(
            search,
            RADIUS,
            Stroke::new(1., colors.border),
            StrokeKind::Inside,
        );
        if components::icon_button(ui, search, "Search (Ctrl+F)", Icon::Search, colors)
            || focus_search
        {
            state.search = Some(String::new());
            focus_search = true;
        }
    }
    if let Some(query) = &mut state.search {
        let left = (search.left() - 260.).max(heading.right() + INSET);
        let field = Rect::from_min_max(
            pos2(left, search.top()),
            search.left_bottom() - vec2(GAP, 0.),
        );
        components::field(ui, field, search_id, query, "Search downloads", colors);
        if focus_search {
            ui.memory_mut(|m| m.request_focus(search_id));
        }
        if !query.is_empty()
            && components::icon_button(ui, search, "Clear search", Icon::Close, colors)
        {
            query.clear();
            ui.memory_mut(|m| m.request_focus(search_id));
        } else if escape
            || (query.is_empty()
                && components::icon_button(ui, search, "Close search", Icon::Close, colors))
        {
            state.search = None;
        }
    }
    if components::action(ui, create, "New Download", Some(Icon::Plus), true, colors) {
        state.new_download();
    }
}

fn speed(ui: &Ui, bounds: Rect, mode: &mut DownloadMode, wave: &mut Waveform, rate: u64) {
    let colors = Palette::new(Theme::Dark);
    let p = ui.painter();
    p.rect_filled(bounds, PANEL_RADIUS, colors.base);
    p.rect_stroke(
        bounds,
        PANEL_RADIUS,
        Stroke::new(1., colors.line),
        StrokeKind::Inside,
    );

    let left = bounds.left() + 24.;
    let label = pos2(left + 8., bounds.top() + 24.);
    Icon::Download.paint(p, label, colors.secondary);
    p.text(
        label + vec2(17., 0.),
        Align2::LEFT_CENTER,
        "Download Speed",
        theme::BODY,
        colors.secondary,
    );

    let (number, unit) = if rate == 0 {
        (0., "MB")
    } else {
        progress::scaled(rate)
    };
    let mut font = theme::SPEED;
    if number >= 1000. {
        font.size = if number >= 1e7 { 20. } else { 30. };
    }
    let value = p.text(
        pos2(left - 2., bounds.center().y - 12.),
        Align2::LEFT_CENTER,
        format!("{number:.1}"),
        font,
        colors.text,
    );
    p.text(
        value.right_center() + vec2(10., 8.),
        Align2::LEFT_CENTER,
        format!("{unit}/s"),
        theme::UNIT,
        colors.secondary,
    );
    let selector = Rect::from_min_size(pos2(left, bounds.bottom() - 56.), vec2(212., 34.));
    components::modes(ui, selector, mode, colors);

    let start = (selector.right() + 22.).max(bounds.left() + bounds.width() * 0.32);
    let art = Rect::from_min_max(pos2(start, bounds.top() + 12.), bounds.max - vec2(24., 12.));
    wave.paint(p, art);
    if *mode == DownloadMode::Prism {
        p.text(
            selector.left_bottom() + vec2(0., 10.),
            Align2::LEFT_CENTER,
            "Prism acceleration unavailable",
            theme::CAPTION,
            colors.secondary,
        );
    }
}

fn status(ui: &Ui, rect: Rect, state: &mut AppState, colors: Palette) {
    let counts = state.counts();
    let p = ui.painter();
    p.line_segment(
        [rect.left_top(), rect.right_top()],
        Stroke::new(1., colors.line),
    );
    let mut cursor = rect.left_center() + vec2(GUTTER, 0.);
    for (label, count) in [
        (
            "Active",
            format!("{}/{}", state.library.slots(), state.library.limit()),
        ),
        ("Queued", state.library.schedule.len().to_string()),
        ("Paused", counts.paused.to_string()),
        ("Total", counts.total.to_string()),
    ] {
        if label != "Active" {
            let h = vec2(0., 7.);
            p.line_segment([cursor - h, cursor + h], Stroke::new(1., colors.border));
            cursor.x += 12.;
        }
        let caption = p.text(
            cursor,
            Align2::LEFT_CENTER,
            label,
            theme::FOOT,
            colors.muted,
        );
        let value = p.text(
            caption.right_center() + vec2(GAP, 0.),
            Align2::LEFT_CENTER,
            count,
            theme::CAPTION,
            colors.text,
        );
        cursor.x = value.right() + 12.;
    }

    let area = Rect::from_min_max(
        pos2(cursor.x + 15., rect.top() + 6.),
        rect.right_bottom() - vec2(GUTTER, 6.),
    );
    if state.library.slots() > state.library.limit() && state.folder_error.is_none() {
        let info = "Over limit · Current transfers will finish normally.";
        components::clipped(ui, area, info, theme::FOOT, colors.secondary, info);
        return;
    }
    if let Some(message) = state.folder_error {
        let close = Rect::from_center_size(area.right_center() - vec2(12., 0.), vec2(24., 26.));
        components::clipped(
            ui,
            Rect::from_min_max(area.min, close.left_bottom()),
            message,
            theme::SMALL,
            colors.text,
            message,
        );
        if components::icon_button(ui, close, "Dismiss message", Icon::Close, colors) {
            state.folder_error = None;
        }
        return;
    }
    let folder = state.destination.as_deref();
    let name = folder
        .and_then(|d| d.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("Downloads");
    let full = folder.map(|d| d.display().to_string()).unwrap_or_default();
    let width = p
        .layout_no_wrap(name.into(), theme::FOOT, colors.secondary)
        .size()
        .x
        .min(area.width() - 28.);
    let mut label = area;
    label.min.x = area.right() - width;
    Icon::Folder.paint(p, label.left_center() - vec2(17., 0.), colors.muted);
    components::clipped(
        ui,
        label.expand(1.),
        name,
        theme::FOOT,
        colors.secondary,
        &full,
    );
}
