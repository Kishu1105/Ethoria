//! Deterministic reader, writer and journal events. No payload files.
use super::super::tests::{PARTIAL, pin, response, target};
use super::*;

#[test]
fn eligible_probe_to_reverse_window_durability() {
    use super::super::{probe::Probe, tests::BYTE};
    let total = WINDOW as u64 * EXTENT + 3;
    let mut probe = Probe::accept(&target(), PARTIAL, &response(BYTE, total)).unwrap();
    probe.receive(1).unwrap();
    let mut p = Plan::new(probe.finish(true).unwrap(), 9).unwrap();
    let mut pending = Vec::new();
    while let Some(l) = p.lease() {
        deliver(&mut p, &l);
        pending.push(l);
    }
    assert_eq!(pending.len(), WINDOW);
    assert_eq!(p.progress.useful, total - 3);
    assert_eq!(p.progress.durable, 0);
    assert!(!p.retry_attempt());
    for l in pending.iter().rev() {
        assert_eq!(p.frontier, 0);
        assert!(p.lease().is_none());
        assert!(p.durable(l, l.span));
    }
    let last = p.lease().unwrap();
    assert_eq!(last.span.len(), 3);
    commit(&mut p, &last);
    assert!(p.complete());
    // The one-byte capability probe is unrelated to segment coverage.
    assert_eq!(p.progress.consumed, u128::from(total));
}

fn plan(total: u64) -> Plan {
    Plan::new(pin(total), 1).unwrap()
}

fn start(p: &mut Plan, l: &Lease) {
    p.begin(l, &target(), PARTIAL, &response(l.span, p.pin.total))
        .unwrap();
}

fn deliver(p: &mut Plan, l: &Lease) {
    start(p, l);
    assert!(p.receive(l, l.span.start, l.span.len()));
    assert!(p.written(l, l.span));
    assert!(p.finish(l, true));
}

fn commit(p: &mut Plan, l: &Lease) {
    deliver(p, l);
    assert!(p.durable(l, l.span));
}

#[test]
fn empty_one_byte_aligned_and_short_extents() {
    assert!(Plan::new(pin(0), 1).is_none());
    assert!(Plan::new(pin(MAX_LENGTH + 1), 1).is_none());
    for total in [
        1,
        EXTENT - 1,
        EXTENT,
        EXTENT + 1,
        2 * EXTENT,
        2 * EXTENT + 7,
    ] {
        let mut p = plan(total);
        let mut next = 0;
        while let Some(l) = p.lease() {
            assert_eq!(l.span.start, next);
            next = (next + EXTENT).min(total);
            assert_eq!(l.span.end, next);
            commit(&mut p, &l);
        }
        assert_eq!(next, total);
        assert!(p.complete());
        assert_eq!(
            p.progress,
            Progress {
                consumed: u128::from(total),
                useful: total,
                durable: total
            }
        );
    }
}

#[test]
fn concrete_offsets_cross_four_gib_without_allocating_payloads() {
    let total = (1u64 << 32) + 1;
    let mut p = plan(total);
    while let Some(l) = p.lease() {
        commit(&mut p, &l);
        if l.span.end == total {
            assert_eq!(l.span.start, 1u64 << 32);
            assert_eq!(l.span.len(), 1);
        }
    }
    assert!(p.complete());
}

#[test]
fn window_validates_first_last_gap_and_overlap() {
    let target = Span::new(8, 16).unwrap();
    let span = |a, b| Span::new(a, b).unwrap();
    assert!(covers([span(8, 10), span(10, 16)].into_iter(), target));
    assert!(!covers(std::iter::empty(), target));
    for invalid in [
        [span(7, 10), span(10, 16)],
        [span(8, 10), span(10, 15)],
        [span(8, 11), span(10, 16)],
        [span(8, 9), span(10, 16)],
        [span(10, 16), span(8, 10)],
    ] {
        assert!(!covers(invalid.into_iter(), target));
    }
}

#[test]
fn giant_files_and_stalled_frontier_have_fixed_capacity() {
    for total in [100u64 << 30, 1u64 << 40, MAX_LENGTH] {
        let mut p = plan(total);
        let first = p.lease().unwrap();
        let capacity = p.window.capacity();
        assert_eq!(capacity, WINDOW);
        for index in 1..WINDOW {
            let l = p.lease().unwrap();
            assert_eq!(l.span.start, index as u64 * EXTENT);
            assert!(p.lease().is_none());
            commit(&mut p, &l);
            assert_eq!(p.frontier, 0);
            assert_eq!(p.window.len(), WINDOW);
        }
        for _ in 0..1000 {
            assert!(p.lease().is_none());
        }
        assert_eq!(p.window.capacity(), capacity);
        assert_eq!(p.progress.durable, (WINDOW as u64 - 1) * EXTENT);
        commit(&mut p, &first);
        assert_eq!(p.frontier, WINDOW as u64 * EXTENT);
        assert_eq!(p.window.len(), WINDOW);
        assert_eq!(p.window.capacity(), capacity);
        assert_eq!(p.lease().unwrap().span.start, WINDOW as u64 * EXTENT);
        assert!(!p.complete());
    }
}

#[test]
fn reverse_pairs_and_stalled_last_extent() {
    let mut p = plan(34 * EXTENT + 1);
    for _ in 0..17 {
        let a = p.lease().unwrap();
        let b = p.lease().unwrap();
        assert_eq!(a.span.end, b.span.start);
        assert!(b.id > a.id);
        assert!(p.lease().is_none());
        commit(&mut p, &b);
        assert_eq!(p.frontier, a.span.start);
        assert!(!p.durable(&b, b.span));
        commit(&mut p, &a);
    }
    let last = p.lease().unwrap();
    deliver(&mut p, &last);
    assert!(p.lease().is_none());
    assert_eq!(p.progress.useful, p.pin.total);
    assert_eq!(p.progress.durable, p.pin.total - 1);
    assert!(!p.complete());
    assert!(p.durable(&last, last.span));
    assert!(p.complete());
    assert!(!p.durable(&last, last.span));
    assert!(!p.retry_attempt());
}

#[test]
fn ordered_blocks_and_distinct_barriers() {
    let mut p = plan(EXTENT);
    let l = p.lease().unwrap();
    let a = Span::new(0, 256 * 1024).unwrap();
    let b = Span::new(a.end, EXTENT).unwrap();
    assert!(!p.receive(&l, 0, 1));
    assert!(!p.written(&l, a));
    assert!(!p.durable(&l, l.span));
    start(&mut p, &l);
    assert!(
        p.begin(&l, &target(), PARTIAL, &response(l.span, EXTENT))
            .is_err()
    );
    assert!(!p.receive(&l, 1, 1));
    assert!(p.receive(&l, 0, a.len()));
    assert!(!p.receive(&l, 0, a.len()));
    assert!(!p.written(&l, l.span));
    assert!(p.written(&l, a));
    assert!(!p.written(&l, a));
    assert!(!p.written(&l, b));
    assert!(!p.durable(&l, a));
    assert!(p.receive(&l, b.start, b.len()));
    assert!(p.finish(&l, true));
    assert!(!p.finish(&l, true));
    assert!(!p.durable(&l, l.span));
    assert!(p.written(&l, b));
    assert!(!p.durable(&l, b));
    assert!(p.durable(&l, l.span));
    assert_eq!(p.progress.consumed, u128::from(EXTENT));
    assert!(p.complete());
}

#[test]
fn bad_eof_surplus_and_short_bodies_roll_back_only_after_drain() {
    let mut p = plan(16);
    for (bytes, clean) in [(15, true), (16, false), (17, true)] {
        let l = p.lease().unwrap();
        start(&mut p, &l);
        assert_eq!(p.receive(&l, 0, bytes), bytes <= 16);
        if bytes <= 16 {
            assert!(p.written(&l, Span::new(0, bytes).unwrap()));
        }
        assert!(!p.durable(&l, l.span));
        assert!(!p.finish(&l, clean));
        assert!(!p.finish(&l, true));
        assert!(!p.durable(&l, l.span));
        assert!(p.lease().is_none());
        assert!(!p.retry_attempt());
        assert!(p.drained(&l));
        assert_eq!(p.progress.useful, 0);
        assert_eq!(p.progress.durable, 0);
        assert!(p.retry_attempt());
    }
    let l = p.lease().unwrap();
    commit(&mut p, &l);
    assert_eq!(
        p.progress,
        Progress {
            consumed: 64,
            useful: 16,
            durable: 16
        }
    );
}

#[test]
fn revocation_blocks_until_drain_and_never_reuses_live_id() {
    let mut p = plan(50);
    let old = p.lease().unwrap();
    start(&mut p, &old);
    assert!(p.receive(&old, 0, 10));
    assert!(p.written(&old, Span::new(0, 10).unwrap()));
    assert!(!p.drained(&old));
    assert!(p.revoke(&old));
    assert!(!p.revoke(&old));
    assert!(!p.receive(&old, 10, 40));
    assert!(!p.finish(&old, true));
    assert!(p.lease().is_none());
    assert!(p.drained(&old));
    let replacement = p.lease().unwrap();
    assert_ne!(replacement.id, old.id);
    assert_eq!(replacement.span, old.span);
    assert!(!p.drained(&old));
    deliver(&mut p, &replacement);
    assert!(!p.durable(&old, old.span));
    assert!(p.durable(&replacement, replacement.span));
    assert_eq!(
        p.progress,
        Progress {
            consumed: 60,
            useful: 50,
            durable: 50
        }
    );
}

#[test]
fn attempt_epoch_and_resource_ownership_are_independent_guards() {
    let mut p = plan(2 * EXTENT);
    let first = p.lease().unwrap();
    let second = p.lease().unwrap();
    commit(&mut p, &second);
    assert!(p.revoke(&first));
    assert!(p.drained(&first));
    assert!(p.retry_attempt());
    let live = p.lease().unwrap();
    assert_eq!(live.id, first.id);
    assert_ne!(live.attempt, first.attempt);
    let mut stale = live.clone();
    stale.epoch += 1;
    let mut other = Plan::new(pin(2 * EXTENT), 1).unwrap();
    assert!(other.retry_attempt());
    let foreign = other.lease().unwrap();
    for l in [&first, &stale, &foreign] {
        assert!(!p.revoke(l));
        assert!(!p.receive(l, 0, 1));
        assert!(!p.written(l, l.span));
        assert!(!p.finish(l, true));
        assert!(!p.durable(l, l.span));
    }
    assert_eq!(p.progress.durable, EXTENT);
    commit(&mut p, &live);
    assert!(p.complete());
}

#[test]
fn counters_fail_closed_on_identifier_exhaustion() {
    let mut p = plan(1);
    p.last_id = u64::MAX;
    assert!(p.lease().is_none());
    p.attempt = u64::MAX;
    assert!(!p.retry_attempt());
    assert!(!p.complete());
}

#[test]
fn changed_resource_stops_siblings_and_protects_durable_bytes() {
    let mut p = plan(3 * EXTENT);
    let first = p.lease().unwrap();
    commit(&mut p, &first);
    let a = p.lease().unwrap();
    let b = p.lease().unwrap();
    deliver(&mut p, &a);
    let wrong = response(b.span, p.pin.total + 1);
    assert_eq!(
        p.begin(&b, &target(), PARTIAL, &wrong),
        Err(Failure::ResourceChanged)
    );
    assert!(!p.durable(&a, a.span));
    assert!(p.drained(&a));
    assert!(p.drained(&b));
    assert!(!p.retry_attempt());
    assert!(p.lease().is_none());
    assert_eq!(p.progress.durable, EXTENT);
    assert_eq!(p.progress.useful, EXTENT);
    assert!(!p.complete());
}

#[test]
fn shuffled_small_schedules_match_independent_byte_oracle() {
    // One byte per position in the test oracle only. No production interval
    // arithmetic or window logic is used to infer expected byte counts.
    let mut seed = 0xD123_4567_89AB_CDEF_u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..64 {
        let total = 1 + random() % 800;
        let mut p = Plan::with_extent(pin(total), 7, 1 + random() % 13).unwrap();
        let mut proof = vec![false; total as usize];
        let mut consumed = 0u128;
        let mut pending = Vec::new();
        let mut attempts = 0;
        while !p.complete() {
            while let Some(l) = p.lease() {
                assert!(
                    pending
                        .iter()
                        .all(|other: &Lease| l.span.end <= other.span.start
                            || l.span.start >= other.span.end)
                );
                pending.push(l);
            }
            assert!((1..=2).contains(&pending.len()));
            let index = random() as usize % pending.len();
            let l = pending.swap_remove(index);
            let bytes = &mut proof[l.span.start as usize..l.span.end as usize];
            assert!(bytes.iter().all(|x| !x));
            start(&mut p, &l);
            let fail = random().is_multiple_of(5);
            let length = if fail {
                1 + random() % l.span.len()
            } else {
                l.span.len()
            };
            assert!(p.receive(&l, l.span.start, length));
            consumed += u128::from(length);
            let block = Span::from_len(l.span.start, length).unwrap();
            assert!(p.written(&l, block));
            assert!(!p.written(&l, block));
            if fail {
                assert!(p.revoke(&l));
                assert!(p.drained(&l));
            } else {
                assert!(p.finish(&l, true));
                assert!(p.durable(&l, l.span));
                bytes.fill(true);
            }
            assert!(!p.durable(&l, l.span));
            let known = proof.iter().filter(|x| **x).count() as u64;
            assert_eq!(
                p.progress,
                Progress {
                    consumed,
                    useful: known,
                    durable: known
                }
            );
            assert_eq!(p.complete(), known == total);
            assert!(p.window.len() <= WINDOW);
            assert_eq!(p.window.capacity(), WINDOW);
            attempts += 1;
            assert!(attempts < 5000);
        }
        assert!(proof.iter().all(|x| *x));
    }
}
