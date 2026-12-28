//! Synchronous, test-only owner. Commands wait in the four payload slots,
//! so draining never depends on another thread or an unbounded channel.
use super::{EXTENT, Lease, Plan, Progress, READERS, Span, WINDOW};
use crate::download::storage::{Partial, Stamp};
use ring::digest::{Context, SHA256};
use std::{
    fs::File,
    io::{self, ErrorKind},
    os::windows::fs::FileExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

#[path = "integrity.rs"]
mod integrity;
use integrity::{Hash, Receipt, digest};

const BLOCK: usize = 256 * 1024;
const PER_READER: usize = 2;

#[derive(Clone)]
struct Command {
    download: u64,
    // Carries the representation epoch, attempt, sequence, resource and extent.
    lease: Lease,
    offset: u64,
    len: usize,
}

impl Command {
    fn span(&self) -> io::Result<Span> {
        if self.len > BLOCK {
            return Err(ErrorKind::InvalidInput.into());
        }
        Span::from_len(self.offset, self.len as u64)
            .filter(|s| s.start >= self.lease.span.start && s.end <= self.lease.span.end)
            .ok_or_else(|| ErrorKind::InvalidInput.into())
    }
}

struct Buffer {
    bytes: Box<[u8]>,
    pending: Option<Command>,
}

struct Reader {
    lease: Lease,
    hash: Context,
}

struct Shutdown {
    progress: Progress,
    pending: usize,
    sync: io::Result<()>,
    receipt: Receipt,
    owner: Stamp,
}

struct Writer {
    download: u64,
    partial: Partial,
    owner: Stamp,
    plan: Plan,
    receipt: Receipt,
    readers: [Option<Reader>; READERS],
    blocks: [[Buffer; PER_READER]; READERS],
    stopped: AtomicBool,
    peak_pending: usize,
    peak_window: usize,
}

fn write_all_at(
    mut bytes: &[u8],
    mut offset: u64,
    stopped: &AtomicBool,
    mut write: impl FnMut(&[u8], u64) -> io::Result<usize>,
) -> io::Result<()> {
    Span::from_len(offset, bytes.len() as u64).ok_or(ErrorKind::InvalidInput)?;
    while !bytes.is_empty() {
        if stopped.load(Ordering::Acquire) {
            return Err(ErrorKind::Interrupted.into());
        }
        match write(bytes, offset) {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) if n > bytes.len() => return Err(ErrorKind::InvalidData.into()),
            Ok(n) => {
                bytes = &bytes[n..];
                offset += n as u64; // the complete span was checked above
            }
        }
    }
    Ok(())
}

impl Writer {
    fn create(download: u64, folder: &Path, name: &str, plan: Plan) -> io::Result<Self> {
        // Never attach a plan with prior receipts or live work to a fresh file.
        if plan.frontier != 0
            || plan.changed
            || plan.extent != EXTENT
            || plan
                .window
                .iter()
                .any(|s| !matches!(s.phase, super::Phase::Missing))
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        let total = plan.pin.total;
        let (partial, owner) =
            Partial::positional(folder, name, total).map_err(io::Error::other)?;
        Ok(Self {
            download,
            partial,
            owner,
            peak_window: plan.window.len(),
            plan,
            receipt: Receipt::new(total),
            readers: std::array::from_fn(|_| None),
            blocks: std::array::from_fn(|_| {
                std::array::from_fn(|_| Buffer {
                    bytes: vec![0; BLOCK].into_boxed_slice(),
                    pending: None,
                })
            }),
            stopped: AtomicBool::new(false),
            peak_pending: 0,
        })
    }

    fn running(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(ErrorKind::Interrupted.into());
        }
        Ok(())
    }

    fn pending(&self) -> usize {
        self.blocks
            .iter()
            .flatten()
            .filter(|b| b.pending.is_some())
            .count()
    }

    fn attach(&mut self, lease: Lease) -> io::Result<usize> {
        self.running()?;
        let index = self.plan.index(&lease).ok_or(ErrorKind::InvalidInput)?;
        if !matches!(self.plan.window[index].phase, super::Phase::Reading(_))
            || self
                .readers
                .iter()
                .flatten()
                .any(|r| self.plan.index(&r.lease) == Some(index))
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        let id = self
            .readers
            .iter()
            .position(Option::is_none)
            .ok_or(ErrorKind::WouldBlock)?;
        self.readers[id] = Some(Reader {
            lease,
            hash: Context::new(&SHA256),
        });
        Ok(id)
    }

    fn authorize(&self, reader: usize, cmd: &Command) -> io::Result<Span> {
        self.running()?;
        let owner = self
            .readers
            .get(reader)
            .and_then(Option::as_ref)
            .ok_or(ErrorKind::InvalidInput)?;
        let index = self.plan.index(&cmd.lease).ok_or(ErrorKind::InvalidInput)?;
        if cmd.download != self.download || self.plan.index(&owner.lease) != Some(index) {
            return Err(ErrorKind::InvalidInput.into());
        }
        cmd.span()
    }

    fn enqueue(
        &mut self,
        reader: usize,
        cmd: Command,
        fill: impl FnOnce(&mut [u8]),
    ) -> io::Result<()> {
        let span = self.authorize(reader, &cmd)?;
        let block = self.blocks[reader]
            .iter_mut()
            .find(|b| b.pending.is_none())
            .ok_or(ErrorKind::WouldBlock)?;
        if !self.plan.receive(&cmd.lease, span.start, span.len()) {
            return Err(ErrorKind::InvalidInput.into());
        }
        fill(&mut block.bytes[..cmd.len]);
        block.pending = Some(cmd);
        self.peak_pending = self.peak_pending.max(self.pending());
        Ok(())
    }

    fn flush(&mut self, reader: usize) -> io::Result<Command> {
        self.flush_with(reader, |file, bytes, offset, _| {
            file.seek_write(bytes, offset)
        })
    }

    /// Only a completed write earns an acknowledgment. Synchronous ownership
    /// prevents a drain, seek, sync or reassignment from racing this call.
    fn flush_with(
        &mut self,
        reader: usize,
        mut write: impl FnMut(&File, &[u8], u64, &AtomicBool) -> io::Result<usize>,
    ) -> io::Result<Command> {
        self.running()?;
        let queue = self.blocks.get(reader).ok_or(ErrorKind::InvalidInput)?;
        let (slot, cmd) = queue
            .iter()
            .enumerate()
            .filter_map(|(i, b)| b.pending.as_ref().map(|c| (i, c)))
            .min_by_key(|(_, c)| c.offset)
            .ok_or(ErrorKind::WouldBlock)?;
        let span = self.authorize(reader, cmd)?;
        self.plan
            .writable(&cmd.lease, span)
            .ok_or(ErrorKind::InvalidInput)?;
        let bytes = &queue[slot].bytes[..cmd.len];
        let result = self
            .partial
            .checked_handle(&self.owner)
            .and_then(|file| {
                write_all_at(bytes, span.start, &self.stopped, |buf, off| {
                    write(file, buf, off, &self.stopped)
                })
            })
            .and_then(|_| self.running());
        if let Err(error) = result {
            self.plan.revoke(&cmd.lease);
            return Err(error);
        }
        if !self.plan.written(&cmd.lease, span) {
            return Err(ErrorKind::InvalidData.into());
        }
        self.readers[reader]
            .as_mut()
            .expect("authorized reader")
            .hash
            .update(bytes);
        Ok(self.blocks[reader][slot]
            .pending
            .take()
            .expect("validated command"))
    }

    fn seal(&mut self, reader: usize) -> io::Result<()> {
        self.seal_with(reader, true, File::sync_all, || Ok(()))
    }

    fn seal_with(
        &mut self,
        reader: usize,
        clean_eof: bool,
        sync: impl FnOnce(&File) -> io::Result<()>,
        journal: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        self.running()?;
        let active = self
            .readers
            .get(reader)
            .and_then(Option::as_ref)
            .ok_or(ErrorKind::InvalidInput)?;
        let lease = &active.lease;
        let index = lease.span.start / EXTENT;
        if self.blocks[reader].iter().any(|b| b.pending.is_some())
            || !self.receipt.accepts(index)
            || !self.plan.finish(lease, clean_eof)
        {
            return Err(ErrorKind::InvalidData.into());
        }
        let proof = digest(active.hash.clone());
        let result = self
            .partial
            .checked_handle(&self.owner)
            .and_then(sync)
            .and_then(|_| journal());
        if let Err(e) = result {
            self.plan.revoke(lease);
            return Err(e);
        }
        if !self.plan.durable(lease, lease.span) {
            return Err(ErrorKind::InvalidData.into());
        }
        self.receipt.record(index, proof);
        self.readers[reader] = None;
        self.peak_window = self.peak_window.max(self.plan.window.len());
        Ok(())
    }

    fn drain(&mut self, reader: usize) {
        if let Some(active) = self.readers[reader].take() {
            self.plan.revoke(&active.lease);
            for block in &mut self.blocks[reader] {
                block.pending = None;
            }
            // All prior synchronous calls have returned and all queued blocks
            // for this lease are gone. Only now may the planner reassign.
            assert!(self.plan.drained(&active.lease));
        }
    }

    fn verify(&mut self, expected: Option<Hash>) -> io::Result<Hash> {
        self.running()?;
        if self.pending() != 0
            || self.readers.iter().any(Option::is_some)
            || !self.plan.complete()
            || !self.receipt.complete()
        {
            return Err(ErrorKind::InvalidData.into());
        }
        let file = self.partial.checked_handle(&self.owner)?;
        file.sync_all()?;
        let [first, second] = &mut self.blocks[0];
        self.receipt
            .verify(file, [&mut first.bytes, &mut second.bytes], expected)
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        for reader in 0..READERS {
            self.drain(reader);
        }
    }

    /// Preserve the exclusive partial on all outcomes. A failed final sync
    /// is reported separately from already confirmed extent coverage.
    fn shutdown(self) -> Shutdown {
        self.shutdown_with(File::sync_all)
    }

    fn shutdown_with(mut self, sync: impl FnOnce(&File) -> io::Result<()>) -> Shutdown {
        self.stop();
        let sync = self.partial.checked_handle(&self.owner).and_then(sync);
        Shutdown {
            progress: self.plan.progress,
            pending: self.pending(),
            sync,
            receipt: self.receipt,
            owner: self.owner,
        }
    }
}

#[path = "parallel.rs"]
mod parallel;

#[path = "storage_tests.rs"]
mod tests;
