### Changed

- **Reading part of a file visits only the extents it needs.** The read seeks
  to the range and takes its extents one at a time, so memory and work no
  longer grow with the number of extents in the file.
- **A range read checks less of the file's metadata.** It checks the extent
  items in the range, the two before it, and the tree blocks that lead to
  them. Damage elsewhere in the file, such as an unreadable or out-of-order
  leaf, no longer makes it fail. An extent three or more items back that
  wrongly runs into the range is not seen. Reading the whole file in one call
  still checks every extent that starts before the end of the file. Extents
  past the end, such as preallocated space, may go unread.

### Fixed

- **Overlapping file extents are refused.** A read that visits two
  neighbouring extents where the second starts before the first ends now
  fails instead of choosing one of them.
