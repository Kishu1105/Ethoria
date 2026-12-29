//! Adaptive grouping for new leases only. Durations are local observations,
//! not estimates of internet latency. Smoothing adapted 2026-12-29, see
//! ACKNOWLEDGMENTS.md.
use super::super::EXTENT;
use std::time::Duration;

pub(super) struct Sample {
    pub headers: Duration,
    // Includes local throttling and storage. This is the cost of useful
    // progress, never evidence of server delay.
    pub service: Duration,
    pub bytes: u64,
}

pub(super) struct Policy {
    ceiling: usize,
    width: usize,
    votes: i8,
    changed: bool,
    cost_us: [u64; 2],
}

pub(super) fn ceiling(total: u64) -> usize {
    match total / EXTENT {
        0..=15 => 1,
        16..=31 => 2,
        _ => 4,
    }
}

impl Policy {
    pub(super) fn new(total: u64, initial: usize) -> Self {
        let ceiling = ceiling(total);
        Self {
            ceiling,
            width: initial.min(ceiling),
            votes: 0,
            changed: false,
            cost_us: [0; 2],
        }
    }

    pub(super) fn observe(&mut self, lane: usize, sample: Sample) {
        // Compare equal amounts of useful data even after resizing. Clamp
        // before multiplying and ignore partial final pieces.
        if sample.bytes < EXTENT {
            return;
        }
        let us = sample.service.as_micros().min(60_000_000);
        let cost = (us * u128::from(EXTENT) / u128::from(sample.bytes)).max(1) as u64;
        let old = self.cost_us[lane];
        self.cost_us[lane] = if old == 0 { cost } else { (3 * old + cost) / 4 };

        let delay = sample.headers.as_micros().min(60_000_000) as u64;
        // Require repeated evidence. Only group if waiting for headers is
        // expensive compared with delivering another piece. Leave a dead band.
        let direction = if delay >= 40_000 && delay * 3 >= self.cost_us[lane] {
            1
        } else if delay <= 20_000 || delay * 6 < self.cost_us[lane] {
            -1
        } else {
            0
        };
        self.votes = if direction == self.votes.signum() {
            self.votes + direction
        } else {
            direction
        };
        // Two consistent observations can correct a misleading probe.
        // Subsequent reversals require three to damp paired jitter.
        if self.votes.abs() >= if self.changed { 3 } else { 2 } {
            let next = if self.votes > 0 { self.ceiling } else { 1 };
            self.changed |= next != self.width;
            self.width = next;
            self.votes = 0;
        }
    }

    pub(super) fn choose(&self, lane: usize, available: usize, limited: bool) -> usize {
        let peer = self.cost_us[1 - lane];
        let slow = peer > 0 && self.cost_us[lane] > 3 * peer;
        if limited || slow || available < 2 {
            return 1;
        }
        if available < 4 {
            return self.width.min(2);
        }
        self.width
    }
}

#[path = "sizing_tests.rs"]
mod tests;
