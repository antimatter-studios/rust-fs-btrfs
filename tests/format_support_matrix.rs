//! The format support matrix in `docs/format-support.md` agrees with the
//! code and cites tests that exist (#818).
//!
//! A support table drifts in three ways: a format it should cover has no
//! row, a verdict outlives the feature mask that decided it, or a row's
//! evidence names a test that was renamed or removed. Each is held here.
//! What the cited tests prove is theirs to prove; this reads only the
//! page, the sources and the public feature masks.

use fs_btrfs::superblock::{compat_ro, incompat};
use std::path::Path;

const PAGE: &str = "docs/format-support.md";

/// Every format the page must give a row, in the page's order, by the
/// row's first cell.
const FORMATS: &[&str] = &[
    "extent-tree-v2",
    "remap-tree",
    "raid-stripe-tree",
    "Encrypted or otherwise encoded extent",
    "Compressed extent stored by an encoded write",
    "Zoned layout on a regular device",
    "Zoned device with a superblock log",
    "block-group-tree",
    "fs-verity sealed file",
    "Unsealed file on an fs-verity volume",
    "Seed device alone",
    "Sprout with its seed",
    "Legacy quota groups",
    "Simple quotas",
    "v1 space cache",
];

const VERDICTS: &[&str] = &["Supported", "Partial", "Refused"];

struct Row {
    format: String,
    read: String,
    write: String,
    why: String,
    evidence: String,
    tests: String,
}

fn read(path: &str) -> String {
    let full = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("{}: {e}", full.display()))
}

/// The rows of the table under the page's `## Matrix` heading.
fn rows() -> Vec<Row> {
    let page = read(PAGE);
    let (_, matrix) = page
        .split_once("\n## Matrix\n")
        .unwrap_or_else(|| panic!("{PAGE} has no `## Matrix` heading"));
    matrix
        .lines()
        .take_while(|l| !l.starts_with("## "))
        .filter(|l| l.starts_with('|'))
        // The header and the rule under it.
        .skip(2)
        .map(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            let [format, read, write, why, evidence, tests] = cells[..] else {
                panic!("a matrix row has six cells: {line}");
            };
            Row {
                format: format.into(),
                read: read.into(),
                write: write.into(),
                why: why.into(),
                evidence: evidence.into(),
                tests: tests.into(),
            }
        })
        .collect()
}

fn row<'a>(rows: &'a [Row], format: &str) -> &'a Row {
    rows.iter()
        .find(|r| r.format == format)
        .unwrap_or_else(|| panic!("{PAGE} has no row for {format:?}"))
}

#[test]
fn every_format_has_exactly_one_row() {
    let got: Vec<String> = rows().into_iter().map(|r| r.format).collect();
    assert_eq!(got, FORMATS);
}

#[test]
fn every_row_gives_both_verdicts_a_reason_and_its_native_evidence() {
    let rows = rows();
    assert!(!rows.is_empty(), "{PAGE}: the matrix is empty");
    for r in rows {
        for (what, verdict) in [("read", &r.read), ("write", &r.write)] {
            assert!(
                VERDICTS.contains(&verdict.as_str()),
                "{}: the {what} verdict {verdict:?} is none of {VERDICTS:?}",
                r.format
            );
        }
        assert!(
            r.read != "Refused" || r.write == "Refused",
            "{}: what cannot be read cannot be written",
            r.format
        );
        assert!(!r.why.is_empty(), "{}: no reason", r.format);
        assert!(!r.evidence.is_empty(), "{}: no native evidence", r.format);
    }
}

/// Each `path::test` a row cites is a function in that file.
#[test]
fn every_cited_test_exists() {
    let rows = rows();
    assert!(!rows.is_empty(), "{PAGE}: the matrix is empty");
    for r in rows {
        // The odd pieces of a split on backticks are the quoted ones.
        let cited: Vec<&str> = r.tests.split('`').skip(1).step_by(2).collect();
        assert!(!cited.is_empty(), "{}: cites no test", r.format);
        for citation in cited {
            let (path, name) = citation
                .split_once("::")
                .unwrap_or_else(|| panic!("{}: {citation:?} is not path::test", r.format));
            assert!(
                read(path).contains(&format!("fn {name}()")),
                "{}: {path} has no test {name}",
                r.format
            );
        }
    }
}

/// The verdicts that a superblock feature bit decides are the ones the
/// public masks decide.
#[test]
fn the_verdicts_agree_with_the_feature_masks() {
    let rows = rows();
    for (format, bit) in [
        ("extent-tree-v2", incompat::EXTENT_TREE_V2),
        ("remap-tree", incompat::REMAP_TREE),
        ("raid-stripe-tree", incompat::RAID_STRIPE_TREE),
        ("Zoned layout on a regular device", incompat::ZONED),
        ("Simple quotas", incompat::SIMPLE_QUOTA),
    ] {
        assert_eq!(
            row(&rows, format).read == "Refused",
            incompat::SUPPORTED & bit == 0,
            "{format}: the read verdict and incompat::SUPPORTED disagree"
        );
    }
    for (format, bit) in [
        ("block-group-tree", compat_ro::BLOCK_GROUP_TREE),
        ("Unsealed file on an fs-verity volume", compat_ro::VERITY),
    ] {
        assert_eq!(
            row(&rows, format).write == "Refused",
            compat_ro::SUPPORTED & bit == 0,
            "{format}: the write verdict and compat_ro::SUPPORTED disagree"
        );
    }
}
