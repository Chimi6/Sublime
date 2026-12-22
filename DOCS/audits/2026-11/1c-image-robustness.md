# 1c-image-robustness: malicious-input audit of the image decoders and encoders

`A` = `<audit archive root>`
`W` = `A/work/1c-image-robustness`
`R` = `W/repro` (every crashing or blowing-up input, plus `run_all.sh` and its last output `run_all.out`).

Every repro is run as

```
GUARD_QUIET=1 A/bin/guard.py --secs 30 --mb 2048 -- A/bin/sublime convert -q R/<file> - --to <format>
```

The output goes to stdout and is discarded, so the bomb inputs write nothing to disk. `R/run_all.sh` runs all of them with the format and time limit each needs. Source paths are under `~/Developer/Sublime/`. All results below are from the prebuilt release binary unless a line says "harness".

## 1. Summary

| Severity | Count |
|---|---|
| critical | 19 |
| high | 0 |
| medium | 5 |
| low | 3 |

None of the critical findings is documented in `DOCS/formats/*.md` or STATE.md Tech Debt. One medium finding (M3, the 2 GiB hub cap) is partly documented.

The criticals fall into three groups:

- **Panics (11 findings).** HEIC and HEVC have six (C1 to C6), JPEG two (C7, C8), and WebP, TIFF and BMP one each (C10, C12, C14). Every input is under 7 KB except C6 (30 KB).
- **Memory or output blowups (4 findings).** A 16-byte PBM to ICO (C15), a 239-byte progressive JPEG (C9), a 138-byte animated WebP whose output never ends (C11), and a 3.3 MB TIFF (C13).
- **Quadratic or repeated work (4 findings, C16 to C19).** These need 137 KB to 3 MB of input for 20 to 40 seconds, and grow without bound. I rated them critical because they are hangs, but they are the weakest criticals; re-rank them if "small input" should mean kilobytes.

What held up:

- **Random corruption finds almost nothing.** About 690,000 mutated fixtures produced three release-binary crashes: the WebP RIFF size (C10), the JPEG zero-component scan (C8), and the HEIC zero-width crop (C3).
- **The HEVC decoder core is solid.** CABAC, residuals, intra prediction, transforms, deblocking and SAO survived 90,000 structured random bitstreams and about 15,800 complete multi-CTB pictures with random tiles, slices, chroma formats and bit depths. Its two crashes (C4, C5) are in the glue around it.
- **PNG, QOI, TGA, Netpbm and ICO reading had no crash at all.**
- **Every encoder handled every extreme dimension** I gave it.

The weak points are structural checks that mutation rarely reaches: cross-field consistency (crop against size, sampling factors, the scan component list, a grid against its tiles), a missing size guard in `RowSink::start`, and buffers sized from header fields before any data is seen.

### How it was tested

- **Reading.** `heif/*`, `hevc/params.rs`, `hevc/mod.rs`, `hevc/bits.rs` and the JPEG, TIFF, BMP, ICO and WebP container readers were read in full. `hevc/decode.rs`, `cabac.rs`, `webp/lossless.rs` and `png/reader.rs` were read in part.
- **Release-binary fuzz.** 44,650 mutated fixtures through `guard.py` (`W/fuzz.py`).
- **In-process fuzz.** I built a harness (`W/harness`, one build, in `A/target-1c-image-robustness`) that calls `sublime::cli::run` under `catch_unwind` with overflow checks on. It ran:
  - 348,400 decoder mutants to BMP or PNG, plus 12,000 HEIC mutants;
  - 235,700 mutants through decoder-to-writer pairs (every reader into PNG, JPEG, WebP, TIFF, ICO, HEIC, PDF and others);
  - 45,000 mutants of JPEGs carrying Exif, ICC and Adobe segments.
  PNG mutants had their chunk CRCs repaired so the mutation reached the decoder.
- **Structured HEVC generation** (`W/gen_hevc.py`, `W/gen_multi.py`). Random but syntactically valid SPS, PPS and slice headers over random slice data: 90,000 files, about 5% of the single-CTB ones decoding to completion. Then 2,000 multi-CTB configurations with one slice per CTB, each slice's data chosen from byte strings found to end cleanly under that configuration.
- **Hand-built files.** About 3,000 across all formats (`W/craft_heic*.py`, `W/jpg.py`, `W/tif.py`, and inline scripts whose outputs are in `W/tj`, `W/tt`, `W/tp`, `W/tz`, `W/tw`, `W/te`).
- Every harness finding was re-run on the release binary before being counted. Overflow-only panics are listed separately (L1).

## 2. Findings

### Critical

**C1. HEIC: a nested box with a 64-bit size near 2^64 panics**
- where: `src/io/heif/boxes.rs:146` (`at + size > data.len()` wraps), panic at `:151`.
- repro: `R/heic_box_size64_wrap.heic` (2,395 bytes; `pitm` given `size == 1`, `largesize == 2^64 - 1`).
- observed: `panicked at src/io/heif/boxes.rs:151:27` (slice start past end), SIGABRT. Expected: "a box running past its container".
- fix: compare with `size > data.len() - at` (or `checked_add`).
- note: the same box at the top level of a file is caught, but a top-level size of 2^63 or more gives the misleading error L2.

**C2. HEIC: a grid that lists itself as a tile overflows the stack or exhausts threads**
- where: `src/io/heif/mod.rs:206` (`decode_item_in`, the `b"grid"` arm, into `decode_tiles` at `:416`, back into `decode_item_in`). There is no check that a tile is an `hvc1` item or that it has not been visited.
- repro: `R/heic_grid_self_1tile.heic`, `R/heic_grid_self_2tiles.heic` (6,323 bytes each; `mirror0.heic` with its `dimg` targets changed to the grid's own id).
- observed:
  - one tile: `thread 'main' has overflowed its stack`, SIGABRT in 0.06 s;
  - two tiles: each level spawns two threads until spawning fails (`panicked at std/src/thread/scoped.rs:206`), 2 to 4 s, 324 MB.
- fix: require grid tiles to be coded image items (refuse `grid` inside `grid`), or carry a visited set or depth limit.

**C3. HEVC: the conformance window is not checked against the picture size**
- where: `src/io/hevc/params.rs:420` reads the four crop offsets with no bound (the multiply by the chroma unit can also wrap u32). `src/io/heif/mod.rs:132` then uses `saturating_sub`, so the picture becomes 0 wide or 0 high.
- repro and observed: one root cause, several crash sites, all SIGABRT in 0.06 s.

  | Input | To | Result |
  |---|---|---|
  | `R/heic_crop_zero_width_clap.heic` (785 B) | png | `src/io/heif/mod.rs:654:64: min > max` (`clamp(1, 0)`) |
  | `R/heic_crop_left_past_width.heic` (614 B) | png | `src/io/hevc/sample.rs:205:57` (via `copy_band`, `heif/stream.rs:612`) |
  | `R/heic_crop_zero_width.heic` (1,908 B) | jpeg | `src/io/jpeg/writer.rs:1046:20` (index `usize::MAX`) |
  | `R/heic_crop_zero_height.heic` (1,909 B) | tiff | `src/io/tiff.rs:859:64: min > max` |
  | `R/heic_crop_zero_height.heic` | qoi, tga, ppm, pam, ico | exit 0 with a 0-byte output file |
  | either zero-size file | png, bmp, pdf | exit 0 with a file whose header says 0 pixels (ImageMagick: "Invalid IHDR data") |

- reach: the mutation fuzzer hit the `mod.rs:654` panic from `x265-odd-10bit.heic` by itself (`R/heic_fuzz_found_clap_panic.heic`), so ordinary damage reaches it.
- fix: in `Sps::parse`, refuse a window with `left + right >= width` or `top + bottom >= height`, using checked arithmetic.
- also: no writer but HEIC (`heif/write.rs:263`) refuses a 0-pixel image. A guard in each `RowSink::start`, or one in front of them, would have turned all of these into errors. See C11.

**C4. HEVC: a later slice segment that names a different PPS and SPS indexes past the picture**
- where: `src/io/hevc/decode.rs:591` (`self.rs_to_ts[header.address as usize]`). `SliceHeader::parse` checks the address against the SPS of the slice's own PPS (`src/io/hevc/mod.rs:83` looks the pair up per slice), but the decoder was sized from the first segment's SPS.
- repro: `R/hevc_slice_other_sps_address.heic` (3,167 bytes; `x265-tiny` plus an SPS id 1 of 4096x4096, a PPS id 1, and a second slice with address 4095).
- observed: `panicked at src/io/hevc/decode.rs:591:35: index out of bounds: the len is 1 but the index is 4095`.
- fix: refuse a slice segment whose PPS id differs from the first segment's, or re-check `address < ctbs` in `Decoder::slice`. The two wavefront entry points (`decode.rs:723`, `:1084`) take one segment only, so they are not affected.

**C5. HEVC: PCM samples read from a CABAC position past the slice data**
- where: `src/io/hevc/decode.rs:1950` (`&data[cabac.byte_position()..]`). The CABAC reader feeds zeros past the end and keeps counting, so its position can exceed `data.len()`.
- repro: `R/hevc_pcm_past_end.heic` (340 bytes).
- observed: `panicked at src/io/hevc/decode.rs:1950:59: range start index 3 out of range for slice of length 2`. Every batch of the structured fuzz hit it.
- fix: `data.get(position..).ok_or(HevcError::new("PCM samples past the slice data"))?`.

**C6. HEIC: a streamed grid with more tile rows than its canvas needs panics**
- where: `src/io/heif/stream.rs:128` (`grid.height - row * tile_height` underflows when `row * tile_height >= grid.height`); the crash is in `src/io/heif/rgb.rs:374` (`widen`).
- repro: `R/heic_grid_surplus_rows.heic` (29,976 bytes; `apple-photo.heic` with the grid declared 2x2 over a 64x64 canvas of 1024x1024 tiles).
- observed: `panicked at src/io/heif/rgb.rs:374:64`. `Grid::check` only requires the tiles to cover the canvas. Six of my grid edits of this file crashed this way.
- scope: only the streamed path, which needs even tile heights and no alpha. The same edits on `mirror0.heic` (odd tiles, whole-canvas path) are handled.
- fix: in `Grid::of` or `Grid::check`, refuse `(rows - 1) * tile_height >= height` and the same for columns; or make `band_rows` saturate and skip empty bands.

**C7. JPEG: sampling factors that do not divide the maximum panic**
- where: `src/io/jpeg/reader.rs:1203-1204` (`hs = h_max / h`, `vs = v_max / v` truncate), then `Plane::row` at `:412` is asked for a row past the plane.
- repro: `R/jpeg_sampling_v3_v2.jpg` (1,776 bytes; vertical factors 3 and 2).
- observed: `panicked at src/io/jpeg/reader.rs:412:22: range end index 1216 out of range for slice of length 1152`. 42 of 2,048 sampling combinations crashed, on both the baseline and the progressive path.
- docs: `DOCS/formats/jpeg.md:43` claims "sampling factors 1 to 4".
- fix: refuse a frame where `h_max % h != 0` or `v_max % v != 0` (libjpeg does: "fractional sampling not implemented"). Without that, the combinations that do not crash decode to wrong pixels.

**C8. JPEG: the scan header's component list is not validated**
- where: `src/io/jpeg/reader.rs:794` onwards (`Decoder::scan`).
- repro and observed:
  - `R/jpeg_scan_zero_components.jpg` (a scan with `Ns = 0`): `panicked at src/io/jpeg/reader.rs:1390:58: index out of bounds: the len is 0 but the index is 0` (`scan.members[0]`). The mutation fuzzer found this 12 times in 48,000 runs.
  - `R/jpeg_scan_repeats_component.jpg` (three components, the scan lists component 1 three times, the others' quantization table is undefined): `panicked at src/io/jpeg/reader.rs:912:70: checked`. The table checks at `:820` and `:850` only cover the components the scan lists, but the baseline loop at `:911` walks every frame component.
  - `R/jpeg_prog_component_never_scanned.jpg` (a progressive file whose only scan names component 1; the other components' quantization table is undefined): `panicked at src/io/jpeg/reader.rs:1511:66: checked` in `finish_buffered`, which dequantizes every frame component.
- fix: require `1 <= Ns <= 4`, no component listed twice, and for the interleaved baseline path that the scan lists every frame component. Before `finish_buffered`, check that every frame component has its quantization table.

**C9. JPEG: a 239-byte progressive file allocates over 2 GB of coefficients**
- where: `src/io/jpeg/reader.rs:1355` (`vec![0i16; blocks * 64]` per component). The size guard at `:770` is `dimensions_fit(width, height, 3)`, which counts 8-bit output bytes; the coefficients are 16-bit and the planes are padded, so 4:4:4 at 26754x26754 needs about 4.3 GB.
- repro: `R/jpeg_prog_444_26754.jpg`, `R/jpeg_prog_420_26754.jpg` (239 bytes each: headers, one empty DC scan, EOI).
- observed: `status=memcap` at 2,291 MB after 0.41 s (4:4:4) and 2,055 MB after 0.34 s (4:2:0). An empty scan decodes as zeros, so every page is written.
- fix: bound `sum(blocks) * 128` bytes by the hub cap for buffered files, and refuse a buffered file whose scan data ends before any block is coded (see M5).

**C10. WebP: a RIFF size under 4 panics**
- where: `src/io/webp/reader.rs:86-87` (`end = (8 + declared).min(len)`, then `&bytes[12..end]` with `end < 12`).
- repro: `R/webp_riff_size_0.webp` (82 bytes; any fixture with the size field set to 0 to 3).
- observed: `panicked at src/io/webp/reader.rs:87:29: slice index starts at 12 but ends at 8`. This is the most reachable crash of the audit: 81 of 57,600 random mutants hit it, and again from every writer pair.
- fix: `let end = (8 + declared).clamp(12, bytes.len())`, or refuse.

**C11. WebP: an animation's canvas size is never checked (138 bytes, unbounded output)**
- where: `src/io/webp/reader.rs:195` (`sink.start(canvas_width, canvas_height, Rgba)` with both up to 2^24 from `VP8X`).
- repro: `R/webp_anim_canvas_16M.webp` (138 bytes; canvas 16,777,216 square, one 3x2 frame).
- observed: `status=timeout` after 30 s at 263 MB, still writing 64 MB rows. Left alone it would emit 2^48 pixels, to a file that is a full disk. A 46340x46340 canvas completes in 4.6 s and would be an 8.6 GB BMP.
- fix: `Image::dimensions_fit(canvas_width, canvas_height, 4)` before `start`. Better, put that guard (and the zero check of C3) inside the row writers' `start` so no reader can skip it.

**C12. TIFF: a tiled image under 8 bits panics before the "not supported" check**
- where: `src/io/tiff.rs:621` (`&tile[line * chunk_row_bytes..][..size]`, with `size` computed as whole bytes per pixel); the `bits < 8` refusal is three lines later at `:623`.
- repro: `R/tiff_tiled_1bit.tif` (158 bytes; 32x1, 1 bit, two 16x1 tiles).
- observed: `panicked at src/io/tiff.rs:621:63`. Expected: "tiled TIFF under 8 bits is not supported".
- fix: move the `bits < 8` check above the slice (or before the loop).

**C13. TIFF: a strip or tile is decompressed whole, and the size cap counts pixels, not bytes (3.3 MB to over 2 GB)**
- where: `src/io/tiff.rs:341` (`width * height > MAX_PIXELS`, so 2^31 pixels of up to 8 bytes each pass) and `:589` (`decompress(.., chunk_row_bytes * rows)` inflates one chunk into one `Vec`).
- repro: `R/tiff_single_strip_zlib_bomb.tif` (3,261,476 bytes; 46340x46340 RGBA 16-bit, one deflate strip of zeros).
- observed: `status=memcap` at 2,099 MB after 0.33 s. The declared strip is 17 GB; memory grows with the compressed size at about 1000:1.
- fix: bound `chunk_row_bytes * rows` (for example by the hub cap or a few hundred MB) and count bytes in the image check. The same applies to a 1x1 image with a huge declared tile.

**C14. BMP: a 32-bit channel mask of all ones divides by zero**
- where: `src/io/bmp/mod.rs:55` (`(1 << self.bits) - 1` with `bits == 32` wraps to 0 in release; `:49` has the same shift).
- repro: `R/bmp_bitfield_mask_all_ones.bmp` (86 bytes; BI_BITFIELDS, red mask `0xFFFFFFFF`).
- observed: `panicked at src/io/bmp/mod.rs:55:13: attempt to divide by zero`.
- fix: refuse masks wider than 16 bits (or compute in u64); a mask that wide is not a real file.

**C15. Anything to ICO: the downscaler sizes its tables from the header (16 bytes to over 2 GB)**
- where: `src/image/resize.rs:97` (`vec![Vec::new(); source_height]` plus a share list per source row) and `:109` (`shares(source_width, width)`), built in `IcoRows::start` (`src/io/ico.rs:369`) before a row arrives.
- repro: `R/pbm_to_ico_tall.pbm` and `R/pbm_to_ico_wide.pbm` (16 bytes each: `P4\n1 2000000000\n` and its transpose), converted with `--to ico`.
- observed: `status=memcap` at 2,060 MB after 1.1 s. The same files to PNG fail at once with "Netpbm image data cut short". Found by the pnm-to-ico fuzz pair.
- cause: the Netpbm, TGA, QOI and TIFF readers cap `width * height` at 2^31 pixels, so one side can be 2^31.
- fix: compute the vertical shares as rows arrive (they are a function of the row index), and cap a side at something like 2^20 in the ICO writer or in the readers.

**C16. HEIC: `iloc`, `iinf` and `ipma` entries are found by linear search (quadratic)**
- where: `src/io/heif/boxes.rs:539-545` (`item_entry` scans `items` for each entry).
- repro: `R/heic_iloc_100k_items.heic` (1.0 MB, 100,000 `iloc` entries), `R/heic_iloc_300k_items.heic` (3.0 MB).
- observed: 3.9 s (9 s under load) and `status=timeout` after 30 s; the picture itself is 64x64.
- fix: a `HashMap<u32, usize>` index beside `items`, or a cap on the item count.

**C17. TIFF: every repeated tag re-reads its whole value array (quadratic)**
- where: `src/io/tiff.rs:190` (and the other `file.values(entry)?` arms). An IFD may hold 65,535 entries, and nothing stops them all being tag 273 pointing at the same large array.
- repro: `R/tiff_ifd_repeated_big_tag.tif` (1.8 MB: 65,535 entries, each a 250,000-value array at the same offset).
- observed: 40 s, then "TIFF image has no width or height". An 8.8 MB version passed 120 s without finishing.
- fix: refuse a tag that appears twice, and bound an array's count by what the image can use (`strips <= height`, for example).

**C18. JPEG: the number of progressive scans is unbounded (280 KB for 27 s)**
- where: `src/io/jpeg/reader.rs:1350` (`buffered_scan` walks every block for each `SOS`); a scan with no data costs 14 bytes of file.
- repro: `R/jpeg_prog_scan_bomb_4000_20k.jpg` (280,239 bytes; 4000x4000, 20,000 empty DC refinement scans).
- observed: `status=ok` after 27 s. Time is scans times blocks, so the same file at 16000x16000 is about 7 minutes and a 1.4 MB file five times that.
- fix: cap the scan count (libjpeg-turbo's callers use a few hundred), or refuse a scan that codes nothing.

**C19. HEIC: a grid may name one tile 65,536 times, and each reference is decoded again (137 KB for 20 s on every core)**
- where: `src/io/heif/mod.rs:416` (`decode_tiles` decodes `tiles[index]` with no cache), with `Grid::of` (`:261`) allowing 256x256 cells.
- repro: `R/heic_grid_65280_refs_one_tile.heic` (136,887 bytes; a 256x255 grid whose `dimg` lists the same 640x384 item 65,280 times).
- observed: `status=ok` after 20.5 s with all cores busy. Tiles may be larger than the cells they fill, so the cost per reference can be raised far above this.
- fix: refuse a tile much larger than `canvas / columns` by `canvas / rows`, or decode a repeated tile once.

### Medium

**M1. JPEG: a second complete scan in a baseline file starts the output twice**
- where: `src/io/jpeg/reader.rs:575-576` (each interleaved `SOS` calls `scan`, which calls `sink.start` at `:875` and emits every row again).
- repro: `R/jpeg_scan_twice.jpg` (8,143 bytes; a 64x64 fixture with its scan repeated).
- observed: exit 0. The BMP is 24,684 bytes for a header that says 64x64 (ImageMagick: "length and filesize do not match"); TGA and QOI are doubled the same way; PNG and TIFF take the rows silently; HEIC refuses with "a row outside the image".
- expected: an error, or the first image only.
- fix: refuse a second scan once a baseline image has been emitted.

**M2. HEIC: the writer produces pictures its own reader refuses**
- where: `src/io/heif/write.rs:265` allows 16384x16384; `src/io/hevc/decode.rs:467` refuses over 2^27 pixels (about 11585 square).
- repro: `sublime convert R/png_16384_blank.png x.heic` (exit 0, 61 KB; a copy is `R/heic_written_by_sublime_16384.heic`), then `sublime convert x.heic y.png`.
- observed: "HEIF: a picture too large to decode". `DOCS/formats/heic.md:233` documents the writer's limit only.
- fix: one shared limit, or write a grid above the reader's limit.
- not checked: whether other readers open the file. `heif-info` on this machine fails to load (its x265 dylib is missing).

**M3. The 2 GiB hub cap is reachable from files of a few hundred bytes** (partly documented)
- where: `src/image/mod.rs:52` (`MAX_PIXELS = 1 << 31`, applied as bytes by `dimensions_fit`). `DOCS/formats/png.md:41` states the PNG limit as "2^31 pixels". No format doc states what the cap costs in memory.
- observed peaks, all on valid or valid-looking files:

  | Input | Size | Peak |
  |---|---|---|
  | `R/webp_lossless_16384_solid.webp` (`lossless.rs:484` holds the whole ARGB image) | 11 KB | 1,157 MB |
  | `R/heic_grid_32768_cover.heic` (`heif/mod.rs:261` allows 2^30 pixels) | 15 KB | 1,550 MB |
  | `R/jpeg_baseline_orient6_26754.jpg` (`orient.rs:87` holds the image to turn it) | 760 B | over 2,055 MB (memcap, 8 s) |
  | `R/png_interlaced_23170_rgba.png` (`png/reader.rs:545` holds an interlaced image) | 2.1 MB | over 2,054 MB (memcap) |

- why it matters: the browser build cannot allocate this much, and an allocation failure there is the same module-killing abort as a panic.
- fix: a lower default cap (or a per-target one), stated in the docs.

**M4. JPEG to PDF embeds any JPEG without checking it**
- where: `src/io/pdf/writer.rs:896` (`jpeg_info` accepts every SOF marker `C0..CF` and ignores the precision byte; `:264` then writes `/BitsPerComponent 8 /Filter /DCTDecode`).
- repro: `R/jpeg_arithmetic_sof9.jpg`, `R/jpeg_lossless_sof3.jpg`, `R/jpeg_12bit.jpg`, and `R/jpeg_scan_zero_components.jpg` (which crashes our own decoder), each with `--to pdf`.
- observed: exit 0 and a PDF. `/DCTDecode` allows baseline and progressive 8-bit only, so viewers show nothing for these, while the same inputs to PNG are refused with a clear error.
- fix: accept SOF0 to SOF2 with precision 8 and send anything else through the decoder (or refuse it).

**M5. JPEG: scan data that ends early is filled with zeros and reported as success**
- where: `src/io/jpeg/reader.rs:247` (`Bits::fill` feeds zeros after any marker); the end check at `:1005` only counts rows.
- repro: `R/jpeg_baseline_gray_26754.jpg` (388 bytes: the data of a 16x16 picture under a 26754x26754 header, then EOI).
- observed: `status=ok` after 7.7 s; a 716-megapixel gray image with no warning, which is a 2 GB file as BMP.
- note: a file cut with no EOI is refused ("segment length runs past the file"), as `DOCS/formats/jpeg.md:47` says. Only a short scan followed by a marker passes; libjpeg warns "premature end of data segment" there.
- fix: report a loss, or refuse, when a marker is met before the last MCU.

### Low

**L1. Arithmetic that overflows on damaged input (wraps in release, panics with overflow checks)**
- These panic in the harness and so in debug builds and `cargo test`. In the release binary they wrap and end in an ordinary error or garbage pixels.
- sites:
  - `src/io/jpeg/reader.rs:1093-1172` (the IDCT on out-of-range coefficients);
  - `src/io/webp/lossy.rs:479`, `:484`;
  - `src/io/tiff.rs:242` (`1 - head as isize as usize`, correct only by wrapping);
  - `src/io/hevc/params.rs:981` (entry point `+ 1`);
  - `src/io/hevc/decode.rs:1631`, `:1636` (SAO offset scale shift), `:1682`, `:1973` (PCM depth above the bit depth), `:2133`;
  - `src/io/hevc/cabac.rs:362`;
  - `src/io/heif/rgb.rs:328`;
  - `src/io/heif/boxes.rs:146` (this one is C1).
- fix: `wrapping_*` where the wrap is meant; range checks on `log2_sao_offset_scale`, the PCM bit depths and `diff_cu_chroma_qp_offset_depth` in the parameter sets.

**L2. HEIC: a top-level box size of 2^63 or more reports "Invalid argument (os error 22)"**
- where: `src/io/heif/boxes.rs:71` (`read_head` seeks to the wrapped offset).
- repro: `R/heic_top_box_size_2e63.heic` (a `free` box with `largesize = 2^63` after `ftyp`).
- expected: "a box running past its container".

**L3. A panic on a grid tile worker hangs the caller when panics unwind** (harness only)
- where: `src/io/heif/mod.rs:438` onwards (the workers of `decode_tiles`). A worker that panics never updates `progress` or notifies, so the calling thread waits on the condvar for good.
- repro: `R/heic_worker_panic_hang_harness_only.heic` in the harness (an overflow panic of L1 on a worker): no result in 15 s. The release binary aborts on panic and is not affected (25 of 25 runs returned an error in 0.06 s).
- why listed: it matters to anyone using the crate as a library, and to tests.

## 3. Checked and fine

- **HEIF container.**
  - Box sizes 0, 1, under the header, and past the file, at the top level and nested (apart from C1).
  - `iloc` versions 0 to 2, 0, 4 and 8-byte fields, odd field sizes, zero-length ("to the end") extents, 65,535 extents, overlapping extents, base and offset near 2^64, construction methods 1 and 2, duplicate items.
  - `ipma` with 7 and 15-bit indices, indices past `ipco`, index 0, 255 associations, a count of 2^32 - 1.
  - `iinf` versions and item types (`av01`, `jpeg`, `iden`, `iovl`, `mime` are refused by name).
  - `iref` versions, self references, huge counts.
  - `pitm` missing or naming Exif.
  - `hvcC` with no SPS or PPS, empty or 1-byte NAL units, every length size.
  - Item data that is empty, cut, or has zero-length NALs.
  - `ispe` disagreeing with the stream.
  - `clap` with zero denominators, huge and negative values, on four fixtures by four rotations.
  - `irot` and `imir` in combination on grids and alpha files.
  - Alpha items naming themselves, the primary, or a different size and depth.
  - Exif items with bad offsets.
  - `colr` profiles from empty to 17 MB.
  - Seventeen matrix coefficients.
- **HEVC.**
  - VPS ignored; SPS and PPS ids are unbounded but harmless.
  - Chroma formats 0 to 3 and separate planes; bit depths 8 to 16, luma and chroma differing.
  - Block sizes checked; scaling lists including bad prediction references.
  - QP values and offsets up to 2^20 (all clamped before table lookups).
  - Tiles up to 64x64, uniform and not, with zero-width tiles.
  - Wavefront entry points that are wrong, missing, or too many.
  - Dependent slices, slice addresses in any order, slices re-decoding a region.
  - End of slice missing or early.
  - Deblocking and SAO parameters at their extremes; transform skip, transquant bypass, cross-component prediction, and the range extension flags.
  - A complete picture never crashed a filter or the RGB conversion.
- **JPEG.**
  - Huffman tables (over-subscribed, short, 256 symbols, undefined ids).
  - DQT at 8 and 16 bits.
  - Restart intervals of 0, 1 and 65,535 and missing restart markers.
  - Progressive bands and approximation bits out of range.
  - Baseline marked progressive and the reverse.
  - 12-bit, four-component, arithmetic, lossless and hierarchical frames (clean errors).
  - Zero dimensions; 65535x65535 ("image is too large").
  - Two frame headers; a scan before the frame.
  - Exif orientation 1 to 8 in both byte orders with mutated IFDs; multi-part ICC; Adobe segments.
  - The baseline path streams: a 26754x26754 file peaks at 15 MB.
- **PNG.**
  - PngSuite with CRC-repaired mutation (46,800 runs).
  - Chunk lengths up to 2^31, 200,000 empty IDATs, 300,000 unknown chunks, a 20 MB tEXt, missing IEND.
  - Two IHDRs; PLTE missing, late, or repeated; palette indices out of range; tRNS too long or late.
  - APNG `acTL`, `fcTL` and `fdAT` in any order.
  - zlib with a preset dictionary, bad stored-block lengths, small windows, bad filter bytes, short data.
  - 1 GiB of surplus IDAT is refused at once.
  - Adam7 at every color type and depth down to 1x1.
  - The Adler-32 is not verified; this is deliberate (a comment in `reader.rs` says so).
- **WebP.**
  - Chunk sizes past the file and odd padding.
  - VP8L prefix codes, color cache bits 0 and 12 to 15, transforms repeated, back-references outside the image, color-index tables of every packing.
  - VP8 partition sizes and counts; ALPH with all filters.
  - `ANMF` offsets past the canvas and a canvas smaller than the frame.
  - `VP8X` canvas disagreeing with the image.
- **TIFF.**
  - IFD offsets past the file, IFD loops (bounded at 65,536 pages), counts of 2^32 - 1, tag values outside the file.
  - Strip offsets and counts past the file; `RowsPerStrip` 0 and 2^32 - 1; fewer counts than offsets.
  - Tile sizes from 1x1 to 2^32 - 1.
  - LZW, PackBits and deflate that are cut or garbage.
  - Samples per pixel 0 to 65,535; bits 0, 3, 32 and mixed.
  - Palettes short or missing at every depth; the predictor at 8 and 16 bits.
  - Extra samples; CMYK with too few samples.
- **BMP.** Negative and `i32::MIN` heights and widths, zero sizes, header sizes 12 to 1000, palette counts up to 2^32 - 1, palette indices out of range, 16 and 32-bit masks that are zero or scattered, RLE (refused as documented), pixel offsets too small and too large.
- **TGA, QOI, Netpbm, ICO.**
  - Zero and maximum dimensions for every TGA type and both QOI channel counts.
  - Netpbm maxval 0, 65,535 and 65,536; negative and 20-digit numbers; comments everywhere; a megabyte of whitespace.
  - PAM depths 0 to 2^32 - 1, missing and duplicate fields, tuple types that disagree with the depth.
  - ICO entry counts, offsets, embedded PNG and DIB with bad header sizes and palette counts.
- **Encoders.** 93 inputs (1x1 up to 300000x1 and 1x300000, at 16383, 16384, 16385, 65535 and 65536 on a side, gray, gray+alpha, RGB and RGBA at 8 and 16 bits) into 14 output formats. Every over-limit size is refused by name; nothing crashed or ran long. A 16384x16384 image encodes in 393 MB (WebP) and 964 MB (HEIC); PNG, TIFF, JPEG, QOI, TGA, BMP and PDF stream it in under 10 MB.
- **Image to PDF.** Every reader into the PDF writer under mutation (about 22,000 runs), and all 2,100 crafted JPEGs; no crash (but see M4).
- **u32 multiplication.** Sizes are computed in `usize` or `u64` throughout. On this 64-bit build the only wraps I found are those in L1 and C1.

## 4. Not covered

- **The WebAssembly build.** Several `usize` products are safe at 64 bits but would wrap at 32, for example `width * height > 1 << 30` in `heif/mod.rs:261`, `4 + offset` in `heif/mod.rs:852`, and the `width * height * channels` products behind C9, C13 and M3. I did not build or run wasm.
- **A reference decoder for HEIC.** `heif-info` and `heif-convert` do not load here, so M2 is checked against our reader only.
- **The stdin paths** (`convert - ...`). They use different readers for BMP and HEIC; I ran files only.
- **Batch mode and `--jobs`,** and several images merged into one PDF.
- **Line-by-line review** of `hevc/filter.rs`, `hevc/intra.rs`, `hevc/residual.rs`, `hevc/transform.rs`, `webp/lossy.rs`, `deflate/inflate.rs`, `tga.rs`, `qoi.rs` and `netpbm.rs`. They were exercised by fuzzing, not read in full. The encoders were tested for dimensions and odd pixel content only.
- **Outputs past 4 GB.** `bmp/mod.rs:408` writes the file size as `u32`, and a 2^31-pixel RGBA source is 8 GB. I did not write such a file.
- **Cleanup.** A removal command was blocked by the tool's safety check, so nothing was deleted: `W` holds 131 MB (the largest piece is `W/big`, 44 MB) and `A/target-1c-image-robustness` 149 MB. Both can go once the repros are no longer needed; `R` is 12 MB.
