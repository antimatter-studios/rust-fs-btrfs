//! A log with a hashed directory range (`DIR_LOG_ITEM`), made by a real
//! kernel, replays as that kernel replays it (#817, REPLAY-02).
//!
//! Linux 5.17 stopped logging `DIR_ITEM` entries and their hashed ranges
//! (commit 339d035424), so no CI guest but Debian 11 (5.10) writes one.
//! `test-disks/research/hashed-log-fixture.sh` makes the volume there --
//! `/f` and its hard link `/g` and `/k` committed, `/g` removed and `/`
//! fsynced -- and keeps the image only when the native `dump-tree` of its
//! log shows a `DIR_LOG_ITEM` key. It refuses, with no image, on a kernel
//! that writes none (6.12, checked by the same workflow).
//!
//! THIS SUITE NEEDS THE DEBIAN 11 GUEST: its fixture exists only there,
//! and the twin it is compared with is 5.10's own replay. It is built only
//! with the `kernel-510-research-tests` feature, which the `Dirty-log
//! research` workflow turns on in its Debian 11 job, after building the
//! fixture into `test-disks/dirtylog/`; no other tier builds it.

// The read-only opener deprecated in 0.12.0 checks the replay committed,
// as the main suite's replay tests do.
#![allow(deprecated)]

use fs_btrfs::error::Error;
use fs_btrfs::fs::Filesystem;
use fs_btrfs_test_support::{
    assert_btrfs_check_clean, copy_sparse, fixture, guest_kernel_read_ok, guest_kernel_report,
    guest_kernel_write_ok, temp_path,
};
use fs_core::{BlockDevice, BlockRead, FileDevice};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const IMAGE: &str = "dirtylog/btrfs-dirty-log-hashed.img";
const TRANSCRIPT: &str = "dirtylog/btrfs-dirty-log-hashed.logdump";

/// Link counts, types and sizes of every path, as the kernel sees them.
const STATS: &str = r#"
cd "$MNT"
find . -mindepth 1 -printf 'stat\t%P\t%y %n %s\n' | sort
find . -mindepth 1 -type f -printf 'mtime\t%P\t%T@\n' | sort
find . -mindepth 1 ! -type d -links +1 -printf 'ino\t%P\t%i\n' | sort
"#;

fn parse(report: &str) -> BTreeMap<(String, String), String> {
    report
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut f = line.splitn(3, '\t');
            let kind = f.next().unwrap_or_default().to_string();
            let path = f.next().unwrap_or_default().to_string();
            ((kind, path), f.next().unwrap_or_default().to_string())
        })
        .collect()
}

fn kernel_view(image: &Path, what: &str) -> BTreeMap<(String, String), String> {
    let image = image.to_string_lossy();
    let mut view = guest_kernel_report(&image, what);
    view.extend(parse(&guest_kernel_read_ok(&image, what, STATS)));
    view
}

/// The image's fsid and log root, from its raw superblock bytes, so the
/// transcript is bound to this image without this crate's parser.
fn superblock_identity(image: &Path) -> (String, u64) {
    let sb = fs_btrfs_test_support::read_image_region(image, 0x1_0000, 0x68).unwrap();
    assert_eq!(
        &sb[0x40..0x48],
        b"_BHRfS_M",
        "no btrfs superblock in {image:?}"
    );
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let f = &sb[0x20..0x30];
    let fsid = format!(
        "{}-{}-{}-{}-{}",
        hex(&f[0..4]),
        hex(&f[4..6]),
        hex(&f[6..8]),
        hex(&f[8..10]),
        hex(&f[10..16])
    );
    (fsid, u64::from_le_bytes(sb[0x60..0x68].try_into().unwrap()))
}

#[test]
fn a_kernel_made_hashed_range_log_replays_as_the_kernel_does() {
    let image = fixture(IMAGE);
    let transcript = std::fs::read_to_string(fixture(TRANSCRIPT)).unwrap();

    // The input is authentic: the native transcript is of this image, a
    // 5.10 kernel wrote it, and its log holds a hashed range and the
    // hashed entries in it.
    let (fsid, log_root) = superblock_identity(&image);
    assert!(log_root != 0, "the fixture holds no log");
    assert!(
        transcript
            .lines()
            .any(|l| l.trim() == format!("fs uuid {fsid}")),
        "the transcript is not of this image (fsid {fsid})"
    );
    assert!(
        transcript.contains(&format!("leaf {log_root} ")),
        "the transcript prints no block at the image's log root {log_root}"
    );
    assert!(
        transcript
            .lines()
            .next()
            .is_some_and(|l| l.contains("kernel 5.10.")),
        "the fixture was not made by a 5.10 kernel: {:?}",
        transcript.lines().next()
    );
    for key in [
        "(256 DIR_LOG_ITEM ",
        "(256 DIR_LOG_INDEX ",
        "(256 DIR_ITEM ",
    ] {
        assert!(
            transcript.contains(key),
            "the native log holds no {key} key"
        );
    }

    // The kernel's replay, the twin.
    let theirs = PathBuf::from(temp_path!("hashed-kernel-replay.img"));
    copy_sparse(&image, &theirs).unwrap();
    guest_kernel_write_ok(&theirs.to_string_lossy(), "hashed: kernel replay", "true");

    // This crate's replay.
    let ours = PathBuf::from(temp_path!("hashed-our-replay.img"));
    copy_sparse(&image, &ours).unwrap();
    {
        let dev = Arc::new(FileDevice::open_rw(&ours).unwrap());
        let fs = Filesystem::mount_rw(dev as Arc<dyn BlockDevice>)
            .unwrap_or_else(|e| panic!("a read-write mount should replay the hashed log: {e}"));
        assert_eq!(fs.superblock().log_root, 0, "the replay left a log");
    }
    let reopened =
        Filesystem::mount(Arc::new(FileDevice::open(&ours).unwrap()) as Arc<dyn BlockRead>);
    assert!(
        !matches!(reopened, Err(Error::DirtyLog)),
        "the replay was not committed"
    );
    drop(reopened);

    assert_btrfs_check_clean(&theirs, "hashed: the kernel's replay");
    assert_btrfs_check_clean(&ours, "hashed: this crate's replay");
    let theirs_view = kernel_view(&theirs, "hashed: the kernel's replay");
    let ours_view = kernel_view(&ours, "hashed: this crate's replay");
    let _ = std::fs::remove_file(&theirs);
    let _ = std::fs::remove_file(&ours);

    // What the kernel's replay is: /g gone, /f with one link, /k kept.
    let has = |p: &str| theirs_view.keys().any(|(_, path)| path == p);
    assert!(
        has("f") && has("k"),
        "the kernel's replay lost a name: {theirs_view:?}"
    );
    assert!(
        !has("g"),
        "the kernel's replay kept the removed name: {theirs_view:?}"
    );

    let mut keys: Vec<_> = ours_view.keys().chain(theirs_view.keys()).collect();
    keys.sort();
    keys.dedup();
    let differ: Vec<String> = keys
        .into_iter()
        .filter(|k| ours_view.get(*k) != theirs_view.get(*k))
        .map(|k| {
            format!(
                "{} {}: ours {:?}, the kernel's {:?}",
                k.0,
                k.1,
                ours_view.get(k),
                theirs_view.get(k)
            )
        })
        .collect();
    assert!(
        differ.is_empty(),
        "this crate's replay of the hashed log differs from 5.10's:\n{}",
        differ.join("\n")
    );
}
