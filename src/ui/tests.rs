use std::time::Duration;

use eframe::egui::{
    Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, ViewportId, pos2, vec2,
};

use super::{AppState, Waveform, show, theme};
use crate::models::Category;

/// Exercise the real widgets without starting a native event loop.
#[derive(Default)]
struct Dashboard {
    ctx: Context,
    state: AppState,
    wave: Waveform,
    close_requested: bool,
    close_sent: bool,
    labels: Vec<String>,
    text_boxes: Vec<(String, Rect)>,
    minimum_size: bool,
    size: Option<eframe::egui::Vec2>,
    scale: Option<f32>,
}

impl Dashboard {
    fn new() -> Self {
        let mut app = Self::default();
        theme::install(&app.ctx, app.state.theme, theme::fonts());
        app.frame(vec![]);
        app
    }

    fn frame(&mut self, events: Vec<Event>) -> Duration {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                self.size.unwrap_or(if self.minimum_size {
                    vec2(900., 600.)
                } else {
                    vec2(1200., 750.)
                }),
            )),
            events,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = self.scale;
        if std::mem::take(&mut self.close_requested) {
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .events
                .push(eframe::egui::ViewportEvent::Close);
        }
        let mut output = self.ctx.run_ui(input, |ui| {
            self.state.update(ui.ctx());
            show(ui, &mut self.state, &mut self.wave);
        });
        self.close_sent = output.viewport_output[&ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, eframe::egui::ViewportCommand::Close));
        self.text_boxes = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                eframe::egui::Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect();
        self.labels = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                eframe::egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        // There is no renderer to upload font textures in these headless tests.
        output.textures_delta.clear();
        output.viewport_output[&ViewportId::ROOT].repaint_delay
    }

    fn click(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        self.frame(vec![]);
    }
}

#[test]
fn sidebar_selects_distinct_library_and_file_type_filters() {
    let mut app = Dashboard::new();
    for (y, expected) in [
        (185., Category::Active),
        (216., Category::Queued),
        (432., Category::Zip),
        (394., Category::Archives),
        (142., Category::All),
    ] {
        app.click(pos2(90., y));
        assert_eq!(app.state.category, expected);
    }
}

#[test]
fn search_accepts_text_immediately_and_clears_on_close() {
    let mut app = Dashboard::new();
    app.click(pos2(939., 49.));
    app.frame(vec![Event::Text("report".into())]);
    assert_eq!(app.state.search.as_deref(), Some("report"));
    app.click(pos2(939., 49.));
    assert_eq!(app.state.search.as_deref(), Some(""));
    app.frame(vec![]);
    app.click(pos2(939., 49.));
    assert!(app.state.search.is_none());
}

#[test]
fn new_download_accepts_a_url_without_a_second_click() {
    let mut app = Dashboard::new();
    app.click(pos2(1090., 49.));
    let url = "https://example.org/release.zip";
    app.frame(vec![Event::Paste(url.into())]);
    assert_eq!(app.state.draft.as_ref().unwrap().url, url);
    assert_eq!(app.state.draft.as_ref().unwrap().name, "release.zip");
    app.click(pos2(750., 583.));
    assert!(app.state.draft.is_some(), "No folder has been chosen");
    app.click(pos2(620., 583.));
    assert!(app.state.draft.is_none());
}

#[test]
fn idle_dashboard_does_not_schedule_continuous_repaints() {
    let mut app = Dashboard::new();
    for _ in 0..5 {
        app.frame(vec![]);
    }
    assert_eq!(app.frame(vec![]), Duration::MAX);
}

#[test]
fn live_progress_and_both_close_choices_during_a_stalled_download() {
    use crate::{app::Exit, download::Status};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
        time::Instant,
    };
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/slow.zip", listener.local_addr().unwrap());
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20000\r\n\r\n")
            .unwrap();
        socket.write_all(&[42; 10_000]).unwrap();
        // Hold the connection open until the UI has cancelled the transfer.
        let _ = wait.recv_timeout(Duration::from_secs(15));
    });
    let mut app = Dashboard::new();
    app.state.destination = Some(dir.path().to_owned());
    app.click(pos2(1090., 49.));
    app.frame(vec![Event::Paste(url)]);
    app.frame(vec![]);
    app.click(pos2(750., 583.));
    assert!(app.state.library.active());
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.state.library.rate() == 0 {
        assert!(Instant::now() < deadline, "No speed sample");
        thread::sleep(Duration::from_millis(20));
        app.frame(vec![]);
    }
    assert!(app.labels.iter().any(|s| s == "50.0%"));
    assert!(app.labels.iter().any(|s| s.contains("10.0 KB / 20.0 KB")));
    assert!(
        app.labels
            .iter()
            .any(|s| s.contains("KB/s") && s.contains("ETA") && !s.contains("unknown"))
    );
    for x in [510., 710.] {
        app.close_requested = true;
        app.frame(vec![]);
        app.frame(vec![]);
        assert!(matches!(app.state.exit, Exit::Confirm));
        assert!(!app.close_sent);
        app.click(pos2(x, 426.));
        if x == 510. {
            assert!(matches!(app.state.exit, Exit::Open));
            assert!(app.state.library.active());
        }
    }
    while !app.close_sent {
        assert!(
            Instant::now() < deadline,
            "The window did not request a clean exit"
        );
        thread::sleep(Duration::from_millis(10));
        app.frame(vec![]);
    }
    assert_eq!(
        app.state.library.records()[0].current.status,
        Status::Cancelled
    );
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    drop(release);
    server.join().unwrap();
}

#[test]
fn paused_row_counts_idle_filter_remove_warning_and_shutdown() {
    use crate::{
        app::{Confirm, Exit},
        download::{Request, Status},
    };
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
        time::Instant,
    };
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/sample.ZIP", listener.local_addr().unwrap());
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nETag: \"tag\"\r\n\r\nabcd")
            .unwrap();
        let _ = wait.recv_timeout(Duration::from_secs(12));
    });
    let mut app = Dashboard::new();
    assert!(app.state.library.start(Request {
        url: url.parse().unwrap(),
        folder: dir.path().into(),
        edited: None
    }));
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.state.library.rate() == 0 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(15));
        app.frame(vec![]);
    }
    app.click(pos2(1066., 348.));
    while app.state.library.active() {
        assert!(Instant::now() < deadline);
        app.frame(vec![]);
        thread::sleep(Duration::from_millis(10));
    }
    let counts = app.state.counts();
    assert_eq!(
        (counts.active, counts.paused, counts.completed, counts.total),
        (0, 1, 0, 1)
    );
    app.click(pos2(90., 254.));
    assert_eq!(app.state.category, Category::Paused);
    for _ in 0..6 {
        app.frame(vec![]);
    }
    assert_eq!(app.frame(vec![]), Duration::MAX);
    assert!(app.labels.iter().any(|s| s.contains("Paused")));
    assert!(app.labels.iter().any(|s| s == "50.0%"));
    app.click(pos2(1138., 348.));
    app.frame(vec![]);
    app.click_text("Remove from history");
    assert!(matches!(app.state.confirm, Some(Confirm::Remove(_))));
    assert!(app.labels.iter().any(|s| s.contains("discards")));
    app.state.confirm = None;
    app.frame(vec![]);
    for x in [510., 710.] {
        app.close_requested = true;
        app.frame(vec![]);
        app.frame(vec![]);
        assert!(matches!(app.state.exit, Exit::Confirm));
        assert!(app.labels.iter().any(|s| s.contains("cannot be recovered")));
        assert!(!app.close_sent);
        app.click(pos2(x, 426.));
        if x == 510. {
            assert!(matches!(app.state.exit, Exit::Open));
            assert!(app.state.library.has_paused());
        }
    }
    while !app.close_sent {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
        app.frame(vec![]);
    }
    assert_eq!(
        app.state.library.records()[0].current.status,
        Status::Cancelled
    );
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    drop(release);
    server.join().unwrap();
}

#[test]
fn retry_wait_and_review_saved_at_minimum_and_default_size() {
    use crate::{
        download::{Library, Request, Status},
        models::DownloadMode,
        persistence::Journal,
    };
    use eframe::egui::Theme;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
        time::Instant,
    };
    let dir = tempfile::tempdir().unwrap();
    let (j, id) = Journal::start(dir.path().join("history")).unwrap();
    let mut app = Dashboard::new();
    app.state.library = Library::restore(j, id);
    let deadline = Instant::now() + Duration::from_secs(10);
    let step = |app: &mut Dashboard| {
        assert!(Instant::now() < deadline, "UI did not settle");
        thread::sleep(Duration::from_millis(10));
        app.frame(vec![]);
    };
    while app.state.library.saving() {
        step(&mut app)
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/wait.zip", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    assert!(app.state.library.start(Request {
        url: url.parse().unwrap(),
        folder: dir.path().into(),
        edited: None,
    }));
    while !matches!(
        app.state.library.records()[0].current.status,
        Status::Waiting(_, true)
    ) {
        step(&mut app);
    }
    server.join().unwrap();
    assert!(app.labels.iter().any(|s| s.contains("Retrying in")));
    assert!(
        !app.labels
            .iter()
            .any(|s| s == "Retry now" || s.contains("ETA"))
    );
    assert_eq!(app.state.library.rate(), 0);
    app.click(pos2(1066., 348.));
    while app.state.library.active() || app.state.library.saving() {
        step(&mut app)
    }
    assert_eq!(app.state.counts().active, 0);
    assert_eq!(app.state.counts().paused, 1);
    assert!(app.labels.iter().any(|s| s == "Review saved (1)"));
    app.minimum_size = true;
    app.frame(vec![]);
    app.click(pos2(60., 560.));
    assert_eq!(app.state.theme, Theme::Light);
    app.click_text("Warp");
    assert_eq!(app.state.mode, DownloadMode::Warp);
    assert!(app.labels.iter().any(|s| s.starts_with("Wait ")));
    app.click_text("Review saved (1)");
    assert_eq!(app.state.category, Category::Paused);
    app.minimum_size = false;
    app.frame(vec![]);
    app.click(pos2(150., 710.));
    app.click_text("Normal");
    assert_eq!(app.state.theme, Theme::Dark);
    assert_eq!(app.state.mode, DownloadMode::Normal);
    assert!(!app.state.library.active());
    app.close_requested = true;
    while !app.close_sent {
        step(&mut app)
    }
}

impl Dashboard {
    fn click_text(&mut self, label: &str) {
        let rect = self
            .text_boxes
            .iter()
            .find(|(s, _)| s == label)
            .unwrap_or_else(|| panic!("Missing {label} in {:?}", self.labels))
            .1;
        self.click(rect.center());
    }
}

#[test]
fn queue_batch_menu_search_and_minimum_window_status() {
    use crate::queue::Processing;
    let dir = tempfile::tempdir().unwrap();
    let mut app = Dashboard::new();
    app.state.destination = Some(dir.path().to_owned());
    app.minimum_size = true;
    app.frame(vec![]);
    app.click(pos2(790., 49.));
    app.frame(vec![]);
    app.click_text("Multiple URLs");
    app.frame(vec![Event::Paste(" https://example.org/first.zip \n\nhttps://example.org/SECOND.7z\nhttps://example.org/third.zip".into())]);
    app.frame(vec![]);
    assert_eq!(app.state.multiple.as_ref().unwrap().parsed.urls.len(), 3);
    app.click_text("Add to Queue");
    app.frame(vec![]);
    assert_eq!(app.state.category, Category::Queued);
    assert_eq!(app.state.library.schedule.len(), 3);
    assert_eq!(app.state.library.schedule.processing, Processing::Ready);
    assert!(app.labels.iter().any(|s| s == "Queue ready"));
    assert!(app.labels.iter().any(|s| s.contains("1 of 3")));
    assert!(
        !app.labels
            .iter()
            .any(|s| s.contains("0 B/s") || s.contains("ETA"))
    );
    assert!(
        app.text_boxes
            .iter()
            .any(|(s, r)| s == "Total" && r.top() > 550. && r.bottom() <= 600.)
    );
    assert!(
        app.text_boxes
            .iter()
            .any(|(s, r)| s == "Documents" && r.bottom() < 540.)
    );
    app.click(pos2(838., 326.));
    app.frame(vec![]);
    app.click_text("Move to Bottom");
    app.frame(vec![]);
    assert_eq!(app.state.library.schedule.position(1), Some(3));
    app.state.search = Some("FiRsT".into());
    app.frame(vec![]);
    assert!(app.labels.iter().any(|s| s.contains("3 of 3")));
    assert!(!app.labels.iter().any(|s| s.contains("SECOND.7z")));
    app.click(pos2(838., 326.));
    app.frame(vec![]);
    app.click_text("Move Up");
    assert_eq!(app.state.library.schedule.position(1), Some(2));
    app.state.search = None;
    app.frame(vec![]);
    app.click_text("Light");
    assert_eq!(app.state.theme, eframe::egui::Theme::Light);
    app.minimum_size = false;
    app.frame(vec![]);
    app.click_text("Dark");
    assert_eq!(app.state.theme, eframe::egui::Theme::Dark);
    app.click(pos2(1138., 340.));
    app.frame(vec![]);
    app.click_text("Remove from Queue");
    assert_eq!(app.state.library.schedule.len(), 2);
    assert!(!app.state.library.active());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn invalid_multiline_draft_cannot_submit() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = Dashboard::new();
    app.state.destination = Some(dir.path().to_owned());
    app.click(pos2(1080., 49.));
    app.frame(vec![]);
    app.click_text("Multiple URLs");
    app.frame(vec![Event::Paste(
        "https://example.org/valid.zip\nfile:///bad\nhttps://example.org/valid.zip".into(),
    )]);
    app.frame(vec![]);
    assert!(
        app.labels
            .iter()
            .any(|s| s.contains("1 valid") && s.contains("2 issues"))
    );
    assert!(app.labels.iter().any(|s| s.contains("Line 2")));
    app.click_text("Start Queue");
    assert!(!app.state.library.active());
    assert!(app.state.library.records().is_empty());
    assert!(app.state.draft.is_some());
}

#[test]
fn enqueue_during_transfer_and_pause_and_exit_preserves_waiting_row() {
    use crate::{
        download::{Library, Request, Status},
        persistence::Journal,
    };
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
        time::Instant,
    };
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("history");
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = server.local_addr().unwrap();
    let (release, wait) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || {
        let (mut s, _) = server.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        for line in BufReader::new(&s).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: \"unchanged\"\r\nContent-Length: 50\r\n\r\nslow").unwrap();
        wait.recv_timeout(Duration::from_secs(15)).unwrap();
        server.set_nonblocking(true).unwrap();
        assert!(matches!(server.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    });
    let (j, id) = Journal::start(database.clone()).unwrap();
    let mut app = Dashboard::new();
    app.state.library = Library::restore(j, id);
    app.state.destination = Some(dir.path().into());
    let deadline = Instant::now() + Duration::from_secs(12);
    let step = |app: &mut Dashboard| {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(12));
        app.frame(vec![]);
    };
    while app.state.library.saving() {
        step(&mut app)
    }
    app.state.library.set_limit(1);
    assert!(app.state.library.start(Request {
        url: format!("http://{host}/first.zip").parse().unwrap(),
        folder: dir.path().into(),
        edited: None
    }));
    while !app.state.library.can_pause_exit() {
        step(&mut app)
    }
    app.click(pos2(1090., 49.));
    app.frame(vec![Event::Paste(format!("http://{host}/second.zip"))]);
    app.click_text("Add to Queue");
    step(&mut app);
    assert_eq!(app.state.category, Category::Queued);
    assert!(app.state.library.active());
    assert_eq!(app.state.library.schedule.len(), 1);
    assert!(app.labels.iter().any(|s| s == "Queue running"));
    app.click_text("Queue running");
    app.frame(vec![]);
    app.click_text("Pause Queue");
    assert!(app.state.library.active());
    assert!(!app.state.library.schedule.running());
    app.click_text("Queue paused");
    app.frame(vec![]);
    app.click_text("Resume Queue");
    assert!(app.state.library.schedule.running());
    app.close_requested = true;
    step(&mut app);
    step(&mut app);
    app.click_text("Pause and exit");
    while !app.close_sent {
        step(&mut app)
    }
    drop(app);
    while !std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(database.join("session.lock"))
        .is_ok_and(|f| f.try_lock().is_ok())
    {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    let (j, id) = Journal::start(database).unwrap();
    let mut app = Dashboard::new();
    app.state.library = Library::restore(j, id);
    while app.state.library.saving() {
        step(&mut app)
    }
    assert_eq!(app.state.counts().paused, 1);
    assert_eq!(app.state.library.schedule.len(), 1);
    assert!(!app.state.library.active());
    assert!(!app.state.library.schedule.running());
    assert!(
        app.state
            .library
            .records()
            .iter()
            .any(|r| r.id == 2 && r.current.status == Status::Queued)
    );
    assert!(!dir.path().join("second.zip.part").exists());
    release.send(()).unwrap();
    worker.join().unwrap();
    app.close_requested = true;
    while !app.close_sent {
        step(&mut app)
    }
}

#[test]
fn thousand_queued_rows_render_only_visible_items_and_idle() {
    use crate::download::Request;
    let dir = tempfile::tempdir().unwrap();
    let mut app = Dashboard::new();
    let files = (0..1000)
        .map(|i| Request {
            url: format!("http://127.0.0.1:1/{i}.zip").parse().unwrap(),
            edited: None,
            folder: dir.path().into(),
        })
        .collect();
    app.state.library.enqueue(files, false).unwrap();
    app.state.category = Category::Queued;
    // Allow the scroll bar's initial appearance animation to settle.
    assert!((0..30).any(|_| app.frame(vec![]) == Duration::MAX));
    let start = std::time::Instant::now();
    for _ in 0..25 {
        assert_eq!(app.frame(vec![]), Duration::MAX)
    }
    println!(
        "1000 queued rows, 25 headless frames in {:?}",
        start.elapsed()
    );
    let visible = app.labels.iter().filter(|s| s.contains("of 1000")).count();
    assert!((1..=8).contains(&visible));
    assert!(!app.state.library.active());
}

#[test]
fn simultaneous_controls_fit_minimum_and_default_windows() {
    let mut app = Dashboard::new();
    for small in [false, true] {
        app.minimum_size = small;
        app.frame(vec![]);
        app.click_text("+");
        assert_eq!(app.state.library.limit(), 4);
        app.click_text("−");
        assert_eq!(app.state.library.limit(), 3);
        let mut right = 0.;
        let caption = if small {
            "Concurrent"
        } else {
            "Concurrent downloads"
        };
        for label in [caption, "−", "+", "Queue running"] {
            let rect = app
                .text_boxes
                .iter()
                .find(|(s, _)| s == label)
                .unwrap_or_else(|| panic!("missing {label}"))
                .1;
            assert!(rect.left() > right && rect.right() <= if small { 900. } else { 1200. });
            right = rect.right();
        }
        assert!(app.labels.iter().any(|s| s == "0/3"));
        let x = if small { 868. } else { 1168. };
        let y = if small { 268. } else { 282. };
        app.click(pos2(x - 212., y));
        assert!(app.state.library.schedule.running());
        app.click_text("Queue running");
        app.frame(vec![]);
        app.click_text("Pause Queue");
        assert!(!app.state.library.schedule.running());
        app.click(pos2(x - 172., y));
        assert!(!app.state.library.schedule.running());
        app.click_text("Queue paused");
        app.frame(vec![]);
        app.click_text("Resume Queue");
        assert!(app.state.library.schedule.running());
    }
}
#[test]
fn status_bar_and_controls_at_desktop_sizes_and_dpi() {
    let mut app = Dashboard::new();
    for scale in [1., 1.25, 1.5] {
        app.scale = Some(scale);
        for (w, h) in [
            (900., 600.),
            (1000., 650.),
            (1200., 750.),
            (1366., 768.),
            (1600., 900.),
            (1920., 1080.),
            (1200., 750.),
        ] {
            app.size = Some(vec2(w, h));
            app.frame(vec![]);
            app.frame(vec![]);
            assert_eq!(app.ctx.pixels_per_point(), scale);
            for label in [
                "New Download",
                "Settings",
                if w >= 1000. {
                    "Concurrent downloads"
                } else {
                    "Concurrent"
                },
                "Queue running",
                "Documents",
                "Total",
                "0/3",
                "Dark",
            ] {
                let rect = app
                    .text_boxes
                    .iter()
                    .find(|(s, _)| s == label)
                    .unwrap_or_else(|| panic!("missing {label}"))
                    .1;
                assert!(
                    rect.left() >= 0. && rect.right() <= w && rect.top() > 0. && rect.bottom() <= h,
                    "{label} {rect:?}"
                );
                if label == "Total" {
                    assert!(rect.top() > h - theme::STATUS)
                }
            }
        }
    }
}
#[test]
fn settings_edit_live_preferences_and_close() {
    let mut app = Dashboard::new();
    app.click_text("Settings");
    app.frame(vec![]);
    assert!(app.state.settings);
    app.click(pos2(802., 308.));
    assert_eq!(app.state.library.limit(), 4);
    app.click(pos2(767., 397.));
    assert_eq!(app.state.mode, crate::models::DownloadMode::Warp);
    app.click(pos2(659., 496.));
    assert_eq!(app.state.theme, eframe::egui::Theme::Light);
    app.click_text("Done");
    assert!(!app.state.settings);
}
#[test]
fn empty_history_menu_cannot_clear() {
    let mut app = Dashboard::new();
    app.click(pos2(982., 44.));
    app.frame(vec![]);
    app.click_text("Clear inactive history");
    assert!(app.state.confirm.is_none());
}
#[test]
fn secondary_click_targets_second_long_filename_after_reorder() {
    use crate::{download::Request, queue::Action};
    let dir = tempfile::tempdir().unwrap();
    let mut app = Dashboard::new();
    app.state
        .library
        .enqueue(
            (1..=3)
                .map(|i| Request {
                    url: format!("http://127.0.0.1:1/{i}.zip").parse().unwrap(),
                    edited: Some(format!("{i}-{}.zip", "long-name".repeat(18))),
                    folder: dir.path().into(),
                })
                .collect(),
            false,
        )
        .unwrap();
    app.frame(vec![]);
    app.frame(vec![]);
    let pos = pos2(350., 400.);
    for pressed in [true, false] {
        app.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    app.frame(vec![]);
    assert!(app.state.library.queue_action(3, Action::Top));
    app.frame(vec![]);
    app.click_text("Move to Top");
    assert_eq!(app.state.library.schedule.position(2), Some(1));
}

impl Dashboard {
    fn expect_tip(&mut self, pos: Pos2, tip: &str) {
        let before = self.labels.iter().filter(|s| *s == tip).count();
        self.frame(vec![Event::PointerMoved(pos)]);
        // Advance egui time past its hover delay without sleeping.
        for _ in 0..60 {
            self.frame(vec![]);
        }
        assert!(
            self.labels.iter().filter(|s| *s == tip).count() > before,
            "Missing tooltip {tip} at {pos:?} in {:?}",
            self.labels
        );
    }
}

#[test]
fn concurrent_limits_explain_both_disabled_buttons() {
    let mut app = Dashboard::new();
    for (n, label, tip) in [
        (1, "−", "Minimum of 1 concurrent download"),
        (8, "+", "Maximum of 8 concurrent downloads"),
    ] {
        app.state.library.set_limit(n);
        app.frame(vec![]);
        let target = app
            .text_boxes
            .iter()
            .find(|(s, _)| s == label)
            .unwrap()
            .1
            .center();
        app.expect_tip(target, tip);
        app.click(target);
        assert_eq!(app.state.library.limit(), n);
    }
}

#[test]
fn long_destination_is_available_in_all_four_tooltips() {
    let mut app = Dashboard::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("Synthetic downloads and documents")
        .join("Test installation packages")
        .join("Very long destination directory for archived downloads and training material");
    let full = path.display().to_string();
    app.state.destination = Some(path);
    app.minimum_size = true;
    app.frame(vec![]);
    app.expect_tip(pos2(824., 578.), &full);
    app.click_text("Settings");
    app.frame(vec![]);
    app.expect_tip(pos2(325., 188.), &full);
    app.click_text("Done");
    app.frame(vec![]);
    app.click(pos2(785., 44.));
    app.frame(vec![]);
    app.expect_tip(pos2(300., 331.), &full);
    app.click_text("Multiple URLs");
    app.frame(vec![]);
    app.expect_tip(pos2(300., 331.), &full);
}

#[test]
fn final_row_scrolls_above_footer_and_menu_targets_that_file() {
    use crate::download::Request;
    use eframe::egui::{MouseWheelSource, MouseWheelUnit, TouchPhase};
    let mut app = Dashboard::new();
    let dir = tempfile::tempdir().unwrap();
    app.minimum_size = true;
    app.state
        .library
        .enqueue(
            (1..=12)
                .map(|i| Request {
                    url: format!("http://127.0.0.1:1/{i}.zip").parse().unwrap(),
                    edited: None,
                    folder: dir.path().into(),
                })
                .collect(),
            false,
        )
        .unwrap();
    app.frame(vec![]);
    app.frame(vec![]);
    assert!(!app.labels.iter().any(|s| s == "12.zip"));
    app.frame(vec![
        Event::PointerMoved(pos2(532., 390.)),
        Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0., -1100.),
            modifiers: Modifiers::NONE,
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
        },
    ]);
    for _ in 0..60 {
        app.frame(vec![]);
    }
    let find = |name: &str| {
        app.text_boxes
            .iter()
            .find(|(s, _)| s.contains(name))
            .unwrap()
            .1
    };
    let last = find("12 of 12");
    let footer = 600. - theme::STATUS;
    assert!(last.bottom() <= footer && last.top() >= footer - theme::SHORT_ROW);
    assert!(find("12.zip").bottom() < last.top() && find("Total").top() >= footer);
    app.click(pos2(838., footer - theme::SHORT_ROW / 2.));
    app.frame(vec![]);
    for label in ["Move to Top", "Remove from Queue"] {
        let rect = app.text_boxes.iter().find(|(s, _)| s == label).unwrap().1;
        assert!(rect.top() > 0. && rect.bottom() <= 600.);
    }
    app.click_text("Move to Top");
    assert_eq!(app.state.library.schedule.position(12), Some(1));
    assert!(!app.state.library.active());
}

#[test]
fn queue_tooltip_distinguishes_pause_from_pause_all() {
    let mut app = Dashboard::new();
    let toggle = pos2(1094., 282.);
    app.expect_tip(toggle, "Pause the queue without stopping active downloads");
    app.click(toggle);
    app.frame(vec![]);
    app.click_text("Pause Queue");
    app.expect_tip(toggle, "Resume the queue to download waiting files");
}

#[test]
fn global_speed_menu_and_settings_are_synchronized() {
    let mut app = Dashboard::new();
    for small in [false, true] {
        app.minimum_size = small;
        app.frame(vec![]);
        let caption = if small { "2 MB/s" } else { "Unlimited" };
        let range = app.text_boxes.iter().find(|(s, _)| s == caption).unwrap().1;
        let right = app
            .text_boxes
            .iter()
            .find(|(s, _)| s == "+")
            .unwrap()
            .1
            .right();
        assert!(range.left() > right && range.right() < if small { 635. } else { 935. });
        if !small {
            app.click_text("Unlimited");
            app.frame(vec![]);
            app.click_text("2 MB/s");
            assert_eq!(app.state.library.speed_limit(0).bytes(), 2000000);
        }
    }
    app.click_text("Settings");
    app.frame(vec![]);
    let labels: Vec<_> = app
        .text_boxes
        .iter()
        .filter(|(s, _)| s == "2 MB/s")
        .collect();
    assert_eq!(labels.len(), 2);
    app.click(labels[1].1.center());
    app.frame(vec![]);
    app.click_text("Custom…");
    app.frame(vec![]);
    assert!(app.state.speed_editor.is_some());
    app.click_text("Cancel");
    app.frame(vec![]);
    assert!(app.state.settings);
    assert_eq!(app.state.library.speed_limit(0).bytes(), 2000000);
}
#[test]
fn row_submenu_and_editor_follow_id() {
    use crate::download::Request;
    let mut app = Dashboard::new();
    let dir = tempfile::tempdir().unwrap();
    app.state
        .library
        .enqueue(
            (1..=2)
                .map(|i| Request {
                    url: format!("http://127.0.0.1:1/{i}.zip").parse().unwrap(),
                    edited: None,
                    folder: dir.path().into(),
                })
                .collect(),
            false,
        )
        .unwrap();
    app.frame(vec![]);
    app.click(pos2(1138., 400.));
    app.frame(vec![]);
    app.click_text("Speed limit");
    app.frame(vec![]);
    app.click_text("Custom…");
    app.frame(vec![]);
    assert!(app.state.speed_editor.is_some());
    assert!(app.state.library.queue_action(2, crate::queue::Action::Top));
    app.frame(vec![Event::Text("0".into())]);
    app.frame(vec![]);
    app.click_text("Apply");
    assert!(app.state.speed_editor.is_some());
    app.click(pos2(565., 357.));
    app.frame(vec![Event::Text(".125".into())]);
    app.frame(vec![]);
    app.click_text("Apply");
    assert_eq!(app.state.library.speed_limit(2).bytes(), 125000);
    assert_eq!(app.state.library.speed_limit(1).bytes(), 0);
    assert_eq!(app.state.library.speed_limit(0).bytes(), 0);
}

#[test]
fn priority_targets_the_selected_row_and_markers_fit_both_themes() {
    use crate::download::{
        Request,
        allocation::Priority::{High, Low, Normal},
        bandwidth::Limit,
    };
    let mut app = Dashboard::new();
    let dir = tempfile::tempdir().unwrap();
    let name = format!("{}archive.zip", "Documentation-".repeat(9));
    app.state
        .library
        .enqueue(
            (1..=2)
                .map(|i| Request {
                    url: format!("http://127.0.0.1:1/{i}.zip?private=hidden")
                        .parse()
                        .unwrap(),
                    edited: (i == 2).then(|| name.clone()),
                    folder: dir.path().into(),
                })
                .collect(),
            false,
        )
        .unwrap();
    app.frame(vec![]);
    app.click(pos2(1138., 400.));
    app.frame(vec![]);
    app.click_text("Priority");
    app.frame(vec![]);
    app.click_text("High");
    app.frame(vec![]);
    assert_eq!(app.state.library.records()[1].priority, High);
    assert_eq!(app.state.library.records()[0].priority, Normal);
    assert!(app.state.library.set_speed_limit(2, Limit::stored(512000)));
    app.click(pos2(1138., 400.));
    app.frame(vec![]);
    app.click_text("Speed limit");
    app.frame(vec![]);
    app.click_text("Custom…");
    app.frame(vec![]);
    assert!(app.labels.contains(&name));
    assert!(!app.labels.iter().any(|s| s.contains("private=")));
    app.click_text("Cancel");
    app.frame(vec![]);
    assert!(app.state.library.queue_action(2, crate::queue::Action::Top));
    app.minimum_size = true;
    for (theme, p, tip) in [
        (
            eframe::egui::Theme::Dark,
            High,
            "High priority · Shares bandwidth when a global speed limit is enabled.",
        ),
        (
            eframe::egui::Theme::Light,
            Low,
            "Low priority · Shares bandwidth when a global speed limit is enabled.",
        ),
    ] {
        app.state.theme = theme;
        assert!(app.state.library.set_priority(2, p));
        app.frame(vec![]);
        let rect = app.text_boxes.iter().find(|(s, _)| s == &name).unwrap().1;
        assert!(rect.left() >= 338. && rect.right() < 815.);
        app.expect_tip(pos2(303., rect.center().y), tip);
        app.expect_tip(
            pos2(325., rect.center().y),
            "Individual speed limit · 512 KB/s",
        );
        let full = format!("{}\nNormal mode", dir.path().join(&name).display());
        app.expect_tip(rect.center(), &full);
    }
    assert!(app.state.library.set_priority(2, Normal));
    app.frame(vec![]);
    let rect = app.text_boxes.iter().find(|(s, _)| s == &name).unwrap().1;
    assert!(rect.left() < 338.);
    assert_eq!(app.state.library.speed_limit(2).bytes(), 512000);
}

#[test]
fn warp_blocks_valid_single_and_multiple_downloads() {
    use crate::models::DownloadMode;

    let dir = tempfile::tempdir().unwrap();
    let mut app = Dashboard::new();
    app.state.destination = Some(dir.path().to_owned());
    app.click_text("Warp");
    app.click_text("New Download");
    app.frame(vec![Event::Paste("http://127.0.0.1:1/sample.zip".into())]);
    app.frame(vec![]);
    assert_eq!(
        app.state.draft.as_ref().unwrap().validate(),
        Err(DownloadMode::WARP_PREVIEW)
    );
    app.click_text("Start Download");
    assert!(app.state.draft.is_some());

    app.click_text("Multiple URLs");
    app.frame(vec![Event::Paste(
        "\nhttp://127.0.0.1:1/another.zip".into(),
    )]);
    app.frame(vec![]);
    assert_eq!(app.state.multiple.as_ref().unwrap().parsed.urls.len(), 2);
    assert!(app.labels.iter().any(|s| s == DownloadMode::WARP_PREVIEW));
    app.click_text("Start Queue");
    assert!(app.state.draft.is_some());
    assert!(app.state.library.records().is_empty());
    assert!(!app.state.library.active());
}

#[test]
fn warp_streaks_follow_the_selector_foreground_in_both_themes() {
    use crate::models::DownloadMode;
    use eframe::egui::{Shape, Theme};

    let bounds = Rect::from_min_size(pos2(30., 30.), vec2(212., 34.));
    for theme in [Theme::Dark, Theme::Light] {
        let ctx = Context::default();
        theme::install(&ctx, theme, theme::fonts());
        let palette = theme::Palette::new(theme);
        for (mut mode, hover, expected) in [
            (DownloadMode::Normal, false, palette.secondary),
            (DownloadMode::Normal, true, palette.text),
            (DownloadMode::Warp, true, palette.base),
            (DownloadMode::Warp, false, palette.base),
        ] {
            let pos = if hover {
                bounds.center() + vec2(50., 0.)
            } else {
                Pos2::ZERO
            };
            let input = RawInput {
                events: vec![Event::PointerMoved(pos)],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                super::components::modes(ui, bounds, &mut mode, palette)
            });
            output.textures_delta.clear();
            let mut streaks = 0;
            for shape in output.shapes {
                if let Shape::Path(path) = shape.shape
                    && path.points[0].x > bounds.center().x
                {
                    assert!(path.closed);
                    assert_eq!(path.fill, expected);
                    streaks += 1;
                }
            }
            assert_eq!(streaks, 8);
        }
    }
}
