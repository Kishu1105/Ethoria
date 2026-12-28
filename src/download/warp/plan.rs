//! Bounded, in-memory lease model. Coverage checks adapted 2026-12-27,
//! see ACKNOWLEDGMENTS.md. Only the coordinator changes the window.
use super::{
    MAX_LENGTH, Span,
    probe::{Body, Failure, Identity},
};
use reqwest::{StatusCode, Url, header::HeaderMap};
use std::{collections::VecDeque, sync::Arc};

pub(super) const EXTENT: u64 = 4 * 1024 * 1024;
pub(super) const WINDOW: usize = 32;
const READERS: usize = 2;

#[derive(Clone)]
pub(super) struct Lease {
    pin: Arc<Identity>,
    epoch: u64,
    attempt: u64,
    id: u64,
    pub(super) span: Span,
    request_end: u64,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Progress {
    pub(super) consumed: u128,
    pub(super) useful: u64,
    pub(super) durable: u64,
}

enum Phase {
    Missing,
    AwaitingHeaders,
    Reserved,
    Reading(Body),
    CleanEof,
    Draining,
    Durable,
}

struct Slot {
    span: Span,
    id: u64,
    written: u64,
    phase: Phase,
}

impl Slot {
    fn missing(span: Span) -> Self {
        Self {
            span,
            id: 0,
            written: span.start,
            phase: Phase::Missing,
        }
    }

    // Waiting for a receipt uses a window slot but no network reader.
    fn needs_reader(&self) -> bool {
        self.active()
            && !matches!(self.phase, Phase::Reserved)
            && !(matches!(self.phase, Phase::CleanEof) && self.written == self.span.end)
    }

    fn active(&self) -> bool {
        !matches!(self.phase, Phase::Missing | Phase::Durable)
    }
}

/// Adapted coverage invariant for an already ordered, half-open window.
/// There is no need to sort, sum file-sized lists or compute end + 1.
fn covers(mut spans: impl Iterator<Item = Span>, target: Span) -> bool {
    let mut next = target.start;
    spans.all(|s| {
        let contiguous = s.start == next && s.start < s.end && s.end <= target.end;
        next = s.end;
        contiguous
    }) && next == target.end
}

pub(super) struct Plan {
    pin: Arc<Identity>,
    epoch: u64,
    changed: bool,
    attempt: u64,
    last_id: u64,
    frontier: u64,
    extent: u64,
    window: VecDeque<Slot>,
    pub(super) progress: Progress,
}

impl Plan {
    pub(super) fn new(pin: Identity, epoch: u64) -> Option<Self> {
        Self::with_extent(pin, epoch, EXTENT)
    }

    // The small-domain oracle uses the same planner with tiny extents.
    fn with_extent(pin: Identity, epoch: u64, extent: u64) -> Option<Self> {
        if !(1..=MAX_LENGTH).contains(&pin.total) || extent == 0 {
            return None;
        }
        let mut plan = Self {
            pin: Arc::new(pin),
            epoch,
            changed: false,
            attempt: 1,
            last_id: 0,
            frontier: 0,
            window: VecDeque::with_capacity(WINDOW),
            progress: Progress::default(),
            extent,
        };
        plan.fill();
        Some(plan)
    }

    fn fill(&mut self) {
        let mut next = self.window.back().map_or(self.frontier, |s| s.span.end);
        while self.window.len() < WINDOW && next < self.pin.total {
            let span = Span::from_len(next, self.extent.min(self.pin.total - next))
                .expect("checked file bounds");
            self.window.push_back(Slot::missing(span));
            next = span.end;
        }
        debug_assert!(self.window.back().is_none_or(|last| covers(
            self.window.iter().map(|s| s.span),
            Span {
                start: self.frontier,
                end: last.span.end
            }
        )));
    }

    pub(super) fn lease(&mut self) -> Option<Lease> {
        let index = self
            .window
            .iter()
            .position(|slot| matches!(slot.phase, Phase::Missing))?;
        self.lease_at(index)
    }

    // Test harnesses can select a particular missing extent in this window.
    fn lease_at(&mut self, index: usize) -> Option<Lease> {
        if self.changed || self.window.iter().filter(|s| s.needs_reader()).count() >= READERS {
            return None;
        }
        let slot = self.window.get_mut(index)?;
        if !matches!(slot.phase, Phase::Missing) {
            return None;
        }
        self.last_id = self.last_id.checked_add(1)?;
        slot.id = self.last_id;
        slot.phase = Phase::AwaitingHeaders;
        Some(Lease {
            pin: Arc::clone(&self.pin),
            epoch: self.epoch,
            attempt: self.attempt,
            id: slot.id,
            span: slot.span,
            request_end: slot.span.end,
        })
    }

    // Only the head consumes a reader. Reserve adjacent missing slots in
    // the existing window under the same attempt and request ID.
    fn reserve(&mut self, count: usize) -> Option<Lease> {
        let mut head = self.lease()?;
        // After a cut or size rejection, retry individual missing extents.
        if self.attempt == 1 && count > 1 {
            let start = self.index(&head)? + 1;
            for slot in self.window.iter_mut().skip(start).take(count.min(4) - 1) {
                if !matches!(slot.phase, Phase::Missing) || slot.span.start != head.request_end {
                    break;
                }
                slot.phase = Phase::Reserved;
                slot.id = head.id;
                head.request_end = slot.span.end;
            }
        }
        Some(head)
    }

    // Only a synced predecessor may hand its HTTP stream to the next
    // reserved extent. The window may have advanced during the sync.
    fn advance(&mut self, lease: &mut Lease) -> Result<(), Failure> {
        let start = lease.span.end;
        let end = start.saturating_add(self.extent).min(self.pin.total);
        if start >= end || end > lease.request_end {
            return Err(Failure::RecoveryRequired);
        }
        let mut next = lease.clone();
        next.span = Span { start, end };
        let i = self.index(&next).ok_or(Failure::RecoveryRequired)?;
        if !matches!(self.window[i].phase, Phase::Reserved)
            || (i > 0 && !matches!(self.window[i - 1].phase, Phase::Durable))
        {
            return Err(Failure::RecoveryRequired);
        }
        self.window[i].phase = Phase::Reading(Body::new(next.span));
        *lease = next;
        Ok(())
    }

    fn index(&self, lease: &Lease) -> Option<usize> {
        if lease.epoch != self.epoch
            || lease.attempt != self.attempt
            || !Arc::ptr_eq(&lease.pin, &self.pin)
        {
            return None;
        }
        let offset = lease.span.start.checked_sub(self.frontier)?;
        let index = usize::try_from(offset / self.extent).ok()?;
        let slot = self.window.get(index)?;
        (slot.id == lease.id && slot.span == lease.span && slot.active()).then_some(index)
    }

    pub(super) fn begin(
        &mut self,
        lease: &Lease,
        url: &Url,
        status: StatusCode,
        h: &HeaderMap,
    ) -> Result<(), Failure> {
        let index = self.index(lease).ok_or(Failure::RecoveryRequired)?;
        let slot = &mut self.window[index];
        if !matches!(slot.phase, Phase::AwaitingHeaders) {
            return Err(Failure::RecoveryRequired);
        }
        let request = Span {
            start: slot.span.start,
            end: lease.request_end,
        };
        match Body::accept(&self.pin, request, url, status, h) {
            Ok(_) => {
                // Headers describe the whole response. Each writer receipt
                // must independently account for exactly one extent.
                slot.phase = Phase::Reading(Body::new(slot.span));
                Ok(())
            }
            Err(reason) => {
                slot.phase = Phase::Draining;
                if reason == Failure::ResourceChanged {
                    self.changed = true;
                    for peer in self.window.iter_mut().filter(|s| s.active()) {
                        peer.phase = Phase::Draining;
                    }
                }
                Err(reason)
            }
        }
    }

    /// Absolute offsets make replayed or out-of-order delivery events inert.
    /// Actual excess payload still counts as traffic, never as coverage.
    pub(super) fn receive(&mut self, lease: &Lease, offset: u64, len: u64) -> bool {
        let Some(index) = self.index(lease) else {
            return false;
        };
        let slot = &mut self.window[index];
        let Phase::Reading(body) = &mut slot.phase else {
            return false;
        };
        if len == 0 || offset != body.next() {
            return false;
        }
        let Some(consumed) = self.progress.consumed.checked_add(u128::from(len)) else {
            slot.phase = Phase::Draining;
            return false;
        };
        self.progress.consumed = consumed;
        if body.receive(len).is_err() {
            slot.phase = Phase::Draining;
            return false;
        }
        true
    }

    /// Preflight for the positional writer and for simulated acknowledgments.
    fn writable(&self, lease: &Lease, block: Span) -> Option<usize> {
        let index = self.index(lease)?;
        let slot = &self.window[index];
        let available = match &slot.phase {
            Phase::Reading(body) => body.next(),
            Phase::CleanEof => slot.span.end,
            _ => return None,
        };
        (block.start == slot.written && block.end <= available && block.end > block.start)
            .then_some(index)
    }

    /// A contiguous writer acknowledgment may precede or follow the EOF.
    pub(super) fn written(&mut self, lease: &Lease, block: Span) -> bool {
        let Some(index) = self.writable(lease, block) else {
            return false;
        };
        let slot = &mut self.window[index];
        slot.written = block.end;
        self.progress.useful += block.len();
        true
    }

    pub(super) fn finish(&mut self, lease: &Lease, clean_eof: bool) -> bool {
        let Some(index) = self.index(lease) else {
            return false;
        };
        let phase = &mut self.window[index].phase;
        if !matches!(phase, Phase::Reading(_)) {
            return false;
        }
        let Phase::Reading(body) = std::mem::replace(phase, Phase::Draining) else {
            unreachable!()
        };
        if body.finish(clean_eof).is_err() {
            return false;
        }
        *phase = Phase::CleanEof;
        true
    }

    /// Stand-in for a successful sync and receipt transaction for this lease.
    pub(super) fn durable(&mut self, lease: &Lease, confirmed: Span) -> bool {
        let Some(index) = self.index(lease) else {
            return false;
        };
        let slot = &mut self.window[index];
        if !matches!(slot.phase, Phase::CleanEof)
            || confirmed != slot.span
            || slot.written != slot.span.end
        {
            return false;
        }
        slot.phase = Phase::Durable;
        self.progress.durable += confirmed.len();
        while self
            .window
            .front()
            .is_some_and(|s| matches!(s.phase, Phase::Durable))
        {
            self.frontier = self.window.pop_front().expect("durable head").span.end;
        }
        self.fill();
        true
    }

    pub(super) fn revoke(&mut self, lease: &Lease) -> bool {
        let Some(index) = self.index(lease) else {
            return false;
        };
        let slot = &mut self.window[index];
        if matches!(slot.phase, Phase::Draining) {
            return false;
        }
        slot.phase = Phase::Draining;
        true
    }

    /// A revoked reader still owns its slot until its simulated writer drains.
    pub(super) fn drained(&mut self, lease: &Lease) -> bool {
        let Some(index) = self.index(lease) else {
            return false;
        };
        let slot = &mut self.window[index];
        if !matches!(slot.phase, Phase::Draining) {
            return false;
        }
        self.progress.useful -= slot.written - slot.span.start;
        *slot = Slot::missing(slot.span);
        true
    }

    pub(super) fn retry_attempt(&mut self) -> bool {
        if self.changed || self.complete() || self.window.iter().any(Slot::active) {
            return false;
        }
        let Some(next) = self.attempt.checked_add(1) else {
            return false;
        };
        self.attempt = next;
        self.last_id = 0;
        true
    }

    pub(super) fn complete(&self) -> bool {
        self.window.is_empty()
            && self.frontier == self.pin.total
            && self.progress.durable == self.pin.total
            && self.progress.useful == self.pin.total
    }
}

#[path = "positional.rs"]
mod positional;

#[path = "planner_tests.rs"]
mod tests;
