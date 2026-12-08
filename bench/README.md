# Benchmark harness

Manual only. Nothing here runs in CI, and the harness is excluded from the
main workspace so its dependencies (`csv`, `serde`, `serde_json`) never touch
the shipped binary.

    bench/run.sh <pair> [rows]         run one pair, print a results table
    bench/run.sh csv-json 200000       small run for fast iteration
    bench/run.sh csv-json              full run, 10,000,000 rows

Small runs validate the scripts and show direction while iterating; their
pass/fail column is not meaningful because process spawn and timer overhead
dominate a file of a few megabytes. Only a full run is recorded.

Generated inputs land in `bench/data/` (gitignored, several GB for a full
run), or in the directory `$SUBLIME_BENCH_DATA` names. Each keeps a
`.recipe` file beside it (the command and parameters that made it), and
is made again when a run asks for another recipe, so a small run's files
are never measured by a full run; see "Generated inputs" in
`DOCS/benchmarks/README.md`. A pair script makes its inputs with
`gen <file> <command...>`, and puts `$tool_missing` in the column of a
reference tool that `have <tool>` does not find.

Every timed command is pinned with `taskset`: to the fastest core by
default, or to the performance cores when the pair sets `bench_pin=set`
because its work runs on many threads ("Pinning" in
`DOCS/benchmarks/README.md`). The rows name the cores.

The `sublime-bench` binary exposes each pair's modes directly:

    bench/target/release/sublime-bench csv-json gen-csv 1000000 data.csv
    bench/target/release/sublime-bench csv-json ours-csv-read data.csv
    taskset -c 2 bench/target/release/sublime-bench startup target/release/sublime tiny.csv /bin/true
    bench/target/release/sublime-bench pages-json gen tests/fixtures/pages/text-styles.pages 5000 big.pages

## Layout

    run.sh            shared timing helpers, binary size, startup
    pairs/<pair>.sh   one script per pair, defines run_pair
    src/main.rs       dispatch only
    src/common.rs     helpers every pair uses
    src/startup.rs    startup above the spawn floor, the two run alternately
    src/pairs/        one module per pair

## Adding a pair

1. `src/pairs/<name>.rs` with a `pub fn run(mode, args)`.
2. A line in `src/pairs/mod.rs` (`pub mod`, `NAMES`, one match arm).
3. `pairs/<name>.sh` defining `run_pair`, making inputs with `gen` and
   printing rows with `row`.
4. `DOCS/benchmarks/<name>.md` following the template in that folder's README.

## When to run

On cause, not on schedule: any commit that changes a converter's hot path,
and every release. Record the result in the pair's document with the commit
hash and machine, ideally on the same machine as the previous entry.
