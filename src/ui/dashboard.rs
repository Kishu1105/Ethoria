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
    let top = Rect::from_min_size(inset.min + vec2(0., 29.), vec2(inset.width(), CONTROL));
    header(ui, top, state, colors);

    let speed_height = (bounds.height() * 0.28).clamp(184., 206.);
    let speed_panel = Rect::from_min_size(
        top.left_bottom() + vec2(0., 26.),
        vec2(top.width(), speed_height),
    );
    speed(ui, speed_panel, &mut state.mode, wave, state.library.rate());
    let footer = Rect::from_min_max(bounds.left_bottom() - vec2(0., 49.), bounds.max);
    status(ui, footer, state, colors);

    let mut list = Rect::from_min_max(speed_panel.left_bottom(), pos2(inset.right(), footer.top()));
    queue_bar(ui, list, state, colors);
    list.min.y += 45.;
    if !state.library.records().is_empty()
        || state.category != Category::All
        || state.search.as_ref().is_some_and(|s| !s.is_empty())
    {
        download_row::list(ui, list.shrink2(vec2(0., 10.)), state, colors);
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

fn queue_bar(ui: &Ui, bounds: Rect, state: &mut AppState, colors: Palette) {
    use crate::queue::Processing;
    let lib = &mut state.library;
    let mode = lib.schedule.processing;
    let action = match mode {
        Processing::Running => "Pause Queue",
        Processing::Ready => "Start Queue",
        Processing::Paused => "Resume Queue",
    };
    let toggle = Rect::from_min_size(bounds.right_top() + vec2(-128., 9.), vec2(128., 32.));
    let button = |x: f32, width: f32| {
        Rect::from_min_size(pos2(bounds.left() + x, toggle.top()), vec2(width, 32.))
    };
    let limit = lib.limit();
    let wide = bounds.width() > 745.;
    let (caption, x) = if wide {
        ("Simultaneous downloads", 172.)
    } else {
        ("Simultaneous", 98.)
    };
    ui.painter().text(
        button(0., x).left_center(),
        Align2::LEFT_CENTER,
        caption,
        theme::SMALL,
        colors.secondary,
    );
    if components::action(ui, button(x, 29.), "−", None, false, colors) {
        lib.set_limit(limit - 1)
    }
    if components::action(ui, button(x + 59., 29.), "+", None, false, colors) {
        lib.set_limit(limit + 1)
    }
    ui.painter().text(
        button(x + 29., 30.).center(),
        Align2::CENTER_CENTER,
        lib.limit(),
        theme::SMALL,
        colors.text,
    );
    let active = format!("Active {}/{}", lib.slots(), lib.limit());
    let info = if wide {
        format!("{active}   ·   {} queued", lib.schedule.len())
    } else {
        active
    };
    let left = toggle.left() - 207.;
    components::clipped(
        ui,
        Rect::from_min_max(button(x + 102., 0.).min, pos2(left - 4., toggle.bottom())),
        &info,
        theme::SMALL,
        colors.secondary,
        &info,
    );
    let group = Rect::from_min_size(pos2(left, toggle.top()), vec2(94., 32.));
    if components::action(ui, group, "Pause All", None, false, colors) {
        let n = lib.pause_all();
        state.folder_error = (n > 0).then_some(
 "Some files cannot safely pause yet. Keep downloading or cancel those files individually.",
 );
        ui.ctx().request_repaint()
    }
    if components::action(
        ui,
        group.translate(vec2(100., 0.)),
        "Resume All",
        None,
        false,
        colors,
    ) {
        lib.resume_all();
        ui.ctx().request_repaint()
    }
    if components::action(ui, toggle, action, None, false, colors) {
        if mode == Processing::Running {
            state.library.pause_queue();
        } else if !state.library.run_queue() {
            state.folder_error = Some("Saving history. Try again shortly.");
        }
        ui.ctx().request_repaint();
    }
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
    let search = Rect::from_min_size(
        create.min - vec2(CONTROL + GAP * 1.5, 0.),
        vec2(CONTROL, CONTROL),
    );
    if state.search.is_none() && state.library.journal.is_some() && state.counts().total > 0 {
        let recovery = state.library.recoveries();
        if recovery > 0 && state.category == Category::All {
            let review =
                Rect::from_center_size(search.center() - vec2(175., 0.), vec2(131., CONTROL));
            if components::button(ui, review, "Review recoveries", colors)
                .on_hover_text("Review interrupted downloads in Paused")
                .clicked()
            {
                state.category = Category::Paused;
            }
            ui.painter().text(
                review.center(),
                Align2::CENTER_CENTER,
                format!("Review saved ({recovery})"),
                theme::SMALL,
                colors.text,
            );
        }
        let clear = Rect::from_center_size(search.center() - vec2(66., 0.), vec2(74., CONTROL));
        if components::button(ui, clear, "Clear history", colors)
            .on_hover_text("Manage saved history")
            .clicked()
        {
            state.confirm = Some(crate::app::Confirm::Clear(false))
        }
        ui.painter().text(
            clear.center(),
            Align2::CENTER_CENTER,
            "Clear…",
            theme::SMALL,
            colors.secondary,
        );
    }
    let search_id = Id::unique("search-input");
    let shortcuts = state.confirm.is_none()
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
        if components::icon_button(ui, search, "Close search", Icon::Close, colors) || escape {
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

    let left = bounds.left() + 26.;
    let label = pos2(left + 8., bounds.top() + 30.);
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
    if number >= 100. {
        font.size = 48.;
    }
    let value = p.text(
        pos2(left - 2., bounds.center().y - 13.),
        Align2::LEFT_CENTER,
        format!("{number:.1}"),
        font,
        colors.text,
    );
    p.text(
        value.right_center() + vec2(10., 13.),
        Align2::LEFT_CENTER,
        format!("{unit}/s"),
        theme::UNIT,
        colors.secondary,
    );
    let selector = Rect::from_min_size(pos2(left, bounds.bottom() - 60.), vec2(211., 37.));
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
        ("Active", counts.active),
        (
            if state.library.schedule.running() {
                "Queued"
            } else {
                "On hold"
            },
            state.library.schedule.len(),
        ),
        ("Paused", counts.paused),
        ("Total", counts.total),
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
            theme::SMALL,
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
        if components::icon_button(ui, close, "Dismiss", Icon::Close, colors) {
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
        .layout_no_wrap(name.into(), theme::SMALL, colors.secondary)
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
        theme::SMALL,
        colors.secondary,
        &full,
    );
}
