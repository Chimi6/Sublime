//! The two header packets a decoder is built from: the identification
//! header (the stream's shape) and the setup header (its codebooks,
//! floors, residues, mappings and modes), sections 4.2.2 and 4.2.4. The
//! comment header between them says nothing a decoder needs.

use super::bits::{BitReader, ilog};
use super::codebook::{Codebook, SETUP_BUDGET};
use super::floor::Floor;
use super::residue::Residue;
use crate::audio::AudioError;

/// The stream's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identification {
    pub channels: usize,
    pub sample_rate: u32,
    /// The short and the long block size, in samples: powers of two
    /// from 64 to 8192, the short one no longer than the long.
    pub blocksizes: [usize; 2],
}

fn not_vorbis(what: &str) -> AudioError {
    AudioError::malformed(format!("the Vorbis headers are damaged: {what}"))
}

fn damaged(what: &str) -> AudioError {
    AudioError::malformed(format!("the Vorbis setup header is damaged: {what}"))
}

/// The packet after its type byte and `vorbis`, when it is a header of
/// type `kind`.
fn body(packet: &[u8], kind: u8) -> Option<&[u8]> {
    let rest = packet.strip_prefix(&[kind])?;
    rest.strip_prefix(b"vorbis")
}

impl Identification {
    pub fn read(packet: &[u8]) -> Result<Identification, AudioError> {
        let Some(body) = body(packet, 1) else {
            return Err(not_vorbis(
                "the first packet is not an identification header",
            ));
        };
        let cut = || not_vorbis("the identification header is cut short");
        let mut reader = BitReader::new(body);
        let version = reader.field(32).ok_or_else(cut)?;
        let channels = reader.field(8).ok_or_else(cut)? as usize;
        let sample_rate = reader.field(32).ok_or_else(cut)?;
        // The three bitrates: hints only.
        for _ in 0..3 {
            reader.field(32).ok_or_else(cut)?;
        }
        let short_exponent = reader.field(4).ok_or_else(cut)?;
        let long_exponent = reader.field(4).ok_or_else(cut)?;
        let framing = reader.mark().ok_or_else(cut)?;
        if version != 0 {
            return Err(AudioError::unsupported(format!(
                "the stream is Vorbis version {version}; only version 0 (Vorbis I) is decoded"
            )));
        }
        if channels == 0 {
            return Err(not_vorbis("the stream has no channels"));
        }
        if sample_rate == 0 {
            return Err(not_vorbis("the stream states a sample rate of zero"));
        }
        let sizes_fit = (6..=13).contains(&short_exponent)
            && (6..=13).contains(&long_exponent)
            && short_exponent <= long_exponent;
        if !sizes_fit {
            return Err(not_vorbis("the block sizes are not ones Vorbis has"));
        }
        if !framing {
            return Err(not_vorbis("the identification header does not end as one"));
        }
        Ok(Identification {
            channels,
            sample_rate,
            blocksizes: [1 << short_exponent, 1 << long_exponent],
        })
    }
}

/// How the channels of a block are coded: which are coupled in pairs,
/// and which floor and residue each uses (through its submap).
pub struct Mapping {
    /// Pairs of channels coded as a magnitude and an angle.
    pub coupling: Vec<(u8, u8)>,
    /// Each channel's submap.
    pub mux: Vec<u8>,
    /// Each submap's floor and residue.
    pub submaps: Vec<(u8, u8)>,
}

/// One of the ways a block may be coded: a packet starts with the
/// number of its mode.
#[derive(Clone, Copy)]
pub struct Mode {
    /// Whether the block is of the long size.
    pub long: bool,
    pub mapping: u8,
}

/// Everything the setup header configures.
pub struct Setup {
    pub codebooks: Vec<Codebook>,
    pub floors: Vec<Floor>,
    pub residues: Vec<Residue>,
    pub mappings: Vec<Mapping>,
    pub modes: Vec<Mode>,
}

impl Setup {
    pub fn read(packet: &[u8], identification: &Identification) -> Result<Setup, AudioError> {
        let Some(body) = body(packet, 5) else {
            return Err(not_vorbis("the third packet is not a setup header"));
        };
        let cut = || damaged("it is cut short");
        let mut reader = BitReader::new(body);
        let reader = &mut reader;

        let codebook_count = reader.field(8).ok_or_else(cut)? as usize + 1;
        let mut budget = SETUP_BUDGET;
        let mut codebooks = Vec::with_capacity(codebook_count);
        for _ in 0..codebook_count {
            codebooks.push(Codebook::read(reader, &mut budget)?);
        }

        // Time-domain transforms: a count of placeholders, all zero.
        let time_count = reader.field(6).ok_or_else(cut)? + 1;
        for _ in 0..time_count {
            if reader.field(16).ok_or_else(cut)? != 0 {
                return Err(damaged("a time-domain transform Vorbis I does not have"));
            }
        }

        let floor_count = reader.field(6).ok_or_else(cut)? as usize + 1;
        let mut floors = Vec::with_capacity(floor_count);
        for _ in 0..floor_count {
            floors.push(Floor::read(
                reader,
                codebooks.len(),
                identification.blocksizes,
            )?);
        }

        let residue_count = reader.field(6).ok_or_else(cut)? as usize + 1;
        let mut residues = Vec::with_capacity(residue_count);
        for _ in 0..residue_count {
            residues.push(Residue::read(reader, codebooks.len())?);
        }

        let mapping_count = reader.field(6).ok_or_else(cut)? as usize + 1;
        let mut mappings = Vec::with_capacity(mapping_count);
        for _ in 0..mapping_count {
            let mapping =
                read_mapping(reader, identification.channels, floor_count, residue_count)?;
            mappings.push(mapping);
        }

        let mode_count = reader.field(6).ok_or_else(cut)? as usize + 1;
        let mut modes = Vec::with_capacity(mode_count);
        for _ in 0..mode_count {
            let long = reader.mark().ok_or_else(cut)?;
            let window = reader.field(16).ok_or_else(cut)?;
            let transform = reader.field(16).ok_or_else(cut)?;
            let mapping = reader.field(8).ok_or_else(cut)? as usize;
            if window != 0 || transform != 0 {
                return Err(damaged("a window or transform Vorbis I does not have"));
            }
            if mapping >= mapping_count {
                return Err(damaged("a mode names a mapping the stream does not have"));
            }
            modes.push(Mode {
                long,
                mapping: mapping as u8,
            });
        }
        if !reader.mark().ok_or_else(cut)? {
            return Err(damaged("it does not end as one"));
        }
        Ok(Setup {
            codebooks,
            floors,
            residues,
            mappings,
            modes,
        })
    }
}

fn read_mapping(
    reader: &mut BitReader<'_>,
    channels: usize,
    floors: usize,
    residues: usize,
) -> Result<Mapping, AudioError> {
    let cut = || damaged("it ends inside a mapping");
    if reader.field(16).ok_or_else(cut)? != 0 {
        return Err(damaged("a mapping of an unknown type"));
    }
    let submap_count = if reader.mark().ok_or_else(cut)? {
        reader.field(4).ok_or_else(cut)? as usize + 1
    } else {
        1
    };
    let mut coupling = Vec::new();
    if reader.mark().ok_or_else(cut)? {
        let steps = reader.field(8).ok_or_else(cut)? + 1;
        let bits = ilog(channels as u32 - 1);
        for _ in 0..steps {
            let magnitude = reader.field(bits).ok_or_else(cut)? as usize;
            let angle = reader.field(bits).ok_or_else(cut)? as usize;
            if magnitude == angle || magnitude >= channels || angle >= channels {
                return Err(damaged("a channel coupled with itself or with none"));
            }
            coupling.push((magnitude as u8, angle as u8));
        }
    }
    if reader.field(2).ok_or_else(cut)? != 0 {
        return Err(damaged("a mapping with its reserved bits set"));
    }
    let mut mux = vec![0u8; channels];
    if submap_count > 1 {
        for submap in &mut mux {
            let stated = reader.field(4).ok_or_else(cut)? as usize;
            if stated >= submap_count {
                return Err(damaged("a channel in a submap the mapping does not have"));
            }
            *submap = stated as u8;
        }
    }
    let mut submaps = Vec::with_capacity(submap_count);
    for _ in 0..submap_count {
        // A placeholder for a time-domain configuration.
        reader.field(8).ok_or_else(cut)?;
        let floor = reader.field(8).ok_or_else(cut)? as usize;
        let residue = reader.field(8).ok_or_else(cut)? as usize;
        if floor >= floors || residue >= residues {
            return Err(damaged(
                "a submap names a floor or residue the stream does not have",
            ));
        }
        submaps.push((floor as u8, residue as u8));
    }
    Ok(Mapping {
        coupling,
        mux,
        submaps,
    })
}
