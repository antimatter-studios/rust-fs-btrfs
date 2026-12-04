### Fixed

- **A trim never discards data that a damaged free-space tree calls free.**
  The extent tree must call the space free as well, or nothing is discarded.
- **An extent whose record is lost is not given out on a volume with a free-space tree.**
  Space that the free-space tree calls in use is refused, where it was written over.
- **An extent that runs past its block group is not given out.** The next
  block group gave out the bytes it holds.
- **A tree block in use without a record is not written over.**
- **An extent of another file is never written in place**, whatever a
  damaged extent item of this file says.
- **An extent recorded over another extent or a tree block is never written
  in place.**
- **Data goes to preallocated space only once the whole change is planned.**
  A refused write, punch or preallocation left changed bytes behind.
- **A file that ends inside a sector is grown in one commit**, where a stop
  between two left it at the sector's end.
- **`mkfs` does not take a device it cannot read for an empty one**, and finds
  a volume that has only its second superblock left.
- **`fs.btrfs mkdir --parents` that cannot make every directory changes
  nothing.** It made some of them and removed them again.

### Known limitations

- On a volume without a free-space tree, `refuse_cached_in_use` in
  `src/block_group.rs` returns `Ok`, so the allocator can still reuse an
  extent whose record is lost. The probe overwrote a 64 KiB file.
- For #865, a write across preallocated space that is refused partway leaves
  the volume naming its old state, but bytes in free space, or in the
  preallocated extent, may differ. On a pool it can still commit half.
