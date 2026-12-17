# MM-Q1: queue position in the paper fill model

Why: LAT-05 / 05b / 05c found 250 -> 10 ms worth < 0.3 bps per fill, with the caveat "back-of-queue fill model". This
note says what the paper venue (`crates/bot_core/src/platform/exec/paper.rs`) did, what MM-Q1 adds, and what the recorded
data can and cannot tell.

## What the model already did (unchanged, both settings)

Reading the code before changing it showed that the old model was not "always the back":

| case | rule |
|---|---|
| our price has no displayed size when the order arrives (we create the level) | queue ahead 0: first; the first print at our price fills us |
| our price is shown when the order arrives | queue ahead = displayed size at arrival (`order + market_data` latency after the decision) |
| print at our price, aggressor on the other side | eats the queue ahead first, then us (capped by the print size) |
| print through our price | fills us, capped by the print size |
| level deeper than the shown book | queue ahead 0 (optimistic, unchanged) |
| cancel-replace (F3-29) | a new order: new priority, also at the same price (Binance `order.cancelReplace`; `order.amend.keepPriority` is not modelled) |

So a faster order already pays in the old model in two ways: it is first more often at a level it creates, and it joins
an existing level behind less size (fewer others arrived in the shorter delay). What it never got was any benefit from
**cancels ahead of it**: the queue ahead only dropped when the displayed size fell below it, i.e. every cancel was
assumed to be behind us. For an order that joined early (small queue ahead, many joining behind), that is the most
pessimistic choice possible; the earlier an order joins, the more of the later cancels are really behind it, but also the
larger its share of the level is at the front.

## The option

`paper_queue` in the instance config (`InstanceCfg`, default `cancels_behind`), `lat05_replay --queue`, `run.sh QUEUE=`.

- `cancels_behind` (default): the model of every run before MM-Q1. Bit-for-bit the same results; the field is left out
  of the stored config when it is the default, so stored configs and their hashes do not change.
- `pro_rata`: a fall of the displayed size at our price by `d` that trades do not explain is a cancel; the part of it
  ahead of us is our share of the level before the fall: `ahead -= d x ahead / shown_before`. Displayed size that grows is
  added behind us. Trades at our price leave the displayed size (`shown -= print`) and eat the queue ahead first, as
  before. The queue ahead is never more than the displayed size, never below 0.

## What the recorded data allows

- `bookTicker` (level 1, every change) + `depth@100ms` (levels 2..N, up to 100 ms old) + `trade` prints. No order-level
  (L3) data: who cancelled, and where in the queue, is never seen. Any queue position is an estimate from size changes.
- A fall of the shown size is split into trades (prints at that price since the last book) and cancels (the rest). The
  split depends on the book-vs-print time alignment of `prep.py` (10 s median of the message age, a few ms). A book that
  shows a trade before the print arrives counts that size as a cancel first and the print eats the queue ahead again:
  double counting, optimistic. The old model has the same effect (min of ahead and shown, then the print). Small at
  250 ms, it matters most at 2-5 ms, which are near the alignment limit anyway.
- Our own orders are not in the recording: the shown size is everyone else's. Size that joined after us is behind us
  (time priority), which is why growth never moves us.

## Conservative choices when ambiguous

- Default stays `cancels_behind` (most pessimistic about cancels). `pro_rata` is the middle estimate, not an optimistic
  one: the literature's "probabilistic queue" models (e.g. power-law share of the front vs the back) lie between "all
  behind" and "all ahead"; linear share is the neutral point. All-cancels-ahead is not offered.
- Deeper than the shown book: unchanged (queue 0, optimistic; documented in paper.rs). Level vanishes inside the shown
  book: queue ahead kept (unchanged).
- Cancel-replace never keeps priority, also at the same price.

## Tests

`crates/bot_core/src/platform/exec/queue_tests.rs` (both models unless named): first at a created level fills on the
first print there, also after others join and cancel behind; a level someone else created before our order arrived puts
us behind its size; joining behind N fills only after N traded (the book showing the trade is no cancel); N cancelled
with nobody behind moves us to the front; pro-rata only: 2 cancels of 5 with 2 ahead -> 1.2 ahead (old model 2);
trades are not counted as cancels; never more ahead than shown; cancel-replace at the same price goes to the back, a new
price takes the new level's queue. Config: `paper_queue` parses, defaults, stays out of the stored config when default,
reaches the paper venue through `build_account`.

## Results

See the end of this file (block rerun) when run.
