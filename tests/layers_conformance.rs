//! rust-fs-core's conformance checks for the three layers, over this
//! driver's kernel-made fixtures and damaged copies of them.
//!
//! The checks hold the driver to the contract's shape: bounds refused,
//! flags and refusals agreeing, the layers agreeing about the same bytes,
//! every reachable file reading back its length, and every candidate's walk
//! rebuilding the file's bytes. Whether those bytes are the right ones is
//! `layers_oracle.rs`'s, against btrfs-progs.

use fs_btrfs::layers::BtrfsVolume;
use fs_btrfs_test_support::{copy_fixture_image, fixture, temp_path};
use fs_core::layers::conformance::{self, Limits};
use fs_core::layers::OpenVolume;
use fs_core::FileDevice;
use std::fs::OpenOptions;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

fn limits() -> Limits {
    Limits::default()
}

const HEALTHY: &[&str] = &[
    "btrfs-rich.img",
    "btrfs-comp-zlib.img",
    "btrfs-comp-lzo.img",
    "btrfs-comp-zstd.img",
    "btrfs-subvol.img",
    "btrfs-dup.img",
    "btrfs-mixed.img",
    "btrfs-node16k.img",
    "btrfs-csum-sha256.img",
    "btrfs-nodatacow.img",
];

/// Every healthy fixture passes the volume, primitive and file checks, and
/// its candidates' walks rebuild its files.
#[test]
fn healthy_fixtures_conform() {
    let mut failed = Vec::new();
    for name in HEALTHY {
        let image = fixture(name);
        let volume = BtrfsVolume::open(FileDevice::open(&image).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut report = conformance::check_healthy(&volume, &[], &limits());
        report.merge(conformance::check_files_against_candidates(
            &volume,
            &limits(),
        ));
        for check in report.failures() {
            failed.push(format!("{name}: {} {}", check.name, check.detail));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

fn scratch(name: &str, tag: &str) -> PathBuf {
    let dir = PathBuf::from(temp_path!("layers-conformance-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    let image = dir.join(name);
    copy_fixture_image(fixture(name), &image).unwrap();
    image
}

/// The copy of the filesystem tree's root block that `mirror` names.
fn fs_root_physical(image: &Path) -> (Vec<u64>, u64) {
    use fs_btrfs::salvage::{
        best_copy, build_chunk_map, read_root_items, root_tree_candidates, superblock_copies,
        Layout,
    };
    let device = FileDevice::open(image).unwrap();
    let copies = superblock_copies(&device);
    let sb = best_copy(&copies).unwrap().superblock.clone().unwrap();
    let layout = Layout::new(&sb, build_chunk_map(&device, &sb).map);
    let (roots, _) = read_root_items(&device, &layout, root_tree_candidates(&copies)[0].tree_root);
    let fs = roots.iter().find(|r| r.objectid == 5).unwrap();
    let physical = (0..layout.copies(fs.bytenr))
        .map(|m| layout.chunks.map_mirror(fs.bytenr, m).unwrap().physical)
        .collect();
    (physical, u64::from(sb.nodesize))
}

/// Damaged copies open for salvage and pass the damaged checks: the
/// primary superblock's checksum broken, the filesystem tree's root block
/// broken in every copy, and the image cut at 64 MiB.
#[test]
fn damaged_copies_conform() {
    let primary = scratch("btrfs-comp-zstd.img", "primary");
    let file = OpenOptions::new().write(true).open(&primary).unwrap();
    file.write_all_at(b"X", 0x1_0000 + 0x12b).unwrap();

    let leaf = scratch("btrfs-comp-zstd.img", "fs-root");
    let (copies, nodesize) = fs_root_physical(&leaf);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&leaf)
        .unwrap();
    for at in copies {
        let mut byte = [0u8];
        file.read_exact_at(&mut byte, at + nodesize - 1).unwrap();
        file.write_all_at(&[byte[0] ^ 0xff], at + nodesize - 1)
            .unwrap();
    }

    let truncated = scratch("btrfs-comp-zstd.img", "truncated");
    OpenOptions::new()
        .write(true)
        .open(&truncated)
        .unwrap()
        .set_len(64 << 20)
        .unwrap();

    for image in [primary, leaf, truncated] {
        let volume = BtrfsVolume::open_for_salvage(FileDevice::open(&image).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", image.display()));
        let report = conformance::check_damaged(&volume, &limits());
        assert!(report.passed(), "{}:\n{report}", image.display());
    }
}

/// Salvage opens the committed namespace while retaining the dirty-log notice.
#[test]
fn salvage_browses_committed_trees_and_reports_unreplayed_log() {
    use fs_btrfs::layers::LayerError;
    use fs_core::layers::{FileAPI, VolumeAPI};

    let image = fixture("dirtylog/btrfs-dirty-log.img");
    assert!(matches!(
        BtrfsVolume::open(FileDevice::open(&image).unwrap()),
        Err(LayerError::Btrfs(fs_btrfs::error::Error::DirtyLog))
    ));
    let volume = BtrfsVolume::open_for_salvage(FileDevice::open(&image).unwrap()).unwrap();
    let file = volume.lookup("/durable.txt").expect("committed file");
    let mut bytes = Vec::new();
    volume.copy_to(&file, &mut bytes).unwrap();
    assert_eq!(bytes, b"committed by a sync\n");
    assert!(volume.lookup("/fsynced.txt").is_err());
    assert!(volume.support().unwrap().files);
    assert!(volume
        .health()
        .unwrap()
        .findings
        .iter()
        .any(|finding| { finding.detail.contains("unreplayed log tree") }));
}

/// Ignoring a dirty log must not hide another reason to refuse the namespace.
#[test]
fn dirty_log_salvage_reports_a_separate_mount_refusal() {
    use fs_btrfs::layers::LayerError;
    use fs_btrfs::super_write::stamp_checksum;
    use fs_btrfs::superblock::{offsets, super_flags, Superblock, SUPER_INFO_SIZE, SUPER_OFFSETS};
    use fs_core::layers::{FileAPI, VolumeAPI};

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let scratch = Scratch(PathBuf::from(temp_path!("dirty-log-metadump")));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let image = scratch.0.join("image.img");
    copy_fixture_image(fixture("dirtylog/btrfs-dirty-log.img"), &image).unwrap();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&image)
        .unwrap();
    let size = file.metadata().unwrap().len();
    for &offset in &SUPER_OFFSETS {
        if offset + SUPER_INFO_SIZE as u64 > size {
            continue;
        }
        let mut raw = vec![0; SUPER_INFO_SIZE];
        file.read_exact_at(&mut raw, offset).unwrap();
        let sb = Superblock::parse_at(&raw, offset).unwrap();
        let flags = sb.flags | super_flags::METADUMP;
        raw[offsets::FLAGS..offsets::FLAGS + 8].copy_from_slice(&flags.to_le_bytes());
        stamp_checksum(&mut raw, sb.csum_type);
        file.write_all_at(&raw, offset).unwrap();
    }
    drop(file);
    assert!(matches!(
        BtrfsVolume::open(FileDevice::open(&image).unwrap()),
        Err(LayerError::Btrfs(fs_btrfs::error::Error::DirtyLog))
    ));
    let volume = BtrfsVolume::open_for_salvage(FileDevice::open(&image).unwrap()).unwrap();
    let support = volume.support().unwrap();
    assert!(
        !support.files,
        "a metadata-only dump cannot expose file data"
    );
    assert!(
        support
            .unsupported
            .iter()
            .any(|reason| reason.contains("metadata-only dump")),
        "{support:?}"
    );
    assert!(volume.root().is_err());
    assert!(volume
        .health()
        .unwrap()
        .findings
        .iter()
        .any(|finding| finding.detail.contains("unreplayed log tree")));
}
