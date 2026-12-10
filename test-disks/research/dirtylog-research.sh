#!/usr/bin/env bash
# dirtylog-research.sh OUT — what this guest's kernel writes into a log tree
# for unlink + fsync shapes on files with extended references (#817).
#
# RESEARCH, NOT A FIXTURE. It asserts nothing about the log's contents: it
# records them, one dump per shape, and a summary line per shape counting the
# keys that decide #817's open criteria:
#
#   - DIR_ITEM / DIR_LOG_ITEM: a hashed directory range. Linux commit
#     339d035424 (5.17) stopped logging DIR_ITEM keys, so only an older
#     kernel is expected to write them (docs/log-replay.md, "Hashed
#     directory ranges").
#   - INODE_EXTREF with DIR_LOG_INDEX and no DIR_INDEX for the removed name:
#     REPLAY-03's "committed extended-reference name removed in a logged
#     index interval" on an inode the log does not hold in full.
#
# Each image is made with -O extref (the default, named so it cannot drift),
# given committed state by `sync`, changed, fsynced, and copied WHILE
# MOUNTED, the way test-disks/guest-build-images.sh makes the dirtylog
# fixtures: the unmount would commit and empty the log. A shape whose copy
# has no log_root is recorded as such, not failed: that is a finding too.
#
# Run as root in a harness guest. It fails only when the mechanics do.
set -euo pipefail

OUT="${1:?usage: dirtylog-research.sh OUT}"
PROGS=/opt/btrfs-progs-static
BTRFS="$PROGS/btrfs"
MKFS="$PROGS/mkfs.btrfs"
WORK="$(mktemp -d /var/tmp/dirtylog-research.XXXXXX)"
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

# extref_names DIR FILE COUNT — COUNT more 255-byte names of FILE in DIR.
# Long names fill the INODE_REF item past a leaf's room, so the kernel puts
# the later ones in INODE_EXTREF items.
extref_names() {
    python3 -c 'import os, sys
d, f, n = sys.argv[1], sys.argv[2], int(sys.argv[3])
for i in range(n):
    os.link(os.path.join(d, f), os.path.join(d, ("%03d" % i) * 85))' "$1" "$2" "$3"
}
long_name() { printf '%03d' "$1" | awk '{ s = ""; for (i = 0; i < 85; i++) s = s $0; print s }'; }

# The committed state and the change, per shape. Each runs with the image
# mounted at $MNT; `sync` between them is the commit the log builds on.
prepare() {
    case "$1" in
        extref-unlink-fsync-file | extref-unlink-fsync-dir | extref-unlink-fsync-other | extref-rename-fsync-file)
            printf 'kept' > "$MNT/f"
            extref_names "$MNT" f 64
            printf 'other' > "$MNT/k" ;;
        extref-only-unlink-fsync-file)
            # f keeps only extref names: its first name, in INODE_REF, is gone.
            printf 'kept' > "$MNT/f"
            extref_names "$MNT" f 64
            rm "$MNT/f" ;;
        subdir-extref-unlink-fsync-file)
            mkdir "$MNT/d"
            printf 'kept' > "$MNT/d/f"
            extref_names "$MNT/d" f 64 ;;
        plain-unlink-fsync-dir | plain-unlink-fsync-file)
            # The control without extended references.
            printf 'kept' > "$MNT/f"
            ln "$MNT/f" "$MNT/g"
            printf 'other' > "$MNT/k" ;;
        *) echo "dirtylog-research: unknown shape $1" >&2; exit 1 ;;
    esac
}
change() {
    case "$1" in
        extref-unlink-fsync-file)
            rm "$MNT/$(long_name 10)"
            fsync_path "$MNT/f" ;;
        extref-unlink-fsync-dir)
            rm "$MNT/$(long_name 10)"
            fsync_path "$MNT" ;;
        extref-unlink-fsync-other)
            rm "$MNT/$(long_name 10)"
            printf 'changed' >> "$MNT/k"
            fsync_path "$MNT/k" ;;
        extref-rename-fsync-file)
            mv "$MNT/$(long_name 10)" "$MNT/renamed"
            fsync_path "$MNT/f" ;;
        extref-only-unlink-fsync-file)
            rm "$MNT/$(long_name 10)"
            fsync_path "$MNT/$(long_name 20)" ;;
        subdir-extref-unlink-fsync-file)
            rm "$MNT/d/$(long_name 10)"
            fsync_path "$MNT/d/f" ;;
        plain-unlink-fsync-dir)
            rm "$MNT/g"
            fsync_path "$MNT" ;;
        plain-unlink-fsync-file)
            rm "$MNT/g"
            fsync_path "$MNT/f" ;;
    esac
}

SHAPES="extref-unlink-fsync-file extref-unlink-fsync-dir extref-unlink-fsync-other
extref-rename-fsync-file extref-only-unlink-fsync-file subdir-extref-unlink-fsync-file
plain-unlink-fsync-dir plain-unlink-fsync-file"

count() { grep -c "key ([^ ]* $1 " "$2" || true; }

kernel="$(uname -r)"
# btrfs-progs formats with features older kernels lack (block-group-tree needs
# 6.1, so 5.10 refuses the mount). Turn off each default the running kernel does
# not list in /sys/fs/btrfs/features; a kernel that has them all gets -O extref.
modprobe btrfs 2>/dev/null || true
features=extref
# ONLY A FEATURE THIS MKFS CAN CREATE IS ONE IT CAN BE ASKED TO LEAVE OUT.
# The pinned static btrfs-progs 7.1 is built -EXPERIMENTAL (its own --version
# line says so), so raid-stripe-tree is not one of its defaults and
# `-O ^raid-stripe-tree` is a hard error: measured on run 48437177818,
# "ERROR: unrecognized filesystem feature '^raid-stripe-tree'". An image it
# formats carries MIXED_BACKREF, BIG_METADATA, EXTREF, SKINNY_METADATA and
# NO_HOLES, and no raid-stripe-tree, so there is nothing to turn off.
for pair in block-group-tree:block_group_tree \
    squota:simple_quota free-space-tree:free_space_tree no-holes:no_holes; do
    [ -e "/sys/fs/btrfs/features/${pair#*:}" ] || features="$features,^${pair%%:*}"
done
echo "mkfs features for $kernel: $features"
summary="$OUT/summary.tsv"
printf 'kernel\tshape\tlog_root\tDIR_ITEM\tDIR_INDEX\tDIR_LOG_ITEM\tDIR_LOG_INDEX\tINODE_REF\tINODE_EXTREF\tINODE_ITEM\n' > "$summary"
for shape in $SHAPES; do
    img="$WORK/$shape.img" copy="$WORK/$shape-copy.img" dump="$OUT/$shape.logdump"
    truncate -s 256M "$img"
    "$MKFS" -f -O "$features" "$img" >/dev/null
    if ! mount -o loop,commit=300 "$img" "$MNT"; then
        echo "mount of $shape failed on $kernel; dmesg:" >&2
        dmesg | tail -n 30 >&2
        exit 1
    fi
    prepare "$shape"
    sync
    change "$shape"
    cp --sparse=always "$img" "$copy"
    umount "$MNT"
    rm -f "$img"
    log_root="$("$BTRFS" inspect-internal dump-super "$copy" | awk '$1 == "log_root" { print $2 }')"
    {
        echo "# kernel $kernel, shape $shape, log_root ${log_root:-none}"
        if [ -n "$log_root" ] && [ "$log_root" != 0 ]; then
            echo "## log root tree"
            "$BTRFS" inspect-internal dump-tree -b "$log_root" --follow "$copy"
            # Each ROOT_ITEM in the log root tree names one subvolume's log tree.
            for bytenr in $("$BTRFS" inspect-internal dump-tree -b "$log_root" --follow "$copy" |
                            awk '/ROOT_ITEM/ { want = 1 } want && /bytenr/ { for (i = 1; i < NF; i++) if ($i == "bytenr") print $(i + 1); want = 0 }'); do
                echo "## log tree at $bytenr"
                "$BTRFS" inspect-internal dump-tree -b "$bytenr" --follow "$copy"
            done
        fi
    } > "$dump"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$kernel" "$shape" "${log_root:-none}" \
        "$(count DIR_ITEM "$dump")" "$(count DIR_INDEX "$dump")" \
        "$(count DIR_LOG_ITEM "$dump")" "$(count DIR_LOG_INDEX "$dump")" \
        "$(count INODE_REF "$dump")" "$(count INODE_EXTREF "$dump")" \
        "$(count INODE_ITEM "$dump")" >> "$summary"
    rm -f "$copy"
    echo "[guest] $shape: log_root ${log_root:-none}"
done
cat "$summary"
