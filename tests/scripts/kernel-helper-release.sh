#!/usr/bin/env bash
# Drive the guest helper with fake loop and mount commands. The backing
# file remains busy after detach, as with a loop marked for autoclear.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
mkdir -p "$repo/tmp"
box="$(mktemp -d "$repo/tmp/kernel-helper-release.XXXXXX")"
trap 'rm -rf -- "$box"' EXIT
mkdir "$box/bin"
export RELEASE_TEST_BOX="$box"

python3 - "$repo/tests/support/src/kernel.rs" "$box" <<'PY'
from pathlib import Path
import shlex
import sys

source = Path(sys.argv[1]).read_text().split("fn guest_script(", 1)[1]
template = source.split('r#"set -euo pipefail', 1)[1].split('"#,', 1)[0]
box = Path(sys.argv[2])
paths = {name: shlex.quote(str(box / name)) for name in ("dir", "image", "stdout", "stderr", "status")}
(box / "image").touch()
commands = dict(paths, clear="true", guest_work="guest_work() { mktemp -d; }", script=shlex.quote('exit "${RELEASE_TEST_SCRIPT_STATUS:-0}"'))
template = "set -euo pipefail" + template
(box / "guest.sh").write_text(template.format(
    **commands, local_scratch=1, mode="ro", losetup="--read-only", options="ro", copy_back="true",
))
(box / "guest-copy.sh").write_text(template.format(
    **commands, local_scratch=0, mode="rw", losetup="", options="rw",
    copy_back='test -e "$RELEASE_TEST_BOX/detached" && touch "$RELEASE_TEST_BOX/copied"',
))
PY

cat >"$box/bin/stub" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
cd "$RELEASE_TEST_BOX"
case "${0##*/}" in
    mktemp) mkdir "$PWD/work"; printf '%s\n' "$PWD/work" ;;
    btrfs) ;;
    udevadm)
        if [[ -e detached && "${RELEASE_TEST_FAILURE:-}" == settle ]]; then
            echo 'injected settle failure' >&2
            exit 1
        fi
        if [[ -e detached && ! -e alias ]]; then rm held; fi ;;
    sleep) touch ready ;;
    mount)
        if [[ "$1" == --bind ]]; then
            [[ "$2" == "$PWD/image" && "$3" == "$PWD/work/image" ]]
            touch alias
        else
            [[ "${RELEASE_TEST_FAILURE:-}" != mount ]] || { echo 'injected mount failure' >&2; exit 32; }
            touch mounted
        fi ;;
    mountpoint)
        path="${!#}"
        if [[ "$path" == "$PWD/work/mnt" && -e mounted ]] ||
           [[ "$path" == "$PWD/work/image" && -e alias ]]; then
            exit 0
        fi
        exit 32 ;;
    umount)
        case "${!#}" in
            "$PWD/work/mnt")
                [[ "${RELEASE_TEST_FAILURE:-}" != unmount ]] || { echo 'injected unmount failure' >&2; exit 32; }
                rm mounted ;;
            "$PWD/work/image")
                if [[ -e held ]]; then
                    [[ -e detached && -e ready && "${RELEASE_TEST_FAILURE:-}" != busy ]] ||
                        { echo 'injected busy backing file' >&2; exit 32; }
                fi
                rm -f alias held ;;
            *) exit 99 ;;
        esac ;;
    losetup)
        if [[ "$1" == --find ]]; then
            [[ "${RELEASE_TEST_FAILURE:-}" != attach ]] || { echo 'injected attach failure' >&2; exit 32; }
            if [[ "$3" == --read-only ]]; then
                [[ "$4" == "$PWD/image" || ( "$4" == "$PWD/work/image" && -e alias ) ]]
            else
                [[ "$3" == "$PWD/work/image" && -f "$3" && ! -e alias ]]
            fi
            touch held
            printf '/dev/loop99\n'
        else
            [[ "$1" == -d && "$2" == /dev/loop99 && ! -e mounted ]]
            [[ "${RELEASE_TEST_FAILURE:-}" != detach ]] || { echo 'injected detach failure' >&2; exit 32; }
            touch detached
        fi ;;
    *) exit 99 ;;
esac
STUB
chmod +x "$box/bin/stub"
for name in btrfs losetup mktemp mount mountpoint sleep udevadm umount; do
    ln -s stub "$box/bin/$name"
done

run() {
    rm -rf -- "$box/work"
    rm -f -- "$box"/{alias,held,detached,ready,mounted,status,copied}
    PATH="$box/bin:$PATH" bash "$box/${1:-guest}.sh" >"$box/output" 2>&1
}
require() {
    if ! "$@"; then
        printf 'not ok: %s\n' "$*" >&2
        cat "$box/output" >&2
        exit 1
    fi
}
released() {
    [[ -e "$box/detached" && ! -e "$box/held" && ! -e "$box/work" ]]
}
failed_without_status() {
    [[ ! -e "$box/status" ]]
}

if RELEASE_TEST_FAILURE=mount run; then
    echo 'not ok: mount failure was accepted' >&2
    exit 1
fi
require grep -q 'injected mount failure' "$box/output"
require released
require failed_without_status

if RELEASE_TEST_FAILURE=attach run; then
    echo 'not ok: attach failure was accepted' >&2
    exit 1
fi
require grep -q 'injected attach failure' "$box/output"
require test ! -e "$box/alias"
require test ! -e "$box/work"
require failed_without_status

require run
require released
require test "$(cat "$box/status")" = 0

RELEASE_TEST_SCRIPT_STATUS=19 run
require released
require test "$(cat "$box/status")" = 19

if RELEASE_TEST_FAILURE=settle run; then
    echo 'not ok: settle failure was accepted' >&2
    exit 1
fi
require grep -q 'udev did not settle' "$box/output"
require released
require failed_without_status

for failure in unmount detach busy; do
    if RELEASE_TEST_FAILURE="$failure" run; then
        printf 'not ok: %s failure was accepted\n' "$failure" >&2
        exit 1
    fi
    require failed_without_status
    require test -d "$box/work"
    case "$failure" in
        busy) require grep -q 'injected busy backing file' "$box/output" ;;
        *) require grep -q "injected $failure failure" "$box/output" ;;
    esac
done
require run guest-copy
require released
require test -e "$box/copied"
require test "$(cat "$box/status")" = 0

RELEASE_TEST_SCRIPT_STATUS=19 run guest-copy
require released
require test ! -e "$box/copied"
require test "$(cat "$box/status")" = 19

echo 'ok kernel-helper-release: both exit paths wait for release and report teardown failures'
