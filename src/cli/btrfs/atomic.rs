//! `write --atomic`: replace a file's contents so that a crash leaves
//! exactly the old file or the new one under its name (#899).
//!
//! The new contents never go into the old file. They go into a new one,
//! staged beside it in the same directory under a private name,
//! `.fs-btrfs-write-PID.partial`, and the staged name is then renamed over
//! the old one. That is the import's publication (`import.rs`): the
//! library's rename is one committed transaction, and it replaces the old
//! name in that same transaction, releasing the old file's data with it.
//! The old file is never deleted first and never written to.
//!
//! - **stage**: the empty file is created with the old file's mode and
//!   owner, as one transaction, and the old file's extended attributes
//!   are copied onto it, each one a transaction of its own;
//! - **write**: the bytes go in copy-on-write, a bounded chunk at a time,
//!   each call committed;
//! - **publish**: one rename, committed.
//!
//! Every transaction before the rename changes only the staged name, so a
//! crash anywhere before it leaves PATH as it was, and the staged file
//! beside it, an ordinary file that `rm` removes. A failure that is not a
//! crash unlinks the staged file. After the rename, PATH is the new file.
//!
//! Refused with exit 3, before the image is opened for writing:
//!
//! - a file with several names (`nlink > 1`): renaming over one name
//!   would leave the others on the old contents;
//! - a file whose inode flags a new file in its directory would not take
//!   (the library sets a new file's flags from its directory, and has no
//!   call to change them afterwards), so the replacement would silently
//!   lose them or gain others;
//! - a path inside a subvolume or snapshot, as plain `write` refuses it;
//! - a NODATACOW file given any bytes: its replacement would be NODATACOW
//!   too, taken from its directory, and this library writes a NODATACOW
//!   file only over extents it already has, so it cannot fill a new one
//!   (rust-fs-btrfs#900).

use std::ffi::OsString;
use std::sync::Arc;

use fs_btrfs::inode::{Inode, INODE_NODATACOW, INODE_NODATASUM};
use fs_btrfs::xattr::XattrEntry;
use fs_btrfs::{Error, Filesystem};
use fs_core::cli::{CliError, Json, Outcome};
use fs_core::BlockDevice;

use super::device;
use super::fs::{btrfs_error, show, state_error};

/// `BTRFS_INODE_NOCOMPRESS` and `BTRFS_INODE_COMPRESS`: with NODATACOW,
/// the flags a new inode takes from its directory.
const INODE_NOCOMPRESS: u64 = 1 << 3;
const INODE_COMPRESS: u64 = 1 << 11;

/// The prefix of the staged name.
pub const STAGED_PREFIX: &str = ".fs-btrfs-write-";

/// How much one copy-on-write call writes: each call is one transaction
/// and its bytes one extent that must fit in one free run, as the
/// import's gathering bounds it.
const CHUNK: usize = 4 << 20;

/// What the replacement must carry over, read before anything is written.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The directory holding PATH.
    pub dir: u64,
    /// PATH's last component.
    pub name: Vec<u8>,
    /// The file being replaced.
    pub old: Inode,
    /// Its extended attributes, every one, to copy onto the new file.
    pub xattrs: Vec<XattrEntry>,
}

/// The flags a new regular file in a directory with `dir_flags` takes,
/// as the library's `create` sets them.
fn inherited_flags(dir_flags: u64) -> u64 {
    let mut flags = dir_flags & (INODE_NODATACOW | INODE_COMPRESS | INODE_NOCOMPRESS);
    if flags & INODE_NODATACOW != 0 {
        flags |= INODE_NODATASUM;
    }
    flags
}

/// `path` split into its directory and its last component.
fn split(path: &[u8]) -> Result<(&[u8], &[u8]), CliError> {
    let end = path
        .iter()
        .rposition(|&b| b != b'/')
        .ok_or_else(|| CliError::usage(format!("{}: names no file", show(path))))?;
    let trimmed = &path[..=end];
    Ok(match trimmed.iter().rposition(|&b| b == b'/') {
        Some(0) => (&b"/"[..], &trimmed[1..]),
        Some(at) => (&trimmed[..at], &trimmed[at + 1..]),
        None => (&b"/"[..], trimmed),
    })
}

/// Everything `--atomic` checks, on a read-only mount, for `len` new
/// bytes: every refusal is made here, so a refused write never opens the
/// image for writing.
pub fn plan(fs: &Filesystem, path: &[u8], len: u64) -> Result<Plan, CliError> {
    let (dir_path, name) = split(path)?;
    if name == b"." || name == b".." {
        return Err(CliError::usage(format!("{}: names no file", show(path))));
    }
    let dir = match fs.resolve_path_bytes(dir_path) {
        Ok(found) => found,
        Err(Error::NotFound) => return Err(no_such_file(path)),
        Err(e) => return Err(btrfs_error(path, e)),
    };
    if dir.tree.is_some() {
        return Err(CliError::refused(format!(
            "{}: is inside a subvolume or snapshot, which this library opens read-only",
            show(path)
        )));
    }
    if !dir.inode.is_dir() {
        return Err(no_such_file(path));
    }
    let old = match fs.lookup(dir.inode.ino, name) {
        Ok(inode) => inode,
        Err(Error::NotFound) => return Err(no_such_file(path)),
        Err(e) => return Err(btrfs_error(path, e)),
    };
    if old.is_dir() {
        return Err(CliError::failed(format!("{}: is a directory", show(path))));
    }
    if !old.is_regular_file() {
        return Err(CliError::failed(format!(
            "{}: not a regular file",
            show(path)
        )));
    }
    if old.nlink > 1 {
        return Err(CliError::refused(format!(
            "--atomic: {} has {} names; replacing one would leave the others on the old \
             contents; nothing was written",
            show(path),
            old.nlink
        )));
    }
    let takes = inherited_flags(dir.inode.flags);
    if old.flags != takes {
        return Err(CliError::refused(format!(
            "--atomic: {} has inode flags {:#x}, and a new file in its directory takes {:#x}; \
             the replacement would not keep them; nothing was written",
            show(path),
            old.flags,
            takes
        )));
    }
    if old.flags & INODE_NODATACOW != 0 && len > 0 {
        return Err(CliError::refused(format!(
            "--atomic: {} is NODATACOW, and this library cannot yet write the data of the \
             new NODATACOW file that would replace it (rust-fs-btrfs#900); plain write \
             overwrites it in place; nothing was written",
            show(path)
        )));
    }
    let xattrs = fs.list_xattrs(old.ino).map_err(|e| btrfs_error(path, e))?;
    Ok(Plan {
        dir: dir.inode.ino,
        name: name.to_vec(),
        old,
        xattrs,
    })
}

fn no_such_file(path: &[u8]) -> CliError {
    CliError::refused(format!(
        "write {}: no such file; write changes the bytes of a file that exists, and \
         create makes an empty one",
        show(path)
    ))
}

/// Stage `data` beside the file `plan` describes and rename it over it,
/// on the writable device `dev`. Returns the new file's inode number.
pub fn replace(
    dev: Arc<dyn BlockDevice>,
    plan: &Plan,
    path: &[u8],
    data: &[u8],
) -> Result<u64, CliError> {
    let mount = || {
        Filesystem::mount_rw(Arc::clone(&dev))
            .map_err(|e| btrfs_error(b"(read-write)".as_slice(), e))
    };
    let stage = format!("{STAGED_PREFIX}{}.partial", std::process::id()).into_bytes();
    let mut fs = mount()?;
    let ino = fs
        .create(
            plan.dir,
            &stage,
            plan.old.mode & 0o7777,
            plan.old.uid,
            plan.old.gid,
        )
        .map_err(|e| state_error(path, e))?;
    let filled = fill(&mut fs, ino, plan, path, data);
    let published = filled.and_then(|()| {
        fs.rename(plan.dir, &stage, plan.dir, &plan.name)
            .map_err(|e| state_error(path, e))
    });
    if let Err(e) = published {
        // A fresh mount: the failed call may have left this one reading
        // the generation before it.
        drop(fs);
        let removed = mount().and_then(|mut fs| match fs.unlink(plan.dir, &stage) {
            Ok(()) | Err(Error::NotFound) => Ok(()),
            Err(e) => Err(btrfs_error(path, e)),
        });
        return Err(match removed {
            Ok(()) => e,
            Err(r) => CliError::failed(format!(
                "{}; and the staged file {} could not be removed: {}",
                e.message,
                show(&stage),
                r.message
            )),
        });
    }
    Ok(ino)
}

/// The staged file's attributes and bytes.
fn fill(
    fs: &mut Filesystem,
    ino: u64,
    plan: &Plan,
    path: &[u8],
    data: &[u8],
) -> Result<(), CliError> {
    let staged = fs.read_inode(ino).map_err(|e| btrfs_error(path, e))?;
    if staged.flags != plan.old.flags {
        return Err(CliError::refused(format!(
            "--atomic: {}: the staged file took inode flags {:#x}, not the file's {:#x}",
            show(path),
            staged.flags,
            plan.old.flags
        )));
    }
    for x in &plan.xattrs {
        fs.set_xattr(ino, &x.name, &x.value)
            .map_err(|e| unsupported(path, e))?;
    }
    let mut at = 0usize;
    for chunk in data.chunks(CHUNK) {
        fs.write(ino, at as u64, chunk)
            .map_err(|e| unsupported(path, e))?;
        at += chunk.len();
    }
    Ok(())
}

fn unsupported(path: &[u8], e: Error) -> CliError {
    match e {
        Error::UnsupportedFeature(why) => {
            CliError::refused(format!("{}: {why} (rust-fs-btrfs#261)", show(path)))
        }
        e => btrfs_error(path, e),
    }
}

/// `fs.btrfs write --atomic PATH`: stdin, read whole first, replaces PATH.
pub fn write_atomic(target: &OsString, offset: u64, path: &[u8]) -> Result<Outcome, CliError> {
    let mut data = Vec::new();
    std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut data)
        .map_err(|e| CliError::failed(format!("read stdin: {e}")))?;
    let plan = plan(&device::mount(target, offset)?, path, data.len() as u64)?;
    replace(device::open_rw(target, offset)?, &plan, path, &data)?;
    let report = Json::object([
        ("path", Json::from(show(path))),
        ("bytes", Json::from(data.len() as u64)),
        ("created", Json::from(false)),
        ("atomic", Json::from(true)),
    ]);
    let text = format!(
        "replaced {} ({} bytes, staged and renamed in one transaction)",
        show(path),
        data.len()
    );
    Ok(Outcome::report(report).with_text(text))
}

/// `write --atomic` cut after every write it makes to the device: the
/// image each cut leaves is mounted as this library opens a crashed one,
/// and PATH must hold exactly the old contents or exactly the new ones.
#[cfg(test)]
#[allow(deprecated)]
mod tests {
    use super::*;
    use fs_btrfs::btree::{header_offsets, HEADER_SIZE, ITEM_SIZE};
    use fs_btrfs::chunk::objectid;
    use fs_btrfs::superblock::Superblock;
    use fs_btrfs::tree_write::stamp_checksum;
    use fs_btrfs_test_support::{edit_image_windows, le64, read_image_region, scratch_image};
    use fs_core::{BlockRead, FileDevice, Result as CoreResult};
    use std::path::Path;
    use std::sync::Mutex;

    /// `btrfs_inode_item.flags`, and the inode item's key type.
    const INODE_FLAGS: usize = 64;
    const INODE_ITEM_KEY: u8 = 1;

    /// The prepared image read through, with the first `keep` writes made
    /// to it laid over it in memory and every later one dropped: a device
    /// that stopped accepting writes there. `keep: None` keeps them all,
    /// and records every write.
    struct Cut {
        base: FileDevice,
        keep: Option<usize>,
        writes: Mutex<Vec<(u64, Vec<u8>)>>,
    }

    impl Cut {
        fn new(base: &Path, keep: Option<usize>, writes: Vec<(u64, Vec<u8>)>) -> Arc<Self> {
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
    fn pattern(len: usize, seed: u32) -> Vec<u8> {
        let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        (0..len)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (x >> 16) as u8
            })
            .collect()
    }

    fn mount_rw(image: &Path) -> Filesystem {
        Filesystem::mount_rw(Arc::new(FileDevice::open_rw(image).unwrap()) as Arc<dyn BlockDevice>)
            .unwrap()
    }

    /// Set `flags` on inode `ino`'s item in every fs-tree leaf holding it,
    /// as `chattr +C` on a directory sets them. The library has no call
    /// that changes an inode's flags.
    fn set_inode_flags(image: &Path, ino: u64, flags: u64) {
        let sb = Superblock::parse(&read_image_region(image, 0x1_0000, 4096).unwrap()).unwrap();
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
                block[off + INODE_FLAGS..off + INODE_FLAGS + 8]
                    .copy_from_slice(&flags.to_le_bytes());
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

    /// A fresh volume with `/d/f` holding `old`, mode 0600, owned by
    /// 1000:1001, with one extended attribute. With `nodatacow`, `/d` is
    /// marked NODATACOW first, so the file is too, and stays empty: this
    /// library cannot fill a new NODATACOW file.
    fn prepared(
        tag: &str,
        nodatacow: bool,
        old: &[u8],
    ) -> (fs_btrfs_test_support::ScratchImage, Vec<u8>) {
        let image = scratch_image(tag, 128 << 20).unwrap();
        {
            let dev = FileDevice::open_rw(image.path()).unwrap();
            fs_btrfs::mkfs::format(&dev, &fs_btrfs::mkfs::Options::default()).unwrap();
        }
        let root = mount_rw(image.path()).root_inode().unwrap().ino;
        let dir = mount_rw(image.path())
            .mkdir(root, b"d", 0o755, 0, 0)
            .unwrap();
        if nodatacow {
            set_inode_flags(image.path(), dir, INODE_NODATACOW | INODE_NODATASUM);
        }
        let mut fs = mount_rw(image.path());
        let ino = fs.create(dir, b"f", 0o600, 1000, 1001).unwrap();
        fs.set_xattr(ino, b"user.note", b"kept").unwrap();
        if nodatacow {
            assert_ne!(fs.read_inode(ino).unwrap().flags & INODE_NODATACOW, 0);
        } else {
            fs.write(ino, 0, old).unwrap();
        }
        (image, b"/d/f".to_vec())
    }

    /// The sweep: every cut from no write at all to every write.
    fn sweep(tag: &str, nodatacow: bool, old: Vec<u8>, new: Vec<u8>) -> usize {
        let (image, path) = prepared(tag, nodatacow, &old);
        let fs = Filesystem::mount(Arc::new(FileDevice::open(image.path()).unwrap())).unwrap();
        let plan = plan(&fs, &path, new.len() as u64).unwrap();
        drop(fs);
        let stage = format!("{STAGED_PREFIX}{}.partial", std::process::id()).into_bytes();

        let whole = Cut::new(image.path(), None, Vec::new());
        replace(whole.clone(), &plan, &path, &new).unwrap();
        let writes = whole.writes.lock().unwrap().clone();
        assert!(writes.len() > 4, "only {} writes recorded", writes.len());

        let mut became_new = None;
        for keep in 0..=writes.len() {
            let dev = Cut::new(image.path(), Some(keep), writes[..keep].to_vec());
            let fs = Filesystem::mount(dev as Arc<dyn BlockRead>)
                .unwrap_or_else(|e| panic!("{tag}: cut after {keep} writes does not mount: {e}"));
            let names: Vec<Vec<u8>> = fs
                .read_dir(plan.dir)
                .unwrap()
                .into_iter()
                .map(|e| e.name)
                .collect();
            let file = fs
                .lookup(plan.dir, &plan.name)
                .unwrap_or_else(|e| panic!("{tag}: cut after {keep} writes: PATH is gone: {e}"));
            let bytes = fs.read_file(file.ino).unwrap();
            // Which file PATH names is its inode: the old one, untouched,
            // or the new one, whole, with the old one's attributes.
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
                assert_eq!(file.mode, plan.old.mode, "{tag}: mode");
                assert_eq!((file.uid, file.gid), (1000, 1001), "{tag}: owner");
                assert_eq!(file.flags, plan.old.flags, "{tag}: flags");
                assert_eq!(
                    fs.list_xattrs(file.ino).unwrap(),
                    plan.xattrs,
                    "{tag}: xattrs"
                );
            }
        }
        assert_eq!(
            became_new.map(|at| at > 0),
            Some(true),
            "{tag}: the new contents never appeared, or appeared before any write"
        );
        writes.len()
    }

    #[test]
    fn an_atomic_write_cut_after_any_write_leaves_the_old_file_or_the_new() {
        let writes = sweep(
            "atomic-cut-cow",
            false,
            pattern(70_000, 1),
            pattern(45_000, 2),
        );
        assert!(writes > 0);
    }

    /// A NODATACOW file is replaced by a new inode, never written in
    /// place, so the cut leaves the old file or the new one there too.
    /// What the library can put in a new NODATACOW file is nothing, so
    /// the replacement here is empty, and the NODATACOW flag must survive.
    #[test]
    fn an_atomic_write_of_a_nodatacow_file_cut_after_any_write_leaves_old_or_new() {
        assert!(sweep("atomic-cut-nodatacow", true, Vec::new(), Vec::new()) > 0);
    }

    /// Bytes for a NODATACOW file are refused before the image is opened
    /// for writing: the replacement could not hold them.
    #[test]
    fn bytes_for_a_nodatacow_file_are_refused_before_anything_is_written() {
        let (image, path) = prepared("atomic-nodatacow-bytes", true, &[]);
        let fs = Filesystem::mount(Arc::new(FileDevice::open(image.path()).unwrap())).unwrap();
        assert!(plan(&fs, &path, 0).is_ok());
        let e = plan(&fs, &path, 1).unwrap_err();
        assert_eq!(e.code, 3, "{}", e.message);
        assert!(e.message.contains("is NODATACOW"), "{}", e.message);
    }

    #[test]
    fn a_file_with_two_names_is_refused_before_anything_is_written() {
        let (image, path) = prepared("atomic-two-names", false, &pattern(5000, 3));
        let mut fs = mount_rw(image.path());
        let f = fs.lookup_path("/d/f").unwrap();
        let dir = fs.lookup_path("/d").unwrap().ino;
        fs.link(f.ino, dir, b"g").unwrap();
        let fs = Filesystem::mount(Arc::new(FileDevice::open(image.path()).unwrap())).unwrap();
        let e = plan(&fs, &path, 1).unwrap_err();
        assert_eq!(e.code, 3, "{}", e.message);
        assert_eq!(
            e.message,
            "--atomic: /d/f has 2 names; replacing one would leave the others on the old \
             contents; nothing was written"
        );
    }
}
