mod transfer;
use super::{
    PauseReason, Receipt, Record, Request, Snapshot, Status, client, filename, progress::Meter,
    range::Resource, storage::Partial,
};
use std::sync::{Arc, Mutex};
use std::{collections::HashMap, thread, time::Duration};
use tokio::sync::{mpsc, oneshot, watch};

const SAMPLE: Duration = Duration::from_millis(200);
const WORKER_ERROR: &str = "Download worker unavailable. Retry the download.";

pub enum Stop {
    Pause,
    Cancel,
}

// Short backoffs retain their assignment. A long backoff may lend its
// slot, but the worker then has to await a fresh grant before reconnecting.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Assigned,
    Sleeping,
    Requested,
}
pub const LEND_SECONDS: u64 = 10;
struct Job {
    flow: super::bandwidth::Flow,
    host: watch::Sender<String>,
    grant: Option<Arc<tokio::sync::Notify>>,
    hosts: super::retry::Hosts,
    id: u64,
    writer: Option<crate::persistence::Writer>,
    replacement: Option<reqwest::Url>,
    wake: std::sync::Arc<tokio::sync::Notify>,
    request: Request,
    events: watch::Sender<Snapshot>,
    stop: oneshot::Receiver<Stop>,
}

pub struct Attempt {
    pub slot: Slot,
    grant: Option<Arc<tokio::sync::Notify>>,
    pub generation: u64,
    pub host: watch::Receiver<String>,
    pub wake: std::sync::Arc<tokio::sync::Notify>,
    pub id: u64,
    updates: watch::Receiver<Snapshot>,
    stop: Option<oneshot::Sender<Stop>>,
}

impl Attempt {
    pub fn admit(&mut self) {
        assert!(self.slot == Slot::Requested);
        self.slot = Slot::Assigned;
        self.grant.as_ref().unwrap().notify_one();
    }
    pub fn controllable(&self) -> bool {
        self.stop.is_some()
    }
    pub fn stop(&mut self, command: Stop) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(command);
        }
    }
    pub fn poll(&mut self, current: &mut Snapshot, generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        let changed = self.updates.has_changed();
        if matches!(changed, Ok(false)) {
            return false;
        }
        let latest = self.updates.borrow_and_update();
        if !latest.status.active() {
            *current = latest.clone();
            return true;
        }
        if changed.is_err() {
            current.status = Status::Failed(WORKER_ERROR);
            return true;
        }
        if !matches!(current.status, Status::Pausing | Status::Cancelling) {
            if self.grant.is_some()
                && let Status::Waiting(n, _) = latest.status
            {
                if n == 0 {
                    self.slot = Slot::Requested
                } else if n >= LEND_SECONDS {
                    self.slot = Slot::Sleeping
                }
            }
            current.clone_from(&latest);
        }
        false
    }
}

struct Discard {
    restore: Option<(std::path::PathBuf, std::sync::Arc<Receipt>)>,
    id: u64,
    done: oneshot::Sender<Status>,
}
pub struct Cleanup {
    pub id: u64,
    pub remove: bool,
    done: oneshot::Receiver<Status>,
}
impl Cleanup {
    pub fn poll(&mut self) -> Option<Status> {
        match self.done.try_recv() {
            Ok(status) => Some(status),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => Some(Status::Failed(WORKER_ERROR)),
        }
    }
}

#[derive(Default)]
pub struct Engine {
    pub bandwidth: super::bandwidth::Bandwidth,
    pub hosts: super::retry::Hosts,
    generation: u64,
    queue: Option<mpsc::Sender<Job>>,
    cleanup: Option<mpsc::Sender<Discard>>,
}
impl Engine {
    pub fn discard(&mut self, record: &Record, remove: bool) -> Option<Cleanup> {
        self.ensure_worker()?;
        let id = record.id;
        let restore = record
            .current
            .receipt
            .clone()
            .map(|r| (record.request.folder.clone(), r));
        let (tx, done) = oneshot::channel();
        self.cleanup
            .as_ref()?
            .try_send(Discard {
                id,
                done: tx,
                restore,
            })
            .ok()?;
        Some(Cleanup { id, remove, done })
    }
    fn ensure_worker(&mut self) -> Option<()> {
        if self.queue.as_ref().is_none_or(|q| q.is_closed()) {
            let (tx, rx) = mpsc::channel(8);
            let (cleanup, commands) = mpsc::channel(1);
            if thread::Builder::new()
                .name("ethoria-transfer".into())
                .spawn(move || worker(rx, commands))
                .is_err()
            {
                return None;
            }
            self.queue = Some(tx);
            self.cleanup = Some(cleanup);
        }
        Some(())
    }
    pub fn submit(
        &mut self,
        record: &mut Record,
        writer: Option<crate::persistence::Writer>,
        replacement: Option<reqwest::Url>,
        lend: bool,
    ) -> Option<Attempt> {
        if self.ensure_worker().is_none() {
            record.current.status = Status::Failed(WORKER_ERROR);
            return None;
        }
        // A fresh pair of channels per attempt prevents old updates crossing a retry.
        let (events, updates) = watch::channel(record.current.clone());
        let (stop, rx) = oneshot::channel();
        let wake = std::sync::Arc::new(tokio::sync::Notify::new());
        let host =
            super::retry::host(replacement.as_ref().unwrap_or(&record.request.url)).to_owned();
        let (report_host, host) = watch::channel(host);
        let grant = lend.then(|| Arc::new(tokio::sync::Notify::new()));
        let job = Job {
            flow: self.bandwidth.flow(record.id, record.priority),
            host: report_host,
            grant: grant.clone(),
            hosts: self.hosts.clone(),
            writer,
            replacement,
            wake: wake.clone(),
            id: record.id,
            request: record.request.clone(),
            events,
            stop: rx,
        };
        if self.queue.as_ref()?.try_send(job).is_err() {
            record.current.status = Status::Failed(WORKER_ERROR);
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        Some(Attempt {
            grant,
            slot: Slot::Assigned,
            host,
            generation: self.generation,
            wake,
            id: record.id,
            updates,
            stop: Some(stop),
        })
    }
}

struct Saved {
    file: Partial,
    resource: Resource,
    offset: u64,
    sealed: bool,
}

fn discard(saved: Option<Saved>, command: Discard) {
    let status = match saved {
        Some(entry) => {
            let check = match command.restore {
                Some((folder, stamp)) => entry.file.verify(&folder, stamp.offset).map(|_| ()),
                None => Ok(()),
            };
            check
                .and_then(|_| entry.file.discard())
                .map_or_else(Status::Failed, |()| Status::Cancelled)
        }
        None if command.restore.is_some() => {
            let (folder, r) = command.restore.unwrap();
            Partial::reopen(&folder, &r.stamp, r.offset)
                .and_then(Partial::discard)
                .map_or_else(Status::Failed, |()| Status::Cancelled)
        }
        None => Status::Failed("The saved file is no longer available."),
    };
    let _ = command.done.send(status);
}

pub(super) fn transfer_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(12)
        .enable_all()
        .build()
}

// Run the real Normal path in a synthetic directory without a history writer.
#[cfg(test)]
pub(super) async fn diagnostic_normal(
    client: &reqwest::Client,
    request: Request,
    id: u64,
    flow: super::bandwidth::Flow,
    hosts: super::retry::Hosts,
) -> Result<String, &'static str> {
    let mut snapshot = Snapshot::new(&request);
    let (_stop, stop) = oneshot::channel();
    let mut job = Job {
        request,
        id,
        flow,
        hosts,
        host: watch::channel(String::new()).0,
        grant: None,
        replacement: None,
        writer: None,
        wake: Arc::default(),
        events: watch::channel(snapshot.clone()).0,
        stop,
    };
    match transfer::run(client, &mut job, &mut snapshot, &mut None).await? {
        Status::Completed => Ok(snapshot.name),
        _ => Err("Normal transfer did not complete"),
    }
}

fn worker(mut queue: mpsc::Receiver<Job>, mut cleanup: mpsc::Receiver<Discard>) {
    let Ok(runtime) = transfer_runtime() else {
        return;
    };
    runtime.block_on(async {
        let client = client::build();
        let saved = Arc::new(Mutex::new(HashMap::new()));
        loop {
            tokio::select! {
                Some(c)=cleanup.recv()=>{
                    let parked=saved.lock().unwrap().remove(&c.id);
                    tokio::task::spawn_blocking(move||discard(parked,c));
                },
                next=queue.recv()=>match next{
                    Some(job)=>{tokio::spawn(process(job,client.clone(),saved.clone()));},
                    None=>break
                },
            }
        }
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
}

// The library bounds tasks by live attempt channels. Only handoffs of
// parked handles take this lock, never disk or network operations.
async fn process(
    mut job: Job,
    client: Result<reqwest::Client, &'static str>,
    saved: Arc<Mutex<HashMap<u64, Saved>>>,
) {
    let mut snapshot = job.events.borrow().clone();
    snapshot.hold_queue = None;
    let mut retained = saved.lock().unwrap().remove(&job.id);
    let resuming = snapshot.status == Status::Resuming;
    if resuming {
        job.events.send_modify(|s| {
            s.status = Status::Verifying;
            s.progress.rate = 0;
        });
    }
    if retained.is_none()
        && let Some(r) = &snapshot.receipt
        && let Some(resource) = Resource::restore(&r.remote)
        && let Ok(file) =
            tokio::task::block_in_place(|| Partial::reopen(&job.request.folder, &r.stamp, r.offset))
    {
        retained = Some(Saved {
            file,
            resource,
            offset: r.offset,
            sealed: r.sealed,
        });
    }
    let saving_again = snapshot.status == Status::Pausing;
    if !resuming && !saving_again {
        // A confirmed restart can discard a verified file only.
        if let Some(old) = retained.take()
            && old.file.verify(&job.request.folder, old.offset).is_ok()
        {
            let _ = old.file.discard();
        }
        snapshot.receipt = None;
    }
    let result = if saving_again && !retained.as_ref().is_some_and(|s| s.sealed) {
        if let Some(entry) = retained.as_mut() {
            pause(entry, &mut snapshot, entry.resource.pause_reason())
        } else {
            Err(WORKER_ERROR)
        }
    } else {
        match &client {
            Ok(client) => transfer::run(client, &mut job, &mut snapshot, &mut retained).await,
            Err(message) => Err(*message),
        }
    };
    snapshot.status = result.unwrap_or_else(Status::Failed);
    snapshot.progress.rate = 0;
    if matches!(snapshot.status, Status::Paused(_))
        && matches!(job.stop.try_recv(), Ok(Stop::Cancel))
    {
        snapshot.status = Status::Cancelled;
    }
    if let Some(mut entry) = retained {
        if matches!(snapshot.status, Status::Paused(_)) && snapshot.persistent {
            match entry.file.checkpoint(&job.request.folder, entry.offset) {
                Ok(stamp) => {
                    snapshot.receipt = Some(std::sync::Arc::new(Receipt {
                        stamp,
                        sealed: entry.sealed,
                        offset: entry.offset,
                        remote: entry.resource.export(),
                    }))
                }
                Err(e) => {
                    snapshot.status = Status::Unsaved(e);
                }
            }
        }
        if matches!(snapshot.status, Status::Paused(_) | Status::Unsaved(_)) {
            saved.lock().unwrap().insert(job.id, entry);
        } else if snapshot.status == Status::Cancelled
            && let Err(reason) = entry.file.discard()
        {
            snapshot.status = Status::Failed(reason);
        }
    }
    if !matches!(snapshot.status, Status::Paused(_)) {
        snapshot.receipt = None;
    }
    // Once the terminal snapshot is visible the UI may remove this ID.
    drop(job.flow);
    job.events.send_replace(snapshot);
}

fn pause(entry: &mut Saved, s: &mut Snapshot, reason: PauseReason) -> Result<Status, &'static str> {
    if let Err(e) = entry.file.park(s.progress.bytes) {
        return Ok(Status::Unsaved(e));
    }
    entry.offset = s.progress.bytes;
    let reason = if entry.offset == 0 {
        PauseReason::Restart("No bytes were saved. Restart to begin again.")
    } else {
        reason
    };
    Ok(Status::Paused(reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_generation_and_lost_worker_release_only_owned_slot() {
        let request = Request {
            folder: std::path::PathBuf::new(),
            edited: None,
            url: "https://example.org/archive.zip".parse().unwrap(),
        };
        let mut state = Snapshot::new(&request);
        let (tx, updates) = watch::channel(state.clone());
        let mut attempt = Attempt {
            generation: 7,
            slot: Slot::Assigned,
            grant: None,
            host: watch::channel("example.org".to_owned()).1,
            wake: Arc::default(),
            id: 42,
            updates,
            stop: None,
        };
        tx.send_modify(|s| s.status = Status::Downloading);
        assert!(!attempt.poll(&mut state, 6));
        assert_eq!(state.status, Status::Connecting);
        assert!(!attempt.poll(&mut state, 7));
        assert_eq!(state.status, Status::Downloading);
        drop(tx);
        assert!(attempt.poll(&mut state, 7));
        assert_eq!(state.status, Status::Failed(WORKER_ERROR));
    }
}
