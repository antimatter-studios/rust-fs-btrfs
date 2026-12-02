#!/usr/bin/env bash
#
# test-rest.sh -- the whole-suite tier of `chore test:native`, without the tests an
# earlier tier of the same run already ran in the same profile.
#
#   test-rest.sh                    every test: this is what a developer running the suite
#                                   alone, `chore prove` and any other caller get.
#   TEST_REST_AFTER_TIERS=1 test-rest.sh
#                                   only inside `test:native`, which has just run the oracle
#                                   and kernel tiers in `--profile test`, the profile of this
#                                   tier: those tiers' tests are skipped here, but ONLY after
#                                   tmp/logs/oracle.log and tmp/logs/kernel.log are shown to
#                                   hold an `ok` line for every test the tier lists. A tier that
#                                   failed, was skipped or ran less than its list fails this
#                                   tier with the missing names; nothing falls back to "run it
#                                   all" in that mode, because then a broken tier would pass.
#   test-rest.sh --print-skips      the filters that would be added, for the tests.
#
# WHAT IS SKIPPED. Exactly the modules `scripts/test-targets.sh oracle` and `kernel` select,
# by their `--skip suite::<module>::` filters, and nothing else: the library, fuzz_decoders,
# the doc-tests, every module no tier selects (the fixture-only ones) and any test file or
# module added later all stay in this tier, because the skip list names modules; it does not
# list the ones to keep. The unit tier's tests are cheap and are not skipped.
#
# TEST_REST_LIST, TEST_REST_LOGS, TEST_REST_DRY: a listing file and a log directory and "print the command instead", for the guard test
# (tests/scripts/test-suite-remainder.sh); otherwise `main --list` and tmp/logs.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$REPO"

modules_of() { # tier -> module names, from test-targets.sh's own skip list
    local tier=$1 all skipped
    all=$(cd tests && for f in *.rs; do n="${f%.rs}"; case "$n" in main|fuzz_decoders) ;; *) echo "$n" ;; esac; done | sort)
    skipped=$(scripts/test-targets.sh "$tier" | sed -n 's/^suite::\(.*\)::$/\1/p;' | sort)
    # test-targets prints "--skip" and "suite::name::" on separate lines.
    comm -23 <(printf '%s\n' "$all") <(printf '%s\n' "$skipped")
}

skips=()
for tier in oracle kernel; do
    while IFS= read -r m; do [ -n "$m" ] && skips+=(--skip "suite::$m::"); done < <(modules_of "$tier")
done

if [ "${1:-}" = --print-skips ]; then printf '%s\n' "${skips[@]}"; exit 0; fi

run() { # the final command; TEST_REST_DRY prints it (for the guard test)
    if [ -n "${TEST_REST_DRY:-}" ]; then printf 'would run: scripts/test.sh %s\n' "$*"; exit 0; fi
    exec scripts/test.sh "$@"
}

if [ -z "${TEST_REST_AFTER_TIERS:-}" ]; then
    run --locked --profile test
fi

LOGS="${TEST_REST_LOGS:-$REPO/tmp/logs}"
if [ -n "${TEST_REST_LIST:-}" ]; then
    listing=$(cat "$TEST_REST_LIST")
else
    listing=$(scripts/test.sh --locked --profile test --test main -- --list 2>/dev/null)
fi
missing=0
for tier in oracle kernel; do
    log="$LOGS/$tier.log"
    [ -f "$log" ] || { echo "test-rest.sh: $log is missing: the $tier tier did not run, so its tests would run nowhere" >&2; exit 1; }
    while IFS= read -r m; do
        [ -n "$m" ] || continue
        while IFS= read -r name; do
            if ! grep -aqF -- "test $name ... ok" "$log"; then
                missing=$((missing + 1)); [ "$missing" -gt 5 ] || echo "test-rest.sh: $name is listed in the $tier tier and has no ok line in $log" >&2
            fi
        done < <(printf '%s\n' "$listing" | sed -n "s/^\\(suite::$m::.*\\): test\$/\\1/p")
    done < <(modules_of "$tier")
done
if [ "$missing" -gt 0 ]; then
    echo "test-rest.sh: $missing listed test(s) did not run ok in the oracle and kernel tiers; the suite tier will not skip them, and fails instead" >&2
    exit 1
fi
run --locked --profile test -- "${skips[@]}"
