//! Trying a change before it is made: an image opened read-only, whose writes
//! stay in memory and are thrown away.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use fs_core::{BlockDevice, BlockRead};

/// The writes are kept in pieces of this size.
const PIECE: u64 = 4096;

/// The most a trial keeps. Directories alone never come near it; a change
/// that does is refused.
const MOST_PIECES: usize = (256 << 20) / PIECE as usize;

/// An image and the writes made to it, which never reach it.
pub struct Trial {
    image: Arc<dyn BlockRead>,
    written: Mutex<BTreeMap<u64, Vec<u8>>>,
}

impl Trial {
    pub fn new(image: Arc<dyn BlockRead>) -> Self {
        Trial {
            image,
            written: Mutex::new(BTreeMap::new()),
        }
    }

    /// The piece at `at` as the image holds it, short at the image's end.
    fn piece(&self, at: u64) -> fs_core::Result<Vec<u8>> {
        let len = PIECE.min(self.image.size_bytes().saturating_sub(at));
        let mut piece = vec![0u8; len as usize];
        self.image.read_at(at, &mut piece)?;
        Ok(piece)
    }

    /// Each piece `[offset, offset + len)` touches: where it starts, the
    /// range within it, and where that range starts in the caller's bytes.
    fn pieces(offset: u64, len: usize) -> impl Iterator<Item = (u64, usize, usize, usize)> {
        let mut done = 0usize;
        std::iter::from_fn(move || {
            if done == len {
                return None;
            }
            let at = offset + done as u64;
            let start = at - at % PIECE;
            let within = (at - start) as usize;
            let n = (PIECE as usize - within).min(len - done);
            done += n;
            Some((start, within, n, done - n))
        })
    }

    fn out_of_range(&self, offset: u64, len: usize) -> bool {
        offset
            .checked_add(len as u64)
            .is_none_or(|end| end > self.image.size_bytes())
    }
}

fn failed(why: &str) -> fs_core::Error {
    fs_core::Error::Io(std::io::Error::other(why.to_string()))
}

impl BlockRead for Trial {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
        self.image.read_at(offset, buf)?;
        let written = self.written.lock().map_err(|_| failed("a trial's lock"))?;
        for (start, within, n, from) in Self::pieces(offset, buf.len()) {
            if let Some(piece) = written.get(&start) {
                buf[from..from + n].copy_from_slice(&piece[within..within + n]);
            }
        }
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        self.image.size_bytes()
    }
}

impl BlockDevice for Trial {
    fn write_at(&self, offset: u64, buf: &[u8]) -> fs_core::Result<()> {
        if self.out_of_range(offset, buf.len()) {
            return Err(failed("a write past the end of the image"));
        }
        let mut written = self.written.lock().map_err(|_| failed("a trial's lock"))?;
        for (start, within, n, from) in Self::pieces(offset, buf.len()) {
            if !written.contains_key(&start) {
                if written.len() >= MOST_PIECES {
                    return Err(failed("the change writes more than a trial keeps"));
                }
                let piece = self.piece(start)?;
                written.insert(start, piece);
            }
            let piece = written.get_mut(&start).expect("put above");
            piece[within..within + n].copy_from_slice(&buf[from..from + n]);
        }
        Ok(())
    }

    fn is_writable(&self) -> bool {
        true
    }
}
