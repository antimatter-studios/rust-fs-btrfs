#!/usr/bin/env bash
# Whole-image reads make parallel tests proportional to disk size in RAM.
# Small outputs go through read_small_file, which enforces a 1 MiB cap.
# Captured oracle text is the one reviewed exception: std::process::Output
# requires whole stdout/stderr, and dump-tree can print more than 16 MiB.
#
# A disk image belongs on disk. Memory holds what a test is working on at
# that moment -- a block, a structure, a 1 MiB chunk -- never a whole image
# or a copy of one, because libtest multiplies it by every test running at
# once. So the test code -- every source under tests/, and in src/ what
# `#[cfg(test)]` compiles -- is also refused:
#   - a device that holds its image in memory: a type implementing
#     BlockRead or BlockDevice over a Vec, a map or a byte array, with no
#     device of its own underneath. A test volume is a sparse scratch image
#     (fs_btrfs_test_support::scratch_image) opened as a FileDevice.
#   - a whole image held as a Vec: a buffer sized from a source's
#     size_bytes(), an image read through read_bounded_file, or the salvage
#     conformance set's Driver, which takes every image as bytes (its
#     SourceDriver takes them as sources).
set -uo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fails=0
ok() { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$((fails + 1)); }

# The test code of the given sources, as `path:line:text`: the whole of a
# file under a tests/ directory or named *_tests.rs (a module src/ includes
# with #[path] under #[cfg(test)]), and elsewhere each item a #[cfg(test)]
# attribute marks, to its closing brace.
test_code() {
    awk '
        function count(text, chars,   copy) { copy = text; return gsub(chars, "", copy) }
        FNR == 1 {
            whole = FILENAME ~ /(^|\/)tests\// || FILENAME ~ /_tests\.rs$/
            depth = 0; armed = 0; inside = 0
        }
        whole { print FILENAME ":" FNR ":" $0; next }
        {
            opens = count($0, "[{]"); closes = count($0, "[}]")
            if (armed && !inside) {
                if (opens > 0) inside = 1
                else if ($0 ~ /;[ \t]*$/ && $0 !~ /^[ \t]*#/) armed = 0
            }
            if (inside) print FILENAME ":" FNR ":" $0
            depth += opens - closes
            if (inside && depth <= base) { inside = 0; armed = 0 }
            if (!armed && $0 ~ /^[ \t]*#\[cfg\(test\)\]/) { armed = 1; base = depth }
        }
    ' "$@"
}

# Every Rust source the scans read, relative to the repository.
sources() {
    rg --files tests src --glob '*.rs' | sort
}

# `path:line` of each in-memory device in a `test_code` stream: a type
# implementing BlockRead or BlockDevice whose definition holds a Vec, a map
# or a byte array and names no device it reads through.
memory_devices() {
    awk '
        function count(text, chars,   copy) { copy = text; return gsub(chars, "", copy) }
        {
            p = index($0, ":"); file = substr($0, 1, p - 1); rest = substr($0, p + 1)
            q = index(rest, ":"); line = substr(rest, 1, q - 1); text = substr(rest, q + 1)
            if (collecting != "") {
                body[collecting] = body[collecting] "\n" text
                depth += count(text, "[{(]") - count(text, "[})]")
                if (depth <= 0) collecting = ""
                next
            }
            if (match(text, /^[ \t]*(pub(\([a-z]+\))?[ \t]+)?struct[ \t]+[A-Za-z_][A-Za-z0-9_]*/)) {
                name = substr(text, RSTART, RLENGTH); sub(/.*struct[ \t]+/, "", name)
                key = file SUBSEP name; body[key] = text
                depth = count(text, "[{(]") - count(text, "[})]")
                if (depth > 0) collecting = key
            }
            if (match(text, /impl[^{]*(BlockRead|BlockDevice)[ \t]+for[ \t]+[A-Za-z_][A-Za-z0-9_]*/)) {
                name = substr(text, RSTART, RLENGTH); sub(/.*[ \t]for[ \t]+/, "", name)
                impl[file SUBSEP name] = file ":" line
            }
        }
        END {
            for (key in impl) {
                if (!(key in body)) continue
                held = body[key]
                if (held ~ /FileDevice|BlockRead|BlockDevice|Image/) continue
                if (held ~ /Vec<|BTreeMap<|HashMap<|\[u8;/) print impl[key]
            }
        }
    ' | sort -u
}

whole_image_pattern='vec!\[0(u8)?;[^\]]*size_bytes\(\)|impl[[:space:]]+([A-Za-z_]+::)*Driver[[:space:]]+for[[:space:]]|read_bounded_file\('

pattern='(^|[^[:alnum:]_])(std::)?fs::read[[:space:]]*\('
if printf '%s\n' 'let bytes = std::fs::read(&image);' | rg -q "$pattern"; then
    ok 'the guard detects a whole-image read'
else
    fail 'the guard detects a whole-image read'
fi

# The scans recognise the shapes they refuse, and pass the ones they do
# not: a sample of each, in a tests/ file and in a src/ file.
sample="$(mktemp -d)"
trap 'rm -rf "$sample"' EXIT
mkdir -p "$sample/tests" "$sample/src"
cat >"$sample/tests/memory.rs" <<'EOF'
struct Sparse(Mutex<BTreeMap<u64, [u8; 512]>>);
impl BlockRead for Sparse {}
struct Patched {
    base: FileDevice,
    patches: Mutex<Vec<(u64, Vec<u8>)>>,
}
impl fs_core::BlockRead for Patched {}
impl Driver for Btrfs {}
EOF
cat >"$sample/src/lib.rs" <<'EOF'
struct Production(Vec<u8>);
impl BlockRead for Production {}
fn whole(source: &dyn BlockRead) { let _ = vec![0u8; source.size_bytes() as usize]; }
#[cfg(test)]
mod tests {
    struct Memory {
        bytes: Vec<u8>,
    }
    impl BlockRead for Memory {}
    fn read() { let _ = std::fs::read("image"); }
}
fn after() { let _ = std::fs::read("config"); }
EOF
found="$(cd "$sample" && test_code tests/memory.rs src/lib.rs | memory_devices)"
if [ "$found" = "$(printf '%s\n' 'src/lib.rs:9' 'tests/memory.rs:2')" ]; then
    ok 'the guard detects an in-memory device in test code, and only there'
else
    fail "the guard detects an in-memory device in test code, and only there (found: $found)"
fi
if [ "$(cd "$sample" && test_code src/lib.rs | rg -c "$pattern")" = 1 ] &&
   [ "$(cd "$sample" && test_code tests/memory.rs src/lib.rs | rg -c "$whole_image_pattern")" = 1 ]; then
    ok 'the guard reads src/ test code and not the code around it'
else
    fail 'the guard reads src/ test code and not the code around it'
fi

cd "$REPO" || exit 1
code="$(test_code $(sources))"
hits="$(printf '%s\n' "$code" | rg "$pattern" | rg -v '^tests/support/src/oracle\.rs:' || true)"
if [ -z "$hits" ]; then
    ok 'tests use bounded image reads and size-capped small-file reads'
else
    printf '%s\n' "$hits" >&2
    fail 'tests contain direct whole-file reads'
fi

# Reviewed exceptions, each with the change that removes it. A new one
# needs its purpose reviewed here.
allowed_memory=(
    # The salvage conformance set takes whole images until rust-fs-core
    # 0.5.2's SourceDriver lets it read them from the image file.
    tests/layers_salvage_conformance.rs
)
allowed() {
    local entry
    for entry in "${allowed_memory[@]}"; do
        case "$1" in "$entry":*) return 0 ;; esac
    done
    return 1
}

devices="$(printf '%s\n' "$code" | memory_devices | while read -r at; do
    allowed "$at" || echo "$at"
done)"
if [ -z "$devices" ]; then
    ok 'test volumes are image files on disk, not devices in memory'
else
    printf '%s\n' "$devices" >&2
    fail 'tests hold a device in memory; use scratch_image and a FileDevice'
fi

# The support crate defines read_bounded_file, and read_small_file calls it
# with its 1 MiB cap.
volumes="$(printf '%s\n' "$code" | rg "$whole_image_pattern" |
    rg -v '^tests/support/src/lib\.rs:' | while IFS= read -r at; do
    allowed "$at" || echo "$at"
done)"
if [ -z "$volumes" ]; then
    ok 'no test holds a whole image as a Vec'
else
    printf '%s\n' "$volumes" >&2
    fail 'tests hold a whole image as a Vec; read it in regions from the image file'
fi

# Explicit small-read allow-list. Each call goes through read_small_file's
# 1 MiB hard cap; a new call or a moved call needs its purpose reviewed here.
while IFS=: read -r source count; do
    source="${source#"$REPO/"}"
    case "$source" in
        tests/cli_dispatch.rs) expected=2 ;;          # literal sentinel file
        tests/cli_export_kernel.rs) expected=1 ;;     # literal destination sentinel
        tests/cli_export_tree.rs) expected=3 ;;       # tiny exported text payloads
        tests/cli_export_tree_kernel.rs) expected=3 ;; # tiny exported text/sentinel files
        tests/cli_output_source.rs) expected=3 ;;      # a literal staging sentinel and two outputs of at most 5 bytes
        tests/cli_xattr.rs) expected=1 ;;              # literal xattr destination sentinel
        tests/fuzz_decoders.rs) expected=1 ;;          # size-capped corpus seeds
        tests/oracle_streams.rs) expected=1 ;;         # missing stream's OS error
        tests/send_stream_kernel.rs) expected=3 ;;     # size-capped kernel send streams
        tests/super_write_oracle.rs) expected=1 ;;     # captured 4 KiB superblock
        tests/support/src/lib.rs) expected=2 ;;       # helper and cap regression test
        *) expected=0 ;;
    esac
    if [ "$count" -eq "$expected" ]; then
        ok "$source has $count reviewed small read(s)"
    else
        fail "$source has $count small read(s); allow-list expects $expected"
    fi
done < <(rg -c 'read_small_file\(' "$REPO/tests" --glob '*.rs' || true)
if [ "$(rg -c "$pattern" "$REPO/tests/support/src/oracle.rs" || true)" = 1 ] &&
   [ "$(rg -c 'std::fs::read\(path\)' "$REPO/tests/support/src/oracle.rs" || true)" = 1 ]; then
    ok 'oracle text has one reviewed unbounded read'
else
    fail 'oracle text read allow-list changed'
fi
[ "$fails" -eq 0 ] || exit 1
