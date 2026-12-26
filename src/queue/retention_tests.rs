use super::*;
use crate::download::{allocation::Priority, bandwidth::Limit};
use crate::persistence::Change;

fn cap(lib: &mut Library, id: u64) {
    assert!(lib.set_speed_limit(id, Limit::stored(500_000)));
    assert!(lib.set_priority(id, Priority::High));
}

fn block_delete(db: &Connection) {
    db.execute_batch(
        "CREATE TRIGGER reject_delete BEFORE DELETE ON downloads
            BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;",
    )
    .unwrap();
}
fn fail_then_retry(lib: &mut Library, db: &Connection, expected: usize) {
    until(|| {
        lib.poll();
        lib.journal.as_ref().unwrap().error.is_some()
    });
    assert!(lib.saving());
    assert_eq!(lib.bandwidth_entries(), (expected, expected));
    let count: i64 = db
        .query_row("SELECT count(*) FROM speed_limits WHERE id>0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, expected as i64);
    db.execute_batch("DROP TRIGGER reject_delete").unwrap();
    lib.journal.as_mut().unwrap().retry();
    saved(lib);
}

#[test]
fn queued_removal_retries_without_losing_other_limits_or_order() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = open(root);
    lib.enqueue(requests(root, 1, 3), false).unwrap();
    for id in 1..=3 {
        cap(&mut lib, id);
    }
    assert!(lib.set_speed_limit(0, Limit::stored(800_000)));
    saved(&mut lib);
    let db = Connection::open(root.join("history/ethoria.db")).unwrap();
    block_delete(&db);
    assert!(lib.queue_action(2, Action::Remove));
    assert!(!lib.queue_action(2, Action::Remove));
    fail_then_retry(&mut lib, &db, 3);
    drop(db);
    assert_eq!(lib.bandwidth_entries(), (2, 2));
    close(lib, root);
    let lib = open(root);
    assert_eq!(lib.bandwidth_entries(), (2, 2));
    assert_eq!(lib.speed_limit(0), Limit::stored(800_000));
    assert_eq!(lib.schedule.position(2), None);
    for (pos, id) in [(1, 1), (2, 3)] {
        assert_eq!(lib.schedule.position(id), Some(pos));
        assert_eq!(lib.speed_limit(id), Limit::stored(500_000));
        assert_eq!(lib.records()[pos - 1].priority, Priority::High);
    }
    close(lib, root);
}

#[test]
fn queue_removal_without_a_journal_releases_both_maps_immediately() {
    let mut lib = Library::default();
    let dir = scratch();
    for id in 1..=100 {
        lib.enqueue(requests(dir.path(), 1, 1), false).unwrap();
        cap(&mut lib, id);
        assert!(lib.queue_action(id, Action::Remove));
        assert_eq!(lib.bandwidth_entries(), (0, 0));
        assert!(lib.schedule.position(id).is_none());
    }
}

// Use real protected rows without opening a connection to a server.
fn history(root: &Path, states: impl IntoIterator<Item = Status>) -> Library {
    let mut lib = open(root);
    let mut seed = Library::default();
    seed.enqueue(requests(root, 1, 1), false).unwrap();
    let mut record = seed.records()[0].clone();
    let j = lib.journal.as_mut().unwrap();
    for (i, status) in states.into_iter().enumerate() {
        let id = i as u64 + 1;
        record.id = id;
        record.current.status = status;
        j.push(Change::Save(Box::new(record.clone())));
        j.push(Change::Speed(id, Limit::stored(123456)));
        j.push(Change::Priority(id, Priority::Low));
    }
    saved(&mut lib);
    close(lib, root);
    open(root)
}

#[test]
fn individual_terminal_removals_only_retire_on_commit() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = history(
        root,
        [
            Status::Completed,
            Status::Failed("test"),
            Status::Cancelled,
            Status::Connecting,
            Status::Paused(PauseReason::Start),
        ],
    );
    assert!(
        lib.records()
            .iter()
            .any(|r| r.current.status == Status::Missing)
    );
    assert!(
        lib.records()
            .iter()
            .any(|r| r.current.status == Status::Interrupted)
    );
    let db = Connection::open(root.join("history/ethoria.db")).unwrap();
    block_delete(&db);
    lib.remove(1);
    fail_then_retry(&mut lib, &db, 5);
    drop(db);
    for id in 2..=4 {
        lib.remove(id);
        lib.remove(id);
        saved(&mut lib);
        assert_eq!(lib.bandwidth_entries(), (5 - id as usize, 5 - id as usize));
    }
    lib.remove(5);
    assert_eq!(lib.bandwidth_entries(), (1, 1));
    lib.discard(5, true);
    settle(&mut lib);
    assert_eq!(lib.bandwidth_entries(), (0, 0));
    close(lib, root);
}

#[test]
fn clear_retries_and_retires_limits_across_unloaded_pages() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = history(
        root,
        [
            Status::Failed("test"),
            Status::Cancelled,
            Status::Paused(PauseReason::Start),
        ]
        .into_iter()
        .chain(std::iter::repeat_n(Status::Completed, 130)),
    );
    assert!(lib.more());
    assert_eq!(lib.records().len(), 64);
    assert_eq!(lib.bandwidth_entries(), (133, 133));
    let db = Connection::open(root.join("history/ethoria.db")).unwrap();
    block_delete(&db);
    lib.clear(false);
    fail_then_retry(&mut lib, &db, 133);
    assert_eq!(lib.bandwidth_entries(), (3, 3));
    assert_eq!(lib.records().len(), 3);
    lib.clear(true);
    saved(&mut lib);
    assert_eq!(lib.bandwidth_entries(), (1, 1));
    assert_eq!(
        db.query_row("SELECT count(*) FROM download_priorities", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(db);
    close(lib, root);
    let lib = open(root);
    assert_eq!(lib.bandwidth_entries(), (1, 1));
    assert_eq!(lib.records()[0].id, 3);
    assert_eq!(lib.records()[0].priority, Priority::Low);
    assert_eq!(lib.speed_limit(3), Limit::stored(123456));
    close(lib, root);
}

#[test]
fn safe_paused_removal_does_not_retire_a_live_transfer() {
    let dir = scratch();
    let root = dir.path();
    let mut lib = open(root);
    let server = listener();
    let mut files = requests(root, server.local_addr().unwrap().port(), 2);
    assert!(lib.start(files.remove(0)));
    cap(&mut lib, 1);
    let mut first = accept(&server, &mut lib, 1);
    first.write_all(b"HTTP/1.1 200 OK\r\nETag: \"test\"\r\nAccept-Ranges: bytes\r\nContent-Length: 8\r\n\r\nabcd").unwrap();
    wait(&mut lib, |l| l.records()[0].current.progress.bytes == 4);
    lib.pause();
    settle(&mut lib);
    assert!(lib.has_paused() && root.join("1.zip.part").exists());
    assert!(lib.start(files.remove(0)));
    cap(&mut lib, 2);
    let second = accept(&server, &mut lib, 2);
    assert!(!lib.request_resume(1));
    assert!(lib.resume_pending(1));
    lib.discard(1, true);
    wait(&mut lib, |l| !l.cleaning() && !l.saving());
    assert!(!lib.resume_pending(1));
    assert!(!root.join("1.zip.part").exists());
    lib.clear(true);
    saved(&mut lib);
    assert_eq!(lib.bandwidth_entries(), (1, 1));
    assert_eq!(lib.speed_limit(2), Limit::stored(500_000));
    assert_eq!(lib.records()[0].priority, Priority::High);
    respond(second, "keep");
    settle(&mut lib);
    assert_eq!(lib.records()[0].current.status, Status::Completed);
    assert_eq!(lib.bandwidth_entries(), (1, 1));
    lib.remove(2);
    settle(&mut lib);
    assert_eq!(lib.bandwidth_entries(), (0, 0));
    assert_eq!(fs::read(root.join("2.zip")).unwrap(), b"keep");
    close(lib, root);
}
