### Added

- **`fs.btrfs write --atomic` replaces a file in one transaction, or refuses (#899).**
  The new contents are staged beside PATH as `.fs-btrfs-write-PID.partial`,
  with the file's mode, owner and extended attributes, and renamed over it
  in one committed transaction, so a crash leaves PATH holding exactly the
  old contents or the new ones, at any length. A file with several names,
  a file whose inode flags a new file in its directory would not take, a
  NODATACOW file given any bytes (#900) and `--at` are refused with exit 3
  before the image is opened for writing. Plain `write` is unchanged, and
  its help and the README now say that a NODATACOW file overwritten in
  place can be left half written by a crash.
