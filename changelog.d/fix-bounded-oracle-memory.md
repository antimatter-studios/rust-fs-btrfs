### Fixed
- Btrfs kernel oracles keep bounded excerpts of checker reports and still detect skipped passes anywhere in the report.
- The fuzz corpus builder extracts metadata one block at a time from the source image.
- Dirty-log fixtures attest native dump records incrementally and print a bounded excerpt on failure.
