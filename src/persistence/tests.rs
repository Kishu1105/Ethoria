use super::*;
use crate::download::{Record, Request, Snapshot, Status, progress::Progress};
use rusqlite::Connection;
use std::{fs, path::Path, time::Instant};

fn sample(dir: &Path, id: u64, status: Status) -> Record {
    Record {
        priority: Default::default(),
        id,
        request: Request {
            folder: dir.into(),
            edited: None,
            url: crate::download::filename::parse_url(
                "https://example.org/test.zip?token=synthetic-private-289",
            )
            .unwrap(),
        },
        current: Snapshot {
            hold_queue: None,
            persistent: true,
            source: None,
            not_before: 0,
            can_pause_exit: false,
            receipt: None,
            name: "test.zip".into(),
            status,
            progress: Progress {
                bytes: 4,
                total: Some(4),
                rate: 0,
            },
        },
    }
}
fn page(db: &Database) -> Page {
    db.page(i64::MAX as u64).unwrap()
}

#[test]
fn migration_preferences_destinations_and_exclusive_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("new");
    let db = Database::open(&root).unwrap();
    assert!(Database::open(&root).is_err());
    assert_eq!(db.boot().unwrap().0, 0);
    drop(db);
    let c = Connection::open(root.join("ethoria.db")).unwrap();
    c.execute_batch("DROP TABLE preferences; PRAGMA user_version=1;")
        .unwrap();
    drop(c);
    let db = Database::open(&root).unwrap();
    let mut p = Preferences {
        destination: Some(dir.path().into()),
        light: true,
        warp: true,
        size: Some([1040., 680.]),
        position: Some([15., 57.]),
        maximized: true,
        simultaneous: None,
        fallback: false,
    };
    db.preferences(&p).unwrap();
    drop(db);
    let db = Database::open(&root).unwrap();
    assert!(db.boot().unwrap().1 == p);
    p.destination = Some(dir.path().join("absent"));
    db.preferences(&p).unwrap();
    let saved = db.boot().unwrap().1;
    assert!(saved.fallback && saved.destination.is_none());
}

#[test]
fn inactive_clear_protects_retries_before_their_first_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut db = Database::open(root).unwrap();
    for id in 1..=3 {
        db.save(&sample(root, id, Status::Cancelled)).unwrap();
        db.set_speed(id, Limit::stored(1234)).unwrap();
        db.set_priority(id, Priority::High).unwrap();
    }
    // The worker hasn't written Connecting for these two IDs yet.
    assert_eq!(db.clear(true, &[1, 3]).unwrap(), [2]);
    let rows = page(&db).records;
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [3, 1]);
    assert!(rows.iter().all(|r| r.priority == Priority::High));
    assert_eq!(db.speeds().unwrap().len(), 2);
}

#[test]
fn completion_missing_update_delete_clear_and_id_high_water() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut db = Database::open(root).unwrap();
    db.save(&sample(root, 1, Status::Connecting)).unwrap();
    assert_eq!(page(&db).records[0].current.status, Status::Interrupted);
    db.save(&sample(root, 1, Status::Completed)).unwrap();
    assert_eq!(page(&db).records[0].current.status, Status::Missing);
    fs::write(root.join("test.zip"), b"file").unwrap();
    db.save(&sample(root, 2, Status::Cancelled)).unwrap();
    db.save(&sample(root, 3, Status::Failed("failure")))
        .unwrap();
    drop(db);
    let db = Database::open(root).unwrap();
    let rows = page(&db).records;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2].current.status, Status::Completed);
    db.clear(false, &[]).unwrap();
    assert_eq!(page(&db).records.len(), 2);
    db.delete(2).unwrap();
    assert_eq!(page(&db).records.len(), 1);
    db.clear(true, &[]).unwrap();
    drop(db);
    let db = Database::open(root).unwrap();
    assert!(page(&db).records.is_empty());
    assert_eq!(db.boot().unwrap().0, 3);
    assert_eq!(fs::read(root.join("test.zip")).unwrap(), b"file");
}

#[test]
fn dpapi_urls_and_tampered_rows_are_safe() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Database::open(dir.path()).unwrap();
    db.save(&sample(dir.path(), 1, Status::Cancelled)).unwrap();
    let path = dir.path().join("ethoria.db");
    let secret = b"synthetic-private-289";
    assert!(
        !fs::read(&path)
            .unwrap()
            .windows(secret.len())
            .any(|w| w == secret)
    );
    assert_eq!(page(&db).records[0].current.status, Status::Cancelled);
    let c = Connection::open(path).unwrap();
    c.execute_batch("UPDATE downloads SET bytes=3;").unwrap();
    assert_eq!(page(&db).records[0].current.status, Status::Locked);
    c.execute_batch("UPDATE downloads SET bytes=4,protected=X'1234';")
        .unwrap();
    assert_eq!(page(&db).records[0].current.status, Status::Locked);
    c.execute_batch("UPDATE downloads SET name='../bad';")
        .unwrap();
    assert!(page(&db).invalid);
}
#[test]
fn corrupt_newer_schema_and_locked_write_preserve_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ethoria.db");
    fs::write(&path, b"invalid sqlite file").unwrap();
    assert!(Database::open(dir.path()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"invalid sqlite file");
    let other = tempfile::tempdir().unwrap();
    let root = other.path();
    let mut db = Database::open(root).unwrap();
    let lock = Connection::open(root.join("ethoria.db")).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(db.save(&sample(root, 1, Status::Cancelled)).is_err());
    lock.execute_batch("ROLLBACK").unwrap();
    assert!(page(&db).records.is_empty());
    db.save(&sample(root, 1, Status::Cancelled)).unwrap();
    drop(db);
    lock.execute_batch("PRAGMA user_version=99;").unwrap();
    assert!(Database::open(root).is_err());
    assert_eq!(
        lock.query_row("SELECT count(*) FROM downloads", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn thousand_row_history_is_paged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut db = Database::open(root).unwrap();
    for id in 1..=1000 {
        db.save(&sample(root, id, Status::Cancelled)).unwrap();
    }
    drop(db);
    let now = Instant::now();
    let db = Database::open(root).unwrap();
    assert_eq!(db.boot().unwrap().0, 1000);
    let boot = now.elapsed();
    let mut slice = page(&db);
    let first = now.elapsed() - boot;
    assert_eq!(slice.records.len(), 64);
    assert_eq!(slice.remaining.total, 936);
    let mut n = 0;
    loop {
        for record in slice.records {
            assert_eq!(record.id, 1000 - n);
            n += 1
        }
        if slice.remaining.total == 0 {
            break;
        }
        slice = db.page(slice.remaining.before).unwrap();
    }
    assert_eq!(n, 1000);
    println!(
        "1000 history · open {boot:?}, first 64 {first:?}, all pages {:?}, database {} bytes",
        now.elapsed(),
        fs::metadata(root.join("ethoria.db")).unwrap().len()
    );
}

fn queued(root: &Path, id: u64) -> Record {
    let mut record = sample(root, id, Status::Queued);
    record.current.progress = Progress::default();
    record
}

#[test]
fn migrates_v2_copy_preserving_history_and_preferences() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut old = Database::open(root).unwrap();
    let prefs = Preferences {
        light: true,
        warp: true,
        destination: Some(root.to_owned()),
        ..Default::default()
    };
    old.preferences(&prefs).unwrap();
    old.save(&sample(root, 7, Status::Cancelled)).unwrap();
    old.save(&sample(root, 8, Status::Connecting)).unwrap();
    drop(old);
    let path = root.join("ethoria.db");
    let c = Connection::open(&path).unwrap();
    c.execute_batch("DROP TABLE queue_items; DROP TABLE queue_control; PRAGMA user_version=2;")
        .unwrap();
    let blobs = |c: &Connection| {
        c.prepare("SELECT protected FROM downloads ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let original = blobs(&c);
    drop(c);
    let copy = root.join("copy");
    fs::create_dir(&copy).unwrap();
    let copy_path = copy.join("ethoria.db");
    fs::copy(&path, &copy_path).unwrap();
    let mut db = Database::open(&copy).unwrap();
    assert_eq!(db.boot().unwrap().0, 8);
    assert!(db.boot().unwrap().1 == prefs);
    let p = page(&db);
    assert_eq!(p.records[0].current.status, Status::Interrupted);
    assert_eq!(p.records[1].current.status, Status::Cancelled);
    let c = Connection::open(&copy_path).unwrap();
    assert_eq!(blobs(&c), original);
    assert_eq!(
        c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        5
    );
    db.queue_edit(&crate::queue::Edit::Add(
        vec![queued(root, 9)].into(),
        false,
    ))
    .unwrap();
    assert_eq!(page(&db).records.len(), 3);
    assert_eq!(
        Connection::open(path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn atomic_queue_updates_and_unreadable_queued_metadata() {
    use crate::queue::Edit;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut db = Database::open(root).unwrap();
    let c = Connection::open(root.join("ethoria.db")).unwrap();
    let batch = Edit::Add(
        (1..=3)
            .map(|id| queued(root, id))
            .collect::<Vec<_>>()
            .into(),
        true,
    );
    c.execute_batch("CREATE TRIGGER reject_batch BEFORE INSERT ON queue_items WHEN new.id=2 BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(db.queue_edit(&batch).is_err());
    assert!(page(&db).records.is_empty());
    assert_eq!(page(&db).queue_paused, Some(false));
    c.execute_batch("DROP TRIGGER reject_batch").unwrap();
    db.queue_edit(&batch).unwrap();
    assert!(
        db.queue_edit(&Edit::Order(vec![3, 999, 1].into(), false))
            .is_err()
    );
    let restored = page(&db);
    assert_eq!(restored.queue_paused, Some(true));
    assert_eq!(
        restored.records.iter().map(|r| r.id).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    c.execute_batch("UPDATE downloads SET protected=X'1234' WHERE id=1")
        .unwrap();
    assert_eq!(page(&db).records[0].current.status, Status::Locked);
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM downloads WHERE mode='Normal' AND created>0 AND state='queued'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        3
    );
    db.queue_edit(&Edit::Remove(2)).unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM queue_items", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn queued_ids_are_not_duplicated_when_older_history_is_paged() {
    use crate::queue::Edit;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut db = Database::open(root).unwrap();
    db.queue_edit(&Edit::Add(vec![queued(root, 1)].into(), false))
        .unwrap();
    for id in 2..=76 {
        db.save(&sample(root, id, Status::Cancelled)).unwrap();
    }
    drop(db);
    let mut db = Database::open(root).unwrap();
    let first = page(&db);
    assert_eq!(first.records.len(), 65);
    assert_eq!(first.remaining.total, 11);
    assert_eq!(first.records.last().unwrap().id, 1);
    db.save(&sample(root, 1, Status::Connecting)).unwrap();
    db.save(&sample(root, 1, Status::Cancelled)).unwrap();
    let next = db.page(first.remaining.before).unwrap();
    assert_eq!(next.records.len(), 11);
    assert!(!next.records.iter().any(|r| r.id == 1));
    drop(db);
    let db = Database::open(root).unwrap();
    assert_eq!(page(&db).remaining.total, 12);
}
#[test]
fn schema_three_preserves_history_and_limits_survive_only_with_their_file() {
    use crate::download::bandwidth::Limit;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut db = Database::open(root).unwrap();
    db.save(&sample(root, 1, Status::Cancelled)).unwrap();
    drop(db);
    let c = Connection::open(root.join("ethoria.db")).unwrap();
    c.execute_batch("DROP TRIGGER remove_speed; DROP TABLE speed_limits; PRAGMA user_version=3;")
        .unwrap();
    drop(c);
    let db = Database::open(root).unwrap();
    assert!(db.speeds().unwrap().is_empty());
    db.set_speed(1, Limit::stored(128000)).unwrap();
    db.set_speed(0, Limit::stored(512000)).unwrap();
    drop(db);
    let db = Database::open(root).unwrap();
    assert_eq!(db.speeds().unwrap().len(), 2);
    db.delete(1).unwrap();
    assert_eq!(db.speeds().unwrap(), [(0, Limit::stored(512000))]);
    drop(db);
    let c = Connection::open(root.join("ethoria.db")).unwrap();
    c.execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE speed_limits SET rate=-1;")
        .unwrap();
    drop(c);
    assert!(Database::open(root).unwrap().speeds().unwrap().is_empty());
}

#[test]
fn v4_migration_keeps_queue_history_preferences_limits_and_protected_bytes() {
    use crate::queue::Edit;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut old = Database::open(root).unwrap();
    let prefs = Preferences {
        light: true,
        simultaneous: Some(5),
        destination: Some(root.into()),
        ..Default::default()
    };
    old.preferences(&prefs).unwrap();
    old.save(&sample(root, 1, Status::Cancelled)).unwrap();
    old.queue_edit(&Edit::Add(
        vec![queued(root, 3), queued(root, 2)].into(),
        true,
    ))
    .unwrap();
    old.set_speed(0, Limit::stored(14_000_000)).unwrap();
    old.set_speed(3, Limit::stored(2_000_000)).unwrap();
    drop(old);
    let path = root.join("ethoria.db");
    let c = Connection::open(&path).unwrap();
    c.execute_batch(
        "DROP TRIGGER remove_priority; DROP TABLE download_priorities; PRAGMA user_version=4;",
    )
    .unwrap();
    let blobs = |c: &Connection| {
        c.prepare("SELECT protected FROM downloads ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let original = blobs(&c);
    drop(c);
    let copy = root.join("copy");
    fs::create_dir(&copy).unwrap();
    fs::copy(&path, copy.join("ethoria.db")).unwrap();
    let mut db = Database::open(&copy).unwrap();
    let c = Connection::open(copy.join("ethoria.db")).unwrap();
    assert_eq!(
        c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        5
    );
    assert_eq!(blobs(&c), original);
    assert!(db.boot().unwrap().1 == prefs);
    let first = page(&db);
    assert_eq!(first.queue_paused, Some(true));
    assert_eq!(
        first.records.iter().map(|r| r.id).collect::<Vec<_>>(),
        [1, 3, 2]
    );
    assert!(first.records.iter().all(|r| r.priority == Priority::Normal));
    assert_eq!(db.speeds().unwrap().len(), 2);
    assert!(
        db.speeds()
            .unwrap()
            .contains(&(3, Limit::stored(2_000_000)))
    );
    assert!(
        db.speeds()
            .unwrap()
            .contains(&(0, Limit::stored(14_000_000)))
    );
    db.set_priority(1, Priority::High).unwrap();
    db.set_priority(3, Priority::Low).unwrap();
    db.save(&sample(root, 1, Status::Cancelled)).unwrap();
    let changed = page(&db);
    assert_eq!(changed.records[0].priority, Priority::High);
    assert_eq!(changed.records[1].priority, Priority::Low);
    c.execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE download_priorities SET weight=CASE id WHEN 1 THEN -2 ELSE 99 END;").unwrap();
    assert!(
        page(&db)
            .records
            .iter()
            .all(|r| r.priority == Priority::Normal)
    );
    db.set_priority(3, Priority::Normal).unwrap();
    db.delete(1).unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM download_priorities", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn legacy_mode_preferences_restore_and_save_under_warp() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = Database::open(root).unwrap();
    let conn = Connection::open(root.join("ethoria.db")).unwrap();

    for enabled in [true, false] {
        let legacy = serde_json::json!({
            "prism": enabled,
            "simultaneous": 5,
            "light": true,
            "maximized": false,
        });
        let protected = protection::protect(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO preferences(id,data) VALUES(1,?1)",
            [protected],
        )
        .unwrap();

        let (_, prefs) = db.boot().unwrap();
        assert_eq!(prefs.warp, enabled);
        assert_eq!(prefs.simultaneous, Some(5));
        assert!(prefs.light);

        db.preferences(&prefs).unwrap();
        let bytes: Vec<u8> = conn
            .query_row("SELECT data FROM preferences WHERE id=1", [], |row| {
                row.get(0)
            })
            .unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&protection::unprotect(&bytes).unwrap()).unwrap();
        assert_eq!(saved["warp"], enabled);
        assert!(saved.get("prism").is_none());
    }
}
