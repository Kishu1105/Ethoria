mod client;
mod engine;
pub mod filename;
pub mod progress;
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
pub enum Status {
    Connecting,
    Downloading,
    Cancelling,
    Cancelled,
    Completed,
    Failed(&'static str),
}
impl Status {
    pub fn active(self) -> bool {
        matches!(
            self,
            Self::Connecting | Self::Downloading | Self::Cancelling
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
            Category::Paused => false,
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
    pub fn cancel(&mut self) {
        if let Some(attempt) = &mut self.active
            && let Some(record) = self.records.iter_mut().find(|r| r.id == attempt.id)
        {
            record.current.status = Status::Cancelling;
            attempt.cancel();
        }
    }
    pub fn remove(&mut self, id: u64) {
        self.records
            .retain(|r| r.id != id || r.current.status.active());
    }
    pub fn poll(&mut self) {
        if let Some(attempt) = &mut self.active
            && let Some(record) = self.records.iter_mut().find(|r| r.id == attempt.id)
            && attempt.poll(&mut record.current)
        {
            self.active = None;
        }
    }
}
