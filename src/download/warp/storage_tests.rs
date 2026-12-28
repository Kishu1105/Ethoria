use super::super::super::tests::{PARTIAL, pin, response, target};
use super::*;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    time::Instant,
};
use tempfile::TempDir;

const NAME: &str = "synthetic.bin";
const MIB: u64 = 1024 * 1024;

pub(super) fn sandbox() -> TempDir {
    // The diagnostic run supplies an external directory. Ordinary cargo
    // tests remain portable and never open existing downloads.
    let base = std::env::var_os("ETHORIA_WARP_DIAGNOSTICS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    tempfile::Builder::new()
        .prefix("ethoria-warp-")
        .tempdir_in(base)
        .unwrap()
}

fn create(dir: &TempDir, size: u64) -> Writer {
    Writer::create(7, dir.path(), NAME, Plan::new(pin(size), 3).unwrap()).unwrap()
}

fn open(w: &mut Writer, index: u64) -> (usize, Lease) {
    let relative = index - w.plan.frontier / EXTENT;
    let lease = w.plan.lease_at(relative as usize).unwrap();
    w.plan
        .begin(
            &lease,
            &target(),
            PARTIAL,
            &response(lease.span, w.plan.pin.total),
        )
        .unwrap();
    let reader = w.attach(lease.clone()).unwrap();
    (reader, lease)
}

fn cmd(lease: &Lease, offset: u64, len: usize) -> Command {
    Command {
        download: 7,
        lease: lease.clone(),
        offset,
        len,
    }
}

// Generate the same address-derived stream regardless of the request order.
// A page marker distinguishes even distant pages with the same fill byte.
pub(super) fn source(mut offset: u64, mut dst: &mut [u8]) {
    while !dst.is_empty() {
        let page = offset / 4096;
        let start = (offset % 4096) as usize;
        let n = dst.len().min(4096 - start);
        let (head, tail) = dst.split_at_mut(n);
        head.fill((page.wrapping_mul(131) ^ (page >> 9)) as u8);
        if start < 8 {
            let marker = (page ^ 0x92db_58cd_4785_1643).to_le_bytes();
            let len = n.min(8 - start);
            head[..len].copy_from_slice(&marker[start..start + len]);
        }
        dst = tail;
        offset += n as u64;
    }
}

fn stage(w: &mut Writer, reader: usize, l: &Lease, offset: u64) -> u64 {
    let len = (l.span.end - offset).min(BLOCK as u64);
    w.enqueue(reader, cmd(l, offset, len as usize), |dst| {
        source(offset, dst)
    })
    .unwrap();
    offset + len
}

fn send(w: &mut Writer, reader: usize, l: &Lease) {
    let mut offset = l.span.start;
    while offset < l.span.end {
        let next = stage(w, reader, l, offset);
        let ack = w.flush(reader).unwrap();
        assert_eq!((ack.offset, ack.len as u64), (offset, next - offset));
        offset = next;
    }
}

fn commit(w: &mut Writer, index: u64) {
    let (r, l) = open(w, index);
    send(w, r, &l);
    w.seal(r).unwrap();
}

fn interleave(w: &mut Writer, a: u64, b: u64) {
    let pairs = [open(w, a), open(w, b)];
    let mut next = [a * EXTENT, b * EXTENT];
    while next[0] < pairs[0].1.span.end || next[1] < pairs[1].1.span.end {
        for (i, (reader, l)) in pairs.iter().enumerate() {
            for _ in 0..PER_READER {
                if next[i] < l.span.end {
                    next[i] = stage(w, *reader, l, next[i]);
                }
            }
        }
        for _ in 0..PER_READER {
            for (reader, _) in pairs.iter().rev() {
                if w.blocks[*reader].iter().any(|b| b.pending.is_some()) {
                    w.flush(*reader).unwrap();
                }
            }
        }
    }
    for (r, _) in pairs.into_iter().rev() {
        w.seal(r).unwrap();
    }
}

// Independent sequential oracle with different read boundaries. Recycle
// payload memory once every reader has retired.
fn compare_source(w: &mut Writer) -> Hash {
    let mut file = w.partial.checked_handle(&w.owner).unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    let [a, b] = &mut w.blocks[0];
    let mut oracle = Context::new(&SHA256);
    let mut offset = 0;
    while offset < w.plan.pin.total {
        let n = (w.plan.pin.total - offset).min(65521) as usize;
        source(offset, &mut a.bytes[..n]);
        file.read_exact(&mut b.bytes[..n]).unwrap();
        assert!(
            a.bytes[..n] == b.bytes[..n],
            "byte mismatch at chunk {offset}"
        );
        oracle.update(&a.bytes[..n]);
        offset += n as u64;
    }
    assert_eq!(file.read(&mut b.bytes[..1]).unwrap(), 0);
    digest(oracle)
}

#[test]
fn representative_storage_matrix() {
    for size in [MIB, EXTENT, 32 * MIB, 64 * MIB, 128 * MIB + 1] {
        let dir = sandbox();
        let mut w = create(&dir, size);
        let count = size.div_ceil(EXTENT);
        let order = match count {
            1 => {
                commit(&mut w, 0);
                "sequential"
            }
            8 => {
                for i in (0..count).rev() {
                    commit(&mut w, i);
                }
                "reverse"
            }
            16 => {
                for i in 0..16 {
                    commit(&mut w, (i * 7 + 5) % 16);
                }
                "shuffled"
            }
            33 => {
                for i in (0..32).step_by(2) {
                    interleave(&mut w, i, i + 1);
                }
                assert_eq!(w.plan.frontier, 128 * MIB);
                commit(&mut w, 32);
                assert_eq!(w.peak_pending, 4);
                "interleaved+tail"
            }
            _ => unreachable!(),
        };
        assert_eq!(w.plan.progress.durable, size);
        assert_eq!(w.plan.progress.useful, size);
        assert_eq!(w.plan.progress.consumed, u128::from(size));
        assert!(w.plan.complete() && w.receipt.complete());
        let expected = compare_source(&mut w);
        let start = Instant::now();
        assert_eq!(w.verify(Some(expected)).unwrap(), expected);
        let micros = start.elapsed().as_micros();
        let buffers = w.blocks.iter().flatten().count();
        let payload: usize = w.blocks.iter().flatten().map(|b| b.bytes.len()).sum();
        assert_eq!((buffers, payload), (4, 1024 * 1024));
        assert!(w.peak_pending <= buffers);
        assert_eq!(w.peak_window, WINDOW.min(count as usize));
        assert_eq!(w.plan.window.capacity(), WINDOW);
        let accounted = payload
            + size_of::<Writer>()
            + size_of::<super::super::Slot>() * w.plan.window.capacity();
        let (peak, window) = (w.peak_pending, w.peak_window);
        let Shutdown {
            progress,
            pending,
            sync,
            ..
        } = w.shutdown();
        sync.unwrap();
        assert_eq!(pending, 0);
        assert_eq!(progress.durable, size);
        dir.close().unwrap();
        eprintln!(
            "WARP52 size={size} order={order} buffers={buffers} queued={peak} window={window} payload={payload} accounted={accounted} verify_us={micros} shutdown={pending} bytes=OK sha256=OK"
        );
    }
}

#[test]
fn short_final_block_and_incorrect_expected_hash() {
    let dir = sandbox();
    let mut w = create(&dir, BLOCK as u64 + 359);
    commit(&mut w, 0);
    assert_eq!(
        w.verify(Some([0; 32])).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    let expected = compare_source(&mut w);
    assert_eq!(w.verify(None).unwrap(), expected);
}

#[test]
fn correct_length_with_first_or_middle_hole_never_passes() {
    for missing in [0, 1] {
        let dir = sandbox();
        let mut w = create(&dir, 2 * EXTENT + 1);
        // A real final write grows the file across the unwritten hole.
        commit(&mut w, 2);
        commit(&mut w, 1 - missing);
        assert_eq!(
            w.partial
                .checked_handle(&w.owner)
                .unwrap()
                .metadata()
                .unwrap()
                .len(),
            2 * EXTENT + 1
        );
        assert_eq!(w.verify(None).unwrap_err().kind(), ErrorKind::InvalidData);
        assert!(!w.receipt.complete());
        commit(&mut w, missing);
        w.verify(None).unwrap();
    }
}

#[test]
fn truncation_and_trailing_bytes_are_rejected() {
    for wrong in [31, 33] {
        let dir = sandbox();
        let mut w = create(&dir, 32);
        commit(&mut w, 0);
        w.partial
            .checked_handle(&w.owner)
            .unwrap()
            .set_len(wrong)
            .unwrap();
        assert_eq!(w.verify(None).unwrap_err().kind(), ErrorKind::InvalidData);
    }
}

#[test]
fn independent_reread_detects_damage_before_and_after_compaction() {
    for offset in [0, EXTENT] {
        let dir = sandbox();
        let mut w = create(&dir, EXTENT + 1);
        commit(&mut w, 1);
        if offset == 0 {
            commit(&mut w, 0);
        }
        let mut byte = [0];
        source(offset, &mut byte);
        byte[0] ^= 1;
        assert_eq!(
            w.partial
                .checked_handle(&w.owner)
                .unwrap()
                .seek_write(&byte, offset)
                .unwrap(),
            1
        );
        if offset == EXTENT {
            commit(&mut w, 0);
        }
        assert!(w.plan.complete());
        assert_eq!(w.verify(None).unwrap_err().kind(), ErrorKind::InvalidData);
    }
}

#[test]
fn invalid_ids_offsets_and_duplicate_payloads_are_inert() {
    let dir = sandbox();
    let mut w = create(&dir, BLOCK as u64 + 8);
    let (r, l) = open(&mut w, 0);
    let valid = cmd(&l, 0, BLOCK);
    for mut bad in [
        cmd(&l, 1, 1),
        cmd(&l, 0, 0),
        cmd(&l, 0, BLOCK + 1),
        cmd(&l, u64::MAX, 1),
        cmd(&l, BLOCK as u64, 9),
    ] {
        assert!(w.enqueue(r, bad.clone(), |_| panic!()).is_err());
        bad.download = 8;
        assert!(w.enqueue(r, bad, |_| panic!()).is_err());
    }
    for field in 0..5 {
        let mut bad = valid.clone();
        match field {
            0 => bad.download += 1,
            1 => bad.lease.attempt += 1,
            2 => bad.lease.epoch += 1,
            3 => bad.lease.id += 1,
            _ => bad.lease.span.end -= 1,
        }
        assert!(w.enqueue(r, bad, |_| panic!()).is_err());
    }
    assert!(w.plan.lease_at(0).is_none());
    assert!(w.attach(l.clone()).is_err());
    let next = stage(&mut w, r, &l, 0);
    assert!(w.enqueue(r, valid.clone(), |_| panic!()).is_err());
    assert_eq!(
        w.partial
            .checked_handle(&w.owner)
            .unwrap()
            .metadata()
            .unwrap()
            .len(),
        0
    );
    let ack = w.flush(r).unwrap();
    assert!(!w.plan.written(&ack.lease, ack.span().unwrap()));
    assert!(w.enqueue(r, cmd(&l, next - 1, 2), |_| panic!()).is_err());
    assert!(w.enqueue(r, valid, |_| panic!()).is_err());
    assert_eq!(w.plan.progress.useful, BLOCK as u64);
}

#[test]
fn bounded_backpressure_and_reader_isolation() {
    let dir = sandbox();
    let mut w = create(&dir, 3 * EXTENT);
    let (a, first) = open(&mut w, 0);
    let (b, second) = open(&mut w, 1);
    assert!(w.plan.lease_at(2).is_none());
    assert!(w.enqueue(b, cmd(&first, 0, 1), |_| panic!()).is_err());
    assert!(w.enqueue(a, cmd(&second, EXTENT, 1), |_| panic!()).is_err());
    for i in 0..2 {
        stage(&mut w, a, &first, i * BLOCK as u64);
        stage(&mut w, b, &second, EXTENT + i * BLOCK as u64);
    }
    assert_eq!(w.pending(), 4);
    assert_eq!(
        w.enqueue(a, cmd(&first, 2 * BLOCK as u64, 1), |_| panic!())
            .unwrap_err()
            .kind(),
        ErrorKind::WouldBlock
    );
    assert!(w.seal(a).is_err());
    assert!(w.verify(None).is_err());
    let Shutdown { pending, sync, .. } = w.shutdown();
    assert_eq!(pending, 0);
    sync.unwrap();
}

#[test]
fn short_writes_and_interruption_produce_one_ack() {
    let dir = sandbox();
    let mut w = create(&dir, 61);
    let (r, l) = open(&mut w, 0);
    stage(&mut w, r, &l, 0);
    let mut calls = 0;
    let ack = w
        .flush_with(r, |file, buf, offset, _| {
            calls += 1;
            if calls == 2 {
                return Err(ErrorKind::Interrupted.into());
            }
            file.seek_write(&buf[..buf.len().min(7)], offset)
        })
        .unwrap();
    assert_eq!(calls, 10);
    assert_eq!(ack.len, 61);
    assert_eq!(w.plan.progress.useful, 61);
    assert_eq!(w.plan.progress.durable, 0);
    w.seal(r).unwrap();
    let hash = compare_source(&mut w);
    w.verify(Some(hash)).unwrap();
}

#[test]
fn zero_progress_disk_full_denial_and_disconnection_do_not_ack() {
    for kind in [
        ErrorKind::WriteZero,
        ErrorKind::StorageFull,
        ErrorKind::PermissionDenied,
        ErrorKind::NotFound,
    ] {
        let dir = sandbox();
        let mut w = create(&dir, 32);
        let (r, l) = open(&mut w, 0);
        stage(&mut w, r, &l, 0);
        let err = w
            .flush_with(r, |file, _, off, _| {
                if off == 0 {
                    return file.seek_write(&[0xAA; 4], 0);
                }
                if kind == ErrorKind::WriteZero {
                    Ok(0)
                } else {
                    Err(kind.into())
                }
            })
            .err()
            .unwrap();
        assert_eq!(err.kind(), kind);
        assert_eq!(w.plan.progress.useful, 0);
        assert_eq!(w.plan.progress.durable, 0);
        assert!(!w.plan.written(&l, l.span));
        assert!(w.plan.lease().is_none());
        assert!(w.flush(r).is_err());
        w.drain(r);
        commit(&mut w, 0);
        let hash = compare_source(&mut w);
        w.verify(Some(hash)).unwrap();
    }
}

#[test]
fn checked_large_positions_do_not_allocate_a_large_file() {
    let stopped = AtomicBool::new(false);
    let offset = i64::MAX as u64 - 4;
    let mut next = offset;
    write_all_at(&[0; 4], offset, &stopped, |_, pos| {
        assert_eq!(pos, next);
        next += 1;
        Ok(1)
    })
    .unwrap();
    assert_eq!(next, i64::MAX as u64);
    for start in [offset + 1, u64::MAX] {
        assert!(write_all_at(&[0; 4], start, &stopped, |_, _| panic!()).is_err());
    }
    assert!(write_all_at(&[], 0, &stopped, |_, _| panic!()).is_err());
    assert!(write_all_at(&[0], 0, &stopped, |_, _| Ok(2)).is_err());
}

#[test]
fn sync_journal_and_late_framing_failures_do_not_advance_receipt() {
    for failure in 0..3 {
        let dir = sandbox();
        let mut w = create(&dir, EXTENT + 1);
        commit(&mut w, 1);
        let (r, l) = open(&mut w, 0);
        send(&mut w, r, &l);
        let err = w
            .seal_with(
                r,
                failure != 0,
                |file| {
                    assert_ne!(failure, 0);
                    if failure == 1 {
                        return Err(ErrorKind::StorageFull.into());
                    }
                    file.sync_all()
                },
                || {
                    assert_eq!(failure, 2);
                    Err(ErrorKind::PermissionDenied.into())
                },
            )
            .unwrap_err();
        assert_eq!(
            err.kind(),
            [
                ErrorKind::InvalidData,
                ErrorKind::StorageFull,
                ErrorKind::PermissionDenied
            ][failure]
        );
        assert_eq!(w.plan.progress.durable, 1);
        assert!(!w.receipt.complete());
        w.drain(r);
        assert_eq!(w.plan.progress.useful, 1);
        commit(&mut w, 0);
        w.verify(None).unwrap();
    }
}

#[test]
fn stale_queued_work_is_rejected_before_io_and_after_reassignment() {
    let dir = sandbox();
    let mut w = create(&dir, 64);
    let (r, l) = open(&mut w, 0);
    let old = cmd(&l, 0, 64);
    w.enqueue(r, old.clone(), |buf| buf.fill(55)).unwrap();
    assert!(w.plan.revoke(&l));
    assert!(w.flush_with(r, |_, _, _, _| panic!()).is_err());
    assert!(w.plan.lease().is_none());
    assert!(!w.plan.retry_attempt());
    w.drain(r);
    assert_eq!(w.pending(), 0);
    assert!(w.plan.retry_attempt());
    let (r, current) = open(&mut w, 0);
    assert_eq!(current.id, l.id);
    assert_ne!(current.attempt, l.attempt);
    assert!(w.enqueue(r, old, |_| panic!()).is_err());
    assert_eq!(
        w.partial
            .checked_handle(&w.owner)
            .unwrap()
            .metadata()
            .unwrap()
            .len(),
        0
    );
    send(&mut w, r, &current);
    assert!(!w.plan.written(&l, l.span));
    assert!(!w.plan.durable(&l, l.span));
    w.seal(r).unwrap();
    let expected = compare_source(&mut w);
    w.verify(Some(expected)).unwrap();
}

#[test]
fn cancel_mid_write_drains_and_keeps_previous_coverage() {
    let dir = sandbox();
    let mut w = create(&dir, EXTENT + 19);
    commit(&mut w, 1);
    let (r, l) = open(&mut w, 0);
    let next = stage(&mut w, r, &l, 0);
    stage(&mut w, r, &l, next);
    let mut calls = 0;
    let err = w
        .flush_with(r, |file, bytes, off, stop| {
            calls += 1;
            let result = file.seek_write(&bytes[..13], off);
            stop.store(true, Ordering::Release);
            result
        })
        .err()
        .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(err.kind(), ErrorKind::Interrupted);
    assert!(!w.plan.written(&l, l.span));
    w.stop();
    assert_eq!(w.pending(), 0);
    assert!(w.enqueue(r, cmd(&l, 0, 1), |_| panic!()).is_err());
    assert!(w.flush(r).is_err());
    assert!(w.seal(r).is_err());
    let Shutdown {
        progress,
        pending,
        sync,
        ..
    } = w.shutdown();
    sync.unwrap();
    assert_eq!(pending, 0);
    assert_eq!((progress.useful, progress.durable), (19, 19));
}

#[test]
fn repeated_cancellation_releases_handle_and_all_reader_storage() {
    for _ in 0..12 {
        let dir = sandbox();
        let mut w = create(&dir, 255);
        let path = dir.path().join("synthetic.bin.part");
        assert!(File::open(&path).is_err());
        let (r, l) = open(&mut w, 0);
        let pin = std::sync::Arc::downgrade(&l.pin);
        stage(&mut w, r, &l, 0);
        drop(l);
        let Shutdown {
            progress,
            pending,
            sync: result,
            ..
        } = w.shutdown();
        result.unwrap();
        assert_eq!(pending, 0);
        assert_eq!(progress.durable, 0);
        assert!(pin.upgrade().is_none());
        assert_eq!(File::open(&path).unwrap().metadata().unwrap().len(), 0);
        dir.close().unwrap();
    }
}

#[test]
fn destination_validation_and_collisions_preserve_unrelated_files() {
    let dir = sandbox();
    let folder = dir.path();
    let existing = folder.join(NAME);
    let unrelated = folder.join("synthetic.bin.part");
    fs::write(&existing, b"destination").unwrap();
    fs::write(&unrelated, b"unrelated partial").unwrap();
    for (path, name) in [
        (folder.to_path_buf(), "..\\bad"),
        (folder.join("missing"), NAME),
        (existing.clone(), NAME),
        (folder.to_path_buf(), "NUL"),
        (folder.to_path_buf(), "bad:stream"),
    ] {
        assert!(Writer::create(7, &path, name, Plan::new(pin(1), 1).unwrap()).is_err());
    }
    let mut w = create(&dir, 32);
    assert!(folder.join("synthetic.bin.1.part").exists());
    let (r, l) = open(&mut w, 0);
    stage(&mut w, r, &l, 0);
    assert!(
        w.flush_with(r, |_, _, _, _| Err(ErrorKind::StorageFull.into()))
            .is_err()
    );
    w.shutdown().sync.unwrap();
    assert_eq!(fs::read(&existing).unwrap(), b"destination");
    assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated partial");
}

#[test]
fn mismatched_ownership_blocks_access_and_replacement_is_preserved() {
    let dir = sandbox();
    let mut w = create(&dir, 16);
    let other = create(&dir, 16);
    assert!(w.partial.checked_handle(&other.owner).is_err());
    let original = w.owner.clone();
    w.shutdown().sync.unwrap();
    let path = dir.path().join("synthetic.bin.part");
    assert!(original.inspect(dir.path(), None, 0));
    fs::rename(&path, dir.path().join("saved-original")).unwrap();
    File::create_new(&path).unwrap();
    // Same path and length, different file identity.
    assert!(!original.inspect(dir.path(), None, 0));
    fs::write(&path, b"replacement").unwrap();
    let fresh = create(&dir, 16);
    assert_eq!(fs::read(&path).unwrap(), b"replacement");
    fresh.shutdown().sync.unwrap();
    other.shutdown().sync.unwrap();
}

#[test]
fn shutdown_reports_sync_error_and_retains_verified_receipt() {
    let dir = sandbox();
    let mut w = create(&dir, 47);
    commit(&mut w, 0);
    let expected = compare_source(&mut w);
    let report = w.shutdown_with(|_| Err(ErrorKind::StorageFull.into()));
    assert_eq!(report.sync.unwrap_err().kind(), ErrorKind::StorageFull);
    assert_eq!(report.progress.durable, 47);
    assert_eq!(report.pending, 0);
    assert!(report.receipt.complete());
    // The handle is released. Only the test oracle opens its own file read-only.
    let file = File::open(dir.path().join("synthetic.bin.part")).unwrap();
    report
        .receipt
        .verify(
            &file,
            [&mut vec![0; BLOCK], &mut vec![0; BLOCK]],
            Some(expected),
        )
        .unwrap();
}

#[test]
fn zero_byte_identity_receipt_rejects_an_unexpected_hard_link() {
    let dir = sandbox();
    let w = create(&dir, 16);
    let report = w.shutdown();
    report.sync.unwrap();
    let path = dir.path().join("synthetic.bin.part");
    assert!(report.owner.inspect(dir.path(), None, 0));
    let alias = dir.path().join("synthetic-alias");
    fs::hard_link(&path, &alias).unwrap();
    assert!(!report.owner.inspect(dir.path(), None, 0));
    assert!(path.exists() && alias.exists());
}

#[test]
fn verification_recycles_writer_blocks_in_order_across_a_short_tail() {
    let dir = sandbox();
    let mut w = create(&dir, EXTENT + BLOCK as u64 + 17);
    commit(&mut w, 1);
    commit(&mut w, 0);
    let expected = compare_source(&mut w);
    let addresses = w.blocks[0].each_ref().map(|b| b.bytes.as_ptr());
    for fill in [0x55, 0xaa] {
        for block in &mut w.blocks[0] {
            block.bytes.fill(fill);
        }
        assert_eq!(w.verify(Some(expected)).unwrap(), expected);
        assert_eq!(w.blocks[0].each_ref().map(|b| b.bytes.as_ptr()), addresses);
        assert_eq!(w.pending(), 0);
    }
}

#[test]
fn reread_error_releases_the_verifier_and_both_buffers() {
    let dir = sandbox();
    let mut w = create(&dir, 2 * BLOCK as u64 + 1);
    commit(&mut w, 0);
    let expected = compare_source(&mut w);
    let report = w.shutdown();
    report.sync.unwrap();
    let path = dir.path().join("synthetic.bin.part");
    let mut first = vec![0; BLOCK];
    let mut second = vec![0; BLOCK];
    let write_only = fs::OpenOptions::new().write(true).open(&path).unwrap();
    assert!(
        report
            .receipt
            .verify(&write_only, [&mut first, &mut second], Some(expected))
            .is_err()
    );
    drop(write_only);
    let file = File::open(path).unwrap();
    assert_eq!(
        report
            .receipt
            .verify(
                &file,
                [&mut first, &mut second[..BLOCK - 1]],
                Some(expected)
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        report
            .receipt
            .verify(&file, [&mut first, &mut second], Some(expected))
            .unwrap(),
        expected
    );
}
