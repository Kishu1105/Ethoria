use super::*;
use crate::download::Record;
use std::collections::BTreeMap;

fn fresh(root: &Path) -> Library {
    let (j, id) = Journal::start(root.join("history")).unwrap();
    let mut lib = Library::restore(j, id);
    saved(&mut lib);
    lib
}
fn row(lib: &Library, id: u64) -> &Record {
    lib.records().iter().find(|r| r.id == id).unwrap()
}
fn take(server: &TcpListener, mut step: impl FnMut()) -> (usize, usize, TcpStream) {
    let mut got = None;
    until(|| {
        step();
        got = server.accept().ok();
        got.is_some()
    });
    let socket = got.unwrap().0;
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let mut lines = BufReader::new(&socket).lines();
    let first = lines.next().unwrap().unwrap();
    let id = first
        .strip_prefix("GET /")
        .unwrap()
        .split('.')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let mut offset = 0;
    for line in lines {
        let line = line.unwrap().to_lowercase();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("range: bytes=") {
            offset = n.trim_end_matches('-').parse().unwrap()
        }
    }
    (id, offset, socket)
}
fn head(socket: &mut TcpStream, offset: usize, total: usize) {
    if offset == 0 {
        write!(socket, "HTTP/1.1 200 OK\r\n").unwrap()
    } else {
        write!(
            socket,
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {offset}-{}/{total}\r\n",
            total - 1
        )
        .unwrap()
    }
    write!(socket,"Content-Length: {}\r\nETag: \"fixture\"\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",total-offset).unwrap()
}
fn payload(s: &mut TcpStream, id: usize, mut offset: usize, end: usize) {
    while offset < end {
        let block = fixture(id, offset / BLOCK);
        let len = (BLOCK - offset % BLOCK).min(end - offset);
        s.write_all(&block[offset % BLOCK..offset % BLOCK + len])
            .unwrap();
        offset += len
    }
}
fn verify(path: &Path, id: usize, count: usize) {
    let mut f = fs::File::open(path).unwrap();
    assert_eq!(f.metadata().unwrap().len(), (count * BLOCK) as u64);
    let mut bytes = [0; BLOCK];
    for b in 0..count {
        f.read_exact(&mut bytes).unwrap();
        assert!(bytes == fixture(id, b), "byte mismatch in {id} block {b}");
    }
}
fn collect(lib: &mut Library, server: &TcpListener, n: usize) -> BTreeMap<usize, TcpStream> {
    let mut batch = BTreeMap::new();
    for _ in 0..n {
        let (id, offset, s) = take(server, || lib.poll());
        assert_eq!(offset, 0);
        assert!(batch.insert(id, s).is_none());
    }
    batch
}
#[test]
fn dynamic_limit_and_saved_preferences() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    for invalid in [0, 9, usize::MAX] {
        lib.set_limit(invalid);
        assert_eq!(lib.limit(), 3)
    }
    let mut prefs = serde_json::to_value(crate::persistence::Preferences::default()).unwrap();
    for invalid in ["-1", "0", "9", "1.25", "\"oops\"", "9999999999"] {
        prefs["simultaneous"] = serde_json::from_str(invalid).unwrap();
        let p: crate::persistence::Preferences = serde_json::from_value(prefs.clone()).unwrap();
        assert!(p.simultaneous.is_none());
    }
    prefs.as_object_mut().unwrap().remove("simultaneous");
    assert_eq!(
        serde_json::from_value::<crate::persistence::Preferences>(prefs)
            .unwrap()
            .simultaneous,
        Some(1)
    );
    lib.set_limit(1);
    lib.enqueue(requests(root, server.local_addr().unwrap().port(), 5), true)
        .unwrap();
    let a = accept(&server, &mut lib, 1);
    silent(&server);
    lib.set_limit(3);
    let mut others = collect(&mut lib, &server, 2);
    assert_eq!(lib.slots(), 3);
    assert!(lib.queue_action(5, Action::Top));
    lib.set_limit(2);
    until(|| {
        lib.poll();
        !lib.saving()
    });
    assert_eq!(lib.slots(), 3);
    respond(a, "one");
    until(|| {
        lib.poll();
        lib.slots() == 2 && !lib.saving()
    });
    silent(&server);
    respond(others.remove(&2).unwrap(), "two");
    let five = accept(&server, &mut lib, 5);
    for _ in 0..20 {
        lib.cancel_id(3);
        lib.cancel_id(5)
    }
    let four = accept(&server, &mut lib, 4);
    respond(four, "four");
    drop(five);
    settle(&mut lib);
    close(lib, root);
    let lib = fresh(root);
    assert_eq!(lib.limit(), 2);
    assert_eq!(row(&lib, 3).current.status, Status::Cancelled);
    assert_eq!(row(&lib, 4).current.status, Status::Completed);
    close(lib, root)
}

#[test]
fn host_skip_redirect_and_permanent_failure() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    let other = TcpListener::bind("127.0.0.2:0").unwrap();
    other.set_nonblocking(true).unwrap();
    let mut files = requests(root, server.local_addr().unwrap().port(), 5);
    files[4].url = format!("http://{}/5.zip", other.local_addr().unwrap())
        .parse()
        .unwrap();
    lib.set_limit(5);
    lib.enqueue(files, true).unwrap();
    let mut batch = collect(&mut lib, &server, 3);
    let mut redirected = accept(&other, &mut lib, 5);
    assert_eq!(lib.schedule.ids, [4]);
    write!(
        redirected,
        "HTTP/1.1 302 Found\r\nLocation: http://{}/5.zip\r\nContent-Length: 0\r\n\r\n",
        server.local_addr().unwrap()
    )
    .unwrap();
    silent(&server);
    batch
        .remove(&1)
        .unwrap()
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
        .unwrap();
    let (id, _, s) = take(&server, || lib.poll());
    assert!([4, 5].contains(&id));
    silent(&server);
    respond(s, "redirect or queued");
    let (second, _, s) = take(&server, || lib.poll());
    assert_eq!(id + second, 9);
    respond(s, "ok");
    for (_, s) in batch {
        respond(s, "ok")
    }
    settle(&mut lib);
    assert!(matches!(row(&lib, 1).current.status, Status::Failed(_)));
    assert_eq!(
        lib.records()
            .iter()
            .filter(|r| r.current.status == Status::Completed)
            .count(),
        4
    );
    close(lib, root)
}

#[test]
fn parallel_collisions_are_exclusive() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    let mut files = requests(root, server.local_addr().unwrap().port(), 3);
    for f in &mut files {
        f.edited = Some("same.zip".into())
    }
    lib.enqueue(files, true).unwrap();
    let mut batch = collect(&mut lib, &server, 3);
    for s in batch.values_mut() {
        head(s, 0, BLOCK)
    }
    wait(&mut lib, |l| {
        l.records()
            .iter()
            .all(|r| r.current.status == Status::Downloading)
    });
    for (id, mut s) in batch {
        payload(&mut s, id, 0, BLOCK)
    }
    settle(&mut lib);
    for r in lib.records() {
        assert_eq!(r.current.status, Status::Completed);
        verify(&root.join(&r.current.name), r.id as usize, 1)
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 4);
    close(lib, root)
}

#[test]
fn pause_all_restore_then_resume_all() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    lib.enqueue(requests(root, server.local_addr().unwrap().port(), 4), true)
        .unwrap();
    let mut batch = collect(&mut lib, &server, 3);
    for (&id, s) in &mut batch {
        head(s, 0, BLOCK * 5);
        payload(s, id, 0, id * BLOCK)
    }
    wait(&mut lib, Library::can_pause_exit);
    assert_eq!(
        lib.rate(),
        lib.records()
            .iter()
            .map(|r| r.current.progress.rate)
            .sum::<u64>()
    );
    assert_eq!(
        lib.rate() > 0,
        lib.records().iter().any(|r| r.current.progress.rate > 0)
    );
    lib.set_closing(true);
    assert_eq!(lib.pause_all(), 0);
    assert_eq!(lib.rate(), 0);
    settle(&mut lib);
    silent(&server);
    drop(batch);
    close(lib, root);
    let mut lib = fresh(root);
    silent(&server);
    assert_eq!(lib.schedule.ids, [4]);
    for id in 1..4 {
        assert_eq!(row(&lib, id).current.progress.bytes, id * BLOCK as u64)
    }
    lib.run_queue();
    respond(accept(&server, &mut lib, 4), "last");
    settle(&mut lib);
    assert_eq!(
        lib.records()
            .iter()
            .filter(|r| matches!(r.current.status, Status::Paused(_)))
            .count(),
        3
    );
    lib.resume_all();
    for _ in 1..4 {
        let (id, offset, mut s) = take(&server, || lib.poll());
        assert_eq!(offset, id * BLOCK);
        head(&mut s, offset, BLOCK * 5);
        payload(&mut s, id, offset, BLOCK * 5)
    }
    settle(&mut lib);
    for id in 1..4 {
        verify(&root.join(format!("{id}.zip")), id, 5)
    }
    close(lib, root)
}

#[test]
fn ten_files_pause_cancel_reconnect_and_verify() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    let total = 400 * BLOCK;
    lib.enqueue(
        requests(root, server.local_addr().unwrap().port(), 10),
        true,
    )
    .unwrap();
    let mut batch = collect(&mut lib, &server, 3);
    assert_eq!(lib.schedule.ids, [4, 5, 6, 7, 8, 9, 10]);
    for (&id, s) in &mut batch {
        head(s, 0, total);
        payload(s, id, 0, id * BLOCK)
    }
    wait(&mut lib, Library::can_pause_exit);
    for _ in 0..10 {
        lib.pause_id(1)
    }
    let fourth = accept(&server, &mut lib, 4);
    lib.cancel_id(2);
    let fifth = accept(&server, &mut lib, 5);
    for _ in 0..10 {
        assert!(!lib.request_resume(1))
    }
    assert!(lib.resume_pending(1));
    silent(&server);
    drop(batch);
    wait(&mut lib, |l| {
        matches!(row(l, 3).current.status, Status::Waiting(..))
    });
    let mut fourth = fourth;
    head(&mut fourth, 0, total);
    payload(&mut fourth, 4, 0, total);
    wait(&mut lib, |l| row(l, 4).current.status == Status::Completed);
    lib.retry_now_id(3);
    let mut fifth = fifth;
    head(&mut fifth, 0, total);
    payload(&mut fifth, 5, 0, total);
    let mut seen = HashSet::new();
    for _ in 0..7 {
        let (id, offset, mut s) = take(&server, || lib.poll());
        assert!(seen.insert(id));
        assert!(lib.slots() <= 3);
        assert_eq!(offset, if id <= 3 { id * BLOCK } else { 0 });
        head(&mut s, offset, total);
        payload(&mut s, id, offset, total)
    }
    settle(&mut lib);
    silent(&server);
    for id in 1..=10 {
        let path = root.join(format!("{id}.zip"));
        if id == 2 {
            assert!(!path.exists());
            assert_eq!(row(&lib, 2).current.status, Status::Cancelled)
        } else {
            verify(&path, id as usize, 400)
        }
    }
    assert_eq!(root.read_dir().unwrap().count(), 10);
    close(lib, root)
}

#[test]
fn concurrent_process_loss() {
    const ENV: &str = "ETHORIA_TEST_MULTI_CRASH";
    if let Some(root) = std::env::var_os(ENV) {
        let root = Path::new(&root);
        let mut lib = fresh(root);
        let port = std::env::var("ETHORIA_TEST_QUEUE_PORT")
            .unwrap()
            .parse()
            .unwrap();
        lib.enqueue(requests(root, port, 5), true).unwrap();
        assert!(lib.set_speed_limit(1, crate::download::bandwidth::Limit::stored(20_000_000)));
        assert!(lib.set_priority(1, crate::download::allocation::Priority::High));
        until(|| {
            lib.poll();
            false
        });
        return;
    }
    let dir = scratch();
    let root = dir.path();
    let server = listener();
    let mut child = Session(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "queue::tests::parallel::concurrent_process_loss"])
            .creation_flags(0x08000000)
            .env(ENV, root)
            .env(
                "ETHORIA_TEST_QUEUE_PORT",
                server.local_addr().unwrap().port().to_string(),
            )
            .spawn()
            .unwrap(),
    );
    let total = 400 * BLOCK;
    let mut connections = Vec::new();
    for _ in 0..3 {
        let (id, offset, mut s) = take(&server, || child.ready());
        assert_eq!(offset, 0);
        head(&mut s, 0, total);
        payload(&mut s, id, 0, (id * 128 + 6) * BLOCK);
        connections.push(s)
    }
    let db = Connection::open(root.join("history/ethoria.db")).unwrap();
    let offsets = |id: usize| {
        db.query_row(
            "SELECT bytes FROM downloads WHERE id=?1 AND state='streaming'",
            [id as i64],
            |r| r.get::<_, i64>(0).map(|n| n as usize),
        )
        .unwrap_or_default()
    };
    until(|| {
        child.ready();
        (1..=3).all(|i| offsets(i) >= i * 128 * BLOCK)
    });
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    drop(connections);
    let bad = root.join("3.zip.part");
    fs::OpenOptions::new()
        .write(true)
        .open(&bad)
        .unwrap()
        .write_all(b"modified")
        .unwrap();
    let mut lib = fresh(root);
    assert_eq!(lib.speed_limit(1).bytes(), 20_000_000);
    assert_eq!(
        row(&lib, 1).priority,
        crate::download::allocation::Priority::High
    );
    assert_eq!(lib.schedule.ids, [4, 5]);
    silent(&server);
    assert_ne!(
        row(&lib, 3).current.status,
        Status::Paused(PauseReason::Recovered)
    );
    for id in 1..=2 {
        assert_eq!(
            row(&lib, id).current.progress.bytes as usize,
            offsets(id as usize)
        );
        assert!(lib.continue_download(id, false));
    }
    for _ in 0..2 {
        let (id, offset, mut s) = take(&server, || lib.poll());
        assert_eq!(offset, offsets(id));
        println!("recovered file={id} offset={offset}");
        head(&mut s, offset, total);
        payload(&mut s, id, offset, total);
    }
    settle(&mut lib);
    silent(&server);
    for i in 1..=2 {
        verify(&root.join(format!("{i}.zip")), i, 400)
    }
    assert!(bad.exists());
    assert_eq!(lib.schedule.ids, [4, 5]);
    close(lib, root)
}

#[test]
fn retry_timers_and_host_cooldown() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    lib.enqueue(requests(root, server.local_addr().unwrap().port(), 2), true)
        .unwrap();
    for (_, mut s) in collect(&mut lib, &server, 2) {
        s.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    }
    wait(&mut lib, |l| {
        l.records()
            .iter()
            .all(|r| matches!(r.current.status, Status::Waiting(_, true)))
    });
    assert_eq!(lib.rate(), 0);
    let other = TcpListener::bind("127.0.0.2:0").unwrap();
    other.set_nonblocking(true).unwrap();
    let mut more = requests(root, server.local_addr().unwrap().port(), 4).split_off(2);
    more[1].url = format!("http://{}/4.zip", other.local_addr().unwrap())
        .parse()
        .unwrap();
    lib.enqueue(more, true).unwrap();
    respond(accept(&other, &mut lib, 4), "healthy");
    assert_eq!(lib.schedule.ids, [3]);
    silent(&server);
    lib.retry_now_id(1);
    lib.pause_id(2);
    lib.cancel_id(1);
    settle(&mut lib);
    assert!(lib.next_wake().is_some());
    assert_eq!(lib.schedule.ids, [3]);
    assert_eq!(row(&lib, 4).current.status, Status::Completed);
    assert!(row(&lib, 2).current.server_wait() > 0);
    assert!(!lib.continue_download(2, false));
    silent(&server);
    close(lib, root);
}

#[test]
fn missing_destinations_hold_queue() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    lib.enqueue(
        requests(&root.join("gone"), server.local_addr().unwrap().port(), 5),
        true,
    )
    .unwrap();
    settle(&mut lib);
    assert_eq!(lib.schedule.ids, [4, 5]);
    assert_eq!(lib.schedule.processing, Processing::Paused);
    assert_eq!(
        lib.records()
            .iter()
            .filter(|r| matches!(r.current.status, Status::Failed(_)))
            .count(),
        3
    );
    silent(&server);
    close(lib, root)
}

// The server runs in a separate process so process sampling measures the
// download client and journal only. Hold the first N sockets before sending.
fn serve_limit(limit: usize, count: usize, bytes: usize) {
    let servers: Vec<_> = (1..=3)
        .map(|n| {
            let s = TcpListener::bind(format!("127.0.0.{n}:0")).unwrap();
            s.set_nonblocking(true).unwrap();
            s
        })
        .collect();
    for s in &servers {
        println!("ADDR {}", s.local_addr().unwrap());
    }
    std::io::stdout().flush().unwrap();
    let mut first = Vec::new();
    let mut workers = Vec::new();
    let mut ids = HashSet::new();
    for _ in 0..count {
        let mut next = None;
        until(|| {
            next = servers.iter().find_map(|s| s.accept().ok());
            next.is_some()
        });
        let socket = next.unwrap().0;
        let id = read_request(&socket);
        assert!(ids.insert(id));
        first.push((id, socket));
        if ids.len() < limit {
            continue;
        }
        if ids.len() == limit {
            for s in &servers {
                silent(s)
            }
            println!("HELD {}", first.len());
        }
        for (id, mut socket) in first.drain(..) {
            workers.push(thread::spawn(move || {
                head(&mut socket, 0, bytes);
                payload(&mut socket, id, 0, bytes)
            }))
        }
    }
    for w in workers {
        w.join().unwrap()
    }
}

#[test]
fn measured_limits() {
    use std::process::Stdio;
    let profile = std::env::var("ETHORIA_PROFILE_LIMIT")
        .ok()
        .map(|s| s.parse::<usize>().unwrap());
    let (count, blocks) = if profile.is_some() { (16, 256) } else { (9, 4) };
    let env = "ETHORIA_LOOPBACK_SERVER_LIMIT";
    if let Ok(n) = std::env::var(env) {
        serve_limit(n.parse().unwrap(), count, blocks * BLOCK);
        return;
    }
    for limit in [1, 2, 3, 5, 8] {
        if profile.is_some_and(|n| n != limit) {
            continue;
        }
        let dir = scratch();
        let root = dir.path();
        let mut child = Session(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "queue::tests::parallel::measured_limits",
                    "--nocapture",
                ])
                .creation_flags(0x08000000)
                .env(env, limit.to_string())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut lines = BufReader::new(child.0.stdout.take().unwrap())
            .lines()
            .map(Result::unwrap);
        let hosts: Vec<_> = lines
            .by_ref()
            .filter_map(|l| l.strip_prefix("ADDR ").map(str::to_owned))
            .take(3)
            .collect();
        assert_eq!(hosts.len(), 3);
        let mut lib = fresh(root);
        lib.set_limit(limit);
        let db = Connection::open(root.join("history/ethoria.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE checkpoints(n INTEGER);INSERT INTO checkpoints VALUES(0);
 CREATE TRIGGER count_checkpoint AFTER UPDATE ON downloads WHEN NEW.state='streaming'
 BEGIN UPDATE checkpoints SET n=n+1; END;",
        )
        .unwrap();
        let mut batch = requests(root, 1, count);
        for (i, r) in batch.iter_mut().enumerate() {
            r.url = format!("http://{}/{}.zip", hosts[i % 3], i + 1)
                .parse()
                .unwrap()
        }
        lib.enqueue(batch, false).unwrap();
        saved(&mut lib);
        let mut start_times = BTreeMap::new();
        let mut rates = Vec::new();
        let mib = (blocks * BLOCK) as f64 / 1048576.;
        let mut peak = 0;
        println!("CLIENT_START");
        std::io::stdout().flush().unwrap();
        let start = Instant::now();
        assert!(lib.run_queue());
        until(|| {
            lib.poll();
            let now = Instant::now();
            assert!(lib.journal.as_ref().unwrap().error.is_none());
            peak = peak.max(lib.slots());
            assert!(peak <= limit);
            for r in lib.records() {
                if r.current.status.active() {
                    start_times.entry(r.id).or_insert(now);
                } else if r.current.status == Status::Completed
                    && let Some(t) = start_times.remove(&r.id)
                {
                    rates.push(mib / now.duration_since(t).as_secs_f64());
                }
            }
            !lib.active() && !lib.saving() && lib.schedule.len() == 0
        });
        let elapsed = start.elapsed().as_secs_f64();
        assert_eq!(peak, limit);
        assert!(lines.any(|l| l == format!("HELD {limit}")));
        child.success();
        assert_eq!(rates.len(), count);
        let commits: i64 = db
            .query_row("SELECT n FROM checkpoints", [], |r| r.get(0))
            .unwrap();
        println!(
            "CLIENT_DONE limit={limit} held={peak} sec={elapsed:.3} MiBs={:.2} mean_file={:.2} streaming={commits}",
            mib * count as f64 / elapsed,
            rates.iter().sum::<f64>() / count as f64
        );
        std::io::stdout().flush().unwrap();
        if profile.is_some() {
            thread::sleep(Duration::from_millis(450))
        }
        for id in 1..=count {
            verify(&root.join(format!("{id}.zip")), id, blocks)
        }
        close(lib, root)
    }
}

#[test]
fn long_wait_requires_new_slot_before_reconnecting() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    lib.set_limit(2);
    lib.enqueue(requests(root, server.local_addr().unwrap().port(), 3), true)
        .unwrap();
    let mut batch = collect(&mut lib, &server, 2);
    batch.remove(&1).unwrap().write_all(b"HTTP/1.1 503 Unavailable\r\nRetry-After: 11\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    let third = accept(&server, &mut lib, 3);
    assert_eq!(lib.slots(), 2);
    assert_eq!(lib.attempts(), 3);
    until(|| {
        lib.poll();
        matches!(row(&lib, 1).current.status, Status::Waiting(0, true))
    });
    silent(&server);
    respond(third, "third");
    let first = accept(&server, &mut lib, 1);
    assert_eq!(lib.slots(), 2);
    respond(first, "first");
    respond(batch.remove(&2).unwrap(), "second");
    settle(&mut lib);
    assert!(
        lib.records()
            .iter()
            .all(|r| r.current.status == Status::Completed)
    );
    close(lib, root)
}

#[test]
fn redirect_frees_original_hostname() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    let target = TcpListener::bind("127.0.0.2:0").unwrap();
    target.set_nonblocking(true).unwrap();
    lib.set_limit(4);
    lib.enqueue(requests(root, server.local_addr().unwrap().port(), 4), true)
        .unwrap();
    let mut batch = collect(&mut lib, &server, 3);
    silent(&server);
    write!(
        batch.remove(&2).unwrap(),
        "HTTP/1.1 302 Found\r\nLocation: http://{}/2.zip\r\nContent-Length: 0\r\n\r\n",
        target.local_addr().unwrap()
    )
    .unwrap();
    let second = accept(&target, &mut lib, 2);
    let fourth = accept(&server, &mut lib, 4);
    assert_eq!(lib.slots(), 4);
    silent(&server);
    respond(second, "two");
    respond(fourth, "four");
    for (_, s) in batch {
        respond(s, "ok")
    }
    settle(&mut lib);
    assert_eq!(lib.records().len(), 4);
    assert!(
        lib.records()
            .iter()
            .all(|r| r.current.status == Status::Completed)
    );
    close(lib, root)
}

#[test]
fn rapid_group_commands_do_not_duplicate_workers() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let server = listener();
    lib.enqueue(requests(root, server.local_addr().unwrap().port(), 3), true)
        .unwrap();
    let mut held = collect(&mut lib, &server, 3);
    for (&id, s) in &mut held {
        head(s, 0, 2 * BLOCK);
        payload(s, id, 0, BLOCK)
    }
    wait(&mut lib, Library::can_pause_exit);
    assert_eq!(lib.pause_all(), 0);
    for _ in 0..4 {
        lib.resume_all()
    }
    let mut resumed = HashSet::new();
    for _ in 0..3 {
        let (id, offset, mut s) = take(&server, || lib.poll());
        assert!(resumed.insert(id));
        assert_eq!(offset, BLOCK);
        head(&mut s, offset, 2 * BLOCK);
        payload(&mut s, id, offset, 2 * BLOCK)
    }
    settle(&mut lib);
    silent(&server);
    for id in 1..=3 {
        verify(&root.join(format!("{id}.zip")), id, 2)
    }
    close(lib, root)
}
#[path = "bandwidth_tests.rs"]
mod bandwidth_tests;

#[path = "priority_profile.rs"]
mod priority_profile;
