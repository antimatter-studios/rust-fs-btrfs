#!/usr/bin/env bash
# test-outcomes.sh -- scripts/test-outcomes.py names every test a cargo log ran,
# with its outcome, and refuses a log that does not account for every test it
# says it ran. Checked against a synthetic log, so it needs no build.
#
#   bash tests/scripts/test-outcomes.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TOOL="$REPO/scripts/test-outcomes.py"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

work="$(mktemp -d "${TMPDIR:-/tmp}/test-outcomes.XXXXXX")"
trap 'rm -rf "$work"' EXIT

esc=$'\x1b'
cat > "$work/a.log" <<LOG
${esc}[1m${esc}[92m     Running${esc}[0m unittests src/lib.rs (target/debug/deps/rust_fs-6f5551945c596528)

running 2 tests
test tree::tests::reads ... ok
test shared_name ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

${esc}[1m${esc}[92m     Running${esc}[0m tests/readback.rs (target/debug/deps/readback-0123456789abcdef)

running 3 tests
test shared_name ... ok
test slow_one ... ignored, needs the VM
test broken ... FAILED

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s

   Doc-tests rust_fs

running 1 test
test src/lib.rs - open (line 12) ... ok
LOG

want=$(printf '%s\n' \
    $'Doc-tests rust_fs::src/lib.rs - open (line 12)\tok' \
    $'tests/readback.rs::broken\tFAILED' \
    $'tests/readback.rs::shared_name\tok' \
    $'tests/readback.rs::slow_one\tignored' \
    $'unittests src/lib.rs::shared_name\tok' \
    $'unittests src/lib.rs::tree::tests::reads\tok')
if got=$(python3 -I "$TOOL" list "$work/a.log") && [ "$got" = "$want" ]; then
    ok "list names every test by its target, with its outcome"
else
    fail "list names every test by its target, with its outcome"
fi

python3 -I "$TOOL" list "$work/a.log" "$work/a.tsv"
if python3 -I "$TOOL" compare "$work/a.tsv" "$work/a.tsv" >/dev/null; then
    ok "a list matches itself"
else
    fail "a list matches itself"
fi

sed 's/^test slow_one .*/test slow_one ... ok/' "$work/a.log" > "$work/changed.log"
python3 -I "$TOOL" list "$work/changed.log" "$work/changed.tsv"
if out=$(python3 -I "$TOOL" compare "$work/a.tsv" "$work/changed.tsv"); then
    fail "an outcome that changed is a difference"
elif grep -qxF $'changed\ttests/readback.rs::slow_one\tignored -> ok' <<< "$out"; then
    ok "an outcome that changed is a difference, and names the test"
else
    fail "an outcome that changed names the test"
fi

sed 's/^test broken .*/test renamed ... FAILED/' "$work/a.log" > "$work/renamed.log"
python3 -I "$TOOL" list "$work/renamed.log" "$work/renamed.tsv"
out=$(python3 -I "$TOOL" compare "$work/a.tsv" "$work/renamed.tsv")
status=$?
if [ "$status" -ne 0 ] && grep -qxF $'added\ttests/readback.rs::renamed\tFAILED' <<< "$out" &&
   grep -qxF $'removed\ttests/readback.rs::broken\tFAILED' <<< "$out"; then
    ok "a renamed test is one removed and one added"
else
    fail "a renamed test is one removed and one added"
fi

grep -v '^test slow_one ' "$work/a.log" > "$work/short.log"
if python3 -I "$TOOL" list "$work/short.log" "$work/short.tsv" 2>/dev/null; then
    fail "a target with fewer outcomes than it ran is refused"
elif [ -e "$work/short.tsv" ]; then
    fail "a refused log writes no list"
else
    ok "a target with fewer outcomes than it ran is refused, and writes no list"
fi

: > "$work/empty.log"
if python3 -I "$TOOL" list "$work/empty.log" >/dev/null 2>&1; then
    fail "a log with no tests is refused"
else
    ok "a log with no tests is refused"
fi

# The catalog comes from the same tier's filters before the two passes add
# their own. Other tiers can own tests that both of these passes filter out.
cat > "$work/split.log" <<'LOG'
test-outcomes: split tests/main.rs expects 2 381a1b7d15b61c2a6c0649776215dda29d1bad8fac1aa1d46d7b545bb050d22d
     Running tests/main.rs (target/debug/deps/main-0123456789abcdef)
running 1 test
test suite::plain::kept - should panic ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.01s
     Running tests/main.rs (target/debug/deps/main-0123456789abcdef)
running 1 test
test suite::quiet::kept ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.01s
LOG
want=$'tests/main.rs::suite::plain::kept - should panic\tok\ntests/main.rs::suite::quiet::kept\tok'
if got=$(python3 -I "$TOOL" list "$work/split.log") && [ "$got" = "$want" ]; then
    ok "two disjoint passes cover the tier and list each test once"
else
    fail "two disjoint passes cover the tier and list each test once"
fi

refuse() {
    local case_name=$1 message=$2 error
    if error=$(python3 -I "$TOOL" list "$work/$case_name.log" "$work/$case_name.tsv" 2>&1); then
        fail "$case_name log was accepted"
    elif [[ "$error" != *"$message"* || -e "$work/$case_name.tsv" ]]; then
        fail "$case_name log was refused for the wrong reason: $error"
    else
        ok "$case_name log was refused: $message"
    fi
}

sed 's/suite::quiet::kept/suite::plain::kept - should panic/' "$work/split.log" > "$work/double.log"
refuse double "two outcomes for tests/main.rs::suite::plain::kept"
sed 's/suite::quiet::kept/suite::quiet::different/' "$work/split.log" > "$work/lost.log"
refuse lost "split outcomes do not match the test listing"
sed '/^test suite::quiet::kept/d; 7,$s/running 1 test/running 0 tests/; 7,$s/1 passed/0 passed/' \
    "$work/split.log" > "$work/omitted.log"
refuse omitted "split outcomes do not match the test listing"
tail -n +2 "$work/split.log" > "$work/unplanned.log"
refuse unplanned "target ran twice: tests/main.rs"

sed -n '1,5p' "$work/split.log" > "$work/one-pass.log"
refuse one-pass "expected two passes for tests/main.rs"

# Run the split wrapper with a stand-in Cargo and no harness or build.
if [ "$(uname -s)" = Linux ]; then
    mkdir -p "$work/repo/scripts" "$work/repo/tests/nosync" "$work/bin"
    cp "$REPO/scripts/test.sh" "$TOOL" "$work/repo/scripts/"
    printf 'quiet\n' > "$work/repo/tests/nosync/modules.txt"
    printf '#!/bin/sh\nexec "$@"\n' > "$work/repo/tests/nosync/run.sh"
    cat > "$work/bin/cargo" <<'STUB'
#!/usr/bin/env bash
set -eu
case " $* " in
    *" --test main -- --skip suite::other:: --list ")
        printf 'suite::quiet::kept: test\nsuite::plain::kept: test\n\n2 tests, 0 benchmarks\n'
        echo '     Running tests/main.rs (target/debug/deps/main-0123456789abcdef)' >&2
        ;;
    *" --skip suite::other:: --skip suite::quiet:: ") sed -n '2,5p' "$SPLIT_FIXTURE" ;;
    *" --skip suite::other:: suite::quiet:: ") sed -n '6,9p' "$SPLIT_FIXTURE" ;;
    *) echo "unexpected Cargo arguments: $*" >&2; exit 1 ;;
esac
STUB
    chmod +x "$work/bin/cargo" "$work/repo/tests/nosync/run.sh"
    if (cd "$work/repo" && env -u TEST_SH_DRY -u FS_BTRFS_TEST_TMPDIR \
            PATH="$work/bin:$PATH" SPLIT_FIXTURE="$work/split.log" FS_BTRFS_TEST_NOSYNC=1 \
            scripts/test.sh --locked --lib --test main -- --skip suite::other::) > "$work/wrapper.log" 2>&1 &&
       got=$(python3 -I "$TOOL" list "$work/wrapper.log") && [ "$got" = "$want" ]; then
        ok "the split runner records the original tier's test listing"
    else
        cat "$work/wrapper.log" >&2
        fail "the split runner records the original tier's test listing"
    fi
fi

[ "$fails" -eq 0 ]
