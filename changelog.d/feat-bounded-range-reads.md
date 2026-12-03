### Changed

- Reading a byte range seeks directly to the file extents that can cover it and processes them one at a time, keeping extent metadata memory bounded even for heavily fragmented files.
