//! `mkdir --parents` that cannot make every directory makes none, and leaves
//! the image byte for byte as it was.
//!
//! No fixture, no VM: the unit tier.

// The read-only openers deprecated in 0.12.0 stay in use here for their
// deprecation release (`layers::BtrfsVolume` replaces them).
#![allow(deprecated)]

use crate::cli_support::*;
use fs_btrfs::btree::{header_offsets, HEADER_SIZE, ITEM_SIZE};
use fs_btrfs::chunk::objectid;
use fs_btrfs::fs::{root_item, ROOT_ITEM_KEY};
use fs_btrfs::tree_write::stamp_checksum;
use fs_btrfs_test_support::{assert_image_unchanged, le32, le64, snapshot_image};
use fs_core::{BlockDevice, BlockRead, FileDevice};
use std::sync::Arc;

/// The highest inode number a file may have: `BTRFS_LAST_FREE_OBJECTID`.
const LAST: u64 = u64::MAX - 256;

#[test]
fn a_chain_that_runs_out_of_inode_numbers_leaves_every_byte() {
    let dir = scratch_dir("mkdir-parents-refused");
    let image = dir.join("v.img");
    copy_empty_128_mib_volume(&image);
    ok(tool("fs.btrfs").arg(&image).args(["create", "/f"]));

    // The file's items under the last number but one, so that one more
    // directory can be made and a second cannot.
    let dev = Arc::new(FileDevice::open_rw(image.to_str().unwrap()).unwrap());
    let volume = fs_btrfs::Filesystem::mount(Arc::clone(&dev) as Arc<dyn BlockRead>).unwrap();
    let ino = volume.resolve_path_bytes(b"/f").unwrap().inode.ino;
    let leaf = volume
        .root_tree_items()
        .unwrap()
        .into_iter()
        .find(|(id, kind, _, _)| *id == objectid::FS_TREE && *kind == ROOT_ITEM_KEY)
        .map(|(_, _, _, item)| le64(&item, root_item::BYTENR))
        .unwrap();
    let mut block = volume.read_tree_block(leaf).unwrap().bytes().to_vec();
    let items = le32(&block, header_offsets::NRITEMS) as usize;
    for at in (0..items).map(|i| HEADER_SIZE + i * ITEM_SIZE) {
        if block[at..at + 8] == ino.to_le_bytes() {
            block[at..at + 8].copy_from_slice(&(LAST - 1).to_le_bytes());
        }
    }
    let sb = volume.superblock();
    stamp_checksum(&mut block, sb);
    for mirror in 0..volume.chunk_map().mirrors_at(leaf).unwrap() {
        let at = volume
            .chunk_map()
            .map_mirror(leaf, mirror)
            .unwrap()
            .physical;
        dev.write_at(at, &block).unwrap();
    }
    dev.flush().unwrap();
    drop(volume);
    drop(dev);

    let before = snapshot_image(&image).unwrap();
    let out = tool("fs.btrfs")
        .arg(&image)
        .args(["mkdir", "--parents", "/a/b/c"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("no inode numbers left"),
        "{}",
        stderr(&out)
    );
    assert_image_unchanged(&image, &before, "mkdir --parents");

    // What fits is still made.
    ok(tool("fs.btrfs")
        .arg(&image)
        .args(["mkdir", "--parents", "/one"]));
    ok(tool("fs.btrfs").arg(&image).args(["stat", "/one"]));
}
