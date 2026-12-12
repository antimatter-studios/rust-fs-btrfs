//! Overwriting file data in place.
//!
//! Btrfs is copy-on-write, so as a rule nothing is written where it
//! already is: a change allocates a new block, records a new checksum,
//! rewrites the B-tree path to the root and commits a new superblock
//! generation. None of that is possible without a transaction engine,
//! and a partial attempt at one produces a filesystem its own checker
//! rejects.
//!
//! There is one exception, and it is the whole of what this module does.
//!
//! # `nodatacow`
//!
//! A file marked `NODATACOW` is deliberately exempt from copy-on-write:
//! its data blocks are overwritten where they lie. Btrfs also clears
//! checksumming for such a file — the flag is set together with
//! `NODATASUM`, because a block that changes in place cannot keep a
//! checksum that was computed elsewhere and committed separately.
//!
//! So for these files, and only these, writing the bytes changes nothing
//! else. No block is allocated. No checksum item exists to update. No
//! tree node is rewritten and no generation is committed. The write is
//! exactly as safe as the equivalent on a filesystem that never had
//! copy-on-write to begin with.
//!
//! # The one thing that is not obvious
//!
//! `NODATACOW` is not a promise that the extent will be written in
//! place. It is a promise that it will be written in place **while it
//! belongs to one file**. Take a snapshot and the extent becomes shared;
//! the next write to it copies first, because the snapshot must keep
//! seeing what it saw. A driver that honoured the flag and skipped that
//! check would silently rewrite what a snapshot is still pointing at.
//!
//! Sharing is visible in the extent tree, as a reference count on the
//! extent item, but not only there. A snapshot of a tree taller than one
//! leaf adds references to the tree blocks under the root, not to the
//! data extents, so the count stays at one while the snapshot reads the
//! extent (#173). The kernel's nocow check handles that case with the
//! tree's `last_snapshot`: an extent from that generation or earlier may be
//! shared. This refuses a count above one, and also any extent the last
//! snapshot could still be reading. Those lookups are the reason this
//! module is more than a byte copy.

use crate::chunk::{key_type, objectid, DiskKey};
use crate::error::{Error, Result};
use crate::fs::Filesystem;

/// The inode flags this module reads, defined beside `Inode::flags` and
/// re-exported here where callers already name them.
pub use crate::inode::{INODE_NODATACOW, INODE_NODATASUM};

/// Offsets within `btrfs_extent_item`.
mod extent_item {
    /// How many references point at this extent. One means it belongs
    /// to a single file and nothing else is looking at it.
    pub const REFS: usize = 0;
    /// The transaction that allocated the extent.
    pub const GENERATION: usize = 8;
}

impl Filesystem {
    /// Overwrite `data` at `offset` in a `nodatacow` file.
    ///
    /// Returns the number of bytes written, always `data.len()` on
    /// success. Nothing is written unless the whole range can be, so a
    /// range that turns out to be unwritable partway through leaves the
    /// file untouched rather than half updated.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] unless opened with [`Filesystem::mount_rw`],
    /// and [`Error::UnsupportedFeature`] naming which condition failed
    /// for everything else — a caller deciding whether to fall back
    /// needs to know whether it met a shared extent or a compressed one,
    /// not merely that the write was declined.
    pub fn write_at(&self, ino: u64, offset: u64, data: &[u8]) -> Result<usize> {
        self.require_writable()?;
        if data.is_empty() {
            return Ok(0);
        }

        let inode = self.read_inode(ino)?;
        if !inode.is_regular_file() {
            return Err(Error::NotAFile);
        }
        crate::verity::refuse_mutation(ino, inode.flags)?;
        if inode.flags & INODE_NODATACOW == 0 {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino} is copy-on-write, so overwriting it in place would leave the \
                 extent tree, the checksum tree and the superblock generation describing \
                 something that is no longer there"
            )));
        }
        if inode.flags & INODE_NODATASUM == 0 {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino} is nodatacow but still checksummed, so writing it in place \
                 would leave every checksum item for it wrong"
            )));
        }

        let end = offset
            .checked_add(data.len() as u64)
            .ok_or_else(|| Error::UnsupportedFeature("write range overflows".into()))?;
        if end > inode.size {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: writing to {end} would grow the file past its {} bytes, \
                 which allocates",
                inode.size
            )));
        }

        // Resolve everything before writing anything.
        let plan = self.plan_nodatacow_write(ino, offset, data.len())?;

        // EVERY MIRROR, AND EVERY SPAN CHECKED FIRST (#71). This wrote
        // copy 0 only, so a `-d dup` or `raid1` file kept its old bytes in
        // the other copy with no checksum to arbitrate -- the file is
        // nodatasum by the check above -- and never checked a stripe
        // against the device. Resolving every mirror of every piece
        // before the first write keeps "nothing is written unless the
        // whole range can be".
        let mut done = 0usize;
        for &(logical, len) in &plan {
            self.mirror_spans(logical, len)?;
            done += len;
        }
        debug_assert_eq!(done, data.len());
        done = 0;
        for (logical, len) in plan {
            self.write_logical_all_mirrors(logical, &data[done..done + len])?;
            done += len;
        }
        self.flush_writable()?;
        Ok(done)
    }

    /// Whether `ino` can be written in place at all.
    ///
    /// Answers the question a caller actually has before offering a file
    /// as editable, rather than making them attempt a write and read the
    /// refusal. It applies the same conditions the write does, to the
    /// whole file rather than to one range — a file is reported writable
    /// only if every extent of it could be overwritten.
    ///
    /// A file with no extents at all — empty, or entirely holes — is
    /// reported writable, since there is nothing there that would have
    /// to be refused. Any write to it would still be refused for
    /// exceeding its size, which is the correct answer for a different
    /// reason.
    pub fn can_write_in_place(&self, ino: u64) -> Result<bool> {
        let inode = self.read_inode(ino)?;
        if !inode.is_regular_file() || inode.flags & crate::verity::INODE_RO_VERITY != 0 {
            return Ok(false);
        }
        if inode.flags & (INODE_NODATACOW | INODE_NODATASUM) != (INODE_NODATACOW | INODE_NODATASUM)
        {
            return Ok(false);
        }
        let last_snapshot = self.fs_tree_last_snapshot()?;
        // A FILE WHOSE EXTENTS DO NOT DECODE IS NOT WRITABLE, and that is
        // the answer to give rather than the error. Reading them refuses a
        // window that leaves its extent (#188), which is one of the very
        // conditions this loop is here to report — so a caller asking "can
        // I edit this?" gets "no", and learns why from the write itself.
        let pieces = match self.file_extents(ino) {
            Ok(pieces) => pieces,
            Err(Error::BadSuperblock(_)) => return Ok(false),
            Err(e) => return Err(e),
        };
        for piece in pieces {
            let Some(logical) = piece.logical else {
                return Ok(false);
            };
            if piece.compressed {
                return Ok(false);
            }
            // Both of the write's extent-tree checks, not only the
            // reference count (Greptile on #156): a window outside the
            // extent's recorded length is refused by every write, so a
            // file holding one is not writable.
            let (refs, extent_len, generation) = self.extent_item(piece.extent_start)?;
            if refs != 1
                || generation <= last_snapshot
                || !window_inside_extent(logical, piece.len, piece.extent_start, extent_len)
            {
                return Ok(false);
            }
            let owner = self.refuse_other_owner(
                ino,
                piece.start,
                piece.start.wrapping_sub(piece.ref_offset),
                piece.extent_start,
                refs,
            );
            match owner {
                Ok(()) => {}
                Err(Error::UnsupportedFeature(_)) => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    /// Where each part of the write lands, as (logical address, length).
    ///
    /// Every refusal happens here, while the file is still untouched.
    fn plan_nodatacow_write(&self, ino: u64, offset: u64, len: usize) -> Result<Vec<(u64, usize)>> {
        let pieces = self.file_extents(ino)?;
        let last_snapshot = self.fs_tree_last_snapshot()?;
        let mut plan = Vec::new();
        let mut done = 0usize;

        while done < len {
            let pos = offset + done as u64;
            let Some(piece) = pieces
                .iter()
                .find(|p| pos >= p.start && pos < p.start + p.len)
            else {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: offset {pos} is a hole, and filling it would allocate"
                )));
            };
            if piece.compressed {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: offset {pos} is in a compressed extent, which cannot be \
                     rewritten without recompressing the whole of it"
                )));
            }
            let Some(logical) = piece.logical else {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: offset {pos} is inline or preallocated, so writing it \
                     changes the item rather than the blocks it points at"
                )));
            };

            // The check that `nodatacow` alone does not give us.
            let (refs, extent_len, generation) = self.extent_item(piece.extent_start)?;
            // INSIDE THE EXTENT, BY THE EXTENT TREE'S RECORD OF IT (#89).
            // The window's bound in `decode_extent` is `ram_bytes`, a field
            // of the same item that moved the window, so a crafted item
            // raised both and sent this write past the extent -- over a
            // tree block, or another file -- while the reference check
            // below, keyed on the extent's start, still found one owner.
            // The EXTENT_ITEM's key offset is the length the allocator
            // recorded, and nothing in the file's item can change it.
            if !window_inside_extent(logical, piece.len, piece.extent_start, extent_len) {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: offset {pos} maps to [{logical}, +{}), outside the \
                     {extent_len}-byte extent the extent tree records at {}",
                    piece.len, piece.extent_start
                )));
            }
            if refs != 1 {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: the extent at {} has {refs} references, so something \
                     else — most likely a snapshot — is still reading it",
                    piece.extent_start
                )));
            }
            // ONE REFERENCE IS NOT ONE READER (#173). A snapshot of a tree
            // whose root is a node raises the counts of the tree blocks
            // under it, not of the data extents those blocks lead to, so
            // an extent the snapshot reads can still count one. Anything
            // the snapshot could see was allocated at or before it.
            if generation <= last_snapshot {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: the extent at {} is from generation {generation}, at or \
                     before the snapshot taken at {last_snapshot}, so the snapshot may \
                     still be reading it",
                    piece.extent_start
                )));
            }

            self.refuse_other_owner(
                ino,
                piece.start,
                piece.start.wrapping_sub(piece.ref_offset),
                piece.extent_start,
                refs,
            )?;

            let within = pos - piece.start;
            let chunk = ((piece.len - within) as usize).min(len - done);
            plan.push((logical + within, chunk));
            done += chunk;
        }
        Ok(plan)
    }

    /// Refuse the extent the item of `ino` at `file_offset` names unless
    /// every reference its record counts, `refs` of them, is held by that
    /// file. An extent of another file, or of a tree block, is never
    /// written where it lies, however few references it has.
    ///
    /// `ref_offset` is the file offset the extent's first byte would sit at.
    pub(crate) fn refuse_other_owner(
        &self,
        ino: u64,
        file_offset: u64,
        ref_offset: u64,
        bytenr: u64,
        refs: u64,
    ) -> Result<()> {
        use crate::backref::{EXTENT_DATA_REF, SHARED_DATA_REF};
        let tree = self.read_tree_id()?;
        let root = self.extent_tree_root()?;
        let reader = self.pool_reader();
        let record = reader
            .tree()
            .find_all(root, bytenr, key_type::EXTENT_ITEM)?
            .into_iter()
            .next()
            .map(|i| i.data)
            .unwrap_or_default();
        let item = DiskKey {
            objectid: ino,
            key_type: crate::fs::EXTENT_DATA_KEY,
            offset: file_offset,
        };
        let leaf = reader.tree().descend(self.fs_tree_root, &item)?;
        let leaf = leaf.header.bytenr;
        let le64 = |b: &[u8]| u64::from_le_bytes(b.try_into().expect("8 bytes"));
        let le32 = |b: &[u8]| u64::from(u32::from_le_bytes(b.try_into().expect("4 bytes")));
        // What the file holds: inline references by inode, or by the leaf
        // its item is in, and the same filed as items of their own.
        let mut held = 0u64;
        for r in crate::backref::inline_refs(key_type::EXTENT_ITEM, &record)? {
            let p = &r.payload;
            match r.kind {
                EXTENT_DATA_REF if le64(&p[..8]) == tree && le64(&p[8..16]) == ino => {
                    held = held.saturating_add(le32(&p[24..28]));
                }
                SHARED_DATA_REF if le64(&p[..8]) == leaf => {
                    held = held.saturating_add(le32(&p[8..12]));
                }
                _ => {}
            }
        }
        if held < refs {
            if let Some((key, _)) = self.keyed_data_ref_leaf(bytenr, tree, ino, ref_offset)? {
                let keyed = reader.tree().search(root, &key)?;
                held = held.saturating_add(
                    keyed
                        .and_then(|i| i.data.get(24..28).map(le32))
                        .unwrap_or_default(),
                );
            }
            let shared = DiskKey {
                objectid: bytenr,
                key_type: SHARED_DATA_REF,
                offset: leaf,
            };
            held = held.saturating_add(
                reader
                    .tree()
                    .search(root, &shared)?
                    .and_then(|i| i.data.get(..4).map(le32))
                    .unwrap_or_default(),
            );
        }
        if crate::backref::flags(&record) != Some(crate::extent_write::EXTENT_FLAG_DATA)
            || held != refs
        {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: the extent at {bytenr} is recorded as data of another file or \
                 tree, so writing it where it lies could change what that reads"
            )));
        }
        let len = self.extent_item(bytenr)?.1;
        self.refuse_overlapped(ino, bytenr, len)
    }

    /// Refuse the extent `[at, at + len)` of `ino` unless it lies inside one
    /// data block group and no other record of the extent tree shares a byte
    /// with it. Only the records around it are read.
    fn refuse_overlapped(&self, ino: u64, at: u64, len: u64) -> Result<()> {
        use crate::chunk::key_type::{EXTENT_ITEM, METADATA_ITEM};
        let refused = |why: String| {
            Err(Error::UnsupportedFeature(format!(
                "inode {ino}: the extent at {at} of {len} bytes {why}, so writing it where it \
                 lies could change what that holds"
            )))
        };
        let end = at.saturating_add(len);
        let Some(group) = self.block_groups()?.into_iter().find(|g| {
            g.flags & crate::chunk::block_group::DATA != 0 && g.contains(at) && end <= g.end()
        }) else {
            return refused("is not inside a data block group".into());
        };
        let nodesize = u64::from(self.sb.nodesize);
        let root = self.extent_tree_root()?;
        let reader = self.pool_reader();
        let tree = reader.tree();
        // The records that start inside it.
        let from = DiskKey {
            objectid: at,
            key_type: 0,
            offset: 0,
        };
        let mut other = None;
        tree.for_each_from(root, &from, &mut |k: &DiskKey, _: &[u8]| {
            if k.objectid >= end {
                return Ok(false);
            }
            if matches!(k.key_type, EXTENT_ITEM | METADATA_ITEM)
                && (k.objectid, k.key_type, k.offset) != (at, EXTENT_ITEM, len)
            {
                other = Some(k.objectid);
            }
            Ok(other.is_none())
        })?;
        // And the nearest one that starts before it, in its group.
        let order = |k: &DiskKey| (k.objectid, k.key_type, k.offset);
        let mut target = DiskKey {
            objectid: at.saturating_sub(1),
            key_type: METADATA_ITEM,
            offset: u64::MAX,
        };
        while other.is_none() && target.objectid >= group.start {
            let leaf = tree.descend(root, &target)?;
            let Some(before) = leaf
                .body
                .items()
                .unwrap_or(&[])
                .iter()
                .map(|i| i.key)
                .filter(|k| order(k) <= order(&target))
                .max_by_key(order)
            else {
                break;
            };
            let before_len = match before.key_type {
                EXTENT_ITEM => before.offset,
                METADATA_ITEM => nodesize,
                // A reference or a group's item: the record it belongs to,
                // if it has one, sorts just before it.
                _ => {
                    if target.objectid == 0 {
                        break;
                    }
                    target = if before.objectid == target.objectid {
                        DiskKey {
                            objectid: target.objectid.saturating_sub(1),
                            ..target
                        }
                    } else {
                        DiskKey {
                            objectid: before.objectid,
                            ..target
                        }
                    };
                    continue;
                }
            };
            if before.objectid.saturating_add(before_len) > at {
                other = Some(before.objectid);
            }
            break;
        }
        match other {
            Some(other) => refused(format!("shares bytes with the one recorded at {other}")),
            None => Ok(()),
        }
    }

    /// The id of the subvolume this handle reads, by its root's address.
    fn read_tree_id(&self) -> Result<u64> {
        use crate::fs::{root_item, ROOT_ITEM_KEY};
        if self.tree_root(objectid::FS_TREE)? == self.fs_tree_root {
            return Ok(objectid::FS_TREE);
        }
        let at = root_item::BYTENR..root_item::BYTENR + 8;
        let mut found = None;
        self.pool_reader()
            .tree()
            .for_each(self.sb.root, &mut |key: &DiskKey, data: &[u8]| {
                if key.key_type == ROOT_ITEM_KEY
                    && data.get(at.clone()) == Some(&self.fs_tree_root.to_le_bytes()[..])
                {
                    found = Some(key.objectid);
                }
                Ok(found.is_none())
            })?;
        found.ok_or(Error::NotFound)
    }

    /// How many references the extent beginning at `bytenr` has, how
    /// long the extent tree records it as, and the generation that
    /// allocated it.
    ///
    /// One reference means it belongs to a single file. Anything more
    /// means a snapshot or a reflink is also pointing at it, and writing
    /// in place would change what that other reader sees. The length is
    /// the `EXTENT_ITEM`'s key offset: what the allocator reserved.
    pub(crate) fn extent_item(&self, bytenr: u64) -> Result<(u64, u64, u64)> {
        let root = self.extent_tree_root()?;
        let reader = self.pool_reader();
        let tree = reader.tree();

        // SOUGHT, NOT WALKED. This read every item in the extent tree until
        // it met the one it wanted, which is the whole tree for an extent
        // near the end. A write does it once and could afford that; a read
        // does it per extent (#188), and a file of a thousand extents would
        // have walked the tree a thousand times.
        let mut refs = None;
        for item in tree.find_all(root, bytenr, key_type::EXTENT_ITEM)? {
            if item.data.len() >= extent_item::GENERATION + 8 {
                let data = &item.data;
                let le64 =
                    |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().expect("8 bytes"));
                refs = Some((
                    le64(extent_item::REFS),
                    item.key.offset,
                    le64(extent_item::GENERATION),
                ));
                break;
            }
        }

        // An extent with no item is not "unreferenced" — it is an extent
        // this driver failed to find, and treating the two the same
        // would turn a lookup bug into a write over shared data.
        refs.ok_or_else(|| {
            Error::UnsupportedFeature(format!(
                "the extent tree holds no item for the extent at {bytenr}, so whether it \
                 is shared cannot be established"
            ))
        })
    }

    /// The generation this handle's subvolume was last snapshotted at, or
    /// zero if it never was.
    ///
    /// Match the root's address so a read-only subvolume handle gets the
    /// same sharing answer as one carrying its tree's write capability.
    pub(crate) fn fs_tree_last_snapshot(&self) -> Result<u64> {
        use crate::fs::{root_item, ROOT_ITEM_KEY};
        let reader = self.pool_reader();
        let mut found = None;
        reader
            .tree()
            .for_each(self.sb.root, &mut |key: &DiskKey, data: &[u8]| {
                if key.key_type == ROOT_ITEM_KEY
                    && data
                        .get(root_item::BYTENR..root_item::BYTENR + 8)
                        .is_some_and(|b| {
                            u64::from_le_bytes(b.try_into().expect("8 bytes")) == self.fs_tree_root
                        })
                {
                    found = data
                        .get(root_item::LAST_SNAPSHOT..root_item::LAST_SNAPSHOT + 8)
                        .map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")));
                    return Ok(false);
                }
                Ok(true)
            })?;
        // No root item, or one too short to hold the field, is not "never
        // snapshotted": treating the two the same would turn a misread
        // into a write over shared data.
        found.ok_or_else(|| {
            Error::UnsupportedFeature(
                "the root tree holds no readable ROOT_ITEM for this subvolume, so \
                 whether a snapshot shares its extents cannot be established"
                    .into(),
            )
        })
    }

    /// The extent tree's root, named by the root tree.
    ///
    /// A thin alias now: this used to be `tree_root(EXTENT_TREE)`
    /// written out again with its own bound and its own objectid
    /// constant, and its bound disagreed with the general one. See
    /// [`crate::fs::root_item_target`].
    fn extent_tree_root(&self) -> Result<u64> {
        self.tree_root(objectid::EXTENT_TREE)
    }
}

/// Whether a file piece's window, `[logical, logical + len)`, lies inside
/// the extent the extent tree records at `extent_start` for `extent_len`
/// bytes. Shared by the write and by `can_write_in_place`, so the two
/// cannot disagree about which windows a write refuses.
pub(crate) fn window_inside_extent(
    logical: u64,
    len: u64,
    extent_start: u64,
    extent_len: u64,
) -> bool {
    match (
        logical.checked_add(len),
        extent_start.checked_add(extent_len),
    ) {
        (Some(piece_end), Some(extent_end)) => logical >= extent_start && piece_end <= extent_end,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{INODE_NODATACOW, INODE_NODATASUM};
    use crate::fs::Filesystem;
    use crate::inode::{offsets as io, INODE_ITEM_KEY};
    use crate::leaf_edit::OwnedItem;
    use crate::mkfs;
    use crate::transaction::ItemEdit;
    use fs_core::FileDevice;
    use std::path::PathBuf;
    use std::sync::Arc;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A fresh filesystem whose top directory is `chattr +C`, so a file
    /// made in it is nodatacow and nodatasum, as the kernel makes one.
    fn nodatacow_root(image: PathBuf) -> (Scratch, Filesystem, u64) {
        let image = Scratch(image);
        std::fs::create_dir_all(image.0.parent().unwrap()).unwrap();
        std::fs::File::create(&image.0)
            .and_then(|f| f.set_len(128 << 20))
            .unwrap();
        let dev = Arc::new(FileDevice::open_rw(&image.0).unwrap());
        mkfs::format(dev.as_ref(), &mkfs::Options::default()).unwrap();
        let mut fs = Filesystem::mount_rw(dev).unwrap();
        let root = fs.lookup_path("/").unwrap().ino;
        let generation = fs.next_generation().unwrap();
        let now = crate::namespace::now();
        let mut raw = fs.raw_inode(root).unwrap();
        let flags = u64::from_le_bytes(raw[io::FLAGS..io::FLAGS + 8].try_into().unwrap());
        raw[io::FLAGS..io::FLAGS + 8].copy_from_slice(&(flags | INODE_NODATACOW).to_le_bytes());
        let edit = ItemEdit::Put(OwnedItem {
            key: crate::chunk::DiskKey {
                objectid: root,
                key_type: INODE_ITEM_KEY,
                offset: 0,
            },
            data: raw,
        });
        fs.commit_edits(root, vec![edit], generation, now).unwrap();
        (image, fs, root)
    }

    fn assert_clean(fs: &Filesystem, what: &str) {
        let report = crate::check::check(fs);
        assert!(report.is_clean(), "{what}: {:?}", report.findings);
    }

    /// A new file in a nodatacow directory, nodatacow itself.
    fn new_nodatacow_file(name: &str) -> (Scratch, Filesystem, u64) {
        let (image, mut fs, root) =
            nodatacow_root(PathBuf::from(fs_btrfs_test_support::temp_path!("{name}")));
        let ino = fs.create(root, b"f", 0o644, 0, 0).unwrap();
        assert_ne!(fs.read_inode(ino).unwrap().flags & INODE_NODATACOW, 0);
        (image, fs, ino)
    }

    /// #900 (a): bytes past a new nodatacow file's size are written, not
    /// refused with "would grow the file past its 0 bytes, which allocates".
    #[test]
    fn a_new_nodatacow_file_takes_bytes_past_its_size() {
        let (_image, mut fs, ino) = new_nodatacow_file("nodatacow-past-size.img");
        let data = vec![0x11u8; 12_288];
        assert_eq!(fs.write(ino, 0, &data).unwrap(), data.len());
        assert_eq!(fs.read_file(ino).unwrap(), data);
        assert_clean(&fs, "after writing past the size");
    }

    /// #900 (b): bytes over a hole in a new nodatacow file are written, not
    /// refused with "is a hole, and filling it would allocate". The hole is
    /// the range below a keep-size-off fallocate, inside the file's size.
    #[test]
    fn a_new_nodatacow_file_takes_bytes_over_a_hole() {
        let (_image, mut fs, ino) = new_nodatacow_file("nodatacow-hole.img");
        fs.fallocate(ino, 65_536, 16_384, false).unwrap();
        let data = vec![0x22u8; 8192];
        assert_eq!(fs.write(ino, 0, &data).unwrap(), data.len());
        let mut want = vec![0u8; 81_920];
        want[..8192].copy_from_slice(&data);
        assert_eq!(fs.read_file(ino).unwrap(), want);
        assert_clean(&fs, "after filling the hole");
    }

    /// #900 (c): bytes over a preallocated extent from fallocate are
    /// written, not refused with "is inline or preallocated".
    #[test]
    fn a_new_nodatacow_file_takes_bytes_over_preallocation() {
        let (_image, mut fs, ino) = new_nodatacow_file("nodatacow-prealloc.img");
        fs.fallocate(ino, 0, 16_384, false).unwrap();
        let data = vec![0x33u8; 16_384];
        assert_eq!(fs.write(ino, 0, &data).unwrap(), data.len());
        assert_eq!(fs.read_file(ino).unwrap(), data);
        assert_clean(&fs, "after writing over preallocation");
    }

    /// A new nodatacow file is given data (#900): growing it, and filling
    /// a hole past its end, allocate extents the way the kernel's nocow
    /// writeback falls back to allocation, unchecksummed and never
    /// compressed. Once written, the extent is overwritten in place.
    #[test]
    fn a_new_nodatacow_file_is_given_data_and_then_written_in_place() {
        let (_image, mut fs, root) = nodatacow_root(PathBuf::from(
            fs_btrfs_test_support::temp_path!("nodatacow-new-file.img"),
        ));
        let ino = fs.create(root, b"new", 0o644, 0, 0).unwrap();
        let flags = fs.read_inode(ino).unwrap().flags;
        assert_eq!(
            flags & (INODE_NODATACOW | INODE_NODATASUM),
            INODE_NODATACOW | INODE_NODATASUM,
            "the file takes nodatacow from its directory"
        );

        // Growing an empty file.
        let first: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(fs.write(ino, 0, &first).unwrap(), first.len());
        assert_eq!(fs.read_file(ino).unwrap(), first);
        assert_clean(&fs, "after growing");

        // Past the end, leaving a hole, and ending on a sector boundary so
        // the fallocate below needs no partial sector zeroed.
        let far = vec![0xa5u8; 10_592];
        let at = 100_000u64;
        fs.write(ino, at, &far).unwrap();
        let mut want = first.clone();
        want.resize(at as usize, 0);
        want.extend_from_slice(&far);
        assert_eq!(fs.read_file(ino).unwrap(), want);
        assert_clean(&fs, "after a write past the end");

        // Into the hole the last write left.
        fs.write(ino, 40_960, &[0x3c; 8192]).unwrap();
        want[40_960..40_960 + 8192].fill(0x3c);
        assert_eq!(fs.read_file(ino).unwrap(), want);
        assert_clean(&fs, "after filling the hole");

        // Over a preallocated extent from fallocate, which grows the file:
        // the write lands where the preallocation lies and the item turns
        // regular, as the kernel's nocow write into preallocation does.
        let pre = 126_976u64;
        fs.fallocate(ino, pre, 16_384, false).unwrap();
        assert!(fs
            .file_extents(ino)
            .unwrap()
            .iter()
            .any(|p| p.start == pre && p.logical.is_none() && !p.inline));
        fs.write(ino, pre, &[0x5e; 16_384]).unwrap();
        want.resize(pre as usize, 0);
        want.extend_from_slice(&[0x5e; 16_384]);
        assert_eq!(fs.read_file(ino).unwrap(), want);
        assert_clean(&fs, "after writing over preallocation");
        assert_ne!(
            fs.read_inode(ino).unwrap().flags & INODE_NODATACOW,
            0,
            "the file stays nodatacow"
        );

        // Nothing it allocated is compressed, and a write inside what it
        // allocated now goes where the bytes already are.
        let before = fs.file_extents(ino).unwrap();
        assert!(before.iter().all(|p| !p.compressed && p.logical.is_some()));
        for p in &before {
            let digests = fs.data_digests(p.logical.unwrap(), p.len).unwrap();
            assert!(
                digests.is_empty(),
                "nodatasum data at {} has checksums",
                p.start
            );
        }
        fs.write(ino, 4096, &[0x77; 4096]).unwrap();
        want[4096..8192].fill(0x77);
        assert_eq!(fs.read_file(ino).unwrap(), want);
        let after = fs.file_extents(ino).unwrap();
        assert_eq!(
            before
                .iter()
                .map(|p| (p.start, p.logical))
                .collect::<Vec<_>>(),
            after
                .iter()
                .map(|p| (p.start, p.logical))
                .collect::<Vec<_>>(),
            "an overwrite of allocated nodatacow data is in place"
        );
        assert_clean(&fs, "after the overwrite");
    }
}
