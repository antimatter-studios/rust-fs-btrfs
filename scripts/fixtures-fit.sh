#!/usr/bin/env bash
# Usage: scripts/fixtures-fit.sh ARCHIVE DIR
#
# Fails, naming the resource, when DIR's volume has less free space than the
# files ARCHIVE lists add up to (#946). An unpack that overruns a runner pod's
# work volume does not fail its step: the kubelet evicts the pod and the job
# ends with "The self-hosted runner lost communication with the server" and
# no log. The listed sizes are apparent sizes, an upper bound for a sparse
# unpack, so this refuses only a volume that could not be sure to hold it.
set -euo pipefail

archive="${1:?usage: fixtures-fit.sh ARCHIVE DIR}"
dir="${2:?usage: fixtures-fit.sh ARCHIVE DIR}"

need=$(tar --list --verbose -zf "$archive" | awk '{ s += $3 } END { printf "%d", s }')
have=$(df --output=avail -B1 "$dir" | tail -n 1 | tr -d ' ')
echo "fixtures need ${need} bytes; the work volume has ${have} bytes free"
if [ "$need" -gt "$have" ]; then
    echo "::error title=disk::the fixtures need $((need / 1048576)) MiB but the work volume has $((have / 1048576)) MiB free; run this job on a runner with more disk"
    exit 1
fi
