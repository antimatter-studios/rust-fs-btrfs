#!/usr/bin/env bash
# `chore staticlib` copies the archive from where cargo built it (#819).
#
# cargo decides where its output goes: ./target by default, or wherever
# CARGO_TARGET_DIR or `build.target-dir` in a config file says, and a relative
# value counts from the directory cargo runs in. The task has to copy from
# that place, so each case below runs the REAL task from chores.yml with real
# cargo, then compares dist/ with the archive cargo left where it was told to.
#
# A MISSING ARCHIVE IS THE LOUD FAILURE AND A STALE ONE IS THE QUIET ONE. A task
# that always reads ./target fails when ./target is empty, and with an old
# build in ./target it succeeds and ships that old archive. So every case plants
# a decoy there, and compares bytes rather than asking whether a file arrived.
# The last case is the control: the task put back to the fixed path succeeds
# and ships the decoy, and the comparison has to see it.
#
# THE CRATE IS A STAND-IN of one function under the real package name, in a
# sandbox with a stand-in ../rust-fs-core beside it. What is under test is where
# the archive lands, which does not depend on what is in it, so this builds in
# seconds and can run on every pull request. The one thing it takes from the
# real ../rust-fs-core is the symbol check the task runs in place (#1001).
#
# TRIPLE is the host's: a Linux runner cannot build for the Apple triple the
# task names by default.
#
#   bash tests/scripts/test-staticlib-target-dir.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LIB=fs_btrfs

fails=0
fail() { echo "FAIL  $*" >&2; fails=$((fails + 1)); }

# NOTHING SKIPS: what this needs and cannot find is a failure naming the
# task that provides it.
command -v chore >/dev/null 2>&1 || { echo "FAIL  chore is not on PATH (the install-chore action)" >&2; exit 1; }
command -v cargo >/dev/null 2>&1 || { echo "FAIL  cargo is not on PATH (rust-toolchain.toml names the toolchain)" >&2; exit 1; }
CHECK="$REPO/../rust-fs-core/scripts/check-c-abi-symbols.sh"
[ -f "$CHECK" ] || { echo "FAIL  no $CHECK (run 'chore siblings')" >&2; exit 1; }
triple="$(rustc -vV | sed -n 's/^host: //p')"
[ -n "$triple" ] || { echo "FAIL  rustc -vV names no host triple" >&2; exit 1; }

sandbox="$REPO/tmp/staticlib-target-dir"
log="$REPO/tmp/logs/staticlib-target-dir.log"
[ ! -e "$sandbox" ] || rm -r "$sandbox"
mkdir -p "$sandbox" "$(dirname "$log")"
trap '[ ! -e "$sandbox" ] || rm -r "$sandbox"' EXIT
: > "$log"

# The caller's own setting must not decide a case, and neither may a config
# file in the caller's CARGO_HOME: each case states its own.
unset CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR
export CARGO_HOME="$sandbox/cargo-home"

# A fresh crate per case, so no case sees another's dist/ or fingerprint.
crate=""
fresh_crate() {
    crate="$sandbox/$1/rust-fs-btrfs"
    mkdir -p "$crate/src" "$crate/include" "$sandbox/$1/rust-fs-core/include" "$sandbox/$1/rust-fs-core/scripts"
    cp "$REPO/chores.yml" "$REPO/rust-toolchain.toml" "$crate/"
    # The task checks the built archive defines what both headers declare
    # (#981), so the stand-in's headers declare exactly what its lib.rs defines.
    cp "$CHECK" "$sandbox/$1/rust-fs-core/scripts/"
    printf '#include <stdint.h>\nuint32_t fs_btrfs_target_dir_probe(void);\n' > "$crate/include/$LIB.h"
    printf '#include <stdint.h>\nuint32_t fs_core_target_dir_probe(void);\n' > "$sandbox/$1/rust-fs-core/include/fs_core.h"
    # [workspace] stops cargo walking up into this repository's own manifest.
    cat > "$crate/Cargo.toml" <<EOF
[package]
name = "rust-fs-btrfs"
version = "0.0.0"
edition = "2021"

[lib]
name = "$LIB"
crate-type = ["staticlib"]

[features]
ffi = []

[workspace]
EOF
    printf '#[no_mangle]\npub extern "C" fn fs_btrfs_target_dir_probe() -> u32 { 819 }\n#[no_mangle]\npub extern "C" fn fs_core_target_dir_probe() -> u32 { 981 }\n' > "$crate/src/lib.rs"
    (cd "$crate" && cargo generate-lockfile --offline) >> "$log" 2>&1 ||
        fail "$1: cargo generate-lockfile failed; see $log"
}

# An old archive in ./target, where a fixed path would find one.
plant_decoy() {
    mkdir -p "$crate/target/$triple/release"
    echo "an old build, not the archive cargo was asked for" > "$crate/target/$triple/release/lib$LIB.a"
}

# build_and_compare LABEL EXPECTED-TARGET-DIR [VAR=VALUE...]
build_and_compare() {
    local label="$1" target_dir="$2"
    shift 2
    local built="$target_dir/$triple/release/lib$LIB.a" shipped="$crate/dist/lib$LIB.a" output
    echo "== $label" >> "$log"
    if ! output="$(cd "$sandbox" && env ${1+"$@"} chore -C "$crate" staticlib "TRIPLE=$triple" 2>&1)"; then
        printf '%s\n' "$output" >> "$log"
        fail "$label: chore staticlib failed; see $log"
        printf '%s\n' "$output" | tail -n 4 | sed 's/^/      /' >&2
        return
    fi
    printf '%s\n' "$output" >> "$log"
    [ -f "$built" ] || { fail "$label: cargo left no archive at $built"; return; }
    [ -f "$shipped" ] || { fail "$label: chore staticlib left no dist/lib$LIB.a"; return; }
    cmp -s "$built" "$shipped" || fail "$label: dist/lib$LIB.a is not the archive cargo built at $built"
}

# 1. Nothing set: cargo builds in ./target, over the old archive.
fresh_crate unset
plant_decoy
build_and_compare "CARGO_TARGET_DIR unset" "$crate/target"

# 2. An absolute directory outside the crate.
fresh_crate absolute
plant_decoy
build_and_compare "absolute CARGO_TARGET_DIR" "$sandbox/absolute-target" "CARGO_TARGET_DIR=$sandbox/absolute-target"

# 3. A relative directory, which counts from the crate, where cargo runs: the
#    command starts from the sandbox, so it is not the caller's directory.
fresh_crate relative
plant_decoy
build_and_compare "relative CARGO_TARGET_DIR" "$crate/relative-target" "CARGO_TARGET_DIR=relative-target"

# 4. A relative directory that leaves the crate.
fresh_crate parent
plant_decoy
build_and_compare "relative CARGO_TARGET_DIR above the crate" "$sandbox/parent/parent-target" "CARGO_TARGET_DIR=../parent-target"

# 5. Not an environment variable at all: cargo's own configuration.
fresh_crate config
mkdir -p "$crate/.cargo"
printf '[build]\ntarget-dir = "config-target"\n' > "$crate/.cargo/config.toml"
plant_decoy
build_and_compare "build.target-dir in .cargo/config.toml" "$crate/config-target"

# refused_and_not_shipped LABEL WHAT-THE-LOG-MUST-SAY
#
# An archive the C ABI symbol check did not pass must not ship (#1003). The
# text is required so that a task failing for some other reason, before it
# reaches the check, does not count as the refusal.
refused_and_not_shipped() {
    local label="$1" reason="$2" output status=0
    echo "== $label" >> "$log"
    output="$(cd "$sandbox" && chore -C "$crate" staticlib "TRIPLE=$triple" 2>&1)" || status=$?
    printf '%s\n' "$output" >> "$log"
    [ -f "$crate/target/$triple/release/lib$LIB.a" ] || fail "$label: cargo built no archive, so there was nothing to refuse"
    grep -qF "$reason" <<<"$output" || fail "$label: the log does not say '$reason'; see $log"
    [ "$status" -ne 0 ] || fail "$label: chore staticlib succeeded"
    [ ! -e "$crate/dist/lib$LIB.a" ] || fail "$label: chore staticlib shipped dist/lib$LIB.a"
}

# 6. The header declares a function the archive lacks: the check refuses it.
fresh_crate undefined-symbol
printf 'uint32_t fs_btrfs_not_in_the_archive(void);\n' >> "$crate/include/$LIB.h"
refused_and_not_shipped "a declared function the archive lacks" "fs_btrfs_not_in_the_archive"

# 7. The check cannot run at all, which is not a pass either.
fresh_crate no-check
rm "$sandbox/no-check/rust-fs-core/scripts/check-c-abi-symbols.sh"
refused_and_not_shipped "no symbol check to run" "check-c-abi-symbols.sh: No such file or directory"

# 8. THE CONTROL. With the copy put back to the fixed path, the task still
#    succeeds and ships the old archive; the comparison used above must differ.
fresh_crate control
plant_decoy
# shellcheck disable=SC2016  # the manifest's own text, `$target_dir` and all
sed 's|cp "$target_dir/|cp "target/|' "$crate/chores.yml" > "$crate/chores.fixed"
mv "$crate/chores.fixed" "$crate/chores.yml"
grep -qF 'cp "target/{{.TRIPLE}}/release/' "$crate/chores.yml" ||
    fail "control: could not put the fixed path back into chores.yml"
if output="$(cd "$sandbox" && CARGO_TARGET_DIR="$sandbox/control-target" chore -C "$crate" staticlib "TRIPLE=$triple" 2>&1)"; then
    printf '%s\n' "$output" >> "$log"
    built="$sandbox/control-target/$triple/release/lib$LIB.a"
    [ -f "$built" ] || fail "control: cargo left no archive at $built"
    ! cmp -s "$built" "$crate/dist/lib$LIB.a" ||
        fail "control: the fixed path shipped cargo's archive, so the cases above prove nothing"
    cmp -s "$crate/target/$triple/release/lib$LIB.a" "$crate/dist/lib$LIB.a" ||
        fail "control: the fixed path did not ship the old archive"
else
    printf '%s\n' "$output" >> "$log"
    fail "control: chore staticlib failed instead of shipping the old archive; see $log"
fi

if [ "$fails" -gt 0 ]; then
    echo "chore output: $log" >&2
    exit 1
fi
echo "PASS  chore staticlib copies the archive from where cargo built it"
