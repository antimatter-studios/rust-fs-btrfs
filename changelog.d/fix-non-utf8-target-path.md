### Fixed

- `fs.btrfs` writable verbs and `fsck.btrfs` open a target by its exact path bytes, so a non-UTF-8 image name is neither missed nor replaced by its printable spelling.
