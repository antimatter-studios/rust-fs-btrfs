#!/usr/bin/env bash
#
# build-fixtures.sh [target...]  build the test-disks/ fixtures
#                                (`chore fixtures`); name some to rebuild
#                                only those, e.g.
#                                `build-fixtures.sh split pool`
# build-fixtures.sh --ensure <artefact>...
#                                build the families needed for missing artefacts
# build-fixtures.sh --check      exit 1 naming every fixture that is missing
# build-fixtures.sh --list       print the targets, in build order
# build-fixtures.sh --artefacts  print every file a full build produces
#
# THE HOST SIDE, AND IT DOES NOT BUILD ANYTHING. Every one of these
# fixtures needs the real kernel — most of them need a mount — so the
# work happens in the fs-linux-test-harness VM (the sibling checkout at
# ../fs-linux-test-harness, moved to its pinned ref by `chore
# siblings`): test-disks/guest-build-images.sh runs as root in the
# guest, writes finished artefacts into the shared directory, and this
# script moves them into test-disks/ on the host.
#
# That is the whole point of the migration this replaced. The old
# arrangement had two builders — one that ran in this repository's own
# VM for macOS developers, one that ran on the CI runner with `sudo
# mount -o loop` — and they disagreed: the compression and nodatacow
# images existed only on developers' machines, so their oracles found
# nothing in CI and reported success (#69). One builder, one kernel, one
# answer.
#
# THE FIXTURE LIST lives here (ARTEFACTS below) and in chores.yml's
# `fixtures` generates:, which must name the same files.
#
# The script's use of the shared guest ends when it exits; the guest stays
# up for the next run (`chore vm:down` stops it).
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
DISKS="$REPO/test-disks"

# target -> the artefacts it produces, relative to test-disks/, in build
# order. Every name here is checked by --check and named in chores.yml.
TARGETS="geometry populated rich compression subvol xattr acl nodatacow commit cow split pool dirtylog cli features scrub seed squota encoded"

artefacts_for() {
    case "$1" in
        geometry)
            local name
            for name in default node4k node16k csum-crc32c csum-xxhash csum-sha256 \
                        csum-blake2 single dup mixed; do
                echo "btrfs-$name.img"
                echo "btrfs-$name.superdump"
            done
            ;;
        populated)
            echo btrfs-deep4k.img; echo btrfs-deep4k.superdump
            echo btrfs-deep16k.img; echo btrfs-deep16k.superdump
            ;;
        rich)
            echo btrfs-rich.img; echo btrfs-rich.superdump
            ;;
        compression)
            local algo
            for algo in zlib lzo zstd; do
                echo "btrfs-comp-$algo.img"
                echo "btrfs-comp-$algo.superdump"
                echo "btrfs-comp-$algo.manifest"
                echo "btrfs-comp-$algo.compression"
            done
            ;;
        subvol)
            echo btrfs-subvol.img; echo btrfs-subvol.superdump; echo btrfs-subvol.manifest
            ;;
        xattr)
            echo btrfs-xattr.img; echo btrfs-xattr.superdump; echo btrfs-xattr.manifest
            ;;
        acl)
            local node
            for node in node4k node16k; do
                echo "btrfs-acl-$node.img"
                echo "btrfs-acl-$node.superdump"
                echo "btrfs-acl-$node.manifest"
            done
            ;;
        nodatacow)
            echo btrfs-nodatacow.img; echo btrfs-nodatacow.superdump
            echo snapshot/btrfs-nodatacow-snapshot.img
            ;;
        commit)
            local suffix n
            for suffix in "" -sha256-dup; do
                echo "btrfs-commit${suffix}.img"
                echo "btrfs-commit${suffix}.superdump"
                for n in 0 1 2 3 4 5 6; do
                    echo "btrfs-commit${suffix}-$n.super"
                done
            done
            ;;
        cow)
            local suffix which
            for suffix in "" -sha256-dup; do
                for which in before control after; do
                    echo "btrfs-cow-${which}${suffix}.img"
                done
            done
            ;;
        split)
            local suffix
            for suffix in "" -vary; do
                echo "btrfs-split${suffix}-before.img"
                echo "btrfs-split${suffix}-after.img"
                echo "btrfs-split${suffix}.txt"
            done
            ;;
        pool)
            echo btrfs-pool-a.img; echo btrfs-pool-b.img; echo btrfs-pool.manifest
            echo btrfs-raid5-1.img; echo btrfs-raid5-2.img; echo btrfs-raid5-3.img
            echo btrfs-raid5.manifest
            echo btrfs-raid6-1.img; echo btrfs-raid6-2.img; echo btrfs-raid6-3.img
            echo btrfs-raid6-4.img; echo btrfs-raid6.manifest
            echo btrfs-raid0-1.img; echo btrfs-raid0-2.img; echo btrfs-raid0.manifest
            echo btrfs-raid5-nosum-1.img; echo btrfs-raid5-nosum-2.img
            echo btrfs-raid5-nosum-3.img; echo btrfs-raid5-nosum.manifest
            echo btrfs-raid6-nosum-1.img; echo btrfs-raid6-nosum-2.img
            echo btrfs-raid6-nosum-3.img; echo btrfs-raid6-nosum-4.img
            echo btrfs-raid6-nosum.manifest
            ;;
        dirtylog)
            echo dirtylog/btrfs-dirty-log.img
            echo dirtylog/btrfs-dirty-log-replay.img
            echo dirtylog/btrfs-dirty-log-replay.logdump
            echo dirtylog/btrfs-dirty-log-inode.img
            echo dirtylog/btrfs-dirty-log-inode.logdump
            echo dirtylog/btrfs-dirty-log-inline.img
            echo dirtylog/btrfs-dirty-log-inline.logdump
            echo dirtylog/btrfs-dirty-log-mixedlog.img
            echo dirtylog/btrfs-dirty-log-mixedlog.logdump
            echo dirtylog/btrfs-dirty-log-compressedinline.img
            echo dirtylog/btrfs-dirty-log-compressedinline.logdump
            echo dirtylog/btrfs-dirty-log-externalextent.img
            echo dirtylog/btrfs-dirty-log-externalextent.logdump
            echo dirtylog/btrfs-dirty-log-sizechange.img
            echo dirtylog/btrfs-dirty-log-sizechange.logdump
            echo dirtylog/btrfs-dirty-log-xattr.img
            echo dirtylog/btrfs-dirty-log-xattr.logdump
            echo dirtylog/btrfs-dirty-log-subvol.img
            echo dirtylog/btrfs-dirty-log-subvol.logdump
            echo dirtylog/btrfs-dirty-log-newdir.img
            echo dirtylog/btrfs-dirty-log-newdir.logdump
            echo dirtylog/btrfs-dirty-log-symlink.img
            echo dirtylog/btrfs-dirty-log-symlink.logdump
            echo dirtylog/btrfs-dirty-log-special.img
            echo dirtylog/btrfs-dirty-log-special.logdump
            echo dirtylog/btrfs-dirty-log-hardlink.img
            echo dirtylog/btrfs-dirty-log-hardlink.logdump
            echo dirtylog/btrfs-dirty-log-extref.img
            echo dirtylog/btrfs-dirty-log-extref.logdump
            echo dirtylog/btrfs-dirty-log-dirlink.img
            echo dirtylog/btrfs-dirty-log-dirlink.logdump
            echo dirtylog/btrfs-dirty-log-nbytes.img
            echo dirtylog/btrfs-dirty-log-nbytes.logdump
            echo dirtylog/btrfs-dirty-log-extrefexists.img
            echo dirtylog/btrfs-dirty-log-extrefexists.logdump
            echo dirtylog/btrfs-dirty-log-extrefcreated.img
            echo dirtylog/btrfs-dirty-log-extrefcreated.logdump
            echo dirtylog/btrfs-dirty-log-extrefremoved.img
            echo dirtylog/btrfs-dirty-log-extrefremoved.logdump
            echo dirtylog/btrfs-dirty-log-compressedcut.img
            echo dirtylog/btrfs-dirty-log-compressedcut.logdump
            echo dirtylog/btrfs-dirty-log-rmdir.img
            echo dirtylog/btrfs-dirty-log-rmdir.logdump
            echo dirtylog/btrfs-dirty-log-linkremoved.img
            echo dirtylog/btrfs-dirty-log-linkremoved.logdump
            echo dirtylog/btrfs-dirty-log-createdlink.img
            echo dirtylog/btrfs-dirty-log-createdlink.logdump
            echo dirtylog/btrfs-dirty-log-nodesremoved.img
            echo dirtylog/btrfs-dirty-log-nodesremoved.logdump
            ;;
        cli)
            echo cli/btrfs-cli.img; echo cli/btrfs-cli.superdump; echo cli/btrfs-cli.manifest
            ;;
        features)
            echo features/btrfs-bgt.img; echo features/btrfs-bgt.manifest
            echo features/btrfs-zoned.img; echo features/btrfs-zoned.manifest
            echo features/btrfs-verity.img; echo features/btrfs-verity.manifest
            echo features/btrfs-verity-tampered.img
            ;;
        scrub)
            echo scrub/btrfs-scrub.img; echo scrub/btrfs-scrub.manifest
            echo scrub/btrfs-scrub-raid5-1.img; echo scrub/btrfs-scrub-raid5-2.img
            echo scrub/btrfs-scrub-raid5-3.img; echo scrub/btrfs-scrub-raid5.manifest
            echo scrub/btrfs-scrub-raid6-1.img; echo scrub/btrfs-scrub-raid6-2.img
            echo scrub/btrfs-scrub-raid6-3.img; echo scrub/btrfs-scrub-raid6-4.img
            echo scrub/btrfs-scrub-raid6.manifest
            ;;
        seed)
            echo seed/btrfs-seed.img; echo seed/btrfs-sprout.img
            echo seed/btrfs-seed.manifest; echo seed/btrfs-sprout.manifest
            ;;
        squota)
            echo squota/btrfs-squota.img; echo squota/btrfs-squota.manifest
            ;;
        encoded)
            echo encoded/btrfs-encoded.img; echo encoded/btrfs-encoded.manifest
            echo encoded/btrfs-encoded.compression
            ;;
        *)
            echo "build-fixtures: unknown target '$1'" >&2
            exit 2
            ;;
    esac
}

all_artefacts() {
    local target
    for target in $TARGETS; do artefacts_for "$target"; done
}

if [ "${1:-}" = "--list" ]; then
    printf '%s\n' $TARGETS
    exit 0
fi

# What a full build produces, for anything that has to agree with this
# list — chores.yml's `generates:`, and the shell test that compares the
# two (tests/scripts/fixture-builder.sh).
if [ "${1:-}" = "--artefacts" ]; then
    all_artefacts
    exit 0
fi

if [ "${1:-}" = "--check" ]; then
    gone=""
    total=0
    while read -r artefact; do
        total=$((total + 1))
        [ -f "$DISKS/$artefact" ] || gone="$gone $artefact"
    done <<EOF
$(all_artefacts)
EOF
    if [ -n "$gone" ]; then
        echo "fixtures missing from test-disks/:$gone" >&2
        echo "build them with 'chore fixtures' — tests never skip on a missing fixture." >&2
        exit 1
    fi
    echo "fixtures: all $total present in test-disks/"
    exit 0
fi

# Resolve the requested names before starting the VM. Each recipe still
# publishes its entire family, including sidecars from the same build.
target_for_artefact() {
    local target artefact
    for target in $TARGETS; do
        while IFS= read -r artefact; do
            if [ "$artefact" = "$1" ]; then
                printf '%s\n' "$target"
                return 0
            fi
        done < <(artefacts_for "$target")
    done
    echo "build-fixtures: unknown artefact '$1'" >&2
    return 2
}

requested=()
if [ "${1:-}" = "--ensure" ]; then
    shift
    if [ "$#" -eq 0 ]; then
        echo "usage: build-fixtures.sh --ensure <artefact>..." >&2
        exit 2
    fi
    requested=("$@")
    targets=""
    for artefact in "${requested[@]}"; do
        target="$(target_for_artefact "$artefact")"
        if [ ! -f "$DISKS/$artefact" ]; then
            case " $targets " in
                *" $target "*) ;;
                *) targets="${targets:+$targets }$target" ;;
            esac
        fi
    done
    if [ -z "$targets" ]; then
        echo "fixtures: all requested artefacts present in test-disks/"
        exit 0
    fi
else
    targets="$*"
    [ -n "$targets" ] || targets="$TARGETS"
fi

HARNESS="$REPO/../fs-linux-test-harness"
VM="$HARNESS/scripts/vm.sh"

if [ ! -x "$VM" ]; then
    echo "build-fixtures: the harness is not checked out at $HARNESS." >&2
    echo "                Run 'chore siblings' first." >&2
    exit 1
fi

cd "$REPO"
# shellcheck source=/dev/null
. "$HARNESS/scripts/vm-session.sh"

share="$("$VM" share)"
out="$share/fixtures"
# EMPTIED, NOT REPLACED. The run attaches this share to the shared
# guest over virtiofs. A live mount can still hold the directory by inode.
# Removing it on the host and making a new one leaves the guest writing
# into the deleted one: `cp` succeeds, and the `mv` beside it cannot find what it just
# wrote. Measured here, as `mv: cannot stat .../btrfs-default.img.partial`.
mkdir -p "$out"
find "$out" -mindepth 1 -delete

started=$(date +%s)
# The repository is mounted at /repo in the guest, so the recipes are
# already there: nothing is copied in, and there is exactly one copy of
# them to keep right.
"$VM" run "bash /repo/test-disks/guest-build-images.sh /share/fixtures $targets"

built=0
while IFS= read -r -d '' image; do
    rel="${image#"$out"/}"
    # Checked on the host rather than taken on the guest's word: every
    # image must carry the btrfs superblock magic (`_BHRfS_M` at byte
    # 0x40 of the superblock, which lives at 64 KiB).
    magic="$(dd if="$image" bs=1 skip=$((65536 + 0x40)) count=8 status=none)"
    if [ "$magic" != "_BHRfS_M" ]; then
        echo "build-fixtures: $rel has no btrfs superblock magic (got '$magic')" >&2
        exit 1
    fi
    mkdir -p "$(dirname "$DISKS/$rel")"
    # Use large reads but detect zero runs at 4 KiB granularity. A small
    # amount of metadata should not make a whole MiB of zeros get written.
    dd if="$image" of="$DISKS/$rel.partial" ibs=1048576 obs=4096 conv=sparse status=none
    mv -f "$DISKS/$rel.partial" "$DISKS/$rel"
    rm -f "$image"
    built=$((built + 1))
done < <(find "$out" -name '*.img' -print0)

moved=0
while IFS= read -r -d '' artefact; do
    rel="${artefact#"$out"/}"
    mkdir -p "$(dirname "$DISKS/$rel")"
    cp "$artefact" "$DISKS/$rel.partial"
    mv -f "$DISKS/$rel.partial" "$DISKS/$rel"
    rm -f "$artefact"
    moved=$((moved + 1))
done < <(find "$out" -type f ! -name '*.img' -print0)

for artefact in "${requested[@]}"; do
    if [ ! -f "$DISKS/$artefact" ]; then
        echo "build-fixtures: the guest did not produce '$artefact'" >&2
        exit 1
    fi
done

[ "$built" -gt 0 ] || { echo "build-fixtures: the guest produced no images" >&2; exit 1; }
echo "build-fixtures: $built image(s) and $moved other artefact(s) in test-disks/ ($(( $(date +%s) - started ))s in the VM)"
