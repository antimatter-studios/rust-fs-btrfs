### Added

- **`layers::strict_read_source` runs the strict API over a source where it is.** It takes an owned handle (`Arc<dyn BlockRead>`), mounts it through the validating mount, and reads every directory and file the volume presents, a block at a time. An image of any size costs no more memory than the mount's cache.

### Deprecated

- **`layers::strict_read_all`.** A borrowed source cannot be mounted where it is, so it copies the whole source into memory first. Use `layers::strict_read_source` instead. It stays, accepting and rejecting the same volumes, for one release.
