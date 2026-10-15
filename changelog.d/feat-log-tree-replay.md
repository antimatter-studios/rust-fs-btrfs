### Added

- An inode-only log recovery candidate replaces metadata of existing empty regular files in the top-level subvolume and clears the log in the same transaction; kernel CI validation is pending in PR #364.

### Fixed

- A test tier whose harness halt leaves the VM running retries the teardown, then destroys the VM, and fails only when the VM is still not confirmed stopped.
