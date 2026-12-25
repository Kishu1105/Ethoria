//! Payload accounting. A reader holds at most one Reqwest frame and asks for
//! credit only for bytes actually present. No permits survive an await.
use super::{Change, Library, Status};
use std::{
    collections::{HashMap, VecDeque},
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
            .min(SCALE);
        self.last = now;
        self.credit = (self.credit + elapsed * u128::from(self.rate))
            .min((u128::from(self.rate) * SCALE / 10).max(SCALE));
        (self.credit / SCALE) as usize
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
    ready: VecDeque<Arc<Notify>>,
}
enum Step {
    Grant(usize),
    Sleep(Duration),
    Wait,
}
impl Gate {
    fn leave(&mut self, who: &Arc<Notify>) {
        if let Some(i) = self.ready.iter().position(|p| Arc::ptr_eq(p, who)) {
            self.ready.remove(i);
            if i == 0
                && let Some(next) = self.ready.front()
            {
                next.notify_one();
            }
        }
    }
    fn request(&mut self, id: u64, who: &Arc<Notify>, max: usize, now: Instant) -> Step {
        let mut n = max;
        if let Some(file) = self.files.get_mut(&id) {
            n = n.min(file.available(now));
            if n == 0 {
                let delay = file.delay();
                self.leave(who);
                return Step::Sleep(delay);
            }
        }
        if let Some(global) = self.global.as_mut() {
            if !self.ready.iter().any(|p| Arc::ptr_eq(p, who)) {
                self.ready.push_back(who.clone());
            }
            if !Arc::ptr_eq(&self.ready[0], who) {
                return Step::Wait;
            }
            let available = global.available(now);
            if available == 0 {
                return Step::Sleep(global.delay());
            }
            // Rotate after each grant. Only the head sets a shared-rate timer.
            let share = available
                .div_ceil(self.ready.len())
                .max((global.rate / 1000) as usize);
            n = n.min(available).min(share);
            global.credit -= n as u128 * SCALE;
            self.leave(who);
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
            if g.global.is_none() {
                g.ready.clear()
            }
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
    pub fn flow(&mut self, id: u64) -> Flow {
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
    pub async fn take(&self, max: usize) -> usize {
        loop {
            if max == 0
                || !(self.pool.global.load(Ordering::Acquire)
                    || self.limited.load(Ordering::Acquire))
            {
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
    pub fn release(&self) {
        self.pool.gate.lock().unwrap().leave(&self.turn);
    }
}
impl Drop for Flow {
    fn drop(&mut self) {
        self.release()
    }
}

impl Library {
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
            g.request(i as u64 + 1, r, 100, t);
        }
        for n in 0..20 {
            t += Duration::from_secs(1);
            let i = n % 5;
            assert!(matches!(
                g.request(20, &readers[(i + 1) % 5], 100, t),
                Step::Wait
            ));
            assert!(matches!(
                g.request(i as u64 + 1, &readers[i], 100, t),
                Step::Grant(1)
            ));
            g.request(i as u64 + 1, &readers[i], 100, t);
        }
        g.leave(&readers[0]);
        assert!(Arc::ptr_eq(g.ready.front().unwrap(), &readers[1]));
    }
    #[test]
    fn live_rate_reset_and_unlimited_wake() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async{
            let mut b=Bandwidth::default();
            let flow=b.flow(1);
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
