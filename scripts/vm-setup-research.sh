#!/usr/bin/env bash
# Guest setup for the dirty-log research run (#817), on any pinned guest.
#
# scripts/vm-setup.sh refuses btrfs-progs older than 5.16, which a Debian 11
# guest has. The research needs the guest's kernel, not its progs: it makes
# and dumps every image with the same pinned static btrfs-progs that
# vm-setup.sh installs, so the dumps from every kernel are decoded alike.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive

apt-get update -qq
# attr: the kernel oracle's report asks `getfattr` what a replay kept, and a
# guest without it answers "no extended attributes" instead of naming the tool
# it does not have.
apt-get install -y -qq python3 util-linux curl attr >/dev/null
modprobe loop
modprobe btrfs

static_progs_version=7.1
static_progs_dir=/opt/btrfs-progs-static
case "$(uname -m)" in
    x86_64)
        static_progs_asset=btrfs.box.static
        static_progs_sha256=ed9a8815d12e40d2bf413d1259133a6727106715a2e5d8095179439b5d3f1467
        ;;
    *)
        echo "vm-setup-research: x86_64 only, got $(uname -m)" >&2
        exit 1
        ;;
esac
if ! echo "$static_progs_sha256  $static_progs_dir/btrfs.box" | sha256sum -c --status 2>/dev/null; then
    mkdir -p "$static_progs_dir"
    curl -fsSL --retry 5 --retry-all-errors -o "$static_progs_dir/btrfs.box.partial" \
        "https://github.com/kdave/btrfs-progs/releases/download/v$static_progs_version/$static_progs_asset"
    echo "$static_progs_sha256  $static_progs_dir/btrfs.box.partial" | sha256sum -c --status || {
        echo "vm-setup-research: btrfs-progs v$static_progs_version does not match its pinned checksum" >&2
        exit 1
    }
    chmod 755 "$static_progs_dir/btrfs.box.partial"
    mv -f "$static_progs_dir/btrfs.box.partial" "$static_progs_dir/btrfs.box"
fi
for tool in btrfs mkfs.btrfs; do
    ln -sfn btrfs.box "$static_progs_dir/$tool"
done
# THE KERNEL ORACLE SPAWNS THESE BY NAME. tests/support runs `btrfs device
# scan --forget`, `btrfs check` and `mount -t btrfs` in this guest, and unlike
# every other guest this one has no distribution btrfs-progs to answer them:
# vm-setup.sh installs 7.1 in a directory of its own and keeps it off PATH so
# that no existing answer moves, which on this guest is only a command that does
# not exist. So the pinned build answers to its own name here as well, and the
# oracle judges a replay with the same progs the fixture was made with.
for tool in btrfs mkfs.btrfs; do
    ln -sfn "$static_progs_dir/$tool" "/usr/local/bin/$tool"
done
uname -r
"$static_progs_dir/btrfs" --version 2>&1 | sed -n 1p
