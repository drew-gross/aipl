# Faster find-references in the language server

## Context

`textDocument/references` (`Server::references` and `Server::scan_workspace`,
`crates/aipl-lsp/src/server.rs`) works like this:

1. Resolve the name under the cursor to its declarations, from the document's `Navigation`. A name
   that can only be written in its own file (`Navigation::is_file_local`: a local binding, or a
   function or constant that is not `pub`) is answered from it, and the steps below are for every
   other name.
2. Check, on demand, every open document that mentions the name.
3. Build an `ImportGraph` of the saved workspace files, and from it a `Reach`: which files could
   name the declaration (those that import its file, directly or through others, or that import it
   when it is a builtin). A file that does not parse is not in the graph.
4. `scan_workspace`: take every file the reach admits that mentions the name as a whole word and is
   not covered by an analysis already held, and check them one at a time, in path order.
5. Collect the uses from every analysis held.

What makes it slow:

- The candidates are chosen by spelling alone: a `pub` name that is a common word scans every
  file that says it. The repository holds about 1,200 `.aipl` files, most of them test cases.
- A check (`check` in `server.rs`) loads and parses the whole import tree, then runs
  `aipl_codegen::frontend` twice: on the program, and on `build_test_program` of it.
- Checking a file covers everything it imports, but path order often checks a library before the
  files that import it.
- Only successful checks are kept in `Server::scanned`, so a file that does not compile (every
  error fixture) is checked again by every request that makes it a candidate.
- A kept `Navigation` is dropped when any file it was built from changes.
- A request runs while holding the server's lock, so nothing else is answered during a scan.

## Measurements

`python3 scripts/measure_references.py` after `cargo build --release`; the server logs each
request's phases to stderr. Run it after each stage and add a column. Times are wall-clock on a
12-core Mac with 18 GB, load average 4 to 12 from other work, so read differences under
about 20% as noise.

| request | before: cold | before: repeated | locals skip the scan: cold | repeated | private names skip it: cold | repeated | import graph: cold | repeated |
|---|---|---|---|---|---|---|---|---|
| local (`local` in `lint/constant_alias.aipl`) | 19.5s | 0.15s | under 0.01s | under 0.01s | under 0.01s | under 0.01s | under 0.01s | under 0.01s |
| private function (`alias_hit`, same file) | 0.07s | 0.07s | 0.23s | 0.07s | under 0.01s | under 0.01s | under 0.01s | under 0.01s |
| `pub` function of `expr.aipl` (`descendants_of_kind`) | 18.4s | 0.08s | 18.8s | 0.20s | 19.1s | 0.09s | 26.0s | 0.11s |
| builtin (`len`) | 51.1s | 8.6s | 51.3s | 9.2s | 52.8s | 9.0s | 66.8s | 9.1s |

The import graph column was taken at a higher load (8 to 19): each check ran about 30% slower
than before. With the graph, `len` has 217 candidates, 191 checked and 16 failed (254, 209 and 19
without), and the `pub` function has the same 13 and 2. A first request spends 5.7s building the
graph, and a later one under 0.1s.

The cold runs by phase, before:

| request | candidates | checked | failed | load | frontend | test frontend | navigation |
|---|---|---|---|---|---|---|---|
| local | 34 | 30 | 8 | 7.9s | 5.5s | 5.6s | 0.3s |
| private function | 0 | 0 | 0 | - | - | - | - |
| `pub` function | 13 | 2 | 0 | 6.4s | 5.8s | 5.8s | 0.2s |
| builtin | 254 | 209 | 19 | 25.5s | 14.5s | 10.1s | 0.8s |

What they say:

- Loading is 35% to 50% of a scan, and the two frontend runs are the rest. Navigation is small.
- A large file costs about 9s to check: the `pub` function needed only two checks.
- Failed files are the whole of a repeated request: 8.6s for `len` (19 files), checked again every
  time.
- `alias_hit` is spelled in one file only, so it showed no scan even before.
- The server holds about 0.4 to 0.6 GB after a request.

## Committed decisions

- **Measure after each stage**, on the same requests (see "Measurements").
- **Skipping work must not lose a use.** Each filter is conservative: a file whose relevance cannot
  be decided stays a candidate.
- **Order of work: do less, then do it faster, then do it ahead of time.** Pre-indexing is last,
  since its cost is whatever the earlier stages leave.
- **All of these are wanted**: scope filters, import-graph filter, check ordering, parallel checks,
  a parse cache, one frontend run per check, background re-checking, pre-indexing.

## Open questions

- **How fast is fast enough?** For the user to settle from the measurements.
- **Can the frontend run on several threads of one process?** The dogfooded engine and several
  compiler caches are thread-local; stage 5 starts by finding out what a second thread costs in
  time and memory.

## Stages

Stages 5, 6 and 7 are independent of each other, but 8 should follow them.

### 4. Check as few programs as possible

Goal: no file is checked that another check in the same request covers, and no failure is repeated.

- [ ] Candidates are checked importers-first (the roots of the `ImportGraph`). Import cycles must not drop anything.
- [ ] A failed check is remembered with the texts it read, and not repeated until one changes.

Watch: a failing importer covers nothing, so the files it imports still need checks of their own.

Watch: an importer's check holds less than a check of the file itself. The `.test` blocks of an
imported file are not loaded, and a builtin's own function is not recorded. (A file checked itself
can also hold less: a generic function is only checked when something reaches it.) For `len`:
the order before this stage found 804 uses in 51s; importers first, with only loaded builtins
left uncovered, finds 857 in 48s; leaving files with tests uncovered too finds 897 in 282s.

### 5. Check in parallel

Goal: independent candidates are checked on several threads.

- [ ] Measure the time and memory of checks on 2, 4 and 8 threads.
- [ ] A bounded pool, each thread with `WORKER_STACK`; a panic still costs only its file.
- [ ] Results do not depend on which thread finishes first.

Watch: coverage is only known as checks finish, so pick files whose imports do not overlap, or
accept some repeated coverage.

### 6. Parse each file once

Goal: a file imported by many candidates is parsed once per distinct text.

- [ ] The loader takes a cache of parsed files from its host, keyed by path and text.
- [ ] The server keeps one across requests.

Watch: what the loader mangles or rewrites depends on the file's index in its program, so cache what
comes before that. Loading is AIPL (`load_files.aipl`), so this may change the FFI surface and need
the staged IR flow.

### 7. One frontend run per check

Goal: the names in `.test` and `.benchmark` blocks are resolved by the same run as the rest.

- [ ] A frontend entry that resolves the program and its test bodies together.
- [ ] `check` in `server.rs` uses it; navigation in test blocks is unchanged.

Watch: this is a compiler change (`lowered_for_check`, `pin_behind`), and diagnostics from test
blocks must not start or stop appearing. Skip nothing in `a_field_read_in_a_test_block_goes_to_the_field`.

### 8. Index ahead of the request

Goal: a first request after startup, or after a save, finds the analyses ready.

- [ ] A background worker checks the workspace after `initialize`, without holding the server's
      lock during a check, and yields to diagnostics.
- [ ] After a save, the analyses built from the saved file are rebuilt in the background.
- [ ] A request that arrives mid-index waits for or does only what it needs.
- [ ] The import graph is built at startup, so no request pays its 5.7s of parsing.
- [ ] Memory held by the index measured on this repository.

Watch: today an analysis goes stale as soon as a file it was built from differs from the open
buffer, while the loader reads imports from disk. An unsaved imported file must not make the worker
loop. `Server` does no I/O of its own; keep the worker in `lib.rs` as diagnostics is.

## Done when

Stages 4 to 8 are in, and the four measured requests meet the target the user sets. The script
`scripts/measure_references.py` is deleted with this plan.
