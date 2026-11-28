#!/usr/bin/env bash
#
# vm-shared-only-contract.sh — nothing in this repository still describes the
# harness's old model (#786, #813): a machine-wide slot, a variable it no
# longer reads, a build cache that outlives the guest, or a teardown when a run
# ends. And no workflow shuts the guest down: a runner is thrown away with it.
#
# CHANGELOG.md is the record of what shipped, so it is not read.
#
#   bash tests/scripts/vm-shared-only-contract.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
SELF=tests/scripts/vm-shared-only-contract.sh
# Its subject is the variable left unset, so it names it.
CHECKOUTS=tests/scripts/vm-shared-guest-checkouts.sh

SLOTS='vm:slot|vm-slot|FLTH_SLOT|FLTH_KEEP_VM'
ROOT_VARIABLE='FLTH_SHARED_ROOT'
PROMISES='outlives .?vm:down|retries the teardown|harness slot'
SHUTDOWN='vm:(down|destroy)|vm\.sh"? +(down|destroy)'

# violations <root>: the paths to read come on stdin; prints every violation.
violations() {
    local root="$1" path
    while IFS= read -r path; do
        case "$path" in CHANGELOG.md | "$SELF") continue ;; esac
        [ -f "$root/$path" ] || continue
        printf '%s\n' "$path" | grep -E -- "$SLOTS" | sed 's/^/slot in a file name: /'
        grep -IHnE -- "$SLOTS|$PROMISES" "$root/$path" /dev/null
        [ "$path" = "$CHECKOUTS" ] || grep -IHnE -- "$ROOT_VARIABLE" "$root/$path" /dev/null
        case "$path" in
            .github/workflows/*) grep -IHnE -- "$SHUTDOWN" "$root/$path" /dev/null ;;
        esac
    done
}

fails=0
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

# --- The control: every rule finds a planted violation. -------------------
mkdir -p "$REPO/tmp"
sandbox="$(mktemp -d "$REPO/tmp/vm-shared-only-contract.XXXXXX")"
trap 'rm -rf "$sandbox"' EXIT
mkdir -p "$sandbox/.github/workflows" "$sandbox/tests"
plant() { # plant <path> <line>
    printf '%s\n' "$2" > "$sandbox/$1"
    [ -n "$(printf '%s\n' "$1" | violations "$sandbox")" ] || fail "the guard misses '$2' in $1"
}
plant chores.yml 'chore vm:slot:status'
plant tests/a.sh 'unset FLTH_KEEP_VM'
plant tests/b.sh 'export FLTH_SHARED_ROOT=/srv'
# shellcheck disable=SC2016  # the backticks are the planted text
plant tests/c.sh '# it outlives `vm:down`'
plant tests/d.md '- A tier retries the teardown.'
plant tests/vm-slot-name.sh 'true'
plant .github/workflows/x.yml '      - run: chore vm:down'
plant .github/workflows/y.yml '      - run: ../fs-linux-test-harness/scripts/vm.sh destroy'
printf '%s\n' '# the shared guest stays up' > "$sandbox/tests/clean.sh"
[ -z "$(echo tests/clean.sh | violations "$sandbox")" ] || fail "the guard rejects a clean file"

# --- The repository. ------------------------------------------------------
files="$(git -C "$REPO" ls-files)" || files=""
[ -n "$files" ] || fail "git lists no files to read"
found="$(printf '%s\n' "$files" | violations "$REPO")"
if [ -n "$found" ]; then
    printf '%s\n' "$found" | sed "s|^$REPO/||" >&2
    fail "the repository still describes the old harness model"
fi

if [ "$fails" -gt 0 ]; then
    echo "FAIL  $fails vm-shared-only-contract violation(s)" >&2
    exit 1
fi
echo "PASS  the repository describes only the shared guest"
