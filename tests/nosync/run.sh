#!/usr/bin/env bash
#
# run.sh CARGO ARGS...  run a cargo command whose test programs, and what they start,
#                       force nothing to the disk (nosync.rs)
#
# Linux only. cargo and the compiler are not touched: the library is loaded by cargo's
# own runner setting, into the programs cargo runs. It is built here, from source, with
# the compiler the tests use, so nothing is installed.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
[ "$(uname -s)" = Linux ] || { echo "nosync/run.sh: Linux only" >&2; exit 1; }
out="${CARGO_TARGET_DIR:-$here/../../target}/nosync"
mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
rustc --edition 2021 --crate-type cdylib --crate-name nosync -O -o "$out/libnosync.so.$$" "$here/nosync.rs"
mv -f "$out/libnosync.so.$$" "$out/libnosync.so"
host="$(rustc -vV | sed -n 's/^host: //p')"
runner="CARGO_TARGET_$(printf '%s' "$host" | tr 'a-z-' 'A-Z_')_RUNNER"
export "$runner=env LD_PRELOAD=$out/libnosync.so"
exec "$@"
