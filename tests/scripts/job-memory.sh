#!/usr/bin/env bash
# scripts/job-memory.sh reports the most a job held that reclaim cannot drop,
# sampled while it ran, and fails a job over its limit or with an OOM kill
# (#855). The cgroup is a stand-in directory whose memory.stat the test
# rewrites, so the job's memory rises and falls on the test's terms.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

mkdir -p "$REPO/tmp"
sandbox="$(mktemp -d "$REPO/tmp/job-memory.XXXXXX")"
trap 'bash "$REPO/scripts/job-memory.sh" report >/dev/null 2>&1; rm -rf "$sandbox"' EXIT
cg="$sandbox/cgroup"
mkdir "$cg"
export JOB_MEMORY_CGROUP="$cg" JOB_MEMORY_STATE="$sandbox/state" JOB_MEMORY_INTERVAL=0.1
mib=1048576
stat() { # anon shmem kernel file, in MiB
    printf 'anon %d\nfile %d\nkernel %d\nshmem %d\n' $(($1 * mib)) $(($4 * mib)) $(($3 * mib)) $(($2 * mib)) >"$cg/memory.stat.new"
    mv -f "$cg/memory.stat.new" "$cg/memory.stat"
}
echo $((4096 * mib)) >"$cg/memory.max"
echo $((4096 * mib)) >"$cg/memory.peak"
printf 'low 0\nhigh 0\nmax 3\noom 0\noom_kill 0\n' >"$cg/memory.events"
jm() { bash "$REPO/scripts/job-memory.sh" "$@"; }

# A job that rises to 2000 MiB held and falls again: the peak is reported.
stat 100 0 10 3000
jm start >/dev/null
stat 1700 250 50 2000
sleep 0.5
stat 200 0 20 3500
out="$(jm report)"
status=$?
if [ "$status" -eq 0 ]; then ok "a job under its limit passes"; else fail "status $status under the limit: $out"; fi
case "$out" in
*"held at most 2000 MiB (anon 1700, shmem 250, kernel 50)"*) ok "the peak sampled while it ran is reported, not what it ended on" ;;
*) fail "expected a 2000 MiB peak, got: $out" ;;
esac
case "$out" in
*"cgroup peak 4096 MiB including reclaimable page cache; 0 OOM kills, 3 times at the limit"*) ok "the cgroup's own peak and events are shown" ;;
*) fail "expected the cgroup peak line, got: $out" ;;
esac

# Over the limit fails, naming the issue.
stat 100 0 10 0
jm start >/dev/null
stat 4000 200 100 0
sleep 0.5
out="$(jm report 2>&1)"
status=$?
if [ "$status" -ne 0 ] && [[ "$out" == *"over its 4096 MiB (#855)"* ]]; then
    ok "a job holding more than its limit fails"
else
    fail "status $status over the limit: $out"
fi

# An OOM kill fails, whatever the sample.
stat 100 0 10 0
printf 'max 9\noom 1\noom_kill 1\n' >"$cg/memory.events"
jm start >/dev/null
out="$(jm report 2>&1)"
status=$?
if [ "$status" -ne 0 ] && [[ "$out" == *"killed for want of memory"* ]]; then
    ok "an OOM kill fails the job"
else
    fail "status $status after an OOM kill: $out"
fi

# No cgroup v2 figures: unknown, not over.
out="$(JOB_MEMORY_CGROUP="$sandbox/none" jm report 2>&1)"
status=$?
if [ "$status" -eq 0 ] && [[ "$out" == *"memory is unknown"* ]]; then
    ok "a runner without cgroup v2 figures passes and says so"
else
    fail "status $status without figures: $out"
fi

# The sampler stops when the job reports.
stat 100 0 10 0
printf 'oom_kill 0\n' >"$cg/memory.events"
# alive <pid> -- is that process still the sampler, rather than a zombie its
# parent has not reaped yet or a number no live process holds? A killed
# process answers kill -0 until it is reaped, and a reused number answers for
# a process that is not the sampler at all, so the state decides; kill -0 is
# the fallback for a host with no ps.
alive() {
    local st
    if st="$(ps -o stat= -p "$1" 2>/dev/null)"; then
        st="${st// /}"
        [ -n "$st" ] && [ "${st#Z}" = "$st" ]
    else
        kill -0 "$1" 2>/dev/null
    fi
}
jm start >/dev/null
pid="$(cat "$sandbox/state.pid")"
jm report >/dev/null
# It is stopped by its own report; the wait is for the reaping, not for the
# stopping, and start's removing the previous pid from the file is what makes
# the pid read here this sampler's (the family's xfs run 48951861375 held a
# recycled pid for ten seconds).
for _ in $(seq 50); do
    alive "$pid" || break
    sleep 0.1
done
if alive "$pid"; then fail "the sampler $pid outlived the report"; else ok "the report stops the sampler"; fi

[ "$fails" -eq 0 ] || { echo "$fails failed" >&2; exit 1; }
