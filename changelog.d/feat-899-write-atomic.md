### Added

- **`fs.btrfs write --atomic` replaces a file in one transaction, or refuses (#899).**
  The new contents are staged beside PATH as
  `.fs-btrfs-write-PID-RANDOM.partial`, created 0600 without set-id bits
  and given the file's extended attributes and mode only once its contents
  are in, then renamed over PATH in one committed transaction, so a crash
  leaves PATH holding exactly the old contents or the new ones, at any
  length. The replacement keeps the old mode, owner and extended
  attributes, and its times are new. A file with several names, a file
  whose inode flags a new file in its directory would not take, a
  NODATACOW file given any bytes (#900) and `--at` are refused with exit 3
  before the image is opened for writing. Plain `write` is unchanged, and
  its help and the README now say that a NODATACOW file overwritten in
  place can be left half written by a crash.
