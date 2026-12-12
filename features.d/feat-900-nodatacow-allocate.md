## Writing

| Overwrite in place, `nodatacow` files | Supported; growing one, or writing a hole or preallocation, allocates new extents with no checksums | 0.5.0; new extents Unreleased (#900) | | `write_oracle.rs`, `write.rs` unit tests |

## Interfaces

| `fs.btrfs write`: an existing `nodatacow` file, same length | Supported: in place where it has data, new extents past its end; `--atomic` replaces it with a new `nodatacow` file | 0.8.0; `--atomic` Unreleased (#900) | | `cli_write_kernel.rs`, `cli_write_atomic.rs` |
