//! Attempt-local decisions. No timer, request or allocation of its own.
use super::{super::EXTENT, Sample};
use std::time::Duration;

#[derive(Default, Clone, Copy)]
pub(super) struct Point {
    pub wall: Duration,
    pub written: Duration,
    pub durable: u64,
    pub remaining: u64,
    pub useful: u64,
    pub ceiling: Option<u64>,
    pub shaping: Duration,
}

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
enum State {
    #[default]
    Solo,
    Trial,
    Pair,
    Cooling,
}

#[derive(Default)]
pub(super) struct Controller {
    state: State,
    since: Point,
    solo: f64,
    setup: Duration,
    prefix: u64,
    trials: u8,
    strikes: u8,
    finishes: [u8; 2],
    cost: [f64; 2],
}

fn rate(bytes: u64, duration: Duration) -> f64 {
    bytes as f64 / duration.as_secs_f64().max(0.000001)
}

impl Controller {
    fn transition(&mut self, state: State, at: Point, _reason: &str) {
        self.state = state;
        self.since = at;
        self.finishes = [0; 2];
        self.prefix = 0;
        self.strikes = 0;
    }

    // No credit for the solo prefix in the trial window. A failure drops the
    // entire controller before any replay, including provisional samples.
    pub(super) fn prefix(&mut self, elapsed: Duration, at: Point) {
        if at.durable == 0 && self.state == State::Solo && at.written < elapsed * 3 / 4 {
            self.solo = rate(2 * super::BLOCK as u64, elapsed);
        }
    }

    // Allow one clean, independent 4 MiB receipt in the new generation
    // before exploring again. Leave short tails and repeated failures solo.
    pub(super) fn may_trial(&self, attempt: u64, recovered: u64, at: Point) -> bool {
        attempt == 1
            || (attempt == 2
                && at.durable > recovered
                && (self.state != State::Solo || at.remaining >= 8 * EXTENT))
    }

    fn constrained(&self, at: Point) -> bool {
        let Some(cap) = at.ceiling else { return false };
        // A global cap is an upper bound, not this file's guaranteed share.
        // Significant grant waits in a solo window also signal competition.
        // In a pair, some waiting is expected. Judge it by aggregate gain.
        let window = at.wall.saturating_sub(self.since.wall);
        let shaping = at.shaping.saturating_sub(self.since.shaping);
        self.solo * 1.12 >= cap as f64
            || (matches!(self.state, State::Solo | State::Cooling)
                && !window.is_zero()
                && shaping > window / 5)
    }

    pub(super) fn wants_peer(&self, at: Point, probe: Duration) -> bool {
        if self.constrained(at) || self.state == State::Cooling {
            return false;
        }
        if self.state != State::Solo {
            return true;
        }
        // Allow a pair of assignments per lane. Even a perfect second
        // reader saves at most half the remaining solo time.
        self.trials < 2
            && self.solo > 0.0
            && at.remaining >= 4 * EXTENT
            && at.remaining as f64 / self.solo > 2.0 * probe.max(self.setup).as_secs_f64()
    }

    pub(super) fn admission(&mut self, at: Point, ok: bool) {
        if !ok {
            // No permit was held and no second range was claimed.
            self.transition(State::Solo, at, "contention");
            self.solo = 0.0;
        } else if self.state == State::Solo {
            let prefix = at.useful.saturating_sub(at.durable);
            self.transition(State::Trial, at, "trial");
            self.prefix = prefix;
            self.trials = self.trials.saturating_add(1);
        }
    }

    pub(super) fn finish(&mut self, lane: usize, s: &Sample, at: Point) {
        if self.constrained(at) {
            self.transition(State::Solo, at, "local cap");
            self.solo = 0.0;
            return;
        }
        let elapsed = at.wall.saturating_sub(self.since.wall);
        let storage = at.written.saturating_sub(self.since.written);
        let bytes = at
            .durable
            .saturating_sub(self.since.durable)
            .saturating_sub(self.prefix);
        let speed = rate(s.bytes, s.headers + s.service);
        if matches!(self.state, State::Solo | State::Cooling) {
            // A retiring peer may still finish. Its last response is not
            // evidence about the throughput of a single reader.
            if lane != 0 {
                return;
            }
            let ready = self.state == State::Solo
                || (self.trials < 2
                    && bytes >= 4 * EXTENT
                    && elapsed >= Duration::from_millis(250)
                    && (speed > 1.4 * self.solo
                        || speed < 0.7 * self.solo
                        || s.headers.abs_diff(self.setup) >= Duration::from_millis(50)));
            if ready {
                self.setup = s.headers;
                self.solo = speed;
                // A short synchronous burst alone cannot establish saturation.
                if elapsed >= Duration::from_millis(100) && storage > elapsed * 3 / 4 {
                    self.transition(State::Cooling, at, "writer");
                } else {
                    self.transition(State::Solo, at, "single sample");
                }
            }
            return;
        }

        self.cost[lane] = speed;
        // Evaluate a whole window, not the sum of overlapping request times.
        // Bound a trial even if the other reader falls far behind.
        self.finishes[lane] = self.finishes[lane].saturating_add(1);
        // On a slow shared bottleneck both lanes may take nearly twice
        // as long as the original reader. Stop refilling the helper once
        // both completed samples agree, without waiting for another wave.
        if self.state == State::Trial
            && self.prefix != 0
            && elapsed >= Duration::from_millis(500)
            && !self.finishes.contains(&0)
            && self.cost.iter().all(|&speed| speed <= self.solo * 0.6)
            && self.cost.iter().sum::<f64>() <= self.solo * 1.1
        {
            self.transition(State::Cooling, at, "shared bottleneck");
            return;
        }
        if bytes < 4 * EXTENT
            || elapsed < Duration::from_millis(40)
            || (elapsed < Duration::from_millis(180) && bytes < 12 * EXTENT)
            || (self.finishes.contains(&0) && self.finishes[lane] < 4)
        {
            return;
        }
        let gain = rate(bytes, elapsed) / self.solo;
        let unbalanced = self.cost[0].max(self.cost[1]) > 4.0 * self.cost[0].min(self.cost[1]);
        let required = if self.state == State::Trial {
            1.12
        } else {
            1.04
        };
        // Storage can overlap the peer's network wait. Never retire a
        // beneficial pair just because synchronization occupied the writer.
        if gain >= required && (!unbalanced || gain >= 1.25) {
            self.transition(State::Pair, at, "gain");
        } else if self.state == State::Trial || self.strikes > 0 {
            self.transition(
                State::Cooling,
                at,
                if storage > elapsed * 3 / 4 {
                    "writer"
                } else if unbalanced {
                    "unequal"
                } else {
                    "low gain"
                },
            );
        } else {
            self.since = at;
            self.finishes = [0; 2];
            self.strikes = 1;
        }
    }
}

#[path = "scaling_tests.rs"]
mod tests;
