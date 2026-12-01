//! One call that this driver writes as several commits, published as one
//! transaction (#641).
//!
//! Some writes are planned in parts: a write spanning a regular extent and
//! a preallocated one takes one path for each side (#638), and each part
//! commits on the state the one before it left. Each commit on its own is
//! consistent, but a crash between two of them leaves the file holding
//! part of the write, which the kernel, writing the whole call in one
//! transaction, never shows.
//!
//! [`Filesystem::in_one_transaction`] runs such a call with the device's
//! superblock copies held back: every part writes its tree blocks and data
//! to the device as before, and its superblocks go to memory, where the
//! next part's mount reads them. Only when the whole call has succeeded
//! are the last part's superblocks written, after a flush, so the device
//! names either the state before the call or the state after it. A call
//! that fails leaves the device naming the state before it, and the blocks
//! the parts wrote are ones nothing points at.
//!
//! What makes that safe is that no part may write over anything the
//! published state still uses. A part releases extents and tree blocks the
//! state before the call holds, and the next part's mount reads them as
//! free; they are pinned (see `Filesystem::pinned`) for as long as the call
//! lasts, as the kernel pins what a running transaction frees.
//!
//! A pool is written as it was, part by part: its superblocks are on
//! several devices, and holding them back is not implemented there.

use crate::block_group::FreeExtent;
use crate::error::Result;
use crate::fs::Filesystem;
use crate::super_write::SUPERBLOCK_SIZE;
use crate::superblock::SUPER_OFFSETS;
use fs_core::{BlockDevice, BlockRead};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// A device whose superblock copies are written to memory and read back
/// from there, until [`StagedDevice::publish`] writes them.
pub(crate) struct StagedDevice {
    inner: Arc<dyn BlockDevice>,
    supers: Mutex<BTreeMap<u64, Vec<u8>>>,
}

impl StagedDevice {
    fn new(inner: Arc<dyn BlockDevice>) -> Self {
        StagedDevice {
            inner,
            supers: Mutex::new(BTreeMap::new()),
        }
    }

    fn is_superblock_copy(offset: u64, len: usize) -> bool {
        len == SUPERBLOCK_SIZE && SUPER_OFFSETS.contains(&offset)
    }

    /// Write the held superblock copies, in address order, between two
    /// flushes: the first puts every part's blocks on the device before
    /// anything names them, the second is the commit point.
    fn publish(&self) -> Result<()> {
        let supers = std::mem::take(&mut *self.supers.lock().unwrap_or_else(|e| e.into_inner()));
        if supers.is_empty() {
            return Ok(());
        }
        self.inner.flush()?;
        for (offset, bytes) in &supers {
            self.inner.write_at(*offset, bytes)?;
        }
        self.inner.flush()?;
        Ok(())
    }
}

impl BlockRead for StagedDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
        self.inner.read_at(offset, buf)?;
        let end = offset.saturating_add(buf.len() as u64);
        for (at, bytes) in self.supers.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            let (from, to) = ((*at).max(offset), (at + bytes.len() as u64).min(end));
            if from < to {
                buf[(from - offset) as usize..(to - offset) as usize]
                    .copy_from_slice(&bytes[(from - at) as usize..(to - at) as usize]);
            }
        }
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        self.inner.size_bytes()
    }
}

impl BlockDevice for StagedDevice {
    fn write_at(&self, offset: u64, buf: &[u8]) -> fs_core::Result<()> {
        if Self::is_superblock_copy(offset, buf.len()) {
            self.supers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(offset, buf.to_vec());
            return Ok(());
        }
        self.inner.write_at(offset, buf)
    }

    fn flush(&self) -> fs_core::Result<()> {
        self.inner.flush()
    }

    fn is_writable(&self) -> bool {
        self.inner.is_writable()
    }
}

/// A call [`Filesystem::in_one_transaction`] is running: what was
/// allocated when it began.
#[derive(Clone)]
pub(crate) struct Staging {
    /// Every run the extent tree recorded as allocated before the call,
    /// sorted: what the published state may still use.
    before: Arc<Vec<FreeExtent>>,
}

impl Filesystem {
    /// Run `call`, which may commit several times, so that the device
    /// publishes one transaction for all of it: as the module says.
    ///
    /// Inside a call already running this way, and on a pool, `call` runs
    /// as it is.
    pub(crate) fn in_one_transaction<R>(
        &mut self,
        call: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        if self.staging.is_some() || !self.writable_pool.is_empty() {
            return call(self);
        }
        let Some(real) = self.writable.clone() else {
            return call(self);
        };
        let before = Arc::new(self.allocated_runs()?);
        let device = Arc::new(StagedDevice::new(Arc::clone(&real)));
        self.writable = Some(Arc::clone(&device) as Arc<dyn BlockDevice>);
        self.staging = Some(Staging { before });
        let result = self.remount_rw().and_then(|mut staged| {
            let result = call(&mut staged);
            *self = staged;
            result
        });
        let published = match &result {
            Ok(_) => device.publish(),
            Err(_) => Ok(()),
        };
        // The real device again, naming what was published: everything
        // on a success, and on a failure the state before the call.
        self.staging = None;
        self.pinned.clear();
        self.writable = Some(real);
        *self = self.remount_rw()?;
        published?;
        result
    }

    /// For a mount [`Filesystem::remount_rw`] makes during such a call:
    /// the staging carried over, and everything the state before the call
    /// had allocated and this one does not pinned.
    pub(crate) fn carry_staging(&self, into: &mut Filesystem) -> Result<()> {
        let Some(staging) = &self.staging else {
            return Ok(());
        };
        let now = into.allocated_runs()?;
        into.pinned = released_runs(&staging.before, &now);
        into.staging = Some(staging.clone());
        Ok(())
    }

    /// Every allocated run the extent tree records, sorted.
    fn allocated_runs(&self) -> Result<Vec<FreeExtent>> {
        let groups = self.block_groups()?;
        let mut runs: Vec<FreeExtent> = self
            .allocated_by_group(&groups)?
            .into_iter()
            .flatten()
            .collect();
        runs.sort_by_key(|r| r.start);
        Ok(runs)
    }
}

/// The parts of `before` that nothing in `now` covers, as `(start, len)`.
/// Both are sorted by start.
fn released_runs(before: &[FreeExtent], now: &[FreeExtent]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut j = 0;
    for run in before {
        let mut pos = run.start;
        let end = run.end();
        while j < now.len() && now[j].end() <= pos {
            j += 1;
        }
        let mut k = j;
        while pos < end {
            match now.get(k) {
                Some(n) if n.start < end => {
                    if n.start > pos {
                        out.push((pos, n.start - pos));
                    }
                    pos = pos.max(n.end());
                    k += 1;
                }
                _ => {
                    out.push((pos, end - pos));
                    pos = end;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(list: &[(u64, u64)]) -> Vec<FreeExtent> {
        list.iter()
            .map(|&(start, len)| FreeExtent { start, len })
            .collect()
    }

    #[test]
    fn what_was_allocated_and_is_no_longer_is_released() {
        let before = runs(&[(0, 100), (200, 50), (300, 10)]);
        let now = runs(&[(0, 40), (60, 20), (200, 50), (400, 10)]);
        assert_eq!(
            released_runs(&before, &now),
            vec![(40, 20), (80, 20), (300, 10)]
        );
    }

    #[test]
    fn nothing_is_released_when_everything_is_still_allocated() {
        let before = runs(&[(10, 10), (30, 10)]);
        let now = runs(&[(0, 100)]);
        assert!(released_runs(&before, &now).is_empty());
    }

    #[test]
    fn superblock_copies_are_held_and_read_back_until_published() {
        use fs_core::FileDevice;
        use std::path::PathBuf;

        /// A sparse image on disk, counting the writes that reach it.
        struct Counted(FileDevice, Mutex<usize>);
        impl BlockRead for Counted {
            fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
                self.0.read_at(offset, buf)
            }
            fn size_bytes(&self) -> u64 {
                self.0.size_bytes()
            }
        }
        impl BlockDevice for Counted {
            fn write_at(&self, offset: u64, buf: &[u8]) -> fs_core::Result<()> {
                *self.1.lock().unwrap() += 1;
                self.0.write_at(offset, buf)
            }
            fn flush(&self) -> fs_core::Result<()> {
                self.0.flush()
            }
            fn is_writable(&self) -> bool {
                true
            }
        }
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let image = Scratch(PathBuf::from(fs_btrfs_test_support::temp_path!(
            "staged-superblocks-{}.img",
            std::process::id()
        )));
        std::fs::create_dir_all(image.0.parent().unwrap()).unwrap();
        std::fs::File::create(&image.0)
            .and_then(|f| f.set_len(1 << 20))
            .unwrap();
        let disk = Arc::new(Counted(
            FileDevice::open_rw(&image.0).unwrap(),
            Mutex::new(0),
        ));
        let on_disk = |at: u64| {
            let mut byte = [0u8];
            disk.0.read_at(at, &mut byte).unwrap();
            byte[0]
        };
        let staged = StagedDevice::new(Arc::clone(&disk) as Arc<dyn BlockDevice>);
        let primary = SUPER_OFFSETS[0];
        staged.write_at(primary, &[1; SUPERBLOCK_SIZE]).unwrap();
        staged.write_at(primary, &[2; SUPERBLOCK_SIZE]).unwrap();
        staged.write_at(0, &[3; 16]).unwrap();
        let mut seen = [0u8; 4];
        staged.read_at(primary - 2, &mut seen).unwrap();
        assert_eq!(seen, [0, 0, 2, 2]);
        assert_eq!(on_disk(primary), 0);
        assert_eq!(*disk.1.lock().unwrap(), 1, "only the data write passed");
        staged.publish().unwrap();
        assert_eq!(on_disk(primary), 2);
        assert_eq!(*disk.1.lock().unwrap(), 2, "one superblock write per copy");
    }
}
