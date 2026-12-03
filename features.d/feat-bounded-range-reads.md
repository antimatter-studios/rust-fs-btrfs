## Reading

| Byte-range reads seek directly to overlapping extents | Supported with bounded extent metadata memory. Refuses damaged leaves and overlapping neighbours among the extents in the range and the two before it; damage elsewhere in the file is not seen | Unreleased (#882) | | `fs::tests::short_range_seeks_into_a_many_extent_file`, `fs::tests::range_edges_match_whole_file_bytes`, `fs::tests::range_refuses_neighbouring_extents_that_overlap`, `fs::tests::range_overlap_check_reaches_two_predecessors`, `fs::tests::range_fails_for_the_leaves_it_visits_and_no_others` |
