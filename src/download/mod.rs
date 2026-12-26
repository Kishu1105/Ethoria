pub mod allocation;
pub mod bandwidth;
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
    persistence::{Change, Journal, Outcome},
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
    pub fn configurable(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Downloading
                | Self::Connecting
                | Self::Resuming
                | Self::Verifying
                | Self::Waiting(..)
                | Self::Paused(_)
                | Self::Failed(_)
                | Self::Cancelled
        )
    }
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

#[derive(Clone, Copy)]
pub enum Hold {
    Network,
    Destination,
    Journal,
}
#[derive(Clone)]
pub struct Snapshot {
    pub hold_queue: Option<Hold>,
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
            hold_queue: None,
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
    pub priority: allocation::Priority,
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
    active: std::collections::HashMap<u64, engine::Attempt>,
    limit: Option<u8>,
    pending_resumes: Vec<u64>,
    queue_deadline: Option<u64>,
    cleanup: Option<engine::Cleanup>,
}

impl Library {
    pub fn restore(mut journal: Journal, next_id: u64) -> Self {
        let mut engine = engine::Engine::default();
        for (id, limit) in std::mem::take(&mut journal.speeds) {
            engine.bandwidth.set(id, limit);
        }
        Self {
            engine,
            restoring: true,
            limit: journal.prefs.simultaneous,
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
        let active = self.active_ids();
        if let Some(j) = &mut self.journal
            && !j.busy()
        {
            self.records.retain(|r| {
                !matches!(r.current.status, Status::Completed | Status::Missing)
                    && !(all && matches!(r.current.status, Status::Failed(_) | Status::Cancelled))
            });
            j.push(Change::Clear { all, active })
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
        if self.slots() >= self.limit() || self.active.len() >= 8 {
            return;
        }
        if let Some(r) = self
            .records
            .iter_mut()
            .find(|r| r.id == id && matches!(r.current.status, Status::Unsaved(_)))
        {
            r.current.status = Status::Pausing;
            if let Some(a) =
                self.engine
                    .submit(r, self.journal.as_ref().map(Journal::writer), None, false)
            {
                self.active.insert(a.generation, a);
            }
        }
    }
    pub fn can_pause_exit(&self) -> bool {
        self.journal.is_some()
            && self.active()
            && self
                .records
                .iter()
                .filter(|r| r.current.status.active())
                .all(Self::pausable)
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
        let attempt = self.engine.submit(
            &mut record,
            self.journal.as_ref().map(Journal::writer),
            replacement,
            self.limit() > 1,
        );
        self.records.insert(0, record);
        if let Some(a) = attempt {
            self.active.insert(a.generation, a);
        } else {
            self.persist(id)
        }
    }
    fn poll_history(&mut self) {
        let Some(j) = &mut self.journal else { return };
        let Some((op, outcome)) = j.poll() else {
            return;
        };
        match (op, outcome) {
            (_, Outcome::Loaded(page)) => {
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
            (Change::Save(r), Outcome::Applied)
                if matches!(r.current.status, Status::Paused(_)) =>
            {
                if let Some(saved) = self
                    .records
                    .iter_mut()
                    .find(|v| v.id == r.id && v.current.status == Status::Saving)
                {
                    saved.current.status = r.current.status;
                }
            }
            (
                Change::Remove(id) | Change::Queue(crate::queue::Edit::Remove(id)),
                Outcome::Applied,
            ) => {
                self.engine.bandwidth.retire(&[id]);
            }
            (_, Outcome::Cleared(ids)) => {
                // SQLite also sees rows below the history cursor and locked
                // rows whose protected details could not be decoded.
                self.records.retain(|r| {
                    r.current.status != Status::Locked || ids.binary_search(&r.id).is_err()
                });
                self.engine.bandwidth.retire(&ids);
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
        !self.active.is_empty()
    }
    pub fn rate(&self) -> u64 {
        self.records
            .iter()
            .filter(|r| r.current.status == Status::Downloading)
            .map(|r| r.current.progress.rate)
            .fold(0, u64::saturating_add)
    }
    pub fn start(&mut self, request: Request) -> bool {
        if !self.fits(&request.url)
            || self.records.iter().any(|r| {
                (r.current.status.active() || r.current.status == Status::Queued)
                    && r.request.url == request.url
                    && r.request.edited == request.edited
                    && r.request.folder == request.folder
            })
        {
            return false;
        }
        if self.next_id >= i64::MAX as u64 - 1 {
            return false;
        }
        self.next_id += 1;
        let record = Record {
            priority: Default::default(),
            id: self.next_id,
            current: Snapshot::new(&request),
            request,
        };
        self.submit(record);
        true
    }
    pub fn retry(&mut self, id: u64) {
        if !self.can_launch(id) || self.journal.as_ref().is_some_and(|j| j.pending(id)) {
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

    #[cfg(test)]
    pub fn pause(&mut self) {
        assert_eq!(self.active.len(), 1);
        self.pause_id(self.active.values().next().unwrap().id)
    }
    pub fn pause_id(&mut self, id: u64) {
        if let Some(attempt) = self.active.values_mut().find(|a| a.id == id)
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

    #[cfg(test)]
    pub fn retry_now(&self) {
        if let Some(a) = self.active.values().next() {
            self.retry_now_id(a.id)
        }
    }
    pub fn retry_now_id(&self, id: u64) {
        if let Some(a) = self.active.values().find(|a| a.id == id)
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
        if self.journal.as_ref().is_some_and(|j| j.pending(id)) {
            return false;
        }
        let Some(i) = self.records.iter().position(|r| r.id == id) else {
            return false;
        };
        let Status::Paused(reason) = self.records[i].current.status else {
            return false;
        };
        if !self.fits(replacement.as_ref().unwrap_or(&self.records[i].request.url)) {
            return false;
        }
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
        self.cancel_resume(id);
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
        self.cancel_resume(id);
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
        for id in self.active_ids() {
            self.cancel_id(id)
        }
    }
    pub fn cancel_id(&mut self, id: u64) {
        if let Some(attempt) = self
            .active
            .values_mut()
            .find(|a| a.id == id && a.controllable())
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
        if count != self.records.len() {
            self.cancel_resume(id);
            if let Some(j) = &mut self.journal {
                j.push(Change::Remove(id))
            } else {
                self.engine.bandwidth.retire(&[id]);
            }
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
        let mut done = Vec::new();
        let mut changed = self.queue_deadline.is_some_and(|d| d <= retry::now_ms());
        self.active.retain(|generation, attempt| {
            let slot = attempt.slot;
            if matches!(attempt.host.has_changed(), Ok(true)) {
                attempt.host.mark_unchanged();
                changed = true
            }
            if let Some(record) = self.records.iter_mut().find(|r| r.id == attempt.id)
                && attempt.poll(&mut record.current, *generation)
            {
                if let Some(source) = record.current.source.take() {
                    record.request.url = source
                }
                done.push((attempt.id, record.current.hold_queue));
                return false;
            }
            changed |= slot != attempt.slot;
            true
        });
        if changed || !done.is_empty() {
            let hold = done.iter().any(|&(id, h)| {
                let Some(reason) = h else { return false };
                let Some(file) = self.records.iter().find(|r| r.id == id) else {
                    return true;
                };
                // Keep healthy destinations moving. A failed journal write
                // still stops dispatch through the journal's own error state.
                !self.records.iter().any(|r| {
                    r.current.status == Status::Queued
                        && match reason {
                            Hold::Destination => r.request.folder != file.request.folder,
                            Hold::Network => {
                                retry::host(&r.request.url) != retry::host(&file.request.url)
                            }
                            Hold::Journal => false,
                        }
                })
            });
            for (id, _) in done {
                if !self.records.iter().any(|r| {
                    r.id == id
                        && matches!(
                            r.current.status,
                            Status::Paused(
                                PauseReason::Ready | PauseReason::Start | PauseReason::Retry(_)
                            )
                        )
                }) {
                    self.cancel_resume(id);
                }
                self.persist(id);
            }
            if hold && self.schedule.len() > 0 {
                self.pause_queue()
            }
            self.dispatch_next();
        }
    }
}
