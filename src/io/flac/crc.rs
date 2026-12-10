//! FLAC's two checksums: CRC-8 (polynomial 0x07) over a frame's header
//! and CRC-16 (polynomial 0x8005) over the whole frame, both starting at
//! zero, most significant bit first.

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
/// effect across `n` more bytes, so eight bytes go in one step.
const fn crc16_tables() -> [[u16; 256]; 8] {
    let mut tables = [[0u16; 256]; 8];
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
    while level < 8 {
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
static CRC16: [[u16; 256]; 8] = crc16_tables();

pub fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for byte in bytes {
        crc = CRC8[usize::from(crc ^ byte)];
    }
    crc
}

/// The CRC-16 of `bytes`, continuing from `crc`.
pub fn crc16_update(mut crc: u16, bytes: &[u8]) -> u16 {
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let first = usize::from((crc >> 8) as u8 ^ chunk[0]);
        let second = usize::from(crc as u8 ^ chunk[1]);
        crc = CRC16[7][first]
            ^ CRC16[6][second]
            ^ CRC16[5][usize::from(chunk[2])]
            ^ CRC16[4][usize::from(chunk[3])]
            ^ CRC16[3][usize::from(chunk[4])]
            ^ CRC16[2][usize::from(chunk[5])]
            ^ CRC16[1][usize::from(chunk[6])]
            ^ CRC16[0][usize::from(chunk[7])];
    }
    for byte in chunks.remainder() {
        crc = (crc << 8) ^ CRC16[0][usize::from((crc >> 8) as u8 ^ byte)];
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
    fn eight_bytes_at_a_time_matches_one_bit_at_a_time() {
        let bytes: Vec<u8> = (0..1000u32)
            .map(|index| ((index * 7919) >> 3) as u8)
            .collect();
        for length in [0, 1, 7, 8, 9, 15, 16, 17, 255, 1000] {
            assert_eq!(crc16(&bytes[..length]), slow_crc16(&bytes[..length]));
        }
        let split = crc16_update(crc16(&bytes[..333]), &bytes[333..]);
        assert_eq!(split, slow_crc16(&bytes));
    }
}
