//! Items in a key range, found by descending a tree past its damage.
//!
//! [`super::walk_tree`] reads a whole tree. Finding one inode's extents or
//! names needs only the leaves that hold its keys: descend to the first
//! key, take the items in range, and descend again from the next key the
//! nodes above promised, until the range ends. A damaged block on the way
//! is recorded and its subtree skipped, so the rest of the range is still
//! found.

use super::tree::{
    read_block, BlockFault, DamagedBlock, Expect, Layout, RootPointer, SalvagedBlock, SalvagedBody,
};
use crate::btree::{compare_keys, Item};
use crate::chunk::DiskKey;
use crate::superblock::MAX_LEVEL;
use fs_core::BlockRead;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::rc::Rc;

/// Descents one search makes at most, so keys out of order cannot loop it.
const MAX_DESCENTS: usize = 1 << 20;

/// What [`search_range`] met on the way.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchReport {
    /// Every damaged block the descents read, once each. Faults include
    /// child pointers skipped because they would loop or descend too far.
    pub damaged: Vec<DamagedBlock>,
    /// False when a damaged block hid part of the range: its subtree was
    /// skipped, and items in it may be missing.
    pub complete: bool,
    /// Set when the visitor stopped the search.
    pub stopped: bool,
}

struct SearchOutcome {
    report: SearchReport,
    first_cut: Option<u64>,
}

fn record(
    report: &mut SearchReport,
    seen: &mut HashMap<u64, usize>,
    block: &SalvagedBlock,
    expect: Expect,
    traversal_fault: Option<BlockFault>,
) {
    if block.is_verified() && block.attempts.len() <= 1 && traversal_fault.is_none() {
        return;
    }
    let index = *seen.entry(block.logical).or_insert_with(|| {
        report.damaged.push(DamagedBlock {
            logical: block.logical,
            expected_generation: expect.generation,
            faults: block.faults.clone(),
            attempts: block.attempts.clone(),
            decoded: !matches!(block.body, SalvagedBody::None),
        });
        report.damaged.len() - 1
    });
    if let Some(fault) = traversal_fault {
        let faults = &mut report.damaged[index].faults;
        if !faults.contains(&fault) {
            faults.push(fault);
        }
    }
}

/// Hand every item whose key lies in `[start, end]` to `visit`, in key
/// order, with the leaf it is in. Items from damaged leaves are handed over
/// too; [`SalvagedBlock::is_verified`] says which.
/// A cyclic or over-deep path is abandoned at its offending pointer.
pub fn search_range(
    source: &dyn BlockRead,
    layout: &Layout,
    root: RootPointer,
    start: DiskKey,
    end: DiskKey,
    visit: &mut dyn FnMut(&SalvagedBlock, &Item) -> ControlFlow<()>,
) -> SearchReport {
    search_range_outcome(source, layout, root, start, end, visit).report
}

fn search_range_outcome(
    source: &dyn BlockRead,
    layout: &Layout,
    root: RootPointer,
    start: DiskKey,
    end: DiskKey,
    visit: &mut dyn FnMut(&SalvagedBlock, &Item) -> ControlFlow<()>,
) -> SearchOutcome {
    let mut outcome = SearchOutcome {
        report: SearchReport {
            complete: true,
            ..SearchReport::default()
        },
        first_cut: None,
    };
    let report = &mut outcome.report;
    let mut seen = HashMap::new();
    let mut from = start;
    for _ in 0..MAX_DESCENTS {
        let mut expect = Expect {
            generation: root.generation,
            level: root.level,
        };
        let mut block = read_block(source, layout, root.bytenr, expect);
        let mut bound: Option<DiskKey> = None;
        let mut path = [0; MAX_LEVEL as usize];
        for depth in 0..path.len() {
            path[depth] = block.logical;
            record(report, &mut seen, &block, expect, None);
            match &block.body {
                SalvagedBody::None => {
                    report.complete = false;
                    break;
                }
                SalvagedBody::Node(pointers) => {
                    let slot = pointers
                        .iter()
                        .rposition(|p| compare_keys(&p.key, &from) != Ordering::Greater)
                        .unwrap_or(0);
                    if let Some(next) = pointers.get(slot + 1) {
                        if compare_keys(&next.key, &from) == Ordering::Greater
                            && bound.is_none_or(|b| compare_keys(&next.key, &b) == Ordering::Less)
                        {
                            bound = Some(next.key);
                        }
                    }
                    let Some(pointer) = pointers.get(slot) else {
                        outcome.first_cut.get_or_insert(block.logical);
                        report.complete = false;
                        break;
                    };
                    let fault = if path[..=depth].contains(&pointer.blockptr) {
                        Some("child pointer forms a cycle")
                    } else if depth + 1 == path.len() {
                        Some("child pointer exceeds the maximum tree height")
                    } else {
                        None
                    };
                    if let Some(reason) = fault {
                        record(
                            report,
                            &mut seen,
                            &block,
                            expect,
                            Some(BlockFault::Malformed(format!(
                                "{reason} at {:#x}",
                                pointer.blockptr
                            ))),
                        );
                        outcome.first_cut.get_or_insert(block.logical);
                        report.complete = false;
                        break;
                    }
                    let level = block.header.as_ref().map_or(1, |h| h.level);
                    expect = Expect {
                        generation: Some(pointer.generation),
                        level: level.checked_sub(1),
                    };
                    block = read_block(source, layout, pointer.blockptr, expect);
                }
                SalvagedBody::Leaf(items) => {
                    for item in items {
                        if compare_keys(&item.key, &from) == Ordering::Less {
                            continue;
                        }
                        if compare_keys(&item.key, &end) == Ordering::Greater {
                            return outcome;
                        }
                        if visit(&block, item).is_break() {
                            report.stopped = true;
                            return outcome;
                        }
                    }
                    break;
                }
            }
        }
        match bound {
            Some(next) if compare_keys(&next, &end) != Ordering::Greater => from = next,
            _ => return outcome,
        }
    }
    report.complete = false;
    outcome
}

type ObjectItems = Vec<(Rc<SalvagedBlock>, Item)>;

/// The items of one object and key type, `(objectid, key_type, *)`, with
/// the leaf each is in. Items of one leaf share it.
pub fn object_items(
    source: &dyn BlockRead,
    layout: &Layout,
    root: RootPointer,
    objectid: u64,
    key_type: u8,
) -> (Vec<(Rc<SalvagedBlock>, Item)>, SearchReport) {
    let (found, outcome) = collect_object_items(source, layout, root, objectid, key_type);
    (found, outcome.report)
}

/// Return surviving items and the logical address explaining an incomplete
/// search. A repaired mirror alone does not hide any items.
pub(crate) fn object_items_with_hidden(
    source: &dyn BlockRead,
    layout: &Layout,
    root: RootPointer,
    objectid: u64,
    key_type: u8,
) -> (ObjectItems, Option<u64>) {
    let (found, outcome) = collect_object_items(source, layout, root, objectid, key_type);
    let hidden = (!outcome.report.complete).then(|| {
        outcome
            .report
            .damaged
            .iter()
            .find(|damage| !damage.decoded)
            .map(|damage| damage.logical)
            .or(outcome.first_cut)
            .unwrap_or(root.bytenr)
    });
    (found, hidden)
}

fn collect_object_items(
    source: &dyn BlockRead,
    layout: &Layout,
    root: RootPointer,
    objectid: u64,
    key_type: u8,
) -> (ObjectItems, SearchOutcome) {
    let mut found: ObjectItems = Vec::new();
    let outcome = search_range_outcome(
        source,
        layout,
        root,
        DiskKey {
            objectid,
            key_type,
            offset: 0,
        },
        DiskKey {
            objectid,
            key_type,
            offset: u64::MAX,
        },
        &mut |leaf, item| {
            let block = match found.last() {
                Some((last, _)) if last.logical == leaf.logical => Rc::clone(last),
                _ => Rc::new(leaf.clone()),
            };
            found.push((block, *item));
            ControlFlow::Continue(())
        },
    );
    (found, outcome)
}

/// Whether a block fault means the bytes could not be had at all.
pub fn is_unreadable(fault: &BlockFault) -> bool {
    matches!(
        fault,
        BlockFault::Unreadable(_) | BlockFault::Unmapped | BlockFault::OtherDevice { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::btree::test_blocks::{geom, key, leaf, node, LEAF_B, NODESIZE, ROOT};
    use crate::chunk::{block_group, objectid, Chunk, ChunkMap, Stripe};
    use fs_btrfs_test_support::scratch_image;
    use fs_core::{BlockDevice, FileDevice};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountedReads {
        device: FileDevice,
        reads: AtomicUsize,
    }

    impl BlockRead for CountedReads {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> fs_core::Result<()> {
            assert!(
                self.reads.fetch_add(1, Ordering::Relaxed) < 3,
                "keyed salvage kept reading after the root's cyclic child"
            );
            assert!(
                matches!(offset, ROOT | LEAF_B),
                "unexpected block address {offset:#x}"
            );
            self.device.read_at(offset, buf)
        }

        fn size_bytes(&self) -> u64 {
            self.device.size_bytes()
        }
    }

    #[test]
    fn a_cyclic_child_is_reported_and_the_readable_sibling_survives() {
        let start = key(256, 1, 0);
        let end = key(257, 1, 0);
        let image = scratch_image("salvage-cyclic-child", ROOT + u64::from(NODESIZE)).unwrap();
        let writer = FileDevice::open_rw(image.path()).unwrap();
        writer
            .write_at(
                ROOT,
                &node(ROOT, objectid::FS_TREE, 1, &[(start, ROOT), (end, LEAF_B)]),
            )
            .unwrap();
        writer
            .write_at(
                LEAF_B,
                &leaf(
                    LEAF_B,
                    objectid::FS_TREE,
                    &[(end, b"surviving item".to_vec())],
                ),
            )
            .unwrap();
        drop(writer);
        let source = CountedReads {
            device: FileDevice::open(image.path()).unwrap(),
            reads: AtomicUsize::new(0),
        };
        let mut chunks = ChunkMap::new();
        chunks
            .insert(Chunk {
                logical: LEAF_B,
                length: source.size_bytes() - LEAF_B,
                owner: objectid::EXTENT_TREE,
                stripe_len: 65536,
                chunk_type: block_group::METADATA,
                io_align: NODESIZE,
                io_width: NODESIZE,
                sector_size: NODESIZE,
                num_stripes: 1,
                sub_stripes: 0,
                stripes: vec![Stripe {
                    devid: 1,
                    offset: LEAF_B,
                    dev_uuid: [0; 16],
                }],
            })
            .unwrap();
        let layout = Layout {
            geometry: geom(),
            sectorsize: NODESIZE,
            devid: 1,
            chunks,
            devices: None,
        };
        let root = RootPointer {
            bytenr: ROOT,
            generation: Some(9),
            level: Some(1),
        };
        let mut recovered = Vec::new();
        let report = search_range(&source, &layout, root, start, end, &mut |block, item| {
            assert!(block.is_verified());
            recovered.push((item.key, block.item_data(item).unwrap().to_vec()));
            ControlFlow::Continue(())
        });

        assert_eq!(recovered, [(end, b"surviving item".to_vec())]);
        assert!(!report.complete);
        assert!(!report.stopped);
        assert_eq!(report.damaged.len(), 1);
        assert_eq!(report.damaged[0].logical, ROOT);
        assert!(report.damaged[0].faults.iter().any(|fault| {
            matches!(fault, BlockFault::Malformed(reason) if reason.contains("cycle"))
        }));
    }
}
