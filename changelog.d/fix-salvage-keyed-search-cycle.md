### Fixed

- Btrfs salvage reports tree pointers that loop or go too deep, and continues searching readable sibling branches. A file whose extents may be missing because of one ends as unreadable instead of complete.
