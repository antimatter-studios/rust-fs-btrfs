//! `btrfs check --readonly` (btrfs-progs, in the harness VM) grades every
//! state a cut `write --atomic` can leave (#899): the image after each
//! commit point of the sweep in `tests/common/atomic_cuts.rs`, which this
//! library's own reader already found to hold the old file or the new one.
//! The oracle tier runs it; it needs the VM and fails without it.

use crate::atomic_cuts::{pattern, sweep, Old};
use fs_btrfs_test_support::{assert_btrfs_check_clean, copy_sparse, unique_temp_path};

#[test]
fn every_commit_point_of_an_atomic_write_is_clean_to_btrfs_check() {
    let swept = sweep(
        "atomic-check",
        Old::Reflinked,
        &pattern(300_000, 21),
        &pattern(200_000, 22),
    );
    let dir = unique_temp_path("atomic-check-cuts");
    std::fs::create_dir_all(&dir).unwrap();
    for keep in std::iter::once(0).chain(swept.commits.iter().copied()) {
        let cut = dir.join(format!("cut-{keep}.img"));
        copy_sparse(swept.image.path(), &cut).unwrap();
        for (at, bytes) in &swept.writes[..keep] {
            fs_btrfs_test_support::write_image_region(&cut, *at, bytes).unwrap();
        }
        assert_btrfs_check_clean(&cut, &format!("write --atomic cut after {keep} writes"));
    }
}
