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
    minimum_size: bool,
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
                if self.minimum_size {
                    vec2(900., 600.)
                } else {
                    vec2(1200., 750.)
                },
            )),
            events,
            ..Default::default()
        };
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
        (452., Category::Zip),
        (409., Category::Archives),
        (142., Category::All),
    ] {
        app.click(pos2(90., y));
        assert_eq!(app.state.category, expected);
    }
}

#[test]
fn search_accepts_text_immediately_and_clears_on_close() {
    let mut app = Dashboard::new();
    app.click(pos2(978., 49.));
    app.frame(vec![Event::Text("report".into())]);
    assert_eq!(app.state.search.as_deref(), Some("report"));
    app.click(pos2(978., 49.));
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
    assert!(app.labels.iter().any(|s| s.contains("10.0 KB / 20.0 KB")
        && s.contains("KB/s")
        && s.contains("ETA")
        && !s.contains("unknown")));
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
    app.click(pos2(1036., 352.));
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
    app.click(pos2(90., 228.));
    assert_eq!(app.state.category, Category::Paused);
    for _ in 0..6 {
        app.frame(vec![]);
    }
    assert_eq!(app.frame(vec![]), Duration::MAX);
    assert!(
        app.labels
            .iter()
            .any(|s| s.contains("Paused") && s.contains("0 B/s"))
    );
    assert!(app.labels.iter().any(|s| s == "50.0%"));
    app.click(pos2(1146., 352.));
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
    app.click(pos2(1036., 352.));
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
    app.click(pos2(424., 236.));
    assert_eq!(app.state.mode, DownloadMode::Prism);
    assert!(app.labels.iter().any(|s| s.starts_with("Wait ")));
    app.click(pos2(503., 49.));
    assert_eq!(app.state.category, Category::Paused);
    app.minimum_size = false;
    app.frame(vec![]);
    app.click(pos2(150., 710.));
    app.click(pos2(316., 259.));
    assert_eq!(app.state.theme, Theme::Dark);
    assert_eq!(app.state.mode, DownloadMode::Normal);
    assert!(!app.state.library.active());
    app.close_requested = true;
    while !app.close_sent {
        step(&mut app)
    }
}
