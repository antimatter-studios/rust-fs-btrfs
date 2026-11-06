#!/usr/bin/env bash
#
# fixture-pool-registry.sh — two fixture builds in one guest leave each other's
# pools alone (fs-linux-test-harness#157).
#
# THE DEVICE REGISTRY IS THE KERNEL'S, ONE FOR THE WHOLE GUEST. A multi-device
# pool mounts only when the kernel knows every member, and `mkfs.btrfs` or
# `btrfs device scan` is what tells it. `btrfs device scan --forget` with no
# device drops every member of every pool that is not mounted, whoever
# registered it. So on a shared guest one build's forget, between another's
# format and its mount, makes that mount fail for want of members.
#
# The stubs below model that rule and nothing else: a registry of devices, a
# forget that drops all unmounted ones or the ones named, and a pool mount that
# needs every member registered. They drive the real recipes, two at once, with
# the first build held between its pool's format and its mount. The real kernel
# runs the same recipes in `chore fixtures`.
#
#   bash tests/scripts/fixture-pool-registry.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RECIPES="$REPO/test-disks/guest-build-images.sh"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

mkdir -p "$REPO/tmp"
sandbox="$(mktemp -d "$REPO/tmp/fixture-pool-registry.XXXXXX")"
trap 'rm -rf "$sandbox"' EXIT
mkdir -p "$sandbox/bin"
export PRG_REAL_MKTEMP KERNEL="$sandbox/kernel" BTRFS_REGISTRY_DIR="$sandbox/registry" BTRFS_LOOP_DEV_DIR="$sandbox/kernel/dev"
PRG_REAL_MKTEMP="$(command -v mktemp)"

# --- the stubs: tests/scripts/support/registry-stubs.sh ----------------
# shellcheck source=tests/scripts/support/registry-stubs.sh
. "$REPO/tests/scripts/support/registry-stubs.sh"
write_registry_stubs "$sandbox/bin"

pid_first="" pid_second=""
start() { # start <name> <target>: a build in the background, in $pid_<name>
    mkdir -p "$sandbox/out-$1"
    ( PATH="$sandbox/bin:$PATH" exec bash "$RECIPES" "$sandbox/out-$1" "$2" ) > "$sandbox/$1.log" 2>&1 &
    eval "pid_$1=\$!"
}
finish() { # finish <name>: its status in $rc, bounded
    local pid n=0
    pid="$(eval echo "\$pid_$1")"
    while kill -0 "$pid" 2>/dev/null && [ "$n" -lt 600 ]; do sleep 0.1; n=$((n + 1)); done
    if kill -0 "$pid" 2>/dev/null; then kill -KILL "$pid" 2>/dev/null; { wait "$pid"; } 2>/dev/null; rc=hung; return; fi
    { wait "$pid"; } 2>/dev/null
    rc=$?
}
reach_gate() {
    local n=0
    while [ ! -e "$KERNEL/gate.reached" ] && [ "$n" -lt 600 ]; do sleep 0.1; n=$((n + 1)); done
    [ -e "$KERNEL/gate.reached" ]
}
fresh() { rm -rf "$KERNEL" "$BTRFS_REGISTRY_DIR" "$sandbox"/out-* "$sandbox"/*.log; mkdir -p "$KERNEL"; }

# --- 1. Another build's forget does not take a pool's members. -----------
fresh
: > "$KERNEL/gate"
start first pool
reach_gate || fail "the first build never reached its pool's mount ($(tail -n 3 "$sandbox/first.log"))"
start second cow
sleep 3
rm -f "$KERNEL/gate"
finish first
first_rc=$rc
finish second
[ "$first_rc" = 0 ] && ok "a pool mounts with another build running beside it" \
    || fail "a pool mounts with another build running beside it (status $first_rc): $(grep -h 'BTRFS\|mount:' "$sandbox/first.log" "$KERNEL/dmesg.log" 2>/dev/null | head -n 2)"
[ "$rc" = 0 ] && ok "and the other build finishes too" || fail "and the other build finishes too (status $rc): $(tail -n 2 "$sandbox/second.log")"

# --- 2. A second pool waits for the first, and says for whom. ------------
fresh
: > "$KERNEL/gate"
start first pool
reach_gate || fail "the first build never reached its pool's mount"
start second pool
sleep 3
registered="$(find "$KERNEL/reg" -type f 2>/dev/null | wc -l | tr -d ' ')"
if kill -0 "$pid_second" 2>/dev/null && [ "$registered" = 2 ]; then
    ok "a second pool waits, unformatted, while the first is between its format and its unmount"
else
    fail "a second pool waits, unformatted, while the first is between its format and its unmount ($registered devices registered; $(tail -n 1 "$sandbox/second.log"))"
fi
case "$(cat "$sandbox/second.log")" in
    *"waiting for the kernel's device registry, held by pid $pid_first"*) ok "naming who holds it" ;;
    *) fail "naming who holds it (got: $(grep -i wait "$sandbox/second.log" | head -n 1))" ;;
esac
rm -f "$KERNEL/gate"
finish first
first_rc=$rc
finish second
[ "$first_rc" = 0 ] && [ "$rc" = 0 ] && ok "and both pools are built" \
    || fail "and both pools are built (statuses $first_rc and $rc): $(tail -n 3 "$sandbox/first.log"; tail -n 3 "$sandbox/second.log")"
left="$(find "$KERNEL/reg" -type f 2>/dev/null)"
[ -z "$left" ] && ok "with nothing of theirs left in the registry" \
    || fail "with nothing of theirs left in the registry: $left"

# --- 3. No recipe forgets every device. ----------------------------------
found="$(grep -nE 'btrfs device scan --forget *(>|2>|\|\||$)' "$RECIPES")"
[ -z "$found" ] && ok "every forget in the recipes names its devices" \
    || fail "every forget in the recipes names its devices: $found"

if [ "$fails" -gt 0 ]; then
    echo "FAIL  $fails fixture-pool-registry violation(s)" >&2
    exit 1
fi
echo "PASS  two fixture builds in one guest leave each other's pools alone"
