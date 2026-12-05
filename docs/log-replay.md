# What log replay does with each log shape

A read-write mount replays the log trees that `fsync` leaves, in every
subvolume, in one transaction. It validates every log before the first write.
A shape it does not replay is refused with `Error::DirtyLog`, and the volume is
not written. `mount_ignoring_log` still opens such a volume read-only, on its
committed trees.

## Replayed, and compared with the kernel's replay

Each test replays one copy of a kernel-made crash image with the kernel and
another with this crate, runs `btrfs check` on both, and compares what the
kernel then reads. The fixtures are the `dirtylog` recipes in
`test-disks/guest-build-images.sh`. All tests are in
`tests/log_tree_kernel.rs`.

| Shape | Test |
| --- | --- |
| Directories the log creates | `a_log_creating_directories_replays_as_the_kernel_does` |
| An empty directory losing its name | `a_directory_whose_name_the_log_removes_is_removed_as_the_kernel_does` |
| Symbolic links the log creates | `a_log_creating_a_symlink_replays_as_the_kernel_does` |
| Device, FIFO and socket nodes the log creates | `a_log_creating_device_fifo_and_socket_nodes_replays_as_the_kernel_does` |
| Symbolic links and nodes losing their last names | `links_and_nodes_whose_last_names_the_log_removes_are_deleted_as_the_kernel_does` |
| Hard links added | `a_log_adding_hard_links_replays_as_the_kernel_does` |
| A hard link made durable by its directory | `a_hard_link_made_durable_by_its_directory_replays_as_the_kernel_does` |
| A created file with two names, durable by its directory | `a_file_the_log_creates_with_two_names_durable_by_its_directory_replays_as_the_kernel_does` |
| An extended reference added | `a_log_adding_an_extended_reference_replays_as_the_kernel_does` |
| A created file with extended references | `a_file_the_log_creates_with_extended_references_replays_as_the_kernel_does` |
| Extended references of an inode logged only to say it exists, kept and counted | `a_hard_link_of_a_file_with_extended_references_replays_as_the_kernel_does` |
| A last name that is an extended reference, removed | `an_inode_whose_last_name_is_an_extended_reference_is_deleted_as_the_kernel_does` |
| A stale `nbytes` in a logged inode | `a_log_whose_inode_holds_a_stale_nbytes_replays_as_the_kernel_does` |
| A write inside part of a compressed extent | `a_write_inside_a_compressed_extent_replays_as_the_kernel_does` |
| One name removed from a file that keeps others (`INODE_REF`) | `a_name_whose_inode_keeps_another_is_removed_as_the_kernel_does` |

## Refused before any write, with a test

| Shape | Test |
| --- | --- |
| A directory range over name hashes (`DIR_LOG_ITEM`) | `a_log_with_a_hashed_directory_range_is_refused_without_writing` (`log_tree_kernel.rs`) |
| Logged data that does not match its logged checksums | `a_log_whose_data_disagrees_with_its_checksums_is_refused_without_writing` (`log_tree_kernel.rs`) |
| A committed extended-reference name, removed from an inode logged only to say it exists | `an_exists_only_inode_losing_an_extended_reference_name_is_refused_without_writing` (`log_replay_removed_extref.rs`, constructed log) |
| A name removed from a symbolic link or a device, FIFO or socket node that keeps other names | `a_link_or_node_keeping_another_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A name removed from an inode that the log holds in full | `a_name_of_an_inode_the_log_holds_in_full_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A directory losing its name while it is not empty | `a_directory_that_holds_a_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A directory losing its name while its size counts a name it lacks | `a_directory_whose_size_counts_a_name_it_lacks_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A removed inode that has an orphan item | `an_inode_with_an_orphan_item_losing_its_last_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A removed inode with an item replay does not delete, such as fs-verity's | `an_inode_with_verity_items_losing_its_last_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A committed symbolic link or device, FIFO or socket node that the log holds | `a_committed_link_or_node_the_log_holds_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |

The constructed volumes do not show that a kernel writes these shapes. Each
one shows that replay refuses the shape, and writes nothing, if it meets it.

## Refused before any write, without a test of its own

These come from reading `Filesystem::replay_inode_only_log`. No fixture holds
them, so nothing yet shows that a kernel writes them.

- A name in an `INODE_EXTREF` item, removed from a file that keeps other names.
- A name removed from an inode that the log creates.

## Hashed directory ranges

Linux commit `339d035424849c89fe29913d07b08b153596bfb8`, "btrfs: only copy dir
index keys when logging a directory", first released in 5.17, stops a kernel
logging `DIR_ITEM` keys. Its message says that a patched kernel replays a log
from an older kernel by ignoring every `DIR_ITEM` key.

So the search for a producer is bounded as follows.

- A Debian 12 guest (kernel 6.1.0-17-arm64, btrfs-progs 6.2) wrote no
  `DIR_ITEM` or `DIR_LOG_ITEM` key in sixteen `fsync` shapes (#408).
- The harness's other guest, Debian 13 (kernel 6.12), is also later than 5.17.
  No dirty-log research has run on it.
- A kernel older than 5.17 is the expected producer. The harness pins no such
  guest, and none has been run here.

`test-disks/research/dirtylog-research.sh` is the research recipe for this
search. It runs unlink and `fsync` shapes on files with extended references and
dumps each log tree. `.github/workflows/dirtylog-research.yml` runs it on the
Debian 11 guest (kernel 5.10) and the Debian 13 guest, and keeps the dumps and
a per-shape count of the keys that matter here.

Replay therefore keeps refusing a hashed range. Supporting it needs a fixture
made by such a kernel, whose recipe fails unless the native `dump-tree` shows a
`DIR_LOG_ITEM` key, and a replay compared with the kernel's on a second copy.
