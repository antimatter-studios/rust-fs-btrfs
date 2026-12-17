//! Names in a directory: create, mkdir, symlink, link, unlink, rmdir and
//! rename (#262).
//!
//! A name in a Btrfs directory is four items in the fs tree, and a new
//! file is one or two more:
//!
//! - the child's `INODE_ITEM` (a new one, or the existing one with its
//!   link count raised, for a hard link);
//! - an `INODE_REF` under the child, keyed by the parent, holding the
//!   name and its index in the parent — what `..` and a path back up
//!   are read from;
//! - a `DIR_ITEM` under the parent, keyed by the name's hash, for lookup
//!   by name (several names sharing a hash share the item);
//! - a `DIR_INDEX` under the parent, keyed by that index, for listing
//!   in creation order;
//! - the parent's `INODE_ITEM`, whose size counts every name twice (once
//!   for each of the two entries) and whose times move;
//! - for a symbolic link, an inline `EXTENT_DATA` item holding the
//!   target.
//!
//! None of these allocates data: an empty file, a directory and a
//! symbolic link hold no extent, so the extent tree changes only by the
//! tree blocks the transaction rewrites. Each operation is one committed
//! transaction through the same planner and commit as
//! [`crate::cow_write`], so a crash leaves the directory as it was or as
//! it became.
//!
//! # What it refuses
//!
//! - a name belonging to another subvolume: inode numbers and parent
//!   directories are scoped to the tree this handle reads;
//! - a full leaf that cannot be split: one flagged full backrefs, or one
//!   whose parent node has no room for another pointer. A full leaf is
//!   otherwise split in the same transaction, so a large directory goes
//!   on taking names; a refused one has nothing written;
//! - a hard link to a directory, and a link whose `INODE_REF` item for
//!   that parent would outgrow a leaf on a volume without the
//!   `EXTENDED_IREF` feature, or whose `INODE_EXTREF` item would outgrow
//!   one. With the feature, a name past a full `INODE_REF` is filed in an
//!   `INODE_EXTREF` item, as the kernel files it (#425);
//! - a symbolic link whose target does not fit inline in one sector.
//!
//! - removing the last name of a file whose data reference is not inline;
//!   otherwise the file's data is released with its last name, in the same
//!   transaction, and an extent a reflink or snapshot shares loses the
//!   file's reference and stays (#262);
//! - removing a directory that is not empty;
//! - moving a directory into itself or below itself.
//!
//! Removing a name is the same items in reverse: the entries and the
//! reference lose the name (an item holding nothing else is deleted),
//! the parent's size and times move, and an inode left with no name is
//! deleted together with its attributes and inline data.
//!
//! Renaming is a removal and an addition in one transaction: the old
//! entries and reference go, new ones are filed under a fresh index in
//! the destination, and a name already there is removed first, exactly
//! as an unlink or rmdir would. Changing a file's length is
//! [`crate::truncate`]'s, through the same reference-release machinery.

use crate::chunk::{objectid, DiskKey};
use crate::dir::{self, ftype, DIR_INDEX_KEY, DIR_ITEM_KEY, MAX_NAME_LEN};
use crate::error::{Error, Result};
use crate::fs::{Filesystem, SubvolumeWrites, EXTENT_DATA_KEY};
use crate::inode::{
    offsets as io, Inode, FIRST_FREE_OBJECTID, INODE_ITEM_KEY, INODE_ITEM_SIZE, INODE_NODATACOW,
    INODE_NODATASUM, INODE_REF_KEY,
};
use crate::leaf_edit::OwnedItem;
use crate::log_tree::{extref_hash, INODE_EXTREF_KEY};
use crate::super_write::Commit;
use crate::superblock::incompat::EXTENDED_IREF;
use crate::transaction::{DataRelease, DataWrite, ItemEdit};
use std::collections::BTreeMap;
use std::sync::Arc;

/// How many rounds a change's plan has to close over its own bookkeeping.
const PLAN_ROUNDS: usize = 64;

/// The highest objectid an inode may have: `BTRFS_LAST_FREE_OBJECTID`.
/// The tree's special items (orphans, the free-inode cache) live above.
const LAST_FREE_OBJECTID: u64 = u64::MAX - 256;

/// The first `DIR_INDEX` a directory hands out; 0 and 1 were once `.`
/// and `..`.
const FIRST_DIR_INDEX: u64 = 2;

/// The file-type bits of a mode, and the types this module makes.
const S_IFMT: u32 = 0o170_000;
const S_IFREG: u32 = 0o100_000;
const S_IFDIR: u32 = 0o040_000;
const S_IFLNK: u32 = 0o120_000;

/// `BTRFS_INODE_COMPRESS` and `BTRFS_INODE_NOCOMPRESS`, which a new
/// inode takes from its directory along with `NODATACOW`.
const INODE_NOCOMPRESS: u64 = 1 << 3;
const INODE_COMPRESS: u64 = 1 << 11;

/// The fixed part of an `INODE_REF`: the index and the name's length.
const INODE_REF_HEADER: usize = 8 + 2;
/// `sizeof(struct btrfs_inode_extref)` before the name: parent, index,
/// name length.
const INODE_EXTREF_HEADER: usize = 8 + 8 + 2;

/// What a new inode is.
#[derive(Debug, Clone, Copy)]
enum NewKind<'a> {
    File,
    Dir,
    Symlink(&'a [u8]),
}

impl Filesystem {
    /// Create an empty regular file `name` in directory `parent`, with
    /// permission bits `mode` (the low 12 bits), owned by `uid`:`gid`.
    /// Returns the new inode number.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] unless mounted with [`Filesystem::mount_rw`];
    /// [`Error::NotADirectory`] if `parent` is not one;
    /// [`Error::UnsupportedFeature`] for a name that is invalid or
    /// already present, and for every refusal the [module
    /// documentation](crate::namespace) lists. Nothing is written unless
    /// everything is.
    pub fn create(
        &mut self,
        parent: u64,
        name: &[u8],
        mode: u32,
        uid: u32,
        gid: u32,
    ) -> Result<u64> {
        self.add_inode(parent, name, NewKind::File, mode, uid, gid)
    }

    /// Create an empty directory `name` in `parent`. As
    /// [`Filesystem::create`].
    pub fn mkdir(
        &mut self,
        parent: u64,
        name: &[u8],
        mode: u32,
        uid: u32,
        gid: u32,
    ) -> Result<u64> {
        self.add_inode(parent, name, NewKind::Dir, mode, uid, gid)
    }

    /// Create a symbolic link `name` in `parent` pointing at `target`,
    /// stored inline. As [`Filesystem::create`]; a target that is empty
    /// or does not fit inline in one sector is refused.
    pub fn symlink(
        &mut self,
        parent: u64,
        name: &[u8],
        target: &[u8],
        uid: u32,
        gid: u32,
    ) -> Result<u64> {
        self.add_inode(parent, name, NewKind::Symlink(target), 0o777, uid, gid)
    }

    /// Add the name `name` in `parent` for the existing inode `ino`: a
    /// hard link. A directory cannot be linked.
    ///
    /// # Errors
    ///
    /// As [`Filesystem::create`], and [`Error::NotAFile`] for a
    /// directory.
    pub fn link(&mut self, ino: u64, parent: u64, name: &[u8]) -> Result<()> {
        if self.writable.is_none() && self.subvolume_writes.is_some() {
            return self.writing_subvolume(|fs| fs.link(ino, parent, name));
        }
        self.require_writable()?;
        let root = self.written_tree();
        let dir = self.writable_parent(parent, name)?;
        let target = self.read_inode(ino)?;
        if target.is_dir() {
            return Err(Error::NotAFile);
        }
        let generation = self.next_generation()?;
        let now = now();
        let index = self.next_dir_index(parent)?;

        let mut edits = Vec::new();
        // The inode: one more link, changed now.
        let mut raw = self.raw_inode(ino)?;
        let nlink = le32(&raw, io::NLINK);
        if nlink >= u32::from(u16::MAX) {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino} already has {nlink} links, the most Btrfs allows"
            )));
        }
        raw[io::NLINK..io::NLINK + 4].copy_from_slice(&(nlink + 1).to_le_bytes());
        touch(&mut raw, generation, now, &[io::CTIME]);
        edits.push(put(ino, INODE_ITEM_KEY, 0, raw));
        // Its reference back to this parent, joining any it has there,
        // or an extended reference once that is full.
        let ref_key = key(ino, INODE_REF_KEY, parent);
        let mut refs = self.item_bytes(ref_key)?.unwrap_or_default();
        refs.extend(inode_ref(index, name));
        let (ref_key, refs) = if refs.len() > self.max_item_size() {
            let ext_key = key(ino, INODE_EXTREF_KEY, extref_hash(parent, name));
            let held = self.item_bytes(ext_key)?;
            (ext_key, self.extref_with(ino, parent, index, name, held)?)
        } else {
            (ref_key, refs)
        };
        edits.push(ItemEdit::Put(OwnedItem {
            key: ref_key,
            data: refs,
        }));
        self.entry_edits(
            &mut edits,
            &dir,
            name,
            ino,
            file_type(&target),
            index,
            generation,
            now,
        )?;
        self.commit_edits_in(root, ino, edits, generation, now)
    }

    /// Remove the name `name` from directory `parent`. When it was the
    /// inode's last name, the inode goes too, with every item it owns.
    ///
    /// # Errors
    ///
    /// As [`Filesystem::create`]; [`Error::NotFound`] when there is no
    /// such name, [`Error::NotAFile`] for a directory (use
    /// [`Filesystem::rmdir`]), and [`Error::UnsupportedFeature`] for the
    /// last name of a file whose data extents cannot be released here: one
    /// a snapshot may share, as truncate refuses. Otherwise the last name
    /// takes the file's data with it, in the same transaction: each extent,
    /// its back reference and its checksums, or for an extent a reflink
    /// shares, the file's reference alone (#262).
    pub fn unlink(&mut self, parent: u64, name: &[u8]) -> Result<()> {
        self.remove_name(parent, name, false)
    }

    /// Remove the empty directory `name` from `parent`.
    ///
    /// # Errors
    ///
    /// As [`Filesystem::unlink`], with [`Error::NotADirectory`] for
    /// anything but a directory and [`Error::UnsupportedFeature`] for one
    /// that is not empty.
    pub fn rmdir(&mut self, parent: u64, name: &[u8]) -> Result<()> {
        self.remove_name(parent, name, true)
    }

    fn remove_name(&mut self, parent: u64, name: &[u8], want_dir: bool) -> Result<()> {
        if self.writable.is_none() && self.subvolume_writes.is_some() {
            return self.writing_subvolume(|fs| fs.remove_name(parent, name, want_dir));
        }
        self.require_writable()?;
        let root = self.written_tree();
        check_name(name)?;
        let dir = self.read_inode(parent)?;
        if !dir.is_dir() {
            return Err(Error::NotADirectory);
        }
        let child = self.named_inode(parent, name)?;
        match (want_dir, child.is_dir()) {
            (false, true) => return Err(Error::NotAFile),
            (true, false) => return Err(Error::NotADirectory),
            _ => {}
        }
        if want_dir {
            self.refuse_non_empty(&child, name)?;
        }
        let generation = self.next_generation()?;
        let now = now();
        let mut p = Pending::default();
        self.drop_entry(&mut p, parent, name, child.ino)?;
        p.touch(parent, &[io::CTIME, io::MTIME]);
        let (releases, unrefs) = self.drop_link(&mut p, &child, name)?;
        let edits = p.into_edits(self, generation, now)?;
        if releases.is_empty() && unrefs.is_empty() {
            return self.commit_edits_in(root, child.ino, edits, generation, now);
        }
        // The file's data goes with its last name: each extent, its back
        // reference, its checksums and its block group's count, in the
        // same transaction as the names (#262).
        let released: Vec<(u64, u64)> = releases
            .iter()
            .map(|r| (r.old, r.old + r.old_len))
            .collect();
        let write = DataWrite {
            root,
            ino: child.ino,
            moves: Vec::new(),
            adds: Vec::new(),
            time: now,
            root_flags: None,
            default_subvol: None,
            edits,
            csum_edits: if released.is_empty() {
                Vec::new()
            } else {
                self.csum_edits(&released, &[], false)?
            },
            releases,
            unrefs,
            ..Default::default()
        };
        self.commit_write(write, generation)
    }

    /// Move the name `old_name` in `old_parent` to `new_name` in
    /// `new_parent`, as one committed transaction. A name already at the
    /// destination is replaced, as POSIX `rename` does: a file by a file,
    /// an empty directory by a directory, and the replaced inode loses
    /// that name (and goes, with its last one).
    ///
    /// Renaming a name onto another name of the same inode does nothing,
    /// as POSIX says.
    ///
    /// # Errors
    ///
    /// As [`Filesystem::unlink`]; [`Error::NotFound`] when there is no
    /// `old_name`, [`Error::NotADirectory`] when a directory would
    /// replace something else, [`Error::NotAFile`] when something else
    /// would replace a directory, and [`Error::UnsupportedFeature`] for a
    /// directory moved into itself or below itself, a replaced directory
    /// that is not empty, and a replaced file whose data references cannot
    /// be released, as unlink refuses. A replaced file's
    /// last name otherwise takes its data with it, in the same
    /// transaction. Nothing is written unless everything is.
    pub fn rename(
        &mut self,
        old_parent: u64,
        old_name: &[u8],
        new_parent: u64,
        new_name: &[u8],
    ) -> Result<()> {
        if self.writable.is_none() && self.subvolume_writes.is_some() {
            return self
                .writing_subvolume(|fs| fs.rename(old_parent, old_name, new_parent, new_name));
        }
        self.require_writable()?;
        let root = self.written_tree();
        check_name(old_name)?;
        check_name(new_name)?;
        for d in [old_parent, new_parent] {
            if !self.read_inode(d)?.is_dir() {
                return Err(Error::NotADirectory);
            }
        }
        let child = self.named_inode(old_parent, old_name)?;
        if old_parent == new_parent && old_name == new_name {
            return Ok(());
        }
        if child.is_dir() && old_parent != new_parent && self.is_within(new_parent, child.ino)? {
            return Err(Error::UnsupportedFeature(format!(
                "directory {:?} cannot be moved into itself or below itself",
                String::from_utf8_lossy(old_name)
            )));
        }
        let generation = self.next_generation()?;
        let now = now();
        let mut p = Pending::default();

        // A name at the destination is replaced, and a file whose last name
        // that is gives its data back in the same transaction, as unlink
        // does (#262).
        let mut replaced: Option<(u64, Vec<DataRelease>, Vec<DataRelease>)> = None;
        match self.named_inode(new_parent, new_name) {
            Ok(target) if target.ino == child.ino => return Ok(()),
            Ok(target) => {
                match (child.is_dir(), target.is_dir()) {
                    (true, false) => return Err(Error::NotADirectory),
                    (false, true) => return Err(Error::NotAFile),
                    (true, true) => self.refuse_non_empty(&target, new_name)?,
                    (false, false) => {}
                }
                self.drop_entry(&mut p, new_parent, new_name, target.ino)?;
                let (releases, unrefs) = self.drop_link(&mut p, &target, new_name)?;
                if !releases.is_empty() || !unrefs.is_empty() {
                    replaced = Some((target.ino, releases, unrefs));
                }
            }
            Err(Error::NotFound) => {}
            Err(e) => return Err(e),
        }

        self.drop_entry(&mut p, old_parent, old_name, child.ino)?;
        let index = self.next_dir_index(new_parent)?;
        self.add_entry(
            &mut p,
            new_parent,
            new_name,
            child.ino,
            file_type(&child),
            index,
            generation,
        )?;
        p.touch(old_parent, &[io::CTIME, io::MTIME]);
        p.touch(new_parent, &[io::CTIME, io::MTIME]);
        p.touch(child.ino, &[io::CTIME]);
        let edits = p.into_edits(self, generation, now)?;
        let Some((ino, releases, unrefs)) = replaced else {
            return self.commit_edits_in(root, child.ino, edits, generation, now);
        };
        let released: Vec<(u64, u64)> = releases
            .iter()
            .map(|r| (r.old, r.old + r.old_len))
            .collect();
        let write = DataWrite {
            root,
            ino,
            moves: Vec::new(),
            adds: Vec::new(),
            time: now,
            root_flags: None,
            default_subvol: None,
            edits,
            csum_edits: if released.is_empty() {
                Vec::new()
            } else {
                self.csum_edits(&released, &[], false)?
            },
            releases,
            unrefs,
            ..Default::default()
        };
        self.commit_write(write, generation)
    }

    /// The inode `name` in `dir` names, refusing a subvolume.
    fn named_inode(&self, dir: u64, name: &[u8]) -> Result<Inode> {
        let entry = self.lookup_entry(dir, name)?;
        if !entry.is_inode() {
            return Err(Error::UnsupportedFeature(format!(
                "{:?} is subvolume {}, and a subvolume's name is not changed here",
                String::from_utf8_lossy(name),
                entry.ino
            )));
        }
        self.read_inode(entry.ino)
    }

    /// Refuse a directory that holds any entry.
    fn refuse_non_empty(&self, dir: &Inode, name: &[u8]) -> Result<()> {
        let ino = dir.ino;
        let has_entries = self
            .last_key_at_or_before(&key(ino, DIR_INDEX_KEY, u64::MAX))?
            .is_some_and(|k| k.objectid == ino && k.key_type == DIR_INDEX_KEY);
        if dir.size != 0 || has_entries {
            return Err(Error::UnsupportedFeature(format!(
                "directory {:?} is not empty",
                String::from_utf8_lossy(name)
            )));
        }
        Ok(())
    }

    /// Whether directory `dir` is `ancestor` or lies below it, walking
    /// up through each directory's one `INODE_REF` to the top.
    pub(crate) fn is_within(&self, dir: u64, ancestor: u64) -> Result<bool> {
        let mut at = dir;
        // A tree deeper than this is a loop, not a directory hierarchy.
        for _ in 0..65_536 {
            if at == ancestor {
                return Ok(true);
            }
            let parent = self
                .items_of(at)?
                .into_iter()
                .find(|(k, _)| k.key_type == INODE_REF_KEY)
                .map(|(k, _)| k.offset)
                .ok_or_else(|| {
                    Error::UnsupportedFeature(format!(
                        "directory {at} has no reference to its parent"
                    ))
                })?;
            if parent == at {
                return Ok(false);
            }
            at = parent;
        }
        Err(Error::UnsupportedFeature(format!(
            "directory {dir}'s parents do not reach the top"
        )))
    }

    /// Remove `name`'s two entries from `parent` and `ino`'s reference
    /// to it, and shrink `parent`'s size by the name.
    fn drop_entry(&self, p: &mut Pending, parent: u64, name: &[u8], ino: u64) -> Result<()> {
        // The child's reference to this parent loses the name, and gives
        // up the index the parent filed it under.
        let ref_key = key(ino, INODE_REF_KEY, parent);
        let held = p.get(self, ref_key)?;
        let index = match held.as_deref().and_then(|refs| without_ref(refs, name)) {
            Some((index, rest)) => {
                p.set(ref_key, non_empty(rest));
                index
            }
            // A name past what the `INODE_REF` item holds lives in an
            // extended reference, filed under a hash of the parent and
            // the name (#424).
            None => {
                let ext_key = key(ino, INODE_EXTREF_KEY, extref_hash(parent, name));
                let (index, rest) = p
                    .get(self, ext_key)?
                    .and_then(|refs| without_extref(&refs, parent, name))
                    .ok_or_else(|| {
                        Error::UnsupportedFeature(format!(
                            "inode {ino} holds no reference to {:?} from directory {parent}, \
                             in a reference item or an extended reference",
                            String::from_utf8_lossy(name)
                        ))
                    })?;
                p.set(ext_key, non_empty(rest));
                index
            }
        };

        // The parent's two entries.
        let hash_key = key(parent, DIR_ITEM_KEY, dir::name_hash(name));
        let by_hash = p.get(self, hash_key)?.ok_or(Error::NotFound)?;
        let rest = without_dir_record(&by_hash, name).ok_or(Error::NotFound)?;
        p.set(hash_key, non_empty(rest));
        let index_key = key(parent, DIR_INDEX_KEY, index);
        if p.get(self, index_key)?.is_none() {
            return Err(Error::UnsupportedFeature(format!(
                "directory {parent} has no index entry {index} for {:?}, so its two indexes \
                 already disagree",
                String::from_utf8_lossy(name)
            )));
        }
        p.set(index_key, None);
        p.grow_dir(self, parent, -(2 * name.len() as i64))
    }

    /// Add `name` for `ino` in `parent` under `index`: its reference, the
    /// parent's two entries, and the parent's size.
    #[allow(clippy::too_many_arguments)]
    fn add_entry(
        &self,
        p: &mut Pending,
        parent: u64,
        name: &[u8],
        ino: u64,
        ft: u8,
        index: u64,
        generation: u64,
    ) -> Result<()> {
        let ref_key = key(ino, INODE_REF_KEY, parent);
        let mut refs = p.get(self, ref_key)?.unwrap_or_default();
        refs.extend(inode_ref(index, name));
        if refs.len() > self.max_item_size() {
            let ext_key = key(ino, INODE_EXTREF_KEY, extref_hash(parent, name));
            let held = p.get(self, ext_key)?;
            let refs = self.extref_with(ino, parent, index, name, held)?;
            p.set(ext_key, Some(refs));
        } else {
            p.set(ref_key, Some(refs));
        }

        let entry = dir_entry(ino, generation, ft, name);
        let hash_key = key(parent, DIR_ITEM_KEY, dir::name_hash(name));
        let mut by_hash = p.get(self, hash_key)?.unwrap_or_default();
        by_hash.extend_from_slice(&entry);
        if by_hash.len() > self.max_item_size() {
            return Err(Error::UnsupportedFeature(format!(
                "directory {parent}'s names sharing the hash of {:?} would outgrow a leaf",
                String::from_utf8_lossy(name)
            )));
        }
        p.set(hash_key, Some(by_hash));
        p.set(key(parent, DIR_INDEX_KEY, index), Some(entry));
        p.grow_dir(self, parent, 2 * name.len() as i64)
    }

    /// `inode` has lost one name: one link fewer, or — with its last
    /// name gone — the inode and every item it owns deleted. Returns the
    /// data extents that go with it, for the caller's transaction to
    /// release, and those a reflink shares, of which it drops one
    /// reference (#262); one a snapshot may share is refused, as truncate
    /// refuses it.
    fn drop_link(
        &self,
        p: &mut Pending,
        inode: &Inode,
        name: &[u8],
    ) -> Result<(Vec<DataRelease>, Vec<DataRelease>)> {
        let ino = inode.ino;
        crate::verity::refuse_mutation(ino, inode.flags)?;
        // A directory has one link however many names it has had.
        let nlink = if inode.is_dir() { 1 } else { inode.nlink };
        if nlink > 1 {
            let mut raw = p
                .get(self, key(ino, INODE_ITEM_KEY, 0))?
                .ok_or(Error::NotFound)?;
            raw[io::NLINK..io::NLINK + 4].copy_from_slice(&(nlink - 1).to_le_bytes());
            p.set(key(ino, INODE_ITEM_KEY, 0), Some(raw));
            p.touch(ino, &[io::CTIME]);
            return Ok((Vec::new(), Vec::new()));
        }
        let mut releases = Vec::new();
        let mut unrefs = Vec::new();
        for (k, data) in self.items_of(ino)? {
            match k.key_type {
                // A reference already emptied by this change.
                INODE_REF_KEY | INODE_EXTREF_KEY if p.get(self, k)?.is_none() => {}
                INODE_ITEM_KEY | dir::XATTR_ITEM_KEY => p.remove(self, k)?,
                EXTENT_DATA_KEY if holds_no_extent(&data) => p.remove(self, k)?,
                // The whole file goes: cut to nothing, as truncate cuts, so
                // its extent is released and the item deleted.
                EXTENT_DATA_KEY => {
                    self.shrink_item(ino, 0, 0, &k, &data, &mut releases, &mut unrefs)
                        .map_err(|e| match e {
                            Error::UnsupportedFeature(why) => Error::UnsupportedFeature(format!(
                                "{:?} is the last name of inode {ino}, and its data cannot \
                                 be released: {why}",
                                String::from_utf8_lossy(name)
                            )),
                            other => other,
                        })?;
                    p.remove(self, k)?;
                }
                other => {
                    return Err(Error::UnsupportedFeature(format!(
                        "inode {ino} owns an item of type {other} at {}, which removing it \
                         does not handle",
                        k.offset
                    )))
                }
            }
        }
        Ok((releases, unrefs))
    }

    /// Every fs tree item under `ino`, in key order.
    pub(crate) fn items_of(&self, ino: u64) -> Result<Vec<(DiskKey, Vec<u8>)>> {
        let reader = self.pool_reader();
        let tree = reader.tree();
        let mut out = Vec::new();
        tree.for_each_from(
            self.fs_tree_root,
            &key(ino, 0, 0),
            &mut |k: &DiskKey, d: &[u8]| {
                if k.objectid != ino {
                    return Ok(false);
                }
                out.push((*k, d.to_vec()));
                Ok(true)
            },
        )?;
        Ok(out)
    }

    /// The new inode's items, its name in `parent`, and the commit.
    fn add_inode(
        &mut self,
        parent: u64,
        name: &[u8],
        kind: NewKind,
        mode: u32,
        uid: u32,
        gid: u32,
    ) -> Result<u64> {
        match self.subvolume_writes.as_ref().map(|w| w.id) {
            Some(id) => {
                self.writing_subvolume(|fs| fs.add_inode_in(id, parent, name, kind, mode, uid, gid))
            }
            None => {
                self.require_writable_top_level()?;
                self.add_inode_in(objectid::FS_TREE, parent, name, kind, mode, uid, gid)
            }
        }
    }

    /// [`Filesystem::add_inode`] in the tree `root`, which this handle
    /// reads.
    #[allow(clippy::too_many_arguments)]
    fn add_inode_in(
        &mut self,
        root: u64,
        parent: u64,
        name: &[u8],
        kind: NewKind,
        mode: u32,
        uid: u32,
        gid: u32,
    ) -> Result<u64> {
        let dir = self.writable_parent(parent, name)?;
        if let NewKind::Symlink(target) = kind {
            let limit = (self.sb.sectorsize as usize - 1).min(self.max_item_size() - INLINE_HEADER);
            if target.is_empty() || target.len() > limit {
                return Err(Error::UnsupportedFeature(format!(
                    "a symbolic link's target of {} bytes: it must be 1 to {limit} bytes to be \
                     stored inline, and a symbolic link is never stored any other way",
                    target.len()
                )));
            }
        }
        let generation = self.next_generation()?;
        let now = now();
        let ino = self.next_objectid()?;
        let index = self.next_dir_index(parent)?;

        let (type_bits, ft, size) = match kind {
            NewKind::File => (S_IFREG, ftype::REG_FILE, 0),
            NewKind::Dir => (S_IFDIR, ftype::DIR, 0),
            NewKind::Symlink(t) => (S_IFLNK, ftype::SYMLINK, t.len() as u64),
        };
        // What a new inode takes from its directory: copy-on-write or
        // not, and the compression preference. A regular file that is
        // nodatacow is nodatasum too, since an extent overwritten in
        // place cannot keep a checksum.
        let mut flags = dir.flags & (INODE_NODATACOW | INODE_COMPRESS | INODE_NOCOMPRESS);
        match kind {
            NewKind::File if flags & INODE_NODATACOW != 0 => flags |= INODE_NODATASUM,
            NewKind::Symlink(_) => flags = 0,
            _ => {}
        }
        let raw = new_inode(NewInode {
            generation,
            size,
            mode: type_bits | (mode & 0o7777),
            uid,
            gid,
            flags,
            now,
        });

        let mut edits = vec![
            put(ino, INODE_ITEM_KEY, 0, raw),
            put(ino, INODE_REF_KEY, parent, inode_ref(index, name)),
        ];
        if let NewKind::Symlink(target) = kind {
            edits.push(put(
                ino,
                EXTENT_DATA_KEY,
                0,
                inline_extent(generation, target),
            ));
        }
        self.entry_edits(&mut edits, &dir, name, ino, ft, index, generation, now)?;
        self.commit_edits_in(root, ino, edits, generation, now)?;
        Ok(ino)
    }

    /// The parent's two entries for `name` and its own updated inode.
    #[allow(clippy::too_many_arguments)]
    fn entry_edits(
        &self,
        edits: &mut Vec<ItemEdit>,
        dir: &Inode,
        name: &[u8],
        child: u64,
        ft: u8,
        index: u64,
        generation: u64,
        now: (u64, u32),
    ) -> Result<()> {
        let parent = dir.ino;
        let entry = dir_entry(child, generation, ft, name);
        // A name whose hash another name already has joins that item.
        let hash_key = key(parent, DIR_ITEM_KEY, dir::name_hash(name));
        let mut by_hash = self.item_bytes(hash_key)?.unwrap_or_default();
        by_hash.extend_from_slice(&entry);
        if by_hash.len() > self.max_item_size() {
            return Err(Error::UnsupportedFeature(format!(
                "directory {parent}'s names sharing the hash of {:?} would outgrow a leaf",
                String::from_utf8_lossy(name)
            )));
        }
        edits.push(ItemEdit::Put(OwnedItem {
            key: hash_key,
            data: by_hash,
        }));
        edits.push(put(parent, DIR_INDEX_KEY, index, entry));

        // The directory's size counts each name once per entry.
        let mut raw = self.raw_inode(parent)?;
        let size = le64(&raw, io::SIZE) + 2 * name.len() as u64;
        raw[io::SIZE..io::SIZE + 8].copy_from_slice(&size.to_le_bytes());
        touch(&mut raw, generation, now, &[io::CTIME, io::MTIME]);
        edits.push(put(parent, INODE_ITEM_KEY, 0, raw));
        Ok(())
    }

    /// Plan, render and commit `edits` to the fs tree as one transaction,
    /// then reopen the mount on the generation just written.
    pub(crate) fn commit_edits(
        &mut self,
        ino: u64,
        edits: Vec<ItemEdit>,
        generation: u64,
        now: (u64, u32),
    ) -> Result<()> {
        self.commit_edits_in(objectid::FS_TREE, ino, edits, generation, now)
    }

    /// [`Filesystem::commit_edits`] to the tree `root`, which this handle
    /// reads (#517).
    pub(crate) fn commit_edits_in(
        &mut self,
        root: u64,
        ino: u64,
        edits: Vec<ItemEdit>,
        generation: u64,
        now: (u64, u32),
    ) -> Result<()> {
        let write = DataWrite {
            root,
            ino,
            moves: Vec::new(),
            adds: Vec::new(),
            time: now,
            root_flags: None,
            default_subvol: None,
            edits,
            csum_edits: Vec::new(),
            releases: Vec::new(),
            unrefs: Vec::new(),
            ..Default::default()
        };
        self.commit_write(write, generation)
    }

    /// [`Filesystem::commit_edits`] for a change that also edits the
    /// checksum tree or releases data extents of `write.ino`: every leaf
    /// an edit lands in is dirty, and `bytes_used` gives back what each
    /// released extent held.
    pub(crate) fn commit_write(&mut self, write: DataWrite, generation: u64) -> Result<()> {
        self.commit_write_with(write, generation, false)
    }

    /// [`Filesystem::commit_write`], emptying the superblock's log in the
    /// same commit when `clear_log` is set (#266). A change that edits no
    /// item still commits, rewriting the root tree's root, so that a log
    /// holding nothing to fold in is cleared all the same.
    pub(crate) fn commit_write_with(
        &mut self,
        write: DataWrite,
        generation: u64,
        clear_log: bool,
    ) -> Result<()> {
        self.commit_dirty_with(&[], write, generation, clear_log)
    }

    /// [`Filesystem::commit_write_with`], with the tree blocks `extra`
    /// dirty as well: each is rewritten, with its path to its tree's root,
    /// whether or not an edit lands in it (#578).
    pub(crate) fn commit_dirty_with(
        &mut self,
        extra: &[u64],
        write: DataWrite,
        generation: u64,
        clear_log: bool,
    ) -> Result<()> {
        let mut dirty: Vec<u64> = {
            let reader = self.pool_reader();
            let tree = reader.tree();
            let mut leaves = std::collections::BTreeSet::new();
            for edit in &write.edits {
                leaves.insert(tree.descend(self.fs_tree_root, &edit.key())?.header.bytenr);
            }
            if !write.csum_edits.is_empty() {
                let root = self.tree_root(crate::csum::CSUM_TREE_OBJECTID)?;
                for edit in &write.csum_edits {
                    leaves.insert(tree.descend(root, &edit.key())?.header.bytenr);
                }
            }
            for (t, edit) in &write.tree_edits {
                leaves.insert(
                    tree.descend(self.edit_root(*t)?, &edit.key())?
                        .header
                        .bytenr,
                );
            }
            leaves.extend(extra);
            leaves.into_iter().collect()
        };
        if dirty.is_empty() && write.records.is_empty() {
            dirty.push(self.sb.root);
        }
        let plan = self.plan_transaction_closed_with(&dirty, &write, PLAN_ROUNDS)?;
        let blocks = self.render_plan_with(&plan, &write, generation)?;
        let root = self.planned_root(&plan).ok_or_else(|| {
            Error::UnsupportedFeature("the change's plan does not move the root tree".into())
        })?;
        // Each extent given up, once, however many items named it.
        let released: i128 = write
            .released_extents()
            .iter()
            .map(|&(_, len, _)| i128::from(len))
            .sum();
        let added: i128 = write.adds.iter().map(|a| i128::from(a.disk_len)).sum();
        let delta = plan.usage_delta(u64::from(self.sb.nodesize)) - released
            + added
            + write.records_usage_delta();
        let bytes_used = match delta {
            0 => None,
            d => Some(
                u64::try_from(i128::from(self.sb.bytes_used) + d).map_err(|_| {
                    Error::UnsupportedFeature(format!(
                        "the superblock's {} bytes used cannot move by {d}",
                        self.sb.bytes_used
                    ))
                })?,
            ),
        };
        // No `ROOT_ITEM` names the chunk tree: a change that moves its
        // root, as copying it out of a system group does (#816), has to say
        // so in the superblock.
        let chunk_root = self.planned_chunk_root(&plan);
        let commit = Commit {
            generation,
            root,
            bytes_used,
            chunk_root,
            chunk_root_generation: chunk_root.map(|_| generation),
            invalidate_free_space_tree: false,
            ..Default::default()
        };
        // The data, to every mirror, before any tree block: until the commit
        // lands nothing names a new extent, and a preallocated one still
        // reads as zeros.
        for (at, bytes) in &write.contents {
            self.mirror_spans(*at, bytes.len())?;
        }
        for (at, bytes) in &write.contents {
            self.write_logical_all_mirrors(*at, bytes)?;
        }
        if clear_log {
            self.commit_clearing_log(&blocks, &commit)?;
        } else {
            self.commit(&blocks, &commit)?;
        }
        // Every member of a pool, as the copy-on-write write reopens it
        // (#298): `mount_rw` opens one device and refuses a pool (#336).
        *self = self.remount_rw()?;
        Ok(())
    }

    /// The devices this handle writes through, its own or those a
    /// subvolume handle holds aside, held for the subvolume `id` (#517).
    pub(crate) fn writes_for_subvolume(&self, id: u64) -> Option<SubvolumeWrites> {
        let (writable, writable_pool) = match (&self.writable, &self.subvolume_writes) {
            (Some(device), _) => (Arc::clone(device), self.writable_pool.clone()),
            (None, Some(w)) => (Arc::clone(&w.writable), w.writable_pool.clone()),
            (None, None) => return None,
        };
        Some(SubvolumeWrites {
            id,
            writable,
            writable_pool,
        })
    }

    /// The tree a write through this handle commits to: the subvolume a
    /// subvolume handle holds the devices for, or the top level (#445).
    pub(crate) fn written_tree(&self) -> u64 {
        self.subvolume_writes
            .as_ref()
            .map_or(objectid::FS_TREE, |w| w.id)
    }

    /// Run `write`, a change committed against this subvolume handle's own
    /// tree, with the handle's devices in place (#517).
    ///
    /// A commit reopens the mount, which opens the top level, so whatever
    /// `write` leaves behind is turned back into this subvolume's handle
    /// on the generation it reached, read-only to everything else again.
    pub(crate) fn writing_subvolume<R>(
        &mut self,
        write: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        let held = self.subvolume_writes.clone().ok_or(Error::ReadOnly)?;
        // A stale handle is refused first: its root tree is the one another
        // handle's commit replaced, so the flags read below would come from
        // blocks that may already be reused, and refuse with NotFound rather
        // than ESTALE (#599).
        self.refuse_stale()?;
        // A read-only subvolume -- a snapshot taken with `-r` among them --
        // takes no write, as the kernel refuses one with EROFS (#267).
        if self.subvolume_is_read_only(held.id)? {
            return Err(Error::ReadOnly);
        }
        self.writable = Some(Arc::clone(&held.writable));
        self.writable_pool = held.writable_pool.clone();
        let out = write(self);
        let reopened = self.tree_root(held.id).and_then(|root| self.reroot(root));
        match reopened {
            Ok(mut fs) => {
                fs.subvolume_writes = Some(held);
                *self = fs;
            }
            Err(e) => {
                // Read-only again whatever happened: the handle must never
                // be left writing the top level.
                self.writable = None;
                self.writable_pool = BTreeMap::new();
                self.subvolume_writes = Some(held);
                out?;
                return Err(e);
            }
        }
        out
    }

    /// Refuse a read-only mount, and a handle another handle of the volume
    /// has committed past (#715).
    ///
    /// Every write starts here, before it reads anything. A stale handle's
    /// root tree is the one that other commit replaced, so its blocks may
    /// already be reused, and a read through them fails with an error that
    /// says nothing of the cause. The check in the commit stays, as the
    /// last word on what reaches the disk.
    pub(crate) fn require_writable(&self) -> Result<()> {
        if self.writable.is_none() {
            return Err(Error::ReadOnly);
        }
        self.refuse_stale()
    }

    /// Refuse a write through a stale handle, leaving a read-only handle to
    /// be refused by the write itself. For a caller that has to read before
    /// it can start the write, such as the C ABI resolving a path (#715).
    /// Only the C ABI calls it, so it is built with the `ffi` feature (#981).
    #[cfg(feature = "ffi")]
    pub(crate) fn refuse_stale_write(&self) -> Result<()> {
        if self.writable.is_none() && self.subvolume_writes.is_none() {
            return Ok(());
        }
        self.refuse_stale()
    }

    /// Refuse a read-only mount, and one whose tree is not tree 5.
    pub(crate) fn require_writable_top_level(&self) -> Result<()> {
        self.require_writable()?;
        let top = self.tree_root(objectid::FS_TREE)?;
        if top != self.fs_tree_root {
            return Err(Error::UnsupportedFeature(
                "this mount reads a subvolume other than the top level, and only the top \
                 level is written"
                    .into(),
            ));
        }
        Ok(())
    }

    /// `parent`, checked to be a directory with no entry `name`, and
    /// `name` checked to be one a directory can hold.
    pub(crate) fn writable_parent(&self, parent: u64, name: &[u8]) -> Result<Inode> {
        check_name(name)?;
        let dir = self.read_inode(parent)?;
        if !dir.is_dir() {
            return Err(Error::NotADirectory);
        }
        match self.lookup_entry(parent, name) {
            Ok(_) => Err(Error::UnsupportedFeature(format!(
                "{:?} already exists in directory {parent}",
                String::from_utf8_lossy(name)
            ))),
            Err(Error::NotFound) => Ok(dir),
            Err(e) => Err(e),
        }
    }

    /// The transaction id the change commits as.
    pub(crate) fn next_generation(&self) -> Result<u64> {
        self.sb
            .generation
            .checked_add(1)
            .ok_or_else(|| Error::UnsupportedFeature("the generation counter is exhausted".into()))
    }

    /// One past the highest inode number in the tree.
    fn next_objectid(&self) -> Result<u64> {
        let last = self.last_key_at_or_before(&key(LAST_FREE_OBJECTID, u8::MAX, u64::MAX))?;
        let highest = last.map_or(FIRST_FREE_OBJECTID, |k| k.objectid.max(FIRST_FREE_OBJECTID));
        if highest >= LAST_FREE_OBJECTID {
            return Err(Error::UnsupportedFeature(
                "the tree has no inode numbers left".into(),
            ));
        }
        Ok(highest + 1)
    }

    /// One past the highest `DIR_INDEX` in `dir`, or the first index.
    pub(crate) fn next_dir_index(&self, dir: u64) -> Result<u64> {
        let last = self.last_key_at_or_before(&key(dir, DIR_INDEX_KEY, u64::MAX))?;
        Ok(match last {
            Some(k) if k.objectid == dir && k.key_type == DIR_INDEX_KEY => k
                .offset
                .checked_add(1)
                .ok_or_else(|| {
                    Error::UnsupportedFeature(format!("directory {dir} has no indexes left"))
                })?
                .max(FIRST_DIR_INDEX),
            _ => FIRST_DIR_INDEX,
        })
    }

    /// The greatest key in the fs tree not after `target`.
    fn last_key_at_or_before(&self, target: &DiskKey) -> Result<Option<DiskKey>> {
        let reader = self.pool_reader();
        let tree = reader.tree();
        let leaf = tree.descend(self.fs_tree_root, target)?;
        let order = |k: &DiskKey| (k.objectid, k.key_type, k.offset);
        Ok(leaf
            .body
            .items()
            .unwrap_or(&[])
            .iter()
            .map(|i| i.key)
            .filter(|k| order(k) <= order(target))
            .max_by_key(order))
    }

    /// An fs tree item's bytes, if there is one under `key`.
    pub(crate) fn item_bytes(&self, key: DiskKey) -> Result<Option<Vec<u8>>> {
        let reader = self.pool_reader();
        let tree = reader.tree();
        Ok(tree.search(self.fs_tree_root, &key)?.map(|i| i.data))
    }

    /// An inode item's bytes, as stored.
    pub(crate) fn raw_inode(&self, ino: u64) -> Result<Vec<u8>> {
        let raw = self
            .item_bytes(key(ino, INODE_ITEM_KEY, 0))?
            .ok_or(Error::NotFound)?;
        if raw.len() < INODE_ITEM_SIZE {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}'s item is {} bytes, shorter than an inode",
                raw.len()
            )));
        }
        Ok(raw)
    }

    /// The most one item can hold: a leaf's space less its header and
    /// one item header.
    pub(crate) fn max_item_size(&self) -> usize {
        self.sb.nodesize as usize - LEAF_HEADER - ITEM_HEADER
    }

    /// The `INODE_EXTREF` item filing `name` in `parent` under `index`,
    /// for a link whose `INODE_REF` item for that parent is full: `held`,
    /// what the item under the hash of the parent and the name holds
    /// already, with the record appended. The kernel files such a name
    /// the same way on a volume with the `EXTENDED_IREF` feature, and
    /// refuses it on one without (#425).
    fn extref_with(
        &self,
        ino: u64,
        parent: u64,
        index: u64,
        name: &[u8],
        held: Option<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        if self.sb.incompat_flags & EXTENDED_IREF == 0 {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}'s references from directory {parent} would outgrow a leaf, and \
                 the volume has no extended references (EXTENDED_IREF) to hold more"
            )));
        }
        let mut refs = held.unwrap_or_default();
        refs.extend(inode_extref(parent, index, name));
        if refs.len() > self.max_item_size() {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}'s extended references sharing the hash of {:?} in directory \
                 {parent} would outgrow a leaf",
                String::from_utf8_lossy(name)
            )));
        }
        Ok(refs)
    }
}

/// A leaf's header, and the header of each item in it.
const LEAF_HEADER: usize = 101;
const ITEM_HEADER: usize = 25;

/// The header of an inline `EXTENT_DATA` item, before its data.
const INLINE_HEADER: usize = 21;

/// Whether `name` is one a directory can hold: 1 to 255 bytes, neither
/// `.` nor `..`, with no `/` and no NUL.
pub fn is_valid_name(name: &[u8]) -> bool {
    check_name(name).is_ok()
}

/// Refuse a name no directory may hold.
fn check_name(name: &[u8]) -> Result<()> {
    if name.is_empty()
        || name.len() > MAX_NAME_LEN
        || name == b"."
        || name == b".."
        || name.contains(&b'/')
        || name.contains(&0)
    {
        return Err(Error::UnsupportedFeature(format!(
            "{:?} is not a name a directory can hold: 1 to {MAX_NAME_LEN} bytes, neither `.` \
             nor `..`, with no `/` and no NUL",
            String::from_utf8_lossy(name)
        )));
    }
    Ok(())
}

/// The directory-entry type of an existing inode.
pub(crate) fn file_type(inode: &Inode) -> u8 {
    match inode.mode & S_IFMT {
        S_IFREG => ftype::REG_FILE,
        S_IFDIR => ftype::DIR,
        S_IFLNK => ftype::SYMLINK,
        0o020_000 => ftype::CHRDEV,
        0o060_000 => ftype::BLKDEV,
        0o010_000 => ftype::FIFO,
        0o140_000 => ftype::SOCK,
        _ => ftype::UNKNOWN,
    }
}

fn key(objectid: u64, key_type: u8, offset: u64) -> DiskKey {
    DiskKey {
        objectid,
        key_type,
        offset,
    }
}

fn put(objectid: u64, key_type: u8, offset: u64, data: Vec<u8>) -> ItemEdit {
    ItemEdit::Put(OwnedItem {
        key: key(objectid, key_type, offset),
        data,
    })
}

pub(crate) fn now() -> (u64, u32) {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (d.as_secs(), d.subsec_nanos())
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("8 bytes"))
}

fn put_time(b: &mut [u8], at: usize, t: (u64, u32)) {
    b[at..at + 8].copy_from_slice(&t.0.to_le_bytes());
    b[at + 8..at + 12].copy_from_slice(&t.1.to_le_bytes());
}

/// What the kernel changes on an inode it modifies: the transaction that
/// last touched it, its change counter, and the given times.
pub(crate) fn touch(raw: &mut [u8], generation: u64, now: (u64, u32), times: &[usize]) {
    raw[io::TRANSID..io::TRANSID + 8].copy_from_slice(&generation.to_le_bytes());
    let sequence = le64(raw, io::SEQUENCE).wrapping_add(1);
    raw[io::SEQUENCE..io::SEQUENCE + 8].copy_from_slice(&sequence.to_le_bytes());
    for &at in times {
        put_time(raw, at, now);
    }
}

/// The fields a new inode item is made from.
struct NewInode {
    generation: u64,
    size: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    flags: u64,
    now: (u64, u32),
}

/// A new `INODE_ITEM`: one link, every time now, and its data (if any)
/// counted in `nbytes`.
fn new_inode(n: NewInode) -> Vec<u8> {
    let mut b = vec![0u8; INODE_ITEM_SIZE];
    b[io::GENERATION..io::GENERATION + 8].copy_from_slice(&n.generation.to_le_bytes());
    b[io::TRANSID..io::TRANSID + 8].copy_from_slice(&n.generation.to_le_bytes());
    b[io::SIZE..io::SIZE + 8].copy_from_slice(&n.size.to_le_bytes());
    // Only a symbolic link has data here, and inline data counts in full.
    let nbytes = if n.mode & S_IFMT == S_IFLNK {
        n.size
    } else {
        0
    };
    b[io::NBYTES..io::NBYTES + 8].copy_from_slice(&nbytes.to_le_bytes());
    b[io::NLINK..io::NLINK + 4].copy_from_slice(&1u32.to_le_bytes());
    b[io::UID..io::UID + 4].copy_from_slice(&n.uid.to_le_bytes());
    b[io::GID..io::GID + 4].copy_from_slice(&n.gid.to_le_bytes());
    b[io::MODE..io::MODE + 4].copy_from_slice(&n.mode.to_le_bytes());
    b[io::FLAGS..io::FLAGS + 8].copy_from_slice(&n.flags.to_le_bytes());
    b[io::SEQUENCE..io::SEQUENCE + 8].copy_from_slice(&1u64.to_le_bytes());
    for at in [io::ATIME, io::CTIME, io::MTIME, io::OTIME] {
        put_time(&mut b, at, n.now);
    }
    b
}

/// Put what is left of an item, or delete it when nothing is.
pub(crate) fn put_or_delete(k: DiskKey, rest: Vec<u8>) -> ItemEdit {
    if rest.is_empty() {
        ItemEdit::Delete(k)
    } else {
        ItemEdit::Put(OwnedItem { key: k, data: rest })
    }
}

/// What is left of an item, or `None` when nothing is and it goes.
fn non_empty(rest: Vec<u8>) -> Option<Vec<u8>> {
    (!rest.is_empty()).then_some(rest)
}

/// The fs tree items one change reads and rewrites, gathered so that
/// two edits of one item become one: a rename inside one directory
/// edits that directory's inode, and possibly one hash bucket, twice.
///
/// Each item is read from the tree the first time it is asked for, and
/// every later read sees what the change has made of it so far.
#[derive(Default)]
struct Pending {
    /// Each item as the tree holds it now: `None` when it is not there.
    before: std::collections::BTreeMap<(u64, u8, u64), Option<Vec<u8>>>,
    /// Each item as the change leaves it: `None` when it is deleted.
    after: std::collections::BTreeMap<(u64, u8, u64), Option<Vec<u8>>>,
    /// The inodes whose times move, and which times.
    touched: std::collections::BTreeMap<u64, Vec<usize>>,
}

impl Pending {
    fn get(&mut self, fs: &Filesystem, k: DiskKey) -> Result<Option<Vec<u8>>> {
        let t = (k.objectid, k.key_type, k.offset);
        if let Some(v) = self.after.get(&t) {
            return Ok(v.clone());
        }
        let v = fs.item_bytes(k)?;
        self.before.insert(t, v.clone());
        self.after.insert(t, v.clone());
        Ok(v)
    }

    fn set(&mut self, k: DiskKey, v: Option<Vec<u8>>) {
        self.after.insert((k.objectid, k.key_type, k.offset), v);
    }

    /// Delete `k`, reading it first so the change knows it was there.
    ///
    /// A bare `set(k, None)` on a key never read has no "before", and
    /// [`Pending::into_edits`] then takes it for an item made and removed
    /// by the same change, and drops the delete. That left the inode item
    /// of every file and directory whose last name was removed behind,
    /// with no reference to it, which `btrfs check` reports as a wrong
    /// link count.
    fn remove(&mut self, fs: &Filesystem, k: DiskKey) -> Result<()> {
        self.get(fs, k)?;
        self.set(k, None);
        Ok(())
    }

    /// Move directory `dir`'s size by `delta` bytes.
    fn grow_dir(&mut self, fs: &Filesystem, dir: u64, delta: i64) -> Result<()> {
        let k = key(dir, INODE_ITEM_KEY, 0);
        let mut raw = self.get(fs, k)?.ok_or(Error::NotFound)?;
        if raw.len() < INODE_ITEM_SIZE {
            return Err(Error::UnsupportedFeature(format!(
                "inode {dir}'s item is {} bytes, shorter than an inode",
                raw.len()
            )));
        }
        let size = le64(&raw, io::SIZE).saturating_add_signed(delta);
        raw[io::SIZE..io::SIZE + 8].copy_from_slice(&size.to_le_bytes());
        self.set(k, Some(raw));
        Ok(())
    }

    /// Mark `ino`'s `times` to move to the change's time.
    fn touch(&mut self, ino: u64, times: &[usize]) {
        let entry = self.touched.entry(ino).or_default();
        for &t in times {
            if !entry.contains(&t) {
                entry.push(t);
            }
        }
    }

    /// The edits that turn the tree into what the change made of it,
    /// with every touched inode that survives stamped once.
    fn into_edits(
        mut self,
        fs: &Filesystem,
        generation: u64,
        now: (u64, u32),
    ) -> Result<Vec<ItemEdit>> {
        for (ino, times) in std::mem::take(&mut self.touched) {
            let k = key(ino, INODE_ITEM_KEY, 0);
            if let Some(mut raw) = self.get(fs, k)? {
                if raw.len() < INODE_ITEM_SIZE {
                    return Err(Error::UnsupportedFeature(format!(
                        "inode {ino}'s item is {} bytes, shorter than an inode",
                        raw.len()
                    )));
                }
                touch(&mut raw, generation, now, &times);
                self.set(k, Some(raw));
            }
        }
        let mut edits = Vec::new();
        for (t, after) in self.after {
            let before = self.before.get(&t).cloned().flatten();
            if before == after {
                continue;
            }
            let k = key(t.0, t.1, t.2);
            match after {
                Some(data) => edits.push(ItemEdit::Put(OwnedItem { key: k, data })),
                // Made and removed by the same change: nothing to do.
                None if before.is_none() => {}
                None => edits.push(ItemEdit::Delete(k)),
            }
        }
        Ok(edits)
    }
}

/// An `INODE_REF` item without the record naming `name`: that record's
/// index, and the bytes left. `None` when no record holds the name or
/// the records do not parse.
fn without_ref(data: &[u8], name: &[u8]) -> Option<(u64, Vec<u8>)> {
    let mut pos = 0;
    while pos + INODE_REF_HEADER <= data.len() {
        let len = usize::from(u16::from_le_bytes([data[pos + 8], data[pos + 9]]));
        let end = pos + INODE_REF_HEADER + len;
        if end > data.len() {
            return None;
        }
        if &data[pos + INODE_REF_HEADER..end] == name {
            let index = le64(data, pos);
            let mut rest = data[..pos].to_vec();
            rest.extend_from_slice(&data[end..]);
            return Some((index, rest));
        }
        pos = end;
    }
    None
}

/// An `INODE_EXTREF` item without the record naming `name` in `parent`:
/// that record's index, and the bytes left. `None` when no record holds
/// the name or the records do not parse.
fn without_extref(data: &[u8], parent: u64, name: &[u8]) -> Option<(u64, Vec<u8>)> {
    let mut pos = 0;
    while pos + INODE_EXTREF_HEADER <= data.len() {
        let len = usize::from(u16::from_le_bytes([data[pos + 16], data[pos + 17]]));
        let end = pos + INODE_EXTREF_HEADER + len;
        if end > data.len() {
            return None;
        }
        if le64(data, pos) == parent && &data[pos + INODE_EXTREF_HEADER..end] == name {
            let index = le64(data, pos + 8);
            let mut rest = data[..pos].to_vec();
            rest.extend_from_slice(&data[end..]);
            return Some((index, rest));
        }
        pos = end;
    }
    None
}

/// A `DIR_ITEM` without the record naming `name`, or `None` when no
/// record holds it.
pub(crate) fn without_dir_record(data: &[u8], name: &[u8]) -> Option<Vec<u8>> {
    use dir::offsets as d;
    let mut pos = 0;
    while pos + d::NAME <= data.len() {
        let r = &data[pos..];
        let data_len = usize::from(u16::from_le_bytes([r[d::DATA_LEN], r[d::DATA_LEN + 1]]));
        let name_len = usize::from(u16::from_le_bytes([r[d::NAME_LEN], r[d::NAME_LEN + 1]]));
        let end = pos + d::NAME + name_len + data_len;
        if end > data.len() {
            return None;
        }
        if &r[d::NAME..d::NAME + name_len] == name {
            let mut rest = data[..pos].to_vec();
            rest.extend_from_slice(&data[end..]);
            return Some(rest);
        }
        pos = end;
    }
    None
}

/// Whether an `EXTENT_DATA` item references no extent: inline data, or
/// a hole (a regular item whose disk address is zero).
fn holds_no_extent(data: &[u8]) -> bool {
    const TYPE: usize = 20;
    const DISK_BYTENR: usize = 21;
    match data.get(TYPE) {
        Some(0) => true,
        Some(1 | 2) => data.len() >= DISK_BYTENR + 8 && le64(data, DISK_BYTENR) == 0,
        _ => false,
    }
}

/// One `INODE_REF` record: the name's index in the parent, and the name.
fn inode_ref(index: u64, name: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(INODE_REF_HEADER + name.len());
    b.extend_from_slice(&index.to_le_bytes());
    b.extend_from_slice(&(name.len() as u16).to_le_bytes());
    b.extend_from_slice(name);
    b
}

/// One `INODE_EXTREF` record: the parent, the index there, and the name.
fn inode_extref(parent: u64, index: u64, name: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(INODE_EXTREF_HEADER + name.len());
    b.extend_from_slice(&parent.to_le_bytes());
    b.extend_from_slice(&index.to_le_bytes());
    b.extend_from_slice(&(name.len() as u16).to_le_bytes());
    b.extend_from_slice(name);
    b
}

/// One directory entry record, as `DIR_ITEM` and `DIR_INDEX` both hold
/// it: the child's inode key, the transaction, no data, the name.
pub(crate) fn dir_entry(child: u64, generation: u64, ft: u8, name: &[u8]) -> Vec<u8> {
    use dir::offsets as d;
    let mut b = vec![0u8; d::NAME];
    b[d::LOCATION..d::LOCATION + 8].copy_from_slice(&child.to_le_bytes());
    b[d::LOCATION + 8] = INODE_ITEM_KEY;
    // The location's offset, zero, is already there.
    b[d::TRANSID..d::TRANSID + 8].copy_from_slice(&generation.to_le_bytes());
    b[d::NAME_LEN..d::NAME_LEN + 2].copy_from_slice(&(name.len() as u16).to_le_bytes());
    b[d::TYPE] = ft;
    b.extend_from_slice(name);
    b
}

/// An inline, uncompressed `EXTENT_DATA` item holding `data`.
fn inline_extent(generation: u64, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; INLINE_HEADER];
    b[0..8].copy_from_slice(&generation.to_le_bytes());
    b[8..16].copy_from_slice(&(data.len() as u64).to_le_bytes());
    // Compression, encryption, other encoding: none. Type 0: inline.
    b.extend_from_slice(data);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_refused_when_no_directory_could_hold_it() {
        for bad in [&b""[..], b".", b"..", b"a/b", b"nul\0", &[b'x'; 256]] {
            assert!(check_name(bad).is_err(), "{bad:?} was accepted");
        }
        assert!(check_name(&[b'x'; 255]).is_ok());
        assert!(check_name("caf\u{e9}".as_bytes()).is_ok());
    }

    #[test]
    fn a_directory_entry_record_parses_back_as_what_was_written() {
        let rec = dir_entry(300, 9, ftype::SYMLINK, b"link");
        let parsed = dir::parse_dir_items(&rec).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, b"link");
        assert_eq!(parsed[0].ino, 300);
        assert_eq!(parsed[0].transid, 9);
        assert_eq!(parsed[0].location_type, INODE_ITEM_KEY);
    }

    #[test]
    fn removing_one_record_keeps_the_others() {
        let mut item = dir_entry(300, 9, ftype::REG_FILE, b"a");
        item.extend(dir_entry(301, 9, ftype::REG_FILE, b"bb"));
        let rest = without_dir_record(&item, b"a").unwrap();
        assert_eq!(rest, dir_entry(301, 9, ftype::REG_FILE, b"bb"));
        assert!(without_dir_record(&rest, b"bb").unwrap().is_empty());
        assert!(without_dir_record(&rest, b"a").is_none());

        let mut refs = inode_ref(2, b"one");
        refs.extend(inode_ref(7, b"two"));
        let (index, rest) = without_ref(&refs, b"two").unwrap();
        assert_eq!(index, 7);
        assert_eq!(rest, inode_ref(2, b"one"));
        assert!(without_ref(&rest, b"two").is_none());
    }

    #[test]
    fn a_new_inode_parses_back_as_what_was_written() {
        let raw = new_inode(NewInode {
            generation: 7,
            size: 5,
            mode: S_IFLNK | 0o777,
            uid: 1000,
            gid: 100,
            flags: 0,
            now: (1_700_000_000, 5),
        });
        let inode = Inode::parse(&raw, 260).unwrap();
        assert!(inode.is_symlink());
        assert_eq!(inode.size, 5);
        assert_eq!(inode.nlink, 1);
        assert_eq!((inode.uid, inode.gid), (1000, 100));
    }
}
