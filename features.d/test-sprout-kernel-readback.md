## Writing

| A filesystem sprouted from a seed, written through `mount_pool_rw` | Experimental; top-level writes and writes through a subvolume handle land on the sprout and leave the seed unchanged. btrfs-progs checks the pair, and the guest kernel reads back the top-level payload | Unreleased (#627, #629) | #628 | `seed_oracle.rs`, `seed_write_kernel.rs` |
