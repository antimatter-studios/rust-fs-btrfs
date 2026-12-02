### Fixed

- **The superblock's used count is right after a hole is punched over a partly written reservation.** An extent several items named was taken off it once for each. `btrfs check` reported the count as wrong.
