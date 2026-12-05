//! Replay refuses, before anything is written, to take a name from an inode
//! whose committed items it would leave behind or miscount (#817).
//!
//! The volumes here are CONSTRUCTED, not made by a kernel. Each test reads a
//! native crash image whose log removes names from `/`, and edits its one
//! committed leaf or its one log leaf, with fresh checksums, on a private
//! sparse copy of the image. Every refusal has a control: the same kind of
//! edit, which replays.

// The read-only opener deprecated in 0.12.0 stays in use here for its
// deprecation release (`layers::BtrfsVolume` replaces it).
#![allow(deprecated)]

use fs_btrfs::btree::Body;
use fs_btrfs::chunk::DiskKey;
use fs_btrfs::dir::{name_hash, DIR_INDEX_KEY, DIR_ITEM_KEY, XATTR_ITEM_KEY};
use fs_btrfs::fs::Filesystem;
use fs_btrfs::inode::{INODE_ITEM_KEY, INODE_REF_KEY};
use fs_btrfs::log_tree::{DIR_LOG_INDEX_KEY, INODE_EXTREF_KEY};
use fs_btrfs::tree_write::{build_leaf, BlockIdentity, LeafItem};
use fs_btrfs::verity::{VERITY_DESC_ITEM_KEY, VERITY_MERKLE_ITEM_KEY};
use fs_btrfs::Error;
use fs_btrfs_test_support::{fixture, sha256_file, snapshot_image, ScratchImage};
use fs_core::{BlockDevice, BlockRead, FileDevice};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Symbolic link `l`, device nodes `c` and `b`, FIFO `p` and socket `s` lose
/// their only names; the file `k` stays.
const NODES: &str = "dirtylog/btrfs-dirty-log-nodesremoved.img";
/// The empty directory `e` loses its name; the file `k` stays.
const RMDIR: &str = "dirtylog/btrfs-dirty-log-rmdir.img";
/// The file `f` loses its second name `g`.
const LINK: &str = "dirtylog/btrfs-dirty-log-linkremoved.img";

/// The top-level directory.
const ROOT_DIR: u64 = 256;
/// `BTRFS_ORPHAN_OBJECTID` and `BTRFS_ORPHAN_ITEM_KEY`: an orphan item is
/// filed as (this objectid, this type, the inode), with no data.
const ORPHAN_OBJECTID: u64 = -5i64 as u64;
const ORPHAN_ITEM_KEY: u8 = 48;
/// Where a root item holds its tree's address.
const ROOT_ITEM_BYTENR: usize = 176;
/// Where an inode item holds its size and its link count.
const INODE_SIZE: usize = 16;
const INODE_NLINK: usize = 40;

type Items = Vec<(DiskKey, Vec<u8>)>;

fn key(objectid: u64, key_type: u8, offset: u64) -> DiskKey {
    DiskKey {
        objectid,
        key_type,
        offset,
    }
}

fn find(items: &mut Items, at: DiskKey) -> &mut Vec<u8> {
    &mut items
        .iter_mut()
        .find(|(k, _)| *k == at)
        .unwrap_or_else(|| panic!("no item at {at:?}"))
        .1
}

/// Add `by` to a 64-bit field.
fn grow(data: &mut [u8], at: usize, by: i64) {
    let was = u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
    let now = was.checked_add_signed(by).unwrap();
    data[at..at + 8].copy_from_slice(&now.to_le_bytes());
}

fn set_nlink(data: &mut [u8], nlink: u32) {
    data[INODE_NLINK..INODE_NLINK + 4].copy_from_slice(&nlink.to_le_bytes());
}

/// One `INODE_REF` record.
fn reference(index: u64, name: &str) -> Vec<u8> {
    let mut record = index.to_le_bytes().to_vec();
    record.extend((name.len() as u16).to_le_bytes());
    record.extend(name.as_bytes());
    record
}

/// A copy of `entry`, a one-name directory entry, under another name of the
/// same length.
fn renamed(entry: &[u8], name: &str) -> Vec<u8> {
    let mut entry = entry.to_vec();
    let at = entry.len() - name.len();
    entry[at..].copy_from_slice(name.as_bytes());
    entry
}

/// A writable volume on which every attempt to change it is counted and fails.
struct RefusesChange {
    volume: Arc<FileDevice>,
    attempts: AtomicU64,
}

impl RefusesChange {
    fn refuse(&self) -> fs_core::Result<()> {
        self.attempts.fetch_add(1, Ordering::Relaxed);
        Err(fs_core::Error::ReadOnly)
    }
}

impl BlockRead for RefusesChange {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
        self.volume.read_at(offset, buf)
    }

    fn size_bytes(&self) -> u64 {
        self.volume.size_bytes()
    }
}

impl BlockDevice for RefusesChange {
    fn write_at(&self, _offset: u64, _buf: &[u8]) -> fs_core::Result<()> {
        self.refuse()
    }

    fn flush(&self) -> fs_core::Result<()> {
        self.refuse()
    }

    fn is_writable(&self) -> bool {
        true
    }

    fn set_len(&self, _new_len: u64) -> fs_core::Result<()> {
        self.refuse()
    }

    fn can_grow(&self) -> bool {
        true
    }
}

/// A private copy of a crash image, removed when the test ends.
struct Volume {
    device: Arc<FileDevice>,
    image: ScratchImage,
}

impl Volume {
    fn new(image: &str) -> Volume {
        let image = snapshot_image(fixture(image)).expect("copy the fixture to scratch");
        let device = Arc::new(FileDevice::open_rw(image.path()).expect("open the scratch image"));
        Volume { device, image }
    }

    /// The volume's committed trees.
    fn view(&self) -> Filesystem {
        Filesystem::mount_ignoring_log(self.device.clone() as Arc<dyn BlockRead>)
            .expect("read the volume without replay")
    }

    /// Every committed item of the top-level tree.
    fn committed(&self) -> Items {
        let fs = self.view();
        self.items(&fs, self.committed_root(&fs))
    }

    /// The committed inode of a name in `/`, and its index there.
    fn named(&self, name: &str) -> (u64, u64) {
        let fs = self.view();
        let ino = fs.lookup_path(&format!("/{name}")).unwrap().ino;
        let mut items = self.items(&fs, self.committed_root(&fs));
        let data = find(&mut items, key(ino, INODE_REF_KEY, ROOT_DIR));
        (ino, self.index_of(data, name))
    }

    fn index_of(&self, mut records: &[u8], name: &str) -> u64 {
        loop {
            let len = usize::from(u16::from_le_bytes([records[8], records[9]]));
            if &records[10..10 + len] == name.as_bytes() {
                return u64::from_le_bytes(records[..8].try_into().unwrap());
            }
            records = &records[10 + len..];
        }
    }

    fn committed_root(&self, fs: &Filesystem) -> u64 {
        let root = fs
            .root_tree_items()
            .expect("the root tree")
            .into_iter()
            .find(|&(objectid, kind, _, _)| (objectid, kind) == (5, 132))
            .expect("the top-level tree's root item")
            .3;
        let at = ROOT_ITEM_BYTENR..ROOT_ITEM_BYTENR + 8;
        u64::from_le_bytes(root[at].try_into().unwrap())
    }

    fn items(&self, fs: &Filesystem, at: u64) -> Items {
        let block = fs.read_tree_block(at).expect("read a tree block");
        let Body::Leaf(items) = &block.body else {
            panic!("the tree at {at} is one leaf");
        };
        items
            .iter()
            .map(|i| (i.key, block.item_data(i).unwrap().to_vec()))
            .collect()
    }

    /// Rebuild the one leaf at `at` in place, on every mirror.
    fn rebuild(&self, fs: &Filesystem, at: u64, edit: impl FnOnce(&mut Items)) {
        let mut items = self.items(fs, at);
        edit(&mut items);
        items.sort_by_key(|(k, _)| (k.objectid, k.key_type, k.offset));
        let leaf: Vec<LeafItem> = items
            .iter()
            .map(|(key, data)| LeafItem { key: *key, data })
            .collect();
        let header = &fs.read_tree_block(at).unwrap().header;
        let bytes = build_leaf(
            fs.superblock(),
            BlockIdentity {
                bytenr: header.bytenr,
                owner: header.owner,
                generation: header.generation,
                level: 0,
                flags: header.flags,
                chunk_tree_uuid: header.chunk_tree_uuid,
            },
            &leaf,
        )
        .expect("rebuild the leaf");
        for mirror in 0..fs.chunk_map().mirrors_at(at).unwrap() {
            let to = fs.chunk_map().map_mirror(at, mirror).unwrap();
            self.device.write_at(to.physical, &bytes).unwrap();
        }
    }

    /// Edit the committed top-level tree.
    fn edit_committed(&self, edit: impl FnOnce(&mut Items)) {
        let fs = self.view();
        self.rebuild(&fs, self.committed_root(&fs), edit);
    }

    /// Edit the top-level tree's log.
    fn edit_log(&self, edit: impl FnOnce(&mut Items)) {
        let fs = self.view();
        let log = fs.log().unwrap().expect("the volume holds a log");
        let top = log.trees.iter().find(|t| t.subvolume == 5).unwrap();
        self.rebuild(&fs, top.root, edit);
    }

    /// Make the log speak for `index` of `/` alone, removing the one name
    /// there, which is `len` bytes long.
    fn remove_only(&self, index: u64, len: i64) {
        let mut committed = self.committed();
        let root = find(&mut committed, key(ROOT_DIR, INODE_ITEM_KEY, 0)).clone();
        self.edit_log(|items| {
            items.retain(|(k, _)| k.objectid == ROOT_DIR && k.key_type <= INODE_REF_KEY);
            let logged = find(items, key(ROOT_DIR, INODE_ITEM_KEY, 0));
            *logged = root;
            grow(logged, INODE_SIZE, -2 * len);
            items.push((
                key(ROOT_DIR, DIR_LOG_INDEX_KEY, index),
                index.to_le_bytes().to_vec(),
            ));
        });
    }

    fn assert_refused(&self, what: &str) {
        self.view().log().unwrap().expect("the rebuilt log reads");
        let device = Arc::new(RefusesChange {
            volume: self.device.clone(),
            attempts: AtomicU64::new(0),
        });
        let error = Filesystem::mount_rw(device.clone() as Arc<dyn BlockDevice>).err();
        assert_eq!(
            device.attempts.load(Ordering::Relaxed),
            0,
            "refusing {what} tried to change the volume: {error:?}"
        );
        assert!(
            matches!(error, Some(Error::DirtyLog)),
            "{what} must be refused with DirtyLog: {error:?}"
        );
    }

    fn assert_refused_with_unchanged_image(&self, what: &str) {
        let before = sha256_file(self.image.path()).unwrap();
        self.assert_refused(what);
        assert_eq!(
            sha256_file(self.image.path()).unwrap(),
            before,
            "{what} changed the image"
        );
    }

    /// The log replays and leaves `/` without `name`. Returns what is then
    /// committed, read again from the volume.
    fn assert_replays_without(&self, name: &str) -> Items {
        let entries = [
            key(ROOT_DIR, DIR_ITEM_KEY, name_hash(name.as_bytes())),
            key(ROOT_DIR, DIR_INDEX_KEY, self.named(name).1),
        ];
        let mut before = self.committed();
        for entry in entries {
            find(&mut before, entry);
        }
        let fs = Filesystem::mount_rw(self.device.clone() as Arc<dyn BlockDevice>)
            .expect("the control replays");
        assert_eq!(fs.superblock().log_root, 0, "the log was replayed");
        drop(fs);
        let after = self.committed();
        for entry in entries {
            assert!(
                !after.iter().any(|(k, _)| *k == entry),
                "{name} still has an entry at {entry:?}"
            );
        }
        after
    }

    /// The same, and nothing of `ino`, whose last name that was, is left.
    fn assert_removed(&self, name: &str, ino: u64) -> Items {
        let before = self.committed();
        assert!(of(&before, ino).next().is_some(), "{ino} starts committed");
        let after = self.assert_replays_without(name);
        let left: Vec<_> = of(&after, ino).collect();
        assert!(left.is_empty(), "items of {name} are left: {left:?}");
        let orphan = key(ORPHAN_OBJECTID, ORPHAN_ITEM_KEY, ino);
        assert!(!after.iter().any(|(k, _)| *k == orphan));
        after
    }
}

/// The items filed under an inode.
fn of(items: &Items, ino: u64) -> impl Iterator<Item = &(DiskKey, Vec<u8>)> {
    items.iter().filter(move |(k, _)| k.objectid == ino)
}

#[test]
fn an_inode_with_an_orphan_item_losing_its_last_name_is_refused_without_writing() {
    let volume = Volume::new(NODES);
    let (p, _) = volume.named("p");
    let (k, _) = volume.named("k");
    let orphan = |ino| (key(ORPHAN_OBJECTID, ORPHAN_ITEM_KEY, ino), vec![]);
    volume.edit_committed(|items| items.push(orphan(p)));
    volume.assert_refused("an orphan item of an inode the log removes");

    let control = Volume::new(NODES);
    control.edit_committed(|items| items.push(orphan(k)));
    let after = control.assert_removed("p", p);
    assert!(after.contains(&orphan(k)), "k keeps its orphan item");
}

#[test]
fn an_inode_with_verity_items_losing_its_last_name_is_refused_without_writing() {
    for kind in [VERITY_DESC_ITEM_KEY, VERITY_MERKLE_ITEM_KEY] {
        let volume = Volume::new(NODES);
        let (p, _) = volume.named("p");
        let (k, _) = volume.named("k");
        let verity = |ino| (key(ino, kind, 0), vec![7; 32]);
        volume.edit_committed(|items| items.push(verity(p)));
        volume.assert_refused("a verity item of an inode the log removes");

        // An extended attribute goes with its inode.
        let control = Volume::new(NODES);
        control.edit_committed(|items| {
            items.push(verity(k));
            items.push((key(p, XATTR_ITEM_KEY, 1), vec![0; 32]));
        });
        let after = control.assert_removed("p", p);
        assert!(after.contains(&verity(k)), "k keeps its verity item");
    }
}

/// A link, device, FIFO or socket with a second name, at an index the log
/// does not speak for, and the first name removed.
#[test]
fn a_link_or_node_keeping_another_name_is_refused_without_writing() {
    for name in ["l", "c", "b", "p", "s"] {
        let other = "z";
        let volume = Volume::new(NODES);
        let (ino, index) = volume.named(name);
        volume.edit_committed(|items| {
            let entry = find(items, key(ROOT_DIR, DIR_INDEX_KEY, index)).clone();
            let entry = renamed(&entry, other);
            let hash = name_hash(other.as_bytes());
            items.push((key(ROOT_DIR, DIR_ITEM_KEY, hash), entry.clone()));
            items.push((key(ROOT_DIR, DIR_INDEX_KEY, 100), entry));
            grow(find(items, key(ROOT_DIR, INODE_ITEM_KEY, 0)), INODE_SIZE, 2);
            set_nlink(find(items, key(ino, INODE_ITEM_KEY, 0)), 2);
            find(items, key(ino, INODE_REF_KEY, ROOT_DIR)).extend(reference(100, other));
        });
        volume.remove_only(index, 1);
        volume.assert_refused("a name of a link or node that keeps another");

        let control = Volume::new(NODES);
        control.remove_only(index, 1);
        control.assert_removed(name, ino);
    }
}

/// `k` moves into `e` in the committed tree, and the log removes `e`.
#[test]
fn a_directory_that_holds_a_name_is_refused_without_writing() {
    let volume = Volume::new(RMDIR);
    let ((e, e_index), (k, k_index)) = (volume.named("e"), volume.named("k"));
    volume.edit_committed(|items| {
        let hash = name_hash(b"k");
        for (kind, from, to) in [
            (DIR_ITEM_KEY, hash, hash),
            (DIR_INDEX_KEY, k_index, 2),
            (INODE_REF_KEY, ROOT_DIR, e),
        ] {
            let (from, to) = match kind {
                INODE_REF_KEY => (key(k, kind, from), key(k, kind, to)),
                _ => (key(ROOT_DIR, kind, from), key(e, kind, to)),
            };
            let item = items.iter_mut().find(|(k, _)| *k == from).unwrap();
            item.0 = to;
        }
        *find(items, key(k, INODE_REF_KEY, e)) = reference(2, "k");
        grow(
            find(items, key(ROOT_DIR, INODE_ITEM_KEY, 0)),
            INODE_SIZE,
            -2,
        );
        grow(find(items, key(e, INODE_ITEM_KEY, 0)), INODE_SIZE, 2);
    });
    assert!(volume.view().lookup_path("/e/k").is_ok(), "k is in e");
    volume.remove_only(e_index, 1);
    volume.assert_refused("a directory that holds a name");

    let control = Volume::new(RMDIR);
    control.remove_only(e_index, 1);
    control.assert_removed("e", e);
}

/// `e` holds no names, but its size counts one.
#[test]
fn a_directory_whose_size_counts_a_name_it_lacks_is_refused_without_writing() {
    let volume = Volume::new(RMDIR);
    let (e, e_index) = volume.named("e");
    volume.edit_committed(|items| grow(find(items, key(e, INODE_ITEM_KEY, 0)), INODE_SIZE, 2));
    assert!(
        of(&volume.committed(), e)
            .all(|(k, _)| ![DIR_ITEM_KEY, DIR_INDEX_KEY].contains(&k.key_type)),
        "e holds no names"
    );
    volume.remove_only(e_index, 1);
    volume.assert_refused("a directory whose size counts a name it lacks");

    let control = Volume::new(RMDIR);
    control.remove_only(e_index, 1);
    control.assert_removed("e", e);
}

/// The log removes `g`, and holds `f` in full, with its committed link count
/// and no references.
#[test]
fn a_name_of_an_inode_the_log_holds_in_full_is_refused_without_writing() {
    let volume = Volume::new(LINK);
    let ((f, _), (g, g_index)) = (volume.named("f"), volume.named("g"));
    assert_eq!(f, g, "f and g are one inode");
    volume.remove_only(g_index, 1);
    let committed = volume.committed();
    volume.edit_log(|items| {
        items.extend(
            committed
                .into_iter()
                .filter(|(k, _)| k.objectid == f && k.key_type != INODE_REF_KEY),
        );
    });
    volume.assert_refused("a name removed from an inode the log holds in full");

    let control = Volume::new(LINK);
    let ((f, f_index), (_, g_index)) = (control.named("f"), control.named("g"));
    control.remove_only(g_index, 1);
    let mut after = control.assert_replays_without("g");
    assert_eq!(
        *find(&mut after, key(f, INODE_REF_KEY, ROOT_DIR)),
        reference(f_index, "f"),
        "f keeps its own name alone"
    );
    let inode = find(&mut after, key(f, INODE_ITEM_KEY, 0));
    assert_eq!(inode[INODE_NLINK..INODE_NLINK + 4], 1u32.to_le_bytes());
}

/// The log holds, unchanged, a committed link or node that keeps its name.
#[test]
fn a_committed_link_or_node_the_log_holds_is_refused_without_writing() {
    for name in ["l", "c", "b", "p", "s", "k"] {
        let volume = Volume::new(NODES);
        let (ino, _) = volume.named(name);
        // A name the log removes that is not this one.
        let gone = if name == "l" { "p" } else { "l" };
        let (gone_ino, index) = volume.named(gone);
        volume.remove_only(index, 1);
        let committed = volume.committed();
        volume.edit_log(|items| {
            items.extend(committed.into_iter().filter(|(k, _)| k.objectid == ino));
        });
        if name == "k" {
            // The control: a regular file logged the same way.
            let after = volume.assert_removed(gone, gone_ino);
            assert!(of(&after, ino).next().is_some(), "k stays");
        } else {
            volume.assert_refused("a committed link or node the log holds");
        }
    }
}

#[test]
fn an_extended_reference_of_a_file_keeping_another_name_is_refused_without_writing() {
    let volume = Volume::new(LINK);
    let ((ino, f_index), (g, g_index)) = (volume.named("f"), volume.named("g"));
    assert_eq!(ino, g, "f and g are names of the same inode");
    volume.edit_committed(|items| {
        *find(items, key(ino, INODE_REF_KEY, ROOT_DIR)) = reference(f_index, "f");
        let mut extended = ROOT_DIR.to_le_bytes().to_vec();
        extended.extend(reference(g_index, "g"));
        let hash = u64::from(!crc32c::crc32c_append(!(ROOT_DIR as u32), b"g"));
        items.push((key(ino, INODE_EXTREF_KEY, hash), extended));
    });
    volume.remove_only(g_index, 1);
    volume.assert_refused_with_unchanged_image("an extended-reference name removed while f stays");

    let control = Volume::new(LINK);
    control.remove_only(g_index, 1);
    let mut after = control.assert_replays_without("g");
    assert_eq!(
        *find(&mut after, key(ino, INODE_REF_KEY, ROOT_DIR)),
        reference(f_index, "f")
    );
}

/// The log creates a FIFO as z and removes a committed directory entry p
/// pointing to that same inode number, which has no committed inode item.
#[test]
fn a_name_of_an_inode_the_log_creates_is_refused_without_writing() {
    for dangling_name in [true, false] {
        let volume = Volume::new(NODES);
        let (ino, old_index) = volume.named("p");
        let new_index = 100;
        let mut committed = volume.committed();
        let inode = find(&mut committed, key(ino, INODE_ITEM_KEY, 0)).clone();
        let entry = renamed(
            find(&mut committed, key(ROOT_DIR, DIR_INDEX_KEY, old_index)),
            "z",
        );
        volume.edit_committed(|items| {
            items.retain(|(k, _)| k.objectid != ino);
            if !dangling_name {
                items.retain(|(k, _)| {
                    *k != key(ROOT_DIR, DIR_INDEX_KEY, old_index)
                        && *k != key(ROOT_DIR, DIR_ITEM_KEY, name_hash(b"p"))
                });
                grow(
                    find(items, key(ROOT_DIR, INODE_ITEM_KEY, 0)),
                    INODE_SIZE,
                    -2,
                );
            }
        });
        volume.remove_only(old_index, i64::from(dangling_name));
        volume.edit_log(|items| {
            grow(find(items, key(ROOT_DIR, INODE_ITEM_KEY, 0)), INODE_SIZE, 2);
            items.extend([
                (key(ino, INODE_ITEM_KEY, 0), inode),
                (key(ino, INODE_REF_KEY, ROOT_DIR), reference(new_index, "z")),
                (key(ROOT_DIR, DIR_INDEX_KEY, new_index), entry),
                (
                    key(ROOT_DIR, DIR_LOG_INDEX_KEY, new_index),
                    new_index.to_le_bytes().to_vec(),
                ),
            ]);
        });
        if dangling_name {
            volume.assert_refused_with_unchanged_image(
                "a name removed from an inode the log creates",
            );
        } else {
            let fs = Filesystem::mount_rw(volume.device.clone() as Arc<dyn BlockDevice>)
                .expect("creating the FIFO without a dangling name replays");
            assert_eq!(fs.superblock().log_root, 0);
            assert_eq!(fs.lookup_path("/z").unwrap().ino, ino);
        }
    }
}
