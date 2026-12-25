use super::*;
use crate::download::allocation::Priority;
use crate::download::bandwidth::Limit;

fn limit(lib: &mut Library, id: u64, n: u64) {
    assert!(lib.set_speed_limit(id, Limit::stored(n)));
    assert_eq!(lib.speed_limit(id).bytes(), n);
}

fn serve(server: TcpListener, count: usize, blocks: usize) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut workers = Vec::new();
        for _ in 0..count {
            let (id, offset, mut socket) = take(&server, || {});
            assert_eq!(offset, 0);
            workers.push(thread::spawn(move || {
                head(&mut socket, 0, blocks * BLOCK);
                payload(&mut socket, id, 0, blocks * BLOCK)
            }));
        }
        for w in workers {
            w.join().unwrap()
        }
    })
}

fn measure(name: &str, global: u64, individual: &[u64], blocks: usize) {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let count = individual.len();
    lib.set_limit(count);
    let a = listener();
    let b = TcpListener::bind("127.0.0.2:0").unwrap();
    b.set_nonblocking(true).unwrap();
    let mut files = requests(root, a.local_addr().unwrap().port(), count);
    for (i, f) in files.iter_mut().enumerate().skip(3) {
        f.url = format!("http://{}/{}.zip", b.local_addr().unwrap(), i + 1)
            .parse()
            .unwrap();
    }
    lib.enqueue(files, false).unwrap();
    limit(&mut lib, 0, global);
    for (i, &v) in individual.iter().enumerate() {
        limit(&mut lib, i as u64 + 1, v)
    }
    saved(&mut lib);
    let workers = [
        serve(a, count.min(3), blocks),
        serve(b, count.saturating_sub(3), blocks),
    ];
    let start = Instant::now();
    assert!(lib.run_queue());
    let mut times = vec![0.; count];
    let mut mid = None;
    wait(&mut lib, |l| {
        let t = start.elapsed().as_secs_f64();
        for r in l.records() {
            if r.current.status == Status::Completed && times[r.id as usize - 1] == 0. {
                times[r.id as usize - 1] = t;
            }
        }
        if mid.is_none() && t >= 3. {
            let rates = (1..=count)
                .map(|i| row(l, i as u64).current.progress.bytes as f64 / t / 1e6)
                .collect::<Vec<_>>();
            mid = Some(rates);
        }
        l.schedule.len() == 0 && !l.active()
    });
    let t = start.elapsed().as_secs_f64();
    let bytes = (blocks * BLOCK) as f64;
    for w in workers {
        w.join().unwrap()
    }
    for r in lib.records() {
        assert_eq!(r.current.status, Status::Completed);
        verify(&root.join(&r.current.name), r.id as usize, blocks);
    }
    let rates: Vec<_> = times.iter().map(|t| bytes / t / 1e6).collect();
    println!(
        "RATE {name}: {t:.3}s {:.4} MB/s, files {rates:.4?}, first 3s {mid:.3?}",
        bytes * count as f64 / t / 1e6
    );
    if global > 0 {
        assert!(bytes * count as f64 <= global as f64 * (t + 0.101));
    }
    for (i, &v) in individual.iter().enumerate() {
        if v > 0 {
            assert!(bytes <= v as f64 * (times[i] + 0.101))
        }
    }
    settle(&mut lib);
    close(lib, root);
}

#[test]
fn combined_rates_and_verified_payloads() {
    measure("combined", 2000000, &[500000, 0, 0], 6);
}

// Repeatable longer measurements are opt-in, independent of the test runner's load.
#[test]
fn controlled_speed_profile() {
    if std::env::var_os("ETHORIA_RATE_PROFILE").is_none() {
        return;
    }
    for run in 1..=2 {
        println!("RUN {run}");
        measure("A", 0, &[0], 1024);
        measure("B", 512000, &[0], 64);
        measure("C", 2000000, &[0], 256);
        measure("D", 5000000, &[0], 640);
        measure("E", 5000000, &[0; 3], 214);
        measure("F", 10000000, &[0; 5], 256);
        measure("G", 0, &[500000, 1000000, 2000000], 128);
        measure("H", 5000000, &[1000000, 0, 0], 160);
    }
}

#[test]
fn live_changes_without_reconnect() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let srv = listener();
    lib.enqueue(requests(root, srv.local_addr().unwrap().port(), 1), true)
        .unwrap();
    let (id, _, mut socket) = take(&srv, || lib.poll());
    let blocks = 96;
    head(&mut socket, 0, blocks * BLOCK);
    payload(&mut socket, id, 0, BLOCK);
    wait(&mut lib, |l| {
        row(l, 1).current.progress.bytes == BLOCK as u64
    });
    limit(&mut lib, 0, 512000);
    let worker = thread::spawn(move || payload(&mut socket, id, BLOCK, blocks * BLOCK));
    let mut prev = BLOCK as u64;
    for (global, local) in [(512000, 0), (2000000, 0), (5000000, 256000), (0, 1)] {
        limit(&mut lib, 0, global);
        limit(&mut lib, 1, local);
        for p in [Priority::High, Priority::Low, Priority::Normal] {
            assert!(lib.set_priority(1, p));
        }
        let time = Instant::now();
        wait(&mut lib, |_| time.elapsed() >= Duration::from_millis(1200));
        let progress = row(&lib, 1).current.progress;
        assert_eq!(row(&lib, 1).current.status, Status::Downloading);
        println!(
            "LIVE global={global} local={local} delta={} elapsed={:.3}",
            progress.bytes - prev,
            time.elapsed().as_secs_f64()
        );
        assert!(progress.bytes > prev || local == 1);
        prev = progress.bytes;
    }
    limit(&mut lib, 1, 0);
    settle(&mut lib);
    worker.join().unwrap();
    silent(&srv);
    verify(&root.join("1.zip"), 1, blocks);
    close(lib, root);
}

#[test]
fn low_limit_pause_exit_reopen_resume_and_cancel() {
    let dir = scratch();
    let root = dir.path();
    let srv = listener();
    let mut lib = fresh(root);
    lib.set_limit(1);
    lib.enqueue(requests(root, srv.local_addr().unwrap().port(), 2), false)
        .unwrap();
    limit(&mut lib, 0, 128000);
    limit(&mut lib, 1, 1024);
    assert!(lib.set_priority(1, Priority::High));
    assert!(lib.set_priority(2, Priority::Low));
    limit(&mut lib, 2, 1);
    saved(&mut lib);
    assert!(lib.run_queue());
    let (_, _, mut socket) = take(&srv, || lib.poll());
    head(&mut socket, 0, BLOCK);
    payload(&mut socket, 1, 0, BLOCK);
    wait(&mut lib, Library::can_pause_exit);
    limit(&mut lib, 1, 1);
    let time = Instant::now();
    lib.set_closing(true);
    assert_eq!(lib.pause_all(), 0);
    settle(&mut lib);
    let offset = row(&lib, 1).current.progress.bytes as usize;
    assert!(offset > 0 && offset < BLOCK);
    close(lib, root);
    println!("LOW pause and exit {:?}, offset={offset}", time.elapsed());
    let mut lib = fresh(root);
    silent(&srv);
    assert_eq!(lib.speed_limit(0).bytes(), 128000);
    assert_eq!(lib.speed_limit(1).bytes(), 1);
    assert_eq!(lib.speed_limit(2).bytes(), 1);
    assert_eq!(row(&lib, 1).priority, Priority::High);
    assert_eq!(row(&lib, 2).priority, Priority::Low);
    assert!(lib.set_priority(1, Priority::Low));
    saved(&mut lib);
    assert!(lib.request_resume(1));
    let (_, from, mut socket) = take(&srv, || lib.poll());
    assert_eq!(from, offset);
    assert_eq!(row(&lib, 1).priority, Priority::Low);
    head(&mut socket, offset, BLOCK);
    payload(&mut socket, 1, offset, BLOCK);
    wait(&mut lib, |l| {
        row(l, 1).current.status == Status::Downloading
    });
    limit(&mut lib, 1, 0);
    settle(&mut lib);
    verify(&root.join("1.zip"), 1, 1);
    assert!(lib.run_queue());
    let (_, _, mut socket) = take(&srv, || lib.poll());
    head(&mut socket, 0, BLOCK);
    payload(&mut socket, 2, 0, BLOCK);
    wait(&mut lib, |l| {
        row(l, 2).current.status == Status::Downloading
    });
    let time = Instant::now();
    lib.cancel_id(2);
    settle(&mut lib);
    assert_eq!(row(&lib, 2).current.status, Status::Cancelled);
    assert!(!root.join("2.zip.part").exists());
    println!("LOW cancel {:?}", time.elapsed());
    close(lib, root);
}
#[test]
fn reconnect_keeps_the_individual_limit() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let srv = listener();
    lib.enqueue(requests(root, srv.local_addr().unwrap().port(), 1), false)
        .unwrap();
    limit(&mut lib, 1, 256000);
    saved(&mut lib);
    lib.run_queue();
    let (_, _, mut s) = take(&srv, || lib.poll());
    head(&mut s, 0, 3 * BLOCK);
    payload(&mut s, 1, 0, BLOCK);
    drop(s);
    wait(&mut lib, |l| {
        matches!(row(l, 1).current.status, Status::Waiting(..))
    });
    assert!(lib.set_priority(1, Priority::High));
    lib.retry_now_id(1);
    let (_, from, mut s) = take(&srv, || lib.poll());
    assert_eq!(from, BLOCK);
    assert_eq!(row(&lib, 1).priority, Priority::High);
    assert_eq!(lib.speed_limit(1).bytes(), 256000);
    head(&mut s, from, 3 * BLOCK);
    payload(&mut s, 1, from, 3 * BLOCK);
    drop(s);
    settle(&mut lib);
    verify(&root.join("1.zip"), 1, 3);
    close(lib, root);
}

#[test]
fn priority_changes_preserve_queue_order_and_have_no_network_side_effects() {
    use Priority::*;
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let srv = listener();
    lib.enqueue(requests(root, srv.local_addr().unwrap().port(), 5), false)
        .unwrap();
    saved(&mut lib);
    assert_eq!(lib.limit(), 3);
    assert!(lib.records().iter().all(|r| r.priority == Normal));
    assert!(lib.set_priority(4, High));
    assert!(lib.set_priority(1, Low));
    for _ in 0..40 {
        for p in [High, Low, Normal] {
            assert!(lib.set_priority(2, p));
        }
    }
    assert!(!lib.set_priority(99, High));
    saved(&mut lib);
    assert_eq!(lib.schedule.ids, [1, 2, 3, 4, 5]);
    assert_eq!(lib.limit(), 3);
    assert!(!lib.active());
    silent(&srv);
    close(lib, root);
    let mut lib = fresh(root);
    assert_eq!(row(&lib, 1).priority, Low);
    assert_eq!(row(&lib, 2).priority, Normal);
    assert_eq!(row(&lib, 4).priority, High);
    assert_eq!(lib.schedule.ids, [1, 2, 3, 4, 5]);
    silent(&srv);
    assert!(lib.queue_action(4, Action::Remove));
    saved(&mut lib);
    assert!(!lib.set_priority(4, Low));
    assert_eq!(lib.schedule.ids, [1, 2, 3, 5]);
    lib.set_limit(8);
    assert!(lib.run_queue());
    let mut connections = collect(&mut lib, &srv, 3);
    assert_eq!(connections.keys().copied().collect::<Vec<_>>(), [1, 2, 3]);
    assert!(lib.set_priority(5, High));
    saved(&mut lib);
    silent(&srv);
    assert_eq!(lib.schedule.ids, [5]);
    for (id, s) in &mut connections {
        head(s, 0, BLOCK);
        payload(s, *id, 0, BLOCK);
    }
    let (id, _, mut s) = take(&srv, || lib.poll());
    assert_eq!(id, 5);
    head(&mut s, 0, BLOCK);
    payload(&mut s, id, 0, BLOCK);
    settle(&mut lib);
    for r in lib.records() {
        assert_eq!(r.current.status, Status::Completed);
        verify(&root.join(&r.current.name), r.id as usize, 1);
    }
    silent(&srv);
    close(lib, root);
}
