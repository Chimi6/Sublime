//! The sound of a container file decoded into the audio hub: the pairs
//! from Ogg, Opus, Matroska, WebM, MPEG-TS, MP4, MOV and 3GP to WAV,
//! AIFF, FLAC and MP3. The file is read by the streaming decoder the
//! browser's `decodeAudio` runs (`audio::decode`: the containers'
//! demuxers find one audio track's packets, a `PacketDecoder` makes
//! samples of them), so the command line and the browser decode a file
//! to the same samples; `converters::decoded` feeds it the file and hands
//! its chunks to a writer.
//!
//! Into FLAC these pairs stand in for the stream copy of the same name
//! where there is one (Ogg, Matroska, MP4, MOV): a FLAC track is copied
//! by that pair, frames as they are, and anything else is decoded here.
//! Needs both the audio and the media family.

use std::io::Write;
use std::sync::OnceLock;

use crate::audio::decode::{Coding, Options, Reading, Step};
use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, RewindableRead, Tier};
use crate::converters::audio::{AudioFormat, combine, writers};
use crate::converters::decoded::{decode_into, feed, length_of};
use crate::event::Context;
use crate::format::{Format, Setting, formats};

/// What decoding loses, whatever the writer: the reader's half of a
/// pair's fidelity.
pub(crate) const READ: Fidelity = Fidelity::Conditional(
    "one audio track is decoded (the first, or --audio-track's), as the browser's decodeAudio decodes it, and other tracks (video, subtitles, further sound) and chapters are dropped; FLAC, ALAC and uncompressed samples are kept bit for bit to 24 bits (32-bit integers pass through 32-bit floats), AAC and MP3 are decoded to 16-bit samples (HE-AAC with band replication and parametric stereo, at twice the core's rate; band replication that first appears after the first frame, or keeps the core's rate, is left out), Vorbis and Opus to 32-bit floats (Opus at 48 kHz); the edit list, codec delay, pre-skip and Ogg start and end positions are applied; a chained Ogg file is decoded link by link and stops where the rate or channels change; --start and --end cut the sound; tags are kept; AMR, AC-3 and other codecs are refused",
);

/// The containers whose sound is decoded here.
const SOURCES: [&Format; 8] = [
    &formats::OGG,
    &formats::OPUS,
    &formats::MKV,
    &formats::WEBM,
    &formats::MPEGTS,
    &formats::MP4,
    &formats::MOV,
    &formats::THREE_GP,
];

pub struct DecodePair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    write: AudioFormat,
    fidelity: Fidelity,
}

/// Whether a file of `format` may carry AAC, and MP3: Ogg, Opus and WebM
/// files do not.
fn carries_aac(format: &Format) -> bool {
    let carriers = [
        &formats::MP4,
        &formats::MOV,
        &formats::THREE_GP,
        &formats::MKV,
        &formats::MPEGTS,
    ];
    carriers.iter().any(|carrier| carrier.id == format.id)
}

impl DecodePair {
    /// Whether the pair copies an AAC track into ADTS frames (and
    /// decodes and encodes only a track of another codec).
    fn copies_aac(&self) -> bool {
        self.write == AudioFormat::Aac && carries_aac(self.from)
    }

    /// Whether the pair copies an MP3 track into an MP3 file (and
    /// decodes and encodes only a track of another codec). A WebM file
    /// is not to hold one, but some do; Ogg has no form for it.
    fn copies_mp3(&self) -> bool {
        self.write == AudioFormat::Mp3
            && (carries_aac(self.from) || self.from.id == formats::WEBM.id)
    }

    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: self.fidelity,
            tier: Tier::Native,
            converter: self,
        }
    }
}

impl Converter for DecodePair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut rewound = input.into_rewindable()?;
        if self.copies_aac() {
            // An AAC track into ADTS: its access units are copied, not
            // decoded and encoded again.
            use crate::converters::aac_copy::{self, Copied};
            match aac_copy::into_adts(&mut rewound, self.name, output, context)? {
                Copied::Done => return Ok(()),
                Copied::Declined(why) => aac_copy::declined(self.name, why, context),
            }
            rewound.rewind()?;
        }
        if self.copies_mp3() {
            use crate::converters::aac_copy::Copied;
            use crate::converters::mp3_copy;
            match mp3_copy::into_mp3(&mut rewound, self.name, output, context)? {
                Copied::Done => return Ok(()),
                Copied::Declined(why) => {
                    rewound.rewind()?;
                    decode_into(&mut rewound, self.write, self.name, output, context)?;
                    mp3_copy::declined(self.name, why, context);
                    return Ok(());
                }
            }
        }
        if self.write == AudioFormat::Flac
            && let Some(copy) = stream_copy(self.from)
        {
            // A FLAC track into a FLAC file: its frames are copied, not
            // decoded and encoded again.
            let probed = probe(&mut rewound, context.options.copy.audio_track);
            rewound.rewind()?;
            if probed.is_some_and(|coding| coding == Coding::Flac) {
                return copy
                    .converter
                    .convert(Input::Rewindable(&mut rewound), output, context);
            }
        }
        decode_into(&mut rewound, self.write, self.name, output, context)
    }

    /// Counted with the stream copies, so that the planner puts no copy
    /// before it: every container it reads has its own pair to each
    /// audio format, and a copy into one would only carry what the
    /// source's pair decodes directly.
    fn copies_streams(&self) -> bool {
        true
    }

    /// Into ADTS an AAC track is copied, its edit list left behind, and
    /// into MP3 an MP3 track (and any other encoded): a pair after it
    /// would decode what this pair's source decodes better directly.
    fn ends_plans(&self) -> bool {
        self.copies_aac() || self.copies_mp3()
    }

    /// The track decoded, the stretch kept and leaving the tags out;
    /// into FLAC, what the stream copy of a FLAC track takes too.
    fn options(&self, from: &'static Format, to: &'static Format) -> Vec<Setting> {
        let mut options = vec![
            Setting::AudioTrack,
            Setting::Start,
            Setting::End,
            Setting::StripMetadata,
        ];
        if self.write == AudioFormat::Flac
            && let Some(copy) = stream_copy(from)
        {
            for setting in copy.converter.options(from, to) {
                if !options.contains(&setting) {
                    options.push(setting);
                }
            }
        }
        for setting in to.write_options {
            if !options.contains(setting) {
                options.push(*setting);
            }
        }
        options
    }
}

/// The stream copy from `from` into a FLAC file, when there is one: the
/// pair a FLAC track is copied by.
fn stream_copy(from: &'static Format) -> Option<Entry> {
    let flac = formats::FLAC.id;
    let stream = crate::converters::media::pairs()
        .find(|pair| pair.from.id == from.id && pair.to.id == flac)
        .map(|pair| pair.entry());
    stream.or_else(|| {
        crate::converters::media::crossing_entries()
            .find(|entry| entry.from.id == from.id && entry.to.id == flac)
    })
}

/// What the track a conversion would decode is coded with, when the
/// file can be read that far.
fn probe(reader: &mut dyn RewindableRead, track: Option<u32>) -> Option<Coding> {
    let options = Options {
        probe: true,
        track,
        ..Options::default()
    };
    let mut reading = Reading::new(length_of(reader).ok()?, options);
    loop {
        match reading.advance().ok()? {
            Step::Need { offset, length } => feed(&mut reading, reader, offset, length).ok()?,
            Step::Info => {
                return reading
                    .described()
                    .map(|described| described.coding.clone());
            }
            Step::Chunk | Step::Packet | Step::Done => return None,
        }
    }
}

/// Every pair from a container to an audio writer, built once.
pub fn pairs() -> &'static [DecodePair] {
    static PAIRS: OnceLock<Vec<DecodePair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = Vec::new();
        for from in SOURCES {
            for (to, write, fidelity) in writers() {
                // Into M4A is the stream copy's: an Opus or FLAC track
                // goes in as it is, and Vorbis is encoded as AAC there.
                if write == AudioFormat::M4a {
                    continue;
                }
                let name = format!("{}-to-{}", from.id, to.id);
                let mut pair = DecodePair {
                    name: Box::leak(name.into_boxed_str()),
                    from,
                    to,
                    write,
                    fidelity: Fidelity::Lossless,
                };
                // Into ADTS an AAC track is copied, into MP3 an MP3 one.
                pair.fidelity = if pair.copies_aac() {
                    crate::converters::aac_copy::into_adts_fidelity()
                } else if pair.copies_mp3() {
                    let decoded = combine(&READ, fidelity);
                    crate::converters::mp3_copy::fidelity(&decoded, carries_aac(from))
                } else {
                    combine(&READ, fidelity)
                };
                pairs.push(pair);
            }
        }
        pairs
    })
}

/// Whether a pair here reads `from` and writes `to`: the stream copies
/// of the same name stand aside for it.
pub fn stands_in_for(from: &Format, to: &Format) -> bool {
    pairs()
        .iter()
        .any(|pair| pair.from.id == from.id && pair.to.id == to.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_source_reaches_every_writer() {
        let writers = writers().count();
        assert_eq!(pairs().len(), SOURCES.len() * (writers - 1));
        assert!(stands_in_for(&formats::MP4, &formats::FLAC));
        assert!(stands_in_for(&formats::MPEGTS, &formats::WAV));
        assert!(!stands_in_for(&formats::M4A, &formats::WAV));
        assert!(!stands_in_for(&formats::MKV, &formats::M4A));
    }
}
