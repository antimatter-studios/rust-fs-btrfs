#!/usr/bin/env bash
# Check each suite's minimum against the whole-suite Cargo log.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
FLOORS="$REPO/.github/test-floors.txt"
[ "$#" -ge 1 ] || { echo "usage: test-suite-floors.sh LOG..." >&2; exit 2; }
LOGS=("$@")

awk '
    NR == FNR {
        if ($1 != "" && $1 !~ /^#/) floor[$1] = $2
        next
    }
    { gsub(/\033\[[0-9;]*[a-zA-Z]/, ""); gsub(/\\/, "/") }
    /^[[:space:]]*Running unittests/ { target = "lib"; next }
    /^[[:space:]]*Running tests\// {
        target = $2
        sub(/^tests\//, "", target)
        sub(/\.rs$/, "", target)
        next
    }
    /^[[:space:]]*Doc-tests/ { target = ""; next }
    target == "main" && /^test suite::[^:]+::.* \.\.\. ok$/ {
        split($2, name, "::")
        passed[name[2]]++
    }
    target != "main" && target != "" && /^test result: ok\. [0-9]+ passed/ {
        passed[target] += $4
    }
    END {
        for (suite in floor) {
            checked++
            if (passed[suite] < floor[suite]) {
                printf "::error::%s passed %d tests, floor is %d\n", suite, passed[suite], floor[suite]
                failed = 1
            }
        }
        if (!checked) {
            print "::error::no suite floors configured"
            exit 1
        }
        if (failed) exit 1
        printf "suite: %d suites met their floors\n", checked
    }
' "$FLOORS" "${LOGS[@]}"
