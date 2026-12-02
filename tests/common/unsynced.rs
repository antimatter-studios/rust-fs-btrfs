//! A volume file whose flushes are counted, checked and answered with nothing.
//!
//! The driver ends every commit with a flush, as it must, and a real `fdatasync`
//! for each one is most of the cost of a test that makes dozens of commits on a
//! runner whose disk is slow to sync. A test that only needs the finished
//! volume, which the guest reads through the host's page cache, opens it with
//! [`UnsyncedFile`]: the driver is seen asking, a write that no later flush
//! request follows fails the test, and the one real flush happens when the last
//! handle goes, which is before any test reads the image back for the guest or
//! for a tool. Tests about flush counts, their order, crashes or durability use
//! devices of their own (`commit_order`, `crash_consistency`, `superblock_mirrors`).

use fs_core::{BlockDevice, BlockRead, FileDevice};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct UnsyncedFile {
    file: FileDevice,
    writes_since_flush: AtomicU64,
    requested: AtomicU64,
    flush_at_end: bool,
}

impl UnsyncedFile {
    pub fn open_rw(path: &Path) -> Self {
        Self {
            file: FileDevice::open_rw(path).expect("open read-write"),
            writes_since_flush: AtomicU64::new(0),
            requested: AtomicU64::new(0),
            flush_at_end: true,
        }
    }

    /// For a file only this machine's processes read, through the page cache:
    /// it needs no flush at all, so not even the last one is made. Every
    /// write must still be followed by a flush request.
    #[allow(dead_code)]
    pub fn open_scratch(path: &Path) -> Self {
        let mut device = Self::open_rw(path);
        device.flush_at_end = false;
        device
    }

    /// How many flushes the driver has asked for.
    #[allow(dead_code)]
    pub fn requested(&self) -> u64 {
        self.requested.load(Ordering::Relaxed)
    }
}

impl BlockRead for UnsyncedFile {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
        self.file.read_at(offset, buf)
    }

    fn size_bytes(&self) -> u64 {
        self.file.size_bytes()
    }
}

impl BlockDevice for UnsyncedFile {
    fn write_at(&self, offset: u64, buf: &[u8]) -> fs_core::Result<()> {
        self.writes_since_flush.fetch_add(1, Ordering::Relaxed);
        self.file.write_at(offset, buf)
    }

    fn flush(&self) -> fs_core::Result<()> {
        self.requested.fetch_add(1, Ordering::Relaxed);
        self.writes_since_flush.store(0, Ordering::Relaxed);
        Ok(())
    }

    fn is_writable(&self) -> bool {
        true
    }

    fn set_len(&self, new_len: u64) -> fs_core::Result<()> {
        self.file.set_len(new_len)
    }

    fn can_grow(&self) -> bool {
        self.file.can_grow()
    }
}

impl Drop for UnsyncedFile {
    fn drop(&mut self) {
        // The one real flush, whatever happened above.
        let flushed = if self.flush_at_end {
            self.file.flush()
        } else {
            Ok(())
        };
        if std::thread::panicking() {
            return;
        }
        flushed.expect("the one real flush");
        let unflushed = self.writes_since_flush.load(Ordering::Relaxed);
        assert_eq!(
            unflushed, 0,
            "{unflushed} writes were never followed by a flush request: the driver left a commit unsynced"
        );
    }
}
