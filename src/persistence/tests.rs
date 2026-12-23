use super::*;
use crate::download::{Record, Request, Snapshot, Status, progress::Progress};
use rusqlite::Connection;
use std::{fs, path::Path, time::Instant};

fn sample(dir: &Path, id: u64, status: Status) -> Record {
    Record {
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
        prism: true,
        size: Some([1040., 680.]),
        position: Some([15., 57.]),
        maximized: true,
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
    db.clear(false).unwrap();
    assert_eq!(page(&db).records.len(), 2);
    db.delete(2).unwrap();
    assert_eq!(page(&db).records.len(), 1);
    db.clear(true).unwrap();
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
