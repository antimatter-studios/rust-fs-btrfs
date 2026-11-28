//! The published format-support matrix agrees with the code and names real
//! tests (#818).
//!
//! `docs/format-support.md` says, for each on-disk feature, what a read and
//! a read-write mount do, why, and which tests show it. A table like that
//! goes stale quietly: a feature bit is accepted, or an evidence test is
//! renamed, and the page keeps its old claim. So the page is read here and
//! held to two things that can falsify it: the driver's own feature masks,
//! and the test sources it cites.
//!
//! This does not prove a claim about a volume. The cited tests do that,
//! against btrfs-progs and the guest kernel; this holds the page to them.

use fs_btrfs::superblock::{
    compat_ro, incompat, refuse_unmaintained_compat_ro, refuse_unreadable_incompat,
};
use std::path::Path;

const PAGE: &str = "docs/format-support.md";

/// Every feature the page must carry, with its superblock feature bit, if any.
const REQUIRED: [(&str, &str); 12] = [
    ("extent-tree-v2", "incompat::EXTENT_TREE_V2"),
    ("remap-tree", "incompat::REMAP_TREE"),
    ("raid-stripe-tree", "incompat::RAID_STRIPE_TREE"),
    ("encrypted extent", "none"),
    ("otherwise encoded extent", "none"),
    ("zoned", "incompat::ZONED"),
    ("block-group-tree", "compat_ro::BLOCK_GROUP_TREE"),
    ("verity", "compat_ro::VERITY"),
    ("seed", "none"),
    ("quota groups", "none"),
    ("simple quotas", "incompat::SIMPLE_QUOTA"),
    ("space cache v1", "none"),
];

struct Row {
    feature: String,
    bit: String,
    read: String,
    write: String,
    why: String,
    evidence: Vec<String>,
}

fn read(path: &str) -> String {
    let full = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("{}: {e}", full.display()))
}

/// The rows of the page's one table, in the order it lists them.
fn rows() -> Vec<Row> {
    let page = read(PAGE);
    let mut lines = page.lines().filter(|line| line.starts_with('|'));
    assert_eq!(
        lines.next(),
        Some("| Feature | Bit | Read | Write | Why | Evidence |"),
        "{PAGE}: the table's header"
    );
    lines.next().expect("the header's separator");
    lines
        .map(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            assert_eq!(cells.len(), 6, "{PAGE}: six cells in {line:?}");
            Row {
                feature: cells[0].to_string(),
                bit: cells[1].trim_matches('`').to_string(),
                read: cells[2].to_string(),
                write: cells[3].to_string(),
                why: cells[4].to_string(),
                evidence: cells[5]
                    .split(',')
                    .map(|e| e.trim().trim_matches('`').to_string())
                    .filter(|e| !e.is_empty())
                    .collect(),
            }
        })
        .collect()
}

#[test]
fn every_required_feature_has_one_row() {
    let rows = rows();
    for (feature, bit) in REQUIRED {
        let mut matching = rows.iter().filter(|row| row.feature == feature);
        let row = matching
            .next()
            .unwrap_or_else(|| panic!("{PAGE}: no row for {feature:?}"));
        assert_eq!(row.bit, bit, "{PAGE}: wrong bit for {feature:?}");
        assert!(matching.next().is_none(), "{PAGE}: duplicate {feature:?}");
    }
}

#[test]
fn every_row_states_both_directions_and_why() {
    for row in rows() {
        for (direction, state) in [("read", &row.read), ("write", &row.write)] {
            assert!(
                state.starts_with("Supported") || state.starts_with("Refused"),
                "{PAGE}: {}: the {direction} state is {state:?}, which says neither \
                 Supported nor Refused",
                row.feature
            );
        }
        assert!(!row.why.is_empty(), "{PAGE}: {}: no reason", row.feature);
        assert!(
            !(row.read.starts_with("Refused") && row.write.starts_with("Supported")),
            "{PAGE}: {}: a volume that cannot be read cannot be written",
            row.feature
        );
    }
}

/// A cited test is `file.rs::name`, the file under `tests/` unless it
/// starts with `src/`, and `name` a function marked `#[test]` in it.
#[test]
fn every_cited_test_exists() {
    for row in rows() {
        assert!(
            !row.evidence.is_empty(),
            "{PAGE}: {}: no evidence",
            row.feature
        );
        for cited in &row.evidence {
            let (file, name) = cited
                .split_once("::")
                .unwrap_or_else(|| panic!("{PAGE}: {cited:?} is not `file.rs::test`"));
            let path = if file.starts_with("src/") {
                file.to_string()
            } else {
                format!("tests/{file}")
            };
            let source = read(&path);
            let lines: Vec<&str> = source.lines().map(str::trim).collect();
            let declared = format!("fn {name}(");
            let at = lines
                .iter()
                .position(|l| l.starts_with(&declared))
                .unwrap_or_else(|| panic!("{PAGE}: {path} declares no {name}"));
            assert!(
                at > 0 && lines[at - 1] == "#[test]",
                "{PAGE}: {path}: {name} is not a test"
            );
        }
    }
}

/// The bit a row names, as `incompat::NAME` or `compat_ro::NAME`.
fn bit(name: &str) -> (bool, u64) {
    match name {
        "incompat::ZONED" => (true, incompat::ZONED),
        "incompat::EXTENT_TREE_V2" => (true, incompat::EXTENT_TREE_V2),
        "incompat::RAID_STRIPE_TREE" => (true, incompat::RAID_STRIPE_TREE),
        "incompat::SIMPLE_QUOTA" => (true, incompat::SIMPLE_QUOTA),
        "incompat::REMAP_TREE" => (true, incompat::REMAP_TREE),
        "compat_ro::VERITY" => (false, compat_ro::VERITY),
        "compat_ro::BLOCK_GROUP_TREE" => (false, compat_ro::BLOCK_GROUP_TREE),
        other => panic!("{PAGE}: unknown feature bit {other:?}"),
    }
}

/// An incompat bit decides whether the volume is read at all, and a
/// compat_ro bit whether it may be written. A row has to say what the
/// driver's mask does with its bit. A refusal to write that rests on more
/// than the mask -- zoned mode, simple quotas -- is the cited tests' to show.
#[test]
fn each_feature_bit_row_agrees_with_the_masks() {
    for row in rows() {
        if row.bit == "none" {
            continue;
        }
        let (is_incompat, value) = bit(&row.bit);
        if is_incompat {
            let readable = refuse_unreadable_incompat(value).is_ok();
            assert_eq!(
                row.read.starts_with("Supported"),
                readable,
                "{PAGE}: {}: read is {:?}",
                row.feature,
                row.read
            );
        } else {
            assert!(
                row.read.starts_with("Supported"),
                "{PAGE}: {}: a compat_ro feature never stops a read",
                row.feature
            );
            assert_eq!(
                row.write.starts_with("Supported"),
                refuse_unmaintained_compat_ro(value).is_ok(),
                "{PAGE}: {}: write is {:?}",
                row.feature,
                row.write
            );
        }
    }
}
