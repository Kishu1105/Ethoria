use super::{
    Record, Request, Snapshot, Status, client, filename, progress::Meter, storage::Partial,
};
use std::{
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

const SAMPLE: Duration = Duration::from_millis(200);
const WORKER_ERROR: &str = "Download worker unavailable. Retry the download.";

struct Job {
    request: Request,
    events: watch::Sender<Snapshot>,
    stop: oneshot::Receiver<()>,
}

pub struct Attempt {
    pub id: u64,
    updates: watch::Receiver<Snapshot>,
    stop: Option<oneshot::Sender<()>>,
}

impl Attempt {
    pub fn cancel(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
    pub fn poll(&mut self, current: &mut Snapshot) -> bool {
        let changed = self.updates.has_changed();
        if matches!(changed, Ok(false)) {
            return false;
        }
        // The final snapshot remains readable after the job drops its sender.
        let latest = self.updates.borrow_and_update();
        if !latest.status.active() {
            *current = latest.clone();
            return true;
        }
        if changed.is_err() {
            current.status = Status::Failed(WORKER_ERROR);
            return true;
        }
        if current.status != Status::Cancelling {
            *current = latest.clone();
        }
        false
    }
}

#[derive(Default)]
pub struct Engine {
    queue: Option<mpsc::Sender<Job>>,
}
impl Engine {
    pub fn submit(&mut self, record: &mut Record) -> Option<Attempt> {
        if self.queue.as_ref().is_none_or(|q| q.is_closed()) {
            let (tx, rx) = mpsc::channel(1);
            if thread::Builder::new()
                .name("ethoria-transfer".into())
                .spawn(move || worker(rx))
                .is_err()
            {
                record.current.status = Status::Failed(WORKER_ERROR);
                return None;
            }
            self.queue = Some(tx);
        }
        // Separate channels per attempt prevent late updates crossing a retry boundary.
        let (events, updates) = watch::channel(record.current.clone());
        let (stop, rx) = oneshot::channel();
        let job = Job {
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

fn worker(mut queue: mpsc::Receiver<Job>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    // Keep the reactor alive between transfers to reclaim sockets promptly.
    runtime.block_on(async {
        let client = client::build();
        while let Some(mut job) = queue.recv().await {
            let mut snapshot = Snapshot::new(&job.request);
            let result = match &client {
                Ok(client) => transfer(client, &mut job, &mut snapshot).await,
                Err(message) => Err(*message),
            };
            snapshot.status = result.unwrap_or_else(Status::Failed);
            snapshot.progress.rate = 0;
            job.events.send_replace(snapshot);
        }
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
}

// The dedicated worker owns the synchronous bounded writer. Neither the GUI nor
// another download shares this thread. Cancellation drops the in-flight future.
async fn transfer(
    client: &reqwest::Client,
    job: &mut Job,
    s: &mut Snapshot,
) -> Result<Status, &'static str> {
    let mut response = tokio::select! {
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
    let mut file = Partial::create(&job.request.folder, &s.name)?;
    s.status = Status::Downloading;
    job.events.send_replace(s.clone());
    let mut meter = Meter::new(Instant::now());
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + SAMPLE, SAMPLE);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=&mut job.stop=>return Ok(Status::Cancelled),
            _=tick.tick()=>{
                s.progress.rate=meter.sample(Instant::now(),s.progress.bytes);
                job.events.send_modify(|latest| latest.progress = s.progress);
            }
            part=response.chunk()=>{
                let Some(bytes)=part.map_err(|e|{
                    if !e.is_timeout() && s.progress.total.is_some_and(|n|n!=s.progress.bytes){
                        "Incomplete transfer. The connection ended early."
                    } else { client::network_error(&e) }
                })? else {break};
                file.write(&bytes)?;
                s.progress.bytes+=bytes.len() as u64;
            }
        }
    }
    if s.progress.total.is_some_and(|n| n != s.progress.bytes) {
        return Err("Incomplete transfer. File length did not match.");
    }
    file.finish_writes(s.progress.bytes)?;
    if !matches!(
        job.stop.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ) {
        return Ok(Status::Cancelled);
    }
    // Once the atomic rename succeeds completion wins even if Cancel races with it.
    s.name = file.publish(&s.name)?;
    Ok(Status::Completed)
}
