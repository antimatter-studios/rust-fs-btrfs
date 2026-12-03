# On-disk format support

Read and Write describe mount policy for volume features and operation
policy for file extents. Support is limited to the states exercised by the
cited fixtures. See [the feature inventory](features.md) for other features.

`tests/format_support_matrix.rs` checks the feature masks and verifies the
test references. A reference has the form `file.rs::name` and is relative
to `tests/` unless it starts with `src/`.

| Feature | Bit | Read | Write | Why | Evidence |
|---|---|---|---|---|---|
| extent-tree-v2 | `incompat::EXTENT_TREE_V2` | Refused by name | Refused by name | It restructures the extent tree the read path depends on; the guest kernel and btrfs-progs make it only in experimental builds | `incompat_feature_refusals.rs::an_extent_tree_v2_volume_is_refused_by_name` |
| remap-tree | `incompat::REMAP_TREE` | Refused by name | Refused by name | Block addresses resolve through a tree this driver does not read | `incompat_feature_refusals.rs::a_remap_tree_volume_is_refused_by_name` |
| raid-stripe-tree | `incompat::RAID_STRIPE_TREE` | Refused by name | Refused by name | Stripe placement requires interpreting the RAID stripe tree | `incompat_feature_refusals.rs::a_raid_stripe_tree_volume_is_refused_by_name` |
| encrypted extent | none | Refused for that file; other files read | Refused as a clone source | This driver decrypts nothing, and the stored bytes are not the file's | `encoded_extent_refused.rs::an_encrypted_file_extent_is_refused_by_name`, `encoded_extent_refused.rs::cloning_an_encrypted_file_extent_is_refused_by_name` |
| otherwise encoded extent | none | Refused for that file; other files read | Refused as a clone source | A non-zero `other_encoding` names a transformation this driver does not know | `encoded_extent_refused.rs::an_otherwise_encoded_file_extent_is_refused_by_name`, `encoded_extent_refused.rs::cloning_an_otherwise_encoded_file_extent_is_refused_by_name` |
| zoned | `incompat::ZONED` | Supported on a regular device with fixed superblocks; a zoned device's superblock log is refused by name | Refused by name | Writes need sequential zone allocation and zone reset | `zoned_oracle.rs::every_file_reads_what_the_kernel_wrote`, `zoned_oracle.rs::a_read_write_mount_refuses_zoned_mode_without_writing`, `zoned_oracle.rs::a_pool_write_mount_refuses_zoned_mode_without_writing`, `src/superblock.rs::a_zoned_superblock_log_is_refused_before_a_stale_fixed_copy` |
| block-group-tree | `compat_ro::BLOCK_GROUP_TREE` | Supported | Supported | Group items are read from and maintained in tree 11 | `block_group_tree_oracle.rs::the_block_groups_are_the_ones_btrfs_progs_lists`, `block_group_tree_oracle.rs::every_file_reads_what_the_kernel_wrote`, `block_group_tree_write_kernel.rs::create_overwrite_and_unlink_on_a_block_group_tree_are_clean_and_read_by_the_kernel`, `block_group_tree_write_kernel.rs::relocating_an_empty_group_keeps_its_items_in_the_block_group_tree` |
| verity | `compat_ro::VERITY` | Supported, each block checked against the file's Merkle tree; the packed 25-byte descriptor item is read | Supported around sealed files, which refuse data changes | A sealed file's data and verity items must stay as sealed | `verity_oracle.rs::each_sealed_file_measures_as_the_kernel_measures_it`, `verity_oracle.rs::a_tampered_block_is_refused_as_the_kernel_refuses_it`, `verity_oracle.rs::a_read_write_mount_is_refused_naming_fs_verity`, `verity_write_kernel.rs::unsealed_files_are_written_and_every_sealed_file_keeps_its_kernel_digest` |
| seed | none | Supported for a seed alone or a sprout with its seed; a sprout requires its seed | Refused by name on the seed alone; writes through a sprouted pool are experimental and land only on the sprout | Other filesystems depend on the seed's blocks staying unchanged | `super_flags_refusals.rs::a_seed_device_mounts_read_only_and_refuses_read_write`, `seed_oracle.rs::the_sprouted_filesystem_reads_every_file_across_seed_and_sprout`, `seed_oracle.rs::the_sprout_without_its_seed_is_refused`, `seed_oracle.rs::new_data_and_tree_blocks_land_only_on_the_sprout`, `seed_oracle.rs::a_subvolume_handle_on_the_sprouted_pool_keeps_writing_with_the_seed`, `seed_write_kernel.rs::the_kernel_reads_back_a_file_written_into_a_seed_and_sprout_pair` |
| quota groups | none | Supported; the quota tree's counts are not parsed | Refused by name | A write would leave the groups' referenced and exclusive counts wrong | `qgroup_kernel.rs::every_file_reads_what_the_kernel_wrote`, `qgroup_kernel.rs::a_read_write_mount_is_refused_naming_quotas` |
| simple quotas | `incompat::SIMPLE_QUOTA` | Supported, including extents with owner references | Refused by name | A write would allocate extents without their owner references | `simple_quota_oracle.rs::every_file_reads_what_mkfs_copied_in`, `simple_quota_oracle.rs::a_read_write_mount_is_refused_naming_simple_quotas`, `kernel_new/simple_quota_owner_kernel.rs::every_file_reads_what_the_kernel_wrote`, `kernel_new/simple_quota_owner_kernel.rs::fsck_finds_the_volume_clean_as_btrfs_check_does`, `kernel_new/simple_quota_owner_kernel.rs::a_read_write_mount_is_refused_naming_simple_quotas` |
| space cache v1 | none | Supported; fsck validates extent references including cache-file extents | Supported for file changes; the commit leaves `cache_generation` stale so the kernel discards and rebuilds the cache; block-group relocation requires a free-space tree | The driver uses the extent tree for allocation and leaves cache contents to the kernel | `space_cache_v1_kernel.rs::fsck_finds_the_volume_clean_as_btrfs_check_does`, `space_cache_v1_kernel.rs::a_write_leaves_the_cache_for_the_kernel_to_rebuild`, `space_cache_v1_kernel.rs::relocating_a_data_group_is_refused_without_committing` |

## What the evidence does not cover

- extent-tree-v2, remap-tree and raid-stripe-tree: no producer here makes
  such a volume. Each test sets the bit on a volume btrfs-progs made, which
  shows the refusal at the superblock and nothing about the feature's trees.
- Encrypted and otherwise encoded extents: no producer here writes one. Each
  test sets the field in an extent item and restamps the leaf. Cloning is the
  one write path tested; the other write paths on such an extent are not.
- Btrfs compressed receive (`btrfs receive --compressed-data`) uses the
  ordinary compression field and leaves the encryption and other-encoding
  fields clear. `tests/encoded_write_oracle.rs` checks the native compression
  record and reads the received files against the kernel's manifest.
- Zoned: the superblock log case is a unit test over a superblock built by
  the test, not a real zoned device.
- Verity: `a_read_write_mount_is_refused_naming_fs_verity` keeps the name of
  an earlier regression. The volume now mounts read-write, and the test shows
  each sealed file refusing a change.
- Simple quotas: `mkfs.btrfs --rootdir` produced zero owner references in
  [the earlier fixture run](https://github.com/antimatter-studios/rust-fs-btrfs/actions/runs/37619450394).
  The Debian 13 recipe checks Linux and btrfs-progs 6.7 or later and requires
  at least three inline type-172 `extent owner root` lines from kernel-written
  files. The full merge-queue job in #839 passed the payload, readonly-check
  agreement and write-refusal cases. [Debian 13 CI job](https://github.com/antimatter-studios/rust-fs-btrfs/actions/runs/45916931583/job/140238613249)
- Space cache v1: the invalidation is judged by the guest kernel and
  `btrfs check`. Nothing here validates a cache's contents, because the
  driver never reads one.
