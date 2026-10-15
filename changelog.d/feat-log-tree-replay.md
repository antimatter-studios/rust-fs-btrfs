### Added

- An inode-only log recovery candidate replaces metadata of existing empty regular files in the top-level subvolume and clears the log in the same transaction; kernel CI validation is pending in PR #364.
