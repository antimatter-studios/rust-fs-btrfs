#!/usr/bin/env bash
# hashed-log-fixture.sh OUT — the kernel-made hashed-log-range fixture (#817 REPLAY-02).
#
# A FIXTURE RECIPE THAT REFUSES. It makes the `plain-unlink-fsync-dir` shape
# that the research run (docs/research/dirtylog-2026-12-10/, runs 48441986946
# and 48581576274) found a hashed directory range in on kernel 5.10:
#
#   f, a hard link g, and k are committed by `sync`; then `rm g` and an fsync
#   of the directory. 5.10 logs DIR_ITEM keys and a DIR_LOG_ITEM range over
#   the whole hash space.
#
# It writes OUT/btrfs-dirty-log-hashed.img and its log dump
# OUT/btrfs-dirty-log-hashed.logdump ONLY when that dump holds at least one
# native DIR_LOG_ITEM. Without one it exits 3 and writes neither, so no test
# can ever read a hashed-range image the kernel did not make. A kernel at or
# after 5.17 (Linux 339d035424) logs index keys only, so on the default 6.12
# fixture guest this refusal is the expected outcome, and the workflow checks
# that too: it is the recipe's negative control.
#
# Copied WHILE MOUNTED, like every dirtylog fixture: the unmount would commit
# and empty the log. Run as root in a harness guest.
set -euo pipefail

OUT="${1:?usage: hashed-log-fixture.sh OUT}"
PROGS=/opt/btrfs-progs-static
BTRFS="$PROGS/btrfs"
MKFS="$PROGS/mkfs.btrfs"
[ -x "$BTRFS" ] || BTRFS=btrfs
[ -x "$MKFS" ] || MKFS=mkfs.btrfs
WORK="$(mktemp -d /var/tmp/hashed-log-fixture.XXXXXX)"
MNT="$WORK/mnt"
mkdir -p "$OUT" "$MNT"
cleanup() {
    mountpoint -q "$MNT" && umount "$MNT"
    rm -rf -- "$WORK"
}
trap cleanup EXIT

fsync_path() {
    python3 -c 'import os, sys
fd = os.open(sys.argv[1], os.O_RDONLY)
os.fsync(fd)
os.close(fd)' "$1"
}

kernel="$(uname -r)"
# The same feature selection as dirtylog-research.sh: turn off each default
# this kernel does not list, so 5.10 can mount what the static mkfs makes.
modprobe btrfs 2>/dev/null || true
features=extref
for pair in block-group-tree:block_group_tree \
    squota:simple_quota free-space-tree:free_space_tree no-holes:no_holes; do
    [ -e "/sys/fs/btrfs/features/${pair#*:}" ] || features="$features,^${pair%%:*}"
done

img="$WORK/hashed.img" copy="$WORK/hashed-copy.img" dump="$WORK/hashed.logdump"
truncate -s 256M "$img"
"$MKFS" -f -O "$features" "$img" >/dev/null
mount -o loop,commit=300 "$img" "$MNT"
printf 'kept' > "$MNT/f"
ln "$MNT/f" "$MNT/g"
printf 'other' > "$MNT/k"
sync
rm "$MNT/g"
fsync_path "$MNT"
cp --sparse=always "$img" "$copy"
umount "$MNT"
rm -f "$img"

log_root="$("$BTRFS" inspect-internal dump-super "$copy" | awk '$1 == "log_root" { print $2 }')"
if [ -z "$log_root" ] || [ "$log_root" = 0 ]; then
    echo "hashed-log-fixture: REFUSED on $kernel: the fsync left no log tree (log_root '${log_root}')" >&2
    exit 3
fi
{
    echo "# kernel $kernel, shape plain-unlink-fsync-dir, log_root $log_root"
    echo "## log root tree"
    "$BTRFS" inspect-internal dump-tree -b "$log_root" --follow "$copy"
    for bytenr in $("$BTRFS" inspect-internal dump-tree -b "$log_root" --follow "$copy" |
                    awk '/ROOT_ITEM/ { want = 1 } want && /bytenr/ { for (i = 1; i < NF; i++) if ($i == "bytenr") print $(i + 1); want = 0 }'); do
        echo "## log tree at $bytenr"
        "$BTRFS" inspect-internal dump-tree -b "$bytenr" --follow "$copy"
    done
} > "$dump"

ranges="$(grep -c 'key ([^ ]* DIR_LOG_ITEM ' "$dump" || true)"
if [ "$ranges" -eq 0 ]; then
    echo "hashed-log-fixture: REFUSED on $kernel: the log holds no native DIR_LOG_ITEM," >&2
    echo "  so there is no hashed range to make a fixture of. A kernel before 5.17 writes one." >&2
    grep -o 'key ([^ ]* [A-Z_]* ' "$dump" | awk '{ print $3 }' | sort | uniq -c >&2 || true
    exit 3
fi

cp --sparse=always "$copy" "$OUT/btrfs-dirty-log-hashed.img.partial"
mv -f "$OUT/btrfs-dirty-log-hashed.img.partial" "$OUT/btrfs-dirty-log-hashed.img"
cp "$dump" "$OUT/btrfs-dirty-log-hashed.logdump"
echo "hashed-log-fixture: built on $kernel: log_root $log_root, $ranges native DIR_LOG_ITEM range(s)," \
    "$(grep -c 'key ([^ ]* DIR_ITEM ' "$dump" || true) DIR_ITEM key(s)"
