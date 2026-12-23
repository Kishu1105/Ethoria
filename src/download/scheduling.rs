//! Bridge between ordered IDs, the journal and the existing transfer engine.
//! Queue edits are reflected immediately, but never dispatched before commit.
use super::{Change, Library, Record, Request, Snapshot, Status};
use crate::queue::{Action, Edit, Processing};
use std::collections::HashSet;

impl Library {
    pub fn can_start_now(&self) -> bool {
        !self.restoring
            && !self.schedule.closing
            && !self.active()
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

    pub(super) fn dispatch_next(&mut self) {
        if self.schedule.len() == 0 || self.saving() || self.cleaning() || self.unsaved().is_some()
        {
            return;
        }
        let Some(id) = self.schedule.claim(usize::from(self.active())) else {
            return;
        };
        let Some(index) = self
            .records
            .iter()
            .position(|r| r.id == id && r.current.status == Status::Queued)
        else {
            self.pause_queue();
            return;
        };
        let mut record = self.records.remove(index);
        record.current.status = Status::Connecting;
        self.submit(record);
        if !self.active() {
            self.pause_queue()
        }
    }
}
