mod transfer;
use super::{
    PauseReason, Receipt, Record, Request, Snapshot, Status, client, filename, progress::Meter,
    range::Resource, storage::Partial,
};
use std::{collections::HashMap, thread, time::Duration};
use tokio::sync::{mpsc, oneshot, watch};

const SAMPLE: Duration = Duration::from_millis(200);
const WORKER_ERROR: &str = "Download worker unavailable. Retry the download.";

pub enum Stop {
    Pause,
    Cancel,
}

struct Job {
    id: u64,
    writer: Option<crate::persistence::Writer>,
    replacement: Option<reqwest::Url>,
    wake: std::sync::Arc<tokio::sync::Notify>,
    request: Request,
    events: watch::Sender<Snapshot>,
    stop: oneshot::Receiver<Stop>,
}

pub struct Attempt {
    generation: u64,
    pub wake: std::sync::Arc<tokio::sync::Notify>,
    pub id: u64,
    updates: watch::Receiver<Snapshot>,
    stop: Option<oneshot::Sender<Stop>>,
}

impl Attempt {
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
    generation: u64,
    queue: Option<mpsc::Sender<Job>>,
    cleanup: Option<mpsc::Sender<Discard>>,
}
impl Engine {
    pub fn generation(&self) -> u64 {
        self.generation
    }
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
            let (tx, rx) = mpsc::channel(1);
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
    ) -> Option<Attempt> {
        if self.ensure_worker().is_none() {
            record.current.status = Status::Failed(WORKER_ERROR);
            return None;
        }
        // A fresh pair of channels per attempt prevents old updates crossing a retry.
        let (events, updates) = watch::channel(record.current.clone());
        let (stop, rx) = oneshot::channel();
        let wake = std::sync::Arc::new(tokio::sync::Notify::new());
        let job = Job {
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

fn discard(saved: &mut HashMap<u64, Saved>, command: Discard) {
    let status = match saved.remove(&command.id) {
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

fn worker(mut queue: mpsc::Receiver<Job>, mut cleanup: mpsc::Receiver<Discard>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    runtime.block_on(async {
        let client = client::build();
        // This thread is the only owner of file handles. Parked entries have
        // no network task, timer or per-download thread.
        let mut saved = HashMap::new();
        loop {
            let mut job = tokio::select! {
                Some(c)=cleanup.recv()=>{discard(&mut saved,c);continue},
                next=queue.recv()=>match next{Some(job)=>job,None=>break},
            };
            let mut snapshot = job.events.borrow().clone();
            snapshot.hold_queue = false;
            let mut retained = saved.remove(&job.id);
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
                && let Ok(file) = Partial::reopen(&job.request.folder, &r.stamp, r.offset)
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
                    Ok(client) => {
                        let future = transfer::run(client, &mut job, &mut snapshot, &mut retained);
                        tokio::pin!(future);
                        loop {
                            tokio::select! {
                                Some(c)=cleanup.recv()=>discard(&mut saved,c),
                                result=&mut future=>break result,
                            }
                        }
                    }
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
                    saved.insert(job.id, entry);
                } else if snapshot.status == Status::Cancelled
                    && let Err(reason) = entry.file.discard()
                {
                    snapshot.status = Status::Failed(reason);
                }
            }
            if !matches!(snapshot.status, Status::Paused(_)) {
                snapshot.receipt = None;
            }
            job.events.send_replace(snapshot);
        }
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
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
