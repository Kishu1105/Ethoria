mod client;
mod engine;
pub mod filename;
pub mod progress;
mod range;
#[cfg(test)]
mod resume_tests;
mod retry;
mod scheduling;
mod storage;
#[cfg(test)]
mod tests;

use crate::{
    models::Category,
    persistence::{Change, Journal},
};
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Receipt {
    stamp: storage::Stamp,
    #[serde(default)]
    pub sealed: bool,
    pub offset: u64,
    remote: range::Remote,
}
impl Receipt {
    pub fn blocked(&self, folder: &std::path::Path, name: &str) -> bool {
        self.stamp.blocked(folder, self.sealed.then_some(name))
    }

    pub fn streaming(&self) -> bool {
        self.stamp.allow_tail
    }

    pub fn verified(&self, folder: &std::path::Path, final_name: Option<&str>) -> bool {
        self.stamp.inspect(folder, final_name, self.offset)
    }
    pub fn available(&self, folder: &std::path::Path) -> bool {
        self.stamp.available(folder, self.offset)
    }
    pub fn resumable(&self) -> bool {
        range::Resource::restore(&self.remote)
            .is_some_and(|r| r.pause_reason() == PauseReason::Ready)
    }
}
use progress::Progress;
use reqwest::Url;
use std::path::PathBuf;

#[derive(Clone)]
pub struct Request {
    pub url: Url,
    pub folder: PathBuf,
    pub edited: Option<String>,
}

impl Request {
    fn initial_name(&self) -> String {
        self.edited
            .clone()
            .unwrap_or_else(|| filename::suggestion(&self.url))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PauseReason {
    Ready,
    Recovered,
    Finish,
    Start,
    Unavailable,
    Retry(&'static str),
    Restart(&'static str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Queued,
    Connecting,
    Downloading,
    Pausing,
    Paused(PauseReason),
    Resuming,
    Verifying,
    Waiting(u64, bool),
    Finalizing,
    Discarding,
    Cancelling,
    Cancelled,
    Completed,
    Missing,
    Interrupted,
    Locked,
    Saving,
    Unsaved(&'static str),
    Failed(&'static str),
}
impl Status {
    pub fn active(self) -> bool {
        matches!(
            self,
            Self::Connecting
                | Self::Downloading
                | Self::Cancelling
                | Self::Resuming
                | Self::Verifying
                | Self::Waiting(..)
                | Self::Finalizing
                | Self::Pausing
        )
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub hold_queue: bool,
    pub source: Option<Url>,
    pub not_before: u64,
    pub receipt: Option<std::sync::Arc<Receipt>>,
    pub persistent: bool,
    pub can_pause_exit: bool,
    pub name: String,
    pub progress: Progress,
    pub status: Status,
}

impl Snapshot {
    pub fn server_wait(&self) -> u64 {
        self.not_before
            .saturating_sub(retry::now_ms())
            .div_ceil(1000)
    }
    fn new(request: &Request) -> Self {
        Self {
            hold_queue: false,
            receipt: None,
            source: None,
            not_before: 0,
            persistent: false,
            can_pause_exit: false,
            name: request.initial_name(),
            progress: Progress::default(),
            status: Status::Connecting,
        }
    }
}

#[derive(Clone)]
pub struct Record {
    pub id: u64,
    pub request: Request,
    pub current: Snapshot,
}
impl Record {
    pub fn matches(&self, category: Category, lowercase_query: &str) -> bool {
        let in_category = match category {
            Category::All => true,
            Category::Queued => self.current.status == Status::Queued,
            Category::Active => self.current.status.active(),
            Category::Completed => {
                matches!(self.current.status, Status::Completed | Status::Missing)
            }
            Category::Paused => matches!(self.current.status, Status::Paused(_)),
            other => Category::from_filename(&self.current.name) == Some(other),
        };
        in_category
            && (lowercase_query.is_empty()
                || self.current.name.to_lowercase().contains(lowercase_query))
    }
}

#[derive(Default)]
pub struct Library {
    pub schedule: crate::queue::Scheduler,
    restoring: bool,
    pub journal: Option<Journal>,
    records: Vec<Record>,
    next_id: u64,
    engine: engine::Engine,
    active: Option<engine::Attempt>,
    cleanup: Option<engine::Cleanup>,
}

impl Library {
    pub fn restore(journal: Journal, next_id: u64) -> Self {
        Self {
            restoring: true,
            journal: Some(journal),
            next_id,
            ..Default::default()
        }
    }
    pub fn saving(&self) -> bool {
        self.journal.as_ref().is_some_and(Journal::busy)
    }
    pub fn recoveries(&self) -> usize {
        let hidden = self.journal.as_ref().map_or(0, |j| j.remaining.recoverable);
        hidden
            + self
                .records
                .iter()
                .filter(|r| {
                    matches!(
                        r.current.status,
                        Status::Paused(
                            PauseReason::Recovered
                                | PauseReason::Finish
                                | PauseReason::Unavailable
                                | PauseReason::Start
                        )
                    ) || (matches!(r.current.status, Status::Paused(_))
                        && r.current
                            .receipt
                            .as_ref()
                            .is_some_and(|v| v.streaming() || v.sealed))
                })
                .count()
    }
    pub fn more(&self) -> bool {
        self.journal.as_ref().is_some_and(|j| j.remaining.total > 0)
    }
    pub fn load_more(&mut self) {
        if let Some(j) = &mut self.journal
            && !j.busy()
            && j.remaining.total > 0
        {
            j.push(Change::Load(j.remaining.before))
        }
    }
    pub fn clear(&mut self, all: bool) {
        if let Some(j) = &mut self.journal
            && !j.busy()
        {
            self.records.retain(|r| {
                !matches!(r.current.status, Status::Completed | Status::Missing)
                    && !(all && matches!(r.current.status, Status::Failed(_) | Status::Cancelled))
            });
            j.push(Change::Clear(all))
        }
    }
    pub fn unsaved(&self) -> Option<(u64, &'static str)> {
        self.records.iter().find_map(|r| {
            if let Status::Unsaved(e) = r.current.status {
                Some((r.id, e))
            } else {
                None
            }
        })
    }
    pub fn retry_save(&mut self, id: u64) {
        if self.active() {
            return;
        }
        if let Some(r) = self
            .records
            .iter_mut()
            .find(|r| r.id == id && matches!(r.current.status, Status::Unsaved(_)))
        {
            r.current.status = Status::Pausing;
            self.active = self
                .engine
                .submit(r, self.journal.as_ref().map(Journal::writer), None);
        }
    }
    pub fn can_pause_exit(&self) -> bool {
        self.journal.is_some()
            && self.records.iter().any(|r| {
                matches!(r.current.status, Status::Downloading | Status::Waiting(..))
                    && r.current.progress.bytes > 0
                    && r.current.can_pause_exit
            })
    }
    fn persist(&mut self, id: u64) {
        if let Some(j) = &mut self.journal
            && let Some(r) = self.records.iter_mut().find(|r| r.id == id)
        {
            if matches!(r.current.status, Status::Unsaved(_)) {
                return;
            }
            j.push(Change::Save(Box::new(r.clone())));
            if matches!(r.current.status, Status::Paused(_)) {
                r.current.status = Status::Saving
            }
        }
    }
    fn submit(&mut self, record: Record) {
        self.submit_with(record, None)
    }
    fn submit_with(&mut self, mut record: Record, replacement: Option<Url>) {
        let id = record.id;
        record.current.persistent = self.journal.is_some();
        self.active = self.engine.submit(
            &mut record,
            self.journal.as_ref().map(Journal::writer),
            replacement,
        );
        self.records.insert(0, record);
        if self.active.is_none() {
            self.persist(id)
        }
    }
    fn poll_history(&mut self) {
        let Some(j) = &mut self.journal else { return };
        let Some((op, page)) = j.poll() else { return };
        if let Some(page) = page {
            j.invalid |= page.invalid;
            j.remaining = page.remaining;
            if let Some(paused) = page.queue_paused {
                for record in &page.records {
                    if record.current.status == Status::Queued {
                        self.schedule.append(record.id)
                    }
                }
                self.schedule.restore(paused);
                self.restoring = false;
            }
            self.records.extend(page.records);
        }
        match op {
            Change::Save(r) if matches!(r.current.status, Status::Paused(_)) => {
                if let Some(saved) = self
                    .records
                    .iter_mut()
                    .find(|v| v.id == r.id && v.current.status == Status::Saving)
                {
                    saved.current.status = r.current.status;
                }
            }
            Change::Clear(_) => {
                // Reload counts and the next slice below the loaded boundary.
                if j.remaining.total > 0 {
                    j.push(Change::Load(j.remaining.before))
                }
            }
            _ => {}
        }
        self.dispatch_next();
    }
    pub fn records(&self) -> &[Record] {
        &self.records
    }
    pub fn active(&self) -> bool {
        self.active.is_some()
    }
    pub fn rate(&self) -> u64 {
        self.records
            .iter()
            .find(|r| r.current.status == Status::Downloading)
            .map_or(0, |r| r.current.progress.rate)
    }
    pub fn start(&mut self, request: Request) -> bool {
        if self.active() {
            return false;
        }
        if self.next_id >= i64::MAX as u64 - 1 {
            return false;
        }
        self.next_id += 1;
        let record = Record {
            id: self.next_id,
            current: Snapshot::new(&request),
            request,
        };
        self.submit(record);
        true
    }
    pub fn retry(&mut self, id: u64) {
        if self.active() || self.journal.as_ref().is_some_and(|j| j.pending(id)) {
            return;
        }
        if let Some(index) = self.records.iter().position(|r| {
            r.id == id
                && r.current.not_before <= retry::now_ms()
                && matches!(r.current.status, Status::Cancelled | Status::Failed(_))
        }) {
            let mut record = self.records.remove(index);
            record.current = Snapshot::new(&record.request);
            self.submit(record);
        }
    }
    pub fn has_paused(&self) -> bool {
        self.records
            .iter()
            .any(|r| matches!(r.current.status, Status::Paused(_)))
    }

    pub fn cleaning(&self) -> bool {
        self.cleanup.is_some()
    }

    pub fn pause(&mut self) {
        if let Some(attempt) = &mut self.active
            && let Some(record) = self.records.iter_mut().find(|r| r.id == attempt.id)
            && matches!(
                record.current.status,
                Status::Downloading | Status::Waiting(..)
            )
        {
            record.current.status = Status::Pausing;
            record.current.progress.rate = 0;
            attempt.stop(engine::Stop::Pause);
        }
    }

    pub fn retry_now(&self) {
        if let Some(a) = &self.active
            && self
                .records
                .iter()
                .any(|r| r.id == a.id && matches!(r.current.status, Status::Waiting(_, false)))
        {
            a.wake.notify_one()
        }
    }
    pub fn replace_url(&mut self, id: u64, raw: &str) -> bool {
        let Ok(url) = filename::parse_url(raw) else {
            return false;
        };
        self.continue_with(id, false, Some(url))
    }
    // A restart is only called after an explicit confirmation in the UI.
    pub fn continue_download(&mut self, id: u64, restart: bool) -> bool {
        self.continue_with(id, restart, None)
    }
    fn continue_with(&mut self, id: u64, restart: bool, replacement: Option<Url>) -> bool {
        if self.active() || self.journal.as_ref().is_some_and(|j| j.pending(id)) {
            return false;
        }
        let Some(i) = self.records.iter().position(|r| r.id == id) else {
            return false;
        };
        let Status::Paused(reason) = self.records[i].current.status else {
            return false;
        };
        let current = &self.records[i].current;
        if current.not_before > retry::now_ms() {
            return false;
        }
        if replacement.is_some()
            && current
                .receipt
                .as_ref()
                .is_none_or(|r| r.sealed || !r.resumable())
        {
            return false;
        }
        if !restart && replacement.is_none() && matches!(reason, PauseReason::Restart(_)) {
            return false;
        }
        let mut record = self.records.remove(i);
        if restart || reason == PauseReason::Start {
            let receipt = record.current.receipt.take();
            record.current = Snapshot::new(&record.request);
            record.current.receipt = receipt;
        } else {
            record.current.status = Status::Resuming;
        }
        self.submit_with(record, replacement);
        true
    }

    pub fn cancel_unsaved(&mut self, id: u64) {
        if let Some(r) = self
            .records
            .iter_mut()
            .find(|r| r.id == id && matches!(r.current.status, Status::Saving | Status::Unsaved(_)))
        {
            r.current.status = Status::Paused(PauseReason::Ready);
            self.discard(id, false);
        }
    }
    pub fn discard(&mut self, id: u64, remove: bool) {
        if self.cleaning() {
            return;
        }
        if let Some(r) = self
            .records
            .iter_mut()
            .find(|r| r.id == id && matches!(r.current.status, Status::Paused(_)))
        {
            if r.current.status == Status::Paused(PauseReason::Start) {
                r.current.status = Status::Cancelled;
                if remove {
                    self.remove(id)
                } else {
                    self.persist(id)
                }
                return;
            }
            self.cleanup = self.engine.discard(r, remove);
            r.current.status = if self.cleanup.is_some() {
                Status::Discarding
            } else {
                Status::Failed("Could not clean up the saved file.")
            };
        }
    }

    pub fn discard_all(&mut self) {
        self.cancel();
        if let Some(record) = self
            .records
            .iter()
            .find(|r| matches!(r.current.status, Status::Paused(_)))
        {
            self.discard(record.id, false);
        }
    }

    pub fn cancel(&mut self) {
        if let Some(attempt) = &mut self.active
            && let Some(record) = self.records.iter_mut().find(|r| r.id == attempt.id)
        {
            record.current.status = Status::Cancelling;
            record.current.progress.rate = 0;
            attempt.stop(engine::Stop::Cancel);
        }
    }
    pub fn remove(&mut self, id: u64) {
        let count = self.records.len();
        self.records.retain(|r| {
            r.id != id
                || !matches!(
                    r.current.status,
                    Status::Completed
                        | Status::Missing
                        | Status::Locked
                        | Status::Interrupted
                        | Status::Failed(_)
                        | Status::Cancelled
                )
        });
        if count != self.records.len()
            && let Some(j) = &mut self.journal
        {
            j.push(Change::Remove(id))
        }
    }
    pub fn poll(&mut self) {
        self.poll_history();
        if let Some(cleanup) = &mut self.cleanup
            && let Some(status) = cleanup.poll()
        {
            let id = cleanup.id;
            if let Some(r) = self.records.iter_mut().find(|r| r.id == id) {
                r.current.status = status;
                r.current.receipt = None;
            }
            let remove = cleanup.remove && status == Status::Cancelled;
            self.cleanup = None;
            if self.journal.is_none() {
                self.dispatch_next()
            }
            if remove {
                self.remove(id)
            } else {
                self.persist(id)
            }
        }
        if let Some(attempt) = &mut self.active
            && let Some(record) = self.records.iter_mut().find(|r| r.id == attempt.id)
            && attempt.poll(&mut record.current, self.engine.generation())
        {
            let id = attempt.id;
            if let Some(source) = record.current.source.take() {
                record.request.url = source
            }
            let hold = record.current.hold_queue;
            self.active = None;
            self.persist(id);
            if hold && self.schedule.len() > 0 {
                self.pause_queue()
            }
            if self.journal.is_none() {
                self.dispatch_next()
            }
        }
    }
}
