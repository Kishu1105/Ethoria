use super::*;
#[test]
fn batch_reports_invalid_lines_and_exact_duplicates() {
    let batch = Batch::parse(
        " https://example.org/a.zip  \n\nfile:///test\nhttps://example.org/a.zip\nhttp://example.org/b\nhttps://user:password@example.org",
    );
    assert_eq!(batch.urls.len(), 2);
    assert_eq!(
        batch.issues.iter().map(|issue| issue.0).collect::<Vec<_>>(),
        [3, 4, 6]
    );
    assert!(batch.issues[1].1.contains("Duplicate"));
}

use crate::{
    app::{AppState, Exit},
    download::{Library, PauseReason, Request, Status},
    models::Category,
    persistence::Journal,
};
use rusqlite::Connection;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

fn scratch() -> tempfile::TempDir {
    match std::env::var_os("ETHORIA_BENCH_DIR") {
        Some(path) => tempfile::tempdir_in(path).unwrap(),
        None => tempfile::tempdir().unwrap(),
    }
}
fn until(mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "timed out waiting for queue"
        );
        thread::sleep(Duration::from_millis(3));
    }
}
fn wait(lib: &mut Library, mut check: impl FnMut(&Library) -> bool) {
    until(|| {
        lib.poll();
        if let Some(j) = lib.journal.as_ref() {
            assert!(j.error.is_none(), "{:?}", j.error)
        }
        assert!(
            lib.records()
                .iter()
                .filter(|r| r.current.status.active())
                .count()
                <= lib.limit()
        );
        check(lib)
    });
}
fn saved(lib: &mut Library) {
    wait(lib, |l| !l.saving())
}
fn settle(lib: &mut Library) {
    wait(lib, |l| !l.saving() && !l.active() && !l.cleaning())
}
fn open(root: &Path) -> Library {
    let (j, id) = Journal::start(root.join("history")).unwrap();
    let mut lib = Library::restore(j, id);
    lib.set_limit(1);
    saved(&mut lib);
    lib
}
fn close(lib: Library, root: &Path) {
    use eframe::egui::{Context, RawInput, ViewportEvent, ViewportId};
    let mut app = AppState::default();
    app.library = lib;
    let mut input = RawInput::default();
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    let ctx = Context::default();
    until(|| {
        ctx.run_ui(std::mem::take(&mut input), |ui| app.update(ui.ctx()))
            .textures_delta
            .clear();
        assert!(!matches!(app.exit, Exit::Confirm));
        matches!(app.exit, Exit::Force)
    });
    assert!(!app.library.saving());
    drop(app);
    until(|| {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join("history/session.lock"))
            .is_ok_and(|f| f.try_lock().is_ok())
    });
}
fn requests(root: &Path, port: u16, count: usize) -> Vec<Request> {
    (1..=count)
        .map(|i| Request {
            url: Url::parse(&format!("http://127.0.0.1:{port}/{i}.zip")).unwrap(),
            edited: None,
            folder: root.to_owned(),
        })
        .collect()
}
fn listener() -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    listener
}
fn silent(listener: &TcpListener) {
    assert!(
        matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock),
        "unexpected network request"
    );
}
fn read_request(socket: &TcpStream) -> usize {
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(12)))
        .unwrap();
    let mut lines = BufReader::new(socket).lines();
    let first = lines.next().unwrap().unwrap();
    for line in lines {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        assert!(!line.to_lowercase().starts_with("range:"));
    }
    first
        .strip_prefix("GET /")
        .unwrap()
        .split('.')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}
fn accept(listener: &TcpListener, lib: &mut Library, id: usize) -> TcpStream {
    let mut got = None;
    until(|| {
        lib.poll();
        got = listener.accept().ok();
        got.is_some()
    });
    let socket = got.unwrap().0;
    assert_eq!(read_request(&socket), id);
    assert!(lib.active());
    socket
}
fn respond(mut socket: TcpStream, body: &str) {
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}
#[test]
fn stable_fifo_all_moves_and_filtered_positions() {
    let root = scratch();
    let mut lib = Library::default();
    let mut files = requests(root.path(), 1, 4);
    files[1].edited = Some("Hidden.7Z".into());
    files[2].edited = Some("Report.ZIP".into());
    lib.enqueue(files.clone(), false).unwrap();
    assert!(lib.enqueue(files, false).is_err());
    assert_eq!(lib.schedule.ids, [1, 2, 3, 4]);
    for row in lib.records() {
        assert!(row.matches(Category::Queued, ""));
        assert!(row.matches(Category::All, ""));
        assert!(!row.matches(Category::Active, ""));
        assert_eq!(row.current.progress.total, None);
    }
    assert!(lib.records()[1].matches(Category::Archives, "hidden"));
    assert!(!lib.records()[1].matches(Category::Zip, ""));
    assert!(lib.records()[2].matches(Category::Zip, "report"));
    assert_eq!(lib.schedule.position(3), Some(3));
    for (action, order) in [
        (Action::Up, [1, 3, 2, 4]),
        (Action::Down, [1, 2, 3, 4]),
        (Action::Top, [3, 1, 2, 4]),
        (Action::Bottom, [1, 2, 4, 3]),
    ] {
        assert!(lib.queue_action(3, action));
        assert_eq!(lib.schedule.ids, order);
        for (i, id) in order.iter().enumerate() {
            assert_eq!(lib.schedule.position(*id), Some(i + 1))
        }
    }
    lib.pause_queue();
    assert!(lib.queue_action(3, Action::Next));
    assert_eq!(lib.schedule.ids, [3, 1, 2, 4]);
    assert!(!lib.active());
    assert!(!lib.queue_action(9, Action::Remove));
    assert!(lib.queue_action(3, Action::Remove));
    assert!(!lib.queue_action(3, Action::Remove));
    assert_eq!(lib.schedule.ids, [1, 2, 4]);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn startup_does_not_fetch_and_removal_never_touches_disk_files() {
    let dir = scratch();
    let root = dir.path();
    let server = listener();
    let mut lib = open(root);
    let mut files = requests(root, server.local_addr().unwrap().port(), 3);
    files[1].edited = Some("kept.7z".into());
    let token = "synthetic-queue-token";
    files[1].url.set_query(Some(token));
    fs::write(root.join("1.zip.part"), b"other").unwrap();
    fs::write(root.join("1.zip"), b"original").unwrap();
    lib.enqueue(files, false).unwrap();
    lib.queue_action(3, Action::Top);
    lib.queue_action(1, Action::Remove);
    close(lib, root);
    assert_eq!(fs::read(root.join("1.zip")).unwrap(), b"original");
    assert_eq!(fs::read(root.join("1.zip.part")).unwrap(), b"other");
    let raw = fs::read(root.join("history/ethoria.db")).unwrap();
    assert!(!raw.windows(token.len()).any(|w| w == token.as_bytes()));
    let lib = open(root);
    assert_eq!(lib.schedule.processing, Processing::Ready);
    assert_eq!(lib.schedule.ids, [3, 2]);
    assert_eq!(lib.records().len(), 2);
    let item = lib.records().iter().find(|r| r.id == 2).unwrap();
    assert_eq!(item.request.edited.as_deref(), Some("kept.7z"));
    assert_eq!(item.request.folder, root);
    assert_eq!(item.request.url.query(), Some(token));
    assert!(!lib.active());
    silent(&server);
    close(lib, root);
}

#[test]
fn shutdown_blocks_claim_even_when_start_commit_is_pending() {
    let dir = scratch();
    let root = dir.path();
    let server = listener();
    let mut lib = open(root);
    lib.enqueue(requests(root, server.local_addr().unwrap().port(), 3), true)
        .unwrap();
    close(lib, root);
    let lib = open(root);
    assert_eq!(lib.schedule.processing, Processing::Ready);
    assert_eq!(lib.schedule.ids, [1, 2, 3]);
    silent(&server);
    close(lib, root);
}

#[test]
fn blocked_destination_holds_queue_before_any_request() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = open(root);
    let server = listener();
    let folder = root.join("external");
    fs::create_dir(&folder).unwrap();
    lib.enqueue(
        requests(&folder, server.local_addr().unwrap().port(), 3),
        false,
    )
    .unwrap();
    saved(&mut lib);
    fs::rename(&folder, root.join("detached")).unwrap();
    assert!(lib.run_queue());
    settle(&mut lib);
    assert!(matches!(lib.records()[0].current.status, Status::Failed(_)));
    assert_eq!(lib.schedule.processing, Processing::Paused);
    assert_eq!(lib.schedule.ids, [2, 3]);
    silent(&server);
    close(lib, root);
}

#[test]
fn permanent_failure_advances_and_collision_keeps_existing_file() {
    let dir = scratch();
    let root = dir.path();
    fs::write(root.join("2.zip"), b"keep").unwrap();
    let server = listener();
    let mut lib = open(root);
    lib.enqueue(requests(root, server.local_addr().unwrap().port(), 3), true)
        .unwrap();
    let mut first = accept(&server, &mut lib, 1);
    first
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .unwrap();
    drop(first);
    respond(accept(&server, &mut lib, 2), "second");
    respond(accept(&server, &mut lib, 3), "third");
    settle(&mut lib);
    assert!(matches!(
        lib.records()
            .iter()
            .find(|r| r.id == 1)
            .unwrap()
            .current
            .status,
        Status::Failed(_)
    ));
    assert_eq!(fs::read(root.join("2.zip")).unwrap(), b"keep");
    assert_eq!(fs::read(root.join("2 (1).zip")).unwrap(), b"second");
    assert_eq!(fs::read(root.join("3.zip")).unwrap(), b"third");
    assert_eq!(fs::read_dir(root).unwrap().count(), 4);
    silent(&server);
    close(lib, root);
}

#[test]
fn manual_pause_releases_slot_after_save_then_cancel_advances_after_cleanup() {
    let dir = scratch();
    let root = dir.path();
    let server = listener();
    let mut lib = open(root);
    let mut files = requests(root, server.local_addr().unwrap().port(), 3);
    assert!(lib.start(files.remove(0)));
    let mut first = accept(&server, &mut lib, 1);
    first.write_all(b"HTTP/1.1 200 OK\r\nETag: \"strong\"\r\nAccept-Ranges: bytes\r\nContent-Length: 8\r\n\r\nabcd").unwrap();
    lib.enqueue(files, false).unwrap();
    wait(&mut lib, |l| l.records()[0].current.progress.bytes == 4);
    assert!(lib.can_pause_exit());
    silent(&server);
    lib.pause();
    let mut second = accept(&server, &mut lib, 2);
    assert!(
        lib.records()
            .iter()
            .any(|r| r.id == 1 && r.current.status == Status::Paused(PauseReason::Ready))
    );
    second
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\nabcd")
        .unwrap();
    wait(&mut lib, |l| l.records()[0].current.progress.bytes == 4);
    lib.cancel();
    respond(accept(&server, &mut lib, 3), "last");
    assert!(!root.join("2.zip.part").exists());
    settle(&mut lib);
    assert!(root.join("1.zip.part").exists());
    assert!(
        lib.records()
            .iter()
            .any(|r| r.id == 2 && r.current.status == Status::Cancelled)
    );
    assert_eq!(fs::read(root.join("3.zip")).unwrap(), b"last");
    silent(&server);
    close(lib, root);
}

#[test]
fn waiting_retains_slot_and_repeated_starts_do_not_duplicate() {
    let dir = scratch();
    let root = dir.path();
    let server = listener();
    let mut lib = open(root);
    lib.enqueue(
        requests(root, server.local_addr().unwrap().port(), 2),
        false,
    )
    .unwrap();
    assert!(lib.run_queue());
    let mut first = accept(&server, &mut lib, 1);
    first.write_all(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    wait(&mut lib, |l| {
        matches!(l.records()[0].current.status, Status::Waiting(_, true))
    });
    for _ in 0..25 {
        lib.retry_now();
        assert!(!lib.run_queue());
        assert!(!lib.queue_action(1, Action::Next));
        lib.poll();
    }
    assert!(lib.active());
    assert_eq!(lib.schedule.ids, [2]);
    silent(&server);
    lib.cancel();
    respond(accept(&server, &mut lib, 2), "ok");
    settle(&mut lib);
    silent(&server);
    close(lib, root);
}

// The parent owns the server. Each child uses the real journal, scheduler,
// transfer worker and closing path, with no access to production history.
struct Session(Child);
impl Session {
    fn spawn(root: &Path, server: &TcpListener, phase: &str) -> Self {
        Self(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "queue::tests::five_files_across_fresh_processes",
                    "--nocapture",
                ])
                .creation_flags(0x08000000)
                .env("ETHORIA_TEST_QUEUE_ROOT", root)
                .env(
                    "ETHORIA_TEST_QUEUE_PORT",
                    server.local_addr().unwrap().port().to_string(),
                )
                .env("ETHORIA_TEST_QUEUE_PHASE", phase)
                .spawn()
                .unwrap(),
        )
    }
    fn ready(&mut self) {
        assert!(
            self.0.try_wait().unwrap().is_none(),
            "queue child stopped early"
        );
    }
    fn success(mut self) {
        until(|| {
            self.0.try_wait().unwrap().is_some_and(|s| {
                assert!(s.success());
                true
            })
        });
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
fn session(root: &Path) {
    let phase = std::env::var("ETHORIA_TEST_QUEUE_PHASE").unwrap();
    let port = std::env::var("ETHORIA_TEST_QUEUE_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let mut lib = open(root);
    let files = root.join("files");
    match phase.as_str() {
        "create" => {
            lib.enqueue(requests(&files, port, 5), false).unwrap();
            saved(&mut lib);
            assert_eq!(lib.schedule.ids, [1, 2, 3, 4, 5]);
            assert!(!lib.active());
            assert!(lib.run_queue());
            wait(&mut lib, |l| l.records()[0].current.progress.bytes > 0);
            assert_eq!(lib.records()[0].id, 1);
            assert!(lib.queue_action(5, Action::Next));
            assert!(lib.queue_action(2, Action::Bottom));
            lib.pause_queue();
            saved(&mut lib);
            assert!(lib.active());
            assert_eq!(lib.schedule.ids, [5, 3, 4, 2]);
            fs::write(root.join("reordered"), b"done").unwrap();
            settle(&mut lib);
            assert_eq!(lib.records()[0].current.status, Status::Completed);
            assert_eq!(lib.schedule.ids, [5, 3, 4, 2]);
        }
        "restore" => {
            assert_eq!(lib.schedule.processing, Processing::Paused);
            assert_eq!(lib.schedule.ids, [5, 3, 4, 2]);
            assert_eq!(lib.records().len(), 5);
            fs::write(root.join("restored"), b"waiting").unwrap();
            until(|| {
                lib.poll();
                assert!(!lib.active());
                root.join("go").exists()
            });
            assert!(lib.run_queue());
            settle(&mut lib);
            assert_eq!(lib.schedule.len(), 0);
            assert!(
                lib.records()
                    .iter()
                    .all(|r| r.current.status == Status::Completed)
            );
        }
        "crash" => {
            lib.enqueue(requests(&files, port, 5), false).unwrap();
            assert!(lib.queue_action(4, Action::Top));
            assert!(lib.queue_action(1, Action::Remove));
            saved(&mut lib);
            fs::write(root.join("committed"), b"ready").unwrap();
            thread::sleep(Duration::from_secs(60));
            panic!("expected isolated termination")
        }
        _ => panic!("unknown test phase"),
    }
    close(lib, root);
}

#[test]
fn abrupt_termination_restores_order_without_autostart() {
    let dir = scratch();
    let root = dir.path();
    fs::create_dir(root.join("files")).unwrap();
    let server = listener();
    let mut child = Session::spawn(root, &server, "crash");
    until(|| {
        child.ready();
        root.join("committed").exists()
    });
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    let lib = open(root);
    assert_eq!(lib.schedule.ids, [4, 2, 3, 5]);
    assert_eq!(lib.schedule.processing, Processing::Ready);
    assert!(!lib.active());
    assert!(fs::read_dir(root.join("files")).unwrap().next().is_none());
    silent(&server);
    close(lib, root);
}

const BLOCK: usize = 65536;
fn fixture(id: usize, block: usize) -> [u8; BLOCK] {
    let mut buf = [(id * 37 + block) as u8; BLOCK];
    buf[..8].copy_from_slice(&(block as u64).to_le_bytes());
    buf
}
fn blocks(id: usize) -> usize {
    (5 + id * 5) * 16
}
fn serve(server: &TcpListener, root: &Path, child: &mut Session, order: &mut Vec<usize>) {
    let mut connection = None;
    until(|| {
        child.ready();
        connection = server.accept().ok();
        connection.is_some()
    });
    let mut socket = connection.unwrap().0;
    let id = read_request(&socket);
    assert!((1..=5).contains(&id) && !order.contains(&id));
    let db = Connection::open(root.join("history/ethoria.db")).unwrap();
    let previous: i64 = db
        .query_row(
            "SELECT count(*) FROM downloads WHERE state='completed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        previous,
        order.len() as i64,
        "next request preceded previous completion"
    );
    order.push(id);
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"fixture-{id}\"\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",blocks(id)*BLOCK).unwrap();
    for n in 0..blocks(id) {
        socket.write_all(&fixture(id, n)).unwrap();
        if order.len() == 1 && n == 0 {
            until(|| {
                child.ready();
                silent(server);
                root.join("reordered").exists()
            });
        }
        if n % 16 == 0 {
            silent(server)
        }
    }
}
#[test]
fn five_files_across_fresh_processes() {
    if let Some(root) = std::env::var_os("ETHORIA_TEST_QUEUE_ROOT") {
        session(Path::new(&root));
        return;
    }
    let dir = scratch();
    let root = dir.path();
    let files = root.join("files");
    fs::create_dir(&files).unwrap();
    let server = listener();
    let mut order = Vec::new();
    let mut first = Session::spawn(root, &server, "create");
    serve(&server, root, &mut first, &mut order);
    first.success();
    silent(&server);
    assert_eq!(fs::read_dir(&files).unwrap().count(), 1);
    let mut second = Session::spawn(root, &server, "restore");
    until(|| {
        second.ready();
        silent(&server);
        root.join("restored").exists()
    });
    thread::sleep(Duration::from_millis(180));
    silent(&server);
    fs::write(root.join("go"), b"start").unwrap();
    for _ in 0..4 {
        serve(&server, root, &mut second, &mut order)
    }
    second.success();
    silent(&server);
    assert_eq!(order, [1, 5, 3, 4, 2]);
    assert_eq!(fs::read_dir(&files).unwrap().count(), 5);
    let mut buf = [0; BLOCK];
    let mut verified = 0;
    for &id in &order {
        let mut file = fs::File::open(files.join(format!("{id}.zip"))).unwrap();
        assert_eq!(file.metadata().unwrap().len(), (blocks(id) * BLOCK) as u64);
        for n in 0..blocks(id) {
            file.read_exact(&mut buf).unwrap();
            assert!(buf == fixture(id, n), "mismatch in file {id} block {n}");
            verified += BLOCK;
        }
    }
    assert_eq!(verified, 104_857_600);
    println!("Queue HTTP order {order:?}, verified {verified} bytes in five files");
}

#[test]
fn scale_without_network() {
    let server = listener();
    let port = server.local_addr().unwrap().port();
    for n in [10, 100, 1000] {
        let dir = scratch();
        let root = dir.path();
        let mut lib = open(root);
        let batch = requests(root, port, n);
        let start = Instant::now();
        lib.enqueue(batch, false).unwrap();
        saved(&mut lib);
        let insert = start.elapsed();
        let start = Instant::now();
        assert!(lib.queue_action(n as u64, Action::Top));
        saved(&mut lib);
        let reorder = start.elapsed();
        close(lib, root);
        let start = Instant::now();
        let lib = open(root);
        let restore = start.elapsed();
        assert_eq!(lib.schedule.len(), n);
        assert_eq!(lib.schedule.position(n as u64), Some(1));
        assert_eq!(lib.schedule.position(1), Some(2));
        assert_eq!(lib.records().len(), n);
        assert!(!lib.active());
        silent(&server);
        let size = fs::metadata(root.join("history/ethoria.db")).unwrap().len();
        println!(
            "queue count={n} insert={insert:?} restore={restore:?} move={reorder:?} db={size}"
        );
        if std::env::var_os("ETHORIA_TEST_SAMPLE_IDLE").is_some() {
            // Allow an external process sampler to measure a parked queue.
            thread::sleep(Duration::from_secs(2));
        }
        close(lib, root);
    }
}
#[path = "parallel_tests.rs"]
mod parallel;
#[path = "retention_tests.rs"]
mod retention;
