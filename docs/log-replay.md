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
| A directory range over name hashes (`DIR_LOG_ITEM`) beside its index range, as 5.10 writes it | `a_kernel_made_hashed_range_log_replays_as_the_kernel_does` (`kernel_510/hashed_log_replay_kernel.rs`, Dirty-log research workflow, Debian 11) |

## Refused before any write, with a test

| Shape | Test |
| --- | --- |
| A directory range over name hashes (`DIR_LOG_ITEM`) with no index range of the same directory, which no kernel writes | `a_log_with_a_hashed_directory_range_is_refused_without_writing` (`log_tree_kernel.rs`) |
| Logged data that does not match its logged checksums | `a_log_whose_data_disagrees_with_its_checksums_is_refused_without_writing` (`log_tree_kernel.rs`) |
| A committed extended-reference name, removed from an inode logged only to say it exists | `an_exists_only_inode_losing_an_extended_reference_name_is_refused_without_writing` (`log_replay_removed_extref.rs`, constructed log) |
| A name removed from a symbolic link or a device, FIFO or socket node that keeps other names | `a_link_or_node_keeping_another_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A name removed from an inode that the log holds in full | `a_name_of_an_inode_the_log_holds_in_full_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A directory losing its name while it is not empty | `a_directory_that_holds_a_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A directory losing its name while its size counts a name it lacks | `a_directory_whose_size_counts_a_name_it_lacks_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A removed inode that has an orphan item | `an_inode_with_an_orphan_item_losing_its_last_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A removed inode with an item replay does not delete, such as fs-verity's | `an_inode_with_verity_items_losing_its_last_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A committed symbolic link or device, FIFO or socket node that the log holds | `a_committed_link_or_node_the_log_holds_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A name in an `INODE_EXTREF` item, removed from a file that keeps other names | `an_extended_reference_of_a_file_keeping_another_name_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |
| A name removed from an inode that the log creates | `a_name_of_an_inode_the_log_creates_is_refused_without_writing` (`log_replay_kept_items.rs`, constructed volume) |

The constructed volumes do not show that a kernel writes these shapes. Each
one shows that replay refuses the shape, and writes nothing, if it meets it.

## What a native kernel writes for a removed extended reference

The constructed logs above stand in for a shape no kernel has been seen to
write. The `Dirty-log research` run of 2026-12-10 (below) measured this on
kernels 5.10.0-44-amd64 and 6.12.107+deb13-amd64, with btrfs-progs 7.1. Each
shape gives a file 64 more 255-byte names, so all but its first are in
`INODE_EXTREF` items, commits, removes one extended-reference name, and calls
`fsync`. On both kernels:

- An `fsync` of any remaining name of that file, in the same directory or in a
  subdirectory, after an unlink or a rename, and on a file whose first name was
  already gone, left no log at all (`log_root 0`). The kernel committed the
  transaction instead of logging the inode.
- An `fsync` of another file in the directory logged that file only, and no
  directory range.
- An `fsync` of the directory logged a `DIR_LOG_INDEX` range over the removed
  name's index, but the file has no item of its own in that log, not even an
  `INODE_ITEM` saying it exists.

So neither kernel wrote an inode logged only to say it exists whose committed
extended-reference name the log removes. That is the measured reason
`an_exists_only_inode_losing_an_extended_reference_name_is_refused_without_writing`
uses a constructed log. The refusal stays, because an older or newer kernel may
still write it.

`scripts/guard-mutants.sh`, run by CI's x86_64 test job after `chore test`,
removes that refusal (the `return Err(Error::DirtyLog)` in the `INODE_EXTREF`
loop of `replay_inode_only_log`) and fails unless this test then fails with its
own message. Its control, `the_same_log_with_a_range_that_removes_no_name_replays`,
keeps and counts every name of the same construction.

## Hashed directory ranges

Linux commit `339d035424849c89fe29913d07b08b153596bfb8`, "btrfs: only copy dir
index keys when logging a directory", first released in 5.17, stops a kernel
logging `DIR_ITEM` keys. Its message says that a patched kernel replays a log
from an older kernel by ignoring every `DIR_ITEM` key.

So the search for a producer is bounded as follows.

- A Debian 12 guest (kernel 6.1.0-17-arm64, btrfs-progs 6.2) wrote no
  `DIR_ITEM` or `DIR_LOG_ITEM` key in sixteen `fsync` shapes (#408).
- A Debian 13 guest (kernel 6.12.107+deb13-amd64, btrfs-progs 7.1) wrote none
  in the eight shapes of `test-disks/research/dirtylog-research.sh`.
- **A Debian 11 guest (kernel 5.10.0-44-amd64, btrfs-progs 7.1) writes them.**
  Three of the same eight shapes left a log with a `DIR_LOG_ITEM` range over the
  whole hash space (`dir log end 18446744073709551615`) and the directory's
  `DIR_ITEM` keys beside its `DIR_INDEX` keys: an unlink of a plain hard link
  followed by an `fsync` of the directory, or of the file's other name, and an
  unlink of an extended-reference name followed by an `fsync` of the directory.

The run is `.github/workflows/dirtylog-research.yml`, which runs
`test-disks/research/dirtylog-research.sh` in each guest. Its transcripts, one
`dump-tree` of the log per shape and a per-shape key count, are kept in
`docs/research/dirtylog-2026-12-10/` from
[run 48581576274](https://github.com/antimatter-studios/rust-fs-btrfs/actions/runs/48581576274)
(2026-12-10). The earlier
[run 48441986946](https://github.com/antimatter-studios/rust-fs-btrfs/actions/runs/48441986946)
counted the same keys in every shape on both guests.

Replay supports a hashed range as 5.10 writes it (#817): beside an index range
of the same directory, its logged `DIR_ITEM` entries the hashed twins of the
logged `DIR_INDEX` entries, and every committed hashed entry in it that the log
lacks one the index range removes. Anything else in a hashed range is refused
before a write. `test-disks/research/hashed-log-fixture.sh` makes the fixture on
the Debian 11 guest and refuses, with no image, unless the native `dump-tree`
shows a `DIR_LOG_ITEM` key (Debian 13 refuses, checked by the same workflow).
`a_kernel_made_hashed_range_log_replays_as_the_kernel_does` then replays one copy
with 5.10 and another with this crate, runs `btrfs check` on both and requires
the kernel to see the same volume. A hashed range with no index range, as no
kernel writes, is still refused by
`a_log_with_a_hashed_directory_range_is_refused_without_writing`.
