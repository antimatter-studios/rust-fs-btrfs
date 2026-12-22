# Features

What this driver does today, what it refuses, and what is coming. **Every
pull request that adds, fixes, refuses or removes behaviour adds its row to
[`features.d/`](../features.d/README.md), in the same pull request**, and the
next release writes it here (AGENTS.md). The reasoning behind each change
is in [CHANGELOG.md](../CHANGELOG.md); how a transaction is put together is in
[cow-transaction.md](cow-transaction.md) and
[transaction-format.md](transaction-format.md).

**Since** is the release a row's current state shipped in, with the issue or
pull request the changelog cites for it. Work merged after the last release
is **Unreleased (#N)** in its `features.d/` fragment until the next one.
**Tracking** names the open issue for anything not finished, and the open
pull request when there is one.

States:

- **Supported**: works, and is checked against btrfs-progs or the Linux
  kernel in the harness VM.
- **Experimental**: works in every test, but is new.
- **Partial**: works for part of the case, and the row says which part.
- **Refused**: recognised and refused by name, rather than misread or
  approximated.
- **Not supported**: neither read nor refused by name.
- **Upcoming**: an open issue with a plan.

`tests/docs_describe_the_code.rs` reads three rows of this page by their
first words, so a row that falls behind the code it describes fails the
suite.

## Reading

| Feature | State | Since | Tracking | Checked by |
|---|---|---|---|---|
| Superblock (primary at 64 KiB) | Supported | 0.3.0 | | `oracle_vm_fixtures.rs` |
| Superblock mirrors: every copy read, the newest valid one used | Supported | 0.7.0 (#90) | | `superblock_mirrors.rs` |
| Metadata and data checksums: crc32c, xxhash64, sha256, blake2b | Supported | 0.3.0; data checksums of every width 0.7.0 (#102) | | `csum_oracle.rs`, `csum_width_populated.rs` |
| Chunk tree bootstrap and logical-to-physical mapping | Supported | 0.3.0 | | `bootstrap_chain.rs`, `chunk_tree_items.rs` |
| B-tree walk and keyed search, multi-level trees | Supported | 0.3.0 | | `btree_oracle.rs`, `fstree_oracle.rs` |
| Inodes, directory items, extent data, symlinks | Supported | 0.3.0 | | `fs_oracle.rs`, `kernel_readback.rs`, `readlink_kernel_oracle.rs` |
| Lookup by name key, without listing the directory | Supported | 0.7.0 | | `lookup_by_name_key.rs` |
| Mount without reading the whole filesystem tree | Supported | 0.7.0 | | `read_path_cost.rs` |
| Hard links across the `INODE_REF` to `INODE_EXTREF` spill | Supported | 0.8.0 (#196) | | `hard_link_extref.rs` |
| Extended attributes, read | Supported | 0.7.0 | | `xattr_oracle.rs`, `getxattr_byte_names.rs` |
| POSIX ACLs, read | Supported | 0.8.0 (#197) | | `acl_oracle.rs` |
| Compression: zlib, LZO, zstd | Supported | 0.4.0 | | `compression_oracle.rs`, `compressed_short_decode.rs` |
| Profiles: single, dup, raid0, raid1, raid10 | Supported | 0.3.0; pools 0.6.0 | | `oracle_vm_fixtures.rs`, `pool_oracle.rs` |
| One bad copy of a DUP tree block | Supported: the other copy is read | 0.7.0 | | `dup_mirror_fallback.rs` |
| One device of a multi-device pool, opened alone | Refused | 0.6.0 | | `pool_oracle.rs` |
| Profiles: raid5, raid6 | Supported: read, with any one element (RAID6: any two) rebuilt from parity, and written, every write a read-modify-write of the full stripes it touches with P and Q recomputed | 0.12.0 (#268, #299) | | `raid56_oracle.rs`, `raid56_write_kernel.rs` |
| Mixed block groups (`mkfs.btrfs -M`) | Supported | 0.3.0 | | `oracle_vm_fixtures.rs` |
| Subvolumes and snapshots: listing, with id, path, parent, snapshot and read-only flags | Supported | 0.6.0; the path of one inside an ordinary directory 0.12.0 (#362) | | `subvol_oracle.rs` |
| Subvolumes and snapshots: reading inside one (`open_subvolume`) | Supported | 0.7.0 | | `subvol_oracle.rs`, `kernel_readback.rs` |
| A path that crosses into a subvolume (`resolve_path`) | Supported | 0.7.0 | | `subvol_oracle.rs`, `capi_subvol.rs` |
| An extent item whose window falls outside its extent | Refused | 0.7.0 | | `extent_window_read.rs`, `compressed_extent_window.rs` |
| An inode claiming an impossible size | Refused | 0.7.0 | | `read_file_huge_size.rs` |
| A metadata-only dump | Refused at every mount | 0.7.0 (#76) | | `super_flags_refusals.rs` |
| A seed device | Supported, read-only; refused read-write | 0.7.0 (#76) | | `super_flags_refusals.rs` |
| A block group tree volume (`-O block-group-tree`) | Supported: read and written, with group items maintained in tree 11 | 0.12.0 (#559) | #270 | `block_group_tree_oracle.rs`, `block_group_tree_write_kernel.rs` |
| A volume with simple quotas (`-O squota`) | Supported, read-only, including extents a 6.7 or later kernel wrote with owner references; refused read-write, since extents would be allocated without their owner references | 0.12.0 (#818) | #818 | `simple_quota_oracle.rs`, `kernel_new/simple_quota_owner_kernel.rs` |
| Fuzzed decoders | Supported | 0.7.0 | | `fuzz_decoders.rs` |
| `..` in a path, including out of a subvolume into its parent | Supported | 0.12.0 (#271) | | `capi_subvol.rs` |
| A pool with members missing, mounted degraded (`mount_pool_degraded`); a loss some chunk cannot survive is refused at mount | Supported, read-only | 0.12.0 (#300) | | `pool_degraded.rs` |
| A filesystem sprouted from a seed, read across the seed and the sprout | Supported with both devices present | 0.12.0 (#270) | | `seed_oracle.rs` |
| fs-verity files (`fsverity enable`): every block read checked against the file's Merkle tree and refused when it does not verify, as the kernel refuses it; the descriptor, digest (`fsverity measure`) and Merkle tree read back (`verity`, `verity_merkle_tree`) | Supported: the volume stays writable; sealed files refuse data writes, truncate, clone destinations, unlink and rename replacement by name. A signed descriptor's signature is read but not checked | 0.12.0 (#356, #560) | #270 | `verity_oracle.rs`, `verity_write_kernel.rs` |
| A data block group's extents, with every file item naming each | Experimental; refused on a volume with snapshots or shared data references | 0.12.0 (#396) | | `block_group_extents_kernel.rs` |
| Byte-range reads seek directly to overlapping extents | Supported with bounded extent metadata memory. Refuses damaged leaves and overlapping neighbours among the extents in the range and the two before it; damage elsewhere in the file is not seen | 0.12.0 (#882) | | `fs::tests::short_range_seeks_into_a_many_extent_file`, `fs::tests::range_edges_match_whole_file_bytes`, `fs::tests::range_refuses_neighbouring_extents_that_overlap`, `fs::tests::range_overlap_check_reaches_two_predecessors`, `fs::tests::range_fails_for_the_leaves_it_visits_and_no_others` |
| Salvage: the root items of any root tree, current or from the backup ring, newest first | Supported | 0.12.0 (#801) | | `salvage_roots_oracle.rs` |
| Salvage: tree blocks found by scanning the raw device, as `btrfs-find-root` finds them | Supported | 0.12.0 (#801) | | `salvage_roots_oracle.rs` |
| Salvage: file data checked against the checksum tree sector by sector, a failing sector taken from another copy that matches | Supported | 0.12.0 (#803) | | `salvage_data_oracle.rs` |
| Salvage: every extent placed on the device, inline ones inside their leaf | Supported | 0.12.0 (#803) | | `salvage_data_oracle.rs` |
| Salvage: every inode of a filesystem tree with its names and extents, past damaged leaves | Supported | 0.12.0 (#802) | | `salvage_files_oracle.rs` |
| Salvage: a file copied from its extents, compressed or not, without a path lookup | Supported | 0.12.0 (#802) | | `salvage_files_oracle.rs` |
| Salvage: every superblock copy with its own verdict, decoded even when its checksum fails | Supported | 0.12.0 (#799) | | `salvage_superblock_oracle.rs` |
| Salvage: the four backup roots each superblock copy records | Supported | 0.12.0 (#799) | | `salvage_superblock_oracle.rs` |
| Salvage: a tree block's header and items read from any copy, with every failed check named | Supported | 0.12.0 (#800) | | `salvage_tree_oracle.rs` |
| Salvage: a tree walked past its damaged blocks, from any root | Supported | 0.12.0 (#800) | | `salvage_tree_oracle.rs` |
| Salvage: the chunk map built from what of the system chunk array and chunk tree survives | Supported | 0.12.0 (#800) | | `salvage_tree_oracle.rs` |
| A zoned volume on a regular device | Supported, read-only, with fixed-offset superblocks | 0.12.0 (#565) | #454, #270 | `zoned_oracle.rs` |
| A zoned device with a superblock log | Refused by name before conventional mirror fallback | 0.12.0 (#565) | #454, #270 | `superblock::tests::a_zoned_superblock_log_is_refused_before_a_stale_fixed_copy` |
| Tree blocks a sprouted filesystem's seed devices wrote, stamped with the seed's fsid | Supported: accepted beside the sprout's own, as the kernel accepts them | 0.12.0 (#668) | #679 | `btree::tests::accepts_a_block_a_seed_device_wrote`, `seed_oracle.rs` |
| Salvage: tree block damage is located using a local copy when one maps, with a zero-length extent for unknown locations | Experimental | 0.12.0 | #812 | `an_unmapped_tree_block_has_no_physical_location`, `damage_and_incomplete_search_use_the_local_raid1_copy` in `src/layers.rs` |
| A volume with the second-generation extent tree (`extent-tree-v2`) | Refused by name at every mount; the kernel and btrfs-progs accept it only in experimental builds | 0.12.0 (#447) | | `incompat_feature_refusals.rs` |
| A volume with quota groups enabled (`btrfs quota enable`) | Supported, read-only; refused read-write, since a write would leave the quota groups' referenced and exclusive counts wrong | 0.12.0 (#270) | #270 | `qgroup_kernel.rs` |
| A volume with the RAID stripe tree (`raid-stripe-tree`) | Refused by name at every mount; the guest kernel predates the feature | 0.12.0 (#449) | | `incompat_feature_refusals.rs` |
| A volume with the block-address remap tree (`remap-tree`) | Refused by name at every mount: the driver cannot resolve addresses through the remap tree | 0.12.0 (#660) | #270 | `incompat_feature_refusals.rs`; superblock unit regressions |
| Salvage: keyed tree searches report cyclic or over-deep child pointers, continue into readable siblings, and end an affected file as unreadable | Supported | 0.12.0 (#888) | #812 | `a_cyclic_child_is_reported_and_the_readable_sibling_survives` in `src/salvage/search.rs`; `a_cyclic_extent_path_ends_as_unreadable`, `an_over_deep_extent_path_ends_as_unreadable` in `src/layers.rs` |
| An encrypted or otherwise encoded file extent | Refused, by name, when read or cloned from; the volume's other files still read | 0.12.0 (#555) | #556 | `encoded_extent_refused.rs` |

## Checking

| Feature | State | Since | Tracking | Checked by |
|---|---|---|---|---|
| `fsck.btrfs`, check-only: tree-block checksums and keys, extents against their users, block groups, chunks against device extents, the free-space tree, the namespace | Supported | 0.9.0 (#260) | | `cli_fsck_oracle.rs` |
| Repair (`-y`, `-p`) | Refused (exit 16) | 0.9.0 (#260) | | `cli_fsck_oracle.rs` |
| Scrub repair (`scrub_repair`): a bad copy rewritten from a good one, on one device or on each member of a pool; on RAID5/6 a bad data sector or tree block rebuilt from parity, and a bad P or Q computed again from its data | Supported | 0.12.0 (#302, #358) | | `scrub_repair_kernel.rs` |
| Scrub, read-only: every copy of every allocated tree block and data sector checked, each bad copy reported with whether another verifies, and RAID5/6 parity recomputed for every full stripe holding data, a mismatching P or Q reported by device and offset | Supported | 0.12.0 (#268, #301) | | `scrub_oracle.rs`, `scrub_parity_oracle.rs` |

## Writing

Every write is a transaction committed as the kernel commits one, and every
transaction a test makes is judged by `btrfs check` and read back by the
Linux kernel in the guest.

| Feature | State | Since | Tracking | Checked by |
|---|---|---|---|---|
| Overwrite in place, `nodatacow` files | Supported; growing one, or writing a hole or preallocation, allocates new extents with no checksums | 0.5.0; new extents 0.12.0 (#900) | | `write_oracle.rs`, `write.rs` unit tests |
| Overwrite in place on a `-d dup` volume, both copies | Supported | 0.7.0 | | `dup_data_writes.rs` |
| Whole transactions: tree edits, splits, relocation, commit order, backup roots | Supported | 0.6.0; backup roots 0.7.0 (#78) | | `transaction_oracle.rs`, `split_oracle.rs`, `commit_order.rs`, `backup_ring.rs` |
| Free-space tree and block-group `used` kept in step | Supported | 0.6.0; `used` 0.8.0 | | `free_space_oracle.rs`, `block_group_used.rs`, `free_space_straddle.rs` |
| A commit cut at any write | Supported: the volume is the old or the new generation | 0.8.0 | | `crash_consistency.rs` |
| Copy-on-write writes: overwrites inside a file's existing extents | Partial: written inside an extent compressed or not, in a checksummed or `nodatasum` file, and inside an extent a reflink or another item of the file shares; each refusal has its own row | 0.8.1 (#61); compressed extents 0.12.0 (#325) | #261 | `cow_write_oracle.rs`, `compress_write_kernel.rs` |
| A write into a hole, or one that grows a file from at or before its end, on a no-holes volume | Supported | 0.12.0 (#432) | #261 | `cow_write_oracle.rs` |
| A write into an inline or preallocated extent, or one a snapshot may share | Refused: an uncompressed or compressed inline extent, growing an inline file, a preallocated extent, and an extent from at or before the last snapshot | 0.7.0 (#74); copy-on-write 0.8.1 | #437, #438, #439, #441, #443 | `prealloc_extent_write.rs`, `snapshot_shared_write.rs`, `shared_tree_block_release.rs`, `cow_write_oracle.rs` |
| An extent item whose window falls outside its extent | Refused | 0.7.0 | | `extent_window_write.rs` |
| Moving a full-backref tree leaf | Partial: data back references are left inconsistent | | #287 (PR #297) | |
| A volume with a `compat_ro` feature the writer does not maintain | Refused for writing | 0.7.0 | | `compat_ro_write_refusal.rs` |
| A read-write mount whose newest superblock is not the primary | Refused | 0.7.0 (#90) | | `superblock_mirrors.rs` |
| A volume whose log tree holds entries | Supported in every subvolume, all in one transaction: a read-write mount replays logged file data -- overwrites in place or inside a committed extent, appends, truncates, inline rewrites at any length or compressed -- with the extents' records and checksums and each file's `nbytes` counted again from its data (the logged count may be stale bytes), files, directories, symbolic links and device, FIFO and socket nodes the log creates, hard links a file the log creates, holds in full or logs only to say it exists is given, the extended references (`INODE_EXTREF`) of a file the log holds in full, creates or logs only to say it exists, and the names of directories the log speaks for, added, removed or renamed, deleting an inode that loses its last name, in an `INODE_REF` or an `INODE_EXTREF` item; the log is read (`Filesystem::log`) and the volume opens read-only on its committed trees (`mount_ignoring_log`, like `ro,nologreplay`). Extended attributes are replayed as logged | 0.12.0 (#364, #375, #376, #377, #378, #379, #380, #403, #404, #405, #406, #407, #461, #462, #476, #477, #478) | #266 | `log_tree_kernel.rs` |
| Log replay of a name removed from an extended reference of an inode logged only to say it exists, or of a file that keeps other names; a name removed from a symbolic link or a device, FIFO or socket node that keeps others, from an inode the log holds in full or creates, or from a directory that is not empty; a last name removed from an inode that has an orphan item, or any item of its own that replay does not delete, such as fs-verity's; a committed symbolic link or node the log holds; and hashed directory ranges (`DIR_LOG_ITEM`, which kernels from 5.17 no longer write) | Refused for writing | | #817: #475, #722 | `log_tree_kernel.rs`, `log_replay_removed_extref.rs`, `log_replay_kept_items.rs`; the full list, tested and untested, is in `docs/log-replay.md` |
| Truncate (`truncate`, `fs_btrfs_truncate`, `fs.btrfs truncate`): shrinking releases what it cuts, or drops the file's reference of an extent a reflink or snapshot shares; growing a file, with hole items on a volume without no-holes (#420) the rest of a last sector the file ends inside rewritten with zeros (#421), and inline data moved into a regular extent (#422); a compressed inline extent cut short is decoded and written back uncompressed (#423) | Partial: snapshot-shared blocks with ordinary inline references are copied; already-full-backref shared blocks and external references remain refused, as is growing a file that, without no-holes, ends inside a sector | 0.12.0 (#262, #420, #421, #422, #423, #426) | #262 | `truncate_kernel.rs`, `shared_tree_block_release.rs` |
| Extended attributes, ACLs, mode, owner and times, written | Supported on the top-level subvolume; a full leaf a snapshot shares is refused | 0.12.0 (#263, #342) | | `attrs_kernel.rs`, `leaf_split_oracle.rs` |
| Compression on write: zlib, LZO and zstd in the kernel's framing for each, for a file marked `chattr +c`, whose compression property names one, or on a mount set to compress (`set_compression`, `fs_btrfs_set_compression`, the kernel's `compress=`); stored uncompressed unless that saves a sector, a copy longer than one compression unit (128 KiB) stored as one extent per unit, and the first LZO or zstd extent sets the volume's feature flag for it | Supported | 0.12.0 (#265, #355, #357) | | `compress_write_kernel.rs` |
| Preallocating and punching a range of a file (`fallocate`, `punch_hole`, `fs_btrfs_fallocate`), leaving the items the kernel's `fallocate` and `fallocate -p` leave | Supported on a no-holes volume, in the top level and through a handle from `fs_btrfs_open_subvolume`; punches preserve existing explicit hole items. Refused before anything is written: a volume without the no-holes feature, preallocation over an explicit hole item, inline data, part of a sector in a `nodatacow` file's regular extent, or in a preallocated extent another file, a snapshot or a second place in the same file may read (a punch, or a preallocation past a partial last sector; whole sectors are supported), a regular extent lying past the file's size in the range being preallocated, zeroing a range (`FALLOC_FL_ZERO_RANGE`) and every other mode, space no data block group holds in one piece | 0.12.0 (#730, #771, #854) | #713, #735, #815, #853 | `fallocate_kernel.rs`, `fallocate_edges_kernel.rs`, `fallocate_partial_sector.rs`, `capi_subvol_fallocate_contract.rs` |
| Subvolumes and snapshots: snapshot | Supported (`create_snapshot`) writable or read-only, into a directory of the top-level subvolume, for a source of any height and references kept inline or as items of their own | 0.12.0 (#267, #700) | | `subvol_snapshot_contract.rs`, `subvol_snapshot_kernel.rs`, `subvol_snapshot_tall_kernel.rs` |
| Device remove of a device holding chunks; balance | Partial: balance and its relocations and conversions, through the library, the C ABI and `fs.btrfs balance` (their own rows); removing a device that holds single, DUP, RAID1, RAID1C3 or RAID1C4 data, metadata and system groups, through the library; RAID0, RAID10 and parity groups cannot be moved off a device | 0.12.0 (#838, #840) | #268, #816 | `relocate_data_group_kernel.rs`, `relocate_convert_dup_kernel.rs`, `cli_balance_kernel.rs`, `relocate_pool_kernel.rs` |
| RAID5/6 writes | Not supported | | #299 | |
| Label, written to every superblock copy; a primary recording another physical offset is refused before any write | Supported | 0.9.0 (#264); address refusal 0.12.0 (#370) | | `cli_label_kernel.rs`, `super_write` unit regression |
| Resize, `fs.btrfs resize`: a size, `+`/`-` a change, or `max`; an image file made longer before a grow, cut after a shrink (`--force`), and given its length back when the resize is refused | Supported; a chunk past the new end (a balance) and pools refused | 0.12.0 (#264) | | `cli_resize_kernel.rs`, `tests/cli/test-blocked.sh` |
| A volume with the v1 space cache (no free-space tree, `space_cache=v1`): read, checked and written | Supported: the cache is not kept; a commit leaves `cache_generation` behind, so the kernel discards it and rebuilds it at its next mount; relocating a block group is refused by name | 0.12.0 (#270) | | `space_cache_v1_kernel.rs` |
| Copy-on-write into a checksummed file, with the replaced extents' digests removed | Supported | 0.12.0 (#261) | | `cow_write_oracle.rs` |
| Copy-on-write into an extent a reflink or another item of the file shares: the copy drops this item's reference and the extent stays for the rest | Supported | 0.12.0 (#353) | | `cow_write_oracle.rs` |
| A pool of several devices, written (`mount_pool_rw`) | Supported, RAID5/6 included; a stale, read-only or missing member is refused | 0.12.0 (#298, #299) | | `pool_write_kernel.rs`, `raid56_write_kernel.rs` |
| Create, mkdir, symlink, link, unlink, rmdir; unlinking a file's last name releases its data extents, their back references and checksums, and drops its reference of an extent a reflink or snapshot shares | Partial: snapshot-shared blocks with ordinary inline references are copied; already-full-backref shared blocks and external references remain refused | 0.12.0 (#262) | #262 | `namespace_kernel.rs`, `shared_tree_block_release.rs` |
| Rename, replacing a name already there as POSIX does (`rename`, `fs_btrfs_rename`, `fs.btrfs mv`); a replaced file's last name releases its data | Partial: snapshot-shared blocks with ordinary inline references are copied; already-full-backref shared blocks and external references remain refused | 0.12.0 (#262) | #262 | `rename_kernel.rs`, `shared_tree_block_release.rs` |
| Reflink and clone-range (`clone_range`, `fs_btrfs_clone_range`): a range of one regular file cloned into another, or into itself, on the top-level subvolume of a no-holes volume, sharing its extents | Partial: whatever the destination range holds is replaced, its extents released or one reference dropped from each; inline data, an extent whose references are kept as items of their own, and files that differ in checksumming are refused | 0.12.0 (#269) | #269 | `clone_kernel.rs` |
| Deduplication (`dedupe_range`, `fs_btrfs_dedupe_range`): a range of one regular file compared with a range of another and, when they hold the same bytes, replaced by a clone of it, as `FIDEDUPERANGE` does | Partial: refuses what clone-range refuses | 0.12.0 (#712) | #269 | `dedupe_kernel.rs` |
| Subvolumes and snapshots: making one read-only or writable again | Supported | 0.12.0 (#267) | | `subvol_readonly_kernel.rs` |
| Subvolumes and snapshots: choosing the default subvolume | Supported | 0.12.0 (#267) | | `subvol_default_kernel.rs` |
| Subvolumes and snapshots: the read-only flag and the default subvolume through the C ABI (`fs_btrfs_subvol_*`) | Supported | 0.12.0 (#267) | | `capi.rs`, `subvol_default_kernel.rs` |
| Subvolumes and snapshots: creating an empty subvolume in a directory of the top-level subvolume (`create_subvolume`) | Supported; a volume with quotas enabled, or whose top-level subvolume carries a `btrfs.*` property to inherit, is refused | 0.12.0 (#267) | | `subvol_create_kernel.rs` |
| Device add (`add_device`): a device joins a volume or a pool in one committed transaction, its `DEV_ITEM` in the chunk tree and every member's superblock counting it | Supported; a device already in the filesystem, or with no room past its first MiB, is refused | 0.12.0 (#303) | | `device_add_kernel.rs` |
| Device replace (`replace_device`): a new device takes a member's place whole, its devid, device UUID, recorded size and every device extent, and the old device's superblocks are wiped | Supported; the old device must be readable, and a smaller new device, or one already in the filesystem, is refused | 0.12.0 (#303) | | `device_replace_kernel.rs` |
| Device remove (`remove_device`): a device holding no chunk leaves in one committed transaction, its `DEV_ITEM` deleted, every other member's superblock counting it no more, and its own superblocks wiped; one holding single, DUP, RAID1, RAID1C3 or RAID1C4 data, metadata and system groups is emptied by relocation first | Supported for those; a device holding a RAID0, RAID10 or parity group, one whose groups the others have no room for, and the last device are refused | 0.12.0 (#838, #840) | #816 | `device_remove_kernel.rs`, `relocate_pool_kernel.rs` |
| Defragment (`defragment`, `defragment_to`): each run of a file's adjacent extents shorter than the target (32 MiB by default) rewritten as one, copy-on-write; a reflink's extents copied and the file's reference dropped, as the kernel does | Supported on the top-level subvolume; inline, preallocated and compressed extents and an extent the file references twice are left as they are; an extent a snapshot may share is refused | 0.12.0 (#305) | | `defrag_kernel.rs` |
| Trim: every free run of every block group handed to a caller's discard, on every copy | Supported; RAID5/6 groups refused | 0.12.0 (#305) | | `trim_oracle.rs` |
| Resize, library and C ABI (`resize`, `fs_btrfs_resize`): one device, grown into a larger device or shrunk when no chunk lies past the end | Supported; moving chunks and pools refused | 0.12.0 (#264) | | `resize_kernel.rs` |
| A refused change leaves the volume as it was | Supported: create, rename, link, remove, write, truncate, punch, preallocate, clone, attributes, subvolume changes and `mkdir --parents`; `import` is not covered | 0.12.0 (#898) | | `refused_change_tests.rs`, `cli_mkdir_parents_refused.rs` |
| A write or trim to space that a damaged volume's records disagree about | Refused on a volume with a free-space tree | 0.12.0 (#898) | | `refused_change_tests.rs` |
| A copy-on-write write that drops a reference held as a keyed `EXTENT_DATA_REF` item, empties a checksum-tree leaf other than the root, or reaches a file outside the top-level subvolume | Refused: the reference is refused by name, the emptied leaf by the transaction, and a handle on another subvolume is read-only | | #442, #444, #445 | |
| Subvolumes and snapshots: creating an empty subvolume through the C ABI (`fs_btrfs_subvol_create`) | Supported in a directory of the top-level subvolume; a handle on another subvolume, a volume with quotas enabled, or a top level carrying a `btrfs.*` property to inherit is refused | 0.12.0 (#267) | | `capi_subvol.rs`, `capi_subvol_create_kernel.rs` |
| Subvolumes and snapshots: deleting one through the C ABI (`fs_btrfs_subvol_delete`) | Supported in a directory of the top-level subvolume; the default subvolume, one holding another, a handle on another subvolume and a volume with quotas enabled are refused with ENOTSUP | 0.12.0 (#267) | | `capi_subvol.rs` |
| Subvolumes and snapshots: deleting one (`delete_subvolume`) | Supported from a directory of the top-level subvolume, lazily as the kernel deletes: the entry, both references and the UUID go, and an orphan item leaves the tree to the kernel's cleaner; the default subvolume and one holding another subvolume are refused | 0.12.0 (#267) | | `subvol_delete_contract.rs`, `subvol_delete_kernel.rs` |
| Subvolumes and snapshots: snapshotting one through the C ABI (`fs_btrfs_subvol_snapshot`) | Supported into a directory of the top-level subvolume, writable or read-only; a handle on another subvolume and a volume with quotas enabled are refused with ENOTSUP | 0.12.0 (#267) | | `capi_subvol.rs`, `capi_subvol_snapshot_kernel.rs` |
| Defragment through the C ABI and the command line (`fs_btrfs_defragment`, `fs.btrfs defragment [--target SIZE] PATH`): the library's defragment of one file, with its counts of extent items before and after, runs and bytes | Supported as the library's defragment is; a missing path or one that is not a regular file, a target shorter than a sector and an extent a snapshot may share are refused | 0.12.0 (#305) | | `capi_defrag.rs`, `cli_defrag.rs`, `cli_defrag_kernel.rs` |
| Metadata block group converted between single and DUP | Experimental; one device, metadata groups other than system, tree blocks copied into a chunk of the asked-for profile | 0.12.0 (#588) | #400, #588 | `relocate_metadata_convert.rs`, `relocate_metadata_group_kernel.rs` |
| A growing copy-on-write write that starts in an item preallocated past the end with `fallocate --keep-size` and runs past that item's end, written in two at that end: the part in the item where its extent lies, the rest as any growing write | Supported | 0.12.0 (#639) | #538 | `cow_write_oracle.rs`, `cow_write.rs` |
| A single or DUP block group in a pool relocated off a device being emptied (`Filesystem::relocate_block_group_off`) | Supported | 0.12.0 (#723) | #702 | `relocate_pool_kernel.rs` |
| Balance (`Filesystem::balance`, `fs_btrfs_balance`, `fs.btrfs balance -d/-m`): the block groups the `kinds`, `usage`, `profiles` and `convert` filters select, soft, each relocated into a new chunk | Experimental: single, DUP, RAID1, RAID1C3 and RAID1C4 groups, every group selected checked before the first moves; system groups, other conversions and the `devid`, `drange`, `vrange`, `limit` and `stripes` filters are refused, and `-m` leaves system groups where they are | 0.12.0 (#729, #840) | #704, #705, #706 | `capi_balance.rs`, `capi_balance_kernel.rs`, `cli_balance.rs`, `cli_balance_kernel.rs` |
| A block group relocated into a new chunk (`relocate_block_group`) | Experimental: a data group's checksummed, reflinked, snapshot-shared, partially overwritten, preallocated and `NODATASUM` extents moved 64 per committed transaction; a metadata group's tree blocks copied out in one; single profile, one device, free-space tree only; a system group's conversion, shared tree blocks, mixed groups and an unreplayed log are refused before any write | 0.12.0 (#397, #398, #399) | | `relocate_empty_group_kernel.rs`, `relocate_data_group_kernel.rs`, `relocate_data_batches_kernel.rs`, `relocate_shared_data_kernel.rs`, `relocate_shared_snapshot_data_kernel.rs`, `relocate_prealloc_nodatasum_kernel.rs`, `relocate_metadata_group_kernel.rs` |
| A single data block group converted to DUP | Experimental: one device, data groups only, every moved sector written to both copies of a newly allocated DUP chunk; every other conversion is refused before any write | 0.12.0 (#400) | #400 | `relocate_convert_dup_kernel.rs` |
| Balance filters (`balance::Balance`): `kinds`, `usage`, `profiles`, `convert`, soft | Supported: selects the block groups a balance relocates | 0.12.0 (#400) | | `balance` unit tests |
| DUP data block group converted to single | Experimental; one device, data groups only, each extent read from the copy that verifies | 0.12.0 (#587) | #400, #587 | `relocate_convert_single_kernel.rs` |
| A block group tree volume written | Experimental; group accounting and chunk changes maintained in tree 11 | 0.12.0 (#559) | #451 | `block_group_tree_write_kernel.rs` |
| A RAID10, RAID5 or RAID6 block group relocated into its own profile, striped over the members with room | Supported | 0.12.0 | #816 | `relocate_pool_kernel.rs` |
| Namespace changes and truncate inside a subvolume through the C ABI (`fs_btrfs_open_subvolume`) | Supported | 0.12.0 (#598) | #520, #428 | `capi_subvol_write_contract.rs`, `capi_subvol_write_kernel.rs` |
| Cascading tree node splits | Experimental; full ancestors split through the root | 0.12.0 (#595) | #515, #427 | `transaction::split_tests`, `node_split_kernel::full_ancestors_split_together_up_to_a_new_root` |
| Copy-on-write writes whose keyed data reference is in another extent-tree leaf | Supported at the unshifted hash key | 0.12.0 (#609) | #544, #608 | `cow_write_oracle.rs` |
| A copy-on-write write inside a file's compressed inline extent, decoding it, applying the write and storing it inline again, compressed when that is smaller | Supported | 0.12.0 (#438) | #261 | `cow_write_oracle.rs` |
| A copy-on-write write that grows a file's inline data while it still fits inline, rewriting the inline item longer and moving the size and nbytes | Supported | 0.12.0 (#530) | #261 | `cow_write_oracle.rs` |
| A copy-on-write write that grows a file past what its inline data holds, or starts past its end, moving the inline data into a sector-aligned regular extent at offset 0 | Supported | 0.12.0 (#507) | #262 | `cow_write_oracle.rs` |
| A write that starts past a file's end, on a no-holes volume | Supported | 0.12.0 (#433) | #261 | `cow_write_oracle.rs` |
| A write that grows a file on a volume without no-holes, recording the gap as a hole item | Supported | 0.12.0 (#436) | #261 | `cow_write_oracle.rs` |
| A write into a hole on a volume without no-holes | Supported | 0.12.0 (#456) | #434 | `cow_write_oracle.rs` |
| A copy-on-write write inside a file's uncompressed inline extent, rewriting the item in place so the file stays inline | Supported | 0.12.0 (#437) | #261 | `cow_write_oracle.rs` |
| A growing copy-on-write write into space preallocated past the end with `fallocate --keep-size`, written in place when one preallocated item holds the old end, the gap and the write | Supported | 0.12.0 (#603) | #526 | `cow_write_oracle.rs::a_growing_write_into_space_preallocated_past_the_end_is_written_in_place` |
| A copy-on-write write spanning a regular extent and a preallocated item, the regular sectors copied to a new extent and the preallocated ones written in place | Supported | 0.12.0 (#638) | #441 | `cow_write_oracle.rs` |
| A copy-on-write write strictly inside a preallocated item, which splits it into preallocated, regular and preallocated items over the same extent, with the written sectors checksummed | Supported | 0.12.0 (#537) | #441 | `cow_write_oracle.rs` |
| A copy-on-write write covering the first or last sectors of a preallocated item, which splits it into a regular and a preallocated item over the same extent, with the written sectors checksummed | Supported | 0.12.0 (#536) | #441 | `cow_write_oracle.rs` |
| A copy-on-write write covering the whole of a preallocated item, written where its extent lies and the item made regular in place, with the written sectors checksummed | Supported | 0.12.0 (#535) | #441 | `cow_write_oracle.rs` |
| Copy-on-write into an extent a snapshot shares, read-only or writable: the copy drops the top level's reference, and the snapshot keeps reading the old extent | Supported on the top-level subvolume | 0.12.0 (#443) | #261 | `cow_write_oracle.rs` |
| Copy-on-write writes to files inside a subvolume other than the top level | Supported | 0.12.0 (#445) | #261 | `subvol_cow_write_kernel.rs` |
| Multi-way checksum leaf splits | Experimental; overflowing leaves and ancestors split into multiple blocks in one transaction | 0.12.0 (#619) | #615, #550 | `cow_write_oracle::a_write_adding_more_than_two_leaves_of_digests_splits_the_checksum_leaf_as_often_as_needed`, `transaction::split_tests` |
| Multiple new root levels in one transaction | Refused by name; one new root cannot yet split again | 0.12.0 (#619) | #617, #550 | |
| Deduplicating a range against another file (`dedupe_range`, `fs_btrfs_dedupe_range`) | Supported | 0.12.0 (#726) | #712 | `dedupe_kernel.rs` |
| Hard links and renames past a full `INODE_REF`, filed in `INODE_EXTREF` items | Supported | 0.12.0 (#425) | | `link_extref_kernel.rs` |
| A tree grown more than one root level in one transaction | Experimental; planned and rendered, kernel oracle pending (#650) | 0.12.0 (#649) | #617, #650 | `transaction::split_tests::a_root_whose_parts_overflow_one_node_grows_two_levels`, `transaction::split_tests::the_levels_above_a_split_root_hold_every_part_in_key_order` |
| A RAID1, RAID1C3 or RAID1C4 block group relocated into its own profile, one copy on each of as many members | Supported | 0.12.0 (#840) | #816 | `relocate_pool_kernel.rs` |
| A system block group relocated (`relocate_block_group`, `relocate_block_group_off`, `remove_device`): the chunk tree copied into the new group, and every attached superblock's `sys_chunk_array` naming it | Supported for single, DUP, RAID1, RAID1C3 and RAID1C4, in the group's own profile; a conversion and a balance that selects a system group are refused | 0.12.0 (#847) | #816 | `relocate_pool_kernel.rs` |
| Removing a tree leaf a transaction empties | Experimental; empty nodes leave recursively and an empty root node becomes one empty leaf; shared blocks remain refused | 0.12.0 (#549, #611, #613) | #444 | `emptied_leaf_kernel.rs`, `cow_write_oracle::a_write_emptying_the_checksum_trees_first_leaf_removes_it_and_the_checker_agrees`, `cow_write_oracle::truncating_the_only_checksummed_file_collapses_its_checksum_root` |
| A copy-on-write of a block a snapshot shares, whose children's references are items of their own | Supported: the new shared reference is filed as an item of its own too, once the extent has one or its record has no more room | 0.12.0 (#733) | | `subvol_snapshot_tall_kernel.rs` |
| A write through this crate into a snapshot whose tree is taller than one leaf, taken by this crate or by the kernel | Supported: the write copies the path it reaches, as the kernel's `update_ref_for_cow` does, whichever tree owns each block and whether or not it refers to its children by its address, and the source keeps its blocks and its bytes | 0.12.0 (#748) | #734 | `subvol_snapshot_tall_kernel.rs` |
| Non-root tree node split after a leaf split | Experimental | 0.12.0 (#594) | #514, #427 | `node_split_kernel::a_full_non_root_node_splits_into_a_parent_with_room` |
| New extents, tree blocks and chunks on a seed and its sprout | Experimental; allocations use only writable sprout members and preserve the seed | 0.12.0 (#629) | #625 | `seed_oracle.rs`, `balance::tests::needs_host::a_sprouted_pool_allocates_new_chunk_stripes_only_on_the_sprout` |
| Overwriting a seed-resident file in a sprouted filesystem | Experimental; the new data is written copy-on-write onto the sprout, the old seed extents are released from the sprout's accounting only, and the seed stays unchanged, checked by btrfs-progs and exact guest-kernel readback | 0.12.0 | #563 | `seed_oracle.rs` |
| Creating files, directories and symbolic links inside a subvolume other than the top level | Supported | 0.12.0 (#521) | #428 | `subvol_namespace_kernel.rs` |
| Hard links, unlink, rmdir and rename inside a subvolume other than the top level | Supported; cross-subvolume rename refused | 0.12.0 (#596) | #428 | `subvol_namespace_contract.rs`, `subvol_namespace_kernel.rs` |
| Truncate inside a subvolume other than the top level | Supported; snapshot-shared data is preserved | 0.12.0 (#597) | #519, #428 | `subvol_truncate_contract.rs`, `subvol_truncate_kernel.rs` |
| Unlinking the last name held in an `INODE_EXTREF` item, releasing the inode and its data | Supported | 0.12.0 (#570) | | `extref_namespace_kernel.rs` |
| A zoned volume | Refused by name before writing | 0.12.0 (#565) | #454, #270 | `zoned_oracle.rs` |
| Data without checksums whose copies differ, or cannot all be read, in a block group being moved | Refused before the first group moves, naming the file and the address; no copy is chosen, and bytes no file reads are not compared | 0.12.0 (#895) | #894 | `balance::copies_tests` |
| A growing copy-on-write write records its new gap as a hole item beside an existing trailing hole | Supported | 0.12.0 (#604, #766) | #526 | `cow_write_oracle.rs::a_growing_write_records_its_gap_beside_the_trailing_hole_as_the_kernel_does` |
| A growing copy-on-write write from a file ending partway through a hole, allocating that last sector | Supported | 0.12.0 (#766) | #526 | `cow_write_oracle.rs::a_growing_write_allocates_an_old_eof_sector_in_a_hole_as_the_kernel_does` |
| A growing copy-on-write write wholly past an item preallocated past the end with `fallocate --keep-size`, leaving the item preallocated | Supported | 0.12.0 (#766) | #526 | `cow_write_oracle.rs::a_growing_write_past_space_preallocated_past_the_end_leaves_it_preallocated` |
| A growing copy-on-write write into space preallocated past the end from an old end partway through a sector, off a sector inside the item, or from before the item running into it, with the items the kernel leaves on a volume with or without no-holes | Supported | 0.12.0 (#770) | #767 | `cow_write_oracle.rs::a_growing_write_into_kept_preallocation_off_a_sector_or_from_before_it_matches_the_kernel` |
| Copy-on-write writes whose keyed data reference is shifted above a taken hash key | Supported | 0.12.0 (#608) | #544, #608 | `cow_write_oracle.rs` |
| A growing copy-on-write write crossing a hole into kept preallocation from a dirty unencoded regular sector, preserving the kernel's extent windows on volumes with or without no-holes | Supported | 0.12.0 (#775) | #772 | `cow_write_oracle.rs::growing_writes_across_holes_and_past_preallocated_old_sectors_match_the_kernel`, `cow_write_oracle.rs::neighbouring_growing_crossing_writes_match_the_kernel` |
| A growing copy-on-write write past an old end partway through a preallocated sector left by shrinking truncate, zeroing that sector in place in the same transaction as the write | Supported | 0.12.0 (#775) | #773 | `cow_write_oracle.rs::growing_writes_across_holes_and_past_preallocated_old_sectors_match_the_kernel`, `cow_write_oracle.rs::a_growing_write_into_kept_preallocation_refuses_what_it_cannot_write` |
| A copy-on-write write within the file's size from an unrecorded hole into a preallocated item leaves the kernel's extent layout, kinds, reference counts and inode accounting on both hole representations | Supported | 0.12.0 (#823) | #774 | `cow_write_oracle.rs::a_write_within_size_from_a_hole_into_preallocation_matches_the_no_holes_kernel`, `cow_write_oracle.rs::a_write_within_size_from_a_hole_into_preallocation_matches_the_explicit_holes_kernel` |
| A copy-on-write write within the file's size from a hole over a whole preallocated item whose extent the file's other items name leaves the kernel's extent layout, kinds, reference counts and inode accounting on both hole representations | Supported | 0.12.0 (#829) | #779 | `cow_write_oracle.rs::a_write_within_size_from_a_hole_into_preallocation_over_a_shared_item_matches_the_no_holes_kernel`, `cow_write_oracle.rs::a_write_within_size_from_a_hole_into_preallocation_over_a_shared_item_matches_the_explicit_holes_kernel` |
| Replace an attached RAID1 or RAID5 member after a device-extent read fails | Supported | 0.12.0 (#974) | #816 | `device_replace_kernel.rs` |
| A filesystem sprouted from a seed, written through `mount_pool_rw` | Experimental; top-level writes and writes through a subvolume handle land on the sprout and leave the seed unchanged. btrfs-progs checks the pair, and the guest kernel reads back the top-level payload | 0.12.0 (#627, #629) | #628 | `seed_oracle.rs`, `seed_write_kernel.rs` |
| Two open handles of one volume (top level and subvolume) never commit over each other | Supported: the stale one refuses every write with ESTALE before it reads through its root tree | 0.12.0 (#599, #740) | #599, #715 | `capi_two_handle_commit_kernel.rs`, `stale_top_level_write_contract.rs` |

## Making a filesystem

| Feature | State | Since | Tracking | Checked by |
|---|---|---|---|---|
| `mkfs.btrfs`: one device, the standard formatter's defaults, node sizes 4 to 64 KiB, all four checksums, 128 MiB and up | Supported | 0.9.0 (#259) | | `cli_mkfs_kernel.rs` |
| Any other sector size or profile | Refused by name | 0.9.0 (#259) | | `cli_mkfs_kernel.rs` |

## Send streams

| Feature | State | Since | Tracking | Checked by |
|---|---|---|---|---|
| Send clone sources: a reflinked run sent as a `CLONE` of what the receiver already has | Supported | 0.12.0 (#273) | | `send_stream_kernel.rs` |
| Applying a stream to an image (receive) | Not supported | | #273 | |
| Reading a version 1 or 2 stream, every checksum verified | Supported | 0.12.0 (#273) | | `send_stream_kernel.rs` |
| Writing a full version-1 stream of a read-only subvolume | Supported | 0.12.0 (#273) | | `send_stream_kernel.rs` |
| Incremental send streams, written against a parent snapshot | Supported | 0.12.0 (#273) | | `send_stream_kernel.rs` |
| Version-2 send streams, with `FALLOCATE` and compressed extents passed through as `ENCODED_WRITE` | Supported | 0.12.0 (#273) | | `send_stream_kernel.rs` |

## Interfaces

| Feature | State | Since | Tracking | Checked by |
|---|---|---|---|---|
| C ABI: mount, read-write mount, volume info, stat, directory iterator, read, readlink, xattrs, in-place write | Supported | 0.3.0; writes 0.5.0 | | `capi.rs` |
| C ABI paths as bytes, not UTF-8 | Supported | 0.8.0 (#214) | | `capi.rs` |
| C ABI readlink contract shared with the family | Supported | 0.7.0 | | `readlink_kernel_oracle.rs` |
| C ABI and `fs.btrfs write` through the copy-on-write path | Supported | 0.12.0 (#274) | | `capi_write_kernel.rs`, `cli_write_kernel.rs` |
| `fs.btrfs` `ls`, `read`, `get`/`info` (`--features cli`) | Supported | 0.8.0 | | `cli_oracle.rs`, `tests/cli/test-read.sh` |
| `fs.btrfs write`: an existing `nodatacow` file, same length | Supported: in place where it has data, new extents past its end; `--atomic` replaces it with a new `nodatacow` file | 0.8.0; `--atomic` 0.12.0 (#900) | | `cli_write_kernel.rs`, `cli_write_atomic.rs` |
| `fs.btrfs mkdir` | Supported; `--parents` makes every missing directory on the way, refusing before anything is made | 0.12.0 (#262; `--parents` #414) | | `tests/cli/test-write.sh`, `cli_mkdir_kernel.rs` |
| `fs.btrfs set label` | Supported | 0.9.0 (#264) | | `cli_label_kernel.rs` |
| `rust-fs-btrfs doctor`, man pages, shell completions | Supported | 0.8.0; pages 0.8.1 | | `cli_dispatch.rs`, `cli_docs.rs` |
| C ABI: every read crosses into subvolumes | Supported | 0.12.0 (#271) | | `capi_subvol.rs` |
| C ABI: `fs_btrfs_mount_pool`, `fs_btrfs_open_subvolume` | Supported | 0.12.0 (#271) | | `capi_pool.rs` |
| C ABI mounting through a rust-fs-core device handle | Supported with rust-fs-core 0.7.0 | 0.12.0 (#973) | #975 | `semver (public API against crates.io)` |
| `fs.btrfs subvolume create`, `set-read-only`, `set-default` | Supported in a directory of the top-level subvolume; what the library refuses answers with exit 3 | 0.12.0 (#267) | | `cli_subvolume.rs` |
| `fs.btrfs subvolume delete` | Supported in a directory of the top-level subvolume; a missing name, one that is no subvolume or a missing parent answers with exit 4, what the library refuses with exit 3 | 0.12.0 (#267) | | `cli_subvolume.rs` |
| `fs.btrfs subvolume snapshot` | Supported into a directory of the top-level subvolume, `--read-only` as `-r`; a source that is no subvolume, a name already there or a missing parent answers with exit 4, what the library refuses with exit 3 | 0.12.0 (#267) | | `cli_subvolume.rs` |
| `fs.btrfs write --atomic`: replace a file by staging it and renaming it over the old one in one transaction | Partial: a NODATACOW file given bytes is refused | 0.12.0 (#901) | #900 | `src/cli/btrfs/atomic.rs`, `cli_write_atomic.rs` |
| `fs.btrfs export`: bounded single-file export with SHA-256, complete-file publication, explicit replacement and raw stdout, including subvolume and snapshot paths (`--features cli`) | Supported | 0.12.0 (#542) | #540 | `cli_export.rs`, `cli_export_kernel.rs` |
| `fs.btrfs export --recursive`: shared tree and metadata export | Supported: a directory tree through rust-fs-core's tree transfer, subvolumes and snapshots entered, each item reported; `--preserve=links,times` keeps hard links, symlink targets (never followed) and the stored access and modification times | 0.12.0 (#541) | | `cli_export_tree.rs`, `cli_export_tree_kernel.rs` |
| `fs.btrfs import`: a local file, stdin or with `--recursive` a local tree, staged, written in bounded chunks and published by one committed rename only when complete; `--replace` replaces in that transaction, `--verify` reads the staged file back first (`--features cli`) | Supported: the top-level subvolume; links, times and holes (`--preserve`) are refused | 0.12.0 (#431) | | `cli_import.rs`, `cli_import_kernel.rs` |
| `fs.btrfs ls --recursive`: byte-sorted iterative traversal across subvolumes and snapshots, finite depth and entry bounds, symlinks never followed, real-directory revisits marked, and partial output retained on failure (`--features cli`) | Supported | 0.12.0 (#468) | | `cli_ls_recursive_kernel.rs`, `tests/cli/test-ls-recursive.sh` |
| `fs.btrfs stat`: path identity, type, mode, owner, links, sizes, device numbers and all four times, including paths inside nested subvolumes (`--features cli`) | Supported | 0.12.0 (#412) | | `cli_stat_kernel.rs`, `tests/cli/test-stat.sh` |
| `fs.btrfs write --at BYTES PATH`: positioned writes | Not supported (`not implemented`, exit 3), refused before opening the target, including position zero | 0.12.0 (#499) | #415 | `cli_dispatch.rs`, `tests/cli/test-blocked.sh`, `cli_docs.rs` |
| `fs.btrfs xattr PATH [NAME]`: extended attribute inspection | Supported, with JSON or text listings and raw values to stdout or `-o FILE` | 0.12.0 (#501) | #416 | `cli_xattr.rs`, `cli_xattr_kernel.rs`, `tests/cli/test-xattr.sh` |
| rust-fs-core's three layers: VolumeAPI and OpenVolume, PrimitiveAPI with the salvage verbs, FileAPI (`layers::BtrfsVolume`) | Experimental | 0.12.0 (#805) | #795 | `layers_conformance.rs`, `layers_salvage_conformance.rs`, `layers_kernel_oracle.rs` |
| `fs.btrfs` reading verbs (`ls`, `ls -R`, `stat`, `read`, `export`) report a missing path as the `not_found` error kind, exit 1 (`--features cli`) | Supported | 0.12.0 (#677) | | `tests/cli/test-read.sh`, `tests/cli/test-stat.sh`, `tests/cli/test-ls-recursive.sh` |
| `fs.btrfs` namespace verbs (`rm`, `rmdir`, `mv`, `ln`, `mkdir`, `truncate`) refused by the volume's state (a directory that is not empty, a name already there, a missing target, a part of the path that is not a directory): exit 4, `refused`, as the CLI contract has it | Supported | 0.12.0 (#670) | #670 | `tests/cli/test-write.sh`, `cli_mkdir_kernel.rs` |
| Fixture images copied from the harness VM on macOS and Linux | Supported; byte-identical images retain sparse allocation where the host filesystem supports holes | 0.12.0 (#566) | | `tests/scripts/fixture-host-copy.sh` |
| `chore staticlib` packages the archive cargo built, wherever cargo's target directory is | Supported | 0.12.0 (#827) | #819 | `tests/scripts/test-staticlib-target-dir.sh` |
| `fs.btrfs` writable verbs and `fsck.btrfs` targets whose path is not UTF-8 | Supported: the exact path bytes name the image, not its lossy spelling | 0.13.0 (#985) | | `cli_output_source.rs` |
