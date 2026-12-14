#!/usr/bin/env bash
# scripts/job-writes.sh splits what a CI job wrote into its steps and reports the
# most its work volume held (#848). The cgroup is a stand-in directory whose
# io.stat the test rewrites, and the volume a directory the test fills.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

mkdir -p "$REPO/tmp"
sandbox="$(mktemp -d "$REPO/tmp/job-writes.XXXXXX")"
trap 'bash "$REPO/scripts/job-writes.sh" report >/dev/null 2>&1; rm -rf "$sandbox"' EXIT
cg="$sandbox/cgroup"
mkdir "$cg" "$sandbox/volume"
export JOB_WRITES_CGROUP="$cg" JOB_WRITES_STATE="$sandbox/state" \
    JOB_WRITES_VOLUME="$sandbox/volume" JOB_WRITES_INTERVAL=0.1
mb=1000000
io() { # MB written, split over two devices as io.stat does
    printf '259:0 rbytes=4096 wbytes=%d rios=1 wios=2 dbytes=0 dios=0\n8:0 rbytes=0 wbytes=%d rios=0 wios=1 dbytes=0 dios=0\n' \
        $(($1 * mb / 2)) $(($1 * mb - $1 * mb / 2)) >"$cg/io.stat.new"
    mv -f "$cg/io.stat.new" "$cg/io.stat"
}
jw() { bash "$REPO/scripts/job-writes.sh" "$@"; }

io 100
out="$(jw start)"
case "$out" in
*"100 MB written before this step"*) ok "start reports what was written before it" ;;
*) fail "start said: $out" ;;
esac

io 400
out="$(jw mark setup)"
if [ "$out" = "writes: setup: 300 MB since the last mark, 300 MB in all" ]; then
    ok "a mark reports what was written since the one before, summed over devices"
else
    fail "mark said: $out"
fi

dd if=/dev/zero of="$sandbox/volume/build" bs=1M count=3 status=none
sleep 0.5
rm "$sandbox/volume/build"
io 1400
out="$(jw mark test)"
if [ "$out" = "writes: test: 1000 MB since the last mark, 1300 MB in all" ]; then
    ok "a second mark counts from the first"
else
    fail "second mark said: $out"
fi

io 1410
out="$(jw report)"
case "$out" in
*"writes: start 100 MB, setup 300 MB, test 1000 MB, rest 10 MB; 1410 MB in all"*)
    ok "the report lists every step, what came after the last mark, and the total" ;;
*) fail "report said: $out" ;;
esac
peak="$(echo "$out" | sed -n 's/.*held at most \([0-9]*\) MiB.*/\1/p')"
if [ -n "$peak" ] && [ "$peak" -ge 3 ]; then
    ok "the most the volume held is the sampled peak, not what it ended on"
else
    fail "expected a peak of at least 3 MiB: $out"
fi

# The peak is the cgroup's own written bytes, never a `du` of the volume: a
# write the host still holds in the page cache is one `du` never sees, and the
# volume that goes on to be reclaimed drops back to nothing (#609).
rm -f "$JOB_WRITES_STATE" "$JOB_WRITES_STATE.peak" "$JOB_WRITES_STATE.peak.pid"
rm -rf "$sandbox/volume"
mkdir "$sandbox/volume"
io 0
jw start >/dev/null
io 400
sleep 0.5
out="$(jw report)"
peak="$(echo "$out" | sed -n 's/.*held at most \([0-9]*\) MiB.*/\1/p')"
if [ -n "$peak" ] && [ "$peak" -ge 380 ] && [ "$peak" -le 382 ]; then
    ok "an empty volume still reports the 400 MB the cgroup was written"
else
    fail "expected the peak to be the cgroup's 400 MB, not a du of the volume: $out"
fi

# Without start, a mark is silent and the report says nothing was measured.
rm -f "$JOB_WRITES_STATE"
out="$(jw mark oracle)"
status=$?
if [ "$status" -eq 0 ] && [ -z "$out" ]; then
    ok "a mark without start prints nothing and passes"
else
    fail "status $status, mark without start said: $out"
fi
out="$(jw report)"
if [ $? -eq 0 ] && [ "$out" = "writes: the job's writes were not measured" ]; then
    ok "a report without start passes and says so"
else
    fail "report without start said: $out"
fi

# No io.stat: measured as unknown, never a failure.
rm -f "$cg/io.stat"
out="$(jw start)"
if [ $? -eq 0 ] && [[ "$out" == *"no cgroup io.stat"* ]] && [ -z "$(jw mark setup)" ]; then
    ok "a cgroup without io.stat passes and marks nothing"
else
    fail "without io.stat: $out"
fi

out="$(jw bogus 2>&1)"
if [ $? -eq 64 ]; then ok "an unknown command is a usage error"; else fail "unknown command: $out"; fi

[ "$fails" -eq 0 ] || { echo "job-writes.sh: $fails failed" >&2; exit 1; }
echo "job-writes.sh: all checks passed"
