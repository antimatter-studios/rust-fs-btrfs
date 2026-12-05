//! A change that is refused leaves the volume byte for byte as it was, and
//! no change harms another file.
//!
//! No fixture, no VM: each image is made by this crate's own `mkfs`, and
//! each damaged one by editing one record of it.

use crate::chunk::{key_type, objectid, DiskKey};
use crate::fs::{file_extent as fe, EXTENT_DATA_KEY, EXTENT_REGULAR};
use crate::inode::{offsets as io, INODE_ITEM_KEY, INODE_NODATACOW, INODE_NODATASUM};
use crate::leaf_edit::OwnedItem;
use crate::superblock::le64;
use crate::transaction::{DataWrite, ItemEdit};
use crate::{mkfs, Filesystem, Result};
use fs_btrfs_test_support::{assert_image_unchanged, scratch_image, snapshot_image, ScratchImage};
use fs_core::{BlockDevice, FileDevice};
use std::sync::Arc;

const SECTOR: u64 = 4096;

fn volume(tag: &str) -> (ScratchImage, Filesystem) {
    let image = scratch_image(tag, 128 << 20).unwrap();
    let dev = Arc::new(FileDevice::open_rw(image.path()).unwrap());
    mkfs::format(dev.as_ref(), &mkfs::Options::default()).unwrap();
    let fs = Filesystem::mount_rw(dev).unwrap();
    (image, fs)
}

fn key(objectid: u64, key_type: u8, offset: u64) -> DiskKey {
    DiskKey {
        objectid,
        key_type,
        offset,
    }
}

fn put(key: DiskKey, data: Vec<u8>) -> ItemEdit {
    ItemEdit::Put(OwnedItem { key, data })
}

/// Edit items of any trees, as a damaged volume would hold them.
fn damage(fs: &mut Filesystem, edits: Vec<(u64, ItemEdit)>) {
    let generation = fs.next_generation().unwrap();
    let write = DataWrite {
        root: objectid::FS_TREE,
        tree_edits: edits,
        ..Default::default()
    };
    fs.commit_write(write, generation).unwrap();
}

/// A file without checksums holding `len` bytes of `byte`.
fn file(fs: &mut Filesystem, name: &str, byte: u8, len: usize) -> u64 {
    let root = fs.root_inode().unwrap().ino;
    let ino = fs.create(root, name.as_bytes(), 0o644, 0, 0).unwrap();
    set_flags(fs, ino, INODE_NODATASUM);
    if len > 0 {
        fs.write(ino, 0, &vec![byte; len]).unwrap();
    }
    ino
}

fn set_flags(fs: &mut Filesystem, ino: u64, flags: u64) {
    let mut raw = fs.raw_inode(ino).unwrap();
    raw[io::FLAGS..io::FLAGS + 8].copy_from_slice(&flags.to_le_bytes());
    damage(
        fs,
        vec![(objectid::FS_TREE, put(key(ino, INODE_ITEM_KEY, 0), raw))],
    );
}

/// The file's first extent item.
fn extent_item(fs: &Filesystem, ino: u64) -> Vec<u8> {
    fs.item_bytes(key(ino, EXTENT_DATA_KEY, 0))
        .unwrap()
        .unwrap()
}

fn bytenr(fs: &Filesystem, ino: u64) -> u64 {
    le64(&extent_item(fs, ino), fe::DISK_BYTENR)
}

fn metadata_group(fs: &Filesystem) -> crate::block_group::BlockGroup {
    fs.block_groups()
        .unwrap()
        .into_iter()
        .find(|g| g.holds_metadata())
        .unwrap()
}

/// `change` is refused and no byte of the image moves.
fn refused<T: std::fmt::Debug>(
    image: &ScratchImage,
    fs: &mut Filesystem,
    what: &str,
    change: impl FnOnce(&mut Filesystem) -> Result<T>,
) -> String {
    let before = snapshot_image(image.path()).unwrap();
    let error = match change(fs) {
        Ok(done) => {
            assert_image_unchanged(image.path(), &before, what);
            panic!("{what}: was done: {done:?}");
        }
        Err(error) => error.to_string(),
    };
    assert_image_unchanged(image.path(), &before, what);
    error
}

/// With no room for a tree block every change is refused before its first
/// write. Those of one commit always were; a write to preallocated space put
/// its data there first.
#[test]
fn no_room_for_a_tree_block_leaves_every_byte() {
    let (image, mut fs) = volume("refused-no-metadata");
    let root = fs.root_inode().unwrap().ino;
    let ino = file(&mut fs, "file", 0x41, 65_536);
    let small = file(&mut fs, "small", 0x43, 5000);
    let pre = file(&mut fs, "pre", 0, 0);
    fs.fallocate(pre, 0, 65_536, false).unwrap();
    let dir = fs.mkdir(root, b"dir", 0o755, 0, 0).unwrap();
    let sub = fs.create_subvolume(root, b"sub", 0o755, 0, 0).unwrap();
    let group = metadata_group(&fs);
    let full = |fs: &mut Filesystem| fs.pinned = vec![(group.start, group.length)];
    type Change = Box<dyn Fn(&mut Filesystem) -> Result<()>>;
    let changes: Vec<(&str, Change)> = vec![
        (
            "create",
            Box::new(move |fs| fs.create(root, b"n", 0o644, 0, 0).map(|_| ())),
        ),
        (
            "mkdir",
            Box::new(move |fs| fs.mkdir(root, b"n", 0o755, 0, 0).map(|_| ())),
        ),
        (
            "symlink",
            Box::new(move |fs| fs.symlink(root, b"n", b"t", 0, 0).map(|_| ())),
        ),
        ("link", Box::new(move |fs| fs.link(ino, dir, b"n"))),
        (
            "rename over",
            Box::new(move |fs| fs.rename(root, b"small", root, b"file")),
        ),
        ("unlink", Box::new(move |fs| fs.unlink(root, b"file"))),
        ("rmdir", Box::new(move |fs| fs.rmdir(root, b"dir"))),
        (
            "write",
            Box::new(move |fs| fs.write(ino, 100, &[1; 9000]).map(|_| ())),
        ),
        (
            "growing write",
            Box::new(move |fs| fs.write(ino, 90_000, &[1; 9000]).map(|_| ())),
        ),
        ("shrink", Box::new(move |fs| fs.truncate(ino, 10))),
        ("grow", Box::new(move |fs| fs.truncate(small, 100_000))),
        ("punch", Box::new(move |fs| fs.punch_hole(ino, 100, 20_000))),
        (
            "fallocate",
            Box::new(move |fs| fs.fallocate(small, 0, 100_000, false)),
        ),
        (
            "clone",
            Box::new(move |fs| fs.clone_range(ino, 0, pre, 0, 65_536)),
        ),
        (
            "dedupe",
            Box::new(move |fs| fs.dedupe_range(pre, 0, pre, 8192, 4096).map(|_| ())),
        ),
        (
            "xattr",
            Box::new(move |fs| fs.set_xattr(ino, b"user.x", b"v")),
        ),
        ("mode", Box::new(move |fs| fs.set_mode(ino, 0o600))),
        (
            "subvolume",
            Box::new(move |fs| fs.create_subvolume(root, b"n", 0o755, 0, 0).map(|_| ())),
        ),
        (
            "snapshot",
            Box::new(move |fs| fs.create_snapshot(sub, root, b"n", false).map(|_| ())),
        ),
        (
            "subvolume delete",
            Box::new(move |fs| fs.delete_subvolume(root, b"sub")),
        ),
        (
            "read-only subvolume",
            Box::new(move |fs| fs.set_subvolume_read_only(sub, true)),
        ),
        (
            "default subvolume",
            Box::new(move |fs| fs.set_default_subvolume(sub)),
        ),
        (
            "write over preallocation",
            Box::new(move |fs| fs.write(pre, 8192, &[1; 4096]).map(|_| ())),
        ),
        (
            "punch in preallocation",
            Box::new(move |fs| fs.punch_hole(pre, 10, 100)),
        ),
    ];
    for (what, change) in changes {
        full(&mut fs);
        let why = refused(&image, &mut fs, what, |fs| change(fs));
        assert!(
            why.contains("no metadata block group has room"),
            "{what}: {why}"
        );
    }
}

/// A name or an attribute that does not fit, a link past the limit and data
/// past the free space are refused before the first write.
#[test]
fn what_does_not_fit_leaves_every_byte() {
    let (image, mut fs) = volume("refused-no-fit");
    let root = fs.root_inode().unwrap().ino;
    let ino = file(&mut fs, "file", 0x41, 65_536);
    refused(&image, &mut fs, "data", |fs| {
        fs.write(ino, 0, &vec![1; 9 << 20])
    });
    refused(&image, &mut fs, "preallocation", |fs| {
        fs.fallocate(ino, 0, 100 << 20, false)
    });
    refused(&image, &mut fs, "attribute", |fs| {
        fs.set_xattr(ino, b"user.x", &[1; 17_000])
    });
    refused(&image, &mut fs, "attribute name", |fs| {
        fs.set_xattr(ino, &[b'a'; 256], b"")
    });
    refused(&image, &mut fs, "link target", |fs| {
        fs.symlink(root, b"l", &[b'a'; 4096], 0, 0)
    });
    refused(&image, &mut fs, "name", |fs| {
        fs.mkdir(root, &[b'a'; 256], 0o755, 0, 0)
    });
    let mut raw = fs.raw_inode(ino).unwrap();
    raw[io::NLINK..io::NLINK + 4].copy_from_slice(&65_535u32.to_le_bytes());
    damage(
        &mut fs,
        vec![(objectid::FS_TREE, put(key(ino, INODE_ITEM_KEY, 0), raw))],
    );
    refused(&image, &mut fs, "link count", |fs| fs.link(ino, root, b"l"));
}

/// A free-space tree that calls a file's extent free is not trimmed by.
#[test]
fn a_trim_never_discards_an_extent_in_use() {
    let (image, mut fs) = volume("refused-trim");
    let ino = file(&mut fs, "kept", 0x41, 65_536);
    let at = bytenr(&fs, ino);
    damage(
        &mut fs,
        vec![(
            objectid::FREE_SPACE_TREE,
            put(key(at, key_type::FREE_SPACE_EXTENT, 65_536), Vec::new()),
        )],
    );
    let mut discarded = Vec::new();
    let why = refused(&image, &mut fs, "trim", |fs| {
        fs.trim(&mut |range| {
            discarded.push(*range);
            Ok(())
        })
        .map(|_| ())
    });
    assert!(why.contains("free-space tree"), "{why}");
    assert!(discarded.is_empty(), "{discarded:?}");
}

/// An extent whose record is lost is still in use, says the free-space tree.
#[test]
fn an_extent_whose_record_is_lost_is_not_given_out() {
    let (image, mut fs) = volume("refused-lost-record");
    let kept = file(&mut fs, "kept", 0x41, 65_536);
    let other = file(&mut fs, "other", 0, 0);
    let at = bytenr(&fs, kept);
    damage(
        &mut fs,
        vec![(
            objectid::EXTENT_TREE,
            ItemEdit::Delete(key(at, key_type::EXTENT_ITEM, 65_536)),
        )],
    );
    let why = refused(&image, &mut fs, "write", |fs| {
        fs.write(other, 0, &[0x5a; 65_536])
    });
    assert!(why.contains("free-space tree"), "{why}");
}

/// An extent that runs past its block group is in use in the next one.
#[test]
fn an_extent_running_past_its_group_is_not_given_out() {
    let (image, mut fs) = volume("refused-group-overrun");
    let kept = file(&mut fs, "kept", 0x41, 65_536);
    let at = bytenr(&fs, kept);
    let record = key(at, key_type::EXTENT_ITEM, 65_536);
    let body = {
        let reader = fs.pool_reader();
        let root = fs.tree_root(objectid::EXTENT_TREE).unwrap();
        reader.tree().search(root, &record).unwrap().unwrap().data
    };
    let meta = metadata_group(&fs);
    let long = meta.start + meta.length / 2 - at;
    damage(
        &mut fs,
        vec![
            (objectid::EXTENT_TREE, ItemEdit::Delete(record)),
            (
                objectid::EXTENT_TREE,
                put(key(at, key_type::EXTENT_ITEM, long), body),
            ),
        ],
    );
    let root = fs.root_inode().unwrap().ino;
    let why = refused(&image, &mut fs, "create", |fs| {
        fs.create(root, b"new", 0o644, 0, 0)
    });
    assert!(why.contains("runs past"), "{why}");
}

/// A tree block no record names is still read through the tree it is in.
#[test]
fn a_tree_block_in_use_without_a_record_is_not_given_out() {
    const ROOT_ITEM: u8 = 132;
    const UUID_TREE: u64 = 9;
    let (image, mut fs) = volume("refused-lost-tree-record");
    // Without a free-space tree nothing but the trees says it is in use.
    damage(
        &mut fs,
        vec![(
            objectid::ROOT_TREE,
            ItemEdit::Delete(key(objectid::FREE_SPACE_TREE, ROOT_ITEM, 0)),
        )],
    );
    let uuid = fs.tree_root(UUID_TREE).unwrap();
    let before = fs.read_tree_block(uuid).unwrap().bytes().to_vec();
    damage(
        &mut fs,
        vec![(
            objectid::EXTENT_TREE,
            ItemEdit::Delete(key(uuid, key_type::METADATA_ITEM, 0)),
        )],
    );
    let root = fs.root_inode().unwrap().ino;
    let why = refused(&image, &mut fs, "create", |fs| {
        fs.create(root, b"new", 0o644, 0, 0)
    });
    assert!(why.contains("in use"), "{why}");
    let fs = Filesystem::mount_rw(Arc::new(FileDevice::open_rw(image.path()).unwrap())).unwrap();
    assert_eq!(fs.read_tree_block(uuid).unwrap().bytes(), before);
}

/// Put `item` as the file's first extent item, with nothing else changed.
fn set_extent(fs: &mut Filesystem, ino: u64, item: Vec<u8>) {
    damage(
        fs,
        vec![(objectid::FS_TREE, put(key(ino, EXTENT_DATA_KEY, 0), item))],
    );
}

/// An item that names another file's extent is never written where it lies.
#[test]
fn an_extent_of_another_file_is_never_written_in_place() {
    let (image, mut fs) = volume("refused-other-owner");
    let kept = file(&mut fs, "kept", 0x41, 65_536);
    let other = file(&mut fs, "other", 0x42, 65_536);
    let theirs = extent_item(&fs, kept);
    set_extent(&mut fs, other, theirs.clone());
    let mut prealloc = theirs;
    prealloc[fe::TYPE] = crate::fs::EXTENT_PREALLOC;

    set_flags(&mut fs, other, INODE_NODATASUM | INODE_NODATACOW);
    assert!(!fs.can_write_in_place(other).unwrap());
    let nodatacow = refused(&image, &mut fs, "nodatacow write", |fs| {
        fs.write(other, 0, &[0x5a; 8192])
    });
    set_flags(&mut fs, other, INODE_NODATASUM);
    set_extent(&mut fs, other, prealloc);
    let whole = refused(&image, &mut fs, "write over preallocation", |fs| {
        fs.write(other, 0, &[0x5a; 65_536])
    });
    let part = refused(&image, &mut fs, "punch of part of a sector", |fs| {
        fs.punch_hole(other, 10, 100)
    });
    for why in [nodatacow, whole, part] {
        assert!(why.contains("another"), "{why}");
    }
    assert_eq!(fs.read_file(kept).unwrap(), vec![0x41; 65_536]);
}

/// The check knows the file's own extents, however many items name them.
#[test]
fn a_files_own_extents_are_still_written_in_place() {
    let (_image, mut fs) = volume("refused-own-extents");
    let ino = file(&mut fs, "own", 0x41, 65_536);
    set_flags(&mut fs, ino, INODE_NODATASUM | INODE_NODATACOW);
    assert!(fs.can_write_in_place(ino).unwrap());
    fs.write(ino, 4096, &[0x5a; 8192]).unwrap();
    let mut want = vec![0x41; 65_536];
    want[4096..12_288].fill(0x5a);
    assert_eq!(fs.read_file(ino).unwrap(), want);

    let pre = file(&mut fs, "pre", 0, 0);
    fs.fallocate(pre, 0, 65_536, false).unwrap();
    fs.write(pre, 8192, &[0x42; 4096]).unwrap();
    let mut want = vec![0; 65_536];
    want[8192..12_288].fill(0x42);
    assert_eq!(fs.read_file(pre).unwrap(), want);
    fs.punch_hole(pre, 100, 10).unwrap();
    assert_eq!(fs.read_file(pre).unwrap(), want);
    assert_eq!(le64(&extent_item(&fs, pre), fe::NUM_BYTES), 4096);
}

/// An extent recorded over another, or over a tree block, is never written
/// where it lies.
#[test]
fn an_extent_recorded_over_another_is_never_written_in_place() {
    for over in ["a file", "a tree block"] {
        let (image, mut fs) = volume("refused-overlap");
        let kept = file(&mut fs, "kept", 0x41, 65_536);
        let other = file(&mut fs, "other", 0x42, 4096);
        let own = bytenr(&fs, other);
        let at = if over == "a file" {
            bytenr(&fs, kept) + 8192
        } else {
            fs.tree_root(9).unwrap()
        };
        let body = {
            let reader = fs.pool_reader();
            let root = fs.tree_root(objectid::EXTENT_TREE).unwrap();
            let record = key(own, key_type::EXTENT_ITEM, SECTOR);
            reader.tree().search(root, &record).unwrap().unwrap().data
        };
        let mut item = extent_item(&fs, other);
        item[fe::DISK_BYTENR..fe::DISK_BYTENR + 8].copy_from_slice(&at.to_le_bytes());
        set_flags(&mut fs, other, INODE_NODATASUM | INODE_NODATACOW);
        damage(
            &mut fs,
            vec![
                (
                    objectid::FS_TREE,
                    put(key(other, EXTENT_DATA_KEY, 0), item.clone()),
                ),
                (
                    objectid::EXTENT_TREE,
                    put(key(at, key_type::EXTENT_ITEM, SECTOR), body),
                ),
            ],
        );
        assert_eq!(item[fe::TYPE], EXTENT_REGULAR);
        assert!(!fs.can_write_in_place(other).unwrap(), "{over}");
        refused(&image, &mut fs, over, |fs| {
            fs.write(other, 0, &[0x5a; 4096])
        });
        assert_eq!(fs.read_file(kept).unwrap(), vec![0x41; 65_536], "{over}");
    }
}

/// Growing a file is one commit, so it is never left partly grown.
#[test]
fn a_file_grown_past_its_last_sector_is_one_commit() {
    for (what, len, size) in [
        ("a partial sector", 5000usize, 100_000u64),
        ("within the sector", 5000, 6000),
        ("to the sector's end", 5000, 8192),
    ] {
        let (_image, mut fs) = volume("refused-grow");
        let ino = file(&mut fs, "file", 0x41, len);
        let generation = fs.superblock().generation;
        fs.truncate(ino, size).unwrap();
        assert_eq!(fs.superblock().generation, generation + 1, "{what}");
        let mut want = vec![0x41; len];
        want.resize(size as usize, 0);
        assert_eq!(fs.read_file(ino).unwrap(), want, "{what}");
        assert_eq!(
            le64(&fs.raw_inode(ino).unwrap(), io::NBYTES),
            8192,
            "{what}"
        );
    }
    // The last sector preallocated, and inline data.
    let (_image, mut fs) = volume("refused-grow-shapes");
    let ino = file(&mut fs, "pre", 0, 0);
    fs.fallocate(ino, 0, 65_536, true).unwrap();
    fs.truncate(ino, 5000).unwrap();
    let generation = fs.superblock().generation;
    fs.truncate(ino, 100_000).unwrap();
    assert_eq!(fs.superblock().generation, generation + 1, "preallocated");
    assert_eq!(fs.read_file(ino).unwrap(), vec![0; 100_000]);

    let inline = file(&mut fs, "inline", 0, 0);
    let mut item = vec![0; fe::INLINE_DATA];
    item[fe::RAM_BYTES..fe::RAM_BYTES + 8].copy_from_slice(&11u64.to_le_bytes());
    item.extend_from_slice(b"inline data");
    let mut raw = fs.raw_inode(inline).unwrap();
    for at in [io::SIZE, io::NBYTES] {
        raw[at..at + 8].copy_from_slice(&11u64.to_le_bytes());
    }
    damage(
        &mut fs,
        vec![
            (objectid::FS_TREE, put(key(inline, INODE_ITEM_KEY, 0), raw)),
            (
                objectid::FS_TREE,
                put(key(inline, EXTENT_DATA_KEY, 0), item),
            ),
        ],
    );
    let generation = fs.superblock().generation;
    fs.truncate(inline, 100_000).unwrap();
    assert_eq!(fs.superblock().generation, generation + 1, "inline");
    let mut want = b"inline data".to_vec();
    want.resize(100_000, 0);
    assert_eq!(fs.read_file(inline).unwrap(), want);
    assert_eq!(le64(&fs.raw_inode(inline).unwrap(), io::NBYTES), 4096);
}

/// A device whose start cannot be read may hold a volume.
#[test]
fn a_device_whose_start_cannot_be_read_is_not_called_empty() {
    struct Unreadable(u64);
    impl fs_core::BlockRead for Unreadable {
        fn read_at(&self, _: u64, _: &mut [u8]) -> fs_core::Result<()> {
            Err(fs_core::Error::Io(std::io::Error::other("bad sector")))
        }
        fn size_bytes(&self) -> u64 {
            self.0
        }
    }
    impl BlockDevice for Unreadable {}
    assert!(mkfs::existing_signature(&Unreadable(128 << 20)).is_some());

    // A volume whose first superblock is gone is found by its second.
    let (image, fs) = volume("refused-format");
    drop(fs);
    let dev = FileDevice::open_rw(image.path()).unwrap();
    dev.write_at(65_536, &[0; 4096]).unwrap();
    assert_eq!(mkfs::existing_signature(&dev), Some("a Btrfs filesystem"));
    dev.write_at(64 << 20, &[0; 4096]).unwrap();
    assert_eq!(mkfs::existing_signature(&dev), None);
}
