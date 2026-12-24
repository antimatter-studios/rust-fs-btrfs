#!/usr/bin/env bash
#
# fixtures-fit.sh — an unpack that cannot fit fails by naming the disk, and
# the x86_64 test job is not sent to a pool whose work volume it overruns.
#
# THE FAILURE THIS GUARDS AGAINST HAS HAPPENED HERE (#946). The fixtures
# artifact unpacks to a 41 GiB workspace. The homelab runner pods have a
# 10 GiB `work` emptyDir, so `test (x86_64 ...)` died eleven minutes into
# "Unpack and verify the fixtures" with "The self-hosted runner lost
# communication with the server" and no log at all.
#
#   bash tests/scripts/fixtures-fit.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
FIT="$REPO/scripts/fixtures-fit.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0

# holes NAME BYTES: $work/NAME.tar.gz, whose listed sizes add up to BYTES. The
# files are holes, so the archive is tiny; each is at most 1 TiB, because a
# filesystem caps one file's size (ext4 at 16 TiB) below what a volume can have
# free.
tib=$((1024 ** 4))
holes() {
    local left="$2" n=0 size
    mkdir -p "$work/$1"
    while [ "$left" -gt 0 ]; do
        size=$((left < tib ? left : tib))
        truncate -s "$size" "$work/$1/$n.img" || return 1
        left=$((left - size)); n=$((n + 1))
    done
    tar --sparse -czf "$work/$1.tar.gz" -C "$work/$1" .
}

# Sized from what this volume has free, never a fixed size a large volume could
# hold (#998). The 1 TiB on top keeps it too big if space is freed meanwhile.
mkdir -p "$work/small" "$work/out"
free="$(df --output=avail -B1 "$work/out" | tail -n 1 | tr -d ' ')"
holes big $((free + tib)) || { echo "not ok the oversized archive was not made"; fail=1; }
printf 'data\n' > "$work/small/tiny.img"
tar --sparse -czf "$work/small.tar.gz" -C "$work/small" .

if out="$(bash "$FIT" "$work/big.tar.gz" "$work/out" 2>&1)"; then
    echo "not ok an unpack 1 TiB bigger than the volume was let through: $out"; fail=1
elif ! grep -q '::error title=disk::' <<<"$out"; then
    echo "not ok the refusal does not name the disk: $out"; fail=1
else
    echo "ok an unpack bigger than the volume fails, naming the disk"
fi

# The same refusal on a volume with 5 TiB free, whatever this machine has
# (#998): a `df` first on PATH answers for the volume.
big_free=$((5 * 1024 ** 4))
mkdir -p "$work/bin"
printf '#!/bin/sh\necho Avail\necho %s\n' "$big_free" > "$work/bin/df"
chmod +x "$work/bin/df"
# One byte over what is free is refused, and exactly what is free is not.
holes over $((big_free + 1)) || { echo "not ok the one-byte-over archive was not made"; fail=1; }
holes exact "$big_free" || { echo "not ok the exact-fit archive was not made"; fail=1; }
large_archive="$work/over.tar.gz"

if out="$(PATH="$work/bin:$PATH" bash "$FIT" "$large_archive" "$work/out" 2>&1)"; then
    echo "not ok with 5 TiB free, the oversized unpack was let through: $out"; fail=1
elif ! grep -q '::error title=disk::' <<<"$out"; then
    echo "not ok with 5 TiB free, the refusal does not name the disk: $out"; fail=1
else
    echo "ok with 5 TiB free, an unpack bigger than the volume fails, naming the disk"
fi

if out="$(PATH="$work/bin:$PATH" bash "$FIT" "$work/exact.tar.gz" "$work/out" 2>&1)"; then
    echo "ok with 5 TiB free, an unpack of exactly that size passes"
else
    echo "not ok with 5 TiB free, an unpack of exactly that size was refused: $out"; fail=1
fi

if out="$(bash "$FIT" "$work/small.tar.gz" "$work/out" 2>&1)"; then
    echo "ok an unpack that fits passes"
else
    echo "not ok a 5-byte unpack was refused: $out"; fail=1
fi

python3 - "$REPO/.github/workflows/ci.yml" <<'PY' || fail=1
import sys
import yaml

jobs = yaml.safe_load(open(sys.argv[1]))["jobs"]
bad = 0
for name, job in jobs.items():
    steps = job.get("steps", [])
    for i, step in enumerate(steps):
        if step.get("name") != "Unpack and verify the fixtures":
            continue
        prev = steps[i - 1] if i else {}
        if "scripts/fixtures-fit.sh" not in str(prev.get("run", "")):
            print(f"not ok {name}: the unpack is not preceded by scripts/fixtures-fit.sh")
            bad = 1
        else:
            print(f"ok {name}: the disk is checked before the unpack")
if jobs["test"]["runs-on"] != "ubuntu-24.04":
    print("not ok test: runs on the gate's pool, whose work volume the fixtures overrun (#946)")
    bad = 1
else:
    print("ok test: runs on a hosted runner")
sys.exit(bad)
PY

exit "$fail"
