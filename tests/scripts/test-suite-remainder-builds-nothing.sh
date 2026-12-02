#!/usr/bin/env bash
# The shell tests run in the `unit` job before its tests, under a 900 s bound each
# (chores.yml test:scripts). tests/scripts/test-suite-remainder.sh took its listing from
# `cargo test --test main -- --list`, which compiles the whole integration program: on a
# cold or slow runner (vps-linux-x64, 4 CPUs, 1664M) that alone passed 900 s and the
# script was stopped with status 124 (run 46888319286, job 143490440937), while on a
# hosted runner the whole tier takes two minutes. A guard for a listing does not need
# the program: it needs the module names and the test names the sources hold.
#
# This runs the remainder guard with a `cargo` that records being called, and fails if it
# was.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 1
shim="$(mktemp -d)"
trap 'rm -rf "$shim"' EXIT
printf '#!/bin/sh\necho "$@" >> "%s/called"\nexit 1\n' "$shim" > "$shim/cargo"
chmod +x "$shim/cargo"
out="$(PATH="$shim:$PATH" bash tests/scripts/test-suite-remainder.sh 2>&1)"
status=$?
if [ -e "$shim/called" ]; then
    echo "FAIL  test-suite-remainder.sh ran cargo ($(head -c 200 "$shim/called")): a compile inside the shell tests" >&2
    exit 1
fi
if [ "$status" -ne 0 ]; then
    echo "FAIL  test-suite-remainder.sh failed without cargo:" >&2
    printf '%s\n' "$out" | tail -8 >&2
    exit 1
fi
echo "PASS  the suite-remainder guard builds nothing"
