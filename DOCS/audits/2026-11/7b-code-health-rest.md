# 7b-code-health-rest: code health of the image codecs, data formats, converters, CLI, wasm, scripts and CI

`A` = `<audit archive root>`
`W` = `A/work/7b-code-health-rest`
`R` = `W/repro` (every repro input, `run_all.sh`, and its last output `run_all.out`).

Source paths are under `~/Developer/Sublime/`. `src/inspect` was not reviewed (the user's work in progress).

Native repros run as `GUARD_QUIET=1 A/bin/guard.py --secs 30 --mb 2048 -- A/bin/sublime convert -q R/<file> - --to <format>`.

Wasm repros run as `cd R/wasm && node wrun.mjs sublime_wasm.wasm ../<file> <from> <to>`. `R/wasm/sublime_wasm.wasm` is the repo's `wasm/` crate at the audited commit, built once with the official stable toolchain (1.100.0) into the audit target directory. `wrun.mjs` uses the repo's own `sublime.js` unchanged.

## 1. Summary

| Severity | Count |
|---|---|
| critical | 3 |
| high | 1 |
| medium | 4 |
| low | 2 |

Ten findings are reproduced bugs. Section 2b is the static inventory the task asked for (root-cause patterns, shared mechanisms, duplicates, dead code, CI gaps); those items are ranked by payoff but are not counted as findings.

The main results:

- **The browser build fails far earlier than the command line, and nothing tests it.** I built the wasm module and ran it under node.
  - The recursion bugs of 1d C5 trap at 3,000 to 8,000 levels (6 to 36 KB of input) instead of 12,000 to 59,000.
  - One trap leaves the module broken for later conversions, and `sublime.js` never reloads it (C1).
  - On 32-bit `usize`, size products wrap, so tiny image headers give traps or corrupt output reported as "converted" (C3).
  - The module reports loss from the plan's static label, not from what happened, so dropped data is reported as "converted" (H1).
- **One new native blowup.** A 69-byte PNG exceeds 2 GB, because the size guard counts output bytes for the whole image and never the row buffers (C2).
- **The non-codec code is disciplined.** The in-scope non-test code holds 36 `unwrap`/`expect`/`panic!` sites in about 54,000 lines, no `unsafe` outside the wasm FFI, and a 60,000-code number-format fuzz found no failure. The health problems are structural: the same checks are written per format and so are missing in some formats.
- **CI gaps.** The declared `rust-version = "1.85"` does not build (M3). No job runs a hostile input, the wasm job runs happy paths only, and the `dev-tools` feature is never compiled.

Top payoff, in order:
1. A checked sink wrapper and one dimension type for images (2b P1). It removes C2, C3, M2 and five of 1c's findings at two call sites.
2. A depth guard and an allocation budget shared with 7a (2b P2, P3).
3. A hostile-input regression corpus run natively and through the wasm module (2b CI1, CI2).
4. Fixing the wasm status and trap handling (C1, H1), about 30 lines.

## 2. Findings

### C1 (critical). Wasm: nesting of 3,000 to 8,000 levels traps the module, and one trap breaks it for later conversions

- **Where:** the recursive readers of 1d C5 and 1d C6 (root cause, already reported); `wasm/sublime.js:56-66` (a trap propagates as an exception and the instance is kept); no stack setting anywhere in `wasm/` (the default 1 MiB shadow stack).
- **Repro:** `cd R/wasm && node depth2.mjs sublime_wasm.wasm` (two minutes; last output in `R/wasm/depth2.out`) and `node leak.mjs sublime_wasm.wasm`.
- **Observed, trap threshold** (four fresh instances per depth; all four agree at every depth):

| Shape | Survives | Traps at | Input at trap | Native threshold (1d) |
|---|---|---|---|---|
| YAML flow `[[[` to JSON | 2,000 | 3,000 | 6 KB | ~11,800 |
| YAML `- - -` to JSON | 3,000 | 4,000 | 8 KB | ~24,300 |
| XML `<a><a>` to JSON | 3,000 | 4,000 | 28 KB | ~16,500 |
| Markdown `> > >` to HTML | 3,000 | 4,000 | 8 KB | 1d C6 |
| JSON `{"a":{` to TOML | 4,000 | 6,000 | 36 KB | not measured |
| TOML `a = [[[` to JSON | 4,000 | 6,000 | 12 KB | ~37,600 |
| TOML dotted key to JSON | 4,000 | 6,000 | 12 KB | ~37,600 |
| JSON `[[[` to YAML or JSONL | 6,000 | 8,000 | 16 KB | ~32,900 / ~59,400 |

- **Observed, after the trap:**
  - Nine shapes trap with V8's `RangeError: Maximum call stack size exceeded`. The YAML flow shape traps with `RuntimeError: memory access out of bounds` (the shadow stack ran out first).
  - The trap leaves the module's stack pointer where it was. `leak.mjs` on one instance: an XML document 1,500 deep converts when fresh; after one deep trap the same document traps; after two, `csv -> json` on `a,b\n1,2\n` traps too. The module stays dead until the page reloads it.
  - After the YAML flow trap the module is dead at once.
- **Expected:** an error such as "nested too deeply", and a module that survives a failed conversion.
- **Not documented:** `wasm/README.md` and STATE.md say nothing of a depth limit or of trap recovery.
- **Fix:**
  - The depth guard of 2b P2, with a limit of a few hundred. Every shape survived 2,000 levels, so 500 leaves a four-fold margin for the worst parser measured.
  - In `sublime.js`, catch the exception in `convert`, drop the instance, re-instantiate from the kept `WebAssembly.Module`, and return `status: "failed"`. Do not call `dealloc` on a trapped instance.
  - A larger shadow stack (`-C link-arg=-zstack-size=...`) does not help the nine shapes that hit the engine's own limit.
- **Caveat:** thresholds are for node 22 (V8). Browsers and worker threads have other stack sizes; I did not measure them.

### C2 (critical). PNG: a 69-byte file allocates over 2 GB (row buffers are outside the size guard)

- **Where:** `src/io/png/reader.rs:758` (`Image::dimensions_fit(width, height, 4)` bounds `width * height * 4` at 2^31) and `:608-615` (`previous` and `current` are each resized to `row_bytes`, which `:59-61` computes with the real bit depth, plus `expanded`).
- **Repro:** `R/png_rgba8_wide.png` (69 bytes; 2^29 by 1, 8-bit RGBA) and `R/png_rgba16_wide.png` (69 bytes; 2^29 by 1, 16-bit RGBA), each `--to bmp`.
- **Observed:** `status=memcap` at 2,124 MB and 2,274 MB after 0.21 s. By the code, the 8-bit file needs two 2 GiB row buffers and the 16-bit file two 4 GiB ones, so the real peak is two to four times the cap the guard is meant to enforce.
- **Expected:** "image dimensions are zero or too large", as a 2^30 by 2 gray file gets.
- **Relation to 1c M3:** 1c reported the 2 GiB cap as reachable (medium, partly documented) with a 2.1 MB interlaced PNG. This is the same weak guard, but from 69 bytes, without interlace, and above the cap itself because 16-bit samples and the second row buffer are not counted.
- **Fix:** bound `row_bytes` (and so a side) separately from the total, counting the real sample size; see 2b P1 for the shared form. `Vec::resize` commits the memory at once; the buffers could also grow as data arrives.

### C3 (critical). Wasm: size products wrap on 32-bit `usize`, giving traps or corrupt output reported as converted

- **Where:** every `width as usize * channels` style product computed without a check. The sites I confirmed:
  - `src/io/qoi.rs:129` (`width as usize * N`);
  - `src/io/netpbm.rs:271` (`layout.width as usize * layout.depth`) and `:329`, `:358`, `:359` (`samples * 2`);
  - `src/io/bmp/mod.rs:152` (`width as usize * bits as usize`);
  - `src/io/png/reader.rs:60`.
  - By reading, the same form is at `src/image/mod.rs:57` (`Image::new`), `src/io/tiff.rs:599`, `src/io/orient.rs:87` and `src/io/ico.rs:145`.
- **Repro and observed** (wasm; `R/run_all.sh` section C3):

| Input | Size | To | Result in wasm | Native result |
|---|---|---|---|---|
| `wasm32_qoi_w2e30_rgba.qoi` (2^30 by 1) | 34 B | png, bmp | `converted`, 69 and 122 bytes: a header for a 2^30-wide image with no pixel data | error "QOI data ends before the last pixel" |
| `wasm32_ppm_w_wraps_to_2.ppm` (1,431,655,766 by 1) | 84 B | png, bmp | `converted-with-loss`, 71 and 58 bytes, same corruption | error "Netpbm image data cut short" |
| `wasm32_pgm16_w2e31.pgm` | 86 B | png / bmp | `converted-with-loss` 69 bytes / trap `unreachable` | error |
| `wasm32_bmp_bitfields_w2e27.bmp` | 130 B | png | trap after growing memory to 1,538 MB | error "failed to fill whole buffer" |
| `png_rgba16_wide.png` | 69 B | bmp, qoi, tiff, ppm | trap `unreachable` | C2 |

- **Expected:** the native error.
- **Why critical:** in the browser a trap is a crash (and see C1 for what follows), and the QOI and PPM cases are silently wrong output with a success status.
- **Relation to 1c:** 1c listed 32-bit wraps as "not covered, inferred from the code". These confirm them.
- **Fix:** compute every row and image size once, in `u64` with `usize::try_from`, in the shared type of 2b P1. The wrapper there also refuses a row whose length is not `width * channels * sample bytes`, which turns the two "converted" cases into errors even if a product is missed.

### H1 (high). Wasm: the status says what the path could lose, not what this conversion lost

- **Where:** `wasm/src/lib.rs:250` (`NullSink` discards every loss and warning event) and `:284-290` (the status and message come from `plan.loss_descriptions()`, the static labels). The command line decides from the collected events (`src/cli/commands/convert.rs:97-102`, from a `CollectingSink`).
- **Repro:** `R/ragged.csv` (`a,b\n1,2,3\n4\n`) to JSON, and `R/plain.yaml` (`a: 1`) to JSON.
- **Observed:**
  - `ragged.csv`: the command line prints `loss: csv-to-json at line 2, column 3: row has 1 more field(s) than the header; extra fields dropped`, a warning for line 3, and exits 2. The module returns `status=converted` with an empty message. The value `3` is gone and the caller is told nothing.
  - `plain.yaml`: the command line exits 0. The module returns `converted-with-loss` with "anchors are expanded, tags outside the core schema are dropped, ..." although nothing was lost.
  - The same applies to every conditional path: an 8-bit PPM is reported as "samples wider than 8 bits ... are scaled".
- **Expected:** the command line's result. `wasm/README.md:38` says the message "says what" was lost.
- **Fix:** run with a `CollectingSink`, return `converted-with-loss` only when its report is not lossless, and put the loss and warning lines in the message and warnings buffers.

### M1 (medium). Wasm: a 54-byte BMP grows the module's memory by 1.1 GB for good

- **Where:** `src/io/bmp/mod.rs:303-305` (`vec![0u8; row_bytes * height]` before any pixel byte is read; the stream reader is the one the module uses, `wasm/src/lib.rs:256`). The same allocate-then-read order is at `src/io/tga.rs:155` (bounded at 262 KB) and in `Collect::start` (`src/io/png/reader.rs:122-127`, which allocates a zeroed image only to clear it).
- **Repro:** `R/bmp_54_bytes_declares_1200MB.bmp` (a header for 20000 by 20000, no pixel data), `bmp -> png` in wasm.
- **Observed:** `status=failed`, "failed to fill whole buffer", and `memory.buffer.byteLength` is 1,147 MB afterwards. Linear memory never shrinks, so the tab keeps it. Natively the allocation is lazy and costs nothing.
- **Expected:** an error before allocating, since the whole input is already in memory and is 54 bytes long.
- **Fix:** read a bottom-up stream in bounded pieces (or `try_reserve` as bytes arrive), and check the declared size against the bytes available when the input length is known. The budget of 2b P3 covers it.

### M2 (medium). BMP writer: an image over 4 GiB is written with a truncated size in its header, exit 0

- **Where:** `src/io/bmp/mod.rs:408` (`file_size as u32`) and `:418` (`pixel_bytes as u32`); `BmpRows::start` at `:505-513` checks nothing (`-(height as i32)` also wraps for a height of 2^31).
- **Repro:** `R/qoi_40000_solid.qoi` (25.8 MB; 40000 by 40000, a valid picture), `--to bmp`, with `R/count.py` reading stdout.
- **Observed:** exit 0, 4,800,000,054 bytes written, header `bfSize=505032758`, `biSizeImage=505032704`. No warning.
- **Expected:** a refusal by name, as the other writers give ("TGA holds at most 65535 pixels on a side").
- **Not documented:** `DOCS/formats/bmp.md` gives no size limit. 1c listed this as not covered.
- **Also, by reading only:** the TIFF writer holds every compressed strip until `finish` (`src/io/tiff.rs:727-737`) and writes offsets with `as u32` (`:798`), so a file over 4 GiB would wrap the same way. I could not build an input under 50 MB that compresses to over 4 GiB, so this is not confirmed.
- **Fix:** refuse in `BmpRows::start` when the file would pass `u32::MAX` (and in `TiffRows::finish` when an offset would).

### M3 (medium). `rust-version = "1.85"` is false: the crate does not build before 1.88

- **Where:** `Cargo.toml:5`, `wasm/Cargo.toml:5`. CI only uses `dtolnay/rust-toolchain@stable` (`.github/workflows/ci.yml:18`, `:37`).
- **Repro:** `cargo check --locked` with the official 1.85.0 toolchain (run once, in the audit target directory).
- **Observed:** 140 errors: 138 `let` chains (`src/cli/commands/convert.rs:230`, `src/converters/input.rs:43`, and 136 more; stable from 1.88) and 2 trait upcasting coercions (stable from 1.86).
- **Expected:** a build, or a `rust-version` that is true. Cargo uses the field to tell users of an older toolchain what to install.
- **Fix:** set `rust-version = "1.88"` in both manifests and add a CI job that runs `cargo check` on that exact version.

### M4 (medium). Batch mode follows directory symlinks, so a link to a parent converts every file about 33 times

- **Where:** `src/cli/commands/batch.rs:545` (`collect_directory`) and `:622`, `:638`, `:659` (`walk_glob`): `path.is_dir()` follows links, and nothing remembers a visited directory.
- **Repro:** `R/run_all.sh` section M4: a directory with `a.csv` and `sub/loop -> ..`, then `sublime convert -r tree --to json --out-dir out`.
- **Observed:** `done: 33 converted, 1 skipped`: one input, 33 outputs, the deepest under `out/sub/loop/sub/loop/...` 32 levels down. The walk stops only when the OS refuses the path. In a tree with four files I saw 131 conversions and one failure.
- **Expected:** each file once.
- **Fix:** do not descend into a symlinked directory (`symlink_metadata`), or keep the set of canonical directories visited.

### L1 (low). Error messages: inconsistent naming and no context

Reproduced with each fixture cut to half its size and to 20 bytes (`sublime convert -q half.<ext> - --to png`):

| Format | Message |
|---|---|
| PNG | `chunk cut short` |
| JPEG | `file cut short before the end marker` |
| WebP | `chunk runs past the file` |
| BMP | `failed to fill whole buffer` (a raw `io::Error`; `src/io/bmp/mod.rs:305`, `:339`, `:357`, `:363`, `:385`) |
| TIFF, TGA, QOI, Netpbm | `TIFF cut short`, `TGA data cut short`, `QOI data ends before the last pixel`, `Netpbm image data cut short` |
| HEIC | `HEIF: an item past the file's end` (a prefix with a colon) |
| ICO | `icon entry lies outside the file` |
| XLSX | `not a workbook package: NotZip` (`src/io/xlsx/reader.rs:29` prints the error with `{error:?}`) |
| ODS | `not a spreadsheet package: not a ZIP archive` |
| Numbers | `not a ZIP archive` |

- Four image formats name the format, four do not, one uses a prefix, and BMP leaks the standard library's text.
- No message names the input file or the converter, although loss lines name the converter. In a pipeline (`cat x | sublime convert - ...`) the reader of the message has nothing to go on.
- TGA, QOI and Netpbm errors are built as `RowsError::Png(PngError(..))` (`src/io/tga.rs:29`, `src/io/qoi.rs:34`, `src/io/netpbm.rs:46`), so the type says PNG for every format.
- HEIC errors are sorted into "unsupported" or "malformed" by searching the message for `"not supported"` or `"only"` (`src/converters/image.rs:262`, and `:414`, `:437` for other readers). A reworded message changes the exit path silently.
- **Fix:** one image error type with a kind (`Malformed`, `Unsupported`, `TooLarge`) and the format name added once where the reader is called (`src/converters/image.rs:203`); print ZIP errors with `Display`.

### L2 (low). Batch collision check: the advice is wrong when `--out-dir` was given, and the check is quadratic

- **Where:** `src/cli/commands/batch.rs:515-525`.
- **Repro:** `sublime convert tree/a.csv tree/sub/a.csv --to json --out-dir out`.
- **Observed:** `two inputs would both write 'out/a.json'; give --out-dir or convert them separately`. `--out-dir` was given.
- **Also, by reading:** `seen.contains(..)` on a `Vec<&Path>` compares every job with every earlier one. I did not time it; use a `HashSet`.
- **Also seen:** a file name containing a line break is printed raw in the `file:` progress lines, so one name reads as two lines.

## 2b. Static inventory and proposals, by payoff

These are not counted as findings. Each cites what I read; where I confirmed something by running it, it is in section 2.

### P1. Images: one dimension type and one checked sink (highest payoff)

**Pattern.** Each reader validates the header its own way, and each writer trusts whatever `start` is given.

- The cap means different things. `MAX_PIXELS` (`src/image/mod.rs:52`) is used as bytes of 8-bit output in PNG, BMP and JPEG (`dimensions_fit`, `png/reader.rs:758`, `bmp/mod.rs:101`, `jpeg/reader.rs:770`) and as a pixel count in Netpbm, QOI, TGA and TIFF (`netpbm.rs:196`, `qoi.rs:97`, `tga.rs:138`, `tiff.rs:341`). WebP animation and HEIC grids have their own or none (1c C11, M3).
- No reader bounds a single side or a row buffer (C2, 1c C15).
- No product is checked for `usize` (C3).
- No writer but HEIC refuses zero pixels, a second `start`, a short row, or too many rows (1c C3, C11, M1; M2 here).

**Mechanism.**
- In `src/image/mod.rs`, a `Dimensions { width, height, color, deep }` built by one `Dimensions::new(..) -> Result<_, ImageError>`. It refuses zero, a side over a stated limit, and totals over the budget, counting real sample bytes. It exposes `row_bytes()` and `total_bytes()` as checked `usize`. Readers stop multiplying by hand.
- A `Checked<'a>` wrapper around `&mut dyn RowSink`, created in the two places every reader's sink comes from: `read_rows` (`src/converters/image.rs:203`) and `decode_image` (`:671`). In `start` it builds the `Dimensions` and refuses a second call. In `row` it checks the length and counts rows. At the end it requires `height` rows.
- Move `RowSink`, `RowsError` and `Collect` from `src/io/png/reader.rs:73-150` to `src/image`. Every format imports them from the PNG reader today, and the trait's doc still says "when a PNG is read".

**What it removes.** C2, C3, M2's missing check, and 1c C3 (zero-size outputs), C11 (unchecked canvas), C15 (side cap), M1 (double start) and the 0-byte outputs, without touching the codecs' inner loops.

### P2. Depth guard (shared with 7a)

**Pattern.** Unbounded recursion: 1d C5 (about 15 functions in JSON, YAML, TOML, XML), 1d C6 and C2, 1b C2 to C5, 1c C2 (HEIC grid in grid). C1 above shows the limit is four to eight times lower in the browser.

**Mechanism.** One small type in a new `src/limits.rs`:

```rust
pub struct Depth(u32);
impl Depth {
    pub fn enter(&mut self) -> Result<(), TooDeep>;  // fails past MAX_NESTING
    pub fn leave(&mut self);
}
```

- A field on each recursive parser (`json/value.rs`, `json/copy.rs`, `yaml/reader.rs`, `toml/reader.rs`, `xml/tree.rs`, and 7a's readers), entered where a container opens.
- One constant, a few hundred, chosen from the wasm table in C1 and whatever 7a measures for the document readers.
- The tree writers (`json/from_tree.rs:57`, `yaml/writer.rs:27`, `toml/writer.rs:17`, `xml/writer.rs:74`) need no guard once every reader into `Tree` is bounded. `TreeSink` (`src/value/tree.rs:304`) already has the open-container stack, so `begin_table` and `begin_array` can enforce the same limit for sink-driven readers at no cost.

### P3. Allocation budget (shared with 7a)

**Pattern.** A count read from the file is used as a size: 1b C6 to C14, C17, C19; 1c C9, C13; 1d C1, C3, C4, C7; C2 and M1 here.

**Mechanism.** In `src/limits.rs`, a `Budget { left: u64 }` with `take(bytes) -> Result<(), OverBudget>`, carried in `Context` (`src/event/mod.rs`) so every converter reaches it, seeded from the input size times a factor with a floor, and overridable by an option. Two helpers do most of the work:
- `budget.vec::<T>(count)`, which charges the budget and uses `Vec::try_reserve_exact`, so a refused allocation is an error. In wasm a failed allocation is a trap, so this matters there most.
- A node budget inside `Tree::push` and `Tree::copy_subtree` (`src/value/tree.rs:117`, `:219`). That is the one place YAML aliases and merges expand (1d C3), so no YAML code needs to count.

**Also for the same file.** `Tree` stores spans and node ids as `u32` with unchecked casts (`src/value/tree.rs:107-113`, `:118`). Past 4 GiB of text they wrap silently. Not reachable under 50 MB; the budget makes it unreachable by construction.

### CI gaps

- **CI1. No job runs a hostile input.** The earlier audits left about 150 repro files, most under 10 KB. Proposal, with no dependency:
  - `tests/fixtures/hostile/<format>/<name>.<ext>` for the small ones, each with a one-line `<name>.expect` (`error`, or `ok`).
  - `tests/hostile.rs` walks the directory and runs each through the built binary (`env!("CARGO_BIN_EXE_sublime")`) with a time limit. A subprocess is needed because a stack overflow cannot be caught in-process. It asserts an exit code of 0, 1 or 2 and never a signal.
  - Inputs over about 100 KB (the TIFF bomb, the deep-nesting files, the scan bombs) are produced by small Rust generator functions in the test, not committed.
  - For the memory cases, on Linux only, run through `sh -c 'ulimit -v 2097152; exec ...'`.
  - `cargo test` builds with overflow checks, so the same corpus also catches the wrap-only sites of 1c L1.
- **CI2. The wasm job runs happy paths only** (`wasm/smoke.mjs`). Add `wasm/hostile.mjs`, which pushes the same fixture directory through the module under node (already in the job) and fails on any thrown `RuntimeError` or `RangeError`. This is the only place the 1 MiB stack and 32-bit `usize` get exercised; C1 and C3 would have been caught.
- **CI3. No minimum-version job** (M3).
- **CI4. The `dev-tools` feature is never compiled** (`Cargo.toml:16`, `src/lib.rs:13`, `src/cli/commands/inspect.rs:10`). `clippy --all-targets` runs without it, so `src/inspect` can stop building unnoticed. Add `cargo clippy --all-targets --features dev-tools`.
- **CI5. Tests run in debug only.** What ships is `--release` with `panic = "abort"` and wrapping arithmetic. One `cargo test --release` leg on Linux would test the shipped behaviour.
- **CI6. Release binaries are never run.** `release.yml` builds five targets and publishes them without executing one; it also does not depend on the test workflow. `sublime formats` plus one conversion on the three targets the runners can execute is a few seconds.
- **CI7. Size is checked on Linux only** (`scripts/check-size.sh` has an `.exe` branch nothing reaches). The user's notes say macOS and Linux sizes differ by about 0.9 MB, so this is a choice, not a bug; noted for completeness.
- **CI8. Actions are pinned by tag** (`@v4`, `@v2`, `@stable`), not by commit. With `-D warnings` and clippy on `stable`, a new Rust release can fail CI on an unchanged tree.
- **CI9. `scripts/check-deps.sh` covers the main crate only.** `wasm/` could gain a dependency without the ledger noticing.

### Duplicated helpers (keep the first named)

| Helper | Copies | Keep |
|---|---|---|
| `fail` (build a `RowsError::Png` from a string) | `tga.rs:29`, `qoi.rs:34`, `netpbm.rs:46` identical; nine more variants across jpeg, webp, pdf, font | one constructor on the shared image error (L1) |
| Buffered `Source { reader, buffer, at, end }` with `fill` | `tga.rs:33-71`, `netpbm.rs:51-96`; `qoi.rs:51-72` (`Pieces`) is a third form | one in `src/io/scan.rs` |
| `u16_at`, `u32_at` | `bmp/mod.rs:22-28`, `ico.rs:40-46` identical; `font/mod.rs:32`, `jpeg/reader.rs:501` variants | `src/io/scan.rs` |
| `paeth` | `png/reader.rs:908`, `png/writer.rs:394` identical | `png/mod.rs` |
| `descale` | `jpeg/reader.rs:1068`, `jpeg/writer.rs:794` identical | `jpeg/mod.rs` |
| `attribute` (find an XML attribute) | `ods/reader.rs:1184`, `xlsx/reader.rs:351`, `docx/reader.rs:3784`, `html/reader.rs:1254`, `odt/styles.rs:19` | `xml/reader.rs:45` |
| `read_text` (ZIP part to string) | `xlsx/reader.rs:344`, `docx/reader.rs:151` identical; both carry 1b C17 | a method on `ZipArchive`, fixed once |
| `unicode_escape`, `peek`, `peek_at` | `toml/reader.rs:747`, `:130`, `:134` and `yaml/reader.rs:1261`, `:176`, `:180` identical | `src/value/mod.rs`, next to `push_double_quoted` |
| `fill`, `peek_byte`, `bytes_consumed` (chunked reader core) | `csv/reader.rs:286`, `:313`, `:119` and `json/tokenizer.rs:364`, `:404`, `:115` identical | `src/io/scan.rs` |
| `unexpected` (token error) | `json/copy.rs:68`, `json/value.rs:117`, `markdown/events_json.rs:622` | `json/tokenizer.rs:195` |
| Style-key mapping for Numbers | `converters/to_numbers.rs:204-240` (`workbook_table`) and `converters/ods.rs:309-345` (`numbers_table`), the same loop over two sources; the first is 1b C11 | one function taking a format lookup |
| `merge`, workbook part buffering | `xlsx/writer.rs:117`, `ods/writer.rs:100` identical | leave; small |
| Magic-byte sniffing | `converters/image.rs:671-699` re-implements what `format::detect` and `format/formats.rs` magics do | `format::detect` |
| `malformed` | `converters/epub.rs:87`, `converters/n64.rs:114` identical | `converters/errors.rs` |

`with_effort` has seven identical four-line copies; a trait would cost more than it saves. Leave it.

### Dead and test-only code

`git grep` over `src`, `tests`, `bench` and `wasm` found no `pub` item in scope with no reference at all. These are public but used only by tests:

- Whole-image entry points kept beside the row readers: `read_bmp` (`bmp/mod.rs:247`), `write_bmp` (`:535`), `read_ico` (`ico.rs:247`), `write_ico` (`:394`), `read_netpbm` (`netpbm.rs:394`), `write_netpbm` (`:545`), `write_qoi` (`qoi.rs:384`), `read_tga` (`tga.rs:464`), `write_tga` (`:581`), `read_tiff` (`tiff.rs:671`), `write_tiff` (`:910`).
- `decode_primary_by_bands` (`heif/mod.rs:116`), `decode_planes` (`:524`), `read_heif_rows_whole` (`:867`), `decode_picture` (`hevc/mod.rs:52`), `encode_keeping` (`hevc/encode/mod.rs:252`).

They are harmless, but `read_bmp` is a second decode path (`bmp/mod.rs:247-265`) that only tests exercise, so a bug there or a fix missed there is invisible. Mark them `#[cfg(test)]` or `pub(crate)`, or make the tests use the row readers.

Other items:
- `read_image` (`converters/image.rs:191-199`) only forwards to `read_rows`. Make `read_rows` public and delete it.
- `pair()` (`converters/image.rs:662-667`) panics on an unknown id and is called only from `bench/`.
- `"a converter thread panicked"` (`planner/chain.rs:50-56`) cannot be reached in a release build (`panic = "abort"`). It is reachable in tests; keep it, but the comment should say so.

### `#[allow]` attributes

- `src/converters/hub.rs:183` `#[allow(dead_code)] const NOTE_HALVES` exists only to silence two unused constants (`YAML_READ`, `TOML_WRITE`, `:160`, `:162`). The notes they were meant to build are written out by hand at `:180` and `:210`, and again in `converters/yaml_to_json.rs:18`. The texts have already drifted: `YAML_READ` ends "a multi-document stream becomes an array" and the hand-written ones do not. Compose the notes with `concat!` or delete the constants and the allow.
- `clippy::too_many_arguments`: 21 sites in scope, 17 of them in `hevc` (`decode.rs` 8, `encode/search.rs` 6). None hides a bug. `decode.rs:1648`, `:1737`, `:2029`, `:2105`, `:2235`, `:2362` pass the same seven or eight values down the coding-tree; one context struct would remove six allows. Low priority.
- `src/converters/input.rs:205` `needless_match` is justified by its comment.
- No allow in scope silences a correctness lint.

### Long functions

26 functions in scope are over 150 lines. Most are codec kernels that follow a specification's syntax and read better whole (`hevc/encode/rdoq.rs:257` `quantize`, 315 lines; `hevc/residual.rs:147`, 250; `webp/lossy.rs:622`, 198). The ones worth splitting are the ones that mix validation with work, because that is where the missed checks were:

- `src/io/jpeg/reader.rs:786` `scan` (224 lines): header parsing, table checks, sink start and the MCU loop in one body. 1c C8's three panics are checks this function does for some components and not others. Split the header validation out so it returns a checked `Scan`.
- `src/io/heif/mod.rs:893` `read_meta_rows` (205) and `src/io/heif/boxes.rs:354` `read_meta` (184).
- `src/io/hevc/decode.rs:1074` `stream_in_rows` (273): thread orchestration and decoding interleaved; 1c L3's hang is in this style of code.
- `src/io/ods/numfmt.rs:417` `excel_section` (251) and `:1090` `read_style` (212): long but flat `match` bodies, and the fuzz found nothing. Leave them.
- `src/converters/ods.rs:432` `convert` (158) and `src/cli/commands/batch.rs:46` `run` (158): readable; leave.

### Stale comments

- `src/image/mod.rs:1-2`: "Eight bits per channel". Rows are 16-bit when a sink accepts them (`RowSink::accept_deep`).
- `src/image/mod.rs:50-52`: `MAX_PIXELS` is "the largest image the hub will hold", but it is applied as bytes in three readers and as pixels in four (P1).
- `src/io/png/reader.rs:70-72`: `RowSink` is described as "where rows go when a PNG is read". Twelve formats use it.
- `src/converters/image.rs:668-670`: the format list in `decode_image`'s doc is right today, but it duplicates the code below it and the `ftyp` brand list in `format/formats.rs:80`.
- `src/converters/hub.rs:182`: "`YAML_READ` and `TOML_WRITE` are the halves the notes above are made of". They are not used to make them.
- `wasm/src/lib.rs:11-13`: "2 converted with loss (the message says what)". The message is the path's label (H1).

### Input-reachable failure points, static inventory

- **`unwrap`, `expect`, `panic!` in scope, outside tests: 36.**
  - `src/io/jpeg/reader.rs` holds nine (`:912-918`, `:1426-1458`, `:1511`), eight of them `expect("checked")`. Two are the panics of 1c C8 (`:912`, `:1511`). The other seven rely on the same incomplete scan validation, so the fix for C8 must cover them.
  - `src/io/hevc/encode/*` holds 13. The encoder's only input is pixel rows, and 1c's encoder sweep did not reach them.
  - `src/io/hevc/decode.rs:1285`, `src/io/heif/boxes.rs:547`, `src/io/n64.rs:76`, `src/io/webp/lossy.rs:963`, `src/io/deflate/compress.rs:424`: each is preceded by the insert, push or length check it relies on.
- **Indexing and slicing in the data and CLI code: 218 sites read.** Every one I followed is behind a length check or a parser invariant (TOML dates `toml/reader.rs:840-915`, the glob matcher `batch.rs:666-690`, the delimiter sniffer `csv/mod.rs:20-58`, the XLSX cell reference `xlsx/reader.rs:326-332`, ODS style parents with a 32-step cap `ods/reader.rs:419-431`).
- **Arithmetic.** The wrap-only sites are 1c L1. I add: `src/io/ods/numfmt.rs:1853-1862` (`exponent += interval`, and `exponent.abs()` further down, for an infinite value in a scientific format) wraps in release and panics with overflow checks; the fuzz below hit it without a release failure.
- **Performance by reading, not timed:** `closest_fraction` (`numfmt.rs:1929`) loops up to 10,000 times per cell for a `?/??????` format; `style_at` (`ods/reader.rs:974`) scans the column list per cell.

### `unsafe`

- The main crate forbids it (`Cargo.toml:31`, `unsafe_code = "forbid"`). `git grep unsafe` finds none in `src/`.
- `wasm/src/lib.rs` has it in four functions (`dealloc`, `convert`, `convert_with`, and the `#[unsafe(no_mangle)]` exports), as its header says. The contracts are documented and `sublime.js` upholds them.
- Two notes:
  - `alloc(len)` (`:55`) aborts on a failed or oversized request. It could return null and let the host report it.
  - After a trap, `sublime.js:59-64` still calls `dealloc` four times on the broken instance (C1).

## 3. Checked and fine

- **Number formats (the gap 1b named).** 60,000 random Excel format codes built from about 90 tokens (digit placeholders, date and time letters, conditions, colours, locales, quotes, escapes, fills, fractions with huge denominators, 300-character runs, non-ASCII and combining characters) over 32 values including `1e308`, `1e-320`, `1e999`, `NaN`, `-0`, serials at the date limits. Each workbook went xlsx to csv, ods and numbers, then the written ODS to csv, xlsx, numbers and json, and the written Numbers to csv: 320 conversions, no crash, hang or memory growth (`R/fmtfuzz.py`).
- **TGA, QOI and Netpbm readers, read in full** (1c fuzzed them but did not read them): colour-map bounds, RLE packets that cross rows in both the streaming and the held path, the bottom-up row index, PAM header parsing, maxval scaling. No fault on 64-bit.
- **BMP reader, read in full,** including the stream path that only stdin and wasm use.
- **Option extremes.** `--sheet 99999999999999999999`, `--sheet 0`, `--page 4294967295`, `--page 4294967296`, `--jobs 0`, `--jobs 100000` with three files: clean errors or correct runs.
- **Batch.** Colliding outputs are refused before anything is written; a symlink to a file is converted once; a name with a line break converts.
- **Planner.** `chain.rs` reports the first real error over the broken-pipe errors it causes downstream; `execute_parts` handles a splitter at any hop.
- **Multi-hop in wasm** (`execute_in_memory`) runs the smoke test's two-hop path.
- **Scripts.** `check-wasm.sh`, `check-size.sh`, `check-versions.sh`, `check-formats-doc.sh`, `check-deps.sh`, `changelog-section.sh` read in full: all use `set -euo pipefail` and do what their comments say.
- **Truncated inputs.** Twelve binary formats cut to half and to 20 bytes, and five text formats cut mid-value: all clean errors, no partial output file left (to stdout the bytes already written remain, with exit 1).

## 4. Not covered

- **Browsers.** The wasm results are from node 22 only. Stack limits in Chrome, Firefox and Safari, and in workers, were not measured.
- **Wasm against the earlier repro sets.** I ran my own inputs and the nesting shapes; I did not push 1a to 1d's 150 files through the module. CI2 would do that.
- **Document-side wasm thresholds** beyond one Markdown shape (7a's scope).
- **`src/inspect`** (left alone as instructed).
- **The codec kernels line by line:** `hevc/filter.rs`, `intra.rs`, `residual.rs`, `transform.rs`, `encode/*`, `webp/lossy.rs`, `webp/lossless.rs`, `deflate/*`. I inventoried their panic and allocation sites but did not read the arithmetic.
- **`yaml/reader.rs` and `toml/reader.rs` in full.** I followed the index sites and the recursion, not every production.
- **TIFF over 4 GiB** (M2's second half) and **`Tree` past 4 GiB of text**: by reading only.
- **Timing** of the quadratic collision check and the per-cell fraction search.
- **Windows.** Path handling in `expand_glob` (drive letters, backslashes) was read, not run.
- **`bench/` and the `scripts/*-check` harnesses** beyond a listing; they need reference tools and corpora outside the repo.
- **Cleanup.** The scratch toolchains (975 MB) and the audit target directory (132 MB) are deleted. `W` holds 31 MB, of which `R/qoi_40000_solid.qoi` is 25.8 MB and the wasm module 3 MB.
