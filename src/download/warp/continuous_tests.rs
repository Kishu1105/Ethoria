//! Loopback barriers, not transfer rates, determine which lease can finish.
use super::super::super::{EXTENT, WINDOW};
use super::*;
use std::future::poll_fn;
use tokio::time::timeout;

const WATCHDOG: Duration = Duration::from_secs(60);

fn assert_coverage(c: &Counts, size: u64) {
    let mut offsets = c.started.lock().unwrap().clone();
    offsets.sort_unstable();
    assert_eq!(
        offsets,
        (0..size).step_by(EXTENT as usize).collect::<Vec<_>>()
    );
    assert_eq!(c.peak.load(Ordering::SeqCst), 2);
    assert_eq!(c.probes.load(Ordering::SeqCst), 1);
    assert_eq!(c.full.load(Ordering::SeqCst), 0);
}

#[test]
fn third_request_precedes_slow_completion_in_either_order() {
    engine::transfer_runtime().unwrap().block_on(async {
        for (case, held) in [("hold-first", 0), ("hold-second", EXTENT)] {
            let size = SIZE + 173;
            let server = Server::start(size, case).await;
            let c = &server.counts;
            // Both readers must keep sharing a single capped file account
            // through reassignment, even after the held reader catches up.
            let mut bw = Bandwidth::default();
            bw.set(1, Limit::stored(32_000_000));
            let s = Session::new(
                server.url.clone(),
                1,
                bw.flow(1, Priority::Normal),
                Admission::default(),
                client::build().unwrap(),
            );
            let admission = s.admission.clone();
            let release = async {
                // The fast response cannot even send its body until the slow
                // one is parked. Only the third request can open this gate.
                c.reassigned.notified().await;
                assert_eq!(c.completed.lock().unwrap().as_slice(), &[EXTENT - held]);
                assert_eq!(c.started.lock().unwrap().len(), 3);
                assert_eq!(admission.global.available_permits(), 14);
                c.advance.notify_one();
                c.release.notify_one();
            };
            let ((stats, elapsed), ()) = timeout(WATCHDOG, async {
                tokio::join!(success(s, size, 2), release)
            })
            .await
            .unwrap();
            assert!(size as f64 / elapsed.as_secs_f64() <= 33_600_000.0);
            assert_coverage(c, size);
            assert_eq!(stats.payload, size + 1);
            assert_eq!(stats.buffers, 4);
            assert_eq!(admission.global.available_permits(), 16);
        }
    });
}

#[test]
fn full_receipt_window_waits_then_resumes_across_a_short_tail() {
    engine::transfer_runtime().unwrap().block_on(async {
        let size = (WINDOW as u64 + 2) * EXTENT + 37;
        let server = Server::start(size, "hold-window").await;
        let c = &server.counts;
        let mut s = fixture(server.url.clone());
        s.width = Some(1); // Hold one extent behind 31 single-extent receipts.
        let dir = sandbox();
        let pin = s.probe().await.unwrap();
        let plan = Plan::new(pin, 1).unwrap();
        let w = RefCell::new(Writer::create(s.id, dir.path(), NAME, plan).unwrap());
        let mut released = false;
        {
            let mut transfer = std::pin::pin!(s.transfer(&w, 2));
            // Observe actual client polls without a timer or artificial wakeup.
            // Release extent zero only after all 31 later receipts are durable.
            timeout(
                WATCHDOG,
                poll_fn(|cx| {
                    let result = transfer.as_mut().poll(cx);
                    let writer = w.borrow();
                    if !released && writer.plan.progress.durable == (WINDOW as u64 - 1) * EXTENT {
                        assert!(result.is_pending());
                        assert_eq!(writer.plan.window.len(), WINDOW);
                        assert_eq!(writer.plan.frontier, 0);
                        assert_eq!(writer.readers.iter().flatten().count(), 1);
                        assert_eq!(writer.pending(), 0);
                        assert_eq!(c.data.load(Ordering::SeqCst), WINDOW);
                        assert_eq!(s.admission.global.available_permits(), 15);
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
        assert_coverage(c, size);
        let mut writer = w.into_inner();
        assert_eq!(writer.peak_window, WINDOW);
        assert_eq!(s.admission.global.available_permits(), 16);
        let expected = oracle(size, None);
        writer.verify(Some(expected)).unwrap();
        let shutdown = writer.shutdown();
        shutdown.sync.unwrap();
        assert_eq!(shutdown.pending, 0);
        assert_eq!(shutdown.progress.durable, size);
        assert_eq!(shutdown.progress.consumed, size as u128);
        assert_eq!(
            oracle(size, Some(&dir.path().join("fixture.bin.part"))),
            expected
        );
        dir.close().unwrap();
    });
}

#[test]
fn retry_drains_live_peer_and_skips_durable_out_of_order_extent() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "retry-peer").await;
        let s = fixture(server.url.clone());
        let admission = s.admission.clone();
        let (stats, _) = timeout(WATCHDOG, success(s, SIZE, 2)).await.unwrap();
        assert_eq!(stats.retries, 1);
        let mut starts = server.counts.started.lock().unwrap().clone();
        starts.sort_unstable();
        // Only the two unfinished ranges are issued again.
        assert_eq!(starts, [0, 0, 1, 2, 2, 3, 4, 5, 6, 7].map(|i| i * EXTENT));
        assert_eq!(stats.payload, SIZE + 1 + 512 * 1024);
        assert_eq!(admission.global.available_permits(), 16);
    });
}

#[test]
fn cancellation_during_reassignment_drains_both_and_keeps_durable_progress() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "cancel-peer").await;
        let s = fixture(server.url.clone());
        let admission = s.admission.clone();
        let signal = s.cancel.clone();
        let mut other = Backoff::new(admission.hosts.clone(), watch::channel(String::new()).0);
        let permit = admission.enter(&server.url, &mut other).await;
        let dir = sandbox();
        let mut stats = Stats::default();
        let cancel = async {
            server.counts.reassigned.notified().await;
            assert_eq!(admission.global.available_permits(), 13);
            // Both readers plus the unrelated transfer occupy the host.
            // A fourth request must wait without reserving a global permit.
            let mut queued = Backoff::new(admission.hosts.clone(), watch::channel(String::new()).0);
            tokio::select! {
                biased;
                _ = admission.enter(&server.url, &mut queued) => panic!("host limit bypassed"),
                _ = std::future::ready(()) => {}
            }
            signal.notify_one();
            let _released = admission.enter(&server.url, &mut queued).await;
        };
        let (result, ()) = timeout(WATCHDOG, async {
            tokio::join!(s.run(dir.path(), 2, [0; 32], &mut stats), cancel)
        })
        .await
        .unwrap();
        drop((permit, other));
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(server.counts.data.load(Ordering::SeqCst), 3);
        assert_eq!(stats.pending, 0);
        assert_eq!(stats.durable, EXTENT);
        assert_eq!(stats.payload, EXTENT + 1);
        assert_eq!(admission.global.available_permits(), 16);
        assert!(!dir.path().join(NAME).exists());
        dir.close().unwrap();
    });
}

#[test]
fn old_header_leases_cannot_revoke_reissued_work() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "free").await;
        let s = fixture(server.url.clone());
        let dir = sandbox();
        let plan = Plan::new(s.probe().await.unwrap(), 1).unwrap();
        let mut w = Writer::create(s.id, dir.path(), NAME, plan).unwrap();
        let old = [w.plan.lease().unwrap(), w.plan.lease().unwrap()];
        // Both requests were awaiting headers when the attempt ended.
        w.drain_unfinished();
        assert!(w.plan.retry_attempt());
        for stale in old {
            let next = w.plan.lease().unwrap();
            assert_eq!(next.id, stale.id);
            assert_eq!(next.span, stale.span);
            assert_ne!(next.attempt, stale.attempt);
            assert!(!w.plan.revoke(&stale));
            assert!(!w.plan.drained(&stale));
            assert!(w.plan.index(&next).is_some());
        }
        w.drain_unfinished();
        let w = RefCell::new(w);
        timeout(WATCHDOG, s.transfer(&w, 1)).await.unwrap().unwrap();
        let mut w = w.into_inner();
        w.verify(Some(oracle(SIZE, None))).unwrap();
        assert_eq!(server.counts.peak.load(Ordering::SeqCst), 1);
        assert_eq!(server.counts.data.load(Ordering::SeqCst), 8);
        let shutdown = w.shutdown();
        shutdown.sync.unwrap();
        assert_eq!(shutdown.pending, 0);
        assert_eq!(shutdown.progress.durable, SIZE);
        dir.close().unwrap();
    });
}

#[test]
fn changed_validator_on_reassignment_stops_a_live_peer() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "replace-peer").await;
        let s = fixture(server.url.clone());
        let admission = s.admission.clone();
        let dir = sandbox();
        let mut stats = Stats::default();
        let result = timeout(WATCHDOG, s.run(dir.path(), 2, [0; 32], &mut stats))
            .await
            .unwrap();
        assert_eq!(result, Err(Error::Protocol(Failure::ResourceChanged)));
        assert_eq!(stats.retries, 0);
        assert_eq!(stats.durable, EXTENT);
        assert_eq!(stats.pending, 0);
        assert_eq!(stats.payload, EXTENT + 1);
        assert_eq!(server.counts.data.load(Ordering::SeqCst), 3);
        assert_eq!(server.counts.full.load(Ordering::SeqCst), 0);
        assert_eq!(admission.global.available_permits(), 16);
        assert!(!dir.path().join(NAME).exists());
        dir.close().unwrap();
    });
}
