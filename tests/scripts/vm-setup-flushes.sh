#!/usr/bin/env bash
# scripts/vm-setup.sh installs the guest's packages without a disk flush for
# every file dpkg writes, and flushes once when they are all in (#994). The
# flushes are what made the package install take from 2 to 6 minutes: the same
# 88 packages asked for about 9200 of them, and waited 75 of 98 seconds.
#
# No VM: the setup runs here against stub tools, with its one absolute path,
# the static btrfs-progs directory, moved into a sandbox. The stub `eatmydata`
# marks what runs under it, as the real one preloads its library into it.
set -uo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fails=0
ok() { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$((fails + 1)); }
mkdir -p "$REPO/tmp"
box="$(mktemp -d "$REPO/tmp/vm-setup-flushes.XXXXXX")"
trap 'rm -rf "$box"' EXIT
mkdir -p "$box/bin"
export SETUP_TEST_BOX="$box"

stub() { { echo '#!/usr/bin/env bash'; cat; } > "$box/bin/$1"; chmod +x "$box/bin/$1"; }
# One line a call: whether flushes are dropped, then the command.
stub apt-get <<'STUB'
echo "${SETUP_NO_FLUSH:-flushed} apt-get $*" >> "$SETUP_TEST_BOX/calls"
case " $* " in
    *" btrfs-progs "*) exit "${SETUP_INSTALL_STATUS:-0}" ;;
esac
STUB
stub eatmydata <<'STUB'
SETUP_NO_FLUSH=unflushed exec "$@"
STUB
stub sync <<'STUB'
echo "${SETUP_NO_FLUSH:-flushed} sync $*" >> "$SETUP_TEST_BOX/calls"
STUB
stub modprobe <<'STUB'
exit 0
STUB
stub uname <<'STUB'
echo x86_64
STUB
stub btrfs <<'STUB'
echo "btrfs-progs v6.2"
STUB
stub mkfs.btrfs <<'STUB'
echo "mkfs.btrfs, part of btrfs-progs v6.2"
STUB
stub curl <<'STUB'
while [ "$#" -gt 0 ]; do
    [ "$1" = -o ] && { printf '#!/usr/bin/env bash\necho static\n' > "$2"; exit 0; }
    shift
done
exit 2
STUB
stub sha256sum <<'STUB'
read -r _ file
[ -f "$file" ]
STUB

sed "s#^static_progs_dir=.*#static_progs_dir=\"\$SETUP_TEST_BOX/static\"#" \
    "$REPO/scripts/vm-setup.sh" > "$box/setup.sh"
if ! grep -Fxq "static_progs_dir=\"\$SETUP_TEST_BOX/static\"" "$box/setup.sh"; then
    echo "not ok the static btrfs-progs directory was not moved into the sandbox; the setup is not run" >&2
    exit 1
fi

# setup [VARIABLE=VALUE...]: one setup, its calls in $box/calls and its status
# in $status.
setup() {
    rm -rf "$box/static"
    : > "$box/calls"
    status=0
    env PATH="$box/bin:$PATH" "$@" bash "$box/setup.sh" > "$box/log" 2>&1 < /dev/null || status=$?
}

setup
if [ "$status" -eq 0 ]; then ok "the setup passes against the stub tools"
else fail "the setup exited $status against the stub tools: $(tail -n 3 "$box/log")"; fi

# Every package the setup asks for, but the one that drops the flushes.
installs="$(grep ' apt-get install ' "$box/calls" | grep -v ' eatmydata$')"
if [ -n "$installs" ] && ! grep -qv '^unflushed ' <<< "$installs"; then
    ok "the packages are installed without a flush for every file"
else fail "the packages are installed with a flush for every file: ${installs:-no install was asked for}"; fi

# The flushes are put off, not lost: one follows the last install.
if [ "$(tail -n 1 "$box/calls")" = "flushed sync " ]; then
    ok "one flush follows the last install"
else fail "no flush follows the last install; the last call was: $(tail -n 1 "$box/calls")"; fi

setup SETUP_INSTALL_STATUS=100
if [ "$status" -eq 100 ]; then ok "a failed package install still ends the setup with its status"
else fail "a package install that exits 100 gave status $status"; fi

[ "$fails" -eq 0 ]
