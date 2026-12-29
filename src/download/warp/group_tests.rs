//! Grouping changes transport boundaries, never the writer's receipts.
use super::super::super::{EXTENT, WINDOW};
use super::*;
use std::future::poll_fn;
use tokio::time::timeout;

#[test]
fn persistent_sockets_and_server_requested_close() {
    engine::transfer_runtime().unwrap().block_on(async {
        for (case, sockets) in [("keep", 1), ("free", 5)] {
            let server = Server::start(SIZE, case).await;
            let mut session = fixture(server.url.clone());
            session.width = Some(2);
            let (stats, _) = success(session, SIZE, 1).await;
            let c = &server.counts;
            assert_eq!(c.accepted.load(Ordering::SeqCst), sockets);
            assert_eq!(c.probes.load(Ordering::SeqCst), 1);
            assert_eq!(c.data.load(Ordering::SeqCst), 4);
            assert_eq!(stats.payload, SIZE + 1);
            assert_eq!(stats.buffers, 4);
        }
    });
}

#[test]
fn grouped_boundaries_include_short_last_extent_and_share_one_file_limit() {
    engine::transfer_runtime().unwrap().block_on(async {
        let size = 64 * MIB + EXTENT + 17;
        let server = Server::start(size, "keep").await;
        let mut bw = Bandwidth::default();
        bw.set(1, Limit::stored(32_000_000));
        let mut s = fixture(server.url.clone());
        s.width = Some(2);
        s.flow = bw.flow(1, Priority::Normal);
        let (stats, elapsed) = success(s, size, 2).await;
        assert_eq!(stats.payload, size + 1);
        assert!(size as f64 / elapsed.as_secs_f64() <= 33_600_000.0);
        let mut ranges = server.counts.ranges.lock().unwrap().clone();
        ranges.sort_unstable();
        let width = 2 * EXTENT;
        assert_eq!(
            ranges,
            (0..size)
                .step_by(width as usize)
                .map(|lo| (lo, (lo + width).min(size)))
                .collect::<Vec<_>>()
        );
        assert_eq!(server.counts.peak.load(Ordering::SeqCst), 2);
    });
}

#[test]
fn first_interior_receipt_wakes_idle_peer_at_full_window() {
    engine::transfer_runtime().unwrap().block_on(async {
        let size = WINDOW as u64 * EXTENT + 37;
        let server = Server::start(size, "group-window").await;
        let c = &server.counts;
        let mut s = fixture(server.url.clone());
        s.width = Some(4);
        let dir = sandbox();
        let plan = Plan::new(s.probe().await.unwrap(), 1).unwrap();
        let w = RefCell::new(Writer::create(s.id, dir.path(), NAME, plan).unwrap());
        let mut released = false;
        {
            let mut run = std::pin::pin!(s.transfer(&w, 2));
            timeout(
                Duration::from_secs(60),
                poll_fn(|cx| {
                    let result = run.as_mut().poll(cx);
                    let w = w.borrow();
                    if !released && w.plan.progress.durable == (WINDOW as u64 - 4) * EXTENT {
                        assert!(result.is_pending());
                        assert_eq!(w.plan.frontier, 0);
                        assert_eq!(w.plan.window.len(), WINDOW);
                        assert_eq!(c.data.load(Ordering::SeqCst), 8);
                        assert_eq!(w.readers.iter().flatten().count(), 1);
                        released = true;
                        c.release.notify_one();
                    }
                    result
                }),
            )
            .await
            .unwrap()
            .unwrap();
        }
        assert!(released);
        assert_eq!(c.data.load(Ordering::SeqCst), 9);
        assert_eq!(s.admission.global.available_permits(), 16);
        let mut w = w.into_inner();
        let expected = oracle(size, None);
        w.verify(Some(expected)).unwrap();
        assert_eq!(w.peak_window, WINDOW);
        w.shutdown().sync.unwrap();
        assert_eq!(
            oracle(size, Some(&dir.path().join("fixture.bin.part"))),
            expected
        );
        dir.close().unwrap();
    });
}

#[test]
fn retry_preserves_interiors_and_charges_only_received_replay() {
    engine::transfer_runtime().unwrap().block_on(async {
        for (case, replay) in [("keep-boundary", 0), ("keep-cut", 512 * 1024)] {
            let server = Server::start(SIZE, case).await;
            let mut s = fixture(server.url.clone());
            s.width = Some(4);
            let (stats, _) = success(s, SIZE, 1).await;
            assert_eq!(stats.retries, 1);
            assert_eq!(stats.payload, SIZE + 1 + replay);
            let c = &server.counts;
            assert_eq!(c.accepted.load(Ordering::SeqCst), 2);
            let ranges = c.ranges.lock().unwrap();
            assert_eq!(ranges[0], (0, 4 * EXTENT));
            assert_eq!(
                ranges[1..],
                (1..8)
                    .map(|i| (i * EXTENT, (i + 1) * EXTENT))
                    .collect::<Vec<_>>()
            );
        }
    });
}

#[test]
fn explicit_group_rejection_retries_pinned_single_extents_once() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "reject-group").await;
        let mut s = fixture(server.url.clone());
        s.width = Some(2);
        let (stats, _) = success(s, SIZE, 1).await;
        assert_eq!(stats.retries, 1);
        assert_eq!(stats.payload, SIZE + 1);
        assert_eq!(server.counts.data.load(Ordering::SeqCst), 9);
        assert_eq!(server.counts.full.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn contradictory_group_or_changed_retry_never_completes() {
    engine::transfer_runtime().unwrap().block_on(async {
        let expected = oracle(SIZE, None);
        for case in [
            "invalid-range",
            "invalid-length",
            "invalid-extra",
            "keep-changed",
        ] {
            let server = Server::start(SIZE, case).await;
            let mut s = fixture(server.url.clone());
            s.width = Some(2);
            let admission = s.admission.clone();
            let dir = sandbox();
            let mut stats = Stats::default();
            let result = s.run(dir.path(), 1, expected, &mut stats).await;
            if case == "keep-changed" {
                assert_eq!(result, Err(Error::Protocol(Failure::ResourceChanged)));
                assert_eq!(stats.durable, EXTENT);
                assert_eq!(stats.retries, 1);
            } else {
                assert_eq!(
                    result,
                    Err(Error::Protocol(Failure::RecoveryRequired)),
                    "{case}"
                );
                assert!(stats.durable <= EXTENT);
                assert_eq!(stats.retries, 0);
            }
            assert!(!dir.path().join(NAME).exists());
            assert_eq!(server.counts.full.load(Ordering::SeqCst), 0);
            assert_eq!(stats.pending, 0);
            assert_eq!(admission.global.available_permits(), 16);
            dir.close().unwrap();
        }
    });
}

#[test]
fn cancelling_group_after_sync_drains_both_writers() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "group-cancel").await;
        let mut s = fixture(server.url.clone());
        s.width = Some(4);
        let dir = sandbox();
        let plan = Plan::new(s.probe().await.unwrap(), 1).unwrap();
        let w = RefCell::new(Writer::create(s.id, dir.path(), NAME, plan).unwrap());
        let mut stats = Stats::default();
        let mut budget = Backoff::default();
        {
            let mut run = std::pin::pin!(s.drive(&w, 2, &mut budget, &mut stats));
            timeout(
                Duration::from_secs(30),
                poll_fn(|cx| {
                    let result = run.as_mut().poll(cx);
                    assert!(result.is_pending());
                    let w = w.borrow();
                    if w.plan.progress.useful == 2 * (EXTENT + BLOCK as u64) {
                        std::task::Poll::Ready(())
                    } else {
                        std::task::Poll::Pending
                    }
                }),
            )
            .await
            .unwrap();
        }
        let mut w = w.into_inner();
        let durable = w.plan.progress.durable;
        assert_eq!(durable, 2 * EXTENT);
        w.drain_unfinished();
        assert!(w.plan.window.iter().all(|s| !s.active()));
        assert_eq!(w.plan.progress.useful, durable);
        assert_eq!(s.admission.global.available_permits(), 16);
        assert!(w.verify(None).is_err());
        let shutdown = w.shutdown();
        shutdown.sync.unwrap();
        assert_eq!(shutdown.pending, 0);
        assert_eq!(shutdown.progress.durable, durable);
        dir.close().unwrap();
    });
}

#[test]
fn grouped_readers_keep_priority_during_live_limit_changes() {
    engine::transfer_runtime().unwrap().block_on(async {
        competing_files(
            Bandwidth::default(),
            Admission::default(),
            client::build_with_pool(2).unwrap(),
            Some(2),
        )
        .await;
    });
}

#[test]
fn initial_request_size_limits_slow_tails_and_ignores_retry_waits() {
    let slow = Duration::from_millis(100);
    assert_eq!(request_extents(SIZE, slow, 0), 1);
    assert_eq!(request_extents(64 * MIB, slow, 0), 2);
    assert_eq!(request_extents(512 * MIB, slow, 0), 4);
    assert_eq!(request_extents(512 * MIB, slow, 1), 1);
    assert_eq!(request_extents(512 * MIB, Duration::from_millis(5), 0), 1);
}

#[test]
fn delayed_data_groups_new_leases_and_a_cut_restores_single_extents() {
    engine::transfer_runtime().unwrap().block_on(async {
        // One reader makes the order of leases and the exact replay deterministic.
        for cut in [false, true] {
            let size = 64 * MIB + 17;
            let case = if cut { "keep-adapt-cut" } else { "keep-adapt" };
            let server = Server::start(size, case).await;
            let (stats, _) = success(fixture(server.url.clone()), size, 1).await;
            let ranges = server.counts.ranges.lock().unwrap();
            assert_eq!(server.counts.probes.load(Ordering::SeqCst), 1);
            let index = ranges
                .iter()
                .position(|&(a, b)| b - a == 2 * EXTENT)
                .unwrap();
            assert!(
                ranges
                    .iter()
                    .all(|&(a, b)| a % EXTENT == 0 && (b == size || b % EXTENT == 0))
            );
            assert_eq!(stats.retries, usize::from(cut));
            let replay = if cut { 512 * 1024 } else { 0 };
            assert_eq!(stats.payload, size + 1 + replay);
            if cut {
                assert_eq!(ranges[index + 1].0, ranges[index].0 + EXTENT);
                assert!(ranges[index + 1..].iter().all(|&(a, b)| b - a <= EXTENT));
            }
        }
    });
}
