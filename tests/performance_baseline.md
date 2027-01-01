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
| crates/aipl-codegen/src/pipeline_benchmarks | 80003 | 11072454 | 1157309 | 71715860 | 4370384 |
| crates/aipl-mono/src/builtin_measure | 0 | 0 | 0 | 86 | 384 |
| crates/aipl-mono/src/builtin_parse_json | 2744 | 295388 | 23000 | 1833188 | 303280 |
| crates/aipl-mono/src/builtin_tabulate | 137 | 8431 | 1467 | 24253 | 19504 |
| tests/cases/arrays/extend/extend_reserves_once | 2 | 202 | 202 | 271 | 1372 |
| tests/cases/arrays/extend/push_loop_reallocates | 2 | 50 | 290 | 695 | 1484 |
| tests/cases/arrays/inline_allocates_nothing | 0 | 0 | 0 | 1291 | 2004 |
| tests/cases/arrays/inline_empty | 18 | 453 | 219 | 3218 | 6684 |
| tests/cases/arrays/narrow_elements_packed | 55 | 4552 | 3897 | 31210 | 17468 |
| tests/cases/arrays/push/push_in_place_amortized | 1 | 64 | 112 | 527 | 1632 |
| tests/cases/arrays/reduce | 39 | 2382 | 1587 | 6316 | 14480 |
| tests/cases/arrays/reverse_allocates_nothing | 0 | 0 | 0 | 604 | 1544 |
| tests/cases/arrays/slice_allocates_nothing | 0 | 0 | 0 | 263 | 800 |
| tests/cases/arrays/slice_shares | 40 | 2312 | 13641 | 44909 | 13016 |
| tests/cases/arrays/try_set | 25 | 2047 | 1114 | 24576 | 18608 |
| tests/cases/arrays/with_in_place | 4 | 1603 | 1603 | 32916 | 3472 |
| tests/cases/benchmark/block_failure | 0 | 0 | 0 | 25 | 144 |
| tests/cases/benchmark/block_runs_under_check | 0 | 0 | 0 | 54 | 308 |
| tests/cases/benchmark/measure_claim_fails | 0 | 0 | 0 | 2 | 28 |
| tests/cases/benchmark/measure_claims | 0 | 0 | 0 | 2 | 28 |
| tests/cases/benchmark/refcount_balance | 4 | 140 | 140 | 1014 | 5408 |
| tests/cases/constants/computed | 42 | 2982 | 1965 | 8624 | 23604 |
| tests/cases/functions/owned_inplace | 2 | 88 | 88 | 733 | 1584 |
| tests/cases/functions/owned_inplace_bool | 2 | 34 | 34 | 669 | 1320 |
| tests/cases/functions/owned_struct_chain | 10 | 944 | 944 | 29676 | 4512 |
| tests/cases/lambdas/filter_in_place | 5 | 408 | 408 | 2330 | 5652 |
| tests/cases/lambdas/map_in_place | 19 | 1065 | 740 | 3040 | 7444 |
| tests/cases/lambdas/map_in_place_nested | 23 | 1433 | 697 | 2373 | 7480 |
| tests/cases/optimizations/appending_variant | 400 | 24120 | 24338 | 59782 | 9396 |
| tests/cases/optimizations/appending_variant_accumulator | 6 | 368 | 376 | 3577 | 6224 |
| tests/cases/optimizations/appending_variant_not_minted | 12 | 490 | 347 | 736 | 2680 |
| tests/cases/optimizations/builds_into_struct_stays_in_place | 4 | 256 | 64 | 2894 | 5708 |
| tests/cases/optimizations/cached_nullary_functions | 5 | 2592 | 1640 | 13411 | 5824 |
| tests/cases/optimizations/cartesian_product_loop_fusion | 9 | 337 | 538 | 1246 | 2456 |
| tests/cases/optimizations/case_argument_specialized | 8 | 352 | 313 | 451 | 1768 |
| tests/cases/optimizations/const_array_literal | 55 | 4389 | 2309 | 10225 | 17644 |
| tests/cases/optimizations/const_fold | 0 | 0 | 0 | 150 | 756 |
| tests/cases/optimizations/count_fusion | 52 | 4123 | 2284 | 20340 | 16812 |
| tests/cases/optimizations/count_if_fusion | 727 | 48657 | 2782 | 70514 | 15488 |
| tests/cases/optimizations/counting_variant | 557 | 30793 | 23722 | 100436 | 9272 |
| tests/cases/optimizations/counting_variant_not_fused | 22 | 729 | 410 | 2969 | 6940 |
| tests/cases/optimizations/ctor_eq_unwrap | 55 | 2800 | 896 | 8555 | 10060 |
| tests/cases/optimizations/dict_lookup_consumed | 6 | 736 | 576 | 3838 | 15784 |
| tests/cases/optimizations/filter_emptiness_fusion | 127 | 7352 | 757 | 12232 | 8576 |
| tests/cases/optimizations/filter_map_fusion | 15 | 395 | 14619 | 43539 | 4784 |
| tests/cases/optimizations/fold_emptiness_and_index | 22 | 1352 | 948 | 2831 | 10300 |
| tests/cases/optimizations/fold_extends_value_or | 52 | 2547 | 1789 | 9849 | 14780 |
| tests/cases/optimizations/fold_lengths | 22 | 973 | 865 | 1804 | 5300 |
| tests/cases/optimizations/fold_match | 9 | 426 | 387 | 445 | 2248 |
| tests/cases/optimizations/hoist_invariants | 29 | 1060 | 385 | 2713 | 4264 |
| tests/cases/optimizations/in_place_map_chain | 2 | 96 | 96 | 917 | 1484 |
| tests/cases/optimizations/index_map_fusion | 98 | 4592 | 2272 | 6072 | 17844 |
| tests/cases/optimizations/inline_early_exit | 13 | 659 | 542 | 768 | 3096 |
| tests/cases/optimizations/inline_inspected | 8 | 562 | 484 | 573 | 4700 |
| tests/cases/optimizations/inline_loop_shaped | 0 | 0 | 0 | 353 | 816 |
| tests/cases/optimizations/inline_mutating_method | 11 | 298 | 298 | 1192 | 3976 |
| tests/cases/optimizations/inlined_accumulator_push | 0 | 0 | 0 | 2 | 28 |
| tests/cases/optimizations/inspect_only_args | 1 | 21 | 21 | 1525 | 1916 |
| tests/cases/optimizations/is_empty_keeps_push_in_place | 0 | 0 | 0 | 2 | 28 |
| tests/cases/optimizations/join_emptiness_fusion | 45 | 2892 | 1369 | 7706 | 26076 |
| tests/cases/optimizations/join_self_append | 13 | 585 | 143 | 2020 | 8484 |
| tests/cases/optimizations/loop_fusion_pipelines | 20 | 1584 | 1536 | 26177 | 17252 |
| tests/cases/optimizations/loop_fusion_reductions | 0 | 0 | 0 | 1125 | 3080 |
| tests/cases/optimizations/loop_fusion_refusals | 20 | 860 | 203 | 4676 | 10796 |
| tests/cases/optimizations/loop_map_fusion | 31 | 885 | 2267 | 20946 | 7228 |
| tests/cases/optimizations/loop_reverse_fusion | 36 | 1550 | 2414 | 11496 | 9108 |
| tests/cases/optimizations/loop_reverse_merge | 6 | 241 | 64 | 1804 | 5104 |
| tests/cases/optimizations/loop_split_fusion | 84 | 5284 | 1086 | 8438 | 13892 |
| tests/cases/optimizations/loop_tuple_windows_fusion | 23 | 891 | 6633 | 24843 | 7100 |
| tests/cases/optimizations/map_find_if_fusion | 12 | 2083 | 4037 | 12183 | 3728 |
| tests/cases/optimizations/map_map_fusion | 28 | 1237 | 871 | 4167 | 10552 |
| tests/cases/optimizations/map_reduce_fusion | 30 | 1572 | 1108 | 4851 | 11740 |
| tests/cases/optimizations/map_to_dict_fusion | 12 | 538 | 619 | 1282 | 3580 |
| tests/cases/optimizations/map_value_or_unwraps | 8 | 168 | 70 | 1830 | 5060 |
| tests/cases/optimizations/move_last_use | 97 | 6216 | 2955 | 15898 | 21228 |
| tests/cases/optimizations/predicate_fusion | 798 | 88580 | 5836 | 99510 | 28640 |
| tests/cases/optimizations/read_only_builtin_args | 22 | 872 | 627 | 3469 | 6252 |
| tests/cases/optimizations/reuse_matched_value | 34 | 1803 | 883 | 3052 | 8616 |
| tests/cases/optimizations/shared_ctor_wrapper | 9 | 510 | 171 | 1608 | 3580 |
| tests/cases/optimizations/sink_into_branch | 9 | 300 | 283 | 1235 | 5476 |
| tests/cases/optimizations/sink_past_trailing_statements | 9 | 300 | 224 | 1254 | 5364 |
| tests/cases/optimizations/sink_total_arithmetic | 3 | 52 | 52 | 636 | 4508 |
| tests/cases/optimizations/slice_starts_with_fusion | 14 | 1887 | 1887 | 11320 | 6488 |
| tests/cases/optimizations/sort_end_fusion | 98 | 5326 | 803 | 11343 | 11372 |
| tests/cases/optimizations/split_len_fusion | 18 | 792 | 597 | 705 | 3280 |
| tests/cases/optimizations/split_len_fusion_effects | 8 | 298 | 240 | 1067 | 5036 |
| tests/cases/optimizations/split_map_fusion | 34 | 2085 | 731 | 2944 | 7704 |
| tests/cases/optimizations/spread_joined_into_literal | 5 | 240 | 336 | 1283 | 2640 |
| tests/cases/optimizations/spread_mapped_into_literal | 49 | 3792 | 2488 | 6570 | 10628 |
| tests/cases/optimizations/struct_field_push_stays_in_place | 6 | 296 | 128 | 12129 | 16832 |
| tests/cases/optimizations/struct_move_in | 56 | 3409 | 2735 | 9082 | 16808 |
| tests/cases/optimizations/subst_single_use_binding | 17 | 485 | 189 | 3146 | 6612 |
| tests/cases/optimizations/to_str_len_fusion | 20 | 941 | 785 | 1096 | 4056 |
| tests/cases/optimizations/to_str_len_fusion_effects | 8 | 223 | 163 | 1082 | 5224 |
| tests/cases/optimizations/try_map_fusion | 18 | 1110 | 359 | 5500 | 16376 |
| tests/cases/optimizations/try_with_fusion | 9 | 2720 | 2720 | 54261 | 6008 |
| tests/cases/optimizations/value_or_default_sinks | 9 | 296 | 220 | 1333 | 5732 |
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
| tests/cases/strings/small_string_optimization | 11 | 325 | 177 | 1941 | 5616 |
| tests/cases/strings/trim_in_place | 0 | 0 | 0 | 203 | 1344 |
