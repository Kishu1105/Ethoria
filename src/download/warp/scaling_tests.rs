use super::super::{Admission, Policy, Url};
use super::*;
const ZERO: Duration = Duration::ZERO;

fn point(ms: u64, pieces: u64) -> Point {
    Point {
        wall: Duration::from_millis(ms),
        written: ZERO,
        durable: pieces * EXTENT,
        useful: pieces * EXTENT,
        remaining: 64 * EXTENT,
        limited: false,
    }
}
fn sample(service: u64) -> Sample {
    Sample {
        headers: ZERO,
        service: Duration::from_millis(service),
        bytes: EXTENT,
    }
}
fn trial() -> Controller {
    let mut c = Controller::default();
    c.finish(0, &sample(100), point(100, 1));
    assert!(c.wants_peer(point(100, 1), ZERO));
    c.admission(point(100, 1), true);
    c
}

#[test]
fn keep_useful_pair_and_require_two_bad_windows_to_retire() {
    let mut c = trial();
    for (end, pieces, expected) in [
        (300, 5, State::Pair),
        (700, 9, State::Pair),
        (1100, 13, State::Cooling),
    ] {
        c.finish(1, &sample(100), point(end - 10, pieces - 1));
        c.finish(0, &sample(100), point(end, pieces));
        assert_eq!(c.state, expected);
    }
    assert!(!c.wants_peer(point(1100, 13), ZERO));
}

#[test]
fn shared_ceiling_retires_and_retests_only_on_sustained_material_change() {
    let mut c = trial();
    c.finish(0, &sample(200), point(300, 2));
    c.finish(1, &sample(200), point(500, 5));
    assert_eq!(c.state, State::Cooling);
    c.finish(0, &sample(50), point(600, 7));
    c.finish(0, &sample(100), point(1000, 10));
    assert_eq!(c.state, State::Cooling);
    c.finish(0, &sample(50), point(1200, 12));
    assert!(c.wants_peer(point(1200, 12), ZERO));
    c.admission(point(1200, 12), true);
    c.finish(0, &sample(100), point(1300, 13));
    c.finish(1, &sample(100), point(1400, 16));
    c.finish(0, &sample(200), point(2400, 22));
    assert!(!c.wants_peer(point(2400, 22), ZERO));
}

#[test]
fn local_cap_storage_and_tail_do_not_justify_an_extra_lease() {
    let mut c = trial();
    let mut at = point(300, 3);
    at.limited = true;
    c.finish(1, &sample(200), at);
    assert!(!c.wants_peer(at, ZERO));
    at.limited = false;
    at.written = Duration::from_millis(300);
    at.wall += Duration::from_millis(320);
    c.finish(0, &sample(320), at);
    assert_eq!(c.state, State::Cooling);
    let mut solo = Controller::default();
    solo.finish(0, &sample(100), point(100, 1));
    at.remaining = 3 * EXTENT;
    assert!(!solo.wants_peer(at, ZERO));
    at.remaining = 5 * EXTENT;
    assert!(!solo.wants_peer(at, Duration::from_millis(300)));
}

#[test]
fn unequal_cost_and_request_size_do_not_double_count_peer_bytes() {
    let mut c = trial();
    let mut size = Policy::new(64 * EXTENT, 4);
    let mut grouped = sample(250);
    grouped.bytes = 4 * EXTENT;
    c.finish(1, &sample(600), point(400, 2));
    c.finish(0, &grouped, point(530, 6));
    size.observe(0, grouped);
    size.observe(1, sample(600));
    assert_eq!(size.choose(1, 4, false), 1);
    assert_eq!(c.state, State::Cooling);
}

#[test]
fn admission_leaves_a_primary_share_and_releases_unused_tickets() {
    let a = Admission::default();
    let url = Url::parse("http://127.0.0.1/file").unwrap();
    let held = a.global.clone().try_acquire_many_owned(15).unwrap();
    assert!(a.spare(&url, false).is_none());
    drop(held);
    let first = a.spare(&url, true).unwrap();
    assert!(a.spare(&url, true).is_none());
    let second = a.spare(&url, false).unwrap();
    assert!(a.spare(&url, false).is_none());
    drop((first, second));
    assert_eq!(a.global.available_permits(), 16);
    assert!(a.spare(&url, true).is_some());
}

#[test]
fn provisional_prefix_cannot_be_credited_to_the_paired_window() {
    let mut c = Controller::default();
    let mut at = point(50, 0);
    at.useful = EXTENT / 2;
    c.prefix(Duration::from_millis(50), at);
    c.admission(at, true);
    c.finish(1, &sample(200), point(400, 2));
    c.finish(0, &sample(200), point(600, 4));
    assert_eq!(c.state, State::Trial);
    let next = Controller::default();
    assert!(!next.wants_peer(point(700, 4), ZERO));
}

#[test]
fn busy_writer_does_not_override_a_measured_gain() {
    let mut c = trial();
    c.finish(1, &sample(90), point(160, 3));
    let mut early = point(180, 5);
    early.written = Duration::from_millis(72);
    c.finish(0, &sample(80), early);
    assert_eq!(c.state, State::Trial);
    let mut at = point(300, 9);
    at.written = Duration::from_millis(170);
    c.finish(0, &sample(90), at);
    assert_eq!(c.state, State::Pair);
}
