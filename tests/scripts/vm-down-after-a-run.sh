#!/usr/bin/env bash
#
# vm-down-after-a-run.sh — a test run ends its harness session however it
# ends, leaving the shared guest available to the next run (#141).
#
# THE LEAK. An oracle or kernel test boots the VM from inside its own
# process (`vm.sh up`, tests/support/src/oracle.rs). The harness records
# each run as a session so `vm:down` cannot stop the shared guest while a
# run is active. A finished run must release its session, but leave the
# guest up for the next consumer.
#
# What is driven here is the real scripts/test.sh and the real harness
# scripts (vm.sh, vm-session.sh) from the pinned sibling,
# with only the harness's engine swapped for its own stub — so no VM, no
# KVM and no root. `cargo` is a stand-in that does what an oracle test
# process does: `vm.sh up`, then pass, fail, or wait to be killed.
#
# And the negative arm: a run must never end another repository's
# session or stop the shared guest while that session is active.
#
#   bash tests/scripts/vm-down-after-a-run.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
HARNESS="$REPO/../fs-linux-test-harness"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

# NOTHING SKIPS: without the harness sibling this proves nothing, so it
# fails and names the task that provides it.
for need in scripts/vm.sh scripts/vm-session.sh tests/stubs/engine.sh; do
    if [ ! -f "$HARNESS/$need" ]; then
        echo "not ok the fs-linux-test-harness sibling has no $need -- run 'chore siblings'" >&2
        echo "FAIL  vm-down-after-a-run could not run" >&2
        exit 1
    fi
done

mkdir -p "$REPO/tmp"
sandbox="$(mktemp -d "$REPO/tmp/vm-down-after-a-run.XXXXXX")"
trap 'rm -rf "$sandbox"' EXIT

# The layout test.sh resolves its sibling from: <dir>/repo beside
# <dir>/fs-linux-test-harness.
SUT="$sandbox/repo"
H="$sandbox/fs-linux-test-harness"
mkdir -p "$SUT/scripts" "$H" "$sandbox/bin" "$sandbox/stub"
cp "$REPO/scripts/test.sh" "$SUT/scripts/"
cp "$REPO/fs-linux-test-harness.toml" "$SUT/"
# The setup script runs on the host under the stub engine; it must do nothing.
printf '#!/usr/bin/env bash\nexit 0\n' > "$SUT/scripts/vm-setup.sh"
cp -R "$HARNESS/scripts" "$H/"
cp "$HARNESS/tests/stubs/engine.sh" "$H/scripts/lib/engine.sh"
mv "$H/scripts/vm.sh" "$H/scripts/vm-real.sh"
cat > "$H/scripts/vm.sh" <<'WRAPPER'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$FLTH_TEST_STUB/vm-calls"
exec "$(dirname "$0")/vm-real.sh" "$@"
WRAPPER
host_tools() { printf '#!/usr/bin/env bash\nexit %s\n' "$1" > "$H/scripts/host-tools.sh"; }
host_tools 0

# What an oracle test process does with the VM, then how it ends.
cat > "$sandbox/bin/cargo" <<STUB
#!/usr/bin/env bash
if [ "\${CARGO_STUB:-}" = no-vm ]; then exit 0; fi
if ! "$H/scripts/vm.sh" up > "\$FLTH_TEST_STUB/up.log" 2>&1; then
    echo "the stand-in cargo's vm.sh up failed:" >&2
    cat "\$FLTH_TEST_STUB/up.log" >&2
    exit 1
fi
case "\${CARGO_STUB:-pass}" in
    pass) exit 0 ;;
    fail) exit 101 ;;
    hang) : > "\$FLTH_TEST_STUB/cargo-ready"; sleep 30 & wait \$! ;;
esac
STUB
chmod +x "$sandbox/bin/cargo" "$SUT/scripts/test.sh" "$H/scripts/"*.sh

export PATH="$sandbox/bin:$PATH"
export FLTH_TEST_STUB="$sandbox/stub"
# The stub engine runs guest scripts with this interpreter (harness v0.5.4).
export FLTH_TEST_GUEST_BASH="${FLTH_TEST_GUEST_BASH:-bash}"
export FLTH_CACHE_DIR="$sandbox/cache"
export FLTH_STATE_DIR="$sandbox/state"
unset FLTH_CONFIG FLTH_GUEST FS_BTRFS_TEST_TMPDIR
unset FLTH_SHARED_MEMORY FLTH_SHARED_CPUS FLTH_SHARED_DISK
export FLTH_CONFIG="$SUT/fs-linux-test-harness.toml"
# The harness's memory admission, at CI's guest size (FLTH_SHARED_MEMORY in the
# workflows), answered by this guard and not by the machine running it. The
# harness since v0.13.0 refuses a CI guest over its 3072 MiB QEMU budget, so a
# 4 GiB guest here would test a size CI can no longer boot.
export FLTH_SHARED_MEMORY=1664M
# No test here is about the watchdog, which would outlive the test by a minute.
export FLTH_WATCHDOG=off
# shellcheck source=../script-support/host-memory.sh
source "$REPO/tests/script-support/host-memory.sh"
give_host_memory "$sandbox" 65536

reset() { rm -rf "$FLTH_CACHE_DIR/machines"; echo absent > "$FLTH_TEST_STUB/state"; : > "$FLTH_TEST_STUB/calls"; : > "$FLTH_TEST_STUB/vm-calls"; }
vm_cmd() { (cd "$SUT" && "$H/scripts/vm.sh" "$@"); }
vm_state() { cat "$FLTH_TEST_STUB/state"; }
run() { (cd "$SUT" && scripts/test.sh --test oracle_stand_in) > "$sandbox/out" 2>&1; }

expect_session_ended() {
    # expect_session_ended <how the run ended>
    if grep -q '^session cargo test ' "$FLTH_TEST_STUB/vm-calls" &&
        grep -q '^session-begin ' "$FLTH_TEST_STUB/vm-calls" &&
        grep -q '^session-end ' "$FLTH_TEST_STUB/vm-calls"; then
        ok "$1: cargo ran in a completed harness session"
    else
        fail "$1: cargo ran in a completed harness session"
    fi
    [ "$(vm_state)" = running ] && ok "$1: the shared guest stays up" \
                                || fail "$1: the shared guest stays up (state: $(vm_state))"
    if vm_cmd down >/dev/null 2>&1; then
        ok "$1: the session ended, so down can stop the guest"
    else
        fail "$1: the session ended, so down can stop the guest"
    fi
    [ "$(vm_state)" = stopped ] && ok "$1: an explicit down stops the guest" \
                                || fail "$1: an explicit down stops the guest (state: $(vm_state))"
}

# --- 1. A run that PASSES ends its session. ------------------------------
reset
CARGO_STUB=pass run; rc=$?
if [ "$rc" = 0 ]; then
    ok "a passing run exits 0"
else
    fail "a passing run exits 0 (got $rc)"
    cat "$sandbox/out" >&2
fi
expect_session_ended "a passing run"

# --- 2. A run that FAILS gives it back, and keeps its own status. --------
reset
CARGO_STUB=fail run; rc=$?
[ "$rc" = 101 ] && ok "a failing run keeps cargo's status" || fail "a failing run keeps cargo's status (got $rc)"
expect_session_ended "a failing run"

# --- 3. A run KILLED by a signal gives it back. ---------------------------
#
# Sent to the run's whole process group, as Ctrl-C or a job's timeout
# does. Job control gives the background run a group of its own.
reset
set -m
(cd "$SUT" && CARGO_STUB=hang exec scripts/test.sh --test oracle_stand_in) >/dev/null 2>&1 &
pid=$!
set +m
tries=0
until [ -f "$FLTH_TEST_STUB/cargo-ready" ] || [ "$tries" -ge 200 ]; do
    sleep 0.05; tries=$(( tries + 1 ))
done
[ -f "$FLTH_TEST_STUB/cargo-ready" ] && ok "the killed run had booted the VM first" \
                            || fail "the killed run had booted the VM first (state: $(vm_state))"
kill -TERM -- "-$pid" 2>/dev/null
wait "$pid"; rc=$?
[ "$rc" != 0 ] && ok "a run killed by TERM does not report success" \
               || fail "a run killed by TERM does not report success"
expect_session_ended "a run killed by TERM"

# --- 4. A run never ends another live session. ---------------------------
reset
vm_cmd up >/dev/null 2>&1 || fail "the shared guest boots for another session"
sleep 30 & owner=$!
vm_cmd session-begin "$owner" || fail "another live session is registered"
CARGO_STUB=pass run; rc=$?
[ "$rc" = 0 ] && ok "a passing run beside another session exits 0" || fail "a passing run beside another session exits 0 (got $rc)"
vm_cmd down >/dev/null 2>&1 && ok "down leaves the guest up while another session is active" \
                            || fail "down leaves the guest up while another session is active"
[ "$(vm_state)" = running ] && ok "the other session's guest remains running" \
                            || fail "the other session's guest remains running (state: $(vm_state))"
vm_cmd session-end "$owner" || fail "the other live session ends"
kill "$owner" 2>/dev/null
wait "$owner" 2>/dev/null
vm_cmd down >/dev/null 2>&1 && ok "down succeeds after the last session ends" \
                            || fail "down succeeds after the last session ends"

# --- 5. Where there is no VM to own, there is no session. ----------------
#
# In the guest (`chore test:vm`) the suite IS in the VM; on a host that
# cannot run one (CI's unit and aarch64 jobs) there is nothing to bring
# down. Neither may ask the engine anything, or the unit tier would fail
# on a teardown of a VM that could never exist.
reset
FLTH_GUEST=1 CARGO_STUB=no-vm run; rc=$?
[ "$rc" = 0 ] && [ ! -s "$FLTH_TEST_STUB/calls" ] \
    && ok "in the guest the run makes no harness call" \
    || fail "in the guest the run makes no harness call (rc $rc; calls: $(tr '\n' ' ' < "$FLTH_TEST_STUB/calls"))"
reset
host_tools 1
CARGO_STUB=no-vm run; rc=$?
[ "$rc" = 0 ] && [ ! -s "$FLTH_TEST_STUB/calls" ] \
    && ok "on a host that cannot run the VM the run makes no harness call" \
    || fail "on a host that cannot run the VM the run makes no harness call (rc $rc; calls: $(tr '\n' ' ' < "$FLTH_TEST_STUB/calls"))"
host_tools 0

# --- 6. THE CONTROL: the admission is the harness's own, and says so. -----
#
# A host with 1200 MiB has no room for CI's 1664 MiB guest. The run fails, nothing boots, and the output names
# the step that refused and the numbers it read.
reset
give_host_memory "$sandbox" 1200
CARGO_STUB=pass run; rc=$?
[ "$rc" != 0 ] && ok "a host without room fails the run" || fail "a host without room fails the run (got $rc)"
if grep -Fq 'not enough host memory for the shared guest: 1200 MiB available' "$sandbox/out" &&
    grep -Fq '1664 MiB for the guest' "$sandbox/out"; then
    ok "the refusal and its numbers reach the output"
else
    fail "the refusal and its numbers reach the output"
    cat "$sandbox/out" >&2
fi
[ "$(vm_state)" != running ] && ok "no guest was booted without room" || fail "no guest was booted without room"
give_host_memory "$sandbox" 65536

if [ "$fails" -gt 0 ]; then
    echo "FAIL  $fails vm-down-after-a-run violation(s)" >&2
    exit 1
fi
echo "PASS  test runs end their own session and leave the shared guest to other runs"
