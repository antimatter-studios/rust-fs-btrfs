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

# A 1 TiB hole: the archive is tiny, the listed size is not.
mkdir -p "$work/big" "$work/small" "$work/out"
truncate -s 1T "$work/big/huge.img"
tar --sparse -czf "$work/big.tar.gz" -C "$work/big" .
printf 'data\n' > "$work/small/tiny.img"
tar --sparse -czf "$work/small.tar.gz" -C "$work/small" .

if out="$(bash "$FIT" "$work/big.tar.gz" "$work/out" 2>&1)"; then
    echo "not ok a 1 TiB unpack was let through: $out"; fail=1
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
large_archive="$work/big.tar.gz"

if out="$(PATH="$work/bin:$PATH" bash "$FIT" "$large_archive" "$work/out" 2>&1)"; then
    echo "not ok with 5 TiB free, the oversized unpack was let through: $out"; fail=1
elif ! grep -q '::error title=disk::' <<<"$out"; then
    echo "not ok with 5 TiB free, the refusal does not name the disk: $out"; fail=1
else
    echo "ok with 5 TiB free, an unpack bigger than the volume fails, naming the disk"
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
