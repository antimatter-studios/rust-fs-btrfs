//! Performing a commit: the writes, in the order the kernel makes them.
//!
//! Every other piece of the write path produces bytes. This is the one
//! that puts them on the device, and the ORDER it does that in is the
//! crash-consistency — not a performance detail. A commit written in the
//! wrong order is not slower, it is a filesystem that a power cut turns
//! into one referencing tree blocks that were never written.
//!
//! # The order, observed
//!
//! Not reasoned. `scripts/trace-commit.sh` records a live commit with
//! `blktrace` and keeps the `D` events — the moment each request reached
//! the device. One `touch` and one `sync`, identical across three runs:
//!
//! ```text
//! D WSM  76160  32     ┐
//! D WSM 141696  32     │ four tree blocks, as two DUP pairs
//! D WSM 141728 128     │
//! D WSM  76192 128     ┘
//! D FN                 <- flush
//! D WSM    128   8     superblock at 64 KiB
//! D WSM 131072   8     superblock at 64 MiB
//! D FN                 <- flush
//! ```
//!
//! Four things that follow, two of which nobody had reasoned:
//!
//! **Both mirrors of a DUP block go out before the barrier.** A torn
//! write to one leaves the other, and the barrier still orders both
//! against the superblock.
//!
//! **There is a second flush, after the superblocks.**
//!
//! **The superblocks carry no FUA.** The flags are `WSM` —
//! write/sync/metadata — not the `A` that force-unit-access would show.
//! Durability of the commit point comes from the trailing flush, not
//! from the write. A writer that set FUA and dropped the second flush
//! would be doing something the kernel does not; one that dropped both
//! would have no commit point at all.
//!
//! **The superblock copies are written in address order**, and every
//! copy the device is large enough to hold is written.
//!
//! # What this does not decide
//!
//! It does not choose what to write. Deciding which blocks a change
//! produces, allocating them, and recording those allocations in the
//! extent tree all happen first — and the last of those is recursive,
//! because recording an allocation modifies a tree that itself lives in
//! allocated blocks. That is the piece this is waiting on, not a
//! shortcut taken here.
//!
//! So this takes blocks that are already built and already placed. It is
//! the last step of a transaction and only the last step.

use crate::chunk::objectid;
use crate::error::{Error, Result};
use crate::fs::root_item;
use crate::fs::Filesystem;
use crate::super_write::SUPERBLOCK_SIZE;
use crate::super_write::{self, Commit};
use crate::superblock::SUPER_OFFSETS;
use fs_core::BlockDevice;
use std::sync::Arc;

/// A device and the superblock image a commit writes to it.
type SuperblockImage = (Arc<dyn BlockDevice>, Vec<u8>);

/// What a commit changes about the devices its superblocks describe.
#[derive(Clone, Copy)]
enum Membership<'a> {
    /// Nothing: the same devices, at the same sizes.
    Unchanged,
    /// The one device's size, which is the filesystem's (#264).
    Resized(u64),
    /// A device joins (#303). Every member's superblock counts it in
    /// `num_devices` and its size in `total_bytes`, and the device gets
    /// the pool's superblock with `dev_item`, its own device item, in place
    /// of the member's.
    Added {
        device: &'a Arc<dyn BlockDevice>,
        dev_item: &'a [u8],
    },
    /// A device leaves (#303). Every other member's superblock counts one
    /// device fewer and `size` bytes less, and the device's own
    /// superblocks are not written: the caller wipes them after the
    /// commit, see [`crate::devices`].
    Removed { devid: u64, size: u64 },
    /// A chunk is allocated or removed (#397): for each `(devid,
    /// bytes_used)`, the device's chunks now take `bytes_used`, which the
    /// chunk tree's device item records and the device's superblock copy of
    /// it has to agree with. A mirrored chunk changes several devices. A
    /// system chunk also changes `sys_chunk_array`, which every member's
    /// superblock then takes whole (#816).
    Chunks {
        used_on: &'a [(u64, u64)],
        sys_chunk_array: Option<&'a [u8]>,
    },
}

/// One tree block, built and placed, waiting to be written.
#[derive(Debug, Clone)]
pub struct PlacedBlock {
    /// Where it goes, in logical address space.
    pub logical: u64,
    /// Its bytes, checksum already stamped.
    pub bytes: Vec<u8>,
}

impl Filesystem {
    /// Write a transaction and make it real.
    ///
    /// `blocks` are written first, to every mirror, then a flush, then
    /// the superblock to every copy, then a second flush. Until the
    /// superblocks land, none of it counts: a reader still sees the
    /// previous root.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] unless opened with [`Filesystem::mount_rw`].
    ///
    /// A failure BEFORE the superblocks leaves the filesystem exactly as
    /// it was — the blocks written are ones nothing points at, which is
    /// what copy-on-write makes safe and is precisely why the order is
    /// this way round.
    ///
    /// A failure DURING the superblock writes is the one case that is
    /// not clean, and it cannot be made clean by anything here: some
    /// copies name the new root and some the old. That is the same state
    /// a power cut produces, it is what the generation number in each
    /// copy exists to resolve, and a reader picks the newest copy that
    /// verifies.
    pub fn commit(&self, blocks: &[PlacedBlock], commit: &Commit) -> Result<()> {
        self.commit_with(blocks, commit, 0, Membership::Unchanged, false)
    }

    /// [`Filesystem::commit`], also setting `incompat` in the superblock's
    /// incompatible feature flags: a transaction that starts using a
    /// feature has to say so in the same superblock that names it.
    pub(crate) fn commit_setting_incompat(
        &self,
        blocks: &[PlacedBlock],
        commit: &Commit,
        incompat: u64,
    ) -> Result<()> {
        self.commit_with(blocks, commit, incompat, Membership::Unchanged, false)
    }

    /// [`Filesystem::commit`], and when `total_bytes` is given, the
    /// superblock's size and its device item's size set to it — a resize
    /// (#264). Both are in the image before its backup slot is filled,
    /// which records the size too.
    pub(crate) fn commit_sized(
        &self,
        blocks: &[PlacedBlock],
        commit: &Commit,
        total_bytes: Option<u64>,
    ) -> Result<()> {
        let membership = match total_bytes {
            Some(size) => Membership::Resized(size),
            None => Membership::Unchanged,
        };
        self.commit_with(blocks, commit, 0, membership, false)
    }

    /// [`Filesystem::commit`], adding `device` to the filesystem (#303):
    /// `dev_item` is the device item the transaction's chunk tree holds for
    /// it, and goes into its superblock; every member's superblock counts
    /// it. The new device's superblocks are written before the members',
    /// see [`crate::devices`].
    pub(crate) fn commit_adding_device(
        &self,
        blocks: &[PlacedBlock],
        commit: &Commit,
        device: &Arc<dyn BlockDevice>,
        dev_item: &[u8],
    ) -> Result<()> {
        self.commit_with(
            blocks,
            commit,
            0,
            Membership::Added { device, dev_item },
            false,
        )
    }

    /// [`Filesystem::commit`], removing device `devid`, of `size` bytes,
    /// from the filesystem (#303): every other member's superblock counts
    /// one device fewer, and the device's own are left as they were.
    pub(crate) fn commit_removing_device(
        &self,
        blocks: &[PlacedBlock],
        commit: &Commit,
        devid: u64,
        size: u64,
    ) -> Result<()> {
        self.commit_with(
            blocks,
            commit,
            0,
            Membership::Removed { devid, size },
            false,
        )
    }

    /// [`Filesystem::commit`] for a chunk allocated or removed (#397):
    /// setting the `bytes_used` of each `(devid, bytes_used)` in `used_on`
    /// in that device's superblock copy of its device item, and, for a
    /// system chunk, every superblock's `sys_chunk_array` to
    /// `sys_chunk_array` (#816). The transaction's chunk tree carries the
    /// same numbers in the devices' items, and the same chunks.
    pub(crate) fn commit_chunks(
        &self,
        blocks: &[PlacedBlock],
        commit: &Commit,
        used_on: &[(u64, u64)],
        sys_chunk_array: Option<&[u8]>,
    ) -> Result<()> {
        let membership = Membership::Chunks {
            used_on,
            sys_chunk_array,
        };
        self.commit_with(blocks, commit, 0, membership, false)
    }

    /// [`Filesystem::commit`], also emptying the superblock's log: the
    /// commit that folds a log tree into the trees it logs, which has to
    /// stop naming the log in the same superblock that names the result
    /// (#266). A crash before it leaves the log to be replayed again; one
    /// after leaves nothing to replay.
    pub(crate) fn commit_clearing_log(
        &self,
        blocks: &[PlacedBlock],
        commit: &Commit,
    ) -> Result<()> {
        self.commit_with(blocks, commit, 0, Membership::Unchanged, true)
    }

    /// [`Error::Stale`] when another handle of the same volume has
    /// committed since this one read the superblock (#599). Its generation
    /// and root tree are then behind the device's, and committing from them
    /// would put the older tree back and use a generation twice.
    pub(crate) fn refuse_stale(&self) -> Result<()> {
        let (on_disk, _) = crate::superblock::read_superblock(&*self.device)?;
        if on_disk.generation > self.sb.generation {
            return Err(Error::Stale {
                handle: self.sb.generation,
                disk: on_disk.generation,
            });
        }
        Ok(())
    }

    /// The commit, with the incompat flags it sets, the device sizes and
    /// membership it records, and whether it empties the log.
    fn commit_with(
        &self,
        blocks: &[PlacedBlock],
        commit: &Commit,
        incompat: u64,
        membership: Membership<'_>,
        clear_log: bool,
    ) -> Result<()> {
        if self.writable.is_none() {
            return Err(Error::ReadOnly);
        }
        self.refuse_stale()?;

        // 0. The superblock images, backup slot included, before anything
        //    is written: their roots are read out of the new root tree, and
        //    a root tree that does not parse is refused while refusing is
        //    still free. One per device: each device's superblock carries
        //    its own `dev_item`, which the commit does not change (#298).
        let images = self.superblock_images(blocks, commit, incompat, membership, clear_log)?;

        // 1. Every tree block, to every mirror. Nothing points at these
        //    yet, so their order among themselves does not matter --
        //    only that all of them precede the barrier.
        for block in blocks {
            if block.bytes.len() != self.sb.nodesize as usize {
                return Err(Error::UnsupportedFeature(format!(
                    "a tree block is {} bytes and the one for {} is {}",
                    self.sb.nodesize,
                    block.logical,
                    block.bytes.len()
                )));
            }
            self.write_logical_all_mirrors(block.logical, &block.bytes)?;
        }

        // Blocks at these addresses may be cached from before they were
        // freed and reused.
        self.forget_tree_blocks();

        // 2. The barrier. Everything above must be on the device before
        //    anything below reaches it, because what follows is the
        //    pointer to it. On a pool, on every device: a tree block's
        //    second copy is on the other disk.
        self.flush_writable()?;

        // 3. The superblocks, in address order, device by device. Each
        //    copy carries its own address, so they are not identical
        //    images. A device being added comes first (#303).
        for (device, raw) in &images {
            for &offset in &SUPER_OFFSETS {
                if !Self::superblock_copy_fits(device, offset) {
                    continue;
                }
                let mut image = raw.clone();
                super_write::set_bytenr(&mut image, offset);
                super_write::stamp_checksum(&mut image, self.sb.csum_type);
                device.write_at(offset, &image)?;
            }
        }

        // 4. The second flush -- the commit point. The superblock writes
        //    carry no FUA, so this is what makes them durable rather
        //    than merely issued. Without it the commit is not a commit.
        //    Every device written to, a device being added included.
        for (device, _) in &images {
            device.flush()?;
        }
        Ok(())
    }

    /// Whether a superblock copy at `offset` is inside the device.
    ///
    /// The three offsets are fixed, and a small filesystem simply has
    /// fewer copies -- the traced commit wrote two, not three. Writing a
    /// copy past the end would either fail or, on a sparse file, silently
    /// extend it.
    fn superblock_copy_fits(device: &Arc<dyn BlockDevice>, offset: u64) -> bool {
        offset + SUPERBLOCK_SIZE as u64 <= device.size_bytes()
    }

    /// The current superblock with `commit` applied.
    ///
    /// Read back from the device rather than re-encoded from the parsed
    /// struct: the superblock holds fields this driver does not model,
    /// and rebuilding it from what it understands would silently drop
    /// them.
    ///
    /// One per device written, each read from that device: a pool
    /// member's superblock differs from the others' in its `dev_item`,
    /// and only there, so the same commit applied to each keeps each
    /// device's own.
    ///
    /// A device being added gets the first member's image with its own
    /// device item in it, and comes first in the list.
    fn superblock_images(
        &self,
        blocks: &[PlacedBlock],
        commit: &Commit,
        incompat: u64,
        membership: Membership<'_>,
        clear_log: bool,
    ) -> Result<Vec<SuperblockImage>> {
        use crate::superblock::{dev_item_offsets, offsets as so, DEV_ITEM_SIZE};
        // A device leaving gets no superblock from the commit that removes
        // it (#303).
        let devices = match membership {
            Membership::Removed { devid, .. } => self
                .writable_pool
                .iter()
                .filter(|(id, _)| **id != devid)
                .map(|(_, device)| Arc::clone(device))
                .collect(),
            _ => self.write_devices(),
        };
        // A RESIZE IS ONE DEVICE'S (#264). The superblock's total and its
        // device item's are the same number only when there is one
        // device; a pool member's is its own share, which this does not
        // compute, so a pool is refused before anything is written.
        let total_bytes = match membership {
            Membership::Resized(size) => Some(size),
            _ => None,
        };
        if total_bytes.is_some() && devices.len() != 1 {
            return Err(Error::UnsupportedFeature(
                "resizing a pool of several devices is not supported".into(),
            ));
        }
        // A DEVICE JOINING IS COUNTED BY EVERY MEMBER (#303): one more
        // device, and its size added to the filesystem's. One leaving is
        // one fewer, and its size taken away.
        let joined = match membership {
            Membership::Added { device, dev_item } => {
                if dev_item.len() != DEV_ITEM_SIZE {
                    return Err(Error::UnsupportedFeature(format!(
                        "a device item is {DEV_ITEM_SIZE} bytes and the one being added is {}",
                        dev_item.len()
                    )));
                }
                let size = crate::superblock::DevItem::parse(dev_item)?.total_bytes;
                let grown = |what: &str, now: u64, by: u64| {
                    now.checked_add(by).ok_or_else(|| {
                        Error::UnsupportedFeature(format!(
                            "the superblock's {what} of {now} cannot grow by {by}"
                        ))
                    })
                };
                Some((
                    device,
                    dev_item,
                    grown("device count", self.sb.num_devices, 1)?,
                    grown("size", self.sb.total_bytes, size)?,
                ))
            }
            _ => None,
        };
        let counted = match (membership, joined) {
            (_, Some((_, _, num_devices, total))) => Some((num_devices, total)),
            (Membership::Removed { devid, size }, _) => {
                // Every member but the one leaving is written: a pool
                // missing one already would count the wrong devices.
                if !self.writable_pool.contains_key(&devid)
                    || devices.len() as u64 + 1 != self.sb.num_devices
                {
                    return Err(Error::UnsupportedFeature(format!(
                        "device {devid} is not one of this mount's {} members, of the {} the \
                         superblock counts",
                        self.writable_pool.len(),
                        self.sb.num_devices
                    )));
                }
                let shrunk = |what: &str, now: u64, by: u64| {
                    now.checked_sub(by).ok_or_else(|| {
                        Error::UnsupportedFeature(format!(
                            "the superblock's {what} of {now} cannot shrink by {by}"
                        ))
                    })
                };
                Some((
                    shrunk("device count", self.sb.num_devices, 1)?,
                    shrunk("size", self.sb.total_bytes, size)?,
                ))
            }
            _ => None,
        };
        let mut roots = None;
        let mut images = Vec::new();
        let mut used_set = 0usize;
        for device in devices {
            let mut raw = vec![0u8; SUPERBLOCK_SIZE];
            device.read_at(SUPER_OFFSETS[0], &mut raw)?;
            super_write::apply(&mut raw, self.sb.csum_type, commit)?;
            if incompat != 0 {
                use crate::superblock::offsets::INCOMPAT_FLAGS;
                let flags = u64::from_le_bytes(
                    raw[INCOMPAT_FLAGS..INCOMPAT_FLAGS + 8]
                        .try_into()
                        .expect("8 bytes"),
                );
                raw[INCOMPAT_FLAGS..INCOMPAT_FLAGS + 8]
                    .copy_from_slice(&(flags | incompat).to_le_bytes());
            }
            if clear_log {
                raw[so::LOG_ROOT..so::LOG_ROOT + 8].fill(0);
                raw[so::LOG_ROOT_TRANSID..so::LOG_ROOT_TRANSID + 8].fill(0);
                raw[so::LOG_ROOT_LEVEL] = 0;
            }
            if let Some(size) = total_bytes {
                for at in [
                    so::TOTAL_BYTES,
                    so::DEV_ITEM + dev_item_offsets::TOTAL_BYTES,
                ] {
                    raw[at..at + 8].copy_from_slice(&size.to_le_bytes());
                }
            }
            if let Membership::Chunks {
                sys_chunk_array: Some(array),
                ..
            } = membership
            {
                super_write::set_sys_chunk_array(&mut raw, array);
            }
            if let Membership::Chunks { used_on, .. } = membership {
                let at = so::DEV_ITEM + dev_item_offsets::DEVID;
                let own = u64::from_le_bytes(raw[at..at + 8].try_into().expect("8 bytes"));
                if let Some(&(_, bytes_used)) = used_on.iter().find(|&&(id, _)| id == own) {
                    let at = so::DEV_ITEM + dev_item_offsets::BYTES_USED;
                    raw[at..at + 8].copy_from_slice(&bytes_used.to_le_bytes());
                    used_set += 1;
                }
            }
            if let Some((num_devices, total)) = counted {
                raw[so::NUM_DEVICES..so::NUM_DEVICES + 8]
                    .copy_from_slice(&num_devices.to_le_bytes());
                raw[so::TOTAL_BYTES..so::TOTAL_BYTES + 8].copy_from_slice(&total.to_le_bytes());
            }
            if roots.is_none() {
                roots = Some(self.backup_roots(&raw, blocks, commit)?);
            }
            let roots = roots.as_ref().expect("filled above");
            super_write::write_backup(&mut raw, commit.generation, roots);
            super_write::stamp_checksum(&mut raw, self.sb.csum_type);
            images.push((device, raw));
        }
        // A count for a device no superblock written here carries would be
        // a change the chunk tree records and no superblock does.
        if let Membership::Chunks { used_on, .. } = membership {
            if used_set != used_on.len() {
                return Err(Error::UnsupportedFeature(format!(
                    "the bytes used of {} device(s) change, {used_on:?}, and {used_set} of \
                     the superblocks this commit writes are theirs",
                    used_on.len()
                )));
            }
        }
        if let Some((device, dev_item, _, _)) = joined {
            let mut raw = images
                .first()
                .map(|(_, raw)| raw.clone())
                .ok_or(Error::ReadOnly)?;
            raw[so::DEV_ITEM..so::DEV_ITEM + DEV_ITEM_SIZE].copy_from_slice(dev_item);
            super_write::stamp_checksum(&mut raw, self.sb.csum_type);
            images.insert(0, (Arc::clone(device), raw));
        }
        Ok(images)
    }

    /// The roots the commit leaves, for its backup slot (#78).
    ///
    /// The tree and chunk roots are in the superblock image. The extent,
    /// filesystem, device and checksum roots are `ROOT_ITEM`s in the new root
    /// tree, whose blocks are among `blocks` where the commit moved them and
    /// on the device where it did not.
    fn backup_roots(
        &self,
        raw: &[u8],
        blocks: &[PlacedBlock],
        commit: &Commit,
    ) -> Result<super_write::BackupRoots> {
        use crate::btree::{TreeBlock, TreeGeometry};
        use crate::superblock::offsets as so;
        use super_write::BackupRoot;
        let le64 = |at: usize| u64::from_le_bytes(raw[at..at + 8].try_into().expect("8 bytes"));
        let geom = TreeGeometry::from_superblock(&self.sb);
        let read = |logical: u64| -> Result<TreeBlock> {
            match blocks.iter().find(|b| b.logical == logical) {
                Some(b) => TreeBlock::parse(b.bytes.clone(), logical, &geom),
                None => self.read_tree_block(logical),
            }
        };

        const CSUM_TREE: u64 = 7;
        let mut found = std::collections::BTreeMap::new();
        let root = read(commit.root)?;
        let tree = BackupRoot {
            bytenr: commit.root,
            generation: commit.generation,
            level: root.header.level,
        };
        let mut stack = vec![root];
        // A root tree holds a few dozen items; a walk longer than the
        // filesystem has metadata blocks is a cycle, not a tree.
        let mut budget = self.sb.total_bytes / u64::from(self.sb.nodesize.max(1)) + 1;
        while let Some(block) = stack.pop() {
            budget = budget.checked_sub(1).ok_or_else(|| {
                Error::UnsupportedFeature("the root tree being committed loops".into())
            })?;
            if let Some(ptrs) = block.body.key_ptrs() {
                for p in ptrs {
                    stack.push(read(p.blockptr)?);
                }
                continue;
            }
            for item in block.body.items().unwrap_or_default() {
                let id = item.key.objectid;
                if item.key.key_type != crate::fs::ROOT_ITEM_KEY
                    || ![
                        objectid::EXTENT_TREE,
                        objectid::FS_TREE,
                        objectid::DEV_TREE,
                        CSUM_TREE,
                    ]
                    .contains(&id)
                {
                    continue;
                }
                let Some(data) = block.item_data(item).filter(|d| d.len() > root_item::LEVEL)
                else {
                    continue;
                };
                let at = |o: usize| u64::from_le_bytes(data[o..o + 8].try_into().expect("8 bytes"));
                found.insert(
                    id,
                    BackupRoot {
                        bytenr: at(root_item::BYTENR),
                        generation: at(root_item::GENERATION),
                        level: data[root_item::LEVEL],
                    },
                );
            }
        }
        let get = |id: u64| found.get(&id).copied().unwrap_or_default();
        Ok(super_write::BackupRoots {
            tree,
            chunk: BackupRoot {
                bytenr: le64(so::CHUNK_ROOT),
                generation: le64(so::CHUNK_ROOT_GENERATION),
                level: raw[so::CHUNK_ROOT_LEVEL],
            },
            extent: get(objectid::EXTENT_TREE),
            fs: get(objectid::FS_TREE),
            dev: get(objectid::DEV_TREE),
            csum: get(CSUM_TREE),
            total_bytes: le64(so::TOTAL_BYTES),
            bytes_used: le64(so::BYTES_USED),
            num_devices: le64(so::NUM_DEVICES),
        })
    }
}
