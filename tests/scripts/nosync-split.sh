#!/usr/bin/env bash
#
# nosync-split.sh -- the tests that make forced saves and prove nothing about them run
# without them; every other test, and every new one, makes them.
#
# Each file in tests/nosync/modules.txt was read whole before it joined the list: none
# of its tests depends on a save having reached the disk.
#
#   bash tests/scripts/nosync-split.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
cd "$REPO" || exit 1
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

mapfile -t mods < tests/nosync/modules.txt
[ "$(printf '%s\n' "${mods[@]}" | LC_ALL=C sort -u | wc -l)" = "${#mods[@]}" ] && ok "no file is listed twice" || fail "a file is listed twice"
for m in "${mods[@]}"; do
    [ -f "tests/$m.rs" ] || fail "tests/$m.rs is listed and is not there"
    grep -qE "oracle\(|guest_kernel_|fixture\(" "tests/$m.rs" && fail "$m uses a guest or a fixture"
done
for m in commit_order crash_consistency superblock_mirrors; do
    [ -f "tests/$m.rs" ] || fail "tests/$m.rs, which proves saves, is gone"
    printf '%s\n' "${mods[@]}" | grep -qx "$m" && fail "$m proves saves and is listed"
done
ok "the tests that prove saves make them"
# Only a program that a test starts needs the library: a test that saves in its own
# program counts its saves (tests/common/saves.rs), and a missing one fails it.
for m in "${mods[@]}"; do
    case "$m" in cli_*) ;; *) fail "$m starts no command-line tool, so it counts its saves instead" ;; esac
done
for m in commit_order crash_consistency superblock_mirrors; do
    grep -q "Saves::counted" "tests/$m.rs" && fail "$m proves saves and does not make them"
done
ok "only the command-line tests use the library"

# It is never part of the product or a release.
if grep -rnE "nosync" src include Cargo.toml build.rs .github/workflows/release.yml 2>/dev/null | grep -q .; then
    fail "the product or the release names nosync"
else
    ok "nothing that ships names it"
fi

# What test.sh runs.
dry() { env -u FS_BTRFS_TEST_NOSYNC "$@" TEST_SH_DRY=1 scripts/test.sh --locked --lib --test main -- --skip suite::z:: 2>/dev/null; }
plain="$(dry)"
[ "$plain" = "would run: cargo test --features cli,ffi --locked --lib --test main -- --skip suite::z::" ] && ok "without the setting nothing changes" || fail "without the setting: $plain"
want1="would run: cargo test --features cli,ffi --locked --lib --test main -- --skip suite::z::"
want2="would run: tests/nosync/run.sh cargo test --features cli,ffi --locked --test main -- --skip suite::z::"
for m in "${mods[@]}"; do want1+=" --skip suite::$m::"; want2+=" suite::$m::"; done
split="$(dry FS_BTRFS_TEST_NOSYNC=1)"
if [ "$(uname -s)" = Linux ]; then
    [ "$split" = "$want1"$'\n'"$want2" ] && ok "the two steps together are every test once" || fail "the split: $split"
else
    [ "$split" = "$plain" ] && ok "this host runs the tests as they were" || fail "not Linux, and split: $split"
fi
mkdir -p "$tmp/mac"; printf '#!/bin/sh\necho Darwin\n' >"$tmp/mac/uname"; chmod +x "$tmp/mac/uname"
[ "$(PATH="$tmp/mac:$PATH" dry FS_BTRFS_TEST_NOSYNC=1)" = "$plain" ] && ok "a Mac runs the tests as they were" || fail "a Mac is split"
listing="$(FS_BTRFS_TEST_NOSYNC=1 TEST_SH_DRY=1 scripts/test.sh --locked --test main -- --list 2>/dev/null)"
[ "$(wc -l <<<"$listing")" = 1 ] && ok "a listing is made once" || fail "a listing is split: $listing"
one="$(FS_BTRFS_TEST_NOSYNC=1 TEST_SH_DRY=1 scripts/test.sh --locked --test main one_test 2>/dev/null)"
[ "$(wc -l <<<"$one")" = 1 ] && ok "a test asked for by name runs once" || fail "a named test is split: $one"
other="$(FS_BTRFS_TEST_NOSYNC=1 TEST_SH_DRY=1 scripts/test.sh --locked --test fuzz_decoders 2>/dev/null)"
[ "$other" = "would run: cargo test --features cli,ffi --locked --test fuzz_decoders" ] && ok "another test program does not run the listed files" || fail "another program: $other"
lib="$(FS_BTRFS_TEST_NOSYNC=1 TEST_SH_DRY=1 scripts/test.sh --locked --lib 2>/dev/null)"
[ "$lib" = "would run: cargo test --features cli,ffi --locked --lib" ] && ok "the library alone does not run the listed files" || fail "the library: $lib"
all="$(FS_BTRFS_TEST_NOSYNC=1 TEST_SH_DRY=1 scripts/test.sh --locked 2>/dev/null)"
if [ "$(uname -s)" = Linux ]; then [ "$(wc -l <<<"$all")" = 2 ] && ok "no choice of program is every program, and is split" || fail "no choice: $all"; fi
# With no name in the list, the second step would have no filter and run every test.
# A copy of the script, with another list: it runs nothing here.
mkdir -p "$tmp/copy/scripts" "$tmp/copy/tests/nosync"
cp scripts/test.sh "$tmp/copy/scripts/"
listed() { # a list as printf writes it; what test.sh says it would run
    printf "$1" >"$tmp/copy/tests/nosync/modules.txt"
    FS_BTRFS_TEST_NOSYNC=1 TEST_SH_DRY=1 "$tmp/copy/scripts/test.sh" --locked --test main 2>"$tmp/err"
}
if [ "$(uname -s)" = Linux ]; then
    for list in '' '\n' '# a comment\n' '\n# a comment\n   \n' '\r\n' ' \t\n' '# no line break'; do
        if said="$(listed "$list")"; then
            fail "a list that names nothing is accepted: $(printf '%q' "$list")"
        elif [ -n "$said" ]; then
            fail "refused only after something ran: $said"
        else
            grep -q "names no test file" "$tmp/err" || fail "refused for another reason: $(tail -1 "$tmp/err")"
        fi
    done
    for list in './cli_import\n' 'cli_import.rs\n' 'suite::cli_import\n' 'cli_import cli_defrag\n' '*\n' 'cli_import\n::\n'; do
        said="$(listed "$list")" && fail "a line that is no name is accepted: $(printf '%q' "$list")"
        [ -z "${said:-}" ] || fail "refused only after something ran: $said"
    done
    good="$(listed 'cli_import\n')"
    for list in 'cli_import' '  cli_import\n' 'cli_import\r\n' '\n# why\ncli_import # this one\n\n'; do
        [ -n "$good" ] && [ "$(listed "$list")" = "$good" ] || fail "read as another list: $(printf '%q' "$list")"
    done
    rm -f "$tmp/copy/tests/nosync/modules.txt"
    FS_BTRFS_TEST_NOSYNC=1 TEST_SH_DRY=1 "$tmp/copy/scripts/test.sh" --locked --test main >/dev/null 2>&1 && fail "a list that is not there is accepted"
    ok "a list that names nothing, or is no list of names, is refused before anything runs"
fi
for t in 'test:unit unit' 'whole suite, test profile'; do
    grep -F "$t" chores.yml | grep -q 'FS_BTRFS_TEST_NOSYNC=1' && ok "the tier ($t) asks for it" || fail "the tier ($t) does not ask for it"
done

# What the library does: the kernel refuses to sync a pipe, so a pipe that syncs shows
# the call was not made, and a descriptor that is not open is still an error.
if [ "$(uname -s)" = Linux ]; then
    cat >"$tmp/probe.py" <<'P'
import os
r, w = os.pipe()
def says(call):
    try:
        call(); return "done"
    except OSError:
        return "refused"
print(says(lambda: os.fsync(w)), says(lambda: os.fdatasync(w)), says(lambda: os.fsync(987)))
P
    cat >"$tmp/cargo" <<'P'
#!/usr/bin/env bash
v="CARGO_TARGET_$(rustc -vV | sed -n 's/^host: //p' | tr 'a-z-' 'A-Z_')_RUNNER"
${!v:-} python3 "$PROBE"
python3 "$PROBE"
P
    chmod +x "$tmp/cargo"
    got="$(PROBE="$tmp/probe.py" CARGO_TARGET_DIR="$tmp/target" tests/nosync/run.sh "$tmp/cargo" 2>"$tmp/err")"
    [ "$got" = $'done done refused\nrefused refused refused' ] && ok "a test program makes no save, its errors stay, and cargo itself is not touched" || fail "the library: $got $(tail -1 "$tmp/err")"

    # `main` has a save of its own (tests/common/saves.rs). It must not hide the library's.
    cat >"$tmp/own.rs" <<P
#[path = "$REPO/tests/common/saves.rs"]
#[allow(dead_code)]
mod saves;
fn main() {
    let (_r, w) = std::io::pipe().unwrap();
    let w = std::fs::File::from(std::os::fd::OwnedFd::from(w));
    println!("{} {}", w.sync_all().is_ok(), w.sync_data().is_ok());
}
P
    if rustc --edition 2021 -o "$tmp/own" "$tmp/own.rs" 2>"$tmp/err"; then
        lib="$(find "$tmp/target" -name libnosync.so)"
        [ "$("$tmp/own") / $(LD_PRELOAD="$lib" "$tmp/own")" = "false false / true true" ] && ok "a program with a save of its own still uses the library's" || fail "its own save: $("$tmp/own") / $(LD_PRELOAD="$lib" "$tmp/own")"
    else
        fail "the program with a save of its own does not build: $(tail -3 "$tmp/err")"
    fi
fi

[ "$fails" -eq 0 ] || { echo "$fails failed" >&2; exit 1; }
