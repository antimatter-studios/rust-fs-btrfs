# Recovery criteria, mapped to their evidence

Issue #812 asks that Btrfs use the shared recovery API (rust-fs-core's
`VolumeAPI`, `OpenVolume`, `PrimitiveAPI`, `SalvageAdapter`, `FileAPI`)
without losing readable evidence. The implementation landed in #803–#806,
which are merged. This page maps each criterion to the test that proves it,
and says where the proof still waits on CI. The layer design is in
`docs/three-layers.md`.

Status key: **Merged** means the code and its test are on `main`. **CI-only**
means the check runs only in the harness VM or the merge queue, so this page
does not claim a local pass.

| Criterion | Evidence on `main` | Status |
|---|---|---|
| CORE-01 pin | `Cargo.toml` pins `rust-fs-core = "=0.5.1"` from the registry, with no path override; `Cargo.lock` and `fuzz/Cargo.lock` resolve 0.5.1 from the registry; `chores.yml` `FS_CORE_REF` and the release pins use `v0.5.1`. Pin-agreement tests run in the unit tier. | `cargo metadata --locked` resolved the registry crate locally. A clean downstream crate using git revision `5ad2304` compiled locally without a path override. The current API map is in `docs/three-layers.md`. Full CI evidence is tracked below. |
| CORE-02 primitives | `salvage::superblock_copies`, `root_tree_candidates`, `scan_tree_blocks`, `walk_tree`; `tests/salvage_superblock_oracle.rs`, `tests/salvage_roots_oracle.rs`, `tests/salvage_tree_oracle.rs` (a leaf broken in every copy is reported and the walk goes on). | Merged. |
| CORE-03 checksums | `salvage::CsumTree` (`Recorded`, `Missing`, `Unreadable`), `verify_data`, `SectorTally`; `tests/salvage_data_oracle.rs` (`healthy_data_verifies_as_btrfs_check_says`, `a_damaged_data_sector_is_named_as_btrfs_check_names_it`). | Merged. |
| CORE-04 device bytes | `Layout::physical_runs`, `ExtentClaim::inline_logical`; `tests/salvage_data_oracle.rs::extents_lie_where_btrfs_map_logical_says`. | Merged. |
| CORE-05 truncation | `tests/salvage_truncated_oracle.rs`: `cut_at_64_mib_every_file_is_still_recovered`, `cut_at_64_mib_a_broken_first_copy_has_no_second_to_fall_back_on`, `cut_through_the_filesystem_root_the_loss_is_named`. The last names the loss and claims no recovered files. | Merged. |
| CORE-06 volume and primitive | `layers::BtrfsVolume` implements `VolumeAPI`, `OpenVolume`, `PrimitiveAPI`; `probe`, `open`, `open_for_salvage`; `geometry` reports `layout: None`. `tests/layers_conformance.rs` (`healthy_fixtures_conform`, `damaged_copies_conform`). | Merged. |
| CORE-07 salvage adapter | `layers::BtrfsAdapter` implements `SalvageAdapter`; `tests/layers_conformance.rs` and `tests/layers_salvage_conformance.rs` (`the_salvage_adapter_conforms`). Named gaps: `DeletedCandidates`, `DeletedExtents`, `ClusterSteps`, `GeometryHypotheses`. | Merged. The named gaps are open work, not claimed here. |
| CORE-08 kernel match | `tests/layers_kernel_oracle.rs`: `the_file_layer_lists_what_the_kernel_lists`, `the_salvage_verbs_rebuild_what_the_kernel_lists`, on six fixtures including subvolumes and snapshots. | Merged. |
| CORE-09 oracle targets | Floors in `.github/test-floors.txt` (`layers_conformance` 4, `layers_salvage_conformance` 1, `layers_kernel_oracle` 2, plus the salvage oracles). No expected-failure or ignored entries remain in `tests/` or `src/`. | Merged. Full-depth pass is CI-only. |
| CORE-10 openers | `Filesystem::mount`, `mount_with_cache`, `mount_ignoring_log` deprecated from 0.12.0 as thin wrappers (#806). `layers_conformance::salvage_browses_committed_trees_and_reports_unreplayed_log` checks the validating refusal, committed bytes through `FileAPI`, and the health notice. | `layers_conformance::dirty_log_salvage_reports_a_separate_mount_refusal` checks that the metadata-only refusal remains visible when a dirty log is also present. Both tests require the generated fixture and a full-depth run. |

## Source tests retained

| Source | Merged commit | Current evidence |
|---|---|---|
| #803 | `effda7c` | `salvage_data_oracle` retains all three tests for healthy and damaged data and physical extent placement. `salvage_files_oracle` still checks copied inode data. |
| #804 | `b65303d` | `salvage_truncated_oracle` retains the three truncation tests and their native restore comparisons. |
| #805 | `647f42d` | `layers_conformance` retains its healthy and damaged cases. Both `layers_kernel_oracle` listings and the `layers_salvage_conformance` contract test remain registered. |
| #806 | `443ca05` | Existing callers retain the deprecated read-only wrappers. This branch adds two targeted dirty-log cases to `layers_conformance`. |

The suites remain registered under the same names in the combined integration
binary. Their current floors are in `.github/test-floors.txt`.

## Still open

- Full-depth oracle run (CORE-09) and the baseline tiers rerun (issue
  completion gate): CI-only.
- The four named salvage gaps listed under CORE-07.
- CORE-10: run both dirty-log tests against the generated fixture.
- Match the retained source tests to full-depth CI runs and their measured
  budgets, including red and green evidence where required.
- Verify CORE-01 through CORE-08 and CORE-10 against the individual issue
  criteria and independent evidence, not merely the existence of test names.
- Issue #812 stays open until a maintainer checks these rows against a green
  run.
