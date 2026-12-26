# INT-P04: Deribit probe - **not run** (the terms forbid automated collection)

Checked 2026-12-23. No websocket connection and no API call was made. No probe code was written.

## Answer on INT-P05: **against**, unless Deribit gives permission or the owner decides otherwise after reading the terms

A recorder is exactly the activity the terms name.

## 5. Data terms (the reason for stopping)

- [Terms of Service - DRB Panama Inc.](https://support.deribit.com/hc/en-us/articles/25944471089437-Terms-of-Service-DRB-Panama-Inc):
  "you will not ... conduct any systematic or automated data collection activities" on their systems (the clause goes on
  to name scraping, data mining, extraction and harvesting).
- The same page limits market data and derived data to personal use (point 32.3).
- The [Deribit FZE membership terms](https://support.deribit.com/hc/en-us/articles/25944532191645-Deribit-Exchange-Membership-Terms-Deribit-FZE)
  have the same two clauses.

Against this reading, and why it is not decided here:

- The clause stands in one sentence with denial-of-service and other malicious attacks, so it may be meant against abuse.
- Deribit's own documentation has a guide on
  [collecting options data](https://docs.deribit.com/articles/options-data-collection-best-practices) over the public API.
- Only search-index excerpts of both pages were read: the support site refuses automated fetches (HTTP 403), and the old
  `deribit.com/pages/information/terms-of-service` address answers "page not found". The surrounding text, any
  exception, the page date and which entity's terms bind a person without an account are **not verified**.

## What the documentation says (nothing observed)

| Question | Documented |
|---|---|
| 1. Open instruments and expiries | not found (needs an API call) |
| 2. Units | option amounts and open interest in the base coin; open interest is delayed 8 h; units of price and IV not stated on the ticker page; `instrument_type` linear or reversed; settlement currency of options not stated |
| 3. Contract and ticks | `contract_size` in the unit of the order amount (base coin for options); `tick_size`, `tick_size_steps` (`above_price`, `tick_size`), `min_trade_amount` per instrument; values not read |
| 4. Without keys | public methods need no login; `raw` ticker needs login; whether keyless `agg2` works for `ticker` is not stated |

Limits without keys ([rate limits](https://docs.deribit.com/articles/rate-limits), per IP): `public/subscribe` about
3.3 per second, burst 10; `public/get_instruments` 1 per second, burst 50; 500 channels per subscription; 32
connections per IP; over the limit: error 10028 and the session is closed. The
[usage policy](https://docs.deribit.com/articles/api-usage-policy) says keyless clients are more likely to be IP-banned.
No page read shows a date.

Raw tickers per currency, message rate, bytes per message, reconnects, rows and MB per day: **not measured**. The old
guess (2,000 instruments, about 70 MB a day) stays unverified.

## Ways forward (owner's decision)

1. Ask Deribit support in writing whether recording public option data for own research is allowed.
2. Read the full terms in a browser and decide.
3. Take options data from a source whose terms allow recording (none assessed here).
