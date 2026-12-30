//! Deterministic, loopback-only test fixture. Never uses a user's downloads.
use super::super::tests::sandbox;
use super::*;
use crate::download::{
    allocation::Priority,
    bandwidth::{Bandwidth, Limit},
};
use std::{
    net::Ipv4Addr,
    sync::{
        Mutex as Lock,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::sleep,
};

const MIB: u64 = 1024 * 1024;
const SIZE: u64 = 32 * MIB;
const AFTER_TWO_RECEIPTS: [&str; 9] = [
    "late200", "wrong", "missing", "changed", "length", "412", "416", "encoded", "extra",
];

#[derive(Default)]
struct Counts {
    accepted: AtomicUsize,
    ranges: Lock<Vec<(u64, u64)>>,
    active: AtomicUsize,
    peak: AtomicUsize,
    data: AtomicUsize,
    probes: AtomicUsize,
    full: AtomicUsize,
    completed: Lock<Vec<u64>>,
    started: Lock<Vec<u64>>,
    parked: Notify,
    release: Notify,
    advance: Notify,
    reassigned: Notify,
    fourth: Notify,
    shared: Lock<Option<Instant>>,
}

struct Live(Arc<Counts>);
impl Drop for Live {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Server {
    url: Url,
    counts: Arc<Counts>,
    handle: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl Server {
    async fn start(size: u64, case: &str) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = Url::parse(&format!(
            "http://{}/fixture",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let counts = Arc::<Counts>::default();
        let state = counts.clone();
        let case = case.to_owned();
        let handle = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            loop {
                tokio::select! {
                    result=tasks.join_next(), if !tasks.is_empty()=>{result.unwrap().unwrap();}
                    socket=listener.accept(), if tasks.len()<16=>{
                        let (socket,_)=socket.unwrap();
                        state.accepted.fetch_add(1, Ordering::SeqCst);
                        let shared=state.clone();
                        let case=case.clone();
                        tasks.spawn(async move {
                            // Fault and cancellation scenarios intentionally close sockets.
                            while respond(&socket,size,&case,shared.clone()).await.is_ok() {
                                if !case.starts_with("keep") || !matches!(socket.peek(&mut [0]).await, Ok(1)) {
                                    break;
                                }
                            }
                        });
                    }
                }
            }
        });
        Self {
            url,
            counts,
            handle,
        }
    }
}

async fn send(socket: &TcpStream, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        socket.writable().await?;
        match socket.try_write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn respond(socket: &TcpStream, size: u64, case: &str, state: Arc<Counts>) -> io::Result<()> {
    let mut request = [0; 8192];
    let mut len = 0;
    while !request[..len].ends_with(b"\r\n\r\n") {
        socket.readable().await?;
        match socket.try_read(&mut request[len..]) {
            Ok(0) => return Ok(()),
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    let text = std::str::from_utf8(&request[..len])
        .unwrap()
        .to_ascii_lowercase();
    let fail = |code| {
        format!(
            "HTTP/1.1 {code} error\r\nConnection: close\r\nContent-Length: 0\r\nRetry-After: 3\r\n\r\n"
        )
    };
    if case == "redirect" && text.starts_with("get /fixture ") {
        return send(socket,b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    }
    let range = text.lines().find_map(|s| s.strip_prefix("range: bytes="));
    let probe = range == Some("0-0");
    let mut live = None;
    let mut ordinal = 0;
    if !text.contains("accept-encoding: identity\r\n") {
        return send(socket, fail(400).as_bytes()).await;
    }
    if probe {
        state.probes.fetch_add(1, Ordering::SeqCst);
    } else if range.is_none() {
        state.full.fetch_add(1, Ordering::SeqCst);
    } else {
        if !text.contains("if-match: \"v1\"\r\n") {
            return send(socket, fail(412).as_bytes()).await;
        }
        ordinal = state.data.fetch_add(1, Ordering::SeqCst) + 1;
    }
    let ranged = range.is_some() && !(probe && case == "ignore");
    let (start, end) = if let Some(s) = range.filter(|_| ranged) {
        let (lo, hi) = s.split_once('-').unwrap();
        (lo.parse::<u64>().unwrap(), hi.parse::<u64>().unwrap() + 1)
    } else {
        (0, size)
    };
    if ordinal > 0 {
        state.ranges.lock().unwrap().push((start, end));
        if matches!(case, "keep-adapt" | "keep-adapt-cut") {
            sleep(Duration::from_millis(120)).await;
        }
        if case == "reject-group" && end - start > 4 * MIB {
            return send(
                socket,
                b"HTTP/1.1 413 Too Large\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
        }
    }
    // The representation-change cases must fail *after* two receipts
    // are durable. With two slots, request four proves two prior commits.
    // Hold request three's fault until then, regardless of completion order.
    if ordinal == 4 {
        state.fourth.notify_one();
    }
    if ordinal == 3 && AFTER_TWO_RECEIPTS.contains(&case) {
        tokio::time::timeout(Duration::from_secs(10), state.fourth.notified())
            .await
            .unwrap();
    }
    let damaged = ordinal >= 3 || (ordinal > 0 && case.starts_with("invalid-"));
    if (probe && matches!(case, "429" | "503" | "403"))
        || (damaged && matches!(case, "412" | "416"))
    {
        return send(socket, fail(case.parse::<u16>().unwrap()).as_bytes()).await;
    }
    if damaged && case == "late200" {
        return send(socket, fail(200).as_bytes()).await;
    }
    let tag = match case {
        "weak" if probe => "ETag: W/\"v1\"\r\n",
        "missing" if damaged => "",
        "replace-peer" if start == 8 * MIB => "ETag: \"v2\"\r\n",
        "keep-changed" if ordinal > 1 => "ETag: \"v2\"\r\n",
        "changed" if damaged => "ETag: \"v2\"\r\n",
        _ => "ETag: \"v1\"\r\n",
    };
    let mut headers = if ranged {
        let lo = start
            + u64::from(
                (damaged && matches!(case, "wrong" | "invalid-range"))
                    || (probe && case == "bad-probe"),
            );
        let total = size + u64::from(damaged && case == "length");
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {lo}-{}/{total}\r\n",
            end - 1
        )
    } else {
        "HTTP/1.1 200 OK\r\n".to_owned()
    };
    if damaged && case == "encoded" {
        headers.push_str("Content-Encoding: gzip\r\n");
    }
    let oversize = damaged && matches!(case, "extra" | "invalid-extra");
    if !oversize {
        headers.push_str(&format!(
            "Content-Length: {}\r\n",
            end - start + u64::from(damaged && case == "invalid-length")
        ));
    }
    let connection = if case.starts_with("keep") {
        "keep-alive"
    } else {
        "close"
    };
    headers.push_str(&format!("{tag}Connection: {connection}\r\n\r\n"));
    send(socket, headers.as_bytes()).await?;
    if !probe {
        let n = state.active.fetch_add(1, Ordering::SeqCst) + 1;
        state.peak.fetch_max(n, Ordering::SeqCst);
        live = Some(Live(state.clone()));
        if matches!(case, "scale-cut" | "scale-cancel" | "scale-recover") {
            if ordinal == 1 {
                // Pace the initial prefix, then wait for a real second lease.
                sleep(Duration::from_millis(120)).await;
                let mut buf = vec![0; 2 * BLOCK];
                source(start, &mut buf);
                send(socket, &buf).await?;
                state.advance.notified().await;
                if case != "scale-cancel" {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            } else if ordinal == 2 {
                state.advance.notify_one();
                state.parked.notify_one();
            }
            if ordinal <= 2 {
                socket.peek(&mut [0]).await?;
                return Ok(());
            }
        }
    }
    if case == "scale-recover" {
        // A serial replay would stall at the barrier. The first complete
        // replay sample must precede both members of the new pair.
        match ordinal {
            3 => sleep(Duration::from_millis(100)).await,
            4 => state.reassigned.notified().await,
            5 => state.reassigned.notify_one(),
            _ => {}
        }
    }
    let mut truncate = false;
    if ordinal > 0
        && matches!(
            case,
            "group-window"
                | "hold-first"
                | "hold-second"
                | "hold-window"
                | "replace-peer"
                | "retry-peer"
                | "cancel-peer"
        )
    {
        let first_visit = {
            let mut starts = state.started.lock().unwrap();
            let first = !starts.contains(&start);
            starts.push(start);
            first
        };
        if first_visit {
            let held = if case == "hold-second" { 4 * MIB } else { 0 };
            if start == held {
                state.parked.notify_one();
                // Readiness alone can be stale from reading the headers.
                // Wait for the release signal or an actual socket close.
                let mut byte = [0];
                tokio::select! {
                    _ = state.release.notified() => {}
                    _ = socket.peek(&mut byte) => return Ok(()),
                }
            } else if case == "group-window" && start == 128 * MIB {
                state.advance.notify_one();
            } else if start < 8 * MIB {
                state.parked.notified().await;
            } else if start == 8 * MIB {
                state.reassigned.notify_one();
                if matches!(case, "hold-first" | "hold-second") {
                    state.advance.notified().await;
                }
                if case == "cancel-peer" {
                    socket.peek(&mut [0]).await?;
                    return Ok(());
                }
                truncate = case == "retry-peer";
            }
        }
    }
    if case == "stall" && ordinal == 1 {
        sleep(Duration::from_millis(350)).await;
    }
    if case == "slow" && start == 0 && !probe {
        sleep(Duration::from_millis(120)).await;
    }
    let mut pos = start;
    let mut buffer = vec![0; 64 * 1024];
    let mut due = None;
    while pos < end {
        let n = (end - pos).min(buffer.len() as u64) as usize;
        source(pos, &mut buffer[..n]);
        if !probe && matches!(case, "per" | "shared" | "cancel") {
            let rate = if case == "shared" {
                10_000_000.0
            } else {
                5_000_000.0
            };
            let duration = Duration::from_secs_f64(n as f64 / rate);
            let deadline = if case == "shared" {
                let mut clock = state.shared.lock().unwrap();
                let next = *clock.get_or_insert_with(Instant::now) + duration;
                *clock = Some(next);
                next
            } else {
                let next = *due.get_or_insert_with(Instant::now) + duration;
                due = Some(next);
                next
            };
            tokio::time::sleep_until(deadline.into()).await;
        }
        send(socket, &buffer[..n]).await?;
        pos += n as u64;
        if case == "group-cancel" && pos == start + 4 * MIB + BLOCK as u64 {
            socket.peek(&mut [0]).await?;
            return Ok(());
        }
        if case == "group-window" && !probe && start == 0 && pos == 4 * MIB {
            // Extent 32 must be requested before we send the rest of group zero.
            state.advance.notified().await;
        }
        if case == "keep-adapt-cut" && end - start > 4 * MIB && pos == start + 4 * MIB + 512 * 1024
        {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if ordinal == 1 && matches!(case, "keep-cut" | "keep-boundary" | "keep-changed") {
            let extra = if case == "keep-cut" { 512 * 1024 } else { 0 };
            if pos == start + 4 * MIB + extra {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        if pos >= start + 512 * 1024
            && (truncate || (ordinal == 1 && matches!(case, "reset" | "short")))
        {
            if case == "reset" {
                socket.set_zero_linger()?;
            }
            return Ok(());
        }
    }
    if oversize {
        send(socket, b"x").await?;
    }
    if live.is_some() {
        state.completed.lock().unwrap().push(start);
    }
    Ok(())
}

fn oracle(size: u64, file: Option<&Path>) -> [u8; 32] {
    let mut f = file.map(|p| File::open(p).unwrap());
    let mut sha = Context::new(&SHA256);
    let mut expected = vec![0; 65521];
    let mut actual = vec![0; 65521];
    let mut pos = 0;
    while pos < size {
        let n = (size - pos).min(expected.len() as u64) as usize;
        source(pos, &mut expected[..n]);
        if let Some(f) = &mut f {
            f.read_exact(&mut actual[..n]).unwrap();
            assert!(actual[..n] == expected[..n], "source mismatch near {pos}");
        }
        sha.update(&expected[..n]);
        pos += n as u64;
    }
    if let Some(f) = &mut f {
        assert_eq!(f.read(&mut actual[..1]).unwrap(), 0);
    }
    super::super::digest(sha)
}

fn fixture(url: Url) -> Session {
    Session::new(
        url,
        1,
        Bandwidth::default().flow(1, Priority::Normal),
        Admission::default(),
        client::build_with_pool(2).unwrap(),
    )
}

async fn success(s: Session, size: u64, readers: usize) -> (Stats, Duration) {
    let dir = sandbox();
    let expected = oracle(size, None);
    let mut stats = Stats::default();
    let start = Instant::now();
    let result = s.run(dir.path(), readers, expected, &mut stats).await;
    let elapsed = start.elapsed();
    assert!(result.is_ok(), "{result:?} {stats:?}");
    assert_eq!(stats.durable, size);
    assert_eq!(stats.pending, 0);
    let path = dir.path().join(if stats.readers == 0 {
        NAME
    } else {
        "fixture.bin.part"
    });
    assert_eq!(oracle(size, Some(&path)), expected);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    dir.close().unwrap();
    (stats, elapsed)
}

#[test]
fn synthetic_sizes_and_actual_overlap() {
    engine::transfer_runtime().unwrap().block_on(async {
        for (size, case) in [
            (10 * MIB, "free"),
            (SIZE, "slow"),
            (64 * MIB, "redirect"),
            (128 * MIB + 1, "free"),
            (256 * MIB, "free"),
            (512 * MIB, "free"),
        ] {
            let server = Server::start(size, case).await;
            let mut s = fixture(server.url.clone());
            s.width = Some(1); // Exercise the single-extent strategy at every size.
            let (stats, elapsed) = success(s, size, 2).await;
            let c = &server.counts;
            let peak = c.peak.load(Ordering::SeqCst);
            assert_eq!(c.probes.load(Ordering::SeqCst), 1);
            assert_eq!(stats.payload, size + 1);
            if size == 10 * MIB {
                assert_eq!(stats.readers, 0);
                assert_eq!(c.full.load(Ordering::SeqCst), 1);
            } else {
                assert_eq!(stats.readers, 2);
                assert_eq!(
                    c.data.load(Ordering::SeqCst),
                    size.div_ceil(4 * MIB) as usize
                );
                assert!(peak <= 2);
            }
            if case == "slow" {
                assert_eq!(peak, 2);
                assert_eq!(c.completed.lock().unwrap()[0], 4 * MIB);
            }
            eprintln!("MATRIX {size} {peak} {elapsed:?} {stats:?}");
        }
    });
}

#[test]
fn only_fresh_ineligibility_falls_back() {
    engine::transfer_runtime().unwrap().block_on(async {
        for case in ["ignore", "weak", "bad-probe"] {
            let server = Server::start(SIZE, case).await;
            let (stats, _) = success(fixture(server.url.clone()), SIZE, 2).await;
            assert_eq!(stats.readers, 0);
            assert_eq!(server.counts.data.load(Ordering::SeqCst), 0);
            assert_eq!(server.counts.full.load(Ordering::SeqCst), 1);
        }
    });
}

#[test]
fn never_mix_representations_after_progress() {
    engine::transfer_runtime().unwrap().block_on(async {
        let expected = oracle(SIZE, None);
        for case in AFTER_TWO_RECEIPTS {
            let server = Server::start(SIZE, case).await;
            let dir = sandbox();
            let mut stats = Stats::default();
            let result = fixture(server.url.clone())
                .run(dir.path(), 2, expected, &mut stats)
                .await;
            assert!(
                matches!(
                    result,
                    Err(Error::Protocol(
                        Failure::ResourceChanged | Failure::RecoveryRequired
                    ))
                ),
                "{case}: {result:?}"
            );
            assert_eq!(stats.pending, 0);
            assert!(stats.durable >= 8 * MIB);
            assert_eq!(server.counts.full.load(Ordering::SeqCst), 0);
            let partial = dir.path().join("fixture.bin.part");
            let mut prefix = vec![0; 4096];
            File::open(partial)
                .unwrap()
                .read_exact(&mut prefix)
                .unwrap();
            let mut bytes = vec![0; 4096];
            source(0, &mut bytes);
            assert_eq!(prefix, bytes);
            assert!(!dir.path().join(NAME).exists());
        }
    });
}

#[test]
fn stalled_reset_and_truncated_readers_recover() {
    engine::transfer_runtime().unwrap().block_on(async {
        for case in ["stall", "short", "reset"] {
            let server = Server::start(SIZE, case).await;
            let mut session = fixture(server.url.clone());
            if case == "stall" {
                session.timeout = Duration::from_millis(150);
            }
            let (stats, _) = success(session, SIZE, 2).await;
            assert_eq!(stats.retries, 1, "{case}");
            if case != "stall" {
                assert!(stats.payload > SIZE + 1);
            }
        }
    });
}

#[test]
fn shared_admission_and_cooldown_barriers() {
    engine::transfer_runtime().unwrap().block_on(async {
        let admission = Admission::default();
        let mut active = Vec::new();
        for i in 0..16 {
            let url = Url::parse(&format!("http://127.0.0.{}/", 1 + i / 3)).unwrap();
            let mut gate = Backoff::new(admission.hosts.clone(), watch::channel(String::new()).0);
            let slot = admission.enter(&url, &mut gate).await;
            active.push((slot, gate));
        }
        let mut extra = Backoff::new(admission.hosts.clone(), watch::channel(String::new()).0);
        let first = Url::parse("http://127.0.0.1/").unwrap();
        let other = Url::parse("http://127.0.0.7/").unwrap();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(25),
                admission.enter(&other, &mut extra)
            )
            .await
            .is_err()
        );
        active.pop();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(25),
                admission.enter(&first, &mut extra)
            )
            .await
            .is_err()
        );
        drop(active);
        assert_eq!(admission.global.available_permits(), 16);
        for case in ["429", "503", "403"] {
            let server = Server::start(SIZE, case).await;
            let s = fixture(server.url.clone());
            let start = now_ms();
            let err = s.probe().await.err().unwrap();
            if case == "403" {
                assert_eq!(err, Error::Protocol(Failure::Permanent));
            } else {
                let until = s.admission.hosts.deadline(host(&s.url));
                assert!(until >= start + 3000);
                assert_eq!(err, Error::Retry(until));
                assert!(
                    tokio::time::timeout(Duration::from_millis(40), s.probe())
                        .await
                        .is_err()
                );
                assert_eq!(server.counts.probes.load(Ordering::SeqCst), 1);
            }
            assert_eq!(s.admission.global.available_permits(), 16);
        }
    });
}

#[test]
fn cancellation_drops_both_readers_and_recycles_admission() {
    engine::transfer_runtime().unwrap().block_on(async {
        let admission = Admission::default();
        let mut bandwidth = Bandwidth::default();
        for id in 1..=3 {
            let server = Server::start(SIZE, "cancel").await;
            let s = Session::new(
                server.url.clone(),
                id,
                bandwidth.flow(id, Priority::Normal),
                admission.clone(),
                client::build().unwrap(),
            );
            let signal = s.cancel.clone();
            let dir = sandbox();
            let mut stats = Stats::default();
            let cancelled = async {
                tokio::time::timeout(Duration::from_secs(4), async {
                    while server.counts.active.load(Ordering::SeqCst) < 2 {
                        sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                sleep(Duration::from_millis(180)).await;
                signal.notify_one();
            };
            let (r, _) = tokio::join!(s.run(dir.path(), 2, [0; 32], &mut stats), cancelled);
            assert_eq!(r, Err(Error::Cancelled));
            assert_eq!(stats.pending, 0);
            assert!(stats.payload > BLOCK as u64);
            assert!(!dir.path().join(NAME).exists());
            assert!(File::open(dir.path().join("fixture.bin.part")).is_ok());
            assert_eq!(admission.global.available_permits(), 16);
            bandwidth.retire(&[id]);
            dir.close().unwrap();
        }
    });
}

#[test]
fn live_caps_and_normal_competition_share_one_file_turn() {
    engine::transfer_runtime().unwrap().block_on(async {
        let mut bw = Bandwidth::default();
        let admission = Admission::default();
        let client = client::build().unwrap();
        for (global, file) in [(16_000_000, 0), (0, 16_000_000)] {
            let server = Server::start(SIZE, "free").await;
            bw.set(0, Limit::stored(global));
            bw.set(1, Limit::stored(file));
            let s = Session::new(
                server.url.clone(),
                1,
                bw.flow(1, Priority::Normal),
                admission.clone(),
                client.clone(),
            );
            let (_, duration) = success(s, SIZE, 2).await;
            let mbps = SIZE as f64 / duration.as_secs_f64() / 1e6;
            eprintln!("CAP global={global} file={file} MBps={mbps:.3}");
            // Guard against multiplying the limit by two. Do not impose a
            // minimum disk or CPU speed on a loaded CI machine.
            assert!(mbps <= 16.8);
        }
        competing_files(bw, admission, client, None).await;
    });
}

async fn competing_files(
    mut bw: Bandwidth,
    admission: Admission,
    client: Client,
    width: Option<usize>,
) {
    let server = Server::start(SIZE, "free").await;
    bw.set(0, Limit::stored(12_000_000));
    bw.set(1, Limit::stored(1_000_000));
    let mut warp = Session::new(
        server.url.clone(),
        1,
        bw.flow(1, Priority::High),
        admission.clone(),
        client.clone(),
    );
    warp.width = width;
    let normal = Session::new(
        server.url.clone(),
        2,
        bw.flow(2, Priority::Low),
        admission.clone(),
        client,
    );
    let change = async {
        sleep(Duration::from_millis(300)).await;
        bw.set(1, Limit::Unlimited);
        bw.set(0, Limit::stored(20_000_000));
    };
    // Keep both the oracle and the final byte comparisons outside the
    // competition. Neither file should block the other during test setup.
    let expected = oracle(SIZE, None);
    let timed = |s: Session, readers| async move {
        let dir = sandbox();
        let mut stats = Stats::default();
        let start = Instant::now();
        s.run(dir.path(), readers, expected, &mut stats)
            .await
            .unwrap();
        assert_eq!(stats.readers, readers);
        assert_eq!(stats.pending, 0);
        (dir, start.elapsed())
    };
    let ((wd, a), (nd, b), _) = tokio::join!(timed(warp, 2), timed(normal, 0), change);
    assert_eq!(
        oracle(SIZE, Some(&wd.path().join("fixture.bin.part"))),
        expected
    );
    assert_eq!(oracle(SIZE, Some(&nd.path().join(NAME))), expected);
    wd.close().unwrap();
    nd.close().unwrap();
    let peak = server.counts.peak.load(Ordering::SeqCst);
    eprintln!("MIXED high={a:?} low={b:?} peak={peak}");
    assert_eq!(peak, 3);
    assert!(a < b);
    assert_eq!(admission.global.available_permits(), 16);
    bw.retire(&[1, 2]);
}

#[path = "continuous_tests.rs"]
mod continuous_tests;

#[path = "group_tests.rs"]
mod group_tests;

#[path = "reader_tests.rs"]
mod reader_tests;

#[path = "measure.rs"]
mod measure;
