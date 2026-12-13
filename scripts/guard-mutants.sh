#!/usr/bin/env bash
# guard-mutants.sh  prove that each named refusal has a test that catches its removal
#
# A refusal kept "until there is proof" is only kept while some test fails
# without it. For each guard listed below this script removes it from the
# source, runs the one test that is meant to catch that, and fails unless the
# test fails with its own message. The source is put back afterwards, on
# success, failure or interruption, and a source that no longer holds the
# exact guard text fails too: a moved guard needs this list moved with it.
#
# It needs the fixtures the named tests read, so CI runs it in the x86_64
# test job, after `chore test` built them.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO"

saved=""
target=""
restore() {
    if [[ -n "$saved" && -f "$saved" ]]; then
        cp "$saved" "$target"
        rm -f "$saved"
    fi
}
trap restore EXIT
trap 'exit 129' HUP INT TERM

# mutant FILE TEST EXPECTED  (the guard's exact text on stdin, then a line
# holding only ---, then its replacement)
mutant() {
    local file="$1" test="$2" expected="$3" spec old new log status
    spec="$(cat)"
    old="${spec%%$'\n'---$'\n'*}"
    new="${spec#*$'\n'---$'\n'}"
    target="$file"
    saved="$(mktemp "$REPO/tmp/guard-mutant.XXXXXX")"
    cp "$file" "$saved"
    OLD="$old" NEW="$new" python3 - "$file" <<'EOF'
import os, sys
path = sys.argv[1]
text = open(path).read()
old, new = os.environ["OLD"], os.environ["NEW"]
count = text.count(old)
if count != 1:
    sys.exit(f"guard-mutants: {path} holds the guard {count} times, not once; update scripts/guard-mutants.sh")
open(path, "w").write(text.replace(old, new))
EOF
    log="$REPO/tmp/logs/guard-mutant-${test##*::}.log"
    set +e
    scripts/test.sh --locked --profile test --test main "$test" -- --exact >"$log" 2>&1
    status=$?
    set -e
    restore
    saved=""
    if [[ $status -eq 0 ]]; then
        echo "guard-mutants: FAIL: $test passes with the guard removed from $file" >&2
        tail -20 "$log" >&2
        return 1
    fi
    if ! grep -qF -- "$expected" "$log"; then
        echo "guard-mutants: FAIL: $test did not fail with its own message ($expected)" >&2
        tail -40 "$log" >&2
        return 1
    fi
    if ! grep -qF -- "test $test ... FAILED" "$log"; then
        echo "guard-mutants: FAIL: $test did not run and fail" >&2
        tail -40 "$log" >&2
        return 1
    fi
    echo "ok - removing the guard in $file makes $test fail"
}

mkdir -p tmp/logs

# #817 REPLAY-03: an exists-only inode whose committed extended-reference
# name lies in a logged index range is refused before any write.
mutant src/log_tree.rs \
    suite::log_replay_removed_extref::an_exists_only_inode_losing_an_extended_reference_name_is_refused_without_writing \
    "removing a committed extended-reference name must be refused with DirtyLog" <<'EOF'
                            if dirs.contains(&parent) && in_logged_range(parent, index) {
                                return Err(Error::DirtyLog);
                            }
                            *names.entry(ino).or_default() += 1;
---
                            let _ = (parent, index);
                            *names.entry(ino).or_default() += 1;
EOF
