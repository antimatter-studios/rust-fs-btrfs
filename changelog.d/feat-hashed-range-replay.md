### Added

- **A log a kernel before 5.17 left after a directory `fsync` is replayed.**
  Such a log names the directory's entries by name hash (`DIR_LOG_ITEM`) as well
  as by index, and a read-write mount refused it. It is now replayed as Linux
  5.10 replays it, checked against 5.10's own replay of the same volume. A
  hashed range that does not match its index range is still refused before
  anything is written.
