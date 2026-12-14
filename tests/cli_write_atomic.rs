//! `fs.btrfs write --atomic` (#899), as a user runs it: the help names it,
//! it replaces a file with a new inode carrying the old one's mode, where
//! plain `write` keeps the inode, and every refusal exits 3 and leaves the
//! image exactly as it was. The crash cuts are the unit tests beside the
//! implementation (`src/cli/btrfs/atomic.rs`), which reach its device.

use crate::cli_support::*;
use fs_btrfs_test_support::{assert_image_unchanged, snapshot_image};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

fn volume(tag: &str) -> PathBuf {
    let image = scratch_dir(tag).join("volume.img");
    copy_empty_128_mib_volume(&image);
    image
}

/// `fs.btrfs IMAGE ARGS...` with `input` on stdin.
fn fs_btrfs(image: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = tool("fs.btrfs")
        .arg(image)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fs.btrfs");
    // A refusal made before stdin is read may close it first.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn inode_of(image: &Path, path: &str) -> String {
    json_field(
        &stdout(&ok(tool("fs.btrfs").arg(image).args(["stat", path]))),
        "inode",
    )
}

#[test]
fn write_help_lists_atomic() {
    let out = ok(tool("fs.btrfs").args(["write", "--help"]));
    let help = stdout(&out);
    assert!(help.contains("--atomic"), "{help}");
    assert!(help.contains("half written"), "{help}");
}

#[test]
fn atomic_replaces_the_inode_and_plain_write_keeps_it() {
    let image = volume("write-atomic-replace");
    ok(tool("fs.btrfs")
        .arg(&image)
        .args(["create", "--mode", "600", "/f"]));
    let first = inode_of(&image, "/f");
    let out = fs_btrfs(&image, &["write", "/f"], &[7u8; 9000]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(inode_of(&image, "/f"), first, "plain write moved the file");

    // Shorter than the file: --atomic replaces, so any length goes.
    let new = b"replaced".repeat(100);
    let out = fs_btrfs(&image, &["write", "--atomic", "/f"], &new);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_field(&stdout(&out), "bytes"), new.len().to_string());
    let stat = stdout(&ok(tool("fs.btrfs").arg(&image).args(["stat", "/f"])));
    assert_ne!(json_field(&stat, "inode"), first, "--atomic wrote in place");
    assert_eq!(json_field(&stat, "mode"), "0600", "{stat}");
    let read = ok(tool("fs.btrfs").arg(&image).args(["read", "/f"]));
    assert_eq!(read.stdout, new);
    let ls = stdout(&ok(tool("fs.btrfs").arg(&image).args(["ls", "/"])));
    assert!(!ls.contains(".fs-btrfs-write-"), "staged name left: {ls}");
}

/// Each refusal: exit 3, its reason, and not one byte of the image changed.
fn refused(image: &Path, args: &[&str], reason: &str) {
    let before = snapshot_image(image).unwrap();
    let out = fs_btrfs(image, args, b"new contents");
    assert_eq!(out.status.code(), Some(3), "{args:?}: {}", stderr(&out));
    assert!(
        stderr(&out).contains(reason),
        "{args:?}: wanted {reason:?} in {}",
        stderr(&out)
    );
    assert_image_unchanged(image, &before, &format!("refused {args:?}"));
}

#[test]
fn a_file_with_two_names_is_refused_and_the_image_unchanged() {
    let image = volume("write-atomic-two-names");
    ok(tool("fs.btrfs").arg(&image).args(["create", "/f"]));
    ok(tool("fs.btrfs").arg(&image).args(["ln", "/f", "/g"]));
    refused(
        &image,
        &["write", "--atomic", "/f"],
        "--atomic: /f has 2 names; replacing one would leave the others on the old \
         contents; nothing was written",
    );
}

#[test]
fn atomic_with_at_is_refused_and_the_image_unchanged() {
    let image = volume("write-atomic-at");
    ok(tool("fs.btrfs").arg(&image).args(["create", "/f"]));
    refused(
        &image,
        &["write", "--atomic", "--at", "0", "/f"],
        "--atomic does not apply to --at, which writes in place",
    );
}

#[test]
fn atomic_on_a_missing_file_or_a_directory_is_refused_and_the_image_unchanged() {
    let image = volume("write-atomic-missing");
    ok(tool("fs.btrfs").arg(&image).args(["mkdir", "/d"]));
    refused(&image, &["write", "--atomic", "/nope"], "no such file");
    let before = snapshot_image(&image).unwrap();
    let out = fs_btrfs(&image, &["write", "--atomic", "/d"], b"x");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("is a directory"), "{}", stderr(&out));
    assert_image_unchanged(&image, &before, "write --atomic on a directory");
}

#[test]
fn a_path_ending_in_a_slash_is_refused_and_the_image_unchanged() {
    let image = volume("write-atomic-slash");
    ok(tool("fs.btrfs").arg(&image).args(["create", "/f"]));
    let before = snapshot_image(&image).unwrap();
    let out = fs_btrfs(&image, &["write", "--atomic", "/f/"], b"x");
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("names a directory"),
        "{}",
        stderr(&out)
    );
    assert_image_unchanged(&image, &before, "write --atomic /f/");
}

/// A volume holding `/d`, marked NODATACOW as `chattr +C /d` marks it, and
/// in it an empty `/d/f`, which takes NODATACOW from its directory. The
/// flag is patched in with `atomic_cuts`, built only with the tools.
#[cfg(feature = "cli")]
pub(crate) fn nodatacow_file(tag: &str) -> PathBuf {
    use fs_btrfs::inode::{INODE_NODATACOW, INODE_NODATASUM};
    let image = volume(tag);
    ok(tool("fs.btrfs").arg(&image).args(["mkdir", "/d"]));
    let dir: u64 = inode_of(&image, "/d").parse().unwrap();
    crate::atomic_cuts::set_inode_flags(&image, dir, INODE_NODATACOW | INODE_NODATASUM);
    ok(tool("fs.btrfs").arg(&image).args(["create", "/d/f"]));
    image
}

/// #900: `--atomic` on a NODATACOW file stages a new NODATACOW file, and
/// the library now gives such a file its data in new extents, so the
/// write goes through where it used to exit 3.
#[cfg(feature = "cli")]
#[test]
fn atomic_replaces_a_nodatacow_file_given_bytes() {
    let image = nodatacow_file("write-atomic-nodatacow");
    let stat = stdout(&ok(tool("fs.btrfs").arg(&image).args(["stat", "/d/f"])));
    assert!(stat.contains("NODATACOW"), "{stat}");
    let first = json_field(&stat, "inode");

    for (round, len) in [(1u8, 9000usize), (2, 70_000), (3, 4096)] {
        let new: Vec<u8> = (0..len)
            .map(|i| (i as u8) ^ round.wrapping_mul(37))
            .collect();
        let out = fs_btrfs(&image, &["write", "--atomic", "/d/f"], &new);
        assert!(out.status.success(), "round {round}: {}", stderr(&out));
        assert_eq!(json_field(&stdout(&out), "bytes"), len.to_string());
        let read = ok(tool("fs.btrfs").arg(&image).args(["read", "/d/f"]));
        assert!(read.stdout == new, "round {round}: read back differs");
    }
    let stat = stdout(&ok(tool("fs.btrfs").arg(&image).args(["stat", "/d/f"])));
    assert!(
        stat.contains("NODATACOW"),
        "the replacement lost NODATACOW: {stat}"
    );
    assert_ne!(json_field(&stat, "inode"), first, "--atomic wrote in place");
    let ls = stdout(&ok(tool("fs.btrfs").arg(&image).args(["ls", "/d"])));
    assert!(!ls.contains(".fs-btrfs-write-"), "staged name left: {ls}");
}
