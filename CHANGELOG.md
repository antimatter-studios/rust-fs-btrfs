# Changelog

Notable changes to `rust-fs-btrfs` (published as `am-fs-btrfs` until its last version), newest first. This is a `0.x` crate, so the
**minor** is the compatibility boundary: a minor bump may break API, a patch
never does.

Changes not yet released are fragments in [`changelog.d/`](changelog.d/), one per
pull request; a release gathers them into a section here.

## [Unreleased]

## [0.13.0] — 2026-12-22

### Added

- Releases carry the command-line tools for Windows, as `windows-x86_64` and `windows-arm64` zips.

### Changed

- **Breaking:** the C ABI (`capi`, and rust-fs-core's `ffi` beneath it) is built only under the new `ffi` feature. A consumer of the static library or the `fs_btrfs_*` functions now asks for `features = ["ffi"]`; a Rust crate that depends on this one no longer compiles a second copy of core's `#[no_mangle]` symbols.

### Fixed

- `fs.btrfs` writable verbs and `fsck.btrfs` open a target by its exact path bytes, so a non-UTF-8 image name is neither missed nor replaced by its printable spelling.

## [0.12.0] — 2026-12-16

### Added

- **A linux-arm64 tarball ships with every release.** Beside darwin-arm64 and
  linux-x86_64, each release attaches `rust-fs-btrfs-<version>-linux-arm64.tar.gz`
  with the same checksum and attestation. Its packaged tools answer `--version`
  on an aarch64 host before the tarball is attached.

- **A nodatacow file can be given new data (#900).** `Filesystem::write` on a
  `chattr +C` file used to refuse any write that grew it, or landed in a hole
  or a preallocated range, so a new file in a nodatacow directory could never
  hold data. Such a write now allocates new extents in one transaction, with
  no checksums and no compression, as the kernel does when nocow writeback
  has no extent to write over. Later writes to those extents go in place.
  Writes inside extents the file already has still go in place, with the same
  refusals as before.
- **`fs.btrfs write --atomic` replaces a nodatacow file (#900).** It used to
  exit 3 for a `chattr +C` file given any bytes, because the new file it
  stages in the same directory could not be filled. The replacement is now
  written into new extents and keeps the NODATACOW flag.

- **A log a kernel before 5.17 left after a directory `fsync` is replayed.**
  Such a log names the directory's entries by name hash (`DIR_LOG_ITEM`) as well
  as by index, and a read-write mount refused it. It is now replayed as Linux
  5.10 replays it, checked against 5.10's own replay of the same volume. A
  hashed range that does not match its index range is still refused before
  anything is written.

- `Filesystem::rebuild_missing_device` rebuilds a missing member of a pool onto a blank device from the members that are left, the way `btrfs replace` does on a degraded mount. The new device takes the missing one's devid, device UUID and size. A RAID1, RAID1C3, RAID1C4 or RAID10 stripe is copied from another copy, and a RAID5 stripe is computed again from the rest of its full stripe, parity included. Nothing is written to the remaining members. The rebuilt pool is scrubbed before it is returned, and if the scrub finds any error the rebuild is undone. If a SINGLE, DUP or RAID0 chunk on the missing device has no other copy, the rebuild is refused before anything is written. RAID6 is refused too.

### Fixed

- Building the Btrfs C ABI with rust-fs-core 0.7.0 now enables the core device-handle interface.

- Replacing a RAID1 or RAID5 member after a device-extent read failure rebuilds it from the surviving members and verifies the rebuilt pool before wiping the source superblocks.

## [0.11.0] — 2026-12-13

### Added

- `chore prove` runs every task the Linux CI jobs run (lint, the script tests, unit, tools, hole-prealloc, fixtures, the suite, images, new-kernel, the staged CLI and semver) one after another, keeps going after a failure, and ends with a verdict naming each task and its log. A script test fails when a Linux CI command has no task in `prove`.

- **A subvolume can be snapshotted (#267).** `create_snapshot` takes a
  snapshot of the top-level subvolume or any other, writable or
  read-only, into a directory of the top-level subvolume as one
  transaction, the way `btrfs subvolume snapshot` does: the new tree's
  root is a copy of its source's, each data extent the source refers to
  gains a reference from the snapshot, and the snapshot's root item names
  its source's UUID as its parent.
- **A subvolume's UUIDs can be read (#267).** `subvolume_uuids` returns a
  subvolume's own UUID and the UUID of the subvolume it is a snapshot of.

- **`fs.btrfs subvolume` creates a subvolume and sets its flags (#267).**
  `subvolume create [--mode OCTAL] PATH` makes an empty subvolume in a
  directory of the top-level subvolume and reports its id,
  `subvolume set-read-only ID true|false` makes one read-only or writable
  again, and `subvolume set-default ID` names the one a mount without
  `subvol=` shows. A name already there, a missing parent and an id no
  subvolume has are refused with exit 4, and what the library refuses
  with exit 3.

- **The C ABI creates an empty subvolume (#267).** `fs_btrfs_subvol_create`
  makes one at a path in a directory of the top-level subvolume, with the
  requested mode and owned like the directory it is made in, and returns
  the new subvolume's id. A handle opened on another subvolume, a volume
  with quotas enabled, or a top level carrying a `btrfs.*` property to
  inherit is refused with ENOTSUP.

- **A subvolume is deleted through the C ABI and the command line (#267).**
  `fs_btrfs_subvol_delete(fs, path)` and `fs.btrfs subvolume delete PATH`
  reach the library's lazy delete: the subvolume's entry, references and
  UUID go in one transaction and the kernel's cleaner drops its tree on the
  next read-write mount. The C call returns 0, or -1 with the error
  recorded; the command reports the deleted id, and exits 4 for a missing
  name, a name that is no subvolume or a missing parent, and 3 for what the
  library refuses: the default subvolume, one holding another, a read-only
  top level or a volume with quotas enabled.

- **A subvolume can be deleted (#267).** `delete_subvolume` removes one
  from a directory of the top-level subvolume as one transaction, the way
  `btrfs subvolume delete` does: the parent's entry, the subvolume's
  references and its UUID go, its root item is marked dead, and an orphan
  item leaves its tree for the kernel's cleaner to drop on the next
  read-write mount. The default subvolume, and one that holds another
  subvolume, are refused.

- **A subvolume is snapshotted through the C ABI and the command line
  (#267).** `fs_btrfs_subvol_snapshot(fs, source, path, read_only)` and
  `fs.btrfs subvolume snapshot [--read-only] SOURCE PATH` reach the
  library's `create_snapshot`, the source named by the path of its top
  directory as `btrfs subvolume snapshot` names it. The C call returns the
  snapshot's id, or 0 with the error recorded; the command reports the id,
  and exits 4 for a source that is no subvolume, a name already there or a
  missing parent, and 3 for what the library refuses: a read-only top
  level or a volume with quotas enabled.

- **A file is defragmented through the C ABI and `fs.btrfs defragment` (#305).**
  `fs_btrfs_defragment` rewrites each run of a regular file's adjacent
  extents shorter than a target (0 for the default, 32 MiB) as one
  extent, copy-on-write, and fills a `fs_btrfs_defrag_t` with the file's
  extent items before and after, the runs rewritten and the bytes copied.
  `fs.btrfs defragment [--target SIZE] PATH` does the same and reports
  those counts. A missing path, or one that is not a regular file, is
  ENOENT or EISDIR, exit 4; a target shorter than a sector and an extent a
  snapshot may share are ENOTSUP, exit 3.

- **`fs.btrfs import` and `export` keep links, times and attributes (#435, #440).**
  `import --recursive --preserve=times,links,xattrs` keeps hard links, symbolic
  links, access and modification times and extended attributes, and
  `export --recursive --preserve=xattrs` carries extended attributes out.

- `fs.btrfs TARGET export --recursive PATH DEST` copies a directory tree
  through rust-fs-core's shared tree transfer, entering subvolumes and
  snapshots as `ls --recursive` does. Every item is reported as completed,
  skipped, refused or failed, and a partial tree exits 1. Existing
  directories are merged into, `--max-depth` bounds the walk, and special
  files are skipped. A file whose data cannot be read fails alone and is
  never published. `--preserve=links` recreates symlinks without following
  them and keeps hard links, with a snapshot's files never linked to its
  source's; `--preserve=times` sets the stored access and modification
  times. `--verify` reads each staged file back before publication, for
  single files too. Checked against the guest kernel's own view of a tree 33
  directories deep (#541).

- **A metadata block group converts between single and DUP (#588, part of #400).**
  `Filesystem::relocate_block_group` with `Some(ChunkProfile::Dup)` or
  `Some(ChunkProfile::Single)` moves a single metadata group into a new DUP
  chunk, or a DUP one into a new single chunk, copying its tree blocks there
  and removing the old chunk, instead of refusing the conversion. System
  groups, every other conversion, and relocating a DUP metadata group without
  one are still refused before anything is written.

- **A write spanning a kept preallocated item's end and the file's end is written (#639).** A copy-on-write write that starts in an item `fallocate --keep-size` preallocated past the end of a file and runs past that item, growing the file, is cut at the item's end: the part in the item is written where its extent lies and the item split, as the kernel does, and the rest is written as any growing write. It was refused.

- `Filesystem::relocate_block_group_off` moves a single or DUP block group in a pool onto the other members, never onto the device being emptied, with tree blocks kept off that device wherever another metadata group has room.

- **A range can be deduplicated against another file (#712).**
  `dedupe_range` and `fs_btrfs_dedupe_range` compare two ranges as the
  kernel's `FIDEDUPERANGE` does and, when they hold the same bytes, make the
  destination's range a clone of the source's in one committed transaction.
  A range must lie inside both files, only whole sectors are shared unless both
  ranges run to their files' ends, and the destination's change and
  modification times do not move.

- **`fs.btrfs write --atomic` replaces a file in one transaction, or refuses (#899).**
  The new contents are staged beside PATH as
  `.fs-btrfs-write-PID-RANDOM.partial`, created 0600 without set-id bits
  and given the file's extended attributes and mode only once its contents
  are in, then renamed over PATH in one committed transaction, so a crash
  leaves PATH holding exactly the old contents or the new ones, at any
  length. The replacement keeps the old mode, owner and extended
  attributes, and its times are new. A file with several names, a file
  whose inode flags a new file in its directory would not take, a
  NODATACOW file given any bytes (#900) and `--at` are refused with exit 3
  before the image is opened for writing. Plain `write` is unchanged, and
  its help and the README now say that a NODATACOW file overwritten in
  place can be left half written by a crash.

- **Balance reaches callers (#402).** `Filesystem::balance` relocates
  every block group a list of `balance::Balance` filters selects, each into
  a newly allocated chunk, and reports where each went. Which groups is
  decided once, and every one is checked against what relocation refuses
  before the first moves. The C ABI gains `fs_btrfs_balance(fs, kinds,
  convert)`, with `FS_BTRFS_BALANCE_SINGLE` for a conversion to single as
  the kernel spells it: EROFS on a read-only handle, EINVAL for kinds or a
  conversion it cannot mean, ENOTSUP for what relocation refuses. The
  command-line tools gain `fs.btrfs balance -d[FILTERS] -m[FILTERS]`, with
  `convert=`, `profiles=`, `usage=` and `soft` as `btrfs balance start`
  takes them; the kernel's other filters answer `not implemented`. `-m`
  moves metadata groups only: a balance does not move system groups
  (#704).

- **A block group is relocated, and a single data group converted to DUP
  (#304: #397, #398, #399, #400).** `Filesystem::relocate_block_group`
  allocates a chunk of the group's profile -- its chunk item, a device
  extent per stripe, an empty block group item, its free-space records and
  the device's `bytes_used` -- in one committed transaction, moves the
  group's contents, then removes the old group in another. A data group's
  extents move at most 64 per committed transaction: each extent's bytes
  are read verified against their digests and written into every copy of
  the new chunk, and the batch's commit re-points every file item naming
  it (reflinks, clones within one file and the bookends of a partial
  overwrite included), moves its extent item and back references, files
  its checksums under the new sectors, and carries the free-space tree and
  both groups' `used` with it. Preallocated and `NODATASUM` extents move
  with the checksums they have and none are invented. A metadata group's
  tree blocks are copied out in one transaction
  (`Filesystem::copy_tree_blocks_out_of`), the group kept out of the tree
  block allocator while it empties.
- **DUP chunks are allocated on one device.** Both stripes are placed
  without overlapping, each with its device extent, and both charged to
  the device's bytes used.
- **A single data block group converts to DUP.**
  `relocate_block_group(start, Some(ChunkProfile::Dup))` moves the group
  into a new DUP chunk, every moved sector written to both copies.
- **A balance filter selects block groups.** `balance::Balance` takes the
  kernel's `kinds`, `usage`, `profiles` and `convert` filters, leaving a
  group already in the target profile where it is, as the kernel's soft
  mode does; `Balance::selects` answers for one group and
  `balance::profile_bits` gives a profile's chunk type bits.
- **What a relocation refuses**, before anything is written: a system group's conversion, any conversion but
  a single data group's to DUP, a group of any profile but single, a
  volume of more than one device, with no free-space tree or with a block
  group tree, a checksummed file's sector with no checksum, snapshot-shared
  data or tree blocks, mixed data and metadata groups, and a log tree
  awaiting replay. A batch that fails after an earlier one committed
  leaves every extent in exactly one of the two groups.

- **A DUP data block group converts to single (#587, part of #400).**
  `Filesystem::relocate_block_group` with `Some(ChunkProfile::Single)` moves a
  DUP data group into a new single chunk, reading each extent from whichever
  copy verifies, and removes the DUP chunk with both its device extents,
  instead of refusing the group. DUP metadata groups, and relocating a DUP
  data group without that conversion, are still refused before anything is
  written.

- **Snapshot-shared data extents relocate with their subvolumes (#401).**
  Balance follows shared leaf references across live subvolumes, checks their
  item counts, and converts them to ordinary data references as copy-on-write
  gives each subvolume its own leaf.

- **A data block group's extents enumerated (#396, part of #304).**
  `Filesystem::block_group_extents` lists every data extent of a data
  block group, in address order, each with every `EXTENT_DATA` item that
  names it (tree, inode, file offset, offset into the extent, length),
  found through the extent's keyed back references and checked against
  its reference count: the first step of relocating a block group. A
  metadata or system group, a shared data reference, references that do
  not add up, and a volume where a subvolume has been snapshotted are
  refused by name.

- Volumes with the block-group-tree feature support writes, maintaining group usage and chunk creation and removal in their dedicated tree.

- **A member of a RAID10, RAID5 or RAID6 pool can be removed (#816).**
  `Filesystem::remove_device` relocates each RAID10, RAID5 and RAID6 group
  on the device into a new group of the same profile, striped over as many
  of the other members as have room (an even number, at least four, for
  RAID10; at least two for RAID5 and three for RAID6), with RAID5/6 parity
  written for every full stripe. Balance and `relocate_block_group` move
  these groups too. RAID0 groups are still refused.

- A metadata node split now cascades through every full ancestor, growing the tree a level when the root also splits.

- `fs.btrfs TARGET export PATH DEST [--replace]` copies a regular file through the shared bounded transfer, reports its byte count and SHA-256, and publishes a local destination only when complete. Subvolume and snapshot paths retain their own inode identity; `DEST -` streams raw bytes. Directories, symlinks and special files are refused.

- `fs.btrfs TARGET import [--recursive] [--replace] [--verify] SOURCE PATH` streams a local file, stdin or a local tree into the image through rust-fs-core's shared import: each file is staged beside PATH, written copy-on-write in bounded chunks, optionally read back through a fresh open, and published by one committed rename only when complete. A refusal, a full volume or a signal unlinks the staged file and leaves PATH as it was; `--replace` replaces an existing file in the rename's own transaction, never deleting it first.

- `fs.btrfs ls --recursive` (`-R`) walks in byte-sorted depth-first order, entering and marking subvolumes and snapshots without following symlinks. Entries add absolute paths and relative depths; repeated real directories are marked and not entered again. Depth and entry bounds default to 64 and 100000, exact fits succeed, and a bound or unreadable directory retains the collected report on stdout with exit 1. The kernel-oracle test compares nested subvolumes and an ancestor snapshot with GNU find in the test VM.

- `fs.btrfs mkdir --parents PATH` (`-p`) makes every missing directory on the
  way to PATH, mode 0755 (`--mode` is PATH's own), and reports
  `{"path": ..., "created": [...]}`, listing only the directories made. A
  chain already there, through a subvolume included, is success with nothing
  written. A file, a symlink or a name too long anywhere on the way, and an
  empty path, exit 1 with the reason the kernel's `mkdir -p` gives, and a
  directory inside a subvolume other than the top level exits 3; each is
  refused before the image is opened for writing, so no partial chain is
  left. A symlink is never followed (#414).

- **`fs.btrfs resize` grows and shrinks a filesystem (#264).** It answered
  `not implemented`. It takes a size (`20G`), a change to the current one
  (`+1G`, `-512M`) or `max`, and commits the library's resize as one
  transaction. An image file is made longer before a grow, given its
  length back if the resize is then refused, and cut to the new end after
  a shrink, which needs `--force`; so does growing a filesystem at
  `--offset`, where the partition's end cannot be seen. A chunk past the
  new end and a pool of several devices are still refused with exit 3.

- `fs.btrfs stat PATH` reports identity, type, mode, owner, links, sizes and
  all four timestamps as signed seconds plus nanoseconds, without following
  a symlink. Btrfs metadata includes the containing subvolume, named flags
  with unknown bits kept in hex, generation, transid, sequence and the
  compression property, null when absent (#412).

- `fs.btrfs TARGET write --at BYTES PATH` accepts a byte position inside a file and answers `not implemented` (exit 3) before reading stdin or opening the target, including at position zero. `--offset` remains the filesystem offset inside the target, and plain `write` keeps its existing behavior.

- `fs.btrfs TARGET xattr PATH` lists extended attribute names and byte lengths as JSON or text; adding `NAME` reads its raw value to stdout or `-o FILE`, including inside subvolumes and snapshots. Non-UTF-8 names retain their exact bytes in `name_hex`.

- **Reflink and clone-range (#269).** `Filesystem::clone_range` and
  `fs_btrfs_clone_range` clone a range of one regular file into another,
  or into itself where the ranges do not overlap, as one committed
  transaction. No data is copied: the destination gains file items naming
  the source's extents, and each extent gains an inline back reference
  placed where the kernel looks for it. The kernel's range rules hold: a
  length of zero clones to the source's end, and offsets must be whole
  sectors. A destination range that already holds data, inline data, an
  extent whose references are kept as items of their own, files that
  differ in whether they checksum their data, and volumes without the
  no-holes feature are refused.

- **Copies are written compressed as LZO and zstd too, and a mount can
  ask for compression (#265).** A file whose compression property names
  LZO or zstd was stored uncompressed; it is now written in that
  algorithm, in the framing the kernel reads: LZO as one segment per
  sector behind a length that never straddles a sector boundary, zstd as
  one frame whose window is a single compression unit. The property alone
  is enough, and `none` declines, as the kernel reads it.
  `Filesystem::set_compression` and `fs_btrfs_set_compression` are the
  kernel's `compress=` mount option. A copy is kept compressed only when
  that saves a sector, a `nodatasum` file is never compressed, and the
  first LZO or zstd extent on a volume sets the feature flag announcing
  it, in the same commit.

- Copy-on-write writes drop a keyed data reference held in a different extent-tree leaf from its extent record, preserving every other reference.

- **A copy-on-write write inside a compressed inline extent (#438).** It
  was refused. The item is decoded, the write applied, and the result
  stored inline again: compressed when the file asks for compression and
  the encoding is smaller, as the kernel decides, otherwise uncompressed.

- **A copy-on-write write grows a file on a volume without the no-holes
  feature (#436).** It was refused. As the kernel does, the gap a write
  past the end leaves is recorded as a hole item from the sector after the
  old end to the sector the write starts in, and an append at the end
  adds no hole item.

- **A copy-on-write write that grows an inline file within the inline
  limit (#530).** It was refused. When the grown data still fits inline,
  the inline item is rewritten longer and the inode's size and nbytes
  move with it, and the file stays inline, as the kernel leaves it.

- **A copy-on-write write that grows an inline file past the inline
  limit, or starts past its end (#507).** An append the inline item could
  no longer hold was refused, and a write starting past the end within the
  first sector planned a new extent at the old, unaligned end of the file.
  The inline data now moves into a regular extent at offset 0 with the
  write, as the kernel moves it, leaving only sector-aligned extents.

- **A copy-on-write write grows a file from at or before its end (#432).**
  It was refused. The sectors past the old last extent become a new extent
  with an `EXTENT_DATA` item of its own, checksummed or compressed as the
  file asks, the bytes past the old end read as zeros, and the inode's
  `size` moves to where the write stops while `nbytes` grows by the
  sectors added, in one committed transaction, on a volume with the
  no-holes feature. A write that starts past the end, leaving a gap, and
  growing a file on a volume without no-holes are still refused.

- **A copy-on-write write inside an uncompressed inline extent (#437).**
  It was refused. A write that lies within a small file's inline data
  rewrites that item with the new bytes, its size unchanged, and the file
  stays inline, as the kernel leaves it; the inode's times, `transid` and
  `sequence` move as for any write.

- **A growing copy-on-write write into space preallocated past the end
  (#603).** When one item `fallocate --keep-size` left past the end of a
  file holds the old end, any gap before the write and the write itself,
  the bytes are written where that extent lies, as a write within the size
  is, the gap stays preallocated and only the size moves, as the kernel
  does.

- A copy-on-write write into a shared extent whose reference the kernel filed as a keyed `EXTENT_DATA_REF` item (an extent reflinked into many files) drops that item, counting it down or deleting it, and lowers the record's total, instead of refusing the write.

- **A copy-on-write write that starts past a file's end is written (#433).**
  It was refused. As the kernel does, when the old end lies partway through
  a sector the write does not cover, that sector is copied first with zeros
  past the old end, so bytes left on disk there never read back; the gap
  is an implicit hole with no item, the write's own sectors are a new
  extent, and `size` and `nbytes` move as for an append, on a volume with
  the no-holes feature.

- **A copy-on-write write spanning a regular extent and a preallocated item
  (#638).** It was refused. The write is split at the preallocated item's
  edge: the regular sectors go to a new extent and the preallocated ones are
  written where their extent lies, the item splitting at the write's end, as
  the kernel does.

- **A copy-on-write write strictly inside a preallocated item (#537).** It
  was refused. The bytes are written where the preallocated extent lies and
  the item splits in three over the same extent, preallocated before the
  write, regular for the written sectors and preallocated after, with the
  extent's reference counted up by two and only the written sectors
  checksummed, as the kernel does.

- **A copy-on-write write at the start or end of a preallocated item
  (#536).** It was refused. The bytes are written where the preallocated
  extent lies and the item splits in two over the same extent, a regular
  item for the written sectors and a preallocated one for the rest, with
  the extent's reference counted up and only the written sectors
  checksummed, as the kernel does; a write into the middle of a
  preallocated item is still refused.

- **A copy-on-write write covering a whole preallocated item (#535).** It
  was refused. The bytes are written where the preallocated extent lies,
  the item becomes regular in place, and the written sectors gain
  checksums, as the kernel does; a write into part of a preallocated item
  is still refused.

- **A copy-on-write write into an extent a reflink shares copies it and
  keeps the other references (#261).** The write refused an extent with
  more than one reference. When the extent is newer than the last
  snapshot, every reference is a file item: the write now copies the
  item's bytes into a new extent and drops only that item's inline back
  reference from the old extent's record, which keeps its bytes, checksums
  and space for the reflink, or for another item of the same file outside
  the write. An extent every reference of which the write replaces is
  released once, however many of its items named it. An extent a snapshot
  may share is still refused.

- A copy-on-write write into an extent a snapshot shares copies it: the top-level subvolume's item is pointed at the copy, and the old extent keeps the snapshot's reference and loses only the top level's, instead of refusing the write. A file written before a read-only or writable snapshot can now be written again.

- **A copy-on-write write reaches files inside a subvolume other than the
  top level (#445).** A handle from `open_subvolume` on a writable mount
  refused `write` as read-only. Its copy-on-write writes now plan against
  the subvolume's own tree, check its `ROOT_ITEM`'s `last_snapshot`, and
  name that tree in the data references and in the commit, and the handle
  stays on the subvolume afterwards. `tests/subvol_cow_write_kernel.rs`
  writes into a kernel-made file inside a subvolume and has
  `btrfs check --check-data-csum` and a scrub pass, the kernel read the
  bytes back through a `subvol=` mount, and the top level unchanged. An
  in-place write to a `nodatacow` file inside a subvolume is still
  refused.

- A transaction splits an overflowing checksum leaf into as many blocks as its items need, carrying every new pointer through full ancestors and recording every allocated block.

- **Defragment (#305).** `Filesystem::defragment` and `defragment_to`
  rewrite each run of a file's adjacent extents shorter than a target size
  (32 MiB by default, as `btrfs filesystem defragment -t` uses) as one new
  extent, copy-on-write and in one committed transaction: the run's first
  item covers the copy, the items after it are deleted, the old extents
  are released with their checksums, and the copy gains a digest per
  sector. An extent a reflink shares is copied too and the file's
  reference to it dropped, which breaks the reflink as the kernel does by
  default. Inline, preallocated and compressed extents, holes, and an
  extent the file references more than once are left as they are; an
  extent a snapshot may share is refused.

- **A salvage open browses a volume whose log was never replayed.** When the validating mount refuses only an unreplayed log, `BtrfsVolume::open_for_salvage` opens the committed trees the way the kernel's `ro,nologreplay` does, and the file layer can browse them. The health verdict still reports the log.

- **A device is added to a filesystem (#303).** `Filesystem::add_device`
  makes a device a member of a single-device volume or of a pool, in one
  committed transaction: a `DEV_ITEM` for it in the chunk tree, the
  device count and size raised in every member's superblock, and a
  superblock on the new device naming itself. No chunk is placed on it;
  the kernel allocates there as it needs the space. A device already in
  the filesystem, or one with no room past its first MiB, is refused.

- **A device is removed (#303).** `Filesystem::remove_device` takes a
  device that holds no chunk out of a pool in one committed transaction:
  its `DEV_ITEM` deleted from the chunk tree, and every other member's
  superblock counting one device fewer and its size less. Its own
  superblocks are wiped once the commit is flushed. A device holding a
  chunk is refused until balance can relocate it (#304), and so is the
  last device of a filesystem.

- **A device is replaced (#303).** `Filesystem::replace_device` gives a
  new device a member's place whole: every byte of every device extent
  at the offset it had, then the old device's superblock, so the new
  device is the same devid with the same device UUID and recorded size,
  as the kernel's own replace leaves it. No tree changes. The old
  device's superblocks are then wiped. A new device smaller than the old
  one, or already in the filesystem, is refused, and the old device must
  be readable.

- **A range of a file can be preallocated and punched out through a subvolume
  handle (#735).** `fallocate`, `punch_hole` and `fs_btrfs_fallocate` on a
  handle from `fs_btrfs_open_subvolume` change the file in that subvolume, where
  they returned ENOTSUP. A read-only subvolume returns EROFS.

- **A range of a file can be preallocated and punched out, as `fallocate(2)`
  does (#713).** `fallocate`, `punch_hole` and `fs_btrfs_fallocate` give each
  hole of a range a preallocated extent, growing the size unless asked not to,
  and take a range out of a file, releasing each extent nothing else holds or
  dropping this file's reference to it. Part of a sector at a punched range's
  edge is zeroed, and a preallocation past a file ending partway through a
  sector rewrites that sector, each as the kernel does. Inline data, a volume
  without no-holes, and part of a sector in a `nodatacow` file's regular extent
  or in a preallocated extent another reference may read are refused.

- **Hard links past a full inode reference are filed in extended
  references (#425).** `fs_btrfs_link`, and a rename that files a name in
  a directory where the file's `INODE_REF` item is already full, refused
  the name once that item would outgrow a leaf. On a volume with the
  `EXTENDED_IREF` feature, the `mkfs.btrfs` default, they now file it in
  an `INODE_EXTREF` item under the hash of the parent and the name, as the
  kernel does; a volume without the feature still refuses it.
  `tests/link_extref_kernel.rs` links one file past its `INODE_REF`
  through the ABI, renames a spilled name within its directory, and has
  `btrfs check`, `dump-tree`'s extended references, the kernel's listing,
  link count and `inode-resolve`, and the kernel's own unlinks agree.

- **A logged write inside a compressed extent is replayed** (#409). A
  write into part of a committed compressed extent, made durable by fsync
  alone, leaves the extent's head and tail as windows into it; replay now
  cuts the committed item into those windows, keeping its reference to the
  whole compressed extent, without decoding it, as the kernel's own replay
  does. A log that needed such a cut was refused before.

- **Directories a log creates are replayed** (#403). A directory made after
  the last commit and made durable by an fsync of its parent is created by
  a read-write mount's replay, with the empty files and directories the
  log names inside it, as the kernel's own replay creates them.

- **A file the log creates is named from its extended references**
  (#477). A file created after the last commit and given more names in
  one directory than its `INODE_REF` item holds, made durable by an fsync
  of that directory, is logged only to say it exists, with the rest of
  its names in `INODE_EXTREF` items; replay refused such a log. It now
  creates the file with every name and the link count the log gives it,
  and the generation of the replaying transaction, as the kernel's own
  replay does.

- **A hard link made durable by an fsync of its directory is replayed**
  (#461). A committed file given another name after the last commit,
  with only its directory fsynced, is logged only to say it exists, its
  committed name outside the range of the directory the log speaks for;
  it keeps that name and gains the new one, with the link count its
  names give it, as the kernel's own replay leaves it.

- **A log that adds names to a directory it speaks for is replayed**
  (#377). When the log holds a directory and an index range of its names,
  each logged name the directory lacks, of a file the log creates, is
  entered in both of the directory's indexes, and the directory takes its
  logged item and the size those names give it. A committed name in the
  range that the log removes or renames is still refused.

- **A log that replaces an existing file's extent is replayed** (#375). An
  overwrite made durable by `fsync` alone leaves the file's new extent in
  the log, unrecorded by the extent tree. A read-write mount now records
  that extent, drops the replaced extent's reference (releasing it when that
  was the last), and moves the checksums, after checking that the logged
  digests match the bytes on disk, as the kernel's replay does.

- **Extended references a log holds are replayed** (#407). A committed
  file with more names in one directory than its `INODE_REF` item holds
  keeps the rest in `INODE_EXTREF` items; given another name after the
  last commit and made durable by an fsync, it keeps every committed name
  and gains the new one, with the link count the log gives it, as the
  kernel's own replay leaves it.

- **Hard links a log holds are replayed** (#406). A committed file given
  another name after the last commit and made durable by an fsync keeps
  its committed names and gains the new one, with the link count the log
  gives it, and a file created with more than one name is created with
  each of them, as the kernel's own replay leaves them.

- **A log that rewrites an inline file at another length, or compressed, is
  replayed** (#378). The logged inline extent is copied as logged, with its
  compression; the file's size follows it, and its `nbytes` gives back the
  old extent's bytes and counts the new one's.

- **A log that creates a file is replayed** (#376). A file created and made
  durable by `fsync` alone exists only in the log, as its inode, its
  reference to its directory and its inline data. A read-write mount now
  inserts it, enters its name in the directory's two indexes from that
  reference, and grows the directory's size, as the kernel's replay does.

- **A directory whose name the log removes is replayed** (#410). A
  committed empty directory removed by a replacing rename, made durable
  by an fsync of its parent alone, leaves a log that speaks for the parent's
  names without holding the directory; replay now removes the directory
  with its items, as the kernel's own replay does. Such a log was refused
  before, and a directory that still holds names is still refused.

- **A removed name whose inode keeps others is replayed** (#411). One of
  two hard-linked names of a committed file, unlinked and made durable by
  an fsync of its directory alone, leaves a log that speaks for the
  directory's names without holding the file; replay now drops that name
  and its reference record and leaves the file with one link fewer, as
  the kernel's own replay does. Such a log was refused before.

- **Log replay deletes a symbolic link, device, FIFO or socket whose last
  name the log removes (#394).** A read-write mount replays such a log as
  the kernel does, deleting the inode with all its items, where it refused
  the log with `Error::DirtyLog` before.

- **Device, FIFO and socket nodes a log creates are replayed** (#405). A
  character or block device, a FIFO or a socket made after the last commit
  and made durable by an fsync of its parent is created by a read-write
  mount's replay, with its type and device number as logged and its
  directory entry typed for it, as the kernel's own replay creates it.

- **The logs of every subvolume are replayed** (#380). When fsyncs in more
  than one subvolume leave a log tree for each, a read-write mount replays
  every one of them into its subvolume, with the same rules as the top
  level's, in one transaction that also clears the log.

- **Symbolic links a log creates are replayed** (#404). A symbolic link
  made after the last commit and made durable by an fsync of its parent is
  created by a read-write mount's replay, with its target as logged and its
  directory entry typed as a link, as the kernel's own replay creates it.

- **Logged extended attributes are replayed** (#379). For an inode the log
  holds in full, the logged attributes become its attributes: each is put
  as logged, and a committed attribute the log does not hold is deleted, as
  the kernel's replay does.

- **A log of data and names is replayed** (#375, #377). A read-write mount
  now replays a write inside a committed extent, which keeps the extent's
  head and tail as references into it, an append, and a truncate, cutting
  the file at its logged size. A file the log creates may have regular
  extents. In a directory the log speaks for, a committed name the log
  lacks is removed and a renamed inode takes its logged name; an inode that
  loses its last name is deleted with its data. Data whose bytes do not
  match the digests the log carries is refused before anything is written.

- An inode-only log recovery candidate replaces metadata of existing empty regular files in the top-level subvolume and clears the log in the same transaction, judged against the kernel's own replay of the same crash image.
- The same recovery candidate also replays a same-length rewrite of an existing regular file's one uncompressed inline extent, installing the inode and extent items and clearing the log in one transaction; compressed, encrypted, otherwise encoded, external, resized and mixed logs are refused before any write.

- A root whose split leaves more parts than one node holds now grows every level it needs in one transaction, instead of refusing; the kernel-oracle check is #650.

- **Tree roots for salvage: recorded, older and found on the raw device.**
  - `salvage::read_root_items` lists every `ROOT_ITEM` a root tree still yields, past damaged leaves.
  - `salvage::root_tree_candidates` lists every root tree the superblock copies name, newest generation first: each copy's own root, then its backup slots. When the current root tree is damaged, a restore-style search starts from an older one.
  - `salvage::scan_tree_blocks` scans the device in node-sized windows for blocks that carry the filesystem's fsid, intact or not, as `btrfs-find-root` does. `salvage::metadata_ranges` and `salvage::physical_to_logical` say where to scan and where a found block belongs.

- **A member of a mirrored pool can be removed (#816).**
  `Filesystem::remove_device` relocates each RAID1, RAID1C3 and RAID1C4
  group on the device into a new group of the same profile, one copy on
  each of as many other members, those with the most unallocated space
  first. Balance and `relocate_block_group` move these groups too.

- **The system block group can be relocated (#816).**
  `Filesystem::relocate_block_group` and `relocate_block_group_off` copy
  the chunk tree into a new system chunk and update `sys_chunk_array` in
  every attached superblock, so `Filesystem::remove_device` now removes
  the member that holds the system group. Converting a system group's
  profile, and a balance that selects one, are still refused.

- **Truncate, unlink and a replacing rename drop one reference of an
  extent a reflink shares (#262).** They refused a file whose data extent
  had more than one reference. When the extent is newer than the last
  snapshot, its other references are reflinks, and the file's reference is
  now dropped from the extent's record: its inline back reference counted
  down or removed, and the record's total down by one. The extent, its
  checksums and its space stay for the files still reading it. An extent a
  snapshot may share is still refused.

- **A transaction removes a tree leaf its edits empty (#546).** A change
  that left a leaf other than its tree's root with no items was refused.
  When the leaf is not its parent's first child, it now leaves its tree:
  its pointer leaves the parent node, its block is released, and nothing
  is allocated for it, in any tree a transaction edits. An emptied first
  child is still refused (#547). `tests/emptied_leaf_kernel.rs` unlinks
  the files whose items fill an fs tree leaf and has `btrfs check`,
  `dump-tree`, a kernel listing and a scrub accept the result.

- A transaction removes internal tree nodes left without children, recursively,
  and replaces an empty root node with one empty leaf (#548). The root item and
  the new block's extent record both name level zero. Released nodes leave the
  extent and free-space accounting. A kernel-oracle regression truncates the
  only checksummed file on a multi-leaf checksum tree and requires btrfs check,
  kernel readback, dump-tree, and scrub to accept the result.

- **A transaction removes an emptied leaf that is its parent's first child
  (#547).** Such a leaf was refused. It now leaves its tree like any other
  emptied leaf, and the parent's first key becomes its next child's, carried
  up through every ancestor whose own first key it was. A change emptying
  every leaf under one node is still refused, by name. A new kernel-oracle
  test in `tests/cow_write_oracle.rs` overwrites a file whose digests alone
  fill the checksum tree's first leaf and has `btrfs check
  --check-data-csum`, `dump-tree`, the kernel's read-back and a scrub accept
  the result.

- **Salvaged file data is checked against the checksum tree, and every extent is placed on the device.**
  - `salvage::CsumTree` looks up each data sector's digest past damaged blocks.
  - `salvage::verify_data` checks bytes sector by sector. It replaces a sector that fails with another copy that matches, and names the sectors that match on no copy.
  - `salvage::read_file_extent` and `salvage::copy_file` take the checksum tree, report `DataFault::Checksum` for damaged sectors (kept as read, as evidence), and tally verified, unchecked and failed sectors.
  - `Layout::physical_runs` gives the device ranges a logical range occupies, and `ExtentClaim::inline_logical` gives where an inline extent's bytes are inside its leaf.

- **Files for salvage: inodes, their names, their extents and their bytes.**
  - `salvage::collect_inodes` walks a filesystem tree past its damage. For every inode it gathers the inode item, every name that claims it (from the parent's `DIR_INDEX` and from its own `INODE_REF`) and every extent item, each with the verdict of the leaf it came from.
  - `salvage::FileExtentItem` decodes an `EXTENT_DATA` item, and `salvage::read_file_extent` returns the bytes one item contributes: decompressed, windowed, zeros for holes and preallocation, and zeros with a `DataFault` where the data could not be read or decoded.
  - `salvage::read_data` reads logical bytes from any copy, sector by sector where needed.
  - `salvage::copy_file` writes a file to a caller's sink from its extents, and reports the ranges no extent covered.

- **Scrub repairs a pool of several devices, and RAID5/6 data and parity
  (#350).** `scrub_repair` on a pool mounted with `mount_pool_rw` writes
  each bad copy on the member its stripe names, so a RAID1, RAID10 or
  RAID1C3/C4 pool is repaired from the copy on another member. On RAID5/6,
  where a block has one copy, a bad data sector or tree block is rebuilt
  from P, Q or both and written back, and a P or Q that is not what its
  data computes to is computed again and written. The scrub reports such
  damage as repairable. `tests/scrub_repair_kernel.rs` damages kernel-made
  RAID1, RAID5 and RAID6 pools, repairs them, and has the kernel's scrub,
  `btrfs check` and the kernel's own reads find them as the kernel made
  them; a repaired P or Q hashes to what the kernel's repairing scrub
  writes.

- Truncate, unlink and replacing rename preserve snapshot-shared data by copying shared tree blocks, adding full references for their children and dropping the active file's reference; shared blocks already carrying full backrefs and references stored outside the extent item remain refused.

- **A subvolume of any height is snapshotted (#700).** `create_snapshot`
  copies a root node as it copies a root leaf, and each child gains a
  reference from the snapshot, as the kernel's `btrfs_inc_ref` gives one.
  The top level's own blocks that the snapshot's entries land in are copied
  as blocks the snapshot shares.
- **A snapshot files references as items of their own when the kernel
  would (#700).** An extent or tree block that already keeps a reference
  as an item, or whose record would grow past what stays inline, gains the
  snapshot's as an item too, and its record counts it.

- A full non-root tree node splits when a leaf split needs another key pointer
  and the node above has room (#514). Both halves are recorded at the original
  level and the parent points at the new half without growing the tree. The
  kernel regression checks a 4 KiB-node volume with a level-2 root over three
  level-1 nodes, a clean `btrfs check`, and every created name read by Linux.
  Cascading splits and growing the root or chunk tree remain unsupported.

- **A full root node splits, and its tree grows a level (#513).** When the
  leaves a change splits leave a tree's root node with more key pointers than
  one block holds, that node splits in two under a new root node a level up,
  with extent records at the right levels and the tree's `ROOT_ITEM` level
  raised to match. A directory with a few hundred names on a 4 KiB node used
  to stop taking names. A full node below the root, and growing the root or
  chunk tree, are still refused. `tests/node_split_kernel.rs` adds names
  through `fs_btrfs_create` until tree 5's root splits, and has `btrfs check`
  find it clean, `dump-tree` show a level-2 root over two level-1 nodes, and
  the kernel list every name. **Breaking:** `transaction::Split` gains
  `level`, the height of the block that splits.

- A file whose extents live on the seed of a sprouted filesystem is
  overwritten copy-on-write onto the sprout: its old seed extents leave
  only the sprout's extent tree and block-group accounting, the seed is
  never written, and btrfs-progs and the guest kernel read the pair back
  (#563).

- **An empty subvolume can be created (#267).** `create_subvolume` makes
  one in a directory of the top-level subvolume, as one transaction: a new
  tree whose leaf holds the subvolume's top directory, its root item and
  both references in the root tree, its UUID in the UUID tree, and the
  entry naming it in the parent directory. A volume with quotas enabled,
  or whose top-level subvolume carries a `btrfs.*` property a new
  subvolume would inherit, is refused.

- **Names are made inside a subvolume other than the top level (#517).**
  A handle from `open_subvolume` on a writable mount was read-only, so
  nothing could be created inside any subvolume but the top level. Its
  `create`, `mkdir` and `symlink` now commit against that subvolume's own
  tree, and the handle stays on the subvolume across each commit; every
  other write still refuses it as read-only. `tests/subvol_namespace_kernel.rs`
  has the kernel make a subvolume holding a file, makes a directory, a
  file and a symbolic link inside it, and has `btrfs check` call the
  volume clean and the kernel list the new names with the top level
  unchanged. Links, removals, renames and truncation inside a subvolume
  are still refused (#518, #519).

- Hard links, unlink, empty directory removal and rename work through writable handles opened on a subvolume other than the top level, including removal and replacement of files holding data extents.

- **Every superblock copy is read with its own verdict, for salvage.** `salvage::superblock_copies` reads all three copies from a read-only source. Each copy is reported as valid, absent, unreadable, not Btrfs, failing its checksum, misplaced, declaring an unreadable feature, or malformed. A copy whose checksum fails still has its fields decoded (`Superblock::parse_unverified`), and `salvage::best_copy` names the copy a mount would use.
- **The backup root ring is read.** `BackupRoots::parse` and `super_write::read_backups` decode the four `btrfs_root_backup` slots in each superblock copy. Those slots hold the older tree roots that a walk of an earlier generation starts from.

- **rust-fs-core's three API layers.** `layers::BtrfsVolume` implements `VolumeAPI` and `OpenVolume`, `PrimitiveAPI`, and `FileAPI`, and `layers::BtrfsAdapter` implements `SalvageAdapter`.
  - **Volume:** probe, open (validating) and open for salvage (from any superblock copy that decodes); geometry; every superblock copy with its integrity; what the driver supports on the volume; and a health verdict from the superblock copies, the chunk map and every tree block met.
  - **Primitive:** the superblock copies and the chunk, root and filesystem tree roots, each copy with its integrity.
  - **Salvage verbs:**
    - Find candidates: inode items in filesystem tree leaves found by scanning; live when the current trees reach the leaf, of unknown state when only an older generation or an orphan holds it.
    - Walk extents: through the chunk map to device bytes; compressed runs are encoded, inline data is an extent inside its leaf.
    - Rebuild the tree: parent claims from `INODE_REF` and `ROOT_BACKREF` items.
    - Report damage, read by extent and decode an encoded extent.
    - Missing features: deleted candidates and extents (Btrfs records no deletion), cluster steps and geometry hypotheses.
  - **Files:** browse, read and copy, crossing into subvolumes as the kernel does: a snapshot's copy of a nested subvolume is an empty directory.
- `layers::strict_read_all` opens a source through the validating mount and reads everything it presents.

- **Tree blocks are read whatever their state, for salvage.** `salvage::read_block` tries every copy of a block and returns the first that verifies. If none does, it returns the first copy it could read, with its header and whatever of its items or child pointers still decode, and names every check each copy failed: unmapped, on another device, unreadable, checksum, address, fsid, generation, level or a malformed body.
- **Trees are walked past their damage.** `salvage::walk_tree` hands every leaf to the caller, damaged or not, from any root. It records each damaged block and goes on with the rest of the tree, and reads each address once, so a cycle cannot loop it.
- **The chunk map is built from what survives.** `salvage::build_chunk_map` keeps every chunk the system chunk array and the chunk tree still yield, and names those it could not use. Chunks read from a leaf that failed a check are used and counted.

- **Truncate cuts a compressed inline extent short (#423).**
  `Filesystem::truncate`, `fs_btrfs_truncate` and `fs.btrfs truncate`
  refused to cut a file whose data is a compressed inline extent, which a
  volume mounted with `compress` holds for many small files. They now
  decode the extent and write the bytes kept back as an uncompressed inline
  extent, so no stale decoded bytes stay past the new end.
  `tests/truncate_kernel.rs` has the kernel write zlib and zstd compressed
  inline files, cuts them through the ABI, and has `btrfs check`, the
  kernel's size and SHA-256, and `btrfs check` after a kernel append agree.
  An encrypted or otherwise encoded inline extent is still refused.

- **Truncate grows a file on a volume without the no-holes feature
  (#420).** `Filesystem::truncate`, `fs_btrfs_truncate` and
  `fs.btrfs truncate` refused to grow a file there, because every range of
  such a file up to its size must have an item. They now record each part
  of the new range that no item covers as a hole item, as the kernel does,
  in the same transaction as the new size. `tests/truncate_kernel.rs` has
  `btrfs check` find the volume clean, `dump-tree` find the items tiling
  each file, and the kernel read the grown files back.

- **Truncate grows a file that holds inline data (#422).**
  `Filesystem::truncate`, `fs_btrfs_truncate` and `fs.btrfs truncate`
  refused to grow such a file, because an inline extent cannot stay shorter
  than its file. They now move the inline data into a regular extent at
  offset 0, written copy-on-write with zeros to the end of its sector and
  checksummed, as the kernel does, before moving the size. A growth inside
  that sector and one past it are both covered. `tests/truncate_kernel.rs`
  has the kernel write inline files, grows them through the ABI, and has
  `btrfs check`, its data-checksum pass, `dump-tree` (no inline item left),
  the kernel's size and SHA-256, and `btrfs check` after a kernel append
  agree. A volume without the no-holes feature still refuses it.

- **Truncate grows a file that ends partway through a sector (#421).**
  `Filesystem::truncate`, `fs_btrfs_truncate` and `fs.btrfs truncate`
  refused to grow such a file, because the bytes between its old end and
  the sector boundary may hold stale data. They now rewrite that sector
  copy-on-write with zeros past the old end, as the kernel does, before
  moving the size. `tests/truncate_kernel.rs` grows files cut short by the
  kernel and through the ABI, and has `btrfs check`, its data-checksum
  pass, the kernel's size and SHA-256 and a scrub agree. A volume without
  the no-holes feature still refuses it.

- Truncate shrinks and grows files inside a selected subvolume while preserving snapshot-shared data and keeping the handle on that subvolume across commits.

- **Unlink removes the last name held in an extended reference (#511).**
  Once the final `INODE_EXTREF` record has been removed, inode cleanup
  accepts its emptied reference item just as it accepts an emptied
  `INODE_REF`. The inode, its attributes and its inline or regular data
  are released in the same transaction. A reference item that still
  holds a name remains refused. The kernel-oracle regression in
  `tests/extref_namespace_kernel.rs` leaves only a spilled name on files
  with inline and regular data, then checks the ABI's unlink with
  `btrfs check`, `dump-tree` and a kernel directory listing.

- **Unlink and rename remove a name held in an extended reference (#424).**
  `fs_btrfs_unlink` and `fs_btrfs_rename` refused a name a file keeps in
  an `INODE_EXTREF` item, where the kernel files the hard links its
  `INODE_REF` for one directory cannot hold, so such a file could never
  lose those links. They now take the record out of the extended
  reference, deleting the item once it is empty.
  `tests/extref_namespace_kernel.rs` has the kernel spill a file's links
  into extended references, unlinks one spilled name and moves another to
  a second directory through the ABI, and has `btrfs check`, the kernel's
  listing and link count, and `btrfs inspect-internal inode-resolve`
  agree. Names past a full `INODE_REF` can also be added through extended
  references (#425).

- **fs-verity files are read and checked (#270).** A file sealed with
  `fsverity enable` has every block a read touches hashed and checked
  against its Merkle tree up to the root hash in its descriptor, as the
  kernel checks it, and a block that does not verify is refused with
  `Error::ChecksumMismatch` (`EIO` through the C ABI) rather than returned.
  `Filesystem::verity` returns a sealed file's descriptor, with its digest
  as `fsverity measure` prints it, and `Filesystem::verity_merkle_tree` its
  stored Merkle tree; the new `verity` module parses both, for SHA-256 and
  SHA-512, salted or not. `tests/verity_oracle.rs` holds each to what the
  kernel reports for a volume it sealed, and has a tampered block refused
  where the kernel refuses it. A volume with verity files is still refused
  read-write. The packed Btrfs descriptor header is read as the 25 bytes
  stored by the kernel, including its encryption byte at offset 24.

- Volumes with fs-verity files mount read-write, allowing new files and changes to unsealed files while preserving sealed files and their measurements. Sealed data writes, truncate, clone destinations, unlink and rename replacement are refused with an fs-verity diagnostic.

- Zoned volumes made on regular devices can be read using their fixed-offset superblocks; write mounts refuse zoned mode by name.

- **`layers::strict_read_source` runs the strict API over a source where it is.** It takes an owned handle (`Arc<dyn BlockRead>`), mounts it through the validating mount, and reads every directory and file the volume presents, a block at a time. An image of any size costs no more memory than the mount's cache.

- **`docs/features.md`, a features page kept current by every pull request.**
  Each feature's state, the release it shipped in, its tracking issue and the
  test that checks it. The README's status table is a short summary pointing
  to it, and `tests/docs_describe_the_code.rs` reads its rows from the page.
- **A reflink copy is sent as a clone (#273).** A run of a data extent that a
  file the receiver already has holds -- one sent earlier in the stream, or,
  in an incremental stream, one of the parent's files -- is sent as a `CLONE`
  of it instead of its bytes, when the receiver's clone can take the range.
  `tests/send_stream_kernel.rs` has `btrfs receive` turn both kinds into
  shared extents.
- **A checksummed file can be written copy-on-write.** Each copy gets a
  digest for every sector in the volume's checksum algorithm, and the
  digests of the extents it replaces are removed — an `EXTENT_CSUM` item the
  kernel shared between neighbouring extents is cut down to the neighbours'
  sectors rather than dropped. Most files are checksummed, so most files can
  now be overwritten; growing a file, filling a hole, and inline,
  preallocated, compressed or shared extents are still refused (#261).
- **A scrub checks RAID5/6 parity (#301).** `Filesystem::scrub` recomputes P,
  and Q, for every full stripe holding allocated bytes and compares them with
  what is on disk, in the sectors some data element holds, as the kernel's
  scrub does. A mismatch is a `ScrubTarget::Parity` error naming the element's
  device and offset (`ScrubError::device`), repairable when its data verifies;
  `ScrubReport::parity_stripes` counts the full stripes checked. Checked
  against RAID5 and RAID6 pools with P and Q damaged on purpose, located from
  the chunk tree as btrfs-progs prints it, and the parity the kernel's own
  scrub wrote back over them.
- **A file can be truncated.** `Filesystem::truncate` commits one transaction:
  shrinking deletes the extent items wholly past the new end and releases
  each extent one of them was the only reference to — its record, its free
  space, its block group's `used` and its digests — and references less of
  the extent it cuts; growing moves only the size, on a no-holes volume. The
  inode's `nbytes` is recounted as `btrfs check` counts it. The C ABI gains
  `fs_btrfs_truncate` and `fs.btrfs` gains `truncate`. An extent a snapshot
  or reflink shares is refused (#262).
- **A transaction can release a data extent outright.** Beside the extents a
  copy-on-write write replaces, a change can give up extents with no copy
  taking their place, with the same refusal of any extent held by more than
  the item being removed.
- **A file that asks for compression is written compressed.** A
  copy-on-write copy of up to 128 KiB in a file marked `chattr +c`, or whose
  compression property names zlib, is stored as one zlib stream padded to a
  sector when that saves a sector, with its extent record, free space, block
  group `used` and digests counting the on-disk length. A compressed extent
  can now be overwritten too: the copy is made from its decoded bytes. zstd
  and LZO are not written; a file asking for them is stored uncompressed
  (#265).
- **A subvolume can be made read-only or writable again (#267, first
  slice).** `Filesystem::set_subvolume_read_only` sets or clears bit 0 of the
  subvolume's `ROOT_ITEM` flags and commits it as one copy-on-write
  transaction, as `btrfs property set <subvol> ro` does. A received subvolume is
  refused when made writable, because its received UUID would have to be
  cleared. `tests/subvol_readonly_kernel.rs` has `btrfs check` find the volume
  clean, `btrfs property get` report the new flags, and the kernel refuse a
  write into the newly read-only subvolume and accept one into the newly
  writable snapshot.
- **A filesystem can be resized.** `Filesystem::resize` grows a single-device
  filesystem into a device the caller has already made larger, or shrinks it
  when no chunk lies past the new end, as one transaction: the chunk tree's
  device item, the superblock's size and its copy of the device item. The
  planner now moves chunk tree blocks, within SYSTEM block groups, and the
  commit moves the superblock's chunk root. The C ABI gains
  `fs_btrfs_resize`; `fs.btrfs resize` still answers not implemented. Moving
  chunks (a balance) and pools of several devices are refused (#264).
- **RAID5 and RAID6 pools are written (#299).** Every write into a parity
  chunk, a file's extents and the commit's tree blocks alike, is a
  read-modify-write of each full stripe it touches: the data elements read,
  the new bytes applied, P and Q recomputed, and the changed elements written
  to the devices their stripes name. `mount_pool_rw` no longer refuses them.
  Checked on RAID5 and RAID6 pools the kernel made: after writes into one
  element, across element and full-stripe boundaries and over whole full
  stripes, `btrfs check` finds each clean, the kernel reads every file back,
  and this crate's scrub finds the parity in agreement with the data.
- **Extended attributes, ACLs, mode, owner and times can be written.**
  `Filesystem::set_xattr`, `remove_xattr`, `set_mode`, `set_owner` and
  `set_times` each commit one transaction on the top-level subvolume and move
  the inode's change time, as Linux does; an ACL is the
  `system.posix_acl_access` or `system.posix_acl_default` attribute in the
  kernel's encoding. The C ABI gains `fs_btrfs_setxattr`,
  `fs_btrfs_removexattr`, `fs_btrfs_chmod`, `fs_btrfs_chown` and
  `fs_btrfs_utimens` (with `FS_BTRFS_UTIME_OMIT`). A leaf with no room for a
  new attribute item is refused with nothing written (#263).
- **The C ABI mounts a pool and opens a subvolume.** `fs_btrfs_mount_pool`
  takes every device of a multi-device filesystem, in any order, and
  `fs_btrfs_open_subvolume` gives a read-only handle rooted at one subvolume
  or snapshot by its id (#271).
- **Names can be created and removed.** `Filesystem::create`, `mkdir`,
  `symlink`, `link`, `unlink` and `rmdir` each commit one transaction on the
  top-level subvolume: the inode, its reference, both directory entries and
  the parent's size and times, through the same planner and commit as a
  copy-on-write write. The C ABI gains `fs_btrfs_create`, `fs_btrfs_mkdir`,
  `fs_btrfs_symlink`, `fs_btrfs_link`, `fs_btrfs_unlink` and `fs_btrfs_rmdir`
  (EEXIST, ENOTEMPTY, EISDIR and ENOTDIR where POSIX says), and `fs.btrfs`
  gains `create`, `rm`, `rmdir` and `ln [-s]`, and its `mkdir` works. A
  directory whose leaf has no room, and the last name of a file still holding
  data extents, are refused with nothing written; `rename` and `truncate` are
  still to come (#262).
- **A transaction can put and delete fs tree items.** The planner renders item
  edits into the leaves they land in, and a leaf whose first key changes has
  its parent's key follow it.
- **Send streams are read and written (#273).** `send::parse_send_stream`
  reads a version 1 or 2 stream and verifies every command's checksum, and
  `Filesystem::send_subvolume` writes a full version-1 stream of a read-only
  subvolume. `tests/send_stream_kernel.rs` has the kernel judge both: a stream
  `btrfs send` wrote parses into the commands `btrfs receive --dump` lists and
  replays into the snapshot the kernel shows, and `btrfs receive` rebuilds the
  same snapshot from a stream this crate wrote.
- **The default subvolume can be chosen (#267).**
  `Filesystem::set_default_subvolume` repoints the root tree's `default`
  entry and, for any subvolume but the top level, sets the `DEFAULT_SUBVOL`
  incompatible feature in the same commit, as `btrfs subvolume set-default`
  does. `tests/subvol_default_kernel.rs` has `btrfs check` find the volume
  clean, `btrfs subvolume get-default` name the new default, and a plain kernel
  mount show its contents.
- **The C ABI reads and changes a subvolume's read-only flag and the default
  subvolume (#267).** `fs_btrfs_subvol_is_readonly`,
  `fs_btrfs_subvol_set_readonly`, `fs_btrfs_subvol_is_default` and
  `fs_btrfs_subvol_set_default` name a subvolume by the path of its top
  directory, as a mount shows it, and fail with ENOENT for any other path and
  EROFS on a handle not opened for writing. Behind them,
  `Filesystem::subvolume_at` finds a subvolume by that path and
  `Filesystem::default_subvolume` reads the default back;
  `tests/subvol_default_kernel.rs` holds both to what the kernel says.
- **Incremental send streams are written (#273).**
  `Filesystem::send_subvolume_incremental` writes what changed between two
  read-only snapshots, as `btrfs send -p` does: names taken away, moved and
  made through orphan names in the top directory so no rename lands on a name
  in use or inside itself, only the ranges of a kept file whose extent items
  read from somewhere new, and changed extended attributes, owners, modes and
  times. `tests/send_stream_kernel.rs` has the guest's `btrfs receive` apply
  it on top of the parent and the kernel show the child exactly, and parses
  the kernel's own incremental stream against `btrfs receive --dump`.
- **A trim.** `Filesystem::trim_ranges` lists every free run of every block
  group, from the free-space tree (or the extent tree's gaps without one),
  mapped to the device range of each copy, and `Filesystem::trim` hands each to
  a discard the caller supplies, on a read-write mount, changing nothing on the
  filesystem. Checked against the free runs `btrfs inspect-internal dump-tree`
  lists and the copies its chunk tree places (#305). RAID5/6 groups are
  refused.
- **A name can be moved.** `Filesystem::rename` commits one transaction that
  removes the old entries and reference and files new ones under a fresh
  index in the destination, replacing a name already there as POSIX `rename`
  does. The C ABI gains `fs_btrfs_rename` (ENOTDIR, EISDIR, ENOTEMPTY and
  EINVAL where POSIX says), and `fs.btrfs` gains `mv` (#262).
- **A read-only scrub.** `Filesystem::scrub` reads every copy of every tree
  block and data sector the extent tree says is allocated, checks each against
  its checksum (and a tree block against its own address and filesystem), and
  reports every bad copy with whether another copy of it verifies. Nothing is
  repaired. Checked against the kernel's `btrfs scrub start -r` on a DUP volume
  with three copies damaged on purpose (#268).
- **Version-2 send streams are written, with compressed data passed through
  (#273).** `Filesystem::send_subvolume_with` and
  `Filesystem::send_subvolume_incremental_with` take `send::SendOptions`: a
  version-2 stream keeps a preallocated range as a `FALLOCATE`, and with
  `compressed_data` sends each zlib, LZO or zstd extent as an `ENCODED_WRITE`
  of its bytes as they are on disk, as `btrfs send --proto 2
  --compressed-data` does. `tests/send_stream_kernel.rs` has every encoded
  write match the kernel's own stream byte for byte, and `btrfs receive`
  rebuild the snapshot with its extents still compressed and its preallocated
  range still allocated.
- **A volume with simple quotas is read.** The `simple_quota` incompat bit
  refused the mount; it moves no file's bytes, so a read-only mount now
  accepts it, checked against a volume btrfs-progs 7.1 formatted with
  `-O squota --rootdir`, which `btrfs check` finds clean. An extent carrying an
  owner reference, which only a kernel of 6.7 or later writes, is not covered
  yet. A read-write mount is refused, naming simple quotas (#270).
- **A pool of several devices can be written.** `Filesystem::mount_pool_rw`
  opens every member read-write: each copy of a mirrored chunk is written on
  the device its stripe names, and a commit flushes every member and writes
  each one's superblocks, keeping its own `dev_item`. A member that missed a
  commit, or whose primary superblock is not its newest, is refused, as is a
  read-only member and an incomplete set. RAID5/6 stays refused for writing.
  Checked by writing a two-device RAID1 pool and having `btrfs check` and the
  kernel read it back (#298).
- **`send::StreamError`**, its own error type. A malformed stream is bytes
  handed in, not a damaged volume, so it is kept out of the crate's `Error`.
- **An unreplayed log tree can be read.** `Filesystem::log` returns every item
  of every subvolume's log tree, with the logged inodes, names and file
  contents, and `Filesystem::mount_ignoring_log` opens such a volume read-only
  on its committed trees, like the kernel's `ro,nologreplay`. Every other mount
  still refuses a non-empty log; replaying it is the rest of #266.
- **A filesystem sprouted from a seed is read.** A seed device's own
  superblock names the seed's fsid, not the sprouted filesystem's, and
  `mount_pool` refused it as a device of another filesystem. A seeding device
  given with a sprout is now accepted once the sprout's chunk tree holds a
  `DEV_ITEM` for it with that fsid and device uuid, and refused otherwise.
  Checked against a seed and a sprout the kernel made, every file of each read
  as the kernel wrote it (#270). Writing a seed stays refused.
- **A scrub repairs a bad copy from a good one.** `Filesystem::scrub_repair`,
  on a read-write mount, scrubs and then writes a copy that verifies over every
  copy that does not, with no transaction, since the logical contents do not
  change; a bad copy with no good twin is listed as unrepairable. After it, the
  kernel's scrub counts no error and `btrfs check` finds the volume clean
  (#302). A pool of several devices is not repaired yet.
- **RAID5 and RAID6 pools are read.** The `raid56` feature no longer refuses
  the mount: data elements are found round the rotating parity, and an element
  whose checksum fails is rebuilt from the rest of its full stripe — from P,
  from Q, or for RAID6 together with a second lost element from both. Checked
  against three- and four-device pools the kernel wrote, whole, with any one
  device returning garbage, and for RAID6 with any two (#268). Writing a
  parity pool is refused.
- **A data sector that fails its checksum is read from the next copy.** The
  second copy of a DUP or RAID1 chunk was used for tree blocks only; a file's
  data now falls back the same way before it is refused (#268).
- **A pool with members missing mounts degraded.**
  `Filesystem::mount_pool_degraded` accepts fewer devices than the pool spans,
  as the kernel's `-o degraded` does, and reads every element on a missing
  member the other way its chunk offers: the other copy, or a rebuild from
  parity. A loss some chunk cannot survive (any member of a single, RAID0 or
  DUP chunk; two of RAID5; three of RAID6) is refused at mount, naming the
  chunk. Checked against the kernel-written RAID5 pool without each member,
  RAID6 without every pair and RAID1 without either (#300).

### Changed

- **A deleted subvolume is not listed (#267).** `subvolumes` leaves out a
  tree whose root item no directory refers to any more, as
  `btrfs subvolume list` does.

- **A clone replaces what the destination range holds (#269).**
  `clone_range` and `fs_btrfs_clone_range` no longer refuse a destination
  range that already holds data: as the kernel's `FICLONERANGE` does, an
  item wholly inside the range is deleted and its extent released, or one
  reference dropped from it when something else still holds one; an item
  running into or out of the range is cut short or started again; and an
  item running through it is split in two, both halves naming its extent.

- **A partial tree export exits 5.** With rust-fs-core 0.4.3, a recursive export
  that published what it could and reported the rest as refused or failed exits
  with the partial status instead of 1.

- rust-fs-core is pinned at 0.3.15, the release carrying the shared tree
  transfer (#541).

- `relocate_block_group` works in a pool: the new chunk goes on the writable member with the most unallocated space, and a DUP group can stay DUP. A group with a stripe on a device the mount does not write, such as a seed, is refused.

- **Reading part of a file visits only the extents it needs.** The read seeks
  to the range and takes its extents one at a time, so memory and work no
  longer grow with the number of extents in the file.
- **A range read checks less of the file's metadata.** It checks the extent
  items in the range, the two before it, and the tree blocks that lead to
  them. Damage elsewhere in the file, such as an unreadable or out-of-order
  leaf, no longer makes it fail. An extent three or more items back that
  wrongly runs into the range is not seen. Reading the whole file in one call
  still checks every extent that starts before the end of the file. Extents
  past the end, such as preallocated space, may go unread.

- **A C ABI subvolume handle writes its own tree.** On a read-write mount, `fs_btrfs_open_subvolume` returns a handle that creates, links, renames, unlinks, removes directories, truncates and writes inside that subvolume; its documentation no longer calls it read-only.

- `transaction::Split::new` holds all additional block addresses, and `leaf_edit::split_to_fit` returns every leaf partition.

- **A device holding chunks can be removed (#816).**
  `Filesystem::remove_device` first relocates every single and DUP data
  and metadata group on the device onto the other members, then drops the
  device. A device holding a RAID0, RAID10, RAID5 or RAID6 group,
  or one whose groups the other members have no room for, is refused
  before anything is written.

- **A seed and its sprout are opened read-write as one pool (#624).**
  `mount_pool_rw` accepts the seed device beside the filesystem sprouted from
  it, and holds the seed for reading only: it need not be writable, a commit
  writes it no superblock, a chunk stripe on it is refused rather than
  written, and a remount after a commit keeps it. Checked by mounting copies
  of the kernel-made seed and sprout in both orders, reading every file as
  the kernel wrote it, and finding the seed copy's SHA-256 unchanged.
  Placing new extents and chunks only on the sprout is #625.

- rust-fs-core is pinned at `=0.5.1` from crates.io, with its `layers` feature; serde is a new dependency, for the salvage candidate detail. The family scripts move to v0.5.1 with it, and AGENTS.md takes the agent-core v10 block they check.

- **A missing path is the `not_found` error kind.** `fs.btrfs`'s `ls`, `ls -R`, `stat`, `read` and `export` (single file and `--recursive`) report a path that does not exist with `"kind": "not_found"` beside `error` and `code` in the JSON error, still exit 1, so a script tells it by that field rather than by the message. Built on rust-fs-core 0.4.2, for `CliError::not_found`.

- **`fs.btrfs`'s namespace verbs exit 4 when the volume's state refuses them
  (#670).** `rm`, `rmdir`, `mv`, `ln`, `mkdir` and `truncate` return
  `refused`, exit 4, with `"code": 4` in the JSON error, when they meet a
  directory that is not empty, a name already there, a missing target or a
  part of the path that is not a directory. A non-empty `rmdir` and a name
  already there were exit 3 and the rest exit 1 before. Every other failure
  keeps its status, as the CLI contract has it.
- **Built on rust-fs-core 0.3.17**, for `CliError::refused_by_state`.

- **`fs.btrfs write` names the verb a refused change belongs to.** A path
  that does not exist is refused naming `create`, and an input shorter than
  the file naming `truncate`, instead of calling either change something
  the library does not do yet; both still exit 3 and leave the image as it
  was. The README, the C header and `fs.btrfs`'s help describe the name and
  length changes the library makes, and cite the open issues for what they
  still refuse (#421, #426, #428).

- **`fs.btrfs write` and `fs_btrfs_write_file` write ordinary copy-on-write
  files.** Both went through the in-place path, which writes only NODATACOW
  files, so the library's copy-on-write writes were unreachable from the tool
  and the C ABI. They now go through `Filesystem::write`: a NODATACOW file is
  still overwritten in place, and any other unchecksummed file is written into
  new extents and committed as one transaction. What that path cannot write yet
  is refused with the case named and #261 cited (#274).

### Deprecated

- **The read-only openers `Filesystem::mount`, `Filesystem::mount_with_cache` and `Filesystem::mount_ignoring_log`.** Open a volume through rust-fs-core's `OpenVolume` instead: `layers::BtrfsVolume::open` for the validating mount, and `layers::BtrfsVolume::open_for_salvage` for a volume whose log is not replayed. `BtrfsVolume::filesystem` lends the `Filesystem` for what the layers do not cover. The deprecated openers are unchanged wrappers over the same open and stay for one release. The rest of `Filesystem`, the write path and the C ABI are not deprecated.

- **`layers::strict_read_all`.** A borrowed source cannot be mounted where it is, so it copies the whole source into memory first. Use `layers::strict_read_source` instead. It stays, accepting and rejecting the same volumes, for one release.

### Fixed

- **A trim never discards data that a damaged free-space tree calls free.**
  The extent tree must call the space free as well, or nothing is discarded.
- **An extent whose record is lost is not given out on a volume with a free-space tree.**
  Space that the free-space tree calls in use is refused, where it was written over.
- **An extent that runs past its block group is not given out.** The next
  block group gave out the bytes it holds.
- **A tree block in use without a record is not written over.**
- **An extent of another file is never written in place**, whatever a
  damaged extent item of this file says.
- **An extent recorded over another extent or a tree block is never written
  in place.**
- **Data goes to preallocated space only once the whole change is planned.**
  A refused write, punch or preallocation left changed bytes behind.
- **A file that ends inside a sector is grown in one commit**, where a stop
  between two left it at the sector's end.
- **`mkfs` does not take a device it cannot read for an empty one**, and finds
  a volume that has only its second superblock left.
- **`fs.btrfs mkdir --parents` that cannot make every directory changes
  nothing.** It made some of them and removed them again.

- **A read-only subvolume refuses a write (#267).** A handle from
  `open_subvolume` on a subvolume carrying the read-only flag, a
  snapshot taken read-only among them, now refuses every write with
  `ReadOnly`, as the kernel refuses one with `EROFS`.

- **Overlapping file extents are refused.** A read that visits two
  neighbouring extents where the second starts before the first ends now
  fails instead of choosing one of them.

- The compressed-inline dirty-log fixture writes a payload zlib actually shrinks, and its producer requires the native dump to print a compressed inline extent; a focused workflow builds only the dirty-log fixtures.

- **Copying a block a snapshot shares no longer refuses an extent with
  keyed references (#700).** The shared reference each child gains is filed
  as an item of its own under the same rule.

- New data extents and tree blocks on a sprouted filesystem use only block
  groups whose stripes are all writable. Seed block groups remain readable
  but are excluded from allocation, including SYSTEM blocks and explicit
  relocation targets. New chunks take their device extents and device UUID
  only from writable members (#625).

- In-place write eligibility uses the selected subvolume's last snapshot generation instead of the top-level tree's generation.

- A zoned superblock log at offset zero is refused before a potentially stale conventional superblock is selected.

- **A copy-on-write write into a hole adds an extent (#261).** It was
  refused. The sectors the write touches inside the hole become a new
  extent with an `EXTENT_DATA` item of its own, the bytes around the
  write read as zeros as the hole did, and the inode's `nbytes` grows by
  the sectors added while its `size` stays.

- **A sprouted pool reads the tree blocks its seed devices wrote (#679).**
  Blocks written before a filesystem sprouted are on its seed and carry
  the seed's fsid. They were refused as another filesystem's
  (`fsid … is not this volume's …`), so walking a sprouted pool's trees
  and creating a subvolume on it failed. `mount_pool` and `mount_pool_rw`
  now record each seed's fsid, and every read of the pool accepts it, as
  the kernel's `check_tree_block_fsid` does. `TreeBlock::parse_accepting`
  and `Tree::with_seed_fsids` carry the seeds' fsids for callers that walk
  trees themselves.

- **A file with thousands of extents can be removed (#724).** `fs.btrfs rm`
  refused a file whose extent records filled whole extent tree leaves,
  because the records in a leaf the removal emptied were not counted as
  released. The refusal left the volume unchanged.

- **Moving a block group no longer loses the good copy of data without checksums.** A balance, a conversion and the removal of a device took the first copy of such data as it was, and an out-of-date first copy replaced the good one. Every copy is now read before the first group moves, and again while copying. If the copies differ or one cannot be read, the move is refused with the file and the address, and nothing is written. If that happens later, during the copying, the groups and batches already moved stay moved, and the rest stays in its old group.

- Btrfs salvage locates damaged tree blocks using a copy on the source device. It reports an unknown physical location, represented by an extent of length zero, when a block has no mapping or all its copies are on other devices.

- **A copy-on-write copy longer than 128 KiB is stored compressed, as
  several extents (#357).** A compressed extent decodes to at most one
  compression unit, so a copy longer than that was written uncompressed
  even when the file or the mount asked for compression, and files the
  kernel had written uncompressed, whose extents are usually far longer,
  never took compression on write. Such a copy is now split into units,
  as the kernel stores a long range: the first unit takes the old item's
  place, and each of the rest is a new extent with an `EXTENT_DATA` item
  and an extent-tree record of its own. A unit that does not shrink by a
  sector is stored as it is.

- A copy-on-write write past EOF on a volume without no-holes records its new gap as a hole item of its own beside an existing trailing hole item, as the kernel does.

- **A copy-on-write write past the end of a file ending partway through a
  hole allocates that last sector, as the kernel does (#526).** `nbytes` and
  the extent items now match what the kernel leaves for the same write, on a
  volume with explicit hole items and on one without.
- **A copy-on-write write past an item `fallocate --keep-size` preallocated
  past the end is written on a volume without no-holes (#526).** It was
  refused. The item stays preallocated and the gap after it becomes a hole
  item, as the kernel leaves them.

- **A growing copy-on-write write into space preallocated past the end is
  written off a sector and from before the item (#767).** It was refused when
  the file's old end lay partway through a sector, when the write started or
  ended partway through a sector inside the item, and when it started before
  the item and ran into it. Each is now written as the kernel writes it: inside
  the item in whole sectors where its extent lies, and from a hole no item
  records into one new extent that cuts the item short.

- Copy-on-write writes find a keyed data reference the kernel filed above its hash key when another reference already held that key.

- **A malformed directory item no longer blames the superblock.** Errors
  from damaged metadata read "malformed Btrfs metadata: …" and name the
  structure at fault; a refusal of the superblock itself still says
  "superblock" in its detail.

- Copy-on-write writes into sparse files on volumes without the no-holes feature preserve explicit hole items around the new data, preventing overlapping extents and uncovered ranges.

- **An extent-tree-v2 volume is refused by name (#447).** Mounting one was
  refused as `incompatible feature bits 0x0000000000002000 not
  implemented`, which named a mask rather than the feature. The refusal now
  says the volume uses extent-tree-v2, the second-generation extent tree,
  which this driver cannot read. A bit no feature is known by is still
  refused by its value.
- **A read-only mount refuses an unreadable incompat feature too (#447).**
  A primary superblock declaring one was passed over as damaged, so a
  read-only mount fell back to a superblock mirror that did not declare it
  and read the volume as though the feature were not there; a read-write
  mount was refused, but as a damaged primary. Every mount now refuses
  such a volume and names the feature.

- Fixture images copied back from the harness VM remain sparse on macOS and Linux; the host copy uses the sparse conversion supported by both BSD and GNU `dd` (#471).

- Punching a range preserves existing explicit hole items on a filesystem with the no-holes feature.

- **A write starting well past an inline file's end leaves a hole, as the
  kernel does (#592).** Since #507 the inline data and the write moved
  into one extent from offset 0, storing the gap between them as zeros
  and leaving the inode's `nbytes` larger than the kernel's. A write that
  starts two sectors or more into the file now moves the inline data into
  a first-sector extent of its own and leaves the sectors before the
  write a hole: no item on a NO_HOLES volume, a hole item otherwise.

- The job memory sampler's `start` removes the previous sampler's pid file
  before it starts its own. The wait for the file to appear therefore waits
  for the sampler it had just made; before, a start after another one returned
  at once on the old file, and `report` then stopped the pid written there — a
  dead process, or, once the kernel reused the number, one that was not the
  sampler — while the sampler this job had started kept running. The family's
  `rust-fs-xfs` run 48951861375 measured it as "the sampler N outlived the
  report" ten seconds after the report, on a pull request that changed nothing
  in the sampler. The check here no longer waits a fixed 0.3 s on `kill -0`
  either: a killed process answers `kill -0` until its parent reaps it, and a
  reused number answers for a process that is not the sampler, so `ps` decides
  and `kill -0` stays the fallback for a host with no `ps`.

- The job memory report stops its sampler on a runner where the sampler is still
  in its `sleep`. The sampler is started under `setsid`, so its pid is also its
  process group's, and a `SIGTERM` sent to the shell alone is handled only when
  that `sleep` returns: the report sometimes left the sampler alive, and `chore
  test:scripts` failed with "the sampler N outlived the report" on a pull request
  that changed nothing in the sampler. The report now terms the process group.

- Offline label writes refuse a primary superblock whose recorded physical address belongs to another copy, before changing any device bytes.

- **A full leaf is split in the transaction that fills it (#342).** A
  directory, attribute or checksum edit that no longer fits its tree leaf
  splits that leaf in two, adding the new block's pointer to the parent node
  -- or, when the leaf was the tree's root, growing the tree a level -- with
  its extent record and block-group count in the same commit. A directory
  used to refuse its ninth long name on a 4 KiB node. A leaf a snapshot
  shares, a parent node with no room for another pointer, and growing the
  root or chunk tree are still refused. `tests/leaf_split_oracle.rs` has
  `btrfs check` find two hundred names clean and the kernel list them all.
  **Breaking:** `transaction::Plan` gains `splits`, the leaves a plan
  splits (`transaction::Split`), so 0.11.0.

- **A file logged only to say it exists keeps its extended references
  in its link count** (#476). A committed file with `INODE_EXTREF`
  items, given a name in another directory and made durable by an fsync
  of that directory, is logged without them; replay counted its names
  from its `INODE_REF` items alone and wrote a link count short by one
  for each extended reference. It now keeps and counts them, as the
  kernel's own replay does.

- **Log replay no longer leaves records of a removed inode behind.** When the
  log removed the last name of an inode that had an orphan item or fs-verity
  items, replay deleted the inode and left those items in the tree. Such a log
  is now refused with `Error::DirtyLog` before anything is written. The orphan
  check that was there looked the item up under the wrong key (#817).

- **A log whose inode item holds a stale `nbytes` is replayed** (#462).
  The kernel can log a file held in full with leftover bytes where its
  `nbytes` belongs, as it does for a file with extended references
  rewritten and fsynced; the replay no longer refuses such a log, and
  counts `nbytes` again from the file's data, as the kernel's own replay
  does.

- **Log replay deletes an inode whose last name is an extended
  reference** (#478). A committed file whose only name is held in an
  `INODE_EXTREF` item, that name removed after the last commit and its
  directory made durable by an fsync, left a log that replay refused. It
  now deletes the file with its extended reference and its data, as the
  kernel's own replay does.

- **`read -o`, `xattr -o` and `export --replace` no longer overwrite the image
  they read.** A destination that is the image, under its own name or through a
  symlink or hard link, is refused with exit 1. `-o` creates `FILE.partial`
  itself and stops when that name is taken, so it no longer empties a file or
  link already there. An image whose name is not valid text is opened under its
  own name.

- A growing copy-on-write write crossing a hole into kept preallocation from
  a dirty regular sector now preserves the untouched extent window and leaves
  the kernel's items on volumes with and without no-holes (#772). With an old
  end partway through a sector, the dirty regular window joins the adjacent
  hole's copy; with an aligned old end it stays separate.
- A growing write past an old end partway through a preallocated sector left
  by shrinking truncate now zeroes that sector in place and updates its item,
  references and checksums in the same transaction as the write (#773).

- **A write across preallocation commits as one transaction (#641).** A write
  spanning a regular extent and a preallocated one, or running from
  preallocation past it or past the end of the file, was committed in two
  parts, and a crash between them left the file holding half of the write.
  The parts now publish one superblock together, as the kernel's one
  transaction does: cut anywhere, the file holds all of the old data or all
  of the new. What the first part frees is not reused by the second until
  the write is published.

- **The superblock's used count is right after a hole is punched over a partly written reservation.** An extent several items named was taken off it once for each. `btrfs check` reported the count as wrong.

- **A volume with quotas enabled refuses a read-write mount (#270).** Quota
  groups count each subvolume's referenced and exclusive bytes, and the kernel
  updates them in the transaction that moves an extent. This driver does not,
  so a write would have left them wrong. It still mounts read-only, as a
  volume with simple quotas already did.

- **A raid-stripe-tree volume is refused by name (#449).** Mounting one was
  refused as `incompatible feature bits 0x0000000000004000 not
  implemented`, which named a mask rather than the feature. The refusal now
  says the volume uses raid-stripe-tree, the tree that records data stripe
  placement, which this driver cannot read.

- A remap-tree volume is refused by name at both read-only and read-write
  mount, explaining that the driver cannot read its block-address remap
  tree; unknown incompatible bits are still reported by value (#270).

- **A rename that replaces a file's last name gives its data back
  (#262).** Renaming onto the last name of a file that still held data
  extents was refused. The replaced file's extents, their back references,
  their checksums and its block group's count now go in the same
  transaction as the names, as unlink's do. Data a snapshot or a reflink
  shares is still refused, as it is for unlink and truncate.
- **A change that empties a tree's only leaf is written (#262).** Releasing
  the last checksummed data on a filesystem empties the checksum tree's
  root leaf, which was refused as though the leaf had to leave its tree. A
  root leaf with no items is what `mkfs.btrfs` writes for an empty tree,
  and is now written the same way.

- Btrfs salvage reports tree pointers that loop or go too deep, and continues searching readable sibling branches. A file whose extents may be missing because of one ends as unreadable instead of complete.

- A copy-on-write write within the file's size that starts before a
  preallocated item, and covers the whole of it, now succeeds when the file's
  other items still name that item's extent. On a no-holes volume the range is
  copied into one new extent and the item drops its reference; on a volume
  with explicit hole items the preallocated sectors are written where their
  extent lies and joined to a written neighbour. Both are what the kernel
  does. Such a write was refused, on explicit-hole volumes after its first
  part had been committed (#779).

- **A write into a snapshot whose tree is taller than one leaf is taken
  (#734).** A handle from `open_subvolume` on such a snapshot refused every
  write that reached a block below the root. The plan now walks the path of
  the tree the handle writes, and copies a block another tree owns, or one
  flagged `FULL_BACKREF`, as the kernel's `update_ref_for_cow` does: its
  children gain references keyed by the copying tree, and the source keeps
  its blocks and its bytes.
- **Copying such a block is taken in shapes that were refused (#734).** A
  block flagged `FULL_BACKREF` that a snapshot still shares is copied, a leaf
  flagged `FULL_BACKREF` splits, a block a snapshot shares leaves the tree a
  change empties it from, and a moved block's references file as items of
  their own when the kernel would, including a leaf naming one extent at
  several inodes or offsets.

- **fsck.btrfs counts a v1 space cache's data extents as referenced (#270).**
  On a volume without the free-space tree, the kernel saves each block
  group's free space in a file of the root tree, with data extents of its
  own; `fsck.btrfs` looked for file extents only in subvolumes and reported
  each of those as referenced by no file, on a volume `btrfs check` finds
  clean. `tests/space_cache_v1_kernel.rs` also shows a write to such a
  volume is safe: a commit leaves `cache_generation` behind, so the kernel
  discards the old caches and rebuilds them, and `btrfs check` and the
  kernel agree with what was written.

- **A seed and its sprout given for writing are refused by name (#561).**
  `mount_pool_rw` refused the two devices of a sprouted filesystem as
  `these devices belong to different filesystems`, though they are one
  filesystem and `mount_pool` reads them. The refusal now says a device is a
  seed and that a filesystem sprouted from a seed can be read but not yet
  written.

- A write through a stale top-level handle is refused with `Error::Stale` (`ESTALE` through the C ABI) before it reads through the handle's root tree. It used to fail with `BadSuperblock`, `NotFound` or `ENOENT` once that tree's blocks had been reused.
- `trim`, `scrub_repair` and `write_at` refuse a stale handle. They used to act on the view the handle read at mount.

- `chore staticlib` copies the archive from the directory cargo built it in.
  With `CARGO_TARGET_DIR` or `build.target-dir` set, it failed, or shipped an
  older archive still in `target/` without saying so (#819).

- **A subvolume inside an ordinary directory is listed with that directory
  in its path (#362).** `Filesystem::subvolumes()` built each path from the
  chain of subvolume names alone, so a subvolume `nested` made in the
  directory `top` was listed as `nested`, a path that names nothing, where
  `btrfs subvolume list` prints `top/nested`. The path now runs through the
  directory each reference names, read from the parent subvolume's tree.

- **A write through a subvolume's handle goes to that subvolume whole.** One made in two commits, at the edge of reserved space, put its second part in the top level's file of the same inode number, and said it had succeeded.

- **Unlinking a file's last name releases its data (#262).** `unlink`,
  `fs_btrfs_unlink` and `fs.btrfs rm` refused the last name of a file that
  still held data extents. They now release the file's extents, their back
  references, their checksums and their block groups' counts in the same
  transaction as the names, as truncate releases them. Data a snapshot or a
  reflink shares is still refused, as is replacing such a file's last name
  by rename. `tests/namespace_kernel.rs` has `btrfs check` find the volume
  clean and the kernel find the file gone.

- **A stale handle no longer commits over another handle's write.** When the top level and a subvolume of one volume are both open and one commits, a write through the other is refused with `ESTALE` instead of putting the older tree back and reusing the generation; open the handle again to write.

- **Guest scripts read every pipe to the end.** Under `pipefail`, a `head` or
  an `awk` that exits early could kill the writer before it with SIGPIPE and
  fail a kernel-oracle test at random (exit 141, #279). Six such readers in
  four tests now read every line, and a guard refuses new ones.
- **The block-group used-count test picks a block whose move really crosses
  groups.** It asks the allocator where its next block goes and tries every
  tree block outside that group, of every tree a plan can move, instead of the
  first 300 fs and csum leaves; when the kernel's layout offers none, the
  failure names that layout (#279, #280).
- **The block-group used-count test asks the kernel for another volume on a
  layout miss (#343).** About one kernel-made volume in thirty held no block
  whose move crosses groups cleanly, every candidate's extent item landing in
  a full extent-tree leaf (#342), and the test failed the run. It now builds a
  fresh volume, up to three times, and fails only when every one misses,
  naming each layout.
- **Names, attributes and subvolume flags change on a pool mounted read-write
  (#336).** `mkdir`, `create`, `set_mode` and the other item-edit changes,
  and setting a subvolume read-only or the default, reopened one device after
  their commit and so returned an error on a pool, having committed. They
  now reopen every member, as the copy-on-write write does.
- **A path with `..` in it resolves.** `lookup_path` and `resolve_path`
  refused it; `..` is now the directory the walk came from, the top's parent
  is the top, and climbing out of a subvolume lands in its parent tree, as the
  kernel reads the same paths (#271).
- **The C ABI reads inside subvolumes.** `fs_btrfs_stat`, `fs_btrfs_read_file`,
  `fs_btrfs_readlink`, `fs_btrfs_listxattr` and `fs_btrfs_getxattr` stopped at
  a subvolume's boundary while `fs_btrfs_dir_open` listed what was beyond it;
  every reading call now crosses (#271).
- **A transient HTTP 5xx from the chore release download no longer fails a CI
  job.** `scripts/ci-install-chore.sh` retries both downloads up to five times
  on any error; the checksum check still guards what was fetched.
- **Moving a tree block that a balance flagged `FULL_BACKREF` keeps its
  references true.** The data extents under such a leaf, and the children of
  such a node, are recorded as referred to by the block's address. The move
  used to leave them naming the old block, and `btrfs check` reported a
  referencer count mismatch for every extent. The copy is now an ordinary
  block of its tree, as the kernel's copy-on-write makes it: its record drops
  the flag, and each of those references becomes the keyed one, by tree or by
  inode and offset, with the same count. The shapes this does not write yet
  are refused by name: a data extent the leaf names at several inodes or
  offsets, one with other keyed data references, and one whose references
  would no longer fit inline (#287).
- **A block group tree volume's block groups are found.** With the
  `block_group_tree` feature the block group items live in tree 11, not the
  extent tree, and `block_groups` looked only in the extent tree: the list was
  empty and `fsck.btrfs` reported a volume `btrfs check` finds clean. Checked
  against `btrfs inspect-internal dump-tree` on a volume the kernel populated
  (#270).

### Known limitations

- On a volume without a free-space tree, `refuse_cached_in_use` in
  `src/block_group.rs` returns `Ok`, so the allocator can still reuse an
  extent whose record is lost. The probe overwrote a 64 KiB file.
- A write across preallocated space that is refused partway leaves the volume
  naming its old state, but bytes in free space, or in the preallocated extent,
  may differ. On a pool it can still commit half. (#865)

## [0.10.2] — 2026-10-07

A tooling release: the library and its C ABI are unchanged.

### Fixed

- **The tools are released again, this time for certain.** 0.10.1 was
  published to crates.io by CI, but its GitHub release still has no tarballs:
  rust-fs-core 0.3.6's shared release workflow ran `scripts/core.sh
  package-cli`, a shim no repository carries since the family's scripts run in
  place, and both packaging legs failed with `No such file or directory`.
  rust-fs-core 0.3.7 runs `package-cli.sh` in place from the sibling it clones.

### Changed

- **rust-fs-core 0.3.7.** Cargo, both lockfiles and every workflow that clones
  the rust-fs-core sibling move to it.

## [0.10.1] — 2026-10-06

A tooling release: the library and its C ABI are unchanged.

### Fixed

- **The tools are released again.** 0.10.0's GitHub release has no tarballs:
  its crate was published by hand, CI's repackaged `.crate` did not match the
  published one, and the release stopped at the attestation check. 0.10.1 is
  published by CI through crates.io trusted publishing, and its release carries
  the darwin-arm64 and linux-x86_64 tarballs with their attestations.

### Changed

- **The family's scripts run in place from rust-fs-core 0.3.6**, and this
  repository keeps no copy of them (rust-fs-core#212).
- **A release's notes are its CHANGELOG section**, written by github-guard's
  changelog extraction through agent-skills' `changelog-notes` action, and a
  tag the CHANGELOG does not describe stops before anything is published.

## [0.10.0] — 2026-10-06

### Changed

- **Published as `rust-fs-btrfs`, the repository's name.** The crate was `am-fs-btrfs`
  until its last version, which stays on crates.io pointing here. A
  dependent changes one line in `Cargo.toml`; the import (`fs_btrfs`) and the C symbols are unchanged.
- **Depends on `rust-fs-core` 0.3.0**, the same library under its new name.

## [0.9.0] — 2026-10-06

**Breaking:** `Error` gains the variant `InvalidGeometry`, so this release is
0.9.0. A `match` over `Error` without a wildcard arm needs one more arm.

### Renamed

- **The last version published as `am-fs-btrfs`.** The crate is renamed to
  `rust-fs-btrfs`, the repository's name; every later version is published under
  that name only, starting at 0.10.0. The description and the README say where
  the crate went. The import is unchanged: `use fs_btrfs::...` keeps working.

### Added

- **`fsck.btrfs`, and `fs_btrfs::check` under it (#260).** Checks a volume
  without changing it, as `btrfs check --readonly` does: tree-block checksums
  and keys, extents against the trees that reference them, block groups,
  chunks against device extents, the free-space tree, and the namespace. Exit 0
  clean, 4 problems found, 8 could not check, 16 usage (a repair request is
  refused). Agrees with `btrfs check` on twelve clean fixtures and eight kinds
  of damage.
- **`mkfs.btrfs`, and `fs_btrfs::mkfs` under it (#259).** A single-device
  filesystem with the standard formatter's defaults, laid out as it lays one
  out: three chunks and the nine trees a fresh filesystem has, every item in
  its encoding, measured from its output. `btrfs check --readonly` and the
  kernel accept the result at node sizes from 16 to 32 KiB, with each of the
  four checksum types, from 128 MiB to 60 GiB (`tests/cli_mkfs_kernel.rs`).
- **`Error::InvalidGeometry`**, for a format that cannot be made: a device too
  small, a node size out of range, a label too long. `EINVAL` through the C
  ABI.

## [0.8.1] — 2026-10-03

### Added

- **A release attaches the command-line tools.** A `v*` tag now builds
  `am-fs-btrfs-<version>-darwin-arm64.tar.gz` and `…-linux-x86_64.tar.gz`
  with `scripts/package-cli.sh`, attests their build provenance and
  attaches them to the GitHub release beside the `.crate`; v0.8.0 shipped
  the crate alone. `tests/release_attestation.rs` fails a workflow that
  stops doing so.
- **A copy-on-write file can be written (#61, first slice).**
  `Filesystem::write(&mut self, ino, offset, data)` writes a regular file
  and commits the result. A `nodatacow` file is written in place, as
  `write_at` does; any other file has each extent the range touches copied
  into a newly allocated data extent with the write applied, the file's
  `EXTENT_DATA` items repointed, the extent tree, free-space tree, block
  group `used` and `bytes_used` updated, the inode stamped, and the whole
  committed as one transaction, after which the mount is reopened on the
  new generation. Verified by `btrfs check` and a kernel readback in
  `tests/cow_write_oracle.rs`. Still refused, by name: checksummed files
  (the checksum tree is not written yet), writes that grow a file or fill
  a hole, inline, preallocated and compressed extents, and extents a
  snapshot or another file shares. The C ABI and the command-line tools
  still call `write_at`.

### Changed

- **The command-line plumbing comes from am-fs-core's `cli` feature.**
  The hand-kept copy in `src/cli/common/` is deleted and `fs.btrfs` uses
  `fs_core::cli` (antimatter-studios/rust-fs-core#177), as every other
  driver's tools now do. This crate's `cli` feature turns on
  `am-fs-core/cli`, so the static library still gains nothing, and
  `clap_complete` and `clap_mangen` are no longer direct dependencies.
  The tools' names, output, man pages and completions are unchanged.

## [0.8.0] — 2026-09-30

### Breaking

- **In-image paths cross the C ABI as bytes, not UTF-8 (#214).**
  `fs_btrfs_stat`, `_dir_open`, `_read_file`, `_readlink`, `_listxattr`,
  `_getxattr`, `_can_write_in_place` and `_write_file` read their
  `const char *` as the bytes up to the NUL and compare them byte for byte
  against the names in the image, across subvolume boundaries too; they no
  longer decode it. `fs_btrfs_dir_next` already reported names as raw
  bytes, so the library handed out names it then refused with "not valid
  UTF-8". A path naming no file is now reported as missing (`ENOENT`), not
  as a bad argument.

  **Source-compatible for every caller passing UTF-8**, because UTF-8 is a
  byte string too. `lookup_path_bytes`, `resolve_path_bytes` and
  `list_path_bytes` carry the resolution and the `&str` forms wrap them, so
  the Rust API is unchanged. `fs_btrfs_mount` and `fs_btrfs_mount_rw` keep
  their UTF-8 decode: their argument is a path on the host filesystem, not
  an in-image name.

### Added

- Releases carry a build-provenance attestation: the published `.crate` is
  attached to the GitHub release for its tag, checked first against the
  crates.io checksum, and verifiable with `gh attestation verify` (see the
  README, "Verifying a release").
- **`rust-fs-btrfs`, the command-line tools, as one multi-call binary**
  (#225). Behind the `cli` feature, so the static library gains no
  dependency. Installed as `rust-fs-btrfs` with `fs.btrfs` linked to it;
  `--version` names the crate, `rust-fs-btrfs doctor` says whether each
  name on PATH is this program and how to fix one that is not, and every
  failure is a structured JSON error whose code is the exit status.
  `mkdir`, `set label` and `resize` answer `not implemented` (exit 3).
  `chore cli:install` stages the tools and `chore test:cli` tests them as
  installed; CI runs both on every pull request, whatever its base.
- **`fs.btrfs ls`, `read`, `get` and `info`** (#225). `ls` lists a
  directory as typed JSON entries and marks subvolumes; a path into a
  subvolume or a snapshot is followed. `read` streams a file's bytes to
  stdout or `-o FILE`. `get`/`info` report the shared envelope with the
  Btrfs specifics under `btrfs`, from the superblock alone. `--offset`
  reaches a volume inside a whole-disk image. Tested against a volume the
  kernel populated (`test-disks/cli/`), with `get` held to `btrfs
  inspect-internal dump-super`.
- **`fs.btrfs write`, for the one write this library can make** (#225):
  an existing NODATACOW file overwritten in place with exactly as many
  bytes from stdin as it holds. Every other write is refused with exit
  status 3 and the library's reason, and creating a file, like `mkdir`,
  is blocked on #61. After a write, `btrfs check --readonly` finds the
  volume clean and the kernel reads back the bytes written.
- **Man pages and shell completions, and the release tarball's layout**
  (#225). `rust-fs-btrfs generate man|completions SHARE` writes a section 1
  page per name and per `fs.btrfs` subcommand, and zsh, bash and fish
  completions, from the clap commands the tools parse with (clap_complete
  and clap_mangen, MIT/Apache-2.0, behind `cli`). `scripts/package-cli.sh`
  stages `am-fs-btrfs-<version>-<platform>.tar.gz` as an install prefix and
  refuses it unless the layout, the links, the documentation and every
  name's `--version` are right; the `cli` CI job builds it on every pull
  request.

### Fixed

- `fs_btrfs_last_errno()` and `fs_btrfs_last_error()` describe the calling
  thread's most recent call rather than its most recent failure (#232).
  Every entry point except `fs_btrfs_umount` and `fs_btrfs_dir_close`
  clears them on entry, so a clean end of directory after any earlier
  failure on the thread reports errno 0, as the header always promised.
- **A transaction keeps each block group's `used` count true** (#223).
  A plan releases every block it moves at its old address and allocates
  it at a new one, and the two are often in different block groups.
  `bytes_used` still added up, but no `BLOCK_GROUP_ITEM` was rewritten, so
  the group a block moved into was under-counted and the group it left
  over-counted, which `btrfs check` reports as "block group [...] used X
  but extent items used Y". The plan now includes the extent-tree leaf
  holding each group's item whose count moves, and `render_plan` moves
  `used` by what it allocates in the group less what it releases there.

- **A commit writes `ROOT_ITEM.generation_v2` with `generation`** (#195).
  `render_plan` updated a moved root's `generation` and left its second
  copy stale, so the kernel mounting the result logged "mismatching
  generation and generation_v2" for every moved root and reset the root's
  extended fields (subvolume UUIDs and times). Found by the new
  crash-consistency test, the first to read the kernel's log after
  mounting a commit of this crate.
- **A transaction touching a block group whose free-space records span two
  leaves is refused, instead of recording that free space twice.** The
  free-space tree rewrite wrote every run of a group into the leaf holding
  its `FREE_SPACE_INFO`, and the next leaf kept its own copies of the
  group's tail: `btrfs check` then found "free space extent ... overlaps
  with previous". Where the group did not fit the first leaf the render was
  refused by a message about leaf sizes. `render_plan` now refuses any plan
  touching such a group, by name, before it renders a block. A touched
  group that no block group item describes is refused as well, rather than
  carried through with its old records (#177).

## [0.7.0] — 2026-09-27

### Breaking

- **`fs_btrfs_readlink` follows the family readlink contract** (#205),
  shared by every driver so a layer above needs one shape for the call:
  success returns the target length excluding the NUL, as `readlink(2)`
  does, with the target and a terminator written; a buffer smaller than
  the length plus one is `-1`/`ERANGE` with a message naming the size
  needed and nothing written; a NULL `fs`, `path` or `buf` is
  `-1`/`EINVAL`; and any other failure sets this call's errno. What
  changed here is the errno: a NULL argument was `EIO` (or `ENOENT` for
  the path) and is `EINVAL`; a zero `bufsize` was `EIO` and is `ERANGE`;
  and a path that is not a symlink was `EISDIR`, which is wrong for a
  regular file, and is `EINVAL` as `readlink(2)` reports it. A caller
  testing the result `== 0` for success must test `>= 0`.

### Added

- **The parsers are fuzzed, on two tiers.** Nothing here had a fuzz
  target. `fuzz/` holds six `cargo-fuzz` targets — superblock, tree
  block, inode item, directory items, xattr items and chunk item — and
  runs nightly on a bounded budget; `tests/fuzz_decoders.rs` is the gate,
  47,616 deterministic cases in under a second on the stable toolchain.

  The tree-block target **re-stamps the checksum after mutating**, and
  that is what makes it test btrfs rather than test crc32c:
  `TreeBlock::parse` verifies the checksum before it looks at anything
  else, so without a re-stamp every mutated block is rejected on the
  first line and the item walk is never reached. It also passes the
  block's own recorded `bytenr`, because a block that does not claim to
  live where it was read from is refused by a second identity check
  behind the first. A crafted image satisfies both — whoever wrote it
  chose those numbers — so satisfying them is what makes the test
  resemble the threat. `a_restamped_tree_block_still_parses` exists to
  prove that path is actually reached; without it, a `restamp` computing
  the wrong digest would look exactly like a target finding no bugs.

  There is deliberately no whole-image target: the smallest filesystem
  `mkfs.btrfs` will make is 16 MiB even with `--mixed`, over the 10 MiB
  ceiling github-guard enforces, and the mount path is already the
  best-covered thing here (#65).


- **A path can cross into subvolumes.** `Filesystem::resolve_path` walks a
  path through any number of subvolume boundaries and returns the inode
  together with the read-only handle of the tree it belongs to
  (`PathTarget`). `read_path` and `list_path` use it, so `/sub/inner/c.txt`
  reads. A crossing follows the kernel's rules: the entry must be backed by
  a `ROOT_REF` from the tree it sits in. When one is missing, which is how
  a snapshot's copy of a nested subvolume's entry looks, the result is the
  empty directory the kernel shows there (inode 2), not the live
  subvolume. `lookup` and `lookup_path` still stop at a boundary, and their
  refusal now points at `resolve_path` (#62).
- **Extended attributes can be read.** `XATTR_ITEM` was parsed as far as
  its shape and the value thrown away, so an attribute sitting in the
  tree could not be reached from anywhere. `Filesystem::list_xattrs` and
  `Filesystem::get_xattr` return names and values, and the C ABI gains
  `fs_btrfs_listxattr` and `fs_btrfs_getxattr` with the same signatures
  and semantics `fs_ext4_*` already has.
  - Names that hash to the same key share one item, and every record in
    it is returned. `tests/xattr_oracle.rs` sets two such names — found
    by searching the hash — and requires both to come back.
  - Btrfs stores the namespace prefix as part of the name, so nothing is
    expanded on the way out: `trusted.x` comes back spelled in full.
  - A zero-length value is distinct from an absent attribute, in both
    APIs.
- A fixture carrying attributes, built by
  `scripts/build-xattr-fixtures.sh` from a mounted filesystem, with
  `getfattr`'s own dump recorded beside it as the reference answer.

### Changed

- **Mounting no longer reads the whole filesystem tree.** The fs tree was
  loaded into memory at mount -- 2937 device reads and 12 MB for 20,000
  files before the first question. Items are now found by descending the
  tree when asked, with the verified blocks a descent reads kept in a
  node cache of `NODE_CACHE_BLOCKS` (1024) that a commit clears
  (`btree::Tree::with_cache`). The same volume mounts
  in 5 reads; a later path resolution through directories already listed
  makes none.
- **A lookup fetches the name by key.** `Filesystem::lookup` listed the whole
  directory and scanned it for the name, so each path component cost the
  size of its directory: 20,000 lookups in a 20,000-entry directory took
  96 s. It now reads the `DIR_ITEM` filed under the name's hash and matches
  within it (names that share a hash are packed there), 20 ms for the same
  work. `.` and `..` still resolve to nothing, as before.
- `dir::parse_dir_items` and the new `xattr::parse_xattr_items` share one
  record walk, so the bounds arithmetic over a packed
  `struct btrfs_dir_item` sequence exists once rather than twice.

### Fixed

- **A read cannot follow an extent item's window outside its extent.** The
  window was bounded by `ram_bytes`, a field of the same item, so an item
  that raised both passed and the read answered with whatever occupied the
  addresses past the extent — another file's data, or a tree block, with no
  error. The write path has checked against the extent tree's own record
  since #156; the read path does now too. `extent_item` seeks to its key
  instead of walking the whole extent tree, because a read does this per
  extent where a write did it once (#188).
- **A compressed stream that decodes short is refused anywhere but the
  file's last extent.** `decompress` padded a short decode with zeros up to
  `ram_bytes`, which is right for the last extent — the tail of the final
  sector holds nothing — and wrong everywhere else, where it turned a
  truncated or damaged stream into a run of zeros a caller cannot tell from
  data. The caller now says which case it has through
  `compression::ShortDecode`: the read path pads only the extent that
  reaches the end of the file, and an inline extent, which is the whole of a
  small file (#189).
- **A new tree block is never placed on a superblock copy.** The extent
  tree doesn't record the superblock copies, and the allocator took its
  gaps as free. On a 256 MiB volume it handed out the block whose DUP copy
  sits at 64 MiB, where a commit then writes the second superblock.
  `plan_transaction` and `find_metadata_block` now skip the `stripe_len`
  row holding each copy, as the kernel does (#175).
- **A commit fills its backup-root slot.** The superblock keeps the roots of
  the last four commits for `btrfs rescue` and `usebackuproot`, and a commit
  by this driver left its slot describing an older commit the kernel made.
  `Filesystem::commit` now reads the extent, filesystem, device and checksum
  roots out of the root tree it writes and fills the slot for its
  generation (`super_write::write_backup`), and refuses, before writing
  anything, a root tree that does not parse.
- **An in-place write no longer overwrites data a snapshot still reads.**
  `write_at` took an extent item's single reference to mean one reader. A
  snapshot of a subvolume whose tree is a node leaves data extents at
  `refs 1`, so a `chattr +C` file's write changed the snapshot's copy as
  well. The write and `can_write_in_place` now also refuse an extent from
  a generation at or before the fs tree's `last_snapshot`, as the kernel's
  nocow check does (#173).

## [0.6.2] — 2026-09-06

### Fixed

- A tree walk visits each block once. Without a visited set, a chunk
  tree that points back into itself made the mount loop.
- Extent lengths are bounded before they become allocation sizes, and a
  chunk cannot send a write outside the device it maps.

## [0.6.1] — 2026-09-04

### Changed

- **"Find a tree's root" means one thing.** Three lookups implemented it
  differently — disagreeing on the search bound and on the match order — so
  which one you called decided what you got. The visitors are now handed an
  already-parsed block rather than each re-parsing it.
- **One definition of the endian readers**, instead of a set per module.
- Refusals name the way out rather than ending in a dead end. An error that
  says only "unsupported" leaves the caller with nothing to do next.

## [0.6.0] — 2026-08-29

### Added

- **A whole transaction is written and the kernel judges it** — the plan is
  closed over its own bookkeeping, turned into the blocks it says to write, and
  then handed to `btrfs check`.
- **The free-space tree is kept in step**, and the result passes `btrfs check`.
  Settled first why the tree names more block groups than exist, which was a
  property of how it lays its items out rather than a bug.
- **Pool reads: every device is opened and each mapping is answered from the
  right one.** Previously a pool member could be read as if it were the whole
  filesystem.

### Fixed

- **One device of a multi-device pool is refused rather than read as the whole
  thing.** Reading it standalone returns whatever that disk happens to hold and
  invents the rest.
- Stripe floors that the toolchain bump revealed.
- A docblock that described behaviour the code did not have, seven test suites
  that were never being run, and three copies of one offset.

### Changed

- Pinned toolchain moves to 1.95.0, in lockstep with the rest of the family.

## [0.5.0] — 2026-08-26

### Added

- **The write path, exposed through the C ABI**: `nodatacow` files can be
  overwritten in place. CoW writes are not covered — see the README.

## [0.4.0] — 2026-08-25

### Added

- **Compressed extents are decoded** — zlib, LZO and zstd.

## [0.3.0] — 2026-08-25

### Added

- Initial public release: superblock parser, chunk address map, B-tree node and
  leaf reads with tree walking, inode and directory items, and the filesystem
  handle (mount, resolve, list, read).
- `fs_core` mounting and a C ABI aligned with the sibling drivers.
- Compression flags are accepted at mount, with the refusal paths covered.
- **Cross-validation against real media**, including multi-level tree descent,
  which is what caught the `metadata_uuid` handling. The oracle comparison runs
  before mounting, and mounts operate on copies.

### Fixed

- `readlink` refuses a buffer too small for the target instead of truncating
  the path silently.
- Both `metadata_uuid` renderings the reference tooling emits are tolerated.

[0.13.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.10.2...v0.11.0
[0.10.2]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.10.1...v0.10.2
[0.10.1]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.8.1...v0.9.0
[0.8.1]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.6.2...v0.7.0
[0.6.2]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/antimatter-studios/rust-fs-btrfs/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/antimatter-studios/rust-fs-btrfs/releases/tag/v0.3.0
