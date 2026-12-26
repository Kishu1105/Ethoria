//! Bridge between ordered IDs, the journal and the existing transfer engine.
//! Queue edits are reflected immediately, but never dispatched before commit.
use super::{Change, Library, Record, Request, Snapshot, Status};
use super::{engine::Slot, retry};
use crate::queue::{Action, Edit, Processing};
use std::collections::HashSet;

impl Library {
    pub fn can_start_now(&self) -> bool {
        !self.restoring
            && !self.schedule.closing
            && self.active.len() < 8
            && self.slots() < self.limit()
            && self.schedule.running()
            && self.schedule.len() == 0
    }

    fn editing_allowed(&self) -> bool {
        !self.schedule.closing
            && !self.restoring
            && self.journal.as_ref().is_none_or(|j| j.accepting_edits())
    }

    fn store_edit(&mut self, edit: Edit) {
        if let Some(j) = &mut self.journal {
            j.push(Change::Queue(edit));
        } else {
            self.dispatch_next();
        }
    }

    pub fn enqueue(&mut self, requests: Vec<Request>, start: bool) -> Result<(), &'static str> {
        if !self.editing_allowed() {
            return Err("History is busy. Try again in a moment.");
        }
        if requests.is_empty() {
            return Err("Enter a download URL.");
        }
        if self.next_id.saturating_add(requests.len() as u64) >= i64::MAX as u64 - 1 {
            return Err("Download ID limit reached.");
        }
        let mut keys = HashSet::new();
        for r in &self.records {
            if r.current.status == Status::Queued || r.current.status.active() {
                keys.insert((&r.request.url, &r.request.folder, &r.request.edited));
            }
        }
        for r in &requests {
            if !keys.insert((&r.url, &r.folder, &r.edited)) {
                return Err("Duplicate download. Check active or queued files.");
            }
        }
        if start {
            self.schedule.processing = Processing::Running
        } else if !self.active() && self.schedule.len() == 0 && self.schedule.running() {
            self.schedule.processing = Processing::Ready;
        }
        let mut batch = Vec::with_capacity(requests.len());
        for request in requests {
            self.next_id += 1;
            let mut current = Snapshot::new(&request);
            current.status = Status::Queued;
            current.persistent = self.journal.is_some();
            self.schedule.append(self.next_id);
            batch.push(Record {
                priority: Default::default(),
                id: self.next_id,
                current,
                request,
            });
        }
        self.records.extend_from_slice(&batch);
        self.store_edit(Edit::Add(
            batch.into(),
            self.schedule.processing == Processing::Paused,
        ));
        Ok(())
    }

    pub fn queue_action(&mut self, id: u64, action: Action) -> bool {
        if !self.editing_allowed() {
            return false;
        }
        let Some(edit) = self.schedule.edit(id, action) else {
            return false;
        };
        if action == Action::Remove {
            self.records.retain(|r| r.id != id);
            if self.journal.is_none() {
                self.engine.bandwidth.retire(&[id]);
            }
            if self.schedule.len() == 0 && self.schedule.processing == Processing::Ready {
                self.schedule.processing = Processing::Running;
            }
        } else if let Some(position) = self.schedule.position(id) {
            // Reposition just this visible record once, even for a filtered
            // action. Scheduling always uses IDs and never the visible slice.
            let from = self.records.iter().position(|r| r.id == id);
            let to = self
                .records
                .iter()
                .enumerate()
                .filter(|(_, r)| r.current.status == Status::Queued)
                .nth(position - 1)
                .map(|(i, _)| i);
            if let (Some(from), Some(to)) = (from, to)
                && from != to
            {
                let row = self.records.remove(from);
                self.records.insert(to, row);
            }
        }
        self.store_edit(edit);
        true
    }

    pub fn run_queue(&mut self) -> bool {
        if !self.editing_allowed() || self.schedule.running() {
            return false;
        }
        self.schedule.processing = Processing::Running;
        self.store_edit(Edit::Pause(false));
        true
    }

    pub fn pause_queue(&mut self) {
        if self.schedule.processing != Processing::Paused && !self.restoring {
            self.schedule.processing = Processing::Paused;
            self.store_edit(Edit::Pause(true));
        }
    }

    // Suppress scheduling even if a completion arrives on the close frame.
    pub fn set_closing(&mut self, closing: bool) {
        let returning = self.schedule.closing && !closing;
        self.schedule.closing = closing;
        if returning {
            self.dispatch_next()
        }
    }

    pub fn limit(&self) -> usize {
        self.limit.unwrap_or(3) as usize
    }
    pub fn set_limit(&mut self, n: usize) {
        if !(1..=8).contains(&n) || n == self.limit() {
            return;
        }
        self.limit = Some(n as u8);
        if let Some(j) = self.journal.as_mut() {
            j.prefs.simultaneous = self.limit;
            j.push(Change::Prefs(j.prefs.clone()));
        }
        self.dispatch_next();
    }
    pub fn attempts(&self) -> usize {
        self.active.len()
    }
    pub fn slots(&self) -> usize {
        self.active
            .values()
            .filter(|a| a.slot == Slot::Assigned)
            .count()
    }
    pub fn active_ids(&self) -> Vec<u64> {
        self.active.values().map(|a| a.id).collect()
    }
    fn host_available(&self, hostname: &str) -> bool {
        self.active
            .values()
            .filter(|a| a.slot == Slot::Assigned && *a.host.borrow() == hostname)
            .count()
            < retry::PER_HOST
    }
    pub fn fits(&self, url: &reqwest::Url) -> bool {
        !self.schedule.closing
            && self.active.len() < 8
            && self.slots() < self.limit()
            && self.host_available(retry::host(url))
    }
    pub fn next_wake(&self) -> Option<std::time::Duration> {
        self.queue_deadline.map(|deadline| {
            std::time::Duration::from_millis(deadline.saturating_sub(retry::now_ms()).min(60000))
        })
    }
    pub fn cancel_resume(&mut self, id: u64) {
        self.pending_resumes.retain(|v| *v != id);
    }
    pub fn can_launch(&self, id: u64) -> bool {
        self.records
            .iter()
            .find(|r| r.id == id)
            .is_some_and(|r| self.fits(&r.request.url))
    }
    pub(super) fn pausable(r: &Record) -> bool {
        matches!(r.current.status, Status::Waiting(..))
            || (r.current.status == Status::Downloading
                && r.current.progress.bytes > 0
                && r.current.can_pause_exit)
    }
    pub fn pause_all(&mut self) -> usize {
        self.pending_resumes.clear();
        self.pause_queue();
        let ids: Vec<_> = self
            .records
            .iter()
            .filter(|r| Self::pausable(r))
            .map(|r| r.id)
            .collect();
        let unsupported = self.attempts() - ids.len();
        for id in ids {
            self.pause_id(id)
        }
        unsupported
    }
    pub fn resume_pending(&self, id: u64) -> bool {
        self.pending_resumes.contains(&id)
    }
    pub fn request_resume(&mut self, id: u64) -> bool {
        if self.continue_download(id, false) {
            return true;
        }
        if !self.can_launch(id)
            && !self.schedule.closing
            && !self.resume_pending(id)
            && self.records.iter().any(|r| {
                r.id == id
                    && matches!(r.current.status, Status::Paused(_))
                    && r.current.server_wait() == 0
            })
        {
            self.pending_resumes.push(id);
        }
        false
    }
    pub fn resume_all(&mut self) {
        use super::PauseReason;
        if !self.editing_allowed() {
            return;
        }
        for r in &self.records {
            if matches!(
                r.current.status,
                Status::Pausing
                    | Status::Saving
                    | Status::Paused(
                        PauseReason::Ready | PauseReason::Retry(_) | PauseReason::Start
                    )
            ) && r.current.server_wait() == 0
                && !self.pending_resumes.contains(&r.id)
            {
                self.pending_resumes.push(r.id)
            }
        }
        self.run_queue();
        self.dispatch_next()
    }

    // Scheduling runs on commands and acknowledgements only. Record order may
    // differ from queue order; only the scheduler's positions establish FIFO.
    pub(super) fn dispatch_next(&mut self) {
        self.queue_deadline = None;
        if self.schedule.closing {
            return;
        }
        // Pausing the queue does not interrupt existing retry budgets. Grant
        // overdue retries before assigning newly available slots to queued files.
        while self.slots() < self.limit() {
            let Some(key) = self
                .active
                .iter()
                .filter(|(_, a)| {
                    a.slot == Slot::Requested
                        && a.controllable()
                        && self.host_available(&a.host.borrow())
                })
                .map(|(&key, _)| key)
                .min()
            else {
                break;
            };
            self.active.get_mut(&key).unwrap().admit();
        }
        if self.restoring
            || !self.schedule.running()
            || self.saving()
            || self.cleaning()
            || self.unsaved().is_some()
        {
            return;
        }
        while self.active.len() < 8 && self.slots() < self.limit() {
            if let Some(i) = self
                .pending_resumes
                .iter()
                .position(|&id| self.can_launch(id) && !self.active.values().any(|a| a.id == id))
            {
                let id = self.pending_resumes.remove(i);
                self.continue_download(id, false);
                continue;
            }
            if self.schedule.len() == 0 {
                return;
            }
            // Keep throttled rows queued, with one deadline for the entire
            // scheduler even if there are thousands of waiting entries.
            let now = retry::now_ms();
            let mut wake = None;
            let candidate = self
                .records
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    r.current.status == Status::Queued
                        && self.host_available(retry::host(&r.request.url))
                })
                .filter(|(_, r)| {
                    let deadline = self.engine.hosts.deadline(retry::host(&r.request.url));
                    if deadline <= now {
                        return true;
                    }
                    wake = Some(deadline.min(wake.unwrap_or(u64::MAX)));
                    false
                })
                .min_by_key(|(_, r)| self.schedule.position(r.id));
            let Some((index, row)) = candidate else {
                self.queue_deadline = wake;
                return;
            };
            let id = row.id;
            if self.schedule.claim(id).is_none() {
                self.pause_queue();
                return;
            }
            let mut record = self.records.remove(index);
            record.current.status = Status::Connecting;
            let before = self.slots();
            self.submit(record);
            if self.slots() == before {
                self.pause_queue();
                return;
            }
        }
    }
}
