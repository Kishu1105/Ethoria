//! Live scheduling under cancellation, retry and contention.
use super::*;
use tokio::time::timeout;

#[test]
fn cancelled_trial_drops_both_permits_and_the_uncommitted_prefix() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "scale-cancel").await;
        let mut s = fixture(server.url.clone());
        s.adaptive = true;
        let admission = s.admission.clone();
        let signal = s.cancel.clone();
        let dir = sandbox();
        let mut stats = Stats::default();
        let stop = async {
            server.counts.parked.notified().await;
            assert_eq!(admission.global.available_permits(), 14);
            signal.notify_one();
        };
        let result = timeout(Duration::from_secs(30), async {
            tokio::join!(s.run(dir.path(), 2, [0; 32], &mut stats), stop).0
        })
        .await
        .unwrap();
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(stats.durable, 0);
        assert_eq!(stats.pending, 0);
        assert_eq!(admission.global.available_permits(), 16);
        assert!(admission.spare(&server.url, true).is_some());
        dir.close().unwrap();
    });
}

#[test]
fn trial_failure_discards_the_old_generation_and_retries_individual_ranges() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "scale-cut").await;
        let mut s = fixture(server.url.clone());
        s.adaptive = true;
        let admission = s.admission.clone();
        let (stats, _) = timeout(Duration::from_secs(45), success(s, SIZE, 2))
            .await
            .unwrap();
        assert_eq!(stats.retries, 1);
        assert_eq!(stats.payload, SIZE + 1 + 2 * BLOCK as u64);
        let ranges = server.counts.ranges.lock().unwrap();
        assert_eq!(ranges.len(), 10);
        for (i, &(a, b)) in ranges[2..].iter().enumerate() {
            assert_eq!((a, b), (i as u64 * 4 * MIB, (i as u64 + 1) * 4 * MIB));
        }
        assert_eq!(admission.global.available_permits(), 16);
        assert!(admission.spare(&server.url, true).is_some());
    });
}

#[test]
fn competing_primaries_can_finish_when_no_helper_permit_is_free() {
    engine::transfer_runtime().unwrap().block_on(async {
        let server = Server::start(SIZE, "keep").await;
        let admission = Admission::default();
        let held = admission.global.clone().try_acquire_many_owned(14).unwrap();
        let mut bw = Bandwidth::default();
        let mut make = |id| {
            let mut s = Session::new(
                server.url.clone(),
                id,
                bw.flow(id, Priority::Normal),
                admission.clone(),
                client::build_with_pool(2).unwrap(),
            );
            s.adaptive = true;
            s
        };
        let (a, b) = (make(1), make(2));
        timeout(Duration::from_secs(45), async {
            tokio::join!(success(a, SIZE, 2), success(b, SIZE, 2));
        })
        .await
        .unwrap();
        assert!(server.counts.peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(server.counts.data.load(Ordering::SeqCst), 16);
        drop(held);
        assert_eq!(admission.global.available_permits(), 16);
        assert!(admission.spare(&server.url, true).is_some());
        bw.retire(&[1, 2]);
    });
}

#[test]
fn live_ceiling_uses_the_tighter_limit_on_the_existing_flow() {
    let mut bw = Bandwidth::default();
    let flow = bw.flow(7, Priority::Low);
    assert_eq!(flow.ceiling(), None);
    bw.set(0, Limit::stored(12_000_000));
    assert_eq!(flow.ceiling(), Some(12_000_000));
    bw.set(7, Limit::stored(5_000_000));
    assert_eq!(flow.ceiling(), Some(5_000_000));
    bw.set(0, Limit::stored(2_000_000));
    assert_eq!(flow.ceiling(), Some(2_000_000));
    bw.set(0, Limit::Unlimited);
    assert_eq!(flow.ceiling(), Some(5_000_000));
    bw.set(7, Limit::Unlimited);
    assert_eq!(flow.ceiling(), None);
}

#[test]
fn interrupted_trial_reopens_two_independent_missing_ranges_after_one_clean_receipt() {
    engine::transfer_runtime().unwrap().block_on(async {
        let size = 2 * SIZE;
        let server = Server::start(size, "scale-recover").await;
        let mut s = fixture(server.url.clone());
        s.adaptive = true;
        let admission = s.admission.clone();
        let (stats, _) = timeout(Duration::from_secs(45), success(s, size, 2))
            .await
            .unwrap();
        assert_eq!(stats.retries, 1);
        assert_eq!(stats.payload, size + 1 + 2 * BLOCK as u64);
        let requests = server.counts.ranges.lock().unwrap();
        assert_eq!(requests[2], (0, 4 * MIB));
        let mut replay = requests[2..].to_vec();
        replay.sort_unstable();
        assert_eq!(replay.len(), 16);
        for (i, range) in replay.into_iter().enumerate() {
            let start = i as u64 * 4 * MIB;
            assert_eq!(range, (start, start + 4 * MIB));
        }
        assert_eq!(admission.global.available_permits(), 16);
        assert!(admission.spare(&server.url, true).is_some());
    });
}
