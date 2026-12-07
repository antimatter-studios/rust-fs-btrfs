### Added

- **A member of a RAID10, RAID5 or RAID6 pool can be removed (#816).**
  `Filesystem::remove_device` relocates each RAID10, RAID5 and RAID6 group
  on the device into a new group of the same profile, striped over as many
  of the other members as have room (an even number, at least four, for
  RAID10; at least two for RAID5 and three for RAID6), with RAID5/6 parity
  written for every full stripe. Balance and `relocate_block_group` move
  these groups too. RAID0 groups are still refused.
