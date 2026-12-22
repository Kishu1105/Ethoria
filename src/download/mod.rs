mod client;
mod engine;
pub mod filename;
pub mod progress;
mod range;
#[cfg(test)]
mod resume_tests;
mod storage;
#[cfg(test)]
mod tests;

use crate::models::Category;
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
    Retry(&'static str),
    Restart(&'static str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Connecting,
    Downloading,
    Pausing,
    Paused(PauseReason),
    Resuming,
    Discarding,
    Cancelling,
    Cancelled,
    Completed,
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
                | Self::Pausing
        )
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub name: String,
    pub progress: Progress,
    pub status: Status,
}

impl Snapshot {
    fn new(request: &Request) -> Self {
        Self {
            name: request.initial_name(),
            progress: Progress::default(),
            status: Status::Connecting,
        }
    }
}

pub struct Record {
    pub id: u64,
    pub request: Request,
    pub current: Snapshot,
}
impl Record {
    pub fn matches(&self, category: Category, lowercase_query: &str) -> bool {
        let in_category = match category {
            Category::All => true,
            Category::Active => self.current.status.active(),
            Category::Completed => self.current.status == Status::Completed,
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
    records: Vec<Record>,
    next_id: u64,
    engine: engine::Engine,
    active: Option<engine::Attempt>,
    cleanup: Option<engine::Cleanup>,
}

impl Library {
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
        self.next_id += 1;
        let mut record = Record {
            id: self.next_id,
            current: Snapshot::new(&request),
            request,
        };
        self.active = self.engine.submit(&mut record);
        self.records.insert(0, record);
        true
    }
    pub fn retry(&mut self, id: u64) {
        if self.active() {
            return;
        }
        if let Some(index) = self.records.iter().position(|r| {
            r.id == id && matches!(r.current.status, Status::Cancelled | Status::Failed(_))
        }) {
            let mut record = self.records.remove(index);
            record.current = Snapshot::new(&record.request);
            self.active = self.engine.submit(&mut record);
            self.records.insert(0, record);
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
            && record.current.status == Status::Downloading
        {
            record.current.status = Status::Pausing;
            record.current.progress.rate = 0;
            attempt.stop(engine::Stop::Pause);
        }
    }

    // A restart is only called after an explicit confirmation in the UI.
    pub fn continue_download(&mut self, id: u64, restart: bool) -> bool {
        if self.active() {
            return false;
        }
        let Some(i) = self.records.iter().position(|r| r.id == id) else {
            return false;
        };
        let Status::Paused(reason) = self.records[i].current.status else {
            return false;
        };
        if !restart && matches!(reason, PauseReason::Restart(_)) {
            return false;
        }
        let mut record = self.records.remove(i);
        if restart {
            record.current = Snapshot::new(&record.request);
        } else {
            record.current.status = Status::Resuming;
        }
        self.active = self.engine.submit(&mut record);
        self.records.insert(0, record);
        true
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
            self.cleanup = self.engine.discard(id, remove);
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
        self.records.retain(|r| {
            r.id != id
                || !matches!(
                    r.current.status,
                    Status::Completed | Status::Failed(_) | Status::Cancelled
                )
        });
    }
    pub fn poll(&mut self) {
        if let Some(cleanup) = &mut self.cleanup
            && let Some(status) = cleanup.poll()
        {
            let id = cleanup.id;
            if let Some(r) = self.records.iter_mut().find(|r| r.id == id) {
                r.current.status = status;
            }
            if cleanup.remove && status == Status::Cancelled {
                self.remove(id);
            }
            self.cleanup = None;
        }
        if let Some(attempt) = &mut self.active
            && let Some(record) = self.records.iter_mut().find(|r| r.id == attempt.id)
            && attempt.poll(&mut record.current)
        {
            self.active = None;
        }
    }
}
