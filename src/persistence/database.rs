use super::{Fault, Limit, Preferences, Priority, Result, protection};
use crate::{
    download::{
        PauseReason, Receipt, Record, Request, Snapshot, Status, filename, progress::Progress,
    },
    models::Category,
    queue::Edit,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};

const INVALID: Fault =
    Fault("Invalid history data. The database was preserved. Check a backup before retrying.");
const PAGE: i64 = 64;
const SELECT: &str = "SELECT id,name,state,bytes,total,protected,(SELECT weight FROM download_priorities WHERE id=downloads.id) AS priority FROM downloads WHERE id < ?1 AND state <> 'queued' AND id NOT IN restored_queue ORDER BY id DESC LIMIT ?2";
pub struct Database {
    conn: Connection,
    _owner: File,
}

#[derive(Default)]
pub struct Remaining {
    pub before: u64,
    pub total: usize,
    pub completed: usize,
    pub paused: usize,
    pub recoverable: usize,
}
pub struct Page {
    pub queue_paused: Option<bool>,
    pub records: Vec<Record>,
    pub remaining: Remaining,
    pub invalid: bool,
}

// Bind the protected payload to the visible row too. Swapping rows or editing
// offsets in SQLite must never authorize a different path or a different range.
#[derive(Serialize, Deserialize)]
struct Details {
    id: u64,
    name: String,
    state: String,
    bytes: u64,
    total: Option<u64>,
    folder: PathBuf,
    url: String,
    edited: Option<String>,
    receipt: Option<Receipt>,
    #[serde(default)]
    not_before: u64,
}

fn integer(n: u64) -> Result<i64> {
    i64::try_from(n).map_err(|_| INVALID)
}
fn migrate(c: &mut Connection) -> Result<()> {
    c.busy_timeout(Duration::from_millis(600))?;
    c.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL;")?;
    let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !(0..=5).contains(&version) {
        return Err(Fault(
            "History requires a newer Ethoria version. Your database was left intact.",
        ));
    }
    if version == 0
        && c.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })? != 0
    {
        return Err(INVALID);
    }
    // Validate the old tables before changing the version of an existing file.
    if version > 0 {
        c.prepare("SELECT id,name,category,state,bytes,total,mode,protected,failure,created,updated,completed FROM downloads")?;
    }
    if version >= 2 {
        c.prepare("SELECT id,data FROM preferences")?;
    }
    if version < 2 {
        let tx = c.transaction()?;
        if version == 0 {
            tx.execute_batch(
                "CREATE TABLE downloads(
                id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, category TEXT NOT NULL,
                state TEXT NOT NULL, bytes INTEGER NOT NULL CHECK(bytes>=0), total INTEGER,
                mode TEXT NOT NULL, protected BLOB NOT NULL, failure TEXT,
                created INTEGER NOT NULL, updated INTEGER NOT NULL, completed INTEGER
            ) STRICT;
            CREATE INDEX by_state ON downloads(state,id);
            PRAGMA user_version=1;",
            )?;
        }

        tx.execute_batch("CREATE TABLE preferences(id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL) STRICT;
            PRAGMA user_version=2;")?;
        tx.commit()?;
    }
    if version < 3 {
        let tx = c.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS queue_items(
            id INTEGER PRIMARY KEY REFERENCES downloads(id) ON DELETE CASCADE,
            position INTEGER NOT NULL CHECK(position>=0)) STRICT;
            CREATE INDEX IF NOT EXISTS queue_position ON queue_items(position,id);
            CREATE TABLE IF NOT EXISTS queue_control(
            id INTEGER PRIMARY KEY CHECK(id=1), paused INTEGER NOT NULL CHECK(paused IN (0,1))) STRICT;
            INSERT OR IGNORE INTO queue_control VALUES(1,0);
            PRAGMA user_version=3;")?;
        tx.commit()?;
    }
    // Keep policy separate from checkpoints so an older snapshot can never
    // overwrite a live user edit. Zero identifies the global budget.
    if version < 4 {
        let tx = c.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS speed_limits(
              id INTEGER PRIMARY KEY CHECK(id>=0), rate INTEGER NOT NULL CHECK(rate>0)
            ) STRICT;
            CREATE TRIGGER IF NOT EXISTS remove_speed AFTER DELETE ON downloads
              BEGIN DELETE FROM speed_limits WHERE id=OLD.id; END;
            PRAGMA user_version=4;",
        )?;
        tx.commit()?;
    }
    // Normal is represented by no override. The UI can commit a setting
    // before the worker has saved its initial Connecting record.
    if version < 5 {
        let tx = c.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS download_priorities(
              id INTEGER PRIMARY KEY CHECK(id>0), weight INTEGER NOT NULL CHECK(weight IN (1,4))
            ) STRICT;
            CREATE TRIGGER IF NOT EXISTS remove_priority AFTER DELETE ON downloads
              BEGIN DELETE FROM download_priorities WHERE id=OLD.id; END;
            PRAGMA user_version=5;",
        )?;
        tx.commit()?;
    }
    c.execute(
        "DELETE FROM download_priorities WHERE id NOT IN (SELECT id FROM downloads)",
        [],
    )?;
    // A speed edit may arrive just before the first Connecting commit.
    // Discard orphan policies before any such ID can be reused after a crash.
    c.execute(
        "DELETE FROM speed_limits WHERE id<>0 AND id NOT IN (SELECT id FROM downloads)",
        [],
    )?;
    // Restored waiting rows are loaded once, separately from history pages.
    // Keep their IDs excluded even if an old queued ID completes this session.
    c.execute_batch(
        "PRAGMA foreign_keys=ON;
        CREATE TEMP TABLE restored_queue(id INTEGER PRIMARY KEY);
        INSERT INTO restored_queue SELECT id FROM downloads WHERE state='queued';",
    )?;
    c.prepare(SELECT)?;
    Ok(())
}

impl Database {
    pub fn open(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let owner = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("session.lock"))?;
        owner.try_lock().map_err(|_|Fault("Ethoria is already open or its history is locked. Close the other window and retry."))?;
        let mut conn = Connection::open(root.join("ethoria.db"))?;
        migrate(&mut conn)?;
        Ok(Self {
            conn,
            _owner: owner,
        })
    }
    pub fn boot(&self) -> Result<(u64, Preferences)> {
        let id:i64=self.conn.query_row("SELECT max(coalesce((SELECT seq FROM sqlite_sequence WHERE name='downloads'),0),coalesce(max(id),0)) FROM downloads",[],|r|r.get(0))?;
        if !(0..i64::MAX - 1).contains(&id) {
            return Err(INVALID);
        }
        let mut prefs: Preferences = match self
            .conn
            .query_row("SELECT data FROM preferences WHERE id=1", [], |r| {
                r.get::<_, Vec<u8>>(0)
            })
            .optional()?
        {
            Some(b) => serde_json::from_slice(&protection::unprotect(&b)?).map_err(|_| INVALID)?,
            None => Preferences::default(),
        };
        if prefs
            .destination
            .as_ref()
            .is_some_and(|p| !p.is_absolute() || !p.is_dir())
        {
            prefs.destination = None;
            prefs.fallback = true;
        }
        Ok((id as u64, prefs))
    }
    pub fn speeds(&self) -> Result<Vec<(u64, Limit)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,rate FROM speed_limits WHERE typeof(rate)='integer' AND rate>0 AND id>=0",
        )?;
        let values = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)? as u64,
                    Limit::stored(row.get::<_, i64>(1)? as u64),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(values)
    }
    pub fn set_priority(&self, id: u64, priority: Priority) -> Result<()> {
        let key = integer(id)?;
        if priority == Priority::Normal {
            self.conn
                .execute("DELETE FROM download_priorities WHERE id=?1", [key])?;
        } else {
            self.conn.execute(
                "INSERT INTO download_priorities(id,weight) VALUES(?1,?2)
                 ON CONFLICT(id) DO UPDATE SET weight=excluded.weight",
                params![key, priority.weight()],
            )?;
        }
        Ok(())
    }
    pub fn set_speed(&self, id: u64, value: Limit) -> Result<()> {
        match value{
            Limit::Unlimited=>self.conn.execute("DELETE FROM speed_limits WHERE id=?1",[integer(id)?])?,
            Limit::Rate(n)=>self.conn.execute("INSERT INTO speed_limits VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET rate=excluded.rate",params![integer(id)?,integer(n.get())?])?,
        };
        Ok(())
    }
    pub fn preferences(&self, p: &Preferences) -> Result<()> {
        let blob = protection::protect(&serde_json::to_vec(p).map_err(|_| INVALID)?)?;
        self.conn.execute(
            "INSERT INTO preferences VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET data=excluded.data",
            [blob],
        )?;
        Ok(())
    }
    pub fn save(&mut self, r: &Record) -> Result<()> {
        self.commit(r)
    }
    pub fn queue_edit(&mut self, edit: &Edit) -> Result<()> {
        let tx = self.conn.transaction()?;
        let paused = match edit {
            Edit::Add(batch, paused) => {
                let mut next: i64 = tx.query_row(
                    "SELECT coalesce(max(position),-1) FROM queue_items",
                    [],
                    |r| r.get(0),
                )?;
                let mut add = tx.prepare("INSERT INTO queue_items(id,position) VALUES(?1,?2)")?;
                for record in batch.iter() {
                    next = next.checked_add(1).ok_or(INVALID)?;
                    Self::write(&tx, record)?;
                    add.execute(params![integer(record.id)?, next])?;
                }
                Some(*paused)
            }
            Edit::Order(ids, paused) => {
                let mut update = tx.prepare("UPDATE queue_items SET position=?1 WHERE id=?2")?;
                for (i, &id) in ids.iter().enumerate() {
                    if update.execute(params![i as i64, integer(id)?])? != 1 {
                        return Err(INVALID);
                    }
                }
                Some(*paused)
            }
            Edit::Remove(id) => {
                if tx.execute(
                    "DELETE FROM downloads WHERE id=?1 AND state='queued'",
                    [integer(*id)?],
                )? != 1
                {
                    return Err(INVALID);
                }
                None
            }
            Edit::Pause(value) => Some(*value),
        };
        if let Some(value) = paused {
            tx.execute("UPDATE queue_control SET paused=?1 WHERE id=1", [value])?;
        }
        tx.commit()?;
        Ok(())
    }
    fn commit(&self, r: &Record) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        Self::write(&tx, r)?;
        // The transfer worker commits Connecting before the first GET.
        // Queue removal and its interrupted recovery record are indivisible.
        if !matches!(
            r.current.status,
            Status::Queued | Status::Downloading | Status::Waiting(..) | Status::Finalizing
        ) {
            tx.execute("DELETE FROM queue_items WHERE id=?1", [integer(r.id)?])?;
        }
        tx.commit()?;
        Ok(())
    }
    fn write(tx: &rusqlite::Transaction<'_>, r: &Record) -> Result<()> {
        let snap = &r.current;
        let (state, failure) = match snap.status {
            Status::Queued => ("queued", None),
            Status::Completed => ("completed", None),
            Status::Failed(msg) => ("failed", Some(msg)),
            Status::Cancelled => ("cancelled", None),
            Status::Paused(PauseReason::Unavailable)
                if snap.receipt.as_ref().is_some_and(|r| r.sealed) =>
            {
                ("publishing", None)
            }
            Status::Paused(PauseReason::Unavailable)
                if snap.receipt.as_ref().is_some_and(|r| r.streaming()) =>
            {
                ("streaming", None)
            }
            Status::Paused(PauseReason::Start) => ("deferred", None),
            Status::Paused(PauseReason::Finish) | Status::Finalizing => ("publishing", None),
            Status::Waiting(..) => ("waiting", None),
            Status::Downloading => ("streaming", None),
            Status::Paused(PauseReason::Restart(msg)) => ("restart", Some(msg)),
            Status::Paused(_) => ("paused", None),
            s if s.active() => ("interrupted", None),
            _ => return Err(INVALID),
        };
        if let Some(receipt) = &snap.receipt {
            if receipt.offset != snap.progress.bytes
                || (state == "publishing"
                    && (!receipt.sealed || snap.progress.total != Some(receipt.offset)))
            {
                return Err(INVALID);
            }
        } else if matches!(state, "streaming" | "publishing" | "paused" | "restart")
            || (state == "waiting" && snap.progress.bytes != 0)
        {
            return Err(INVALID);
        }
        let details = Details {
            not_before: snap.not_before,
            id: r.id,
            name: snap.name.clone(),
            state: state.into(),
            bytes: snap.progress.bytes,
            total: snap.progress.total,
            folder: r.request.folder.clone(),
            url: r.request.url.to_string(),
            edited: r.request.edited.clone(),
            receipt: snap.receipt.as_deref().cloned(),
        };
        let blob = protection::protect(&serde_json::to_vec(&details).map_err(|_| INVALID)?)?;
        let category = Category::from_filename(&snap.name).map_or("Other", Category::label);
        tx.execute("INSERT INTO downloads(id,name,category,state,bytes,total,mode,protected,failure,created,updated,completed)
            VALUES(?1,?2,?3,?4,?5,?6,'Normal',?7,?8,unixepoch(),unixepoch(),CASE WHEN ?4='completed' THEN unixepoch() END)
            ON CONFLICT(id) DO UPDATE SET name=excluded.name, category=excluded.category,state=excluded.state,bytes=excluded.bytes,
            total=excluded.total,protected=excluded.protected,failure=excluded.failure,updated=excluded.updated,completed=excluded.completed",
            params![integer(r.id)?,snap.name,category,state,integer(details.bytes)?,details.total.map(integer).transpose()?,blob,failure])?;
        Ok(())
    }
    pub fn delete(&self, id: u64) -> Result<()> {
        self.conn
            .execute("DELETE FROM downloads WHERE id=?1", [integer(id)?])?;
        Ok(())
    }
    pub fn clear(&self, all: bool, active: &[u64]) -> Result<Vec<u64>> {
        // A retry may still have its old failed/cancelled state on disk
        // until the worker commits Connecting. Exclude those live IDs.
        let mut sql = String::from(
            "DELETE FROM downloads WHERE id>0 AND (state='completed' OR (? AND state IN ('failed','cancelled')))",
        );
        if !active.is_empty() {
            sql.push_str(" AND id NOT IN (?");
            for _ in 1..active.len() {
                sql.push_str(",?");
            }
            sql.push(')');
        }
        sql.push_str(" RETURNING id");
        let tx = self.conn.unchecked_transaction()?;
        let mut args = vec![i64::from(all)];
        for &id in active {
            args.push(integer(id)?);
        }
        let mut ids = tx
            .prepare(&sql)?
            .query_map(rusqlite::params_from_iter(args), |row| {
                Ok(row.get::<_, i64>(0)? as u64)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.commit()?;
        ids.sort_unstable();
        Ok(ids)
    }

    pub fn page(&self, before: u64) -> Result<Page> {
        let mut stmt = self.conn.prepare(SELECT)?;
        let mut rows = stmt.query(params![integer(before)?, PAGE])?;
        let mut records = Vec::new();
        let mut reconciled = Vec::new();
        let mut cursor = before;
        let mut invalid = false;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            if id <= 0 {
                invalid = true;
                cursor = 0;
                break;
            }
            cursor = id as u64;
            match decode(row, cursor) {
                Ok(r) => {
                    if r.current.status == Status::Completed
                        && row.get::<_, String>(2)? == "publishing"
                    {
                        reconciled.push(records.len());
                    }
                    records.push(r)
                }
                Err(_) => invalid = true,
            }
        }
        drop(rows);
        drop(stmt);
        // Repeating this after another interruption is safe: no additional
        // file is created and the same protected publication is revalidated.
        for i in reconciled {
            self.commit(&records[i])?
        }
        let remaining = self.conn.query_row(
            "SELECT count(*),count(*) FILTER(WHERE state='completed'),
                count(*) FILTER(WHERE state IN ('paused','restart','deferred','streaming','publishing','waiting')),count(*) FILTER(WHERE state IN ('streaming','publishing','waiting')) FROM downloads WHERE id<?1 AND state<>'queued' AND id NOT IN restored_queue",
            [integer(cursor)?],
            |r| {
                Ok(Remaining {
                    before: cursor,
                    total: r.get::<_, i64>(0)? as usize,
                    completed: r.get::<_, i64>(1)? as usize,
                    paused: r.get::<_, i64>(2)? as usize,
                    recoverable:r.get::<_,i64>(3)? as usize,
                })
            },
        )?;
        let queue_paused = if before == i64::MAX as u64 {
            let paused: bool =
                self.conn
                    .query_row("SELECT paused FROM queue_control WHERE id=1", [], |row| {
                        row.get(0)
                    })?;
            let mut stmt = self.conn.prepare(
                "SELECT d.id,d.name,d.state,d.bytes,d.total,d.protected,q.position,d.mode,p.weight AS priority
                FROM downloads d LEFT JOIN queue_items q ON q.id=d.id LEFT JOIN download_priorities p ON p.id=d.id
                WHERE d.state='queued' ORDER BY q.position,d.id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                if id <= 0
                    || row.get::<_, Option<i64>>(6)?.is_none()
                    || row.get::<_, String>(7)? != "Normal"
                {
                    invalid = true;
                    continue;
                }
                match decode(row, id as u64) {
                    Ok(record) => records.push(record),
                    Err(_) => invalid = true,
                }
            }
            Some(paused)
        } else {
            None
        };
        Ok(Page {
            queue_paused,
            records,
            remaining,
            invalid,
        })
    }
}

fn decode(row: &rusqlite::Row<'_>, id: u64) -> Result<Record> {
    let priority = row
        .get::<_, u8>("priority")
        .map(Priority::from_weight)
        .unwrap_or_default();
    let name: String = row.get(1)?;
    filename::validate(&name).map_err(|_| INVALID)?;
    let state: String = row.get(2)?;
    let bytes = u64::try_from(row.get::<_, i64>(3)?).map_err(|_| INVALID)?;
    let total = row
        .get::<_, Option<i64>>(4)?
        .map(u64::try_from)
        .transpose()
        .map_err(|_| INVALID)?;
    if total.is_some_and(|t| bytes > t) {
        return Err(INVALID);
    }
    let blob: Vec<u8> = row.get(5)?;
    let details = protection::unprotect(&blob)
        .ok()
        .and_then(|v| serde_json::from_slice::<Details>(&v).ok())
        .filter(|d| {
            d.id == id
                && d.state == state
                && d.name == name
                && d.bytes == bytes
                && d.total == total
                && d.folder.is_absolute()
                && d.edited
                    .as_ref()
                    .is_none_or(|n| filename::validate(n).is_ok())
        });
    let mut snap = Snapshot {
        hold_queue: None,
        persistent: true,
        source: None,
        not_before: 0,
        can_pause_exit: false,
        name,
        progress: Progress {
            bytes,
            total,
            rate: 0,
        },
        status: Status::Locked,
        receipt: None,
    };
    let Some(details) = details else {
        // No path or request taken from a failed authentication.
        return Ok(Record {
            priority,
            id,
            current: snap,
            request: Request {
                url: reqwest::Url::parse("about:blank").map_err(|_| INVALID)?,
                folder: PathBuf::new(),
                edited: None,
            },
        });
    };
    let request = Request {
        url: filename::parse_url(&details.url).map_err(|_| INVALID)?,
        folder: details.folder,
        edited: details.edited,
    };
    snap.not_before = details.not_before;
    snap.status = match state.as_str() {
        "queued" if bytes == 0 && details.receipt.is_none() && details.not_before == 0 => {
            Status::Queued
        }
        "queued" => return Err(INVALID),
        "completed" => {
            if request
                .folder
                .join(&snap.name)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == bytes)
            {
                Status::Completed
            } else {
                Status::Missing
            }
        }
        "cancelled" => Status::Cancelled,
        "failed" => Status::Failed("Previous attempt failed. Retry to start over."),
        "deferred" | "waiting" if bytes == 0 && details.receipt.is_none() => {
            Status::Paused(PauseReason::Start)
        }
        "streaming" | "waiting" | "publishing" => {
            let r = details
                .receipt
                .filter(|r| r.offset == bytes && r.sealed == (state == "publishing"))
                .ok_or(INVALID)?;
            if r.sealed && total != Some(bytes) {
                return Err(INVALID);
            }
            if r.sealed && r.verified(&request.folder, Some(&snap.name)) {
                Status::Completed
            } else {
                let reason = if r.blocked(&request.folder, &snap.name) {
                    PauseReason::Unavailable
                } else if !r.verified(&request.folder, None) {
                    PauseReason::Restart(
                        "Saved file missing or modified. Restart for a fresh copy.",
                    )
                } else if r.sealed {
                    PauseReason::Finish
                } else if bytes == 0 {
                    PauseReason::Restart("No bytes were committed. Restart to download again.")
                } else if r.resumable() && total != Some(bytes) {
                    PauseReason::Recovered
                } else {
                    PauseReason::Restart("Resume cannot be verified. Restart for a fresh copy.")
                };
                snap.receipt = Some(std::sync::Arc::new(r));
                Status::Paused(reason)
            }
        }
        "paused" | "restart" => {
            let receipt = details
                .receipt
                .filter(|r| r.offset == bytes)
                .ok_or(INVALID)?;
            let reason = if receipt.blocked(&request.folder, &snap.name) {
                PauseReason::Unavailable
            } else if !receipt.available(&request.folder) {
                PauseReason::Restart("Saved file missing or changed. Restart for a new copy.")
            } else if state == "restart" || !receipt.resumable() {
                PauseReason::Restart("Safe continuation unavailable. Restart for a new copy.")
            } else {
                PauseReason::Ready
            };
            snap.receipt = Some(std::sync::Arc::new(receipt));
            Status::Paused(reason)
        }
        _ => Status::Interrupted,
    };
    Ok(Record {
        priority,
        id,
        request,
        current: snap,
    })
}
