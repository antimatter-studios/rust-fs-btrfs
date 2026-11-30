//! A change that fills a leaf splits it, rather than refusing the whole
//! transaction (#342). An insert into a full leaf was refused by name,
//! whichever tree the leaf was in: the extent-tree leaf a new block's
//! record lands in, or a directory's leaf in the fs tree. Which leaf is
//! full depends on how the volume happens to be packed, not on what the
//! change asked for, so a write failed or not by luck.
//!
//! The volume here is this crate's own format in a sparse scratch image
//! on disk, with 4 KiB nodes, so a directory fills its fs tree's one leaf after a
//! dozen names. Two hundred names then need that root leaf split, the
//! tree grown to a node over two leaves, and more splits under the node;
//! every name must then read back, before and after a fresh mount. What
//! `btrfs check` and the kernel make of the result is
//! `tests/leaf_split_oracle.rs`.

// The read-only openers deprecated in 0.12.0 stay in use here for their
// deprecation release (`layers::BtrfsVolume` replaces them).
#![allow(deprecated)]

use fs_btrfs::fs::Filesystem;
use fs_btrfs::inode::FIRST_FREE_OBJECTID;
use fs_btrfs_test_support::scratch_image;
use fs_core::{BlockDevice, BlockRead, FileDevice};
use std::sync::Arc;

const BYTES: u64 = 256 << 20;
const FILES: usize = 200;

fn name(i: usize) -> Vec<u8> {
    format!("a-file-with-a-longish-name-{i:04}").into_bytes()
}

/// Every name the directory lists, sorted.
fn listed(fs: &Filesystem) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = fs
        .read_dir(FIRST_FREE_OBJECTID)
        .expect("list the root directory")
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

#[test]
fn a_directory_that_fills_its_leaf_goes_on_taking_names() {
    let image = scratch_image("leaf-split", BYTES).expect("a scratch image");
    let dev = Arc::new(FileDevice::open_rw(image.path()).expect("open the scratch image"));
    let opts = fs_btrfs::mkfs::Options {
        nodesize: 4096,
        ..fs_btrfs::mkfs::Options::default()
    };
    fs_btrfs::mkfs::format(dev.as_ref(), &opts).expect("mkfs");

    let mut fs = Filesystem::mount_rw(dev.clone() as Arc<dyn BlockDevice>).expect("mount_rw");
    for i in 0..FILES {
        fs.create(FIRST_FREE_OBJECTID, &name(i), 0o644, 0, 0)
            .unwrap_or_else(|e| panic!("create {} of {FILES}: {e}", i + 1));
    }
    let mut want: Vec<Vec<u8>> = (0..FILES).map(name).collect();
    want.sort();
    assert_eq!(listed(&fs), want, "the names read back in the same mount");
    drop(fs);

    let fs = Filesystem::mount(dev.clone() as Arc<dyn BlockRead>).expect("mount again");
    assert_eq!(listed(&fs), want, "the names read back after a fresh mount");
    for i in 0..FILES {
        fs.lookup(FIRST_FREE_OBJECTID, &name(i))
            .unwrap_or_else(|e| panic!("look up {}: {e}", String::from_utf8_lossy(&name(i))));
    }
}
