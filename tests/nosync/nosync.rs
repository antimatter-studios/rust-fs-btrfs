//! Calls that force data to the disk, answered without doing it. TEST-ONLY.
//!
//! Loaded into a test program, and so into the programs it starts, by `run.sh` beside
//! this file. A test's files are gone in seconds, and a forced save writes them to the
//! disk anyway. What a test reads back through the operating system's cache is the same
//! either way. Only a power cut tells the two apart, so a test about one must not use
//! this.
//!
//! Nothing here is about btrfs: the file and `run.sh` work for any Rust repository.

use std::ffi::{c_int, c_uint, c_void};

extern "C" {
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
}

/// 0 for an open descriptor; -1, with `errno` set, for one that is not.
fn open(fd: c_int) -> c_int {
    const F_GETFD: c_int = 1;
    // SAFETY: F_GETFD only reads the descriptor's flags.
    unsafe { fcntl(fd, F_GETFD) }.min(0)
}

#[no_mangle]
pub extern "C" fn fsync(fd: c_int) -> c_int {
    open(fd)
}

#[no_mangle]
pub extern "C" fn fdatasync(fd: c_int) -> c_int {
    open(fd)
}

#[no_mangle]
pub extern "C" fn syncfs(fd: c_int) -> c_int {
    open(fd)
}

#[no_mangle]
pub extern "C" fn sync() {}

#[no_mangle]
pub extern "C" fn sync_file_range(fd: c_int, _: i64, _: i64, _: c_uint) -> c_int {
    open(fd)
}

#[no_mangle]
pub extern "C" fn msync(_: *mut c_void, _: usize, _: c_int) -> c_int {
    0
}
