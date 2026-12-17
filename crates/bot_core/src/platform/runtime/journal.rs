//! Write-ahead journal of order intents (F3-30, guarantee G3).
//!
//! Without it every step waits for one database commit (~5 ms of disk flush)
//! before its orders execute. With it the orders of a step are appended to a
//! local file first, one line per step, and executed; a background task stores
//! them as `pending` rows of `tm_orders`, in order. Results of an order (`Exec`,
//! `Reject`) are stored only after its row, so no update can miss its row.
//!
//! - Durability: an append returns after `write(2)`, so a killed process loses
//!   nothing. With `fsync` it also survives a power loss, at the cost of one
//!   flush per step again.
//! - A journal that cannot take a line (unwritable, disk full, over `max_mb`
//!   with lines the database does not have yet, a client id the database knows
//!   with another request) refuses the new orders of the step. Cancels never
//!   pass through here, so they still work.
//! - Start ([`recover`]): every line goes into `tm_orders` unless its row is
//!   there with the same request; a row with another request stops the start
//!   (G5). A broken last line was never acknowledged, so its orders never ran.
//!   A broken line before the last one stops the start. The restore then closes
//!   the rows that were never acknowledged, as before: no order is sent twice.
//! - The file only holds what the database may not have: once every line is
//!   stored, the next append starts it over.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use shared_core::market::OrderRequest;
use sqlx::PgPool;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use super::host::{PgStorage, Storage, Write};
use super::store::{self, IntentError};

/// Longest wait for one background write.
const DB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// A failed background write is tried again this often.
const RETRY_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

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
    /// Flush every append to the disk.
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

// ---------------------------------------------------------------- lines

/// One step's orders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub instance: String,
    pub generation: u64,
    /// Counted from 1 in each generation.
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub orders: Vec<OrderRequest>,
}

/// FNV-1a, 64 bit: finds a torn or altered line, nothing more.
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// `<16 hex digits of the checksum> <json>\n`.
fn encode(entry: &Entry) -> Result<Vec<u8>, String> {
    let json = serde_json::to_string(entry).map_err(|e| e.to_string())?;
    Ok(format!("{:016x} {json}\n", checksum(json.as_bytes())).into_bytes())
}

fn decode(line: &str) -> Option<Entry> {
    let (sum, json) = line.split_once(' ')?;
    (u64::from_str_radix(sum, 16).ok()? == checksum(json.as_bytes())).then_some(())?;
    serde_json::from_str(json).ok()
}

/// What a journal holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contents {
    pub entries: Vec<Entry>,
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
            Some(entry) if !last => contents.entries.push(entry),
            _ if last => contents.torn = true,
            _ => return Err(format!("{}: line {n} is broken", path.display())),
        }
    }
    Ok(contents)
}

// ---------------------------------------------------------------- file

/// The file of one instance, opened for appends.
#[derive(Debug)]
pub struct Journal {
    file: Option<File>,
    path: PathBuf,
    len: u64,
    max: u64,
    fsync: bool,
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
        Self { file, path: path.to_owned(), len: 0, max: max_bytes, fsync, broken }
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

    /// Appends one line. `stored`: the database has every earlier line, so the
    /// file may start over first.
    ///
    /// # Errors
    /// Nothing was appended (a line cut off by the error is taken back; if that
    /// fails too, the journal takes nothing any more).
    pub fn append(&mut self, entry: &Entry, stored: bool) -> Result<(), String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        let line = encode(entry)?;
        if stored && self.len > 0 {
            self.reset(0)?;
        }
        let size = line.len() as u64;
        if self.len + size > self.max {
            return Err(format!("full: {} bytes are not in the database yet, the limit is {}", self.len, self.max));
        }
        let file = self.file.as_mut().ok_or("not opened")?;
        let written = file.write_all(&line).and_then(|()| if self.fsync { file.sync_data() } else { Ok(()) });
        match written {
            Ok(()) => {
                self.len += size;
                Ok(())
            }
            Err(e) => {
                let why = format!("not written: {e}");
                self.reset(self.len)?;
                Err(why)
            }
        }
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

/// Puts every order of the journal of `instance` into `tm_orders` that is not
/// there; returns their client ids. Run before the restore loads the account.
///
/// `Ok(Err(reason))`: the start must stop, the journal and the database
/// disagree or the journal cannot be read.
///
/// # Errors
/// On any database error.
pub async fn recover(pool: &PgPool, path: &Path, instance: &str) -> Result<Result<Vec<String>, String>, sqlx::Error> {
    let contents = match read(path) {
        Ok(c) => c,
        Err(why) => return Ok(Err(format!("journal: {why}"))),
    };
    if contents.torn {
        warn!(instance, path = %path.display(), "journal: the last line is cut off; its append never returned, so its orders never ran");
    }
    let account = store::account_id(instance);
    let mut added = Vec::new();
    for entry in &contents.entries {
        if entry.instance != instance {
            return Ok(Err(format!("journal: {} holds a line of {}", path.display(), entry.instance)));
        }
        let ids: Vec<String> = entry.orders.iter().map(|o| o.client_id.clone()).collect();
        let before: Vec<String> = sqlx::query_scalar("SELECT client_id FROM tm_orders WHERE account = $1 AND client_id = ANY($2)")
            .bind(&account)
            .bind(&ids)
            .fetch_all(pool)
            .await?;
        match store::write_intents_again(pool, &account, &entry.orders, entry.at).await {
            Ok(()) => added.extend(ids.into_iter().filter(|id| !before.contains(id))),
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
    Ok(Ok(added))
}

// ---------------------------------------------------------------- storage

/// Where the background task stores the intents.
#[async_trait]
pub trait IntentSink: Send + Sync {
    /// `retry`: an earlier attempt failed but may have been committed.
    async fn store(&self, orders: &[OrderRequest], at: DateTime<Utc>, retry: bool) -> Result<(), IntentError>;
}

/// [`IntentSink`] in `tm_orders` of `st:<instance>`.
#[derive(Debug, Clone)]
pub struct PgSink {
    pool: PgPool,
    account: String,
}

impl PgSink {
    #[must_use]
    pub fn new(pool: PgPool, instance: &str) -> Self {
        Self { pool, account: store::account_id(instance) }
    }
}

#[async_trait]
impl IntentSink for PgSink {
    async fn store(&self, orders: &[OrderRequest], at: DateTime<Utc>, retry: bool) -> Result<(), IntentError> {
        if retry {
            store::write_intents_again(&self.pool, &self.account, orders, at).await
        } else {
            store::write_intents(&self.pool, &self.account, orders, at).await
        }
    }
}

#[derive(Debug)]
struct Batch {
    seq: u64,
    orders: Vec<OrderRequest>,
    at: DateTime<Utc>,
}

type Fault = Arc<Mutex<Option<String>>>;

/// [`Storage`] whose write-ahead is the journal; everything else goes to
/// `inner` once the rows it updates are stored.
pub struct JournalStorage {
    journal: Journal,
    inner: Box<dyn Storage>,
    instance: String,
    generation: u64,
    /// Lines appended.
    seq: u64,
    /// Line of each order appended since the database last had every line;
    /// an order not here is in a stored line (LAT-09c).
    lines: BTreeMap<String, u64>,
    tx: mpsc::UnboundedSender<Batch>,
    /// Lines stored by the background task.
    stored: watch::Receiver<u64>,
    fault: Fault,
    task: JoinHandle<()>,
}

impl JournalStorage {
    /// Starts the background task: call inside a Tokio runtime.
    #[must_use]
    pub fn new(journal: Journal, inner: Box<dyn Storage>, sink: Arc<dyn IntentSink>, instance: &str, generation: u64) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let (done, stored) = watch::channel(0);
        let fault = Fault::default();
        let task = tokio::spawn(writer(rx, sink, done, Arc::clone(&fault), instance.to_owned()));
        Self { journal, inner, instance: instance.to_owned(), generation, seq: 0, lines: BTreeMap::new(), tx, stored, fault, task }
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
        self.fault.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for JournalStorage {
    /// What is not stored yet stays in the file for the next start.
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn writer(mut rx: mpsc::UnboundedReceiver<Batch>, sink: Arc<dyn IntentSink>, done: watch::Sender<u64>, fault: Fault, instance: String) {
    while let Some(batch) = rx.recv().await {
        let mut retry = false;
        loop {
            match tokio::time::timeout(DB_TIMEOUT, sink.store(&batch.orders, batch.at, retry)).await {
                Ok(Ok(())) => break,
                Ok(Err(IntentError::ReusedClientId(ids))) => {
                    // Executed already; somebody else's rows stay untouched.
                    let why = format!("client id already used in the database: {}", ids.join(", "));
                    error!(instance, why, "journal: new orders are refused until a restart");
                    *fault.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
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
        let stored = *self.stored.borrow() >= self.seq;
        let seq = self.seq + 1;
        let entry = Entry { instance: self.instance.clone(), generation: self.generation, seq, at: now, orders: orders.to_vec() };
        self.journal.append(&entry, stored).map_err(IntentError::Journal)?;
        self.seq = seq;
        if stored {
            self.lines.clear();
        }
        self.lines.extend(entry.orders.iter().map(|o| (o.client_id.clone(), seq)));
        // Appended but not executed: the next start stores and closes it.
        self.tx.send(Batch { seq, orders: entry.orders, at: now }).map_err(|_| IntentError::Journal("its writer stopped".into()))
    }

    async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
        if needs_rows(write) {
            let seq = self.line_of(write);
            self.stored.wait_for(|s| *s >= seq).await.map_err(|_| "journal: its writer stopped".to_owned())?;
        }
        self.inner.save(write, retry).await
    }
}

/// Storage of one instance of the strategy host: with `journal`, the file of
/// the instance is started over (run [`recover`] first).
#[must_use]
pub fn storage(pool: &PgPool, journal: Option<&JournalCfg>, instance: &str, generation: u64) -> Box<dyn Storage> {
    let pg = PgStorage::new(pool.clone(), instance, generation);
    let Some(cfg) = journal else { return Box::new(pg) };
    let file = Journal::create(&cfg.path(instance), cfg.max_mb.saturating_mul(1 << 20), cfg.fsync);
    Box::new(JournalStorage::new(file, Box::new(pg), Arc::new(PgSink::new(pool.clone(), instance)), instance, generation))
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
        assert_eq!(read(&p).unwrap(), Contents { entries: vec![entry(1), entry(2)], torn: false });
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
        assert_eq!(read(&p).unwrap(), Contents { entries: vec![entry(1)], torn: true });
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

    // ------------------------------------------------------------ storage (LAT-09c)

    /// Takes every result; never asked for a write-ahead.
    struct Mem(Arc<Mutex<Vec<String>>>);

    #[async_trait]
    impl Storage for Mem {
        async fn write_ahead(&mut self, _orders: &[OrderRequest], _now: DateTime<Utc>) -> Result<(), IntentError> {
            unreachable!("the journal does the write-ahead")
        }

        async fn save(&mut self, write: &Write, _retry: bool) -> Result<(), String> {
            if let Write::Reject { client_id, .. } = write {
                self.0.lock().unwrap().push(client_id.clone());
            }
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

    fn reject(id: &str) -> Write {
        Write::Reject { client_id: id.into(), reason: "test".into(), at: testkit::t(0) }
    }

    #[tokio::test]
    async fn should_store_a_result_once_its_own_line_is_stored_while_a_later_line_waits() {
        let (opener, open) = watch::channel(false);
        let saved = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(Slow { calls: 0.into(), open });
        let file = Journal::create(&scratch("own-line"), 1 << 20, false);
        let mut js = JournalStorage::new(file, Box::new(Mem(Arc::clone(&saved))), sink, "i", 3);
        let patience = std::time::Duration::from_secs(5);
        let short = std::time::Duration::from_millis(200);

        js.write_ahead(&[order("a")], testkit::t(1)).await.unwrap();
        tokio::time::timeout(patience, js.save(&reject("a"), false)).await.expect("line 1 is stored at once").unwrap();
        // Line 2 hangs in the database; a result of line 1 must not wait for it.
        js.write_ahead(&[order("b")], testkit::t(2)).await.unwrap();
        tokio::time::timeout(short, js.save(&reject("a"), false)).await.expect("waits only for its own line").unwrap();
        // A result of line 2 still waits for its row (G3).
        assert!(tokio::time::timeout(short, js.save(&reject("b"), false)).await.is_err(), "a result never goes before its row");
        opener.send_replace(true);
        tokio::time::timeout(patience, js.save(&reject("b"), false)).await.expect("stored once its line is").unwrap();
        assert_eq!(*saved.lock().unwrap(), ["a", "a", "b"]);
    }
}
