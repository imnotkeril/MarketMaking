/**
 * Lab read API (F4-07): `GET /api/lab/*` of `dashboard_api` (the bot API, :8080).
 * REST only, not part of the WS contract in `index.ts`.
 *
 * Mirror of `crates/dashboard_api/src/lab.rs`; keep the two in sync.
 * Timestamps are RFC 3339 strings. Every call needs `Authorization: Bearer <login token>`.
 *
 * - `GET /api/lab/hypotheses?family=&limit=&offset=` -> `LabPage<LabHypothesis>`
 * - `GET /api/lab/leaderboard?limit=&offset=` -> `LabPage<LabBoardRow>`, by verdict
 *   (`evidence`, `no evidence`, `negative`, other) then `metrics.dsr` descending
 * - `GET /api/lab/hypotheses/{id}?version=&limit=&offset=` -> `LabHypothesisDetail`
 *   (latest version by default; `limit` / `offset` page its runs)
 * - `GET /api/lab/scans?limit=&offset=` -> `LabPage<LabHypothesis>`, the evaluated
 *   scans, newest first
 * - `GET /api/lab/scans/{id}?version=&interval=&limit=&offset=` -> `LabScan`
 *   (`limit` / `offset` page its pairs, lowest q first)
 *
 * `limit` 1..1000 (default 100), `offset` >= 0. Before the lab migration reached the
 * database the lists are empty and a detail is 404 (`unknown_hypothesis`).
 */

export interface LabPage<T> {
  items: T[];
  /** Items of the whole list, not only this page. */
  total: number;
  limit: number;
  offset: number;
}

/** Distinct parameter sets ever run (any status), counted at request time. */
export interface LabTrials {
  hypothesis: number;
  family: number;
  global: number;
}

/** Written by `python -m lab eval` (F4-06); spelled as in the plan's verdict rule. */
export type LabVerdict = "evidence" | "no evidence" | "negative";

export type LabRunStatus = "ok" | "failed" | "aborted";

export interface LabHypothesis {
  id: string;
  version: number;
  family: string;
  /** `spec.kind`; null when the spec has none. */
  kind: string | null; // "event" | "plugin"
  statement: string;
  objective: string;
  spec_hash: string;
  created_at: string;
  /** Has runs: the database refuses any change of this version. */
  frozen: boolean;
  /** Runs of this version, every status. */
  runs: number;
  trials: LabTrials;
  /** null before the first evaluation. */
  evaluated_at: string | null;
  verdict: string | null; // LabVerdict
}

/**
 * `lab_results.metrics` as stored by F4-06. The API reads only `dsr` (board order)
 * and moves `oos_equity` / `sample_trades` into the detail; every other key is passed
 * through. The named keys are what the `/lab` page expects (proposed to F4-06);
 * any of them may be missing.
 */
export interface LabMetrics {
  /** UTC window of the data the evaluation used. */
  data_from?: string | null;
  data_to?: string | null;
  oos_trades?: number | null;
  /** Net bps per trade, retail fee tier (the verdict tier), with bootstrap 95 % CI. */
  net_bps_retail?: number | null;
  net_bps_retail_ci?: [number, number] | null;
  /** The same at the chosen tier (shown beside, never the verdict). */
  fee_tier_chosen?: string | null;
  net_bps_chosen?: number | null;
  net_bps_chosen_ci?: [number, number] | null;
  sharpe?: number | null;
  /** Deflated Sharpe with the family trial count. */
  dsr?: number | null;
  /** Probability of backtest overfitting; null when no grid was tried. */
  pbo?: number | null;
  /** Benjamini-Hochberg q across the board. */
  bh_q?: number | null;
  /** Smallest effect the sample could detect (80 % power, 5 %), bps. */
  mde_bps?: number | null;
  /** Window recorded after registration only. */
  forward_trades?: number | null;
  forward_net_bps?: number | null;
  /** Event kind only (F4-13); null for plugins. */
  engine_parity?: "passed" | "failed" | "pending" | null;
  /** Period of the series behind `sharpe`: `hour` or `day` (bars longer than 1h). */
  sharpe_period?: "hour" | "day" | null;
  /** Why the verdict is not `evidence`. */
  verdict_reasons?: string[] | null;
  /** Bars kind only: `sharpe` x sqrt(8760 or 365). */
  sharpe_annual?: number | null;
  sharpe_annual_ci?: [number, number] | null;
  /** Bars kind only: `passed`, or why the causality / known-answer gate is not. */
  gate?: string | null;
  /** Bars kind only; shown beside the verdict, never an input of it. */
  bars?: LabBarsExtra | null;
  /** Scan kind only (`research/lab/scan.py`): pairs per interval, pairs tried, pairs not computed. */
  family_size?: number | null;
  candidates?: number | null;
  failed?: number | null;
  /** Scan kind only: UTC window, end excluded. */
  window?: [string, string] | null;
  /** Walk-forward folds with the chosen set's train and test numbers (information only). */
  folds?: LabFoldIsOos[] | null;
  /** The same over all folds. Missing on results evaluated before AL-01. */
  is_oos?: LabIsOos | null;
  /** Every parameter set on the test blocks, in grid order (information only). */
  oos_by_set?: LabSetOos[] | null;
  oos_by_set_note?: string | null;
  /** null = the runs behind the result stored no excursions; missing = evaluated before AL-08. */
  mae_mfe?: { mae_bps: LabDistribution | null; mfe_bps: LabDistribution | null; note?: string } | null;
  [key: string]: unknown;
}

/** One entry of `metrics.folds` (`research/lab/eval.py` `walk_forward`). */
export interface LabFoldIsOos {
  fold: number;
  test_from: string;
  test_to: string;
  /** Index of the chosen set; null = none could be chosen. */
  chosen: number | null;
  is_trades: number | null;
  is_mean_bps: number | null;
  oos_trades: number | null;
  oos_mean_bps: number | null;
  /** null without a positive in-sample mean. */
  oos_is_ratio: number | null;
}

/** `metrics.is_oos` (`eval.py` `in_out`). */
export interface LabIsOos {
  folds: number;
  oos_trades: number;
  is_mean_bps: number | null;
  oos_mean_bps: number | null;
  oos_is_ratio: number | null;
  note?: string;
}

/** One row of `metrics.oos_by_set` (`eval.py` `oos_by_set`). */
export interface LabSetOos {
  set: number;
  params: Record<string, unknown>;
  trades: number;
  net_bps: number | null;
  net_bps_ci: [number, number] | null;
  blocks: number;
  folds_chosen: number;
}

/** `engine/bars.py` `distribution`. */
export interface LabDistribution {
  n: number;
  mean: number;
  min: number;
  p10: number;
  p25: number;
  p50: number;
  p75: number;
  p90: number;
  max: number;
}

/** Out-of-sample trades of one hour of the day or weekday (by entry time, UTC). */
export interface LabBucket {
  trades: number;
  net_bps: number;
}

/** `metrics.bars` of a bars hypothesis (`research/lab/eval.py` `bars_extra`). */
export interface LabBarsExtra {
  /** Of the deposit, marked at every close. */
  max_drawdown_bps?: number | null;
  profit_factor?: number | null;
  /** 0..1 */
  win_rate?: number | null;
  /** Keys "0".."23", only hours with trades. */
  by_hour?: Record<string, LabBucket>;
  /** Keys "0" (Monday) .. "6". */
  by_weekday?: Record<string, LabBucket>;
  /** The same trades entered at random bars. */
  random_entry_net_bps?: number | null;
  edge_over_random_bps?: number | null;
}

export interface LabBoardRow {
  id: string;
  version: number;
  family: string;
  kind: string | null; // "event" | "plugin"
  statement: string;
  created_at: string;
  evaluated_at: string;
  verdict: string | null; // LabVerdict
  /** Trials now (may have grown since the evaluation). */
  trials: LabTrials;
  /** Trials of this version when it was evaluated. */
  trials_at_eval: number;
  /** Without `oos_equity` / `sample_trades`. */
  metrics: LabMetrics;
}

export interface LabResult {
  evaluated_at: string;
  trials: number;
  verdict: string | null; // LabVerdict
  /** Without `oos_equity` / `sample_trades` (fields of the detail). */
  metrics: LabMetrics;
}

/** One point of the out-of-sample equity curve (proposed shape for F4-06). */
export interface LabEquityPoint {
  ts: string;
  /** Cumulative net bps at the retail tier. */
  net_bps: number;
  fold?: number;
}

/** One leg of a `bars` trade (`research/lab/engine/bars.py`); prices are the fills, slippage in. */
export interface LabTradeLeg {
  instrument: string;
  side: 1 | -1;
  qty: number;
  entry_px: number;
  exit_px: number;
  funding_usd: number;
}

/** One sampled out-of-sample trade (proposed shape for F4-06). */
export interface LabTrade {
  symbol?: string;
  /** `legs`: a bars trade of several legs. */
  side?: "buy" | "sell" | "legs";
  entry_ts: string;
  exit_ts?: string | null;
  entry_price?: number;
  exit_price?: number | null;
  /** A `bars` trade keeps its prices here, not in `entry_price` / `exit_price`. */
  legs?: LabTradeLeg[] | null;
  net_bps?: number;
  exit_reason?: string;
  fold?: number;
  [key: string]: unknown;
}

/** Runs of one fold; `fold` null = runs without a fold. */
export interface LabFold {
  fold: number | null;
  window_start: string | null;
  window_end: string | null;
  runs: number;
  ok_runs: number;
  /** Distinct parameter sets run in this fold. */
  params: number;
}

export interface LabRun {
  id: number;
  params_hash: string;
  params: Record<string, unknown>;
  fold: number | null;
  window_start: string | null;
  window_end: string | null;
  engine: string;
  build_commit: string | null;
  config_hash: string | null;
  digest: string | null;
  status: LabRunStatus;
  metrics: Record<string, unknown>;
  output_path: string | null;
  created_at: string;
}

export interface LabHypothesisDetail {
  hypothesis: LabHypothesis;
  /** Every registered version of this id, ascending. */
  versions: number[];
  data_spec: unknown;
  grid: unknown;
  /** Exposure to rules 1-5 of the plan, as registered. */
  exposure: unknown;
  /** The whole registered document (`spec_hash` is its hash). */
  spec: Record<string, unknown>;
  result: LabResult | null;
  /** null when the evaluation stored none. */
  oos_equity: LabEquityPoint[] | null;
  sample_trades: LabTrade[] | null;
  /** By fold, null first. */
  folds: LabFold[];
  /** Newest first, paged by `limit` / `offset`. */
  runs: LabPage<LabRun>;
}

/** One candidate pair of a scan; the numbers are null for a failed one. */
export interface LabScanRow {
  /** `BTCUSDT/ETHUSDT` */
  pair: string;
  interval: string;
  status: LabRunStatus;
  p: number | null;
  /** Benjamini-Hochberg q over every pair of the interval. */
  q: number | null;
  beta: number | null;
  half_life_bars: number | null;
  hurst: number | null;
  net_edge_bps: number | null;
  n_bars: number | null;
  error: string | null;
}

/** One scan. It only nominates pairs: its verdict is never `evidence`. */
export interface LabScan {
  id: string;
  version: number;
  family: string;
  statement: string;
  evaluated_at: string;
  verdict: string | null; // LabVerdict
  /** Pairs tested per interval, n (n - 1) / 2. */
  family_size: number | null;
  window_start: string | null;
  window_end: string | null;
  intervals: string[];
  /** Stored candidates: pairs x intervals. */
  candidates: number | null;
  failed: number | null;
  /** Lowest q first, failed pairs last. */
  rows: LabPage<LabScanRow>;
}

/** One entry of the signal registry as `python -m lab signals --publish` writes it. */
export interface LabSignal {
  name: string;
  version: number;
  /** `live`, `lab` or `lab+live`. */
  stage: string;
  /** `path::symbol` */
  impl: string[];
  inputs: { stream: string[]; depth: unknown; venues: unknown };
  sampling: { kind: string; assumed_interval: unknown };
  params: { name: string; type: string; default: unknown; bounds: unknown }[];
  output: { type: string; fields: unknown; unit: unknown; range: unknown };
  warmup: unknown;
  known_at: unknown;
  /** true, false or "unknown". */
  deterministic: unknown;
  causality_test: string | null;
  /** Set when there is no causality test. */
  no_test_reason: string | null;
  parity: unknown;
  consumers: string[];
  evidence: unknown;
  notes: string | null;
}

/** Payload of the `signals` row of `research_results` (`GET /api/research/signals`). */
export interface LabSignalRegistry {
  count: number;
  /** Fields recorded as `unknown`. */
  unknown_fields: number;
  signals: LabSignal[];
}

export type LabErrorCode = "bad_request" | "unauthorized" | "unknown_hypothesis" | "database";

/** Body of every refusal except the Host / Origin guard (403, no body). */
export interface LabError {
  error: LabErrorCode;
  message: string;
}
