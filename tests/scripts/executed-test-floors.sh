#!/usr/bin/env bash
#
# executed-test-floors.sh — the per-suite floors name real suites, and CI
# holds the suite to them.
#
# scripts/test-suite-floors.sh refuses a suite that emptied from the
# inside. Each integration source must be registered in the combined
# binary, or run as the standalone fuzz target, and have a positive floor.
#
#   * a line naming a suite that does not exist checks nothing real;
#   * a floor that is not a positive number is no floor;
#   * a suite with no line can empty
#     unnoticed;
#   * a file nothing applies protects nothing.
#
#   bash tests/scripts/executed-test-floors.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
FLOORS="$REPO/.github/test-floors.txt"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

[ -f "$FLOORS" ] || { echo "not ok .github/test-floors.txt is missing" >&2; exit 1; }

named=""
bad_lines=""
while read -r target floor rest; do
    case "$target" in ''|\#*) continue ;; esac
    named="$named $target"
    case "$floor" in ''|*[!0-9]*) bad_lines="$bad_lines $target(non-numeric '${floor:-none}')"; continue ;; esac
    [ "$floor" -ge 1 ] || bad_lines="$bad_lines $target(floor 0)"
    if [ "$target" != lib ] && { [ "$target" = main ] || [ ! -f "$REPO/tests/$target.rs" ]; }; then
        bad_lines="$bad_lines $target(no suite)"
    fi
done < "$FLOORS"
[ -n "$named" ] && ok "the floors file names suites" || fail "the floors file names no suites"
[ -z "$bad_lines" ] && ok "every line names a real suite with a floor of at least 1" \
    || fail "lines that check nothing real:$bad_lines"

unlisted=""
for f in "$REPO"/tests/*.rs; do
    t="$(basename "$f" .rs)"
    [ "$t" != main ] || continue
    case " $named " in *" $t "*) ;; *) unlisted="$unlisted $t" ;; esac
done
[ -z "$unlisted" ] && ok "every integration suite has a floor" \
    || fail "integration suites with no floor, which could empty unnoticed:$unlisted"

if diff -u \
    <(for f in "$REPO"/tests/*.rs; do
        case "${f##*/}" in main.rs|fuzz_decoders.rs) continue ;; esac
        basename "$f" .rs
    done | LC_ALL=C sort) \
    <(sed -n 's/^    mod \([a-z0-9_]*\);$/\1/p' "$REPO/tests/main.rs" | LC_ALL=C sort); then
    ok "every combined suite is registered in tests/main.rs"
else
    fail "tests/main.rs and the integration suite files differ"
fi

grep -qF 'scripts/test-suite-floors.sh tmp/logs/oracle.log tmp/logs/kernel.log tmp/logs/suite.log' "$REPO/.github/workflows/ci.yml" \
    && ok "ci.yml checks each suite's execution floor" \
    || fail "nothing in ci.yml checks the whole-suite log against the floors"

[ "$fails" = 0 ] || exit 1
echo "PASS  every integration suite has a floor, and CI checks them"
