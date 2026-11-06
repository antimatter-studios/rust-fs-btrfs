#!/usr/bin/env bash
# pool-run.sh DIR OPTIONS LOSETUP CHECK CHECK-FILE CHECK-STATUS SCRIPT STDOUT STDERR STATUS MEMBER...
#
# The kernel's pool oracle, run in the harness guest by `pool_run` in
# tests/support/src/kernel.rs: attach a copy of every member, register them
# with the kernel, mount the pool with OPTIONS (`ro` or `rw`), run SCRIPT
# against it with MNT set, and unmount. `btrfs check --readonly` runs before
# the mount when CHECK is `before` and after the unmount when it is `after`,
# into CHECK-FILE with its status in CHECK-STATUS. LOSETUP is `--read-only`
# or empty. SCRIPT's own status goes to STATUS.
set -euo pipefail
dir="$1" options="$2" losetup_flag="$3" check_when="$4" check_file="$5" check_status="$6"
script="$7" stdout="$8" stderr="$9" status_file="${10}"
shift 10

mkdir -p "$dir"
work="$(mktemp -d /var/tmp/fs-btrfs-pool.XXXXXX)"
mnt="$work/mnt"
mkdir -p "$mnt"
loops=()
cleanup() {
    mountpoint -q "$mnt" && umount "$mnt" || true
    for l in "${loops[@]}"; do losetup -d "$l" 2>/dev/null || true; done
    btrfs device scan --forget >/dev/null 2>&1 || true
    rm -rf "$work"
}
trap cleanup EXIT
check() {
    c=0
    btrfs check --readonly "${loops[0]}" > "$check_file" 2>&1 || c=$?
    printf %s "$c" > "$check_status"
}
udevadm settle
btrfs device scan --forget >/dev/null
i=0
for img in "$@"; do
    cp --sparse=always "$img" "$work/member-$i"
    # shellcheck disable=SC2086  # an option or nothing
    loops+=("$(losetup --find --show $losetup_flag "$work/member-$i")")
    i=$((i + 1))
done
btrfs device scan "${loops[@]}" >/dev/null
[ "$check_when" != before ] || check
mount -t btrfs -o "$options" "${loops[0]}" "$mnt"
status=0
MNT="$mnt" bash -euo pipefail -c "$script" > "$stdout" 2> "$stderr" || status=$?
umount "$mnt"
[ "$check_when" != after ] || check
printf %s "$status" > "$status_file"
