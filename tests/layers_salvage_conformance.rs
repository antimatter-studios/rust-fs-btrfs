//! rust-fs-core's salvage conformance set (`conformance::salvage::run_sources`)
//! over a small kernel-written volume and damaged views of it.
//!
//! The set reads every image as a source, so the healthy volume stays in
//! its image file and each damaged case is an `Overlay` holding only the
//! bytes it damages. The volume is small all the same, because the set
//! reads it many times over: `mkfs.btrfs --mixed` makes 16 MiB (the
//! smallest a non-mixed volume can be is 109 MiB), and the kernel, in the
//! harness VM, writes plain, inline, sparse, nested and zstd-compressed
//! files into it, with a hard link and a symbolic link. The damaged views
//! break the primary superblock's checksum, a filesystem tree leaf in every
//! copy, and make that leaf unreadable; each has to show its evidence on
//! the salvage path and be refused by the strict API.

use fs_btrfs::layers::{strict_read_source, BtrfsAdapter, LayerError};
use fs_btrfs::salvage::{
    best_copy, build_chunk_map, read_root_items, root_tree_candidates, superblock_copies,
    walk_tree, Layout,
};
use fs_btrfs_test_support::guest_kernel_write_ok;
use fs_btrfs_test_support::{oracle, temp_path};
use fs_core::layers::conformance::salvage::{
    run_sources, DamagedSource, Evidence, Overlay, SourceDriver,
};
use fs_core::layers::{DamageKind, Extent};
use fs_core::{BlockRead, FileDevice};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const MIB: u64 = 1 << 20;
/// The volume's size: the smallest `mkfs.btrfs --mixed` makes.
const IMAGE_BYTES: u64 = 16 * MIB;

/// The files the kernel writes: plain, inline, sparse, nested, compressed,
/// a hard link and a symbolic link.
const FILL: &str = r#"
mkdir -p "$MNT/sub/deeper" "$MNT/z"
btrfs property set "$MNT/z" compression zstd
printf 'small and inline\n' > "$MNT/inline.txt"
head -c 300000 /dev/urandom > "$MNT/plain.bin"
python3 -c "print('salvage conformance ' * 20000)" > "$MNT/z/compressed.txt"
printf 'compressed but short %0100d\n' 0 > "$MNT/z/short.txt"
truncate -s 1M "$MNT/sparse.bin"
printf 'tail' | dd of="$MNT/sparse.bin" bs=1 seek=900000 conv=notrunc status=none
printf 'nested\n' > "$MNT/sub/deeper/file.txt"
ln "$MNT/plain.bin" "$MNT/sub/plain-link.bin"
ln -s ../inline.txt "$MNT/sub/link"
sync
"#;

/// The healthy image's file, made once per test process.
fn healthy_image() -> &'static Path {
    static IMAGE: OnceLock<PathBuf> = OnceLock::new();
    IMAGE.get_or_init(|| {
        let dir = PathBuf::from(temp_path!("layers-salvage-conformance"));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("small.img");
        std::fs::File::create(&image)
            .unwrap()
            .set_len(IMAGE_BYTES)
            .unwrap();
        let made = oracle("mkfs.btrfs")
            .args(["-f", "-q", "--mixed"])
            .arg(&image)
            .output();
        assert!(
            made.status.success(),
            "mkfs.btrfs: {}",
            String::from_utf8_lossy(&made.stderr)
        );
        guest_kernel_write_ok(&image.to_string_lossy(), "fill the small volume", FILL);
        image
    })
}

/// The healthy image, opened read-only as a source.
fn healthy_source() -> Arc<dyn BlockRead> {
    Arc::new(FileDevice::open(healthy_image()).unwrap())
}

/// `source`'s byte at `offset`, with every bit flipped.
fn flipped(source: &dyn BlockRead, offset: u64) -> [u8; 1] {
    let mut byte = [0u8];
    source.read_at(offset, &mut byte).unwrap();
    [byte[0] ^ 0xff]
}

/// Every physical copy of the first filesystem tree leaf that holds inode
/// items, in the healthy image.
fn fs_leaf_copies(source: &dyn BlockRead) -> (Vec<u64>, u64) {
    let copies = superblock_copies(source);
    let sb = best_copy(&copies).unwrap().superblock.clone().unwrap();
    let layout = Layout::new(&sb, build_chunk_map(source, &sb).map);
    let (roots, _) = read_root_items(source, &layout, root_tree_candidates(&copies)[0].tree_root);
    let fs = roots.iter().find(|r| r.objectid == 5).unwrap();
    let mut target = None;
    walk_tree(source, &layout, fs.pointer(), &mut |leaf| {
        if leaf
            .items()
            .iter()
            .any(|i| i.key.key_type == 1 && i.key.objectid >= 256)
        {
            target = Some(leaf.logical);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    let leaf = target.expect("a leaf holding inode items");
    let nodesize = u64::from(sb.nodesize);
    let physical = (0..layout.copies(leaf))
        .map(|mirror| layout.chunks.map_mirror(leaf, mirror).unwrap().physical)
        .collect();
    (physical, nodesize)
}

struct Btrfs;

impl SourceDriver for Btrfs {
    type Adapter = BtrfsAdapter;
    type StrictError = LayerError;

    fn salvage(&self, source: &dyn BlockRead) -> BtrfsAdapter {
        BtrfsAdapter::for_source(source)
    }

    fn strict(&self, source: Arc<dyn BlockRead>) -> Result<(), LayerError> {
        strict_read_source(source)
    }

    fn healthy(&self) -> Arc<dyn BlockRead> {
        healthy_source()
    }

    fn damaged(&self, healthy: &Arc<dyn BlockRead>) -> Vec<DamagedSource> {
        let (leaf_copies, nodesize) = fs_leaf_copies(healthy.as_ref());

        let checksum = 0x1_0000 + 0x12b;
        let primary =
            Overlay::new(Arc::clone(healthy)).patch(checksum, flipped(healthy.as_ref(), checksum));

        let mut leaf = Overlay::new(Arc::clone(healthy));
        for &at in &leaf_copies {
            let last = at + nodesize - 1;
            leaf = leaf.patch(last, flipped(healthy.as_ref(), last));
        }

        let mut unreadable = DamagedSource::new(
            "a filesystem tree leaf unreadable in every copy",
            Arc::clone(healthy),
            Evidence::Damage(DamageKind::Unreadable),
        );
        for &at in &leaf_copies {
            unreadable = unreadable.unreadable(Extent::new(at, nodesize));
        }

        vec![
            DamagedSource::new(
                "the primary superblock's checksum broken",
                Arc::new(primary),
                Evidence::Damage(DamageKind::Checksum),
            ),
            DamagedSource::new(
                "a filesystem tree leaf broken in every copy",
                Arc::new(leaf),
                Evidence::FailedCandidate,
            ),
            unreadable,
        ]
    }
}

#[test]
fn the_salvage_adapter_conforms() {
    run_sources(&Btrfs).assert_conforms();
}
