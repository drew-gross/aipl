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
| crates/aipl-codegen/src/dedent | 11 | 872 | 128 | 17898 | 4820 |
| crates/aipl-codegen/src/is_binary_operator | 272 | 275840 | 143504 | 2846527 | 206820 |
| crates/aipl-codegen/src/is_operator_name | 270 | 272064 | 79552 | 2819769 | 208968 |
| crates/aipl-codegen/src/is_step_or_compound_operator | 272 | 275480 | 72904 | 2805922 | 203424 |
| crates/aipl-codegen/src/pipeline_benchmarks | 79869 | 11236157 | 1193697 | 71883740 | 4365368 |
| crates/aipl-mono/src/builtin_measure | 0 | 0 | 0 | 86 | 384 |
| crates/aipl-mono/src/builtin_parse_json | 2760 | 301594 | 24015 | 1837330 | 302948 |
| crates/aipl-mono/src/builtin_tabulate | 117 | 8021 | 1578 | 23788 | 19612 |
| tests/cases/arrays/extend/extend_reserves_once | 2 | 202 | 202 | 271 | 1372 |
| tests/cases/arrays/extend/push_loop_reallocates | 2 | 50 | 290 | 695 | 1484 |
| tests/cases/arrays/inline_allocates_nothing | 0 | 0 | 0 | 1291 | 2004 |
| tests/cases/arrays/inline_empty | 17 | 1079 | 1079 | 2943 | 6604 |
| tests/cases/arrays/narrow_elements_packed | 56 | 3608 | 4938 | 31488 | 19340 |
| tests/cases/arrays/push/push_in_place_amortized | 1 | 64 | 112 | 527 | 1632 |
| tests/cases/arrays/reduce | 38 | 2555 | 2555 | 6573 | 15892 |
| tests/cases/arrays/reverse_allocates_nothing | 0 | 0 | 0 | 604 | 1544 |
| tests/cases/arrays/slice_allocates_nothing | 0 | 0 | 0 | 263 | 800 |
| tests/cases/arrays/slice_shares | 45 | 2972 | 15172 | 44949 | 14236 |
| tests/cases/arrays/try_set | 24 | 2096 | 1163 | 24516 | 18528 |
| tests/cases/arrays/with_in_place | 4 | 1603 | 1603 | 32916 | 3472 |
| tests/cases/benchmark/block_failure | 0 | 0 | 0 | 25 | 144 |
| tests/cases/benchmark/block_runs_under_check | 0 | 0 | 0 | 54 | 308 |
| tests/cases/benchmark/measure_claim_fails | 0 | 0 | 0 | 2 | 28 |
| tests/cases/benchmark/measure_claims | 0 | 0 | 0 | 2 | 28 |
| tests/cases/benchmark/refcount_balance | 3 | 177 | 177 | 954 | 5328 |
| tests/cases/constants/computed | 53 | 3577 | 3577 | 9336 | 26080 |
| tests/cases/functions/owned_inplace | 2 | 88 | 88 | 733 | 1584 |
| tests/cases/functions/owned_inplace_bool | 2 | 34 | 34 | 669 | 1320 |
| tests/cases/functions/owned_struct_chain | 14 | 1233 | 1233 | 29798 | 4932 |
| tests/cases/lambdas/filter_in_place | 5 | 408 | 408 | 2330 | 5652 |
| tests/cases/lambdas/map_in_place | 16 | 972 | 1004 | 2983 | 7276 |
| tests/cases/lambdas/map_in_place_nested | 23 | 1433 | 697 | 2373 | 7480 |
| tests/cases/optimizations/appending_variant | 404 | 24508 | 24730 | 60172 | 10876 |
| tests/cases/optimizations/appending_variant_accumulator | 6 | 368 | 376 | 3577 | 6224 |
| tests/cases/optimizations/appending_variant_not_minted | 12 | 556 | 452 | 886 | 3232 |
| tests/cases/optimizations/builds_into_struct_stays_in_place | 4 | 256 | 64 | 2894 | 5708 |
| tests/cases/optimizations/cached_nullary_functions | 5 | 2592 | 1640 | 13411 | 5824 |
| tests/cases/optimizations/cartesian_product_loop_fusion | 5 | 147 | 387 | 1306 | 2600 |
| tests/cases/optimizations/case_argument_specialized | 4 | 162 | 162 | 511 | 1876 |
| tests/cases/optimizations/const_array_literal | 52 | 3354 | 3354 | 10555 | 19408 |
| tests/cases/optimizations/const_fold | 0 | 0 | 0 | 150 | 756 |
| tests/cases/optimizations/count_fusion | 51 | 4874 | 4874 | 19592 | 16732 |
| tests/cases/optimizations/count_if_fusion | 1746 | 113736 | 4636 | 96437 | 19984 |
| tests/cases/optimizations/counting_variant | 565 | 31404 | 24258 | 100841 | 10980 |
| tests/cases/optimizations/counting_variant_not_fused | 16 | 1154 | 1154 | 2793 | 6908 |
| tests/cases/optimizations/ctor_eq_unwrap | 54 | 3477 | 3477 | 7807 | 9980 |
| tests/cases/optimizations/dict_lookup_consumed | 6 | 736 | 576 | 3838 | 15784 |
| tests/cases/optimizations/filter_emptiness_fusion | 198 | 12412 | 6136 | 15089 | 9800 |
| tests/cases/optimizations/filter_map_fusion | 15 | 395 | 14619 | 43539 | 4784 |
| tests/cases/optimizations/fold_emptiness_and_index | 29 | 2146 | 2146 | 3083 | 11948 |
| tests/cases/optimizations/fold_extends_value_or | 39 | 2447 | 2423 | 9975 | 15272 |
| tests/cases/optimizations/fold_lengths | 22 | 1138 | 1186 | 2179 | 6608 |
| tests/cases/optimizations/fold_match | 11 | 620 | 620 | 640 | 2976 |
| tests/cases/optimizations/hoist_invariants | 32 | 1552 | 1340 | 4823 | 4984 |
| tests/cases/optimizations/in_place_map_chain | 2 | 96 | 96 | 917 | 1484 |
| tests/cases/optimizations/index_map_fusion | 74 | 3911 | 4439 | 6924 | 20432 |
| tests/cases/optimizations/inline_early_exit | 13 | 791 | 791 | 1008 | 4144 |
| tests/cases/optimizations/inline_inspected | 12 | 842 | 764 | 680 | 5412 |
| tests/cases/optimizations/inline_loop_shaped | 0 | 0 | 0 | 353 | 816 |
| tests/cases/optimizations/inline_mutating_method | 11 | 298 | 298 | 1192 | 3976 |
| tests/cases/optimizations/inlined_accumulator_push | 0 | 0 | 0 | 2 | 28 |
| tests/cases/optimizations/inspect_only_args | 1 | 21 | 21 | 1525 | 1916 |
| tests/cases/optimizations/is_empty_keeps_push_in_place | 0 | 0 | 0 | 2 | 28 |
| tests/cases/optimizations/join_emptiness_fusion | 52 | 3702 | 3414 | 8105 | 27868 |
| tests/cases/optimizations/join_self_append | 17 | 905 | 143 | 2360 | 8548 |
| tests/cases/optimizations/loop_fusion_pipelines | 20 | 1584 | 1536 | 26177 | 17252 |
| tests/cases/optimizations/loop_fusion_reductions | 0 | 0 | 0 | 1125 | 3080 |
| tests/cases/optimizations/loop_fusion_refusals | 16 | 1036 | 924 | 4638 | 10708 |
| tests/cases/optimizations/loop_map_fusion | 30 | 1887 | 3919 | 20499 | 7148 |
| tests/cases/optimizations/loop_reverse_fusion | 29 | 1746 | 3340 | 11386 | 9136 |
| tests/cases/optimizations/loop_reverse_merge | 6 | 241 | 64 | 1804 | 5104 |
| tests/cases/optimizations/loop_split_fusion | 99 | 6540 | 2877 | 8190 | 13932 |
| tests/cases/optimizations/loop_tuple_windows_fusion | 11 | 329 | 6297 | 24991 | 7660 |
| tests/cases/optimizations/map_find_if_fusion | 8 | 1926 | 3958 | 12318 | 4108 |
| tests/cases/optimizations/map_map_fusion | 21 | 1153 | 1185 | 4251 | 10868 |
| tests/cases/optimizations/map_reduce_fusion | 31 | 1898 | 1845 | 5075 | 12892 |
| tests/cases/optimizations/map_to_dict_fusion | 14 | 732 | 852 | 1477 | 4292 |
| tests/cases/optimizations/map_value_or_unwraps | 5 | 440 | 440 | 1543 | 4980 |
| tests/cases/optimizations/move_last_use | 78 | 5027 | 5019 | 16238 | 23160 |
| tests/cases/optimizations/predicate_fusion | 1823 | 117656 | 65135 | 124923 | 38124 |
| tests/cases/optimizations/read_only_builtin_args | 14 | 492 | 395 | 3589 | 6496 |
| tests/cases/optimizations/reuse_matched_value | 35 | 2412 | 2412 | 2853 | 8136 |
| tests/cases/optimizations/shared_ctor_wrapper | 9 | 609 | 609 | 1743 | 3880 |
| tests/cases/optimizations/sink_into_branch | 8 | 492 | 492 | 1099 | 5244 |
| tests/cases/optimizations/sink_past_trailing_statements | 8 | 492 | 299 | 1118 | 5160 |
| tests/cases/optimizations/sink_total_arithmetic | 2 | 105 | 105 | 576 | 4428 |
| tests/cases/optimizations/slice_starts_with_fusion | 14 | 1887 | 1887 | 11320 | 6488 |
| tests/cases/optimizations/sort_end_fusion | 127 | 7856 | 3894 | 13065 | 12544 |
| tests/cases/optimizations/split_len_fusion | 12 | 573 | 534 | 915 | 4004 |
| tests/cases/optimizations/split_len_fusion_effects | 5 | 385 | 385 | 1004 | 5024 |
| tests/cases/optimizations/split_map_fusion | 33 | 2336 | 1978 | 2557 | 8140 |
| tests/cases/optimizations/spread_joined_into_literal | 5 | 240 | 336 | 1283 | 2640 |
| tests/cases/optimizations/spread_mapped_into_literal | 49 | 4320 | 5304 | 5834 | 10588 |
| tests/cases/optimizations/struct_field_push_stays_in_place | 6 | 296 | 128 | 12129 | 16832 |
| tests/cases/optimizations/struct_move_in | 44 | 2802 | 2842 | 9424 | 18328 |
| tests/cases/optimizations/subst_single_use_binding | 16 | 1057 | 1022 | 2820 | 6532 |
| tests/cases/optimizations/to_str_len_fusion | 22 | 1234 | 1234 | 1464 | 5420 |
| tests/cases/optimizations/to_str_len_fusion_effects | 5 | 302 | 302 | 1019 | 5200 |
| tests/cases/optimizations/try_map_fusion | 12 | 858 | 442 | 5717 | 16120 |
| tests/cases/optimizations/try_with_fusion | 9 | 2720 | 2720 | 54261 | 6008 |
| tests/cases/optimizations/value_or_default_sinks | 8 | 492 | 299 | 1197 | 5520 |
| tests/cases/perf/instructions_executed | 2 | 106 | 106 | 1015 | 4660 |
| tests/cases/report/runtime_calls | 2 | 121 | 121 | 166 | 804 |
| tests/cases/report/smallest_program | 0 | 0 | 0 | 3 | 8 |
| tests/cases/report/test_driver_run | 0 | 0 | 0 | 39 | 220 |
| tests/cases/report/with_companion | 1 | 18 | 18 | 53 | 496 |
| tests/cases/report/writes_a_file | 2 | 28 | 20 | 100 | 1272 |
| tests/cases/strings/concat/print_rope | 4 | 352 | 352 | 149 | 960 |
| tests/cases/strings/concat_in_place | 0 | 0 | 0 | 229 | 1704 |
| tests/cases/strings/concat_in_place_grows | 2 | 112 | 152 | 1895 | 1684 |
| tests/cases/strings/named_representations | 17 | 1202 | 1202 | 2209 | 10176 |
| tests/cases/strings/small_string_optimization | 8 | 634 | 634 | 1709 | 5576 |
| tests/cases/strings/trim_in_place | 0 | 0 | 0 | 203 | 1344 |
