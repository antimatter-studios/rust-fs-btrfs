//! rust-fs-core's conformance checks for the three layers, over this
//! driver's kernel-made fixtures and damaged copies of them.
//!
//! The checks hold the driver to the contract's shape: bounds refused,
//! flags and refusals agreeing, the layers agreeing about the same bytes,
//! every reachable file reading back its length, and every candidate's walk
//! rebuilding the file's bytes. Whether those bytes are the right ones is
//! `layers_oracle.rs`'s, against btrfs-progs.

use fs_btrfs::layers::BtrfsVolume;
use fs_btrfs_test_support::{copy_fixture_image, fixture, sha256_hex, temp_path};
use fs_core::layers::conformance::{self, Limits};
use fs_core::layers::{CandidateState, Device, JoinedSource, OpenVolume, Salvage, WalkEnd};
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

/// A two-device pool whose data chunk is RAID0: a 4 MiB file's extent is
/// spread over both devices. The fixture is the kernel-made two-device
/// RAID1 pool with its data chunk item rewritten from RAID1 to RAID0, and
/// big.bin's bytes laid out in the RAID0 rows that item now describes.
fn two_device_raid0_pool() -> (
    std::sync::Arc<dyn fs_core::BlockRead>,
    std::sync::Arc<dyn fs_core::BlockRead>,
    u64,
) {
    use fs_btrfs::btree::{TreeBlock, TreeGeometry, LEAF_DATA_OFFSET};
    use fs_btrfs::chunk::{block_group, key_type, objectid};
    use fs_btrfs::salvage::{
        best_copy, build_chunk_map, collect_inodes, read_root_items, root_tree_candidates,
        superblock_copies, Layout,
    };
    use fs_btrfs::tree_write::stamp_checksum;

    let dir = PathBuf::from(temp_path!("layers-multidevice"));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("btrfs-pool-a.img");
    let b = dir.join("btrfs-pool-b.img");
    copy_fixture_image(fixture("btrfs-pool-a.img"), &a).unwrap();
    copy_fixture_image(fixture("btrfs-pool-b.img"), &b).unwrap();

    let device = FileDevice::open(&a).unwrap();
    let copies = superblock_copies(&device);
    let sb = best_copy(&copies).unwrap().superblock.clone().unwrap();
    let layout = Layout::new(&sb, build_chunk_map(&device, &sb).map);
    let nodesize = u64::from(sb.nodesize);
    let runs = layout.physical_runs(sb.chunk_root, nodesize, 0).unwrap();
    let physical = runs[0].0;
    let root = root_tree_candidates(&copies)[0].tree_root;
    let (roots, _) = read_root_items(&device, &layout, root);
    let fs_root = roots.iter().find(|r| r.objectid == 5).unwrap().pointer();
    let inodes = collect_inodes(&device, &layout, fs_root);
    let record = inodes
        .inodes
        .values()
        .find(|record| record.names.iter().any(|name| name.name == b"big.bin"))
        .expect("big.bin inode record");
    let extent = record.extents.first().expect("big.bin extent").item.clone();
    drop(device);

    let file = OpenOptions::new().read(true).write(true).open(&a).unwrap();
    let mut bytes = vec![0u8; nodesize as usize];
    file.read_exact_at(&mut bytes, physical).unwrap();
    let geom = TreeGeometry::from_superblock(&sb);
    let block = TreeBlock::parse(bytes.clone(), sb.chunk_root, &geom).unwrap();
    let item = block
        .body
        .items()
        .unwrap()
        .iter()
        .find(|item| {
            item.key.key_type == key_type::CHUNK_ITEM
                && item.key.objectid == objectid::FIRST_CHUNK_TREE
                && block.item_data(item).is_some_and(|data| {
                    if data.len() < 32 {
                        return false;
                    }
                    let kind = u64::from_le_bytes(data[24..32].try_into().unwrap());
                    kind & block_group::DATA != 0 && kind & block_group::RAID1 != 0
                })
        })
        .expect("a RAID1 data chunk item");
    let chunk = block.item_data(item).unwrap();
    let chunk_logical = item.key.offset;
    let stripe_len = u64::from_le_bytes(chunk[16..24].try_into().unwrap());
    let stripes: Vec<(u64, u64)> =
        (0..usize::from(u16::from_le_bytes(chunk[44..46].try_into().unwrap())))
            .map(|index| {
                let at = 48 + index * 32;
                (
                    u64::from_le_bytes(chunk[at..at + 8].try_into().unwrap()),
                    u64::from_le_bytes(chunk[at + 8..at + 16].try_into().unwrap()),
                )
            })
            .collect();
    let at = LEAF_DATA_OFFSET + item.offset as usize + 24;
    let kind = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let raid0 = (kind & !block_group::RAID1) | block_group::RAID0;
    bytes[at..at + 8].copy_from_slice(&raid0.to_le_bytes());
    stamp_checksum(&mut bytes, &sb);
    file.write_all_at(&bytes, physical).unwrap();

    // Lay big.bin's bytes out in the RAID0 rows the patched chunk names.
    let first = stripes
        .iter()
        .find(|(devid, _)| *devid == 1)
        .expect("device 1 stripe");
    let mut original = vec![0u8; extent.num_bytes as usize];
    file.read_exact_at(
        &mut original,
        first.1 + (extent.disk_bytenr + extent.offset - chunk_logical),
    )
    .unwrap();
    let b_file = OpenOptions::new().write(true).open(&b).unwrap();
    let mut done = 0u64;
    while done < extent.num_bytes {
        let within = extent.disk_bytenr + extent.offset + done - chunk_logical;
        let row = within / stripe_len;
        let stripe = (row as usize) % stripes.len();
        let local = (row / stripes.len() as u64) * stripe_len + within % stripe_len;
        let take = (stripe_len - within % stripe_len).min(extent.num_bytes - done);
        let target = if stripes[stripe].0 == 1 {
            &file
        } else {
            &b_file
        };
        target
            .write_all_at(
                &original[done as usize..(done + take) as usize],
                stripes[stripe].1 + local,
            )
            .unwrap();
        done += take;
    }
    drop(b_file);
    drop(file);

    let a = std::sync::Arc::new(FileDevice::open(&a).unwrap())
        as std::sync::Arc<dyn fs_core::BlockRead>;
    let b = std::sync::Arc::new(FileDevice::open(&b).unwrap())
        as std::sync::Arc<dyn fs_core::BlockRead>;
    (a, b, 512u64 << 20)
}

/// A file whose extent is spread over two devices is rebuilt byte for
/// byte from its walk, touching both devices of the joined source.
#[test]
fn a_file_spanning_two_devices_is_rebuilt_from_its_walk() {
    let (a, b, device_len) = two_device_raid0_pool();
    let joined = JoinedSource::new(vec![
        Device::declared("devid 1", device_len, a),
        Device::declared("devid 2", device_len, b),
    ])
    .expect("join devices");
    let adapter = fs_btrfs::layers::BtrfsAdapter::for_source(&joined);
    let salvage = Salvage::new(adapter, &joined);
    let candidates = salvage.all_candidates().unwrap();
    let candidate = candidates
        .iter()
        .find(|c| {
            c.name.as_deref() == Some("big.bin")
                && c.state == CandidateState::Live
                && c.size.is_some_and(|size| size > 0)
        })
        .expect("live big.bin candidate");
    let walk = salvage.walk_extents(candidate).unwrap();
    assert_eq!(walk.end, WalkEnd::Complete, "{walk:?}");
    let touched: Vec<u32> = walk
        .sources()
        .flat_map(|extent| joined.map().locate(extent).expect("mapped"))
        .map(|piece| piece.device)
        .collect();
    assert!(
        touched.contains(&0) && touched.contains(&1),
        "the walk touched devices {touched:?}"
    );
    let mut output = Vec::new();
    let report = salvage.materialize(&walk.plan(), &mut output).unwrap();
    assert_eq!(report.unreadable().count(), 0);
    let manifest = std::fs::read_to_string(fixture("btrfs-pool.manifest")).unwrap();
    let digest = manifest
        .lines()
        .find_map(|line| {
            let mut parts = line.split('\t');
            (parts.next()? == "/big.bin").then(|| parts.nth(1).map(str::to_owned))?
        })
        .expect("big.bin digest");
    assert_eq!(sha256_hex(&output), digest);
}

/// The two-device volume opens through the layers, reports both devices in
/// the joined source's map, and reads the kernel-written file.
#[test]
fn a_two_device_volume_joins_the_pool_and_reads_its_file() {
    use fs_core::layers::{Extent, FileAPI, PrimitiveAPI};

    let a = fixture("btrfs-pool-a.img");
    let b = fixture("btrfs-pool-b.img");
    let volume = BtrfsVolume::open_with_devices(
        FileDevice::open(&a).unwrap(),
        vec![FileDevice::open(&b).unwrap()],
    )
    .expect("open the two-device volume");
    let map = volume.devices();
    assert_eq!(map.devices.len(), 2);
    assert_eq!(map.devices[0].name, "devid 1");
    assert_eq!(map.devices[1].name, "devid 2");
    let device_len = 512u64 << 20;
    assert_eq!(map.devices[0].span, Extent::new(0, device_len));
    assert_eq!(map.devices[1].span, Extent::new(device_len, device_len));
    assert_eq!(volume.source().size_bytes(), 2 * device_len);

    let file = volume.lookup("/big.bin").expect("big.bin");
    let mut bytes = Vec::new();
    volume.copy_to(&file, &mut bytes).unwrap();
    let manifest = std::fs::read_to_string(fixture("btrfs-pool.manifest")).unwrap();
    let digest = manifest
        .lines()
        .find_map(|line| {
            let mut parts = line.split('\t');
            (parts.next()? == "/big.bin").then(|| parts.nth(1).map(str::to_owned))?
        })
        .expect("big.bin digest");
    assert_eq!(sha256_hex(&bytes), digest);
}
