# shellcheck shell=bash
#
# registry-stubs.sh — sourced by the guards that run a pool's steps on a host
# against a stand-in of the kernel's device registry: fixture-pool-registry.sh
# for the fixture builds, oracle-pool-registry.sh for the test oracles.
#
# write_registry_stubs <bin>: the stand-ins, into <bin>. KERNEL names the
# stand-in kernel's directory, and PRG_REAL_MKTEMP the real mktemp.
write_registry_stubs() {
sandbox_bin="$1"
mkdir -p "$sandbox_bin"
# --- the stubs -----------------------------------------------------------
#
# An image is a text file: "<fsid> <members> <devid>". $KERNEL/loops/<n> is
# what /dev/loop<n> is attached to, $KERNEL/reg/loop<n> the registry's entry
# for that device, and $KERNEL/mounted/<fsid> a mounted filesystem.
for tool in setfattr getfattr setfacl getfacl chattr lsattr python3 sync dd dmesg; do
    printf '#!/usr/bin/env bash\nexit 0\n' > "$sandbox_bin/$tool"
done
printf '#!/usr/bin/env bash\necho 0\n' > "$sandbox_bin/id"
printf '#!/usr/bin/env bash\necho 1\n' > "$sandbox_bin/od"
printf '#!/usr/bin/env bash\necho 0\n' > "$sandbox_bin/stat"
printf '#!/usr/bin/env bash\necho "0  -"\n' > "$sandbox_bin/sha256sum"
printf '#!/usr/bin/env bash\n[ "$1" = settle ]\n' > "$sandbox_bin/udevadm"
cat > "$sandbox_bin/mktemp" <<'STUB'
#!/usr/bin/env bash
exec "$PRG_REAL_MKTEMP" -d "$KERNEL/work.XXXXXX"
STUB
cat > "$sandbox_bin/truncate" <<'STUB'
#!/usr/bin/env bash
: > "${!#}"
STUB
cat > "$sandbox_bin/cp" <<'STUB'
#!/usr/bin/env bash
args=()
for arg in "$@"; do [ "$arg" = --sparse=always ] || args+=("$arg"); done
exec /bin/cp "${args[@]}"
STUB
cat > "$sandbox_bin/losetup" <<'STUB'
#!/usr/bin/env bash
mkdir -p "$KERNEL/loops"
case "$1" in
    --find)
        file="${!#}"
        exec 9>"$KERNEL/loops.lock"; perl -e 'use Fcntl ":flock"; open(my $f, ">&=", 9); flock($f, LOCK_EX)'
        n=0; while [ -e "$KERNEL/loops/$n" ]; do n=$((n + 1)); done
        echo "$file" > "$KERNEL/loops/$n"
        mkdir -p "$KERNEL/dev"; : > "$KERNEL/dev/loop$n"
        echo "/dev/loop$n"
        ;;
    -d) rm -f "$KERNEL/loops/${2#/dev/loop}" ;;
    -a) for f in "$KERNEL"/loops/*; do [ -f "$f" ] && echo "/dev/loop${f##*/}: [0]:0 ($(cat "$f"))"; done ;;
    *) echo "/dev/loop0: 0 0 (the stub loop device listing)" ;;
esac
exit 0
STUB
cat > "$sandbox_bin/mkfs.btrfs" <<'STUB'
#!/usr/bin/env bash
devices=()
for arg in "$@"; do
    case "$arg" in /dev/loop* | /*) devices+=("$arg") ;; esac
done
mkdir -p "$KERNEL/reg"
exec 9>"$KERNEL/fsid.lock"; perl -e 'use Fcntl ":flock"; open(my $f, ">&=", 9); flock($f, LOCK_EX)'
fsid="fs$(( $(cat "$KERNEL/fsid" 2>/dev/null || echo 0) + 1 ))"
echo "${fsid#fs}" > "$KERNEL/fsid"
i=0
for dev in "${devices[@]}"; do
    i=$((i + 1))
    case "$dev" in
        /dev/loop*)
            echo "$fsid ${#devices[@]} $i" > "$(cat "$KERNEL/loops/${dev#/dev/loop}")"
            echo "$fsid" > "$KERNEL/reg/${dev#/dev/}"
            ;;
        *) echo "$fsid ${#devices[@]} $i" > "$dev" ;;
    esac
done
STUB
cat > "$sandbox_bin/btrfs" <<'STUB'
#!/usr/bin/env bash
mkdir -p "$KERNEL/reg" "$KERNEL/mounted"
case "$1 $2 ${3:-}" in
    "--version  ") echo "btrfs-progs v0 (stub)" ;;
    "filesystem df "*) printf 'Data, RAID0: x\nData, RAID1: x\nData, RAID5: x\nData, RAID6: x\n' ;;
    "device scan --forget")
        shift 3
        if [ $# -eq 0 ]; then
            for r in "$KERNEL"/reg/*; do
                [ -f "$r" ] || continue
                [ -e "$KERNEL/mounted/$(cat "$r")" ] || rm -f "$r"
            done
        else
            for dev in "$@"; do
                r="$KERNEL/reg/${dev##*/}"
                [ -f "$r" ] && [ ! -e "$KERNEL/mounted/$(cat "$r")" ] && rm -f "$r"
            done
        fi
        ;;
    "device scan "*)
        shift 2
        for dev in "$@"; do
            read -r fsid _ < "$(cat "$KERNEL/loops/${dev#/dev/loop}")"
            echo "$fsid" > "$KERNEL/reg/${dev#/dev/}"
        done
        ;;
esac
exit 0
STUB
cat > "$sandbox_bin/mount" <<'STUB'
#!/usr/bin/env bash
case " $* " in *" remount"*|*"remount,"*) exit 0 ;; esac
source="${*: -2:1}"
target="${!#}"
case "$source" in
    /dev/loop*) image="$(cat "$KERNEL/loops/${source#/dev/loop}")" ;;
    *) image="$source" ;;
esac
read -r fsid members _ < "$image"
if [ "${members:-1}" -gt 1 ]; then
    if [ -e "$KERNEL/gate" ] && [ ! -e "$KERNEL/gate.reached" ]; then
        : > "$KERNEL/gate.reached"
        while [ -e "$KERNEL/gate" ]; do sleep 0.1; done
    fi
    known=$(grep -lx "$fsid" "$KERNEL"/reg/* 2>/dev/null | wc -l | tr -d ' ')
    if [ "$known" -lt "$members" ]; then
        echo "BTRFS error: devid missing for $fsid, $known of $members known" >> "$KERNEL/dmesg.log"
        echo "mount: $target: wrong fs type, bad option, bad superblock on $source, missing codepage or helper program, or other error." >&2
        exit 32
    fi
fi
mkdir -p "$KERNEL/mounted"
echo "$target" > "$KERNEL/mounted/$fsid"
STUB
cat > "$sandbox_bin/umount" <<'STUB'
#!/usr/bin/env bash
for m in "$KERNEL"/mounted/*; do
    [ -f "$m" ] && [ "$(cat "$m")" = "$1" ] && rm -f "$m"
done
exit 0
STUB
cat > "$sandbox_bin/mountpoint" <<'STUB'
#!/usr/bin/env bash
grep -qxF "${!#}" "$KERNEL"/mounted/* 2>/dev/null
STUB
# flock(1) on a descriptor: perl takes the lock on the open file description
# that this process inherited, so it holds for the shell that opened it.
cat > "$sandbox_bin/flock" <<'STUB'
#!/usr/bin/env bash
mode=LOCK_EX
case "$1" in -n) mode="LOCK_EX|LOCK_NB"; shift ;; -u) mode=LOCK_UN; shift ;; esac
exec perl -e 'use Fcntl ":flock"; open(my $f, ">&=", $ARGV[0]) or exit 2; flock($f, '"$mode"') or exit 1' "$1"
STUB
chmod +x "$sandbox_bin"/*

}
