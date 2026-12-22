//! The Cues of a Matroska or WebM file: where the clusters lie that
//! hold each track's key frames, and when those are shown. A seek reads
//! them to jump (`audio::decode::carried::jump`), and a file opened for
//! its packets gives them out before it has read a single cluster
//! (`media::scan`).

use super::ids;
use crate::io::ebml::{self, Elements};

/// One track's entry of a cue point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuePoint {
    /// When the frame is shown, in the segment's ticks.
    pub time: u64,
    /// Where the header of the cluster that holds it starts in the
    /// file.
    pub cluster: u64,
    /// The track's number.
    pub track: u64,
}

/// The points of a Cues element's `body`, at most `most` of them, in a
/// file whose Segment's body starts at `segment`.
pub fn points(body: &[u8], segment: u64, most: usize) -> Vec<CuePoint> {
    let mut points = Vec::new();
    for (id, point) in Elements::new(body) {
        if id != ids::CUE_POINT {
            continue;
        }
        let mut time = None;
        for (field, value) in Elements::new(point) {
            match field {
                ids::CUE_TIME => time = Some(ebml::uint(value)),
                ids::CUE_TRACK_POSITIONS => {
                    let mut track = 0;
                    let mut cluster = None;
                    for (inner, value) in Elements::new(value) {
                        match inner {
                            ids::CUE_TRACK => track = ebml::uint(value),
                            ids::CUE_CLUSTER_POSITION => cluster = Some(ebml::uint(value)),
                            _ => {}
                        }
                    }
                    if points.len() >= most {
                        return points;
                    }
                    if let (Some(time), Some(cluster)) = (time, cluster) {
                        points.push(CuePoint {
                            time,
                            cluster: segment.saturating_add(cluster),
                            track,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    points
}

/// The id of the element whose header is at the start of `head`, the
/// size of its body, and the bytes of the header.
pub fn element_head(head: &[u8]) -> Option<(u32, u64, usize)> {
    let (id, id_length) = ebml::read_id(head)?;
    let (size, size_length) = ebml::read_size(head.get(id_length..)?)?;
    Some((id, size, id_length + size_length))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_are_read_for_every_track_they_name() {
        let mut positions = Vec::new();
        ebml::uint_element(&mut positions, ids::CUE_TRACK, 2);
        ebml::uint_element(&mut positions, ids::CUE_CLUSTER_POSITION, 500);
        let mut point = Vec::new();
        ebml::uint_element(&mut point, ids::CUE_TIME, 1234);
        ebml::element(&mut point, ids::CUE_TRACK_POSITIONS, &positions);
        let mut body = Vec::new();
        ebml::element(&mut body, ids::CUE_POINT, &point);
        ebml::element(&mut body, ids::CUE_POINT, &point);
        let wanted = CuePoint {
            time: 1234,
            cluster: 540,
            track: 2,
        };
        assert_eq!(points(&body, 40, 8), vec![wanted, wanted]);
        assert_eq!(points(&body, 40, 1), vec![wanted]);
        assert_eq!(points(&body[..body.len() - 3], 40, 8), vec![wanted]);
        let mut whole = Vec::new();
        ebml::element(&mut whole, ids::CUES, &body);
        let head = element_head(&whole).unwrap();
        assert_eq!((head.0, head.1 as usize), (ids::CUES, body.len()));
    }
}
