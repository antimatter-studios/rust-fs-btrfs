### Fixed

- **A write across preallocation commits as one transaction (#641).** A write
  spanning a regular extent and a preallocated one, or running from
  preallocation past it or past the end of the file, was committed in two
  parts, and a crash between them left the file holding half of the write.
  The parts now publish one superblock together, as the kernel's one
  transaction does: cut anywhere, the file holds all of the old data or all
  of the new. What the first part frees is not reused by the second until
  the write is published.
