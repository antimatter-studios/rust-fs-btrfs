//! THE KERNEL ORACLE: the real in-kernel btrfs driver, reading back
//! what this crate wrote.
//!
//! btrfs-progs is a second opinion on the same file format, written by
//! the same project, from the same specification. Linux is the thing
//! the images are actually for. A volume `btrfs check` calls clean can
//! still be one the kernel mounts differently — a directory entry it
//! will not find, an extent it reads shorter than we wrote it, a
//! checksum it recomputes to something else — and nothing on the host
//! can catch that, because a host mount is the kernel's job and macOS
//! has no btrfs at all.
//!
//! So a kernel oracle is a script run INSIDE the harness VM against a
//! loop mount of one of our images. It is the only place in this suite
//! where a filesystem is mounted, and it never happens on the host —
//! and never on a CI runner either, which is what used to make these
//! checks impossible from a Mac.
//!
//! ONE GUEST CALL PER CHECK. The script does the whole comparison —
//! mount, walk, hash, read attributes, unmount — and prints what it
//! found, rather than paying a round trip per question.
//!
//! THE IMAGE IS COPIED INTO THE GUEST'S OWN DISK for the mount, and
//! copied back afterwards when the test asked for a writable mount. A
//! loop mount reads through the page cache and writes back at its own
//! pace; pointing that at a file on the 9p share mixes two caches over
//! one file, and the host would be reading bytes the guest has not
//! written yet. The copy is sparse, so even the 2 GiB populated
//! fixtures cost a fraction of a second.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Output;
use std::sync::Mutex;

use crate::oracle::{guest_quote, guest_shell, in_guest, read_excerpt, repo, session, Run};

fn check_excerpt(path: &Path) -> String {
    read_excerpt(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

/// Mount `image` read-only in the guest and run `script` against it.
///
/// `$MNT` is the mount point, and `$IMG` the image, inside the guest.
/// The script runs under `bash -euo pipefail`, so an unchecked failure
/// inside it fails the call. Its stdout, its stderr and its exit status
/// come back exactly as they were.
///
/// The mount is `ro` AND the loop device is read-only, so a mount that
/// would have replayed a log or bumped the generation cannot change the
/// image behind the test's back — which matters more here than on any
/// other filesystem in the family, because a btrfs fixture is compared
/// against a superblock dump taken straight out of `mkfs.btrfs`, and a
/// single read-write mount moves `generation` and invalidates it.
#[track_caller]
pub fn guest_kernel_read(image: &str, script: &str) -> Output {
    run(image, script, Mount::ReadOnly)
}

/// Mount `image` read-write in the guest, run `script`, and bring the
/// image back to the host with whatever the kernel wrote in it.
///
/// The reverse direction: the kernel writes, this crate reads.
#[track_caller]
pub fn guest_kernel_write(image: &str, script: &str) -> Output {
    run(image, script, Mount::ReadWrite)
}

/// How the guest mounts the copy it makes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mount {
    /// Read-only, and the loop device is read-only too.
    ReadOnly,
    /// Read-write, and the image comes back with what the kernel wrote.
    ReadWrite,
    /// Read-write, and the copy is thrown away.
    ///
    /// The mount ITSELF is the thing being tested — a btrfs mount bumps
    /// the generation and rewrites the superblock whatever else happens
    /// — so an image that came back would no longer match the
    /// `dump-super` report taken straight out of `mkfs.btrfs`, and every
    /// fixture here is compared against exactly that.
    Scratch,
}

#[track_caller]
fn run(image: &str, script: &str, mount: Mount) -> Output {
    let _bracket = GUEST_MOUNT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    run_locked(image, script, mount, false)
}

/// [`run`] for a caller that already holds [`GUEST_MOUNT`].
///
/// `clear_log` empties the guest's ring buffer immediately before the
/// mount, so what the probe reads afterwards is what THIS mount said and
/// nothing older.
#[track_caller]
fn run_locked(image: &str, script: &str, mount: Mount, clear_log: bool) -> Output {
    session();
    assert!(
        std::path::Path::new(image).starts_with(repo()),
        "the kernel oracle was given {image}, which is outside {}. The guest sees this \
         repository and nothing else of the host.",
        repo().display()
    );

    let run = Run::new();
    let guest = guest_script(image, script, mount, &run, clear_log);
    let out = guest_shell(&guest)
        .unwrap_or_else(|error| panic!("cannot run the kernel oracle in the guest: {error}"));
    let Some(code) = run.code() else {
        panic!(
            "the kernel oracle could not run in the fs-linux-test-harness VM \
             (the harness exited {:?}). `chore vm:status` shows the VM.\n{}{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let (stdout, stderr) = run.streams("the kernel oracle's script");
    crate::evidence(&format!(
        "[kernel vm] mount -t btrfs -o {} {image} -> {code}",
        match mount {
            Mount::ReadOnly => "ro",
            Mount::ReadWrite => "rw",
            Mount::Scratch => "rw (discarded)",
        }
    ));
    Output {
        status: std::os::unix::process::ExitStatusExt::from_raw(code << 8),
        stdout,
        stderr,
    }
}

/// The guest side: copy in, mount, run, unmount, copy back.
///
/// Every step is checked, and the unmount happens on every path — a
/// loop device left attached to an image the next test rewrites is a
/// failure that lands somewhere else entirely.
///
/// The kernel forgets earlier scans before the loop device is attached. A
/// copy has its original's filesystem identifier, and the kernel refuses
/// with `File exists` to scan a generation lower than the one on record
/// through a different device path, so a read-write mount of one copy can
/// fail the mount of the next (#738). The settle comes first: a udev
/// worker still scanning the last device would put the record back after
/// the forget. `tests/kernel_oracle_forgets_scans.rs` forces the refusal,
/// and `tests/scripts/kernel-helper-forget.sh` holds the order.
fn guest_script(image: &str, script: &str, mount: Mount, run: &Run, clear_log: bool) -> String {
    let options = if mount == Mount::ReadOnly { "ro" } else { "rw" };
    // BEFORE the mount, not after it. The kernel does most of its
    // complaining while mounting — "free space tree is invalid" is
    // logged there and nowhere else — so a probe that cleared the buffer
    // from inside its own script cleared the evidence it was about to go
    // looking for, and reported whatever arrived late.
    let clear = if clear_log { "dmesg -C" } else { "true" };
    let losetup = if mount == Mount::ReadOnly {
        "--read-only"
    } else {
        ""
    };
    // The guest suite binds repo/tmp to guest disk. A read-only loop can
    // use one of those private scratch files directly. The device check
    // below keeps the copy when scratch resolves to a shared mount.
    let local_scratch = mount == Mount::ReadOnly
        && in_guest()
        && std::path::Path::new(image).starts_with(repo().join("tmp"));
    let copy_back = if mount == Mount::ReadWrite {
        r#"cp --sparse=always -- "$work/image" "$IMG""#
    } else {
        "true"
    };
    format!(
        r#"set -euo pipefail
mkdir -p {dir}
IMG={image}
{guest_work}
if [ "{local_scratch}" = 1 ]; then
    work="$(mktemp -d /var/tmp/fs-btrfs-kernel.XXXXXX)"
else
    work="$(guest_work fs-btrfs-kernel {mode} "$IMG")"
fi
mnt="$work/mnt"
backing="$work/image"
loop=""
bound=0
status=0
teardown_failed() {{
    printf 'kernel oracle: %s; work kept at %s\n' "$1" "$work" >&2
    exit 1
}}
cleanup() {{
    local result=$? probe=0 settle_status=0 attempt error
    trap - EXIT
    if [ -d "$mnt" ]; then
        mountpoint -q -- "$mnt" || probe=$?
        case "$probe" in
            0) umount -- "$mnt" || teardown_failed "could not unmount $mnt" ;;
            32) ;;
            *) teardown_failed "could not determine whether $mnt was mounted (status $probe)" ;;
        esac
    fi
    if [ -n "$loop" ]; then
        losetup -d "$loop" || teardown_failed "could not detach $loop"
        udevadm settle --timeout=10 || settle_status=$?
    fi
    # The loop opens the bind mount, so a regular unmount proves that
    # autoclear has dropped its file reference. Detach and udev settlement
    # alone can return while the kernel still holds that reference.
    if [ "$bound" = 1 ]; then
        for ((attempt = 0; attempt < 50; attempt++)); do
            if error=$(umount -- "$backing" 2>&1); then
                bound=0
                break
            fi
            sleep 0.1
        done
        [ "$bound" = 0 ] || teardown_failed "could not release backing file $backing: $error"
    fi
    if [ "$settle_status" != 0 ]; then
        printf 'kernel oracle: udev did not settle after detaching %s (status %s)\n' "$loop" "$settle_status" >&2
        result="$settle_status"
    fi
    # The kernel writes on unmount. Copy back a successful writable run
    # only after the mount is gone and the loop has been detached.
    if [ "$result" = 0 ] && [ "$status" = 0 ]; then
        {copy_back} || result=$?
    fi
    rm -rf -- "$work" || teardown_failed "could not remove $work"
    # Publishing the script status makes Rust treat the oracle as completed.
    # Do that only once all teardown steps have succeeded.
    if [ "$result" = 0 ]; then
        printf %s "$status" > {status}
    fi
    exit "$result"
}}
trap cleanup EXIT
mkdir -p "$mnt"
if [ "{local_scratch}" = 1 ] && [ "$(stat -Lc %d -- "$IMG")" = "$(stat -c %d -- "$work")" ]; then
    touch "$backing"
    mount --bind "$IMG" "$backing"
    bound=1
else
    cp --reflink=never --sparse=always -- "$IMG" "$backing"
fi
udevadm settle
btrfs device scan --forget >/dev/null
loop="$(losetup --find --show {losetup} "$backing")"
{clear}
mount -t btrfs -o {options} "$loop" "$mnt"
MNT="$mnt" IMG="$IMG" bash -euo pipefail -c {script} > {stdout} 2> {stderr} || status=$?"#,
        clear = clear,
        guest_work = GUEST_WORK,
        mode = if mount == Mount::ReadOnly { "ro" } else { "rw" },
        local_scratch = u8::from(local_scratch),
        dir = guest_quote(&run.dir.to_string_lossy()),
        image = guest_quote(image),
        script = guest_quote(script),
        stdout = guest_quote(&run.stdout.to_string_lossy()),
        stderr = guest_quote(&run.stderr.to_string_lossy()),
        status = guest_quote(&run.status.to_string_lossy()),
    )
}

/// [`guest_kernel_read`], with the script's output as text and a failure
/// that prints everything the guest said.
#[track_caller]
pub fn guest_kernel_read_ok(image: &str, what: &str, script: &str) -> String {
    let out = guest_kernel_read(image, script);
    assert!(
        out.status.success(),
        "[{what}] the kernel could not read back {image} ({:?}):\n{}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// [`guest_kernel_write`], with the same treatment.
#[track_caller]
pub fn guest_kernel_write_ok(image: &str, what: &str, script: &str) -> String {
    let out = guest_kernel_write(image, script);
    assert!(
        out.status.success(),
        "[{what}] the kernel could not write to {image} ({:?}):\n{}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// What the kernel reported, as `(kind, path) -> value`.
fn parse(report: &str) -> BTreeMap<(String, String), String> {
    report
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut fields = line.splitn(3, '\t');
            let kind = fields.next().unwrap_or_default().to_string();
            let path = fields.next().unwrap_or_default().to_string();
            let value = fields.next().unwrap_or_default().to_string();
            ((kind, path), value)
        })
        .collect()
}

/// The guest script: walk the mounted tree, hash every file, read the
/// metadata this test cares about, and print `kind<TAB>path<TAB>value`.
///
/// One invocation does all of it. The alternative — a guest call per
/// question — is a hundred round trips for one image.
const REPORT: &str = r#"
cd "$MNT"
find . -mindepth 1 -printf '%P\n' | sort | while read -r path; do
    kind="$(stat -c '%F' "$path" | tr ' ' '-')"
    printf 'type\t%s\t%s\n' "$path" "$kind"
    printf 'mode\t%s\t%s\n' "$path" "$(stat -c '%a' "$path")"
    case "$kind" in
        regular-file | regular-empty-file)
            printf 'size\t%s\t%s\n' "$path" "$(stat -c '%s' "$path")"
            printf 'sha256\t%s\t%s\n' "$path" "$(sha256sum "$path" | cut -d' ' -f1)"
            ;;
        symbolic-link)
            printf 'target\t%s\t%s\n' "$path" "$(readlink "$path")"
            ;;
    esac
    names="$(getfattr -h -m '.' --absolute-names "$path" 2>/dev/null | sed -n '2,$p' || true)"
    attrs=""
    for name in $names; do
        value="$(getfattr --only-values -n "$name" "$path" 2>/dev/null | od -An -tx1 | tr -d ' \n')"
        attrs="$attrs${attrs:+,}$name=$value"
    done
    if [ -n "$attrs" ]; then
        printf 'xattrs\t%s\t%s\n' "$path" "$attrs"
    fi
done
printf 'kernel\t\t%s\n' "$(uname -r)"
"#;

/// Mount `image` read-only in the guest and report everything in it:
/// for every path, its type, mode, size, SHA-256, symlink target and
/// extended attributes, keyed by `(kind, path)`.
///
/// ONE GUEST CALL. A test compares this against what it wrote.
#[track_caller]
pub fn guest_kernel_report(image: &str, what: &str) -> BTreeMap<(String, String), String> {
    parse(&guest_kernel_read_ok(image, what, REPORT))
}

/// What one round trip through the in-kernel driver produced.
pub struct KernelProbe {
    /// What the kernel read back out of the file the script wrote.
    pub readback: String,
    /// Every btrfs line the kernel logged above info level DURING this
    /// mount, and nothing from any other.
    pub complaints: Vec<String>,
}

/// THE COPIES LIVE IN THE GUEST'S RAM WHEN THEY FIT, and on its disk when
/// they do not. The guest's disk is a qcow2 overlay on the host, so every
/// copy a mount makes there, and everything the kernel writes through the
/// loop device, is written to the host's drive and thrown away seconds
/// later: about 750 mounts in a kernel tier. The guest's memory is already
/// the host's (a memfd the size of the guest), so a copy in `/dev/shm`
/// costs the host no write and no extra memory.
///
/// `guest_work <name> <ro|rw> <file>...` prints a new private directory for
/// copies of those files. It is on `/dev/shm` only when that is tmpfs, has
/// room, and the guest keeps 512 MiB available after the copies have grown
/// to their worst case: their allocated bytes for a read-only loop, which
/// cannot write, and their whole length for a writable one, which the
/// kernel may fill. 64 MiB more covers the loop's own cache. Otherwise it
/// is on `/var/tmp`, as it always was. The bytes, the loop device and the
/// mount are the same in both places; only where the copy sits differs.
const GUEST_WORK: &str = r#"guest_work() {
    local name="$1" mode="$2" need=$((64 << 20)) file avail room
    shift 2
    for file in "$@"; do
        if [ "$mode" = ro ]; then
            need=$((need + $(stat -Lc '%b * %B' -- "$file")))
        else
            need=$((need + $(stat -Lc %s -- "$file")))
        fi
    done
    avail=$(awk '$1 == "MemAvailable:" {print $2 * 1024}' /proc/meminfo)
    room=$(df -B1 --output=avail /dev/shm 2>/dev/null | tail -n 1 || true)
    if [ "$(stat -f -c %T /dev/shm 2>/dev/null || true)" = tmpfs ] &&
        [ $((avail - need)) -ge $((512 << 20)) ] && [ $((${room:-0})) -ge "$need" ]; then
        mktemp -d "/dev/shm/$name.XXXXXX"
    else
        mktemp -d "/var/tmp/$name.XXXXXX"
    fi
}"#;

/// One guest mount at a time, across every helper in this module.
///
/// THE KERNEL LOG IS ONE BUFFER FOR THE WHOLE GUEST, and that makes a
/// concurrent mount somebody else's evidence. It is not hypothetical:
/// `tests/kernel_readback.rs` has two tests, and libtest ran them at
/// once. One mounts every fixture and fails if the kernel says anything
/// above info level; the other mounts an image THIS CRATE wrote, with
/// the free space tree deliberately marked invalid — so the kernel says
/// "free space tree is invalid", correctly, and the first test read it
/// out of the buffer and blamed whichever fixture it was on. Which
/// fixture that was depended on timing, so the suite failed on a
/// different image each run and passed outright when the two tests
/// happened not to overlap.
///
/// So every mount this module makes holds this lock for as long as it
/// needs the buffer — the probe keeps it across the mount AND the
/// reading afterwards. Test binaries run one at a time, so a lock inside
/// the process is enough; the alternative, telling every caller to pass
/// `--test-threads=1`, is a rule nobody can see from the test that
/// depends on it.
static GUEST_MOUNT: Mutex<()> = Mutex::new(());

/// Check a pool with btrfs-progs while holding the kernel registry lock.
/// The checker attaches and scans every member, so a concurrent copy of
/// the same seed pool must not register those identities for a mount.
#[track_caller]
pub fn guest_kernel_pool_check(images: &[&str]) -> Output {
    let _bracket = GUEST_MOUNT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    crate::oracle::oracle("bash")
        .arg(repo().join("tests/support/check-pool.sh"))
        .args(images)
        .output()
}

/// MOUNT THE IMAGE READ-WRITE, WRITE A FILE, READ IT BACK, and report
/// what the kernel said about it while doing so.
///
/// This is the gate that decides whether the in-kernel btrfs driver
/// accepts an image at all — a mount that succeeds but cannot do IO is
/// not a pass, and neither is one the kernel completes while logging a
/// warning, because that is exactly the shape of defect a
/// self-consistent parser produces: an image malformed in a way the
/// mount itself tolerated.
///
/// It runs on a copy the guest throws away, so the fixture is unchanged:
/// mounting btrfs read-write bumps the generation and rewrites the
/// superblock whatever else happens, and every fixture here is compared
/// against a `dump-super` taken straight out of `mkfs.btrfs`.
///
/// One guest call: clear the log, mount, write, sync, read, unmount,
/// report.
#[track_caller]
pub fn guest_kernel_probe(image: &str, payload: &str) -> KernelProbe {
    let _bracket = GUEST_MOUNT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let script = format!(
        "printf %s {payload} > \"$MNT/probe.txt\"\n\
         sync -f \"$MNT\"\n\
         printf 'readback\\t%s\\n' \"$(cat \"$MNT/probe.txt\")\"",
        payload = guest_quote(payload)
    );
    // The buffer is cleared by the wrapper, immediately before the
    // mount. The complaints are read AFTER the unmount, which happens
    // outside the script, so that is a second call — still inside the
    // lock, so nothing else has mounted anything in between.
    let out = run_locked(image, &script, Mount::Scratch, true);
    assert!(
        out.status.success(),
        "the in-kernel btrfs driver REFUSED {image} ({:?}):\n{}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let readback = String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("readback\t").map(str::to_string))
        .unwrap_or_default();

    // `|| true`: grep exits 1 when it matches nothing, which is the good
    // case here rather than a failure.
    let log = guest_shell("dmesg | grep -Ei 'BTRFS (warning|error|critical|alert|emerg)' || true")
        .unwrap_or_else(|error| panic!("cannot read the guest's kernel log: {error}"));
    assert!(
        log.status.success(),
        "cannot read the guest's kernel log:\n{}",
        String::from_utf8_lossy(&log.stderr)
    );
    KernelProbe {
        readback,
        complaints: String::from_utf8_lossy(&log.stdout)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_string)
            .collect(),
    }
}

/// One image derived from a base by overlaying byte ranges on it: each
/// `(offset, file)` writes the whole of `file` at `offset`.
///
/// What a crash test hands the kernel. The images it needs differ from
/// one another by a few tree blocks and a superblock, and each is half
/// a gigabyte of mostly hole, so they are never materialised on the
/// host: the patches cross the share, and the guest builds each image
/// on its own disk just before it mounts it.
pub struct Variant {
    /// What the test calls it, for its own failure messages.
    pub label: String,
    /// `(offset, file)`, applied in order. Every file lives inside this
    /// repository, which is the only part of the host the guest sees.
    pub patches: Vec<(u64, std::path::PathBuf)>,
}

/// What the kernel and the checker made of one [`Variant`].
#[derive(Debug)]
pub struct VariantVerdict {
    /// The variant's label.
    pub label: String,
    /// Whether `mount -o ro` succeeded.
    pub mounted: bool,
    /// What `mount` printed when it refused.
    pub mount_error: String,
    /// The script's standard output, when the mount succeeded.
    pub report: String,
    /// The script's exit status (0 when it was not run).
    pub report_status: i32,
    /// Every btrfs line the kernel logged above info level during this
    /// variant's mount, and nothing from any other.
    pub complaints: Vec<String>,
    /// `btrfs check --readonly`'s exit status on the variant.
    pub check_status: i32,
    /// Everything `btrfs check` printed, both streams.
    pub check_output: String,
    pub check_skipped: bool,
}

/// MOUNT MANY VARIANTS OF ONE IMAGE, IN ONE GUEST CALL: for each, build
/// it, mount it read-only (on a read-only loop device), run `script`
/// against `$MNT`, unmount, and hand the same bytes to `btrfs check
/// --readonly`.
///
/// One call rather than one per variant because a crash sweep is dozens
/// of mounts, and each is otherwise a round trip, a sparse copy of the
/// base across the share and a lock cycle. The base crosses once.
///
/// A refused mount is DATA here, not a failure: an interrupted commit
/// may legitimately leave an image the kernel refuses, and the test is
/// what decides whether that refusal was acceptable. The helper fails
/// only when the guest could not run the sweep at all.
///
/// The kernel's device registry is told to forget between variants.
/// Every variant carries the same fsid and devid with a different
/// generation, and a registry still holding the previous one's is a
/// mount failure that has nothing to do with the bytes, and would be graded
/// as the kernel refusing them. The settle comes first, as in
/// [`guest_script`]: a udev worker still scanning the variant just detached
/// would put the record back after the forget (#742). A forget that fails
/// stops the sweep, because every verdict after it could be that failure.
#[track_caller]
pub fn guest_kernel_read_variants(
    base: &std::path::Path,
    variants: &[Variant],
    script: &str,
) -> Vec<VariantVerdict> {
    let _bracket = GUEST_MOUNT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    session();
    let inside = |path: &std::path::Path| {
        assert!(
            path.starts_with(repo()),
            "the kernel oracle was given {}, which is outside {}. The guest sees this \
             repository and nothing else of the host.",
            path.display(),
            repo().display()
        );
    };
    inside(base);
    let base_len = base.metadata().expect("stat the variant base").len();

    let run = Run::new();
    let results = run.dir.join(format!(
        "variants.{}",
        run.status.file_stem().unwrap_or_default().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&results);

    let mut calls = String::new();
    for (index, variant) in variants.iter().enumerate() {
        calls.push_str(&format!("variant {index}"));
        for (offset, file) in &variant.patches {
            inside(file);
            let len = file.metadata().expect("stat the variant patch").len();
            assert!(
                offset.checked_add(len).is_some_and(|end| end <= base_len),
                "variant patch {} at {offset} extends beyond the base image",
                file.display()
            );
            calls.push_str(&format!(
                " {offset} {} {len}",
                guest_quote(&file.to_string_lossy())
            ));
        }
        calls.push('\n');
    }
    let guest = format!(
        r#"set -euo pipefail
base={base}
res={results}
SCRIPT={script}
mkdir -p "$res"
{guest_work}
work="$(guest_work fs-btrfs-variants rw "$base")"
mnt="$work/mnt"
mkdir -p "$mnt"
loop=""
cleanup() {{
    mountpoint -q "$mnt" && umount "$mnt" || true
    if [ -n "$loop" ]; then losetup -d "$loop" 2>/dev/null || true; fi
    rm -rf "$work"
}}
trap cleanup EXIT
# Only the patch ranges may change: both graders have read-only access.
# Keep one guest-local working image and restore those ranges after grading
# each cut. The original fixture stays untouched.
cp --reflink=auto --sparse=always -- "$base" "$work/image"
apply_patches() {{
    while [ $# -gt 0 ]; do
        dd if="$2" of="$work/image" bs=65536 oflag=seek_bytes seek="$1" conv=notrunc status=none
        shift 3
    done
}}
restore_patches() {{
    while [ $# -gt 0 ]; do
        dd if="$base" of="$work/image" bs=65536 iflag=skip_bytes,count_bytes oflag=seek_bytes \
            skip="$1" seek="$1" count="$3" conv=notrunc status=none
        shift 3
    done
}}
variant() {{
    out="$res/$1"
    shift
    mkdir -p "$out"
    apply_patches "$@"
    udevadm settle
    btrfs device scan --forget >/dev/null
    dmesg -C
    loop="$(losetup --find --show --read-only "$work/image")"
    if mount -t btrfs -o ro "$loop" "$mnt" 2> "$out/mount.err"; then
        echo 1 > "$out/mounted"
        s=0
        MNT="$mnt" bash -euo pipefail -c "$SCRIPT" > "$out/report" 2> "$out/report.err" || s=$?
        echo "$s" > "$out/report.status"
        umount "$mnt"
    else
        echo 0 > "$out/mounted"
    fi
    losetup -d "$loop"
    loop=""
    dmesg | grep -Ei 'BTRFS (warning|error|critical|alert|emerg)' > "$out/complaints" || true
    c=0
    btrfs check --readonly "$work/image" > "$out/check" 2>&1 || c=$?
    echo "$c" > "$out/check.status"
    restore_patches "$@"
    # Inspect the full transcript. The excerpt may hide a skipped pass.
    LC_ALL=C awk 'tolower($0) ~ /skip/ && !index($0, "checking quota groups skipped (not enabled on this FS)") {{ print "1"; exit }}' "$out/check" > "$out/check.skipped"
}}
{calls}btrfs device scan --forget >/dev/null 2>&1 || true
echo done > "$res/finished""#,
        base = guest_quote(&base.to_string_lossy()),
        guest_work = GUEST_WORK,
        results = guest_quote(&results.to_string_lossy()),
        script = guest_quote(script),
    );
    let out = guest_shell(&guest)
        .unwrap_or_else(|error| panic!("cannot run the kernel oracle in the guest: {error}"));
    assert!(
        results.join("finished").is_file(),
        "the variant sweep did not finish in the fs-linux-test-harness VM (the harness \
         exited {:?}). `chore vm:status` shows the VM.\n{}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let read = |index: usize, name: &str| -> String {
        std::fs::read_to_string(results.join(index.to_string()).join(name)).unwrap_or_default()
    };
    let number = |index: usize, name: &str| -> i32 {
        read(index, name).trim().parse().unwrap_or_else(|_| {
            panic!(
                "variant {index} ({}) left no {name} behind, so the guest did not finish it",
                variants[index].label
            )
        })
    };
    let verdicts: Vec<VariantVerdict> = variants
        .iter()
        .enumerate()
        .map(|(index, variant)| {
            let mounted = number(index, "mounted") == 1;
            VariantVerdict {
                label: variant.label.clone(),
                mounted,
                mount_error: read(index, "mount.err"),
                report: read(index, "report"),
                report_status: if mounted {
                    number(index, "report.status")
                } else {
                    0
                },
                complaints: read(index, "complaints")
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(str::to_string)
                    .collect(),
                check_status: number(index, "check.status"),
                check_output: check_excerpt(&results.join(index.to_string()).join("check")),
                check_skipped: read(index, "check.skipped").trim() == "1",
            }
        })
        .collect();
    let _ = std::fs::remove_dir_all(&results);
    crate::evidence(&format!(
        "[kernel vm] mount -t btrfs -o ro + btrfs check --readonly, {} variants of {} -> \
         {} mounted",
        verdicts.len(),
        base.display(),
        verdicts.iter().filter(|v| v.mounted).count()
    ));
    verdicts
}

/// What [`guest_kernel_pool_read`] found.
pub struct PoolRead {
    /// `btrfs check --readonly`'s exit status over the whole pool.
    pub check_status: i32,
    /// What `btrfs check` printed, both streams.
    pub check: String,
    /// The script's output, run against the read-only mount of the pool.
    pub out: Output,
}

/// Attach every member of a pool in the guest, read-only, and ask the
/// two oracles about it: `btrfs check --readonly` over the whole pool,
/// then the kernel, mounting it read-only and running `script` against
/// it as [`guest_kernel_read`] does for one image.
///
/// A pool cannot be loop-mounted one file at a time: the kernel has to
/// be told about every member first, which is what `btrfs device scan`
/// over the loop devices does. The registry is told to forget before and
/// after, so a member it remembers from another copy of the same pool
/// (the same fsid, the same devids) cannot stand in for one of these. The
/// forget before attaching waits for udev and has to succeed, as in
/// [`guest_script`] (#742).
#[track_caller]
pub fn guest_kernel_pool_read(images: &[&str], script: &str) -> PoolRead {
    pool_run(images, script, false, false)
}

/// [`guest_kernel_pool_read`], mounted **read-write**: the kernel runs
/// `script` against the pool and unmounts it, and then `btrfs check
/// --readonly` inspects what the kernel left. The members are copies in
/// the guest, thrown away afterwards; the images on the host are not
/// changed. [`guest_kernel_pool_update`] keeps them.
///
/// What a writable mount proves that a read-only one cannot: that the
/// kernel accepts the pool for writing and can allocate in it, on whichever
/// device it chooses.
#[track_caller]
pub fn guest_kernel_pool_write(images: &[&str], script: &str) -> PoolRead {
    pool_run(images, script, true, false)
}

/// [`guest_kernel_pool_write`], with what the kernel wrote **kept**: when the
/// script succeeds, each member's copy in the guest is written back over its
/// image on the host, after the unmount and `btrfs check`, as
/// [`guest_kernel_write`] does for one image. For a test whose next step
/// reads what the kernel wrote.
#[track_caller]
pub fn guest_kernel_pool_update(images: &[&str], script: &str) -> PoolRead {
    pool_run(images, script, true, true)
}

/// The pool oracles, the mount read-only (`btrfs check` first) or
/// read-write (`btrfs check` after the unmount), and whether the members are
/// copied back.
#[track_caller]
fn pool_run(images: &[&str], script: &str, writable: bool, keep: bool) -> PoolRead {
    let _bracket = GUEST_MOUNT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    session();
    for image in images {
        assert!(
            std::path::Path::new(image).starts_with(repo()),
            "the kernel oracle was given {image}, which is outside {}. The guest sees this \
             repository and nothing else of the host.",
            repo().display()
        );
    }
    let run = Run::new();
    let check = run.dir.join(format!(
        "{}.check",
        run.status.file_stem().unwrap_or_default().to_string_lossy()
    ));
    let check_status = check.with_extension("check-status");
    let members: Vec<String> = images.iter().map(|i| guest_quote(i)).collect();
    let check_cmd = format!(
        "c=0\nbtrfs check --readonly \"${{loops[0]}}\" > {} 2>&1 || c=$?\nprintf %s \"$c\" > {}",
        guest_quote(&check.to_string_lossy()),
        guest_quote(&check_status.to_string_lossy()),
    );
    let (losetup, options, check_before, check_after) = if writable {
        ("", "rw", String::from("true"), check_cmd)
    } else {
        ("--read-only", "ro", check_cmd, String::from("true"))
    };
    // The loop devices are detached before the copy, so that it reads
    // everything the kernel wrote through them.
    let copy_back = if keep {
        format!(
            "if [ \"$status\" = 0 ]; then\n\
             for l in \"${{loops[@]}}\"; do losetup -d \"$l\"; done\n\
             loops=()\n\
             i=0\n\
             for img in {}; do\n\
             cp --sparse=always \"$work/member-$i\" \"$img\"\n\
             i=$((i + 1))\n\
             done\n\
             fi",
            members.join(" ")
        )
    } else {
        String::from("true")
    };
    let guest = format!(
        r#"set -euo pipefail
mkdir -p {dir}
{guest_work}
work="$(guest_work fs-btrfs-pool {mode} {members})"
mnt="$work/mnt"
mkdir -p "$mnt"
loops=()
cleanup() {{
    mountpoint -q "$mnt" && umount "$mnt" || true
    for l in "${{loops[@]}}"; do losetup -d "$l" 2>/dev/null || true; done
    btrfs device scan --forget >/dev/null 2>&1 || true
    rm -rf "$work"
}}
trap cleanup EXIT
udevadm settle
btrfs device scan --forget >/dev/null
i=0
for img in {members}; do
    cp --sparse=always "$img" "$work/member-$i"
    loops+=("$(losetup --find --show {losetup} "$work/member-$i")")
    i=$((i + 1))
done
btrfs device scan "${{loops[@]}}" >/dev/null
{check_before}
mount -t btrfs -o {options} "${{loops[0]}}" "$mnt"
status=0
MNT="$mnt" bash -euo pipefail -c {script} > {stdout} 2> {stderr} || status=$?
umount "$mnt"
{check_after}
{copy_back}
printf %s "$status" > {status}"#,
        dir = guest_quote(&run.dir.to_string_lossy()),
        guest_work = GUEST_WORK,
        mode = if writable { "rw" } else { "ro" },
        members = members.join(" "),
        script = guest_quote(script),
        stdout = guest_quote(&run.stdout.to_string_lossy()),
        stderr = guest_quote(&run.stderr.to_string_lossy()),
        status = guest_quote(&run.status.to_string_lossy()),
    );
    let out = guest_shell(&guest)
        .unwrap_or_else(|error| panic!("cannot run the kernel oracle in the guest: {error}"));
    let Some(code) = run.code() else {
        panic!(
            "the pool oracle could not run in the fs-linux-test-harness VM (the harness \
             exited {:?}). `chore vm:status` shows the VM.\n{}{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let (stdout, stderr) = run.streams("the pool oracle's script");
    let check_text = check_excerpt(&check);
    let check_code = std::fs::read_to_string(&check_status)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .expect("the guest ran btrfs check over the pool, and recorded its status");
    let _ = std::fs::remove_file(&check);
    let _ = std::fs::remove_file(&check_status);
    crate::evidence(&format!(
        "[kernel vm] btrfs check + mount -t btrfs -o {}, a pool of {} -> check {check_code}, \
         script {code}",
        if writable { "rw" } else { "ro" },
        images.len()
    ));
    PoolRead {
        check_status: check_code,
        check: check_text,
        out: Output {
            status: std::os::unix::process::ExitStatusExt::from_raw(code << 8),
            stdout,
            stderr,
        },
    }
}
