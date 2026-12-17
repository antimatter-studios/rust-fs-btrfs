### Changed

- **Breaking:** the C ABI (`capi`, and rust-fs-core's `ffi` beneath it) is built only under the new `ffi` feature. A consumer of the static library or the `fs_btrfs_*` functions now asks for `features = ["ffi"]`; a Rust crate that depends on this one no longer compiles a second copy of core's `#[no_mangle]` symbols.
