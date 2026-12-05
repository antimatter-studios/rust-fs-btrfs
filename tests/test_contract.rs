//! The test contract, checked: THE ORACLE TOOLS RUN IN THE HARNESS VM
//! AND NOWHERE ELSE, the kernel is only ever asked in the guest, and no
//! test announces a skip.
//!
//! Why the host is forbidden rather than merely second choice:
//! btrfs-progs on a workstation is whatever that machine has — a
//! Homebrew formula on a Mac, a distribution build on Linux, a different
//! version per developer — and on a Mac it is not the platform the
//! images are for at all. One version, in one guest, answers the same
//! way for everyone. So a test that spawns `mkfs.btrfs` itself is
//! refused here even when it would work on the machine that wrote it.
//!
//! And why the mounts are forbidden on the host: they used to happen on
//! the CI runner, under `sudo`. That is a privilege a test suite should
//! not need, and it is the reason the kernel half of this repository's
//! gate could not be run on a workstation at all.
//!
//! `chore test:unit`, `chore test:oracle` and `chore test:kernel` are
//! chosen by `scripts/test-targets.sh` from what each test file calls:
//! `fs_btrfs_test_support::oracle` / `assert_btrfs_check_clean` /
//! `dump_super` / `dump_tree` for a tool, the guest kernel helpers for a
//! mount, `fixture` / `fixtures_matching` / `fixture_dir` for an image.
//! (Spelled loosely on purpose: the tier script greps for those names,
//! and a file that wrote them out exactly would sort ITSELF into the
//! tier that needs a VM, which this one does not.) That is only sound while those are the only ways in: a test
//! that spawned a tool by name would be classified as a unit test, run
//! on the `unit` CI job with no VM, and — worse — be free to return
//! early when the tool is absent, which is the silent pass the contract
//! exists to end. So this file reads every test source and refuses every
//! other shape.
//!
//! It names the patterns it looks for without spelling them out, so that
//! this file itself stays in the unit tier.

use std::path::{Path, PathBuf};

#[test]
fn a_node_pointer_is_not_the_first_item_in_its_leaf() {
    let key = "key (259 EXTENT_DATA 0)";
    let transcript = "node 31752192 level 1 items 1\n\
        \tkey (259 EXTENT_DATA 0) block 31756288 gen 7\n\
        leaf 31756288 items 1 free space 3520 generation 7 owner FS_TREE\n\
        \titem 0 key (259 EXTENT_DATA 0) itemoff 3942 itemsize 53\n\
        \t\textent data disk byte 13631488 nr 4096\n";
    let matching: Vec<_> = transcript
        .lines()
        .filter(|line| fs_btrfs_test_support::tree_item_header(line, key))
        .collect();
    assert_eq!(
        matching,
        ["\titem 0 key (259 EXTENT_DATA 0) itemoff 3942 itemsize 53"]
    );
    // The readers built on it count the one item and take its body, not the
    // pointer's.
    assert_eq!(fs_btrfs_test_support::tree_item_count(transcript, key), 1);
    assert_eq!(
        fs_btrfs_test_support::tree_item(transcript, key).expect("the item"),
        [
            "\titem 0 key (259 EXTENT_DATA 0) itemoff 3942 itemsize 53",
            "\t\textent data disk byte 13631488 nr 4096",
        ]
    );
    assert_eq!(
        fs_btrfs_test_support::tree_item(transcript, "key (260 "),
        None
    );
}

/// The same shape, for the readers that take a root item's address, a shared
/// tree block and a device extent's owner: each leaf here begins with the item
/// under test (#811).
#[test]
fn a_reader_of_a_first_item_in_its_leaf_passes_over_the_node_pointer() {
    let roots = "node 30408704 level 1 items 2\n\
        \tkey (EXTENT_TREE ROOT_ITEM 0) block 30425088 gen 7\n\
        \tkey (FS_TREE ROOT_ITEM 0) block 30441472 gen 7\n\
        leaf 30425088 items 1 free space 15800 generation 7 owner ROOT_TREE\n\
        \titem 0 key (EXTENT_TREE ROOT_ITEM 0) itemoff 15844 itemsize 439\n\
        \t\tgeneration 7 root_dirid 0 bytenr 30457856 byte_limit 0 bytes_used 16384\n\
        leaf 30441472 items 1 free space 15800 generation 7 owner ROOT_TREE\n\
        \titem 0 key (FS_TREE ROOT_ITEM 0) itemoff 15844 itemsize 439\n\
        \t\tgeneration 7 root_dirid 256 bytenr 30474240 byte_limit 0 bytes_used 16384\n";
    assert_eq!(
        fs_btrfs_test_support::root_item_bytenr(roots, "FS_TREE"),
        Some(30474240)
    );
    assert_eq!(
        fs_btrfs_test_support::root_item_bytenr(roots, "CSUM_TREE"),
        None
    );

    let extents = "node 30490624 level 1 items 1\n\
        \tkey (30408704 METADATA_ITEM 0) block 30507008 gen 7\n\
        leaf 30507008 items 1 free space 16200 generation 7 owner EXTENT_TREE\n\
        \titem 0 key (30408704 METADATA_ITEM 0) itemoff 16241 itemsize 42\n\
        \t\trefs 2 gen 7 flags TREE_BLOCK\n";
    assert_eq!(
        fs_btrfs_test_support::shared_metadata_block(extents),
        Some(30408704)
    );

    let devices = "node 30523392 level 1 items 1\n\
        \tkey (1 DEV_EXTENT 13631488) block 30539776 gen 7\n\
        leaf 30539776 items 1 free space 16200 generation 7 owner DEV_TREE\n\
        \titem 0 key (1 DEV_EXTENT 13631488) itemoff 16235 itemsize 48\n\
        \t\tdev extent chunk_tree 3\n\
        \t\tchunk_objectid 256 chunk_offset 22020096 length 8388608\n";
    let owners =
        std::collections::BTreeMap::from([(22020096, std::collections::BTreeSet::from([1]))]);
    assert_eq!(fs_btrfs_test_support::dev_extent_owners(devices), owners);
}

#[test]
fn tree_key_presence_requires_a_leaf_item() {
    use fs_btrfs_test_support::tree_has_item;

    let cases = [
        ("259 EXTENT_DATA 4096", "key (259 EXTENT_DATA 4096)"),
        ("259 EXTENT_DATA 4096", "key (259 EXTENT_DATA "),
        (
            "FIRST_CHUNK_TREE CHUNK_ITEM 22020096",
            " CHUNK_ITEM 22020096)",
        ),
        ("13631488 BLOCK_GROUP_ITEM 8388608", " BLOCK_GROUP_ITEM "),
        (
            "13631488 BLOCK_GROUP_ITEM 8388608",
            "key (13631488 BLOCK_GROUP_ITEM ",
        ),
        ("1 DEV_EXTENT 13631488", " DEV_EXTENT 13631488)"),
        ("259 INODE_ITEM 0", "key (259 "),
        ("ORPHAN ORPHAN_ITEM 257", "ORPHAN ORPHAN_ITEM 257)"),
        ("257 ROOT_ITEM 0", "(257 ROOT_ITEM "),
        ("13631488 FREE_SPACE_BITMAP 8388608", " FREE_SPACE_BITMAP "),
        ("FREE_SPACE UNTYPED 22020096", "key (FREE_SPACE UNTYPED "),
    ];
    let mut false_positives = Vec::new();
    for (key, query) in cases {
        let node = format!("node 30408704 level 1 items 1\n\tkey ({key}) block 30425088 gen 7\n");
        if tree_has_item(&node, query) {
            false_positives.push(query);
        }

        let with_leaf = format!(
            "{node}leaf 30425088 items 1 free space 15800 generation 7 owner 5\n\
             \titem 0 key ({key}) itemoff 15844 itemsize 439\n"
        );
        assert!(
            tree_has_item(&with_leaf, query),
            "missing leaf item for {query:?}"
        );
    }
    assert!(
        false_positives.is_empty(),
        "node pointers matched {false_positives:?}"
    );
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The same for the UUID tree's reader. Here a leaf begins with the item under
/// test, and an item of the other kind follows it (#811).
#[test]
fn the_uuid_tree_reader_takes_each_subvolume_item_once_with_its_own_ids() {
    let dump = "node 30408704 level 1 items 2 free space 119 generation 9 owner UUID_TREE\n\
        \tkey (0x11 UUID_KEY_SUBVOL 0x12) block 30425088 gen 9\n\
        \tkey (0x21 UUID_KEY_SUBVOL 0x22) block 30441472 gen 9\n\
        leaf 30425088 items 2 free space 3900 generation 9 owner UUID_TREE\n\
        \titem 0 key (0x11 UUID_KEY_SUBVOL 0x12) itemoff 3987 itemsize 8\n\
        \t\tsubvol_id 256\n\
        \titem 1 key (0x11 UUID_KEY_RECEIVED_SUBVOL 0x13) itemoff 3979 itemsize 8\n\
        \t\tsubvol_id 300\n\
        leaf 30441472 items 1 free space 3900 generation 9 owner UUID_TREE\n\
        \titem 0 key (0x21 UUID_KEY_SUBVOL 0x22) itemoff 3979 itemsize 16\n\
        \t\tsubvol_id 257\n\
        \t\tsubvol_id 258\n";
    assert_eq!(
        fs_btrfs_test_support::uuid_items(dump),
        [((0x11, 0x12), vec![256]), ((0x21, 0x22), vec![257, 258]),]
    );
}

/// Every `.rs` file under `dir`, recursively, except the support crate
/// (which is where the sanctioned helpers live) and this file (whose
/// self-test spells out the shapes it refuses).
fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "support") {
                continue;
            }
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with(file!()) {
            out.push(path);
        }
    }
}

fn all_test_sources() -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    rust_sources(&manifest_dir().join("tests"), &mut files);
    rust_sources(&manifest_dir().join("src"), &mut files);
    assert!(
        files.len() > 40,
        "found only {} sources; the scan is looking in the wrong place",
        files.len()
    );
    files
        .into_iter()
        .map(|p| {
            let text = std::fs::read_to_string(&p)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()));
            (p, text)
        })
        .collect()
}

/// The btrfs-progs programs the oracle tests use, and the two tools from
/// other packages the fixtures need (`setfattr`/`getfattr` from attr,
/// `chattr`/`lsattr` from e2fsprogs — btrfs honours the ext2 attribute
/// that marks a directory NODATACOW).
const TOOLS: [&str; 12] = [
    "mkfs.btrfs",
    "btrfs",
    "btrfstune",
    "btrfs-image",
    "btrfs-convert",
    "btrfs-find-root",
    "btrfs-map-logical",
    "fsck.btrfs",
    "setfattr",
    "getfattr",
    "chattr",
    "lsattr",
];

/// Places in `text` where a process is spawned from a string literal that
/// names an oracle tool, or from a hard-coded sbin path.
fn direct_tool_spawns(text: &str) -> Vec<String> {
    let spawn = ["Command", "::", "new", "("].concat();
    let mut hits = Vec::new();
    for (at, _) in text.match_indices(&spawn) {
        let rest = text[at + spawn.len()..].trim_start();
        let Some(literal) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end) = literal.find('"') else {
            continue;
        };
        let program = &literal[..end];
        let named = TOOLS.contains(&program)
            || program.contains("sbin/")
            || TOOLS.iter().any(|t| program.ends_with(&format!("/{t}")));
        if named {
            hits.push(program.to_string());
        }
    }
    // A probe of a fixed install path is how the old "is e2fsck here?"
    // skips found their tool.
    for line in text.lines() {
        let probe = ["\"/usr/", "sbin/"].concat();
        let probe_root = ["\"/", "sbin/"].concat();
        if !line.contains(&spawn)
            && (line.contains(&probe) || line.contains(&probe_root))
            && TOOLS.iter().any(|t| line.contains(t))
        {
            hits.push(line.trim().to_string());
        }
    }
    hits
}

/// Places in `text` that spawn a program NAMED BY A VARIABLE.
///
/// The scans above read the literal a process is spawned with, so a test
/// that puts the tool's name in a variable first would walk past them —
/// and that is not a hypothetical: every oracle test used to do exactly
/// that, with a `run(program, args)` helper. The only programs a test
/// spawns by computed name are this crate's own binaries, which come
/// from `CARGO_BIN_EXE_*`, so the rule is: a non-literal program must be
/// one of those, in the same file.
fn indirect_spawns(text: &str) -> Vec<String> {
    let spawn = ["Command", "::", "new", "("].concat();
    let own_binary = ["CARGO_BIN", "_EXE"].concat();
    let mut hits = Vec::new();
    for (at, _) in text.match_indices(&spawn) {
        let rest = text[at + spawn.len()..].trim_start();
        if rest.starts_with('"') {
            continue;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            hits.push(rest.lines().next().unwrap_or_default().trim().to_string());
            continue;
        }
        // The binding it came from, wherever it is in the file.
        let bound_to_own_binary = text.lines().any(|line| {
            (line.contains(&format!("let {name} ="))
                || line.contains(&format!("let {name}:"))
                || line.contains(&format!("const {name}:")))
                && line.contains(&own_binary)
        });
        if !bound_to_own_binary {
            hits.push(name);
        }
    }
    hits
}

/// Programs that reach the VM or mount a filesystem. A test drives
/// neither itself: the harness is spoken to in one place (the support
/// crate), so there is one answer to "is the VM up", one place that
/// boots it, and no test that mounts anything on the machine running it.
const HARNESS: [&str; 6] = ["vagrant", "ssh", "mount", "umount", "losetup", "vm.sh"];

/// Places in `text` that spawn one of those.
fn harness_spawns(text: &str) -> Vec<String> {
    let spawn = ["Command", "::", "new", "("].concat();
    let mut hits = Vec::new();
    for (at, _) in text.match_indices(&spawn) {
        let rest = text[at + spawn.len()..].trim_start();
        let Some(literal) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end) = literal.find('"') else {
            continue;
        };
        let program = &literal[..end];
        let last = program.rsplit('/').next().unwrap_or(program);
        if HARNESS.contains(&last) {
            hits.push(program.to_string());
        }
    }
    hits
}

/// Programs whose whole job is to run ANOTHER program: a privilege
/// escalation, or a launcher. Every scan above reads the literal a process
/// is spawned with, so a test that hands its work to one of these walks
/// past all of them — the tool it really runs is characters inside a later
/// argument, which nothing inspects (#200). The trampoline is the
/// violation, whatever it carries. Built at run time so that no line of
/// this file spells the escalation out, which the shell guard would read
/// as this file asking for root.
fn launchers() -> Vec<String> {
    let mut names: Vec<String> = [["su", "do"], ["do", "as"], ["pk", "exec"], ["ru", "n0"]]
        .iter()
        .map(|p| p.concat())
        .collect();
    names.extend(
        [
            "su", "env", "script", "xargs", "nohup", "timeout", "nice", "ionice", "stdbuf",
            "setsid", "chroot", "unshare", "nsenter",
        ]
        .map(String::from),
    );
    names
}

/// Shells. A test may run one of this repository's own scripts through
/// one — `bash scripts/test-targets.sh unit` is how the tier guards ask the
/// script that decides the tiers — but not hand it a command line with
/// `-c`, which is the same trampoline as a launcher.
const SHELLS: [&str; 6] = ["bash", "sh", "dash", "zsh", "ksh", "fish"];

/// Places in `text` that spawn a launcher, or a shell given a command
/// string.
fn trampoline_spawns(text: &str) -> Vec<String> {
    let spawn = ["Command", "::", "new", "("].concat();
    let launchers = launchers();
    let mut hits = Vec::new();
    for (at, _) in text.match_indices(&spawn) {
        let rest = text[at + spawn.len()..].trim_start();
        let Some(literal) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end) = literal.find('"') else {
            continue;
        };
        let program = &literal[..end];
        let last = program.rsplit('/').next().unwrap_or(program);
        if launchers.iter().any(|l| l == last) {
            hits.push(program.to_string());
            continue;
        }
        if !SHELLS.contains(&last) {
            continue;
        }
        // The rest of the statement: everything up to its `;`.
        let statement = &literal[end + 1..];
        let statement = &statement[..statement.find(';').unwrap_or(statement.len())];
        let gives_a_command_string = statement.split('"').skip(1).step_by(2).any(|arg| {
            arg.len() > 1
                && arg.starts_with('-')
                && !arg.starts_with("--")
                && arg[1..].chars().all(|c| c.is_ascii_alphabetic())
                && arg.contains('c')
        });
        if gives_a_command_string {
            hits.push(format!("{program} -c"));
        }
    }
    hits
}

/// Lines that print a skip notice: the signature of a test that returns
/// early and passes having checked nothing.
fn announced_skips(text: &str) -> Vec<String> {
    let print = ["eprint", "ln!("].concat();
    let lines: Vec<&str> = text.lines().collect();
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !line.contains(&print) {
            continue;
        }
        // The message may sit on the next line or two after rustfmt.
        let window = lines[i..lines.len().min(i + 3)].join(" ").to_lowercase();
        if window.contains("skip") {
            hits.push(format!("line {}: {}", i + 1, line.trim()));
        }
    }
    hits
}

#[test]
fn no_test_runs_an_oracle_tool_on_the_host() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in direct_tool_spawns(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these run an oracle tool on the HOST. The tools live in the harness VM and \
         nowhere else: use fs_btrfs_test_support::oracle, which runs them there and \
         fails, naming the task that fixes it, when it cannot:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn no_test_announces_a_skip() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in announced_skips(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these print a skip notice. A test never skips on a missing tool or \
         fixture; fail instead, which the fixture and tool helpers both do:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn no_test_drives_the_vm_or_mounts_a_filesystem_itself() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in harness_spawns(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these drive the VM or mount a filesystem themselves. The guest is reached \
         through fs_btrfs_test_support (the oracle and kernel helpers), which boots it once \
         per process and keeps one connection; a mount happens only inside the \
         guest, never on the host:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn no_test_hands_its_work_to_a_launcher_or_a_shell_command() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in trampoline_spawns(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these spawn a program whose job is to run another one — a privilege \
         escalation, a launcher, or a shell given `-c` — so the scans above see \
         only the trampoline and not the oracle tool or mount it carries. Run the \
         tool through fs_btrfs_test_support::oracle (it runs in the guest); a \
         repository script may be run as `bash <script>`:\n{}",
        offenders.join("\n")
    );
}

/// The reproduction from #200, whole: every scan together must refuse it.
/// Each of them used to wave it through, because it spawns a literal that
/// is neither a tool, a harness program nor a variable.
#[test]
fn a_privileged_shell_carrying_the_tools_is_refused() {
    let escape = [
        "let out = Command",
        "::new(\"",
        "su",
        "do\")\n    .args([\"-n\", \"bash\", \"-c\", \"mount -o loop x /mnt && mkfs",
        ".btrfs -f x\"])\n    .output()\n    .expect(\"privileged shell\");\n",
    ]
    .concat();
    let all: Vec<String> = direct_tool_spawns(&escape)
        .into_iter()
        .chain(indirect_spawns(&escape))
        .chain(harness_spawns(&escape))
        .chain(trampoline_spawns(&escape))
        .collect();
    assert!(!all.is_empty(), "the #200 reproduction passes every scan");
}

#[test]
fn no_test_spawns_a_program_it_named_in_a_variable() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in indirect_spawns(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these spawn a program whose name is in a variable, which the checks above \
         cannot read. Only this crate's own binaries (CARGO_BIN_EXE_*) are spawned \
         that way; an oracle tool goes through fs_btrfs_test_support::oracle:\n{}",
        offenders.join("\n")
    );
}

/// The scans find what they are for, so the two tests above cannot pass
/// by looking at nothing.
#[test]
fn the_scans_recognise_the_shapes_they_refuse() {
    let spawn = [
        "let out = Command",
        "::new(\"mkfs.btrfs\").arg(img).output();\n",
        "let dump = Command",
        "::new(\"/usr/sbin/btrfs\");\n",
        "let ok = Command",
        "::new(tool).arg(img);\n",
        "let found = [\"/usr/",
        "sbin/mkfs.btrfs\", \"/",
        "sbin/mkfs.btrfs\"].into_iter().find(|p| exists(p));\n",
    ]
    .concat();
    let hits = direct_tool_spawns(&spawn);
    assert_eq!(hits.len(), 3, "{hits:?}");
    assert_eq!(
        hits[..2],
        ["mkfs.btrfs".to_string(), "/usr/sbin/btrfs".to_string()]
    );

    let indirect = [
        "const MKFS: &str = env!(\"CARGO_BIN",
        "_EXE_mkfs_btrfs\");\n",
        "let out = Command",
        "::new(MKFS).output();\n",
        "let out = Command",
        "::new(tool).args(args).output();\n",
        "Command",
        "::new(\"sh\").arg(\"-c\");\n",
    ]
    .concat();
    assert_eq!(indirect_spawns(&indirect), ["tool".to_string()]);

    let harness = [
        "let vm = Command",
        "::new(\"../fs-linux-test-harness/scripts/vm.sh\");\n",
        "Command",
        "::new(\"mount\").args([\"-o\", \"loop\"]);\n",
        "Command",
        "::new(\"cargo\").arg(\"test\");\n",
    ]
    .concat();
    assert_eq!(
        harness_spawns(&harness),
        [
            "../fs-linux-test-harness/scripts/vm.sh".to_string(),
            "mount".to_string()
        ]
    );

    let trampolines = [
        "Command",
        "::new(\"env\").arg(\"mkfs.btrfs\");\n",
        "Command",
        "::new(\"bash\").arg(\"-c\").arg(script);\n",
        "Command",
        "::new(\"/bin/sh\").args([\"-ec\", script]);\n",
        "Command",
        "::new(\"/usr/bin/",
        "do",
        "as\").arg(\"true\");\n",
        "Command",
        "::new(\"bash\").arg(&script).arg(\"unit\");\n",
        "Command",
        "::new(\"bash\").arg(&script).arg(\"--artefacts\");\n",
        "Command",
        "::new(\"cargo\").args([\"test\", \"-c\"]);\n",
    ]
    .concat();
    assert_eq!(
        trampoline_spawns(&trampolines),
        [
            "env".to_string(),
            "bash -c".to_string(),
            "/bin/sh -c".to_string(),
            ["/usr/bin/", "do", "as"].concat(),
        ]
    );

    let skip = [
        "if missing {\n    eprint",
        "ln!(\n        \"SKIP: no image\"\n    );\n    return;\n}\n",
        "eprint",
        "ln!(\"note: took {ms} ms\");\n",
    ]
    .concat();
    assert_eq!(announced_skips(&skip).len(), 1);
}
