### Added

- **A nodatacow file can be given new data (#900).** `Filesystem::write` on a
  `chattr +C` file used to refuse any write that grew it, or landed in a hole
  or a preallocated range, so a new file in a nodatacow directory could never
  hold data. Such a write now allocates new extents in one transaction, with
  no checksums and no compression, as the kernel does when nocow writeback
  has no extent to write over. Later writes to those extents go in place.
  Writes inside extents the file already has still go in place, with the same
  refusals as before.
- **`fs.btrfs write --atomic` replaces a nodatacow file (#900).** It used to
  exit 3 for a `chattr +C` file given any bytes, because the new file it
  stages in the same directory could not be filled. The replacement is now
  written into new extents and keeps the NODATACOW flag.
