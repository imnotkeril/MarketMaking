# Hypotheses (F4-09)

One file = one hypothesis version, registered with `python -m lab new` (`PYTHONPATH=research`) **before** any engine runs it.
The first `lab_runs` row freezes it in the database: any change after that is a new file with `version: N + 1` in the
same `family`, and its parameter sets count as new trials of that family.

| file | setup | kind | family | sets |
|---|---|---|---|---|
| H01.yaml | density bounce, spot BTC / ETH (archive D1) | event | OF-2-density | 8 |
| H02.yaml | breakout after consolidation at a level (D2) | event | OF-3-breakout | 8 |
| H03.yaml | absorption fade (D7, Cluster Search) | event | OF-5-absorption | 8 |
| H04.yaml | false breakout fade (D4) | event | OF-4-false-break | 8 |
| H05.yaml | grid, wider spacing (F3-21 idea 1) | plugin | GR-1-grid | 6 |
| H06.yaml | cvd_div, larger moves only (F3-21 idea 3) | plugin | OF-1-cvd-div | 4 |
| H07.yaml | pairs, exit level (F3-21 idea 5) | plugin | SA-1-pairs | 4 |

## Format

Required by `lab.registry`: `id`, `version`, `family`, `statement`, `data_spec`, `grid`, `objective`, `exposure`. The whole
document is stored in `lab_hypotheses.spec` and hashed, so every other key below is frozen with it.

- `statement`: first line = short title (what `lab list` shows); then the claim with its numbers and the null.
- `kind`: `event` (Python event engine, F4-04) or `plugin` (Rust plugin through `replay`, F4-05).
- `rules` (event) / `plugin` (plugin): every fixed number is `{value: X, src: "..."}` when it is written in the owner's
  archive or a committed file, or `{value: X, assumed: true, why: "..."}` when nothing gives it (Q-F4-3 default).
- `grid`: `axes: {name: {values: [...], src | assumed + why}}`; the parameter sets are the full product of the axes in
  file order (first axis slowest), `sets` = that count (<= 12). A parameter set is `{axis: value, ...}` exactly as listed;
  its hash is `lab.registry.params_hash` of that mapping. Plugin values are strings, as in the instance files.
- `objective`: how the train part of a fold picks one parameter set. Statistics come from test parts only (F4-06).
- `horizon`: longest hold and feature look-back, so F4-06 can set purge = max(feature window - 1, horizon), embargo 1 h.
- `exposure`: plan F4 rules 1-5 (queue position, taker price, far densities, sub-second events, quoting / latency).
- `kill`: when the family is retired or parked instead of tried again.
- `prior_look`: what of this data anyone has already seen with these rules (the forward-since-registration window is
  the only one nobody saw).

Fees: the verdict uses `retail` (Q-F4-4); the tier under `beside` is shown next to it, never used for the verdict.
