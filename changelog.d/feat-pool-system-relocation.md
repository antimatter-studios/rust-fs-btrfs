### Added

- **The system block group can be relocated (#816).**
  `Filesystem::relocate_block_group` and `relocate_block_group_off` copy
  the chunk tree into a new system chunk and update `sys_chunk_array` in
  every attached superblock, so `Filesystem::remove_device` now removes
  the member that holds the system group. Converting a system group's
  profile, and a balance that selects one, are still refused.
