#!/usr/bin/env bash
# disk-watch.sh LABEL COMMAND...  run COMMAND and say what it did to the free
# space on this directory's disk.
#
# A tier cleans its scratch up when it ends, so the free space before and after
# it are about the same whatever it used. What a reader of a failed job wants is
# the lowest it reached, so that is sampled while COMMAND runs. One line, on
# stdout, outside the tier's budgeted log:
#
#   disk: oracle: 72000 MB free before, 60000 MB at the lowest, 71900 MB after
#
# About one job in fifty lands on a runner with 14 GB free instead of 86 GB, and
# the job header names which (`Cloud: AWS`, #731). COMMAND's status is this
# script's. DISK_WATCH_INTERVAL is the seconds between samples.
set -uo pipefail

[ "$#" -ge 2 ] || { echo "usage: disk-watch.sh LABEL COMMAND..." >&2; exit 64; }
label="$1"
shift

free_mb() { df -Pm . 2>/dev/null | awk 'NR == 2 { print $4 }'; }

before="$(free_mb)"
lowest_file="$(mktemp "${TMPDIR:-/tmp}/disk-watch.XXXXXX")"
sampler=""
cleanup() {
    [ -z "$sampler" ] || kill "$sampler" 2>/dev/null
    rm -f -- "$lowest_file" "$lowest_file.new"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

printf '%s\n' "$before" >"$lowest_file"
(
    lowest="$before"
    while sleep "${DISK_WATCH_INTERVAL:-1}"; do
        now="$(free_mb)"
        case "$now" in '' | *[!0-9]*) continue ;; esac
        case "$lowest" in
            '' | *[!0-9]*) lowest="$now" ;;
            *) [ "$now" -ge "$lowest" ] || lowest="$now" ;;
        esac
        # Written beside the file and renamed over it. Writing in place empties
        # the file first, and the sampler is stopped by a signal: one that
        # landed there left it empty, and the lowest was lost (#813).
        printf '%s\n' "$lowest" >"$lowest_file.new" && mv -f -- "$lowest_file.new" "$lowest_file"
    done
) >/dev/null 2>&1 &
sampler=$!

"$@"
status=$?

# A TERM sent right after the fork can reach the sampler before it has set its
# own signal handling up, and is then lost: a command that ends at once (`true`)
# left this script waiting on a sampler that never stopped. So the TERM is sent
# until the sampler is gone, and KILL ends what ignores it.
stop_sampler() {
    local tries=0
    while kill -0 "$sampler" 2>/dev/null; do
        if [ "$tries" -ge 50 ]; then
            kill -KILL "$sampler" 2>/dev/null
            break
        fi
        kill "$sampler" 2>/dev/null
        tries=$((tries + 1))
        sleep 0.05
    done
    wait "$sampler" 2>/dev/null
    sampler=""
}
stop_sampler

after="$(free_mb)"
# A missing sample file is quiet: the lowest is then the end, not a stderr line
# that a tier's output budget counts (CI saw one such line, #808).
lowest="$(cat "$lowest_file" 2>/dev/null || true)"
# The last sample can be a second old, and COMMAND's end may be the lowest of all.
case "$after" in '' | *[!0-9]*) ;; *) { [ -n "$lowest" ] && [ "$lowest" -le "$after" ]; } || lowest="$after" ;; esac
echo "disk: $label: ${before:-unknown} MB free before, ${lowest:-unknown} MB at the lowest, ${after:-unknown} MB after"
# What the job wrote to disk up to here, when scripts/job-writes.sh was started
# (CI's x86_64 test job, #848): one line more, and nothing anywhere else.
bash "$(dirname "${BASH_SOURCE[0]}")/job-writes.sh" mark "$label"
exit "$status"
