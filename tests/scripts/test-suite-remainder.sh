#!/usr/bin/env bash
# The whole-suite tier skips only what the oracle and kernel tiers of the same run already ran.
# Guard for scripts/test-rest.sh and its wiring (chores.yml, ci.yml). No guest runs: the test list
# comes from `--list`, the logs are made up.
# shellcheck disable=SC2034,SC2016
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 1
fail=0 checks=0
ok() { checks=$((checks + 1)); echo "ok    $1"; }
bad() { checks=$((checks + 1)); fail=$((fail + 1)); echo "FAIL  $1"; }
check() { if eval "$2"; then ok "$1"; else bad "$1"; fi; }
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT

[ -x scripts/test-rest.sh ] || { echo "FAIL  scripts/test-rest.sh is missing or not executable"; exit 1; }

# The listing, in the shape `cargo test --test main -- --list` prints it, read from the
# sources: `suite::<file>::<fn>: test` for each #[test] of each tests/*.rs that main.rs
# runs. It is not made by `--list`, which compiles the whole integration program: inside
# the shell tests, under their 900 s bound, that was stopped on a slow runner (run
# 46888319286). The guard judges modules and names, which the sources hold.
for f in tests/*.rs; do
    m=$(basename "$f" .rs)
    case "$m" in main | fuzz_decoders) continue ;; esac
    awk -v m="$m" '
        /^[[:space:]]*#\[test\]/ { want = 1; next }
        want && match($0, /fn [A-Za-z0-9_]+/) { print "suite::" m "::" substr($0, RSTART + 3, RLENGTH - 3) ": test"; want = 0 }
        want && !/^[[:space:]]*(#\[|\/\/)/ && !/^[[:space:]]*$/ { want = 0 }
    ' "$f"
done | sort > "$T/list"
check "the listing of the main test program is not empty" '[ -s "$T/list" ]'
sed 's/: test$//' "$T/list" > "$T/names"

# 1. the union of the tiers is the whole list, nothing runs zero times
scripts/test-rest.sh --print-skips | sed -n 's/^suite::\(.*\)::$/\1/p' | sort -u > "$T/skipmods"
for tier in oracle kernel; do
    scripts/test-targets.sh $tier | sed -n 's/^suite::\(.*\)::$/\1/p' | sort -u > "$T/not-$tier"
    awk -F'::' '{print $2}' "$T/names" | sort -u > "$T/allmods"
    comm -23 "$T/allmods" "$T/not-$tier" > "$T/in-$tier"
done
python3 - "$T" <<'PY' || bad "the union of the oracle, kernel and suite tiers is not the whole list"
import sys
t=sys.argv[1]; names=[l.strip() for l in open(t+'/names') if l.strip()]
skip=set(open(t+'/skipmods').read().split())
inO=set(open(t+'/in-oracle').read().split()); inK=set(open(t+'/in-kernel').read().split())
rest=[n for n in names if n.split('::')[1] not in skip]
tiers=[n for n in names if n.split('::')[1] in inO|inK]
zero=[n for n in names if n not in set(rest) and n not in set(tiers)]
assert not zero, zero[:3]
assert skip == (inO|inK) & set(n.split('::')[1] for n in names) or skip <= inO|inK, 'skip list names a module no earlier tier runs'
assert all(m in inO|inK for m in skip), 'a skipped module is in no earlier tier'
print('ok    the suite tier and the earlier tiers together run all %d listed tests; %d are left to the suite tier' % (len(names), len(rest)))
PY
[ $? -eq 0 ] && checks=$((checks + 1)) || bad "union check"

# 2. a new, unlisted test lands in the suite tier
check "a test in a module no tier lists is not skipped" '! grep -qxF "suite::a_module_added_later::" "$T/skipmods"'

run() { env "$@" TEST_REST_DRY=1 TEST_REST_LIST="$T/list" TEST_REST_LOGS="$T/logs" scripts/test-rest.sh; }
mklogs() { # complete logs for the oracle and kernel tiers
    rm -rf "$T/logs"; mkdir -p "$T/logs"
    for tier in oracle kernel; do
        while read -r m; do grep "^suite::$m::" "$T/names" | sed 's/^\(.*\)$/test \1 ... ok/'; done < "$T/in-$tier" > "$T/logs/$tier.log"
    done
}
# 3. after the tiers, complete logs: skips are added
mklogs
out=$(run TEST_REST_AFTER_TIERS=1 2>&1); rc=$?
check "complete logs: the suite tier runs, skipping the earlier tiers' modules" '[ $rc -eq 0 ] && grep -q -- "--skip suite::" <<<"$out"'
# 4. one test of an earlier tier has no ok line: the job fails
sed -i '1d' "$T/logs/kernel.log"
out=$(run TEST_REST_AFTER_TIERS=1 2>&1); rc=$?
check "a kernel-tier test with no ok line fails the suite tier" '[ $rc -ne 0 ] && grep -q "has no ok line" <<<"$out"'
mklogs; sed -i '1s/ ok$/ FAILED/' "$T/logs/oracle.log"
out=$(run TEST_REST_AFTER_TIERS=1 2>&1); rc=$?
check "an oracle-tier test that failed fails the suite tier" '[ $rc -ne 0 ]'
mklogs; rm -f "$T/logs/oracle.log"
out=$(run TEST_REST_AFTER_TIERS=1 2>&1); rc=$?
check "a missing oracle log (the tier was skipped) fails the suite tier" '[ $rc -ne 0 ] && grep -q "did not run" <<<"$out"'
# 5. standalone: every test, whatever the logs say
rm -rf "$T/logs"
out=$(run 2>&1); rc=$?
check "alone (no TEST_REST_AFTER_TIERS), with no logs: all tests, no skips" '[ $rc -eq 0 ] && ! grep -q -- "--skip" <<<"$out"'
mklogs
out=$(run 2>&1); rc=$?
check "alone, even with complete logs lying around: no skips" '[ $rc -eq 0 ] && ! grep -q -- "--skip" <<<"$out"'
# 6. the wiring
check "chores.yml runs the suite tier through test-rest.sh with TEST_REST_AFTER_TIERS=1" 'grep -E "test:native \(whole suite" chores.yml | grep -q "TEST_REST_AFTER_TIERS=1 scripts/test-rest.sh"'
check "test:vm still runs the whole suite (guest-suite.sh has no skips)" '! grep -q "test-rest" scripts/guest-suite.sh'
check "ci.yml checks the per-suite floors over the oracle, kernel and suite logs together" 'grep -q "test-suite-floors.sh tmp/logs/oracle.log tmp/logs/kernel.log tmp/logs/suite.log" .github/workflows/ci.yml'
echo; echo "test-suite-remainder: $checks checks, $fail failed"
[ "$fail" -eq 0 ]
