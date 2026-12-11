//! The fixed tables of Layer III (ISO/IEC 11172-3 annex B and 13818-3),
//! and the layout of a granule's 576 lines into scalefactor bands.

/// Where each scalefactor band of a long block starts, by band table
/// (`Header::band_table`): 22 bands and the end.
pub const LONG_BANDS: [[u16; 23]; 9] = [
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 44, 52, 62, 74, 90, 110, 134, 162, 196, 238, 288, 342,
        418, 576,
    ],
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 42, 50, 60, 72, 88, 106, 128, 156, 190, 230, 276, 330,
        384, 576,
    ],
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 44, 54, 66, 82, 102, 126, 156, 194, 240, 296, 364, 448,
        550, 576,
    ],
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464,
        522, 576,
    ],
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 114, 136, 162, 194, 232, 278, 332, 394, 464,
        540, 576,
    ],
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464,
        522, 576,
    ],
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464,
        522, 576,
    ],
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464,
        522, 576,
    ],
    [
        0, 12, 24, 36, 48, 60, 72, 88, 108, 132, 160, 192, 232, 280, 336, 400, 476, 566, 568, 570,
        572, 574, 576,
    ],
];

/// Where each scalefactor band of one short window starts: 13 bands and
/// the end (192 lines a window).
pub const SHORT_BANDS: [[u16; 14]; 9] = [
    [0, 4, 8, 12, 16, 22, 30, 40, 52, 66, 84, 106, 136, 192],
    [0, 4, 8, 12, 16, 22, 28, 38, 50, 64, 80, 100, 126, 192],
    [0, 4, 8, 12, 16, 22, 30, 42, 58, 78, 104, 138, 180, 192],
    [0, 4, 8, 12, 18, 24, 32, 42, 56, 74, 100, 132, 174, 192],
    [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 136, 180, 192],
    [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 134, 174, 192],
    [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 134, 174, 192],
    [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 134, 174, 192],
    [0, 8, 16, 24, 36, 52, 72, 96, 124, 160, 162, 164, 166, 192],
];

/// What is added to a long block's scalefactors when the granule's
/// preflag is set.
pub const PRETAB: [u8; 22] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0,
];

/// The bits of a scalefactor in the low and the high bands, by MPEG-1's
/// `scalefac_compress`.
pub const SCALEFACTOR_BITS: [[u8; 2]; 16] = [
    [0, 0],
    [0, 1],
    [0, 2],
    [0, 3],
    [3, 0],
    [1, 1],
    [1, 2],
    [1, 3],
    [2, 1],
    [2, 2],
    [2, 3],
    [3, 1],
    [3, 2],
    [3, 3],
    [4, 2],
    [4, 3],
];

/// How many scalefactors each of the four partitions holds, by block
/// kind (long, short, mixed) and, after MPEG-1's row, MPEG-2's six ways
/// of dividing them.
pub const PARTITIONS: [[[u8; 4]; 7]; 3] = [
    [
        [6, 5, 5, 5],
        [6, 5, 5, 5],
        [6, 5, 7, 3],
        [11, 10, 0, 0],
        [7, 7, 7, 0],
        [6, 6, 6, 3],
        [8, 8, 5, 0],
    ],
    [
        [9, 9, 6, 12],
        [9, 9, 9, 9],
        [9, 9, 12, 6],
        [18, 18, 0, 0],
        [12, 12, 12, 0],
        [12, 9, 9, 6],
        [15, 12, 9, 0],
    ],
    [
        [8, 9, 6, 12],
        [6, 9, 9, 9],
        [6, 9, 12, 6],
        [15, 18, 0, 0],
        [6, 15, 12, 0],
        [6, 12, 9, 6],
        [6, 18, 9, 0],
    ],
];

/// The escape bits of each Huffman table.
pub const LINBITS: [u8; 32] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 6, 8, 10, 13, 4, 5, 6, 7, 8, 9, 11,
    13,
];

/// The code and length of each quadruple of small values in table A, by
/// `v * 8 + w * 4 + x * 2 + y`. Table B is four plain bits, inverted.
pub const QUAD_A: [(u8, u8); 16] = [
    (1, 1),
    (5, 4),
    (4, 4),
    (5, 5),
    (6, 4),
    (5, 6),
    (4, 5),
    (4, 6),
    (7, 4),
    (3, 5),
    (6, 5),
    (0, 6),
    (7, 5),
    (2, 6),
    (3, 6),
    (1, 6),
];

/// The most bands a granule's layout has: a short block's 13 bands in
/// each of three windows.
pub const MAX_BANDS: usize = 39;

/// How a granule's 576 lines divide into bands, in the order the
/// bitstream holds them: a long block's 22 bands; a short block's 13
/// bands three times over, window by window within each band; a mixed
/// block's first long bands and then short ones.
#[derive(Clone, Copy)]
pub struct Layout {
    pub widths: [u8; MAX_BANDS],
    pub bands: usize,
    /// The bands at the start that are long.
    pub long_bands: usize,
}

impl Layout {
    pub fn new(table: usize, short: bool, mixed: bool) -> Layout {
        let mut widths = [0u8; MAX_BANDS];
        let mut bands = 0;
        let mut long_bands = 0;
        let long = &LONG_BANDS[table];
        let window = &SHORT_BANDS[table];
        if !short {
            for (width, edges) in widths.iter_mut().zip(long.windows(2)) {
                *width = (edges[1] - edges[0]) as u8;
            }
            return Layout {
                widths,
                bands: 22,
                long_bands: 22,
            };
        }
        let mut first_short = 0;
        if mixed {
            // The long part ends where the fourth short band starts.
            let boundary = window[3] * 3;
            while long[long_bands] < boundary {
                widths[bands] = (long[long_bands + 1] - long[long_bands]) as u8;
                long_bands += 1;
                bands += 1;
            }
            first_short = 3;
        }
        for edges in window[first_short..].windows(2) {
            for _ in 0..3 {
                widths[bands] = (edges[1] - edges[0]) as u8;
                bands += 1;
            }
        }
        Layout {
            widths,
            bands,
            long_bands,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_layout_covers_the_granule() {
        for table in 0..9 {
            for (short, mixed) in [(false, false), (true, false), (true, true)] {
                let layout = Layout::new(table, short, mixed);
                let lines: usize = layout.widths[..layout.bands]
                    .iter()
                    .map(|width| usize::from(*width))
                    .sum();
                assert_eq!(lines, 576, "table {table} short {short} mixed {mixed}");
                assert!(layout.bands <= MAX_BANDS);
            }
        }
        assert_eq!(Layout::new(0, true, true).long_bands, 8);
        assert_eq!(Layout::new(3, true, true).long_bands, 6);
        assert_eq!(Layout::new(8, true, true).long_bands, 6);
    }
}
