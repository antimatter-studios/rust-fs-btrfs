//! Host tests for moving data without checksums whose copies differ or
//! cannot be read (#894).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use fs_btrfs_test_support::{assert_image_unchanged, scratch_image, snapshot_image, ScratchImage};
use fs_core::{BlockDevice, BlockRead, FileDevice};

use super::{bg, objectid, profile_bits, Balance, BlockGroup, ChunkProfile, DataWrite, DiskKey};
use super::{Filesystem, ItemEdit, OwnedItem, INODE_ITEM_KEY, INODE_NODATASUM, MIB};
use crate::inode::offsets;
use crate::mkfs;
use crate::Error;

const TOP: u64 = 256;
const SECTOR: usize = 4096;
/// Each profile, how many copies it keeps, and over how many members its
/// group is made (DUP keeps both copies on its one member).
const PROFILES: [(ChunkProfile, usize, usize); 5] = [
    (ChunkProfile::Dup, 2, 1),
    (ChunkProfile::Raid1, 2, 2),
    (ChunkProfile::Raid1c3, 3, 3),
    (ChunkProfile::Raid1c4, 4, 4),
    (ChunkProfile::Raid10, 2, 4),
];

/// What a read of one sector on one member does, instead of reading it.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    /// Every read fails.
    Unreadable,
    /// The first `n` reads are good and every later one fails.
    UnreadableAfter(usize),
    /// The first `n` reads are good and every later one returns other bytes.
    StaleAfter(usize),
}

/// A member whose sector at `at` misbehaves, and which records the longest
/// read of it, and how much is read in pieces larger than a tree block. A
/// flush does nothing: no test here cuts the power.
struct Faulty {
    inner: FileDevice,
    at: Option<(u64, Fault)>,
    reads: AtomicUsize,
    longest: AtomicUsize,
    bulk: AtomicUsize,
    /// Reads that do not start and end at a sector.
    unaligned: AtomicUsize,
}

fn unreadable() -> fs_core::Error {
    std::io::Error::other("the sector cannot be read").into()
}

impl BlockRead for Faulty {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
        self.inner.read_at(offset, buf)?;
        self.longest.fetch_max(buf.len(), Ordering::Relaxed);
        if buf.len() > 64 * 1024 {
            self.bulk.fetch_add(buf.len(), Ordering::Relaxed);
        }
        if !offset.is_multiple_of(SECTOR as u64) || !buf.len().is_multiple_of(SECTOR) {
            self.unaligned.fetch_add(1, Ordering::Relaxed);
        }
        let Some((at, fault)) = self.at else {
            return Ok(());
        };
        if at < offset || at >= offset + buf.len() as u64 {
            return Ok(());
        }
        let before = self.reads.fetch_add(1, Ordering::Relaxed);
        match fault {
            Fault::Unreadable => Err(unreadable()),
            Fault::UnreadableAfter(n) if before >= n => Err(unreadable()),
            Fault::UnreadableAfter(_) => Ok(()),
            Fault::StaleAfter(n) if before >= n => {
                buf[(at - offset) as usize] ^= 0xff;
                Ok(())
            }
            Fault::StaleAfter(_) => Ok(()),
        }
    }

    fn size_bytes(&self) -> u64 {
        self.inner.size_bytes()
    }
}

impl BlockDevice for Faulty {
    fn write_at(&self, offset: u64, buf: &[u8]) -> fs_core::Result<()> {
        self.inner.write_at(offset, buf)
    }
    fn flush(&self) -> fs_core::Result<()> {
        Ok(())
    }
    fn is_writable(&self) -> bool {
        true
    }
}

fn open(image: &ScratchImage, at: Option<(u64, Fault)>) -> Arc<Faulty> {
    Arc::new(Faulty {
        inner: FileDevice::open_rw(image.path()).unwrap(),
        at,
        reads: AtomicUsize::new(0),
        longest: AtomicUsize::new(0),
        bulk: AtomicUsize::new(0),
        unaligned: AtomicUsize::new(0),
    })
}

fn content(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 13 + i / SECTOR * 77) as u8).collect()
}

/// A pool with one data group of a profile, and a spare member for the group
/// to move to.
struct Pool {
    profile: ChunkProfile,
    images: Vec<ScratchImage>,
    group: BlockGroup,
}

impl Pool {
    /// `members` is how many members the group spans; one more is added
    /// for it to move to, except for DUP, which moves within its one member.
    fn new(profile: ChunkProfile, members: usize) -> (Self, Filesystem) {
        let members = if profile == ChunkProfile::Dup {
            1
        } else {
            members + 1
        };
        let images: Vec<_> = (0..members)
            .map(|_| scratch_image("nodatasum-copies", 256 * MIB).unwrap())
            .collect();
        let first = open(&images[0], None);
        mkfs::format(first.as_ref(), &mkfs::Options::default()).unwrap();
        let mut fs = Filesystem::mount_rw(first).unwrap();
        for image in &images[1..] {
            fs.add_device(open(image, None)).unwrap();
        }
        for group in fs.block_groups().unwrap() {
            if group.flags & bg::DATA != 0 {
                fs.remove_block_group(group.start).unwrap();
            }
        }
        let start = new_data_group(&mut fs, profile);
        let group = fs.block_group_at(start).unwrap();
        let pool = Self {
            profile,
            images,
            group,
        };
        (pool, fs)
    }

    /// The last member, which the mirrored groups move off.
    fn leaving(&self) -> u64 {
        self.images.len() as u64
    }

    fn mount(&self) -> Filesystem {
        self.mount_faulty(None).0
    }

    fn mount_faulty(&self, fault: Option<(u64, u64, Fault)>) -> (Filesystem, Vec<Arc<Faulty>>) {
        let devices: Vec<_> = self
            .images
            .iter()
            .zip(1..)
            .map(|(image, devid)| {
                let at = fault.filter(|&(on, ..)| on == devid);
                open(image, at.map(|(_, at, fault)| (at, fault)))
            })
            .collect();
        let dyns: Vec<_> = devices
            .iter()
            .map(|d| Arc::clone(d) as Arc<dyn BlockDevice>)
            .collect();
        let fs = if let [only] = dyns.as_slice() {
            Filesystem::mount_rw(Arc::clone(only)).unwrap()
        } else {
            Filesystem::mount_pool_rw(dyns).unwrap()
        };
        (fs, devices)
    }

    /// Move the group the way its users do: a balance for DUP, and the
    /// removal of a member for the mirrored profiles.
    fn move_data(&self, fs: &mut Filesystem) -> crate::error::Result<()> {
        if self.profile == ChunkProfile::Dup {
            return fs
                .balance(&[Balance {
                    kinds: bg::DATA,
                    ..Default::default()
                }])
                .map(drop);
        }
        fs.evacuate_device(self.leaving())
    }

    /// Flip the byte at `logical` in copy `copy` on disk.
    fn flip(&self, fs: &Filesystem, logical: u64, copy: usize) {
        let m = fs.chunk_map().map_mirror(logical, copy).unwrap();
        let device = open(&self.images[m.devid as usize - 1], None);
        let mut byte = [0u8];
        device.read_at(m.physical, &mut byte).unwrap();
        device.write_at(m.physical, &[byte[0] ^ 0xff]).unwrap();
    }

    fn snapshots(&self) -> Vec<ScratchImage> {
        self.images
            .iter()
            .map(|image| snapshot_image(image.path()).unwrap())
            .collect()
    }

    fn assert_unchanged(&self, before: &[ScratchImage], context: &str) {
        for (image, was) in self.images.iter().zip(before) {
            assert_image_unchanged(image.path(), was, context);
        }
    }

    fn assert_moved(&self, fs: &Filesystem, context: &str) {
        assert!(
            matches!(fs.block_group_at(self.group.start), Err(Error::NotFound)),
            "{context}: the old group is still there"
        );
    }
}

fn new_data_group(fs: &mut Filesystem, profile: ChunkProfile) -> u64 {
    fs.allocate_chunk(bg::DATA | profile_bits(profile), 8 * MIB)
        .unwrap()
}

/// Give inode `ino` the flags `flags`.
fn set_flags(fs: &mut Filesystem, ino: u64, flags: u64) {
    let key = DiskKey {
        objectid: ino,
        key_type: INODE_ITEM_KEY,
        offset: 0,
    };
    let root = fs.tree_root(objectid::FS_TREE).unwrap();
    let mut data = fs
        .pool_reader()
        .tree()
        .search(root, &key)
        .unwrap()
        .unwrap()
        .data;
    data[offsets::FLAGS..offsets::FLAGS + 8].copy_from_slice(&flags.to_le_bytes());
    let generation = fs.superblock().generation + 1;
    let write = DataWrite {
        root: objectid::FS_TREE,
        tree_edits: vec![(objectid::FS_TREE, ItemEdit::Put(OwnedItem { key, data }))],
        ..Default::default()
    };
    fs.commit_write(write, generation).unwrap();
}

/// A file whose data has no checksums.
fn new_file(fs: &mut Filesystem, name: &str, data: &[u8]) -> u64 {
    let ino = fs.create(TOP, name.as_bytes(), 0o100644, 0, 0).unwrap();
    set_flags(fs, ino, INODE_NODATASUM);
    if !data.is_empty() {
        assert_eq!(fs.write(ino, 0, data).unwrap(), data.len());
    }
    ino
}

/// Where the extent naming `ino` first is.
fn extent_of(fs: &Filesystem, ino: u64) -> (u64, u64) {
    for group in fs.block_groups().unwrap() {
        if group.flags & bg::DATA == 0 {
            continue;
        }
        for e in fs.data_extents_in(&group).unwrap() {
            if e.items.iter().any(|(_, item)| item.key.objectid == ino) {
                return (e.at, e.len);
            }
        }
    }
    panic!("no extent of inode {ino}");
}

/// The move of `name` (inode `ino`) was refused at `at`, naming both; when
/// it was not, say how many of the new copies hold the good bytes.
#[track_caller]
fn assert_refused(
    result: crate::error::Result<()>,
    fs: &Filesystem,
    (name, ino, good): (&str, u64, &[u8]),
    at: u64,
    context: &str,
) {
    match result {
        Err(Error::UnsupportedFeature(why)) => {
            for part in [
                format!("\"{name}\""),
                format!("inode {ino} "),
                at.to_string(),
            ] {
                assert!(why.contains(&part), "{context}: {part} not in: {why}");
            }
        }
        Ok(()) => {
            let (new, _) = extent_of(fs, ino);
            let copies = fs.chunk_map().mirrors_at(new).unwrap();
            let holding = (0..copies)
                .filter(|&copy| {
                    let mut buf = vec![0u8; good.len()];
                    fs.read_mirror_unverified(new, copy, &mut buf).unwrap();
                    buf == good
                })
                .count();
            panic!("{context}: it moved, and {holding} of {copies} new copies hold the good bytes");
        }
        Err(other) => panic!("{context}: {other:?}"),
    }
}

#[test]
fn a_move_is_refused_when_copies_without_checksums_differ() {
    let data = content(3 * SECTOR);
    let mut failures = Vec::new();
    for (profile, copies, members) in PROFILES {
        for copy in 0..copies {
            let (pool, mut fs) = Pool::new(profile, members);
            let ino = new_file(&mut fs, "nodatasum", &data);
            let (at, _) = extent_of(&fs, ino);
            assert!(fs.data_digests(at, data.len() as u64).unwrap().is_empty());
            let sector = at + SECTOR as u64;
            pool.flip(&fs, sector + 100, copy);
            drop(fs);
            let before = pool.snapshots();
            let mut fs = pool.mount();
            let context = format!("{profile:?}, copy {copy} out of date");
            // Every case is run, so that a failure shows all of them.
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let result = pool.move_data(&mut fs);
                assert_refused(result, &fs, ("nodatasum", ino, &data), sector, &context);
                pool.assert_unchanged(&before, &context);
            }));
            failures.extend(checked.err().map(|_| context));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_move_is_refused_when_a_copy_without_checksums_cannot_be_read() {
    let data = content(3 * SECTOR);
    let mut failures = Vec::new();
    for (profile, copies, members) in PROFILES {
        for copy in 0..copies {
            let (pool, mut fs) = Pool::new(profile, members);
            let ino = new_file(&mut fs, "nodatasum", &data);
            let sector = extent_of(&fs, ino).0 + SECTOR as u64;
            let m = fs.chunk_map().map_mirror(sector, copy).unwrap();
            drop(fs);
            let before = pool.snapshots();
            let fault = (m.devid, m.physical, Fault::Unreadable);
            let (mut fs, _) = pool.mount_faulty(Some(fault));
            let context = format!("{profile:?}, copy {copy} unreadable");
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let result = pool.move_data(&mut fs);
                assert_refused(result, &fs, ("nodatasum", ino, &data), sector, &context);
                pool.assert_unchanged(&before, &context);
            }));
            failures.extend(checked.err().map(|_| context));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_bad_group_refuses_the_move_of_every_group_before_the_first_one_moves() {
    for (profile, _, members) in PROFILES {
        let (pool, mut fs) = Pool::new(profile, members);
        let data = content(3 * SECTOR);
        let first = new_file(&mut fs, "first", &content(8 * MIB as usize - SECTOR));
        new_data_group(&mut fs, profile);
        let second = new_file(&mut fs, "second", &data);
        let (first_at, _) = extent_of(&fs, first);
        let (at, _) = extent_of(&fs, second);
        assert!(first_at < pool.group.end() && at >= pool.group.end());
        pool.flip(&fs, at, 1);
        drop(fs);
        let before = pool.snapshots();
        let mut fs = pool.mount();
        let context = format!("{profile:?}");
        let result = pool.move_data(&mut fs);
        assert_refused(result, &fs, ("second", second, &data), at, &context);
        pool.assert_unchanged(&before, &context);
    }
}

#[test]
fn each_public_move_of_one_group_is_refused_when_copies_differ() {
    for (profile, _, members) in PROFILES {
        let (pool, mut fs) = Pool::new(profile, members);
        let data = content(SECTOR);
        let ino = new_file(&mut fs, "nodatasum", &data);
        let (at, _) = extent_of(&fs, ino);
        pool.flip(&fs, at, 0);
        drop(fs);
        let before = pool.snapshots();
        let mut fs = pool.mount();
        let start = pool.group.start;
        let single = (profile == ChunkProfile::Dup).then_some(ChunkProfile::Single);
        let result = fs.relocate_block_group(start, single).map(drop);
        assert_refused(result, &fs, ("nodatasum", ino, &data), at, "relocate");
        if profile != ChunkProfile::Dup {
            let result = fs.relocate_block_group_off(start, pool.leaving()).map(drop);
            assert_refused(result, &fs, ("nodatasum", ino, &data), at, "off");
        }
        pool.assert_unchanged(&before, "one group");
    }
}

#[test]
fn equal_copies_without_checksums_move() {
    for (profile, _, members) in PROFILES {
        let (pool, mut fs) = Pool::new(profile, members);
        let data = content(3 * SECTOR + 10);
        new_file(&mut fs, "nodatasum", &data);
        drop(fs);
        let mut fs = pool.mount();
        pool.move_data(&mut fs).unwrap();
        pool.assert_moved(&fs, "equal copies");
        assert_eq!(fs.read_path("/nodatasum").unwrap(), data);
    }
}

#[test]
fn a_bad_copy_of_checksummed_data_still_moves_from_the_good_one() {
    for (profile, copies, members) in PROFILES {
        for copy in 0..copies {
            let (pool, mut fs) = Pool::new(profile, members);
            let data = content(3 * SECTOR);
            let ino = new_file(&mut fs, "summed", b"");
            set_flags(&mut fs, ino, 0);
            fs.write(ino, 0, &data).unwrap();
            pool.flip(&fs, extent_of(&fs, ino).0, copy);
            drop(fs);
            let mut fs = pool.mount();
            pool.move_data(&mut fs).unwrap();
            pool.assert_moved(&fs, "checksummed");
            assert_eq!(fs.read_path("/summed").unwrap(), data);
        }
    }
}

#[test]
fn differing_bytes_no_file_uses_do_not_refuse_a_move() {
    for (profile, _, members) in PROFILES {
        let (pool, mut fs) = Pool::new(profile, members);
        let len = 8 * SECTOR as u64;
        // Space reserved and never written, and written in part.
        let reserved = new_file(&mut fs, "reserved", b"");
        fs.fallocate(reserved, 0, len, false).unwrap();
        let (reserved_at, _) = extent_of(&fs, reserved);
        let partly = new_file(&mut fs, "partly", b"");
        fs.fallocate(partly, 0, len, false).unwrap();
        fs.write(partly, 0, &content(SECTOR)).unwrap();
        let (partly_at, _) = extent_of(&fs, partly);
        // A hole in the middle of an extent the file still names both ends of.
        let punched = new_file(&mut fs, "punched", &content(len as usize));
        let (punched_at, _) = extent_of(&fs, punched);
        fs.punch_hole(punched, 2 * SECTOR as u64, SECTOR as u64)
            .unwrap();
        // The last sector, past the end of the file.
        let short = new_file(&mut fs, "short", &content(SECTOR + 10));
        let (short_at, _) = extent_of(&fs, short);
        let names = ["/reserved", "/partly", "/punched", "/short"];
        let want = names.map(|name| fs.read_path(name).unwrap());
        // Free space of the group.
        let mut free = [reserved_at, partly_at, punched_at]
            .into_iter()
            .max()
            .unwrap();
        free = free.max(short_at) + MIB;
        for at in [
            reserved_at,
            reserved_at + len - 1,
            partly_at + SECTOR as u64,
            punched_at + 2 * SECTOR as u64,
            short_at + SECTOR as u64 + 10,
            free,
        ] {
            pool.flip(&fs, at, 1);
        }
        drop(fs);
        let mut fs = pool.mount();
        pool.move_data(&mut fs)
            .unwrap_or_else(|e| panic!("{profile:?}: {e}"));
        pool.assert_moved(&fs, "unused bytes");
        assert_eq!(names.map(|name| fs.read_path(name).unwrap()), want);
    }
}

#[test]
fn the_written_part_of_a_reservation_is_compared() {
    let (pool, mut fs) = Pool::new(ChunkProfile::Raid1, 2);
    let data = content(SECTOR);
    let partly = new_file(&mut fs, "partly", b"");
    fs.fallocate(partly, 0, 8 * SECTOR as u64, false).unwrap();
    fs.write(partly, 2 * SECTOR as u64, &data).unwrap();
    let at = extent_of(&fs, partly).0 + 2 * SECTOR as u64;
    pool.flip(&fs, at, 1);
    drop(fs);
    let before = pool.snapshots();
    let mut fs = pool.mount();
    let result = pool.move_data(&mut fs);
    assert_refused(result, &fs, ("partly", partly, &data), at, "reservation");
    pool.assert_unchanged(&before, "reservation");
}

#[test]
fn a_copy_that_changes_during_the_move_stops_it_and_keeps_the_old_group() {
    for (profile, copies, members) in PROFILES {
        for copy in 0..copies {
            let (pool, mut fs) = Pool::new(profile, members);
            let data = content(3 * SECTOR);
            let ino = new_file(&mut fs, "nodatasum", &data);
            let sector = extent_of(&fs, ino).0 + SECTOR as u64;
            let m = fs.chunk_map().map_mirror(sector, copy).unwrap();
            drop(fs);
            // The check before the move reads the sector once.
            let fault = (m.devid, m.physical, Fault::StaleAfter(1));
            let (mut fs, _) = pool.mount_faulty(Some(fault));
            let context = format!("{profile:?}, copy {copy} changing");
            let result = pool.move_data(&mut fs);
            assert_refused(result, &fs, ("nodatasum", ino, &data), sector, &context);
            drop(fs);
            let fs = pool.mount();
            let groups: Vec<_> = fs
                .block_groups()
                .unwrap()
                .into_iter()
                .filter(|g| g.flags & bg::DATA != 0)
                .map(|g| (g.start, g.used))
                .collect();
            assert_eq!(groups, [(pool.group.start, data.len() as u64)], "{context}");
            assert_eq!(fs.read_path("/nodatasum").unwrap(), data, "{context}");
        }
    }
}

#[test]
fn a_copy_that_changes_after_a_batch_moved_keeps_the_rest_in_the_old_group() {
    let (pool, mut fs) = Pool::new(ChunkProfile::Raid1, 2);
    let count = super::EXTENTS_PER_TRANSACTION + 3;
    let data = content(SECTOR);
    let inodes: Vec<_> = (0..count)
        .map(|i| new_file(&mut fs, &format!("f{i:03}"), &data))
        .collect();
    let extents = fs.block_group_extents(pool.group.start).unwrap();
    let (at, ino) = (extents[count - 1].start, extents[count - 1].items[0].inode);
    let name = format!("f{:03}", inodes.iter().position(|&i| i == ino).unwrap());
    let m = fs.chunk_map().map_mirror(at, 1).unwrap();
    drop(fs);
    let (mut fs, _) = pool.mount_faulty(Some((m.devid, m.physical, Fault::StaleAfter(1))));
    let result = pool.move_data(&mut fs);
    assert_refused(result, &fs, (&name, ino, &data), at, "second batch");
    drop(fs);
    let fs = pool.mount();
    assert_eq!(
        fs.block_group_extents(pool.group.start).unwrap().len(),
        3,
        "the second batch stays"
    );
    for i in 0..count {
        assert_eq!(fs.read_path(&format!("/f{i:03}")).unwrap(), data);
    }
    drop(fs);
    // The copy is good again, and the move is tried again.
    let mut fs = pool.mount();
    pool.move_data(&mut fs).unwrap();
    pool.assert_moved(&fs, "retry");
    drop(fs);
    let fs = pool.mount();
    for i in 0..count {
        assert_eq!(fs.read_path(&format!("/f{i:03}")).unwrap(), data);
    }
}

#[test]
fn a_large_extent_is_compared_in_pieces_once_before_the_move() {
    let (pool, mut fs) = Pool::new(ChunkProfile::Raid1, 2);
    let len = 4 * MIB;
    new_file(&mut fs, "large", &content(len as usize));
    drop(fs);
    let (mut fs, devices) = pool.mount_faulty(None);
    pool.move_data(&mut fs).unwrap();
    let bulk: usize = devices.iter().map(|d| d.bulk.load(Ordering::Relaxed)).sum();
    let longest = devices
        .iter()
        .map(|d| d.longest.load(Ordering::Relaxed))
        .max();
    assert!(longest <= Some(MIB as usize), "{longest:?}");
    // Each copy is read once before the move and once during it.
    assert_eq!(bulk as u64, 4 * len);
}

/// Two files naming one extent: "a", cut to `size`, and "b", all of it.
fn cloned(fs: &mut Filesystem, len: usize, size: u64) -> (u64, u64) {
    let a = new_file(fs, "a", &content(len));
    let b = new_file(fs, "b", b"");
    fs.clone_range(a, 0, b, 0, len as u64).unwrap();
    fs.truncate(a, size).unwrap();
    assert_eq!(extent_of(fs, a), extent_of(fs, b));
    (a, b)
}

#[test]
fn files_sharing_an_extent_that_fills_its_group_and_ending_apart_move() {
    for (profile, _, members) in PROFILES {
        let (pool, mut fs) = Pool::new(profile, members);
        let len = 8 * MIB as usize;
        cloned(&mut fs, len, SECTOR as u64 + 100);
        drop(fs);
        let (mut fs, devices) = pool.mount_faulty(None);
        for device in &devices {
            device.unaligned.store(0, Ordering::Relaxed);
            device.longest.store(0, Ordering::Relaxed);
        }
        pool.move_data(&mut fs)
            .unwrap_or_else(|e| panic!("{profile:?}: {e:?}"));
        pool.assert_moved(&fs, "shared extent");
        for device in &devices {
            assert_eq!(device.unaligned.load(Ordering::Relaxed), 0, "{profile:?}");
            assert!(device.longest.load(Ordering::Relaxed) <= MIB as usize);
        }
        drop(fs);
        let fs = pool.mount();
        assert!(fs.read_path("/a").unwrap() == content(len)[..SECTOR + 100]);
        assert!(fs.read_path("/b").unwrap() == content(len));
    }
}

#[test]
fn a_bad_sector_after_an_extent_shared_by_files_ending_apart_does_not_refuse() {
    for (profile, copies, members) in PROFILES {
        for copy in 0..copies {
            let (pool, mut fs) = Pool::new(profile, members);
            let len = 4 * SECTOR;
            let (a, _) = cloned(&mut fs, len, SECTOR as u64 + 100);
            let (at, extent_len) = extent_of(&fs, a);
            let m = fs.chunk_map().map_mirror(at + extent_len, copy).unwrap();
            drop(fs);
            let fault = (m.devid, m.physical, Fault::Unreadable);
            let (mut fs, _) = pool.mount_faulty(Some(fault));
            pool.move_data(&mut fs)
                .unwrap_or_else(|e| panic!("{profile:?}, copy {copy}: {e}"));
            pool.assert_moved(&fs, "bad sector after");
            assert_eq!(fs.read_path("/b").unwrap(), content(len));
        }
    }
}

#[test]
fn bytes_of_a_shared_extent_are_compared_up_to_the_longest_owner() {
    let size = SECTOR + 100;
    let long = 3 * SECTOR + 50;
    // The byte that differs, and the file it is refused for.
    for (byte, owner) in [
        (SECTOR + 99, Some("a")),
        (size, Some("b")),
        (2 * SECTOR - 1, Some("b")),
        (2 * SECTOR, Some("b")),
        (long - 1, Some("b")),
        (long, None),
    ] {
        for copy in 0..2 {
            let (pool, mut fs) = Pool::new(ChunkProfile::Raid1, 2);
            let (a, b) = cloned(&mut fs, 4 * SECTOR, size as u64);
            fs.truncate(b, long as u64).unwrap();
            let at = extent_of(&fs, a).0 + byte as u64;
            let sector = at / SECTOR as u64 * SECTOR as u64;
            pool.flip(&fs, at, copy);
            drop(fs);
            let before = pool.snapshots();
            let mut fs = pool.mount();
            let context = format!("byte {byte}, copy {copy}");
            let result = pool.move_data(&mut fs);
            let Some(owner) = owner else {
                result.unwrap_or_else(|e| panic!("{context}: {e}"));
                assert_eq!(fs.read_path("/a").unwrap(), content(size));
                assert_eq!(fs.read_path("/b").unwrap(), content(long));
                continue;
            };
            let ino = if owner == "a" { a } else { b };
            assert_refused(result, &fs, (owner, ino, b""), sector, &context);
            pool.assert_unchanged(&before, &context);
        }
    }
}

#[test]
fn bytes_only_a_snapshot_reads_are_compared() {
    let data = content(4 * SECTOR);
    for bad in [None, Some(2 * SECTOR as u64 - 1), Some(3 * SECTOR as u64)] {
        let (pool, mut fs) = Pool::new(ChunkProfile::Raid1, 2);
        let ino = new_file(&mut fs, "shared", &data);
        let top = fs.read_inode(TOP).unwrap().ino;
        let tree = fs
            .create_snapshot(objectid::FS_TREE, top, b"snap", false)
            .unwrap();
        fs.truncate(ino, SECTOR as u64 + 100).unwrap();
        let at = extent_of(&fs, ino).0;
        if let Some(byte) = bad {
            pool.flip(&fs, at + byte, 1);
        }
        drop(fs);
        let before = pool.snapshots();
        let mut fs = pool.mount();
        let result = pool.move_data(&mut fs);
        let Some(byte) = bad else {
            result.unwrap();
            pool.assert_moved(&fs, "snapshot");
            assert_eq!(fs.read_path("/shared").unwrap(), data[..SECTOR + 100]);
            assert_eq!(fs.read_path("/snap/shared").unwrap(), data);
            continue;
        };
        let why = format!("{result:?}");
        assert!(
            why.contains(&format!("inode {ino} of tree {tree}")),
            "{why}"
        );
        let sector = at + byte / SECTOR as u64 * SECTOR as u64;
        assert_refused(result, &fs, ("shared", ino, &data), sector, "snapshot");
        pool.assert_unchanged(&before, "snapshot");
    }
}

#[test]
fn only_the_sectors_without_checksums_are_compared() {
    let data = content(4 * SECTOR);
    let (with, without) = data.split_at(2 * SECTOR);
    for copy in 0..2 {
        for (byte, refused) in [(0, false), (2 * SECTOR - 1, false), (2 * SECTOR, true)] {
            let (pool, mut fs) = Pool::new(ChunkProfile::Raid1, 2);
            let ino = new_file(&mut fs, "mixed", b"");
            fs.fallocate(ino, 0, data.len() as u64, false).unwrap();
            let flags = fs.read_inode(ino).unwrap().flags;
            fs.write(ino, with.len() as u64, without).unwrap();
            set_flags(&mut fs, ino, flags & !INODE_NODATASUM);
            fs.write(ino, 0, with).unwrap();
            set_flags(&mut fs, ino, flags);
            let (at, len) = extent_of(&fs, ino);
            assert_eq!(len, data.len() as u64);
            assert_eq!(fs.data_digests(at, len).unwrap().len(), 2);
            pool.flip(&fs, at + byte as u64, copy);
            drop(fs);
            let before = pool.snapshots();
            let mut fs = pool.mount();
            let context = format!("byte {byte}, copy {copy}");
            let result = pool.move_data(&mut fs);
            if refused {
                let at = at + byte as u64;
                assert_refused(result, &fs, ("mixed", ino, &data), at, &context);
                pool.assert_unchanged(&before, &context);
            } else {
                result.unwrap_or_else(|e| panic!("{context}: {e}"));
                pool.assert_moved(&fs, &context);
                assert_eq!(fs.read_path("/mixed").unwrap(), data, "{context}");
                let new = extent_of(&fs, ino).0;
                for copy in 0..2 {
                    let mut held = vec![0u8; data.len()];
                    fs.read_mirror_unverified(new, copy, &mut held).unwrap();
                    assert_eq!(held, data, "{context}, new copy {copy}");
                }
            }
        }
    }
}

#[test]
fn an_unreadable_sector_with_one_copy_refuses_the_move() {
    let (pool, mut fs) = Pool::new(ChunkProfile::Single, 1);
    let data = content(3 * SECTOR);
    let ino = new_file(&mut fs, "nodatasum", &data);
    let sector = extent_of(&fs, ino).0 + SECTOR as u64;
    let m = fs.chunk_map().map_mirror(sector, 0).unwrap();
    drop(fs);
    let before = pool.snapshots();
    let (mut fs, _) = pool.mount_faulty(Some((m.devid, m.physical, Fault::Unreadable)));
    let result = fs.relocate_block_group(pool.group.start, None).map(drop);
    assert_refused(result, &fs, ("nodatasum", ino, &data), sector, "one copy");
    pool.assert_unchanged(&before, "one copy");
    drop(fs);
    let mut fs = pool.mount();
    fs.relocate_block_group(pool.group.start, None).unwrap();
    pool.assert_moved(&fs, "one good copy");
    assert_eq!(fs.read_path("/nodatasum").unwrap(), data);
}

#[test]
fn a_copy_that_becomes_unreadable_during_the_move_is_named() {
    for (profile, copies, members) in PROFILES {
        for copy in 0..copies {
            let (pool, mut fs) = Pool::new(profile, members);
            let data = content(3 * SECTOR);
            let ino = new_file(&mut fs, "nodatasum", &data);
            let sector = extent_of(&fs, ino).0 + SECTOR as u64;
            let m = fs.chunk_map().map_mirror(sector, copy).unwrap();
            drop(fs);
            // The check before the move reads the sector once.
            let fault = (m.devid, m.physical, Fault::UnreadableAfter(1));
            let (mut fs, _) = pool.mount_faulty(Some(fault));
            let context = format!("{profile:?}, copy {copy} becoming unreadable");
            let result = pool.move_data(&mut fs);
            assert_refused(result, &fs, ("nodatasum", ino, &data), sector, &context);
            drop(fs);
            let mut fs = pool.mount();
            assert_eq!(extent_of(&fs, ino).0, sector - SECTOR as u64, "{context}");
            pool.move_data(&mut fs).unwrap();
            pool.assert_moved(&fs, &context);
            assert_eq!(fs.read_path("/nodatasum").unwrap(), data, "{context}");
        }
    }
}

/// A member of a RAID10, RAID5 or RAID6 pool is removed: its data group
/// moves into a new one of the same profile over the members left, whose
/// files read back the same once those members are mounted alone (#816).
#[test]
fn removing_a_member_of_a_striped_or_parity_pool_moves_its_group() {
    for (profile, members_left) in [
        (ChunkProfile::Raid10, 4),
        (ChunkProfile::Raid5, 2),
        (ChunkProfile::Raid5, 3),
        (ChunkProfile::Raid6, 3),
    ] {
        let context = format!("{} over {members_left} members", profile.name());
        let (pool, mut fs) = Pool::new(profile, members_left);
        let data = content(5 * 64 * 1024 + 3 * SECTOR);
        let ino = fs.create(TOP, b"striped", 0o100644, 0, 0).unwrap();
        assert_eq!(fs.write(ino, 0, &data).unwrap(), data.len());
        let (was, _) = extent_of(&fs, ino);
        let leaving = pool.leaving();
        let old = fs.chunk_map().chunk_for(was).unwrap().clone();
        assert!(
            old.stripes.iter().any(|s| s.devid == leaving),
            "{context}: the group has no stripe on the member leaving"
        );
        fs.remove_device(leaving)
            .unwrap_or_else(|e| panic!("{context}: {e}"));
        drop(fs);

        let left: Vec<Arc<dyn BlockDevice>> = pool.images[..members_left]
            .iter()
            .map(|image| open(image, None) as Arc<dyn BlockDevice>)
            .collect();
        let fs = Filesystem::mount_pool_rw(left).unwrap_or_else(|e| panic!("{context}: {e}"));
        assert_eq!(
            fs.superblock().num_devices,
            members_left as u64,
            "{context}"
        );
        let (now, _) = extent_of(&fs, ino);
        let chunk = fs.chunk_map().chunk_for(now).unwrap();
        assert_eq!(chunk.profile().unwrap(), profile, "{context}");
        assert!(
            chunk.length >= old.length,
            "{context}: the new group is smaller"
        );
        let devices: std::collections::BTreeSet<u64> =
            chunk.stripes.iter().map(|s| s.devid).collect();
        assert!(
            !devices.contains(&leaving),
            "{context}: a stripe is on the removed member"
        );
        let mut read = vec![0u8; data.len()];
        fs.read_data_verified(now, &mut read, true)
            .unwrap_or_else(|e| panic!("{context}: {e}"));
        assert!(read == data, "{context}: the file reads back differently");
        for mirror in 0..chunk.num_mirrors() {
            let mut copy = vec![0u8; data.len()];
            fs.read_mirror_unverified(now, mirror, &mut copy).unwrap();
            assert!(copy == data, "{context}: copy {mirror} differs");
        }
    }
}
