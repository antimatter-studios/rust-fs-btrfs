#!/usr/bin/env bash
#
# output-budget.sh — THE OUTPUT RULE, CHECKED: every test tier is
# budgeted, a budget can actually fail a run, and the wrapper enforcing it
# is the one rust-fs-core publishes.
#
# Quiet-by-default is a convention, and a convention rots in a week. This
# is the number that fails the build instead: a tier added later without
# going through ../rust-fs-core/scripts/tier.sh, or given a budget of zero (which
# output-budget.sh reads as "no budget"), fails here rather than being
# noticed the next time somebody scrolls past three thousand lines.
#
# WHAT CHANGED WHEN THE WRAPPER MOVED TO CORE. This file used to run
# ../fs-linux-test-harness/scripts/output-budget.sh directly, which tested a
# script no tier ran any more, and which the harness deleted in v0.2.0.
# Everything below goes through ../rust-fs-core/scripts/tier.sh, so what is proved is the
# path the tiers actually take: resolution from core,
# verification by --version, and the budget and command exit statuses.
#
# NOTHING SKIPS. A missing core is not a reason to stop early — it is the
# failure, and it names 'chore siblings' as what provides one.
#
#   bash tests/scripts/output-budget.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

# --- 1. Every tier runs its tests through tier.sh, with a real budget. ---
#
# The tiers, by task name. This list is the contract; a tier not named
# here is not checked, so adding one means adding it here too — which is
# the one registration this file asks for, and it is in the same file as
# the assertion.
for tier in test:unit test:images test:oracle test:kernel test:vm test:scripts; do
    block="$(awk -v t="  $tier:" '
        $0 == t { inside = 1; next }
        inside && /^  [a-z][a-z:_-]*:$/ { inside = 0 }
        inside { print }
    ' "$REPO/chores.yml")"

    if [ -z "$block" ]; then
        fail "chores.yml has a task '$tier'"
        continue
    fi
    case "$block" in
        *../rust-fs-core/scripts/tier.sh*) ok "$tier runs through ../rust-fs-core/scripts/tier.sh" ;;
        *) fail "$tier runs through ../rust-fs-core/scripts/tier.sh, so its output is bounded" ;;
    esac
    # tier.sh LABEL LOG MAX-LINES MAX-BYTES: a zero in either position is
    # "no budget" to output-budget.sh, which is the shape this refuses.
    if printf '%s\n' "$block" | grep -Eq "scripts/tier\.sh +[^ ]+ +[^ ]+ +[1-9][0-9]* +[1-9][0-9]*"; then
        ok "$tier carries a non-zero line and byte budget"
    else
        fail "$tier carries a non-zero line and byte budget"
    fi
    # The budget ends at a bare `--`: output-budget.sh runs whatever follows
    # it, so `151500 --scripts/test.sh` runs a program named
    # `--scripts/test.sh` and the tier exits 127 having run no test (#645).
    if printf '%s\n' "$block" | grep -Eq "scripts/tier\.sh +[^ ]+ +[^ ]+ +[0-9]+ +[0-9]+ +--( |$)"; then
        ok "$tier separates its budget from its command with a bare --"
    else
        fail "$tier separates its budget from its command with a bare --"
    fi
done

# --- 2. The wrapper a tier uses comes from rust-fs-core. ----------------
#
# Both the runner and the wrapper are rust-fs-core's, run in place from the
# sibling at the pinned version; this repository keeps no copy of either.
# This asserts the source rather than a checksum: a digest recorded here
# would have to be updated here for every edit to core.
sibling="$REPO/../rust-fs-core/scripts/output-budget.sh"
if [ -f "$sibling" ]; then
    got="$(bash "$sibling" --version 2>/dev/null)"
    [ "$got" = "rust-fs-core-output-budget 1" ] \
        && ok "the ../rust-fs-core sibling publishes the wrapper at API 1" \
        || fail "the ../rust-fs-core sibling publishes the wrapper at API 1 (got '$got')"
else
    # Not a skip: the tiers cannot run at all without this, so neither can
    # its test.
    fail "../rust-fs-core/scripts/output-budget.sh is present -- run 'chore siblings'"
fi

# --- 3. Budget boundaries and command statuses, THROUGH tier.sh. -------
mkdir -p "$REPO/tmp"
work="$(mktemp -d "$REPO/tmp/output-budget-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT

run_tier() {
    FS_CORE_CALLER="$work" bash "$REPO/../rust-fs-core/scripts/tier.sh" "$@" 2>&1
}

check_boundary() {
    local expected_status=$1 expected_message=$2
    if [ "$rc" = "$expected_status" ] && [[ "$out" == *"$expected_message"* ]]; then
        ok "$unit: $3"
    else
        fail "$unit: expected exit $expected_status and '$expected_message', got exit $rc: $out"
    fi
}

for unit in lines bytes; do
    case "$unit" in
        lines) line_budget=10; byte_budget=0; count=-l; emit='yes line | head -n "$1"' ;;
        bytes) line_budget=0; byte_budget=10; count=-c; emit='printf "%*s" "$1" x' ;;
    esac

    out="$(run_tier ob-limit ob-limit "$line_budget" "$byte_budget" -- sh -c "$emit" emit 11)"
    rc=$?
    check_boundary 0 "WARNING over budget: ob-limit printed 11 $unit (budget 10, fails above 11)" "110% warns and exits 0"
    [ "$(wc "$count" < "$work/tmp/logs/ob-limit.log" | tr -d ' ')" = 11 ] \
        && ok "the log keeps all 11 $unit" \
        || fail "the log keeps all 11 $unit"

    out="$(run_tier ob-over ob-over "$line_budget" "$byte_budget" -- sh -c "$emit" emit 12)"
    rc=$?
    check_boundary 65 "FAILED, more than 10% over budget: ob-over passed, but printed 12 $unit (budget 10, fails above 11)" "the first count above 110% exits 65"

    out="$(run_tier ob-bad-over ob-bad-over "$line_budget" "$byte_budget" -- sh -c "$emit; exit 7" emit 12)"
    rc=$?
    check_boundary 7 "ob-bad-over: FAILED (exit 7)" "a failing command keeps exit 7"
done

# Under budget: one verdict line naming the log, and the output NOT on the
# terminal.
out="$(run_tier ob-quiet ob-quiet 5 5000 -- echo hello)"
rc=$?
[ "$rc" = 0 ] && ok "a tier inside its budget exits 0" \
              || fail "a tier inside its budget exits 0 (got $rc)"
case "$out" in
    *hello*) fail "a passing tier keeps its output off the terminal: $out" ;;
    *) ok "a passing tier keeps its output off the terminal" ;;
esac
case "$out" in
    *"ob-quiet: ok"*"tmp/logs/ob-quiet.log"*) ok "a passing tier prints a verdict naming its log" ;;
    *) fail "a passing tier prints a verdict naming its log: $out" ;;
esac

# Failed: ONE LINE naming the log, and the COMMAND's own status, not the
# wrapper's. A failing tier is quiet too from core v0.2.13 -- the transcript is
# in the log and printing its tail costs every later reader for lines that are
# rarely where the assertion is.
out="$(run_tier ob-bad ob-bad 50 5000 -- sh -c 'echo the reason; exit 7')"
rc=$?
[ "$rc" = 7 ] && ok "a failing tier exits with the command's own status" \
              || fail "a failing tier exits with the command's own status (got $rc)"
case "$out" in
    *"ob-bad: FAILED (exit 7)"*"tmp/logs/ob-bad.log"*)
        ok "a failing tier names its status and its log" ;;
    *) fail "a failing tier names its status and its log: $out" ;;
esac
case "$out" in
    *"the reason"*) fail "a failing tier prints no tail unless asked: $out" ;;
    *) ok "a failing tier prints no tail unless asked" ;;
esac

# ...and the tail is still available to a person at a terminal.
out="$(OUTPUT_BUDGET_FAIL_TAIL=5 run_tier ob-tail ob-tail 50 5000 -- sh -c 'echo the reason; exit 7')"
case "$out" in
    *"the reason"*) ok "OUTPUT_BUDGET_FAIL_TAIL=N prints the tail on request" ;;
    *) fail "OUTPUT_BUDGET_FAIL_TAIL=N prints the tail on request: $out" ;;
esac

# Verbose streams, and is still budgeted. OUTPUT_BUDGET_VERBOSE is the name
# the canonical wrapper reads; the old FLTH_VERBOSE fails silently, which is
# why it is asserted rather than assumed.
out="$(OUTPUT_BUDGET_VERBOSE=1 run_tier ob-v ob-v 50 5000 -- echo hello)"
case "$out" in
    *hello*) ok "OUTPUT_BUDGET_VERBOSE=1 streams the run" ;;
    *) fail "OUTPUT_BUDGET_VERBOSE=1 streams the run: $out" ;;
esac

if [ "$fails" -gt 0 ]; then
    echo "FAIL  $fails output-budget violation(s)" >&2
    exit 1
fi
echo "PASS  every tier is budgeted, the wrapper comes from rust-fs-core, and passing tiers warn up to 10% over budget and fail above that"
