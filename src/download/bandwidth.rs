//! Payload accounting. A reader holds at most one Reqwest frame and asks for
//! credit only for bytes actually present. No permits survive an await.
use super::{
    Change, Library, Status,
    allocation::{Allocation, Priority},
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;

#[derive(Default, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Limit {
    #[default]
    Unlimited,
    Rate(std::num::NonZeroU64),
}
impl Limit {
    pub const PRESETS: [u64; 8] = [
        0, 128000, 256000, 512000, 1000000, 2000000, 5000000, 10000000,
    ];
    pub fn stored(n: u64) -> Self {
        std::num::NonZeroU64::new(n)
            .filter(|v| v.get() <= i64::MAX as u64)
            .map_or(Self::Unlimited, Self::Rate)
    }
    pub fn bytes(self) -> u64 {
        match self {
            Self::Unlimited => 0,
            Self::Rate(n) => n.get(),
        }
    }
    pub fn parse(text: &str, mb: bool) -> Result<Self, &'static str> {
        const INVALID: &str = "Enter a positive number using digits and a decimal point.";
        const RANGE: &str = "That speed is too large.";
        let (whole, decimal) = match text.trim().split_once('.') {
            Some((_, "")) => return Err(INVALID),
            Some(pair) => pair,
            None => (text.trim(), ""),
        };
        if whole.is_empty()
            || !whole
                .bytes()
                .chain(decimal.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err(INVALID);
        }
        if decimal.len() > 3 {
            return Err("Use up to three decimal places.");
        }
        let fraction = decimal
            .bytes()
            .fold(0u64, |a, b| a * 10 + u64::from(b - b'0'))
            * 10u64.pow(3 - decimal.len() as u32);
        let n = whole
            .parse::<u64>()
            .map_err(|_| RANGE)?
            .checked_mul(1000)
            .and_then(|v| v.checked_add(fraction))
            .and_then(|v| v.checked_mul(if mb { 1000 } else { 1 }))
            .ok_or(RANGE)?;
        if n == 0 {
            return Err("Choose Unlimited or enter a speed above zero.");
        }
        let limit = Self::stored(n);
        if limit == Self::Unlimited {
            Err(RANGE)
        } else {
            Ok(limit)
        }
    }
    pub fn display_parts(self) -> (String, bool) {
        let n = self.bytes();
        let mb = n >= 1000000 && n.is_multiple_of(1000);
        let value = if mb { n / 1000 } else { n };
        let formatted = format!("{}.{:03}", value / 1000, value % 1000);
        (
            formatted
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_string(),
            mb,
        )
    }
    pub fn label(self) -> String {
        if self == Self::Unlimited {
            return "Unlimited".into();
        }
        let (v, mb) = self.display_parts();
        format!("{v} {}", if mb { "MB/s" } else { "KB/s" })
    }
}

// Fixed point in billionths of a byte. Clamp idle credit to 100 ms (or
// one byte for sub-10 B/s limits). A changed rate starts with no credit.
const SCALE: u128 = 1_000_000_000;
struct Bucket {
    rate: u64,
    credit: u128,
    last: Instant,
}
impl Bucket {
    fn new(rate: u64, now: Instant) -> Self {
        Self {
            rate,
            credit: 0,
            last: now,
        }
    }
    fn available(&mut self, now: Instant) -> usize {
        let elapsed = now
            .saturating_duration_since(self.last)
            .as_nanos()
            .min(2 * SCALE);
        self.last = now;
        // At single-byte rates, allow a fractional carry for up to 31.25 ms
        // of late wakeup. Still never make two whole bytes available below
        // 20 B/s. Without carry, every late wake permanently loses time.
        let per_second = u128::from(self.rate) * SCALE;
        let capacity = (per_second / 10).max(SCALE + per_second / 32);
        self.credit = (self.credit + elapsed * u128::from(self.rate)).min(capacity);
        // At high rates even a single poll can replenish several bytes.
        // Batch tiny refills instead of spinning on immediately-ready reads.
        // This threshold is for bucket credit only, never the frame length.
        let whole = (self.credit / SCALE) as usize;
        if whole < (self.rate / 2000).min(8192) as usize {
            0
        } else {
            whole
        }
    }
    fn delay(&self) -> Duration {
        // Batch timer wakes, preserving fractional credit and timer overshoot.
        let target = (self.rate / 50).clamp(1, 256 * 1024);
        Duration::from_nanos(
            (u128::from(target) * SCALE - self.credit).div_ceil(self.rate.into()) as u64,
        )
    }
}

#[derive(Default)]
struct Gate {
    global: Option<Bucket>,
    files: HashMap<u64, Bucket>,
    allocation: Allocation,
    #[cfg(test)]
    totals: HashMap<u64, (u64, u64)>,
}
enum Step {
    Grant(usize),
    Sleep(Duration),
    Wait,
}
impl Gate {
    fn request(&mut self, id: u64, who: &Arc<Notify>, max: usize, now: Instant) -> Step {
        let mut n = max;
        if let Some(file) = self.files.get_mut(&id) {
            n = n.min(file.available(now));
            if n == 0 {
                let delay = file.delay();
                self.allocation.leave(who);
                return Step::Sleep(delay);
            }
        }
        if let Some(global) = self.global.as_mut() {
            if !self.allocation.eligible(id, who, global.rate) {
                return Step::Wait;
            }
            let available = global.available(now);
            if available == 0 {
                return Step::Sleep(global.delay());
            }
            n = self
                .allocation
                .grant(id, who, global.rate, n.min(available));
            global.credit -= n as u128 * SCALE;
            #[cfg(test)]
            {
                let counts = self.totals.entry(id).or_default();
                counts.0 += n as u64;
                counts.1 += 1;
            }
        }
        if let Some(file) = self.files.get_mut(&id) {
            file.credit -= n as u128 * SCALE;
        }
        Step::Grant(n)
    }
}

#[derive(Default)]
struct Pool {
    gate: Mutex<Gate>,
    global: AtomicBool,
    changed: Notify,
}
#[derive(Default)]
pub(super) struct Bandwidth {
    pool: Arc<Pool>,
    // Only configured files and live attempts need an individual flag.
    flags: HashMap<u64, Arc<AtomicBool>>,
}
impl Bandwidth {
    pub fn get(&self, id: u64) -> Limit {
        if id != 0 && !self.flags.contains_key(&id) {
            return Limit::Unlimited;
        }
        let g = self.pool.gate.lock().unwrap();
        let bucket = if id == 0 {
            g.global.as_ref()
        } else {
            g.files.get(&id)
        };
        bucket.map_or(Limit::Unlimited, |b| Limit::stored(b.rate))
    }
    pub fn set(&mut self, id: u64, limit: Limit) {
        let mut g = self.pool.gate.lock().unwrap();
        let entry = match limit {
            Limit::Unlimited => None,
            Limit::Rate(n) => Some(Bucket::new(n.get(), Instant::now())),
        };
        if id == 0 {
            self.pool.global.store(entry.is_some(), Ordering::Release);
            g.global = entry;
            g.allocation.reset();
        } else {
            let flag = self.flags.entry(id).or_default();
            flag.store(entry.is_some(), Ordering::Release);
            if let Some(b) = entry {
                g.files.insert(id, b);
            } else {
                g.files.remove(&id);
            }
        }
        drop(g);
        self.pool.changed.notify_waiters();
    }
    // Only for permanently deleted records. An attempt owns its flag until
    // Flow::drop unregisters its account and leaves any pending turn.
    pub(super) fn retire(&mut self, ids: &[u64]) {
        if self.flags.is_empty() || ids.is_empty() {
            return;
        }
        let mut gate = self.pool.gate.lock().unwrap();
        for &id in ids {
            if id != 0
                && self
                    .flags
                    .get(&id)
                    .is_some_and(|flag| Arc::strong_count(flag) == 1)
            {
                self.flags.remove(&id);
                gate.files.remove(&id);
                #[cfg(test)]
                gate.totals.remove(&id);
            }
        }
        // Return large sparse tables after a clear, keeping room for reuse.
        if ids.len() > 1 {
            if gate.files.capacity() >= 1024 && gate.files.len() < gate.files.capacity() / 4 {
                gate.files.shrink_to(64);
            }
            drop(gate);
            if self.flags.capacity() >= 1024 && self.flags.len() < self.flags.capacity() / 4 {
                self.flags.shrink_to(64);
            }
        }
    }
    fn change_priority(&self, id: u64, priority: Priority) {
        self.pool
            .gate
            .lock()
            .unwrap()
            .allocation
            .change(id, priority);
        self.pool.changed.notify_waiters();
    }
    pub fn flow(&mut self, id: u64, priority: Priority) -> Flow {
        self.pool
            .gate
            .lock()
            .unwrap()
            .allocation
            .register(id, priority);
        self.flags
            .retain(|_, v| Arc::strong_count(v) > 1 || v.load(Ordering::Relaxed));
        Flow {
            id,
            pool: self.pool.clone(),
            limited: self.flags.entry(id).or_default().clone(),
            turn: Arc::new(Notify::new()),
        }
    }
}

pub(super) struct Flow {
    id: u64,
    pool: Arc<Pool>,
    limited: Arc<AtomicBool>,
    turn: Arc<Notify>,
}
impl Flow {
    // Test-only advisory snapshot. Never grants credit or adds a waiter.
    #[cfg(test)]
    pub(super) fn ceiling(&self) -> Option<u64> {
        if self.unlimited() {
            return None;
        }
        let gate = self.pool.gate.lock().unwrap();
        gate.global
            .iter()
            .chain(gate.files.get(&self.id))
            .map(|b| b.rate)
            .min()
    }

    pub(super) fn unlimited(&self) -> bool {
        !(self.pool.global.load(Ordering::Acquire) || self.limited.load(Ordering::Acquire))
    }

    pub async fn take(&self, max: usize) -> usize {
        loop {
            if max == 0 || self.unlimited() {
                return max;
            }
            let changed = self.pool.changed.notified();
            let step =
                self.pool
                    .gate
                    .lock()
                    .unwrap()
                    .request(self.id, &self.turn, max, Instant::now());
            match step {
                Step::Grant(n) => return n,
                Step::Wait => tokio::select! {_=changed=>{},_=self.turn.notified()=>{}},
                Step::Sleep(d) => tokio::select! {_=changed=>{},_=tokio::time::sleep(d)=>{}},
            }
        }
    }
    pub fn priority(&self) -> Priority {
        self.pool.gate.lock().unwrap().allocation.priority(self.id)
    }
    pub fn release(&self) {
        self.pool
            .gate
            .lock()
            .unwrap()
            .allocation
            .suspend(self.id, &self.turn);
    }
}
impl Drop for Flow {
    fn drop(&mut self) {
        self.pool
            .gate
            .lock()
            .unwrap()
            .allocation
            .unregister(self.id, &self.turn);
    }
}

impl Library {
    #[cfg(test)]
    pub(crate) fn bandwidth_entries(&self) -> (usize, usize) {
        let bw = &self.engine.bandwidth;
        (bw.flags.len(), bw.pool.gate.lock().unwrap().files.len())
    }
    #[cfg(test)]
    pub fn rate_totals(&self) -> (Instant, Vec<(u64, u64)>) {
        let g = self.engine.bandwidth.pool.gate.lock().unwrap();
        (
            Instant::now(),
            (1..=self.records.len() as u64)
                .map(|id| g.totals.get(&id).copied().unwrap_or_default())
                .collect(),
        )
    }
    pub fn set_priority(&mut self, id: u64, priority: Priority) -> bool {
        let Some(record) = self
            .records
            .iter_mut()
            .find(|r| r.id == id && r.current.status.configurable())
        else {
            return false;
        };
        if record.priority == priority {
            return true;
        }
        if let Some(j) = &mut self.journal {
            if !j.accepting_edits() {
                return false;
            }
            j.push(Change::Priority(id, priority));
        }
        record.priority = priority;
        if record.current.status.active() {
            self.engine.bandwidth.change_priority(id, priority);
        }
        true
    }
    // ID zero is reserved for the shared budget. Download IDs start at one.
    pub fn speed_limit(&self, id: u64) -> Limit {
        self.engine.bandwidth.get(id)
    }
    pub fn set_speed_limit(&mut self, id: u64, value: Limit) -> bool {
        if id != 0
            && !self.records.iter().any(|r| {
                r.id == id
                    && (r.current.status.active()
                        || matches!(
                            r.current.status,
                            Status::Queued
                                | Status::Paused(_)
                                | Status::Saving
                                | Status::Failed(_)
                                | Status::Cancelled
                        ))
            })
        {
            return false;
        }
        if self.speed_limit(id) == value {
            return true;
        }
        if let Some(j) = &mut self.journal {
            if !j.accepting_edits() {
                return false;
            }
            j.push(Change::Speed(id, value));
        }
        self.engine.bandwidth.set(id, value);
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retirement_preserves_live_readers_and_releases_the_last_waiter() {
        let mut bw = Bandwidth::default();
        let cap = Limit::stored(500);
        bw.set(0, cap);
        bw.set(1, cap);
        let flow = bw.flow(1, Priority::High);
        let turn = Arc::downgrade(&flow.turn);
        let flag = Arc::downgrade(&flow.limited);
        {
            let mut gate = bw.pool.gate.lock().unwrap();
            assert!(gate.allocation.eligible(1, &flow.turn, 500));
        }
        bw.retire(&[0, 1, 2]);
        assert!(Arc::ptr_eq(&flow.limited, &bw.flags[&1]));
        assert_eq!(bw.get(1), cap);
        assert_eq!(flow.priority(), Priority::High);
        drop(flow);
        assert!(turn.upgrade().is_none());
        bw.retire(&[1]);
        bw.retire(&[1]);
        assert!(flag.upgrade().is_none());
        assert_eq!(bw.get(0), cap);
        let gate = bw.pool.gate.lock().unwrap();
        assert!(bw.flags.is_empty() && gate.files.is_empty());
        assert_eq!(gate.allocation.next_id(), None);
        assert_eq!(gate.allocation.priority(1), Priority::Normal);
    }

    #[test]
    fn decimal_units_are_exact_and_round_trip() {
        assert_eq!(Limit::parse(" 1.125 ", true).unwrap().bytes(), 1_125_000);
        assert_eq!(Limit::parse("0.001", false).unwrap().bytes(), 1);
        for rate in Limit::PRESETS
            .into_iter()
            .skip(1)
            .chain([1, 2000123, i64::MAX as u64])
        {
            let limit = Limit::stored(rate);
            let (text, mb) = limit.display_parts();
            assert_eq!(Limit::parse(&text, mb), Ok(limit));
        }
    }
    #[test]
    fn rejects_ambiguous_or_overflowing_rates() {
        for input in [
            "",
            "-2",
            "+1",
            "0",
            "1.",
            "NaN",
            "1e2",
            ".",
            "0.000",
            "1.0001",
            "1,2",
            "18446744073709551616",
            "9223372036854775.808",
        ] {
            assert!(Limit::parse(input, false).is_err(), "{input}");
        }
        assert!(Limit::parse("9223372036854.776", true).is_err());
    }
    #[test]
    fn partial_frames_spend_only_delivered_bytes_and_idle_credit_is_bounded() {
        let t = Instant::now();
        let mut g = Gate {
            global: Some(Bucket::new(1000, t)),
            ..Default::default()
        };
        g.allocation.register(1, Priority::Normal);
        g.allocation.register(2, Priority::Normal);
        let a = Arc::default();
        g.files.insert(1, Bucket::new(400, t));
        let later = t + Duration::from_secs(30);
        assert!(matches!(g.request(1, &a, 3, later), Step::Grant(3)));
        assert!(matches!(g.request(1, &a, 900, later), Step::Grant(37)));
        assert!(matches!(g.request(1, &a, 500, later), Step::Sleep(_)));
        assert!(matches!(g.request(2, &a, 500, later), Step::Grant(60)));
        assert!(matches!(g.request(2, &a, 1, later), Step::Sleep(_)));
    }
    #[test]
    fn fifo_rotates_even_at_one_byte_per_second() {
        let mut t = Instant::now();
        let mut g = Gate {
            global: Some(Bucket::new(1, t)),
            ..Default::default()
        };
        let readers: [Arc<Notify>; 5] = Default::default();
        for (i, r) in readers.iter().enumerate() {
            g.allocation.register(i as u64 + 1, Priority::Normal);
            g.request(i as u64 + 1, r, 100, t);
        }
        for n in 0..20 {
            t += Duration::from_secs(1);
            let i = n % 5;
            assert!(matches!(
                g.request(((i + 1) % 5 + 1) as u64, &readers[(i + 1) % 5], 100, t),
                Step::Wait
            ));
            assert!(matches!(
                g.request(i as u64 + 1, &readers[i], 100, t),
                Step::Grant(1)
            ));
            g.request(i as u64 + 1, &readers[i], 100, t);
        }
        g.allocation.leave(&readers[0]);
        assert_eq!(g.allocation.next_id(), Some(2));
    }
    #[test]
    fn live_rate_reset_and_unlimited_wake() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async{
            let mut b=Bandwidth::default();
            let flow=b.flow(1, Priority::Normal);
            assert_eq!(flow.take(65536).await,65536);
            b.set(0,Limit::stored(10000000));
            b.pool.gate.lock().unwrap().global.as_mut().unwrap().credit=100000*SCALE;
            b.set(0,Limit::stored(1));
            let read=flow.take(65536);
            tokio::pin!(read);
            tokio::select!{biased;_= &mut read=>panic!("old credit survived"),_=std::future::ready(())=>{}}
            b.set(0,Limit::Unlimited);
            assert_eq!(tokio::time::timeout(Duration::from_millis(400),read).await.unwrap(),65536);
        });
    }
}

#[cfg(test)]
mod allocation_tests {
    use super::*;
    use Priority::{High, Low, Normal};

    // Simulate continuously backlogged readers. Virtual time advances only
    // here, independently of Windows timer precision.
    struct Simulation {
        gate: Gate,
        turns: Vec<Arc<Notify>>,
        now: Instant,
        rate: u64,
        bytes: Vec<u64>,
    }
    impl Simulation {
        fn new(rate: u64, priorities: &[Priority]) -> Self {
            let now = Instant::now();
            let mut gate = Gate {
                global: Some(Bucket::new(rate, now)),
                ..Default::default()
            };
            for (i, p) in priorities.iter().enumerate() {
                gate.allocation.register(i as u64 + 1, *p);
            }
            Self {
                gate,
                rate,
                now,
                turns: (0..priorities.len()).map(|_| Arc::default()).collect(),
                bytes: vec![0; priorities.len()],
            }
        }
        fn run(&mut self, seconds: u64, demand: &[usize]) {
            let mut spent = 0;
            for tick in 1..=seconds * 50 {
                self.now += Duration::from_millis(20);
                for &i in demand {
                    self.gate
                        .allocation
                        .eligible(i as u64 + 1, &self.turns[i], self.rate);
                }
                while let Some(id) = self.gate.allocation.next_id() {
                    let i = id as usize - 1;
                    match self.gate.request(id, &self.turns[i], 65536, self.now) {
                        Step::Grant(n) => {
                            assert!(n > 0);
                            self.bytes[i] += n as u64;
                            spent += n as u64;
                            assert!(spent <= self.rate * tick / 50);
                            self.gate.allocation.eligible(id, &self.turns[i], self.rate);
                        }
                        Step::Sleep(d) => {
                            assert!(!d.is_zero());
                            if self.gate.allocation.next_id() == Some(id) {
                                break;
                            }
                        }
                        Step::Wait => panic!("selected reader did not make progress"),
                    }
                }
            }
        }
    }
    #[test]
    fn weighted_and_equal_shares_with_a_hard_aggregate_ceiling() {
        for (priorities, rate, expected) in [
            ([High, Normal, Low], 14, [8, 4, 2]),
            ([High, High, High], 12, [4, 4, 4]),
            ([Normal; 3], 6, [2, 2, 2]),
        ] {
            let mut s = Simulation::new(rate * 1_000_000, &priorities);
            s.run(10, &[0, 1, 2]);
            for (n, want) in s.bytes.iter().zip(expected) {
                assert!(n.abs_diff(want * 10_000_000) < 100_000, "{n}");
            }
        }
    }
    #[test]
    fn capped_and_absent_readers_do_not_hold_a_share() {
        let mut s = Simulation::new(14_000_000, &[High, Normal, Low]);
        s.gate.files.insert(1, Bucket::new(2_000_000, s.now));
        s.run(10, &[0, 1, 2]);
        assert_eq!(s.bytes[0], 20_000_000);
        assert!(s.bytes[1].abs_diff(80_000_000) < 100_000);
        assert!(s.bytes[2].abs_diff(40_000_000) < 100_000);
        s.gate.allocation.suspend(1, &s.turns[0]);
        s.bytes.fill(0);
        s.run(6, &[1, 2]);
        assert_eq!(s.bytes[0], 0);
        assert!(s.bytes[1].abs_diff(56_000_000) < 100_000);
        assert!(s.bytes[2].abs_diff(28_000_000) < 100_000);
    }
    #[test]
    fn sum_of_individual_caps_can_be_lower_than_shared_budget() {
        let mut s = Simulation::new(10_000_000, &[High, Low]);
        for id in 1..=2 {
            s.gate.files.insert(id, Bucket::new(1_000_000, s.now));
        }
        s.run(3, &[0, 1]);
        assert_eq!(s.bytes, [3_000_000; 2]);
    }
    #[test]
    fn fractional_turns_do_not_starve_low_readers() {
        for levels in [
            [High, Low, Low, Low, Low, Low, Low, Low],
            [High, High, High, High, High, High, High, Low],
        ] {
            let mut s = Simulation::new(1, &levels);
            let cycle = levels.iter().map(|p| u64::from(p.weight())).sum::<u64>();
            s.run(cycle * 3, &[0, 1, 2, 3, 4, 5, 6, 7]);
            assert_eq!(s.bytes, levels.map(|p| 3 * u64::from(p.weight())));
        }
    }
    #[test]
    fn late_timers_keep_fractions_without_extra_whole_byte_bursts() {
        let start = Instant::now();
        for rate in [1, 7, 10, 12] {
            let mut now = start;
            let mut b = Bucket::new(rate, now);
            for _ in 0..rate * 10 {
                now += b.delay() + Duration::from_millis(12);
                assert_eq!(b.available(now), 1);
                b.credit -= SCALE;
            }
            assert!(now - start <= Duration::from_millis(10013));
            assert_eq!(b.available(now + Duration::from_secs(60)), 1);
        }
    }

    #[test]
    fn tiny_refills_wait_instead_of_spinning_and_small_frames_are_not_padded() {
        let t = Instant::now();
        let mut gate = Gate {
            global: Some(Bucket::new(14_000_000, t)),
            ..Default::default()
        };
        gate.allocation.register(1, High);
        let r = Arc::default();
        assert!(
            matches!(gate.request(1,&r,65536,t+Duration::from_micros(1)),Step::Sleep(d) if d>Duration::from_millis(10))
        );
        assert!(matches!(
            gate.request(1, &r, 3, t + Duration::from_millis(20)),
            Step::Grant(3)
        ));
        assert_eq!(gate.global.unwrap().credit, (280000 - 3) * SCALE);
    }

    #[test]
    fn unlimited_skips_scheduling_but_not_file_limits() {
        let t = Instant::now();
        let mut gate = Gate::default();
        let reader = Arc::default();
        gate.allocation.register(1, Low);
        assert!(matches!(
            gate.request(1, &reader, 65536, t),
            Step::Grant(65536)
        ));
        gate.files.insert(1, Bucket::new(1000, t));
        assert!(matches!(
            gate.request(1, &reader, 65536, t + Duration::from_millis(10)),
            Step::Grant(10)
        ));
        assert!(gate.allocation.next_id().is_none());
    }
}
