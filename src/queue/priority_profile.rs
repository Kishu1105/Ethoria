//! Opt-in shared-window measurements using the real queue, transfer and storage code.
//! ETHORIA_WEIGHT_PROFILE=ABCDEFGHIJK selects all scenarios. No public traffic.
use super::*;
use crate::download::{
    allocation::Priority::{self, High, Low, Normal},
    bandwidth::Limit,
};
use std::sync::atomic::{AtomicBool, Ordering};

fn feed(mut socket: TcpStream, id: usize, mut from: usize, end: usize, slow: Arc<AtomicBool>) {
    head(&mut socket, from, end);
    let started = Instant::now();
    while from < end {
        let bytes = fixture(id, from / BLOCK);
        let slice = &bytes[from % BLOCK..];
        if socket.write_all(slice).is_err() {
            return;
        } // Pause closes the old socket.
        from += slice.len();
        if id == 1 && slow.load(Ordering::Relaxed) {
            let expected = Duration::from_secs_f64(from as f64 / 2_000_000.);
            thread::sleep(expected.saturating_sub(started.elapsed()));
        }
    }
}

fn observation(lib: &mut Library, name: &str, seconds: u64) {
    let count = lib.records().len();
    let sample = |l: &Library| {
        (1..=count)
            .map(|id| {
                let current = &row(l, id as u64).current;
                if name == "I-paused" && id == 1 {
                    assert!(matches!(current.status, Status::Paused(_)));
                } else {
                    assert_eq!(current.status, Status::Downloading);
                }
                current.progress.bytes
            })
            .collect::<Vec<_>>()
    };
    let warm = Instant::now();
    wait(lib, |_| warm.elapsed() >= Duration::from_secs(1));
    let before = sample(lib);
    let (start, counts) = lib.rate_totals();
    wait(lib, |_| start.elapsed() >= Duration::from_secs(seconds));
    let (end, totals) = lib.rate_totals();
    let elapsed = (end - start).as_secs_f64();
    let raw = totals
        .iter()
        .zip(&counts)
        .map(|(a, b)| ((a.0 - b.0) as f64 / elapsed, a.1 - b.1))
        .collect::<Vec<_>>();
    if name != "J" {
        println!(
            "GRANTS {name} {raw:.2?} total {:.2}",
            raw.iter().map(|r| r.0).sum::<f64>()
        );
    }
    let rates = sample(lib)
        .into_iter()
        .zip(before)
        .map(|(end, begin)| (end - begin) as f64 / elapsed)
        .collect::<Vec<_>>();
    println!(
        "WINDOW {name} {elapsed:.3}s B/s {rates:.3?} total {:.3}",
        rates.iter().sum::<f64>()
    );
}

fn scenario(name: &str, rate: u64, priorities: &[Priority], blocks: usize) {
    let dir = scratch();
    let root = dir.path();
    let mut lib = fresh(root);
    let count = priorities.len();
    lib.set_limit(count);
    let mut hosts = vec![listener()];
    for ip in 2..=count.div_ceil(3) {
        let host = TcpListener::bind(format!("127.0.0.{ip}:0")).unwrap();
        host.set_nonblocking(true).unwrap();
        hosts.push(host);
    }
    let mut files = requests(root, hosts[0].local_addr().unwrap().port(), count);
    for (i, file) in files.iter_mut().enumerate().skip(3) {
        file.url = format!(
            "http://{}/{}.zip",
            hosts[i / 3].local_addr().unwrap(),
            i + 1
        )
        .parse()
        .unwrap();
    }
    lib.enqueue(files, false).unwrap();
    assert!(lib.set_speed_limit(0, Limit::stored(rate)));
    for (i, &p) in priorities.iter().enumerate() {
        assert!(lib.set_priority(i as u64 + 1, p));
    }
    if name == "C" {
        assert!(lib.set_speed_limit(1, Limit::stored(2_000_000)));
    }
    saved(&mut lib);
    assert!(lib.run_queue());
    let slow = Arc::new(AtomicBool::new(name == "D"));
    let mut workers = Vec::new();
    for i in 0..count {
        let (id, from, s) = take(&hosts[i / 3], || lib.poll());
        assert_eq!(from, 0);
        let flag = slow.clone();
        workers.push(thread::spawn(move || feed(s, id, 0, blocks * BLOCK, flag)));
    }
    wait(&mut lib, |l| {
        l.records()
            .iter()
            .all(|r| r.current.status == Status::Downloading)
    });
    observation(
        &mut lib,
        name,
        match name {
            "K" => 14,
            "J" => 3,
            _ => 8,
        },
    );
    if name == "H" {
        assert!(lib.set_priority(1, Low));
        assert!(lib.set_priority(3, High));
        observation(&mut lib, "H-switched", 8);
    }
    if name == "I" {
        lib.pause_id(1);
        wait(&mut lib, |l| {
            matches!(row(l, 1).current.status, Status::Paused(_))
        });
        observation(&mut lib, "I-paused", 8);
        let offset = row(&lib, 1).current.progress.bytes;
        assert!(lib.request_resume(1));
        let (id, from, s) = take(&hosts[0], || lib.poll());
        assert_eq!((id, from as u64), (1, offset));
        let flag = slow.clone();
        workers.push(thread::spawn(move || {
            feed(s, id, from, blocks * BLOCK, flag)
        }));
        observation(&mut lib, "I-resumed", 8);
    }
    slow.store(false, Ordering::Relaxed);
    assert!(lib.set_speed_limit(0, Limit::Unlimited));
    assert!(lib.set_speed_limit(1, Limit::Unlimited));
    settle(&mut lib);
    for w in workers {
        w.join().unwrap();
    }
    for server in hosts {
        silent(&server);
    }
    for r in lib.records() {
        assert_eq!(r.current.status, Status::Completed);
        verify(&root.join(&r.current.name), r.id as usize, blocks);
    }
    println!("VERIFIED {name}: {count} files of {} bytes", blocks * BLOCK);
    close(lib, root);
}

#[test]
fn weighted_profile() {
    let Ok(selected) = std::env::var("ETHORIA_WEIGHT_PROFILE") else {
        return;
    };
    let mixed = &[High, Normal, Low];
    for (name, rate, priorities, blocks) in [
        ("A", 6_000_000, &[Normal; 3] as &[Priority], 512),
        ("B", 14_000_000, mixed, 1536),
        ("C", 14_000_000, mixed, 1536),
        ("D", 14_000_000, mixed, 1536),
        ("E", 9_000_000, &[High, High, Low], 896),
        ("F", 12_000_000, &[High, High, Normal, Low, Low], 896),
        (
            "G",
            15_000_000,
            &[High, High, Normal, Low, Low, Low, Low, Low],
            896,
        ),
        ("H", 7_000_000, mixed, 1536),
        ("I", 7_000_000, mixed, 2048),
        ("J", 0, mixed, 12288),
        ("K", 7, mixed, 1),
    ] {
        if selected.contains(name) {
            scenario(name, rate, priorities, blocks);
        }
    }
}
