### Fixed

- **A trim never discards data that a damaged free-space tree calls free.**
  The extent tree must call the space free as well, or nothing is discarded.
- **An extent whose record is lost is not given out.** Space that the
  free-space tree calls in use is refused, where it was written over.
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
