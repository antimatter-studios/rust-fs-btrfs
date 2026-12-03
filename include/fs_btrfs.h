/*
 * fs_btrfs.h — C ABI for the pure-Rust Btrfs driver.
 *
 * Link against libfs_btrfs.a. Distinct handles are independent; a single
 * handle must not be used concurrently from two threads.
 *
 * Error convention: functions returning int return 0 on success and -1
 * on failure; functions returning a pointer return NULL. In either case
 * fs_btrfs_last_error() gives a message for the calling thread and
 * fs_btrfs_last_errno() a POSIX errno suitable for returning to a
 * filesystem client. Every call except fs_btrfs_umount and
 * fs_btrfs_dir_close clears both on entry, so after a success the errno
 * is 0 and the message "no error"; they describe the thread's most
 * recent call, not its most recent failure.
 *
 * The driver reads, and writes within stated limits: fs_btrfs_mount_rw
 * opens a volume for writing, fs_btrfs_write_file overwrites an
 * existing file's bytes -- a nodatacow file in place, any other one
 * copy-on-write -- fs_btrfs_create, fs_btrfs_mkdir, fs_btrfs_symlink,
 * fs_btrfs_link, fs_btrfs_unlink, fs_btrfs_rmdir, fs_btrfs_rename and
 * fs_btrfs_truncate change names and lengths in the top-level
 * subvolume, each as one committed transaction, and
 * fs_btrfs_subvol_set_readonly and fs_btrfs_subvol_set_default change a
 * subvolume's read-only flag and which subvolume a plain mount shows;
 * fs_btrfs_subvol_create, fs_btrfs_subvol_snapshot and
 * fs_btrfs_subvol_delete make, snapshot and remove one.
 * Each function below names what it refuses, with ENOTSUP. It
 * refuses rather than guesses, when reading as well: a compressed extent
 * fails with ENOTSUP rather than returning its undecoded bytes, because a
 * caller cannot distinguish those from a corrupt file.
 */

#ifndef FS_BTRFS_H
#define FS_BTRFS_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

struct FsCoreDevice;

typedef struct fs_btrfs_fs fs_btrfs_fs_t;
typedef struct fs_btrfs_dir_iter fs_btrfs_dir_iter_t;

/* File types, matching the values used by the sibling drivers. */
typedef enum {
    FS_BTRFS_FT_UNKNOWN = 0,
    FS_BTRFS_FT_REGULAR = 1,
    FS_BTRFS_FT_DIRECTORY = 2,
    FS_BTRFS_FT_CHARDEV = 3,
    FS_BTRFS_FT_BLOCKDEV = 4,
    FS_BTRFS_FT_FIFO = 5,
    FS_BTRFS_FT_SOCKET = 6,
    FS_BTRFS_FT_SYMLINK = 7
} fs_btrfs_file_type_t;

typedef struct {
    uint64_t inode;
    uint32_t mode;        /* permission bits and type, as on disk */
    uint32_t uid;
    uint32_t gid;
    uint64_t size;
    uint64_t nbytes;      /* bytes actually allocated */
    int64_t  atime;       /* unix epoch seconds */
    int64_t  mtime;
    int64_t  ctime;
    int64_t  otime;       /* creation time */
    uint32_t link_count;
    uint32_t file_type;   /* fs_btrfs_file_type_t */
} fs_btrfs_attr_t;

typedef struct {
    uint64_t inode;
    uint8_t  file_type;   /* fs_btrfs_file_type_t */
    uint8_t  name_len;
    /*
     * Non-zero when this entry names a SUBVOLUME rather than an inode.
     * Btrfs directory entries may point at either, and `inode` then
     * holds a tree id. A caller that treats it as an inode number will
     * look up nonsense, so check this before using it.
     */
    uint8_t  is_subvolume;
    char     name[256];   /* NUL-terminated */
} fs_btrfs_dirent_t;

typedef struct {
    uint32_t sector_size;
    uint32_t node_size;
    uint64_t total_bytes;
    uint64_t bytes_used;
    uint64_t num_devices;
    uint16_t csum_type;   /* 0 crc32c, 1 xxhash64, 2 sha256, 3 blake2b */
    char     label[256];  /* NUL-terminated */
    uint8_t  fsid[16];
    uint8_t  metadata_uuid[16];
    uint64_t feature_compat;
    uint64_t feature_compat_ro;
    uint64_t feature_incompat;
} fs_btrfs_volume_info_t;

/*
 * Read callback. Must fill exactly `length` bytes at `offset` and return
 * 0, or return non-zero. A short read is a failure, not a partial
 * success.
 */
typedef int (*fs_btrfs_read_fn)(void *context, void *buf,
                                uint64_t offset, uint64_t length);

typedef struct {
    fs_btrfs_read_fn read;
    void            *context;
    uint64_t         size_bytes;
    uint32_t         block_size;
} fs_btrfs_blockdev_cfg_t;

/* ---- diagnostics ---- */

/* Never NULL, including before any failure. */
const char *fs_btrfs_last_error(void);
int fs_btrfs_last_errno(void);

/* ---- mounting ---- */

fs_btrfs_fs_t *fs_btrfs_mount(const char *device_path);
fs_btrfs_fs_t *fs_btrfs_mount_with_callbacks(const fs_btrfs_blockdev_cfg_t *cfg);
/*
 * Mount over an existing fs_core device handle. This is how a caller
 * mounts a PARTITION rather than a whole disk: wrap the block device
 * as an FsCoreDevice, slice the partition out, and pass the slice.
 */
fs_btrfs_fs_t *fs_btrfs_mount_with_fs_core_device(struct FsCoreDevice *handle);

/*
 * Mount a filesystem spanning several devices, given every one of them,
 * in any order. A set missing a member, holding a device of another
 * filesystem, or naming one device twice is refused (NULL).
 */
fs_btrfs_fs_t *fs_btrfs_mount_pool(const char *const *device_paths, size_t count);
/*
 * A new handle over subvolume or snapshot `id` (as `btrfs subvolume list`
 * numbers them); paths through it are absolute within the subvolume.
 * Release it with fs_btrfs_umount, independently of `fs`. Paths given to
 * `fs` itself already cross into subvolumes for reading, as a mount shows
 * them; this is for a caller that wants one subvolume as its root.
 *
 * On a handle from fs_btrfs_mount_rw it writes that subvolume's tree:
 * create, mkdir, symlink, link, unlink, rmdir, rename, truncate and
 * write_file each commit one transaction against it, and the handle stays
 * on the subvolume after each. Other writes refuse it, and
 * fs_btrfs_is_writable answers 0 for it. The subvolume of a read-only
 * mount refuses every write with EROFS.
 *
 * Each handle keeps its own view of the volume. A write through a handle
 * after another handle of the same volume (this one, `fs`, or another
 * subvolume handle) has committed is refused with ESTALE, before any path
 * it names is resolved, and writes nothing; release the handle and open it
 * again to write.
 */
fs_btrfs_fs_t *fs_btrfs_open_subvolume(fs_btrfs_fs_t *fs, uint64_t id);

void fs_btrfs_umount(fs_btrfs_fs_t *fs);
int fs_btrfs_get_volume_info(fs_btrfs_fs_t *fs, fs_btrfs_volume_info_t *out);

/* ---- lookup and metadata ---- */

/*
 * Symbolic links are NOT followed; describes the link itself. Every path
 * a reading call takes is absolute, resolves `..`, and crosses into
 * subvolumes and snapshots as a mount shows them.
 */
int fs_btrfs_stat(fs_btrfs_fs_t *fs, const char *path, fs_btrfs_attr_t *out);
int fs_btrfs_stat_ino(fs_btrfs_fs_t *fs, uint64_t inode, fs_btrfs_attr_t *out);

/* ---- directories ---- */

fs_btrfs_dir_iter_t *fs_btrfs_dir_open(fs_btrfs_fs_t *fs, const char *path);
/*
 * Next entry, or NULL at end of directory (and on failure — check
 * fs_btrfs_last_errno to tell them apart; it is 0 at a clean end).
 * Owned by the iterator; valid only until the next call on it.
 */
const fs_btrfs_dirent_t *fs_btrfs_dir_next(fs_btrfs_dir_iter_t *iter);
void fs_btrfs_dir_close(fs_btrfs_dir_iter_t *iter);

/* ---- file contents ---- */

/*
 * Bytes read, 0 at end of file, or -1. Holes and preallocated extents
 * read as zeros; a preallocated extent's blocks hold whatever previously
 * occupied them, so returning their contents would disclose it.
 *
 * Only the metadata that leads to the range is checked: the extents in it
 * and the two before it. Damage there is an error, and so are neighbouring
 * extents among them that overlap. Damage elsewhere in the file is not seen.
 * For a file with fs-verity the range is first widened to whole verity
 * blocks, and the two extents are counted from where that range starts.
 */
int64_t fs_btrfs_read_file(fs_btrfs_fs_t *fs, const char *path,
                           void *buf, uint64_t offset, uint64_t length);

/*
 * Target of the symbolic link at `path`. The contract every driver in
 * the family shares:
 *
 *   success     returns the target length in bytes, EXCLUDING the NUL
 *               (the value Linux readlink(2) returns), and writes the
 *               target followed by a NUL terminator into buf. Test for
 *               success with `>= 0`, not `== 0`.
 *   too small   bufsize < length + 1 returns -1, fs_btrfs_last_errno()
 *               is ERANGE, fs_btrfs_last_error() names the size needed,
 *               and NOTHING is written into buf. Never a truncation —
 *               deliberately unlike Linux: a truncated target is a path
 *               to somewhere else, and a caller following it could not
 *               tell.
 *   NULL        a NULL fs, path or buf returns -1 with EINVAL.
 *   not a link  returns -1 with EINVAL, as readlink(2) does.
 *   otherwise   -1, with fs_btrfs_last_errno() set by this call (ENOENT
 *               for a missing path, EIO for a damaged volume, ...).
 */
int fs_btrfs_readlink(fs_btrfs_fs_t *fs, const char *path,
                      char *buf, size_t bufsize);

/* ---- extended attributes (read only) ---- */

/*
 * List extended attribute names for a path.
 *
 * Writes NUL-separated fully-qualified names ("user.colour\0user.tag\0")
 * into buf. If buf is NULL or bufsize is 0, no bytes are written but the
 * return value still reports the required total size -- use this to probe.
 *
 * Btrfs stores the namespace prefix as part of the name, so what comes
 * back is exactly what setfattr was given. There is no prefix table to
 * expand, unlike ext4 and EROFS.
 *
 * Returns: total bytes of output (names + NUL terminators) on success,
 *          -1 on error. If bufsize is less than the required size, writes
 *          as many WHOLE names as fit and still returns the required size.
 *
 * The signature, the probe, the size returned and the whole-names-only
 * truncation match fs_ext4_listxattr's implementation, so a layer above
 * can treat the two alike for a successful call. (fs_ext4.h says ext4
 * writes "as much as fits"; its code, like this, stops at the last whole
 * name.) The errors differ: here a NULL fs is EIO and a NULL or non-UTF-8
 * path is ENOENT, where fs_ext4_listxattr reports EINVAL for a NULL fs or
 * path.
 */
int64_t fs_btrfs_listxattr(fs_btrfs_fs_t *fs, const char *path,
                           char *buf, size_t bufsize);

/*
 * Get one extended attribute value by fully-qualified name
 * (e.g. "user.colour").
 *
 * Writes raw value bytes (no NUL terminator) into buf. If buf is NULL or
 * bufsize is 0, returns the value size without writing -- use this to probe.
 *
 * A zero-length value is a real value and returns 0, which is NOT an
 * error; an absent attribute returns -1 with ENOENT. Check the return
 * against -1, not against 0.
 *
 * Returns: value size in bytes on success,
 *          -1 if the name is not present or on error. If bufsize is less
 *          than the value size, writes as much as fits and still returns
 *          the value size.
 */
int64_t fs_btrfs_getxattr(fs_btrfs_fs_t *fs, const char *path,
                          const char *name, void *buf, size_t bufsize);

/* ---- writing ---- */

/*
 * Btrfs is copy-on-write: a change allocates a new extent, points the
 * file at it, releases the old one -- or drops the file's reference to
 * it, when a reflink still reads it -- and commits a new generation, so
 * a crash leaves the old contents or the new and never a mixture.
 * fs_btrfs_write_file does that for an existing file's extents that are
 * really allocated and that no snapshot shares, for its holes, and past
 * its end for a write that starts at or before it.
 *
 * A file marked NODATACOW -- `chattr +C` -- is the exception: its
 * blocks are overwritten where they lie, carry no checksums, and need
 * no commit. fs_btrfs_can_write_in_place answers for that case alone.
 *
 * NODATACOW is not on its own enough. It promises in-place writes only
 * while the extent belongs to one file; a snapshot makes it shared, and
 * the next write must copy first so the snapshot keeps seeing what it
 * saw. Sharing is checked before any write.
 *
 * Everything outside that is refused with ENOTSUP, so a caller can tell
 * "this is not supported yet" from "you passed something wrong".
 */

/*
 * Mount for reading and writing. Returns NULL if the device cannot be
 * written, if the volume's log tree is non-empty, or for any reason
 * fs_btrfs_mount would.
 */
fs_btrfs_fs_t *fs_btrfs_mount_rw(const char *device_path);

/* Whether this handle can write. Ask rather than discover. */
int fs_btrfs_is_writable(fs_btrfs_fs_t *fs);

/*
 * Compress what this handle writes, as the kernel's compress= mount
 * option does: `algorithm` is 0 for none (the default), 1 zlib, 2 LZO,
 * 3 zstd. A file's compression property and its NOCOMPRESS flag come
 * first, and a file marked COMPRESS (chattr +c) on a handle set to none
 * is written as zlib. A copy is kept compressed only when that saves a
 * sector; the first LZO or zstd extent sets the volume's feature flag
 * for it. Returns 0, or -1 with EINVAL for an algorithm not listed.
 */
int fs_btrfs_set_compression(fs_btrfs_fs_t *fs, int algorithm);

/*
 * Whether `path` can be written in place: NODATACOW, unchecksummed, and
 * with every extent unshared, uncompressed and really allocated.
 *
 * Returns 1 for yes, 0 for no, -1 if the file could not be examined.
 * Lets a caller decide what to offer without attempting a write and
 * interpreting the failure.
 */
int fs_btrfs_can_write_in_place(fs_btrfs_fs_t *fs, const char *path);

/*
 * Overwrite `length` bytes of an existing file at `offset`. Returns the
 * number written, or -1. The whole range is written or none of it is.
 *
 * A NODATACOW file is written in place, and never grown; any other is
 * written copy-on-write and committed, filling holes and growing the
 * file, including from past its end, where the gap reads as zeros.
 * Without the no-holes feature that gap is recorded as a hole item.
 * A write within inline data rewrites it, compressed or not, and the file
 * stays inline. Refused with ENOTSUP, the case named, for an extent a
 * snapshot shares, a preallocated one, or inline data the write does not
 * lie within (rust-fs-btrfs#261).
 */
int64_t fs_btrfs_write_file(fs_btrfs_fs_t *fs, const char *path,
                            const void *buf, uint64_t offset, uint64_t length);

/* ---- names ---- */

/*
 * Each call below is one committed transaction on the top-level
 * subvolume: the directory and inode items it adds or removes are
 * written copy-on-write, so a crash leaves the old namespace or the new.
 * A new inode is owned like its directory. A directory whose leaf has no
 * room for the new items is refused with ENOTSUP, as nothing yet splits
 * an fs tree leaf.
 */

/*
 * Create an empty regular file (fs_btrfs_create) or directory
 * (fs_btrfs_mkdir) at `path` with permission bits `mode`. Returns the
 * new inode number, or 0: EEXIST when the name is taken, ENOENT or
 * ENOTDIR for the directory, EINVAL for a name no directory can hold,
 * EROFS on a read-only handle, ENOTSUP for what cannot be written yet.
 */
uint64_t fs_btrfs_create(fs_btrfs_fs_t *fs, const char *path, uint32_t mode);
uint64_t fs_btrfs_mkdir(fs_btrfs_fs_t *fs, const char *path, uint32_t mode);

/*
 * Create an empty subvolume at `path` whose top directory has permission
 * bits `mode`. Returns the new subvolume's id (not its top directory's
 * inode, which is always 256), or 0 as fs_btrfs_create; ENOTSUP also on
 * a handle opened on a subvolume other than the top level, with quotas
 * enabled, or when the top level carries a property to inherit.
 */
uint64_t fs_btrfs_subvol_create(fs_btrfs_fs_t *fs, const char *path,
                                uint32_t mode);

/*
 * Delete the subvolume at `path`, in a directory of the top-level
 * subvolume, committed as one transaction, as `btrfs subvolume delete`
 * does: lazily, the kernel's cleaner dropping its tree on the next
 * read-write mount. Returns 0, or -1: ENOENT when no subvolume is at
 * `path` (a missing name, an ordinary directory, a file), ENOTDIR or
 * EINVAL for the directory as fs_btrfs_unlink, EROFS on a read-only
 * handle or top level, and ENOTSUP for the default subvolume, one holding
 * another, a handle on another subvolume or quotas enabled.
 */
int fs_btrfs_subvol_delete(fs_btrfs_fs_t *fs, const char *path);

/*
 * Snapshot the subvolume at `source` ("/" for the top level) as a new
 * subvolume at `path`, in a directory of the top-level subvolume,
 * read-only when `read_only` is non-zero, committed as one transaction,
 * as `btrfs subvolume snapshot` does. Returns the snapshot's id, or 0:
 * ENOENT when no subvolume is at `source`, and for `path` as
 * fs_btrfs_subvol_create; EROFS on a read-only handle or top level;
 * ENOTSUP for a handle on another subvolume or quotas enabled.
 */
uint64_t fs_btrfs_subvol_snapshot(fs_btrfs_fs_t *fs, const char *source,
                                  const char *path, int read_only);

/*
 * Create a symbolic link at `linkpath` whose target is `target`, stored
 * inline (at most one sector less a byte). Returns the new inode number,
 * or 0 as fs_btrfs_create.
 */
uint64_t fs_btrfs_symlink(fs_btrfs_fs_t *fs, const char *target,
                          const char *linkpath);

/*
 * Add the name `dst` for the file at `src`. Returns 0, or -1: EISDIR for
 * a directory, EEXIST when `dst` is taken, otherwise as fs_btrfs_create.
 */
int fs_btrfs_link(fs_btrfs_fs_t *fs, const char *src, const char *dst);

/*
 * Remove a name (fs_btrfs_unlink) or an empty directory (fs_btrfs_rmdir).
 * An inode losing its last name is deleted with it. Returns 0, or -1:
 * ENOENT for no such name, EISDIR from unlink on a directory, ENOTDIR
 * from rmdir on anything else, ENOTEMPTY for a directory holding
 * entries, and ENOTSUP for the last name of a file whose data extents a
 * snapshot or a reflink shares. A file's last name otherwise takes its
 * data with it, extents, back references and checksums.
 */
int fs_btrfs_unlink(fs_btrfs_fs_t *fs, const char *path);
int fs_btrfs_rmdir(fs_btrfs_fs_t *fs, const char *path);

/*
 * Move the name `from` to `to`. A name already at `to` is replaced, as
 * POSIX rename does; renaming onto another name of the same file does
 * nothing. Returns 0, or -1: ENOENT when `from` is not there, ENOTDIR
 * when a directory would replace something else, EISDIR when something
 * else would replace a directory, ENOTEMPTY when the directory replaced
 * holds entries, EINVAL for a directory moved into itself or below
 * itself, and as fs_btrfs_unlink otherwise.
 */
int fs_btrfs_rename(fs_btrfs_fs_t *fs, const char *from, const char *to);

/*
 * Set the length of the regular file at `path` to `size`, as one committed
 * transaction. Shrinking releases the extents wholly past the new end;
 * growing records the new range as a hole, an item of its own on a volume
 * without the no-holes feature. Returns 0, or -1: ENOENT
 * for no such path, EISDIR for anything but a regular file, EROFS on a
 * read-only handle, ENOTSUP for an extent a snapshot or reflink shares or,
 * on a volume without the no-holes feature, for growing a file whose last
 * sector is partly past its end. Elsewhere the rest of that sector is
 * rewritten with zeros first.
 */
int fs_btrfs_truncate(fs_btrfs_fs_t *fs, const char *path, uint64_t size);

/*
 * Clone `len` bytes of the regular file at `src`, from `src_offset`, into
 * the regular file at `dst` at `dst_offset`, as one committed transaction:
 * the two then share those extents, no data is copied, and whatever `dst`
 * held in the range is replaced. A `len` of 0 clones to the end of `src`,
 * as FICLONERANGE does; `src` and `dst` may be one file when the ranges do
 * not overlap. A later write into either copy copies the extent it lands
 * in; truncating or unlinking one leaves the extents to the other.
 * Returns 0, or -1: ENOENT for no such path, EISDIR for anything but a
 * regular file, EROFS on a read-only handle, ENOTSUP for a range the
 * kernel would refuse (offsets that are not whole sectors, a length that
 * is not either and does not reach the end of `src`, a range past that
 * end) and for what cannot be written yet: inline data, an extent the
 * clone adds a reference to whose references are kept as items of their
 * own, or a volume without the no-holes feature.
 */
int fs_btrfs_clone_range(fs_btrfs_fs_t *fs, const char *src, uint64_t src_offset,
                         const char *dst, uint64_t dst_offset, uint64_t len);

/*
 * Deduplicate `len` bytes of the regular file at `dst` from `dst_offset`
 * against the regular file at `src` from `src_offset`, as FIDEDUPERANGE
 * does: when the two ranges hold the same bytes, `dst`'s range becomes a
 * clone of `src`'s in one committed transaction, and `dst`'s times do not
 * move. Only whole sectors are compared and shared, unless both ranges run
 * to their files' ends.
 *
 * Returns 0 when the ranges were the same, storing `len` through `deduped`
 * when it is not NULL, as the kernel reports it even where fewer bytes are
 * shared; 1 when they differ, storing 0, with nothing written; or -1: ENOENT
 * for no such path, EISDIR for anything but a regular file, EROFS on a
 * read-only handle, ENOTSUP for an offset that is not whole sectors, a range
 * that does not lie inside both files, ranges of one file that overlap, and
 * what fs_btrfs_clone_range cannot write yet.
 */
int fs_btrfs_dedupe_range(fs_btrfs_fs_t *fs, const char *src, uint64_t src_offset,
                          const char *dst, uint64_t dst_offset, uint64_t len,
                          uint64_t *deduped);

/* fs_btrfs_fallocate's mode, numbered as fallocate(2) numbers it. */
#define FS_BTRFS_FALLOC_KEEP_SIZE 0x01
#define FS_BTRFS_FALLOC_PUNCH_HOLE 0x02

/*
 * Preallocate or punch out `len` bytes of the regular file at `path`, from
 * `offset`, as fallocate(2) does. A mode of 0 or FS_BTRFS_FALLOC_KEEP_SIZE
 * gives each hole of the range, rounded out to whole sectors, a preallocated
 * extent, which reads as zeros until it is written, and leaves what already
 * holds data alone; without FS_BTRFS_FALLOC_KEEP_SIZE the size grows to cover
 * the range. FS_BTRFS_FALLOC_PUNCH_HOLE with FS_BTRFS_FALLOC_KEEP_SIZE takes
 * the range's whole sectors out of the file, releasing each extent nothing
 * else refers to, and zeros any part of a sector at the range's edges. The
 * size does not move.
 * Returns 0, or -1: ENOENT for no such path, EISDIR for anything but a
 * regular file, EROFS on a read-only handle, ENOTSUP for a mode other than
 * those, a length of zero, a range past the largest file offset, and what
 * cannot be written yet: inline data, a volume without the no-holes feature,
 * part of a sector in a nodatacow file's regular extent or in a preallocated
 * extent another reference may read, and space no data block group holds in
 * one piece. A handle from fs_btrfs_open_subvolume changes the file in that
 * subvolume, and EROFS is what a read-only subvolume returns.
 */
int fs_btrfs_fallocate(fs_btrfs_fs_t *fs, const char *path, uint32_t mode, uint64_t offset,
                       uint64_t len);

/* What fs_btrfs_defragment did. */
typedef struct {
    uint64_t items_before; /* the file's extent items before, holes included */
    uint64_t items_after;  /* and after: each run rewritten is one item */
    uint64_t runs;         /* runs rewritten, each into one new extent */
    uint64_t bytes;        /* bytes copied into them */
} fs_btrfs_defrag_t;

/*
 * Rewrite each run of the regular file at `path`'s adjacent extents
 * shorter than `target` bytes as one extent, copy-on-write, as one
 * committed transaction. A `target` of 0 is the default, 32 MiB, as
 * `btrfs filesystem defragment` without -t. Inline, preallocated and
 * compressed extents, and an extent the file references twice, are left
 * as they are; a reflink's extents are copied and the file's reference
 * dropped, as the kernel does. A file with no such run is left untouched.
 * `out`, when not NULL, receives the counts.
 * Returns 0, or -1: ENOENT for no such path, EISDIR for anything but a
 * regular file, EROFS on a read-only handle, ENOTSUP for a target shorter
 * than a sector, a handle on a subvolume other than the top level, an
 * extent a snapshot may share, or what the copy-on-write transaction
 * cannot write yet.
 */
int fs_btrfs_defragment(fs_btrfs_fs_t *fs, const char *path, uint64_t target,
                        fs_btrfs_defrag_t *out);

/* ---- attributes ---- */

/*
 * Each call below is one committed transaction on the top-level
 * subvolume, and moves the inode's change time as Linux does. `path` is
 * not followed when it is a symbolic link: the link itself changes. Each
 * returns 0, or -1 with the errno: ENOENT for no such path, EROFS on a
 * read-only handle, ENOTSUP for what cannot be written yet (a full leaf
 * that cannot be split -- one a snapshot shares, or one whose parent has
 * no room for another pointer -- or a value too large for one leaf item).
 */

/*
 * Set the extended attribute `name` (fully qualified: "user.colour") to
 * the `size` bytes at `value`, replacing any value it had; or remove it
 * (ENOENT when it is not there). An empty name is EINVAL and one over
 * 255 bytes ERANGE. ACLs are the attributes "system.posix_acl_access"
 * and "system.posix_acl_default", in the kernel's xattr encoding.
 */
int fs_btrfs_setxattr(fs_btrfs_fs_t *fs, const char *path, const char *name,
                      const void *value, size_t size);
int fs_btrfs_removexattr(fs_btrfs_fs_t *fs, const char *path,
                         const char *name);

/* Set the permission bits to the low 12 bits of `mode`, keeping the type. */
int fs_btrfs_chmod(fs_btrfs_fs_t *fs, const char *path, uint32_t mode);

/* Set the owner; a uid or gid of UINT32_MAX ((uint32_t)-1) is left as is. */
int fs_btrfs_chown(fs_btrfs_fs_t *fs, const char *path, uint32_t uid,
                   uint32_t gid);

/*
 * Set the access and modification times, as seconds since the epoch and
 * nanoseconds; a nanoseconds value of FS_BTRFS_UTIME_OMIT leaves that
 * time as it is, and one of a second or more is EINVAL.
 */
#define FS_BTRFS_UTIME_OMIT ((uint32_t)((1u << 30) - 2))
int fs_btrfs_utimens(fs_btrfs_fs_t *fs, const char *path, int64_t atime_sec,
                     uint32_t atime_nsec, int64_t mtime_sec,
                     uint32_t mtime_nsec);

/* ---- size ---- */

/*
 * Make the filesystem `size` bytes (rounded down to a sector), as one
 * committed transaction: the device item, the superblock's size and its
 * copy of the device item. The device must already hold that many bytes;
 * after a shrink the caller may cut it to the new size. Returns 0, or -1:
 * EROFS on a read-only handle, ENOTSUP for a size past the device, a
 * shrink past a chunk (moving it is a balance), or several devices.
 */
int fs_btrfs_resize(fs_btrfs_fs_t *fs, uint64_t size);

/* ---- balance ---- */

/* `convert` for "convert to single", which has no profile bit of its own:
 * the kernel's BTRFS_AVAIL_ALLOC_BIT_SINGLE. */
#define FS_BTRFS_BALANCE_SINGLE (1ULL << 48)

/*
 * Relocate every block group holding any of `kinds` (chunk type bits:
 * 1 data, 2 system, 4 metadata) into a newly allocated chunk, each as
 * committed transactions of its own. `convert` is 0 to keep each group's
 * profile, or the profile each new chunk gets as the kernel's balance
 * spells it: FS_BTRFS_BALANCE_SINGLE, or one profile bit (1 << 5 for
 * DUP). A group already in that profile stays where it is. Returns how
 * many groups were relocated, or -1: EROFS on a read-only handle, EINVAL
 * for no kinds, an unknown kind or a `convert` naming no single profile,
 * ENOTSUP for a group relocation refuses (a system group, a group in
 * another profile than single, DUP, RAID1, RAID1C3 or RAID1C4, a
 * conversion other than single to DUP or DUP to single), with nothing written. Every group selected is
 * checked before the first moves. An error while a group is moving stops
 * the balance there: the groups before it stay moved.
 */
int64_t fs_btrfs_balance(fs_btrfs_fs_t *fs, uint64_t kinds, uint64_t convert);

/* ---- Subvolumes ----------------------------------------------------
 *
 * A subvolume is named by the path of its top directory, as a mounted
 * filesystem shows it: "/sub", "/sub/inner", "/" for the top level. A
 * path that ends anywhere else -- an ordinary directory, a file, the
 * empty directory a snapshot shows where its source had a nested
 * subvolume -- fails with ENOENT.
 */

/* 1 if the subvolume at `path` is read-only, 0 if writable, -1 on error. */
int fs_btrfs_subvol_is_readonly(fs_btrfs_fs_t *fs, const char *path);

/*
 * Make the subvolume at `path` read-only (`read_only` non-zero) or
 * writable (zero), committed as one transaction, as `btrfs property set
 * <subvol> ro` does. Returns 0, or -1: EROFS for a handle not opened with
 * fs_btrfs_mount_rw, ENOTSUP for a received subvolume made writable.
 */
int fs_btrfs_subvol_set_readonly(fs_btrfs_fs_t *fs, const char *path,
                                 int read_only);

/*
 * 1 if the subvolume at `path` is the one a mount without subvol= shows,
 * 0 if not, -1 on error.
 */
int fs_btrfs_subvol_is_default(fs_btrfs_fs_t *fs, const char *path);

/*
 * Make the subvolume at `path` the one a mount without subvol= shows,
 * committed as one transaction, as `btrfs subvolume set-default` does.
 * "/" makes the top level the default again. Returns 0, or -1: EROFS for
 * a handle not opened with fs_btrfs_mount_rw.
 */
int fs_btrfs_subvol_set_default(fs_btrfs_fs_t *fs, const char *path);

#ifdef __cplusplus
}
#endif

#endif /* FS_BTRFS_H */
