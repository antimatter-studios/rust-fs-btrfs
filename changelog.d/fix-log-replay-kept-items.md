### Fixed

- **Log replay no longer leaves records of a removed inode behind.** When the
  log removed the last name of an inode that had an orphan item or fs-verity
  items, replay deleted the inode and left those items in the tree. Such a log
  is now refused with `Error::DirtyLog` before anything is written. The orphan
  check that was there looked the item up under the wrong key (#817).
