# Performance baseline

One row per case written to monitor cost, which is one with a `.benchmark` block or
a `--- report ---` section: allocations, bytes allocated, peak live bytes,
instructions and code bytes. These are deterministic, measured by the
instrumented build, and such a case's run must reproduce its row exactly: a case
whose numbers moved fails with `performance baseline moved`, and a case with no
row fails too. Every other case is measured for the leak gate only. `cargo handoff` rewrites the rows that moved, and lists them for
review; the failure names the scoped refresh that accepts a change by hand.

The metrics that differ from run to run are in `performance_trends.md`.

`AIPL_CASE` (a path substring, or a comma-separated list) rewrites only the
matching rows; rows whose case no longer exists are always dropped.

```
cargo test --test cases -- --ignored refresh_baseline
```

| Test | allocations | bytes allocated | peak live bytes | instructions | code bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| crates/aipl-codegen/src/dedent | 11 | 872 | 128 | 17915 | 4820 |
| crates/aipl-codegen/src/is_binary_operator | 272 | 275840 | 143504 | 2846781 | 206820 |
| crates/aipl-codegen/src/is_operator_name | 270 | 272064 | 79552 | 2820023 | 208968 |
| crates/aipl-codegen/src/is_step_or_compound_operator | 272 | 275480 | 72904 | 2806176 | 203424 |
| crates/aipl-codegen/src/pipeline_benchmarks | 74551 | 10510486 | 1157229 | 71075483 | 4338672 |
| crates/aipl-mono/src/builtin_measure | 0 | 0 | 0 | 86 | 384 |
| crates/aipl-mono/src/builtin_parse_json | 2574 | 277180 | 23000 | 1815777 | 298316 |
| crates/aipl-mono/src/builtin_tabulate | 107 | 5671 | 1402 | 22792 | 18916 |
| tests/cases/arrays/extend/extend_reserves_once | 2 | 202 | 202 | 271 | 1372 |
| tests/cases/arrays/extend/push_loop_reallocates | 2 | 50 | 290 | 695 | 1484 |
| tests/cases/arrays/inline_allocates_nothing | 0 | 0 | 0 | 1291 | 2004 |
| tests/cases/arrays/inline_empty | 18 | 453 | 219 | 3218 | 6684 |
| tests/cases/arrays/narrow_elements_packed | 48 | 3776 | 3121 | 31154 | 17344 |
| tests/cases/arrays/push/push_in_place_amortized | 1 | 64 | 112 | 527 | 1632 |
| tests/cases/arrays/reduce | 33 | 1758 | 963 | 6268 | 14272 |
| tests/cases/arrays/reverse_allocates_nothing | 0 | 0 | 0 | 604 | 1544 |
| tests/cases/arrays/slice_allocates_nothing | 0 | 0 | 0 | 263 | 800 |
| tests/cases/arrays/slice_shares | 37 | 1856 | 13185 | 44883 | 12956 |
| tests/cases/arrays/try_set | 25 | 2047 | 1114 | 24577 | 18608 |
| tests/cases/arrays/with_in_place | 4 | 1603 | 1603 | 32916 | 3472 |
| tests/cases/benchmark/block_failure | 0 | 0 | 0 | 25 | 144 |
| tests/cases/benchmark/block_runs_under_check | 0 | 0 | 0 | 54 | 308 |
| tests/cases/benchmark/measure_claim_fails | 0 | 0 | 0 | 2 | 28 |
| tests/cases/benchmark/measure_claims | 0 | 0 | 0 | 2 | 28 |
| tests/cases/benchmark/refcount_balance | 4 | 140 | 140 | 1014 | 5408 |
| tests/cases/constants/computed | 35 | 1966 | 1109 | 8485 | 23312 |
| tests/cases/functions/owned_inplace | 2 | 88 | 88 | 733 | 1584 |
| tests/cases/functions/owned_inplace_bool | 2 | 34 | 34 | 669 | 1320 |
| tests/cases/functions/owned_struct_chain | 9 | 744 | 744 | 29666 | 4492 |
| tests/cases/lambdas/filter_in_place | 5 | 408 | 408 | 2330 | 5652 |
| tests/cases/lambdas/map_in_place | 16 | 825 | 740 | 2905 | 7208 |
| tests/cases/lambdas/map_in_place_nested | 23 | 1433 | 697 | 2373 | 7480 |
| tests/cases/optimizations/appending_variant | 396 | 23608 | 24026 | 59748 | 9348 |
| tests/cases/optimizations/appending_variant_accumulator | 6 | 368 | 376 | 3439 | 5960 |
| tests/cases/optimizations/appending_variant_not_minted | 11 | 434 | 291 | 729 | 2660 |
| tests/cases/optimizations/builds_into_struct_stays_in_place | 4 | 256 | 64 | 2894 | 5708 |
| tests/cases/optimizations/cached_nullary_functions | 5 | 2592 | 1640 | 13411 | 5824 |
| tests/cases/optimizations/cartesian_product_loop_fusion | 9 | 337 | 538 | 1246 | 2456 |
| tests/cases/optimizations/case_argument_specialized | 6 | 240 | 201 | 437 | 1756 |
| tests/cases/optimizations/const_array_literal | 47 | 3605 | 1525 | 10162 | 17460 |
| tests/cases/optimizations/const_fold | 0 | 0 | 0 | 150 | 756 |
| tests/cases/optimizations/count_fusion | 52 | 4123 | 2284 | 20340 | 16812 |
| tests/cases/optimizations/count_if_fusion | 676 | 18873 | 2198 | 69596 | 15360 |
| tests/cases/optimizations/counting_variant | 554 | 30289 | 23466 | 100408 | 9340 |
| tests/cases/optimizations/counting_variant_not_fused | 21 | 649 | 330 | 2949 | 6836 |
| tests/cases/optimizations/ctor_eq_unwrap | 55 | 2800 | 896 | 8555 | 10060 |
| tests/cases/optimizations/dead_stores | 2 | 128 | 64 | 1180 | 3020 |
| tests/cases/optimizations/dict_lookup_consumed | 6 | 736 | 576 | 3838 | 15784 |
| tests/cases/optimizations/filter_emptiness_fusion | 109 | 3752 | 597 | 12052 | 8564 |
| tests/cases/optimizations/filter_map_fusion | 15 | 395 | 14619 | 43539 | 4784 |
| tests/cases/optimizations/fold_emptiness_and_index | 18 | 744 | 340 | 2705 | 10104 |
| tests/cases/optimizations/fold_extends_value_or | 45 | 2107 | 1349 | 9799 | 14668 |
| tests/cases/optimizations/fold_lengths | 18 | 557 | 449 | 1772 | 5200 |
| tests/cases/optimizations/fold_match | 7 | 170 | 131 | 428 | 2204 |
| tests/cases/optimizations/hoist_invariants | 25 | 740 | 361 | 2633 | 4172 |
| tests/cases/optimizations/in_place_map_chain | 2 | 96 | 96 | 917 | 1484 |
| tests/cases/optimizations/index_map_fusion | 72 | 2536 | 1680 | 5660 | 17716 |
| tests/cases/optimizations/inline_early_exit | 9 | 243 | 126 | 697 | 3004 |
| tests/cases/optimizations/inline_inspected | 7 | 362 | 284 | 524 | 4712 |
| tests/cases/optimizations/inline_loop_shaped | 0 | 0 | 0 | 353 | 816 |
| tests/cases/optimizations/inline_mutating_method | 11 | 298 | 298 | 1192 | 3976 |
| tests/cases/optimizations/inlined_accumulator_push | 0 | 0 | 0 | 2 | 28 |
| tests/cases/optimizations/inspect_only_args | 1 | 21 | 21 | 1525 | 1916 |
| tests/cases/optimizations/is_empty_keeps_push_in_place | 0 | 0 | 0 | 2 | 28 |
| tests/cases/optimizations/join_emptiness_fusion | 41 | 2284 | 1226 | 7670 | 26024 |
| tests/cases/optimizations/join_self_append | 11 | 425 | 143 | 1930 | 8020 |
| tests/cases/optimizations/loop_fusion_pipelines | 20 | 1584 | 1536 | 26177 | 17252 |
| tests/cases/optimizations/loop_fusion_reductions | 0 | 0 | 0 | 1125 | 3080 |
| tests/cases/optimizations/loop_fusion_refusals | 17 | 620 | 203 | 4616 | 10732 |
| tests/cases/optimizations/loop_map_fusion | 31 | 885 | 2267 | 20946 | 7228 |
| tests/cases/optimizations/loop_position | 0 | 0 | 0 | 1303 | 2408 |
| tests/cases/optimizations/loop_reverse_fusion | 28 | 934 | 2310 | 11324 | 8804 |
| tests/cases/optimizations/loop_reverse_merge | 6 | 241 | 64 | 1804 | 5104 |
| tests/cases/optimizations/loop_split_fusion | 65 | 3284 | 878 | 7712 | 12840 |
| tests/cases/optimizations/loop_tuple_windows_fusion | 16 | 475 | 6297 | 24755 | 6824 |
| tests/cases/optimizations/map_find_if_fusion | 9 | 1867 | 3821 | 12161 | 3656 |
| tests/cases/optimizations/map_map_fusion | 24 | 965 | 599 | 4138 | 10424 |
| tests/cases/optimizations/map_reduce_fusion | 26 | 1108 | 644 | 4818 | 11652 |
| tests/cases/optimizations/map_to_dict_fusion | 10 | 282 | 363 | 1265 | 3528 |
| tests/cases/optimizations/map_value_or_unwraps | 8 | 168 | 70 | 1830 | 5060 |
| tests/cases/optimizations/move_last_use | 81 | 4984 | 1939 | 15704 | 20592 |
| tests/cases/optimizations/predicate_fusion | 747 | 58652 | 5532 | 98541 | 28508 |
| tests/cases/optimizations/read_only_builtin_args | 18 | 648 | 403 | 3441 | 6144 |
| tests/cases/optimizations/reuse_matched_value | 29 | 1235 | 819 | 2859 | 8228 |
| tests/cases/optimizations/shared_ctor_wrapper | 6 | 198 | 67 | 1545 | 3564 |
| tests/cases/optimizations/sink_into_branch | 8 | 196 | 179 | 1194 | 5300 |
| tests/cases/optimizations/sink_past_trailing_statements | 8 | 196 | 120 | 1213 | 5208 |
| tests/cases/optimizations/sink_total_arithmetic | 3 | 52 | 52 | 636 | 4508 |
| tests/cases/optimizations/slice_starts_with_fusion | 14 | 1887 | 1887 | 11320 | 6488 |
| tests/cases/optimizations/sort_end_fusion | 82 | 2942 | 699 | 11200 | 11352 |
| tests/cases/optimizations/split_len_fusion | 13 | 416 | 221 | 655 | 3172 |
| tests/cases/optimizations/split_len_fusion_effects | 8 | 298 | 240 | 1067 | 5036 |
| tests/cases/optimizations/split_map_fusion | 22 | 885 | 567 | 2349 | 7324 |
| tests/cases/optimizations/spread_joined_into_literal | 5 | 240 | 336 | 1283 | 2640 |
| tests/cases/optimizations/spread_mapped_into_literal | 33 | 2128 | 2488 | 5642 | 10292 |
| tests/cases/optimizations/struct_field_push_stays_in_place | 6 | 296 | 128 | 12129 | 16832 |
| tests/cases/optimizations/struct_move_in | 42 | 2337 | 2143 | 8825 | 16348 |
| tests/cases/optimizations/subst_single_use_binding | 17 | 485 | 189 | 3146 | 6612 |
| tests/cases/optimizations/to_str_len_fusion | 15 | 373 | 217 | 1003 | 3816 |
| tests/cases/optimizations/to_str_len_fusion_effects | 8 | 223 | 163 | 1082 | 5224 |
| tests/cases/optimizations/try_map_fusion | 14 | 838 | 320 | 5405 | 15904 |
| tests/cases/optimizations/try_with_fusion | 9 | 2720 | 2720 | 54261 | 6008 |
| tests/cases/optimizations/value_or_default_sinks | 8 | 192 | 116 | 1292 | 5572 |
| tests/cases/perf/instructions_executed | 3 | 55 | 55 | 1075 | 4740 |
| tests/cases/report/runtime_calls | 2 | 121 | 121 | 166 | 804 |
| tests/cases/report/smallest_program | 0 | 0 | 0 | 3 | 8 |
| tests/cases/report/test_driver_run | 0 | 0 | 0 | 39 | 220 |
| tests/cases/report/with_companion | 1 | 18 | 18 | 53 | 496 |
| tests/cases/report/writes_a_file | 2 | 28 | 20 | 100 | 1272 |
| tests/cases/strings/concat/print_rope | 4 | 352 | 352 | 149 | 960 |
| tests/cases/strings/concat_in_place | 0 | 0 | 0 | 229 | 1704 |
| tests/cases/strings/concat_in_place_grows | 2 | 112 | 152 | 1895 | 1684 |
| tests/cases/strings/named_representations | 19 | 946 | 664 | 2372 | 10256 |
| tests/cases/strings/small_string_optimization | 10 | 245 | 97 | 1908 | 5632 |
| tests/cases/strings/trim_in_place | 0 | 0 | 0 | 203 | 1344 |
