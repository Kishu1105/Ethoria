//! Test-only network coordinator. The two scoped futures borrow one writer
//! and one file-level bandwidth turn. No reader outlives the enclosing batch.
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

impl Admission {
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

struct Session {
    client: Client,
    admission: Admission,
    flow: Flow,
    turn: Mutex<()>,
    id: u64,
    url: Url,
    timeout: Duration,
    cancel: Arc<Notify>,
    charged: Cell<u64>,
}

struct Stream {
    response: Response,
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
            timeout: Duration::from_secs(30),
            cancel: Arc::default(),
            charged: Cell::new(0),
        }
    }

    async fn open(&self, pin: Option<&Identity>, request: Request<'_>) -> Result<Stream> {
        let mut url = pin.map_or(&self.url, |p| &p.url).clone();
        let mut gate = Backoff::new(
            self.admission.hosts.clone(),
            watch::channel(String::new()).0,
        );
        for _ in 0..=10 {
            let permit = self.admission.enter(&url, &mut gate).await;
            let response = self
                .client
                .get(url.clone())
                .headers(request.headers())
                .send()
                .await
                .map_err(|e| network(&mut gate, &e))?;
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
        while bytes > 0 {
            let n = self.flow.take(bytes).await;
            self.charged.set(self.charged.get() + n as u64);
            bytes -= n;
        }
    }

    async fn probe(&self) -> Result<Identity> {
        let mut s = self.open(None, Request::Probe).await?;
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

    async fn reader(&self, writer: &RefCell<Writer>, lease: Lease) -> Result<()> {
        let span = lease.span;
        let mut stream = self
            .open(Some(&lease.pin), Request::Pinned(&lease.pin, span))
            .await?;
        let resp = &mut stream.response;
        let reader = {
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
                let n = bytes.len().min(BLOCK - filled);
                let mut w = writer.borrow_mut();
                // A synchronous flush before reuse provides backpressure.
                // This slot is empty at entry and never survives an issued write.
                w.blocks[reader][0].bytes[filled..filled + n].copy_from_slice(&bytes[..n]);
                filled += n;
                bytes = &bytes[n..];
                if filled == BLOCK || offset + filled as u64 == span.end {
                    let cmd = Command {
                        download: self.id,
                        lease: lease.clone(),
                        offset,
                        len: filled,
                    };
                    w.enqueue(reader, cmd, |_| {})?;
                    block_in_place(|| w.flush(reader))?;
                    offset += filled as u64;
                    filled = 0;
                }
            }
        }
        drop(stream);
        if offset != span.end || filled != 0 {
            return Err(Error::Retry(0));
        }
        block_in_place(|| writer.borrow_mut().seal(reader))?;
        Ok(())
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

    async fn drive(
        &self,
        w: &RefCell<Writer>,
        readers: usize,
        budget: &mut Backoff,
        stats: &mut Stats,
    ) -> Result<()> {
        loop {
            let (first, second) = {
                let mut writer = w.borrow_mut();
                if writer.plan.complete() {
                    return Ok(());
                }
                let first = writer.plan.lease().ok_or(Error::Storage)?;
                let second = if readers == 2 {
                    writer.plan.lease()
                } else {
                    None
                };
                (first, second)
            };
            let result = if let Some(second) = second {
                tokio::try_join!(self.reader(w, first), self.reader(w, second)).map(|_| ())
            } else {
                self.reader(w, first).await
            };
            match result {
                Ok(()) => {}
                Err(Error::Retry(until)) => {
                    // Both response futures have dropped. Invalidate unsealed
                    // work before reissuing any interval. Retain durable peers.
                    w.borrow_mut().abort_batch();
                    self.wait_retry(budget, until, stats).await?;
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn run(
        self,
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
        writer.abort_batch();
        let shutdown = block_in_place(|| writer.shutdown());
        stats.durable = shutdown.progress.durable;
        stats.pending = shutdown.pending;
        shutdown.sync?;
        result
    }
}

impl Writer {
    fn abort_batch(&mut self) {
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
