//! One database thread, one outstanding message. UI retains the operation
//! until commit is acknowledged, so a storage error can be retried in order.
mod database;
mod protection;
#[cfg(test)]
mod tests;
use crate::download::Record;
use database::{Database, Page, Remaining};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender},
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
#[derive(Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Preferences {
    pub light: bool,
    pub prism: bool,
    pub destination: Option<PathBuf>,
    pub size: Option<[f32; 2]>,
    pub position: Option<[f32; 2]>,
    pub maximized: bool,
    #[serde(skip)]
    pub fallback: bool,
}
#[derive(Clone)]
pub enum Change {
    Save(Box<Record>),
    Remove(u64),
    Clear(bool),
    Prefs(Preferences),
    Load(u64),
}
pub struct Journal {
    tx: SyncSender<Change>,
    rx: Receiver<Result<Option<Page>>>,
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
        let (tx, rx) = mpsc::sync_channel(1);
        let (reply, results) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("ethoria-history".into())
            .spawn(move || {
                let setup = Database::open(&root).and_then(|db| Ok((db.boot()?, db)));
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
                while let Ok(change) = rx.recv() {
                    let result = match change {
                        Change::Load(cursor) => db.page(cursor).map(Some),
                        Change::Save(r) => db.save(&r).map(|_| None),
                        Change::Remove(id) => db.delete(id).map(|_| None),
                        Change::Clear(all) => db.clear(all).map(|_| None),
                        Change::Prefs(p) => db.preferences(&p).map(|_| None),
                    };
                    if reply.send(result).is_err() {
                        break;
                    }
                }
            })?;
        // Called before the event loop exists. Only preferences and the ID
        // high-water mark are needed to create the native window.
        let (id, prefs) = ready
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| WORKER)??;
        let mut j = Self {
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
    pub fn busy(&self) -> bool {
        !self.queue.is_empty()
    }
    pub fn push(&mut self, change: Change) {
        self.queue.push_back(change);
        self.dispatch();
    }
    fn dispatch(&mut self) {
        if !self.waiting
            && self.error.is_none()
            && let Some(next) = self.queue.front()
        {
            if self.tx.try_send(next.clone()).is_err() {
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
    pub fn poll(&mut self) -> Option<(Change, Option<Page>)> {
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
            Ok(page) => {
                let change = self.queue.pop_front()?;
                self.dispatch();
                Some((change, page))
            }
        }
    }
}
