### Fixed

- Btrfs salvage locates damaged tree blocks using a copy on the source device. It reports an unknown physical location, represented by an extent of length zero, when a block has no mapping or all its copies are on other devices.
