use super::*;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tempfile::tempdir;

fn serve(handler: impl FnOnce(TcpStream) + Send + 'static) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!(
        "http://{}/example.zip?token=secret",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(&socket).lines();
        assert!(lines.next().unwrap().unwrap().starts_with("GET "));
        for line in lines {
            if line.unwrap().is_empty() {
                break;
            }
        }
        handler(socket);
    });
    url
}
fn reply(raw: &'static [u8]) -> Url {
    serve(move |mut s| {
        let _ = s.write_all(raw);
    })
}
fn begin(url: Url, folder: &Path) -> Library {
    let mut library = Library::default();
    assert!(library.start(Request {
        url,
        folder: folder.to_owned(),
        edited: None
    }));
    library
}
fn wait(library: &mut Library, condition: impl Fn(&Snapshot) -> bool) {
    let start = Instant::now();
    loop {
        library.poll();
        if condition(&library.records[0].current) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "stuck in {:?}",
            library.records[0].current.status
        );
        thread::sleep(Duration::from_millis(5));
    }
}
fn finish(lib: &mut Library) -> Status {
    wait(lib, |s| !s.status.active());
    assert!(!lib.active());
    lib.records[0].current.status
}

#[test]
fn small_download_conflicts_preservation_filter_and_remove() {
    let dir = tempdir().unwrap();
    for name in ["example.zip", "example (1).zip", "example.zip.part"] {
        fs::write(dir.path().join(name), b"original").unwrap();
    }
    let mut lib = begin(
        reply(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"),
        dir.path(),
    );
    assert_eq!(finish(&mut lib), Status::Completed);
    let record = &lib.records[0];
    assert_eq!(record.current.name, "example (2).zip");
    assert!(record.matches(Category::Zip, "ample"));
    assert!(record.matches(Category::Completed, ".zip"));
    assert!(!record.matches(Category::Archives, "example"));
    assert!(!record.matches(Category::Zip, "missing"));
    lib.remove(record.id);
    assert!(lib.records.is_empty());
    assert_eq!(
        fs::read(dir.path().join("example (2).zip")).unwrap(),
        b"hello"
    );
    for name in ["example.zip", "example (1).zip", "example.zip.part"] {
        assert_eq!(fs::read(dir.path().join(name)).unwrap(), b"original");
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
}

#[test]
fn streamed_large_file_is_byte_identical() {
    let dir = tempdir().unwrap();
    let url = serve(|mut s| {
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4194304\r\n\r\n")
            .unwrap();
        for i in 0..=255u8 {
            s.write_all(&[i; 16384]).unwrap();
        }
    });
    let mut lib = begin(url, dir.path());
    assert_eq!(finish(&mut lib), Status::Completed);
    let data = fs::read(dir.path().join("example.zip")).unwrap();
    assert_eq!(data.len(), 4194304);
    for (i, chunk) in data.chunks(16384).enumerate() {
        assert!(chunk.iter().all(|&x| x == i as u8));
    }
}

#[test]
fn empty_close_delimited_and_chunked() {
    for (raw, total, expected) in [
        (
            &b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"[..],
            Some(0),
            &b""[..],
        ),
        (
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabcd",
            None,
            b"abcd",
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n2\r\ncd\r\n0\r\n\r\n",
            None,
            b"abcd",
        ),
    ] {
        let dir = tempdir().unwrap();
        let mut lib = begin(reply(raw), dir.path());
        assert_eq!(finish(&mut lib), Status::Completed);
        assert_eq!(lib.records[0].current.progress.total, total);
        assert_eq!(fs::read(dir.path().join("example.zip")).unwrap(), expected);
    }
}

#[test]
fn redirects_and_untrusted_names() {
    let dir = tempdir().unwrap();
    let target=reply(b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename*=UTF-8''..%2Fevil\r\nContent-Length: 1\r\n\r\nx");
    let url = serve(move |mut s| {
        write!(
            s,
            "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\n\r\n"
        )
        .unwrap()
    });
    let mut lib = begin(url, dir.path());
    assert_eq!(finish(&mut lib), Status::Completed);
    assert_eq!(fs::read(dir.path().join("example.zip")).unwrap(), b"x");
    let other=reply(b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename*=UTF-8''caf%C3%A9.zip\r\nContent-Length: 1\r\n\r\ny");
    assert!(lib.start(Request {
        url: other,
        folder: dir.path().into(),
        edited: None
    }));
    assert_eq!(finish(&mut lib), Status::Completed);
    assert_eq!(fs::read(dir.path().join("café.zip")).unwrap(), b"y");
    assert_ne!(lib.records[0].id, lib.records[1].id);
}

#[test]
fn status_errors_are_private_and_leave_nothing() {
    for code in [403, 404, 429, 503, 206] {
        let dir = tempdir().unwrap();
        let url = serve(move |mut s| {
            write!(s, "HTTP/1.1 {code} Error\r\nContent-Length: 0\r\n\r\n").unwrap()
        });
        let mut lib = begin(url, dir.path());
        let Status::Failed(message) = finish(&mut lib) else {
            panic!("expected failure")
        };
        assert!(!message.contains("secret"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[test]
fn interrupted_connections_never_publish() {
    for raw in [
        &b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nfirst"[..],
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\nx",
        b"HTTP/1.1 200",
    ] {
        let dir = tempdir().unwrap();
        let mut lib = begin(reply(raw), dir.path());
        assert!(matches!(finish(&mut lib), Status::Failed(_)));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[test]
fn cancellation_before_headers_and_during_stalled_body() {
    for body in [false, true] {
        let dir = tempdir().unwrap();
        let (ready, started) = mpsc::channel();
        let (release, stop) = mpsc::channel();
        let url = serve(move |mut s| {
            if body {
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\nslow")
                    .unwrap();
            }
            ready.send(()).unwrap();
            let _ = stop.recv_timeout(Duration::from_secs(10));
        });
        let mut lib = begin(url, dir.path());
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let first = &lib.records[0];
        let id = first.id;
        let duplicate = first.request.clone();
        assert!(!lib.start(duplicate));
        if body {
            wait(&mut lib, |s| s.progress.bytes == 4 && s.progress.rate > 0);
            assert!(dir.path().join("example.zip.part").exists());
        }
        lib.cancel();
        lib.remove(id);
        lib.retry(id);
        assert_eq!(lib.records[0].current.status, Status::Cancelling);
        assert_eq!(finish(&mut lib), Status::Cancelled);
        release.send(()).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[test]
fn clean_retry_reuses_original_request() {
    let dir = tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/a", listener.local_addr().unwrap())).unwrap();
    thread::spawn(move || {
        for body in ["x", "done"] {
            let (mut s, _) = listener.accept().unwrap();
            for line in BufReader::new(&s).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    let mut lib = begin(url, dir.path());
    assert!(matches!(finish(&mut lib), Status::Failed(_)));
    lib.retry(1);
    assert_eq!(lib.records[0].current.progress.bytes, 0);
    assert_eq!(finish(&mut lib), Status::Completed);
    assert_eq!(lib.records.len(), 1);
    assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"done");
}

#[test]
fn final_destination_race_does_not_overwrite_the_winner() {
    let dir = tempdir().unwrap();
    let mut partial = storage::Partial::create(dir.path(), "race.zip").unwrap();
    partial.write(b"new").unwrap();
    partial.finish_writes(3).unwrap();
    fs::write(dir.path().join("race.zip"), b"other writer").unwrap();
    assert_eq!(partial.publish("race.zip").unwrap(), "race (1).zip");
    drop(partial);
    assert_eq!(
        fs::read(dir.path().join("race.zip")).unwrap(),
        b"other writer"
    );
    assert_eq!(fs::read(dir.path().join("race (1).zip")).unwrap(), b"new");
}

#[test]
fn missing_folder_or_finalization_error_cannot_publish() {
    let dir = tempdir().unwrap();
    assert!(storage::Partial::create(&dir.path().join("missing"), "safe.zip").is_err());
    let mut partial = storage::Partial::create(dir.path(), "safe.zip").unwrap();
    partial.write(b"abc").unwrap();
    assert!(partial.finish_writes(4).is_err());
    assert!(partial.publish("../evil").is_err());
    drop(partial);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn wrong_encoding_is_never_saved_as_plain_file() {
    let dir = tempdir().unwrap();
    let mut lib = begin(
        reply(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 3\r\n\r\nabc"),
        dir.path(),
    );
    assert!(matches!(finish(&mut lib), Status::Failed(_)));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn cancelled_connection_is_released_and_retry_starts_fresh() {
    let dir = tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!(
        "http://{}/OLD.ZIP",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let (closed, confirmed) = mpsc::channel();
    let server = thread::spawn(move || {
        for attempt in 0..2 {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
            for line in BufReader::new(&s).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            if attempt == 0 {
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nfirst")
                    .unwrap();
                let mut byte = [0; 1];
                let result = std::io::Read::read(&mut s, &mut byte);
                assert!(
                    matches!(result, Ok(0))
                        || result.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionReset)
                );
                closed.send(()).unwrap();
            } else {
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Disposition: attachment; filename=server.zip\r\n\r\ndone").unwrap();
            }
        }
    });
    let mut lib = Library::default();
    lib.start(Request {
        url,
        folder: dir.path().to_owned(),
        edited: Some("custom.ZIP".into()),
    });
    wait(&mut lib, |s| s.progress.bytes == 5);
    lib.cancel();
    assert_eq!(finish(&mut lib), Status::Cancelled);
    confirmed.recv_timeout(Duration::from_secs(5)).unwrap();
    lib.retry(1);
    assert_eq!(finish(&mut lib), Status::Completed);
    assert_eq!(fs::read(dir.path().join("custom.ZIP")).unwrap(), b"done");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    server.join().unwrap();
}

#[test]
fn cancellation_with_one_byte_remaining_keeps_existing_file() {
    let dir = tempdir().unwrap();
    let existing = dir.path().join("example.zip");
    fs::write(&existing, b"keep").unwrap();
    let (release, wait_for_cancel) = mpsc::channel();
    let url = serve(move |mut s| {
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 65537\r\n\r\n")
            .unwrap();
        s.write_all(&[17; 65536]).unwrap();
        let _ = wait_for_cancel.recv_timeout(Duration::from_secs(10));
        let _ = s.write_all(&[42]);
    });
    let mut library = begin(url, dir.path());
    wait(&mut library, |s| s.progress.bytes == 65536);
    library.cancel();
    release.send(()).unwrap();
    assert_eq!(finish(&mut library), Status::Cancelled);
    assert_eq!(fs::read(existing).unwrap(), b"keep");
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
}

#[test]
fn cancel_during_tls_negotiation_releases_connection() {
    use std::io::Read;
    let dir = tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("https://{}/test", listener.local_addr().unwrap())).unwrap();
    let (ready, hello) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut first = [0; 1];
        stream.read_exact(&mut first).unwrap();
        ready.send(()).unwrap();
        // Keep the TLS handshake pending without accepting any certificate.
        let end = std::io::copy(&mut stream, &mut std::io::sink());
        assert!(
            end.is_ok() || end.is_err_and(|err| err.kind() == std::io::ErrorKind::ConnectionReset)
        );
    });
    let mut library = begin(url, dir.path());
    hello.recv_timeout(Duration::from_secs(5)).unwrap();
    library.cancel();
    assert_eq!(finish(&mut library), Status::Cancelled);
    server.join().unwrap();
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn conflicting_lengths_fail_without_publishing() {
    let dir = tempdir().unwrap();
    let mut library = begin(
        reply(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 6\r\n\r\nabcdef"),
        dir.path(),
    );
    assert!(matches!(finish(&mut library), Status::Failed(_)));
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}
