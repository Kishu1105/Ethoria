//! Test-only network coordinator. The two scoped futures borrow one writer
//! and one file-level bandwidth turn. No reader outlives the transfer attempt.
use super::super::super::probe::{Failure, Identity, Probe, Request};
use super::{BLOCK, Command, Lease, Plan, Writer, tests::source};
use crate::download::{
    Request as Download,
    bandwidth::Flow,
    client, engine,
    retry::{Backoff, Hosts, host, now_ms},
};
use reqwest::{Client, Response, Url, header};
use ring::digest::{Context, SHA256};
use std::{
    cell::{Cell, RefCell},
    fs::File,
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore, watch},
    task::block_in_place,
};

#[path = "scaling.rs"]
mod scaling;
use scaling::{Controller, Point};

#[path = "sizing.rs"]
mod sizing;
use sizing::{Policy, Sample};

#[derive(Debug, PartialEq, Eq)]
enum Error {
    Protocol(Failure),
    Retry(u64),
    Cancelled,
    Storage,
    Network,
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone)]
struct Admission {
    hosts: Hosts,
    global: Arc<Semaphore>,
}

impl Default for Admission {
    fn default() -> Self {
        Self {
            hosts: Hosts::default(),
            global: Arc::new(Semaphore::new(16)),
        }
    }
}

type Ticket = (Backoff, OwnedSemaphorePermit);

impl Admission {
    fn gate(&self) -> Backoff {
        Backoff::new(self.hosts.clone(), watch::channel(String::new()).0)
    }

    fn spare(&self, url: &Url, primary_pending: bool) -> Option<Ticket> {
        if self.global.available_permits() < 2 + usize::from(primary_pending) {
            return None;
        }
        let permit = self.global.clone().try_acquire_owned().ok()?;
        let mut gate = self.gate();
        gate.try_spare(url, primary_pending)
            .then_some((gate, permit))
    }

    async fn enter(&self, url: &Url, backoff: &mut Backoff) -> OwnedSemaphorePermit {
        loop {
            backoff.enter(url).await;
            if let Ok(permit) = self.global.clone().try_acquire_owned() {
                return permit;
            }
            backoff.release();
            drop(self.global.acquire().await.expect("admission open"));
        }
    }
}

#[derive(Default, Debug)]
struct Stats {
    readers: usize,
    probe: Duration,
    verify: Duration,
    payload: u64,
    durable: u64,
    retries: usize,
    pending: usize,
    buffers: usize,
}

// Seed the first assignments from the existing probe. A slow probe is only a hint:
// connection setup can also dominate it. Never count backoff as latency.
// Leave at least eight assignments so a slow reader cannot own half a file.
fn request_extents(total: u64, probe: Duration, retries: usize) -> usize {
    if retries != 0 || probe < Duration::from_millis(50) {
        return 1;
    }
    sizing::ceiling(total)
}

struct Session {
    client: Client,
    admission: Admission,
    flow: Flow,
    turn: Mutex<()>,
    id: u64,
    url: Url,
    width: Option<usize>,
    adaptive: bool,
    prefix: Cell<Option<Duration>>,
    initial: usize,
    probe_headers: Cell<Duration>,
    writing: Cell<Duration>,
    window_opened: Notify,
    timeout: Duration,
    cancel: Arc<Notify>,
    charged: Cell<u64>,
    shaping: Cell<Duration>,
}

struct Stream {
    response: Response,
    headers: Duration,
    gate: Backoff,
    _permit: OwnedSemaphorePermit,
}

fn network(gate: &mut Backoff, e: &reqwest::Error) -> Error {
    gate.network(e);
    gate.diagnostic_retry().map_or(Error::Network, Error::Retry)
}

impl Session {
    fn new(url: Url, id: u64, flow: Flow, admission: Admission, client: Client) -> Self {
        Self {
            client,
            admission,
            id,
            url,
            flow,
            turn: Mutex::new(()),
            width: None,
            adaptive: false,
            prefix: Cell::default(),
            initial: 1,
            probe_headers: Cell::default(),
            writing: Cell::default(),
            window_opened: Notify::new(),
            timeout: Duration::from_secs(30),
            cancel: Arc::default(),
            charged: Cell::new(0),
            shaping: Cell::default(),
        }
    }

    async fn open(
        &self,
        pin: Option<&Identity>,
        request: Request<'_>,
        ticket: Option<Ticket>,
    ) -> Result<Stream> {
        let mut url = pin.map_or(&self.url, |p| &p.url).clone();
        let (mut gate, mut reserved) = match ticket {
            Some((gate, permit)) => (gate, Some(permit)),
            None => (self.admission.gate(), None),
        };
        for _ in 0..=10 {
            let permit = match reserved.take() {
                Some(permit) => permit,
                None => self.admission.enter(&url, &mut gate).await,
            };
            // Time only send-to-headers, after admission and cooldown.
            let prior = self.writing.get();
            let start = Instant::now();
            let response = self
                .client
                .get(url.clone())
                .headers(request.headers())
                .send()
                .await
                .map_err(|e| network(&mut gate, &e))?;
            let headers = start.elapsed().saturating_sub(self.writing.get() - prior);
            if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                if pin.is_some() {
                    return Err(Error::Protocol(Failure::ResourceChanged));
                }
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or(Error::Network)?;
                url = client::redirect(&url, location).map_err(|_| Error::Network)?;
                // Never follow a synthetic fixture outside loopback.
                if !matches!(host(&url), "127.0.0.1" | "localhost") {
                    return Err(Error::Network);
                }
                continue;
            }
            gate.response(&response);
            if let Some(until) = gate.diagnostic_retry() {
                return Err(Error::Retry(until));
            }
            return Ok(Stream {
                response,
                gate,
                _permit: permit,
                headers,
            });
        }
        Err(Error::Network)
    }

    // Only one allocation waiter per file even when both readers are ready.
    async fn charge(&self, mut bytes: usize) {
        if self.flow.unlimited() {
            self.charged.set(self.charged.get() + bytes as u64);
            return;
        }
        // Hold the turn across partial grants for this frame. Handing off
        // after each grant can leave both readers waiting behind other files.
        let _turn = self.turn.lock().await;
        let start = Instant::now();
        while bytes > 0 {
            let n = self.flow.take(bytes).await;
            self.charged.set(self.charged.get() + n as u64);
            bytes -= n;
        }
        // Count only the holder's service time. Waiting for the same
        // file's turn in the other lane would double-count throttling.
        self.shaping.set(self.shaping.get() + start.elapsed());
    }

    async fn probe(&self) -> Result<Identity> {
        let mut s = self.open(None, Request::Probe, None).await?;
        self.probe_headers.set(s.headers);
        let response = &mut s.response;
        let mut probe = Probe::accept(response.url(), response.status(), response.headers())
            .map_err(Error::Protocol)?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| network(&mut s.gate, &e))?
        {
            self.charge(chunk.len()).await;
            probe.receive(chunk.len() as u64).map_err(Error::Protocol)?;
        }
        probe.finish(true).map_err(Error::Protocol)
    }

    // Both readers are polled on the same task. A synchronous write by
    // either can delay polling the other's response.
    fn write<T>(&self, op: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let start = Instant::now();
        let result = block_in_place(op);
        self.writing.set(self.writing.get() + start.elapsed());
        result
    }

    async fn reader(
        &self,
        writer: &RefCell<Writer>,
        mut lease: Lease,
        ticket: Option<Ticket>,
    ) -> Result<Sample> {
        let span = super::Span {
            start: lease.span.start,
            end: lease.request_end,
        };
        let mut stream = self
            .open(Some(&lease.pin), Request::Pinned(&lease.pin, span), ticket)
            .await?;
        let headers = stream.headers;
        let body = Instant::now();
        let resp = &mut stream.response;
        // A size rejection can be retried as individual pinned ranges.
        // Never reinterpret a validator failure or a malformed 206.
        if span.end > lease.span.end
            && resp.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE
            && !resp.headers().contains_key(header::RETRY_AFTER)
        {
            return Err(Error::Retry(0));
        }
        let mut reader = {
            let mut w = writer.borrow_mut();
            w.plan
                .begin(&lease, resp.url(), resp.status(), resp.headers())
                .map_err(Error::Protocol)?;
            w.attach(lease.clone())?
        };
        let mut offset = span.start;
        let mut filled = 0;
        loop {
            let frame = tokio::time::timeout(self.timeout, resp.chunk())
                .await
                .map_err(|_| Error::Retry(0))?
                .map_err(|e| network(&mut stream.gate, &e))?;
            let Some(frame) = frame else { break };
            self.charge(frame.len()).await;
            if frame.len() as u64 > span.end - offset - filled as u64 {
                return Err(Error::Protocol(Failure::RecoveryRequired));
            }
            let mut bytes = &frame[..];
            while !bytes.is_empty() {
                let n = bytes
                    .len()
                    .min(BLOCK - filled)
                    .min((lease.span.end - offset) as usize - filled);
                let mut handoff = false;
                {
                    let mut w = writer.borrow_mut();
                    // A synchronous flush before reuse provides backpressure.
                    // This slot is empty at entry and never survives an issued write.
                    w.blocks[reader][0].bytes[filled..filled + n].copy_from_slice(&bytes[..n]);
                    filled += n;
                    bytes = &bytes[n..];
                    if filled != BLOCK && offset + filled as u64 != lease.span.end {
                        continue;
                    }
                    let cmd = Command {
                        download: self.id,
                        lease: lease.clone(),
                        offset,
                        len: filled,
                    };
                    w.enqueue(reader, cmd, |_| {})?;
                    self.write(|| w.flush(reader))?;
                    offset += filled as u64;
                    filled = 0;
                    // Include only the prefix's proportional share of setup.
                    // A delayed grouped response need not finish all 16 MiB
                    // before we can test a peer. No prefix trials on replay.
                    if self.adaptive && offset == 2 * BLOCK as u64 && lease.attempt == 1 {
                        let pieces = (span.len() / offset) as u32;
                        let elapsed = body.elapsed() + headers / pieces;
                        if self.writing.get() < elapsed * 3 / 4 {
                            self.prefix.set(Some(elapsed));
                            self.window_opened.notify_one();
                            handoff = true;
                        }
                    }
                    // Sync full interior extents even if the next read
                    // fails. Keep the final receipt pending until clean EOF.
                    if offset == lease.span.end && offset < span.end {
                        // If the peer exhausted the window, even a single
                        // interior receipt can expose new work for it.
                        let waiting = w.plan.frontier == lease.span.start
                            && w.plan.window.back().is_some_and(|last| {
                                last.span.end < lease.pin.total
                                    && matches!(last.phase, super::super::Phase::Durable)
                            });
                        self.write(|| w.seal(reader))?;
                        if waiting {
                            self.window_opened.notify_one();
                        }
                        w.plan.advance(&mut lease).map_err(Error::Protocol)?;
                        reader = w.attach(lease.clone())?;
                    }
                }
                // Buffered frames can keep this future ready. Release the
                // writer and give the coordinator one turn before continuing.
                if handoff {
                    tokio::task::yield_now().await;
                }
            }
        }
        drop(stream);
        if offset != span.end || filled != 0 {
            return Err(Error::Retry(0));
        }
        self.write(|| writer.borrow_mut().seal(reader))?;
        Ok(Sample {
            headers,
            service: body.elapsed(),
            bytes: span.end - span.start,
        })
    }

    async fn wait_retry(&self, budget: &mut Backoff, until: u64, stats: &mut Stats) -> Result<()> {
        budget.disconnected();
        let delay = budget.delay().ok_or(Error::Retry(until))?;
        stats.retries += 1;
        self.flow.release();
        let delay = delay.max(Duration::from_millis(until.saturating_sub(now_ms())));
        tokio::select! {
            _=self.cancel.notified()=>return Err(Error::Cancelled),
            _=tokio::time::sleep(delay)=>{}
        }
        Ok(())
    }

    // A request occupies its slot through validation, sync and receipt commit.
    // Only this coordinator leases work. Both pinned futures are dropped
    // before the caller can drain or reissue anything, including on cancel.
    async fn transfer(&self, w: &RefCell<Writer>, readers: usize) -> Result<()> {
        let mut policy = Policy::new(w.borrow().plan.pin.total, self.initial);
        let start = Instant::now();
        let mut scale = (self.adaptive && readers == 2).then(Controller::default);
        self.prefix.set(None);
        self.shaping.set(Duration::ZERO);
        self.writing.set(Duration::ZERO);
        let recovered = w.borrow().plan.progress.durable;
        let point = |plan: &Plan| Point {
            wall: start.elapsed(),
            written: self.writing.get(),
            durable: plan.progress.durable,
            remaining: plan.pin.total - plan.progress.useful,
            useful: plan.progress.useful,
            ceiling: self.flow.ceiling(),
            shaping: self.shaping.get(),
        };
        let reserve = |plan: &mut Plan, policy: &Policy, lane| {
            // Recovery always uses individual missing extents. Fixtures can
            // pin a width on the first attempt for transport regression tests.
            let width = if plan.attempt != 1 {
                1
            } else if let Some(width) = self.width {
                width
            } else {
                let available = plan
                    .window
                    .iter()
                    .skip_while(|s| !matches!(s.phase, super::super::Phase::Missing))
                    .take(4)
                    .take_while(|s| matches!(s.phase, super::super::Phase::Missing))
                    .count();
                policy.choose(lane, available, !self.flow.unlimited())
            };
            plan.reserve(width)
        };
        let mut first = std::pin::pin!(None);
        let mut second = std::pin::pin!(None);
        loop {
            // A full window can have no missing spans while its leading
            // extent is in flight. Wait on the live slot until it advances.
            {
                let plan = &mut w.borrow_mut().plan;
                let pending = first.is_none();
                if pending && let Some(lease) = reserve(plan, &policy, 0) {
                    first.set(Some(self.reader(w, lease, None)));
                }
                if readers == 2 && second.is_none() {
                    let ticket = if let Some(control) = scale.as_mut() {
                        let at = point(plan);
                        if let Some(elapsed) = self.prefix.take() {
                            control.prefix(elapsed, at);
                        }
                        if control.may_trial(plan.attempt, recovered, at)
                            && plan
                                .window
                                .iter()
                                .any(|s| matches!(s.phase, super::super::Phase::Missing))
                            && control.wants_peer(at, self.probe_headers.get())
                        {
                            let ticket = self.admission.spare(&plan.pin.url, pending);
                            control.admission(at, ticket.is_some());
                            ticket
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if (scale.is_none() || ticket.is_some())
                        && let Some(lease) = reserve(plan, &policy, 1)
                    {
                        second.set(Some(self.reader(w, lease, ticket)));
                    }
                }
                if first.is_none() && second.is_none() {
                    return if plan.complete() {
                        Ok(())
                    } else {
                        Err(Error::Storage)
                    };
                }
            }

            // Only poll occupied slots. Refill just the completed slot on
            // the next iteration without cancelling or restarting its peer.
            tokio::select! {
                _ = self.window_opened.notified(), if readers == 2 && (first.is_none() || second.is_none()) => {}
                result = async { first.as_mut().as_pin_mut().unwrap().await }, if first.is_some() => {
                    let sample = result?;
                    if let Some(control) = scale.as_mut() {
                        control.finish(0, &sample, point(&w.borrow().plan));
                    }
                    policy.observe(0, sample);
                    first.set(None);
                }
                result = async { second.as_mut().as_pin_mut().unwrap().await }, if second.is_some() => {
                    let sample = result?;
                    if let Some(control) = scale.as_mut() {
                        control.finish(1, &sample, point(&w.borrow().plan));
                    }
                    policy.observe(1, sample);
                    second.set(None);
                }
            }
        }
    }

    async fn drive(
        &self,
        w: &RefCell<Writer>,
        readers: usize,
        budget: &mut Backoff,
        stats: &mut Stats,
    ) -> Result<()> {
        loop {
            match self.transfer(w, readers).await {
                Err(Error::Retry(until)) => {
                    // One retry budget for the file. Advance the generation
                    // only after all unfinished leases have drained.
                    {
                        let mut writer = w.borrow_mut();
                        writer.drain_unfinished();
                        if !writer.plan.retry_attempt() {
                            return Err(Error::Storage);
                        }
                    }
                    self.wait_retry(budget, until, stats).await?;
                }
                result => return result,
            }
        }
    }

    async fn run(
        mut self,
        directory: &Path,
        readers: usize,
        expected: [u8; 32],
        stats: &mut Stats,
    ) -> Result<()> {
        assert!(readers <= 2 && matches!(host(&self.url), "127.0.0.1" | "localhost"));
        let mut budget = Backoff::default();
        let started = Instant::now();
        let pin = if readers == 0 {
            None
        } else {
            loop {
                let probe = tokio::select! {
                    biased;
                    _=self.cancel.notified()=>return Err(Error::Cancelled),
                    result=self.probe()=>result,
                };
                match probe {
                    Ok(pin) => break Some(pin),
                    Err(Error::Protocol(Failure::NormalFallback)) => break None,
                    Err(Error::Retry(until)) => self.wait_retry(&mut budget, until, stats).await?,
                    Err(err) => return Err(err),
                }
            }
        };
        if readers > 0 {
            stats.probe = started.elapsed();
        }
        let Some(pin) = pin else {
            // Probe admission has already been released. Reuse the same
            // account and the real Normal engine with no database writer.
            let _permit = self
                .admission
                .global
                .acquire()
                .await
                .expect("admission open");
            let request = Download {
                url: self.url,
                folder: directory.into(),
                edited: Some(NAME.into()),
            };
            let result = tokio::select! {
                biased;
                _=self.cancel.notified()=>return Err(Error::Cancelled),
                result=engine::diagnostic_normal(&self.client,request,self.id,self.flow,
                    self.admission.hosts.clone())=>result,
            };
            let path = directory.join(result.map_err(|_| Error::Network)?);
            let start = Instant::now();
            stats.durable = block_in_place(|| check_normal(&path, expected))?;
            stats.verify = start.elapsed();
            stats.buffers = 1;
            stats.payload = self.charged.get() + stats.durable;
            return Ok(());
        };
        self.initial = request_extents(pin.total, self.probe_headers.get(), stats.retries);
        if stats.retries != 0 {
            self.width = Some(1);
        }
        let plan = Plan::new(pin, 1).ok_or(Error::Storage)?;
        let writer = RefCell::new(block_in_place(|| {
            Writer::create(self.id, directory, NAME, plan)
        })?);
        stats.readers = readers;
        let result = tokio::select! {
            biased;
            _=self.cancel.notified()=>Err(Error::Cancelled),
            result=self.drive(&writer,readers,&mut budget,stats)=>result,
        };
        let mut writer = writer.into_inner();
        stats.buffers = writer.blocks.iter().flatten().count();
        stats.payload = self.charged.get();
        let result = result.and_then(|_| {
            let start = Instant::now();
            let result = block_in_place(|| writer.verify(Some(expected)));
            stats.verify = start.elapsed();
            result.map(|_| ()).map_err(Error::from)
        });
        writer.drain_unfinished();
        let shutdown = block_in_place(|| writer.shutdown());
        stats.durable = shutdown.progress.durable;
        stats.pending = shutdown.pending;
        shutdown.sync?;
        result
    }
}

impl Writer {
    fn drain_unfinished(&mut self) {
        for reader in 0..self.readers.len() {
            self.drain(reader);
        }
        // A cancelled request may still be awaiting headers without a writer.
        for slot in &mut self.plan.window {
            if slot.active() {
                debug_assert_eq!(slot.written, slot.span.start);
                *slot = super::super::Slot::missing(slot.span);
            }
        }
    }
}

const NAME: &str = "fixture.bin";

fn check_normal(path: &Path, expected: [u8; 32]) -> Result<u64> {
    let mut file = File::open(path)?;
    let mut hash = Context::new(&SHA256);
    let mut buf = vec![0; BLOCK];
    let mut size = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        size += n as u64;
    }
    if super::digest(hash) != expected {
        return Err(Error::Storage);
    }
    Ok(size)
}

#[path = "loopback.rs"]
mod loopback;
