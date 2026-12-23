use super::{
    PauseReason, Receipt, Record, Request, Snapshot, Status, client, filename, progress::Meter,
    range::Resource, storage::Partial,
};
use std::{
    collections::HashMap,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

const SAMPLE: Duration = Duration::from_millis(200);
const WORKER_ERROR: &str = "Download worker unavailable. Retry the download.";

pub enum Stop {
    Pause,
    Cancel,
}

struct Job {
    id: u64,
    request: Request,
    events: watch::Sender<Snapshot>,
    stop: oneshot::Receiver<Stop>,
}

pub struct Attempt {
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
    pub fn poll(&mut self, current: &mut Snapshot) -> bool {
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
    pub fn submit(&mut self, record: &mut Record) -> Option<Attempt> {
        if self.ensure_worker().is_none() {
            record.current.status = Status::Failed(WORKER_ERROR);
            return None;
        }
        // A fresh pair of channels per attempt prevents old updates crossing a retry.
        let (events, updates) = watch::channel(record.current.clone());
        let (stop, rx) = oneshot::channel();
        let job = Job {
            id: record.id,
            request: record.request.clone(),
            events,
            stop: rx,
        };
        if self.queue.as_ref()?.try_send(job).is_err() {
            record.current.status = Status::Failed(WORKER_ERROR);
            return None;
        }
        Some(Attempt {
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
            let mut retained = saved.remove(&job.id);
            let resuming = snapshot.status == Status::Resuming;
            if retained.is_none()
                && let Some(r) = &snapshot.receipt
                && let Some(resource) = Resource::restore(&r.remote)
                && let Ok(file) = Partial::reopen(&job.request.folder, &r.stamp, r.offset)
            {
                retained = Some(Saved {
                    file,
                    resource,
                    offset: r.offset,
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
            let result = if saving_again {
                if let Some(entry) = retained.as_mut() {
                    pause(entry, &mut snapshot, entry.resource.pause_reason())
                } else {
                    Err(WORKER_ERROR)
                }
            } else {
                match &client {
                    Ok(client) => {
                        let future = transfer(client, &mut job, &mut snapshot, &mut retained);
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
            // A local write/sync/finalization error must not throw away a
            // previously validated prefix. Keep the handle even if rollback
            // itself fails, and require an explicit restart in that case.
            snapshot.status = match (result, retained.as_mut()) {
                (Err(e), Some(saved_file)) if resuming => {
                    snapshot.progress.bytes = saved_file.offset;
                    let reason = match saved_file.file.rollback(saved_file.offset) {
                        Ok(()) => PauseReason::Retry(e),
                        Err(reason) => PauseReason::Restart(reason),
                    };
                    Status::Paused(reason)
                }
                (other, _) => other.unwrap_or_else(Status::Failed),
            };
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

async fn transfer(
    client: &reqwest::Client,
    job: &mut Job,
    s: &mut Snapshot,
    retained: &mut Option<Saved>,
) -> Result<Status, &'static str> {
    let resuming = s.status == Status::Resuming;
    let mut response = if resuming {
        let Some(entry) = retained.as_mut() else {
            return Ok(Status::Paused(PauseReason::Restart(
                "Saved file missing or changed. Restart to download a fresh copy.",
            )));
        };
        let offset = match entry.file.verify(&job.request.folder, entry.offset) {
            Ok(n) => n,
            Err(e) => return Ok(Status::Paused(PauseReason::Restart(e))),
        };
        let result = tokio::select! {
            biased;
            _=&mut job.stop=>return Ok(Status::Cancelled),
            result=entry.resource.resume(client,offset,s.progress.total)=>result,
        };
        let (response, total) = match result {
            Ok(parts) => parts,
            Err(reason) => return Ok(Status::Paused(reason)),
        };
        if let Err(e) = entry.file.resume_writes(&job.request.folder, offset) {
            return Ok(Status::Paused(PauseReason::Restart(e)));
        }
        s.progress.bytes = offset;
        s.progress.total = Some(total);
        response
    } else {
        let response = tokio::select! {
            biased;
            _=&mut job.stop=>return Ok(Status::Cancelled),
            result=client::get(client,&job.request.url)=>result?,
        };
        let disposition = response
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|v| std::str::from_utf8(v.as_bytes()).ok());
        s.name = filename::choose(
            job.request.edited.as_deref(),
            disposition,
            response.url(),
            &job.request.url,
        );
        s.progress.total = response.content_length();
        *retained = Some(Saved {
            file: Partial::create(&job.request.folder, &s.name)?,
            resource: Resource::from_response(&response),
            offset: 0,
        });
        response
    };
    let entry = retained.as_mut().ok_or(WORKER_ERROR)?;
    s.can_pause_exit = entry.resource.pause_reason() == PauseReason::Ready
        && (resuming
            || response
                .headers()
                .get(reqwest::header::ACCEPT_RANGES)
                .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"bytes")));
    s.status = Status::Downloading;
    job.events.send_replace(s.clone());
    let start = s.progress.bytes;
    let mut meter = Meter::new(Instant::now());
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + SAMPLE, SAMPLE);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let framed_length = response.content_length().is_some();
    let outcome = loop {
        tokio::select! {
            biased;
            stop=&mut job.stop=>{
                if !matches!(stop,Ok(Stop::Pause)){return Ok(Status::Cancelled)}
                break Ok(true)
            },
            _=tick.tick()=>{
                s.progress.rate=meter.sample(Instant::now(),s.progress.bytes-start);
                job.events.send_modify(|latest| latest.progress = s.progress);
            }
            part=response.chunk()=>{
                let bytes=match part{
                    Ok(Some(bytes))=>bytes,
                    Ok(None) if s.progress.total.is_none_or(|n|n==s.progress.bytes)=>break Ok(false),
                    Ok(None)=>break Err("Incomplete transfer. The connection ended early."),
                    Err(e) if !e.is_timeout() && s.progress.total.is_some_and(|n|n!=s.progress.bytes)=>break Err("Incomplete transfer. The connection ended early."),
                    Err(e)=>break Err(client::network_error(&e)),
                };
                let next=s.progress.bytes.checked_add(bytes.len() as u64).ok_or("File too large.")?;
                if s.progress.total.is_some_and(|total|next>total){
                    if !resuming{return Err("The file exceeded its expected length.")}
                    entry.file.rollback(start)?;
                    s.progress.bytes=start;
                    return Ok(Status::Paused(PauseReason::Restart("Wrong response length. Restart is required.")))
                }
                entry.file.write(&bytes)?;
                s.progress.bytes=next;
            }
        }
    };
    // Release the response before syncing. A complete verified body wins a
    // simultaneous pause, so it cannot be stranded at the end of a file.
    drop(response);
    let full = s.progress.total == Some(s.progress.bytes);
    match outcome {
        Ok(true) if !full => return pause(entry, s, entry.resource.pause_reason()),
        Ok(true) if !framed_length => {
            return pause(
                entry,
                s,
                PauseReason::Restart(
                    "The transfer ended without a verified boundary. Restart is required.",
                ),
            );
        }
        Err(e)
            if resuming
                || (s.progress.bytes > 0
                    && entry.resource.pause_reason() == PauseReason::Ready) =>
        {
            return pause(
                entry,
                s,
                if full {
                    PauseReason::Restart("The server did not finish cleanly. Restart is required.")
                } else {
                    PauseReason::Retry(e)
                },
            );
        }
        Err(e) => return Err(e),
        _ => {}
    }
    entry.file.finish_writes(s.progress.bytes)?;
    if resuming {
        entry.file.verify(&job.request.folder, s.progress.bytes)?;
    }
    if outcome != Ok(true)
        && matches!(
            job.stop.try_recv(),
            Ok(Stop::Cancel) | Err(oneshot::error::TryRecvError::Closed)
        )
    {
        return Ok(Status::Cancelled);
    }
    s.name = entry.file.publish(&s.name)?;
    Ok(Status::Completed)
}
