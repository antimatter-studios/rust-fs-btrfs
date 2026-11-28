## Writing

| A system block group relocated (`relocate_block_group`, `relocate_block_group_off`, `remove_device`): the chunk tree copied into the new group, and every attached superblock's `sys_chunk_array` naming it | Supported for single, DUP, RAID1, RAID1C3 and RAID1C4, in the group's own profile; a conversion and a balance that selects a system group are refused | Unreleased (#847) | #816 | `relocate_pool_kernel.rs` |
