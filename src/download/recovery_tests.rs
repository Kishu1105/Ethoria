//! Tests for durable transfers. Only the exact child launched by this test
//! can be terminated. All files and histories are in dedicated scratch dirs.
use super::*;
use crate::persistence::Change;
use rusqlite::Connection;
use std::{
    os::windows::process::CommandExt,
    process::{Child, Command},
    sync::Arc,
};

const MIB: usize = 1024 * 1024;
const BLOCK: usize = 65536;
const TOTAL: usize = 100 * MIB;

fn scratch() -> tempfile::TempDir {
    match std::env::var_os("ETHORIA_BENCH_DIR") {
        Some(path) => tempfile::tempdir_in(path).unwrap(),
        None => tempfile::tempdir().unwrap(),
    }
}

fn db(root: &Path) -> Connection {
    let conn = Connection::open(root.join("history/ethoria.db")).unwrap();
    conn.busy_timeout(Duration::from_secs(3)).unwrap();
    conn
}

fn send(socket: &mut TcpStream, start: usize, end: usize, total: usize) {
    socket
        .set_write_timeout(Some(Duration::from_secs(25)))
        .unwrap();
    if start == 0 {
        write!(socket, "HTTP/1.1 200 OK\r\n").unwrap();
    } else {
        write!(
            socket,
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{total}\r\n",
            total - 1
        )
        .unwrap();
    }
    write!(
        socket,
        "{TAG}Accept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        total - start
    )
    .unwrap();
    let mut buf = [0; BLOCK];
    let mut at = start;
    while at < end {
        data(&mut buf, at / BLOCK);
        let n = (BLOCK - at % BLOCK).min(end - at);
        socket.write_all(&buf[at % BLOCK..at % BLOCK + n]).unwrap();
        at += n;
    }
}
fn verify(root: &Path, total: usize) {
    let mut f = fs::File::open(root.join("sample.ZIP")).unwrap();
    assert_eq!(f.metadata().unwrap().len(), total as u64);
    let (mut actual, mut expected) = ([0; BLOCK], [0; BLOCK]);
    for n in 0..total / BLOCK {
        data(&mut expected, n);
        f.read_exact(&mut actual).unwrap();
        assert!(actual == expected, "wrong bytes at block {n}");
    }
    assert!(!root.join("sample.ZIP.part").exists());
    let (state, bytes): (String, i64) = db(root)
        .query_row("SELECT state,bytes FROM downloads WHERE id=1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(state, "completed");
    assert_eq!(bytes, total as i64);
}
fn eventually(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(40);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(10));
    }
}
fn accept(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let mut socket = None;
    eventually(|| {
        socket = listener.accept().ok();
        socket.is_some()
    });
    let s = socket.unwrap().0;
    s.set_nonblocking(false).unwrap();
    s
}

struct Isolated(Child);
impl Drop for Isolated {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn child_session(root: &Path) {
    let stage: usize = std::env::var("ETHORIA_TEST_STAGE")
        .unwrap()
        .parse()
        .unwrap();
    let offset: u64 = std::env::var("ETHORIA_TEST_OFFSET")
        .unwrap()
        .parse()
        .unwrap();
    let mut lib = open_library(root);
    if stage == 0 {
        let url = Url::parse(&std::env::var("ETHORIA_TEST_LOOPBACK").unwrap()).unwrap();
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert_eq!(start(&mut lib, url, root), 1);
    } else {
        assert!(!lib.active());
        assert_eq!(lib.records().len(), 1);
        let s = &lib.records()[0].current;
        assert_eq!(s.status, Status::Paused(PauseReason::Recovered));
        assert_eq!(s.progress.bytes, offset);
        assert_eq!(s.progress.rate, 0);
        fs::write(root.join(format!("ready{stage}")), b"ready").unwrap();
        eventually(|| root.join(format!("resume{stage}")).exists());
        assert!(lib.continue_download(1, false));
        assert!(!lib.continue_download(1, false));
    }
    if stage == 2 {
        settle(&mut lib);
        assert_eq!(lib.records()[0].current.status, Status::Completed);
        close_normally(lib);
        return;
    }
    let target = [25, 75][stage] * MIB;
    until(&mut lib, |l| {
        l.records()[0].current.progress.bytes == target as u64
    });
    assert!(lib.active());
    fs::write(root.join(format!("streaming{stage}")), b"ready").unwrap();
    // No shutdown, pause or flush. The parent terminates this process.
    thread::sleep(Duration::from_secs(60));
    panic!("child was not terminated");
}

fn spawn_session(root: &Path, listener: &TcpListener, stage: usize, offset: usize) -> Isolated {
    Isolated(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "download::resume_tests::recovery::two_forced_process_losses_and_verified_recovery",
                "--nocapture",
            ])
            .creation_flags(0x08000000)
            .env("ETHORIA_TEST_CRASH_DIR", root)
            .env("ETHORIA_TEST_STAGE", stage.to_string())
            .env("ETHORIA_TEST_OFFSET", offset.to_string())
            .env(
                "ETHORIA_TEST_LOOPBACK",
                format!("http://{}/sample.ZIP", listener.local_addr().unwrap()),
            )
            .spawn()
            .unwrap(),
    )
}

#[test]
fn two_forced_process_losses_and_verified_recovery() {
    if let Some(path) = std::env::var_os("ETHORIA_TEST_CRASH_DIR") {
        child_session(Path::new(&path));
        return;
    }
    let dir = scratch();
    let root = dir.path();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut offset = 0;
    for (stage, end) in [25 * MIB, 75 * MIB, TOTAL].into_iter().enumerate() {
        let mut child = spawn_session(root, &listener, stage, offset);
        let pid = child.0.id();
        if stage > 0 {
            eventually(|| {
                assert!(child.0.try_wait().unwrap().is_none());
                root.join(format!("ready{stage}")).exists()
            });
            thread::sleep(Duration::from_millis(180));
            assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
            fs::write(root.join(format!("resume{stage}")), b"go").unwrap();
        }
        let mut socket = accept(&listener);
        let req = request(&socket);
        if stage == 0 {
            assert!(!req.to_lowercase().contains("range:"))
        } else {
            assert_range(&req, offset as u64, "\"original\"")
        }
        send(&mut socket, offset, end, TOTAL);
        if stage < 2 {
            eventually(|| {
                assert!(child.0.try_wait().unwrap().is_none());
                root.join(format!("streaming{stage}")).exists()
            });
            let saved = db(root)
                .query_row(
                    "SELECT bytes FROM downloads WHERE id=1 AND state='streaming' AND updated>0",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap() as usize;
            assert!(saved > offset && saved <= end && end - saved <= 8 * MIB);
            child.0.kill().unwrap();
            assert!(!child.0.wait().unwrap().success());
            let on_disk = fs::metadata(root.join("sample.ZIP.part")).unwrap().len() as usize;
            assert!(on_disk >= saved && on_disk <= end);
            println!(
                "forced PID {pid} received {end} disk {on_disk} checkpoint {saved} lost {}",
                end - saved
            );
            offset = saved;
        } else {
            drop(socket);
            assert!(child.0.wait().unwrap().success());
            println!("completed PID {pid} from {offset}");
        }
    }
    verify(root, TOTAL);
    let lib = open_library(root);
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    close_normally(lib);
}

#[test]
fn network_outages_server_delay_and_two_resumes() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = open_library(root);
    let (url, server) = server(|listener| {
        let mut last = Instant::now();
        for (i, (from, to)) in [
            (0, 25 * MIB),
            (25 * MIB, 0),
            (25 * MIB, 75 * MIB),
            (75 * MIB, TOTAL),
        ]
        .into_iter()
        .enumerate()
        {
            let mut s = accept(&listener);
            let headers = request(&s);
            if i != 0 {
                let waited = last.elapsed();
                let minimum = [0, 2, 6, 10][i];
                assert!(
                    waited >= Duration::from_secs(minimum),
                    "early retry {waited:?}"
                );
                println!("network request {i} offset {from} delay {waited:?}");
                assert_range(&headers, from as u64, "\"original\"");
            }
            if i == 1 {
                last = Instant::now();
                write!(s,"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 6\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            } else {
                send(&mut s, from, to, TOTAL);
                last = Instant::now();
            }
        }
    });
    let id = start(&mut lib, url, root);
    let mut observed_wait = false;
    eventually(|| {
        lib.poll();
        if matches!(lib.records()[0].current.status, Status::Waiting(..)) {
            observed_wait = true;
            assert_eq!(lib.rate(), 0);
            assert!(!lib.continue_download(id, false));
        }
        !lib.active() && !lib.saving()
    });
    assert!(observed_wait);
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    server.join().unwrap();
    verify(root, TOTAL);
    close_normally(lib);
}
fn wait_for_close(root: &Path) {
    let path = root.join("history/session.lock");
    eventually(|| {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .is_ok_and(|f| f.try_lock().is_ok())
    });
}

fn checkpoint_fixture(root: &Path, id: u64, sealed: bool) -> (Record, storage::Partial) {
    let name = format!("test{id}.zip");
    let request = Request {
        folder: root.to_owned(),
        url: Url::parse("http://127.0.0.1:1/sample.ZIP").unwrap(),
        edited: Some(name.clone()),
    };
    let mut file = storage::Partial::create(root, &name).unwrap();
    file.write(b"prefix").unwrap();
    file.park(6).unwrap();
    let mut stamp = file.checkpoint(root, 6).unwrap();
    stamp.allow_tail = !sealed;
    let remote = serde_json::from_value(serde_json::json!({
        "url":request.url.as_str(),"tag":b"\"original\"".to_vec(),"modified":null,"date":null
    }))
    .unwrap();
    let mut current = Snapshot::new(&request);
    current.persistent = true;
    current.status = if sealed {
        Status::Finalizing
    } else {
        Status::Downloading
    };
    current.progress.bytes = 6;
    current.progress.total = Some(if sealed { 6 } else { 10 });
    current.receipt = Some(Arc::new(Receipt {
        stamp,
        remote,
        offset: 6,
        sealed,
    }));
    (
        Record {
            priority: Default::default(),
            id,
            request,
            current,
        },
        file,
    )
}

fn seed(lib: &mut Library, record: Record) {
    lib.journal
        .as_mut()
        .unwrap()
        .push(Change::Save(Box::new(record)));
    settle(lib);
}
#[test]
fn publication_before_after_rename_and_name_collision() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut lib = open_library(root);
    for id in 1..=3 {
        let (r, mut f) = checkpoint_fixture(root, id, true);
        let name = r.current.name.clone();
        seed(&mut lib, r);
        if id == 1 {
            // Another program took the intended filename before publication.
            fs::write(root.join(name), b"unrelated").unwrap();
        } else {
            assert!(f.try_publish(&name).unwrap());
            drop(f);
            if id == 3 {
                fs::write(root.join(name), b"forged").unwrap()
            }
        }
    }
    close_normally(lib);
    wait_for_close(root);
    let mut lib = open_library(root);
    assert_eq!(lib.records()[1].current.status, Status::Completed);
    assert_eq!(
        lib.records()[2].current.status,
        Status::Paused(PauseReason::Finish)
    );
    assert!(matches!(
        lib.records()[0].current.status,
        Status::Paused(PauseReason::Restart(_))
    ));
    assert!(lib.continue_download(1, false));
    settle(&mut lib);
    assert_eq!(lib.records()[0].current.name, "test1 (1).zip");
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    assert_eq!(fs::read(root.join("test1.zip")).unwrap(), b"unrelated");
    assert_eq!(fs::read(root.join("test1 (1).zip")).unwrap(), b"prefix");
    assert_eq!(fs::read(root.join("test3.zip")).unwrap(), b"forged");
    close_normally(lib);
    wait_for_close(root);
    let lib = open_library(root);
    assert_eq!(
        lib.records()
            .iter()
            .filter(|r| r.current.status == Status::Completed)
            .count(),
        2
    );
    assert_eq!(
        db(root)
            .query_row(
                "SELECT count(*) FROM downloads WHERE state='completed'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
    assert!(!root.join("test2 (1).zip").exists());
    close_normally(lib);
}

#[test]
fn locked_partial_can_finish_after_unlock_without_restarting() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut lib = open_library(root);
    let (r, f) = checkpoint_fixture(root, 1, true);
    seed(&mut lib, r);
    drop(f);
    close_normally(lib);
    wait_for_close(root);
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join("test1.zip.part"))
        .unwrap();
    let mut lib = open_library(root);
    assert_eq!(
        lib.records()[0].current.status,
        Status::Paused(PauseReason::Unavailable)
    );
    assert!(lib.continue_download(1, false));
    settle(&mut lib);
    assert_eq!(
        lib.records()[0].current.status,
        Status::Paused(PauseReason::Unavailable)
    );
    drop(lock);
    assert!(lib.continue_download(1, false));
    settle(&mut lib);
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    assert_eq!(fs::read(root.join("test1.zip")).unwrap(), b"prefix");
    close_normally(lib);
}

#[test]
fn partial_tail_short_replaced_missing_modified_and_offline_destination() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut lib = open_library(root);
    for id in 1..=7 {
        let folder = root.join(format!("dest{id}"));
        fs::create_dir(&folder).unwrap();
        let (r, f) = checkpoint_fixture(&folder, id, false);
        seed(&mut lib, r);
        drop(f);
        let path = folder.join(format!("test{id}.zip.part"));
        match id {
            1 => fs::write(path, b"prefix-extra").unwrap(),
            2 => fs::write(path, b"short").unwrap(),
            3 => {
                fs::rename(&path, folder.join("moved")).unwrap();
                fs::write(path, b"prefix").unwrap()
            }
            4 => fs::remove_file(path).unwrap(),
            5 => fs::write(path, b"corrupted-tail").unwrap(),
            6 => fs::rename(folder, root.join("offline")).unwrap(),
            _ => fs::write(path, b"forged").unwrap(),
        }
    }
    close_normally(lib);
    wait_for_close(root);
    let mut lib = open_library(root);
    assert!(!lib.active());
    assert_eq!(lib.records().len(), 7);
    for r in lib.records() {
        match r.id {
            1 => assert_eq!(r.current.status, Status::Paused(PauseReason::Recovered)),
            6 => assert_eq!(r.current.status, Status::Paused(PauseReason::Unavailable)),
            _ => assert!(matches!(
                r.current.status,
                Status::Paused(PauseReason::Restart(_))
            )),
        }
    }
    assert_eq!(
        fs::read(root.join("dest1/test1.zip.part")).unwrap(),
        b"prefix-extra"
    );
    for id in [2, 3, 4, 5, 7] {
        assert!(!lib.continue_download(id, false));
        lib.discard(id, false);
        settle(&mut lib);
    }
    assert_eq!(
        fs::read(root.join("dest2/test2.zip.part")).unwrap(),
        b"short"
    );
    assert_eq!(
        fs::read(root.join("dest3/test3.zip.part")).unwrap(),
        b"prefix"
    );
    assert_eq!(
        fs::read(root.join("dest5/test5.zip.part")).unwrap(),
        b"corrupted-tail"
    );
    assert_eq!(
        fs::read(root.join("dest7/test7.zip.part")).unwrap(),
        b"forged"
    );
    assert!(!root.join("dest6").exists());
    assert!(root.join("offline/test6.zip.part").exists());
    close_normally(lib);
}

#[test]
fn five_retries_are_a_hard_limit_even_with_tiny_progress() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = server(|listener| {
        for n in 0..=5 {
            let mut socket = accept(&listener);
            let h = request(&socket);
            if n != 0 {
                assert_range(&h, n as u64, "\"original\"")
            }
            send(&mut socket, n, n + 1, 100);
        }
        thread::sleep(Duration::from_millis(200));
        assert!(listener.accept().is_err());
    });
    let mut lib = open_library(dir.path());
    start(&mut lib, url, dir.path());
    eventually(|| {
        lib.poll();
        if matches!(lib.records()[0].current.status, Status::Waiting(..)) {
            lib.retry_now()
        }
        !lib.active() && !lib.saving()
    });
    assert!(matches!(
        lib.records()[0].current.status,
        Status::Paused(PauseReason::Retry(_))
    ));
    assert_eq!(lib.records()[0].current.progress.bytes, 6);
    assert!(!dir.path().join("sample.ZIP").exists());
    server.join().unwrap();
    close_normally(lib);
}

#[test]
fn pause_and_cancel_interrupt_server_wait_without_an_early_retry() {
    for paused in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (url, server) = server(|listener| {
            let mut socket = accept(&listener);
            request(&socket);
            write!(
                socket,
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120\r\nContent-Length: 0\r\n\r\n"
            )
            .unwrap();
            drop(socket);
            thread::sleep(Duration::from_millis(250));
            assert!(listener.accept().is_err())
        });
        let mut lib = open_library(dir.path());
        start(&mut lib, url, dir.path());
        until(&mut lib, |l| {
            matches!(l.records()[0].current.status, Status::Waiting(_, true))
        });
        assert_eq!(lib.rate(), 0);
        lib.retry_now();
        if paused {
            lib.pause()
        } else {
            lib.cancel()
        }
        settle(&mut lib);
        let expected = if paused {
            Status::Paused(PauseReason::Start)
        } else {
            Status::Cancelled
        };
        assert_eq!(lib.records()[0].current.status, expected);
        assert!(!lib.continue_download(1, false));
        close_normally(lib);
        server.join().unwrap();
        let mut lib = open_library(dir.path());
        assert_eq!(lib.records()[0].current.status, expected);
        assert!(!lib.continue_download(1, false));
        close_normally(lib);
    }
}

#[test]
fn permanent_errors_changed_resources_and_expired_links_are_not_retried() {
    for code in [401, 403, 404, 410, 416] {
        let dir = tempfile::tempdir().unwrap();
        let (url, server) = server(move |listener| {
            let mut socket = accept(&listener);
            request(&socket);
            write!(
                socket,
                "HTTP/1.1 {code} Refused\r\nContent-Length: 0\r\n\r\n"
            )
            .unwrap();
        });
        let mut lib = open_library(dir.path());
        start(&mut lib, url, dir.path());
        settle(&mut lib);
        assert!(matches!(lib.records()[0].current.status, Status::Failed(_)));
        server.join().unwrap();
        close_normally(lib);
    }
    for response in [
        "200 OK\r\nContent-Length: 8\r\n\r\nreplaced",
        "416 Range Not Satisfiable\r\nContent-Range: bytes */7\r\n\r\n",
        "206 Partial Content\r\nETag: \"new\"\r\nContent-Range: bytes 7-7/8\r\nContent-Length: 1\r\n\r\nx",
        "403 Denied\r\nContent-Length: 0\r\n\r\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (url, server) = server(move |listener| {
            send_start(&listener, TAG, false);
            let mut socket = accept(&listener);
            assert_range(&request(&socket), 7, "\"original\"");
            write!(socket, "HTTP/1.1 {response}").unwrap();
        });
        let mut lib = open_library(dir.path());
        start(&mut lib, url, dir.path());
        until(&mut lib, |l| {
            matches!(l.records()[0].current.status, Status::Waiting(..))
        });
        lib.retry_now();
        settle(&mut lib);
        assert!(matches!(lib.records()[0].current.status, Status::Paused(_)));
        assert_eq!(lib.records()[0].current.progress.bytes, 7);
        assert!(!dir.path().join("sample.ZIP").exists());
        server.join().unwrap();
        close_normally(lib);
    }
}

#[test]
fn replacement_must_verify_origin_path_validator_and_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = server(|listener| {
        send_start(&listener, TAG, true);
        for prefix in ["altered", "abcdefg"] {
            let mut s = accept(&listener);
            let mut lines = BufReader::new(&s).lines();
            assert_eq!(
                lines.next().unwrap().unwrap(),
                "GET /sample.ZIP?renew=fixture HTTP/1.1"
            );
            let headers = lines
                .map_while(Result::ok)
                .take_while(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
                .to_lowercase();
            assert!(headers.contains("range: bytes=0-6"));
            assert!(headers.contains("if-range: \"original\""));
            write!(s,"HTTP/1.1 206 Partial Content\r\n{TAG}Content-Range: bytes 0-6/8\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{prefix}").unwrap();
        }
        let mut s = accept(&listener);
        let mut lines = BufReader::new(&s).lines();
        assert_eq!(
            lines.next().unwrap().unwrap(),
            "GET /sample.ZIP?renew=fixture HTTP/1.1"
        );
        let headers = lines
            .map_while(Result::ok)
            .take_while(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        assert_range(&headers, 7, "\"original\"");
        write!(s,"HTTP/1.1 206 Partial Content\r\n{TAG}Content-Range: bytes 7-7/8\r\nContent-Length: 1\r\n\r\nh").unwrap();
    });
    let mut lib = open_library(dir.path());
    let fresh = format!("{url}?renew=fixture");
    start(&mut lib, url.clone(), dir.path());
    until(&mut lib, |l| l.records()[0].current.progress.bytes == 7);
    lib.pause();
    settle(&mut lib);
    assert!(!lib.replace_url(1, "file:///bad"));
    for candidate in [
        "http://127.0.0.1:1/sample.ZIP",
        url.join("other").unwrap().as_str(),
        &fresh,
    ] {
        assert!(lib.replace_url(1, candidate));
        settle(&mut lib);
        let r = &lib.records()[0];
        assert_eq!(r.request.url, url);
        assert!(matches!(
            r.current.status,
            Status::Paused(PauseReason::Retry(_))
        ));
        assert_eq!(r.current.progress.bytes, 7);
    }
    assert!(lib.replace_url(1, &fresh));
    settle(&mut lib);
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    assert_eq!(lib.records()[0].request.url.as_str(), fresh);
    assert_eq!(
        fs::read(dir.path().join("sample.ZIP")).unwrap(),
        b"abcdefgh"
    );
    server.join().unwrap();
    close_normally(lib);
    wait_for_close(dir.path());
    let db = fs::read(dir.path().join("history/ethoria.db")).unwrap();
    assert!(!db.windows(13).any(|v| v == b"renew=fixture"));
}

#[test]
fn timed_checkpoint_and_failed_transaction_preserve_the_last_offset() {
    let dir = scratch();
    let root = dir.path();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let (url, server) = server(move |listener| {
        let mut stream = accept(&listener);
        request(&stream);
        send(&mut stream, 0, BLOCK, TOTAL);
        rx.recv_timeout(Duration::from_secs(17)).unwrap();
        let mut buf = [0; BLOCK];
        for i in 1..=130 {
            data(&mut buf, i);
            if stream.write_all(&buf).is_err() {
                break;
            }
        }
        disconnected(stream);
    });
    let mut lib = open_library(root);
    start(&mut lib, url, root);
    let con = db(root);
    until(&mut lib, |_| {
        con.query_row(
            "SELECT count(*) FROM downloads WHERE state='streaming' AND bytes=65536",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    });
    con.execute_batch("BEGIN IMMEDIATE").unwrap();
    tx.send(()).unwrap();
    until(&mut lib, |l| l.unsaved().is_some());
    assert_eq!(
        con.query_row("SELECT bytes FROM downloads", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        BLOCK as i64
    );
    con.execute_batch("ROLLBACK").unwrap();
    lib.retry_save(1);
    settle(&mut lib);
    assert_eq!(
        lib.records()[0].current.status,
        Status::Paused(PauseReason::Ready)
    );
    assert!(lib.records()[0].current.progress.bytes >= 8 * MIB as u64);
    server.join().unwrap();
    close_normally(lib);
}

#[test]
fn checkpoint_cost_on_loopback() {
    let dir = scratch();
    let mut lib = open_library(dir.path());
    let con = db(dir.path());
    con.execute_batch("CREATE TABLE writes(state TEXT, bytes INTEGER);
        CREATE TRIGGER count_insert AFTER INSERT ON downloads BEGIN INSERT INTO writes VALUES(new.state,new.bytes); END;
        CREATE TRIGGER count_update AFTER UPDATE ON downloads BEGIN INSERT INTO writes VALUES(new.state,new.bytes); END;").unwrap();
    let baseline = std::env::var_os("ETHORIA_TEST_BASELINE_ONLY").is_some();
    let bytes = 64 * MIB;
    let (url, server) = server(move |listener| {
        let mut stream = accept(&listener);
        request(&stream);
        send(&mut stream, 0, bytes, bytes);
    });
    let now = Instant::now();
    start(&mut lib, url, dir.path());
    settle(&mut lib);
    let seconds = now.elapsed().as_secs_f64();
    server.join().unwrap();
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    let counts: (i64, i64) = con
        .query_row(
            "SELECT count(*), count(*) FILTER(WHERE state='streaming' AND bytes>0) FROM writes",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    println!(
        "PROFILE baseline={baseline} elapsed={seconds:.4}s rate={:.2}MiB/s writes={} periodic={}",
        64. / seconds,
        counts.0,
        counts.1
    );
    if baseline {
        assert_eq!(counts.1, 0)
    } else {
        assert!((6..=8).contains(&counts.1))
    }
    verify(dir.path(), bytes);
    close_normally(lib);
}

// Terminate only the test child, before headers or before the periodic threshold.
fn early_loss(body: Option<usize>, substitute: bool) {
    let dir = scratch();
    let root = dir.path();
    let part = root.join("sample.ZIP.part");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut child = spawn_session(root, &listener, 0, 0);
    let mut socket = accept(&listener);
    request(&socket);
    let con = db(root);
    let state = || {
        con.query_row("SELECT state, bytes FROM downloads WHERE id=1", [], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .unwrap()
    };
    assert_eq!(state(), ("interrupted".into(), 0));
    assert!(!part.exists());
    if let Some(n) = body {
        send(&mut socket, 0, n, TOTAL);
        eventually(|| {
            assert!(child.0.try_wait().unwrap().is_none());
            state() == ("streaming".into(), 0)
                && part.metadata().is_ok_and(|m| n == 0 || m.len() > 0)
        });
    }
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    drop(socket);
    drop(con);
    if substitute {
        fs::rename(&part, root.join("original")).unwrap();
        fs::write(&part, b"unrelated").unwrap();
    }
    let before = fs::read(&part).ok();
    let mut lib = open_library(root);
    let current = &lib.records()[0].current;
    assert_eq!(current.progress.bytes, 0);
    assert_eq!(fs::read(&part).ok(), before);
    if body.is_some() {
        assert!(matches!(
            current.status,
            Status::Paused(PauseReason::Restart(_))
        ));
        assert_eq!(
            current.receipt.as_ref().unwrap().verified(root, None),
            !substitute
        );
        assert!(!lib.continue_download(1, false));
        lib.discard(1, false);
        settle(&mut lib);
        if substitute {
            assert_eq!(fs::read(&part).unwrap(), b"unrelated")
        } else {
            assert!(!part.exists())
        }
    } else {
        assert_eq!(current.status, Status::Interrupted);
        assert!(current.receipt.is_none());
        assert!(before.is_none());
    }
    assert!(!lib.active());
    assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    close_normally(lib);
}
#[test]
fn crash_before_headers_has_only_the_request() {
    early_loss(None, false)
}
#[test]
fn crash_after_empty_file_has_an_owned_checkpoint() {
    early_loss(Some(0), false)
}
#[test]
fn crash_before_periodic_checkpoint_does_not_trust_tail() {
    early_loss(Some(MIB), false)
}
#[test]
fn replacement_after_empty_checkpoint_is_never_removed() {
    early_loss(Some(0), true)
}
#[test]
fn creation_transaction_failures_block_request_or_body() {
    for phase in ["interrupted", "streaming"] {
        let dir = scratch();
        let root = dir.path();
        let mut lib = open_library(root);
        let con = db(root);
        con.execute_batch(&format!(
            "CREATE TRIGGER reject_creation BEFORE INSERT ON downloads
            WHEN new.state='{phase}' BEGIN SELECT RAISE(ABORT,'test'); END;"
        ))
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = Url::parse(&format!(
            "http://{}/sample.ZIP",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        start(&mut lib, url, root);
        if phase == "streaming" {
            let mut socket = accept(&listener);
            request(&socket);
            send(&mut socket, 0, BLOCK, BLOCK);
        }
        settle(&mut lib);
        assert!(matches!(lib.records()[0].current.status, Status::Failed(_)));
        assert_eq!(lib.records()[0].current.progress.bytes, 0);
        assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
        assert!(!root.join("sample.ZIP.part").exists());
        assert!(!root.join("sample.ZIP").exists());
        close_normally(lib);
    }
}
