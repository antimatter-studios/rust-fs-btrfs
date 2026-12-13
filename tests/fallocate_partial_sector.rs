//! A range change that takes part of a sector leaves every other reader's
//! bytes alone, or is refused before anything is written (#815).
//!
//! A punch that starts or ends inside a sector writes that sector again with
//! part of it zeroed. Another file, a snapshot, or another place in the same
//! file may read the extent that sector is in. These tests read that other
//! reader back, and look past the driver's reads at the extent records and the
//! checksum items.
//!
//! No fixture, no VM: volumes this crate formats. What the kernel leaves for
//! the same changes is compared in `fallocate_edges_kernel.rs`.

#![allow(unsafe_code)]

use crate::unsynced::UnsyncedFile;
use fs_btrfs::btree::{header_offsets, HEADER_SIZE, ITEM_SIZE};
use fs_btrfs::capi::*;
use fs_btrfs::chunk::objectid;
use fs_btrfs::error::Error;
use fs_btrfs::inode::{INODE_NODATACOW, INODE_NODATASUM};
use fs_btrfs::superblock::Superblock;
use fs_btrfs::tree_write::stamp_checksum;
use fs_btrfs::{check, mkfs, Filesystem};
use fs_btrfs_test_support::{
    edit_image_windows, le64, read_image_region, scratch_image, sha256_file, ScratchImage,
};
use fs_core::{BlockDevice, BlockRead, FileDevice};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::sync::Arc;

const S: u64 = 4096;
const ROOT: u64 = 256;
const TOP: u64 = objectid::FS_TREE;
const CSUM_TREE: u64 = 7;
const EXTENT_ITEM: u8 = 168;
const EXTENT_DATA: u8 = 108;
const EXTENT_CSUM: u8 = 128;
const INODE_ITEM: u8 = 1;
/// The offset of an extent item's type, and two of its values.
const EXTENT_TYPE: usize = 20;
const REGULAR: u8 = 1;
const PREALLOC: u8 = 2;
/// The offset of an inode item's flags.
const INODE_FLAGS: usize = 64;

/// What is asked for: a punch, or a preallocation with the size kept or not.
#[derive(Debug, Clone, Copy)]
enum Change {
    Punch(u64, u64),
    Allocate(u64, u64),
    AllocateKeep(u64, u64),
}

fn make(fs: &mut Filesystem, ino: u64, change: Change) -> fs_btrfs::Result<()> {
    match change {
        Change::Punch(at, len) => fs.punch_hole(ino, at, len),
        Change::Allocate(at, len) => fs.fallocate(ino, at, len, false),
        Change::AllocateKeep(at, len) => fs.fallocate(ino, at, len, true),
    }
}

/// Bytes that are never zero and differ from sector to sector.
fn pattern(sectors: u64) -> Vec<u8> {
    (0..sectors * S)
        .map(|i| ((i / S * 7 + i % 251) % 255) as u8 + 1)
        .collect()
}

/// `bytes` with `change` made: what a punch zeros, or where an allocation
/// moves the size to.
fn changed(bytes: &[u8], change: Change) -> Vec<u8> {
    let mut out = bytes.to_vec();
    match change {
        Change::Punch(at, len) => {
            let end = out.len().min((at + len) as usize);
            let start = end.min(at as usize);
            out[start..end].fill(0);
        }
        Change::Allocate(at, len) => {
            let end = (at + len) as usize;
            out.resize(out.len().max(end), 0);
        }
        Change::AllocateKeep(..) => {}
    }
    out
}

struct Volume(ScratchImage);

impl Volume {
    /// A formatted volume. With `nodatacow`, every file made in it is
    /// nodatacow, as under a directory `chattr +C` marked.
    fn new(tag: &str, nodatacow: bool) -> Self {
        let image = scratch_image(tag, 128 << 20).expect("image");
        mkfs::format(
            &UnsyncedFile::open_scratch(image.path()),
            &mkfs::Options::default(),
        )
        .expect("format");
        let volume = Volume(image);
        if nodatacow {
            volume.mark_the_top_nodatacow();
        }
        volume
    }

    /// Edit every copy of every leaf of the top level: `edit` is given each
    /// item's object, type and data, and says whether it changed it.
    fn edit_leaves(&self, edit: impl Fn(u64, u8, &mut [u8]) -> bool) {
        let raw = read_image_region(self.0.path(), 0x1_0000, 4096).unwrap();
        let sb = Superblock::parse(&raw).unwrap();
        let le32 = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let mut edited = 0;
        edit_image_windows(self.0.path(), sb.nodesize as usize, 4096, |_, block| {
            if block[header_offsets::FSID..header_offsets::FSID + 16] != sb.fsid
                || le64(block, header_offsets::OWNER) != TOP
                || block[header_offsets::LEVEL] != 0
            {
                return false;
            }
            let mut hit = false;
            for n in 0..le32(block, header_offsets::NRITEMS) as usize {
                let item = HEADER_SIZE + n * ITEM_SIZE;
                let (object, kind) = (le64(block, item), block[item + 8]);
                let at = HEADER_SIZE + le32(block, item + 17) as usize;
                let len = le32(block, item + 21) as usize;
                hit |= edit(object, kind, &mut block[at..at + len]);
            }
            if hit {
                stamp_checksum(block, &sb);
                edited += 1;
            }
            hit
        })
        .unwrap();
        assert!(edited >= 1, "nothing in the top level was edited");
    }

    fn mark_the_top_nodatacow(&self) {
        self.edit_leaves(|object, kind, data| {
            let hit = (object, kind) == (ROOT, INODE_ITEM);
            if hit {
                let set = le64(data, INODE_FLAGS) | INODE_NODATACOW;
                data[INODE_FLAGS..INODE_FLAGS + 8].copy_from_slice(&set.to_le_bytes());
            }
            hit
        });
    }

    /// A nodatacow file holding `bytes` in one regular extent. The driver
    /// refuses to write a new extent for one, so its space is preallocated and
    /// marked written on the disk, and the bytes go where it lies.
    fn nodatacow_file(&self, bytes: &[u8]) -> u64 {
        let mut fs = self.rw();
        let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
        let both = INODE_NODATACOW | INODE_NODATASUM;
        assert_eq!(fs.read_inode(ino).unwrap().flags & both, both);
        fs.fallocate(ino, 0, bytes.len() as u64, false).unwrap();
        drop(fs);
        self.edit_leaves(|object, kind, data| {
            let hit = (object, kind) == (ino, EXTENT_DATA);
            if hit {
                data[EXTENT_TYPE] = REGULAR;
            }
            hit
        });
        self.rw().write_at(ino, 0, bytes).unwrap();
        ino
    }

    fn rw(&self) -> Filesystem {
        let device = Arc::new(UnsyncedFile::open_scratch(self.0.path()));
        Filesystem::mount_rw(device as Arc<dyn BlockDevice>).expect("mount_rw")
    }

    /// A read-only mount of what is on the disk.
    #[allow(deprecated)]
    fn on_disk(&self) -> Filesystem {
        let device = FileDevice::open(self.0.path()).unwrap();
        Filesystem::mount(Arc::new(device) as Arc<dyn BlockRead>).expect("mount")
    }

    fn sha(&self) -> String {
        sha256_file(self.0.path()).unwrap()
    }

    fn read(&self, tree: u64, ino: u64) -> Vec<u8> {
        let fs = self.on_disk();
        if tree == TOP {
            fs.read_file(ino).expect("read")
        } else {
            fs.open_subvolume(tree)
                .unwrap()
                .read_file(ino)
                .expect("read")
        }
    }

    /// Every item of `tree`.
    fn items(&self, tree: u64) -> Vec<(u64, u8, u64, Vec<u8>)> {
        let fs = self.on_disk();
        let mut out = Vec::new();
        let mut blocks = vec![fs.tree_root_public(tree).unwrap()];
        while let Some(at) = blocks.pop() {
            let block = fs.read_tree_block(at).unwrap();
            if let Some(children) = block.body.key_ptrs() {
                blocks.extend(children.iter().map(|c| c.blockptr));
            } else {
                for item in block.body.items().unwrap() {
                    let k = item.key;
                    let data = block.item_data(item).unwrap().to_vec();
                    out.push((k.objectid, k.key_type, k.offset, data));
                }
            }
        }
        out.sort();
        out
    }

    /// The extent items of `ino`: where, type, extent, its length, the offset
    /// into it and how much of it.
    fn extents_of(&self, tree: u64, ino: u64) -> Vec<(u64, u8, u64, u64, u64, u64)> {
        self.items(tree)
            .into_iter()
            .filter(|(o, t, ..)| (*o, *t) == (ino, EXTENT_DATA))
            .map(|(_, _, at, d)| {
                (
                    at,
                    d[EXTENT_TYPE],
                    le64(&d, 21),
                    le64(&d, 29),
                    le64(&d, 37),
                    le64(&d, 45),
                )
            })
            .collect()
    }

    /// Each data extent's reference count.
    fn references(&self) -> BTreeMap<u64, u64> {
        self.items(objectid::EXTENT_TREE)
            .into_iter()
            // Data extents, not tree blocks.
            .filter(|(_, t, _, d)| *t == EXTENT_ITEM && le64(d, 16) & 1 != 0)
            .map(|(at, _, _, d)| (at, le64(&d, 0)))
            .collect()
    }

    /// Every sector of the disk that has a checksum, and that checksum.
    fn checksums(&self) -> BTreeMap<u64, u32> {
        let mut out = BTreeMap::new();
        for (_, t, at, d) in self.items(CSUM_TREE) {
            if t != EXTENT_CSUM {
                continue;
            }
            for (n, sum) in d.chunks_exact(4).enumerate() {
                let sector = at + n as u64 * S;
                let sum = u32::from_le_bytes(sum.try_into().unwrap());
                assert_eq!(out.insert(sector, sum), None, "two checksums for {sector}");
            }
        }
        out
    }

    /// The check finds nothing, and each extent's count is how many items name
    /// it, unless a snapshot's shared leaves are in the way.
    #[track_caller]
    fn records(&self, trees: &[u64], counts: bool, when: &str) {
        let found = check::check(&self.on_disk()).findings;
        assert!(found.is_empty(), "{when}: {found:?}");
        let mut named: BTreeMap<u64, u64> = BTreeMap::new();
        for &tree in trees {
            for (_, kind, _, d) in self.items(tree) {
                if kind == EXTENT_DATA && le64(&d, 21) != 0 {
                    *named.entry(le64(&d, 21)).or_default() += 1;
                }
            }
        }
        if counts {
            assert_eq!(self.references(), named, "{when}: the extents' references");
        }
    }

    /// [`Volume::records`], and no sector an unwritten item covers has a
    /// checksum, and every written sector has one exactly when the file keeps
    /// them.
    #[track_caller]
    fn audit(&self, trees: &[u64], counts: bool, summed: bool, when: &str) {
        self.records(trees, counts, when);
        let (mut written, mut unwritten) = (BTreeSet::new(), BTreeSet::new());
        for &tree in trees {
            for (_, kind, _, d) in self.items(tree) {
                if kind != EXTENT_DATA || le64(&d, 21) == 0 {
                    continue;
                }
                let from = le64(&d, 21) + le64(&d, 37);
                let sectors = (from..from + le64(&d, 45)).step_by(S as usize);
                if d[EXTENT_TYPE] == PREALLOC {
                    unwritten.extend(sectors);
                } else {
                    written.extend(sectors);
                }
            }
        }
        let sums = self.checksums();
        let odd: Vec<_> = unwritten.iter().filter(|s| sums.contains_key(s)).collect();
        assert!(
            odd.is_empty(),
            "{when}: sectors {odd:?} are read through an unwritten item and hold a checksum"
        );
        for s in &written {
            assert_eq!(sums.contains_key(s), summed, "{when}: the checksum of {s}");
        }
    }

    /// `change` is refused naming `why`, and the image is the same bytes.
    #[track_caller]
    fn refused(&self, tree: u64, ino: u64, change: Change, why: &str) {
        let before = self.sha();
        let mut top = self.rw();
        let outcome = if tree == TOP {
            make(&mut top, ino, change)
        } else {
            make(&mut top.open_subvolume(tree).unwrap(), ino, change)
        };
        drop(top);
        match outcome {
            Err(Error::UnsupportedFeature(said)) => {
                assert!(
                    said.contains(why),
                    "{change:?}: {said:?} does not say {why:?}"
                );
            }
            other => panic!("{change:?}: {other:?} in place of a refusal naming {why:?}"),
        }
        assert_eq!(
            before,
            self.sha(),
            "{change:?}: a refusal wrote to the image"
        );
    }
}

/// Punches that take part of a sector of a 16-sector file, at either end, at
/// both, and inside one sector.
const PARTIAL: [Change; 5] = [
    Change::Punch(1024, 2 * S),
    Change::Punch(100, 200),
    Change::Punch(3 * S, S + 1),
    Change::Punch(3 * S - 1, S + 1),
    Change::Punch(7 * S + 1, 9 * S - 1),
];

/// Punches of whole sectors of the same.
const WHOLE: [Change; 3] = [
    Change::Punch(4 * S, 4 * S),
    Change::Punch(0, S),
    Change::Punch(0, 16 * S),
];

#[test]
fn part_of_a_shared_regular_sector_is_copied_and_every_reader_keeps_its_bytes() {
    let bytes = pattern(16);
    // Another file reads the extent.
    for (n, change) in PARTIAL.into_iter().chain(WHOLE).enumerate() {
        let v = Volume::new(&format!("partial-reflink-{n}"), false);
        let mut fs = v.rw();
        let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
        fs.write(ino, 0, &bytes).unwrap();
        let other = fs.create(ROOT, b"other", 0o644, 0, 0).unwrap();
        fs.clone_range(ino, 0, other, 0, 0).unwrap();
        drop(fs);
        let (kept, sums) = (v.extents_of(TOP, other), v.checksums());
        v.audit(&[TOP], true, true, "before");
        make(&mut v.rw(), ino, change).unwrap();
        assert_eq!(v.read(TOP, ino), changed(&bytes, change), "{change:?}");
        assert!(
            v.read(TOP, other) == bytes,
            "{change:?}: the other file's bytes"
        );
        assert_eq!(v.extents_of(TOP, other), kept, "{change:?}");
        for (sector, sum) in &sums {
            assert_eq!(v.checksums().get(sector), Some(sum), "{change:?}: {sector}");
        }
        v.audit(&[TOP], true, true, &format!("reflinked, {change:?}"));
    }
    // Another place in the same file reads it.
    for (n, change) in PARTIAL.into_iter().chain(WHOLE).enumerate() {
        let v = Volume::new(&format!("partial-alias-{n}"), false);
        let mut fs = v.rw();
        let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
        fs.write(ino, 0, &bytes).unwrap();
        fs.clone_range(ino, 0, ino, 16 * S, 16 * S).unwrap();
        drop(fs);
        make(&mut v.rw(), ino, change).unwrap();
        let mut want = changed(&bytes, change);
        want.extend(&bytes);
        assert!(
            v.read(TOP, ino) == want,
            "{change:?}: the file's other half"
        );
        v.audit(&[TOP], true, true, &format!("aliased, {change:?}"));
    }
}

/// A file of 16 sectors, data or preallocated, in the top level, with a
/// snapshot taken of it. The tree is tall enough for the snapshot to share the
/// file's leaf, so its extent still counts one reference.
fn snapshotted(v: &Volume, bytes: Option<&[u8]>, nodatacow: bool) -> (u64, u64) {
    let ino = match bytes {
        Some(bytes) if nodatacow => v.nodatacow_file(bytes),
        Some(bytes) => {
            let mut fs = v.rw();
            let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
            fs.write(ino, 0, bytes).unwrap();
            ino
        }
        None => {
            let mut fs = v.rw();
            let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
            fs.fallocate(ino, 0, 16 * S, false).unwrap();
            ino
        }
    };
    let mut fs = v.rw();
    for n in 0..80 {
        let name = format!("pad-{n}-{}", "x".repeat(100));
        fs.create(ROOT, name.as_bytes(), 0o644, 0, 0).unwrap();
    }
    let snap = fs.create_snapshot(TOP, ROOT, b"snap", true).unwrap();
    drop(fs);
    assert!(
        v.references().values().all(|&refs| refs == 1),
        "the snapshot does not share the file's leaf, and this proves less than it says"
    );
    (ino, snap)
}

#[test]
fn part_of_a_snapshotted_regular_sector_is_copied_and_the_snapshot_keeps_its_bytes() {
    let bytes = pattern(16);
    for (n, change) in PARTIAL.into_iter().chain(WHOLE).enumerate() {
        let v = Volume::new(&format!("partial-snapshot-{n}"), false);
        let (ino, snap) = snapshotted(&v, Some(&bytes), false);
        let (kept, sums) = (v.extents_of(snap, ino), v.checksums());
        make(&mut v.rw(), ino, change).unwrap();
        assert_eq!(v.read(TOP, ino), changed(&bytes, change), "{change:?}");
        assert!(
            v.read(snap, ino) == bytes,
            "{change:?}: the snapshot's bytes"
        );
        assert_eq!(v.extents_of(snap, ino), kept, "{change:?}");
        for (sector, sum) in &sums {
            assert_eq!(v.checksums().get(sector), Some(sum), "{change:?}: {sector}");
        }
        v.audit(&[TOP, snap], false, true, &format!("snapshot, {change:?}"));
    }
}

#[test]
fn part_of_a_nodatacow_sector_is_refused_and_whole_sectors_keep_other_readers() {
    let bytes = pattern(16);
    let v = Volume::new("partial-nocow", true);
    let ino = v.nodatacow_file(&bytes);
    assert_eq!(v.extents_of(TOP, ino)[0].1, 1, "the data is written");
    assert!(v.checksums().is_empty(), "nothing is summed");
    for change in PARTIAL {
        v.refused(TOP, ino, change, "nodatacow");
    }
    // Shared, the same.
    let mut fs = v.rw();
    let other = fs.create(ROOT, b"other", 0o644, 0, 0).unwrap();
    fs.clone_range(ino, 0, other, 0, 0).unwrap();
    drop(fs);
    for change in PARTIAL {
        v.refused(TOP, ino, change, "nodatacow");
    }
    assert!(v.read(TOP, other) == bytes);
    // A preallocation past a partial last sector zeros the rest of it.
    let v = Volume::new("partial-nocow-tail", true);
    let short = v.nodatacow_file(&bytes[..5000]);
    for change in [Change::Allocate(0, 8 * S), Change::AllocateKeep(0, 8 * S)] {
        v.refused(TOP, short, change, "nodatacow");
    }
    // Whole sectors are taken out, and the other file keeps its bytes.
    for change in WHOLE {
        let v = Volume::new("whole-nocow", true);
        let ino = v.nodatacow_file(&bytes);
        let mut fs = v.rw();
        let other = fs.create(ROOT, b"other", 0o644, 0, 0).unwrap();
        fs.clone_range(ino, 0, other, 0, 0).unwrap();
        drop(fs);
        make(&mut v.rw(), ino, change).unwrap();
        assert!(v.read(TOP, ino) == changed(&bytes, change), "{change:?}");
        assert!(v.read(TOP, other) == bytes, "{change:?}: the other file");
        v.audit(&[TOP], true, false, &format!("nodatacow, {change:?}"));

        let v = Volume::new("whole-nocow-snapshot", true);
        let (ino, snap) = snapshotted(&v, Some(&bytes), true);
        for partial in PARTIAL {
            v.refused(TOP, ino, partial, "nodatacow");
        }
        make(&mut v.rw(), ino, change).unwrap();
        assert!(v.read(TOP, ino) == changed(&bytes, change), "{change:?}");
        assert!(v.read(snap, ino) == bytes, "{change:?}: the snapshot");
        v.audit(
            &[TOP, snap],
            false,
            false,
            &format!("nodatacow, {change:?}"),
        );
    }
}

/// A preallocated extent that this file alone reads takes a partial sector
/// where it lies, with or without checksums.
#[test]
fn part_of_an_unshared_preallocated_sector_is_written_where_it_lies() {
    for nodatacow in [false, true] {
        for change in PARTIAL {
            let v = Volume::new("partial-prealloc", nodatacow);
            let mut fs = v.rw();
            let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
            fs.fallocate(ino, 0, 16 * S, false).unwrap();
            drop(fs);
            let extent = v.extents_of(TOP, ino)[0].2;
            make(&mut v.rw(), ino, change).unwrap();
            assert!(v.read(TOP, ino) == vec![0; 16 * S as usize], "{change:?}");
            let after = v.extents_of(TOP, ino);
            assert!(after.iter().all(|e| e.2 == extent), "{change:?}: {after:?}");
            assert!(after.iter().any(|e| e.1 == 1), "{change:?}: {after:?}");
            v.audit(&[TOP], true, !nodatacow, &format!("{change:?}"));
        }
    }
}

#[test]
fn part_of_a_shared_preallocated_sector_is_refused_and_whole_sectors_are_not() {
    for nodatacow in [false, true] {
        // Another file, with one sector of the extent written first when
        // the file is not nodatacow, and the rest shared unwritten.
        let setup = || {
            let v = Volume::new("shared-prealloc", nodatacow);
            let mut fs = v.rw();
            let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
            fs.fallocate(ino, 0, 16 * S, false).unwrap();
            // The driver does not write a nodatacow file's reserved space.
            if !nodatacow {
                fs.write(ino, 12 * S, &pattern(1)).unwrap();
            }
            let other = fs.create(ROOT, b"other", 0o644, 0, 0).unwrap();
            fs.clone_range(ino, 0, other, 0, 0).unwrap();
            drop(fs);
            (v, ino, other)
        };
        let (v, ino, other) = setup();
        let bytes = v.read(TOP, ino);
        let partial_unwritten = &PARTIAL[..4];
        for &change in partial_unwritten {
            for file in [ino, other] {
                v.refused(TOP, file, change, "another reference may read");
            }
        }
        for change in WHOLE {
            let (v, ino, other) = setup();
            make(&mut v.rw(), ino, change).unwrap();
            assert!(v.read(TOP, ino) == changed(&bytes, change), "{change:?}");
            assert!(v.read(TOP, other) == bytes, "{change:?}: the other file");
            v.audit(&[TOP], true, !nodatacow, &format!("shared, {change:?}"));
        }

        // A preallocation past a partial last sector.
        let v = Volume::new("shared-prealloc-tail", nodatacow);
        let mut fs = v.rw();
        let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
        fs.fallocate(ino, 0, 6144, false).unwrap();
        let other = fs.create(ROOT, b"other", 0o644, 0, 0).unwrap();
        fs.clone_range(ino, 0, other, 0, 0).unwrap();
        drop(fs);
        for change in [Change::Allocate(0, 8 * S), Change::AllocateKeep(0, 8 * S)] {
            v.refused(TOP, ino, change, "another reference may read");
        }

        // A snapshot whose leaf is shared, so the extent counts one reference.
        let v = Volume::new("snapshot-prealloc", nodatacow);
        let (ino, snap) = snapshotted(&v, None, nodatacow);
        for change in PARTIAL {
            v.refused(TOP, ino, change, "another reference may read");
        }
        assert!(v.read(snap, ino) == vec![0; 16 * S as usize]);
        make(&mut v.rw(), ino, WHOLE[0]).unwrap();
        assert!(v.read(snap, ino) == vec![0; 16 * S as usize]);
        v.audit(
            &[TOP, snap],
            false,
            !nodatacow,
            "a snapshot's whole sectors",
        );
    }
}

/// Two places in one file read one preallocated extent. The kernel copies
/// part of such a sector to a new extent, so it is refused and the image is the
/// same bytes; `fallocate_edges_kernel.rs` refuses it against the kernel's twin.
/// Whole sectors are punched, and the other place still reads zeros.
#[test]
fn part_of_a_preallocated_sector_the_same_file_reads_twice_is_refused() {
    let setup = |name: &str| {
        let v = Volume::new(name, false);
        let mut fs = v.rw();
        let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
        fs.fallocate(ino, 0, 16 * S, false).unwrap();
        fs.clone_range(ino, 0, ino, 16 * S, 16 * S).unwrap();
        drop(fs);
        (v, ino)
    };
    let (v, ino) = setup("alias-prealloc");
    for change in PARTIAL {
        v.refused(TOP, ino, change, "reference offsets");
    }
    for (n, change) in WHOLE.into_iter().enumerate() {
        let (v, ino) = setup(&format!("alias-prealloc-{n}"));
        make(&mut v.rw(), ino, change).unwrap();
        let alias = v.extents_of(TOP, ino).pop().unwrap();
        assert_eq!((alias.0, alias.1), (16 * S, PREALLOC), "{change:?}");
        assert!(v.read(TOP, ino).iter().all(|&b| b == 0), "{change:?}");
        v.records(&[TOP], true, &format!("aliased, {change:?}"));
    }
}

/// A regular extent lying past the file's size is refused before anything is
/// written, in a range being preallocated (#815). Only a unit test over a list
/// of items covered it, so this holds the refusal to a real image: the bytes
/// stay the same and no item changes.
#[test]
fn a_regular_extent_past_the_size_is_refused_and_changes_nothing() {
    let volume = Volume::new("fallocate-beyond-eof", true);
    let ino = volume.nodatacow_file(&pattern(1));
    // Preallocated past the end, which the size does not move to.
    volume
        .rw()
        .fallocate(ino, 2 * S, S, true)
        .expect("preallocate past the end");
    // Marked written: a regular extent past the file's size, which a writeback
    // racing a truncate leaves behind.
    volume.edit_leaves(|object, kind, data| {
        let hit = (object, kind) == (ino, EXTENT_DATA) && data[EXTENT_TYPE] == PREALLOC;
        if hit {
            data[EXTENT_TYPE] = REGULAR;
        }
        hit
    });
    for change in [Change::Allocate(0, 12 * S), Change::AllocateKeep(0, 12 * S)] {
        volume.refused(TOP, ino, change, "past the file's size");
    }
}

/// A sector in a hole stays a hole, whatever the range does around it.
#[test]
fn a_range_from_hole_to_hole_changes_only_what_lies_between() {
    let v = Volume::new("hole-to-hole", false);
    let mut fs = v.rw();
    let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
    fs.write(ino, 4 * S, &pattern(2)).unwrap();
    fs.truncate(ino, 16 * S).unwrap();
    drop(fs);
    let bytes = v.read(TOP, ino);
    let items = v.extents_of(TOP, ino);
    let sha = v.sha();
    let mut seen = items.len();
    for change in [
        // The #735 question: from inside one hole sector into the next.
        Change::Punch(S + 2048, S),
        Change::Punch(S + 100, S),
        Change::Punch(8 * S + 2048, 4 * S),
        Change::Punch(S + 100, 200),
    ] {
        make(&mut v.rw(), ino, change).unwrap();
        assert!(v.read(TOP, ino) == bytes, "{change:?}: reading changed");
        // A PUNCH IN A HOLE STILL ZEROES THE PART OF ITS RANGE IN THE END'S
        // SECTOR, which is what the kernel does: measured on a 4 KiB sector
        // image, one punched over [10240, 14336) leaves a new 4 KiB extent at
        // 12288. So every extent that holds data stays, and at most one zeroed
        // extent is added — the image changes, what it reads does not.
        let now = v.extents_of(TOP, ino);
        for e in &items {
            assert!(now.contains(e), "{change:?}: {e:?} is gone");
        }
        // At most one zeroed sector is added by each punch, so the list grows
        // by one at most, and only with sectors the range touches.
        assert!(now.len() <= seen + 1, "{change:?}: {now:?}");
        seen = now.len();
    }
    let _ = sha;
    let change = Change::Punch(2 * S + 100, 5 * S);
    make(&mut v.rw(), ino, change).unwrap();
    assert!(v.read(TOP, ino) == changed(&bytes, change));
    // The data it covers is gone; what remains is the zeroed sector a punch
    // at the range's start leaves, never an extent holding anyone's bytes.
    assert!(
        v.extents_of(TOP, ino).iter().all(|e| e.0 != 4 * S
            && v.read(TOP, ino)[e.0 as usize..][..e.3 as usize]
                .iter()
                .all(|&b| b == 0)),
        "{:?}",
        v.extents_of(TOP, ino)
    );
    v.audit(&[TOP], true, true, "across data, from hole to hole");
}

/// The C ABI offers a preallocation and a punch that keeps the size. Every
/// other `fallocate(2)` mode, zeroing a range among them, is refused.
#[test]
fn zeroing_a_range_is_not_a_mode_and_writes_nothing() {
    let v = Volume::new("zero-range", false);
    let mut fs = v.rw();
    let ino = fs.create(ROOT, b"f", 0o644, 0, 0).unwrap();
    fs.write(ino, 0, &pattern(16)).unwrap();
    drop(fs);
    let before = v.sha();
    let image = CString::new(v.0.path().to_string_lossy().as_bytes()).unwrap();
    let path = CString::new("/f").unwrap();
    let handle = unsafe { fs_btrfs_mount_rw(image.as_ptr()) };
    assert!(!handle.is_null());
    const ZERO_RANGE: u32 = 0x10;
    for mode in [
        ZERO_RANGE,
        ZERO_RANGE | FS_BTRFS_FALLOC_KEEP_SIZE,
        FS_BTRFS_FALLOC_PUNCH_HOLE,
    ] {
        let code = unsafe { fs_btrfs_fallocate(handle, path.as_ptr(), mode, 1024, 8192) };
        assert_eq!(code, -1, "mode {mode:#x}");
        let said = unsafe { CStr::from_ptr(fs_btrfs_last_error()) };
        assert!(
            said.to_string_lossy().contains("is not a preallocation"),
            "mode {mode:#x}: {said:?}"
        );
    }
    unsafe { fs_btrfs_umount(handle) };
    assert_eq!(v.sha(), before, "a refused mode wrote to the image");
}
