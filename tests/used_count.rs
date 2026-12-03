//! The superblock's count of used bytes stays the sum of the block groups' when
//! one change gives an extent up through more than one of the file's items.
//!
//! No fixture, no VM: volumes this crate formats, and its own check.

// The read-only openers deprecated in 0.12.0 stay in use here for their
// deprecation release (`layers::BtrfsVolume` replaces them).
#![allow(deprecated)]

use fs_btrfs::{check, mkfs, Filesystem};
use fs_btrfs_test_support::{scratch_image, ScratchImage};
use fs_core::FileDevice;
use std::sync::Arc;

const SECTOR: u64 = 4096;

struct Volume(ScratchImage, Filesystem, u64);

impl Volume {
    /// A volume with one empty file.
    fn new(tag: &str, nodesize: u32) -> Volume {
        let image = scratch_image(tag, 256 << 20).expect("image");
        let options = mkfs::Options {
            nodesize,
            ..Default::default()
        };
        mkfs::format(&FileDevice::open_rw(image.path()).unwrap(), &options).expect("format");
        let device = FileDevice::open_rw(image.path()).unwrap();
        let mut fs = Filesystem::mount_rw(Arc::new(device)).expect("mount");
        let ino = fs.create(256, b"f", 0o644, 0, 0).expect("create");
        Volume(image, fs, ino)
    }

    /// The live mount and a fresh one of what is on the disk both check clean.
    fn check(&self, what: &str) {
        let again = Filesystem::mount(Arc::new(FileDevice::open(self.0.path()).unwrap())).unwrap();
        for (which, fs) in [("live", &self.1), ("on disk", &again)] {
            let found = check::check(fs).findings;
            assert!(found.is_empty(), "{what}, {which}: {found:?}");
        }
    }
}

/// A preallocated extent written in part has two items or three, and a punch over
/// all of them gives the extent up once.
#[test]
fn a_punch_over_a_partly_written_reservation_counts_it_once() {
    for nodesize in [4096, 16384] {
        for (at, len) in [(0, 1), (3, 1), (1, 2)] {
            let mut v = Volume::new("used-punch", nodesize);
            v.1.fallocate(v.2, 0, 4 * SECTOR, true).expect("reserve");
            v.1.write(v.2, at * SECTOR, &vec![7; (len * SECTOR) as usize])
                .expect("write");
            v.check("written");
            v.1.punch_hole(v.2, 0, 8 * SECTOR).expect("punch");
            v.check(&format!("nodesize {nodesize}, {len} from {at}"));
        }
    }
}

/// An extent a write split, given up whole by each other change there is.
#[test]
fn an_extent_with_two_items_is_counted_once_however_it_is_given_up() {
    type Change = fn(&mut Filesystem, u64);
    let changes: [(&str, Change); 4] = [
        ("punch", |fs, f| {
            fs.punch_hole(f, 0, 8 * SECTOR).expect("punch")
        }),
        ("truncate", |fs, f| fs.truncate(f, 0).expect("truncate")),
        ("unlink", |fs, _| fs.unlink(256, b"f").expect("unlink")),
        ("defragment", |fs, f| {
            fs.defragment(f).expect("defragment");
        }),
    ];
    for nodesize in [4096, 16384] {
        for (what, change) in changes {
            let mut v = Volume::new("used-split", nodesize);
            v.1.write(v.2, 0, &vec![1; 8 * SECTOR as usize])
                .expect("write");
            v.1.write(v.2, 3 * SECTOR, &vec![2; SECTOR as usize])
                .expect("over");
            v.check("written");
            change(&mut v.1, v.2);
            v.check(&format!("{what}, nodesize {nodesize}"));
        }
    }
}
