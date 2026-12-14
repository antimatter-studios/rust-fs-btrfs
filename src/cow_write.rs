//! Writing an ordinary, copy-on-write file (#61).
//!
//! [`crate::write`] overwrites a `nodatacow` file where its bytes lie.
//! Every other file is copy-on-write: an extent, once committed, is never
//! changed, so writing a byte of one means a new extent holding the new
//! bytes, the file's item pointed at it, and the old one released — then
//! all of that committed as one transaction, so a crash leaves either the
//! old file or the new one and never a mixture.
//!
//! # What a write does
//!
//! For each extent item the range touches:
//!
//! 1. **A new extent** is found in a data block group
//!    (`Filesystem::find_data_extents`), as long as the bytes the item
//!    covers, and filled with them — the old contents with the write
//!    applied. The copy is the item's window of the old extent, not the
//!    whole of it, so the new item references all of its extent from
//!    offset zero. A file that asks for compression (`chattr +c`, the
//!    compression property, or a mount set to compress) has its copy
//!    stored compressed, as zlib, LZO or zstd in the kernel's framing for
//!    each and padded to a sector, when that saves a sector (#265); the
//!    old extent may be compressed or not, since the copy is made from
//!    its decoded bytes. A compressed extent decodes to at most one
//!    compression unit (128 KiB), so a longer copy is split into units,
//!    each a new extent of its own and each compressed or not on its own
//!    account, as the kernel stores a long range (#357). The first LZO or
//!    zstd extent on a volume sets that algorithm's incompatible feature
//!    flag, in the same commit.
//! 2. **The file's `EXTENT_DATA` item** is pointed at the copy, or at a
//!    split copy's first unit, in place: the item keeps its size. Each
//!    further unit gets an item of its own, inserted after it, and a leaf
//!    that overflows is split.
//! 3. **The extent tree** gains an `EXTENT_ITEM` for each new extent, with
//!    an inline `EXTENT_DATA_REF` back to the file, and loses the old
//!    extent's — once, when two of the write's items named it. An old
//!    extent with references the write does not replace — a reflink's, or
//!    another item of this file outside the range — keeps its record, less
//!    this item's reference, and stays for them (#261).
//! 4. **The free-space tree** and the **block groups' `used`** follow, and
//!    the superblock's `bytes_used` moves by the copies' length less that
//!    of the extents released.
//! 5. **The checksum tree** loses the released extents' digests — an
//!    `EXTENT_CSUM` item covering one is deleted, or cut down to the
//!    sectors of its neighbours it also covers — and, unless the file is
//!    `nodatasum`, gains one digest per sector of the copy, in the
//!    volume's checksum algorithm (#261). An extent kept for its other
//!    references keeps its digests.
//! 6. **The inode** is stamped with the transaction, a new change count
//!    and new change and modification times. A write into a hole, or past
//!    the end of the file, adds the sectors it allocates to `nbytes`; one
//!    past the end moves `size` to where it stops (#432). One that starts
//!    past the end leaves a gap, an implicit hole with no item; first, as
//!    the kernel does, the old last sector is copied with zeros past the
//!    old end when the write does not cover it (#433), and is allocated
//!    when it lay in a hole (#526). Without the no-holes feature, explicit
//!    hole items keep the ranges before and after each fill, trimmed or
//!    split in the same transaction (#434), and the gap a write past the
//!    end leaves is a hole item of its own, from the sector after the old
//!    end to the one the write starts in, beside any hole item already
//!    ending there and around any item already past the end, as the kernel
//!    inserts it (#436, #526).
//!
//! The data goes to every mirror first; then the tree blocks, a flush,
//! the superblocks and a flush, in [`Filesystem::commit`]'s order. Until
//! the superblocks land, nothing points at the new extent.
//!
//! # What it refuses
//!
//! Each refusal is a case not yet written, named so a caller can tell
//! which it met:
//!
//! - an emptied tree block a snapshot shares; empty unshared leaves and
//!   nodes leave their tree, and an empty root becomes a leaf (#546–#548);
//! - a growing write that crosses a hole into kept preallocation from a
//!   compressed or encoded regular extent. For an unencoded extent the dirty
//!   sectors are copied and its untouched prefix is retained (#772). With an
//!   old end partway through a sector, the dirty regular window joins the
//!   adjacent hole's copy; with an aligned old end it stays separate. A
//!   preallocated old last sector left by shrinking truncate is zeroed in
//!   place in the write's transaction
//!   (#773), without exposing its new reference to a second write;
//! - a **preallocated** extent the write cuts off a sector boundary, or one
//!   another reference shares, or an **inline** one the write does not
//!   lie within, or one that is encrypted or encoded: each changes the
//!   item's kind, not only where it points. A write within inline data
//!   rewrites that item, and the file stays inline (#437); compressed
//!   inline data is decoded, written and encoded again (#438); a write
//!   that grows the file past what inline data holds, or starts past its
//!   end, moves that data into a regular extent at offset 0 with the
//!   write, as the kernel does (#507); a write
//!   covering the whole of a preallocated item is written where its
//!   extent lies, and the item becomes regular in place (#535); one
//!   covering its first or last sectors splits it in two over the same
//!   extent (#536), and one strictly inside it splits it in three (#537);
//!   a write spanning one of its edges is written in two at that edge
//!   (#638), and so is a growing write that starts in an item kept past
//!   the end and runs past that item's end (#639);
//! - an extent another reference shares whose reference from this file
//!   is held anywhere but inline in its record: which entry to count
//!   down is not known.
//!
//! A write in a `nodatacow` file goes to [`Filesystem::write_at`], which
//! writes in place and commits nothing.

use std::collections::{BTreeMap, BTreeSet};

use crate::chunk::{objectid, DiskKey};
use crate::compression::Compression;
use crate::error::{Error, Result};
use crate::fs::{Filesystem, EXTENT_DATA_KEY, EXTENT_PREALLOC, EXTENT_REGULAR};
use crate::inode::{Inode, INODE_ITEM_KEY, INODE_NODATACOW, INODE_NODATASUM};
use crate::leaf_edit::OwnedItem;
use crate::super_write::Commit;
use crate::transaction::{DataAdd, DataMove, DataRelease, DataShare, DataWrite, ItemEdit};
use crate::write::window_inside_extent;

/// How many rounds a write's plan has to close over its own bookkeeping.
/// Each round adds the extent and free-space leaves the last one's moves
/// dirtied; a write that has not settled in this many is refused.
const PLAN_ROUNDS: usize = 64;

/// One extent item the write replaces, as the planner found it.
#[derive(Debug, Clone, Copy)]
struct Target {
    /// The item's key offset: where in the file it begins.
    start: u64,
    /// How much of the file it covers, its `num_bytes`.
    len: u64,
    /// The extent it references.
    extent_start: u64,
    /// That extent's length, from the extent tree.
    extent_len: u64,
    /// Where in that extent the item's window begins.
    extent_offset: u64,
    /// Whether the extent keeps references the write does not replace:
    /// a reflink's, or another item of this file outside the range
    /// (#261). It then loses this item's reference and stays.
    shared: bool,
    /// A span of a hole, whole sectors of it, with no allocated extent:
    /// its copy is a new extent with an item of its own, and adds its
    /// length to the inode's `nbytes` (#261). Explicit hole items are
    /// trimmed or split around the copy on a volume without NO_HOLES.
    hole: bool,
    /// The length of the inline data this target's copy replaces, which
    /// leaves the inode's `nbytes` as the copy's length is added (#422);
    /// zero for every other target.
    inline: u64,
}

/// One extent of a write's copies: a whole item's copy, or one unit of a
/// copy split into several (#357).
struct Piece {
    /// The index of the item it copies, in the write's targets.
    target: usize,
    /// Where in the file it begins.
    file_offset: u64,
    /// How much of the file it covers.
    len: u64,
    /// The bytes it is stored as.
    bytes: Vec<u8>,
    /// Its compression type, as the item records it.
    compression: u8,
}

/// How a copy-on-write write differs from the ordinary one.
#[derive(Debug, Clone, Copy, Default)]
struct Copying {
    /// Leave the size where it is: the write is the zeros past the old end of
    /// the last sector, ahead of a write elsewhere (#767).
    keep_size: bool,
    /// The start of the preallocated item the write reaches from a hole, which
    /// the copy runs on over, to the write's last sector (#767).
    through: Option<u64>,
    sectors: bool,
    /// The size the file is left with, when past the write's end: a truncate
    /// growing the file in the write's own commit.
    size: u64,
}

/// What a copy does to the preallocated items it runs over (#767).
#[derive(Debug, Default)]
struct PreallocCuts {
    /// Each item deleted, and each one's remainder put back.
    edits: Vec<ItemEdit>,
    /// Each extent whose one item goes.
    releases: Vec<DataRelease>,
    /// How many bytes of `nbytes` those items no longer cover.
    bytes: u64,
    shares: Vec<DataShare>,
    unrefs: Vec<DataRelease>,
}

/// What an extent item holds, as far as a growing write's path depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpanKind {
    /// A preallocated extent.
    Prealloc,
    /// An explicit hole, on a volume without no-holes.
    Hole,
    /// Written data, compressed or not.
    Data,
}

/// The file range one extent item covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    start: u64,
    end: u64,
    kind: SpanKind,
}

impl Span {
    fn holds(&self, at: u64) -> bool {
        self.start <= at && at < self.end
    }
}

/// How a write reaches a preallocated item it starts before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreallocReach {
    /// Where that item starts.
    at: u64,
    /// The write copies on through it, rather than being written in two here.
    through: bool,
    /// A hole lies between the write's start and the item.
    over_hole: bool,
}

impl Filesystem {
    /// Write `data` at `offset` in a regular file, and commit it.
    ///
    /// A `nodatacow` file is written in place, exactly as
    /// [`Filesystem::write_at`] does, where every byte of the range lies in
    /// an extent it already has. A write that grows it, or meets a hole,
    /// preallocation or inline data, allocates as below, with no checksums
    /// and no compression, as the kernel's nocow writeback falls back to
    /// allocating (#900); later writes go in place. Any other file is written
    /// copy-on-write, as one committed transaction per call — see the
    /// [module documentation](crate::cow_write) for what that changes and what it
    /// still refuses. Nothing is written unless the whole range can be.
    ///
    /// Takes `&mut self` because a commit moves the trees this mount
    /// reads: once it lands, the mount is reopened on the new
    /// generation, so the next read or write starts from what was just
    /// committed rather than from the superseded roots.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] unless mounted with [`Filesystem::mount_rw`],
    /// [`Error::NotAFile`] for anything but a regular file, and
    /// [`Error::UnsupportedFeature`] naming the case for every refusal.
    /// If reopening the mount after the commit fails, the write is
    /// committed and the error is returned; this handle then still reads
    /// the previous generation and must be dropped.
    pub fn write(&mut self, ino: u64, offset: u64, data: &[u8]) -> Result<usize> {
        if self.writable.is_none() && self.subvolume_writes.is_some() {
            return self.writing_subvolume(|fs| fs.write(ino, offset, data));
        }
        self.require_writable()?;
        if data.is_empty() {
            return Ok(0);
        }
        let inode = self.read_inode(ino)?;
        if !inode.is_regular_file() {
            return Err(Error::NotAFile);
        }
        crate::verity::refuse_mutation(ino, inode.flags)?;
        if inode.flags & INODE_NODATACOW != 0
            && self.nodatacow_has_blocks(&inode, offset, data.len())?
        {
            if self.written_tree() != objectid::FS_TREE {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino} is nodatacow, and writing one in place is only implemented \
                     in the top-level subvolume"
                )));
            }
            return self.write_at(ino, offset, data);
        }
        // A nodatacow write that meets a hole, preallocation, inline data
        // or the end of the file has no blocks to overwrite there, so it
        // allocates, as the kernel's nocow writeback falls back to
        // allocating (#900): one transaction, with no checksums for a
        // nodatasum file and no compression (`compression_for`).
        self.write_cow(&inode, offset, data, false)
    }

    /// Whether every byte of `[offset, offset + len)` of nodatacow `inode`
    /// lies inside its size, in an extent with blocks behind it. Such a
    /// write goes in place, with all of `write_at`'s refusals; any other
    /// allocates.
    fn nodatacow_has_blocks(&self, inode: &Inode, offset: u64, len: usize) -> Result<bool> {
        let Some(end) = offset.checked_add(len as u64) else {
            return Ok(true);
        };
        if end > inode.size {
            return Ok(false);
        }
        let pieces = self.file_extents(inode.ino)?;
        let mut pos = offset;
        while pos < end {
            let Some(piece) = pieces
                .iter()
                .find(|p| pos >= p.start && pos < p.start + p.len)
            else {
                return Ok(false);
            };
            if piece.inline || (piece.logical.is_none() && !piece.compressed) {
                return Ok(false);
            }
            pos = piece.start + piece.len;
        }
        Ok(true)
    }

    /// Write `data` at `offset` in a copy-on-write file whose data is
    /// inline, moving that data into a regular extent at offset 0 that
    /// holds it, the write, and zeros to the end of the sector the write
    /// ends in, as the kernel does when inline data outgrows its item
    /// (#422). A write that starts two sectors or more in moves the data
    /// into a first-sector extent of its own and leaves a hole before the
    /// write's extent (#592). The write must reach past the inline data.
    ///
    /// The file ends at `size` when that is past the write, in the same
    /// commit: [`Filesystem::truncate`] growing a file writes the rest of
    /// its first sector and leaves the rest a hole.
    pub(crate) fn write_moving_inline(
        &mut self,
        ino: u64,
        offset: u64,
        data: &[u8],
        size: u64,
    ) -> Result<usize> {
        let inode = self.read_inode(ino)?;
        if inode.flags & INODE_NODATACOW != 0 {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino} is nodatacow and holds inline data, and moving that data into \
                 an extent is only implemented for a copy-on-write file"
            )));
        }
        let growing = Copying {
            size,
            ..Copying::default()
        };
        self.write_cow_copying(&inode, offset, data, true, growing)
    }

    /// Write `zeros` from the end of `inode` to the end of its last sector,
    /// and leave the file `size` bytes long, as one commit.
    pub(crate) fn grow_past_last_sector(
        &mut self,
        inode: &Inode,
        zeros: &[u8],
        size: u64,
    ) -> Result<()> {
        if inode.flags & INODE_NODATACOW != 0 {
            return Err(Error::UnsupportedFeature(format!(
                "inode {} is nodatacow, and growing it past the sector it ends inside \
                 allocates",
                inode.ino
            )));
        }
        let sector = u64::from(self.sb.sectorsize);
        let from = inode.size - inode.size % sector;
        if self.prealloc_holds(inode.ino, from, from + sector)? {
            let summed = inode.flags & INODE_NODATASUM == 0;
            if self
                .write_prealloc(inode, inode.size, zeros, summed, size)?
                .is_some()
            {
                return Ok(());
            }
        }
        let growing = Copying {
            size,
            ..Copying::default()
        };
        self.write_cow_copying(inode, inode.size, zeros, false, growing)
            .map(|_| ())
    }

    fn write_cow(
        &mut self,
        inode: &Inode,
        offset: u64,
        data: &[u8],
        move_inline: bool,
    ) -> Result<usize> {
        let ino = inode.ino;
        let summed = inode.flags & INODE_NODATASUM == 0;
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or_else(|| Error::UnsupportedFeature("write range overflows".into()))?;
        // Inline data the write lies within, or grows while it still fits
        // inline, is rewritten in its item, and the file stays inline, as
        // the kernel leaves it (#437, #530).
        let grows_inline = offset <= inode.size && inode.size < u64::from(self.sb.sectorsize);
        if !move_inline && (end <= inode.size || grows_inline) {
            if let Some(written) = self.write_inline(inode, offset, data)? {
                return Ok(written);
            }
        }
        // Inline data a growing write outgrows, or starts past, moves into a
        // regular extent at offset 0 with the write, as the kernel moves it,
        // rather than the write planning an extent at its unaligned end
        // (#507).
        let move_inline =
            move_inline || (end > inode.size && self.file_extents(ino)?.iter().any(|p| p.inline));
        // A write over the whole of a preallocated item is written where
        // its extent lies, and the item becomes regular (#535); one over
        // its first or last sectors splits it in two (#536), and one
        // strictly inside it in three (#537).
        // One that spans an edge of a preallocated item is written in two
        // at that edge, each side taking its own path, as the kernel writes
        // the regular sectors to a new extent and the preallocated ones
        // where their extent lies (#638).
        // A growing write into space preallocated past the end, with
        // `fallocate --keep-size`, or one running past or into such an item
        // (#603, #639, #767).
        if !move_inline && end > inode.size {
            if let Some(written) = self.write_growing_into_prealloc(inode, offset, data, summed)? {
                return Ok(written);
            }
        }
        if !move_inline && end <= inode.size {
            // A write that starts where no item records anything and reaches
            // preallocation is copied through it, as a growing one is (#774).
            if let Some(at) = self.prealloc_copied_from_hole(ino, offset, end)? {
                let through = Copying {
                    through: Some(at),
                    ..Copying::default()
                };
                return self.write_cow_copying(inode, offset, data, false, through);
            }
            if let Some(at) = self.prealloc_edge_within(ino, offset, end)? {
                let first = usize::try_from(at - offset).map_err(|_| {
                    Error::UnsupportedFeature(format!("a write of {} bytes", data.len()))
                })?;
                // Both sides publish as one transaction (#641).
                return self.in_one_transaction(|fs| {
                    let before = fs.write_cow(inode, offset, &data[..first], false)?;
                    let inode = fs.read_inode(ino)?;
                    let after = fs.write_cow(&inode, at, &data[first..], false)?;
                    Ok(before + after)
                });
            }
            if let Some(written) = self.write_prealloc(inode, offset, data, summed, 0)? {
                return Ok(written);
            }
        }
        self.write_cow_copying(inode, offset, data, move_inline, Copying::default())
    }

    /// A growing write that reaches a preallocated item, written as the
    /// kernel's writeback writes it. `None` when it reaches none, or reaches
    /// one in a way the planner then refuses by name; nothing is committed
    /// before a refusal this can foresee.
    ///
    /// - One preallocated item holds the write (#603, #767): it goes where
    ///   that extent lies, in whole sectors, and any gap before it stays as
    ///   it is. An old last sector the write does not reach is first copied
    ///   with zeros past the old end, as the kernel's extend zeroes it. That
    ///   commit leaves the size alone, so the file reads as it did until the
    ///   write's own commit.
    /// - It starts in such an item and runs past that item's end: it is
    ///   written in two at that end (#639).
    /// - It starts before such an item and runs into it (#767): as
    ///   [`reach_of_prealloc`] finds, in two at the item's start, or copied
    ///   through the item into one new extent.
    fn write_growing_into_prealloc(
        &mut self,
        inode: &Inode,
        offset: u64,
        data: &[u8],
        summed: bool,
    ) -> Result<Option<usize>> {
        let ino = inode.ino;
        let sector = u64::from(self.sb.sectorsize);
        let end = offset + data.len() as u64;
        let from = offset - offset % sector;
        let stop = end
            .checked_next_multiple_of(sector)
            .ok_or_else(|| Error::UnsupportedFeature("write range overflows".into()))?;
        let next_after_size = inode
            .size
            .checked_next_multiple_of(sector)
            .ok_or_else(|| Error::UnsupportedFeature(format!("inode {ino}: size overflows")))?;
        let odd_size = !inode.size.is_multiple_of(sector);
        let spans = self.extent_spans(ino)?;
        if self.prealloc_holds(ino, from, stop)? {
            let tail = odd_size && offset >= next_after_size;
            if tail
                && spans
                    .iter()
                    .any(|s| s.kind == SpanKind::Prealloc && s.holds(inode.size))
            {
                return Ok(None);
            }
            if !self.sb.has_no_holes()
                && next_after_size < from
                && !self.cow_gaps(ino, next_after_size, from)?.is_empty()
            {
                return Ok(None);
            }
            self.prealloc_write_refusal(ino, from, stop)?;
            if !tail {
                return self.write_prealloc(inode, offset, data, summed, 0);
            }
            // The zeroing and the write publish as one transaction (#641).
            return self.in_one_transaction(|fs| {
                let zeros = vec![0u8; (next_after_size - inode.size) as usize];
                let keep_size = Copying {
                    keep_size: true,
                    ..Copying::default()
                };
                fs.write_cow_copying(inode, inode.size, &zeros, false, keep_size)?;
                let inode = fs.read_inode(ino)?;
                fs.write_prealloc(&inode, offset, data, summed, 0)
            });
        }
        if let Some(at) = self.prealloc_end_within(ino, offset, end)? {
            return self.write_cow_in_two(inode, offset, data, at).map(Some);
        }
        let Some(reach) = reach_of_prealloc(&spans, from, stop) else {
            return Ok(None);
        };
        let tail_abuts = odd_size && offset > inode.size && next_after_size == from;
        let first = if tail_abuts {
            next_after_size - sector
        } else {
            from
        };
        let sectors = reach.over_hole
            && spans
                .iter()
                .any(|s| s.kind == SpanKind::Data && s.holds(first));
        if reach.through {
            let through = Copying {
                through: Some(reach.at),
                sectors,
                ..Copying::default()
            };
            return self
                .write_cow_copying(inode, offset, data, false, through)
                .map(Some);
        }
        self.prealloc_write_refusal(ino, reach.at, stop)?;
        if sectors {
            let before = (reach.at - offset) as usize;
            // Both sides publish as one transaction (#641).
            return self.in_one_transaction(|fs| {
                let written = fs.write_cow_copying(
                    inode,
                    offset,
                    &data[..before],
                    false,
                    Copying {
                        sectors: true,
                        ..Copying::default()
                    },
                )?;
                let inode = fs.read_inode(ino)?;
                fs.write_cow(&inode, reach.at, &data[before..], false)
                    .map(|after| Some(written + after))
            });
        }
        self.write_cow_in_two(inode, offset, data, reach.at)
            .map(Some)
    }

    /// Write `data` at `offset` in two at `at`, each part taking its own path.
    fn write_cow_in_two(
        &mut self,
        inode: &Inode,
        offset: u64,
        data: &[u8],
        at: u64,
    ) -> Result<usize> {
        let first = usize::try_from(at - offset)
            .map_err(|_| Error::UnsupportedFeature(format!("a write of {} bytes", data.len())))?;
        // Both sides publish as one transaction (#641).
        self.in_one_transaction(|fs| {
            let before = fs.write_cow(inode, offset, &data[..first], false)?;
            let inode = fs.read_inode(inode.ino)?;
            let after = fs.write_cow(&inode, at, &data[first..], false)?;
            Ok(before + after)
        })
    }

    /// Write `data` at `offset` to new extents, as [`Filesystem::write`]
    /// describes, `copying` saying how this write differs.
    fn write_cow_copying(
        &mut self,
        inode: &Inode,
        offset: u64,
        data: &[u8],
        move_inline: bool,
        copying: Copying,
    ) -> Result<usize> {
        let ino = inode.ino;
        let summed = inode.flags & INODE_NODATASUM == 0;
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or_else(|| Error::UnsupportedFeature("write range overflows".into()))?;
        // A file may be far bigger than the volume it lies in: a sparse
        // file allocates only the sectors written, and the kernel writes at
        // any offset up to `MAX_LFS_FILESIZE` (`i64::MAX`), refusing past
        // it with EFBIG (`generic_write_check_limits`). A write that needs
        // more space than the volume has fails when it allocates.
        if end > i64::MAX as u64 {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: writing to {end} would grow the file past the largest \
                 size a file can have, {}",
                i64::MAX
            )));
        }
        // A write that grows the file plans the sectors past its last
        // extent as a hole is (#432). One that starts past the end leaves a
        // gap, and the kernel zeroes the rest of the old last sector before
        // it makes one: that sector is copied too, reading as zeros past
        // the old end (#433). A volume without no-holes records that gap
        // as a hole item, from the sector after the old end to the one the
        // write starts in, as the kernel's extend does (#436): beside a
        // hole item already ending there, and around any item already past
        // the end (#526).
        // Moved inline data's copy covers the first sector, so it leaves no
        // tail; it also covers every sector up to the write's unless the
        // write starts clear of the sector after it, which leaves a gap
        // (#592).
        let sector = u64::from(self.sb.sectorsize);
        let mut tail = None;
        let mut gaps = Vec::new();
        if end > inode.size && (!move_inline || inline_move_leaves_gap(offset, sector)) {
            if !move_inline && offset > inode.size && !inode.size.is_multiple_of(sector) {
                tail = Some(inode.size);
            }
            if !self.sb.has_no_holes() {
                let from = inode.size.checked_next_multiple_of(sector).ok_or_else(|| {
                    Error::UnsupportedFeature(format!("inode {ino}: size overflows"))
                })?;
                let to = offset - offset % sector;
                gaps = self.cow_gaps(ino, from, to)?;
            }
        }
        if copying.size > end && !self.sb.has_no_holes() {
            let sectors = |n: u64| {
                n.checked_next_multiple_of(sector).ok_or_else(|| {
                    Error::UnsupportedFeature(format!("inode {ino}: size overflows"))
                })
            };
            gaps.extend(self.cow_gaps(ino, sectors(end)?, sectors(copying.size)?)?);
        }

        let preallocated_tail = match tail {
            Some(size) => self.prealloc_item_holding(
                ino,
                size - size % sector,
                size.next_multiple_of(sector),
            )?,
            None => None,
        };
        if preallocated_tail.is_some() {
            tail = None;
        }

        // Every refusal before anything is allocated.
        let mut targets = match copying.through {
            Some(at) => self.plan_cow_targets(ino, tail, offset, at, move_inline)?,
            None => self.plan_cow_targets(ino, tail, offset, end, move_inline)?,
        };
        let mut cuts = if copying.sectors {
            let from = tail.unwrap_or(offset) / sector * sector;
            self.dirty_regular_cuts(
                ino,
                &mut targets,
                from,
                end.next_multiple_of(sector),
                !inode.size.is_multiple_of(sector),
            )?
        } else {
            PreallocCuts::default()
        };
        // A write from a hole through a preallocated item: the hole's copy
        // runs on to the write's last sector, over what it cuts (#767).
        if let Some(at) = copying.through {
            let stop = end.div_ceil(sector).saturating_mul(sector);
            let last = targets
                .last_mut()
                .filter(|t| t.hole && t.start + t.len == at)
                .ok_or_else(|| {
                    Error::UnsupportedFeature(format!(
                        "inode {ino}: offset {at} is inline or preallocated, and the write \
                             reaches it from something other than a hole"
                    ))
                })?;
            last.len = stop - last.start;
            let prealloc = self.prealloc_cuts(ino, at, stop, end <= inode.size)?;
            cuts.edits.extend(prealloc.edits);
            cuts.releases.extend(prealloc.releases);
            cuts.unrefs.extend(prealloc.unrefs);
            cuts.bytes += prealloc.bytes;
        }

        // Each copy: the item's bytes as they read now, with the write
        // laid over them. Past the end of the file the last sector reads
        // as zeros, and that is what the copy holds there. Then the bytes
        // it is stored as: compressed, for a file that asks for it, when
        // that saves a sector (#265). A compressed extent decodes to at
        // most one compression unit, so a copy that asks for compression
        // and is longer than that is split into units, each an extent of
        // its own, as the kernel stores a long range (#357).
        let algo = self.compression_for(inode)?;
        let unit = if algo == Compression::None {
            usize::MAX
        } else {
            crate::compression::MAX_UNCOMPRESSED
        };
        let mut pieces: Vec<Piece> = Vec::with_capacity(targets.len());
        for (target, t) in targets.iter().enumerate() {
            let size = usize::try_from(t.len)
                .map_err(|_| Error::UnsupportedFeature(format!("an extent of {} bytes", t.len)))?;
            let mut buf = vec![0u8; size];
            self.read_at(ino, t.start, &mut buf)?;
            // The old last sector a write past the end copies may lie
            // wholly before the write, and then takes none of it (#433).
            let from = offset.max(t.start);
            let to = end.min(t.start + t.len);
            if from < to {
                buf[(from - t.start) as usize..(to - t.start) as usize]
                    .copy_from_slice(&data[(from - offset) as usize..(to - offset) as usize]);
            }
            let mut at = t.start;
            for chunk in buf.chunks(unit) {
                let (bytes, compression) = self.encode_copy(chunk.to_vec(), algo);
                pieces.push(Piece {
                    target,
                    file_offset: at,
                    len: chunk.len() as u64,
                    bytes,
                    compression,
                });
                at += chunk.len() as u64;
            }
        }

        let lens: Vec<u64> = pieces.iter().map(|p| p.bytes.len() as u64).collect();
        let news = self.find_data_extents(&lens)?;
        let compression: Vec<u8> = pieces.iter().map(|p| p.compression).collect();
        // An algorithm the volume has not used before is announced in the
        // superblock that first names an extent of it, as the kernel does:
        // a reader that predates it must refuse the volume, not misread it.
        let incompat = if compression.iter().any(|&c| c != COMPRESS_NONE) {
            incompat_for(algo) & !self.sb.incompat_flags
        } else {
            0
        };
        let generation = self.sb.generation.checked_add(1).ok_or_else(|| {
            Error::UnsupportedFeature("the generation counter is exhausted".into())
        })?;

        let tail_contents = if let Some((key, item)) = preallocated_tail {
            use crate::{fs::file_extent as fe, superblock::le64};
            let from = inode.size / sector * sector;
            let stop = from + sector;
            let (extent_start, at, extent_len) =
                self.prealloc_window(ino, &key, &item, from, sector, 1)?;
            let item_end = key.offset + le64(&item, fe::NUM_BYTES);
            let parts: Vec<_> = [
                (key.offset, from, false),
                (from, stop, true),
                (stop, item_end, false),
            ]
            .into_iter()
            .filter(|(start, end, _)| start < end)
            .collect();
            for &(start, end, written) in &parts {
                let mut part = item.clone();
                if written {
                    part[fe::TYPE] = EXTENT_REGULAR;
                    part[fe::GENERATION..fe::GENERATION + 8]
                        .copy_from_slice(&generation.to_le_bytes());
                }
                part[fe::OFFSET..fe::OFFSET + 8]
                    .copy_from_slice(&(le64(&item, fe::OFFSET) + start - key.offset).to_le_bytes());
                part[fe::NUM_BYTES..fe::NUM_BYTES + 8]
                    .copy_from_slice(&(end - start).to_le_bytes());
                cuts.edits.push(ItemEdit::Put(OwnedItem {
                    key: DiskKey {
                        offset: start,
                        ..key
                    },
                    data: part,
                }));
            }
            cuts.shares.extend(vec![
                DataShare {
                    bytenr: extent_start,
                    len: extent_len,
                    ref_offset: key.offset.wrapping_sub(le64(&item, fe::OFFSET)),
                };
                parts.len() - 1
            ]);
            Some((at, vec![0; sector as usize]))
        } else {
            None
        };

        // The first piece of each item's copy takes the item's place; each
        // piece after it is a new extent with an item of its own (#357).
        let mut moves: Vec<DataMove> = Vec::with_capacity(targets.len());
        let mut adds: Vec<DataAdd> = Vec::new();
        // Remove or trim explicit holes before inserting the new data
        // items: a fill at a hole's start replaces its original key.
        let mut edits = self.cow_hole_edits(ino, &targets, generation)?;
        let cut_offsets: Vec<u64> = cuts.edits.iter().map(|e| e.key().offset).collect();
        edits.extend(cuts.edits);
        for &(from, to) in &gaps {
            edits.push(ItemEdit::Put(OwnedItem {
                key: DiskKey {
                    objectid: ino,
                    key_type: EXTENT_DATA_KEY,
                    offset: from,
                },
                data: regular_extent_item(generation, 0, 0, to - from, COMPRESS_NONE),
            }));
        }
        for (p, &new) in pieces.iter().zip(&news) {
            let t = &targets[p.target];
            let disk_len = p.bytes.len() as u64;
            if p.file_offset == t.start && !t.hole {
                moves.push(DataMove {
                    old: t.extent_start,
                    old_len: t.extent_len,
                    old_ref_offset: t.start - t.extent_offset,
                    new,
                    len: p.len,
                    item_len: t.len,
                    disk_len,
                    compression: p.compression,
                    file_offset: t.start,
                    old_shared: t.shared,
                });
            } else {
                adds.push(DataAdd {
                    new,
                    disk_len,
                    file_offset: p.file_offset,
                });
                edits.push(ItemEdit::Put(OwnedItem {
                    key: DiskKey {
                        objectid: ino,
                        key_type: EXTENT_DATA_KEY,
                        offset: p.file_offset,
                    },
                    data: regular_extent_item(generation, new, disk_len, p.len, p.compression),
                }));
            }
        }
        let mut contents: Vec<(u64, Vec<u8>)> = news
            .iter()
            .copied()
            .zip(pieces.into_iter().map(|p| p.bytes))
            .collect();
        contents.extend(tail_contents);

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        // Each extent given up, once, however many of the write's items
        // named it: not one another reference still reads.
        let mut released: Vec<(u64, u64)> = Vec::new();
        for t in targets.iter().filter(|t| !t.shared && !t.hole) {
            let span = (t.extent_start, t.extent_start + t.extent_len);
            if !released.contains(&span) {
                released.push(span);
            }
        }
        for release in &cuts.releases {
            let span = (release.old, release.old + release.old_len);
            if !released.contains(&span) {
                released.push(span);
            }
        }
        // A hole filled adds what it now covers to the inode's `nbytes`,
        // a write past the end moves its `size` there (#432), and the
        // inode item says so; the times move as for any write. A write
        // inside the last sector past the end adds no sector, and still
        // moves the size.
        let filled: u64 = targets.iter().filter(|t| t.hole).map(|t| t.len).sum();
        if filled > 0 || end > inode.size {
            use crate::inode::offsets as io;
            let mut raw = self.raw_inode(ino)?;
            let moved: u64 = targets.iter().map(|t| t.inline).sum();
            let nbytes = inode
                .nbytes
                .checked_add(filled)
                .and_then(|n| n.checked_sub(moved))
                .and_then(|n| n.checked_sub(cuts.bytes))
                .ok_or_else(|| {
                    Error::UnsupportedFeature(format!("inode {ino}: nbytes overflows"))
                })?;
            raw[io::NBYTES..io::NBYTES + 8].copy_from_slice(&nbytes.to_le_bytes());
            let size = if copying.keep_size {
                inode.size
            } else {
                end.max(inode.size).max(copying.size)
            };
            raw[io::SIZE..io::SIZE + 8].copy_from_slice(&size.to_le_bytes());
            crate::namespace::touch(
                &mut raw,
                generation,
                (now.as_secs(), now.subsec_nanos()),
                &[io::CTIME, io::MTIME],
            );
            edits.push(ItemEdit::Put(OwnedItem {
                key: DiskKey {
                    objectid: ino,
                    key_type: INODE_ITEM_KEY,
                    offset: 0,
                },
                data: raw,
            }));
        }
        let write = DataWrite {
            root: self.written_tree(),
            ino,
            moves,
            adds,
            time: (now.as_secs(), now.subsec_nanos()),
            root_flags: None,
            edits,
            default_subvol: None,
            csum_edits: self.csum_edits(&released, &contents, summed)?,
            releases: cuts.releases,
            unrefs: cuts.unrefs,
            shares: cuts.shares,
            ..Default::default()
        };

        // The fs tree leaves the write edits: the inode item's, each
        // extent item's, and the leaf each added item lands in. Everything
        // else the transaction touches follows from these and from the
        // data moves.
        let dirty: Vec<u64> = {
            let reader = self.pool_reader();
            let tree = reader.tree();
            let mut leaves = BTreeSet::new();
            let keys = std::iter::once((INODE_ITEM_KEY, 0))
                .chain(targets.iter().map(|t| (EXTENT_DATA_KEY, t.start)))
                .chain(write.adds.iter().map(|a| (EXTENT_DATA_KEY, a.file_offset)))
                .chain(gaps.iter().map(|&(from, _)| (EXTENT_DATA_KEY, from)))
                .chain(cut_offsets.iter().map(|&at| (EXTENT_DATA_KEY, at)));
            for (key_type, key_offset) in keys {
                let key = DiskKey {
                    objectid: ino,
                    key_type,
                    offset: key_offset,
                };
                leaves.insert(tree.descend(self.fs_tree_root, &key)?.header.bytenr);
            }
            // And the checksum tree's, for each digest item the write
            // cuts, removes or adds.
            if !write.csum_edits.is_empty() {
                let root = self.tree_root(crate::csum::CSUM_TREE_OBJECTID)?;
                for edit in &write.csum_edits {
                    leaves.insert(tree.descend(root, &edit.key())?.header.bytenr);
                }
            }
            leaves.into_iter().collect()
        };

        let plan = self.plan_transaction_closed_with(&dirty, &write, PLAN_ROUNDS)?;
        let blocks = self.render_plan_with(&plan, &write, generation)?;
        let root = self.planned_root(&plan).ok_or_else(|| {
            Error::UnsupportedFeature("the write's plan does not move the root tree".into())
        })?;

        // `bytes_used` is the sum of every group's `used`, which the plan
        // moved by each copy's length less each released extent's. An
        // extent another reference keeps is still used.
        let delta = plan.usage_delta(u64::from(self.sb.nodesize))
            + write
                .allocations()
                .map(|(_, disk_len, _)| i128::from(disk_len))
                .sum::<i128>()
            - released
                .iter()
                .map(|&(start, end)| i128::from(end - start))
                .sum::<i128>();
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

        // The data, to every mirror, before any tree block: nothing
        // names these addresses until the superblocks are written, and
        // the commit's first flush puts them on the device before that.
        for (at, buf) in &contents {
            self.mirror_spans(*at, buf.len())?;
        }
        for (at, buf) in &contents {
            self.write_logical_all_mirrors(*at, buf)?;
        }
        self.commit_setting_incompat(
            &blocks,
            &Commit {
                generation,
                root,
                bytes_used,
                // Maintained, by `apply_free_space`, so it stays valid.
                invalidate_free_space_tree: false,
                ..Default::default()
            },
            incompat,
        )?;

        // The trees this mount holds are the previous generation's.
        *self = self.remount_rw()?;
        Ok(data.len())
    }

    /// Write `data` at `offset` into the inline extent at the start of
    /// `inode`'s data, when the write lies within it (#437): the item is
    /// rewritten with the new bytes, its size unchanged, and stamped with
    /// the transaction; the inode's times, `transid` and `sequence` move as
    /// for any write. Inline data has no extent, extent record, free space
    /// or checksum, so nothing else changes. `None` when the file holds no
    /// inline item at offset 0.
    ///
    /// A write that starts within inline data holding the whole file and
    /// ends past it grows the item, as long as the grown data still fits
    /// inline, and moves the inode's `size` and `nbytes` with it (#530).
    /// When it no longer fits, `None`: the caller moves the data into a
    /// regular extent (#507).
    ///
    /// A compressed inline extent (#438) is decoded, written and stored
    /// inline again: compressed when the file asks for compression and
    /// the encoding is smaller, as the kernel decides, otherwise as it is.
    /// The item's size may change with its encoding.
    ///
    /// An encrypted or otherwise encoded inline extent, an uncompressed one
    /// whose length disagrees with its `ram_bytes`, and a rewrite within
    /// the file that inline data could no longer hold are refused.
    fn write_inline(&mut self, inode: &Inode, offset: u64, data: &[u8]) -> Result<Option<usize>> {
        use crate::fs::file_extent as fe;
        use crate::inode::offsets as io;
        use crate::superblock::le64;
        let ino = inode.ino;
        let Some((key, item)) = self.items_of(ino)?.into_iter().find(|(k, d)| {
            k.key_type == EXTENT_DATA_KEY && k.offset == 0 && d.get(fe::TYPE) == Some(&0)
        }) else {
            return Ok(None);
        };
        let end = offset + data.len() as u64;
        let unencoded = item.len() >= fe::INLINE_DATA
            && item[fe::ENCRYPTION] == 0
            && item[fe::OTHER_ENCODING..fe::OTHER_ENCODING + 2] == [0, 0];
        let compressed = unencoded && item[fe::COMPRESSION] != 0;
        if !unencoded
            || (!compressed
                && item.len() as u64 != fe::INLINE_DATA as u64 + le64(&item, fe::RAM_BYTES))
        {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: the inline extent at 0 is encrypted or encoded, or its length \
                 disagrees with its ram_bytes, and writing one is not implemented"
            )));
        }
        let sector = self.sb.sectorsize as usize;
        let mut plain = if compressed {
            crate::compression::decompress(
                Compression::from_byte(item[fe::COMPRESSION])?,
                &item[fe::INLINE_DATA..],
                le64(&item, fe::RAM_BYTES) as usize,
                sector,
                crate::compression::ShortDecode::Pad,
            )?
        } else {
            item[fe::INLINE_DATA..].to_vec()
        };
        let held = plain.len() as u64;
        // A write past the inline data grows the file inline only when that
        // data is the whole file and the write starts within it (#530).
        if end > held && (held != inode.size || offset > held) {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: the write to [{offset}, {end}) reaches past the {held} bytes of \
                 inline data at 0, which are not the whole file or the write starts past them"
            )));
        }
        let generation = self.sb.generation.checked_add(1).ok_or_else(|| {
            Error::UnsupportedFeature("the generation counter is exhausted".into())
        })?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let now = (now.as_secs(), now.subsec_nanos());

        let length = held.max(end);
        plain.resize(length as usize, 0);
        plain[offset as usize..end as usize].copy_from_slice(data);
        let (bytes, compression) = if compressed {
            self.encode_inline(plain, self.compression_for(inode)?)
        } else {
            (plain, COMPRESS_NONE)
        };
        // The kernel keeps compressed inline data no larger than its
        // default `max_inline`, and plain inline data short of a sector,
        // which `btrfs check` requires; data grown inline stays short of
        // a sector however it is stored (#530).
        let fits = if compression == COMPRESS_NONE {
            bytes.len() < sector && bytes.len() <= MAX_INLINE
        } else {
            bytes.len() <= MAX_INLINE
        } && (end <= held || length < sector as u64);
        // Whole-file inline data a growing write outgrows is the caller's
        // to move into a regular extent (#507).
        if !fits && end > inode.size {
            return Ok(None);
        }
        if !fits {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: the write to [{offset}, {end}) leaves {} bytes of inline \
                 data, more than an inline extent holds, and moving it out of line is \
                 not implemented",
                bytes.len()
            )));
        }
        let mut rewritten = item;
        rewritten[fe::GENERATION..fe::GENERATION + 8].copy_from_slice(&generation.to_le_bytes());
        rewritten[fe::RAM_BYTES..fe::RAM_BYTES + 8].copy_from_slice(&length.to_le_bytes());
        rewritten.truncate(fe::INLINE_DATA);
        rewritten[fe::COMPRESSION] = compression;
        rewritten.extend_from_slice(&bytes);
        let mut raw = self.raw_inode(ino)?;
        // A grown inline file's `size` moves to the write's end, and its
        // `nbytes`, which counts inline data, by as much as the data grew.
        if length > held {
            let nbytes = (inode.nbytes - held.min(inode.nbytes))
                .checked_add(length)
                .ok_or_else(|| {
                    Error::UnsupportedFeature(format!("inode {ino}: nbytes overflows"))
                })?;
            raw[io::SIZE..io::SIZE + 8].copy_from_slice(&length.to_le_bytes());
            raw[io::NBYTES..io::NBYTES + 8].copy_from_slice(&nbytes.to_le_bytes());
        }
        crate::namespace::touch(&mut raw, generation, now, &[io::CTIME, io::MTIME]);
        let edits = vec![
            ItemEdit::Put(OwnedItem {
                key,
                data: rewritten,
            }),
            ItemEdit::Put(OwnedItem {
                key: DiskKey {
                    objectid: ino,
                    key_type: INODE_ITEM_KEY,
                    offset: 0,
                },
                data: raw,
            }),
        ];
        self.commit_edits_in(self.written_tree(), ino, edits, generation, now)?;
        Ok(Some(data.len()))
    }

    /// Write `data` at `offset` into the preallocated extent item holding
    /// all of it, when that item is the extent's only reference. A write
    /// covering the whole item (#535) goes where the extent lies — they were never readable, and nothing reads them
    /// until the commit turns the item regular — and the item, stamped
    /// with the transaction, changes kind in place, as the kernel's
    /// `btrfs_mark_extent_written` does for a write covering the item. No
    /// item is added, so the extent's record, the free space and the
    /// inode's `nbytes` stay; the checksum tree gains the written sectors'
    /// digests, unless the file is `nodatasum`.
    ///
    /// A write covering only the item's first or last sectors splits it in
    /// two over the same extent (#536): a regular item for the written
    /// sectors and a preallocated one for the rest, each with its own
    /// offset into the extent. Both name the extent at the same reference
    /// offset, so its record's inline `EXTENT_DATA_REF` is counted up by
    /// one, as a clone's is; only the written sectors gain digests. A
    /// write touching neither its first nor its last sector splits it in
    /// three (#537): preallocated before the write, regular for the
    /// written sectors, preallocated after, and the reference is counted
    /// up by two. A growing write takes the whole sectors it touches, as the
    /// kernel's page cache writes them, reading as zeros around it, and the
    /// size moves only to where it stops (#767). `None` when the write lies in
    /// no preallocated item, or splits it off a sector boundary: the planner
    /// then refuses it by name.
    /// The first edge of a preallocated extent item of `ino` that lies
    /// strictly inside `[offset, end)`: where a write over that range
    /// leaves one item for another (#638). `None` when every preallocated
    /// item the range touches holds the whole of it, or none does.
    fn prealloc_edge_within(&self, ino: u64, offset: u64, end: u64) -> Result<Option<u64>> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        Ok(self
            .items_of(ino)?
            .into_iter()
            .filter(|(k, d)| {
                k.key_type == EXTENT_DATA_KEY
                    && d.len() >= fe::REGULAR_SIZE
                    && d[fe::TYPE] == EXTENT_PREALLOC
            })
            .flat_map(|(k, d)| [k.offset, k.offset.saturating_add(le64(&d, fe::NUM_BYTES))])
            .filter(|&at| offset < at && at < end)
            .min())
    }

    /// Where a write over `[offset, end)`, within the file's size, is copied
    /// through preallocation of `ino` from a hole, as
    /// [`copied_through_from_hole`] finds it (#774).
    fn prealloc_copied_from_hole(&self, ino: u64, offset: u64, end: u64) -> Result<Option<u64>> {
        let sector = u64::from(self.sb.sectorsize);
        let stop = end
            .checked_next_multiple_of(sector)
            .ok_or_else(|| Error::UnsupportedFeature("write range overflows".into()))?;
        let spans = self.extent_spans(ino)?;
        Ok(copied_through_from_hole(
            &spans,
            offset - offset % sector,
            stop,
        ))
    }

    /// The end of the preallocated extent item of `ino` that a write over
    /// `[offset, end)` starts in and runs past (#639), as
    /// [`prealloc_end_split`] finds it. `None` for any other write.
    fn prealloc_end_within(&self, ino: u64, offset: u64, end: u64) -> Result<Option<u64>> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        let items: Vec<(u64, u64)> = self
            .items_of(ino)?
            .into_iter()
            .filter(|(k, d)| {
                k.key_type == EXTENT_DATA_KEY
                    && d.len() >= fe::REGULAR_SIZE
                    && d[fe::TYPE] == EXTENT_PREALLOC
            })
            .map(|(k, d)| (k.offset, le64(&d, fe::NUM_BYTES)))
            .collect();
        Ok(prealloc_end_split(&items, offset, end))
    }

    /// Whether one preallocated extent item of `ino` holds the whole of
    /// `[from, end)` (#603).
    fn prealloc_holds(&self, ino: u64, from: u64, end: u64) -> Result<bool> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        Ok(self.items_of(ino)?.into_iter().any(|(k, d)| {
            k.key_type == EXTENT_DATA_KEY
                && d.len() >= fe::REGULAR_SIZE
                && d[fe::TYPE] == EXTENT_PREALLOC
                && k.offset <= from
                && end <= k.offset.saturating_add(le64(&d, fe::NUM_BYTES))
        }))
    }

    fn write_prealloc(
        &mut self,
        inode: &Inode,
        offset: u64,
        data: &[u8],
        summed: bool,
        size: u64,
    ) -> Result<Option<usize>> {
        use crate::fs::file_extent as fe;
        use crate::inode::offsets as io;
        use crate::superblock::le64;
        let ino = inode.ino;
        let sector = u64::from(self.sb.sectorsize);
        let written_end = offset + data.len() as u64;
        let grows = written_end > inode.size;
        // What goes to the extent: whole sectors for a growing write, whose
        // sectors read as zeros around it, being preallocated or past the end.
        let (offset, end) = if grows {
            (
                offset - offset % sector,
                written_end.div_ceil(sector).saturating_mul(sector),
            )
        } else {
            (offset, written_end)
        };
        let len = end - offset;
        let mut bytes = vec![0u8; len as usize];
        let into = (written_end - data.len() as u64 - offset) as usize;
        bytes[into..into + data.len()].copy_from_slice(data);
        let Some((key, item)) = self.prealloc_item_holding(ino, offset, end)? else {
            return Ok(None);
        };
        let item_end = key.offset + le64(&item, fe::NUM_BYTES);
        // Each edge of the write that cuts the item must fall on a sector.
        if (offset != key.offset && !offset.is_multiple_of(sector))
            || (end != item_end && !end.is_multiple_of(sector))
        {
            return Ok(None);
        }
        // A write within the size over a whole item may go where its extent
        // lies though the record counts more than one reference, when every
        // one of them is this file's own at this item's reference offset: no
        // other item maps these sectors, and the kernel writes them in place
        // (#779).
        let ref_offset = key.offset.wrapping_sub(le64(&item, fe::OFFSET));
        let whole = !grows && offset == key.offset && end == item_end;
        let own = if whole {
            self.file_references(ino, le64(&item, fe::DISK_BYTENR), ref_offset)?
        } else {
            1
        };
        let (extent_start, at, extent_len) =
            self.prealloc_window(ino, &key, &item, offset, len, own)?;
        // It then joins the written item to a written neighbour naming the
        // extent the same way, and the neighbour's reference goes.
        let joined = if own > 1 {
            self.written_neighbours(ino, key.offset, item_end, extent_start, ref_offset)?
        } else {
            Vec::new()
        };
        let joined_from = joined
            .iter()
            .map(|(k, _)| k.offset)
            .fold(key.offset, u64::min);
        let joined_to = joined
            .iter()
            .map(|(k, len)| k.offset + len)
            .fold(item_end, u64::max);
        let generation = self.sb.generation.checked_add(1).ok_or_else(|| {
            Error::UnsupportedFeature("the generation counter is exhausted".into())
        })?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let now = (now.as_secs(), now.subsec_nanos());

        // Each part of the item: its file offset, length, and whether the
        // write covers it. The preallocated parts before and after the
        // write exist only where the write leaves some of the item (#537).
        let parts: Vec<(u64, u64, bool)> = [
            (key.offset, offset - key.offset, false),
            (offset, len, true),
            (end, item_end - end, false),
        ]
        .into_iter()
        .filter(|&(_, num_bytes, written)| written || num_bytes > 0)
        .collect();
        let mut edits = Vec::new();
        let mut unrefs = Vec::new();
        // Every item the joined one takes the place of, but the one whose key
        // it is put under.
        for k in joined.iter().map(|(k, _)| *k).chain([key]) {
            if !joined.is_empty() && k.offset != joined_from {
                edits.push(ItemEdit::Delete(k));
            }
        }
        unrefs.extend(joined.iter().map(|_| DataRelease {
            old: extent_start,
            old_len: extent_len,
            old_ref_offset: ref_offset,
        }));
        for &(file_offset, num_bytes, written) in &parts {
            // A joined write is the whole item, so its one part.
            let (file_offset, num_bytes) = if joined.is_empty() {
                (file_offset, num_bytes)
            } else {
                (joined_from, joined_to - joined_from)
            };
            let mut part = item.clone();
            part[fe::GENERATION..fe::GENERATION + 8].copy_from_slice(&generation.to_le_bytes());
            if written {
                part[fe::TYPE] = EXTENT_REGULAR;
            }
            let into = file_offset.wrapping_sub(ref_offset);
            part[fe::OFFSET..fe::OFFSET + 8].copy_from_slice(&into.to_le_bytes());
            part[fe::NUM_BYTES..fe::NUM_BYTES + 8].copy_from_slice(&num_bytes.to_le_bytes());
            edits.push(ItemEdit::Put(OwnedItem {
                key: DiskKey {
                    offset: file_offset,
                    ..key
                },
                data: part,
            }));
        }
        // Every part after the first names the extent at the same
        // reference offset as the first, so the record counts that
        // reference up once for each (#536, #537).
        let shares = vec![
            DataShare {
                bytenr: extent_start,
                len: extent_len,
                ref_offset,
            };
            parts.len() - 1
        ];
        let mut raw = self.raw_inode(ino)?;
        crate::namespace::touch(&mut raw, generation, now, &[io::CTIME, io::MTIME]);
        // Preallocated sectors already count in `nbytes`; a write past the
        // end moves only the size (#603).
        if grows {
            let size = written_end.max(size);
            raw[io::SIZE..io::SIZE + 8].copy_from_slice(&size.to_le_bytes());
        }
        edits.push(ItemEdit::Put(OwnedItem {
            key: DiskKey {
                objectid: ino,
                key_type: INODE_ITEM_KEY,
                offset: 0,
            },
            data: raw,
        }));
        let contents = vec![(at, bytes)];
        let csum_edits = self.csum_edits(&[], &contents, summed)?;
        let write = DataWrite {
            root: self.written_tree(),
            ino,
            time: now,
            edits,
            csum_edits,
            shares,
            unrefs,
            contents,
            ..Default::default()
        };
        self.commit_write(write, generation)?;
        Ok(Some(data.len()))
    }

    /// The preallocated extent item of `ino` holding the whole of
    /// `[from, end)`.
    fn prealloc_item_holding(
        &self,
        ino: u64,
        from: u64,
        end: u64,
    ) -> Result<Option<(DiskKey, Vec<u8>)>> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        Ok(self.items_of(ino)?.into_iter().find(|(k, d)| {
            k.key_type == EXTENT_DATA_KEY
                && d.len() >= fe::REGULAR_SIZE
                && d[fe::TYPE] == EXTENT_PREALLOC
                && k.offset <= from
                && end <= k.offset.saturating_add(le64(d, fe::NUM_BYTES))
        }))
    }

    /// Check that `len` bytes at file offset `offset` of the preallocated
    /// `item` can be written where its extent lies, and return that extent's
    /// address, where the bytes go, and its length. `own` is how many
    /// references the extent may have: one, or the count of this file's items
    /// that [`Filesystem::file_references`] finds.
    fn prealloc_window(
        &self,
        ino: u64,
        key: &DiskKey,
        item: &[u8],
        offset: u64,
        len: u64,
        own: u64,
    ) -> Result<(u64, u64, u64)> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        if item[fe::COMPRESSION] != 0
            || item[fe::ENCRYPTION] != 0
            || item[fe::OTHER_ENCODING..fe::OTHER_ENCODING + 2] != [0, 0]
        {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: the preallocated extent item at {offset} is compressed, \
                 encrypted or encoded, and writing one is not implemented"
            )));
        }
        let extent_start = le64(item, fe::DISK_BYTENR);
        let at = extent_start + le64(item, fe::OFFSET) + (offset - key.offset);
        let (refs, extent_len, made) = self.extent_item(extent_start)?;
        if !window_inside_extent(at, len, extent_start, extent_len) {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: offset {offset} maps to [{at}, +{len}), outside the \
                 {extent_len}-byte extent the extent tree records at {extent_start}"
            )));
        }
        let last_snapshot = self.root_last_snapshot(self.written_tree())?;
        if refs != own || made <= last_snapshot {
            return Err(Error::UnsupportedFeature(format!(
                "inode {ino}: the preallocated extent at {extent_start} has {refs} references \
                 or predates the snapshot taken at {last_snapshot}, and writing one another \
                 reference may read is not implemented"
            )));
        }
        let ref_offset = key.offset.wrapping_sub(le64(item, fe::OFFSET));
        self.refuse_other_owner(ino, key.offset, ref_offset, extent_start, refs)?;
        Ok((extent_start, at, extent_len))
    }

    /// The refusal a write to the preallocated item at `from` would meet, in
    /// the part of `[from, end)` that item holds, found before anything is
    /// committed for the sake of that write.
    fn prealloc_write_refusal(&self, ino: u64, from: u64, end: u64) -> Result<()> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        if let Some((key, item)) = self.prealloc_item_holding(ino, from, from + 1)? {
            let stop = end.min(key.offset + le64(&item, fe::NUM_BYTES));
            self.prealloc_window(ino, &key, &item, from, stop - from, 1)?;
        }
        Ok(())
    }

    fn dirty_regular_cuts(
        &self,
        ino: u64,
        targets: &mut Vec<Target>,
        from: u64,
        stop: u64,
        join_tail: bool,
    ) -> Result<PreallocCuts> {
        use crate::{fs::file_extent as fe, superblock::le64};
        let items = self.items_of(ino)?;
        let mut cuts = PreallocCuts::default();
        for target in targets.iter_mut().filter(|target| !target.hole) {
            let (key, item) = items
                .iter()
                .find(|(key, _)| key.key_type == EXTENT_DATA_KEY && key.offset == target.start)
                .ok_or_else(|| {
                    Error::UnsupportedFeature(format!("inode {ino}: missing extent item"))
                })?;
            if item.len() < fe::REGULAR_SIZE
                || item[fe::TYPE] != EXTENT_REGULAR
                || item[fe::COMPRESSION] != 0
                || item[fe::ENCRYPTION] != 0
                || item[fe::OTHER_ENCODING..fe::OTHER_ENCODING + 2] != [0, 0]
            {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: offset {} is not an unencoded regular extent",
                    key.offset
                )));
            }
            let start = target.start.max(from);
            let end = (target.start + target.len).min(stop);
            let mut kept = 0;
            cuts.edits.push(ItemEdit::Delete(*key));
            for (first, last) in [(target.start, start), (end, target.start + target.len)] {
                if first < last {
                    kept += 1;
                    let mut part = item.clone();
                    part[fe::OFFSET..fe::OFFSET + 8].copy_from_slice(
                        &(le64(item, fe::OFFSET) + first - key.offset).to_le_bytes(),
                    );
                    part[fe::NUM_BYTES..fe::NUM_BYTES + 8]
                        .copy_from_slice(&(last - first).to_le_bytes());
                    cuts.edits.push(ItemEdit::Put(OwnedItem {
                        key: DiskKey {
                            offset: first,
                            ..*key
                        },
                        data: part,
                    }));
                }
            }
            if kept == 0 {
                let release = DataRelease {
                    old: target.extent_start,
                    old_len: target.extent_len,
                    old_ref_offset: target.start.wrapping_sub(target.extent_offset),
                };
                if target.shared {
                    cuts.unrefs.push(release);
                } else {
                    cuts.releases.push(release);
                }
            } else if kept == 2 {
                cuts.shares.push(DataShare {
                    bytenr: target.extent_start,
                    len: target.extent_len,
                    ref_offset: target.start.wrapping_sub(target.extent_offset),
                });
            }
            cuts.bytes += end - start;
            target.start = start;
            target.len = end - start;
            target.hole = true;
        }
        if join_tail {
            if let Some(first) = targets.iter().position(|target| target.start == from) {
                while first + 1 < targets.len()
                    && targets[first].start + targets[first].len == targets[first + 1].start
                    && targets[first + 1].hole
                {
                    targets[first].len += targets.remove(first + 1).len;
                }
            }
        }
        Ok(cuts)
    }

    /// What a copy over `[at, stop)` does to the preallocated items there
    /// (#767), as the kernel's `btrfs_drop_extents` does it. An item wholly
    /// inside goes, and its extent with it when nothing else names that;
    /// one running past `stop` starts again there, further into its extent,
    /// its reference unchanged, so the sectors it no longer covers stay
    /// allocated and unreadable. For a write within the size, an item wholly
    /// inside whose extent has other references drops its own and leaves the
    /// extent to them (#779); a growing one is refused there.
    fn prealloc_cuts(&self, ino: u64, at: u64, stop: u64, within: bool) -> Result<PreallocCuts> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        let last_snapshot = self.root_last_snapshot(self.written_tree())?;
        let mut cuts = PreallocCuts::default();
        let mut covered = Vec::new();
        for (key, item) in self.items_of(ino)? {
            if key.key_type != EXTENT_DATA_KEY
                || item.len() < fe::REGULAR_SIZE
                || item[fe::TYPE] != EXTENT_PREALLOC
                || key.offset < at
                || key.offset >= stop
            {
                continue;
            }
            let len = le64(&item, fe::NUM_BYTES);
            let extent_start = le64(&item, fe::DISK_BYTENR);
            let extent_offset = le64(&item, fe::OFFSET);
            let (refs, _, made) = self.extent_item(extent_start)?;
            let whole = key.offset + len <= stop;
            if item[fe::COMPRESSION] != 0
                || item[fe::ENCRYPTION] != 0
                || item[fe::OTHER_ENCODING..fe::OTHER_ENCODING + 2] != [0, 0]
                || made <= last_snapshot
                || (whole && refs != 1 && !within)
            {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: offset {} is inline or preallocated, and replacing an item \
                     that is encoded, predates the snapshot taken at {last_snapshot}, or whose \
                     extent has {refs} references is not implemented",
                    key.offset
                )));
            }
            cuts.edits.push(ItemEdit::Delete(key));
            if whole {
                cuts.bytes += len;
                covered.push((key, item));
            } else {
                let gone = stop - key.offset;
                cuts.bytes += gone;
                let mut rest = item;
                rest[fe::OFFSET..fe::OFFSET + 8]
                    .copy_from_slice(&(extent_offset + gone).to_le_bytes());
                rest[fe::NUM_BYTES..fe::NUM_BYTES + 8].copy_from_slice(&(len - gone).to_le_bytes());
                cuts.edits.push(ItemEdit::Put(OwnedItem {
                    key: DiskKey {
                        offset: stop,
                        ..key
                    },
                    data: rest,
                }));
            }
        }
        (cuts.releases, cuts.unrefs) = self.drop_covered(ino, &covered)?;
        Ok(cuts)
    }

    /// How many extent items of `ino` name the extent at `bytenr` at
    /// `ref_offset`, the file offset its first byte would sit at: the items
    /// one `EXTENT_DATA_REF` counts, none of which maps another's sectors.
    fn file_references(&self, ino: u64, bytenr: u64, ref_offset: u64) -> Result<u64> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        Ok(self
            .items_of(ino)?
            .into_iter()
            .filter(|(k, d)| {
                k.key_type == EXTENT_DATA_KEY
                    && d.len() >= fe::REGULAR_SIZE
                    && d[fe::TYPE] != 0
                    && le64(d, fe::DISK_BYTENR) == bytenr
                    && k.offset.wrapping_sub(le64(d, fe::OFFSET)) == ref_offset
            })
            .count() as u64)
    }

    /// The written items of `ino` ending at `from` or starting at `end` that
    /// name the extent at `bytenr` at `ref_offset`, unencoded, each with its
    /// length: what the kernel joins an item it has just written to.
    fn written_neighbours(
        &self,
        ino: u64,
        from: u64,
        end: u64,
        bytenr: u64,
        ref_offset: u64,
    ) -> Result<Vec<(DiskKey, u64)>> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        Ok(self
            .items_of(ino)?
            .into_iter()
            .filter(|(k, d)| {
                k.key_type == EXTENT_DATA_KEY
                    && d.len() >= fe::REGULAR_SIZE
                    && d[fe::TYPE] == EXTENT_REGULAR
                    && d[fe::COMPRESSION] == 0
                    && d[fe::ENCRYPTION] == 0
                    && d[fe::OTHER_ENCODING..fe::OTHER_ENCODING + 2] == [0, 0]
                    && le64(d, fe::DISK_BYTENR) == bytenr
                    && k.offset.wrapping_sub(le64(d, fe::OFFSET)) == ref_offset
                    && (k.offset.saturating_add(le64(d, fe::NUM_BYTES)) == from || k.offset == end)
            })
            .map(|(k, d)| (k, le64(&d, fe::NUM_BYTES)))
            .collect())
    }

    /// Every extent item of `ino` holding something other than inline data,
    /// in file order.
    fn extent_spans(&self, ino: u64) -> Result<Vec<Span>> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        Ok(self
            .items_of(ino)?
            .into_iter()
            .filter(|(k, d)| {
                k.key_type == EXTENT_DATA_KEY && d.len() >= fe::REGULAR_SIZE && d[fe::TYPE] != 0
            })
            .map(|(k, d)| Span {
                start: k.offset,
                end: k.offset.saturating_add(le64(&d, fe::NUM_BYTES)),
                kind: if d[fe::TYPE] == EXTENT_PREALLOC {
                    SpanKind::Prealloc
                } else if le64(&d, fe::DISK_BYTENR) == 0 {
                    SpanKind::Hole
                } else {
                    SpanKind::Data
                },
            })
            .collect())
    }

    /// The spans of `[from, to)`, the gap a write past the end leaves, that
    /// no extent item covers: each is a hole item of its own. The kernel's
    /// extend inserts one for each range it finds no item in, and merges it
    /// with nothing, so a hole item ending at `from` stays as it is (#526),
    /// and an item already past the end, preallocated with `fallocate
    /// --keep-size` or a hole beside one, stays where it lies.
    fn cow_gaps(&self, ino: u64, from: u64, to: u64) -> Result<Vec<(u64, u64)>> {
        use crate::fs::file_extent as fe;
        use crate::superblock::le64;
        let mut gaps = Vec::new();
        let mut covered = from;
        for (key, data) in self.items_of(ino)? {
            // Inline data (type 0) only ever lies within the file's size.
            if key.key_type != EXTENT_DATA_KEY
                || data.len() < fe::REGULAR_SIZE
                || data[fe::TYPE] == 0
            {
                continue;
            }
            let end = key.offset.saturating_add(le64(&data, fe::NUM_BYTES));
            if end <= covered || key.offset >= to {
                continue;
            }
            if key.offset > covered {
                gaps.push((covered, key.offset));
            }
            covered = end;
        }
        if covered < to {
            gaps.push((covered, to));
        }
        Ok(gaps)
    }

    /// Preserve what remains of explicit hole items around the sectors
    /// filled by this write (#434). The read-oriented extent list omits
    /// holes, so their original keys and spans come from the raw items.
    /// A hole has no extent record, checksum or allocation to release.
    fn cow_hole_edits(
        &self,
        ino: u64,
        targets: &[Target],
        generation: u64,
    ) -> Result<Vec<ItemEdit>> {
        use crate::fs::{file_extent as fe, EXTENT_REGULAR};
        use crate::superblock::le64;
        let mut edits = Vec::new();
        if self.sb.has_no_holes() || !targets.iter().any(|t| t.hole) {
            return Ok(edits);
        }
        // plan_cow_targets has already decoded and validated these items.
        for (key, data) in self.items_of(ino)? {
            if key.key_type != EXTENT_DATA_KEY
                || data.len() < fe::REGULAR_SIZE
                || data[fe::TYPE] != EXTENT_REGULAR
                || le64(&data, fe::DISK_BYTENR) != 0
            {
                continue;
            }
            let end = key
                .offset
                .checked_add(le64(&data, fe::NUM_BYTES))
                .ok_or_else(|| Error::BadSuperblock(format!("inode {ino}: hole end overflows")))?;
            // Each target covers a maximal gap between allocated items,
            // so an explicit hole can intersect at most one target.
            let Some(t) = targets
                .iter()
                .find(|t| t.hole && t.start < end && key.offset < t.start + t.len)
            else {
                continue;
            };
            let from = key.offset.max(t.start);
            let to = end.min(t.start + t.len);
            edits.push(ItemEdit::Delete(key));
            for (start, stop) in [(key.offset, from), (to, end)] {
                if start < stop {
                    edits.push(ItemEdit::Put(OwnedItem {
                        key: DiskKey {
                            offset: start,
                            ..key
                        },
                        data: regular_extent_item(generation, 0, 0, stop - start, COMPRESS_NONE),
                    }));
                }
            }
        }
        Ok(edits)
    }

    /// The extent items `[offset, end)` touches, each checked writable.
    ///
    /// Every refusal happens here, while nothing is allocated: a window
    /// outside its extent, or more of the write's items naming an extent
    /// than its record counts.
    ///
    /// One whose references are all items this write replaces is
    /// released. One with references beyond them is marked shared, and
    /// keeps them: a reflink's, another item of this file outside the
    /// range (#261), or a snapshot's (#443). A snapshot's own copy of a
    /// leaf counts in the record; a leaf it still shares with this tree
    /// counts once for both, so an item there is shared too, and copying
    /// that leaf gives the extent a reference naming the old one, which the
    /// snapshot goes on reading, as the kernel's copy-on-write does.
    fn plan_cow_targets(
        &self,
        ino: u64,
        tail: Option<u64>,
        offset: u64,
        end: u64,
        move_inline: bool,
    ) -> Result<Vec<Target>> {
        let pieces = self.file_extents(ino)?;
        let mut out = Vec::new();
        // Each extent's reference count, from its record.
        let mut refs_of: BTreeMap<u64, u64> = BTreeMap::new();
        let sector = u64::from(self.sb.sectorsize);
        let mut pos = offset;
        // Inline data moved into an extent (#422): the copy starts at the
        // inline item's offset, takes its key, and covers whole sectors to
        // the one the write ends in, as a hole's copy does. Inline data is
        // only ever the file's one item, at offset 0, so nothing follows it.
        if move_inline {
            let Some(inline) = pieces.iter().find(|p| p.inline) else {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino} holds no inline data to move"
                )));
            };
            if inline.start != 0 || pieces.len() != 1 || end <= inline.start + inline.len {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: its inline data at {} is not the file's one item, or the \
                     write does not reach past it",
                    inline.start
                )));
            }
            // A write that starts clear of the sector after the inline
            // data's leaves the data a first-sector copy of its own, and
            // the write is planned past it as a hole's is: the kernel
            // writes the two back as separate ranges, with a hole between
            // (#592).
            let gap = inline_move_leaves_gap(offset, sector);
            let stop = if gap {
                sector
            } else {
                end.div_ceil(sector).saturating_mul(sector)
            };
            out.push(Target {
                start: 0,
                len: stop,
                extent_start: 0,
                extent_len: 0,
                extent_offset: 0,
                shared: false,
                hole: true,
                inline: inline.len,
            });
            pos = if gap { offset } else { stop };
        }
        // A write past the end of a file whose end is partway through a
        // sector copies the item holding that sector first, which reads as
        // zeros past the old end (#433). The planning below then starts
        // past it. A hole there is filled too: the kernel's extend zeroes
        // that sector through the page cache whatever lies under it, and
        // writing it back allocates it (#526).
        let mut spans = Vec::with_capacity(2);
        if let Some(size) = tail {
            spans.push((size, size + 1));
        }
        spans.push((pos, end));
        for (mut pos, end) in spans {
            if let Some(last) = out.last() {
                pos = pos.max(last.start + last.len);
            }
            while pos < end {
                let Some(piece) = pieces
                    .iter()
                    .find(|p| pos >= p.start && pos < p.start + p.len)
                else {
                    // A hole: whole sectors of it, from the sector the write
                    // starts in to the one it ends in, never past the next
                    // item. The sectors read as zeros, and the copy keeps them.
                    let start = (pos / sector * sector).max(
                        pieces
                            .iter()
                            .map(|p| p.start + p.len)
                            .filter(|&e| e <= pos)
                            .max()
                            .unwrap_or(0),
                    );
                    let next = pieces
                        .iter()
                        .map(|p| p.start)
                        .filter(|&s| s > pos)
                        .min()
                        .unwrap_or(u64::MAX);
                    let stop = end.div_ceil(sector).saturating_mul(sector).min(next);
                    // The old last sector and a write starting in the sector
                    // after it are written back as one range, as the kernel
                    // writes adjacent dirty sectors back as one extent.
                    match out.last_mut() {
                        Some(last)
                            if last.hole && last.inline == 0 && last.start + last.len == start =>
                        {
                            last.len = stop - last.start;
                        }
                        _ => out.push(Target {
                            start,
                            len: stop - start,
                            extent_start: 0,
                            extent_len: 0,
                            extent_offset: 0,
                            shared: false,
                            hole: true,
                            inline: 0,
                        }),
                    }
                    pos = stop;
                    continue;
                };
                // A compressed extent's window is in its decoded bytes, which
                // reading it already bounds by `ram_bytes`; on disk the whole
                // extent is released, so there is no window to check there.
                let logical = if piece.compressed {
                    None
                } else {
                    Some(piece.logical.ok_or_else(|| {
                        Error::UnsupportedFeature(format!(
                            "inode {ino}: offset {pos} is inline or preallocated, and writing it \
                         changes the item's kind, which is not implemented"
                        ))
                    })?)
                };
                let (refs, extent_len, _) = self.extent_item(piece.extent_start)?;
                if let Some(logical) = logical {
                    if !window_inside_extent(logical, piece.len, piece.extent_start, extent_len) {
                        return Err(Error::UnsupportedFeature(format!(
                            "inode {ino}: offset {pos} maps to [{logical}, +{}), outside the \
                         {extent_len}-byte extent the extent tree records at {}",
                            piece.len, piece.extent_start
                        )));
                    }
                }
                out.push(Target {
                    start: piece.start,
                    len: piece.len,
                    extent_start: piece.extent_start,
                    extent_len,
                    extent_offset: piece.ref_offset,
                    shared: false,
                    hole: false,
                    inline: 0,
                });
                refs_of.insert(piece.extent_start, refs);
                pos = piece.start + piece.len;
            }
        }
        // Shared when the extent has references beyond the write's own
        // items, or its item sits in a leaf a snapshot shares (#443). More
        // items than its record counts is a record that does not describe
        // this file, and nothing is written over it.
        let mut ours: BTreeMap<u64, u64> = BTreeMap::new();
        for t in out.iter().filter(|t| !t.hole) {
            *ours.entry(t.extent_start).or_default() += 1;
        }
        for t in out.iter_mut().filter(|t| !t.hole) {
            let (items, refs) = (ours[&t.extent_start], refs_of[&t.extent_start]);
            if items > refs {
                return Err(Error::UnsupportedFeature(format!(
                    "inode {ino}: {items} of the file's items name the extent at {}, and its \
                     record counts {refs} references",
                    t.extent_start
                )));
            }
            let key = DiskKey {
                objectid: ino,
                key_type: EXTENT_DATA_KEY,
                offset: t.start,
            };
            t.shared = items < refs || self.leaf_shared(self.written_tree(), &key)?;
        }
        Ok(out)
    }

    /// How copies of `inode` are stored (#265), decided as the kernel
    /// decides it:
    ///
    /// - a `nodatacow` or `nodatasum` file is never compressed: a
    ///   compressed extent is always copied on write and always
    ///   checksummed;
    /// - the compression property (`btrfs.compression`), when it names an
    ///   algorithm, chooses it, and `no` or `none` declines compression;
    ///   the property overrides both inode flags, which is what the kernel
    ///   does with it when it loads the inode;
    /// - otherwise `NOCOMPRESS` declines it, and the `COMPRESS` flag
    ///   (`chattr +c`) asks for it in the mount's algorithm, zlib when the
    ///   mount names none;
    /// - otherwise the mount decides: [`Filesystem::set_compression`] is
    ///   the kernel's `compress=` mount option.
    ///
    /// Compression is the file's preference, not part of its contents: a
    /// copy stored uncompressed is read the same by every reader.
    fn compression_for(&self, inode: &Inode) -> Result<Compression> {
        if inode.flags & (INODE_NODATACOW | INODE_NODATASUM) != 0 {
            return Ok(Compression::None);
        }
        if let Some(value) = self.get_xattr(inode.ino, COMPRESSION_PROPERTY)? {
            if let Some(chosen) = Compression::from_property(&value) {
                return Ok(chosen);
            }
        }
        if inode.flags & INODE_NOCOMPRESS != 0 {
            return Ok(Compression::None);
        }
        let mount = self.compression();
        if inode.flags & INODE_COMPRESS != 0 && mount == Compression::None {
            return Ok(Compression::Zlib);
        }
        Ok(mount)
    }

    /// The bytes a copy is stored as, and its compression type: `algo`'s
    /// encoding padded to a sector when that saves at least a sector, as
    /// the kernel requires before it keeps a compressed extent; otherwise
    /// the bytes as they are. A copy longer than a compressed extent may
    /// hold (128 KiB) is never compressed; the write splits a copy that
    /// asks for compression into units before it gets here (#357).
    fn encode_copy(&self, plain: Vec<u8>, algo: Compression) -> (Vec<u8>, u8) {
        let sector = self.sb.sectorsize as usize;
        if plain.len() > crate::compression::MAX_UNCOMPRESSED {
            return (plain, COMPRESS_NONE);
        }
        let Some(mut packed) = crate::compression::compress(algo, &plain, sector) else {
            return (plain, COMPRESS_NONE);
        };
        let on_disk = packed.len().next_multiple_of(sector);
        if on_disk + sector > plain.len() {
            return (plain, COMPRESS_NONE);
        }
        packed.resize(on_disk, 0);
        (packed, algo.to_byte())
    }

    /// The bytes inline data is stored as, and its compression type:
    /// `algo`'s encoding when it is smaller than the data, as the kernel
    /// keeps compressed inline data; otherwise the data as it is (#438).
    fn encode_inline(&self, plain: Vec<u8>, algo: Compression) -> (Vec<u8>, u8) {
        match crate::compression::compress(algo, &plain, self.sb.sectorsize as usize) {
            Some(packed) if packed.len() < plain.len() => (packed, algo.to_byte()),
            _ => (plain, COMPRESS_NONE),
        }
    }

    /// The checksum tree edits a write makes (#261), or a truncate
    /// (#262): `released` holds each extent given up, as `[start, end)`.
    ///
    /// Every `EXTENT_CSUM` item covering a sector of a released extent is
    /// deleted, and what it also covered outside those
    /// extents — a neighbour's digests, which the kernel packs into the
    /// same item when extents are contiguous — is put back as items of
    /// its own. Then, for a checksummed file, each copy gains a digest per
    /// sector of exactly the bytes written to it, in items no larger than
    /// the kernel's.
    ///
    /// The copy's space must have no digests already: one there would be
    /// a leftover the new digests would overlap, and that is refused.
    /// Deletes come before puts, so a leaf is at its smallest before
    /// anything is added to it.
    pub(crate) fn csum_edits(
        &self,
        released: &[(u64, u64)],
        contents: &[(u64, Vec<u8>)],
        summed: bool,
    ) -> Result<Vec<ItemEdit>> {
        use crate::csum::{CSUM_TREE_OBJECTID, EXTENT_CSUM_KEY, EXTENT_CSUM_OBJECTID};
        let csum = self.sb.csum_type;
        let size = csum.digest_len();
        let sector = u64::from(self.sb.sectorsize);
        let root = match self.tree_root(CSUM_TREE_OBJECTID) {
            Ok(root) => root,
            Err(_) if !summed => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let key = |offset: u64| DiskKey {
            objectid: EXTENT_CSUM_OBJECTID,
            key_type: EXTENT_CSUM_KEY,
            offset,
        };
        // Each item covering a released sector, whole.
        let mut items: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        {
            let reader = self.pool_reader();
            let tree = reader.tree();
            for &(start, end) in released {
                let found =
                    crate::csum::digests_for_range(&tree, root, size, sector, start, end - start)?;
                let Some(&first) = found.keys().next() else {
                    continue;
                };
                // The item holding the first sector begins at or before
                // it; walk from there over every item the range reaches.
                let leaf = tree.descend(root, &key(first))?;
                let from = leaf
                    .body
                    .items()
                    .unwrap_or(&[])
                    .iter()
                    .rev()
                    .find(|i| {
                        i.key.objectid == EXTENT_CSUM_OBJECTID
                            && i.key.key_type == EXTENT_CSUM_KEY
                            && i.key.offset <= first
                    })
                    .map_or(key(first), |i| i.key);
                tree.for_each_from(root, &from, &mut |k: &DiskKey, data: &[u8]| {
                    if k.objectid != EXTENT_CSUM_OBJECTID
                        || k.key_type != EXTENT_CSUM_KEY
                        || k.offset >= end
                    {
                        return Ok(false);
                    }
                    let covers_end = k.offset + (data.len() / size) as u64 * sector;
                    if covers_end > start {
                        items.insert(k.offset, data.to_vec());
                    }
                    Ok(true)
                })?;
            }
        }

        let mut deletes = Vec::new();
        let mut puts = Vec::new();
        for (offset, data) in &items {
            let runs = kept_runs(*offset, data, size, sector, released);
            if !runs.iter().any(|(at, _)| at == offset) {
                deletes.push(ItemEdit::Delete(key(*offset)));
            }
            for (at, bytes) in runs {
                puts.push(ItemEdit::Put(OwnedItem {
                    key: key(at),
                    data: bytes,
                }));
            }
        }

        if summed {
            // The kernel's own cap on one item, MAX_CSUM_ITEMS: what fits
            // in a leaf beside two item headers, less one.
            let per_item = ((self.sb.nodesize as usize - LEAF_HEADER - 2 * ITEM_HEADER) / size)
                .saturating_sub(1)
                .max(1);
            let reader = self.pool_reader();
            let tree = reader.tree();
            for (at, bytes) in contents {
                let len = bytes.len() as u64;
                let stale = crate::csum::digests_for_range(&tree, root, size, sector, *at, len)?;
                if !stale.is_empty() {
                    return Err(Error::UnsupportedFeature(format!(
                        "the checksum tree already holds {} digests for the space at {at} the \
                         copy was given, which nothing allocates",
                        stale.len()
                    )));
                }
                let sectors: Vec<&[u8]> = bytes.chunks(sector as usize).collect();
                for (n, group) in sectors.chunks(per_item).enumerate() {
                    let mut packed = Vec::with_capacity(group.len() * size);
                    for s in group {
                        packed.extend_from_slice(&csum.digest(s)[..size]);
                    }
                    puts.push(ItemEdit::Put(OwnedItem {
                        key: key(at + (n * per_item) as u64 * sector),
                        data: packed,
                    }));
                }
            }
        }
        deletes.extend(puts);
        Ok(deletes)
    }

    /// The checksum tree edits that carry each extent in `moved`, given as
    /// `(old, new, length)`, from its old address to its new one (#493):
    /// its digests are taken from the old sectors exactly as they are and
    /// filed under the new, after the deletes [`Filesystem::csum_edits`]
    /// makes for an extent it releases. A sector with no digest gets none.
    pub(crate) fn csum_move_edits(&self, moved: &[(u64, u64, u64)]) -> Result<Vec<ItemEdit>> {
        use crate::csum::{CSUM_TREE_OBJECTID, EXTENT_CSUM_KEY, EXTENT_CSUM_OBJECTID};
        let size = self.sb.csum_type.digest_len();
        let sector = u64::from(self.sb.sectorsize);
        let Ok(root) = self.tree_root(CSUM_TREE_OBJECTID) else {
            return Ok(Vec::new());
        };
        let released: Vec<(u64, u64)> = moved
            .iter()
            .map(|&(old, _, len)| (old, old + len))
            .collect();
        let mut edits = self.csum_edits(&released, &[], false)?;

        // Every digest, by the sector it describes once moved.
        let mut digests: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        {
            let reader = self.pool_reader();
            let tree = reader.tree();
            for &(_, new, len) in moved {
                let stale = crate::csum::digests_for_range(&tree, root, size, sector, new, len)?;
                if !stale.is_empty() {
                    return Err(Error::UnsupportedFeature(format!(
                        "the checksum tree already holds {} digests for the space at {new} \
                         the relocation was given, which nothing allocates",
                        stale.len()
                    )));
                }
            }
        }
        for &(old, new, len) in moved {
            for (at, digest) in self.data_digests(old, len)? {
                digests.insert(new + (at - old), digest);
            }
        }
        // Runs of adjacent sectors, each cut at the kernel's cap on one
        // item, MAX_CSUM_ITEMS.
        let per_item = ((self.sb.nodesize as usize - LEAF_HEADER - 2 * ITEM_HEADER) / size)
            .saturating_sub(1)
            .max(1);
        let mut runs: Vec<(u64, Vec<u8>)> = Vec::new();
        for (at, digest) in digests {
            match runs.last_mut() {
                Some((start, packed))
                    if packed.len() / size < per_item
                        && *start + (packed.len() / size) as u64 * sector == at =>
                {
                    packed.extend_from_slice(&digest[..size]);
                }
                _ => runs.push((at, digest[..size].to_vec())),
            }
        }
        edits.extend(runs.into_iter().map(|(at, data)| {
            ItemEdit::Put(OwnedItem {
                key: DiskKey {
                    objectid: EXTENT_CSUM_OBJECTID,
                    key_type: EXTENT_CSUM_KEY,
                    offset: at,
                },
                data,
            })
        }));
        Ok(edits)
    }
}

/// `BTRFS_INODE_NOCOMPRESS` and `BTRFS_INODE_COMPRESS`.
const INODE_NOCOMPRESS: u64 = 1 << 3;
const INODE_COMPRESS: u64 = 1 << 11;

/// An extent item's `compression` byte for a copy stored as it is.
const COMPRESS_NONE: u8 = 0;

/// The most inline data the kernel keeps in an extent item: its default
/// `max_inline` mount option.
const MAX_INLINE: usize = 2048;

/// The attribute the kernel keeps the compression property in.
const COMPRESSION_PROPERTY: &[u8] = b"btrfs.compression";

/// Whether a write at `offset` that moves a file's inline data out of line
/// starts two sectors or more into the file, clear of the sector after the
/// inline data's. The kernel zeroes the rest of the inline data's sector as
/// one range and writes the write's sectors as another; only a write
/// starting in the very next sector joins the two into one extent, and any
/// later one leaves the sectors between them a hole (#592).
fn inline_move_leaves_gap(offset: u64, sector: u64) -> bool {
    offset / sector > 1
}

/// A regular `EXTENT_DATA` item referencing the whole of the `len` bytes
/// stored as `disk_len` at `bytenr`, written in transaction `generation`
/// (#357).
pub(crate) fn regular_extent_item(
    generation: u64,
    bytenr: u64,
    disk_len: u64,
    len: u64,
    compression: u8,
) -> Vec<u8> {
    use crate::fs::file_extent as fe;
    let mut d = vec![0u8; fe::REGULAR_SIZE];
    let mut put = |at: usize, v: u64| d[at..at + 8].copy_from_slice(&v.to_le_bytes());
    put(fe::GENERATION, generation);
    put(fe::RAM_BYTES, len);
    put(fe::DISK_BYTENR, bytenr);
    put(fe::DISK_NUM_BYTES, disk_len);
    put(fe::OFFSET, 0);
    put(fe::NUM_BYTES, len);
    d[fe::COMPRESSION] = compression;
    d[fe::TYPE] = crate::fs::EXTENT_REGULAR;
    d
}

/// The incompatible feature flag an extent compressed with `algo` needs:
/// LZO's and zstd's have one each, and zlib, which every kernel with
/// Btrfs reads, has none.
fn incompat_for(algo: Compression) -> u64 {
    use crate::superblock::incompat;
    match algo {
        Compression::Lzo => incompat::COMPRESS_LZO,
        Compression::Zstd => incompat::COMPRESS_ZSTD,
        Compression::None | Compression::Zlib => 0,
    }
}

/// A leaf's header, and the header of each item in it.
const LEAF_HEADER: usize = 101;
const ITEM_HEADER: usize = 25;

/// The runs of an `EXTENT_CSUM` item's sectors that no released extent
/// holds, each with its digests: what is kept of the item when the
/// extents in `released` (each `[start, end)`) give theirs up. The item
/// begins at `offset` and holds `size`-byte digests, one per `sector`.
/// Where a write over `[offset, end)` is cut when it starts in one of the
/// preallocated items `items`, each `(file offset, length)`, and runs past
/// that item's end (#639): that end. `None` when the write starts in no
/// item, or ends at or before the end of the one it starts in.
fn prealloc_end_split(items: &[(u64, u64)], offset: u64, end: u64) -> Option<u64> {
    items
        .iter()
        .map(|&(start, len)| (start, start.saturating_add(len)))
        .filter(|&(start, stop)| start <= offset && offset < stop && stop < end)
        .map(|(_, stop)| stop)
        .min()
}

/// How the sectors `[from, stop)` of a write, starting before any preallocated
/// item they reach, come to that item in the kernel's writeback
/// (`run_delalloc_nocow`), given the file's items in order (#767). `None` when
/// they reach none, or reach one past data that is not this path's to write.
///
/// That walk takes items in turn. Data and a hole item are copied, and an item
/// starting exactly where they end is judged next, so a preallocated one there
/// is written where it lies: the write is cut at its start. Where nothing is
/// recorded, the walk's next item is taken for the hole's end and then stepped
/// over, and so is every item after it, so all of it is copied into one extent.
fn reach_of_prealloc(spans: &[Span], from: u64, stop: u64) -> Option<PreallocReach> {
    let mut at = from;
    let mut over_hole = false;
    let mut left = spans.iter().filter(|s| s.end > from && s.start < stop);
    while let Some(span) = left.next() {
        if span.start > at {
            let only_prealloc =
                span.kind == SpanKind::Prealloc && left.all(|s| s.kind == SpanKind::Prealloc);
            return only_prealloc.then_some(PreallocReach {
                at: span.start,
                through: true,
                over_hole: true,
            });
        }
        match span.kind {
            SpanKind::Prealloc => {
                return (span.start > from).then_some(PreallocReach {
                    at: span.start,
                    through: false,
                    over_hole,
                });
            }
            SpanKind::Hole => over_hole = true,
            SpanKind::Data => {}
        }
        at = span.end;
    }
    None
}

/// Where the sectors `[from, stop)` of a write within the file's size are
/// copied through the preallocated items they reach: they start where no item
/// records anything, and [`reach_of_prealloc`] finds them copied through, as
/// the kernel's writeback does (#774). That item's start; `None` for a write
/// that starts in any item, a hole item included, or reaches no preallocation
/// that way.
fn copied_through_from_hole(spans: &[Span], from: u64, stop: u64) -> Option<u64> {
    if spans.iter().any(|s| s.holds(from)) {
        return None;
    }
    reach_of_prealloc(spans, from, stop)
        .filter(|reach| reach.through)
        .map(|reach| reach.at)
}

fn kept_runs(
    offset: u64,
    data: &[u8],
    size: usize,
    sector: u64,
    released: &[(u64, u64)],
) -> Vec<(u64, Vec<u8>)> {
    let mut runs: Vec<(u64, Vec<u8>)> = Vec::new();
    for (i, digest) in data.chunks_exact(size).enumerate() {
        let at = offset + i as u64 * sector;
        if released.iter().any(|&(a, b)| at >= a && at < b) {
            continue;
        }
        match runs.last_mut() {
            Some((run, bytes)) if *run + (bytes.len() / size) as u64 * sector == at => {
                bytes.extend_from_slice(digest)
            }
            _ => runs.push((at, digest.to_vec())),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::{
        copied_through_from_hole, kept_runs, prealloc_end_split, reach_of_prealloc, PreallocReach,
        Span, SpanKind,
    };

    /// A write within the size is copied through preallocation only when it
    /// starts where nothing is recorded and meets only preallocation after
    /// (#774); a hole item, data or the preallocated item itself at its start
    /// keep the paths they had.
    #[test]
    fn a_write_from_an_unrecorded_hole_into_preallocation_is_copied_through() {
        let span = |start, end, kind| Span { start, end, kind };
        let prealloc = span(65536, 131_072, SpanKind::Prealloc);
        assert_eq!(
            copied_through_from_hole(&[prealloc], 40960, 81920),
            Some(65536),
            "from a hole through part of the item"
        );
        assert_eq!(
            copied_through_from_hole(&[prealloc], 40960, 135_168),
            Some(65536),
            "from a hole over the whole item"
        );
        assert_eq!(
            copied_through_from_hole(&[span(0, 4096, SpanKind::Data), prealloc], 40960, 81920),
            Some(65536),
            "data before the hole does not hold the start"
        );
        for (case, spans, from, stop) in [
            ("ends before the item", vec![prealloc], 40960, 65536),
            ("starts in the item", vec![prealloc], 65536, 81920),
            (
                "an explicit hole item",
                vec![span(0, 65536, SpanKind::Hole), prealloc],
                40960,
                81920,
            ),
            (
                "starts in data",
                vec![span(0, 65536, SpanKind::Data), prealloc],
                40960,
                81920,
            ),
            (
                "data follows the item",
                vec![prealloc, span(131_072, 139_264, SpanKind::Data)],
                40960,
                135_168,
            ),
        ] {
            assert_eq!(copied_through_from_hole(&spans, from, stop), None, "{case}");
        }
    }

    /// A growing write that starts in a preallocated item and runs past its
    /// end is cut at that end (#639); every other write is not cut there.
    /// The kernel's account of the result is in cow_write_oracle.rs.
    #[test]
    fn a_growing_write_is_cut_at_the_end_of_the_preallocated_item_it_starts_in() {
        // One item kept past a 16 KiB file: [16 KiB, 32 KiB).
        let kept = [(16384, 16384)];
        assert_eq!(prealloc_end_split(&kept, 24576, 40960), Some(32768));
        assert_eq!(prealloc_end_split(&kept, 16384, 40960), Some(32768));
        // Inside the item, or ending exactly at its end: nothing to cut.
        assert_eq!(prealloc_end_split(&kept, 24576, 32768), None);
        assert_eq!(prealloc_end_split(&kept, 16384, 24576), None);
        // Starting before the item, or past it, is not this write.
        assert_eq!(prealloc_end_split(&kept, 8192, 40960), None);
        assert_eq!(prealloc_end_split(&kept, 32768, 40960), None);
        // The item the write starts in decides, not a later one.
        let two = [(16384, 8192), (32768, 8192)];
        assert_eq!(prealloc_end_split(&two, 20480, 49152), Some(24576));
        assert_eq!(prealloc_end_split(&[], 0, 4096), None);
    }

    /// The kernel's account of each of these is in cow_write_oracle.rs.
    #[test]
    fn a_write_starting_before_a_preallocated_item_reaches_it_as_writeback_does() {
        let span = |start, end, kind| Span { start, end, kind };
        let data = span(0, 16_384, SpanKind::Data);
        let kept = span(65_536, 131_072, SpanKind::Prealloc);
        let reach = |at, through, over_hole| {
            Some(PreallocReach {
                at,
                through,
                over_hole,
            })
        };
        // Nothing records the hole: copied through.
        assert_eq!(
            reach_of_prealloc(&[data, kept], 16_384, 81_920),
            reach(65_536, true, true)
        );
        // A hole item ends at the item: in two at its start.
        let hole = span(16_384, 65_536, SpanKind::Hole);
        assert_eq!(
            reach_of_prealloc(&[data, hole, kept], 16_384, 81_920),
            reach(65_536, false, true)
        );
        // A hole item ends short of it: copied through.
        let short = span(16_384, 28_672, SpanKind::Hole);
        assert_eq!(
            reach_of_prealloc(&[data, short, kept], 16_384, 81_920),
            reach(65_536, true, true)
        );
        // Regular data ends at it: in two, with no hole between.
        let next = span(16_384, 32_768, SpanKind::Prealloc);
        assert_eq!(
            reach_of_prealloc(&[data, next], 12_288, 24_576),
            reach(16_384, false, false)
        );
        // Past a second item that is not preallocated: not written this way.
        let after = span(131_072, 135_168, SpanKind::Data);
        assert_eq!(
            reach_of_prealloc(&[data, kept, after], 16_384, 140_000),
            None
        );
        // Starting in the item, or reaching none.
        assert_eq!(reach_of_prealloc(&[data, kept], 65_536, 81_920), None);
        assert_eq!(reach_of_prealloc(&[data, kept], 16_384, 65_536), None);
    }

    /// The independent comparison is the sparse EOF case in
    /// cow_write_oracle.rs; this checks the planner before it allocates.
    #[test]
    fn old_eof_zeroing_is_planned_for_a_sector_in_a_hole_too() {
        use crate::{fs::file_extent as fe, mkfs, superblock::le64, Filesystem};
        use fs_core::{BlockDevice, BlockRead, FileDevice};
        use std::{path::PathBuf, sync::Arc};

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let image = Scratch(PathBuf::from(fs_btrfs_test_support::temp_path!(
            "cow-sparse-eof-plan.img"
        )));
        std::fs::create_dir_all(image.0.parent().unwrap()).unwrap();
        std::fs::File::create(&image.0)
            .and_then(|f| f.set_len(128 << 20))
            .unwrap();
        let dev = Arc::new(FileDevice::open_rw(&image.0).unwrap());
        mkfs::format(dev.as_ref(), &mkfs::Options::default()).unwrap();
        for offset in [65_536, 64 << 20] {
            let mut raw = [0; 4096];
            dev.read_at(offset, &mut raw).unwrap();
            let at = crate::superblock::offsets::INCOMPAT_FLAGS;
            let flags = le64(&raw, at) & !crate::superblock::incompat::NO_HOLES;
            raw[at..at + 8].copy_from_slice(&flags.to_le_bytes());
            crate::super_write::stamp_checksum(&mut raw, crate::superblock::ChecksumType::Crc32c);
            dev.write_at(offset, &raw).unwrap();
        }
        let mut fs = Filesystem::mount_rw(dev).unwrap();
        let root = fs.lookup_path("/").unwrap().ino;
        const OLD_SIZE: u64 = 40_000;
        for (name, data_len, offset, len) in [
            ("far", 8192usize, 70_000u64, 5000u64),
            ("next", 8192, 40_960, 100),
            ("same", 8192, 40_100, 100),
            ("empty", 0, 70_000, 5000),
            ("backed", 40_960, 70_000, 5000),
        ] {
            let ino = fs.create(root, name.as_bytes(), 0o644, 0, 0).unwrap();
            if data_len > 0 {
                fs.write(ino, 0, &vec![0x5a; data_len]).unwrap();
            }
            fs.truncate(ino, OLD_SIZE).unwrap();
            assert!(!fs.superblock().has_no_holes());
            let eof_in_hole = fs.items_of(ino).unwrap().iter().any(|(key, data)| {
                key.key_type == super::EXTENT_DATA_KEY
                    && data.len() >= fe::REGULAR_SIZE
                    && le64(data, fe::DISK_BYTENR) == 0
                    && key.offset <= OLD_SIZE
                    && OLD_SIZE < key.offset + le64(data, fe::NUM_BYTES)
            });
            assert_eq!(eof_in_hole, name != "backed", "{name}: fixture shape");
            let targets = fs
                .plan_cow_targets(ino, Some(OLD_SIZE), offset, offset + len, false)
                .unwrap();
            let start = offset / 4096 * 4096;
            let stop = (offset + len).next_multiple_of(4096);
            let expected = match name {
                "backed" => vec![(0, 40_960, false), (start, stop - start, true)],
                // Written back with the sector after it as one extent.
                "next" | "same" => vec![(36_864, stop - 36_864, true)],
                _ => vec![(36_864, 4096, true), (start, stop - start, true)],
            };
            assert_eq!(
                targets
                    .iter()
                    .map(|t| (t.start, t.len, t.hole))
                    .collect::<Vec<_>>(),
                expected,
                "{name}: the old EOF sector and the payload's are the ones copied"
            );
        }
    }

    #[test]
    fn a_growing_write_across_a_hole_from_a_dirty_regular_sector_is_written() {
        for (name, old, at, len, wanted) in [
            (
                "old-sector-over-hole",
                40_000,
                40_960,
                30_000,
                vec![
                    (0, false, 40_960, 0, 36_864),
                    (36_864, false, 36_864, 0, 36_864),
                    (73_728, true, 65_536, 8192, 57_344),
                ],
            ),
            (
                "own-sector-over-hole",
                16_384,
                12_288,
                60_000,
                vec![
                    (0, false, 16_384, 0, 12_288),
                    (12_288, false, 4096, 0, 4096),
                    (16_384, false, 57_344, 0, 57_344),
                    (73_728, true, 65_536, 8192, 57_344),
                ],
            ),
        ] {
            growing_prealloc_write_matches_items(name, old, at, len, false, wanted);
        }
    }

    #[test]
    fn a_growing_write_past_an_old_end_inside_a_preallocated_sector_is_written() {
        growing_prealloc_write_matches_items(
            "old-end-in-item",
            40_000,
            50_000,
            5000,
            true,
            vec![
                (0, true, 65_536, 0, 36_864),
                (36_864, false, 65_536, 36_864, 4096),
                (49_152, false, 8192, 0, 8192),
            ],
        );
    }

    fn growing_prealloc_write_matches_items(
        name: &str,
        old: usize,
        at: u64,
        len: usize,
        truncated: bool,
        wanted: Vec<(u64, bool, u64, u64, u64)>,
    ) {
        use crate::{fs::file_extent as fe, mkfs, superblock::le64, Filesystem};
        use fs_core::FileDevice;
        use std::{path::PathBuf, sync::Arc};

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let image = Scratch(PathBuf::from(fs_btrfs_test_support::temp_path!(
            "cow-crossing-{name}.img"
        )));
        std::fs::create_dir_all(image.0.parent().unwrap()).unwrap();
        std::fs::File::create(&image.0)
            .and_then(|file| file.set_len(128 << 20))
            .unwrap();
        let dev = Arc::new(FileDevice::open_rw(&image.0).unwrap());
        mkfs::format(dev.as_ref(), &mkfs::Options::default()).unwrap();
        let mut fs = Filesystem::mount_rw(dev).unwrap();
        let root = fs.lookup_path("/").unwrap().ino;
        let ino = fs.create(root, name.as_bytes(), 0o644, 0, 0).unwrap();
        if truncated {
            fs.fallocate(ino, 0, 65_536, false).unwrap();
            fs.truncate(ino, old as u64).unwrap();
        } else {
            fs.write(ino, 0, &vec![0x41; old]).unwrap();
            fs.fallocate(ino, 65_536, 65_536, true).unwrap();
        }
        let mut bytes = fs.read_file(ino).unwrap();
        bytes.resize(at as usize + len, 0);
        bytes[at as usize..].fill(0x5a);
        assert_eq!(
            fs.write(ino, at, &vec![0x5a; len])
                .unwrap_or_else(|error| panic!("{name}: {error}")),
            len
        );
        assert_eq!(fs.read_file(ino).unwrap(), bytes, "{name}");
        let found: Vec<_> = fs
            .items_of(ino)
            .unwrap()
            .into_iter()
            .filter(|(key, _)| key.key_type == super::EXTENT_DATA_KEY)
            .map(|(key, data)| {
                (
                    key.offset,
                    data[fe::TYPE] == super::EXTENT_PREALLOC,
                    le64(&data, fe::DISK_NUM_BYTES),
                    le64(&data, fe::OFFSET),
                    le64(&data, fe::NUM_BYTES),
                )
            })
            .collect();
        assert_eq!(found, wanted, "{name}: the items the kernel leaves");
    }

    /// A growing write into space preallocated past the end is written when
    /// it is off a sector or starts before the item (#767), on the kernel's
    /// layout for a volume with no-holes, which cow_write_oracle.rs measures
    /// against the kernel on a volume of each kind.
    #[test]
    fn a_growing_write_into_kept_preallocation_off_a_sector_or_from_before_it_is_written() {
        use crate::{fs::file_extent as fe, mkfs, superblock::le64, Filesystem};
        use fs_core::FileDevice;
        use std::{path::PathBuf, sync::Arc};

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let image = Scratch(PathBuf::from(fs_btrfs_test_support::temp_path!(
            "cow-grow-into-kept.img"
        )));
        std::fs::create_dir_all(image.0.parent().unwrap()).unwrap();
        std::fs::File::create(&image.0)
            .and_then(|f| f.set_len(128 << 20))
            .unwrap();
        let dev = Arc::new(FileDevice::open_rw(&image.0).unwrap());
        mkfs::format(dev.as_ref(), &mkfs::Options::default()).unwrap();
        let mut fs = Filesystem::mount_rw(dev).unwrap();
        assert!(fs.superblock().has_no_holes());
        let root = fs.lookup_path("/").unwrap().ino;
        const KEPT: u64 = 65_536;
        // Each item: its offset, whether it is preallocated, its length.
        type Items = &'static [(u64, bool, u64)];
        let cases: [(&str, usize, u64, u64, usize, Items); 3] = [
            (
                "odd-old-end",
                40_000,
                40_960,
                50_000,
                5000,
                &[
                    (0, false, 36_864),
                    (36_864, false, 4096),
                    (40_960, true, 8192),
                    (49_152, false, 8192),
                    (57_344, true, 49_152),
                ],
            ),
            (
                "odd-write-end",
                16_384,
                16_384,
                16_384,
                5000,
                &[
                    (0, false, 16_384),
                    (16_384, false, 8192),
                    (24_576, true, 57_344),
                ],
            ),
            (
                "into-item",
                16_384,
                65_536,
                16_384,
                65_536,
                &[
                    (0, false, 16_384),
                    (16_384, false, 65_536),
                    (81_920, true, 49_152),
                ],
            ),
        ];
        for (name, old, kept_at, at, len, items) in cases {
            let ino = fs.create(root, name.as_bytes(), 0o644, 0, 0).unwrap();
            fs.write(ino, 0, &vec![0x41; old]).unwrap();
            fs.fallocate(ino, kept_at, KEPT, true).unwrap();
            let mut bytes = vec![0x41; old];
            bytes.resize(at as usize + len, 0);
            bytes[at as usize..].fill(0x5a);
            assert_eq!(
                fs.write(ino, at, &vec![0x5a; len])
                    .unwrap_or_else(|e| panic!("{name}: {e}")),
                len
            );
            assert_eq!(fs.read_file(ino).unwrap(), bytes, "{name}");
            let found: Vec<(u64, bool, u64)> = fs
                .items_of(ino)
                .unwrap()
                .into_iter()
                .filter(|(key, _)| key.key_type == super::EXTENT_DATA_KEY)
                .map(|(key, data)| {
                    (
                        key.offset,
                        data[fe::TYPE] == super::EXTENT_PREALLOC,
                        le64(&data, fe::NUM_BYTES),
                    )
                })
                .collect();
            assert_eq!(found, items, "{name}: the items the kernel leaves");
        }
    }

    /// The kernel comparison for these shapes lives in cow_write_oracle.rs.
    #[test]
    fn a_growing_write_records_its_gap_beside_the_trailing_hole() {
        use crate::{fs::file_extent as fe, mkfs, superblock::le64, Filesystem};
        use fs_core::{BlockDevice, BlockRead, FileDevice};
        use std::{path::PathBuf, sync::Arc};

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }

        // Each file's hole items once it is written, and how many sectors
        // it then holds: a file ending partway through a hole has that
        // sector allocated too, so its old hole ends a sector earlier.
        for (name, old_size, data_len, wanted, sectors) in [
            (
                "aligned",
                32_768,
                8192,
                vec![(8192, 24_576), (32_768, 32_768)],
                4,
            ),
            (
                "partial",
                40_000,
                8192,
                vec![(8192, 28_672), (40_960, 24_576)],
                5,
            ),
            ("sparse", 40_000, 0, vec![(0, 36_864), (40_960, 24_576)], 3),
        ] {
            let image = Scratch(PathBuf::from(fs_btrfs_test_support::temp_path!(
                "cow-grow-trailing-hole-{name}.img"
            )));
            std::fs::create_dir_all(image.0.parent().unwrap()).unwrap();
            std::fs::File::create(&image.0)
                .and_then(|f| f.set_len(128 << 20))
                .unwrap();
            let dev = Arc::new(FileDevice::open_rw(&image.0).unwrap());
            mkfs::format(dev.as_ref(), &mkfs::Options::default()).unwrap();
            // Change both on-disk superblocks: changing only the parsed
            // flag would be lost when the first commit reloads the mount.
            for offset in [65_536, 64 << 20] {
                let mut raw = [0; 4096];
                dev.read_at(offset, &mut raw).unwrap();
                let at = crate::superblock::offsets::INCOMPAT_FLAGS;
                let flags = le64(&raw, at) & !crate::superblock::incompat::NO_HOLES;
                raw[at..at + 8].copy_from_slice(&flags.to_le_bytes());
                crate::super_write::stamp_checksum(
                    &mut raw,
                    crate::superblock::ChecksumType::Crc32c,
                );
                dev.write_at(offset, &raw).unwrap();
            }
            let mut fs = Filesystem::mount_rw(dev).unwrap();
            assert!(!fs.superblock().has_no_holes());
            let root = fs.lookup_path("/").unwrap().ino;
            let ino = fs.create(root, b"file", 0o644, 0, 0).unwrap();
            if data_len > 0 {
                fs.write(ino, 0, &vec![0x5a; data_len]).unwrap();
            }
            fs.truncate(ino, old_size).unwrap();
            assert!(!fs.superblock().has_no_holes());
            fs.write(ino, 65_536, &[0xc3; 5000]).unwrap();
            let holes: Vec<_> = fs
                .items_of(ino)
                .unwrap()
                .into_iter()
                .filter(|(key, data)| {
                    key.key_type == super::EXTENT_DATA_KEY
                        && data.len() >= fe::REGULAR_SIZE
                        && le64(data, fe::DISK_BYTENR) == 0
                })
                .map(|(key, data)| (key.offset, le64(&data, fe::NUM_BYTES)))
                .collect();
            assert_eq!(
                holes, wanted,
                "{name}: the old hole and the new gap must stay two items"
            );
            let inode = fs.read_inode(ino).unwrap();
            assert_eq!((inode.size, inode.nbytes), (70_536, sectors * 4096));
            let mut expected = vec![0x5a; data_len];
            expected.resize(65_536, 0);
            expected.extend_from_slice(&[0xc3; 5000]);
            assert_eq!(fs.read_file(ino).unwrap(), expected, "{name}");
        }
    }

    /// Eight 4-byte digests from 0x10000, one per 4 KiB sector, each
    /// holding its own index.
    fn item() -> Vec<u8> {
        (0u32..8).flat_map(|i| i.to_le_bytes()).collect()
    }

    fn digests(range: std::ops::Range<u32>) -> Vec<u8> {
        range.flat_map(|i| i.to_le_bytes()).collect()
    }

    #[test]
    fn an_item_keeps_the_sectors_on_either_side_of_a_released_extent() {
        let runs = kept_runs(0x10000, &item(), 4, 4096, &[(0x11000, 0x13000)]);
        assert_eq!(
            runs,
            vec![(0x10000, digests(0..1)), (0x13000, digests(3..8))],
            "the head stays under its key and the tail moves to the extent's end"
        );
    }

    #[test]
    fn an_item_wholly_inside_released_extents_keeps_nothing() {
        assert!(kept_runs(0x10000, &item(), 4, 4096, &[(0x10000, 0x18000)]).is_empty());
        assert!(
            kept_runs(
                0x10000,
                &item(),
                4,
                4096,
                &[(0x10000, 0x14000), (0x14000, 0x18000)]
            )
            .is_empty(),
            "two adjacent released extents release the whole item between them"
        );
    }

    #[test]
    fn an_item_losing_only_its_head_keeps_its_tail_under_a_new_key() {
        let runs = kept_runs(0x10000, &item(), 4, 4096, &[(0xf000, 0x12000)]);
        assert_eq!(runs, vec![(0x12000, digests(2..8))]);
    }

    #[test]
    fn an_item_no_released_extent_reaches_is_kept_whole() {
        let runs = kept_runs(0x10000, &item(), 4, 4096, &[(0x20000, 0x30000)]);
        assert_eq!(runs, vec![(0x10000, item())]);
    }
}
