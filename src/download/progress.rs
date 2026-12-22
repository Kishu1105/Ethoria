use std::time::{Duration, Instant};

#[derive(Default, Debug, Clone, Copy)]
pub struct Progress {
    pub bytes: u64,
    pub total: Option<u64>,
    pub rate: u64,
}

impl Progress {
    pub fn fraction(self) -> Option<f64> {
        let total = self.total?;
        (total != 0).then(|| self.bytes.min(total) as f64 / total as f64)
    }

    pub fn eta(self) -> Option<u64> {
        let left = self.total?.saturating_sub(self.bytes);
        (self.rate > 0 && left > 0).then(|| left.div_ceil(self.rate))
    }
}

pub struct Meter {
    time: Instant,
    bytes: u64,
    smoothed: Option<f64>,
    last_data: Instant,
}

impl Meter {
    pub fn new(time: Instant) -> Self {
        Self {
            time,
            bytes: 0,
            smoothed: None,
            last_data: time,
        }
    }

    pub fn sample(&mut self, now: Instant, bytes: u64) -> u64 {
        let elapsed = now.saturating_duration_since(self.time);
        if elapsed.is_zero() {
            return self.smoothed.unwrap_or_default() as u64;
        }
        // Stop showing a speed and ETA when repeated samples contain no data.
        // A resumed transfer starts a fresh smoothing window.
        if bytes > self.bytes {
            self.last_data = now;
        } else if now.saturating_duration_since(self.last_data) >= Duration::from_secs(2) {
            self.smoothed = None;
            self.time = now;
            return 0;
        }
        let current = bytes.saturating_sub(self.bytes) as f64 / elapsed.as_secs_f64();
        let rate = match self.smoothed {
            Some(old) if elapsed < Duration::from_secs(2) => old * 0.65 + current * 0.35,
            _ => current,
        };
        self.time = now;
        self.bytes = bytes;
        self.smoothed = Some(rate);
        rate.round() as u64
    }
}

pub fn scaled(bytes: u64) -> (f64, &'static str) {
    let (base, unit) = match bytes {
        0..1000 => (1, "B"),
        1000..1_000_000 => (1000, "KB"),
        1_000_000..1_000_000_000 => (1_000_000, "MB"),
        _ => (1_000_000_000, "GB"),
    };
    (bytes as f64 / base as f64, unit)
}
pub fn size(bytes: u64) -> String {
    let (number, unit) = scaled(bytes);
    if unit == "B" {
        format!("{bytes} B")
    } else {
        format!("{number:.1} {unit}")
    }
}
pub fn time(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_units_and_eta() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1500), "1.5 KB");
        assert_eq!(size(2_000_000), "2.0 MB");
        assert_eq!(size(3_000_000_000), "3.0 GB");
        assert_eq!(time(45), "45s");
        assert_eq!(time(135), "2m 15s");
        assert_eq!(time(4320), "1h 12m");
    }
    #[test]
    fn rate_uses_monotonic_deltas_and_smoothing() {
        let t = Instant::now();
        let mut meter = Meter::new(t);
        assert_eq!(meter.sample(t, 0), 0);
        assert_eq!(meter.sample(t + Duration::from_millis(200), 200), 1000);
        assert_eq!(meter.sample(t + Duration::from_millis(400), 200), 650);
        assert_eq!(meter.sample(t + Duration::from_secs(5), 200), 0);
    }
    #[test]
    fn repeated_ticks_clear_stale_speed_and_restart_without_old_samples() {
        let t = Instant::now();
        let mut meter = Meter::new(t);
        let sample = |i: u64| t + Duration::from_millis(200 * i);
        assert_eq!(meter.sample(sample(1), 20_000_000), 100_000_000);
        for i in 2..11 {
            meter.sample(sample(i), 20_000_000);
        }
        assert_eq!(meter.sample(sample(11), 20_000_000), 0);
        assert_eq!(meter.sample(sample(12), 20_000_100), 500);
    }

    #[test]
    fn unknown_zero_and_bounded_progress() {
        let mut p = Progress {
            bytes: 5,
            total: None,
            rate: 2,
        };
        assert_eq!((p.fraction(), p.eta()), (None, None));
        p.total = Some(0);
        assert_eq!(p.fraction(), None);
        p.total = Some(10);
        assert_eq!((p.fraction(), p.eta()), (Some(0.5), Some(3)));
        p.rate = 0;
        assert_eq!(p.eta(), None);
        p.bytes = 11;
        assert_eq!(p.fraction(), Some(1.));
    }
}
