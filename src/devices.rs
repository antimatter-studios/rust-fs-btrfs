//! The devices a filesystem spans: adding one, replacing one, and removing
//! one (#303).
//!
//! # Adding a device
//!
//! A device joins a filesystem in one committed transaction, which says
//! so in three places:
//!
//! - a `DEV_ITEM` for it in the **chunk tree**, keyed `(DEV_ITEMS,
//!   DEV_ITEM, devid)`: the devid after the highest the chunk tree holds,
//!   a fresh device UUID, the device's size rounded down to a whole
//!   sector, nothing used, and the filesystem's UUID (its metadata UUID,
//!   when it has one) as every other member's item carries it;
//! - **every member's superblock**: `num_devices` one more and
//!   `total_bytes` grown by the new device's size, each member keeping its
//!   own `dev_item`;
//! - **the new device's superblock**, the pool's with the new device item
//!   as its `dev_item`, at every copy offset the device is large enough to
//!   hold.
//!
//! The chunk tree is copy-on-write like every other tree and its root is
//! named by the superblock, so the commit moves `chunk_root` as a resize
//! does. No chunk is allocated on the new device and the device tree does
//! not change: a `DEV_EXTENT` exists only for a chunk's stripe, and the
//! kernel allocates onto the new device as it needs the space, exactly as
//! after its own `btrfs device add`.
//!
//! # The order of the superblocks
//!
//! The new device's superblocks are written before the members'. A commit
//! cut between the two then leaves one of two whole filesystems: the
//! members at the old generation, one device fewer, never having heard of
//! the new one; or, read through the new device's superblock, the new
//! generation, whose tree blocks were all flushed to the members before
//! any superblock was written. The other order can leave members that
//! count a device which carries no superblock at all, a pool that only
//! mounts degraded.
//!
//! # What it refuses
//!
//! - a device already carrying a superblock of this filesystem: it is a
//!   member, or was one, and adding it twice would give one disk two
//!   devids;
//! - a device no larger than the first MiB, which every Btrfs device keeps
//!   to itself and places no chunk in;
//! - a mount that cannot write, or a device that cannot be written.
//!
//! A device holding some other filesystem is not refused: it is the
//! caller's to decide, as it is for [`crate::mkfs::format`], and
//! [`crate::mkfs::existing_signature`] says what is there.
//!
//! # Replacing a device
//!
//! A replaced device's place is taken whole: the new device gets every
//! byte of every `DEV_EXTENT` the old one holds, at the same physical
//! offset, and then the old device's superblock, so it becomes the same
//! devid with the same device UUID and the same recorded size. That is
//! where the kernel's own `btrfs replace` leaves a pool, and it means
//! nothing else in the filesystem changes: every chunk stripe names the
//! device by devid and UUID, and every device extent by its offset, and
//! all of those still hold. No tree is rewritten and the generation does
//! not move. A larger new device keeps the old one's size until it is
//! resized, as after the kernel's replace.
//!
//! The order is what makes it safe to cut anywhere:
//!
//! 1. every device extent copied, and the new device flushed: until its
//!    superblock is written, nothing reads the new device as a member;
//! 2. the new device's superblocks, and a flush: from here the new device
//!    is the member;
//! 3. the old device's superblocks wiped, and a flush, so the old device is
//!    no longer found as one.
//!
//! Cut between 2 and 3, both devices claim the same devid. The new device
//! completes the pool, and the old device should be wiped before both are
//! attached together.
//!
//! A replace refuses a device smaller than the one it replaces, a device
//! already carrying a superblock of this filesystem, a devid that is not a
//! member, and a mount or a device that cannot write. If a device extent
//! cannot be read from the old member, replacement tries rebuilding it from
//! the other members before retiring it. A missing member is rebuilt by
//! [`Filesystem::rebuild_missing_device`]: a mirrored chunk's stripe from
//! another copy, a RAID5 stripe from the rest of each full stripe, and the
//! rebuilt pool scrubbed before it is handed back. A SINGLE, DUP or RAID0
//! chunk on the missing device has no other copy and is refused before
//! anything is written, as is a RAID6 chunk.
//!
//! # Removing a device
//!
//! A device that holds chunks is emptied first: every block group with a
//! stripe on it is relocated onto the other members (see
//! [`crate::balance`]), each step its own committed transaction. Every
//! group is checked, and room for it found, before the first one moves.
//!
//! The device then leaves in one committed transaction, the add undone: its
//! `DEV_ITEM` deleted from the chunk tree, and every other member's
//! superblock counting one device fewer and its size less. Then the
//! device's own superblocks are wiped, after the commit is flushed: cut
//! before the wipe, the device still carries a superblock of an older
//! generation, which the members' newer one does not count.
//!
//! Single, DUP, RAID1, RAID1C3, RAID1C4, RAID10, RAID5 and RAID6 groups
//! can be moved, data, metadata and system: a device holding a RAID0 group
//! is refused, as is one whose chunks the other members have no room for,
//! which for a mirrored group means a member for each copy, and for a
//! striped one at least four members for RAID10, two for RAID5 and three
//! for RAID6. The last device is
//! refused too, as is a mount that cannot write. An error or a cut part
//! way through the emptying leaves a pool with some groups moved and the
//! device still a member, and the removal can be asked for again.

use std::sync::Arc;

use fs_core::{BlockDevice, BlockRead};

use crate::chunk::{key_type, objectid, ChunkProfile, DiskKey};
use crate::error::{Error, Result};
use crate::fs::Filesystem;
use crate::leaf_edit::OwnedItem;
use crate::super_write::Commit;
use crate::super_write::{self, SUPERBLOCK_SIZE};
use crate::superblock::{dev_item_offsets as o, DEV_ITEM_SIZE, SUPER_OFFSETS};
use crate::transaction::{DataWrite, ItemEdit};

/// How many rounds the plan has to close over its own bookkeeping.
const PLAN_ROUNDS: usize = 64;

/// The first MiB of every device, which Btrfs keeps for itself: the
/// primary superblock is in it, and no device extent starts below it.
pub const RESERVED_BYTES: u64 = 1 << 20;

/// `BTRFS_DEV_EXTENT_KEY`, the device tree's item for one chunk stripe.
const DEV_EXTENT_KEY: u8 = 204;

/// Where a `DEV_EXTENT`'s `length` is.
const DEV_EXTENT_LENGTH: usize = 24;

/// How much of a device extent a replace copies at a time.
const COPY_BYTES: usize = 1 << 20;

/// What a new device's item says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NewDevice {
    /// The id chunk stripes will name it by.
    pub devid: u64,
    /// Its size, a whole number of sectors.
    pub total_bytes: u64,
    /// The filesystem's sector size, its I/O alignment, width and sector.
    pub sectorsize: u32,
    /// Its own UUID.
    pub uuid: [u8; 16],
    /// The filesystem's, as every member's item records it.
    pub fsid: [u8; 16],
}

impl NewDevice {
    /// The device item, as the chunk tree and the device's superblock hold
    /// it: nothing used, and every hint zero.
    pub(crate) fn item(&self) -> Vec<u8> {
        let mut out = vec![0u8; DEV_ITEM_SIZE];
        let mut put64 = |at: usize, v: u64| out[at..at + 8].copy_from_slice(&v.to_le_bytes());
        put64(o::DEVID, self.devid);
        put64(o::TOTAL_BYTES, self.total_bytes);
        let mut put32 = |at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put32(o::IO_ALIGN, self.sectorsize);
        put32(o::IO_WIDTH, self.sectorsize);
        put32(o::SECTOR_SIZE, self.sectorsize);
        out[o::UUID..o::UUID + 16].copy_from_slice(&self.uuid);
        out[o::FSID..o::FSID + 16].copy_from_slice(&self.fsid);
        out
    }
}

impl Filesystem {
    /// Add `device` to the filesystem, as one committed transaction, and
    /// return the devid it was given. The mount becomes the pool's: every
    /// member and the new device, all of them written from here on.
    ///
    /// The device's previous contents are not read and, past its
    /// superblocks, not cleared: nothing in the filesystem points at them
    /// until the kernel allocates a chunk there and writes it.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] unless the mount can write and so can the
    /// device, and [`Error::UnsupportedFeature`] for every refusal the
    /// [module documentation](crate::devices) lists. Nothing is written
    /// unless everything is.
    pub fn add_device(&mut self, device: Arc<dyn BlockDevice>) -> Result<u64> {
        if !device.is_writable() {
            return Err(Error::ReadOnly);
        }
        self.require_writable()?;
        let sectorsize = u64::from(self.sb.sectorsize);
        let size = device.size_bytes() - device.size_bytes() % sectorsize;
        if size <= RESERVED_BYTES {
            return Err(Error::UnsupportedFeature(format!(
                "the device holds {size} bytes, and a Btrfs device keeps its first \
                 {RESERVED_BYTES} to itself: there is no room on it for a chunk"
            )));
        }
        self.refuse_member(&device, "added")?;

        let last = self.last_devid()?;
        let devid = last.checked_add(1).ok_or_else(|| {
            Error::UnsupportedFeature(format!("device {last} is the last devid there is"))
        })?;
        let item = NewDevice {
            devid,
            total_bytes: size,
            sectorsize: self.sb.sectorsize,
            uuid: crate::mkfs::random_uuid(),
            fsid: self.sb.dev_item.fsid,
        }
        .item();

        let key = DiskKey {
            objectid: objectid::DEV_ITEMS,
            key_type: key_type::DEV_ITEM,
            offset: devid,
        };
        let leaf = {
            let reader = self.pool_reader();
            let tree = reader.tree();
            tree.descend(self.sb.chunk_root, &key)?.header.bytenr
        };
        let generation = self.sb.generation.checked_add(1).ok_or_else(|| {
            Error::UnsupportedFeature("the generation counter is exhausted".into())
        })?;
        let write = DataWrite {
            root: objectid::CHUNK_TREE,
            edits: vec![ItemEdit::Put(OwnedItem {
                key,
                data: item.clone(),
            })],
            ..Default::default()
        };
        let plan = self.plan_transaction_closed_with(&[leaf], &write, PLAN_ROUNDS)?;
        let blocks = self.render_plan_with(&plan, &write, generation)?;
        let root = self.planned_root(&plan).ok_or_else(|| {
            Error::UnsupportedFeature("adding a device's plan does not move the root tree".into())
        })?;
        let chunk_root = self.planned_chunk_root(&plan).ok_or_else(|| {
            Error::UnsupportedFeature("adding a device's plan does not move the chunk tree".into())
        })?;
        let bytes_used = match plan.usage_delta(u64::from(self.sb.nodesize)) {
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
        self.commit_adding_device(
            &blocks,
            &Commit {
                generation,
                root,
                bytes_used,
                chunk_root: Some(chunk_root),
                chunk_root_generation: Some(generation),
                invalidate_free_space_tree: false,
                ..Default::default()
            },
            &device,
            &item,
        )?;
        let mut members = self.write_devices();
        members.push(device);
        *self = Filesystem::mount_pool_rw(members)?;
        Ok(devid)
    }

    /// Replace device `devid` with `target`, which takes its place whole:
    /// its devid, its device UUID, its recorded size and every byte of
    /// every device extent on it. The old device's superblocks are wiped,
    /// and the mount becomes the pool's with `target` in the old device's
    /// place.
    ///
    /// Nothing but the two devices is written, and nothing the pool reads
    /// until every device extent is copied; the [module
    /// documentation](crate::devices) gives the order and what a cut
    /// leaves.
    /// If an extent read fails in an ordinary pool, use the same verified
    /// reconstruction as [Self::rebuild_missing_device] on the survivors.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] unless the mount can write and so can `target`,
    /// and [`Error::UnsupportedFeature`] for every refusal the module
    /// documentation lists, each before anything is written.
    pub fn replace_device(&mut self, devid: u64, target: Arc<dyn BlockDevice>) -> Result<()> {
        if !target.is_writable() {
            return Err(Error::ReadOnly);
        }
        self.require_writable()?;
        let source = if self.writable_pool.is_empty() {
            self.writable
                .clone()
                .filter(|_| devid == self.sb.dev_item.devid)
        } else {
            self.writable_pool.get(&devid).cloned()
        }
        .ok_or_else(|| {
            Error::UnsupportedFeature(format!("device {devid} is not a member of this filesystem"))
        })?;
        self.refuse_member(&target, "the replacement")?;

        // The old device's own superblock, which the new device is given
        // as it stands: it names the devid, the device UUID and the size.
        let (sb, copy) = crate::superblock::read_superblock(&*source)?;
        if copy != 0 || sb.generation != self.sb.generation || sb.dev_item.devid != devid {
            return Err(Error::UnsupportedFeature(format!(
                "device {devid}'s primary superblock is not the pool's current one; the pool \
                 should be checked before a device of it is replaced"
            )));
        }
        let mut primary = vec![0u8; SUPERBLOCK_SIZE];
        source.read_at(SUPER_OFFSETS[0], &mut primary)?;

        let sectorsize = u64::from(self.sb.sectorsize);
        let size = target.size_bytes() - target.size_bytes() % sectorsize;
        let need = sb.dev_item.total_bytes;
        if size < need {
            return Err(Error::UnsupportedFeature(format!(
                "the replacement holds {size} bytes, fewer than the {need} of device {devid}"
            )));
        }
        let extents = self.device_extents(devid)?;
        if let Some(&(start, len)) = extents
            .iter()
            .find(|&&(start, len)| start.checked_add(len).is_none_or(|end| end > need))
        {
            return Err(Error::UnsupportedFeature(format!(
                "device {devid} has an extent of {len} bytes at {start}, past its {need} bytes"
            )));
        }

        // 1. Every device extent, at the offset it has on the old device.
        let mut buf = vec![0u8; COPY_BYTES];
        for &(start, len) in &extents {
            let mut done = 0u64;
            while done < len {
                let n = usize::try_from(len - done).map_or(COPY_BYTES, |n| n.min(COPY_BYTES));
                if let Err(error) = source.read_at(start + done, &mut buf[..n]) {
                    if self.writable_pool.len() < 2 || !self.seed_pool.is_empty() {
                        return Err(error.into());
                    }
                    let survivors = self
                        .writable_pool
                        .iter()
                        .filter(|(id, _)| **id != devid)
                        .map(|(_, device)| Arc::clone(device))
                        .collect();
                    let rebuilt = Self::rebuild_missing_device(survivors, devid, target)?;
                    wipe_superblocks(&source)?;
                    *self = rebuilt;
                    return Ok(());
                }
                target.write_at(start + done, &buf[..n])?;
                done += n as u64;
            }
        }
        target.flush()?;

        // 2. The old device's superblock, at every copy the new one holds.
        for &offset in &SUPER_OFFSETS {
            if offset + SUPERBLOCK_SIZE as u64 > target.size_bytes() {
                continue;
            }
            let mut image = primary.clone();
            super_write::set_bytenr(&mut image, offset);
            super_write::stamp_checksum(&mut image, self.sb.csum_type);
            target.write_at(offset, &image)?;
        }
        target.flush()?;

        // 3. The old device is no longer one.
        wipe_superblocks(&source)?;

        let members = if self.writable_pool.is_empty() {
            vec![target]
        } else {
            self.writable_pool
                .iter()
                .map(|(id, d)| {
                    if *id == devid {
                        Arc::clone(&target)
                    } else {
                        Arc::clone(d)
                    }
                })
                .chain(self.seed_pool.values().cloned())
                .collect()
        };
        *self = Filesystem::mount_pool_rw(members)?;
        Ok(())
    }

    /// Rebuild missing device `devid` of a pool onto the blank device
    /// `target`, from the members still there (`survivors`), as the
    /// kernel's `btrfs replace start <devid> <target>` on a pool mounted
    /// `-o degraded` does (#816, POOL-05). The result is the pool's mount
    /// with `target` as device `devid`.
    ///
    /// `target` takes the missing device's place whole: its devid, its
    /// device UUID and its recorded size, read from the chunk tree's
    /// `DEV_ITEM`, and every device extent on it at the offset the device
    /// tree gives. Each extent's bytes come from the chunk's other stripes:
    /// a copy of a mirrored chunk (RAID1, RAID1C3, RAID1C4, the other half
    /// of a RAID10 pair), or a RAID5 element computed again from the rest
    /// of its full stripe, data or parity. No survivor is written, no tree
    /// changes and the generation does not move, so the survivors' own
    /// superblocks still describe the pool exactly.
    ///
    /// The rebuilt pool is then scrubbed before it is handed back: every
    /// tree block is checked against its header and checksum and every
    /// summed data sector against its checksum, on every copy and every
    /// parity stripe. A copy that was already bad on a survivor is not
    /// made good by being copied, so any error refuses the rebuild and the
    /// target's superblocks are wiped again, leaving it no member.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] unless `target` and every survivor can write.
    /// [`Error::UnsupportedFeature`], before `target` is written, for a
    /// devid one of the survivors still carries or the chunk tree has no
    /// item for; a target that already carries a superblock of this
    /// filesystem or is smaller than the missing device; and a chunk the
    /// survivors cannot rebuild: a SINGLE, DUP or RAID0 chunk with a stripe
    /// on the missing device has no other copy, and a RAID6 chunk is not
    /// rebuilt here. After `target` is written, for a scrub error, as above.
    pub fn rebuild_missing_device(
        survivors: Vec<Arc<dyn BlockDevice>>,
        devid: u64,
        target: Arc<dyn BlockDevice>,
    ) -> Result<Filesystem> {
        if !target.is_writable() || survivors.iter().any(|d| !d.is_writable()) {
            return Err(Error::ReadOnly);
        }
        let read: Vec<Arc<dyn BlockRead>> = survivors
            .iter()
            .map(|d| Arc::clone(d) as Arc<dyn BlockRead>)
            .collect();
        let fs = Filesystem::mount_pool_degraded(read)?;
        if fs.devices.contains_key(&devid) {
            return Err(Error::UnsupportedFeature(format!(
                "device {devid} is given, so it is not missing; replace it instead"
            )));
        }
        if let Ok((sb, _)) = crate::superblock::read_superblock(&*target) {
            if sb.fsid == fs.sb.fsid {
                return Err(Error::UnsupportedFeature(format!(
                    "the replacement already carries a superblock of this filesystem, as \
                     device {}: it is a member, or was one, and must be wiped first",
                    sb.dev_item.devid
                )));
            }
        }
        let key = DiskKey {
            objectid: objectid::DEV_ITEMS,
            key_type: key_type::DEV_ITEM,
            offset: devid,
        };
        let item = fs
            .pool_reader()
            .tree()
            .search(fs.sb.chunk_root, &key)?
            .ok_or_else(|| {
                Error::UnsupportedFeature(format!("the chunk tree has no item for device {devid}"))
            })?
            .data;
        let need = crate::superblock::DevItem::parse(&item)?.total_bytes;
        let sectorsize = u64::from(fs.sb.sectorsize);
        let size = target.size_bytes() - target.size_bytes() % sectorsize;
        if size < need {
            return Err(Error::UnsupportedFeature(format!(
                "the replacement holds {size} bytes, fewer than the {need} of device {devid}"
            )));
        }

        // Every stripe on the missing device, and how it is rebuilt, all
        // checked before the first byte is written.
        let extents: std::collections::BTreeMap<u64, u64> =
            fs.device_extents(devid)?.into_iter().collect();
        let mut jobs = Vec::new();
        for chunk in fs.map.chunks() {
            for (k, stripe) in chunk.stripes.iter().enumerate() {
                if stripe.devid != devid {
                    continue;
                }
                let profile = chunk.profile()?;
                let n = usize::from(chunk.num_stripes);
                let sources: Vec<usize> = match profile {
                    ChunkProfile::Raid1 | ChunkProfile::Raid1c3 | ChunkProfile::Raid1c4 => {
                        (0..n).filter(|&j| j != k).collect()
                    }
                    ChunkProfile::Raid10 => {
                        let sub = usize::from(chunk.sub_stripes.max(1));
                        let first = k - k % sub;
                        (first..first + sub).filter(|&j| j != k).collect()
                    }
                    ChunkProfile::Raid5 => (0..n).filter(|&j| j != k).collect(),
                    other => {
                        return Err(Error::UnsupportedFeature(format!(
                            "the {} chunk at {} has a stripe on missing device {devid}, and \
                             {} has no other copy of it to rebuild from",
                            other.name(),
                            chunk.logical,
                            if other == ChunkProfile::Raid6 {
                                "a RAID6 rebuild is not implemented, so this"
                            } else {
                                "the pool"
                            }
                        )))
                    }
                };
                let present: Vec<usize> = sources
                    .iter()
                    .copied()
                    .filter(|&j| {
                        chunk.stripes[j].devid != devid
                            && fs.devices.contains_key(&chunk.stripes[j].devid)
                    })
                    .collect();
                let parity = profile == ChunkProfile::Raid5;
                if present.is_empty() || (parity && present.len() != sources.len()) {
                    return Err(Error::UnsupportedFeature(format!(
                        "the {} chunk at {} cannot be rebuilt: the stripes it needs are not \
                         all on the devices given",
                        profile.name(),
                        chunk.logical
                    )));
                }
                let len = *extents.get(&stripe.offset).ok_or_else(|| {
                    Error::UnsupportedFeature(format!(
                        "the {} chunk at {} has a stripe at {} on device {devid} that the \
                         device tree has no extent for",
                        profile.name(),
                        chunk.logical,
                        stripe.offset
                    ))
                })?;
                if stripe.offset.checked_add(len).is_none_or(|end| end > need) {
                    return Err(Error::UnsupportedFeature(format!(
                        "device {devid} has a stripe of {len} bytes at {}, past its {need} bytes",
                        stripe.offset
                    )));
                }
                let sources: Vec<(Arc<dyn BlockRead>, u64)> = present
                    .iter()
                    .map(|&j| {
                        let s = &chunk.stripes[j];
                        (Arc::clone(&fs.devices[&s.devid]), s.offset)
                    })
                    .collect();
                jobs.push((stripe.offset, len, parity, sources));
            }
        }

        // 1. Every stripe, at the offset it had on the missing device.
        let mut buf = vec![0u8; COPY_BYTES];
        let mut other = vec![0u8; COPY_BYTES];
        for (offset, len, parity, sources) in &jobs {
            let mut done = 0u64;
            while done < *len {
                let n = usize::try_from(len - done).map_or(COPY_BYTES, |n| n.min(COPY_BYTES));
                let (first, rest) = sources.split_first().expect("a source, checked above");
                first.0.read_at(first.1 + done, &mut buf[..n])?;
                if *parity {
                    for (dev, at) in rest {
                        dev.read_at(at + done, &mut other[..n])?;
                        for (b, o) in buf[..n].iter_mut().zip(&other[..n]) {
                            *b ^= o;
                        }
                    }
                }
                target.write_at(offset + done, &buf[..n])?;
                done += n as u64;
            }
        }
        target.flush()?;

        // 2. A survivor's superblock with the missing device's item as its
        // own, at every copy the new device holds.
        let mut primary = vec![0u8; SUPERBLOCK_SIZE];
        let first = Arc::clone(fs.devices.values().next().expect("a survivor"));
        first.read_at(SUPER_OFFSETS[0], &mut primary)?;
        let at = crate::superblock::offsets::DEV_ITEM;
        primary[at..at + DEV_ITEM_SIZE].copy_from_slice(&item[..DEV_ITEM_SIZE]);
        for &offset in &SUPER_OFFSETS {
            if offset + SUPERBLOCK_SIZE as u64 > target.size_bytes() {
                continue;
            }
            let mut image = primary.clone();
            super_write::set_bytenr(&mut image, offset);
            super_write::stamp_checksum(&mut image, fs.sb.csum_type);
            target.write_at(offset, &image)?;
        }
        target.flush()?;
        drop(fs);

        // 3. The whole pool, scrubbed: what was copied is what verifies.
        let mut members = survivors;
        members.push(Arc::clone(&target));
        let rebuilt = Filesystem::mount_pool_rw(members.clone()).and_then(|fs| {
            let report = fs.scrub()?;
            if let Some(e) = report.errors.first() {
                return Err(Error::UnsupportedFeature(format!(
                    "the rebuilt pool does not scrub clean ({} errors, the first at {}: {}); \
                     a survivor's copy was already bad, and the rebuild is undone",
                    report.errors.len(),
                    e.logical,
                    e.detail
                )));
            }
            Ok(fs)
        });
        match rebuilt {
            Ok(fs) => Ok(fs),
            Err(e) => {
                wipe_superblocks(&target)?;
                Err(e)
            }
        }
    }

    /// Remove device `devid` from the filesystem: relocate every block
    /// group on it onto the other members, drop it in one committed
    /// transaction, and wipe its superblocks. The mount becomes the one of
    /// the devices that are left.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] unless the mount can write, and
    /// [`Error::UnsupportedFeature`] for a devid that is not a member, the
    /// last device, a device holding a group that cannot be relocated, and
    /// one whose groups the other members have no room for, each before
    /// anything is written.
    pub fn remove_device(&mut self, devid: u64) -> Result<()> {
        self.require_writable()?;
        let Some(device) = self.writable_pool.get(&devid).cloned() else {
            return Err(Error::UnsupportedFeature(
                if self.writable_pool.is_empty() && devid == self.sb.dev_item.devid {
                    format!("device {devid} is the filesystem's only device")
                } else {
                    format!("device {devid} is not a member of this filesystem")
                },
            ));
        };
        if !self.device_extents(devid)?.is_empty() {
            self.evacuate_device(devid)?;
        }
        let left = self.device_extents(devid)?;
        if !left.is_empty() {
            return Err(Error::UnsupportedFeature(format!(
                "device {devid} still holds {} device extents after balance moved its chunks",
                left.len()
            )));
        }

        let key = DiskKey {
            objectid: objectid::DEV_ITEMS,
            key_type: key_type::DEV_ITEM,
            offset: devid,
        };
        let (item, leaf) = {
            let reader = self.pool_reader();
            let tree = reader.tree();
            let item = tree
                .search(self.sb.chunk_root, &key)?
                .ok_or_else(|| {
                    Error::UnsupportedFeature(format!(
                        "the chunk tree has no item for device {devid}"
                    ))
                })?
                .data;
            (item, tree.descend(self.sb.chunk_root, &key)?.header.bytenr)
        };
        let size = crate::superblock::DevItem::parse(&item)?.total_bytes;
        let generation = self.sb.generation.checked_add(1).ok_or_else(|| {
            Error::UnsupportedFeature("the generation counter is exhausted".into())
        })?;
        let write = DataWrite {
            root: objectid::CHUNK_TREE,
            edits: vec![ItemEdit::Delete(key)],
            ..Default::default()
        };
        let plan = self.plan_transaction_closed_with(&[leaf], &write, PLAN_ROUNDS)?;
        let blocks = self.render_plan_with(&plan, &write, generation)?;
        let root = self.planned_root(&plan).ok_or_else(|| {
            Error::UnsupportedFeature("removing a device's plan does not move the root tree".into())
        })?;
        let chunk_root = self.planned_chunk_root(&plan).ok_or_else(|| {
            Error::UnsupportedFeature(
                "removing a device's plan does not move the chunk tree".into(),
            )
        })?;
        let bytes_used = match plan.usage_delta(u64::from(self.sb.nodesize)) {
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
        self.commit_removing_device(
            &blocks,
            &Commit {
                generation,
                root,
                bytes_used,
                chunk_root: Some(chunk_root),
                chunk_root_generation: Some(generation),
                invalidate_free_space_tree: false,
                ..Default::default()
            },
            devid,
            size,
        )?;

        // The device is no longer counted; now it no longer says it is one.
        wipe_superblocks(&device)?;

        let members = self
            .writable_pool
            .iter()
            .filter(|(id, _)| **id != devid)
            .map(|(_, d)| Arc::clone(d))
            .collect();
        *self = Filesystem::mount_pool_rw(members)?;
        Ok(())
    }

    /// Refuse `device` when it already carries a superblock of this
    /// filesystem: it is a member, or was one, and one disk must not hold
    /// two places in the pool.
    fn refuse_member(&self, device: &Arc<dyn BlockDevice>, what: &str) -> Result<()> {
        if let Ok((sb, _)) = crate::superblock::read_superblock(&**device) {
            if sb.fsid == self.sb.fsid {
                return Err(Error::UnsupportedFeature(format!(
                    "the device {what} already carries a superblock of this filesystem, as \
                     device {}: it is a member, or was one, and must be wiped first",
                    sb.dev_item.devid
                )));
            }
        }
        Ok(())
    }

    /// Every `(physical, length)` the device tree records on device
    /// `devid`, in offset order.
    fn device_extents(&self, devid: u64) -> Result<Vec<(u64, u64)>> {
        let root = self.tree_root(objectid::DEV_TREE)?;
        let reader = self.pool_reader();
        let tree = reader.tree();
        let mut extents = Vec::new();
        let mut bad = None;
        tree.for_each(root, &mut |k: &DiskKey, data: &[u8]| {
            if k.objectid == devid && k.key_type == DEV_EXTENT_KEY {
                match data.get(DEV_EXTENT_LENGTH..DEV_EXTENT_LENGTH + 8) {
                    Some(b) => {
                        extents.push((k.offset, u64::from_le_bytes(b.try_into().expect("8 bytes"))))
                    }
                    None => bad = Some(k.offset),
                }
            }
            Ok(true)
        })?;
        if let Some(at) = bad {
            return Err(Error::UnsupportedFeature(format!(
                "device {devid}'s extent at {at} is too short to say its length"
            )));
        }
        Ok(extents)
    }

    /// The highest devid the chunk tree has a `DEV_ITEM` for.
    fn last_devid(&self) -> Result<u64> {
        let reader = self.pool_reader();
        let tree = reader.tree();
        let mut last = None;
        tree.for_each(self.sb.chunk_root, &mut |k: &DiskKey, _: &[u8]| {
            if k.objectid == objectid::DEV_ITEMS && k.key_type == key_type::DEV_ITEM {
                last = last.max(Some(k.offset));
            }
            Ok(true)
        })?;
        last.ok_or_else(|| {
            Error::UnsupportedFeature("the chunk tree holds no device item at all".into())
        })
    }
}

/// Zero every superblock copy `device` holds, and flush, so that no scan
/// finds it as a member of anything.
fn wipe_superblocks(device: &Arc<dyn BlockDevice>) -> Result<()> {
    let blank = vec![0u8; SUPERBLOCK_SIZE];
    for &offset in &SUPER_OFFSETS {
        if offset + SUPERBLOCK_SIZE as u64 > device.size_bytes() {
            continue;
        }
        device.write_at(offset, &blank)?;
    }
    device.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::superblock::DevItem;

    /// The item reads back, through the parser the mount uses, as the
    /// device it was made for: every field where `btrfs_dev_item` has it.
    #[test]
    fn a_new_device_item_reads_back_as_the_device() {
        let new = NewDevice {
            devid: 3,
            total_bytes: 256 << 20,
            sectorsize: 4096,
            uuid: [0x11; 16],
            fsid: [0x22; 16],
        };
        let item = new.item();
        assert_eq!(item.len(), DEV_ITEM_SIZE);
        let parsed = DevItem::parse(&item).expect("a device item");
        assert_eq!(parsed.devid, 3);
        assert_eq!(parsed.total_bytes, 256 << 20);
        assert_eq!(parsed.bytes_used, 0);
        assert_eq!(
            (parsed.io_align, parsed.io_width, parsed.sector_size),
            (4096, 4096, 4096)
        );
        assert_eq!(
            (
                parsed.dev_type,
                parsed.generation,
                parsed.start_offset,
                parsed.dev_group
            ),
            (0, 0, 0, 0)
        );
        assert_eq!((parsed.seek_speed, parsed.bandwidth), (0, 0));
        assert_eq!(parsed.uuid, [0x11; 16]);
        assert_eq!(parsed.fsid, [0x22; 16]);
    }
}
