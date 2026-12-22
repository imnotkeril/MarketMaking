#!/bin/bash
# usage: bench.sh <variant> <runs> [ENV=VAL ...]   -> $SP/<variant>.txt
SP="D:/Temp/claude/s/931449426447/scratchpad"
V=$1; N=$2; shift 2
WT="E:/Main/Dev/Projects/Trading Systems/MarketMaking/.claude/worktrees/lat-09a-tuning-d81df6"
ENVS=(); for e in "$@"; do ENVS+=(-e "$e"); done
export MSYS_NO_PATHCONV=1
docker run --rm --memory 6g -v "$WT:/w" -v mm-build-1:/build -v mm-cargo-reg:/usr/local/cargo/registry \
  -e CARGO_INCREMENTAL=0 -e CARGO_TARGET_DIR=/build/lat09a-$V -e CARGO_NET_OFFLINE=true "${ENVS[@]}" -w /w f332-rust:1.96 \
  bash -c "cargo bench --offline -j 3 -p bot_core --bench hot_path --no-run 2>&1 | tail -3; for i in \$(seq $N); do cargo bench --offline -j 3 -p bot_core --bench hot_path 2>&1 | grep '^tail'; echo ---; done" > "$SP/$V.txt" 2>&1
