# Dirty-log research, 2026-12-10

Transcripts of `test-disks/research/dirtylog-research.sh` from the
`Dirty-log research` workflow,
[run 48581576274](https://github.com/antimatter-studios/rust-fs-btrfs/actions/runs/48581576274),
kept here because workflow artifacts expire. One directory per guest:

- `debian-11/`: kernel 5.10.0-44-amd64, btrfs-progs 7.1.
- `debian-13/`: kernel 6.12.107+deb13-amd64, btrfs-progs 7.1.

`summary.tsv` counts the keys in each shape's log. Each `<shape>.logdump` is
the `dump-tree` of that shape's log root tree and log trees, or only its header
line when the copy had no log (`log_root 0`). `docs/log-replay.md` says what
they show. They are copied unchanged from the run's artifacts.
