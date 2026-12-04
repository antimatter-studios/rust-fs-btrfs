### Fixed

- **Moving a block group no longer loses the good copy of data without checksums.** A balance, a conversion and the removal of a device took the first copy of such data as it was, and an out-of-date first copy replaced the good one. Every copy is now read before the first group moves, and again while copying. If the copies differ or one cannot be read, the move is refused with the file and the address, and nothing is written. If that happens later, during the copying, the groups and batches already moved stay moved, and the rest stays in its old group.
