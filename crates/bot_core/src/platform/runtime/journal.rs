//! Write-ahead journal of order intents and results (F3-30 G3, LAT-09e G5).
//!
//! Without it every step waits for one database commit (~5 ms of disk flush)
//! before its orders execute. With it the orders of a step are appended to a
//! local file first, one line per step, and executed; a background task stores
//! them as `pending` rows of `tm_orders`, in order. Every result (`Exec`,
//! `Reject`, snapshots, events) is appended as a line as well: the results of
//! one flush of the runner in one write at its end (`sync`), and a second background task stores the results in the order they
//! came, each after the row of its orders, so no commit runs on the runner's
//! loop (LAT-09d, see `research/latency/lat09/LAT-09d.md`). While results are
//! not stored new orders are refused, as without the journal.
//!
//! - Durability: an append returns after `write(2)`, so a killed process loses
//!   nothing it acknowledged, intents or results. With `fsync` it also
//!   survives a power loss, at the cost of one disk flush per line on the
//!   runner's loop (J-03: measured on Docker Desktop, send 7.9 / 32.6 ms p50 /
//!   p99 for the intents alone). Paper keeps `fsync` off: its venue lives in
//!   the same process and dies with the lines. Live needs `fsync` on a real
//!   disk, or reconciliation with the venue (G5), see
//!   `research/latency/lat09/LAT-09e.md`.
//! - A journal that cannot take a line (unwritable, disk full, over `max_mb`
//!   with lines the database does not have yet, a client id the database knows
//!   with another request) refuses the new orders of the step, or the result
//!   (the runner keeps it and refuses new orders). Cancels never pass through
//!   here, so they still work.
//! - Start ([`recover`]): every order line goes into `tm_orders` unless its row
//!   is there with the same request; a row with another request stops the
//!   start (G5). Then every result line the database may lack is stored, in
//!   order, never twice: `<journal>.stored` names the last one stored, the
//!   later ones are stored as retries (checked or idempotent). A broken last
//!   line was never acknowledged, so its orders never ran. A broken line
//!   before the last one stops the start. The restore then closes the rows
//!   that were never acknowledged, as before: no order is sent twice.
//! - J-01: an `st_events` line of kind [`MARKER`] says which journal may hold
//!   lines the database lacks. A clean stop clears it; a start without
//!   `journal:` after an unclean stop still stores that file, or refuses to
//!   start if its directory is gone.
//! - The file only holds what the database may not have: once every line is
//!   stored, the next append starts it over; while the database lags behind,
//!   the stored head of a long file is cut off.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::OrderRequest;
use sqlx::PgPool;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use super::fence::Db;
use super::host::{PgStorage, Storage, Write};
use super::store::{self, EventRow, IntentError};

/// Longest wait for one background write.
const DB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// Results the background writer may hold; more are refused (LAT-09d).
const MAX_PENDING: usize = 1_024;
/// A failed background write is tried again this often.
const RETRY_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
/// A file longer than this whose head is stored loses that head.
const COMPACT_AT: u64 = 4 << 20;

/// Kind of the `st_events` line that says whether a journal may hold lines
/// the database lacks: `{"path": ..., "open": bool}` (J-01).
pub const MARKER: &str = "journal";

/// `journal:` of `config/strategies.yaml`. Without it every step waits for its
/// database write as before.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalCfg {
    /// One file per instance, `<instance>.journal`.
    pub dir: PathBuf,
    /// Lines the database does not have yet may take this much.
    #[serde(default = "default_max_mb")]
    pub max_mb: u64,
    /// Flush every append to the disk (J-03: off in paper).
    #[serde(default)]
    pub fsync: bool,
}

const fn default_max_mb() -> u64 {
    64
}

impl JournalCfg {
    #[must_use]
    pub fn path(&self, instance: &str) -> PathBuf {
        path(&self.dir, instance)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.max_mb == 0 {
            return Err("journal.max_mb must be > 0".into());
        }
        if !self.dir.is_dir() {
            return Err(format!("journal.dir: {} is not a directory", self.dir.display()));
        }
        Ok(())
    }
}

#[must_use]
pub fn path(dir: &Path, instance: &str) -> PathBuf {
    dir.join(format!("{instance}.journal"))
}

/// `<journal>.stored`: the last result the database has.
#[must_use]
pub fn stored_path(journal: &Path) -> PathBuf {
    let mut p = journal.as_os_str().to_owned();
    p.push(".stored");
    p.into()
}

// ---------------------------------------------------------------- lines

/// One step's orders. Its line has the format of F3-30, unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub instance: String,
    pub generation: u64,
    /// Counted from 1 in each generation.
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub orders: Vec<OrderRequest>,
}

/// One result `save` took (LAT-09e, G5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub instance: String,
    pub generation: u64,
    /// Counted from 1 in each generation.
    pub n: u64,
    pub write: Write,
}

enum Line {
    Intent(Entry),
    Result(Outcome),
}

/// FNV-1a, 64 bit: finds a torn or altered line, nothing more.
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// `<16 hex digits of the checksum> <json>\n`.
fn encode<T: Serialize>(line: &T) -> Result<Vec<u8>, String> {
    let json = serde_json::to_string(line).map_err(|e| e.to_string())?;
    Ok(format!("{:016x} {json}\n", checksum(json.as_bytes())).into_bytes())
}

fn decode(line: &str) -> Option<Line> {
    let (sum, json) = line.split_once(' ')?;
    (u64::from_str_radix(sum, 16).ok()? == checksum(json.as_bytes())).then_some(())?;
    // An order line has `seq` and `orders`, a result line neither.
    serde_json::from_str(json).map(Line::Intent).or_else(|_| serde_json::from_str(json).map(Line::Result)).ok()
}

/// What a journal holds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Contents {
    /// Order lines, in order.
    pub entries: Vec<Entry>,
    /// Result lines, in order; each came after the line of its orders.
    pub results: Vec<Outcome>,
    /// The last line was cut off: its append never returned.
    pub torn: bool,
}

/// Reads the journal at `path`; none is an empty one.
///
/// # Errors
/// It cannot be read, or a line before the last one is broken.
pub fn read(path: &Path) -> Result<Contents, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Contents::default()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut contents = Contents::default();
    let mut lines = bytes.split(|b| *b == b'\n').peekable();
    let mut n = 0;
    while let Some(line) = lines.next() {
        n += 1;
        let last = lines.peek().is_none();
        if last && line.is_empty() {
            break;
        }
        match std::str::from_utf8(line).ok().and_then(decode) {
            // Without its newline the line was still being written.
            Some(Line::Intent(entry)) if !last => contents.entries.push(entry),
            Some(Line::Result(outcome)) if !last => contents.results.push(outcome),
            _ if last => contents.torn = true,
            _ => return Err(format!("{}: line {n} is broken", path.display())),
        }
    }
    Ok(contents)
}

/// The last result stored, `(generation, n)`, if `<journal>.stored` says so.
fn read_stored(journal: &Path) -> Option<(u64, u64)> {
    let text = std::fs::read_to_string(stored_path(journal)).ok()?;
    let (generation, n) = text.trim().split_once(' ')?;
    Some((generation.parse().ok()?, n.parse().ok()?))
}

/// Writes `<journal>.stored` in place, a fixed width so it never shrinks.
struct StoredMark {
    file: Option<File>,
    path: PathBuf,
    warned: bool,
}

impl StoredMark {
    fn open(journal: &Path) -> Self {
        let path = stored_path(journal);
        let file = OpenOptions::new().write(true).create(true).truncate(false).open(&path).ok();
        Self { file, path, warned: false }
    }

    fn set(&mut self, generation: u64, n: u64) {
        let line = format!("{generation:020} {n:020}\n");
        let written = match self.file.as_mut() {
            Some(f) => f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(line.as_bytes())),
            None => Err(io::Error::other("not opened")),
        };
        if let Err(e) = written {
            if !std::mem::replace(&mut self.warned, true) {
                // Only costs checks at the next start: a stored result is never stored again.
                warn!(path = %self.path.display(), error = %e, "journal: last stored result not written");
            }
        }
    }
}

// ---------------------------------------------------------------- file

/// What a line of the file is, to know whether the database has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Order line `seq`.
    Intent(u64),
    /// Result `n`.
    Result(u64),
}

/// What the database has: order lines up to `.0`, results up to `.1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Have(pub u64, pub u64);

impl Have {
    /// Everything.
    pub const ALL: Self = Self(u64::MAX, u64::MAX);
    /// Nothing.
    pub const NONE: Self = Self(0, 0);

    const fn has(self, mark: Mark) -> bool {
        match mark {
            Mark::Intent(seq) => seq <= self.0,
            Mark::Result(n) => n <= self.1,
        }
    }
}

/// The file of one instance, opened for appends.
#[derive(Debug)]
pub struct Journal {
    file: Option<File>,
    path: PathBuf,
    len: u64,
    max: u64,
    fsync: bool,
    /// End offset and kind of each line in the file.
    marks: VecDeque<(u64, Mark)>,
    /// Lines to write with the next [`Journal::commit`], and their kinds.
    staged: Vec<u8>,
    staged_marks: Vec<(u64, Mark)>,
    /// Takes nothing any more, and why.
    broken: Option<String>,
}

impl Journal {
    /// Starts the file at `path` over: [`recover`] must have stored it. A file
    /// that cannot be opened gives a journal that refuses every append.
    #[must_use]
    pub fn create(path: &Path, max_bytes: u64, fsync: bool) -> Self {
        let opened = OpenOptions::new().write(true).create(true).truncate(true).open(path);
        let (file, broken) = match opened {
            Ok(f) => (Some(f), None),
            Err(e) => {
                error!(path = %path.display(), error = %e, "journal not opened: new orders are refused");
                (None, Some(format!("not opened: {e}")))
            }
        };
        Self { file, path: path.to_owned(), len: 0, max: max_bytes, fsync, marks: VecDeque::new(), staged: Vec::new(), staged_marks: Vec::new(), broken }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub const fn len(&self) -> u64 {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends one order line. `stored`: the database has every earlier line,
    /// so the file may start over first.
    ///
    /// # Errors
    /// See [`Journal::push`].
    pub fn append(&mut self, entry: &Entry, stored: bool) -> Result<(), String> {
        let have = if stored { Have::ALL } else { Have::NONE };
        self.push(&encode(entry)?, Mark::Intent(entry.seq), have)
    }

    /// Appends one encoded line. `have`: what the database has; once that is
    /// every line the file starts over, a long file loses its stored head.
    ///
    /// # Errors
    /// Nothing was appended (a line cut off by the error is taken back; if that
    /// fails too, the journal takes nothing any more).
    pub fn push(&mut self, line: &[u8], mark: Mark, have: Have) -> Result<(), String> {
        self.stage(line, mark);
        self.commit(have)
    }

    /// Keeps one encoded line for the next [`Journal::commit`].
    pub fn stage(&mut self, line: &[u8], mark: Mark) {
        self.staged.extend_from_slice(line);
        self.staged_marks.push((line.len() as u64, mark));
    }

    /// Lines staged and not written yet.
    #[must_use]
    pub fn staged(&self) -> usize {
        self.staged_marks.len()
    }

    /// Writes every staged line at once (see [`Journal::push`]); on an error
    /// none of them is in the file.
    ///
    /// # Errors
    /// See [`Journal::push`].
    pub fn commit(&mut self, have: Have) -> Result<(), String> {
        if self.staged.is_empty() {
            return Ok(());
        }
        let line = std::mem::take(&mut self.staged);
        let marks = std::mem::take(&mut self.staged_marks);
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        let size = line.len() as u64;
        match self.marks.iter().position(|(_, m)| !have.has(*m)) {
            None if self.len > 0 => self.clear()?,
            Some(i) if i > 0 && self.len + size > self.max.min(COMPACT_AT) => self.compact(i),
            _ => {}
        }
        if self.len + size > self.max {
            return Err(format!("full: {} bytes are not in the database yet, the limit is {}", self.len, self.max));
        }
        let file = self.file.as_mut().ok_or("not opened")?;
        let written = file.write_all(&line).and_then(|()| if self.fsync { file.sync_data() } else { Ok(()) });
        match written {
            Ok(()) => {
                for (len, mark) in marks {
                    self.len += len;
                    self.marks.push_back((self.len, mark));
                }
                Ok(())
            }
            Err(e) => {
                let why = format!("not written: {e}");
                self.reset(self.len)?;
                Err(why)
            }
        }
    }

    /// Starts the file over: the database has every line.
    ///
    /// # Errors
    /// It cannot be cut back.
    pub fn clear(&mut self) -> Result<(), String> {
        self.reset(0)?;
        self.marks.clear();
        Ok(())
    }

    /// Drops the first `i` lines, stored, when they are at least half of the
    /// file: the rest is written to a new file that takes the old one's place.
    fn compact(&mut self, i: usize) {
        let start = self.marks[i - 1].0;
        if start * 2 < self.len {
            return;
        }
        match self.rewrite(start) {
            Ok(file) => {
                self.file = Some(file);
                self.len -= start;
                self.marks.drain(..i);
                for (end, _) in &mut self.marks {
                    *end -= start;
                }
            }
            Err(e) => warn!(path = %self.path.display(), error = %e, "journal: stored lines not cut off"),
        }
    }

    fn rewrite(&self, start: u64) -> io::Result<File> {
        let regular = self.file.as_ref().and_then(|f| f.metadata().ok()).is_some_and(|m| m.is_file());
        if !regular {
            return Err(io::Error::other("not a regular file"));
        }
        let bytes = std::fs::read(&self.path)?;
        let range = usize::try_from(start).ok().zip(usize::try_from(self.len).ok());
        let tail = range.and_then(|(a, b)| bytes.get(a..b)).ok_or_else(|| io::Error::other("shorter than written"))?;
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let mut out = File::create(&tmp)?;
        out.write_all(tail)?;
        if self.fsync {
            out.sync_data()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        // `out` is the journal now, at its end.
        Ok(out)
    }

    /// Cuts the file back to `len` bytes.
    fn reset(&mut self, len: u64) -> Result<(), String> {
        let Some(file) = self.file.as_mut() else { return Err("not opened".into()) };
        // A character device (a test's `/dev/full`) has no length.
        let regular = file.metadata().is_ok_and(|m| m.is_file());
        let cut = if regular { file.set_len(len) } else { Ok(()) };
        match cut.and_then(|()| file.seek(SeekFrom::Start(len))) {
            Ok(_) => {
                self.len = len;
                Ok(())
            }
            Err(e) => {
                let why = format!("cannot be cut back: {e}");
                error!(path = %self.path.display(), error = %e, "journal given up: new orders are refused until a restart");
                self.broken = Some(why.clone());
                Err(why)
            }
        }
    }
}

// ---------------------------------------------------------------- start

/// The journal an unclean stop may have left, as [`MARKER`] says.
async fn last_marker(pool: &PgPool, instance: &str) -> Result<Option<(PathBuf, bool)>, sqlx::Error> {
    let detail: Option<String> = sqlx::query_scalar(
        "SELECT detail::text FROM st_events WHERE instance = $1 AND kind = $2 ORDER BY ts DESC, id DESC LIMIT 1",
    )
    .bind(instance)
    .bind(MARKER)
    .fetch_optional(pool)
    .await?;
    let detail: Option<Value> = detail.and_then(|d| serde_json::from_str(&d).ok());
    Ok(detail.and_then(|d| Some((PathBuf::from(d.get("path")?.as_str()?), d.get("open")?.as_bool()?))))
}

fn marker(path: &Path, open: bool) -> Value {
    json!({ "path": path.to_string_lossy(), "open": open })
}

async fn mark(db: &Db, instance: &str, path: &Path, open: bool) -> Result<(), sqlx::Error> {
    let row =
        EventRow { instance: Some(instance.to_owned()), generation: None, ts: Utc::now(), kind: MARKER.into(), detail: marker(path, open) };
    let mut tx = db.begin().await?;
    store::log_event(&mut *tx, &row).await?;
    tx.commit().await
}

/// Stores what a journal of `instance` holds and the database may lack: the
/// one of `configured` (the `journal:` of this start) and one an unclean stop
/// left elsewhere (J-01); returns the client ids of the orders added. Run
/// before the restore loads the account.
///
/// `Ok(Err(reason))`: the start must stop, the journal and the database
/// disagree or the journal cannot be read.
///
/// # Errors
/// On any database error.
pub async fn recover(db: impl Into<Db>, configured: Option<&Path>, instance: &str) -> Result<Result<Vec<String>, String>, sqlx::Error> {
    let db = &db.into();
    let last = last_marker(db.pool(), instance).await?;
    let mut added = Vec::new();
    if let Some((left, true)) = &last {
        if configured != Some(left.as_path()) {
            if !left.parent().is_some_and(Path::is_dir) {
                return Ok(Err(format!(
                    "journal: {} of an unclean stop cannot be read, its directory is missing: mount it, or set journal.dir to it",
                    left.display()
                )));
            }
            match replay(db, left, instance).await? {
                Ok(ids) => added.extend(ids),
                Err(why) => return Ok(Err(why)),
            }
            // Stored now; its lines must not come back over newer results.
            match OpenOptions::new().write(true).truncate(true).open(left) {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Ok(Err(format!("journal: {} not emptied: {e}", left.display()))),
            }
            mark(db, instance, left, false).await?;
        }
    }
    if let Some(path) = configured {
        match replay(db, path, instance).await? {
            Ok(ids) => added.extend(ids),
            Err(why) => return Ok(Err(why)),
        }
        if last.as_ref().is_none_or(|(p, open)| !(*open && p == path)) {
            mark(db, instance, path, true).await?;
        }
    }
    Ok(Ok(added))
}

/// Stores the lines of one journal: the orders, then the results in order.
async fn replay(db: &Db, path: &Path, instance: &str) -> Result<Result<Vec<String>, String>, sqlx::Error> {
    let contents = match read(path) {
        Ok(c) => c,
        Err(why) => return Ok(Err(format!("journal: {why}"))),
    };
    if contents.torn {
        warn!(instance, path = %path.display(), "journal: the last line is cut off; its append never returned, so it was never acknowledged");
    }
    let account = store::account_id(instance);
    let mut added = Vec::new();
    for entry in &contents.entries {
        if entry.instance != instance {
            return Ok(Err(format!("journal: {} holds a line of {}", path.display(), entry.instance)));
        }
        match store::write_intents_again(db, &account, &entry.orders, entry.at).await {
            Ok(ids) => added.extend(ids),
            Err(IntentError::ReusedClientId(ids)) => {
                return Ok(Err(format!("journal and database disagree on the request of {}", ids.join(", "))));
            }
            Err(IntentError::Db(e)) => return Err(e),
            Err(IntentError::Journal(why)) => return Ok(Err(why)),
        }
    }
    if !added.is_empty() {
        info!(instance, orders = added.len(), "journal: orders the database did not have are stored now");
    }
    // Every row is there now, so each result comes after the row of its
    // orders, as when it was taken.
    let known = read_stored(path);
    let mut stored = 0;
    for outcome in &contents.results {
        if outcome.instance != instance {
            return Ok(Err(format!("journal: {} holds a line of {}", path.display(), outcome.instance)));
        }
        if known.is_some_and(|(generation, n)| outcome.generation == generation && outcome.n <= n) {
            continue;
        }
        // Maybe stored right before the stop: `retry` never stores it twice.
        PgStorage::new(db, instance, outcome.generation).try_save(&outcome.write, true).await?;
        stored += 1;
    }
    if stored > 0 {
        info!(instance, results = stored, "journal: results the database may not have had are stored now");
    }
    Ok(Ok(added))
}

// ---------------------------------------------------------------- storage

/// Where the background task stores the intents.
#[async_trait]
pub trait IntentSink: Send + Sync {
    /// `retry`: an earlier attempt failed but may have been committed.
    async fn store(&self, orders: &[OrderRequest], at: DateTime<Utc>, retry: bool) -> Result<(), IntentError>;

    /// Whether nothing can be stored right now, known without asking the
    /// database: this process does not hold the host lock (F3-38).
    fn is_shut(&self) -> bool {
        false
    }
}

/// [`IntentSink`] in `tm_orders` of `st:<instance>`.
#[derive(Debug, Clone)]
pub struct PgSink {
    db: Db,
    account: String,
}

impl PgSink {
    #[must_use]
    pub fn new(db: impl Into<Db>, instance: &str) -> Self {
        Self { db: db.into(), account: store::account_id(instance) }
    }
}

#[async_trait]
impl IntentSink for PgSink {
    async fn store(&self, orders: &[OrderRequest], at: DateTime<Utc>, retry: bool) -> Result<(), IntentError> {
        if retry {
            store::write_intents_again(&self.db, &self.account, orders, at).await.map(|_| ())
        } else {
            store::write_intents(&self.db, &self.account, orders, at).await
        }
    }

    fn is_shut(&self) -> bool {
        !self.db.is_open()
    }
}

#[derive(Debug)]
struct Batch {
    seq: u64,
    orders: Vec<OrderRequest>,
    at: DateTime<Utc>,
}

type Fault = Arc<Mutex<Option<String>>>;
/// Client ids the database holds with another request (J-04).
type Foreign = Arc<Mutex<BTreeSet<String>>>;

fn read_fault(fault: &Fault) -> Option<String> {
    fault.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn set_fault(fault: &Fault, why: Option<String>) -> Option<String> {
    std::mem::replace(&mut *fault.lock().unwrap_or_else(PoisonError::into_inner), why)
}

/// One result for the results writer.
#[derive(Debug)]
struct Job {
    /// Number of this result, counted from 1.
    n: u64,
    /// Journal line it waits for (0: none).
    line: u64,
    write: Write,
    retry: bool,
}

/// [`Storage`] whose write-ahead is the journal. Results are journaled and
/// handed to a background writer that stores them in order, each after the
/// row of its orders (LAT-09d, LAT-09e), so no database commit runs on the
/// runner's loop.
pub struct JournalStorage {
    journal: Journal,
    instance: String,
    generation: u64,
    /// Lines appended.
    seq: u64,
    /// Line of each order appended since the database last had every line;
    /// an order not here is in a stored line (LAT-09c).
    lines: BTreeMap<String, u64>,
    tx: mpsc::UnboundedSender<Batch>,
    sink: Arc<dyn IntentSink>,
    /// Lines stored by the background task.
    stored: watch::Receiver<u64>,
    fault: Fault,
    task: JoinHandle<()>,
    results: mpsc::UnboundedSender<Job>,
    /// Results handed over.
    queued: u64,
    /// Results the results writer stored.
    done: watch::Receiver<u64>,
    /// Why results are not stored right now; new orders wait for them.
    outage: Fault,
    writer: JoinHandle<()>,
    /// The last result did not fit in the file (warned once).
    unjournaled: bool,
    /// Newest result the file did not take (0: it has every one).
    missing: u64,
}

impl JournalStorage {
    /// Starts the background tasks: call inside a Tokio runtime. `inner`
    /// stores the results.
    #[must_use]
    pub fn new(journal: Journal, inner: Box<dyn Storage>, sink: Arc<dyn IntentSink>, instance: &str, generation: u64) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let (lines_done, stored) = watch::channel(0);
        let fault = Fault::default();
        let foreign = Foreign::default();
        let task = tokio::spawn(intents(rx, Arc::clone(&sink), lines_done, Arc::clone(&fault), Arc::clone(&foreign), instance.to_owned()));
        let (results, jobs) = mpsc::unbounded_channel();
        let (results_done, done) = watch::channel(0);
        let outage = Fault::default();
        let writer = tokio::spawn(results_writer(
            Writer {
                inner,
                lines: stored.clone(),
                done: results_done,
                outage: Arc::clone(&outage),
                foreign,
                mark: StoredMark::open(journal.path()),
                generation,
                instance: instance.to_owned(),
            },
            jobs,
        ));
        Self {
            journal,
            instance: instance.to_owned(),
            generation,
            seq: 0,
            lines: BTreeMap::new(),
            tx,
            sink,
            stored,
            fault,
            task,
            results,
            queued: 0,
            done,
            outage,
            writer,
            unjournaled: false,
            missing: 0,
        }
    }

    /// The line a result must wait for: the newest line of the orders it
    /// updates, so a slow later line does not hold it (LAT-09c). Results of
    /// unknown shape wait for every line.
    fn line_of(&self, write: &Write) -> u64 {
        let ids: Vec<&str> = match write {
            Write::Exec { events, .. } => events.iter().map(|e| e.client_id.as_str()).collect(),
            Write::Reject { client_id, .. } => vec![client_id.as_str()],
            _ => Vec::new(),
        };
        if ids.is_empty() {
            return self.seq;
        }
        ids.iter().filter_map(|id| self.lines.get(*id).copied()).max().unwrap_or(0)
    }

    fn fault(&self) -> Option<String> {
        read_fault(&self.fault)
    }

    /// Why results are not stored right now.
    fn outage(&self) -> Option<String> {
        read_fault(&self.outage)
    }

    /// Results handed over and not stored yet.
    fn pending(&self) -> u64 {
        self.queued - *self.done.borrow()
    }

    /// What the database has of the file.
    fn have(&self) -> Have {
        Have(*self.stored.borrow(), *self.done.borrow())
    }

    /// Results the file did not take are stored all the same, only not
    /// crash-safe (as before LAT-09e): a journal that takes nothing must not
    /// stop the results too.
    fn not_journaled(&mut self, e: &str) {
        self.missing = self.queued;
        if !std::mem::replace(&mut self.unjournaled, true) {
            warn!(instance = %self.instance, error = %e, "journal: results not journaled, a crash may lose the ones not stored yet");
        }
    }

    /// Hands one result to the writer; returns its number.
    fn hand_over(&mut self, write: Write, retry: bool) -> Result<u64, String> {
        let line = if needs_rows(&write) { self.line_of(&write) } else { 0 };
        let n = self.queued + 1;
        self.results.send(Job { n, line, write, retry }).map_err(|_| "journal: its results writer stopped".to_owned())?;
        self.queued = n;
        Ok(n)
    }
}

impl Drop for JournalStorage {
    /// What is not stored yet stays in the file for the next start.
    fn drop(&mut self) {
        self.task.abort();
        self.writer.abort();
    }
}

async fn intents(
    mut rx: mpsc::UnboundedReceiver<Batch>,
    sink: Arc<dyn IntentSink>,
    done: watch::Sender<u64>,
    fault: Fault,
    foreign: Foreign,
    instance: String,
) {
    while let Some(batch) = rx.recv().await {
        let mut retry = false;
        loop {
            match tokio::time::timeout(DB_TIMEOUT, sink.store(&batch.orders, batch.at, retry)).await {
                Ok(Ok(())) => break,
                Ok(Err(IntentError::ReusedClientId(ids))) => {
                    // Executed already; somebody else's rows stay untouched,
                    // by the results of these orders too (J-04).
                    foreign.lock().unwrap_or_else(PoisonError::into_inner).extend(batch.orders.iter().map(|o| o.client_id.clone()));
                    let why = format!("client id already used in the database: {}", ids.join(", "));
                    error!(instance, why, "journal: new orders are refused until a restart");
                    set_fault(&fault, Some(why));
                    break;
                }
                Ok(Err(e)) if !retry => warn!(instance, error = %e, "journal: orders not stored yet, trying again"),
                Err(_) if !retry => warn!(instance, "journal: orders not stored yet (timeout), trying again"),
                _ => {}
            }
            retry = true;
            tokio::time::sleep(RETRY_EVERY).await;
        }
        if retry {
            info!(instance, seq = batch.seq, "journal: orders stored");
        }
        done.send_replace(batch.seq);
    }
}

/// What the results writer owns.
struct Writer {
    inner: Box<dyn Storage>,
    /// Order lines stored.
    lines: watch::Receiver<u64>,
    done: watch::Sender<u64>,
    outage: Fault,
    foreign: Foreign,
    mark: StoredMark,
    generation: u64,
    instance: String,
}

/// Client ids whose rows a result updates.
fn touched(write: &Write) -> Vec<&str> {
    match write {
        Write::Exec { events, orders, .. } => {
            events.iter().map(|e| e.client_id.as_str()).chain(orders.iter().map(|o| o.req.client_id.as_str())).collect()
        }
        Write::Reject { client_id, .. } => vec![client_id.as_str()],
        _ => Vec::new(),
    }
}

/// Stores the results in the order they came, each after its journal line,
/// trying a failed one again (as a retry) until it is stored.
async fn results_writer(mut w: Writer, mut jobs: mpsc::UnboundedReceiver<Job>) {
    let instance = w.instance.clone();
    while let Some(job) = jobs.recv().await {
        let mut row = tokio::time::timeout(DB_TIMEOUT, w.lines.wait_for(|s| *s >= job.line)).await.map(|r| r.is_ok());
        if row.is_err() {
            // The row of its order is late: as a slow result, new orders wait.
            set_fault(&w.outage, Some("the rows of its orders are not stored yet".into()));
            row = Ok(w.lines.wait_for(|s| *s >= job.line).await.is_ok());
        }
        if row != Ok(true) {
            set_fault(&w.outage, Some("the writer of the orders stopped".into()));
            return;
        }
        let foreign = {
            let foreign = w.foreign.lock().unwrap_or_else(PoisonError::into_inner);
            touched(&job.write).iter().any(|id| foreign.contains(*id))
        };
        if foreign {
            error!(instance, n = job.n, "journal: result of an order whose client id the database holds with another request, not stored");
        } else {
            let mut retry = job.retry;
            loop {
                let why = match tokio::time::timeout(DB_TIMEOUT, w.inner.save(&job.write, retry)).await {
                    Ok(Ok(())) => break,
                    Ok(Err(e)) => e,
                    Err(_) => "timeout".to_owned(),
                };
                if set_fault(&w.outage, Some(why.clone())).is_none() {
                    warn!(instance, error = %why, "journal: results not stored; new orders are refused until they are");
                }
                retry = true;
                tokio::time::sleep(RETRY_EVERY).await;
            }
        }
        if set_fault(&w.outage, None).is_some() {
            info!(instance, "journal: results stored again");
        }
        w.mark.set(w.generation, job.n);
        w.done.send_replace(job.n);
    }
}

/// Results that update order rows.
const fn needs_rows(write: &Write) -> bool {
    matches!(write, Write::Exec { .. } | Write::Reject { .. })
}

#[async_trait]
impl Storage for JournalStorage {
    async fn write_ahead(&mut self, orders: &[OrderRequest], now: DateTime<Utc>) -> Result<(), IntentError> {
        if let Some(why) = self.fault() {
            return Err(IntentError::Journal(why));
        }
        if self.sink.is_shut() {
            return Err(IntentError::Journal("the host lock is not held, nothing can be stored".into()));
        }
        if let Some(why) = self.outage() {
            return Err(IntentError::Journal(format!("results not stored: {why}")));
        }
        let have = self.have();
        let all_lines = have.0 >= self.seq;
        let seq = self.seq + 1;
        let entry = Entry { instance: self.instance.clone(), generation: self.generation, seq, at: now, orders: orders.to_vec() };
        let line = encode(&entry).map_err(IntentError::Journal)?;
        let results = self.journal.staged();
        self.journal.stage(&line, Mark::Intent(seq));
        if let Err(e) = self.journal.commit(have) {
            if results > 0 {
                self.not_journaled(&e);
            }
            return Err(IntentError::Journal(e));
        }
        self.seq = seq;
        if all_lines {
            self.lines.clear();
        }
        self.lines.extend(entry.orders.iter().map(|o| (o.client_id.clone(), seq)));
        // Appended but not executed: the next start stores and closes it.
        self.tx.send(Batch { seq, orders: entry.orders, at: now }).map_err(|_| IntentError::Journal("its writer stopped".into()))
    }

    /// Journals the result (at the next `sync`, or with the next order line)
    /// and hands it to the results writer; refused (and
    /// kept by the runner) while too many wait. While results fail they are
    /// still taken: new orders wait for them in `write_ahead`. A file that
    /// takes no line refuses new orders, not results.
    async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
        let pending = self.pending();
        if pending >= MAX_PENDING as u64 {
            return Err(format!("journal: {pending} results not stored yet"));
        }
        let outcome = Outcome { instance: self.instance.clone(), generation: self.generation, n: self.queued + 1, write: write.clone() };
        let line = encode(&outcome)?;
        // Written with the others of this flush in `sync` (one write(2)).
        self.journal.stage(&line, Mark::Result(outcome.n));
        self.hand_over(outcome.write, retry).map(|_| ())
    }

    fn sync(&mut self) {
        let have = self.have();
        match self.journal.commit(have) {
            Ok(()) => self.unjournaled = false,
            Err(e) => self.not_journaled(&e),
        }
    }

    /// A clean stop: waits for every line to be stored, says so in the
    /// database and starts the file over (J-01).
    async fn settle(&mut self) -> Result<(), String> {
        self.sync();
        let queued = self.queued;
        if self.done.wait_for(|d| *d >= queued).await.is_err() {
            return Err(format!("{} results not stored: {}", self.pending(), self.outage().unwrap_or_else(|| "its writer stopped".into())));
        }
        let seq = self.seq;
        if self.stored.wait_for(|s| *s >= seq).await.is_err() {
            return Err("orders not stored: their writer stopped".into());
        }
        let closed = Write::Event { at: Utc::now(), kind: MARKER.into(), detail: marker(self.journal.path(), false) };
        let n = self.hand_over(closed, false)?;
        if self.done.wait_for(|d| *d >= n).await.is_err() {
            return Err("the end of the journal not stored: its writer stopped".into());
        }
        self.journal.clear()
    }

    fn keeps_unsaved(&self) -> bool {
        self.missing <= *self.done.borrow()
    }
}

/// Storage of one instance of the strategy host: with `journal`, the file of
/// the instance is started over (run [`recover`] first).
#[must_use]
pub fn storage(db: &Db, journal: Option<&JournalCfg>, instance: &str, generation: u64) -> Box<dyn Storage> {
    let pg = PgStorage::new(db, instance, generation);
    let Some(cfg) = journal else { return Box::new(pg) };
    let file = Journal::create(&cfg.path(instance), cfg.max_mb.saturating_mul(1 << 20), cfg.fsync);
    Box::new(JournalStorage::new(file, Box::new(pg), Arc::new(PgSink::new(db, instance)), instance, generation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::testkit;
    use shared_core::market::{OrderKind, Tif};
    use shared_core::types::Side;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("f330-{name}-{}-{}", std::process::id(), Utc::now().timestamp_micros()));
        std::fs::create_dir_all(&dir).unwrap();
        path(&dir, "i")
    }

    fn order(id: &str) -> OrderRequest {
        OrderRequest {
            client_id: id.into(),
            instrument: testkit::instrument().id,
            side: Side::Buy,
            qty: rust_decimal::Decimal::ONE,
            kind: OrderKind::Limit { price: rust_decimal::Decimal::ONE_HUNDRED },
            tif: Tif::Gtc,
            reduce_only: false,
        }
    }

    fn entry(seq: u64) -> Entry {
        Entry { instance: "i".into(), generation: 3, seq, at: testkit::t(seq.try_into().unwrap()), orders: vec![order(&format!("i-3-{seq}"))] }
    }

    #[test]
    fn should_read_back_what_was_appended() {
        let p = scratch("read");
        let mut j = Journal::create(&p, 1 << 20, true);
        j.append(&entry(1), true).unwrap();
        j.append(&entry(2), false).unwrap();
        assert_eq!(read(&p).unwrap(), Contents { entries: vec![entry(1), entry(2)], results: vec![], torn: false });
    }

    #[test]
    fn should_start_over_once_the_database_has_every_line() {
        let p = scratch("over");
        let mut j = Journal::create(&p, 1 << 20, false);
        j.append(&entry(1), true).unwrap();
        j.append(&entry(2), true).unwrap();
        assert_eq!(read(&p).unwrap().entries, vec![entry(2)]);
    }

    #[test]
    fn should_ignore_a_cut_off_last_line_and_refuse_a_broken_one_before_it() {
        let p = scratch("torn");
        let mut j = Journal::create(&p, 1 << 20, false);
        j.append(&entry(1), true).unwrap();
        let mut whole = std::fs::read(&p).unwrap();
        let line = encode(&entry(2)).unwrap();
        std::fs::write(&p, [whole.as_slice(), &line[..line.len() - 5]].concat()).unwrap();
        assert_eq!(read(&p).unwrap(), Contents { entries: vec![entry(1)], results: vec![], torn: true });
        whole[20] ^= 1;
        std::fs::write(&p, [whole.as_slice(), &line].concat()).unwrap();
        assert!(read(&p).unwrap_err().contains("line 1 is broken"));
    }

    #[test]
    fn should_read_no_journal_as_an_empty_one() {
        assert_eq!(read(&scratch("none")).unwrap(), Contents::default());
    }

    #[test]
    fn should_refuse_a_line_over_the_limit_while_the_database_lags() {
        let p = scratch("full");
        let size = encode(&entry(1)).unwrap().len() as u64;
        let mut j = Journal::create(&p, size * 2, false);
        j.append(&entry(1), true).unwrap();
        j.append(&entry(2), false).unwrap();
        let e = j.append(&entry(3), false).unwrap_err();
        assert!(e.starts_with("full"), "{e}");
        // Once the database caught up the file starts over.
        j.append(&entry(3), true).unwrap();
        assert_eq!(read(&p).unwrap().entries, vec![entry(3)]);
    }

    #[test]
    fn should_refuse_every_line_when_the_file_cannot_be_opened() {
        let p = scratch("dir");
        std::fs::create_dir_all(&p).unwrap();
        let mut j = Journal::create(&p, 1 << 20, false);
        assert!(j.append(&entry(1), true).unwrap_err().starts_with("not opened"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn should_refuse_a_line_when_the_disk_is_full() {
        let mut j = Journal::create(Path::new("/dev/full"), 1 << 20, false);
        let e = j.append(&entry(1), true).unwrap_err();
        assert!(e.starts_with("not written"), "{e}");
        assert!(j.is_empty());
    }

    // ------------------------------------------------------------ storage (LAT-09c, LAT-09d)

    /// The database of the results: records what it stored, holds every save
    /// until opened and fails the first `fail` attempts.
    struct Db {
        saved: Arc<Mutex<Vec<(String, bool)>>>,
        open: watch::Receiver<bool>,
        fail: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl Storage for Db {
        async fn write_ahead(&mut self, _orders: &[OrderRequest], _now: DateTime<Utc>) -> Result<(), IntentError> {
            unreachable!("the journal does the write-ahead")
        }

        async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
            use std::sync::atomic::Ordering::SeqCst;
            if self.fail.fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Err("database down".into());
            }
            self.open.clone().wait_for(|o| *o).await.unwrap();
            if matches!(write, Write::Event { kind, .. } if kind == MARKER) {
                return Ok(());
            }
            let name = match write {
                Write::Reject { client_id, .. } => client_id.clone(),
                Write::Event { kind, .. } => kind.clone(),
                other => format!("{other:?}"),
            };
            self.saved.lock().unwrap().push((name, retry));
            Ok(())
        }
    }

    /// Stores the first batch at once and holds every later one until opened.
    struct Slow {
        calls: std::sync::atomic::AtomicUsize,
        open: watch::Receiver<bool>,
    }

    #[async_trait]
    impl IntentSink for Slow {
        async fn store(&self, _orders: &[OrderRequest], _at: DateTime<Utc>, _retry: bool) -> Result<(), IntentError> {
            if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
                self.open.clone().wait_for(|o| *o).await.unwrap();
            }
            Ok(())
        }
    }

    struct Rig {
        js: JournalStorage,
        saved: Arc<Mutex<Vec<(String, bool)>>>,
        /// Opens the database of the results.
        db: watch::Sender<bool>,
        /// Opens the database of the intents after their first line.
        lines: watch::Sender<bool>,
    }

    impl Rig {
        fn new(name: &str, db_open: bool, fail: usize) -> Self {
            let (db, open) = watch::channel(db_open);
            let (lines, lines_open) = watch::channel(false);
            let saved = Arc::new(Mutex::new(Vec::new()));
            let inner = Db { saved: Arc::clone(&saved), open, fail: Arc::new(fail.into()) };
            let sink = Arc::new(Slow { calls: 0.into(), open: lines_open });
            let file = Journal::create(&scratch(name), 1 << 20, false);
            Self { js: JournalStorage::new(file, Box::new(inner), sink, "i", 3), saved, db, lines }
        }

        fn saved(&self) -> Vec<String> {
            self.saved.lock().unwrap().iter().map(|(n, _)| n.clone()).collect()
        }
    }

    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);
    const SHORT: std::time::Duration = std::time::Duration::from_millis(200);

    fn reject(id: &str) -> Write {
        Write::Reject { client_id: id.into(), reason: "test".into(), at: testkit::t(0) }
    }

    fn event(kind: &str) -> Write {
        Write::Event { at: testkit::t(0), kind: kind.into(), detail: serde_json::Value::Null }
    }

    #[tokio::test]
    async fn should_take_results_at_once_while_a_result_commit_is_slow() {
        let mut rig = Rig::new("slow-result", false, 0);
        rig.js.write_ahead(&[order("a")], testkit::t(1)).await.unwrap();
        // The runner hands its results over and goes on; none waits for the database.
        for _ in 0..50 {
            tokio::time::timeout(SHORT, rig.js.save(&reject("a"), false)).await.expect("save waits for the database").unwrap();
        }
        tokio::time::timeout(SHORT, rig.js.write_ahead(&[order("b")], testkit::t(2))).await.unwrap().unwrap();
        assert!(tokio::time::timeout(SHORT, rig.js.settle()).await.is_err(), "nothing is stored yet");
        assert!(rig.saved().is_empty());
        rig.db.send_replace(true);
        // A clean stop also waits for the rows of every order line.
        rig.lines.send_replace(true);
        tokio::time::timeout(PATIENCE, rig.js.settle()).await.expect("stored once the database answers").unwrap();
        assert_eq!(rig.saved().len(), 50);
    }

    #[tokio::test]
    async fn should_store_results_in_order_and_never_before_the_row_of_their_order() {
        let mut rig = Rig::new("order", true, 0);
        rig.js.write_ahead(&[order("a")], testkit::t(1)).await.unwrap();
        rig.js.save(&reject("a"), false).await.unwrap();
        // Line 2 hangs in the database.
        rig.js.write_ahead(&[order("b")], testkit::t(2)).await.unwrap();
        rig.js.save(&reject("a"), false).await.unwrap();
        rig.js.save(&event("x"), false).await.unwrap();
        rig.js.save(&reject("b"), false).await.unwrap();
        rig.js.save(&event("y"), false).await.unwrap();
        tokio::time::sleep(SHORT).await;
        // A result of line 1 does not wait for line 2 (LAT-09c); one of line 2
        // waits for its row (G3), and everything after it waits too: no result
        // overtakes another.
        assert_eq!(rig.saved(), ["a", "a", "x"]);
        assert!(tokio::time::timeout(SHORT, rig.js.settle()).await.is_err());
        rig.lines.send_replace(true);
        tokio::time::timeout(PATIENCE, rig.js.settle()).await.expect("stored once its line is").unwrap();
        assert_eq!(rig.saved(), ["a", "a", "x", "b", "y"]);
    }

    #[tokio::test]
    async fn should_refuse_new_orders_while_results_fail_and_store_them_once_the_database_is_back() {
        let mut rig = Rig::new("outage", true, 1);
        rig.lines.send_replace(true);
        rig.js.write_ahead(&[order("a")], testkit::t(1)).await.unwrap();
        rig.js.save(&reject("a"), false).await.unwrap();
        let until = std::time::Instant::now() + PATIENCE;
        while rig.js.outage().is_none() {
            assert!(std::time::Instant::now() < until, "the failure is never seen");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // As without the journal: no new order while results are not stored.
        let e = rig.js.write_ahead(&[order("b")], testkit::t(2)).await.unwrap_err();
        assert!(matches!(&e, IntentError::Journal(why) if why.contains("results not stored")), "{e}");
        // Results are still taken (LAT-09e: journaled), and stored after it.
        rig.js.save(&event("x"), false).await.unwrap();
        tokio::time::timeout(PATIENCE, rig.js.settle()).await.expect("tried again").unwrap();
        let saved = rig.saved.lock().unwrap().clone();
        assert_eq!(saved[..2], [("a".to_owned(), true), ("x".to_owned(), false)], "stored once, as a retry, in order");
        assert!(rig.js.outage().is_none());
        rig.js.write_ahead(&[order("c")], testkit::t(3)).await.unwrap();
    }

    #[tokio::test]
    async fn should_refuse_results_over_the_limit_of_what_waits() {
        let mut rig = Rig::new("cap", false, 0);
        for _ in 0..MAX_PENDING {
            rig.js.save(&event("x"), false).await.unwrap();
        }
        let e = rig.js.save(&event("x"), false).await.unwrap_err();
        assert!(e.contains("results not stored yet"), "{e}");
        rig.db.send_replace(true);
        tokio::time::timeout(PATIENCE, rig.js.settle()).await.unwrap().unwrap();
        rig.js.save(&event("x"), false).await.unwrap();
    }

    /// F3-37: what a stop without a database may say about the results.
    #[tokio::test]
    async fn should_know_whether_the_file_has_what_the_database_did_not_take() {
        let mut rig = Rig::new("keeps", false, 0);
        rig.js.save(&event("x"), false).await.unwrap();
        assert!(tokio::time::timeout(SHORT, rig.js.settle()).await.is_err());
        let path = rig.js.journal.path().to_owned();
        assert_eq!((rig.js.keeps_unsaved(), read(&path).unwrap().results.len()), (true, 1));
        // A file without room: this result is nowhere until the database has it,
        // also when the file takes the next one.
        rig.js.journal.max = 1;
        rig.js.save(&event("y"), false).await.unwrap();
        assert!(tokio::time::timeout(SHORT, rig.js.settle()).await.is_err());
        rig.js.journal.max = 1 << 20;
        rig.js.save(&event("z"), false).await.unwrap();
        rig.js.sync();
        assert_eq!((rig.js.keeps_unsaved(), read(&path).unwrap().results.len()), (false, 2));
        rig.db.send_replace(true);
        tokio::time::timeout(PATIENCE, rig.js.settle()).await.unwrap().unwrap();
        assert!(rig.js.keeps_unsaved());
    }

    /// The database knows the client ids of the second line with another
    /// request (J-04).
    struct Reused {
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl IntentSink for Reused {
        async fn store(&self, orders: &[OrderRequest], _at: DateTime<Utc>, _retry: bool) -> Result<(), IntentError> {
            if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                return Err(IntentError::ReusedClientId(orders.iter().map(|o| o.client_id.clone()).collect()));
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn should_not_store_the_results_of_orders_whose_client_id_belongs_to_another_request() {
        let (_db, open) = watch::channel(true);
        let saved = Arc::new(Mutex::new(Vec::new()));
        let inner = Db { saved: Arc::clone(&saved), open, fail: Arc::new(0.into()) };
        let file = Journal::create(&scratch("reused"), 1 << 20, false);
        let mut js = JournalStorage::new(file, Box::new(inner), Arc::new(Reused { calls: 0.into() }), "i", 3);
        js.write_ahead(&[order("a")], testkit::t(1)).await.unwrap();
        js.write_ahead(&[order("b")], testkit::t(2)).await.unwrap();
        // "b" executed before the database said its id is somebody else's:
        // its result must not touch that row; the others are stored.
        js.save(&reject("a"), false).await.unwrap();
        js.save(&reject("b"), false).await.unwrap();
        js.save(&event("x"), false).await.unwrap();
        tokio::time::timeout(PATIENCE, js.settle()).await.expect("drains").unwrap();
        let names: Vec<String> = saved.lock().unwrap().iter().map(|(n, _)| n.clone()).collect();
        assert_eq!(names, ["a", "x"]);
        assert!(js.write_ahead(&[order("c")], testkit::t(3)).await.is_err(), "new orders refused until a restart");
    }

    // ------------------------------------------------------------ format (LAT-09e)

    #[test]
    fn should_read_a_journal_written_before_results_were_journaled() {
        // A line exactly as F3-30 / LAT-09d wrote it (the live paper journal).
        let json = r#"{"instance":"i","generation":3,"seq":1,"at":"2026-12-17T06:15:00Z","orders":[]}"#;
        let p = scratch("old");
        std::fs::write(&p, format!("{:016x} {json}\n", checksum(json.as_bytes()))).unwrap();
        let contents = read(&p).unwrap();
        assert_eq!(contents.entries.len(), 1);
        assert_eq!((contents.entries[0].seq, contents.results.len(), contents.torn), (1, 0, false));
    }

    #[test]
    fn should_read_back_results_between_the_order_lines() {
        let p = scratch("results");
        let mut j = Journal::create(&p, 1 << 20, false);
        j.append(&entry(1), true).unwrap();
        let outcome = Outcome { instance: "i".into(), generation: 3, n: 1, write: reject("i-3-1") };
        j.push(&encode(&outcome).unwrap(), Mark::Result(1), Have::NONE).unwrap();
        j.append(&entry(2), false).unwrap();
        let contents = read(&p).unwrap();
        assert_eq!((contents.entries, contents.results), (vec![entry(1), entry(2)], vec![outcome]));
    }

    #[test]
    fn should_cut_off_the_stored_head_of_a_long_file() {
        let p = scratch("compact");
        let size = encode(&entry(1)).unwrap().len() as u64;
        let mut j = Journal::create(&p, size * 4, false);
        for seq in 1..=4 {
            j.append(&entry(seq), false).unwrap();
        }
        // Lines 1-3 stored, 4 not: the head goes, line 4 stays, 5 fits.
        j.push(&encode(&entry(5)).unwrap(), Mark::Intent(5), Have(3, 0)).unwrap();
        assert_eq!(read(&p).unwrap().entries, vec![entry(4), entry(5)]);
        assert_eq!(j.len(), size * 2);
        // Once the database has every line the file starts over.
        j.push(&encode(&entry(6)).unwrap(), Mark::Intent(6), Have(5, 0)).unwrap();
        assert_eq!(read(&p).unwrap().entries, vec![entry(6)]);
    }

    #[tokio::test]
    async fn should_name_the_last_stored_result_and_empty_the_file_at_a_clean_stop() {
        let mut rig = Rig::new("mark", true, 0);
        rig.lines.send_replace(true);
        rig.js.write_ahead(&[order("a")], testkit::t(1)).await.unwrap();
        rig.js.save(&reject("a"), false).await.unwrap();
        rig.js.save(&event("x"), false).await.unwrap();
        rig.js.sync();
        let path = rig.js.journal.path().to_owned();
        let until = std::time::Instant::now() + PATIENCE;
        while read_stored(&path) != Some((3, 2)) {
            assert!(std::time::Instant::now() < until, "{:?}", read_stored(&path));
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(read(&path).unwrap().results.len(), 2, "journaled by the sync");
        tokio::time::timeout(PATIENCE, rig.js.settle()).await.unwrap().unwrap();
        assert_eq!(read(&path).unwrap(), Contents::default());
    }
}
