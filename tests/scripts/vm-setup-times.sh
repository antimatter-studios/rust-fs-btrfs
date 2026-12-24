#!/usr/bin/env bash
# scripts/vm-setup.sh prints how long each of its parts took (#994), so a slow
# guest setup names its slow part. A part that fails is named and timed too,
# and the setup still ends with that part's own exit status.
#
# No VM: the setup runs here against stub tools, with its one absolute path,
# the static btrfs-progs directory, moved into a sandbox.
set -uo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fails=0
ok() { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$((fails + 1)); }
mkdir -p "$REPO/tmp"
box="$(mktemp -d "$REPO/tmp/vm-setup-times.XXXXXX")"
trap 'rm -rf "$box"' EXIT
mkdir -p "$box/bin"
export SETUP_TEST_BOX="$box"

stub() { { echo '#!/usr/bin/env bash'; cat; } > "$box/bin/$1"; chmod +x "$box/bin/$1"; }
# The index update is the slow part here, so its time has to show.
stub apt-get <<'STUB'
case "$1" in
    update) sleep 2 ;;
    install) exit "${SETUP_INSTALL_STATUS:-0}" ;;
esac
STUB
stub eatmydata <<'STUB'
exec "$@"
STUB
stub modprobe <<'STUB'
exit 0
STUB
stub uname <<'STUB'
echo x86_64
STUB
stub btrfs <<'STUB'
echo "btrfs-progs v${SETUP_PROGS_VERSION:-6.2}"
STUB
stub mkfs.btrfs <<'STUB'
echo "mkfs.btrfs, part of btrfs-progs v6.2"
STUB
# The download is a script that answers --version, and its checksum matches
# as soon as the file is there.
stub curl <<'STUB'
[ "${SETUP_CURL_STATUS:-0}" = 0 ] || exit "$SETUP_CURL_STATUS"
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

# setup NAME [VARIABLE=VALUE...]: one setup, its output in $box/NAME.log and its
# status in $status.
setup() {
    local name="$1"
    shift
    rm -rf "$box/static"
    status=0
    env PATH="$box/bin:$PATH" "$@" bash "$box/setup.sh" > "$box/$name.log" 2>&1 < /dev/null || status=$?
}
timed() { grep -Eq "^vm-setup: $2: [0-9]+ s\$" "$box/$1.log"; }
failed() { grep -Eq "^vm-setup: $2: [0-9]+ s, failed \\(exit $3\\)\$" "$box/$1.log"; }

began=$SECONDS
setup pass
wall=$((SECONDS - began))
if [ "$status" -eq 0 ]; then ok "the setup passes against the stub tools"
else fail "the setup exited $status against the stub tools: $(tail -n 3 "$box/pass.log")"; fi

missing=""
for part in "apt-get update" "package install" "kernel modules" "btrfs-progs version" "static btrfs-progs"; do
    timed pass "$part" || missing="$missing [$part]"
done
if [ -z "$missing" ]; then ok "every part of a passing setup prints the time it took"
else fail "a passing setup printed no time for:$missing"; fi

# Each part's own time, not the time since the setup began: the slow part shows
# its two seconds, and the parts add up to no more than the whole run.
slow="$(sed -n 's/^vm-setup: apt-get update: \([0-9]*\) s$/\1/p' "$box/pass.log")"
sum="$(sed -n 's/^vm-setup: .*: \([0-9]*\) s$/\1/p' "$box/pass.log" | awk '{ n += $1 } END { print n + 0 }')"
if [ "${slow:-0}" -ge 2 ] && [ "$sum" -le $((wall + 1)) ]; then ok "a part's time is its own"
else fail "the 2 s part printed '${slow:-nothing}', and the parts add up to $sum s of a $wall s run"; fi

# A tool's own failure, first in the middle of the setup and then in its last
# part, and a refusal the setup makes itself.
setup install SETUP_INSTALL_STATUS=100
if [ "$status" -eq 100 ] && timed install "apt-get update" && failed install "package install" 100 &&
    ! grep -q '^vm-setup: kernel modules' "$box/install.log"; then
    ok "a failed package install is named and timed, and its status ends the setup"
else fail "a package install that exits 100 gave status $status and: $(grep '^vm-setup' "$box/install.log" || echo 'no vm-setup line')"; fi

setup download SETUP_CURL_STATUS=22
if [ "$status" -eq 22 ] && failed download "static btrfs-progs" 22; then
    ok "a failed download is named and timed, and its status ends the setup"
else fail "a download that exits 22 gave status $status and: $(grep '^vm-setup' "$box/download.log" || echo 'no vm-setup line')"; fi

setup old SETUP_PROGS_VERSION=5.10
if [ "$status" -eq 1 ] && failed old "btrfs-progs version" 1 && grep -q 'is older than 5.16' "$box/old.log"; then
    ok "a refused btrfs-progs is named and timed, and the refusal still ends the setup"
else fail "a btrfs-progs 5.10 gave status $status and: $(grep '^vm-setup' "$box/old.log" || echo 'no vm-setup line')"; fi

[ "$fails" -eq 0 ]
