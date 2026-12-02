//! A change made through a subvolume's handle is made in that subvolume, all of
//! it: the top level, which has a file of the same inode number, stays as it was.
//!
//! No fixture, no VM: volumes this crate formats, and its own check.

// The read-only openers deprecated in 0.12.0 stay in use here for their
// deprecation release (`layers::BtrfsVolume` replaces them).
#![allow(deprecated)]

use fs_btrfs::{check, mkfs, Filesystem};
use fs_btrfs_test_support::{scratch_image, ScratchImage};
use fs_core::{BlockDevice, BlockRead, FileDevice};
use std::sync::Arc;

const SECTOR: u64 = 4096;

/// A file that is not flushed to the disk at each commit: these tests are about
/// what is written, not when it is safe.
struct Unsynced(FileDevice);

impl BlockRead for Unsynced {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
        self.0.read_at(offset, buf)
    }
    fn size_bytes(&self) -> u64 {
        self.0.size_bytes()
    }
}

impl BlockDevice for Unsynced {
    fn write_at(&self, offset: u64, buf: &[u8]) -> fs_core::Result<()> {
        self.0.write_at(offset, buf)
    }
    fn is_writable(&self) -> bool {
        true
    }
}

fn bytes(of: u8, sectors: u64) -> Vec<u8> {
    vec![of; (sectors * SECTOR) as usize]
}

/// A volume whose file `f` is ten written sectors and ten reserved ones.
fn volume(tag: &str, nodesize: u32) -> (ScratchImage, Filesystem, u64) {
    let image = scratch_image(tag, 256 << 20).expect("image");
    let options = mkfs::Options {
        nodesize,
        ..Default::default()
    };
    mkfs::format(&FileDevice::open_rw(image.path()).unwrap(), &options).expect("format");
    let device = Unsynced(FileDevice::open_rw(image.path()).unwrap());
    let mut fs = Filesystem::mount_rw(Arc::new(device)).expect("mount");
    let f = fs.create(256, b"f", 0o644, 0, 0).expect("create");
    fs.write(f, 0, &bytes(1, 10)).expect("write");
    fs.fallocate(f, 10 * SECTOR, 10 * SECTOR, false)
        .expect("reserve");
    (image, fs, f)
}

fn clean(image: &ScratchImage, what: &str) {
    let device = FileDevice::open(image.path()).unwrap();
    let fs = Filesystem::mount(Arc::new(device)).unwrap();
    let found = check::check(&fs).findings;
    assert!(found.is_empty(), "{what}: {found:?}");
}

/// What every file of the top level holds.
fn top_level(image: &ScratchImage) -> Vec<(u64, Vec<u8>)> {
    let device = FileDevice::open(image.path()).unwrap();
    let fs = Filesystem::mount(Arc::new(device)).unwrap();
    let mut out = Vec::new();
    for entry in fs.read_dir(256).expect("list") {
        let inode = fs.read_inode(entry.ino);
        if inode.is_ok_and(|i| i.is_regular_file()) && entry.is_inode() {
            out.push((entry.ino, fs.read_file(entry.ino).expect("read")));
        }
    }
    out.sort();
    assert!(!out.is_empty());
    out
}

/// Every call that writes through a subvolume's handle, over a file whose space
/// is its own in both trees.
#[test]
fn every_change_through_a_subvolume_stays_in_it() {
    type Change = fn(&mut Filesystem, u64) -> fs_btrfs::Result<()>;
    let changes: [(&str, Change); 29] = [
        ("write at the edge", |s, f| {
            s.write(f, 9 * SECTOR, &bytes(9, 2)).map(drop)
        }),
        ("write over the edge", |s, f| {
            s.write(f, 0, &bytes(9, 12)).map(drop)
        }),
        ("write past the end", |s, f| {
            s.write(f, 15 * SECTOR, &bytes(9, 8)).map(drop)
        }),
        ("write all and past", |s, f| {
            s.write(f, 0, &bytes(9, 24)).map(drop)
        }),
        ("write far past", |s, f| {
            s.write(f, 40 * SECTOR + 7, &bytes(9, 1)).map(drop)
        }),
        ("write in part of a sector", |s, f| {
            s.write(f, 10 * SECTOR - 9, &[9; 20]).map(drop)
        }),
        ("truncate to nothing", |s, f| s.truncate(f, 0)),
        ("truncate in a sector", |s, f| s.truncate(f, 5 * SECTOR + 7)),
        ("truncate in reserved space", |s, f| {
            s.truncate(f, 12 * SECTOR + 7)
        }),
        ("truncate up", |s, f| s.truncate(f, 30 * SECTOR + 7)),
        ("truncate down and up", |s, f| {
            s.truncate(f, 3 * SECTOR + 7)?;
            s.truncate(f, 25 * SECTOR)
        }),
        ("punch the edge", |s, f| {
            s.punch_hole(f, 9 * SECTOR, 2 * SECTOR)
        }),
        ("punch parts of sectors", |s, f| {
            s.punch_hole(f, 100, 11 * SECTOR)
        }),
        ("punch all", |s, f| s.punch_hole(f, 0, 40 * SECTOR)),
        ("reserve over", |s, f| {
            s.fallocate(f, 5 * SECTOR, 30 * SECTOR, false)
        }),
        ("reserve past", |s, f| {
            s.fallocate(f, 25 * SECTOR, 5 * SECTOR, true)
        }),
        ("clone", |s, f| {
            let to = s.create(256, b"c", 0o644, 0, 0)?;
            s.clone_range(f, 0, to, 0, 20 * SECTOR)
        }),
        ("create and write", |s, _| {
            let f = s.create(256, b"n", 0o644, 0, 0)?;
            s.write(f, 0, &bytes(9, 3)).map(drop)
        }),
        ("small, then outgrown", |s, _| {
            let f = s.create(256, b"n", 0o644, 0, 0)?;
            s.write(f, 0, b"small")?;
            s.write(f, 9000, &bytes(9, 2)).map(drop)
        }),
        ("small, then truncated up", |s, _| {
            let f = s.create(256, b"n", 0o644, 0, 0)?;
            s.write(f, 0, b"small")?;
            s.truncate(f, 9 * SECTOR + 1)
        }),
        ("mkdir and rmdir", |s, _| {
            s.mkdir(256, b"d", 0o755, 0, 0)?;
            s.rmdir(256, b"d")
        }),
        ("symlink and link", |s, f| {
            s.symlink(256, b"l", b"f", 0, 0)?;
            s.link(f, 256, b"f2")
        }),
        ("rename over", |s, _| {
            s.create(256, b"n", 0o644, 0, 0)?;
            s.rename(256, b"n", 256, b"f")
        }),
        ("unlink", |s, _| s.unlink(256, b"f")),
        ("attributes", |s, f| {
            s.set_xattr(f, b"user.a", b"b")?;
            s.remove_xattr(f, b"user.a")
        }),
        ("mode, owner, defragment", |s, f| {
            s.set_mode(f, 0o600)?;
            s.set_owner(f, Some(1), None)?;
            s.defragment(f).map(drop)
        }),
        ("deduplicate", |s, f| {
            let to = s.create(256, b"c", 0o644, 0, 0)?;
            s.write(to, 0, &bytes(1, 10))?;
            s.dedupe_range(f, 0, to, 0, 10 * SECTOR).map(drop)
        }),
        ("snapshot", |s, _| {
            s.create_snapshot(5, 256, b"again", false).map(drop)
        }),
        ("delete a subvolume", |s, _| {
            s.delete_subvolume(256, b"snap")
        }),
    ];
    let mut wrong = Vec::new();
    for (what, change) in changes {
        let (image, mut fs, f) = volume("subvolume-tree", 16384);
        let id = fs
            .create_snapshot(5, 256, b"snap", false)
            .expect("snapshot");
        // Both trees have space of their own for `f`.
        fs.punch_hole(f, 0, 20 * SECTOR).expect("punch");
        fs.write(f, 0, &bytes(2, 10)).expect("write");
        fs.fallocate(f, 10 * SECTOR, 10 * SECTOR, false)
            .expect("reserve");
        // A second file, of a number the subvolume may hand out next.
        let g = fs.create(256, b"g", 0o644, 0, 0).expect("create");
        fs.write(g, 0, &bytes(3, 12)).expect("write");
        fs.fallocate(g, 12 * SECTOR, 4 * SECTOR, false)
            .expect("reserve");
        let before = top_level(&image);
        let mut snap = fs.open_subvolume(id).expect("open");
        let made = change(&mut snap, f);
        eprintln!("{what}: {made:?}");
        drop(snap);
        drop(fs);
        if top_level(&image) != before {
            wrong.push(format!("{what}: the top level changed ({made:?})"));
        }
        clean(&image, what);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Through a subvolume's handle, both parts go to the subvolume's file. The top
/// level has a file of the same number, whose reserved space is its own.
#[test]
fn both_parts_of_a_write_through_a_subvolume_go_to_its_file() {
    let nodesize = 16384;
    let (image, mut fs, f) = volume("subvolume-both", nodesize);
    let id = fs
        .create_snapshot(5, 256, b"snap", false)
        .expect("snapshot");
    // The top level's file gets space of its own, and the snapshot is then
    // the only one to have the first.
    fs.punch_hole(f, 0, 20 * SECTOR).expect("punch");
    fs.write(f, 0, &bytes(2, 10)).expect("write");
    fs.fallocate(f, 10 * SECTOR, 10 * SECTOR, false)
        .expect("reserve");
    let top = fs.read_file(f).expect("read");
    let mut snap = fs.open_subvolume(id).expect("open");
    let wrote = snap.write(f, 9 * SECTOR, &bytes(9, 2));
    let reread = {
        let device = FileDevice::open(image.path()).unwrap();
        Filesystem::mount(Arc::new(device)).unwrap()
    };
    assert!(
        reread.read_file(f).expect("read") == top,
        "nodesize {nodesize}: the top level's file was written ({wrote:?})"
    );
    if wrote.is_ok() {
        let mut want = bytes(1, 10);
        want.extend(bytes(0, 10));
        want[(9 * SECTOR) as usize..(11 * SECTOR) as usize].fill(9);
        assert!(snap.read_file(f).expect("read") == want);
    }
    drop(snap);
    drop(fs);
    clean(&image, "subvolume");
}
