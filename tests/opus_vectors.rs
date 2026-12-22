//! The Opus decoder against the conformance vectors of RFC 8251
//! (`opus_testvectors-rfc8251.tar.gz` from opus-codec.org, unpacked
//! into a directory named by `OPUS_VECTORS`): each vector's packets,
//! the encoder's final range coder state after each, and the reference
//! decoder's 16-bit stereo output (`testvectorNN.dec`; the `m` set is
//! the same without CELT's phase inversion, which RFC 8251 allows
//! either way). Every packet's final range must match: the decoder
//! read every symbol as the encoder wrote it. Run by hand:
//! `OPUS_VECTORS=path cargo test --release --test opus_vectors -- --ignored --nocapture`.

#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::path::PathBuf;

use sublime::io::opus::Decoder;

fn head(channels: u8) -> Vec<u8> {
    let mut bytes = b"OpusHead".to_vec();
    bytes.extend_from_slice(&[1, channels, 0, 0, 0x80, 0xBB, 0, 0, 0, 0, 0]);
    bytes
}

/// Each packet of a vector and the final range its encoder reported.
fn packets(bytes: &[u8]) -> Vec<(Vec<u8>, u32)> {
    let mut packets = Vec::new();
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let length = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let range = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap());
        at += 8;
        packets.push((bytes[at..at + length].to_vec(), range));
        at += length;
    }
    packets
}

#[test]
#[ignore = "needs the RFC 8251 vectors; prints a table"]
fn conformance_vectors() {
    let Some(directory) = std::env::var_os("OPUS_VECTORS") else {
        return;
    };
    let directory = PathBuf::from(directory);
    println!("vector, channels, packets, range mismatches (first), concealed, max error, SNR dB");
    for number in 1..=12 {
        let bits = std::fs::read(directory.join(format!("testvector{number:02}.bit"))).unwrap();
        let packets = packets(&bits);
        {
            let channels = 2usize;
            let reference =
                std::fs::read(directory.join(format!("testvector{number:02}.dec"))).unwrap();
            let reference: Vec<i16> = reference
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            let mut decoder = Decoder::new(&head(channels as u8)).unwrap();
            let mut out = Vec::new();
            let mut ours: Vec<f32> = Vec::new();
            let mut mismatches = 0;
            let mut first_mismatch = None;
            for (index, (packet, range)) in packets.iter().enumerate() {
                let frames = match decoder.decode(packet, &mut out) {
                    Ok(frames) => frames,
                    Err(error) => panic!("vector {number} packet {index}: {error:?}"),
                };
                if !packet.is_empty() && decoder.final_range() != *range {
                    mismatches += 1;
                    first_mismatch.get_or_insert(index);
                }
                for frame in 0..frames {
                    ours.extend(out.iter().map(|plane| plane[frame]));
                }
            }
            let mut worst = 0f64;
            let mut noise = 0f64;
            let mut signal = 0f64;
            for (index, expected) in reference.iter().enumerate() {
                let value = ours.get(index).copied().unwrap_or(0.0);
                let sample = (f64::from(value) * 32768.0)
                    .round()
                    .clamp(-32768.0, 32767.0);
                let error = sample - f64::from(*expected);
                worst = worst.max(error.abs());
                noise += error * error;
                signal += f64::from(*expected) * f64::from(*expected);
            }
            let ratio = 10.0 * (signal / noise.max(1e-9)).log10();
            println!(
                "{number:02}, {channels}, {}, {mismatches} ({first_mismatch:?}), {}, {worst}, {ratio:.1} (samples {} vs {})",
                packets.len(),
                decoder.concealed(),
                ours.len(),
                reference.len()
            );
            assert_eq!(mismatches, 0, "vector {number}");
            assert_eq!(ours.len(), reference.len(), "vector {number}");
            assert!(worst <= 1.0, "vector {number}: {worst}");
        }
    }
}
