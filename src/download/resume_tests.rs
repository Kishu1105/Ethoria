use super::*;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    thread,
    time::{Duration, Instant},
};

const TAG: &str = "ETag: \"original\"\r\n";
const MODIFIED: &str =
    "Date: Sun, 06 Nov 1994 08:49:37 GMT\r\nLast-Modified: Sun, 06 Nov 1994 08:47:37 GMT\r\n";

fn request(stream: &TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(12)))
        .unwrap();
    let mut headers = String::new();
    for line in BufReader::new(stream).lines() {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        headers.push_str(&line);
        headers.push('\n');
    }
    assert!(headers.starts_with("GET /sample.ZIP "));
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("accept-encoding: identity\n")
    );
    headers
}
fn disconnected(mut stream: TcpStream) {
    let mut buf = [0; 1];
    let result = stream.read(&mut buf);
    assert!(
        matches!(result, Ok(0))
            || result.is_err_and(|e| matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ))
    );
}

fn server(f: impl FnOnce(TcpListener) + Send + 'static) -> (Url, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!(
        "http://{}/sample.ZIP",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    (url, thread::spawn(move || f(listener)))
}

fn send_start(listener: &TcpListener, validator: &str, hold: bool) {
    let (mut s, _) = listener.accept().unwrap();
    let headers = request(&s).to_ascii_lowercase();
    assert!(!headers.contains("range:"));
    write!(
        s,
        "HTTP/1.1 200 OK\r\n{validator}Content-Length: 8\r\n\r\nabcdefg"
    )
    .unwrap();
    if hold {
        disconnected(s)
    }
}

fn start(lib: &mut Library, url: Url, path: &Path) -> u64 {
    assert!(lib.start(Request {
        url,
        folder: path.into(),
        edited: None
    }));
    lib.records()[0].id
}

fn until(lib: &mut Library, condition: impl Fn(&Library) -> bool) {
    let now = Instant::now();
    loop {
        lib.poll();
        if condition(lib) {
            return;
        }
        assert!(
            now.elapsed() < Duration::from_secs(15),
            "stuck at {:?}",
            lib.records()[0].current.status
        );
        thread::sleep(Duration::from_millis(5));
    }
}
fn wait_for_pause(lib: &mut Library, bytes: u64) {
    until(lib, |l| {
        l.records()[0].current.progress.bytes == bytes || !l.active()
    });
    assert!(lib.active());
    lib.pause();
    lib.pause();
    assert_eq!(lib.records()[0].current.status, Status::Pausing);
    until(lib, |l| !l.active());
    let snap = &lib.records()[0].current;
    assert!(
        matches!(snap.status, Status::Paused(_)),
        "{:?}",
        snap.status
    );
    assert_eq!(snap.progress.bytes, bytes);
    assert_eq!(snap.progress.rate, 0);
    assert_eq!(snap.progress.eta(), None);
    assert_eq!(lib.rate(), 0);
}
fn discard(lib: &mut Library, id: u64) {
    lib.discard(id, false);
    until(lib, |l| !l.cleaning());
    assert!(
        lib.records()
            .iter()
            .any(|r| r.id == id && r.current.status == Status::Cancelled)
    );
}
fn assert_range(headers: &str, offset: u64, expected: &str) {
    let header = |name: &str| {
        headers.lines().find_map(|line| {
            let (k, v) = line.split_once(": ")?;
            k.eq_ignore_ascii_case(name).then_some(v)
        })
    };
    assert_eq!(header("Range"), Some(format!("bytes={offset}-").as_str()));
    assert_eq!(header("If-Range"), Some(expected));
}

#[test]
fn last_byte_strong_validator_and_duplicate_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = server(|l| {
        send_start(&l, TAG, true);
        let (mut s, _) = l.accept().unwrap();
        assert_range(&request(&s), 7, "\"original\"");
        write!(s,"HTTP/1.1 206 Partial Content\r\n{TAG}Content-Length: 1\r\nContent-Range: bytes 7-7/8\r\n\r\nh").unwrap();
    });
    let mut lib = Library::default();
    let id = start(&mut lib, url, dir.path());
    wait_for_pause(&mut lib, 7);
    let file = dir.path().join("sample.ZIP.part");
    assert!(file.exists());
    assert!(fs::OpenOptions::new().write(true).open(&file).is_err());
    assert!(fs::rename(&file, dir.path().join("replaced")).is_err());
    assert_eq!(lib.records()[0].current.progress.fraction(), Some(0.875));
    assert!(lib.continue_download(id, false));
    assert_eq!(lib.records()[0].current.status, Status::Resuming);
    assert!(!lib.continue_download(id, false));
    until(&mut lib, |l| !l.active());
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    assert!(!lib.continue_download(id, false));
    assert_eq!(
        fs::read(dir.path().join("sample.ZIP")).unwrap(),
        b"abcdefgh"
    );
    assert!(!file.exists());
    server.join().unwrap();
}

#[test]
fn date_validator_and_network_interruption_recover_safely() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = server(|l| {
        send_start(&l, MODIFIED, false);
        for attempt in 0..2 {
            let (mut s, _) = l.accept().unwrap();
            assert_range(&request(&s), 7, "Sun, 06 Nov 1994 08:47:37 GMT");
            if attempt == 1 {
                write!(s,"HTTP/1.1 206 Partial Content\r\n{MODIFIED}Content-Length: 1\r\nContent-Range: bytes 7-7/8\r\n\r\nh").unwrap();
            }
        }
    });
    let mut lib = Library::default();
    let id = start(&mut lib, url, dir.path());
    for _ in 0..2 {
        until(&mut lib, |l| !l.active());
        let snapshot = &lib.records()[0].current;
        assert!(
            matches!(snapshot.status, Status::Paused(PauseReason::Retry(_))),
            "{:?}",
            snapshot.status
        );
        assert_eq!(snapshot.progress.bytes, 7);
        assert!(lib.continue_download(id, false));
    }
    until(&mut lib, |l| !l.active());
    assert_eq!(
        fs::read(dir.path().join("sample.ZIP")).unwrap(),
        b"abcdefgh"
    );
    server.join().unwrap();
}

#[test]
fn weak_tag_missing_validator_and_too_recent_date_require_restart() {
    for validator in [
        "".to_owned(),
        format!("ETag: W/\"weak\"\r\n{MODIFIED}"),
        MODIFIED.replace("08:47:37", "08:49:37"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (url, server) = server(move |l| send_start(&l, &validator, true));
        let mut lib = Library::default();
        let id = start(&mut lib, url, dir.path());
        wait_for_pause(&mut lib, 7);
        assert!(!lib.continue_download(id, false));
        assert!(matches!(
            lib.records()[0].current.status,
            Status::Paused(PauseReason::Restart(_))
        ));
        discard(&mut lib, id);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        server.join().unwrap();
    }
}

#[test]
fn rejected_resume_preserves_saved_bytes_until_confirmed_restart() {
    for response in [
        "200 OK\r\nContent-Length: 8\r\n\r\nABCDEFGH",
        "416 Range Not Satisfiable\r\nContent-Range: bytes */7\r\n\r\n",
        "416 Range Not Satisfiable\r\nContent-Range: bytes */8\r\n\r\n",
        "206 Partial Content\r\nETag: \"original\"\r\nContent-Range: malformed\r\n\r\nh",
        "206 Partial Content\r\nETag: \"original\"\r\nContent-Range: bytes 6-7/8\r\n\r\ngh",
        "206 Partial Content\r\nETag: \"original\"\r\nContent-Range: bytes 7-8/9\r\n\r\nhi",
        "206 Partial Content\r\nETag: \"changed\"\r\nContent-Range: bytes 7-7/8\r\n\r\nh",
        "206 Partial Content\r\nETag: W/\"original\"\r\nContent-Range: bytes 7-7/8\r\n\r\nh",
        "206 Partial Content\r\nETag: \"original\"\r\nContent-Length: 2\r\nContent-Range: bytes 7-7/8\r\n\r\nhi",
        "206 Partial Content\r\nETag: \"original\"\r\nContent-Type: multipart/byteranges\r\nContent-Range: bytes 7-7/8\r\n\r\nh",
        "206 Partial Content\r\nETag: \"original\"\r\nContent-Encoding: gzip\r\nContent-Range: bytes 7-7/8\r\n\r\nh",
        "206 Partial Content\r\nETag: \"original\"\r\nContent-Range: bytes 7-7/8\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n",
        "302 Redirect\r\nLocation: /other\r\n\r\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (url, server) = server(move |l| {
            send_start(&l, TAG, true);
            let (mut s, _) = l.accept().unwrap();
            assert_range(&request(&s), 7, "\"original\"");
            write!(s, "HTTP/1.1 {response}").unwrap();
            drop(s);
            let (mut s, _) = l.accept().unwrap();
            assert!(!request(&s).to_ascii_lowercase().contains("range:"));
            write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nnew").unwrap();
        });
        let mut lib = Library::default();
        let id = start(&mut lib, url, dir.path());
        wait_for_pause(&mut lib, 7);
        assert!(lib.continue_download(id, false));
        until(&mut lib, |l| !l.active());
        let snapshot = &lib.records()[0].current;
        assert!(
            matches!(snapshot.status, Status::Paused(PauseReason::Restart(_))),
            "{} {:?}",
            response,
            snapshot.status
        );
        assert_eq!(snapshot.progress.bytes, 7);
        assert_eq!(
            dir.path()
                .read_dir()
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .metadata()
                .unwrap()
                .len(),
            7
        );
        assert!(!lib.continue_download(id, false));
        assert!(lib.continue_download(id, true));
        until(&mut lib, |l| !l.active());
        assert_eq!(fs::read(dir.path().join("sample.ZIP")).unwrap(), b"new");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        server.join().unwrap();
    }
}

fn data(block: &mut [u8], number: usize) {
    for (i, word) in block.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        word.copy_from_slice(&((number * 8192 + i) as u64).to_le_bytes());
    }
}

#[test]
fn hundred_mib_five_resumes_only_fetch_remaining_bytes() {
    const BLOCK: usize = 65536;
    const BLOCKS: usize = 1600;
    const TOTAL: usize = BLOCKS * BLOCK;
    let dir = match std::env::var_os("ETHORIA_BENCH_DIR") {
        Some(root) => tempfile::tempdir_in(root).unwrap(),
        None => tempfile::tempdir().unwrap(),
    };
    let (url, server) = server(|listener| {
        let mut block = [0; BLOCK];
        let mut sent = 0;
        for attempt in 0..=5 {
            let (mut socket, _) = listener.accept().unwrap();
            let headers = request(&socket);
            let offset = sent * BLOCK;
            if attempt == 0 {
                assert!(!headers.to_ascii_lowercase().contains("range:"));
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\n{TAG}Content-Length: {TOTAL}\r\n\r\n"
                )
                .unwrap();
            } else {
                assert_range(&headers, offset as u64, "\"original\"");
                write!(socket,"HTTP/1.1 206 Partial Content\r\n{TAG}Content-Length: {}\r\nContent-Range: bytes {offset}-{}/{TOTAL}\r\n\r\n",TOTAL-offset,TOTAL-1).unwrap();
            }
            let stop = if attempt == 5 {
                BLOCKS
            } else {
                (attempt + 1) * 256
            };
            while sent < stop {
                data(&mut block, sent);
                socket.write_all(&block).unwrap();
                sent += 1;
            }
            if attempt < 5 {
                disconnected(socket);
            }
        }
        assert_eq!(sent * BLOCK, TOTAL);
    });
    let mut lib = Library::default();
    let id = start(&mut lib, url, dir.path());
    for attempt in 1..=5 {
        let offset = attempt * 16 * 1024 * 1024;
        wait_for_pause(&mut lib, offset);
        assert_eq!(lib.records()[0].current.progress.total, Some(TOTAL as u64));
        assert_eq!(
            dir.path()
                .read_dir()
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .metadata()
                .unwrap()
                .len(),
            offset
        );
        assert!(lib.continue_download(id, false));
    }
    until(&mut lib, |l| !l.active());
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    server.join().unwrap();
    let mut file = fs::File::open(dir.path().join("sample.ZIP")).unwrap();
    assert_eq!(file.metadata().unwrap().len(), TOTAL as u64);
    let mut actual = [0; BLOCK];
    let mut expected = [0; BLOCK];
    for i in 0..BLOCKS {
        file.read_exact(&mut actual).unwrap();
        data(&mut expected, i);
        assert!(actual == expected, "different bytes in block {i}");
    }
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
}

#[test]
fn multiple_parked_downloads_and_single_active_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut lib = Library::default();
    lib.set_limit(1);
    let mut ids = Vec::new();
    for i in 0..3 {
        let (url, server) = server(|l| send_start(&l, TAG, true));
        let id = start(&mut lib, url, dir.path());
        if i > 0 {
            assert!(!lib.continue_download(ids[0], false));
        }
        if i == 2 {
            discard(&mut lib, ids[0]);
            assert!(lib.active());
        }
        wait_for_pause(&mut lib, 7);
        ids.push(id);
        server.join().unwrap();
    }
    assert_eq!(
        lib.records()
            .iter()
            .filter(|r| r.matches(Category::Paused, "sample"))
            .count(),
        2
    );
    assert_eq!(dir.path().read_dir().unwrap().count(), 2);
    lib.remove(ids[1]);
    assert_eq!(lib.records().len(), 3);
    lib.discard(ids[1], true);
    until(&mut lib, |l| !l.cleaning());
    assert_eq!(lib.records().len(), 2);
    discard(&mut lib, ids[2]);
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn endurance_pause_resume_cancel_and_complete() {
    let dir = tempfile::tempdir().unwrap();
    let mut lib = Library::default();
    let (url, server) = server(|listener| {
        for _ in 0..20 {
            send_start(&listener, TAG, true);
            let (mut s, _) = listener.accept().unwrap();
            assert_range(&request(&s), 7, "\"original\"");
            write!(s,"HTTP/1.1 206 Partial Content\r\n{TAG}Content-Range: bytes 7-7/8\r\nContent-Length: 1\r\n\r\nh").unwrap();
            drop(s);
            send_start(&listener, TAG, true);
        }
    });
    for i in 1..=20 {
        let id = start(&mut lib, url.clone(), dir.path());
        wait_for_pause(&mut lib, 7);
        assert!(lib.continue_download(id, false));
        until(&mut lib, |l| !l.active());
        assert_eq!(lib.records()[0].current.status, Status::Completed);
        assert_eq!(lib.records()[0].current.progress.bytes, 8);
        lib.remove(id);
        let other = start(&mut lib, url.clone(), dir.path());
        wait_for_pause(&mut lib, 7);
        discard(&mut lib, other);
        lib.remove(other);
        assert!(lib.records().is_empty());
        assert_eq!(dir.path().read_dir().unwrap().count(), i);
    }
    server.join().unwrap();
    for file in dir.path().read_dir().unwrap() {
        assert_eq!(fs::read(file.unwrap().path()).unwrap(), b"abcdefgh");
    }
}

fn open_library(root: &Path) -> Library {
    let (j, id) = crate::persistence::Journal::start(root.join("history")).unwrap();
    let mut lib = Library::restore(j, id);
    until(&mut lib, |l| !l.saving());
    lib
}
fn settle(lib: &mut Library) {
    until(lib, |l| !l.active() && !l.saving() && !l.cleaning());
}
fn close_normally(lib: Library) {
    use crate::app::{AppState, Exit};
    use eframe::egui::{Context, RawInput, ViewportEvent, ViewportId};
    let mut app = AppState::default();
    app.library = lib;
    let ctx = Context::default();
    let mut input = RawInput::default();
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        ctx.run_ui(std::mem::take(&mut input), |ui| app.update(ui.ctx()))
            .textures_delta
            .clear();
        if matches!(app.exit, Exit::Force) {
            break;
        }
        assert!(!matches!(app.exit, Exit::Confirm));
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!app.library.saving());
}

#[test]
fn persistent_pauses_offline_restore_reject_tampering_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut lib = open_library(root);
    for validator in [TAG, TAG, TAG, "", TAG] {
        let (url, server) = server(move |l| send_start(&l, validator, true));
        start(&mut lib, url, root);
        until(&mut lib, |l| l.records()[0].current.progress.bytes == 7);
        lib.pause();
        settle(&mut lib);
        assert!(matches!(lib.records()[0].current.status, Status::Paused(_)));
        server.join().unwrap();
    }
    close_normally(lib);
    // The worker releases its exclusive handles as the command channel closes.
    let first = root.join("sample.ZIP.part");
    let replaced = root.join("sample.ZIP.1.part");
    let edited = root.join("sample.ZIP.2.part");
    let deadline = Instant::now() + Duration::from_secs(3);
    while fs::remove_file(&first).is_err() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    fs::rename(&replaced, root.join("moved")).unwrap();
    fs::write(&replaced, b"abcdefg").unwrap();
    fs::write(&edited, b"changed").unwrap();
    let mut lib = open_library(root);
    assert_eq!(lib.records().len(), 5);
    for id in [1, 2, 4] {
        assert!(!lib.continue_download(id, false));
    }
    assert!(lib.continue_download(3, false));
    settle(&mut lib);
    assert!(matches!(
        lib.records()[0].current.status,
        Status::Paused(PauseReason::Restart(_))
    ));
    for id in [2, 3, 5] {
        lib.discard(id, false);
        settle(&mut lib);
    }
    assert_eq!(fs::read(replaced).unwrap(), b"abcdefg");
    assert_eq!(fs::read(edited).unwrap(), b"changed");
    assert!(!root.join("sample.ZIP.4.part").exists());
    close_normally(lib);
}

#[test]
fn four_process_pause_resume_and_completed_history() {
    const BLOCK: usize = 65536;
    const TOTAL: usize = 1600 * BLOCK;
    const CUTS: [usize; 4] = [0, 400 * BLOCK, 1200 * BLOCK, TOTAL];
    if let Some(root) = std::env::var_os("ETHORIA_TEST_CHILD_ROOT") {
        let root = Path::new(&root);
        let stage: usize = std::env::var("ETHORIA_TEST_CHILD_STAGE")
            .unwrap()
            .parse()
            .unwrap();
        let mut lib = open_library(root);
        let part = root.join("sample.ZIP.part");
        if stage == 0 {
            assert!(lib.records().is_empty());
            let url = Url::parse(&std::env::var("ETHORIA_TEST_SOURCE").unwrap()).unwrap();
            assert_eq!(start(&mut lib, url, root), 1);
        } else {
            assert_eq!(lib.records().len(), 1);
            let r = &lib.records()[0];
            assert_eq!(r.id, 1);
            assert_eq!(r.current.progress.bytes, CUTS[stage] as u64);
            assert_eq!(r.current.progress.total, Some(TOTAL as u64));
            assert_eq!(r.current.progress.rate, 0);
            assert!(!lib.active());
            if stage == 3 {
                assert_eq!(r.current.status, Status::Completed);
                assert!(!part.exists());
                close_normally(lib);
                return;
            }
            assert_eq!(r.current.status, Status::Paused(PauseReason::Ready));
            assert_eq!(fs::metadata(&part).unwrap().len(), CUTS[stage] as u64);
            assert!(lib.continue_download(1, false));
        }
        if stage < 2 {
            until(&mut lib, |l| {
                l.records()[0].current.progress.bytes == CUTS[stage + 1] as u64 || !l.active()
            });
            assert!(lib.can_pause_exit());
            lib.pause();
            settle(&mut lib);
            assert_eq!(
                lib.records()[0].current.status,
                Status::Paused(PauseReason::Ready)
            );
        } else {
            settle(&mut lib);
            assert_eq!(lib.records()[0].current.status, Status::Completed);
        }
        close_normally(lib);
        return;
    }
    let dir = match std::env::var_os("ETHORIA_BENCH_DIR") {
        Some(root) => tempfile::tempdir_in(root).unwrap(),
        None => tempfile::tempdir().unwrap(),
    };
    let (url, server) = server(|listener| {
        let mut block = [0; BLOCK];
        listener.set_nonblocking(true).unwrap();
        for pair in CUTS.windows(2) {
            let start = pair[0];
            let deadline = Instant::now() + Duration::from_secs(35);
            let mut socket = loop {
                if let Ok((socket, _)) = listener.accept() {
                    break socket;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            };
            socket.set_nonblocking(false).unwrap();
            let headers = request(&socket);
            if start == 0 {
                assert!(!headers.to_lowercase().contains("range:"));
                write!(socket, "HTTP/1.1 200 OK\r\n").unwrap();
            } else {
                assert_range(&headers, start as u64, "\"original\"");
                write!(
                    socket,
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{TOTAL}\r\n",
                    TOTAL - 1
                )
                .unwrap();
            }
            write!(
                socket,
                "{TAG}Accept-Ranges: bytes\r\nContent-Length: {}\r\n\r\n",
                TOTAL - start
            )
            .unwrap();
            for i in start / BLOCK..pair[1] / BLOCK {
                data(&mut block, i);
                socket.write_all(&block).unwrap();
            }
            if pair[1] < TOTAL {
                disconnected(socket)
            }
        }
    });
    let mut ids = std::collections::HashSet::new();
    for stage in 0..4 {
        use std::os::windows::process::CommandExt;
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "download::resume_tests::four_process_pause_resume_and_completed_history",
                "--nocapture",
            ])
            .creation_flags(0x08000000)
            .env("ETHORIA_TEST_CHILD_ROOT", dir.path())
            .env("ETHORIA_TEST_CHILD_STAGE", stage.to_string())
            .env("ETHORIA_TEST_SOURCE", url.as_str())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(ids.insert(pid));
        assert!(child.wait().unwrap().success(), "session {stage}");
        println!(
            "session {} PID {} · committed {}",
            stage + 1,
            pid,
            CUTS[(stage + 1).min(3)]
        );
        if stage < 2 {
            assert_eq!(
                fs::metadata(dir.path().join("sample.ZIP.part"))
                    .unwrap()
                    .len(),
                CUTS[stage + 1] as u64
            )
        }
    }
    server.join().unwrap();
    let mut file = fs::File::open(dir.path().join("sample.ZIP")).unwrap();
    assert_eq!(file.metadata().unwrap().len(), TOTAL as u64);
    let (mut expected, mut actual) = ([0; BLOCK], [0; BLOCK]);
    for i in 0..TOTAL / BLOCK {
        data(&mut expected, i);
        file.read_exact(&mut actual).unwrap();
        assert!(expected == actual, "Incorrect file data at block {i}");
    }
}
#[test]
fn locked_database_does_not_acknowledge_pause_until_retry() {
    let dir = tempfile::tempdir().unwrap();
    let mut lib = open_library(dir.path());
    let (url, server) = server(|l| send_start(&l, TAG, true));
    start(&mut lib, url, dir.path());
    until(&mut lib, |l| {
        !l.saving() && l.records()[0].current.progress.bytes == 7
    });
    let other = rusqlite::Connection::open(dir.path().join("history/ethoria.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    lib.pause();
    until(&mut lib, |l| l.journal.as_ref().unwrap().error.is_some());
    assert_eq!(lib.records()[0].current.status, Status::Saving);
    assert!(!lib.continue_download(1, false));
    assert!(lib.saving());
    other.execute_batch("ROLLBACK").unwrap();
    lib.journal.as_mut().unwrap().retry();
    settle(&mut lib);
    assert_eq!(
        lib.records()[0].current.status,
        Status::Paused(PauseReason::Ready)
    );
    server.join().unwrap();
    lib.discard(1, true);
    settle(&mut lib);
    assert!(lib.records().is_empty());
    close_normally(lib);
}

#[path = "recovery_tests.rs"]
mod recovery;
