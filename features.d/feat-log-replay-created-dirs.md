## Writing

rename: Log replay involving data, names, xattrs, new inodes or other subvolumes
| Log replay of a name removed from an extended reference of an inode logged only to say it exists, or of a file that keeps other names; a name removed from a symbolic link or a device, FIFO or socket node that keeps others, from an inode the log holds in full or creates, or from a directory that is not empty; a committed symbolic link or node the log holds; and hashed directory ranges (`DIR_LOG_ITEM`, which kernels from 5.17 no longer write) | Refused for writing | | #817: #475, #722 | `log_tree_kernel.rs`, `log_replay_removed_extref.rs`; the full list, tested and untested, is in `docs/log-replay.md` |
