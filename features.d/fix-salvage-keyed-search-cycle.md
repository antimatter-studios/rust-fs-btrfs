## Reading

| Salvage: keyed tree searches report cyclic or over-deep child pointers, continue into readable siblings, and end an affected file as unreadable | Supported | Unreleased (#888) | #812 | `a_cyclic_child_is_reported_and_the_readable_sibling_survives` in `src/salvage/search.rs`; `a_cyclic_extent_path_ends_as_unreadable`, `an_over_deep_extent_path_ends_as_unreadable` in `src/layers.rs` |
