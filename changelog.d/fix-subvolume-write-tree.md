### Fixed

- **A write through a subvolume's handle goes to that subvolume whole.** One made in two commits, at the edge of reserved space, put its second part in the top level's file of the same inode number, and said it had succeeded.
