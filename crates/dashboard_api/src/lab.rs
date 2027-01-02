//! F4-07 Lab read API (docs/plan.md Phase F4, BLUEPRINT ADR-P8): the hypothesis
//! registry of migration 025 (`lab_hypotheses`, `lab_runs`, `lab_results`, views
//! `lab_trials` / `lab_trial_counts`) for the `/lab` page. REST only, not part
//! of the WS contract; the TypeScript side is `dashboard/types/lab.ts`.
//!
//! Read only: GET routes only, and every request runs in a `READ ONLY`
//! transaction (repeatable read, 5 s statement timeout), so nothing here can
//! write, whatever the SQL. Writes stay with `python -m lab` (registry, runs,
//! evaluation).
//!
//! JWT (`Authorization: Bearer`, the login token of this API; the trade token
//! of the terminal is refused):
//! - `GET /api/lab/hypotheses?family=&limit=&offset=`: [`LabPageDto`] of
//!   [`LabHypothesisDto`], every registered version, by id, newest version first
//! - `GET /api/lab/leaderboard?limit=&offset=`: [`LabPageDto`] of
//!   [`LabBoardRowDto`], one row per evaluated version (`lab_results`), by
//!   verdict (`evidence`, `no evidence`, `negative`, other) then `metrics.dsr`
//!   descending; `metrics` without `oos_equity` / `sample_trades`
//! - `GET /api/lab/hypotheses/{id}?version=&limit=&offset=`:
//!   [`LabHypothesisDetailDto`] of one version (default: the latest): spec,
//!   versions, result, OOS equity and sample trades (from `lab_results.metrics`),
//!   folds and a page of runs (`limit` / `offset` page the runs, newest first)
//! - `GET /api/lab/scans?limit=&offset=`: [`LabPageDto`] of
//!   [`LabHypothesisDto`], the evaluated hypotheses of kind `scan`, newest
//!   scan first (so `limit=1` is the latest one)
//! - `GET /api/lab/scans/{id}?version=&interval=&limit=&offset=`:
//!   [`LabScanDto`] of one scan (default: the latest evaluated version): family
//!   size, window and a page of candidate pairs, lowest `q` first. A scan only
//!   nominates pairs, its verdict is never `evidence`
//!
//! `limit` is clamped to 1..=[`MAX_LIMIT`], default [`DEFAULT_LIMIT`];
//! `offset` below 0 counts as 0. Trial counts come from `lab_trial_counts` at
//! request time: all statuses count, folds and re-runs of the same params are
//! one trial (migration 025).
//!
//! Before migration 025 reached the database the lists are empty and a detail
//! is 404: an empty board is `[]`, never an error. Refusals answer
//! [`LabErrorDto`] `{error, message}`, except the Host / Origin guard (403, no
//! body):
//!
//! | status | `error` | |
//! |---|---|---|
//! | 400 | `bad_request` | query not understood (`limit`, `offset`, `version` must be integers) |
//! | 401 | `unauthorized` | no valid login token |
//! | 404 | `unknown_hypothesis` | no such id, or no such version of it; for a scan also: not a scan, or not evaluated |
//! | 503 | `database` | no database, or it did not answer; try again |
//!
//! Keys of `lab_results.metrics` that the API reads (written by `python -m lab
//! eval`, F4-06): `dsr` (number, board order), `oos_equity` and
//! `sample_trades` (arrays, moved out of `metrics` into the detail). Everything
//! else is passed through as stored; `dashboard/types/lab.ts` lists the keys
//! the page expects.

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};
use tracing::warn;

use crate::rest_handlers::require_jwt;
use crate::ApiDeps;

pub const DEFAULT_LIMIT: i64 = 100;
pub const MAX_LIMIT: i64 = 1_000;
/// Same rule as the `lab_hypotheses.id` check of migration 025, plus a length cap.
const MAX_ID_LEN: usize = 128;
/// `undefined_table`: migration 025 has not reached this database yet.
const UNDEFINED_TABLE: &str = "42P01";

// ---------------------------------------------------------------- DTOs

/// One page of a list. `total` counts every item of the list, not only this page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabPageDto<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

impl<T> LabPageDto<T> {
    #[must_use]
    pub const fn empty(limit: i64, offset: i64) -> Self {
        Self { items: Vec::new(), total: 0, limit, offset }
    }
}

/// True number of trials (distinct parameter sets ever run, any status) at
/// request time: of this hypothesis version, of its family, of the whole lab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabTrialsDto {
    pub hypothesis: i64,
    pub family: i64,
    pub global: i64,
}

/// One registered hypothesis version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabHypothesisDto {
    pub id: String,
    pub version: i32,
    pub family: String,
    /// `spec.kind` (`event` | `plugin`); `null` when the spec has none.
    pub kind: Option<String>,
    pub statement: String,
    pub objective: String,
    pub spec_hash: String,
    /// RFC 3339 registration time.
    pub created_at: String,
    /// Has runs: the database refuses any change of this version.
    pub frozen: bool,
    /// Runs of this version, every status.
    pub runs: i64,
    pub trials: LabTrialsDto,
    /// Latest evaluation, `null` before the first one.
    pub evaluated_at: Option<String>,
    pub verdict: Option<String>,
}

/// One evaluated hypothesis version on the leaderboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabBoardRowDto {
    pub id: String,
    pub version: i32,
    pub family: String,
    pub kind: Option<String>,
    pub statement: String,
    pub created_at: String,
    pub evaluated_at: String,
    pub verdict: Option<String>,
    /// Trials now (may have grown since the evaluation).
    pub trials: LabTrialsDto,
    /// Trials of this version when it was evaluated (`lab_results.trials`).
    pub trials_at_eval: i64,
    /// `lab_results.metrics` as stored, without `oos_equity` / `sample_trades`.
    pub metrics: Value,
}

/// Latest evaluation of one version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabResultDto {
    pub evaluated_at: String,
    pub trials: i64,
    pub verdict: Option<String>,
    /// As stored, without `oos_equity` / `sample_trades` (they are fields of the detail).
    pub metrics: Value,
}

/// Runs of one fold (`null` = runs without a fold, e.g. a whole-window run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabFoldDto {
    pub fold: Option<i32>,
    pub window_start: Option<String>,
    pub window_end: Option<String>,
    pub runs: i64,
    pub ok_runs: i64,
    /// Distinct parameter sets run in this fold.
    pub params: i64,
}

/// One row of `lab_runs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabRunDto {
    pub id: i64,
    pub params_hash: String,
    pub params: Value,
    pub fold: Option<i32>,
    pub window_start: Option<String>,
    pub window_end: Option<String>,
    pub engine: String,
    pub build_commit: Option<String>,
    pub config_hash: Option<String>,
    pub digest: Option<String>,
    /// `ok` | `failed` | `aborted`.
    pub status: String,
    pub metrics: Value,
    pub output_path: Option<String>,
    pub created_at: String,
}

/// One hypothesis version with everything the `/lab/[id]` page shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabHypothesisDetailDto {
    pub hypothesis: LabHypothesisDto,
    /// Every registered version of this id, ascending.
    pub versions: Vec<i32>,
    pub data_spec: Value,
    pub grid: Value,
    pub exposure: Value,
    /// The whole registered document (`spec_hash` is its hash).
    pub spec: Value,
    pub result: Option<LabResultDto>,
    /// `lab_results.metrics.oos_equity`, `null` when absent.
    pub oos_equity: Value,
    /// `lab_results.metrics.sample_trades`, `null` when absent.
    pub sample_trades: Value,
    /// By fold, `null` first.
    pub folds: Vec<LabFoldDto>,
    /// Newest first; paged by `limit` / `offset`.
    pub runs: LabPageDto<LabRunDto>,
}

/// One candidate pair of a scan: the latest stored run of `{pair, interval}`
/// (contract C7). The numbers are `null` for a pair that could not be computed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabScanRowDto {
    pub pair: String,
    pub interval: String,
    /// `ok` | `failed`; a failed pair still counts as a trial.
    pub status: String,
    pub p: Option<f64>,
    /// Benjamini-Hochberg q over every pair of the interval.
    pub q: Option<f64>,
    pub beta: Option<f64>,
    pub half_life_bars: Option<f64>,
    pub hurst: Option<f64>,
    pub net_edge_bps: Option<f64>,
    pub n_bars: Option<i64>,
    /// Why a failed pair was not computed.
    pub error: Option<String>,
}

/// One scan: its header and a page of candidate pairs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabScanDto {
    pub id: String,
    pub version: i32,
    pub family: String,
    pub statement: String,
    pub evaluated_at: String,
    pub verdict: Option<String>,
    /// Pairs tested per interval, n (n - 1) / 2.
    pub family_size: Option<i64>,
    pub window_start: Option<String>,
    pub window_end: Option<String>,
    /// Bar intervals of the registered grid.
    pub intervals: Vec<String>,
    /// Stored candidates: pairs x intervals.
    pub candidates: Option<i64>,
    pub failed: Option<i64>,
    /// Lowest `q` first, failed pairs last; filtered by `interval` when asked.
    pub rows: LabPageDto<LabScanRowDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabErrorDto {
    /// Stable code, see the table at the top.
    pub error: String,
    pub message: String,
}

// ---------------------------------------------------------------- errors

#[derive(Debug)]
enum LabError {
    Unauthorized,
    BadRequest,
    UnknownHypothesis,
    NoDatabase,
    /// Migration 025 has not reached the database.
    NotMigrated,
    Database(sqlx::Error),
}

type LabResult<T> = Result<T, LabError>;

impl From<sqlx::Error> for LabError {
    fn from(err: sqlx::Error) -> Self {
        let missing = matches!(&err, sqlx::Error::Database(db) if db.code().as_deref() == Some(UNDEFINED_TABLE));
        if missing {
            Self::NotMigrated
        } else {
            Self::Database(err)
        }
    }
}

impl IntoResponse for LabError {
    fn into_response(self) -> Response {
        let (status, error, message) = match self {
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized", "log in first"),
            Self::BadRequest => (StatusCode::BAD_REQUEST, "bad_request", "limit, offset and version must be integers"),
            Self::UnknownHypothesis | Self::NotMigrated => {
                (StatusCode::NOT_FOUND, "unknown_hypothesis", "no hypothesis with this id and version is registered")
            }
            Self::NoDatabase => (StatusCode::SERVICE_UNAVAILABLE, "database", "this API runs without a database"),
            Self::Database(err) => {
                warn!(error = %err, "lab api: database");
                (StatusCode::SERVICE_UNAVAILABLE, "database", "the database did not answer, try again")
            }
        };
        (status, Json(LabErrorDto { error: error.into(), message: message.into() })).into_response()
    }
}

fn reply<T: Serialize>(result: LabResult<T>) -> Response {
    result.map_or_else(IntoResponse::into_response, |v| Json(v).into_response())
}

/// A list on a database without the lab tables is an empty list.
fn or_empty<T>(result: LabResult<LabPageDto<T>>, limit: i64, offset: i64) -> LabResult<LabPageDto<T>> {
    match result {
        Err(LabError::NotMigrated) => Ok(LabPageDto::empty(limit, offset)),
        other => other,
    }
}

// ---------------------------------------------------------------- request

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LabQuery {
    limit: Option<i64>,
    offset: Option<i64>,
    family: Option<String>,
    version: Option<i32>,
    interval: Option<String>,
}

impl LabQuery {
    fn limit(&self) -> i64 {
        self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
    }

    fn offset(&self) -> i64 {
        self.offset.unwrap_or(0).max(0)
    }

    fn family(&self) -> Option<&str> {
        self.family.as_deref().map(str::trim).filter(|f| !f.is_empty())
    }

    fn interval(&self) -> Option<&str> {
        self.interval.as_deref().map(str::trim).filter(|i| !i.is_empty())
    }
}

/// Token first, then the query, then the database.
fn admit(
    deps: &ApiDeps,
    headers: &HeaderMap,
    query: Result<Query<LabQuery>, QueryRejection>,
) -> LabResult<(LabQuery, PgPool)> {
    require_jwt(deps, headers).map_err(|_| LabError::Unauthorized)?;
    let Ok(Query(query)) = query else { return Err(LabError::BadRequest) };
    let pool = deps.db.clone().ok_or(LabError::NoDatabase)?;
    Ok((query, pool))
}

/// `lab_hypotheses.id` as migration 025 allows it.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    (1..=MAX_ID_LEN).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// One consistent, read-only snapshot per request.
async fn read_only(pool: &PgPool) -> LabResult<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    sqlx::query("SET LOCAL statement_timeout = '5s'").execute(&mut *tx).await?;
    Ok(tx)
}

// ---------------------------------------------------------------- rows

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339()
}

fn ts_opt(t: Option<DateTime<Utc>>) -> Option<String> {
    t.map(ts)
}

/// A JSONB column selected as `::text`; `null` when absent or not JSON.
fn json(raw: Option<String>) -> Value {
    raw.map_or(Value::Null, |s| {
        serde_json::from_str(&s).unwrap_or_else(|err| {
            warn!(error = %err, "lab api: stored JSON does not parse");
            Value::Null
        })
    })
}

/// Columns of [`LabHypothesisDto`], from `lab_hypotheses h` joined as in [`SUMMARY_FROM`].
const SUMMARY_COLS: &str = "h.id, h.version, h.family, h.spec ->> 'kind' AS kind, h.statement, h.objective, h.spec_hash, \
     h.created_at, \
     (SELECT count(*) FROM lab_runs r WHERE r.hypothesis_id = h.id AND r.hypothesis_version = h.version) AS runs, \
     COALESCE(th.trials, 0) AS trials_hypothesis, COALESCE(tf.trials, 0) AS trials_family, \
     COALESCE((SELECT g.trials FROM lab_trial_counts g WHERE g.scope = 'global'), 0) AS trials_global, \
     res.evaluated_at, res.verdict";

const SUMMARY_FROM: &str = "FROM lab_hypotheses h \
     LEFT JOIN lab_trial_counts th ON th.scope = 'hypothesis' AND th.key = h.id || '@v' || h.version \
     LEFT JOIN lab_trial_counts tf ON tf.scope = 'family' AND tf.key = h.family \
     LEFT JOIN lab_results res ON res.hypothesis_id = h.id AND res.hypothesis_version = h.version";

fn trials(r: &PgRow) -> Result<LabTrialsDto, sqlx::Error> {
    Ok(LabTrialsDto {
        hypothesis: r.try_get("trials_hypothesis")?,
        family: r.try_get("trials_family")?,
        global: r.try_get("trials_global")?,
    })
}

fn hypothesis(r: &PgRow) -> Result<LabHypothesisDto, sqlx::Error> {
    let runs: i64 = r.try_get("runs")?;
    Ok(LabHypothesisDto {
        id: r.try_get("id")?,
        version: r.try_get("version")?,
        family: r.try_get("family")?,
        kind: r.try_get("kind")?,
        statement: r.try_get("statement")?,
        objective: r.try_get("objective")?,
        spec_hash: r.try_get("spec_hash")?,
        created_at: ts(r.try_get("created_at")?),
        frozen: runs > 0,
        runs,
        trials: trials(r)?,
        evaluated_at: ts_opt(r.try_get("evaluated_at")?),
        verdict: r.try_get("verdict")?,
    })
}

fn board_row(r: &PgRow) -> Result<LabBoardRowDto, sqlx::Error> {
    Ok(LabBoardRowDto {
        id: r.try_get("id")?,
        version: r.try_get("version")?,
        family: r.try_get("family")?,
        kind: r.try_get("kind")?,
        statement: r.try_get("statement")?,
        created_at: ts(r.try_get("created_at")?),
        evaluated_at: ts(r.try_get("evaluated_at")?),
        verdict: r.try_get("verdict")?,
        trials: trials(r)?,
        trials_at_eval: r.try_get("trials_at_eval")?,
        metrics: json(r.try_get("metrics")?),
    })
}

fn run(r: &PgRow) -> Result<LabRunDto, sqlx::Error> {
    Ok(LabRunDto {
        id: r.try_get("id")?,
        params_hash: r.try_get("params_hash")?,
        params: json(r.try_get("params")?),
        fold: r.try_get("fold")?,
        window_start: ts_opt(r.try_get("window_start")?),
        window_end: ts_opt(r.try_get("window_end")?),
        engine: r.try_get("engine")?,
        build_commit: r.try_get("build_commit")?,
        config_hash: r.try_get("config_hash")?,
        digest: r.try_get("digest")?,
        status: r.try_get("status")?,
        metrics: json(r.try_get("metrics")?),
        output_path: r.try_get("output_path")?,
        created_at: ts(r.try_get("created_at")?),
    })
}

fn fold(r: &PgRow) -> Result<LabFoldDto, sqlx::Error> {
    Ok(LabFoldDto {
        fold: r.try_get("fold")?,
        window_start: ts_opt(r.try_get("window_start")?),
        window_end: ts_opt(r.try_get("window_end")?),
        runs: r.try_get("runs")?,
        ok_runs: r.try_get("ok_runs")?,
        params: r.try_get("params")?,
    })
}

/// Takes `oos_equity` and `sample_trades` out of the stored metrics.
fn split_metrics(mut metrics: Value) -> (Value, Value, Value) {
    let (equity, trades) = match &mut metrics {
        Value::Object(m) => (m.remove("oos_equity"), m.remove("sample_trades")),
        _ => (None, None),
    };
    (metrics, equity.unwrap_or(Value::Null), trades.unwrap_or(Value::Null))
}

// ---------------------------------------------------------------- queries

async fn list_hypotheses(pool: &PgPool, q: &LabQuery) -> LabResult<LabPageDto<LabHypothesisDto>> {
    let (limit, offset, family) = (q.limit(), q.offset(), q.family());
    let mut tx = read_only(pool).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM lab_hypotheses WHERE ($1::text IS NULL OR family = $1)")
        .bind(family)
        .fetch_one(&mut *tx)
        .await?;
    let sql = format!(
        "SELECT {SUMMARY_COLS} {SUMMARY_FROM} WHERE ($1::text IS NULL OR h.family = $1) \
         ORDER BY h.id, h.version DESC LIMIT $2 OFFSET $3"
    );
    let rows = sqlx::query(&sql).bind(family).bind(limit).bind(offset).fetch_all(&mut *tx).await?;
    let items = rows.iter().map(hypothesis).collect::<Result<_, _>>()?;
    Ok(LabPageDto { items, total, limit, offset })
}

async fn board(pool: &PgPool, q: &LabQuery) -> LabResult<LabPageDto<LabBoardRowDto>> {
    let (limit, offset) = (q.limit(), q.offset());
    let mut tx = read_only(pool).await?;
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM lab_results res \
         JOIN lab_hypotheses h ON h.id = res.hypothesis_id AND h.version = res.hypothesis_version",
    )
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query(
        "SELECT h.id, h.version, h.family, h.spec ->> 'kind' AS kind, h.statement, h.created_at, \
                res.evaluated_at, res.verdict, res.trials AS trials_at_eval, \
                (CASE WHEN jsonb_typeof(res.metrics) = 'object' \
                      THEN res.metrics - 'oos_equity' - 'sample_trades' ELSE res.metrics END)::text AS metrics, \
                COALESCE(th.trials, 0) AS trials_hypothesis, COALESCE(tf.trials, 0) AS trials_family, \
                COALESCE((SELECT g.trials FROM lab_trial_counts g WHERE g.scope = 'global'), 0) AS trials_global \
         FROM lab_results res \
         JOIN lab_hypotheses h ON h.id = res.hypothesis_id AND h.version = res.hypothesis_version \
         LEFT JOIN lab_trial_counts th ON th.scope = 'hypothesis' AND th.key = h.id || '@v' || h.version \
         LEFT JOIN lab_trial_counts tf ON tf.scope = 'family' AND tf.key = h.family \
         ORDER BY CASE res.verdict WHEN 'evidence' THEN 0 WHEN 'no evidence' THEN 1 WHEN 'no_evidence' THEN 1 \
                                   WHEN 'negative' THEN 2 ELSE 3 END, \
                  CASE WHEN jsonb_typeof(res.metrics -> 'dsr') = 'number' \
                       THEN (res.metrics ->> 'dsr')::float8 END DESC NULLS LAST, \
                  h.id, h.version DESC \
         LIMIT $1 OFFSET $2",
    )
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    let items = rows.iter().map(board_row).collect::<Result<_, _>>()?;
    Ok(LabPageDto { items, total, limit, offset })
}

async fn detail(pool: &PgPool, id: &str, q: &LabQuery) -> LabResult<LabHypothesisDetailDto> {
    let mut tx = read_only(pool).await?;
    let versions: Vec<i32> = sqlx::query_scalar("SELECT version FROM lab_hypotheses WHERE id = $1 ORDER BY version")
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
    let version = match q.version {
        Some(v) if versions.contains(&v) => v,
        None => *versions.last().ok_or(LabError::UnknownHypothesis)?,
        Some(_) => return Err(LabError::UnknownHypothesis),
    };
    let sql = format!(
        "SELECT {SUMMARY_COLS}, h.data_spec::text AS data_spec, h.grid::text AS grid, h.exposure::text AS exposure, \
                h.spec::text AS spec, res.trials AS result_trials, res.metrics::text AS result_metrics \
         {SUMMARY_FROM} WHERE h.id = $1 AND h.version = $2"
    );
    let row = sqlx::query(&sql)
        .bind(id)
        .bind(version)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(LabError::UnknownHypothesis)?;
    let summary = hypothesis(&row)?;
    let (metrics, oos_equity, sample_trades) = split_metrics(json(row.try_get("result_metrics")?));
    let result = match (&summary.evaluated_at, row.try_get::<Option<i64>, _>("result_trials")?) {
        (Some(evaluated_at), Some(trials)) => Some(LabResultDto {
            evaluated_at: evaluated_at.clone(),
            trials,
            verdict: summary.verdict.clone(),
            metrics,
        }),
        _ => None,
    };
    let folds = sqlx::query(
        "SELECT fold, min(window_start) AS window_start, max(window_end) AS window_end, count(*) AS runs, \
                count(*) FILTER (WHERE status = 'ok') AS ok_runs, count(DISTINCT params_hash) AS params \
         FROM lab_runs WHERE hypothesis_id = $1 AND hypothesis_version = $2 \
         GROUP BY fold ORDER BY fold NULLS FIRST",
    )
    .bind(id)
    .bind(version)
    .fetch_all(&mut *tx)
    .await?
    .iter()
    .map(fold)
    .collect::<Result<Vec<_>, _>>()?;
    let (limit, offset) = (q.limit(), q.offset());
    let runs = sqlx::query(
        "SELECT id, params_hash, params::text AS params, fold, window_start, window_end, engine, build_commit, \
                config_hash, digest, status, metrics::text AS metrics, output_path, created_at \
         FROM lab_runs WHERE hypothesis_id = $1 AND hypothesis_version = $2 \
         ORDER BY id DESC LIMIT $3 OFFSET $4",
    )
    .bind(id)
    .bind(version)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?
    .iter()
    .map(run)
    .collect::<Result<Vec<_>, _>>()?;
    Ok(LabHypothesisDetailDto {
        data_spec: json(row.try_get("data_spec")?),
        grid: json(row.try_get("grid")?),
        exposure: json(row.try_get("exposure")?),
        spec: json(row.try_get("spec")?),
        result,
        oos_equity,
        sample_trades,
        runs: LabPageDto { items: runs, total: summary.runs, limit, offset },
        folds,
        versions,
        hypothesis: summary,
    })
}

// ---------------------------------------------------------------- scans

/// Only evaluated scans: a scan writes its header with its result row.
const SCANS_WHERE: &str = "WHERE h.spec ->> 'kind' = 'scan' AND res.evaluated_at IS NOT NULL";

async fn list_scans(pool: &PgPool, q: &LabQuery) -> LabResult<LabPageDto<LabHypothesisDto>> {
    let (limit, offset) = (q.limit(), q.offset());
    let mut tx = read_only(pool).await?;
    let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) {SUMMARY_FROM} {SCANS_WHERE}"))
        .fetch_one(&mut *tx)
        .await?;
    let sql = format!(
        "SELECT {SUMMARY_COLS} {SUMMARY_FROM} {SCANS_WHERE} \
         ORDER BY res.evaluated_at DESC, h.id, h.version DESC LIMIT $1 OFFSET $2"
    );
    let rows = sqlx::query(&sql).bind(limit).bind(offset).fetch_all(&mut *tx).await?;
    let items = rows.iter().map(hypothesis).collect::<Result<_, _>>()?;
    Ok(LabPageDto { items, total, limit, offset })
}

/// The newest run of every `{pair, interval}` of the stored scan. `lab_runs` is
/// append only, so a repeated scan adds rows; `$3` (the input digest of the
/// result row) keeps the rows and the header of one scan together.
const SCAN_RUNS: &str = "WITH latest AS (\
     SELECT DISTINCT ON (params_hash) params, status, metrics FROM lab_runs \
     WHERE hypothesis_id = $1 AND hypothesis_version = $2 AND ($3::text IS NULL OR digest = $3) \
     ORDER BY params_hash, id DESC)";

fn scan_row(r: &PgRow) -> Result<LabScanRowDto, sqlx::Error> {
    let metrics = json(r.try_get("metrics")?);
    let num = |key: &str| metrics.get(key).and_then(Value::as_f64);
    Ok(LabScanRowDto {
        pair: r.try_get::<Option<String>, _>("pair")?.unwrap_or_default(),
        interval: r.try_get::<Option<String>, _>("interval")?.unwrap_or_default(),
        status: r.try_get("status")?,
        p: num("p"),
        q: num("q"),
        beta: num("beta"),
        half_life_bars: num("half_life_bars"),
        hurst: num("hurst"),
        net_edge_bps: num("net_edge_bps"),
        n_bars: metrics.get("n_bars").and_then(Value::as_i64),
        error: metrics.get("error").and_then(Value::as_str).map(str::to_owned),
    })
}

async fn scan(pool: &PgPool, id: &str, q: &LabQuery) -> LabResult<LabScanDto> {
    let mut tx = read_only(pool).await?;
    let head = sqlx::query(
        "SELECT h.version, h.family, h.statement, (h.spec #> '{grid,axes,interval,values}')::text AS intervals, \
                res.evaluated_at, res.verdict, res.metrics::text AS metrics \
         FROM lab_hypotheses h \
         JOIN lab_results res ON res.hypothesis_id = h.id AND res.hypothesis_version = h.version \
         WHERE h.id = $1 AND h.spec ->> 'kind' = 'scan' AND ($2::int IS NULL OR h.version = $2) \
         ORDER BY h.version DESC LIMIT 1",
    )
    .bind(id)
    .bind(q.version)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(LabError::UnknownHypothesis)?;
    let version: i32 = head.try_get("version")?;
    let meta = json(head.try_get("metrics")?);
    let int = |key: &str| meta.get(key).and_then(Value::as_i64);
    let digest = meta.get("digest").and_then(Value::as_str);
    let window = |i: usize| meta.get("window").and_then(|w| w.get(i)).and_then(Value::as_str).map(str::to_owned);
    let intervals = serde_json::from_value(json(head.try_get("intervals")?)).unwrap_or_default();

    let (limit, offset, interval) = (q.limit(), q.offset(), q.interval());
    let filtered = "FROM latest WHERE ($4::text IS NULL OR params ->> 'interval' = $4)";
    let total: i64 = sqlx::query_scalar(&format!("{SCAN_RUNS} SELECT count(*) {filtered}"))
        .bind(id)
        .bind(version)
        .bind(digest)
        .bind(interval)
        .fetch_one(&mut *tx)
        .await?;
    let sql = format!(
        "{SCAN_RUNS} SELECT params ->> 'pair' AS pair, params ->> 'interval' AS interval, status, \
                metrics::text AS metrics {filtered} \
         ORDER BY CASE WHEN jsonb_typeof(metrics -> 'q') = 'number' THEN (metrics ->> 'q')::float8 END ASC NULLS LAST, \
                  CASE WHEN jsonb_typeof(metrics -> 'p') = 'number' THEN (metrics ->> 'p')::float8 END ASC NULLS LAST, \
                  1, 2 \
         LIMIT $5 OFFSET $6"
    );
    let items = sqlx::query(&sql)
        .bind(id)
        .bind(version)
        .bind(digest)
        .bind(interval)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(scan_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(LabScanDto {
        id: id.to_owned(),
        version,
        family: head.try_get("family")?,
        statement: head.try_get("statement")?,
        evaluated_at: ts(head.try_get("evaluated_at")?),
        verdict: head.try_get("verdict")?,
        family_size: int("family_size"),
        window_start: window(0),
        window_end: window(1),
        intervals,
        candidates: int("candidates"),
        failed: int("failed"),
        rows: LabPageDto { items, total, limit, offset },
    })
}

// ---------------------------------------------------------------- handlers

async fn hypotheses_handler(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    query: Result<Query<LabQuery>, QueryRejection>,
) -> Response {
    let result = match admit(&deps, &headers, query) {
        Ok((q, pool)) => or_empty(list_hypotheses(&pool, &q).await, q.limit(), q.offset()),
        Err(refusal) => Err(refusal),
    };
    reply(result)
}

async fn leaderboard_handler(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    query: Result<Query<LabQuery>, QueryRejection>,
) -> Response {
    let result = match admit(&deps, &headers, query) {
        Ok((q, pool)) => or_empty(board(&pool, &q).await, q.limit(), q.offset()),
        Err(refusal) => Err(refusal),
    };
    reply(result)
}

async fn detail_handler(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: Result<Query<LabQuery>, QueryRejection>,
) -> Response {
    let result = match admit(&deps, &headers, query) {
        Ok(_) if !valid_id(&id) => Err(LabError::UnknownHypothesis),
        Ok((q, pool)) => detail(&pool, &id, &q).await,
        Err(refusal) => Err(refusal),
    };
    reply(result)
}

async fn scans_handler(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    query: Result<Query<LabQuery>, QueryRejection>,
) -> Response {
    let result = match admit(&deps, &headers, query) {
        Ok((q, pool)) => or_empty(list_scans(&pool, &q).await, q.limit(), q.offset()),
        Err(refusal) => Err(refusal),
    };
    reply(result)
}

async fn scan_handler(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: Result<Query<LabQuery>, QueryRejection>,
) -> Response {
    let result = match admit(&deps, &headers, query) {
        Ok(_) if !valid_id(&id) => Err(LabError::UnknownHypothesis),
        Ok((q, pool)) => scan(&pool, &id, &q).await,
        Err(refusal) => Err(refusal),
    };
    reply(result)
}

/// The lab routes, merged into [`crate::router`] (GET only: read only).
pub fn routes() -> Router<Arc<ApiDeps>> {
    Router::new()
        .route("/api/lab/hypotheses", get(hypotheses_handler))
        .route("/api/lab/hypotheses/{id}", get(detail_handler))
        .route("/api/lab/leaderboard", get(leaderboard_handler))
        .route("/api/lab/scans", get(scans_handler))
        .route("/api/lab/scans/{id}", get(scan_handler))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ids_follow_the_migration_check() {
        for ok in ["H01", "h01_v2", "grid.wide-1", &"a".repeat(MAX_ID_LEN)] {
            assert!(valid_id(ok), "{ok:?}");
        }
        for bad in ["", "H 01", "../x", "H01;", "a/b", &"a".repeat(MAX_ID_LEN + 1)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn limit_and_offset_are_clamped() {
        let q = LabQuery::default();
        assert_eq!((q.limit(), q.offset()), (DEFAULT_LIMIT, 0));
        let q = LabQuery { limit: Some(0), offset: Some(-5), ..LabQuery::default() };
        assert_eq!((q.limit(), q.offset()), (1, 0));
        let q = LabQuery { limit: Some(1_000_000), offset: Some(7), ..LabQuery::default() };
        assert_eq!((q.limit(), q.offset()), (MAX_LIMIT, 7));
        let q = LabQuery { family: Some("  ".into()), ..LabQuery::default() };
        assert_eq!(q.family(), None);
    }

    #[test]
    fn equity_and_trades_leave_the_metrics() {
        let (m, e, t) = split_metrics(json!({"dsr": 0.5, "oos_equity": [1], "sample_trades": [2]}));
        assert_eq!((m, e, t), (json!({"dsr": 0.5}), json!([1]), json!([2])));
        let (m, e, t) = split_metrics(json!({"dsr": 0.5}));
        assert_eq!((m, e, t), (json!({"dsr": 0.5}), Value::Null, Value::Null));
        let (m, e, t) = split_metrics(Value::Null);
        assert_eq!((m, e, t), (Value::Null, Value::Null, Value::Null));
    }

    #[test]
    fn stored_json_that_does_not_parse_is_null() {
        assert_eq!(json(Some("{\"a\":1}".into())), json!({"a": 1}));
        assert_eq!(json(Some("not json".into())), Value::Null);
        assert_eq!(json(None), Value::Null);
    }
}

