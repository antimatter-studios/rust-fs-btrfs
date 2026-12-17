//! Integration tests share one binary. Keep each suite in its own module
//! so tier filters and CI floors can still identify it by name.

#[cfg(feature = "cli")]
#[path = "common/atomic_cuts.rs"]
mod atomic_cuts;
mod cli_support;
#[path = "common/fixture_magic.rs"]
mod fixture_magic;
#[path = "common/saves.rs"]
mod saves;
#[path = "common/unsynced.rs"]
mod unsynced;

// `fs.btrfs write --atomic` as the tool builds it, so its crash cuts can
// reach the device it writes through (a bin target's own tests are run by
// no tier). The files are the tool's, not copies.
#[cfg(feature = "cli")]
#[allow(dead_code)]
#[path = "../src/cli/btrfs"]
mod cli_btrfs {
    pub mod atomic;
    pub mod device;
    pub mod errors;
}

// Retain source paths used by the test-contract and fixture guards.
#[path = "."]
mod suite {
    mod acl_oracle;
    mod attrs_kernel;
    mod backup_ring;
    mod block_group_extents_kernel;
    mod block_group_tree_oracle;
    mod block_group_tree_write_kernel;
    mod block_group_used;
    mod bootstrap_chain;
    mod btree_oracle;
    mod capi;
    mod capi_balance;
    mod capi_balance_kernel;
    mod capi_defrag;
    mod capi_pool;
    mod capi_subvol;
    mod capi_subvol_create_kernel;
    mod capi_subvol_fallocate_contract;
    mod capi_subvol_snapshot_kernel;
    mod capi_subvol_write_contract;
    mod capi_subvol_write_kernel;
    mod capi_two_handle_commit_kernel;
    mod capi_write_kernel;
    mod chore_manifest;
    mod chunk_tree_items;
    mod ci_profile;
    mod cli_balance;
    mod cli_balance_kernel;
    mod cli_defrag;
    mod cli_defrag_kernel;
    mod cli_dispatch;
    mod cli_docs;
    mod cli_export;
    mod cli_export_kernel;
    mod cli_export_tree;
    mod cli_export_tree_kernel;
    mod cli_fsck_oracle;
    mod cli_import;
    mod cli_import_kernel;
    mod cli_label_kernel;
    mod cli_ls_recursive_kernel;
    mod cli_mkdir_kernel;
    mod cli_mkdir_parents_refused;
    mod cli_mkfs_kernel;
    mod cli_oracle;
    mod cli_output_source;
    mod cli_preserve_kernel;
    mod cli_resize_kernel;
    mod cli_stat_kernel;
    mod cli_subvolume;
    mod cli_write_atomic;
    #[cfg(feature = "cli")]
    mod cli_write_atomic_check;
    #[cfg(feature = "cli")]
    mod cli_write_atomic_cuts;
    mod cli_write_kernel;
    mod cli_xattr;
    mod cli_xattr_kernel;
    mod clone_kernel;
    mod commit_order;
    mod compat_ro_write_refusal;
    mod compress_write_kernel;
    mod compressed_extent_window;
    mod compressed_short_decode;
    mod compression_oracle;
    mod cow_write_oracle;
    mod crash_consistency;
    mod csum_oracle;
    mod csum_width_populated;
    mod dedupe_kernel;
    mod defrag_kernel;
    mod device_add_kernel;
    mod device_remove_kernel;
    mod device_replace_kernel;
    mod docs_describe_the_code;
    mod dup_data_writes;
    mod dup_mirror_fallback;
    mod emptied_leaf_kernel;
    mod encoded_extent_refused;
    mod encoded_write_oracle;
    mod evidence_paths;
    mod extent_record_missing;
    mod extent_window_read;
    mod extent_window_write;
    mod extent_write_oracle;
    mod extref_namespace_kernel;
    mod fallocate_edges_kernel;
    mod fallocate_kernel;
    mod fallocate_partial_sector;
    mod ffi_is_opt_in;
    mod fixture_magic_validation;
    mod fixtures_present;
    mod format_support_matrix;
    mod free_space_oracle;
    mod free_space_straddle;
    mod fs_oracle;
    mod fstree_oracle;
    mod full_backref_move;
    mod getxattr_byte_names;
    mod guest_scripts_drain_pipes;
    mod hard_link_extref;
    mod incompat_feature_refusals;
    mod kernel_oracle_forgets_scans;
    mod kernel_readback;
    mod layers_conformance;
    mod layers_kernel_oracle;
    mod layers_salvage_conformance;
    mod leaf_edit_oracle;
    mod leaf_split;
    mod leaf_split_oracle;
    mod link_extref_kernel;
    mod log_replay_kept_items;
    mod log_replay_removed_extref;
    mod log_tree_kernel;
    mod lookup_by_name_key;
    mod namespace_kernel;
    mod node_split_kernel;
    mod node_write_oracle;
    mod oracle_encoding;
    mod oracle_streams;
    mod oracle_vm_fixtures;
    mod pool_degraded;
    mod pool_oracle;
    mod pool_write_kernel;
    mod prealloc_extent_write;
    mod qgroup_kernel;
    mod raid56_oracle;
    mod raid56_write_kernel;
    mod read_file_huge_size;
    mod read_path_cost;
    mod readlink_kernel_oracle;
    mod release_attestation;
    mod relocate_convert_dup_kernel;
    mod relocate_convert_single_kernel;
    mod relocate_data_batches_kernel;
    mod relocate_data_group_kernel;
    mod relocate_empty_group_kernel;
    mod relocate_metadata_convert;
    mod relocate_metadata_group_kernel;
    mod relocate_pool_kernel;
    mod relocate_prealloc_nodatasum_kernel;
    mod relocate_shared_data_kernel;
    mod relocate_shared_snapshot_data_kernel;
    mod rename_kernel;
    mod render_plan;
    mod resize_kernel;
    mod rm_many_extents_kernel;
    mod salvage_data_oracle;
    mod salvage_files_oracle;
    mod salvage_roots_oracle;
    mod salvage_superblock_oracle;
    mod salvage_tree_oracle;
    mod salvage_truncated_oracle;
    mod scrub_oracle;
    mod scrub_parity_oracle;
    mod scrub_repair_kernel;
    mod seed_oracle;
    mod seed_pool_registry_kernel;
    mod seed_write_kernel;
    mod send_stream_kernel;
    mod shared_tree_block_release;
    mod simple_quota_oracle;
    mod snapshot_shared_write;
    mod space_cache_v1_kernel;
    mod sparse_image_copy;
    mod split_oracle;
    mod stale_top_level_write_contract;
    mod subvol_cow_write_kernel;
    mod subvol_create_kernel;
    mod subvol_default_kernel;
    mod subvol_delete_contract;
    mod subvol_delete_kernel;
    mod subvol_namespace_contract;
    mod subvol_namespace_kernel;
    mod subvol_oracle;
    mod subvol_readonly_kernel;
    mod subvol_snapshot_contract;
    mod subvol_snapshot_kernel;
    mod subvol_snapshot_tall_kernel;
    mod subvol_truncate_contract;
    mod subvol_truncate_kernel;
    mod subvolume_write_tree;
    mod super_flags_refusals;
    mod super_write_oracle;
    mod superblock_mirrors;
    mod test_contract;
    mod transaction_oracle;
    mod transaction_plan;
    mod tree_write_oracle;
    mod trim_oracle;
    mod truncate_kernel;
    mod used_count;
    mod verity_oracle;
    mod verity_write_kernel;
    mod write_oracle;
    mod xattr_oracle;
    mod zoned_oracle;
}
