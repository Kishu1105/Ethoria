//! One job owns every retry, disk barrier and publication for a single row.
//! Latency-sensitive GUI painting does not participate in the commit protocol.
use super::{
    Job, Meter, Partial, PauseReason, Receipt, Record, Resource, SAMPLE, Saved, Snapshot, Status,
    Stop, WORKER_ERROR, client, filename, pause,
};
use crate::download::{
    Hold,
    retry::{self, Backoff},
    storage,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const CHECKPOINT_BYTES: u64 = 8 * 1024 * 1024;
const CHECKPOINT_TIME: Duration = Duration::from_secs(5);
const INTERRUPTED: &str = "Connection lost. Resume to retry the saved bytes.";

impl Job {
    async fn commit(&self, s: &Snapshot) -> Result<(), &'static str> {
        if let Some(writer) = &self.writer {
            writer
                .save(Record {
                    priority: self.flow.priority(),
                    id: self.id,
                    request: self.request.clone(),
                    current: s.clone(),
                })
                .await
                .map_err(|e| e.0)?;
        }
        Ok(())
    }

    // Commit order: buffered bytes -> device -> identity/length -> SQLite.
    // Only the acknowledged offset becomes the rollback point.
    async fn checkpoint(
        &self,
        s: &mut Snapshot,
        entry: &mut Saved,
        status: Status,
    ) -> Result<(), &'static str> {
        let offset = s.progress.bytes;
        // An immediately preceding park or verified reopen already synced
        // this exact prefix. A new prefix or EOF always needs a disk barrier.
        if offset == 0 || entry.sealed || entry.offset != offset {
            tokio::task::block_in_place(|| entry.file.finish_writes(offset))?;
        }
        let mut stamp = entry.file.checkpoint(&self.request.folder, offset)?;
        stamp.allow_tail = !entry.sealed;
        let mut snapshot = s.clone();
        snapshot.status = status;
        snapshot.receipt = Some(Arc::new(Receipt {
            stamp,
            offset,
            remote: entry.resource.export(),
            sealed: entry.sealed,
        }));
        self.commit(&snapshot).await?;
        s.receipt = snapshot.receipt;
        entry.offset = offset;
        entry.file.remember_digest();
        Ok(())
    }
}

pub(super) async fn run(
    client: &reqwest::Client,
    job: &mut Job,
    s: &mut Snapshot,
    retained: &mut Option<Saved>,
) -> Result<Status, &'static str> {
    let mut backoff = Backoff::new(job.hosts.clone(), job.host.clone());
    let mut resuming = s.status == Status::Resuming;
    if !resuming && retained.is_none() {
        // Save the request before the first GET. This record alone never
        // authorizes touching any file, even if its name matches.
        job.commit(s)
            .await
            .inspect_err(|_| s.hold_queue = Some(Hold::Journal))?;
        if !job.request.folder.is_dir() {
            s.hold_queue = Some(Hold::Destination);
            return Err("Destination unavailable. Reconnect the drive or check the folder.");
        }
    }
    if let Some(entry) = retained.as_mut()
        && entry.sealed
    {
        return finalize(job, s, entry).await;
    }
    if let Some(url) = job.replacement.take() {
        let (Some(entry), Some(receipt)) = (retained.as_mut(), s.receipt.as_ref()) else {
            return Ok(Status::Paused(PauseReason::Restart(
                "Cannot verify the saved file. Keep it or restart.",
            )));
        };
        let check = entry.resource.replacement(
            client,
            &url,
            entry.offset,
            s.progress.total,
            (&receipt.stamp.digest, &job.flow),
            &mut backoff,
        );
        let verified = tokio::select! {
            biased;
            _=&mut job.stop=>return Ok(Status::Cancelled),
            v=check=>v,
        };
        match verified {
            Err(e) => {
                s.not_before = backoff.until;
                return Ok(Status::Paused(PauseReason::Retry(e)));
            }
            Ok(resource) => {
                entry.resource = resource;
                s.source = Some(url.clone());
                job.request.url = url;
            }
        }
    }
    loop {
        if resuming {
            s.status = Status::Resuming;
            s.progress.rate = 0;
            job.events.send_replace(s.clone());
        }
        let result = attempt(client, job, s, retained, &mut backoff).await;
        job.flow.release();
        backoff.release();
        // In-memory sessions have no recovery journal. Keep the manual
        // interruption behaviour for these sessions.
        if backoff.exhausted() && job.writer.is_some() {
            // Exhaustion is scoped to this remote. The scheduler can still
            // advance unrelated destinations.
            s.hold_queue = Some(Hold::Network);
            s.not_before = backoff.until;
            if s.progress.bytes == 0 {
                if let Some(empty) = retained.take() {
                    s.receipt = None;
                    empty.file.discard()?
                }
                return Ok(Status::Paused(PauseReason::Start));
            }
            if matches!(result, Ok(Status::Paused(PauseReason::Retry(_)))) {
                return Ok(Status::Paused(PauseReason::Retry(
                    "Interrupted after 5 retries. Choose Resume to try again.",
                )));
            }
        }
        let delay = if job.writer.is_some() {
            backoff.delay()
        } else {
            None
        };
        s.not_before = backoff.until;
        let Some(delay) =
            delay.filter(|_| matches!(result, Err(_) | Ok(Status::Paused(PauseReason::Retry(_)))))
        else {
            return match (result, retained.as_mut()) {
                (Err(message), Some(entry)) if entry.offset > 0 && !entry.sealed => {
                    s.progress.bytes = entry.offset;
                    match entry.file.rollback(entry.offset) {
                        Ok(()) => Ok(Status::Paused(PauseReason::Retry(message))),
                        Err(e) => Ok(Status::Unsaved(e)),
                    }
                }
                (other, _) => other,
            };
        };
        if s.progress.bytes == 0
            && let Some(empty) = retained.take()
        {
            s.receipt = None;
            empty.file.discard()?;
        }
        if let Some(entry) = retained.as_mut() {
            // The response has been dropped and the contiguous prefix parked.
            if entry.offset == 0 || entry.resource.pause_reason() != PauseReason::Ready {
                return result;
            }
            if let Err(e) = job.checkpoint(s, entry, Status::Waiting(0, false)).await {
                return Ok(Status::Unsaved(e));
            }
        } else if backoff.until != 0 {
            s.status = Status::Waiting(0, true);
            job.commit(s).await?;
        }
        if let Some(command) = wait(job, s, delay).await {
            return Ok(match command {
                Stop::Cancel => Status::Cancelled,
                Stop::Pause if retained.is_some() => Status::Paused(PauseReason::Ready),
                Stop::Pause => Status::Paused(PauseReason::Start),
            });
        }
        resuming = retained.is_some();
        if !resuming {
            s.status = Status::Connecting;
            job.events.send_replace(s.clone());
        }
    }
}

async fn wait(job: &mut Job, s: &mut Snapshot, delay: Duration) -> Option<Stop> {
    let start = Instant::now();
    let minimum = Duration::from_millis(s.not_before.saturating_sub(retry::now_ms()));
    let delay = delay.max(minimum);
    s.progress.rate = 0;
    let lend = delay.as_millis().div_ceil(1000) >= u128::from(super::LEND_SECONDS);
    loop {
        let remaining = delay.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            break;
        }
        let blocked = start.elapsed() < minimum;
        s.status = Status::Waiting(remaining.as_millis().div_ceil(1000) as u64, blocked);
        job.events.send_replace(s.clone());
        tokio::select! {
            biased;
            command=&mut job.stop=>return Some(command.unwrap_or(Stop::Cancel)),
            _=job.wake.notified(),if !blocked=>break,
            _=tokio::time::sleep(remaining.min(Duration::from_secs(1)))=>{}
        }
    }
    if lend && let Some(grant) = &job.grant {
        s.status = Status::Waiting(0, true);
        job.events.send_replace(s.clone());
        tokio::select! {biased;
        stop=&mut job.stop=>return Some(stop.unwrap_or(Stop::Cancel)),
        _=grant.notified()=>{}
        }
    }
    None
}

async fn finalize(
    job: &mut Job,
    s: &mut Snapshot,
    entry: &mut Saved,
) -> Result<Status, &'static str> {
    if job.writer.is_none() {
        s.name = entry.file.publish(&s.name)?;
        return Ok(Status::Completed);
    }
    // A sealed receipt means the HTTP body ended successfully. The chosen
    // name and digest must survive a crash on either side of the rename.
    entry.sealed = true;
    s.status = Status::Finalizing;
    s.progress.rate = 0;
    s.progress.total = Some(s.progress.bytes);
    job.events.send_replace(s.clone());
    let original = s.name.clone();
    for n in 0..10_000 {
        let candidate = storage::candidate(&original, n);
        if job
            .request
            .folder
            .join(&candidate)
            .try_exists()
            .unwrap_or(false)
        {
            continue;
        }
        s.name = candidate;
        if let Err(e) = job.checkpoint(s, entry, Status::Finalizing).await {
            return Ok(Status::Unsaved(e));
        }
        if let Err(e) = entry.file.verify(&job.request.folder, entry.offset) {
            return Ok(Status::Unsaved(e));
        }
        match entry.file.try_publish(&s.name) {
            Ok(true) => return Ok(Status::Completed),
            Ok(false) => continue,
            Err(e) => return Ok(Status::Unsaved(e)),
        }
    }
    Ok(Status::Unsaved(
        "Too many name conflicts. Free a filename and retry saving.",
    ))
}
async fn attempt(
    client: &reqwest::Client,
    job: &mut Job,
    s: &mut Snapshot,
    retained: &mut Option<Saved>,
    backoff: &mut Backoff,
) -> Result<Status, &'static str> {
    let resuming = s.status == Status::Resuming;
    let mut response = if resuming {
        let Some(entry) = retained.as_mut() else {
            if let Some(r) = &s.receipt
                && r.sealed
                && r.verified(&job.request.folder, Some(&s.name))
            {
                return Ok(Status::Completed);
            }
            return Ok(Status::Paused(
                if !s
                    .receipt
                    .as_ref()
                    .is_some_and(|r| r.blocked(&job.request.folder, &s.name))
                {
                    PauseReason::Restart(
                        "Saved file missing or changed. Restart to download a fresh copy.",
                    )
                } else {
                    PauseReason::Unavailable
                },
            ));
        };
        if entry.offset == 0 {
            return Ok(Status::Paused(PauseReason::Restart(
                "No bytes were committed. Restart to download again.",
            )));
        }
        let offset = match entry.file.verify(&job.request.folder, entry.offset) {
            Ok(n) => n,
            Err(e) => return Ok(Status::Paused(PauseReason::Restart(e))),
        };
        let result = tokio::select! {
            biased;
            stop=&mut job.stop=>return Ok(if matches!(stop,Ok(Stop::Pause)){Status::Paused(PauseReason::Ready)}else{Status::Cancelled}),
            result=entry.resource.resume(client,offset,s.progress.total,backoff)=>result,
        };
        let (response, total) = match result {
            Ok(parts) => parts,
            Err(reason) => return Ok(Status::Paused(reason)),
        };
        if let Err(message) =
            storage::check_space(&job.request.folder, Some(total.saturating_sub(offset)))
        {
            s.hold_queue = Some(Hold::Destination);
            return Ok(Status::Paused(PauseReason::Retry(message)));
        }
        // Change a strict paused receipt into a streaming receipt before
        // allowing any new writes. Even a crash before the next 8 MiB then
        // leaves a verifiable prefix with a permitted speculative tail.
        s.progress.total = Some(total);
        if job.writer.is_some()
            && let Err(e) = job.checkpoint(s, entry, Status::Downloading).await
        {
            return Ok(Status::Unsaved(e));
        }
        if let Err(e) = entry.file.resume_writes(&job.request.folder, offset) {
            return Ok(Status::Paused(PauseReason::Restart(e)));
        }
        s.progress.bytes = offset;
        response
    } else {
        let response = tokio::select! {
            biased;
            stop=&mut job.stop=>return Ok(if matches!(stop,Ok(Stop::Pause)){Status::Paused(PauseReason::Start)}else{Status::Cancelled}),
            result=client::get(client,&job.request.url,backoff)=>result?,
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
        storage::check_space(&job.request.folder, s.progress.total)
            .inspect_err(|_| s.hold_queue = Some(Hold::Destination))?;
        let mut created = Saved {
            file: Partial::create(&job.request.folder, &s.name)
                .inspect_err(|_| s.hold_queue = Some(Hold::Destination))?,
            resource: Resource::from_response(&response),
            offset: 0,
            sealed: false,
        };
        // Do not consume the body until SQLite acknowledges the synced empty
        // file's identity. A crash inside this gap can leave only an empty
        // file. On a failed commit we still own the exclusive creation handle.
        if job.writer.is_some()
            && let Err(e) = job.checkpoint(s, &mut created, Status::Downloading).await
        {
            s.hold_queue = Some(Hold::Journal);
            created.file.discard()?;
            return Err(e);
        }
        *retained = Some(created);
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
    let mut synced = Instant::now();
    let periodic = job.writer.is_some();
    #[cfg(test)]
    let periodic = periodic && std::env::var_os("ETHORIA_TEST_BASELINE_ONLY").is_none();
    // Keep at most one response frame. A sampling tick can interrupt a wait
    // without dropping the unconsumed suffix or the reader's FIFO position.
    let mut frame = None;
    let mut cursor = 0;
    let outcome = loop {
        // Check on the regular sampling tick too, including a stalled stream.
        if periodic
            && s.progress.bytes > entry.offset
            && s.progress.total != Some(s.progress.bytes)
            && (s.progress.bytes - entry.offset >= CHECKPOINT_BYTES
                || synced.elapsed() >= CHECKPOINT_TIME - Duration::from_millis((job.id % 8) * 60))
        {
            if let Err(e) = job.checkpoint(s, entry, Status::Downloading).await {
                return Ok(Status::Unsaved(e));
            }
            synced = Instant::now();
        }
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
            part=async {
                if frame.is_none(){frame=response.chunk().await?;}
                let Some(data)=frame.as_ref() else{return Ok::<_,reqwest::Error>(None)};
                Ok(Some(job.flow.take(data.len()-cursor).await))
            }=>{
                let count=match part{
                    Ok(Some(n))=>n,
                    Ok(None) if s.progress.total.is_none_or(|n|n==s.progress.bytes)=>break Ok(false),
                    Ok(None)=>{backoff.disconnected();break Err(INTERRUPTED)},
                    Err(e)=>break Err(backoff.network(&e)),
                };
                let data=frame.as_ref().ok_or(WORKER_ERROR)?;
                let bytes=&data[cursor..cursor+count];
                let next=s.progress.bytes.checked_add(count as u64).ok_or("File too large.")?;
                if s.progress.total.is_some_and(|total|next>total){
                    if !resuming && entry.offset==0{return Err("The file exceeded its expected length.")}
                    entry.file.rollback(entry.offset)?;
                    s.progress.bytes=entry.offset;
                    return Ok(Status::Paused(PauseReason::Restart("Wrong response length. Restart is required.")))
                }
                entry.file.write(bytes).inspect_err(|_|s.hold_queue=Some(Hold::Destination))?;
                s.progress.bytes=next;
                cursor+=count;
                if cursor==data.len(){frame=None;cursor=0}
            }
        }
    };
    // Release the response before syncing. A complete verified body wins a
    // simultaneous pause, so it cannot be stranded at the end of a file.
    drop(response);
    backoff.release();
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
        Err(_) if s.persistent && s.progress.bytes > 0 => {
            return pause(entry, s, entry.resource.pause_reason());
        }
        Err(e) => return Err(e),
        _ => {}
    }
    if !s.persistent {
        entry.file.finish_writes(s.progress.bytes)?;
    }
    if resuming && !s.persistent {
        entry.file.verify(&job.request.folder, s.progress.bytes)?;
    }
    if outcome != Ok(true)
        && matches!(
            job.stop.try_recv(),
            Ok(Stop::Cancel) | Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        )
    {
        return Ok(Status::Cancelled);
    }
    finalize(job, s, entry).await
}
