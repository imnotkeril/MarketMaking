#!/usr/bin/env bash
# c.sh <log> <cargo args...>: cargo (offline) of this checkout in the volume mm-big04, image f332-rust:1.96, 6 GB, 3 CPUs.
log="$1"; shift
root="$(git rev-parse --show-toplevel)"
MSYS_NO_PATHCONV=1 docker run --rm --name big04-cargo --memory 6g --cpus 3 -v "$root:/src" -v mm-cargo-reg:/usr/local/cargo/registry \
  -v "${BT_TARGET_VOL:-mm-big04}:/src/target" -w /src -e SQLX_OFFLINE=true -e CARGO_INCREMENTAL=0 -e CARGO_PROFILE_DEV_DEBUG=0 \
  f332-rust:1.96 cargo --offline "$1" -j 3 "${@:2}" >"$log" 2>&1
echo "exit $?" >>"$log"
