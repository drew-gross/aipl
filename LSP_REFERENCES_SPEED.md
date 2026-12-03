# Faster find-references in the language server

## Context

`textDocument/references` (`Server::references` and `Server::scan_workspace`,
`crates/aipl-lsp/src/server.rs`) works like this:

1. Resolve the name under the cursor to its declarations, from the document's `Navigation`. A
   local binding is answered from it, and the steps below are for every other name.
2. Check, on demand, every open document that mentions the name.
3. `scan_workspace`: take every `.aipl` file under the workspace roots that mentions the name as a
   whole word and is not covered by an analysis already held, and check them one at a time, in path
   order.
4. Collect the uses from every analysis held.

What makes it slow:

- The candidates are chosen by spelling alone. A private function with a common name scans every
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

| request | before: cold | before: repeated | locals skip the scan: cold | repeated |
|---|---|---|---|---|
| local (`local` in `lint/constant_alias.aipl`) | 19.5s | 0.15s | under 0.01s | under 0.01s |
| private function (`alias_hit`, same file) | 0.07s | 0.07s | 0.23s | 0.07s |
| `pub` function of `expr.aipl` (`descendants_of_kind`) | 18.4s | 0.08s | 18.8s | 0.20s |
| builtin (`len`) | 51.1s | 8.6s | 51.3s | 9.2s |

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
- `alias_hit` is spelled in one file only, so it shows no scan. A private function with a common
  name would pay what the local does.
- The server holds about 0.4 to 0.6 GB after a request.

## Committed decisions

- **Measure after each stage**, on the same requests (see "Measurements").
- **Skipping work must not lose a use.** Each filter is conservative: a file whose relevance cannot
  be decided (it does not parse, say) stays a candidate.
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

Stages 2, 3 and 4 are independent of each other. 5, 6 and 7 are too, but 8 should follow them.

### 2. Do not scan for what cannot be used elsewhere

Goal: a private declaration, like a local, costs no workspace scan.

- [ ] References of a function or constant that is not `pub` are answered from the document's own
  analysis, as a local's are (`Navigation::is_local`).
- [ ] Open documents that cannot refer to the declaration are neither checked nor able to fail the
      request.
- [ ] A test in `tests/suites/lsp.rs`, with a broken file elsewhere that mentions the name.

Watch: a keyword parameter is named by calls, in other files when its function is `pub`. Structs,
variants, fields and cases have no `pub`, so this does not cover them. A shorthand field has two
declarations (field and local), and only one of them is local.

### 3. Only check files that import the declaration

Goal: candidates are the declaring file and the files that import it, directly or through others.

- [ ] An import graph of the workspace built from parses alone, reusing `Analyses`.
- [ ] `scan_workspace` takes its candidates from it, keeping the word test.
- [ ] A declaration in a builtin selects the files that import that builtin.
- [ ] Tests: a use reached only through an intermediate import (a field of a returned value) is
      found; an unrelated file with the same word is not checked.

### 4. Check as few programs as possible

Goal: no file is checked that another check in the same request covers, and no failure is repeated.

- [ ] Candidates are checked importers-first (roots of the import graph, or path order refined by
      parsed imports if stage 3 is not in yet). Import cycles must not drop anything.
- [ ] A failed check is remembered with the texts it read, and not repeated until one changes.

Watch: a failing importer covers nothing, so the files it imports still need checks of their own.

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
- [ ] Memory held by the index measured on this repository.

Watch: today an analysis goes stale as soon as a file it was built from differs from the open
buffer, while the loader reads imports from disk. An unsaved imported file must not make the worker
loop. `Server` does no I/O of its own; keep the worker in `lib.rs` as diagnostics is.

## Done when

Stages 2 to 8 are in, and the four measured requests meet the target the user sets. The script
`scripts/measure_references.py` is deleted with this plan.
