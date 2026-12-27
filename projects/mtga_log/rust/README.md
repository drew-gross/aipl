# mtga_rs

A line-by-line Rust port of this project's AIPL program, kept to compare how fast idiomatic AIPL
runs against similarly structured Rust. It does the same work with the same data structures and
algorithms, with `std` and `serde_json` in place of the AIPL builtins (`serde_json::Value` for
`json`, `HashMap` for dicts, `Vec` for arrays, `HashSet` for `distinct`). It is not an optimized
version: where AIPL copies a value, this clones it too unless a move is what Rust code would write.

```sh
cargo build --release --offline
target/release/mtga_rs [Player.log]        # the same backups, table and hands as `../aipl run`
target/release/split                       # times parse / entries / dict of the card list alone
```

Both print `TIMING <phase> <nanoseconds>` lines after the output, one for each of `backup`
(`back_up_logs`), `read` (the named log and every backup, identical texts dropped), `matches`
(`all_matches`: every log parsed, the copies of a match merged), `find_database`, `sqlite3`, `names`
(parsing the card list and building the dict) and `render`. `find_database` is not a language comparison: the AIPL program
runs `stat` as a process for a file's modification time, and this port calls `fs::metadata`.

To compare, build the AIPL program (`../aipl build main.aipl -o ...`) and time the two processes,
or copy `../main.aipl` with `monotonic_now()` readings (`!clock`) at the same points and print
them as the `TIMING` lines. The two outputs, apart from those lines, are identical.
