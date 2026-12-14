//! Capture file of the exact core inputs (live == replay proof).
//!
//! Layout: [`MAGIC`], then records of `u32` little-endian length + msgpack: one
//! [`Header`], then [`Frame`]s. A clean capture ends with [`Frame::End`]; a file
//! cut by a crash simply stops and is readable up to the last whole frame.
//! The header holds everything else the core was built from, so a replay needs
//! neither the database nor today's fee files.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::Path;

use anyhow::{bail, ensure, Context};
use chrono::{DateTime, Duration, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use shared_core::fees::FeeSchedule;
use shared_core::market::Instrument;

use super::config::InstanceCfg;
use super::core::{Denials, Input};
use super::restore::StartState;

/// First bytes of every capture; the digit is the format version.
pub const MAGIC: &[u8; 8] = b"MMCAP-1\n";

/// Larger records can only come from a damaged file.
const MAX_RECORD: u32 = 16 * 1024 * 1024;

/// What the captured core was built from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Header {
    pub instance: InstanceCfg,
    pub generation: u64,
    /// Clock of the core at creation.
    pub created_at: DateTime<Utc>,
    /// Metadata of the configured instruments.
    pub instruments: Vec<Instrument>,
    /// Fee schedules of the venues used.
    pub fees: BTreeMap<String, FeeSchedule>,
    /// Commit of the capturing binary, for people: digests can only be
    /// expected to match with the same code.
    pub git_sha: String,
    /// What the account and the strategy went on from; `None` for a core that
    /// started from nothing, and in the captures of builds before F3-33.
    #[serde(default)]
    pub start: Option<StartState>,
    /// The strategy had seen recorded history before the first frame, which the
    /// file does not hold: such a run cannot be replayed.
    #[serde(default)]
    pub warmed_up: bool,
}

impl Header {
    /// Keeps only the instruments and venues `cfg` uses.
    #[must_use]
    pub fn new(
        cfg: &InstanceCfg,
        generation: u64,
        created_at: DateTime<Utc>,
        mut instruments: Vec<Instrument>,
        mut fees: BTreeMap<String, FeeSchedule>,
        git_sha: &str,
    ) -> Self {
        instruments.retain(|i| cfg.instruments.contains(&i.id));
        fees.retain(|venue, _| cfg.fee_tier.keys().any(|v| v.as_str() == venue));
        let git_sha = git_sha.to_owned();
        Self { instance: cfg.clone(), generation, created_at, instruments, fees, git_sha, start: None, warmed_up: false }
    }
}

/// One thing that happened to the core, in order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Frame {
    /// Argument of `InstanceCore::step`.
    Input(Input),
    /// Argument of `InstanceCore::resume`: `None` = stored, else the error.
    Storage(Option<String>),
    /// Arguments of `InstanceCore::resume_screened`, when the host turned down
    /// an order itself; `error` like [`Self::Storage`].
    Screened { refused: Denials, error: Option<String> },
    /// Clean end, with the digest of the live core after the last frame.
    End { digest: String },
}

/// Bounds of one capture (books are big: expect tens of MB per hour and perp).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub max_bytes: u64,
    pub max_time: Duration,
}

/// Writes one capture file. The caller checks [`Self::is_full`] between steps
/// (never between a step and its storage answer) and then finishes the file.
#[derive(Debug)]
pub struct Capture {
    file: BufWriter<File>,
    bytes: u64,
    caps: Caps,
    started: DateTime<Utc>,
}

impl Capture {
    /// Creates the file (and its directory) and writes the header.
    ///
    /// # Errors
    /// Any file error.
    pub fn create(path: &Path, header: &Header, caps: Caps) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        }
        let file = File::create(path).with_context(|| format!("create {}", path.display()))?;
        let mut out = Self { file: BufWriter::new(file), bytes: 0, caps, started: header.created_at };
        out.file.write_all(MAGIC)?;
        out.record(header)?;
        Ok(out)
    }

    /// `true` once a cap is reached at runtime-clock time `now`.
    #[must_use]
    pub fn is_full(&self, now: DateTime<Utc>) -> bool {
        self.bytes >= self.caps.max_bytes || now - self.started >= self.caps.max_time
    }

    /// Appends one frame.
    ///
    /// # Errors
    /// Any file error; the capture is then incomplete and must be given up.
    pub fn push(&mut self, frame: &Frame) -> anyhow::Result<()> {
        self.record(frame)
    }

    /// Writes the end frame and flushes to disk.
    ///
    /// # Errors
    /// Any file error.
    pub fn finish(mut self, digest: &str) -> anyhow::Result<()> {
        self.record(&Frame::End { digest: digest.to_owned() })?;
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        Ok(())
    }

    fn record<T: Serialize>(&mut self, value: &T) -> anyhow::Result<()> {
        let body = rmp_serde::to_vec_named(value)?;
        let len = u32::try_from(body.len()).ok().filter(|n| *n <= MAX_RECORD).context("capture record too large")?;
        self.file.write_all(&len.to_le_bytes())?;
        self.file.write_all(&body)?;
        self.bytes += u64::from(len) + 4;
        Ok(())
    }
}

/// Frames of an open capture.
#[derive(Debug)]
pub struct Frames(BufReader<File>);

/// Opens a capture and reads its header.
///
/// # Errors
/// Not a capture of this format version, or a file error.
pub fn open(path: &Path) -> anyhow::Result<(Header, Frames)> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut frames = Frames(BufReader::new(file));
    let mut magic = [0; MAGIC.len()];
    let got = frames.0.read_exact(&mut magic);
    ensure!(got.is_ok() && magic == *MAGIC, "{} is not a capture file of this version", path.display());
    let header = frames.record().context("capture header")?.context("capture has no header")?;
    Ok((header, frames))
}

impl Frames {
    /// Next frame; `None` at the end of the file, also inside a cut record.
    ///
    /// # Errors
    /// A damaged record or a file error.
    pub fn next_frame(&mut self) -> anyhow::Result<Option<Frame>> {
        self.record().context("capture frame")
    }

    fn record<T: DeserializeOwned>(&mut self) -> anyhow::Result<Option<T>> {
        let mut len = [0; 4];
        if !self.fill(&mut len)? {
            return Ok(None);
        }
        let len = u32::from_le_bytes(len);
        if len > MAX_RECORD {
            bail!("record of {len} bytes: the file is damaged");
        }
        let mut body = vec![0; len as usize];
        if !self.fill(&mut body)? {
            return Ok(None);
        }
        Ok(Some(rmp_serde::from_slice(&body)?))
    }

    /// `false`: the file ends before `buf` is full.
    fn fill(&mut self, buf: &mut [u8]) -> anyhow::Result<bool> {
        match self.0.read_exact(buf) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}
