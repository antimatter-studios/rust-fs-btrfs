#!/usr/bin/env bash
# test.sh [cargo test args...]  run the suite in an owned scratch directory
# test.sh --print-temp-dir      print that directory and exit
#
# SCRATCH LIVES IN THE REPOSITORY, always: tmp/ (gitignored), and never
# the system temporary directory or a runner-supplied one. The oracle
# tools run inside the fs-linux-test-harness VM, which sees this
# repository at the path the host knows it by and nothing else of the
# host — so an image anywhere else is a path the tool asked to read it
# cannot open. The same rule is written in Rust in
# tests/support/src/lib.rs (select_temp_dir), and
# tests/test_contract.rs checks that no test writes anywhere else.
#
# FS_BTRFS_TEST_TMPDIR supplies an exact directory instead; it must be
# inside the repository, and it is the caller's to delete.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The release profile is for shipped artifacts. Unit tests use Cargo's test
# profile implicitly; the other tiers name it explicitly.
previous_arg=""
for arg in "$@"; do
    [[ "$arg" == -- ]] && break
    if [[ ( "$previous_arg" == --profile && "$arg" == release ) ||
          "$arg" == --release || "$arg" == -r || "$arg" == --profile=release ]]; then
        echo "test.sh: release optimisations are for shipped artifacts; use --profile test" >&2
        exit 2
    fi
    previous_arg="$arg"
done
RUN_DIR=""

cleanup() {
    if [[ -n "$RUN_DIR" && -d "$RUN_DIR" ]]; then
        find "$RUN_DIR" -depth -mindepth 1 -delete
        rmdir "$RUN_DIR"
    fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

if [[ -n "${FS_BTRFS_TEST_TMPDIR:-}" ]]; then
    case "$FS_BTRFS_TEST_TMPDIR" in
        "$REPO"/*) ;;
        *)
            echo "test.sh: FS_BTRFS_TEST_TMPDIR is $FS_BTRFS_TEST_TMPDIR, which is outside" >&2
            echo "         $REPO. The oracle tools run in the harness VM, which sees this" >&2
            echo "         repository and nothing else of the host." >&2
            exit 1
            ;;
    esac
    # An exact caller-supplied directory is not ours to delete.
    mkdir -p "$FS_BTRFS_TEST_TMPDIR"
else
    mkdir -p "$REPO/tmp"
    RUN_DIR="$(mktemp -d "$REPO/tmp/fs-btrfs-tests.XXXXXX")"
    export FS_BTRFS_TEST_TMPDIR="$RUN_DIR"
fi
export TMPDIR="$FS_BTRFS_TEST_TMPDIR"

if [[ "${1:-}" == "--print-temp-dir" ]]; then
    printf '%s\n' "$FS_BTRFS_TEST_TMPDIR"
    exit 0
fi

# The harness owns the shared guest. Run cargo in a session so the
# harness knows which tests are using it; ending a session leaves the
# guest up for the next run, and `vm:down` stops it when nobody remains.
# `vm.sh session` runs cargo directly inside the guest and on hosts
# without VM tools, so the same wrapper serves every test tier.
HARNESS="$REPO/../fs-linux-test-harness"
# `--features cli` builds the command-line tools (the `rust-fs-btrfs`
# target requires it), so every tier reaches their tests. The library a
# consumer links is built without it, and gains nothing from it. `ffi`
# builds the C ABI the capi suites call (#981).
WRAP=""
cargo_test() { # an optional wrapper in WRAP, then cargo's arguments
    if [[ -n "${TEST_SH_DRY:-}" ]]; then
        echo "would run: ${WRAP:+$WRAP }cargo test --features cli,ffi $*"
    elif [[ -x "$HARNESS/scripts/vm.sh" ]]; then
        # The Debian 12 guest, unless the caller chose another config:
        # `chore test:kernel-new` points this at the Debian 13 one.
        export FLTH_CONFIG="${FLTH_CONFIG:-$REPO/fs-linux-test-harness.toml}"
        ${WRAP:+"$WRAP"} "$HARNESS/scripts/vm.sh" session cargo test --features cli,ffi "$@"
    else
        ${WRAP:+"$WRAP"} cargo test --features cli,ffi "$@"
    fi
}

# FS_BTRFS_TEST_NOSYNC=1: the test files in tests/nosync/modules.txt run in a step of
# their own whose forced saves do nothing (tests/nosync/), and everything else as it
# always did. Linux only, and only for a whole tier: a listing, or a test asked for by
# name, runs once. tests/scripts/nosync-split.sh holds the split.
first=() quiet=() split=1 after=0 value="" chosen=0 main=0
for arg in "$@"; do
    if [[ -n "$value" ]]; then
        [[ "$value" != --test ]] || chosen=1
        [[ "$value $arg" != "--test main" ]] || main=1
        case "$value" in --test) ;; *) quiet+=("$value" "$arg") ;; esac
        first+=("$value" "$arg"); value=""
        continue
    fi
    case "$arg" in
        --) after=1; first+=(--); quiet+=(--test main --) ;;
        --test|--profile|--features|--skip|--test-threads) value="$arg" ;;
        --lib) chosen=1; first+=("$arg") ;;
        --test=*) chosen=1; [[ "$arg" != --test=main ]] || main=1; first+=("$arg") ;;
        --list|--bin|--bins|--bench|--benches|--example|--examples|--doc|--all-targets|-p|--package|--exact) split=0; first+=("$arg") ;;
        -*) first+=("$arg"); quiet+=("$arg") ;;
        *) split=0; first+=("$arg") ;;
    esac
done
# The files are modules of the `main` test program: another program, or the library
# alone, holds none of them.
[[ "$chosen" = 0 || "$main" = 1 ]] || split=0
[[ "$after" = 1 ]] || { first+=(--); quiet+=(--test main --); }
if [[ "${FS_BTRFS_TEST_NOSYNC:-}" != 1 || "$split" = 0 || -n "$value" || "$(uname -s)" != Linux ]]; then
    cargo_test "$@"
    exit
fi
# A step with no filter would run every test, those that prove saves too, so a list with
# no name in it is refused, and so is a line that is no name. Nothing has run yet.
LIST="$REPO/tests/nosync/modules.txt"
modules="$(awk '{ gsub(/\r/, ""); sub(/#.*/, ""); gsub(/^[ \t]+|[ \t]+$/, "") } $0 != ""' "$LIST")"
if [[ -z "$modules" ]]; then
    echo "test.sh: $LIST names no test file" >&2
    exit 1
fi
# The original tier filters can exclude tests from both passes. Record which
# main tests they select before adding either pass's filters.
listing_args=("${quiet[@]}")
while IFS= read -r module; do
    if [[ ! "$module" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then
        echo "test.sh: $LIST: '$module' is not the bare name of a test file" >&2
        exit 1
    fi
    first+=(--skip "suite::$module::")
    quiet+=("suite::$module::")
done <<<"$modules"
if [[ -z "${TEST_SH_DRY:-}" ]]; then
    if ! listing=$(cargo_test "${listing_args[@]}" --list 2>&1); then
        printf '%s\n' "$listing" >&2
        exit 1
    fi
    python3 "$REPO/scripts/test-outcomes.py" expect-main <<<"$listing"
fi
cargo_test "${first[@]}"
WRAP=tests/nosync/run.sh
[[ -n "${TEST_SH_DRY:-}" ]] || WRAP="$REPO/$WRAP"
cargo_test "${quiet[@]}"
