use super::*;

fn feed(p: &mut Policy, lane: usize, delay: u64, service: u64) -> usize {
    p.observe(
        lane,
        Sample {
            headers: Duration::from_millis(delay),
            service: Duration::from_millis(service),
            bytes: EXTENT,
        },
    );
    p.choose(lane, 4, false)
}

#[test]
fn fast_or_delayed_traffic_overrules_a_misleading_probe() {
    for (initial, delay, expected) in [(1, 1, 1), (4, 100, 4), (4, 1, 1), (1, 100, 4)] {
        let mut p = Policy::new(32 * EXTENT, initial);
        assert_eq!(feed(&mut p, 0, delay, 25), initial);
        for i in 1..20 {
            assert_eq!(feed(&mut p, i % 2, delay, 25), expected);
        }
    }
}

#[test]
fn sustained_changes_reverse_direction_without_chasing_paired_spikes() {
    let mut p = Policy::new(32 * EXTENT, 1);
    for d in [100, 2, 100, 2, 100, 2, 2, 100, 30] {
        assert_eq!(feed(&mut p, 0, d, 20), 1);
    }
    assert_eq!(feed(&mut p, 0, 100, 20), 1);
    assert_eq!(feed(&mut p, 1, 100, 20), 4);
    for d in [1, 1, 100, 100, 1, 1, 100, 100, 1, 1] {
        assert_eq!(feed(&mut p, 0, d, 20), 4);
    }
    assert_eq!(feed(&mut p, 1, 1, 20), 1);
    for d in [100, 100] {
        assert_eq!(feed(&mut p, 0, d, 20), 1);
    }
    assert_eq!(feed(&mut p, 1, 100, 20), 4);
}

#[test]
fn respect_file_ceiling_tail_and_live_bandwidth_limit() {
    for (pieces, cap) in [(8, 1), (16, 2), (31, 2), (32, 4), (1024, 4)] {
        let mut p = Policy::new(pieces * EXTENT, 1);
        for i in 0..10 {
            feed(&mut p, i % 2, 100, 45);
            assert_eq!(p.choose(i % 2, 32, true), 1);
        }
        for (remaining, max) in [(1, 1), (2, 2), (3, 2), (4, 4), (32, 4)] {
            assert_eq!(p.choose(0, remaining, false), max.min(cap));
        }
    }
}

#[test]
fn uneven_readers_and_expensive_writes_suppress_long_assignments() {
    let mut p = Policy::new(128 * EXTENT, 4);
    feed(&mut p, 0, 100, 50);
    feed(&mut p, 1, 100, 1000);
    assert_eq!(p.choose(1, 4, false), 1);
    assert_eq!(p.choose(0, 4, false), 4);
    for i in 0..32 {
        feed(&mut p, i % 2, 100, 1200);
    }
    assert_eq!(p.choose(0, 4, false), 1);
    assert_eq!(p.choose(1, 4, false), 1);
}

#[test]
fn service_time_is_normalized_and_short_tails_are_not_samples() {
    let mut p = Policy::new(32 * EXTENT, 1);
    feed(&mut p, 0, 40, 80);
    p.observe(
        0,
        Sample {
            headers: Duration::from_millis(40),
            service: Duration::from_millis(160),
            bytes: 4 * EXTENT,
        },
    );
    assert_eq!(p.cost_us[0], 70_000);
    assert_eq!(p.choose(0, 4, false), 4);
    p.observe(
        0,
        Sample {
            headers: Duration::ZERO,
            service: Duration::MAX,
            bytes: 17,
        },
    );
    assert_eq!(p.cost_us[0], 70_000);
}

#[test]
fn extreme_durations_keep_decisions_bounded() {
    let mut p = Policy::new(32 * EXTENT, 1);
    for i in 0..1000 {
        let d = if i % 2 == 0 {
            Duration::MAX
        } else {
            Duration::ZERO
        };
        p.observe(
            i % 2,
            Sample {
                headers: d,
                service: d,
                bytes: EXTENT,
            },
        );
        assert!(matches!(p.choose(i % 2, 4, false), 1 | 2 | 4));
    }
}
