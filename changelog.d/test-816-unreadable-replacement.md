### Fixed

- Replacing a RAID1 or RAID5 member after a device-extent read failure rebuilds it from the surviving members and verifies the rebuilt pool before wiping the source superblocks.
