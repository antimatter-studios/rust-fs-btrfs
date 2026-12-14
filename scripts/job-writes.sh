#!/usr/bin/env bash
# job-writes.sh start | mark LABEL | report  -- what a CI job wrote, step by step (#848).
#
# The runner gate records one figure per job: the bytes its cgroup wrote to the
# host's disks. That says a job writes 14 GB, not which step does. `start`, as an
# early step, records the cgroup's written bytes so far and leaves a sampler
# behind that keeps the most the cgroup's counter reached since. `mark LABEL`,
# after a step, prints what was written since the last mark:
#
#   writes: fixtures: 412 MB since the last mark, 1630 MB in all
#
# and `report`, as the job's last step (`if: always()`), stops the sampler and
# prints every mark again, the rest written after the last one, the total, and
# the most the cgroup wrote after `start` while the job ran:
#
#   writes: start 1218 MB, setup 3301 MB, fixtures 412 MB, lint 2004 MB, test 7421 MB, rest 12 MB; 14368 MB in all
#   writes: the cgroup (/sys/fs/cgroup/...) held at most 2210 MiB written since start, sampled every 15 s
#
# The bytes are the cgroup's `wbytes` in io.stat, summed over its devices:
# what reached a disk, QEMU's guest disk writes included, counted when the
# kernel writes the pages back. A page written late counts in the step it lands
# in. The peak is that same counter, never a `du` of the work volume: a write
# the host still holds in the page cache is one `du` never sees, and a volume
# the host reclaims drops back to nothing (#609). Where no io.stat can be read
# it says so and passes: it measures, it never fails a job.
#
# JOB_WRITES_CGROUP names the cgroup directory (the tests use a fake one);
# JOB_WRITES_STATE the file the marks are kept in; JOB_WRITES_INTERVAL the
# seconds between samples.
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
    # The state: the cgroup, then one line per mark, `LABEL BYTES` cumulative.
    # `start` is what the job had written before this step: the checkout.
    printf 'cgroup %s\nstart %s\n' "$dir" "$now" >"$state"
    echo 0 >"$state.peak"
    # THE PREVIOUS SAMPLER'S PID IS STILL IN THE FILE, so the wait below would
    # return before this sampler wrote its own and `report` would stop whatever
    # pid the file held. job-memory.sh measured that on the family's xfs run.
    rm -f "$state.peak.pid"
    # The peak is the cgroup's own written bytes after `start`, never a `du` of
    # the work volume: a write the host still holds in the page cache is one a
    # `du` never sees, and a volume the host reclaims drops back to nothing
    # (#609).
    setsid bash -c '
        dir="$1"; start="$2"; peak_file="$3"; interval="$4"
        '"$(declare -f written)"'
        echo $$ >"$peak_file.pid"
        peak=0
        while :; do
            now="$(written "$dir")"
            case "$now" in "" | *[!0-9]*) ;; *)
                delta=$((now - start))
                [ "$delta" -lt 0 ] && delta=0
                used=$(((delta + 524288) / 1048576))
                if [ "$used" -gt "$peak" ]; then
                    peak=$used
                    echo "$peak" >"$peak_file.new" && mv -f "$peak_file.new" "$peak_file"
                fi ;;
            esac
            sleep "$interval"
        done
    ' job-writes "$dir" "$now" "$state.peak" "$interval" </dev/null >/dev/null 2>&1 &
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        [ -s "$state.peak.pid" ] && break
        sleep 0.2
    done
    echo "writes: $(mb "$now") MB written before this step; sampling $dir every ${interval} s"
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
    cgroup="$(awk '$1 == "cgroup" { $1 = ""; sub(/^ /, ""); print; exit }' "$state")"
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
    # One last sample of the same counter, so a job shorter than the interval
    # is still measured, and the sample that lands as the job ends is not lost.
    start="$(awk '$1 == "start" { print $2; exit }' "$state")"
    if [ -n "$now" ] && [ -n "$start" ]; then
        delta=$((now - start))
        [ "$delta" -lt 0 ] && delta=0
        last=$(((delta + 524288) / 1048576))
        case "$peak" in '' | *[!0-9]*) peak=$last ;; *)
            [ "$last" -gt "$peak" ] && peak=$last ;;
        esac
    fi
    case "$peak" in '' | *[!0-9]*) peak=unknown ;; esac
    echo "writes: the cgroup ($cgroup) held at most $peak MiB written since start, sampled every ${interval} s"
    ;;
*)
    echo "usage: job-writes.sh start | mark LABEL | report" >&2
    exit 64
    ;;
esac
