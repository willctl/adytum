//! A file with another schema hash in `user_version` is refused and left
//! alone; nothing is migrated. A cell's row names the cell it runs in, and
//! goes when that row goes.
//!
//! The process that runs an operation holds a lock on `ops/<id>.lock` beside
//! the ledger until it settles it, so another process's reconcile can tell
//! an operation in flight from one a crash cut short.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use super::schema;
use crate::{Cell, CellId, CellName, CellSpec, CellState, Error, Refusal, RefusalCode};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};

pub(crate) const FILE: &str = "adytum.sqlite";
/// The folder beside the ledger that holds one lock file per operation in flight.
const LOCKS: &str = "ops";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct OpId(pub(crate) i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum OpKind {
    Create,
    Remove,
    Start,
    Stop,
}

impl OpKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Remove => "remove",
            Self::Start => "start",
            Self::Stop => "stop",
        }
    }

    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "create" => Ok(Self::Create),
            "remove" => Ok(Self::Remove),
            "start" => Ok(Self::Start),
            "stop" => Ok(Self::Stop),
            other => Err(Error::Corrupt(format!("operation kind {other:?}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenOp {
    pub(crate) id: OpId,
    pub(crate) name: CellName,
    pub(crate) kind: OpKind,
    pub(crate) started_at: i64,
}

pub(crate) struct Ledger {
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
    /// `None` for a ledger in memory, which only one process can see.
    locks: Option<PathBuf>,
    /// The operations this process runs or finishes, each with its lock held.
    held: Mutex<HashMap<i64, File>>,
}

impl std::fmt::Debug for Ledger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ledger").field("path", &self.path).finish_non_exhaustive()
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn enum_text<T: serde::Serialize>(value: &T) -> Result<String, Error> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => Ok(s),
        _ => Err(Error::Corrupt("an enum that is not text".to_owned())),
    }
}

fn enum_parse<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, Error> {
    serde_json::from_value(serde_json::Value::String(text.to_owned())).map_err(|_| Error::Corrupt(format!("{text:?}")))
}

fn version_of(c: &Connection) -> Result<i32, Error> {
    Ok(c.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

fn is_empty(c: &Connection) -> Result<bool, Error> {
    let n: i64 = c.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
    Ok(n == 0)
}

fn other_version(file: &Path, v: i32) -> Error {
    Error::SetUpAgain(format!("{} was made by another Adytum (version {v}, this one's is {}), and is left as it is.", file.display(), schema::version()))
}

/// A field or variant this build does not know was written by a newer one;
/// anything else is damage.
fn unreadable_spec(e: &serde_json::Error) -> Error {
    let text = e.to_string();
    if text.contains("unknown field") || text.contains("unknown variant") {
        Error::LedgerNewer(text)
    } else {
        Error::Corrupt(text)
    }
}

fn lock_path(dir: &Path, op: i64) -> PathBuf {
    dir.join(format!("{op}.lock"))
}

fn open_lock(dir: &Path, op: i64) -> Result<File, Error> {
    std::fs::create_dir_all(dir).map_err(|e| Error::Io { what: "make the folder for operation locks", source: e })?;
    File::options().create(true).truncate(false).write(true).open(lock_path(dir, op)).map_err(|e| Error::Io { what: "open an operation's lock", source: e })
}

/// `Ok(None)` when another process holds the lock.
fn try_lock(file: File) -> Result<Option<File>, Error> {
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(Error::Io { what: "lock an operation", source: e }),
    }
}

fn read_cells(conn: &Connection) -> Result<Vec<Cell>, Error> {
    let mut stmt = conn.prepare("SELECT id, spec_json, state FROM cells ORDER BY name")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, spec_json, state) = row?;
        let id = id.parse::<CellId>().map_err(|e| Error::Corrupt(e.to_string()))?;
        let spec = serde_json::from_str::<CellSpec>(&spec_json).map_err(|e| unreadable_spec(&e))?;
        out.push(Cell { id, spec, state: enum_parse(&state)? });
    }
    Ok(out)
}

impl Ledger {
    pub(crate) fn open(dir: &Path) -> Result<Self, Error> {
        let file = dir.join(FILE);
        // Probe read-only first: opening for write in WAL mode would change
        // a file we are about to refuse.
        if let Ok(c) = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY) {
            let v = version_of(&c)?;
            if v != schema::version() && !(v == 0 && is_empty(&c)?) {
                return Err(other_version(&file, v));
            }
        }
        std::fs::create_dir_all(dir).map_err(|e| Error::Io { what: "make the ledger's folder", source: e })?;
        let conn = Connection::open(&file)?;
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        // FULL, so a record said to be written survives the machine losing
        // power: the whole point is that the record comes first.
        conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")?;
        Self::ready(conn, Some(file), Some(dir.join(LOCKS)))
    }

    #[cfg(test)]
    pub(crate) fn memory() -> Result<Self, Error> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        Self::ready(conn, None, None)
    }

    fn ready(mut conn: Connection, path: Option<PathBuf>, locks: Option<PathBuf>) -> Result<Self, Error> {
        // Take the write lock before looking, so two handles opening a new
        // file together make the schema once.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version_of(&tx)? == 0 {
            if !is_empty(&tx)? {
                return Err(Error::SetUpAgain("The file holds a database that is not Adytum's ledger, and is left as it is.".to_owned()));
            }
            for t in schema::TABLES {
                tx.execute_batch(t)?;
            }
            tx.pragma_update(None, "user_version", schema::version())?;
        }
        tx.commit()?;
        Ok(Self { conn: Mutex::new(conn), path, locks, held: Mutex::new(HashMap::new()) })
    }

    fn held(&self) -> MutexGuard<'_, HashMap<i64, File>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the lock of a new operation, inside the write that records it,
    /// so no other process sees the operation without its lock held.
    fn hold(&self, op: i64) -> Result<(), Error> {
        let Some(dir) = &self.locks else { return Ok(()) };
        let file = try_lock(open_lock(dir, op)?)?.ok_or_else(|| Error::Ledger(format!("operation {op}'s lock is held by another process")))?;
        self.held().insert(op, file);
        Ok(())
    }

    fn release(&self, op: OpId) {
        if let Some(file) = self.held().remove(&op.0) {
            if let Some(dir) = &self.locks {
                // A lock file left behind is harmless: no one holds it.
                let _ = std::fs::remove_file(lock_path(dir, op.0));
            }
            drop(file);
        }
    }

    /// Takes an open operation over from a process that is gone: `false`
    /// while the process that runs it still holds its lock, or once it has
    /// settled. A ledger in memory has no other process.
    pub(crate) fn claim(&self, op: OpId) -> Result<bool, Error> {
        if self.held().contains_key(&op.0) {
            return Ok(false);
        }
        if let Some(dir) = &self.locks {
            let Some(file) = try_lock(open_lock(dir, op.0)?)? else { return Ok(false) };
            self.held().insert(op.0, file);
        }
        let settled: Option<Option<i64>> = self.lock().query_row("SELECT settled_at FROM ops WHERE id = ?1", [op.0], |r| r.get(0)).optional()?;
        if !matches!(settled, Some(None)) {
            self.release(op);
            return Ok(false);
        }
        Ok(true)
    }

    /// Whether another process is running the operation now.
    #[cfg(feature = "doctor")]
    pub(crate) fn in_flight(&self, op: OpId) -> Result<bool, Error> {
        let Some(dir) = &self.locks else { return Ok(false) };
        if !lock_path(dir, op.0).exists() {
            return Ok(false);
        }
        Ok(try_lock(open_lock(dir, op.0)?)?.is_none())
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // IMMEDIATE takes the write lock at once, so handles on one file queue
    // instead of failing half-way.
    fn write<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T, Error>) -> Result<T, Error> {
        let mut guard = self.lock();
        let tx = guard.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// Every rule runs again here, inside the write, so a cell that changed
    /// since the caller looked cannot be adopted: `parent`, when given, is
    /// the id the caller checked the parent by.
    pub(crate) fn intend_create(&self, spec: &CellSpec, parent: Option<CellId>) -> Result<(OpId, CellId), Error> {
        let id = CellId::new_random()?;
        let spec_json = serde_json::to_string(spec).map_err(|e| Error::Corrupt(e.to_string()))?;
        let kind = enum_text(&spec.kind.name())?;
        let state = enum_text(&CellState::Creating)?;
        let at = now();
        self.write(|tx| {
            let cells = read_cells(tx)?;
            crate::policy::check_create(spec, &cells)?;
            let now_parent = spec.parent.as_ref().and_then(|p| cells.iter().find(|c| &c.spec.name == p)).map(|c| c.id);
            if now_parent != parent {
                return Err(Refusal::new(
                    RefusalCode::ParentMissing,
                    format!("The cell {} was to run in was removed or made again while it started.", spec.name),
                    "Check the parent with `adytum ls`, and create the cell again.",
                )
                .into());
            }
            tx.execute(
                "INSERT INTO cells (name, id, kind, parent, wall, spec_json, state, created_at, settled_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
                params![spec.name.as_str(), id.to_string(), kind, spec.parent.as_ref().map(CellName::as_str), spec.wall.as_str(), spec_json, state, at],
            )?;
            tx.execute("INSERT INTO ops (name, kind, started_at) VALUES (?1, 'create', ?2)", params![spec.name.as_str(), at])?;
            let op = tx.last_insert_rowid();
            self.hold(op)?;
            Ok((OpId(op), id))
        })
    }

    pub(crate) fn intend(&self, kind: OpKind, name: &CellName) -> Result<OpId, Error> {
        if kind == OpKind::Create {
            return Err(Error::Corrupt("a create needs a spec: use intend_create".to_owned()));
        }
        let at = now();
        self.write(|tx| {
            let known: Option<i64> = tx.query_row("SELECT 1 FROM cells WHERE name = ?1", [name.as_str()], |r| r.get(0)).optional()?;
            if known.is_none() {
                return Err(Error::NotRecorded(name.clone()));
            }
            if kind == OpKind::Remove {
                tx.execute("UPDATE cells SET state = ?2 WHERE name = ?1", params![name.as_str(), enum_text(&CellState::Removing)?])?;
            }
            tx.execute("INSERT INTO ops (name, kind, started_at) VALUES (?1, ?2, ?3)", params![name.as_str(), kind.as_str(), at])?;
            let op = tx.last_insert_rowid();
            self.hold(op)?;
            Ok(OpId(op))
        })
    }

    /// Records how the operation ended and lets its lock go.
    pub(crate) fn settle(&self, op: OpId, outcome: Outcome) -> Result<(), Error> {
        let settled = self.record_settlement(op, outcome);
        if settled.is_ok() {
            self.release(op);
        }
        settled
    }

    fn record_settlement(&self, op: OpId, outcome: Outcome) -> Result<(), Error> {
        let at = now();
        self.write(|tx| {
            let row: Option<(String, String, Option<i64>)> =
                tx.query_row("SELECT name, kind, settled_at FROM ops WHERE id = ?1", [op.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
            let (name, kind, settled) = row.ok_or_else(|| Error::Corrupt(format!("operation {} is not in the ledger", op.0)))?;
            if settled.is_some() {
                return Err(Error::Ledger(format!("operation {} was already settled", op.0)));
            }
            let kind = OpKind::parse(&kind)?;
            let outcome_text = match &outcome {
                Outcome::Done => "done".to_owned(),
                Outcome::Failed(why) => format!("failed: {why}"),
            };
            tx.execute("UPDATE ops SET settled_at = ?2, outcome = ?3 WHERE id = ?1", params![op.0, at, outcome_text])?;
            let done = outcome == Outcome::Done;
            let set = |state: CellState| -> Result<(), Error> {
                tx.execute("UPDATE cells SET state = ?2, settled_at = ?3 WHERE name = ?1", params![name, enum_text(&state)?, at])?;
                Ok(())
            };
            let delete = || -> Result<(), Error> {
                tx.execute("DELETE FROM cells WHERE name = ?1", [&name])?;
                Ok(())
            };
            match (kind, done) {
                (OpKind::Create | OpKind::Stop, true) => set(CellState::Stopped),
                (OpKind::Start, true) => set(CellState::Running),
                (OpKind::Create, false) | (OpKind::Remove, true) => delete(),
                (OpKind::Remove, false) => set(CellState::Broken),
                (OpKind::Start | OpKind::Stop, false) => Ok(()),
            }
        })
    }

    pub(crate) fn set_state(&self, name: &CellName, state: CellState) -> Result<(), Error> {
        let text = enum_text(&state)?;
        self.write(|tx| {
            tx.execute("UPDATE cells SET state = ?2 WHERE name = ?1", params![name.as_str(), text])?;
            Ok(())
        })
    }

    pub(crate) fn forget(&self, name: &CellName) -> Result<(), Error> {
        self.write(|tx| {
            tx.execute("DELETE FROM cells WHERE name = ?1", [name.as_str()])?;
            Ok(())
        })
    }

    pub(crate) fn cells(&self) -> Result<Vec<Cell>, Error> {
        read_cells(&self.lock())
    }

    pub(crate) fn open_ops(&self) -> Result<Vec<OpenOp>, Error> {
        let guard = self.lock();
        let mut stmt = guard.prepare("SELECT id, name, kind, started_at FROM ops WHERE settled_at IS NULL ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, kind, started_at) = row?;
            let name = name.parse::<CellName>().map_err(|e| Error::Corrupt(e.to_string()))?;
            out.push(OpenOp { id: OpId(id), name, kind: OpKind::parse(&kind)?, started_at });
        }
        Ok(out)
    }
}
