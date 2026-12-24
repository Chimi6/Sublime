//! FLAC's two checksums: CRC-8 (polynomial 0x07) over a frame's header
//! and CRC-16 (polynomial 0x8005) over the whole frame, both starting at
//! zero, most significant bit first.

use crate::io::tables::table;

const fn crc8_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u8;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 0x80 != 0 {
                (value << 1) ^ 0x07
            } else {
                value << 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
}

/// `TABLES[0]` is the table for one byte; `TABLES[n]` carries a byte's
/// effect across `n` more bytes, so sixteen bytes go in one step: only
/// the first two of them wait on the step before.
const fn crc16_tables() -> [[u16; 256]; 16] {
    let mut tables = [[0u16; 256]; 16];
    let mut index = 0;
    while index < 256 {
        let mut value = (index as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 0x8000 != 0 {
                (value << 1) ^ 0x8005
            } else {
                value << 1
            };
            bit += 1;
        }
        tables[0][index] = value;
        index += 1;
    }
    let mut level = 1;
    while level < 16 {
        let mut index = 0;
        while index < 256 {
            let previous = tables[level - 1][index];
            tables[level][index] = (previous << 8) ^ tables[0][(previous >> 8) as usize];
            index += 1;
        }
        level += 1;
    }
    tables
}

static CRC8: [u8; 256] = crc8_table();

table! {
    /// CRC-16's tables, for sixteen bytes a step.
    fn tables() -> [[u16; 256]; 16] = crc16_tables();
}

pub fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for byte in bytes {
        crc = CRC8[usize::from(crc ^ byte)];
    }
    crc
}

/// The CRC-16 of `bytes`, continuing from `crc`.
pub fn crc16_update(mut crc: u16, bytes: &[u8]) -> u16 {
    let tables = tables();
    let mut chunks = bytes.chunks_exact(16);
    for chunk in &mut chunks {
        let Ok(chunk): Result<&[u8; 16], _> = chunk.try_into() else {
            break;
        };
        let at = |table: usize, byte: u8| tables[table][usize::from(byte)];
        crc = at(15, (crc >> 8) as u8 ^ chunk[0])
            ^ at(14, crc as u8 ^ chunk[1])
            ^ at(13, chunk[2])
            ^ at(12, chunk[3])
            ^ at(11, chunk[4])
            ^ at(10, chunk[5])
            ^ at(9, chunk[6])
            ^ at(8, chunk[7])
            ^ at(7, chunk[8])
            ^ at(6, chunk[9])
            ^ at(5, chunk[10])
            ^ at(4, chunk[11])
            ^ at(3, chunk[12])
            ^ at(2, chunk[13])
            ^ at(1, chunk[14])
            ^ at(0, chunk[15]);
    }
    for byte in chunks.remainder() {
        crc = (crc << 8) ^ tables[0][usize::from((crc >> 8) as u8 ^ byte)];
    }
    crc
}

pub fn crc16(bytes: &[u8]) -> u16 {
    crc16_update(0, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slow_crc16(bytes: &[u8]) -> u16 {
        let mut crc = 0u16;
        for byte in bytes {
            crc ^= u16::from(*byte) << 8;
            for _ in 0..8 {
                crc = if crc & 0x8000 != 0 {
                    (crc << 1) ^ 0x8005
                } else {
                    crc << 1
                };
            }
        }
        crc
    }

    #[test]
    fn the_checksums_are_the_standard_ones() {
        // CRC-8 and CRC-16/UMTS (BUYPASS) check values for "123456789".
        assert_eq!(crc8(b"123456789"), 0xF4);
        assert_eq!(crc16(b"123456789"), 0xFEE8);
    }

    #[test]
    fn sixteen_bytes_at_a_time_matches_one_bit_at_a_time() {
        let bytes: Vec<u8> = (0..1000u32)
            .map(|index| ((index * 7919) >> 3) as u8)
            .collect();
        for length in [0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 255, 1000] {
            assert_eq!(crc16(&bytes[..length]), slow_crc16(&bytes[..length]));
        }
        let split = crc16_update(crc16(&bytes[..333]), &bytes[333..]);
        assert_eq!(split, slow_crc16(&bytes));
    }
}
