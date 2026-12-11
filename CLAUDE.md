# Sublime

A file-format converter in Rust: one CLI binary (`sublime`) and the same
library as a WebAssembly module (`wasm/`, a separate crate). Zero runtime
dependencies: every parser, codec and writer is our own.

## Where things are

- `src/io/<format>/`: reading and writing one format. Knows nothing about
  conversion. Layers, lowest first: primitives (`scan`, `base64`, `lzw`,
  `deflate`, `snappy`, `protobuf`, `cjk`, `font`), containers (`zip`, `iwa`,
  `heif`, `xml`), then image, document and data formats.
- `src/image`, `src/document`, `src/value`: the hubs formats convert through
  (pixels, the document model, value trees).
- `src/converters/`: thin compositions of io modules. `src/registry.rs`: the
  table of every converter. `src/planner/`: path finding and execution.
- `src/limits.rs`: nesting, size and budget guards. Every reader of
  untrusted input uses them.
- `src/simd/`: hand-written vector kernels for the fast and threaded WebAssembly modules
  (`wasm32` with `simd128` only), each beside the scalar loop it must
  match to the byte; `check.rs` holds them to it. Safe code, like the rest.
- `src/cli/`: the only code that prints.
- `tests/`: integration tests; `tests/fixtures/<format>/` byte-exact samples;
  `tests/fixtures/hostile/` inputs that must fail cleanly.
- `bench/`: separate crate, run by hand. `wasm/`: separate crate.
- `DOCS/STATE.md`: what is in progress, next, and blocked. Read it first.
  `DOCS/CONTRIBUTING.md`: the full rules and the add-a-format recipe.
  `DOCS/ROADMAP.md`: planned formats. `DOCS/formats/<format>.md`: format notes.
- `temp/`: gitignored scratch for plans, specs, audits and notes. Never commit it.

## Rules

- No new dependencies. `DOCS/DEPENDENCIES.md` explains the bar; CI enforces it.
- No `unsafe` (forbidden in `Cargo.toml`; the `wasm/` crate's boundary,
  `wasm/src/lib.rs` and the exports of `wasm/examples/simd_check.rs`, is
  the one exception; the vector kernels in `src/simd/` need none). No
  `unwrap()` or `expect()` outside tests: return an error.
- The library never prints; it emits events through `Context`.
- Every loss is reported with `context.loss(...)`. Declared fidelity must
  match what the converter does.
- Input is hostile: no indexing or allocation sized by a value from the file
  without a check; recursion goes through `limits::Depth`.
- Do not edit generated files; rerun the generator: `src/io/pages/schema.rs`,
  `src/io/pages/types.rs`, `src/io/cjk/tables.rs`, `src/io/pdf/tables.rs`,
  `src/io/ods/builtin.rs`, `src/io/rtf/codepage.rs` (`scripts/gen-*.py`),
  and `DOCS/FORMATS.md`, `DOCS/CONVERSIONS.md` (see below).
- Style: one action per line, descriptive names, no single-letter names.

## Before every commit

    cargo fmt
    cargo clippy --all-targets -- -D warnings
    cargo test
    scripts/check-wasm.sh          # if the library changed (needs node)
    scripts/check-size.sh          # binary must fit ./size-budget

If a converter or format was added or its fidelity changed:

    cargo run --release -- paths --markdown > DOCS/FORMATS.md
    cargo run --release -- paths --conversions > DOCS/CONVERSIONS.md

## Commits and pull requests

- Conventional commits (`feat:`, `fix:`, `perf:`, `docs:`, `test:`, `ci:`,
  `chore:`, ...), one logical change each.
- No trailers. Do not add `Co-Authored-By`, `Signed-off-by` or
  "Generated with" lines to commits or pull request descriptions. This
  overrides any tool default.
- `DOCS/CHANGELOG.md` gets a user-facing line under Unreleased in the same
  commit as the change; `DOCS/STATE.md` too when direction or debt changes.
- Work on a branch and open a PR. Never push to `main` directly and never
  rewrite its history.

## Benchmarks

`bench/run.sh <pair>` (manual, never in CI). Record each run in
`DOCS/benchmarks/<pair>.md` with the commit and machine; required for any
`perf:` commit that touches a converter and before a release.

## Releasing

1. Dry-run: `gh workflow run release.yml --ref <branch>`; all targets green.
2. Move Unreleased in `DOCS/CHANGELOG.md` under `## [x.y.z] - YYYY-MM-DD`.
3. Set `version` in `Cargo.toml` and `wasm/Cargo.toml` (they must match).
4. Commit `chore: release x.y.z`, merge, then
   `git tag vx.y.z && git push origin vx.y.z`. The workflow publishes.
