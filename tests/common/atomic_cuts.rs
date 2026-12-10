//! `write --atomic` cut after every write it makes to the device (#899).
//!
//! The command's own `plan` and `replace` (`src/cli/btrfs/atomic.rs`, built
//! into this suite) run once against a device that records every write.
//! Then, for every N from 0 to the total, the prepared image with only the
//! first N writes laid over it -- a device that stopped accepting writes
//! there -- is mounted as this library opens a crashed volume, and PATH
//! must be exactly the old file or exactly the new one.

#![allow(deprecated)]

use crate::cli_btrfs::atomic::{self, Plan, STAGED_PREFIX};
use fs_btrfs::btree::{header_offsets, HEADER_SIZE, ITEM_SIZE};
use fs_btrfs::chunk::objectid;
use fs_btrfs::inode::{Inode, INODE_NODATACOW, INODE_NODATASUM};
use fs_btrfs::superblock::Superblock;
use fs_btrfs::tree_write::stamp_checksum;
use fs_btrfs::Filesystem;
use fs_btrfs_test_support::{
    edit_image_windows, le64, read_image_region, scratch_image, ScratchImage,
};
use fs_core::{BlockDevice, BlockRead, FileDevice, Result as CoreResult};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// `btrfs_inode_item.flags`, and the inode item's key type.
const INODE_FLAGS: usize = 64;
const INODE_ITEM_KEY: u8 = 1;
/// The primary superblock, and the copies inside a 128 MiB image: a run
/// of writes to these is a commit reaching the device.
pub const PRIMARY_SUPER: u64 = 0x1_0000;
const SUPER_COPIES: [u64; 2] = [PRIMARY_SUPER, 0x400_0000];

/// The prepared image read through, with writes laid over it in memory:
/// up to `keep` of them, every later one dropped.
pub struct Cut {
    base: FileDevice,
    keep: Option<usize>,
    pub writes: Mutex<Vec<(u64, Vec<u8>)>>,
}

impl Cut {
    pub fn new(base: &Path, keep: Option<usize>, writes: Vec<(u64, Vec<u8>)>) -> Arc<Self> {
        Arc::new(Cut {
            base: FileDevice::open(base).expect("open the prepared image"),
            keep,
            writes: Mutex::new(writes),
        })
    }
}

impl BlockRead for Cut {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> CoreResult<()> {
        self.base.read_at(offset, buf)?;
        let end = offset + buf.len() as u64;
        for (at, bytes) in self.writes.lock().unwrap().iter() {
            let (from, to) = ((*at).max(offset), (at + bytes.len() as u64).min(end));
            if from < to {
                buf[(from - offset) as usize..(to - offset) as usize]
                    .copy_from_slice(&bytes[(from - at) as usize..(to - at) as usize]);
            }
        }
        Ok(())
    }
    fn size_bytes(&self) -> u64 {
        self.base.size_bytes()
    }
}

impl BlockDevice for Cut {
    fn write_at(&self, offset: u64, buf: &[u8]) -> CoreResult<()> {
        let mut writes = self.writes.lock().unwrap();
        if self.keep.is_none_or(|keep| writes.len() < keep) {
            writes.push((offset, buf.to_vec()));
        }
        Ok(())
    }
    fn flush(&self) -> CoreResult<()> {
        Ok(())
    }
    fn is_writable(&self) -> bool {
        true
    }
}

/// Bytes nobody would type: a fixed LCG, so a failure reproduces.
pub fn pattern(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) as u8
        })
        .collect()
}

pub fn mount_rw(image: &Path) -> Filesystem {
    Filesystem::mount_rw(Arc::new(FileDevice::open_rw(image).unwrap()) as Arc<dyn BlockDevice>)
        .unwrap()
}

pub fn mount(dev: Arc<dyn BlockRead>) -> Filesystem {
    Filesystem::mount(dev).unwrap()
}

/// Set `flags` on inode `ino`'s item in every fs-tree leaf holding it,
/// as `chattr +C` on a directory sets them. The library has no call that
/// changes an inode's flags.
fn set_inode_flags(image: &Path, ino: u64, flags: u64) {
    let sb = Superblock::parse(&read_image_region(image, PRIMARY_SUPER, 4096).unwrap()).unwrap();
    let node = sb.nodesize as usize;
    let patched = edit_image_windows(image, node, 4096, |_, block| {
        if block[header_offsets::FSID..header_offsets::FSID + 16] != sb.fsid
            || le64(block, header_offsets::OWNER) != objectid::FS_TREE
            || block[header_offsets::LEVEL] != 0
        {
            return false;
        }
        let nritems = u32::from_le_bytes(
            block[header_offsets::NRITEMS..header_offsets::NRITEMS + 4]
                .try_into()
                .unwrap(),
        );
        let mut hit = false;
        for i in 0..nritems as usize {
            let item = HEADER_SIZE + i * ITEM_SIZE;
            if le64(block, item) != ino || block[item + 8] != INODE_ITEM_KEY {
                continue;
            }
            let off = HEADER_SIZE
                + u32::from_le_bytes(block[item + 17..item + 21].try_into().unwrap()) as usize;
            block[off + INODE_FLAGS..off + INODE_FLAGS + 8].copy_from_slice(&flags.to_le_bytes());
            hit = true;
        }
        if hit {
            stamp_checksum(block, &sb);
        }
        hit
    })
    .unwrap();
    assert!(patched > 0, "no leaf holds inode {ino}");
}

/// How the file to replace is made.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Old {
    /// Copy-on-write, written in one call.
    Plain,
    /// In a NODATACOW directory, so NODATACOW itself, and empty: this
    /// library cannot fill a new NODATACOW file (#900).
    NoDataCow,
    /// Written in two calls, so two extents, and reflinked whole into
    /// `/d/r`, which must keep the old bytes when `/d/f` is replaced.
    Reflinked,
}

/// A fresh volume with `/d/f` holding `old`: mode 04750 (setuid), owned by
/// 1000:1001, with a capability and a user attribute.
pub fn prepared(tag: &str, kind: Old, old: &[u8]) -> ScratchImage {
    let image = scratch_image(tag, 128 << 20).unwrap();
    {
        let dev = FileDevice::open_rw(image.path()).unwrap();
        fs_btrfs::mkfs::format(&dev, &fs_btrfs::mkfs::Options::default()).unwrap();
    }
    let root = mount_rw(image.path()).root_inode().unwrap().ino;
    let dir = mount_rw(image.path())
        .mkdir(root, b"d", 0o755, 0, 0)
        .unwrap();
    if kind == Old::NoDataCow {
        set_inode_flags(image.path(), dir, INODE_NODATACOW | INODE_NODATASUM);
    }
    let mut fs = mount_rw(image.path());
    let ino = fs.create(dir, b"f", 0o4750, 1000, 1001).unwrap();
    fs.set_xattr(ino, b"user.note", b"kept").unwrap();
    fs.set_xattr(ino, b"security.capability", &[1, 0, 0, 2, 0, 0x20, 0, 0])
        .unwrap();
    match kind {
        Old::NoDataCow => assert_ne!(fs.read_inode(ino).unwrap().flags & INODE_NODATACOW, 0),
        Old::Plain => {
            fs.write(ino, 0, old).unwrap();
        }
        Old::Reflinked => {
            let half = old.len() / 2;
            fs.write(ino, 0, &old[..half]).unwrap();
            fs.write(ino, half as u64, &old[half..]).unwrap();
            let r = fs.create(dir, b"r", 0o644, 0, 0).unwrap();
            // TO THE END, NOT ROUNDED UP: the kernel refuses a clone whose
            // range runs past the source's end, and `tests/clone_kernel.rs`
            // records that verdict (`refused("/odd", 0, "/blank", 0, 20000,
            // ENOTSUP)`, "past the source's end"). A length of 0 is the
            // whole file, which is what a reflink of a 300000-byte file is.
            fs.clone_range(ino, 0, r, 0, 0).unwrap();
        }
    }
    image
}

/// What a sweep found.
pub struct Swept {
    pub image: ScratchImage,
    pub writes: Vec<(u64, Vec<u8>)>,
    /// The cuts that end just after a run of superblock writes: every
    /// committed state the command passes through.
    pub commits: Vec<usize>,
}

/// The time of `t` as one number, for ordering.
fn ns(t: &fs_btrfs::inode::Timestamp) -> i128 {
    i128::from(t.sec) * 1_000_000_000 + i128::from(t.nsec)
}

/// Run `write --atomic` once, recording, then check every cut. `publish`
/// is the command's `replace`, or a deliberately broken one.
pub fn sweep_with(
    tag: &str,
    kind: Old,
    old: &[u8],
    new: &[u8],
    publish: impl FnOnce(Arc<dyn BlockDevice>, &Plan, &[u8], &[u8], &[u8]),
) -> Swept {
    let image = prepared(tag, kind, old);
    let path = b"/d/f".to_vec();
    let plan = {
        let fs = mount(Arc::new(FileDevice::open(image.path()).unwrap()));
        atomic::plan(&fs, &path, new.len() as u64).unwrap()
    };
    let stage = atomic::staged_name();
    assert!(stage.starts_with(STAGED_PREFIX.as_bytes()));
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i128;

    let whole = Cut::new(image.path(), None, Vec::new());
    publish(whole.clone(), &plan, &path, new, &stage);
    let writes = whole.writes.lock().unwrap().clone();
    assert!(
        writes.len() > 4,
        "{tag}: only {} writes recorded",
        writes.len()
    );

    let mut became_new = None;
    let mut commits = Vec::new();
    for keep in 0..=writes.len() {
        let is_super = |i: usize| writes.get(i).is_some_and(|w| SUPER_COPIES.contains(&w.0));
        if keep > 0 && is_super(keep - 1) && !is_super(keep) {
            commits.push(keep);
        }
        let dev = Cut::new(image.path(), Some(keep), writes[..keep].to_vec());
        let fs = Filesystem::mount(dev as Arc<dyn BlockRead>)
            .unwrap_or_else(|e| panic!("{tag}: cut after {keep} writes does not mount: {e}"));
        let names: Vec<Vec<u8>> = fs
            .read_dir(plan.dir)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .filter(|n| n.as_slice() != b"r")
            .collect();
        let file = fs
            .lookup(plan.dir, &plan.name)
            .unwrap_or_else(|e| panic!("{tag}: cut after {keep} writes: PATH is gone: {e}"));
        let bytes = fs.read_file(file.ino).unwrap();
        // Which file PATH names is its inode: the old one, untouched, or
        // the new one, whole, with the old one's attributes.
        if file.ino == plan.old.ino {
            assert!(
                became_new.is_none(),
                "{tag}: cut after {keep}: old again after new"
            );
            assert!(
                bytes == old,
                "{tag}: cut after {keep}: the old file changed"
            );
            assert!(
                names.iter().all(|n| *n == plan.name || *n == stage),
                "{tag}: cut after {keep}: names {names:?}"
            );
            if let Ok(staged) = fs.lookup(plan.dir, &stage) {
                staged_is_private(&fs, &staged, new, &format!("{tag}: cut after {keep}"));
            }
        } else {
            became_new.get_or_insert(keep);
            assert!(
                bytes == new,
                "{tag}: cut after {keep} of {} writes: PATH holds {} bytes, not the new {}",
                writes.len(),
                bytes.len(),
                new.len()
            );
            assert_eq!(names, vec![plan.name.clone()], "{tag}: cut after {keep}");
            assert_replacement(&fs, &file, &plan.old, &plan.xattrs, started, tag);
        }
        if kind == Old::Reflinked {
            let r = fs.lookup(plan.dir, b"r").unwrap();
            assert!(
                fs.read_file(r.ino).unwrap() == old,
                "{tag}: cut after {keep}: the reflinked copy changed"
            );
        }
    }
    assert_eq!(
        became_new.map(|at| at > 0),
        Some(true),
        "{tag}: the new contents never appeared, or appeared before any write"
    );
    Swept {
        image,
        writes,
        commits,
    }
}

/// A staged file a crash left: until its contents are whole it is 0600,
/// with no set-id bit and no extended attribute.
fn staged_is_private(fs: &Filesystem, staged: &Inode, new: &[u8], what: &str) {
    if fs.read_file(staged.ino).unwrap() == new {
        return;
    }
    assert_eq!(staged.mode & 0o7777, 0o600, "{what}: staged file mode");
    assert!(
        fs.list_xattrs(staged.ino).unwrap().is_empty(),
        "{what}: a part-written staged file carries extended attributes"
    );
}

/// The replacement: the old mode, owner, flags and attributes; new times,
/// none before the command started, modification no later than change.
fn assert_replacement(
    fs: &Filesystem,
    file: &Inode,
    old: &Inode,
    xattrs: &[fs_btrfs::XattrEntry],
    started: i128,
    tag: &str,
) {
    assert_eq!(file.mode, old.mode, "{tag}: mode");
    assert_eq!((file.uid, file.gid), (old.uid, old.gid), "{tag}: owner");
    assert_eq!(file.flags, old.flags, "{tag}: flags");
    assert_eq!(fs.list_xattrs(file.ino).unwrap(), xattrs, "{tag}: xattrs");
    for (what, t) in [
        ("atime", &file.atime),
        ("mtime", &file.mtime),
        ("ctime", &file.ctime),
        ("otime", &file.otime),
    ] {
        assert!(ns(t) >= started, "{tag}: {what} is older than the write");
    }
    assert!(
        ns(&file.mtime) <= ns(&file.ctime),
        "{tag}: mtime after ctime"
    );
}

/// The command's own `replace`.
pub fn sweep(tag: &str, kind: Old, old: &[u8], new: &[u8]) -> Swept {
    sweep_with(tag, kind, old, new, |dev, plan, path, data, stage| {
        atomic::replace(dev, plan, path, data, stage).unwrap();
    })
}
