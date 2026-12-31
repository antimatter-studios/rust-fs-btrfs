# rust-fs-btrfs

Pure-Rust, clean-room [Btrfs](https://btrfs.readthedocs.io/) driver. A reader for
the Btrfs on-disk format built over the shared
[`rust-fs-core`](https://github.com/antimatter-studios/rust-fs-core) block-device
trait, exposing a stable C ABI (`fs_btrfs_*`) for FFI from C/C++, Swift or Go.

Published on crates.io as `rust-fs-btrfs`; the library name is `fs_btrfs`.

Btrfs is a copy-on-write filesystem: nothing is overwritten in place, every
structure is a B-tree, and the physical location of any byte is resolved through
the chunk tree rather than computed from a fixed formula. That makes it a
different shape of problem from ext4 or NTFS — a reader has to bootstrap the
chunk tree out of the superblock's embedded system chunk array before it can
address anything else at all.

- **Clean-room** — written from the published on-disk format, not translated
  from kernel or `btrfs-progs` source
- **Permissive** — MIT, with a permissive dependency tree (no GPL/LGPL anywhere)
- **Cross-platform** — the driver reads images on Linux, macOS and Windows; only
  the test oracle needs a Linux kernel

## Status

Under active development. Reading is supported for single- and multi-device
volumes in the single, dup, raid0, raid1 and raid10 profiles, with every
checksum type and compression the kernel writes, extended attributes, ACLs,
and paths into subvolumes and snapshots; raid5/6 is refused. Writing commits
real transactions the kernel accepts, but covers only overwrites: in place
for `nodatacow` files, and copy-on-write inside a file's existing extents.
`fsck.btrfs` checks without repairing, `mkfs.btrfs` formats one device, and
send streams are read and written. **[docs/features.md](docs/features.md) is
the full list**: every feature, its state (supported, experimental, partial,
refused, not supported or upcoming), the release it shipped in, its tracking
issue and the test that checks it. Every pull request that changes behaviour
updates it, and `tests/docs_describe_the_code.rs` fails a row that falls
behind the code.

The [on-disk format support matrix](docs/format-support.md) lists read and
write support, named refusals, and the tests behind each policy.

## Command-line tools

`fs.btrfs` reads a Btrfs image or device **directly**: no mount, no kernel
driver, no VM. It is an escape hatch for getting data off a disk that will not
mount, not a place to do real filesystem work.

```sh
chore cli:install                     # build and stage them in tmp/cli/bin
export PATH="$PWD/tmp/cli/bin:$PATH"   # the line cli:install prints
rust-fs-btrfs doctor                  # is every name on PATH this program?
```

One multi-call binary, `rust-fs-btrfs`, behind the `cli` cargo feature (the
static library gains nothing from it). Installed, `fs.btrfs` is a symlink to it;
`rust-fs-btrfs fs ...` is the same tool under the one name nothing else can
shadow, and `cargo run --features cli -- fs ...` works before anything is
installed. `--version` prints `<name> (rust-fs-btrfs) <version>`.

Metadata is JSON on stdout by default, `--text` for people. A failure is
`{"error": "...", "code": N}` on stderr and `N` is the exit status: 1 failed,
2 the command line was wrong, 3 the verb exists and this library cannot do it,
4 the volume's state refused it (`rm`, `rmdir`, `mv`, `ln`, `mkdir`,
`subvolume`, `truncate` or `defragment` meeting a directory that is not empty, a name already
there, a missing target, a part of the path that is not a directory or, for `defragment`, a
path that is not a regular file).

| verb | state |
|---|---|
| `ls [PATH]` | JSON entries: name, type, size, mode, mtime, inode, `subvolume`, and a symlink's target. A path into a subvolume or a snapshot is followed, as a mount shows it |
| `ls --recursive [PATH]` (`-R`) | Depth-first entries with absolute `path` (`path_hex` for non-UTF-8 bytes) and `depth` from PATH. Subvolumes and snapshots are entered and marked; symlinks are never followed |
| `stat PATH` | One path's inode, type, mode, owner, links, size, allocated bytes and all four times as signed seconds plus nanoseconds. A symlink is reported without following it; device nodes include major/minor numbers. `btrfs` holds subvolume id, flags, generation, transid, sequence and the compression property (null when absent) |
| `read PATH [-o FILE]` | the file's raw bytes: inline, compressed (zlib, LZO, zstd), sparse, inside a subvolume or through a snapshot. With `-o`, as for `xattr -o` and `export`, FILE may not be the image itself, under any name; `-o` stages `FILE.partial` and stops if that name is taken |
| `export PATH DEST` | one regular file through the shared bounded transfer, with its byte count and SHA-256, published only when complete; `--replace` for an existing DEST, `DEST -` for raw bytes on stdout, `--verify` to read the staged copy back first |
| `export --recursive PATH DEST` | a directory tree through the shared tree transfer, every item reported and a partial tree exiting 1. Subvolumes and snapshots are entered; existing directories are merged into; `--max-depth` bounds the walk; special files are skipped. Symlinks need `--preserve=links`, which recreates their targets without following them and keeps hard links, a snapshot's files apart from its source's; `--preserve=times` sets the stored access and modification times |
| `import SOURCE PATH` | a local file, or `-` for stdin, through the shared bounded transfer: staged beside PATH under `.fs-btrfs-import-PID-N.partial`, written copy-on-write in bounded chunks, each committed, and published by one committed rename only when complete, with its byte count and SHA-256. `--replace` replaces an existing file in that rename's transaction, never deleting it first; `--verify` reads the staged file back through a fresh open first. A refusal, a full volume or a signal unlinks the staged file and leaves PATH as it was; a crash between the last write and the rename leaves the old file and the staged one, which `rm` removes. Only the top-level subvolume is written ([#431][i431]) |
| `import --recursive SOURCE PATH` | a local tree through the shared tree transfer, each file staged and published as above, existing directories merged into, `--max-depth` bounding the walk. Links, times and holes (`--preserve`) are refused with exit 3 |
| `xattr PATH [NAME [-o FILE]]` | list extended attribute names and byte lengths as JSON (`--text` for people), or read a named value as raw bytes to stdout or a file. Namespace prefixes are preserved; non-UTF-8 names include `name_hex`. Inspection only, including inside subvolumes and snapshots |
| `get [KEY]` / `info [KEY]` | `fs`, `label`, `total_bytes`, `free_bytes` (from `bytes_used`), `block_size` (the sector size), `dirty` (a log to replay, or the error flag), and `btrfs.*`: fsid, metadata UUID, node size, checksum type, device count, generation, feature names. From the superblock alone, so a volume that will not mount still answers |
| `write PATH` | an existing file, overwritten with at least as many bytes from stdin as it holds: a NODATACOW file (`chattr +C`) in place at the same length, so a crash part-way through can leave it half written, part old bytes and part new; any other one copy-on-write into new extents, growing it where the library can, committed as one transaction. A path that does not exist, or fewer bytes than the file holds, is refused with exit 3 naming `create` or `truncate`, which make that change; which copy-on-write cases the library writes and which it still refuses, with exit 3 and its reason, is the Writing section of [docs/features.md](docs/features.md) ([#261][i261]) |
| `write --atomic PATH` | replaces the file instead of writing into it, at any length: stdin is staged beside it as `.fs-btrfs-write-PID-RANDOM.partial`, created 0600 without set-id bits and given the old file's extended attributes and mode only once its contents are in, then renamed over it in one committed transaction, so a crash leaves PATH holding exactly the old contents or the new ones (a crash before the rename can leave the staged file, which `rm` removes). The replacement is a new inode with the old mode, owner and extended attributes; its access, modification, change and creation times are new (modification when its contents were complete, change at the rename). Refused with exit 3 before the image is opened for writing: a file with several names, since renaming over one would leave the others on the old contents; a file whose inode flags a new file in its directory would not take; a NODATACOW file given any bytes, which this library cannot write into a new file yet ([#900][i900]); and `--at`, which writes in place. A path ending in `/` exits 2 ([#899][i899]) |
| `write --at BYTES PATH` | positioned writes are not implemented (exit 3), including `--at 0`; refused before reading stdin or opening the target. `--offset` still means the filesystem's position inside TARGET |
| `mkdir`, `create`, `ln [-s]`, `rm`, `rmdir`, `mv` | each makes, links, removes or moves one name, committed as one transaction (`--mode` for `mkdir` and `create`). A directory that is not empty is refused with exit 3; what else is refused is the Writing section of [docs/features.md](docs/features.md) |
| `mkdir --parents PATH` (`-p`) | every missing directory on the way is made and the report lists them (`{"path": ..., "created": [...]}`); a chain already there is success with nothing written. A file, a symlink or a name too long on the way exits 1, before anything is made |
| `truncate PATH BYTES` | sets a file's length as one transaction: shrinking releases what lies past the new end, growing records a hole; the cases still refused, with exit 3, are the Writing section of [docs/features.md](docs/features.md) |
| `defragment [--target SIZE] PATH` | rewrites each run of a file's adjacent extents shorter than SIZE (32M unless given) as one extent, copy-on-write, committed as one transaction, as `btrfs filesystem defragment -t` does for one file; the report counts the file's extent items before and after, the runs rewritten and the bytes copied. Inline, preallocated and compressed extents stay as they are, and a reflink's extents are copied. A missing path or one that is not a regular file exits 4; an extent a snapshot may share exits 3 ([#305][i305]) |
| `set label VALUE` | writes the label (at most 255 bytes) into every superblock copy, each with a fresh checksum; a pool of several devices is refused |
| `resize SIZE [--force]` | grows or shrinks a single-device filesystem as one transaction: `20G`, `+1G`, `-512M` or `max` (all of the device). An image file is made longer first and cut after a shrink; a shrink needs `--force`. A chunk past the new end, which only a balance could move, and a pool of several devices are refused with exit 3 ([#264][i264]) |
| `balance [-d[FILTERS]] [-m[FILTERS]]` | relocates every data (`-d`) or metadata (`-m`) block group the filters select into a newly allocated chunk and removes the old one, as `btrfs balance start` spells it: `convert=PROFILE` gives the new chunk another profile (single to dup or dup to single, one device), `profiles=single\|dup` and `usage=PERCENT` narrow the selection, and a group already in the target profile stays where it is (`soft`, always). Every group selected is checked before the first moves; another conversion, a group in another profile and one device of a pool are refused with exit 3, leaving the image as it was. `-m` moves metadata groups only: `btrfs balance start` moves system groups with them, and a balance here does not ([#704][i704]). The kernel's `devid`, `drange`, `vrange`, `limit` and `stripes` filters answer `not implemented` (exit 3) ([#402][i402]) |
| `subvolume create [--mode OCTAL] PATH` | an empty subvolume in a directory of the top-level subvolume, mode 0755 unless `--mode` says otherwise, committed as one transaction; the report carries its `id`, and `ls` marks it `subvolume: true`. A name already there or a missing parent exits 4; a read-only top level, a volume with quotas enabled or a top level carrying a `btrfs.*` property exits 3 ([#267][i267]) |
| `subvolume delete PATH` | deletes the subvolume at PATH, in a directory of the top-level subvolume, as `btrfs subvolume delete` does: lazily, as one transaction, the kernel's cleaner dropping its tree on the next read-write mount; the report carries its `id`. A missing name, one that is no subvolume or a missing parent exits 4; the default subvolume, one holding another subvolume, a read-only top level or a volume with quotas enabled exits 3 ([#267][i267]) |
| `subvolume snapshot [--read-only] SOURCE PATH` | snapshots the subvolume at SOURCE (`/` for the top level) as PATH, in a directory of the top-level subvolume, as `btrfs subvolume snapshot` does, committed as one transaction; `-r` is `--read-only`, and the report carries its `id`. A source that is no subvolume, a name already there or a missing parent exits 4; a read-only top level or a volume with quotas enabled exits 3 ([#267][i267]) |
| `subvolume set-read-only ID true\|false` | makes subvolume ID read-only, or writable again, as `btrfs property set ro` does; an id no subvolume has exits 4 |
| `subvolume set-default ID` | makes subvolume ID the one a mount without `subvol=` shows, as `btrfs subvolume set-default` does; an id no subvolume has exits 4 |

`fs.btrfs disk.img ls -R --max-depth 8 --limit 1000 /home` walks with
each directory's names sorted as bytes. Defaults are depth 64 and 100000
entries; both options require `--recursive`. Plain `ls` lists depth 1.
A starting file is listed alone at depth 0. A real directory already visited
by its (subvolume, inode) identity is listed with `"revisited": true` and not
entered again. A snapshot's copied nested subvolumes remain empty, as the
kernel shows them. An exact fit succeeds; one more entry past either bound,
or a directory that cannot be read, exits 1 with the collected entries on
stdout and the bound or path named on stderr. A missing starting path prints
no report. Zero bounds allow an empty tree; `--limit 0` allows no entry and
`--max-depth 0` none below PATH.

`mkfs.btrfs` makes a single-device filesystem with the standard formatter's
defaults (metadata and system DUP, data single, the free-space tree, skinny
metadata, no-holes) on a device or image of at least 128 MiB:

```sh
mkfs.btrfs --size 1G -L BACKUP disk.img
truncate -s 4G disk.img && mkfs.btrfs -n 32768 --csum xxhash disk.img
```

It takes `-L`, `-n` (4 KiB to 64 KiB), `--csum` (crc32c, xxhash, sha256,
blake2), `-U`, `-f`, `-q` and `--size`, and accepts `-s 4096`, `-m dup`,
`-d single` and `-K`, which name what it makes. Any other sector size or profile
is refused by name rather than ignored. The layout is the standard formatter's,
measured from its output at sizes from 300 MiB to 300 GiB, written once at
generation 1; `tests/cli_mkfs_kernel.rs` has `btrfs check` and the kernel accept
it.

`fsck.btrfs` checks a volume without changing it, as `btrfs check --readonly`
does: every tree block's checksum and keys, the extent tree against the trees
that use the extents, block groups against their extents, chunks against device
extents, the free-space tree against the space nothing uses, and the namespace
(link counts, directory sizes, entries naming no inode).

```sh
fsck.btrfs disk.img          # exit 0 clean, 4 problems found, 8 could not check
fsck.btrfs --text disk.img   # one line per finding
```

It repairs nothing: `-y` and `-p` are refused (exit 16) rather than
accepted and ignored. `tests/cli_fsck_oracle.rs` holds it to `btrfs check` on
twelve clean fixtures and eight kinds of damage.

`--offset BYTES` addresses a volume inside a whole-disk image.

Every name has a man page (section 1; `man fs.btrfs`, `man fs.btrfs-ls`) and zsh,
bash and fish completions, written by the binary itself from the arguments it
parses (`rust-fs-btrfs generate man|completions SHARE`), so they cannot
describe a flag it does not take.

The release tarball, `rust-fs-btrfs-<version>-<platform>.tar.gz` (a `.zip` for
Windows, with a copy of the program for each name), is an install
prefix: `bin/rust-fs-btrfs` and `bin/fs.btrfs` (a relative symlink to it),
`share/man/man1/`, the completions under `share/zsh/site-functions/`,
`share/bash-completion/completions/` and `share/fish/vendor_completions.d/`,
`share/rust-fs-btrfs/CAVEATS`, and `LICENSE`. rust-fs-core's `package-cli`
(`../rust-fs-core/scripts/package-cli.sh`), reading `[package.metadata.package-cli]` in
`Cargo.toml`, builds and checks it; CI builds it on every pull request.

`chore test:cli` tests the tools **as installed**, whatever PATH resolves:
`rust-fs-btrfs doctor` first, then `tests/cli/test-*.sh`, against a volume the
kernel populated in the harness VM (`test-disks/cli/`, with the kernel's own
manifest of every path, size and SHA-256). `tests/cli_oracle.rs` holds `get` to
`btrfs inspect-internal dump-super`, and checks that a volume `fs.btrfs` refuses
as damaged is one `btrfs check --readonly` refuses too; after `fs.btrfs write`,
`tests/cli_write_kernel.rs` has `btrfs check --readonly` find the volume clean
and the kernel read back exactly the bytes written.

[i261]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/261
[i899]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/899
[i900]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/900
[i264]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/264
[i267]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/267
[i305]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/305
[i431]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/431
[i402]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/402
[i704]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/704

## Test contract

Two layers, and only one of them can tell you the driver is right.

**Layer 1 — unit tests.** Fast, hermetic, no external tooling. They run on every
`cargo test` and prove the parser is *self-consistent*: that it accepts the
fixtures the crate builds for itself and reports the values those fixtures
encode.

That is a weaker claim than it looks. When a fixture is hand-built from the same
reading of the spec as the parser, a misread field is encoded wrong and decoded
wrong in exactly the same way, and the assertion passes. Byte-order slips,
transposed magic values, checksums computed over the wrong span — none of them
disturb a round-trip. A green unit suite means the driver is consistent with
itself, not that it reads Btrfs.

**Layer 2 — the real-kernel gate.** Real filesystems, built by the canonical
`mkfs.btrfs`, described by `btrfs inspect-internal dump-super`, checked by
`btrfs check`, and mounted by the in-kernel Btrfs driver. The driver then parses
those same images and must agree with the reference dump field by field.

This layer is **blocking in CI** (`.github/workflows/ci.yml`, gated by the
always-run `ci-ok` check), not an optional confirmation. The gate builds the full
fixture matrix, loop-mounts every image, writes and reads a file back through the
kernel, performs a whole transaction with this crate and has `btrfs check` and a
real mount judge the result, and fails if the kernel logs a single btrfs warning
— a mount that succeeds while the kernel complains is not a pass.

The case for making it blocking is empirical. In the sister
[XFS driver](https://github.com/antimatter-studios/rust-fs-xfs) the equivalent
gate found **three live parser bugs on its first run**, with the entire unit
suite green: a superblock magic with two bytes transposed, checksums stored
little-endian while every other field is big-endian, and a checksum computed over
the structure rather than the whole sector. Each is invisible to a round-trip
test and fatal against a real filesystem. There is no reason to expect Btrfs —
with more indirection, more checksum algorithms and more layout variation — to be
kinder.

**All of it happens inside the [fs-linux-test-harness][harness] VM**, and that is
the part worth knowing. Every `mkfs.btrfs`, every `btrfs check`, every `btrfs
inspect-internal` and every loop mount runs in one pinned Debian guest, on a
developer's machine exactly as in CI. It used to run on the CI runner under
`sudo`, which meant the kernel half of this gate could not be run on a Mac at
all, and on Linux only by handing a test suite root. The consequence you can see
from a laptop: `chore test` is the gate, wherever you are.

[harness]: https://github.com/antimatter-studios/fs-linux-test-harness

**Nothing skips.** A missing fixture, a missing tool or a VM that will not boot
fails the test that needed it, naming the task that provides it. That is not
tidiness either: this repository's leaf oracle once ran against no fixtures at
all and reported green, and the compression and nodatacow oracles found nothing
on every pull request for the same reason ([#69][i69]).

[i69]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/69

### The geometry matrix

One list, in `test-disks/guest-build-images.sh`, built by one builder inside the
harness guest — so the gate a developer runs locally and the gate that guards the
branch cannot cover different ground. (There used to be two builders, and they
disagreed.)

| Fixture | `mkfs.btrfs` args | What it moves |
|---------|-------------------|---------------|
| `default` | — | the baseline the tooling picks for itself |
| `node4k` / `node16k` | `-n 4096` / `-n 16384` | every b-tree item offset |
| `csum-crc32c` | `--csum crc32c` | the classic checksum, 4 bytes used of 32 |
| `csum-xxhash` | `--csum xxhash` | 8-byte digest in a 32-byte field |
| `csum-sha256` | `--csum sha256` | full-width digest |
| `csum-blake2` | `--csum blake2` | full-width digest, different algorithm id |
| `single` | `-d single -m single` | explicit single profile, chunk-tree layout |
| `dup` | `-d dup -m dup` | duplicated data and metadata block groups |
| `mixed` | `-M` | data and metadata folded into one block-group type |

Each fixture is a ~400 MiB image written as `test-disks/btrfs-<name>.img` beside
its `test-disks/btrfs-<name>.superdump`. A geometry `mkfs.btrfs` refuses **fails
the build** — a fixture that quietly stopped being generated is a hole in the gate
that still reports green.

Beyond the matrix, the same builder produces the fixtures that need a *mount* to
populate: two filesystems filled until the fs tree is three levels deep, a
compressing mount per algorithm (zlib, LZO, zstd), subvolumes and snapshots,
extended attributes including a hash collision, a `chattr +C` file with no
checksums, a leaf split caught either side, a commit captured six times over, and
a two-device RAID1 pool. `test-disks/build-fixtures.sh --artefacts` lists every
file a full build produces.

## Running the gate

Use the QEMU engine on Linux and macOS. The Linux tests run in the guest on either host.

```sh
export FLTH_ENGINE=qemu
chore siblings   # ../rust-fs-core and ../fs-linux-test-harness, at their pinned refs
chore tools      # what the HOST needs: ripgrep, and the harness VM (QEMU and KVM/HVF)
chore fixtures   # every fixture, built by the real kernel inside the guest
chore test       # the whole gate, exactly as CI runs it
```

`chore tools` prints the exact install command for anything the host is missing.
On macOS `chore test` notices the host is not Linux and runs `chore test:vm`
instead — the same sources, compiled and run inside the guest.

On Linux, `chore prove` runs the CI tiers in order, continues after failures,
and reports each task's verdict and log under `tmp/logs/`. The runner is
rust-fs-core's shared `../rust-fs-core/scripts/prove.sh`, run in place; this
repository keeps no copy of it (rust-fs-core #524).

CI does not run that in-guest suite (`chore test:vm`): every test it runs
already runs in CI's own jobs, so a second in-guest run repeated them. Its
`guest-smoke` job runs `chore guest-smoke`, which boots the guest and checks
that the guest tooling answers; a developer on a Mac runs the whole suite in
the guest themselves.

The runner-selection jobs (`*-gate`), `changes` and `ci-ok` handle GitHub
scheduling and aggregation. The unit timing soak is opt-in in CI, and the
`cli` job's x86_64 release tarball check is CI-only. The `test-arm64` tiers
run locally on the host architecture, so native arm64 results require arm64
Linux.

### The tiers

`chore test` is the whole thing; each tier can be run on its own while working:

| Task | What it runs |
|------|--------------|
| `chore test:unit` | needs no tool, no fixture and no VM — the debug profile, which is the one that traps an arithmetic overflow |
| `chore test:images` | reads a fixture, needs no VM; this is what a machine without KVM can still run |
| `chore test:oracle` | the driver writes, btrfs-progs reads back, every tool call inside the guest |
| `chore test:kernel` | the driver writes, **the real kernel** reads back: our images loop-mounted in the guest |
| `chore guest-smoke` | the guest boots and its guest tooling answers (CI's smoke; not the suite) |
| `chore test:vm` | the whole suite compiled and run inside the guest |
| `chore test:scripts` | the shell tests |

Register each new integration test file in `tests/main.rs`.
`scripts/test-targets.sh` derives its tier from the test source. CI checks the
registration and the execution floor for each suite so every suite reaches the
gate ([#70][i70]).

To run one module, pass its name as a filter, for example
`scripts/test.sh --locked --test main suite::read_path_cost::`.

[i70]: https://github.com/antimatter-studios/rust-fs-btrfs/issues/70

### Output

A task prints a verdict, not a transcript: a line per tier, a final count, and
the path of the log under `tmp/logs/` that holds everything else. A failing
tier is one line as well — its status and its log — unless
`OUTPUT_BUDGET_FAIL_TAIL=N` asks for the last N lines. `chore test --
--verbose` (or `OUTPUT_BUDGET_VERBOSE=1`) streams the whole run. Each tier
carries a **measured output budget** for lines and bytes. A passing tier warns
up to 10% over either limit and fails above that (exit 65). A failing command
keeps its exit status. The budget table is at the top of `chores.yml`.

The runner and the wrapper enforcing that are `scripts/tier.sh` and
`scripts/output-budget.sh` from **rust-fs-core**, run in place from the sibling
checkout at the pinned version. They are not copied into this repository,
because a copy is something that drifts.

## Lint

```sh
chore lint       # cargo fmt --check, and clippy with -D warnings
```

## Building

`rust-fs-core` comes from crates.io, pinned to an exact version in `Cargo.toml`, so a
plain build needs nothing beside this checkout:

```sh
cargo build --release
```

The test tiers and lints run rust-fs-core's scripts in place from a sibling checkout;
`chore siblings` puts it at `../rust-fs-core` using `FS_CORE_SCRIPTS_REF` from `chores.yml`.

To build against an unreleased rust-fs-core, override the registry version locally with a
`.cargo/config.toml` in this repository (git ignores it):

```toml
[patch.crates-io]
rust-fs-core = { path = "../rust-fs-core" }
```

Cargo.lock then records the path source. Do not commit that change.

## Verifying a release

From the next release onward, every version published to crates.io is
also attached to the GitHub release for its tag, with a build-provenance
attestation signed by this repository's release workflow. It proves the
crate was built by `.github/workflows/release.yml` from a commit in this
repository, not uploaded from someone's machine. To check the crates.io
download of version `X.Y.Z`:

```sh
curl -sSfLo rust-fs-btrfs-X.Y.Z.crate https://static.crates.io/crates/rust-fs-btrfs/rust-fs-btrfs-X.Y.Z.crate
gh attestation verify rust-fs-btrfs-X.Y.Z.crate \
  --repo antimatter-studios/rust-fs-btrfs \
  --signer-workflow antimatter-studios/rust-fs-btrfs/.github/workflows/release.yml
```

The workflow refuses to attest a `.crate` whose sha256 differs from the
checksum crates.io records for that version, so the file on the release
page and the crates.io download are the same bytes.

## Changelog

The latest releases; every release, with the reasoning behind each change, is in [CHANGELOG.md](CHANGELOG.md).

### v0.13.0 — 2026-12-22

- Releases carry the command-line tools for Windows, on x86_64 and arm64,
  as zips.
- **Breaking:** the C ABI is behind an `ffi` feature, off by default.
- `fs.btrfs` writable verbs and `fsck.btrfs` open a target by its exact path
  bytes.

### v0.12.0 — 2026-12-16

- Releases carry a linux-arm64 tarball.
- A nodatacow file can be given new data, and `fs.btrfs write --atomic`
  replaces one.
- A log written by a kernel before 5.17 is replayed.
- `Filesystem::rebuild_missing_device` rebuilds a missing pool member onto a
  blank device.

### v0.11.0 — 2026-12-13

- `fs.btrfs` supports verified file transfers and recursive import and
  export. Namespace operations refused by the volume's state exit 4,
  and missing paths report the JSON error kind `not_found`.

### v0.10.2 — 2026-10-07

- The release's tarballs are packaged again, by rust-fs-core 0.3.7's release workflow.
- Depends on `rust-fs-core` 0.3.7.

### v0.10.1 — 2026-10-06

- The tools are released again.
- The family's scripts run in place from rust-fs-core 0.3.6.
- A release's notes are its CHANGELOG section.

### v0.10.0 — 2026-10-06

- Published as `rust-fs-btrfs`, the repository's name.
- Depends on `rust-fs-core` 0.3.0.

### v0.9.0 — 2026-10-06

- The last version published as `am-fs-btrfs`.
- `fsck.btrfs`, and `fs_btrfs::check` under it (#260).
- `mkfs.btrfs`, and `fs_btrfs::mkfs` under it (#259).
- `Error::InvalidGeometry`.

### v0.8.1 — 2026-10-03

- A release attaches the command-line tools.
- A copy-on-write file can be written (#61, first slice).
- The command-line plumbing comes from am-fs-core's `cli` feature.

### v0.8.0 — 2026-09-30

- In-image paths cross the C ABI as bytes, not UTF-8 (#214).
- `rust-fs-btrfs`, the command-line tools, as one multi-call binary.
- `fs.btrfs ls`, `read`, `get` and `info`.
- `fs.btrfs write`, for the one write this library can make.
- Man pages and shell completions, and the release tarball's layout.
- A transaction keeps each block group's `used` count true.
- A commit writes `ROOT_ITEM.generation_v2` with `generation`.
- A transaction touching a block group whose free-space records span two leaves is refused, instead of recording that free space twice.

### v0.7.0 — 2026-09-27

- `fs_btrfs_readlink` follows the family readlink contract.
- The parsers are fuzzed, on two tiers.
- A path can cross into subvolumes.
- Extended attributes can be read.
- Mounting no longer reads the whole filesystem tree.
- A lookup fetches the name by key.
- A read cannot follow an extent item's window outside its extent.
- A compressed stream that decodes short is refused anywhere but the file's last extent.
- A new tree block is never placed on a superblock copy.
- A commit fills its backup-root slot.
- An in-place write no longer overwrites data a snapshot still reads.

## License

MIT — see [LICENSE](LICENSE).
