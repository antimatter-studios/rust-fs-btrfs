#!/usr/bin/env bash
#
# vm-shared-guest-checkouts.sh — a main checkout and a git worktree of it use
# one shared guest with FLTH_SHARED_ROOT unset (#786, #813): one session per
# run on one boot, a build cache that lasts as long as the boot, a `down` that
# only the last user's end lets through, and an unfinished boot that is
# stopped or replaced. No step shuts the guest down for a run to pass.
#
# The real scripts/test.sh and the pinned sibling's real scripts, over its stub
# engine: no VM boots. `cargo` is a stand-in that makes one call into the guest.
#
#   bash tests/scripts/vm-shared-guest-checkouts.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
HARNESS="$REPO/../fs-linux-test-harness"
fails=0
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }
check() { # check <label> <command...>
    local label="$1"
    shift
    "$@" || fail "$label"
}

# NOTHING SKIPS: without the harness sibling this proves nothing.
for need in scripts/vm.sh scripts/vm-session.sh tests/stubs/engine.sh; do
    if [ ! -f "$HARNESS/$need" ]; then
        echo "not ok the fs-linux-test-harness sibling has no $need -- run 'chore siblings'" >&2
        echo "FAIL  vm-shared-guest-checkouts could not run" >&2
        exit 1
    fi
done

mkdir -p "$REPO/tmp"
sandbox="$(mktemp -d "$REPO/tmp/vm-shared-guest-checkouts.XXXXXX")"
pids=""
cleanup() {
    local pid
    rm -f "$sandbox/stub"/hold.* "$sandbox/stub/gate_up"
    for pid in $pids; do kill -TERM -- "-$pid" 2>/dev/null; done
    wait 2>/dev/null
    rm -rf "$sandbox"
}
trap cleanup EXIT

MAIN="$sandbox/main"
TREE="$sandbox/worktree"
H="$sandbox/fs-linux-test-harness"
STUB="$sandbox/stub"
mkdir -p "$MAIN/scripts" "$H" "$sandbox/bin" "$STUB"
cp "$REPO/scripts/test.sh" "$MAIN/scripts/"
cp "$REPO/fs-linux-test-harness.toml" "$MAIN/"
printf '#!/usr/bin/env bash\nexit 0\n' > "$MAIN/scripts/vm-setup.sh"
chmod +x "$MAIN/scripts/"*.sh
cp -R "$HARNESS/scripts" "$H/"
cp "$HARNESS/tests/stubs/engine.sh" "$H/scripts/lib/engine.sh"
printf '#!/usr/bin/env bash\nexit 0\n' > "$H/scripts/host-tools.sh"
chmod +x "$H/scripts/"*.sh

unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR
quiet_git() { git -c user.name=t -c user.email=t@example.invalid -c core.hooksPath=/dev/null "$@" >/dev/null 2>&1; }
# shellcheck disable=SC2015  # any step failing ends the guard
quiet_git init "$MAIN" && quiet_git -C "$MAIN" add -A && quiet_git -C "$MAIN" commit -m init &&
    quiet_git -C "$MAIN" worktree add "$TREE" -b other ||
    { echo "FAIL  vm-shared-guest-checkouts could not make its checkouts" >&2; exit 1; }

# One call into the guest, then wait for as long as the guard holds the run.
cat > "$sandbox/bin/cargo" <<STUB
#!/usr/bin/env bash
name="\$(basename "\$PWD")"
if ! "$H/scripts/vm.sh" run true > "$STUB/call.\$name.log" 2>&1; then
    cat "$STUB/call.\$name.log" >&2
    exit 1
fi
: > "$STUB/ready.\$name"
tries=0
while [ -e "$STUB/hold.\$name" ] && [ "\$tries" -lt 1200 ]; do
    sleep 0.05
    tries=\$((tries + 1))
done
STUB
# A guest script runs on this host here, so its shutdown only logs.
printf '#!/bin/sh\necho "shutdown $*" >> "%s/calls"\n' "$STUB" > "$sandbox/bin/shutdown"
chmod +x "$sandbox/bin/"*

export PATH="$sandbox/bin:$PATH"
export FLTH_TEST_STUB="$STUB"
export FLTH_TEST_GUEST_BASH="${FLTH_TEST_GUEST_BASH:-bash}"
export FLTH_CACHE_DIR="$sandbox/cache"
export FLTH_STATE_DIR="$sandbox/state"
export FLTH_WATCHDOG=off
unset FLTH_SHARED_ROOT FLTH_CONFIG FLTH_RUN_ID FLTH_GUEST FS_BTRFS_TEST_TMPDIR
unset FLTH_SHARED_CPUS FLTH_SHARED_DISK
export FLTH_SHARED_MEMORY=1664M  # as CI sizes it, inside the harness's CI QEMU budget
# shellcheck source=../script-support/host-memory.sh
source "$REPO/tests/script-support/host-memory.sh"
give_host_memory "$sandbox" 65536
echo absent > "$STUB/state"
: > "$STUB/calls"
: > "$STUB/guest-tools"

vm() { (cd "$MAIN" && "$H/scripts/vm.sh" "$@"); }
state_is() { [ "$(cat "$STUB/state")" = "$1" ]; }
count() { grep -c -- "$1" "$2" 2>/dev/null || true; }
boots() { count '^up' "$STUB/calls"; }
consumer_cache_binds() { count "^mount --bind $STUB/guest-lib/consumers/rust-fs-btrfs/var-cache " "$STUB/guest-tools"; }
run_cache_binds() { count "^mount --bind $STUB/guest-lib/runs/[^ ]*/var-cache " "$STUB/guest-tools"; }
machine_of() { (cd "$1" && "$H/scripts/vm.sh" config) | sed -n 's/^machine=//p'; }
wait_for() { # wait_for <file>, 60 s at most
    local tries=0
    until [ -e "$1" ] || [ "$tries" -ge 1200 ]; do
        sleep 0.05
        tries=$(( tries + 1 ))
    done
    [ -e "$1" ]
}
run() { (cd "$1" && scripts/test.sh --test oracle_stand_in) > "$STUB/out.$(basename "$1")" 2>&1; }
# start <tree>: a run in a process group of its own; sets `started`.
start() {
    set -m
    (cd "$1" && exec scripts/test.sh --test oracle_stand_in) > "$STUB/out.$(basename "$1")" 2>&1 &
    started=$!
    set +m
    pids="$pids $started"
}
show() { cat "$STUB"/out.* >&2 2>/dev/null; }

# --- 1. Both checkouts resolve one shared guest, with nothing set. --------
machine="$(machine_of "$MAIN")"
case "$machine" in
    "$FLTH_CACHE_DIR"/machines/shared-*) ;;
    *) fail "the main checkout resolves the shared guest (got: $machine)" ;;
esac
check "the worktree resolves the same shared guest" [ "$(machine_of "$TREE")" = "$machine" ]

# --- 2. Two runs at once: one boot, two trees, one build cache each. ------
: > "$STUB/hold.main"
: > "$STUB/hold.worktree"
start "$MAIN"; main_pid=$started
wait_for "$STUB/ready.main" || { fail "the main checkout's run reaches the guest"; show; }
start "$TREE"; tree_pid=$started
wait_for "$STUB/ready.worktree" || { fail "the worktree's run reaches the guest"; show; }
check "one boot serves both runs (boots: $(boots))" [ "$(boots)" = 1 ]
check "the main checkout's tree is attached" grep -q "^attach [^ ]* $MAIN\$" "$STUB/calls"
check "the worktree's tree is attached" grep -q "^attach [^ ]* $TREE\$" "$STUB/calls"
check "the first run takes the consumer's build cache" [ "$(consumer_cache_binds)" = 1 ]
check "a second run at once gets a cache of its own" [ "$(run_cache_binds)" = 1 ]

# --- 3. Only the last user's end lets `down` stop the guest. --------------
vm down >/dev/null 2>&1
check "down leaves the guest up beside two runs" state_is running
rm -f "$STUB/hold.main"
wait "$main_pid" || { fail "the main checkout's run passes"; show; }
vm down >/dev/null 2>&1
check "down leaves the guest up beside the last run" state_is running
rm -f "$STUB/hold.worktree"
wait "$tree_pid" || { fail "the worktree's run passes"; show; }
check "a run's end leaves the guest up" state_is running
pids=""
vm down >/dev/null 2>&1 || fail "down succeeds once nobody uses the guest"
check "down stops the guest once nobody uses it" state_is stopped
check "the build cache goes with the boot" [ ! -e "$STUB/guest-lib" ]

# --- 4. The cache is kept from run to run while the guest is up. ----------
: > "$STUB/calls"
: > "$STUB/guest-tools"
run "$MAIN" || { fail "a run on a new boot passes"; show; }
run "$TREE" || { fail "the next run on that boot passes"; show; }
check "both runs use one boot (boots: $(boots))" [ "$(boots)" = 1 ]
check "each in turn takes the consumer's build cache" [ "$(consumer_cache_binds)" = 2 ]
check "and the guest is left up, with no shutdown asked for" state_is running
vm down >/dev/null 2>&1 || fail "down succeeds after the runs"

# --- 5. A run interrupted while it boots leaves no half-made guest. -------
echo absent > "$STUB/state"
: > "$STUB/calls"
rm -f "$STUB/gate_up.reached"
: > "$STUB/gate_up"
start "$MAIN"; main_pid=$started
wait_for "$STUB/gate_up.reached" || { fail "the run reaches its boot"; show; }
kill -TERM -- "-$main_pid" 2>/dev/null
if wait "$main_pid"; then fail "an interrupted run does not report success"; fi
pids=""
rm -f "$STUB/gate_up"
check "no guest is left running by an interrupted boot" [ "$(cat "$STUB/state")" != running ]
check "no unfinished boot is left recorded" [ ! -e "$machine/boot-unfinished" ]
run "$TREE" || { fail "the worktree's run boots after the interrupted one"; show; }

# --- 6. A boot that was killed outright is stopped, or replaced. ----------
: > "$machine/boot-unfinished"
vm reap >/dev/null 2>&1 || fail "reap succeeds"
check "reap stops a boot that did not finish" state_is stopped
echo running > "$STUB/state"
: > "$machine/boot-unfinished"
: > "$STUB/calls"
run "$TREE" || { fail "a run replaces a boot that did not finish"; show; }
check "the unfinished guest is stopped first" grep -q '^down' "$STUB/calls"
check "and a new one is booted" [ "$(boots)" = 1 ]
check "which is recorded as finished" [ ! -e "$machine/boot-unfinished" ]

if [ "$fails" -gt 0 ]; then
    echo "FAIL  $fails vm-shared-guest-checkouts violation(s)" >&2
    exit 1
fi
echo "PASS  a checkout and its worktree share one guest, its cache and its shutdown rules"
