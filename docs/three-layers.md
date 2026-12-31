# The three API layers, mapped onto this crate

Every rust-fs driver exposes the same three layers, defined as traits in
rust-fs-core:

| Layer | What it does |
|---|---|
| **VolumeAPI** | Open, bytes, geometry, superblock and its copies, health of the volume as a whole |
| **PrimitiveAPI** | Read-only access to the on-disk structures that survives damage, plus the salvage verbs |
| **FileAPI** | Browse, read and copy on a healthy volume |

The tables map the shared entry points and the Btrfs-specific tools that
back them. Write access remains in `Filesystem::mount_rw` and the crate's
`BlockDevice` paths.

## Where each layer is implemented

`src/layers.rs` implements rust-fs-core's traits (`fs_core::layers`, the
`layers` feature). The Btrfs-specific primitives they are built from stay in
`src/salvage/`, and nothing Btrfs-specific moves to core.

| Trait | Type | Built on |
|---|---|---|
| `VolumeAPI`, `OpenVolume` | `layers::BtrfsVolume` | `salvage::superblock_copies`, the validating read-only open for `open`, and the open that leaves the log unreplayed when `open_for_salvage` meets a dirty log |
| `PrimitiveAPI` | `layers::BtrfsVolume` | superblock copies, the chunk, root and filesystem tree roots |
| `SalvageAdapter` | `layers::BtrfsAdapter` | `salvage::scan_tree_blocks`, `walk_tree`, `search_range`, `build_chunk_map`, `root_tree_candidates`, `compression::decompress` |
| `FileAPI` | `layers::BtrfsVolume`, node `BtrfsNode { tree, ino }` | `Filesystem`, one mount per subvolume |

Candidates are inode items, found by scanning node-sized windows for
filesystem tree leaves. A leaf the current trees reach gives `Live`
candidates. A leaf only an older generation or nothing reaches gives
candidates of `Unknown` state: Btrfs records no deletion, so a removed
file's last record is evidence of unknown standing. A compressed run is an
`Encoding` whose codec is `zlib`, `lzo` or `zstd`, whose `decoded` is the
extent's `ram_bytes`, and whose `offset` and `length` are the window of the
decoded extent the file extent item references.

The read-only openers `Filesystem::mount`, `Filesystem::mount_with_cache`
and `Filesystem::mount_ignoring_log` are deprecated from 0.12.0 and stay for
one release: `BtrfsVolume::open` and `BtrfsVolume::open_for_salvage` replace
them, and `BtrfsVolume::filesystem` lends the mount for what the layers do
not cover. The rest of `Filesystem`, the write path and the C ABI are
unchanged. The crate's own tests, examples and command-line tools still call
the deprecated openers for that release, each file marked
`#![allow(deprecated)]`.

## Read-only entry points

| Task | Shared API | Btrfs-specific API |
|---|---|---|
| Identify and open a source | `OpenVolume::probe`, `open`, `open_for_salvage`, and `BtrfsVolume::open_with_devices` for a pool joined into a `JoinedSource` with its `DeviceMap` | `Filesystem::mount_pool` and `mount_pool_degraded` for direct pool access |
| Inspect geometry and superblock evidence | `VolumeAPI::geometry`, `superblock`, `superblocks`, `support`, `health` | `salvage::superblock_copies` returns each copy's verdict and any decodable data. `SuperblockCopy::backups_newest_first` lists recorded backup roots. |
| Inspect structures and get a salvage adapter | `PrimitiveAPI::structures`, `source`, `adapter` | `salvage::build_chunk_map` preserves usable mappings and reports rejected chunk items. `root_tree_candidates` and `read_root_items` expose current and older tree roots. |
| Read tree blocks past damage | `PrimitiveAPI::adapter` and the adapter's damage reporting | `salvage::read_block`, `walk_tree`, `search_range`, and `scan_tree_blocks` retain available data and record faults. |
| Locate and read file data | `SalvageAdapter` walks extents and reads raw or encoded ranges. Shared plans handle materialization. | `salvage::collect_inodes` gathers extent and name claims. `Layout::physical_runs` and `ExtentClaim::inline_logical` locate data. `CsumTree::lookup` and `verify_data` record checksum evidence and try alternate copies. |
| Browse a mounted tree or subvolume | `FileAPI` on `BtrfsVolume` uses `BtrfsNode { tree, ino }` for node identity. | `BtrfsVolume::filesystem` lends the validating mount when available. `Filesystem::open_subvolume`, `read_dir`, `read_inode`, `read_at`, `read_link`, and the xattr methods remain available. |

A validating open can reject a source whose primitive evidence is still useful.
A salvage open reports those failures through volume health. It exposes the
file namespace only when a read-only mount can browse the committed trees.

## How it is tested

The oracle is the Linux kernel and btrfs-progs in the harness VM, as for
the rest of the crate. Salvage tests read images that `mkfs.btrfs` made and
the kernel populated, and compare what they recover with the manifest of
what the kernel wrote. The damaged variants are copies of those images with
named structures overwritten: a superblock copy, a chunk-tree block, the
current fs-tree root, a data extent. A damaged variant has to recover what
the damage left recoverable, and report the damage it made.
