//! What a seek in a transport stream reads from a piece of the file
//! without the demultiplexer: where a stream's PES packets start and
//! the times they state, so that a seek can bisect the file by time and
//! a probe can tell its length from its first and last times.

use super::frames::audio_frame;
use super::packets::{self, PACKET_BYTES};
use super::pes;

/// The span of a 33-bit time stamp.
const WRAP: i64 = 1 << 33;

/// Where a transport packet starts in `bytes`, which start at `at` in
/// a file whose first packet starts at `first` and whose packets are
/// `stride` bytes apart.
pub fn first_packet_in(at: u64, first: u64, stride: u64) -> u64 {
    if at <= first || stride == 0 {
        return first.saturating_sub(at);
    }
    let into = (at - first) % stride;
    if into == 0 { 0 } else { stride - into }
}

/// The transport packets in `bytes` from `start` on, `stride` apart,
/// and where each starts.
fn packets_of(
    bytes: &[u8],
    start: usize,
    stride: usize,
) -> impl Iterator<Item = (usize, packets::Packet<'_>)> {
    (start..)
        .step_by(stride.max(1))
        .map_while(move |at| {
            let packet: &[u8; PACKET_BYTES] = bytes.get(at..at + PACKET_BYTES)?.try_into().ok()?;
            Some((at, packet))
        })
        .filter(|(_, packet)| packet[0] == 0x47)
        .filter_map(|(at, packet)| Some((at, packets::parse(packet)?)))
}

/// The PES packets of PID `pid` that start in `bytes` and state a
/// presentation time: where their first transport packet starts, and
/// the time as stored (33 bits of 90 kHz ticks).
pub fn times(bytes: &[u8], start: usize, stride: usize, pid: u16) -> Vec<(usize, u64)> {
    packets_of(bytes, start, stride)
        .filter(|(_, packet)| packet.pid == pid && packet.unit_start && !packet.damaged)
        .filter_map(|(at, packet)| match pes::parse(packet.payload?) {
            pes::Parsed::Data(header) => Some((at, header.pts?)),
            _ => None,
        })
        .collect()
}

/// The samples of the audio frames whole in the payload of PID `pid`
/// from the PES packet whose first transport packet starts at `from`
/// to the end of `bytes`.
pub fn samples_from(bytes: &[u8], from: usize, stride: usize, pid: u16) -> u64 {
    let mut payload = Vec::new();
    for (at, packet) in packets_of(bytes, from, stride) {
        if packet.pid != pid {
            continue;
        }
        let Some(piece) = packet.payload else {
            continue;
        };
        if at == from {
            let pes::Parsed::Data(header) = pes::parse(piece) else {
                return 0;
            };
            payload.extend_from_slice(piece.get(header.payload_start..).unwrap_or(&[]));
        } else if packet.unit_start {
            break;
        } else {
            payload.extend_from_slice(piece);
        }
    }
    let mut samples = 0u64;
    let mut at = 0;
    while let Some((length, frame)) = payload.get(at..).and_then(audio_frame) {
        samples += u64::from(frame);
        at += length;
    }
    samples
}

/// Ticks from the stored time `from` to the stored time `to`, the
/// nearer way round the 33-bit wrap.
pub fn ticks_between(from: u64, to: u64) -> i64 {
    let mut ahead = (to as i64 - from as i64).rem_euclid(WRAP);
    if ahead >= WRAP / 2 {
        ahead -= WRAP;
    }
    ahead
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_found_from_any_offset() {
        assert_eq!(first_packet_in(0, 0, 188), 0);
        assert_eq!(first_packet_in(188, 0, 188), 0);
        assert_eq!(first_packet_in(200, 0, 188), 176);
        assert_eq!(first_packet_in(0, 4, 192), 4);
        assert_eq!(first_packet_in(196, 4, 192), 0);
    }

    #[test]
    fn times_wrap_the_near_way() {
        assert_eq!(ticks_between(100, 250), 150);
        assert_eq!(ticks_between(250, 100), -150);
        assert_eq!(ticks_between((1 << 33) - 10, 5), 15);
    }
}
