//! `write --atomic`: replace a file's contents so that a crash leaves
//! exactly the old file or the new one under its name (#899).
//!
//! The new contents never go into the old file. They go into a new one,
//! staged beside it in the same directory under a private name,
//! `.fs-btrfs-write-PID-RANDOM.partial`, and the staged name is then renamed
//! over the old one. That is the import's publication (`import.rs`): the
//! library's rename is one committed transaction, and it replaces the old
//! name in that same transaction, releasing the old file's data with it.
//! The old file is never deleted first and never written to.
//!
//! - **stage**: the empty file is created mode 0600, without set-id bits,
//!   owned as the old file is, as one transaction;
//! - **write**: the bytes go in copy-on-write, a bounded chunk at a time,
//!   each call committed;
//! - **attributes**: only now, with every byte in, the old file's extended
//!   attributes (capabilities and ACLs among them) are copied, its mode is
//!   set (set-id bits included), and its modification time is set to now,
//!   each a transaction. A crash part-way through the bytes therefore
//!   leaves a truncated staged file nobody but its owner can read, and that
//!   carries no capability, ACL or set-id bit;
//! - **check again**: on the writable mount, PATH must still name the same
//!   inode, with one name and the same flags, or nothing is published;
//! - **publish**: one rename, committed.
//!
//! The replacement is a new inode: its mode, owner and extended attributes
//! are the old file's; its access, modification, change and creation times
//! are new. The modification time is when the last byte and attribute were
//! in, and the change time is the rename's, a moment later: the library's
//! rename stamps the renamed inode's change time itself.
//!
//! Every transaction before the rename changes only the staged name, so a
//! crash anywhere before it leaves PATH as it was, and the staged file
//! beside it, an ordinary file that `rm` removes. A failure that is not a
//! crash unlinks the staged file. After the rename, PATH is the new file.
//! The library has no orphan items (an unlinked inode a mount reaps), so
//! the staged file cannot be kept nameless until the rename.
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
//!   (rust-fs-btrfs#900);
//! - a path ending in `/`, which names a directory.
//!
//! The rename itself can still refuse after staging, when the old file's
//! data cannot be released (an extent a snapshot may share, as `unlink`
//! refuses): the staged file is then removed and PATH is untouched.

use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::hash::BuildHasher;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use fs_btrfs::inode::{Inode, INODE_NODATACOW, INODE_NODATASUM};
use fs_btrfs::xattr::XattrEntry;
use fs_btrfs::{Error, Filesystem};
use fs_core::cli::{CliError, Json, Outcome};
use fs_core::BlockDevice;

use super::device;
use super::errors::{btrfs_error, show, state_error};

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

/// `path` split into its directory and its last component. A path that
/// ends in `/` names a directory, and is refused.
fn split(path: &[u8]) -> Result<(&[u8], &[u8]), CliError> {
    if path.last() == Some(&b'/') || path.is_empty() {
        return Err(CliError::usage(format!(
            "{}: names a directory, not a file",
            show(path)
        )));
    }
    Ok(match path.iter().rposition(|&b| b == b'/') {
        Some(0) => (&b"/"[..], &path[1..]),
        Some(at) => (&path[..at], &path[at + 1..]),
        None => (&b"/"[..], path),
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

/// A staged name no other run picks: the process, and a random part, so a
/// name a crashed run left is not taken again when its process id comes
/// round.
pub fn staged_name() -> Vec<u8> {
    let random = RandomState::new().hash_one(std::process::id());
    format!(
        "{STAGED_PREFIX}{}-{random:016x}.partial",
        std::process::id()
    )
    .into_bytes()
}

/// Stage `data` beside the file `plan` describes and rename it over it,
/// on the writable device `dev`, under the staged name `stage`. Returns the
/// new file's inode number.
pub fn replace(
    dev: Arc<dyn BlockDevice>,
    plan: &Plan,
    path: &[u8],
    data: &[u8],
    stage: &[u8],
) -> Result<u64, CliError> {
    let mount = || {
        Filesystem::mount_rw(Arc::clone(&dev))
            .map_err(|e| btrfs_error(b"(read-write)".as_slice(), e))
    };
    let mut fs = mount()?;
    match fs.lookup(plan.dir, stage) {
        Err(Error::NotFound) => {}
        Ok(_) => {
            return Err(CliError::refused_by_state(format!(
                "--atomic: {}: the staging name {} is already taken, by a file an \
                 earlier write left; remove it with rm; nothing was written",
                show(path),
                show(stage)
            )))
        }
        Err(e) => return Err(btrfs_error(path, e)),
    }
    // Private until it is whole: no set-id bit, no group or other access.
    let ino = fs
        .create(plan.dir, stage, 0o600, plan.old.uid, plan.old.gid)
        .map_err(|e| state_error(path, e))?;
    let published = fill(&mut fs, ino, plan, path, data)
        .and_then(|()| recheck(&fs, plan, path))
        .and_then(|()| {
            fs.rename(plan.dir, stage, plan.dir, &plan.name)
                .map_err(|e| state_error(path, e))
        });
    if let Err(e) = published {
        // A fresh mount: the failed call may have left this one reading
        // the generation before it.
        drop(fs);
        let removed = mount().and_then(|mut fs| match fs.unlink(plan.dir, stage) {
            Ok(()) | Err(Error::NotFound) => Ok(()),
            Err(e) => Err(btrfs_error(path, e)),
        });
        return Err(match removed {
            Ok(()) => e,
            Err(r) => CliError::failed(format!(
                "{}; and the staged file {} could not be removed: {}",
                e.message,
                show(stage),
                r.message
            )),
        });
    }
    Ok(ino)
}

/// The staged file's bytes, then its attributes.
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
    let mut at = 0usize;
    for chunk in data.chunks(CHUNK) {
        fs.write(ino, at as u64, chunk)
            .map_err(|e| unsupported(path, e))?;
        at += chunk.len();
    }
    for x in &plan.xattrs {
        fs.set_xattr(ino, &x.name, &x.value)
            .map_err(|e| unsupported(path, e))?;
    }
    fs.set_mode(ino, plan.old.mode & 0o7777)
        .map_err(|e| unsupported(path, e))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    fs.set_times(ino, None, Some((now.as_secs() as i64, now.subsec_nanos())))
        .map_err(|e| unsupported(path, e))?;
    Ok(())
}

/// What the plan was made from, checked again on the writable mount just
/// before the rename: PATH names the same inode, with one name and the
/// same flags.
fn recheck(fs: &Filesystem, plan: &Plan, path: &[u8]) -> Result<(), CliError> {
    let now = fs
        .lookup(plan.dir, &plan.name)
        .map_err(|e| state_error(path, e))?;
    if now.ino != plan.old.ino || now.nlink != 1 || now.flags != plan.old.flags {
        return Err(CliError::failed(format!(
            "--atomic: {} changed since it was checked (inode {}, {} names, flags {:#x}); \
             nothing was replaced",
            show(path),
            now.ino,
            now.nlink,
            now.flags
        )));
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
    replace(
        device::open_rw(target, offset)?,
        &plan,
        path,
        &data,
        &staged_name(),
    )?;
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
