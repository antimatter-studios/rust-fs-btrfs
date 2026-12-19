//! A command that copies something out of an image never writes over that
//! image: not under its own name, not through a link, and not through the
//! staging file beside the destination.
//!
//! No fixture, no VM: the unit tier.

use crate::cli_support::*;
use fs_btrfs_test_support::{assert_image_unchanged, read_small_file, snapshot_image};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;

struct Source {
    dir: PathBuf,
    image: PathBuf,
}

impl Source {
    fn new(tag: &str) -> Source {
        let dir = scratch_dir(tag);
        let image = dir.join("v.img");
        ok(tool("mkfs.btrfs")
            .args(["-q", "--size", "256M"])
            .arg(&image));
        ok(tool("fs.btrfs").arg(&image).args(["create", "/f"]));
        let device = fs_core::FileDevice::open_rw(&image).unwrap();
        let mut volume = fs_btrfs::Filesystem::mount_rw(Arc::new(device)).unwrap();
        let ino = volume.resolve_path_bytes(b"/f").unwrap().inode.ino;
        volume.set_xattr(ino, b"user.x", b"value").unwrap();
        Source { dir, image }
    }

    /// One of the commands that write a local file, on `dest`.
    fn run(&self, verb: &str, dest: &Path) -> Output {
        let mut cmd = tool("fs.btrfs");
        cmd.arg(&self.image);
        match verb {
            "read" => cmd.args(["read", "/f", "-o"]).arg(dest),
            "xattr" => cmd.args(["xattr", "/f", "user.x", "-o"]).arg(dest),
            "export" => cmd.args(["export", "--replace", "/f"]).arg(dest),
            _ => unreachable!("{verb}"),
        };
        cmd.output().expect("run fs.btrfs")
    }
}

#[test]
fn a_destination_that_is_the_source_is_refused() {
    for verb in ["read", "xattr", "export"] {
        let s = Source::new(&format!("out-source-{verb}"));
        let sym = s.dir.join("sym");
        symlink(&s.image, &sym).unwrap();
        let hard = s.dir.join("hard");
        fs::hard_link(&s.image, &hard).unwrap();
        // A name need not be text.
        let mut odd = s.dir.clone().into_os_string().into_vec();
        odd.extend_from_slice(b"/v\xff.img");
        let odd = PathBuf::from(std::ffi::OsString::from_vec(odd));
        fs::hard_link(&s.image, &odd).unwrap();
        let ino = fs::metadata(&s.image).unwrap().ino();
        let before = snapshot_image(&s.image).unwrap();
        for dest in [&s.image, &sym, &hard, &odd] {
            let what = format!("{verb} to {}", dest.display());
            let out = s.run(verb, dest);
            assert_eq!(out.status.code(), Some(1), "{what}: {}", stderr(&out));
            assert!(
                stderr(&out).contains("identify the same file"),
                "{what}: {}",
                stderr(&out)
            );
            assert_eq!(fs::metadata(dest).unwrap().ino(), ino, "{what}: replaced");
        }
        assert!(fs::symlink_metadata(&sym).unwrap().is_symlink(), "{verb}");
        assert_image_unchanged(&s.image, &before, verb);
    }
}

#[test]
fn a_staging_name_that_is_taken_is_left_alone() {
    for verb in ["read", "xattr"] {
        for kind in ["symlink", "hard link", "other file"] {
            let what = format!("{verb} with a {kind} in the way");
            let s = Source::new(&format!("out-staging-{verb}"));
            let partial = s.dir.join("out.partial");
            match kind {
                "symlink" => symlink(&s.image, &partial).unwrap(),
                "hard link" => fs::hard_link(&s.image, &partial).unwrap(),
                _ => fs::write(&partial, b"another command's").unwrap(),
            }
            let before = snapshot_image(&s.image).unwrap();
            let out = s.run(verb, &s.dir.join("out"));
            assert_eq!(out.status.code(), Some(1), "{what}: {}", stderr(&out));
            assert!(
                stderr(&out).contains("out.partial: already exists, so it is not overwritten; remove it if it is a leftover, and run again"),
                "{what}: {}",
                stderr(&out)
            );
            assert!(!s.dir.join("out").exists(), "{what}");
            assert!(fs::symlink_metadata(&partial).is_ok(), "{what}: removed");
            if kind == "other file" {
                assert_eq!(read_small_file(&partial).unwrap(), b"another command's");
            }
            assert_image_unchanged(&s.image, &before, &what);
        }
    }
}

#[test]
fn another_destination_is_still_written_and_replaced() {
    let s = Source::new("out-plain");
    for (verb, want) in [("read", &b""[..]), ("xattr", b"value"), ("export", b"")] {
        let dest = s.dir.join(format!("out-{verb}"));
        for _ in 0..2 {
            fs::write(&dest, b"old").unwrap();
            let out = s.run(verb, &dest);
            assert!(out.status.success(), "{verb}: {}", stderr(&out));
            assert_eq!(read_small_file(&dest).unwrap(), want, "{verb}");
        }
        assert!(!s.dir.join(format!("out-{verb}.partial")).exists());
    }
}

/// The image read is the one named, not its printable spelling, which can be
/// another image, and the one a destination is checked against.
#[test]
fn an_image_whose_name_is_not_text_is_the_one_read() {
    for verb in ["read", "xattr", "export"] {
        let s = Source::new(&format!("out-odd-{verb}"));
        let mut odd = s.dir.clone().into_os_string().into_vec();
        odd.extend_from_slice(b"/v\xff.img");
        let odd = Source {
            dir: s.dir.clone(),
            image: PathBuf::from(std::ffi::OsString::from_vec(odd)),
        };
        fs::rename(&s.image, &odd.image).unwrap();
        // Another image, without /f, under the printable spelling.
        ok(tool("mkfs.btrfs")
            .args(["-q", "--size", "256M"])
            .arg(s.dir.join("v\u{fffd}.img")));
        let dest = s.dir.join("out");
        let out = odd.run(verb, &dest);
        assert!(out.status.success(), "{verb}: {}", stderr(&out));
        let want: &[u8] = if verb == "xattr" { b"value" } else { b"" };
        assert_eq!(read_small_file(&dest).unwrap(), want, "{verb}");
    }
}

/// A readable image is exported whatever holds its lock, to a file or to
/// stdout: nothing is said about the lock, so nothing can fail by saying it.
#[test]
fn an_export_does_not_ask_for_the_lock() {
    let s = Source::new("out-locked");
    let held = fs::File::open(&s.image).unwrap();
    held.try_lock().unwrap();
    let mut failed = Vec::new();
    for dest in [PathBuf::from("-"), s.dir.join("out")] {
        let export = || {
            let mut cmd = tool("fs.btrfs");
            cmd.arg(&s.image).args(["export", "/f"]).arg(&dest);
            if dest != Path::new("-") {
                cmd.arg("--replace");
            }
            cmd
        };
        let out = ok(&mut export());
        if !stderr(&out).is_empty() {
            failed.push(format!("{}: {}", dest.display(), stderr(&out)));
        }
        // A warning that cannot be written must not stop the export.
        if cfg!(target_os = "linux") {
            let full = fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap();
            let status = export()
                .stdout(std::process::Stdio::null())
                .stderr(full)
                .status()
                .unwrap();
            if !status.success() {
                failed.push(format!("{}, stderr full: {status}", dest.display()));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A writable verb opens the image named by the exact path bytes, not by its
/// printable spelling with U+FFFD substituted for the invalid byte.
#[test]
fn a_writable_verb_opens_the_image_whose_name_is_not_text() {
    let s = Source::new("odd-write");
    let mut odd = s.dir.clone().into_os_string().into_vec();
    odd.extend_from_slice(b"/v\xff.img");
    let odd = PathBuf::from(std::ffi::OsString::from_vec(odd));
    fs::rename(&s.image, &odd).unwrap();
    // A decoy volume under the printable spelling, without /newdir.
    let decoy = s.dir.join("v\u{fffd}.img");
    ok(tool("mkfs.btrfs")
        .args(["-q", "--size", "256M"])
        .arg(&decoy));
    let out = tool("fs.btrfs")
        .arg(&odd)
        .args(["mkdir", "/newdir"])
        .output()
        .unwrap();
    assert!(out.status.success(), "mkdir on odd path: {}", stderr(&out));
    let listed = |image: &Path| -> String {
        let out = tool("fs.btrfs")
            .arg(image)
            .args(["ls", "/"])
            .output()
            .unwrap();
        assert!(out.status.success(), "ls: {}", stderr(&out));
        stdout(&out)
    };
    assert!(
        listed(&odd).contains("\"name\": \"newdir\""),
        "mkdir changed another image, not the one named"
    );
    assert!(
        !listed(&decoy).contains("\"name\": \"newdir\""),
        "mkdir changed the image under the printable spelling"
    );
}

/// fsck.btrfs opens the image named by the exact path bytes, not by its
/// printable spelling with U+FFFD substituted for the invalid byte.
#[test]
fn fsck_checks_the_image_whose_name_is_not_text() {
    let dir = scratch_dir("odd-fsck");
    let plain = dir.join("v.img");
    ok(tool("mkfs.btrfs")
        .args(["-q", "--size", "256M"])
        .arg(&plain));
    let mut odd = dir.clone().into_os_string().into_vec();
    odd.extend_from_slice(b"/v\xff.img");
    let odd = PathBuf::from(std::ffi::OsString::from_vec(odd));
    fs::rename(&plain, &odd).unwrap();
    // A non-Btrfs decoy under the printable spelling: opening it is an
    // operational error (exit 8), not a clean volume (exit 0).
    fs::write(dir.join("v\u{fffd}.img"), b"not btrfs").unwrap();
    let out = tool("fsck.btrfs").arg(&odd).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "fsck: {}", stderr(&out));
    assert!(
        stdout(&out).contains("\"clean\": true"),
        "fsck did not check the image named: {}",
        stdout(&out)
    );
}
