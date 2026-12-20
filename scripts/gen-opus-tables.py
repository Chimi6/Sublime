#!/usr/bin/env python3
"""Generates src/io/opus/tables.rs: the constant tables of the Opus
decoder (probability models, codebooks, the CELT mode's allocation
caches and window, the SILK resampler's filters).

The tables are part of the specification: RFC 6716 carries them in its
appendix A, as the base64 of an archive, and this script reads them out
of the RFC's own text. Run it from the repository root:

    scripts/gen-opus-tables.py [path/to/rfc6716.txt]

Without a path the RFC is fetched into temp/rfc/. Then `cargo fmt`.
"""

import base64
import io
import os
import re
import sys
import tarfile
import urllib.request

RFC_URL = "https://www.rfc-editor.org/rfc/rfc6716.txt"
OUTPUT = "src/io/opus/tables.rs"

# (file in the archive, C name, Rust name, Rust element type, what it is)
TABLES = [
    ("celt/static_modes_float.h", "window120", "CELT_WINDOW", "f32",
     "The rising half of the CELT window: 120 samples of overlap."),
    ("celt/static_modes_float.h", "logN400", "CELT_LOG_N", "i16",
     "log2 of each band's width, in eighths of a bit."),
    ("celt/static_modes_float.h", "cache_index50", "CELT_CACHE_INDEX", "i16",
     "Where each band's row of `CELT_CACHE_BITS` starts, by frame size and band; -1 for none."),
    ("celt/static_modes_float.h", "cache_bits50", "CELT_CACHE_BITS", "u8",
     "The bits (in eighths, less one) each pulse count costs: a row starts with its length."),
    ("celt/static_modes_float.h", "cache_caps50", "CELT_CACHE_CAPS", "u8",
     "The most bits a band can use, by frame size, channel count and band."),
    ("celt/modes.c", "eband5ms", "CELT_BAND_EDGES", "i16",
     "Where each band starts, in coefficients of the shortest block (2.5 ms, 200 Hz a coefficient)."),
    ("celt/modes.c", "band_allocation", "CELT_BAND_ALLOCATION", "u8",
     "Bits each band gets a sample at eleven quality levels, in 1/32 bit: 11 rows of 21."),
    ("celt/quant_bands.c", "opus_val16 eMeans", "CELT_ENERGY_MEANS", "f32",
     "The mean log2 energy of each band, which the coded energies are relative to."),
    ("celt/rate.c", "LOG2_FRAC_TABLE", "CELT_LOG2_FRAC", "u8",
     "log2 of 1 to 24 in eighths of a bit, rounded up: what the intensity band's index costs."),
    ("celt/quant_bands.c", "e_prob_model", "CELT_ENERGY_MODEL", "u8",
     "The Laplace model of coarse energy: by frame size, then inter or intra, a probability of zero and a decay for each band."),
    ("silk/tables_gain.c", "silk_gain_iCDF", "SILK_GAIN_ICDF", "u8",
     "The high bits of an independent gain, by signal type: three rows of 8."),
    ("silk/tables_gain.c", "silk_delta_gain_iCDF", "SILK_DELTA_GAIN_ICDF", "u8",
     "A gain coded against the one before."),
    ("silk/tables_pitch_lag.c", "silk_pitch_lag_iCDF", "SILK_PITCH_LAG_ICDF", "u8",
     "The high part of an absolute pitch lag."),
    ("silk/tables_pitch_lag.c", "silk_pitch_delta_iCDF", "SILK_PITCH_DELTA_ICDF", "u8",
     "A pitch lag coded against the one before."),
    ("silk/tables_pitch_lag.c", "silk_pitch_contour_iCDF", "SILK_PITCH_CONTOUR_ICDF", "u8",
     "The pitch contour of a 20 ms frame at 12 or 16 kHz."),
    ("silk/tables_pitch_lag.c", "silk_pitch_contour_NB_iCDF", "SILK_PITCH_CONTOUR_NB_ICDF", "u8",
     "The pitch contour of a 20 ms frame at 8 kHz."),
    ("silk/tables_pitch_lag.c", "silk_pitch_contour_10_ms_iCDF", "SILK_PITCH_CONTOUR_10_MS_ICDF", "u8",
     "The pitch contour of a 10 ms frame at 12 or 16 kHz."),
    ("silk/tables_pitch_lag.c", "silk_pitch_contour_10_ms_NB_iCDF", "SILK_PITCH_CONTOUR_10_MS_NB_ICDF", "u8",
     "The pitch contour of a 10 ms frame at 8 kHz."),
    ("silk/pitch_est_tables.c", "silk_CB_lags_stage2_10_ms", "SILK_LAGS_STAGE2_10_MS", "i8",
     "Pitch contours, 10 ms at 8 kHz: 2 subframes by 3 contours."),
    ("silk/pitch_est_tables.c", "silk_CB_lags_stage3_10_ms", "SILK_LAGS_STAGE3_10_MS", "i8",
     "Pitch contours, 10 ms at 12 or 16 kHz: 2 subframes by 12 contours."),
    ("silk/pitch_est_tables.c", "silk_CB_lags_stage2", "SILK_LAGS_STAGE2", "i8",
     "Pitch contours, 20 ms at 8 kHz: 4 subframes by 11 contours."),
    ("silk/pitch_est_tables.c", "silk_CB_lags_stage3", "SILK_LAGS_STAGE3", "i8",
     "Pitch contours, 20 ms at 12 or 16 kHz: 4 subframes by 34 contours."),
    ("silk/table_LSF_cos.c", "silk_LSFCosTab_FIX_Q12", "SILK_LSF_COS", "i16",
     "2 cos(pi x / 128) in Q12, for x of 0 to 128."),
    ("silk/tables_other.c", "silk_stereo_pred_quant_Q13", "SILK_STEREO_PRED_Q13", "i16",
     "The stereo predictor's quantization levels."),
    ("silk/tables_other.c", "silk_stereo_pred_joint_iCDF", "SILK_STEREO_PRED_JOINT_ICDF", "u8",
     "The first stage of both stereo predictors, jointly."),
    ("silk/tables_other.c", "silk_stereo_only_code_mid_iCDF", "SILK_STEREO_ONLY_MID_ICDF", "u8",
     "Whether the side channel is left out."),
    ("silk/tables_other.c", "silk_LBRR_flags_2_iCDF", "SILK_LBRR_FLAGS_2_ICDF", "u8",
     "Which of two frames carry redundancy."),
    ("silk/tables_other.c", "silk_LBRR_flags_3_iCDF", "SILK_LBRR_FLAGS_3_ICDF", "u8",
     "Which of three frames carry redundancy."),
    ("silk/tables_other.c", "silk_lsb_iCDF", "SILK_LSB_ICDF", "u8",
     "A low bit of a large pulse."),
    ("silk/tables_other.c", "silk_LTPscale_iCDF", "SILK_LTP_SCALE_ICDF", "u8",
     "The long-term prediction scaling."),
    ("silk/tables_other.c", "silk_type_offset_VAD_iCDF", "SILK_TYPE_OFFSET_VAD_ICDF", "u8",
     "Signal type and quantization offset of an active frame."),
    ("silk/tables_other.c", "silk_type_offset_no_VAD_iCDF", "SILK_TYPE_OFFSET_NO_VAD_ICDF", "u8",
     "Quantization offset of an inactive frame."),
    ("silk/tables_other.c", "silk_NLSF_interpolation_factor_iCDF", "SILK_NLSF_INTERPOLATION_ICDF", "u8",
     "The interpolation factor of the first half's line spectral frequencies."),
    ("silk/tables_other.c", "silk_LTPScales_table_Q14", "SILK_LTP_SCALES_Q14", "i16",
     "The long-term prediction scalings."),
    ("silk/tables_other.c", "silk_uniform3_iCDF", "SILK_UNIFORM3_ICDF", "u8", "Three equal chances."),
    ("silk/tables_other.c", "silk_uniform4_iCDF", "SILK_UNIFORM4_ICDF", "u8", "Four equal chances."),
    ("silk/tables_other.c", "silk_uniform5_iCDF", "SILK_UNIFORM5_ICDF", "u8", "Five equal chances."),
    ("silk/tables_other.c", "silk_uniform6_iCDF", "SILK_UNIFORM6_ICDF", "u8", "Six equal chances."),
    ("silk/tables_other.c", "silk_uniform8_iCDF", "SILK_UNIFORM8_ICDF", "u8", "Eight equal chances."),
    ("silk/tables_other.c", "silk_NLSF_EXT_iCDF", "SILK_NLSF_EXT_ICDF", "u8",
     "How far a line spectral frequency residual goes past its table."),
    ("silk/tables_NLSF_CB_NB_MB.c", "silk_NLSF_CB1_NB_MB_Q8", "SILK_NLSF_CB1_NB_MB_Q8", "u8",
     "First-stage codebook at 8 and 12 kHz: 32 vectors of 10."),
    ("silk/tables_NLSF_CB_NB_MB.c", "silk_NLSF_CB1_iCDF_NB_MB", "SILK_NLSF_CB1_ICDF_NB_MB", "u8",
     "First-stage index at 8 and 12 kHz: unvoiced, then voiced."),
    ("silk/tables_NLSF_CB_NB_MB.c", "silk_NLSF_CB2_SELECT_NB_MB", "SILK_NLSF_CB2_SELECT_NB_MB", "u8",
     "Which residual model and predictor each coefficient uses, by first-stage index."),
    ("silk/tables_NLSF_CB_NB_MB.c", "silk_NLSF_CB2_iCDF_NB_MB", "SILK_NLSF_CB2_ICDF_NB_MB", "u8",
     "The residual models at 8 and 12 kHz: 8 rows of 9."),
    ("silk/tables_NLSF_CB_NB_MB.c", "silk_NLSF_PRED_NB_MB_Q8", "SILK_NLSF_PRED_NB_MB_Q8", "u8",
     "The backward predictors at 8 and 12 kHz: 2 rows of 9."),
    ("silk/tables_NLSF_CB_NB_MB.c", "silk_NLSF_DELTA_MIN_NB_MB_Q15", "SILK_NLSF_DELTA_MIN_NB_MB_Q15", "i16",
     "The least distance between neighbours at 8 and 12 kHz."),
    ("silk/tables_NLSF_CB_WB.c", "silk_NLSF_CB1_WB_Q8", "SILK_NLSF_CB1_WB_Q8", "u8",
     "First-stage codebook at 16 kHz: 32 vectors of 16."),
    ("silk/tables_NLSF_CB_WB.c", "silk_NLSF_CB1_iCDF_WB", "SILK_NLSF_CB1_ICDF_WB", "u8",
     "First-stage index at 16 kHz: unvoiced, then voiced."),
    ("silk/tables_NLSF_CB_WB.c", "silk_NLSF_CB2_SELECT_WB", "SILK_NLSF_CB2_SELECT_WB", "u8",
     "Which residual model and predictor each coefficient uses, by first-stage index."),
    ("silk/tables_NLSF_CB_WB.c", "silk_NLSF_CB2_iCDF_WB", "SILK_NLSF_CB2_ICDF_WB", "u8",
     "The residual models at 16 kHz: 8 rows of 9."),
    ("silk/tables_NLSF_CB_WB.c", "silk_NLSF_PRED_WB_Q8", "SILK_NLSF_PRED_WB_Q8", "u8",
     "The backward predictors at 16 kHz: 2 rows of 15."),
    ("silk/tables_NLSF_CB_WB.c", "silk_NLSF_DELTA_MIN_WB_Q15", "SILK_NLSF_DELTA_MIN_WB_Q15", "i16",
     "The least distance between neighbours at 16 kHz."),
    ("silk/tables_LTP.c", "silk_LTP_per_index_iCDF", "SILK_LTP_PERIODICITY_ICDF", "u8",
     "Which long-term filter codebook a frame uses."),
    ("silk/tables_LTP.c", "silk_LTP_gain_iCDF_0", "SILK_LTP_GAIN_ICDF_0", "u8", "Filter index in codebook 0."),
    ("silk/tables_LTP.c", "silk_LTP_gain_iCDF_1", "SILK_LTP_GAIN_ICDF_1", "u8", "Filter index in codebook 1."),
    ("silk/tables_LTP.c", "silk_LTP_gain_iCDF_2", "SILK_LTP_GAIN_ICDF_2", "u8", "Filter index in codebook 2."),
    ("silk/tables_LTP.c", "silk_LTP_gain_vq_0", "SILK_LTP_FILTERS_0", "i8", "Codebook 0: 8 filters of 5 taps, Q7."),
    ("silk/tables_LTP.c", "silk_LTP_gain_vq_1", "SILK_LTP_FILTERS_1", "i8", "Codebook 1: 16 filters of 5 taps, Q7."),
    ("silk/tables_LTP.c", "silk_LTP_gain_vq_2", "SILK_LTP_FILTERS_2", "i8", "Codebook 2: 32 filters of 5 taps, Q7."),
    ("silk/tables_pulses_per_block.c", "silk_pulses_per_block_iCDF", "SILK_PULSES_PER_BLOCK_ICDF", "u8",
     "The pulses in a block of 16, by rate level: 10 rows of 18."),
    ("silk/tables_pulses_per_block.c", "silk_rate_levels_iCDF", "SILK_RATE_LEVELS_ICDF", "u8",
     "The rate level, by voicing: 2 rows of 9."),
    ("silk/tables_pulses_per_block.c", "silk_shell_code_table0", "SILK_SHELL_TABLE_0", "u8",
     "How 1 to 16 pulses split between two samples."),
    ("silk/tables_pulses_per_block.c", "silk_shell_code_table1", "SILK_SHELL_TABLE_1", "u8",
     "How pulses split between two pairs."),
    ("silk/tables_pulses_per_block.c", "silk_shell_code_table2", "SILK_SHELL_TABLE_2", "u8",
     "How pulses split between two fours."),
    ("silk/tables_pulses_per_block.c", "silk_shell_code_table3", "SILK_SHELL_TABLE_3", "u8",
     "How pulses split between two eights."),
    ("silk/tables_pulses_per_block.c", "silk_shell_code_table_offsets", "SILK_SHELL_OFFSETS", "u8",
     "Where the split of each pulse count starts in a shell table."),
    ("silk/tables_pulses_per_block.c", "silk_sign_iCDF", "SILK_SIGN_ICDF", "u8",
     "The chance of a negative pulse, by signal and offset type, then by the block's pulse count."),
    ("silk/resampler_rom.c", "silk_resampler_up2_hq_0", "SILK_UP2_HQ_0", "i16",
     "All-pass coefficients of the doubling resampler's even samples."),
    ("silk/resampler_rom.c", "silk_resampler_up2_hq_1", "SILK_UP2_HQ_1", "i16",
     "All-pass coefficients of the doubling resampler's odd samples."),
    ("silk/resampler_rom.c", "silk_resampler_frac_FIR_12", "SILK_FRAC_FIR_12", "i16",
     "The interpolating filter's twelve phases, half of each (the rest is its mirror)."),
]


def reference_files(rfc_text):
    """The files of the archive in the RFC's appendix, by path."""
    lines = [line[6:] for line in rfc_text.splitlines() if line.startswith("   ###")]
    archive = base64.b64decode("".join(lines))
    files = {}
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as tar:
        for member in tar.getmembers():
            if not member.isfile():
                continue
            path = member.name.split("/", 1)[1]
            files[path] = tar.extractfile(member).read().decode("latin-1")
    return files


def values(source, name):
    """The numbers of the C array `name`, flattened."""
    pattern = re.compile(
        r"\b" + re.escape(name).replace("\\ ", r"\s+") + r"\s*(\[[^\]]*\]\s*)+=\s*\{(.*?)\}\s*;",
        re.DOTALL,
    )
    match = pattern.search(source)
    if match is None:
        raise SystemExit(f"no table {name}")
    body = re.sub(r"/\*.*?\*/", "", match.group(2), flags=re.DOTALL)
    body = body.replace("{", "").replace("}", "")
    numbers = []
    for item in body.split(","):
        item = item.strip()
        if not item:
            continue
        if re.fullmatch(r"[-+0-9.eE]+f", item):
            numbers.append(float(item[:-1]))
        elif re.fullmatch(r"[-+0-9 ]+", item):
            numbers.append(eval(item))
        else:
            raise SystemExit(f"{name}: cannot read {item!r}")
    return numbers


def main():
    if len(sys.argv) > 1:
        path = sys.argv[1]
    else:
        path = "temp/rfc/rfc6716.txt"
        if not os.path.exists(path):
            os.makedirs(os.path.dirname(path), exist_ok=True)
            urllib.request.urlretrieve(RFC_URL, path)
    with open(path, encoding="latin-1") as handle:
        files = reference_files(handle.read())
    out = [
        "//! The constant tables of the Opus decoder, as RFC 6716 gives them",
        "//! (appendix A). Generated by `scripts/gen-opus-tables.py`; do not edit.",
        "",
        "// The floats are the reference's own digits, more than an f32 holds.",
        "#![allow(clippy::excessive_precision)]",
        "",
    ]
    for file, name, rust, kind, what in TABLES:
        numbers = values(files[file], name)
        if kind == "f32":
            items = ", ".join(repr(number) for number in numbers)
        else:
            items = ", ".join(str(number) for number in numbers)
        out.append(f"/// {what}")
        out.append(f"pub const {rust}: [{kind}; {len(numbers)}] = [{items}];")
        out.append("")
    with open(OUTPUT, "w", encoding="utf-8") as handle:
        handle.write("\n".join(out))
    print(f"wrote {OUTPUT}: {len(TABLES)} tables")


if __name__ == "__main__":
    main()
