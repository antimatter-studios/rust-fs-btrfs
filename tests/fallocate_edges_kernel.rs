//! The edges of preallocating and punching a range through the C ABI (#713):
//! what `fallocate_kernel.rs` does not reach, and what is refused.
//!
//! As there, twin files start from one recipe, one is changed through the ABI
//! and the other by the kernel's own `fallocate`, and `dump-tree` must show the
//! same items and inode fields for both, with a clean `btrfs check`.

#![allow(unsafe_code)]

use fs_btrfs::capi::*;
use fs_btrfs_test_support::{
    assert_btrfs_check_clean, dump_tree, guest_kernel_read_ok, guest_kernel_write_ok, oracle,
    sha256_file, unique_temp_path,
};
use std::ffi::{c_void, CStr, CString};
use std::path::{Path, PathBuf};

const ENOTSUP: i32 = if cfg!(target_os = "macos") { 45 } else { 95 };

const K: u64 = 1024;
const KEEP: u32 = FS_BTRFS_FALLOC_KEEP_SIZE;
const PUNCH: u32 = FS_BTRFS_FALLOC_PUNCH_HOLE | FS_BTRFS_FALLOC_KEEP_SIZE;

/// One change: the recipe both twins start from, then `fallocate(2)`'s mode,
/// offset and length.
struct Case {
    what: &'static str,
    recipe: &'static str,
    mode: u32,
    offset: u64,
    len: u64,
}

const fn case(what: &'static str, recipe: &'static str, mode: u32, offset: u64, len: u64) -> Case {
    Case {
        what,
        recipe,
        mode,
        offset,
        len,
    }
}

const CASES: [Case; 16] = [
    // A range entirely past the end of a file: the gap between the old end
    // and the range stays a hole, and the range's own extent is placed where
    // the kernel places it, with the size grown to the range's end or kept.
    case("past the end of a short file", "short", 0, 8 * K, 8 * K),
    case(
        "past the end of a short file, size kept",
        "short",
        KEEP,
        4 * K,
        4 * K,
    ),
    // A preallocation past a file ending partway through a sector rewrites
    // that sector, whatever holds it.
    case(
        "past a partial last sector that is preallocated",
        "partial_prealloc",
        0,
        0,
        64 * K,
    ),
    case(
        "past a partial last sector in a hole",
        "partial_hole",
        0,
        0,
        64 * K,
    ),
    case(
        "clear of a partial last sector in a hole, size kept",
        "partial_hole",
        KEEP,
        8 * K,
        8 * K,
    ),
    // A punch's edges in holes.
    case(
        "from inside a hole to inside data",
        "sparse",
        PUNCH,
        10 * K,
        25 * K,
    ),
    case(
        "from inside data to inside a hole",
        "sparse",
        PUNCH,
        5 * K,
        5 * K,
    ),
    // Past the size rounded up, a punch zeros nothing.
    case(
        "inside one sector past the size",
        "kept",
        PUNCH,
        21 * K,
        2 * K,
    ),
    case("off sectors past the size", "kept", PUNCH, 21 * K, 10 * K),
    // A preallocated item a punch covers whole keeps its place.
    case(
        "inside the one sector of a preallocated item",
        "prealloc4",
        PUNCH,
        100,
        200,
    ),
    case(
        "off sectors over all of a preallocated item",
        "prealloc8",
        PUNCH,
        K,
        4 * K,
    ),
    // Written neighbours over one extent join the sector written between them.
    case(
        "between sectors of a preallocated extent already written",
        "written_around",
        PUNCH,
        4 * K + 100,
        200,
    ),
    // Compressed extents are cut, and a sector of one copied out plain.
    case("through a compressed extent", "zlib", PUNCH, 16 * K, 16 * K),
    case(
        "off sectors in a compressed extent",
        "zlib",
        PUNCH,
        K,
        8 * K,
    ),
    // A nodatacow file takes both, with whole sectors of a punch.
    case("a nodatacow file", "nocow", 0, 0, 64 * K),
    case(
        "whole sectors of a nodatacow file",
        "nocow_data",
        PUNCH,
        16 * K,
        16 * K,
    ),
];

fn make_script() -> String {
    let mut script = String::from(
        "cd \"$MNT\"\n\
         head -c 65536 /dev/urandom > source\n\
         sync\n\
         put() { dd if=source of=\"$1\" bs=4096 skip=\"$2\" seek=\"$3\" count=\"$4\" conv=notrunc status=none; sync; }\n\
         sparse() { put \"$1\" 0 0 2; put \"$1\" 8 8 2; }\n\
         kept() { put \"$1\" 0 0 2; fallocate -n -o 8192 -l 57344 \"$1\"; sync; }\n\
         short() { put \"$1\" 0 0 1; }\n\
         partial_prealloc() { fallocate -l 6144 \"$1\"; sync; }\n\
         partial_hole() { truncate -s 5000 \"$1\"; sync; }\n\
         prealloc4() { fallocate -l 4096 \"$1\"; sync; }\n\
         prealloc8() { fallocate -l 8192 \"$1\"; sync; }\n\
         written_around() { fallocate -l 16384 \"$1\"; sync; dd if=source of=\"$1\" bs=4096 count=1 conv=notrunc status=none; dd if=source of=\"$1\" bs=4096 seek=2 count=1 conv=notrunc status=none; sync; }\n\
         zlib() { : > \"$1\"; btrfs property set \"$1\" compression zlib; head -c 65536 /dev/zero | dd of=\"$1\" bs=65536 status=none; sync; }\n\
         nocow() { : > \"$1\"; chattr +C \"$1\"; sync; }\n\
         nocow_data() { nocow \"$1\"; put \"$1\" 0 0 16; }\n",
    );
    for (n, k) in CASES.iter().enumerate() {
        for twin in ["a", "k"] {
            script.push_str(&format!("{} {twin}{n}\n", k.recipe));
        }
    }
    script.push_str("sync\n");
    script
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn last_error() -> String {
    unsafe { CStr::from_ptr(fs_btrfs_last_error()) }
        .to_string_lossy()
        .into_owned()
}

/// A scratch volume, removed when it drops, including on a panic.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        Self::with_features(name, "no-holes")
    }

    /// A volume made with `mkfs.btrfs -O features`.
    fn with_features(name: &str, features: &str) -> Self {
        Self::sized(name, features, 512 << 20)
    }

    /// A volume of `bytes`, made with `mkfs.btrfs -O features`.
    fn sized(name: &str, features: &str, bytes: u64) -> Self {
        let dir = unique_temp_path(name);
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("fs.img");
        std::fs::File::create(&image)
            .and_then(|f| f.set_len(bytes))
            .unwrap();
        let made = oracle("mkfs.btrfs")
            .args(["-q", "-f", "-s", "4096", "-n", "16384", "-O", features])
            .arg(&image)
            .output();
        assert!(
            made.status.success(),
            "mkfs.btrfs: {}",
            String::from_utf8_lossy(&made.stderr)
        );
        Scratch(dir)
    }

    fn image(&self) -> String {
        self.0.join("fs.img").to_string_lossy().into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fallocate(fs: *mut fs_btrfs_fs, path: &str, mode: u32, offset: u64, len: u64) -> i32 {
    unsafe { fs_btrfs_fallocate(fs, c(path).as_ptr(), mode, offset, len) }
}

fn read(fs: *mut fs_btrfs_fs, path: &str) -> Vec<u8> {
    let mut buf = vec![0u8; 2 << 20];
    let n = unsafe {
        fs_btrfs_read_file(
            fs,
            c(path).as_ptr(),
            buf.as_mut_ptr().cast::<c_void>(),
            0,
            buf.len() as u64,
        )
    };
    assert!(n >= 0, "read {path}: {}", last_error());
    buf.truncate(n as usize);
    buf
}

fn word_after(line: &str, word: &str) -> u64 {
    let mut it = line.split_whitespace();
    while let Some(w) = it.next() {
        if w == word {
            return it.next().unwrap().parse().unwrap();
        }
    }
    panic!("no {word} in {line:?}")
}

/// What `dump-tree` says of inode `ino`: its size, byte count and flags, then
/// each extent item's key offset, type, on-disk length, offset into the extent
/// and length, with the extent named by its place among the file's own, since
/// where a twin's extents landed is not part of the comparison.
fn shape(fs_tree: &str, ino: u64) -> Vec<String> {
    let mut out = Vec::new();
    let mut own: Vec<u64> = Vec::new();
    let lines: Vec<&str> = fs_tree.lines().collect();
    let prefix = format!("key ({ino} ");
    for (at, line) in lines.iter().enumerate() {
        if !line.trim_start().starts_with("item ") || !line.contains(&prefix) {
            continue;
        }
        let body = lines[at + 1..]
            .iter()
            .take_while(|l| !l.trim_start().starts_with("item "));
        if line.contains("INODE_ITEM") {
            let body: Vec<&str> = body.copied().collect();
            let sizes = body.iter().find(|l| l.contains(" nbytes ")).unwrap();
            let flags = body.iter().find(|l| l.contains(" flags ")).unwrap();
            out.push(format!(
                "size {} nbytes {} flags {}",
                word_after(sizes, "size"),
                word_after(sizes, "nbytes"),
                flags.split(" flags ").nth(1).unwrap().trim()
            ));
        } else if line.contains("EXTENT_DATA") {
            let body: Vec<&str> = body.copied().collect();
            let key = line.split("EXTENT_DATA ").nth(1).unwrap();
            let key = key.split(')').next().unwrap();
            let kind = body.iter().find(|l| l.contains(" type ")).unwrap();
            let disk = body.iter().find(|l| l.contains(" data disk byte")).unwrap();
            let within = body.iter().find(|l| l.contains(" data offset")).unwrap();
            let bytenr = word_after(disk, "byte");
            let name = own.iter().position(|b| *b == bytenr).unwrap_or_else(|| {
                own.push(bytenr);
                own.len() - 1
            });
            out.push(format!(
                "at {key} {} extent {name} disk {} offset {} len {}",
                kind.split(" type ").nth(1).unwrap().trim(),
                word_after(disk, "nr"),
                word_after(within, "offset"),
                word_after(within, "nr"),
            ));
        }
    }
    out
}

/// Each file's inode number and SHA-256, as the kernel reads them.
fn kernel_reads(image: &str, names: &[String]) -> Vec<(String, u64, String)> {
    guest_kernel_read_ok(
        image,
        "the kernel reads the twins",
        &format!(
            "cd \"$MNT\"\nfor f in {}; do printf '%s %s %s\\n' \"$f\" \"$(stat -c %i \"$f\")\" \
             \"$(sha256sum \"$f\" | cut -d' ' -f1)\"; done",
            names.join(" ")
        ),
    )
    .lines()
    .map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        (w[0].to_string(), w[1].parse().unwrap(), w[2].to_string())
    })
    .collect()
}

#[track_caller]
fn digests_clean(image: &str, when: &str) {
    assert_btrfs_check_clean(Path::new(image), when);
    let checked = oracle("btrfs")
        .args(["check", "--readonly", "--check-data-csum"])
        .arg(image)
        .output();
    assert_eq!(
        checked.status.code(),
        Some(0),
        "btrfs check --check-data-csum {when}:\n{}{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn the_edges_of_a_range_leave_what_the_kernel_leaves() {
    let scratch = Scratch::new("fallocate-edges");
    let image = scratch.image();
    guest_kernel_write_ok(&image, "the twins", &make_script());

    let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());
    for (n, k) in CASES.iter().enumerate() {
        assert_eq!(
            fallocate(fs, &format!("/a{n}"), k.mode, k.offset, k.len),
            0,
            "case {n}, {}: {}",
            k.what,
            last_error()
        );
    }
    unsafe { fs_btrfs_umount(fs) };
    digests_clean(&image, "after the ABI's changes");

    let mut kernel = String::from("cd \"$MNT\"\n");
    for (n, k) in CASES.iter().enumerate() {
        let flags = if k.mode & FS_BTRFS_FALLOC_PUNCH_HOLE != 0 {
            "-p"
        } else if k.mode & KEEP != 0 {
            "-n"
        } else {
            ""
        };
        kernel.push_str(&format!(
            "fallocate {flags} -o {} -l {} k{n}\n",
            k.offset, k.len
        ));
    }
    kernel.push_str("sync\n");
    guest_kernel_write_ok(&image, "the kernel's own fallocate", &kernel);
    digests_clean(&image, "after the kernel's own fallocate");

    let names: Vec<String> = (0..CASES.len())
        .flat_map(|n| [format!("a{n}"), format!("k{n}")])
        .collect();
    let seen = kernel_reads(&image, &names);
    let fs_tree = dump_tree(Path::new(&image), "5");
    for (n, k) in CASES.iter().enumerate() {
        let (a, t) = (&seen[n * 2], &seen[n * 2 + 1]);
        assert_eq!(
            a.2, t.2,
            "case {n}, {}: the kernel reads the twins differently",
            k.what
        );
        assert_eq!(
            shape(&fs_tree, a.1),
            shape(&fs_tree, t.1),
            "case {n}, {}: /{} is not what the kernel left for /{}",
            k.what,
            a.0,
            t.0
        );
    }

    // The kernel deletes all of it, which finds each reference left here.
    guest_kernel_write_ok(
        &image,
        "the kernel deletes the files",
        &format!("cd \"$MNT\"\nrm {}\nsync", names.join(" ")),
    );
    assert_btrfs_check_clean(Path::new(&image), "after the kernel deleted the files");
}

#[test]
fn ranges_on_a_selected_subvolume_match_the_kernel_and_preserve_its_snapshot() {
    let scratch = Scratch::new("fallocate-subvolume");
    let image = scratch.image();
    let shared = case("a snapshotted regular extent", "", PUNCH, K, 8 * K);
    let cases: Vec<&Case> = CASES.iter().chain([&shared]).collect();
    let shared_index = CASES.len();
    guest_kernel_write_ok(
        &image,
        "the selected subvolume's twins and snapshot",
        &format!(
            "btrfs subvolume create \"$MNT/sv\" >/dev/null\n\
             head -c 65536 /dev/urandom > \"$MNT/top-file\"\n\
             cp --reflink=never \"$MNT/top-file\" \"$MNT/sv/a{shared_index}\"\n\
             cp --reflink=never \"$MNT/top-file\" \"$MNT/sv/k{shared_index}\"\n\
             sync\nbtrfs subvolume snapshot -r \"$MNT/sv\" \"$MNT/snap\" >/dev/null\n{}",
            make_script().replacen("cd \"$MNT\"", "cd \"$MNT/sv\"", 1)
        ),
    );
    let ids = guest_kernel_read_ok(
        &image,
        "the selected subvolume and snapshot IDs",
        "btrfs subvolume list \"$MNT\" | awk '$NF == \"sv\" { print $2 }'\n\
         btrfs subvolume list \"$MNT\" | awk '$NF == \"snap\" { print $2 }'",
    );
    let ids: Vec<u64> = ids.lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    let preserved = vec![
        "top-file".to_string(),
        format!("snap/a{shared_index}"),
        format!("snap/k{shared_index}"),
    ];
    let before = kernel_reads(&image, &preserved);
    let snapshot_before = dump_tree(Path::new(&image), &ids[1].to_string());

    let top = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!top.is_null(), "mount_rw: {}", last_error());
    let selected = unsafe { fs_btrfs_open_subvolume(top, ids[0]) };
    assert!(!selected.is_null(), "open_subvolume: {}", last_error());
    for (index, change) in cases.iter().enumerate() {
        assert_eq!(
            fallocate(
                selected,
                &format!("/a{index}"),
                change.mode,
                change.offset,
                change.len
            ),
            0,
            "subvolume case {index}, {}: {}",
            change.what,
            last_error()
        );
    }
    unsafe {
        fs_btrfs_umount(selected);
        fs_btrfs_umount(top);
    }
    digests_clean(&image, "after the selected handle's range changes");

    let mut kernel = String::from("cd \"$MNT/sv\"\n");
    for (index, change) in cases.iter().enumerate() {
        let flags = if change.mode & FS_BTRFS_FALLOC_PUNCH_HOLE != 0 {
            "-p"
        } else if change.mode & KEEP != 0 {
            "-n"
        } else {
            ""
        };
        kernel.push_str(&format!(
            "fallocate {flags} -o {} -l {} k{index}\n",
            change.offset, change.len
        ));
    }
    kernel.push_str("sync\n");
    guest_kernel_write_ok(
        &image,
        "the kernel changes the subvolume's controls",
        &kernel,
    );
    digests_clean(&image, "after the kernel's subvolume range changes");

    let names: Vec<String> = (0..cases.len())
        .flat_map(|index| [format!("sv/a{index}"), format!("sv/k{index}")])
        .collect();
    let seen = kernel_reads(&image, &names);
    let tree = dump_tree(Path::new(&image), &ids[0].to_string());
    let extents = dump_tree(Path::new(&image), "extent");
    let references = |ino| {
        // Matched as text: `dump-tree` names the top level's root FS_TREE, not 5.
        let reference = format!("extent data backref root {} objectid {ino} ", ids[0]);
        let mut found: Vec<(u64, u64)> = extents
            .lines()
            .filter(|line| line.contains(&reference))
            .map(|line| (word_after(line, "offset"), word_after(line, "count")))
            .collect();
        found.sort_unstable();
        found
    };
    let mut compare = String::from("cd \"$MNT\"\n");
    for (index, change) in cases.iter().enumerate() {
        let (ours, control) = (&seen[index * 2], &seen[index * 2 + 1]);
        assert_eq!(
            ours.2, control.2,
            "{}: the kernel reads different bytes",
            change.what
        );
        assert_eq!(
            shape(&tree, ours.1),
            shape(&tree, control.1),
            "{}",
            change.what
        );
        assert_eq!(references(ours.1), references(control.1), "{}", change.what);
        compare.push_str(&format!("cmp sv/a{index} sv/k{index}\n"));
    }
    compare.push_str(&format!(
        "cmp top-file snap/a{shared_index}\ncmp top-file snap/k{shared_index}\n"
    ));
    guest_kernel_read_ok(
        &image,
        "the kernel compares every byte of the twins",
        &compare,
    );
    assert_eq!(kernel_reads(&image, &preserved), before);
    let snapshot_after = dump_tree(Path::new(&image), &ids[1].to_string());
    for (_, ino, _) in &before[1..] {
        assert_eq!(shape(&snapshot_before, *ino), shape(&snapshot_after, *ino));
    }

    let top = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!top.is_null(), "remount_rw: {}", last_error());
    let snapshot = unsafe { fs_btrfs_open_subvolume(top, ids[1]) };
    assert!(!snapshot.is_null(), "open snapshot: {}", last_error());
    for mode in [0, KEEP, PUNCH] {
        assert_eq!(
            fallocate(snapshot, &format!("/a{shared_index}"), mode, 0, 4096),
            -1
        );
        assert_eq!(fs_btrfs_last_errno(), 30, "{}", last_error());
    }
    unsafe {
        fs_btrfs_umount(snapshot);
        fs_btrfs_umount(top);
    }
    digests_clean(
        &image,
        "after refusing range changes on the read-only snapshot",
    );
}

/// What is refused changes nothing: the bytes read the same, the image is the
/// same bytes afterwards (its SHA-256), and the checker has nothing to say.
#[test]
fn what_is_not_written_yet_is_refused_and_changes_nothing() {
    let scratch = Scratch::new("fallocate-edges-refused");
    let image = scratch.image();
    guest_kernel_write_ok(
        &image,
        "files to refuse",
        "cd \"$MNT\"\n\
         head -c 65536 /dev/urandom > nocow_source\n\
         : > nocow\nchattr +C nocow\ncat nocow_source > nocow\n\
         fallocate -l 65536 reflinked\ncp --reflink=always reflinked other\n\
         fallocate -l 65536 snapped\n\
         sync\nbtrfs subvolume snapshot \"$MNT\" \"$MNT/snap\" >/dev/null\n\
         btrfs subvolume create \"$MNT/sub\" >/dev/null\n\
         fallocate -l 65536 \"$MNT/sub/file\"\n\
         cp --reflink=always \"$MNT/sub/file\" \"$MNT/sub/other\"\nsync",
    );
    // Asked before the image is hashed, so no guest mount falls between the
    // two hashes.
    let ids = guest_kernel_read_ok(
        &image,
        "the subvolume's id",
        "btrfs subvolume list \"$MNT\" | awk '$NF == \"sub\" { print $2 }'",
    );
    let id: u64 = ids.trim().parse().unwrap();

    let before_image = sha256_file(&image).unwrap();
    let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());

    for (path, why) in [
        ("/nocow", "part of a sector of a nodatacow file's data"),
        ("/reflinked", "part of a sector another file refers to"),
        ("/snapped", "part of a sector a snapshot refers to"),
    ] {
        let before = read(fs, path);
        assert_eq!(fallocate(fs, path, PUNCH, K, 8 * K), -1, "{why}");
        assert_eq!(fs_btrfs_last_errno(), ENOTSUP, "{why}: {}", last_error());
        assert_eq!(read(fs, path), before, "{why}: the bytes changed");
    }

    // More space than the volume holds, without asking the allocator for it.
    assert_eq!(fallocate(fs, "/other", 0, 0, 1 << 62), -1);
    assert_eq!(fs_btrfs_last_errno(), ENOTSUP, "{}", last_error());
    // More than any data block group holds in one piece.
    assert_eq!(fallocate(fs, "/other", 0, 1 << 30, 400 << 20), -1);
    assert_eq!(fs_btrfs_last_errno(), ENOTSUP, "{}", last_error());

    // The subvolume's handle refuses what the top level refuses.
    let sub = unsafe { fs_btrfs_open_subvolume(fs, id) };
    assert!(!sub.is_null(), "open_subvolume: {}", last_error());
    let before = read(sub, "/file");
    assert_eq!(fallocate(sub, "/file", PUNCH, K, 8 * K), -1);
    assert_eq!(fs_btrfs_last_errno(), ENOTSUP, "{}", last_error());
    assert_eq!(read(sub, "/file"), before);
    unsafe {
        fs_btrfs_umount(sub);
        fs_btrfs_umount(fs);
    }
    assert_eq!(
        before_image,
        sha256_file(&image).unwrap(),
        "a refusal wrote to the image"
    );
    digests_clean(&image, "after everything was refused");
}

/// Every mode in `modes` on `path` is refused as `why` says, and the whole
/// image is the same bytes afterwards.
#[track_caller]
fn refused_without_writing(image: &str, path: &str, why: &str, modes: &[u32]) {
    let before = sha256_file(image).unwrap();
    let fs = unsafe { fs_btrfs_mount_rw(c(image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());
    for &mode in modes {
        assert_eq!(
            fallocate(fs, path, mode, 0, 64 * K),
            -1,
            "{path}, mode {mode}: {why}"
        );
        assert_eq!(fs_btrfs_last_errno(), ENOTSUP, "{why}: {}", last_error());
        assert!(
            last_error().contains(why),
            "{path}, mode {mode}: refused for another reason than {why:?}: {}",
            last_error()
        );
    }
    unsafe { fs_btrfs_umount(fs) };
    assert_eq!(
        before,
        sha256_file(image).unwrap(),
        "{path}: a refusal wrote to the image ({why})"
    );
}

/// The shapes a range change does not write yet where a hole or a file's data
/// is recorded in another way (#735): a volume without the no-holes feature,
/// an explicit hole item left on a volume that has since gained it, and inline
/// data. Each is refused before anything is written. A punch over the explicit
/// hole item is not refused, so it is compared with the kernel's own.
#[test]
fn explicit_holes_and_inline_data_are_refused_without_writing_or_match_the_kernel() {
    // Without no-holes, the kernel records the gap of a sparse file as an item.
    let plain = Scratch::with_features("fallocate-explicit-holes", "^no-holes");
    let image = plain.image();
    let sparse = "cd \"$MNT\"\nhead -c 65536 /dev/urandom > source\nfor f in held a k; do\n\
                  dd if=source of=$f bs=4096 count=1 status=none\n\
                  dd if=source of=$f bs=4096 seek=8 count=1 conv=notrunc status=none\ndone\nsync";
    guest_kernel_write_ok(&image, "sparse files with hole items", sparse);
    refused_without_writing(&image, "/held", "no-holes", &[0, KEEP, PUNCH]);

    let tuned = oracle("btrfstune").arg("-n").arg(&image).output();
    assert!(
        tuned.status.success(),
        "btrfstune -n: {}",
        String::from_utf8_lossy(&tuned.stderr)
    );
    let tree = dump_tree(Path::new(&image), "5");
    assert!(
        tree.contains("extent data disk byte 0 nr 0"),
        "the volume no longer holds an explicit hole item:\n{tree}"
    );
    refused_without_writing(&image, "/held", "explicit hole item", &[0, KEEP]);

    // A punch from inside the first extent to inside the second, across the
    // hole item.
    let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());
    assert_eq!(
        fallocate(fs, "/a", PUNCH, 2 * K, 32 * K),
        0,
        "a punch across an explicit hole item: {}",
        last_error()
    );
    unsafe { fs_btrfs_umount(fs) };
    digests_clean(&image, "after the ABI's punch across a hole item");
    guest_kernel_write_ok(
        &image,
        "the kernel's own punch",
        "cd \"$MNT\"\nfallocate -p -o 2048 -l 32768 k\nsync",
    );
    digests_clean(&image, "after the kernel's punch across a hole item");
    let seen = kernel_reads(&image, &["a".to_string(), "k".to_string()]);
    assert_eq!(
        seen[0].2, seen[1].2,
        "the kernel reads the twins differently"
    );
    let tree = dump_tree(Path::new(&image), "5");
    assert_eq!(
        shape(&tree, seen[0].1),
        shape(&tree, seen[1].1),
        "a punch across a hole item is not what the kernel left"
    );

    // Inline data.
    let inline = Scratch::new("fallocate-inline");
    let image = inline.image();
    guest_kernel_write_ok(
        &image,
        "an inline file",
        "cd \"$MNT\"\nhead -c 100 /dev/urandom > inline\nsync",
    );
    let tree = dump_tree(Path::new(&image), "5");
    assert!(
        tree.contains("inline extent data"),
        "the kernel did not keep the file inline:\n{tree}"
    );
    refused_without_writing(&image, "/inline", "inline data", &[0, KEEP, PUNCH]);
}

/// Ranges that take part of a sector, or start and end in holes (#815). Each
/// recipe makes its file and, where the extent is shared, the file `r` before
/// its name that reads it too.
const PARTIAL_CASES: [Case; 18] = [
    // Whether the kernel leaves a hole's sectors alone was only ever read from
    // its source (#735): these are the ranges that were in doubt.
    case(
        "from inside a hole's sector to inside the next",
        "sparse",
        PUNCH,
        10 * K,
        4 * K,
    ),
    case(
        "from late in a hole's sector to early in the next",
        "sparse",
        PUNCH,
        12 * K - 1,
        2,
    ),
    case(
        "a sector's length, off sectors, at a hole's end",
        "sparse",
        PUNCH,
        26 * K,
        4 * K,
    ),
    case(
        "inside one sector of a hole",
        "sparse",
        PUNCH,
        12 * K + 100,
        200,
    ),
    case(
        "off sectors over several of a hole",
        "sparse",
        PUNCH,
        9 * K,
        18 * K,
    ),
    case(
        "off sectors in a trailing hole",
        "tail_hole",
        PUNCH,
        10 * K,
        4 * K,
    ),
    case(
        "to inside a partial last sector in a hole",
        "tail_hole",
        PUNCH,
        58 * K,
        3 * K,
    ),
    case(
        "off sectors in a file that is all hole",
        "all_hole",
        PUNCH,
        10 * K,
        4 * K,
    ),
    case(
        "from hole to hole, over data",
        "middle",
        PUNCH,
        10 * K,
        25 * K,
    ),
    // Nodatacow files: holes, space not written yet, and whole sectors of
    // data another file reads.
    case(
        "from hole to hole of a nodatacow file",
        "nocow_middle",
        PUNCH,
        10 * K,
        25 * K,
    ),
    case(
        "off sectors in a nodatacow file's hole",
        "nocow_middle",
        PUNCH,
        10 * K,
        4 * K,
    ),
    case(
        "off sectors, a nodatacow file's preallocation",
        "nocow_prealloc",
        PUNCH,
        K,
        8 * K,
    ),
    case(
        "past a nodatacow file's partial preallocated last sector",
        "nocow_prealloc_tail",
        0,
        0,
        64 * K,
    ),
    case(
        "whole sectors of shared nodatacow data",
        "nocow_shared",
        PUNCH,
        16 * K,
        16 * K,
    ),
    // Shared extents.
    case("off sectors of shared data", "shared", PUNCH, K, 8 * K),
    case(
        "inside one sector of shared data",
        "shared",
        PUNCH,
        100,
        200,
    ),
    case(
        "past the partial last sector of shared data",
        "shared_tail",
        0,
        0,
        64 * K,
    ),
    case(
        "whole sectors of shared preallocated space",
        "shared_prealloc",
        PUNCH,
        16 * K,
        16 * K,
    ),
];

const PARTIAL_RECIPES: &str = "cd \"$MNT\"\n\
     head -c 65536 /dev/urandom > source\n\
     sync\n\
     put() { dd if=source of=\"$1\" bs=4096 skip=\"$2\" seek=\"$3\" count=\"$4\" conv=notrunc status=none; sync; }\n\
     nocow() { : > \"$1\"; chattr +C \"$1\"; }\n\
     reader() { cp --reflink=always \"$1\" \"r$1\"; sync; }\n\
     nocow_reader() { nocow \"r$1\"; reader \"$1\"; }\n\
     sparse() { put \"$1\" 0 0 2; put \"$1\" 8 8 2; }\n\
     tail_hole() { put \"$1\" 0 0 2; truncate -s 62000 \"$1\"; sync; }\n\
     all_hole() { truncate -s 65536 \"$1\"; sync; }\n\
     middle() { put \"$1\" 4 4 4; truncate -s 65536 \"$1\"; sync; }\n\
     nocow_middle() { nocow \"$1\"; middle \"$1\"; }\n\
     nocow_data() { nocow \"$1\"; put \"$1\" 0 0 16; }\n\
     nocow_prealloc() { nocow \"$1\"; fallocate -l 65536 \"$1\"; sync; }\n\
     nocow_prealloc_tail() { nocow \"$1\"; fallocate -l 6144 \"$1\"; sync; }\n\
     nocow_tail() { nocow \"$1\"; dd if=source of=\"$1\" bs=5000 count=1 status=none; sync; }\n\
     nocow_shared() { nocow_data \"$1\"; nocow_reader \"$1\"; }\n\
     nocow_prealloc_shared() { nocow_prealloc \"$1\"; nocow_reader \"$1\"; }\n\
     shared() { put \"$1\" 0 0 16; reader \"$1\"; }\n\
     shared_tail() { dd if=source of=\"$1\" bs=5000 count=1 status=none; sync; reader \"$1\"; }\n\
     shared_prealloc() { fallocate -l 65536 \"$1\"; sync; reader \"$1\"; }\n\
     shared_prealloc_tail() { fallocate -l 6144 \"$1\"; sync; reader \"$1\"; }\n";

/// The references the extent tree records for the top level's inode `ino`, each
/// its offset and count.
fn top_references(extents: &str, ino: u64) -> Vec<(u64, u64)> {
    let roots = ["5", "FS_TREE"].map(|r| format!("extent data backref root {r} objectid {ino} "));
    let mut found: Vec<(u64, u64)> = extents
        .lines()
        .filter(|line| roots.iter().any(|r| line.contains(r)))
        .map(|line| (word_after(line, "offset"), word_after(line, "count")))
        .collect();
    found.sort_unstable();
    found
}

/// The kernel's own command for a change.
fn kernel_command(mode: u32, offset: u64, len: u64, name: &str) -> String {
    let flags = if mode & FS_BTRFS_FALLOC_PUNCH_HOLE != 0 {
        "-p"
    } else if mode & KEEP != 0 {
        "-n"
    } else {
        ""
    };
    format!("fallocate {flags} -o {offset} -l {len} {name}\n")
}

/// Each case leaves the twin the kernel changed: the same items, references
/// and bytes. A file that shares the extent keeps its own bytes and items.
/// Every difference is collected, so one does not hide the rest.
#[test]
fn partial_sectors_and_holes_leave_what_the_kernel_leaves_and_keep_other_readers() {
    let scratch = Scratch::new("fallocate-partial");
    let image = scratch.image();
    let mut script = String::from(PARTIAL_RECIPES);
    let mut names = Vec::new();
    let mut readers = Vec::new();
    for (n, k) in PARTIAL_CASES.iter().enumerate() {
        for twin in ["a", "k"] {
            script.push_str(&format!("{} {twin}{n}\n", k.recipe));
            names.push(format!("{twin}{n}"));
            if k.recipe.contains("shared") {
                readers.push(format!("r{twin}{n}"));
            }
        }
    }
    script.push_str("sync\n");
    guest_kernel_write_ok(&image, "the twins and their readers", &script);
    let readers_before = kernel_reads(&image, &readers);
    let tree_before = dump_tree(Path::new(&image), "5");

    let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());
    for (n, k) in PARTIAL_CASES.iter().enumerate() {
        assert_eq!(
            fallocate(fs, &format!("/a{n}"), k.mode, k.offset, k.len),
            0,
            "case {n}, {}: {}",
            k.what,
            last_error()
        );
    }
    unsafe { fs_btrfs_umount(fs) };
    digests_clean(&image, "after the ABI's changes");
    assert_eq!(
        kernel_reads(&image, &readers),
        readers_before,
        "the ABI's changes moved another reader's bytes"
    );

    let mut kernel = String::from("cd \"$MNT\"\n");
    for (n, k) in PARTIAL_CASES.iter().enumerate() {
        kernel.push_str(&kernel_command(k.mode, k.offset, k.len, &format!("k{n}")));
    }
    kernel.push_str("sync\n");
    guest_kernel_write_ok(&image, "the kernel's own fallocate", &kernel);
    digests_clean(&image, "after the kernel's own fallocate");
    assert_eq!(kernel_reads(&image, &readers), readers_before);

    let seen = kernel_reads(&image, &names);
    let tree = dump_tree(Path::new(&image), "5");
    let extents = dump_tree(Path::new(&image), "extent");
    let mut different = Vec::new();
    for (n, k) in PARTIAL_CASES.iter().enumerate() {
        let (ours, twin) = (&seen[n * 2], &seen[n * 2 + 1]);
        if ours.2 != twin.2 {
            different.push(format!("case {n}, {}: the bytes differ", k.what));
        }
        let (ours_is, kernel_is) = (shape(&tree, ours.1), shape(&tree, twin.1));
        if ours_is != kernel_is {
            different.push(format!(
                "case {n}, {}:\n  ours   {ours_is:#?}\n  kernel {kernel_is:#?}",
                k.what
            ));
        }
        let references = [ours.1, twin.1].map(|ino| top_references(&extents, ino));
        if references[0] != references[1] {
            different.push(format!(
                "case {n}, {}: references (ours, kernel) {references:?}",
                k.what
            ));
        }
    }
    for (name, ino, _) in &readers_before {
        if shape(&tree_before, *ino) != shape(&tree, *ino) {
            different.push(format!("/{name}, which shares an extent, has other items"));
        }
    }
    assert!(different.is_empty(), "{}", different.join("\n"));

    names.extend(readers);
    guest_kernel_write_ok(
        &image,
        "the kernel deletes the files",
        &format!("cd \"$MNT\"\nrm {}\nsync", names.join(" ")),
    );
    assert_btrfs_check_clean(Path::new(&image), "after the kernel deleted the files");
}

/// Part of a sector of a preallocated extent this one file reads at two
/// offsets, after a clone within the file. The kernel copies such a sector to a
/// new extent rather than writing it in place (`check_committed_ref` sees two
/// data references), which is not written here yet: the punch is refused and
/// the image is the same bytes. Whole sectors of it still punch. The kernel's
/// own punch of the twin is run so the evidence of what it leaves stays.
#[test]
fn part_of_a_preallocated_sector_one_file_reads_twice_is_refused_without_writing() {
    let scratch = Scratch::new("fallocate-alias");
    let image = scratch.image();
    guest_kernel_write_ok(
        &image,
        "two preallocated files",
        "cd \"$MNT\"\nfallocate -l 65536 a\nfallocate -l 65536 k\nsync",
    );
    let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());
    for path in ["/a", "/k"] {
        let cloned = unsafe {
            fs_btrfs_clone_range(fs, c(path).as_ptr(), 0, c(path).as_ptr(), 64 * K, 64 * K)
        };
        assert_eq!(cloned, 0, "clone within {path}: {}", last_error());
    }
    unsafe { fs_btrfs_umount(fs) };
    digests_clean(&image, "after the clones within each file");
    let before = sha256_file(&image).unwrap();
    for (offset, len) in [(K, 8 * K), (100, 200), (4 * K, 4 * K + 1)] {
        let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
        assert!(!fs.is_null(), "mount_rw: {}", last_error());
        let code = fallocate(fs, "/a", PUNCH, offset, len);
        let (errno, said) = (fs_btrfs_last_errno(), last_error());
        unsafe { fs_btrfs_umount(fs) };
        let what = format!("a punch of {len} bytes at {offset}");
        assert_eq!((code, errno), (-1, ENOTSUP), "{what}: {said}");
        assert!(
            said.contains("reference offsets") && said.contains("another reference may read"),
            "{what}: {said:?} does not name the second reference"
        );
        assert_eq!(
            before,
            sha256_file(&image).unwrap(),
            "{what}: a refusal wrote to the image"
        );
    }
    // A punch of whole sectors needs no write in place, and still happens.
    let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());
    assert_eq!(
        fallocate(fs, "/a", PUNCH, 4 * K, 4 * K),
        0,
        "{}",
        last_error()
    );
    unsafe { fs_btrfs_umount(fs) };
    guest_kernel_write_ok(
        &image,
        "the kernel's own punches",
        &format!(
            "cd \"$MNT\"\n{}{}sync",
            kernel_command(PUNCH, 4 * K, 4 * K, "k"),
            kernel_command(PUNCH, K, 8 * K, "k")
        ),
    );
    digests_clean(
        &image,
        "after the whole-sector punch and the kernel's punches",
    );
    let seen = kernel_reads(&image, &["a".to_string(), "k".to_string()]);
    assert_eq!(
        seen[0].2, seen[1].2,
        "the kernel reads the twins differently"
    );
}

/// What stays refused: part of a sector of a nodatacow file's data, and of
/// preallocated space another reference may read, whichever change needs it.
/// The image is the same bytes afterwards.
#[test]
fn partial_sectors_still_refused_write_nothing() {
    let scratch = Scratch::new("fallocate-partial-refused");
    let image = scratch.image();
    let recipes = [
        "nocow_data",
        "nocow_shared",
        "shared_prealloc",
        "nocow_prealloc_shared",
        "nocow_tail",
        "shared_prealloc_tail",
    ];
    let mut script = String::from(PARTIAL_RECIPES);
    for recipe in recipes {
        script.push_str(&format!("{recipe} {recipe}\n"));
    }
    // A snapshot taken after these two shares their extents.
    script.push_str(
        "nocow_data snap_nocow\nfallocate -l 65536 snap_prealloc\nsync\n\
         btrfs subvolume snapshot -r \"$MNT\" \"$MNT/snap\" >/dev/null\nsync\n",
    );
    guest_kernel_write_ok(&image, "files to refuse", &script);
    let before = sha256_file(&image).unwrap();
    let (nocow, shared) = ("nodatacow", "another reference may read");
    let punches = [
        (PUNCH, K, 8 * K),
        (PUNCH, 100, 200),
        (PUNCH, 4 * K, 4 * K + 1),
    ];
    let grow = [(0, 0, 64 * K), (KEEP, 0, 64 * K)];
    for (name, why, changes) in [
        ("nocow_data", nocow, &punches[..]),
        ("nocow_shared", nocow, &punches),
        ("rnocow_shared", nocow, &punches),
        ("snap_nocow", nocow, &punches),
        ("shared_prealloc", shared, &punches),
        ("rshared_prealloc", shared, &punches),
        ("nocow_prealloc_shared", shared, &punches),
        ("snap_prealloc", shared, &punches),
        ("nocow_tail", nocow, &grow),
        ("shared_prealloc_tail", shared, &grow),
    ] {
        for &(mode, offset, len) in changes {
            let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
            assert!(!fs.is_null(), "mount_rw: {}", last_error());
            let code = fallocate(fs, &format!("/{name}"), mode, offset, len);
            let (errno, said) = (fs_btrfs_last_errno(), last_error());
            unsafe { fs_btrfs_umount(fs) };
            let what = format!("{name}, mode {mode:#x}, {len} bytes at {offset}");
            assert_eq!((code, errno), (-1, ENOTSUP), "{what}: {said}");
            assert!(said.contains(why), "{what}: {said:?} does not say {why:?}");
        }
        assert_eq!(
            before,
            sha256_file(&image).unwrap(),
            "{name}: a refusal wrote to the image"
        );
    }
    digests_clean(&image, "after everything was refused");
}

/// A preallocation longer than the 256 MiB the kernel allocates at once (#815,
/// RANGE-03): the twin the kernel preallocates through its own `fallocate`
/// leaves the same items, so the split lands where the kernel puts it, on an
/// image large enough to hold both twins' extents.
///
/// The twins need a data block group to be preallocated in, and nothing makes
/// one on the way: `mkfs.btrfs` leaves a single 8 MiB group, and the ABI
/// reports that "allocating a new block group is not implemented" rather than
/// making one, which is what its first run on this image said. So the guest
/// allocates and frees 400 MiB before the twins exist: the kernel makes the
/// group for that file, and deleting the file leaves the whole group free —
/// more than the 256 MiB the ABI asks for first, with the 44 MiB after it
/// still in the same run. The image is 8 GiB so that this holds where a
/// kernel sizes a data chunk at a tenth of the device (832 MiB here): a 2 GiB
/// image has a 208 MiB group, smaller than the 256 MiB the first piece needs.
#[test]
fn a_preallocation_over_256_mib_splits_where_the_kernel_splits_it() {
    let scratch = Scratch::sized("fallocate-oversize", "no-holes", 8 << 30);
    let image = scratch.image();
    guest_kernel_write_ok(
        &image,
        "a data block group for the twins",
        "cd \"$MNT\"\nfallocate -l 400M fill && rm fill\n: > a0\n: > k0\nsync",
    );
    let len = 300 << 20;
    let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());
    let code = fallocate(fs, "/a0", 0, 0, len);
    let said = last_error();
    unsafe { fs_btrfs_umount(fs) };
    assert_eq!(code, 0, "300 MiB from a hole: {said}");
    digests_clean(&image, "after the ABI's preallocation");

    guest_kernel_write_ok(
        &image,
        "the kernel's own fallocate",
        &format!("cd \"$MNT\"\n{}sync", kernel_command(0, 0, len, "k0")),
    );
    digests_clean(&image, "after the kernel's own fallocate");

    let seen = kernel_reads(&image, &["a0".to_string(), "k0".to_string()]);
    assert_eq!(
        seen[0].2, seen[1].2,
        "the kernel reads the twins differently"
    );
    let tree = dump_tree(Path::new(&image), "5");
    let (ours, kernel) = (shape(&tree, seen[0].1), shape(&tree, seen[1].1));
    assert_eq!(ours, kernel, "ours {ours:#?}\nkernel {kernel:#?}");
    assert!(kernel.len() >= 3, "the kernel made one extent: {kernel:#?}");
}

/// Free data space that adds up to more than a preallocation asks for, but
/// lies in pieces no one of which holds it, is refused before anything is
/// written, where the kernel splits the extent across the pieces (RANGE-03,
/// #815). The kernel's own `fallocate` on the same image afterwards is the
/// control: it must succeed with more than one extent, or the volume was not
/// fragmented and the refusal proves nothing.
#[test]
fn free_space_only_in_pieces_is_refused_and_changes_nothing() {
    const M: u64 = 1 << 20;
    let len = 8 * M;
    let scratch = Scratch::new("fallocate-edges-fragmented");
    let image = scratch.image();
    // Fill the volume with 1 MiB files, each written out before the next so
    // they lie in order, then delete every other one: the data block groups
    // are left with 1 MiB gaps between the files that remain.
    guest_kernel_write_ok(
        &image,
        "free data space in 1 MiB pieces",
        "cd \"$MNT\"\n: > a\n: > k\nsync\n\
         n=0\n\
         while dd if=/dev/zero of=f$n bs=1M count=1 conv=fsync status=none 2>/dev/null; do n=$((n+1)); done\n\
         rm -f f$n\nsync\n\
         i=0\nwhile [ $i -lt $n ]; do rm f$i; i=$((i+2)); done\nsync\n",
    );
    let df = guest_kernel_read_ok(
        &image,
        "the data space left",
        "btrfs filesystem df -b \"$MNT\" | grep '^Data'",
    );
    let field = |name: &str| -> u64 {
        df.split(&format!("{name}="))
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("no {name}= in {df:?}"))
    };
    let free = field("total") - field("used");
    assert!(
        free >= 2 * len,
        "only {free} free data bytes, so a refusal would not be about pieces: {df}"
    );

    let before_image = sha256_file(&image).unwrap();
    let fs = unsafe { fs_btrfs_mount_rw(c(&image).as_ptr()) };
    assert!(!fs.is_null(), "mount_rw: {}", last_error());
    assert_eq!(
        fallocate(fs, "/a", 0, 0, len),
        -1,
        "{len} bytes were preallocated, so no 1 MiB gaps were left and this proves nothing"
    );
    assert_eq!(fs_btrfs_last_errno(), ENOTSUP, "{}", last_error());
    assert!(
        last_error().contains("contiguous free bytes"),
        "refused for another reason than space in pieces: {}",
        last_error()
    );
    assert!(read(fs, "/a").is_empty(), "the refused file has data");
    unsafe { fs_btrfs_umount(fs) };
    assert_eq!(
        before_image,
        sha256_file(&image).unwrap(),
        "refusing space in pieces wrote to the image"
    );
    digests_clean(&image, "after space in pieces was refused");

    guest_kernel_write_ok(
        &image,
        "the kernel's own fallocate over the pieces",
        &format!("cd \"$MNT\"\n{}sync\n", kernel_command(0, 0, len, "k")),
    );
    digests_clean(&image, "after the kernel's own fallocate over the pieces");
    let seen = kernel_reads(&image, &["a".into(), "k".into()]);
    let tree = dump_tree(Path::new(&image), "5");
    let ours = shape(&tree, seen[0].1);
    assert!(
        ours.len() == 1 && ours[0].starts_with("size 0 nbytes 0 "),
        "the refused file was changed: {ours:#?}"
    );
    let kernel = shape(&tree, seen[1].1);
    let extents = kernel.iter().filter(|l| l.starts_with("at ")).count();
    assert!(
        extents > 1,
        "the kernel preallocated {len} bytes in one extent, so the volume was not in pieces: {kernel:#?}"
    );
}
