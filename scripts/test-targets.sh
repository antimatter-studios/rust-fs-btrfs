#!/usr/bin/env bash
#
# test-targets.sh unit|images|oracle|kernel|kernel-new — print the
# Cargo target arguments followed by libtest filters for one tier.
#
#   unit    the library and every tests/*.rs that reaches neither a
#           fixture nor the VM: no tool, no kernel, no harness
#   images  the tests that read a fixture but need no VM — everything a
#           host without KVM (GitHub's arm64 runners) can still run
#   oracle  every tests/*.rs that runs a btrfs-progs tool (in the VM)
#   kernel  every tests/*.rs that mounts one of our images with the real
#           kernel (in the VM)
#   kernel-new  every tests/kernel_new/*.rs, with the `kernel-new-tests`
#           feature that builds them: the suites that need the Debian 13
#           guest's kernel 6.12, run by `chore test:kernel-new` and by no
#           other tier, since every other tier boots Debian 12. Cargo
#           does not discover them; each has a [[test]] in Cargo.toml.
#
# DERIVED FROM THE TESTS THEMSELVES, not from a list someone has to
# keep. That is not a preference here, it is the defect this replaces:
# the old workflow named every suite by hand in `cargo test --test
# <name>` steps, and `read_path_cost` and `dup_mirror_fallback` both
# arrived after the list and were never added to it, so they ran only in
# the job with no fixtures and never executed an assertion on a pull
# request (#70).
#
# A test names a fixture through fs_btrfs_test_support::fixture /
# fixtures_matching / fixture_dir, reaches a tool only through `oracle`
# / `assert_btrfs_check_clean` / `dump_super` / `dump_tree`, and the
# kernel only through `guest_kernel_*` — the helpers that fail, never
# skip, when the VM or the tool is missing. tests/test_contract.rs fails
# if a test reaches either any other way, so the classification cannot
# drift.
#
# A file that does both is a KERNEL test: the tiers are disjoint so that
# `chore test:oracle` and `chore test:kernel` together run each file
# once.
#
# The top-level files in tests/main.rs run as suite::<file>::<test>.
# Exclude modules outside the requested tier so unit can select --lib
# and the integration binary in the same Cargo invocation.
# Library tests that need a fixture or VM live in needs_host modules.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
HOST='test-disks|fixture\(|fixtures_matching\(|fixture_dir\(|oracle\(|assert_btrfs_check_clean\(|dump_super\(|dump_tree\(|guest_kernel_'
VM='oracle\(|assert_btrfs_check_clean\(|dump_super\(|dump_tree\(|guest_kernel_'
TOOL='oracle\(|assert_btrfs_check_clean\(|dump_super\(|dump_tree\('
KERNEL='guest_kernel_'

tier="${1:-}"
args=()
if [ "$tier" = kernel-new ]; then
    args=(--features kernel-new-tests)
    for f in "$REPO"/tests/kernel_new/*.rs; do
        [ -f "$f" ] || continue
        args+=(--test "$(basename "$f" .rs)")
    done
    [ "${#args[@]}" -gt 2 ] || {
        echo "test-targets.sh: no suite in tests/kernel_new/" >&2
        exit 1
    }
    printf '%s\n' "${args[@]}"
    exit 0
fi

case "$tier" in
    unit) args=(--lib --test fuzz_decoders --test main) ;;
    images|oracle|kernel) args=(--test main) ;;
    *) echo "usage: test-targets.sh unit|images|oracle|kernel|kernel-new" >&2; exit 2 ;;
esac
filters=()
[ "$tier" != unit ] || filters+=(--skip needs_host::)
selected=0
for f in "$REPO"/tests/*.rs; do
    name="$(basename "$f" .rs)"
    case "$name" in main|fuzz_decoders) continue ;; esac

    case "$tier" in
        unit)   if ! grep -qE "$HOST" "$f"; then selected=1; continue; fi ;;
        images) if grep -qE "$HOST" "$f" && ! grep -qE "$VM" "$f"; then selected=1; continue; fi ;;
        oracle) if grep -qE "$TOOL" "$f" && ! grep -qE "$KERNEL" "$f"; then selected=1; continue; fi ;;
        kernel) if grep -qE "$KERNEL" "$f"; then selected=1; continue; fi ;;
    esac
    filters+=(--skip "suite::$name::")
done
[ "$selected" = 1 ] || { echo "test-targets.sh: no modules in tier $tier" >&2; exit 1; }
printf '%s\n' "${args[@]}" -- "${filters[@]}"
