#!/usr/bin/env bash
# job-writes.sh start | mark LABEL | report  -- what a CI job wrote, step by step (#848).
#
# The runner gate records one figure per job: the bytes its cgroup wrote to the
# host's disks. That says a job writes 14 GB, not which step does. `start`, as an
# early step, records the cgroup's written bytes so far and leaves a sampler
# behind that keeps the most the work volume held. `mark LABEL`, after a step,
# prints what was written since the last mark:
#
#   writes: fixtures: 412 MB since the last mark, 1630 MB in all
#
# and `report`, as the job's last step (`if: always()`), stops the sampler and
# prints every mark again, the rest written after the last one, the total, and
# the most the work volume held while the job ran:
#
#   writes: start 1218 MB, setup 3301 MB, fixtures 412 MB, lint 2004 MB, test 7421 MB, rest 12 MB; 14368 MB in all
#   writes: the work volume (/home/runner/_work) held at most 2210 MiB, sampled every 15 s
#
# The bytes are the cgroup's `wbytes` in io.stat, summed over its devices:
# what reached a disk, QEMU's guest disk writes included, counted when the
# kernel writes the pages back. A page written late counts in the step it lands
# in. Where no io.stat can be read it says so and passes: it measures, it never
# fails a job.
#
# JOB_WRITES_CGROUP names the cgroup directory (the tests use a fake one);
# JOB_WRITES_STATE the file the marks are kept in; JOB_WRITES_VOLUME the
# directory whose size is sampled (default: the mount that holds
# RUNNER_WORKSPACE, or RUNNER_WORKSPACE's parent when that mount is /);
# JOB_WRITES_INTERVAL the seconds between samples.
set -uo pipefail

state="${JOB_WRITES_STATE:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/job-writes.state}"
interval="${JOB_WRITES_INTERVAL:-15}"

cgroup_dir() {
    if [ -n "${JOB_WRITES_CGROUP:-}" ]; then
        printf '%s\n' "$JOB_WRITES_CGROUP"
        return
    fi
    local path
    path="$(awk -F: '$1 == "0" { print $3; exit }' /proc/self/cgroup 2>/dev/null)"
    printf '/sys/fs/cgroup%s\n' "$path"
}

volume_dir() {
    if [ -n "${JOB_WRITES_VOLUME:-}" ]; then
        printf '%s\n' "$JOB_WRITES_VOLUME"
        return
    fi
    local workspace="${RUNNER_WORKSPACE:-$PWD}" mount
    mount="$(findmnt -no TARGET -T "$workspace" 2>/dev/null)"
    if [ -n "$mount" ] && [ "$mount" != / ]; then
        printf '%s\n' "$mount"
    else
        dirname "$workspace"
    fi
}

# The cgroup's written bytes, summed over its devices; empty when unreadable.
written() {
    [ -r "$1/io.stat" ] || return 0
    awk '{ for (i = 2; i <= NF; i++) if ($i ~ /^wbytes=/) { sub(/^wbytes=/, "", $i); sum += $i } } END { printf "%.0f\n", sum }' "$1/io.stat"
}

mb() { echo $((($1 + 500000) / 1000000)); }

case "${1:-}" in
start)
    dir="$(cgroup_dir)"
    now="$(written "$dir")"
    if [ -z "$now" ]; then
        echo "writes: no cgroup io.stat at $dir; nothing is measured"
        rm -f "$state"
        exit 0
    fi
    volume="$(volume_dir)"
    # The state: the volume, then one line per mark, `LABEL BYTES` cumulative.
    # `start` is what the job had written before this step: the checkout.
    printf 'volume %s\nstart %s\n' "$volume" "$now" >"$state"
    echo 0 >"$state.peak"
    setsid bash -c '
        volume="$1"; peak_file="$2"; interval="$3"
        echo $$ >"$peak_file.pid"
        peak=0
        while :; do
            used="$(du -sxm "$volume" 2>/dev/null | awk "{ print \$1 }")"
            case "$used" in "" | *[!0-9]*) ;; *)
                if [ "$used" -gt "$peak" ]; then
                    peak=$used
                    echo "$peak" >"$peak_file.new" && mv -f "$peak_file.new" "$peak_file"
                fi ;;
            esac
            sleep "$interval"
        done
    ' job-writes "$volume" "$state.peak" "$interval" </dev/null >/dev/null 2>&1 &
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        [ -s "$state.peak.pid" ] && break
        sleep 0.2
    done
    echo "writes: $(mb "$now") MB written before this step; sampling $volume every ${interval} s"
    ;;
mark)
    label="${2:?usage: job-writes.sh mark LABEL}"
    # Quiet without `start`: a tier run outside CI marks nothing.
    [ -s "$state" ] || exit 0
    now="$(written "$(cgroup_dir)")"
    [ -n "$now" ] || exit 0
    last="$(awk 'NR > 1 { b = $2 } END { print b + 0 }' "$state")"
    first="$(awk '$1 == "start" { print $2 }' "$state")"
    printf '%s %s\n' "$label" "$now" >>"$state"
    echo "writes: $label: $(mb $((now - last))) MB since the last mark, $(mb $((now - first))) MB in all"
    ;;
report)
    if [ -s "$state.peak.pid" ]; then
        kill "$(cat "$state.peak.pid")" 2>/dev/null || true
    fi
    if [ ! -s "$state" ]; then
        echo "writes: the job's writes were not measured"
        exit 0
    fi
    now="$(written "$(cgroup_dir)")"
    volume="$(awk '$1 == "volume" { $1 = ""; sub(/^ /, ""); print; exit }' "$state")"
    [ -n "$now" ] || now="$(awk 'NR > 1 { b = $2 } END { print b + 0 }' "$state")"
    awk -v now="$now" '
        function mb(b) { return sprintf("%.0f", b / 1000000) }
        NR == 1 { next }
        { parts = parts sep $1 " " mb($2 - prev) " MB"; sep = ", "; prev = $2 }
        END {
            parts = parts sep "rest " mb(now - prev) " MB"
            printf "writes: %s; %s MB in all\n", parts, mb(now)
        }
    ' "$state"
    peak="$(cat "$state.peak" 2>/dev/null || true)"
    case "$peak" in '' | *[!0-9]*) peak=unknown ;; esac
    echo "writes: the work volume ($volume) held at most $peak MiB, sampled every ${interval} s"
    ;;
*)
    echo "usage: job-writes.sh start | mark LABEL | report" >&2
    exit 64
    ;;
esac
