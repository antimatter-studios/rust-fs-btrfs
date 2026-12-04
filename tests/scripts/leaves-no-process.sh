#!/usr/bin/env bash
# scripts/leaves-no-process.py fails a command that leaves a process running,
# names the exact pid and stops it, and otherwise keeps the command's status.
# The script tier runs every guard under it.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fails=0
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }
check() { # check <label> <command...>
    local label="$1"
    shift
    "$@" || fail "$label: status $status, '$out'"
}

mkdir -p "$REPO/tmp"
sandbox="$(mktemp -d "$REPO/tmp/leaves-no-process.XXXXXX")"
trap 'rm -rf "$sandbox"' EXIT

# under <wait> <command...>: sets `status` and `out`.
under() {
    LEAVES_NO_PROCESS_WAIT="$1" python3 "$REPO/scripts/leaves-no-process.py" "${@:2}" >"$sandbox/out" 2>&1
    status=$?
    out="$(cat "$sandbox/out")"
}
says() { case "$out" in *"$1"*) true ;; *) false ;; esac; }
gone() { ! kill -0 "$(cat "$sandbox/pid")" 2>/dev/null; }

under 10 bash -c 'echo said; exit 101'
check "a command that leaves nothing keeps its status" [ "$status" -eq 101 ]
check "and its output" [ "$out" = said ]

if [ "$(uname -s)" = Linux ]; then
    # As the harness starts its watchdog: a session of its own, nothing open,
    # and here with a child of its own.
    cat >"$sandbox/leave.sh" <<'LEAVE'
#!/usr/bin/env bash
setsid bash -c 'echo $$ >"$1"; sleep 120 & wait' _ "$1" </dev/null >/dev/null 2>&1 &
until [ -s "$1" ]; do sleep 0.05; done
exit "$2"
LEAVE
    : >"$sandbox/pid"
    under 1 bash "$sandbox/leave.sh" "$sandbox/pid" 0
    check "a passing command that leaves a process fails" [ "$status" -eq 70 ]
    check "the process is named by its pid" says "pid $(cat "$sandbox/pid"): bash -c"
    check "so is the child it had" says ': sleep 120'
    check "and the process is stopped" gone

    : >"$sandbox/pid"
    under 1 bash "$sandbox/leave.sh" "$sandbox/pid" 101
    check "a failing command that leaves one keeps its status" [ "$status" -eq 101 ]
    check "and the process is named too" says "pid $(cat "$sandbox/pid"): "

    under 20 bash -c 'setsid sleep 1 </dev/null >/dev/null 2>&1 &'
    check "a process that ends within the wait is not left behind" [ "$status:$out" = 0: ]

    # A signal to the wrapper, as a cancelled job sends, reaches the command.
    python3 "$REPO/scripts/leaves-no-process.py" bash -c \
        'trap "exit 7" TERM; : >"$1"; while :; do sleep 0.1; done' _ "$sandbox/ready" >"$sandbox/out" 2>&1 &
    wrapper=$!
    tries=0
    until [ -e "$sandbox/ready" ] || [ "$tries" -ge 200 ]; do sleep 0.05; tries=$((tries + 1)); done
    kill -TERM "$wrapper"
    wait "$wrapper"
    status=$?
    out="$(cat "$sandbox/out")"
    check "a signal is passed to the command" [ "$status" -eq 7 ]
fi

# shellcheck disable=SC2016  # the manifest's own text, `$t` and all
check "the script tier runs each guard under the check" \
    grep -qF 'python3 scripts/leaves-no-process.py bash scripts/run-bounded.sh 900 bash "$t"' "$REPO/chores.yml"

if [ "$fails" -gt 0 ]; then
    echo "FAIL  $fails leaves-no-process violation(s)" >&2
    exit 1
fi
echo "ok a guard that leaves a process behind fails, named by its pid"
