//! One database thread, one outstanding message. UI retains the operation
//! until commit is acknowledged, so a storage error can be retried in order.
mod database;
mod protection;
#[cfg(test)]
mod tests;
use crate::download::{Record, allocation::Priority, bandwidth::Limit};
use database::{Database, Page, Remaining};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

#[derive(Debug, Copy, Clone)]
pub struct Fault(pub &'static str);
type Result<T> = std::result::Result<T, Fault>;
const WORKER: Fault = Fault("Storage did not respond. Check the drive and reopen Ethoria.");
impl From<std::io::Error> for Fault {
    fn from(_: std::io::Error) -> Self {
        Self("Cannot access Ethoria's local data folder. Check permissions and available space.")
    }
}
impl From<rusqlite::Error> for Fault {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::*;
        Self(match e.sqlite_error_code() {
            Some(DatabaseBusy | DatabaseLocked) => {
                "History is locked. Close other users of the database and retry."
            }
            Some(DatabaseCorrupt | NotADatabase) => {
                "History is damaged. The original was preserved. Close Ethoria and restore a trusted backup."
            }
            Some(DiskFull) => "Storage is full. Free space and retry saving.",
            Some(ReadOnly | PermissionDenied | CannotOpen) => {
                "Cannot access history. Check write permission and retry."
            }
            _ => "Could not read or save history. Check the database and disk, then retry.",
        })
    }
}
// Only older profiles omit this field. A new profile starts at three.
fn legacy_limit() -> Option<u8> {
    Some(1)
}
fn read_limit<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<u8>, D::Error> {
    use serde::Deserialize;
    Ok(serde_json::Value::deserialize(d)?
        .as_u64()
        .filter(|n| (1..=8).contains(n))
        .map(|n| n as u8))
}
#[derive(Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Preferences {
    #[serde(default = "legacy_limit", deserialize_with = "read_limit")]
    pub simultaneous: Option<u8>,
    pub light: bool,
    #[serde(alias = "prism")]
    pub warp: bool,
    pub destination: Option<PathBuf>,
    pub size: Option<[f32; 2]>,
    pub position: Option<[f32; 2]>,
    pub maximized: bool,
    #[serde(skip)]
    pub fallback: bool,
}
#[derive(Clone)]
pub enum Change {
    Speed(u64, Limit),
    Priority(u64, Priority),
    Queue(crate::queue::Edit),
    Save(Box<Record>),
    Remove(u64),
    Clear { all: bool, active: Vec<u64> },
    Prefs(Preferences),
    Load(u64),
}
// A transfer waits for its own SQLite commit, independently of the GUI's
// latest-value progress channel. Neither a dropped frame nor a stale UI event
// can acknowledge a durability barrier.
enum Operation {
    Ui(Change),
    Checkpoint(Box<Record>, tokio::sync::oneshot::Sender<Result<()>>),
}
#[derive(Clone)]
pub struct Writer(tokio::sync::mpsc::Sender<Operation>);
impl Writer {
    pub async fn save(&self, record: Record) -> Result<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.0
            .send(Operation::Checkpoint(Box::new(record), tx))
            .await
            .map_err(|_| WORKER)?;
        rx.await.map_err(|_| WORKER)?
    }
}
pub enum Outcome {
    Applied,
    Loaded(Page),
    Cleared(Vec<u64>),
}

pub struct Journal {
    pub speeds: Vec<(u64, Limit)>,
    tx: tokio::sync::mpsc::Sender<Operation>,
    rx: Receiver<Result<Outcome>>,
    queue: VecDeque<Change>,
    waiting: bool,
    pub error: Option<Fault>,
    pub remaining: Remaining,
    pub invalid: bool,
    pub prefs: Preferences,
}
impl Journal {
    pub fn start(root: PathBuf) -> Result<(Self, u64)> {
        let (init, ready) = mpsc::sync_channel(1);
        let (tx, mut rx) = tokio::sync::mpsc::channel(10);
        let (reply, results) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("ethoria-history".into())
            .spawn(move || {
                let setup =
                    Database::open(&root).and_then(|db| Ok(((db.boot()?, db.speeds()?), db)));
                let (boot, mut db) = match setup {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = init.send(Err(e));
                        return;
                    }
                };
                if init.send(Ok(boot)).is_err() {
                    return;
                }
                while let Some(op) = rx.blocking_recv() {
                    let change = match op {
                        Operation::Ui(change) => change,
                        Operation::Checkpoint(record, ack) => {
                            let _ = ack.send(db.save(&record));
                            continue;
                        }
                    };
                    let result = match change {
                        Change::Priority(id, value) => {
                            db.set_priority(id, value).map(|_| Outcome::Applied)
                        }
                        Change::Speed(id, value) => {
                            db.set_speed(id, value).map(|_| Outcome::Applied)
                        }
                        Change::Queue(edit) => db.queue_edit(&edit).map(|_| Outcome::Applied),
                        Change::Load(cursor) => db.page(cursor).map(Outcome::Loaded),
                        Change::Save(r) => db.save(&r).map(|_| Outcome::Applied),
                        Change::Remove(id) => db.delete(id).map(|_| Outcome::Applied),
                        Change::Clear { all, active } => {
                            db.clear(all, &active).map(Outcome::Cleared)
                        }
                        Change::Prefs(p) => db.preferences(&p).map(|_| Outcome::Applied),
                    };
                    if reply.send(result).is_err() {
                        break;
                    }
                }
            })?;
        // Called before the event loop exists. Only preferences and the ID
        // high-water mark are needed to create the native window.
        let ((id, prefs), speeds) = ready
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| WORKER)??;
        let mut j = Self {
            speeds,
            tx,
            rx: results,
            queue: VecDeque::new(),
            waiting: false,
            error: None,
            remaining: Remaining::default(),
            invalid: false,
            prefs,
        };
        j.push(Change::Load(i64::MAX as u64));
        Ok((j, id))
    }
    pub fn writer(&self) -> Writer {
        Writer(self.tx.clone())
    }
    pub fn pending(&self, id: u64) -> bool {
        self.queue
            .iter()
            .any(|op| matches!(op,Change::Save(r) if r.id==id))
    }
    pub fn accepting_edits(&self) -> bool {
        self.error.is_none() && self.queue.len() < 16
    }
    pub fn busy(&self) -> bool {
        !self.queue.is_empty()
    }
    pub fn push(&mut self, change: Change) {
        // Coalesce rapid selector changes without replacing an in-flight write.
        if self.queue.len() > usize::from(self.waiting)
            && match (self.queue.back(), &change) {
                (Some(Change::Prefs(_)), Change::Prefs(_)) => true,
                (Some(Change::Priority(a, _)), Change::Priority(b, _))
                | (Some(Change::Speed(a, _)), Change::Speed(b, _)) => a == b,
                _ => false,
            }
        {
            self.queue.pop_back();
        }
        self.queue.push_back(change);
        self.dispatch();
    }
    fn dispatch(&mut self) {
        if !self.waiting
            && self.error.is_none()
            && let Some(next) = self.queue.front()
        {
            if self.tx.try_send(Operation::Ui(next.clone())).is_err() {
                self.error = Some(WORKER)
            } else {
                self.waiting = true;
            }
        }
    }
    pub fn failed_pause(&self) -> Option<u64> {
        match self.queue.front() {
            Some(Change::Save(r))
                if matches!(r.current.status, crate::download::Status::Paused(_)) =>
            {
                Some(r.id)
            }
            _ => None,
        }
    }
    pub fn cancel_failed(&mut self) {
        self.queue.pop_front();
        self.retry();
    }
    pub fn retry(&mut self) {
        self.error = None;
        self.dispatch()
    }
    pub fn poll(&mut self) -> Option<(Change, Outcome)> {
        if !self.waiting {
            return None;
        }
        let result = match self.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err(WORKER),
        };
        self.waiting = false;
        match result {
            Err(e) => {
                self.error = Some(e);
                None
            }
            Ok(outcome) => {
                let change = self.queue.pop_front()?;
                self.dispatch();
                Some((change, outcome))
            }
        }
    }
}
