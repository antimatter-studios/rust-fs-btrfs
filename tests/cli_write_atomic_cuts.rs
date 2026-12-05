//! `fs.btrfs write --atomic` cut after every write it makes (#899): the
//! sweep is `tests/common/atomic_cuts.rs`, over the command's own code.
//! At every cut PATH is the old file, untouched, or the new one, whole,
//! with the old mode, owner, flags and extended attributes and new times;
//! a part-written staged file is 0600 with no set-id bit, capability or
//! other attribute. `btrfs check` grades the commit points in
//! `cli_write_atomic_check.rs`.

#![allow(deprecated)]

use crate::atomic_cuts::{mount, mount_rw, pattern, prepared, sweep, sweep_with, Old};
use crate::cli_btrfs::atomic;
use fs_core::{BlockRead, FileDevice};
use std::sync::Arc;

#[test]
fn an_atomic_write_cut_after_any_write_leaves_the_old_file_or_the_new() {
    let swept = sweep(
        "atomic-cut-cow",
        Old::Plain,
        &pattern(70_000, 1),
        &pattern(45_000, 2),
    );
    assert!(swept.commits.len() >= 4, "{} commits", swept.commits.len());
}

/// A NODATACOW file is replaced by a new inode, never written in place,
/// so the cut leaves the old file or the new one there too. What this
/// library can put in a new NODATACOW file is nothing (#900), so the
/// contents here are empty, and the NODATACOW flag must survive.
#[test]
fn an_atomic_write_of_a_nodatacow_file_cut_after_any_write_leaves_old_or_new() {
    sweep("atomic-cut-nodatacow", Old::NoDataCow, &[], &[]);
}

/// A 1 MiB old file in two extents, one reflinked into another file, and
/// new contents past the 4 MiB the command writes per call: the rename
/// releases only `/d/f`'s references, and `/d/r` keeps the old bytes.
#[test]
fn an_atomic_write_over_a_large_reflinked_file_cut_after_any_write_leaves_old_or_new() {
    let old = pattern(1 << 20, 3);
    let new = pattern((4 << 20) + 12_345, 4);
    sweep("atomic-cut-reflinked", Old::Reflinked, &old, &new);
}

/// The sweep can fail: a publish that removes PATH before renaming the
/// staged file over it leaves a cut with no PATH at all.
#[test]
#[should_panic(expected = "PATH is gone")]
fn the_sweep_catches_a_publish_that_unlinks_before_it_renames() {
    sweep_with(
        "atomic-cut-broken",
        Old::Plain,
        &pattern(20_000, 5),
        &pattern(9_000, 6),
        |dev, plan, _path, data, stage| {
            let mut fs = fs_btrfs::Filesystem::mount_rw(dev).unwrap();
            let ino = fs.create(plan.dir, stage, 0o600, 0, 0).unwrap();
            fs.write(ino, 0, data).unwrap();
            fs.unlink(plan.dir, &plan.name).unwrap();
            fs.rename(plan.dir, stage, plan.dir, &plan.name).unwrap();
        },
    );
}

/// The sweep can fail: a staged file given the old file's set-id mode and
/// capability before its bytes is caught at the cuts in between.
#[test]
#[should_panic(expected = "staged file mode")]
fn the_sweep_catches_a_staged_file_privileged_before_its_bytes() {
    sweep_with(
        "atomic-cut-privileged",
        Old::Plain,
        &pattern(20_000, 7),
        &pattern(9_000, 8),
        |dev, plan, _path, data, stage| {
            let mut fs = fs_btrfs::Filesystem::mount_rw(dev).unwrap();
            let ino = fs
                .create(plan.dir, stage, plan.old.mode & 0o7777, 1000, 1001)
                .unwrap();
            fs.write(ino, 0, data).unwrap();
            fs.rename(plan.dir, stage, plan.dir, &plan.name).unwrap();
        },
    );
}

#[test]
fn bytes_for_a_nodatacow_file_are_refused_before_anything_is_written() {
    let image = prepared("atomic-nodatacow-bytes", Old::NoDataCow, &[]);
    let fs = mount(Arc::new(FileDevice::open(image.path()).unwrap()) as Arc<dyn BlockRead>);
    assert!(atomic::plan(&fs, b"/d/f", 0).is_ok());
    let e = atomic::plan(&fs, b"/d/f", 1).unwrap_err();
    assert_eq!(e.code, 3, "{}", e.message);
    assert!(e.message.contains("is NODATACOW"), "{}", e.message);
}

#[test]
fn a_file_with_two_names_is_refused_with_the_issues_message() {
    let image = prepared("atomic-two-names", Old::Plain, &pattern(5000, 9));
    let mut fs = mount_rw(image.path());
    let f = fs.lookup_path("/d/f").unwrap();
    let dir = fs.lookup_path("/d").unwrap().ino;
    fs.link(f.ino, dir, b"g").unwrap();
    let fs = mount(Arc::new(FileDevice::open(image.path()).unwrap()) as Arc<dyn BlockRead>);
    let e = atomic::plan(&fs, b"/d/f", 1).unwrap_err();
    assert_eq!(e.code, 3, "{}", e.message);
    assert_eq!(
        e.message,
        "--atomic: /d/f has 2 names; replacing one would leave the others on the old \
         contents; nothing was written"
    );
}

/// PATH no longer what the plan saw (here, a plan naming another inode):
/// nothing is published, the staged file is removed, PATH is untouched.
#[test]
fn a_file_changed_since_the_plan_is_not_replaced() {
    let old = pattern(5000, 10);
    let image = prepared("atomic-recheck", Old::Plain, &old);
    let mut plan = {
        let fs = mount(Arc::new(FileDevice::open(image.path()).unwrap()) as Arc<dyn BlockRead>);
        atomic::plan(&fs, b"/d/f", 3).unwrap()
    };
    plan.old.ino += 1000;
    let dev = Arc::new(FileDevice::open_rw(image.path()).unwrap());
    let stage = atomic::staged_name();
    let e = atomic::replace(dev, &plan, b"/d/f", b"new", &stage).unwrap_err();
    assert!(
        e.message.contains("changed since it was checked"),
        "{}",
        e.message
    );
    let fs = mount(Arc::new(FileDevice::open(image.path()).unwrap()) as Arc<dyn BlockRead>);
    assert_eq!(fs.read_path("/d/f").unwrap(), old);
    let names: Vec<_> = fs
        .list_path("/d")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec![b"f".to_vec()]);
}

/// A staging name an earlier run left is named, and nothing is written.
#[test]
fn a_staging_name_already_taken_is_named_in_the_refusal() {
    let image = prepared("atomic-taken", Old::Plain, &pattern(5000, 11));
    let stage = atomic::staged_name();
    let plan = {
        let mut fs = mount_rw(image.path());
        let dir = fs.lookup_path("/d").unwrap().ino;
        fs.create(dir, &stage, 0o600, 0, 0).unwrap();
        atomic::plan(&fs, b"/d/f", 3).unwrap()
    };
    let before = fs_btrfs_test_support::snapshot_image(image.path()).unwrap();
    let dev = Arc::new(FileDevice::open_rw(image.path()).unwrap());
    let e = atomic::replace(dev, &plan, b"/d/f", b"new", &stage).unwrap_err();
    assert_eq!(e.code, 4, "{}", e.message);
    assert!(
        e.message
            .contains(&String::from_utf8_lossy(&stage).into_owned()),
        "{}",
        e.message
    );
    fs_btrfs_test_support::assert_image_unchanged(image.path(), &before, "a taken staging name");
}

/// An old file a snapshot shares: the rename releases the top level's
/// references only, and the snapshot keeps the old bytes.
#[test]
fn an_atomic_write_over_a_file_a_snapshot_shares_leaves_the_snapshot_its_bytes() {
    let old = pattern(20_000, 12);
    let image = prepared("atomic-snapshot-shared", Old::Plain, &old);
    {
        let mut fs = mount_rw(image.path());
        let root = fs.root_inode().unwrap().ino;
        fs.create_snapshot(5, root, b"snap", true).unwrap();
    }
    let plan = {
        let fs = mount(Arc::new(FileDevice::open(image.path()).unwrap()) as Arc<dyn BlockRead>);
        atomic::plan(&fs, b"/d/f", 3).unwrap()
    };
    let dev = Arc::new(FileDevice::open_rw(image.path()).unwrap());
    atomic::replace(dev, &plan, b"/d/f", b"new", &atomic::staged_name()).unwrap();
    let fs = mount(Arc::new(FileDevice::open(image.path()).unwrap()) as Arc<dyn BlockRead>);
    assert_eq!(fs.read_path("/d/f").unwrap(), b"new");
    let names: Vec<_> = fs
        .list_path("/d")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec![b"f".to_vec()]);
    let snap = fs.resolve_path_bytes(b"/snap/d/f").unwrap();
    assert_eq!(snap.fs(&fs).read_file(snap.inode.ino).unwrap(), old);
}
