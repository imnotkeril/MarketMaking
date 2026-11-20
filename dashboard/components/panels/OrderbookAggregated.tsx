/**
 * Panel 1.12 — Orderbook Aggregated (§9 Page 1).
 * L2 book aggregated across 3 venues, switcher 5/10/20 levels.
 * Columns: TOTAL | BINANCE | COINBASE | KRAKEN | PRICE (bid) | PRICE (ask) | BINANCE | COINBASE | KRAKEN | TOTAL
 * Bid side (left) and ask side (right), each row = one depth level on its
 * respective side. Our orders highlighted in blue. Bottom: cumulative depth
 * bars + imbalance + legend.
 */
"use client";

import { useState } from "react";
import { useMarketStore } from "@/stores/marketStore";
import { cn, fmtNum } from "@/lib/utils";

const LEVEL_OPTIONS = [5, 10, 20] as const;
type Levels = (typeof LEVEL_OPTIONS)[number];

export function OrderbookAggregated() {
  const ob = useMarketStore((s) => s.orderbook);
  const [levels, setLevels] = useState<Levels>(10);

  if (!ob) {
    return (
      <div className="panel">
        <div className="panel-header">
          <h3 className="panel-title">Orderbook Aggregated</h3>
        </div>
        <div className="panel-body flex items-center justify-center text-text-muted font-ui text-sm">Waiting for orderbook...</div>
      </div>
    );
  }

  const bids = ob.bids.slice(0, levels);
  const asks = ob.asks.slice(0, levels);

  const bidDepth = bids.reduce((s, l) => s + l.total, 0);
  const askDepth = asks.reduce((s, l) => s + l.total, 0);
  const totalDepth = bidDepth + askDepth || 1;
  const bidPct = (bidDepth / totalDepth) * 100;

  const isOurBid = (price: number) => ob.our_bid !== undefined && Math.abs(price - ob.our_bid) < 0.01;
  const isOurAsk = (price: number) => ob.our_ask !== undefined && Math.abs(price - ob.our_ask) < 0.01;

  return (
    <div className="panel">
      <div className="panel-header">
        <h3 className="panel-title">Orderbook Aggregated</h3>
        <div className="flex items-center gap-0.5">
          <span className="font-ui text-xs text-text-muted mr-1">Levels:</span>
          {LEVEL_OPTIONS.map((l) => (
            <button
              key={l}
              onClick={() => setLevels(l)}
              className={cn(
                "font-data text-xs px-1.5 py-0.5 rounded-sm border",
                levels === l ? "border-info text-info bg-info/10" : "border-bg-border text-text-muted hover:text-text-secondary",
              )}
            >
              {l}
            </button>
          ))}
        </div>
      </div>
      <div className="panel-body p-0 overflow-auto">
        <table className="w-full font-data text-xs border-collapse">
          <thead className="sticky top-0 bg-bg-tertiary z-10">
            <tr className="text-text-muted uppercase tracking-wide">
              <th className="text-right font-normal px-1 py-1">Total</th>
              <th className="text-right font-normal px-1 py-1">Binance</th>
              <th className="text-right font-normal px-1 py-1">Coinbase</th>
              <th className="text-right font-normal px-1 py-1">Kraken</th>
              <th className="text-right font-normal px-1 py-1 border-r border-bg-border">Price</th>
              <th className="text-left font-normal px-1 py-1 border-l border-bg-border">Price</th>
              <th className="text-left font-normal px-1 py-1">Binance</th>
              <th className="text-left font-normal px-1 py-1">Coinbase</th>
              <th className="text-left font-normal px-1 py-1">Kraken</th>
              <th className="text-left font-normal px-1 py-1">Total</th>
            </tr>
          </thead>
          <tbody>
            {Array.from({ length: levels }).map((_, i) => {
              const bid = bids[i];
              const ask = asks[i];
              return (
                <tr key={i} className="border-b border-bg-border/40">
                  <td className="text-right px-1 py-0.5 text-buy font-semibold">{bid ? fmtNum(bid.total, 2) : ""}</td>
                  <td className="text-right px-1 py-0.5 text-text-secondary">{bid ? fmtNum(bid.binance, 2) : ""}</td>
                  <td className="text-right px-1 py-0.5 text-text-secondary">{bid ? fmtNum(bid.coinbase, 2) : ""}</td>
                  <td className="text-right px-1 py-0.5 text-text-secondary">{bid ? fmtNum(bid.kraken, 2) : ""}</td>
                  <td className="text-right px-1 py-0.5 border-r border-bg-border">
                    {bid && (
                      <span className={cn("text-buy", isOurBid(bid.price) && "bg-info/20 text-info rounded-sm px-1 border border-info/50")}>
                        {bid.price.toFixed(2)}
                      </span>
                    )}
                  </td>
                  <td className="text-left px-1 py-0.5 border-l border-bg-border">
                    {ask && (
                      <span className={cn("text-sell", isOurAsk(ask.price) && "bg-info/20 text-info rounded-sm px-1 border border-info/50")}>
                        {ask.price.toFixed(2)}
                      </span>
                    )}
                  </td>
                  <td className="text-left px-1 py-0.5 text-text-secondary">{ask ? fmtNum(ask.binance, 2) : ""}</td>
                  <td className="text-left px-1 py-0.5 text-text-secondary">{ask ? fmtNum(ask.coinbase, 2) : ""}</td>
                  <td className="text-left px-1 py-0.5 text-text-secondary">{ask ? fmtNum(ask.kraken, 2) : ""}</td>
                  <td className="text-left px-1 py-0.5 text-sell font-semibold">{ask ? fmtNum(ask.total, 2) : ""}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <div className="panel-footer flex flex-col gap-1">
        <div className="flex items-center gap-2">
          <span className="text-buy font-data text-xs w-12 text-right">{fmtNum(bidDepth, 1)}</span>
          <div className="flex-1 h-1.5 rounded-sm overflow-hidden bg-bg-tertiary flex">
            <div className="bg-buy h-full" style={{ width: `${bidPct}%` }} />
            <div className="bg-sell h-full" style={{ width: `${100 - bidPct}%` }} />
          </div>
          <span className="text-sell font-data text-xs w-12">{fmtNum(askDepth, 1)}</span>
        </div>
        <div className="flex items-center justify-between font-data text-xs">
          <span className="text-text-muted">
            Imbalance: <span className={ob.imbalance >= 0 ? "text-buy" : "text-sell"}>{fmtNum(ob.imbalance, 3)}</span>
          </span>
          <span className="text-text-muted">
            <span className="text-info">■ Our Orders</span> &nbsp; Cum. Depth (Bids/Asks)
          </span>
        </div>
      </div>
    </div>
  );
}
