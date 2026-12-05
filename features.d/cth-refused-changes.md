## Writing

| A refused change leaves the volume as it was | Supported: create, rename, link, remove, write, truncate, punch, preallocate, clone, attributes, subvolume changes and `mkdir --parents`; `import` is not covered | Unreleased (#898) | | `refused_change_tests.rs`, `cli_mkdir_parents_refused.rs` |
| A write or trim to space that a damaged volume's records disagree about | Refused on a volume with a free-space tree | Unreleased (#898) | | `refused_change_tests.rs` |
