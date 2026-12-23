//! An MP3 file or an ADTS stream copied, not decoded, into a container:
//! `.mp3` and `.aac` into Matroska, MP4 and QuickTime, `.aac` into M4A,
//! and `.mp3` into M4A when a copy is asked for (`--codec copy`). The
//! frames are the source's byte for byte (an ADTS frame's access unit,
//! its header left behind); what the file says around them is said the
//! container's way: the samples a player leaves out at the start and the
//! end (LAME's delay and padding) as an edit list, or as Matroska's codec
//! delay and discard padding, and the tags and cover art as the
//! container's own.
//!
//! The packets come from the reading the decoding runs, as
//! `converters::aac_copy`'s and `converters::mp3_copy`'s do, and are read
//! twice: once to choose the frames and count them, so that a stream the
//! copy declines is declined before anything is written and the end of
//! the sound is known when its last frames are, and once to copy them.
//!
//! `--start` and `--end` cut at whole frames, with as many before the
//! start as the first one asked for needs to decode whole. A container
//! can have a player leave out any number of samples, so the cut plays
//! the stretch asked for to the sample.
//!
//! `SoundCopy` runs a step at a time over a file its host feeds it: the
//! pairs here feed it a converter's input, `converters::sliced` a
//! browser's `File`.

use std::cell::RefCell;
use std::io::{Cursor, Write};
use std::rc::Rc;
use std::sync::OnceLock;

use crate::audio::decode::{Coding, Options, Reading, Step};
use crate::audio::window::{Front, Window};
use crate::audio::{Metadata, Notes, Source};
use crate::converter::{
    ConvertError, Converter, Entry, Fidelity, Input, Location, RewindableRead, Tier,
};
use crate::converters::aac_copy::unused_settings;
use crate::converters::container::{self, NotStarted};
use crate::converters::decoded::{convert_error, fetch, length_of};
use crate::converters::media::LAYOUT_CROSSED;
use crate::converters::mp3_copy::{self, Choice, Splitter};
use crate::event::Context;
use crate::format::{Format, Setting, formats};
use crate::io::aac::adts::unframe;
use crate::io::aac::{AdtsHeader, Config};
use crate::io::isobmff::mux::{Brand, Mp4Writer, PacketTime};
use crate::io::matroska::MatroskaMuxer;
use crate::io::mp3::read_tags;
use crate::media::options::{AudioCodec, CopyOptions, Layout};
use crate::media::stream::{self, rescale};
use crate::media::{self, Media, TrackKind, said};

/// The sound file read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    Mp3,
    Aac,
}

impl Sound {
    fn name(self) -> &'static str {
        match self {
            Sound::Mp3 => "MP3",
            Sound::Aac => "AAC",
        }
    }
}

/// The container written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Iso(Brand),
    Matroska,
}

impl Target {
    fn name(self) -> &'static str {
        match self {
            Target::Iso(Brand::Mp4) => "MP4",
            Target::Iso(Brand::Mov) => "QuickTime",
            Target::Iso(Brand::M4a) => "M4A",
            Target::Matroska => "Matroska",
        }
    }

    /// What says which samples a player leaves out.
    fn edges(self) -> &'static str {
        match self {
            Target::Iso(_) => "edit list",
            Target::Matroska => "codec delay",
        }
    }
}

/// The packets before the one a start falls in that a decoder needs:
/// AAC's overlap one, and band replication's filters and envelopes a few
/// more (`PacketDecoder::warmup`).
const AAC_PREROLL: u32 = 1;
const HE_AAC_PREROLL: u32 = 6;

/// What `SoundCopy::advance` came to.
#[derive(Debug, PartialEq, Eq)]
pub enum SoundStep {
    /// Feed these bytes of the file and advance again.
    Need {
        offset: u64,
        length: u64,
    },
    /// A frame was written: advance again.
    Wrote,
    Done,
    /// Nothing was written: the stream is not one the container holds as
    /// it is; why, in words.
    Declined(String),
}

/// What a finished copy has to say.
#[derive(Debug, Default)]
pub struct Said {
    pub warnings: Vec<String>,
    pub losses: Vec<String>,
    /// What to write over the output now that its end is known.
    pub amendments: Vec<(u64, Vec<u8>, &'static str)>,
}

/// The stream's shape, as the reading describes it.
#[derive(Debug, Clone, Default)]
struct Shape {
    private: Vec<u8>,
    rate: u32,
    channels: u16,
    /// The frame of the decode line the sound ends before, when the file
    /// says.
    ends: Option<u64>,
}

/// The packets that are copied and what of their sound plays, in samples.
#[derive(Debug, Clone, Copy, Default)]
struct Chosen {
    /// The first packet copied, by its place among those the reading
    /// hands out, and how many are.
    first: u64,
    count: u64,
    /// The decode line's frames they run from and to.
    from: u64,
    to: u64,
    /// Samples a player leaves out at the start and the end.
    lead: u64,
    tail: u64,
}

/// The first pass over an ADTS stream.
struct Units {
    wanted: mp3_copy::Wanted,
    chosen: Option<Chosen>,
    seen: u64,
    checksums: bool,
}

/// The first pass: which packets are copied.
enum Choosing {
    Waiting,
    Mp3 { splitter: Splitter, choice: Choice },
    Aac(Units),
}

enum Muxer {
    Iso(Box<Mp4Writer>),
    Matroska(Box<MatroskaMuxer>),
}

struct Copying {
    reading: Reading,
    chosen: Chosen,
    muxer: Muxer,
    /// The place of the packet the reading hands out next.
    index: u64,
    /// Packets still to be copied.
    left: u64,
}

enum Stage {
    Tags(Rc<RefCell<Window>>),
    Choosing(Box<(Reading, Choosing)>),
    Copying(Box<Copying>),
    Over,
}

/// A sound file being copied into a container by a host that feeds it.
pub struct SoundCopy {
    sound: Sound,
    target: Target,
    copy: CopyOptions,
    length: u64,
    chunk: u64,
    reluctant: bool,
    stage: Stage,
    metadata: Metadata,
    shape: Shape,
    said: Said,
    /// Bytes fed to the passes that are over, and the most any held.
    fed: u64,
    peak: u64,
}

fn past_the_end() -> ConvertError {
    ConvertError::Unsupported("the start is at or past the end of the audio".to_string())
}

fn changed() -> ConvertError {
    ConvertError::Malformed {
        location: Location::default(),
        message: "the file changed while it was read".to_string(),
    }
}

fn signed(ticks: u64) -> i64 {
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

impl SoundCopy {
    /// The copy of a file of `length` bytes, asked for `chunk` bytes at a
    /// time, with `copy`'s options. `reluctant`: every read waits once
    /// (`Window::reluctant`), for tests.
    pub fn new(
        sound: Sound,
        target: Target,
        copy: &CopyOptions,
        length: u64,
        chunk: u64,
        reluctant: bool,
    ) -> SoundCopy {
        let mut window = Window::new(length, chunk.min(1 << 16));
        if reluctant {
            window.reluctant();
        }
        SoundCopy {
            sound,
            target,
            copy: copy.clone(),
            length,
            chunk,
            reluctant,
            stage: Stage::Tags(Rc::new(RefCell::new(window))),
            metadata: Metadata::default(),
            shape: Shape::default(),
            said: Said::default(),
            fed: 0,
            peak: 0,
        }
    }

    /// Takes the file's bytes at `offset`: what `SoundStep::Need` asked
    /// for.
    pub fn feed(&mut self, offset: u64, bytes: Vec<u8>) -> Result<(), &'static str> {
        match &mut self.stage {
            Stage::Tags(window) => window.borrow_mut().feed(offset, bytes),
            Stage::Choosing(pass) => pass.0.feed(offset, bytes),
            Stage::Copying(copying) => copying.reading.feed(offset, bytes),
            Stage::Over => Err("the copy is over"),
        }
    }

    /// Bytes of the file fed so far, and the most held at once.
    pub fn read(&self) -> (u64, u64) {
        let (fed, peak) = match &self.stage {
            Stage::Tags(window) => {
                let window = window.borrow();
                (window.fed(), window.peak())
            }
            Stage::Choosing(pass) => pass.0.read(),
            Stage::Copying(copying) => copying.reading.read(),
            Stage::Over => (0, 0),
        };
        (self.fed + fed, self.peak.max(peak))
    }

    /// What the finished copy has to say; once, after `Done`.
    pub fn said(&mut self) -> Said {
        std::mem::take(&mut self.said)
    }

    /// Ends the pass under way, its reads counted.
    fn enter(&mut self, stage: Stage) {
        (self.fed, self.peak) = self.read();
        self.stage = stage;
    }

    /// The file's packets, cut as asked.
    fn packets(&self) -> Reading {
        let seconds = |microseconds: u64| microseconds as f64 / 1_000_000.0;
        let options = Options {
            start: self.copy.start.map(seconds),
            end: self.copy.end.map(seconds),
            track: self.copy.audio_track,
            packets: true,
            preroll: match self.sound {
                Sound::Mp3 => mp3_copy::PREROLL,
                Sound::Aac if self.replicated() => HE_AAC_PREROLL,
                Sound::Aac => AAC_PREROLL,
            },
            source_chunk: self.chunk,
            reluctant: self.reluctant,
            ..Options::default()
        };
        Reading::new(self.length, options)
    }

    /// Whether the stream is AAC with band replication, once described.
    fn replicated(&self) -> bool {
        self.sound == Sound::Aac
            && Config::parse(&self.shape.private).is_ok_and(|config| config.replicated())
    }

    /// Runs until the file has to be fed, a frame is written to `output`,
    /// or the copy is over.
    pub fn advance(&mut self, output: &mut dyn Write) -> Result<SoundStep, ConvertError> {
        loop {
            let step = match &self.stage {
                Stage::Tags(_) => self.tags()?,
                Stage::Choosing(_) => self.choose(output)?,
                Stage::Copying(_) => self.copy(output)?,
                Stage::Over => Some(SoundStep::Done),
            };
            if let Some(step) = step {
                return Ok(step);
            }
        }
    }

    /// Reads the file's tags, from the start again each time bytes it
    /// waited for are fed.
    fn tags(&mut self) -> Result<Option<SoundStep>, ConvertError> {
        let Stage::Tags(window) = &self.stage else {
            return Ok(None);
        };
        if self.copy.no_audio {
            return Err(ConvertError::Unsupported(
                "nothing is left to write: the file is sound alone".to_string(),
            ));
        }
        let mut notes = Notes::default();
        let mut source = Source::owned(Box::new(Front::new(window.clone())));
        let read = read_tags(&mut source, self.sound == Sound::Mp3, &mut notes);
        if window.borrow().waits()
            && let Some((offset, length)) = window.borrow_mut().need()?
        {
            return Ok(Some(SoundStep::Need { offset, length }));
        }
        self.metadata = read?;
        self.said.warnings = notes.warnings;
        self.said.losses = notes.losses;
        let pass = Box::new((self.packets(), Choosing::Waiting));
        self.enter(Stage::Choosing(pass));
        Ok(None)
    }

    /// The first pass, a step of its reading.
    fn choose(&mut self, output: &mut dyn Write) -> Result<Option<SoundStep>, ConvertError> {
        let Stage::Choosing(pass) = &mut self.stage else {
            return Ok(None);
        };
        let (reading, choosing) = &mut **pass;
        match reading.advance().map_err(convert_error)? {
            Step::Need { offset, length } => Ok(Some(SoundStep::Need { offset, length })),
            Step::Chunk => Ok(None),
            Step::Info => self.described(),
            Step::Packet => {
                let (packet, at, frames) = reading.packet();
                match choosing {
                    Choosing::Waiting => Err(changed()),
                    Choosing::Mp3 { splitter, choice } => {
                        let mut pieces = 0;
                        let split = splitter.split(packet, &mut |piece| {
                            pieces += 1;
                            choice.frame(&piece, at);
                        });
                        let free = splitter
                            .first
                            .is_some_and(|header| header.bitrate_index == 0);
                        if free {
                            return Ok(Some(SoundStep::Declined(
                                "it is free format, which few players of a container decode"
                                    .to_string(),
                            )));
                        }
                        if let Err(why) = split {
                            return Ok(Some(SoundStep::Declined(why)));
                        }
                        if pieces != 1 {
                            return Err(changed());
                        }
                        Ok(None)
                    }
                    Choosing::Aac(units) => {
                        let header = AdtsHeader::parse(packet);
                        if unframe(packet).is_none() {
                            return Ok(Some(SoundStep::Declined(
                                "a frame holds several raw data blocks, which a packet of a container cannot hold as one"
                                    .to_string(),
                            )));
                        }
                        units.checksums |= header.is_some_and(|header| header.protected);
                        units.take(at, frames);
                        Ok(None)
                    }
                }
            }
            Step::Done => self.settle(output),
        }
    }

    /// The file is described: what its frames are chosen by.
    fn described(&mut self) -> Result<Option<SoundStep>, ConvertError> {
        let Stage::Choosing(pass) = &mut self.stage else {
            return Ok(None);
        };
        let (reading, choosing) = &mut **pass;
        let (Some(described), Some(info)) = (reading.described(), reading.info()) else {
            return Err(changed());
        };
        let expected = match self.sound {
            Sound::Mp3 => Coding::Mp3,
            Sound::Aac => Coding::Aac { adts: true },
        };
        if described.coding != expected {
            let why = format!("the file holds {} audio", described.coding.name());
            return Ok(Some(SoundStep::Declined(why)));
        }
        let Some(mut wanted) = mp3_copy::wanted(reading, &self.copy) else {
            let why = "it is of a kind that is not decoded here".to_string();
            return Ok(Some(SoundStep::Declined(why)));
        };
        let known = !self.shape.private.is_empty();
        self.shape = Shape {
            private: described.private.clone(),
            rate: info.sample_rate.max(1),
            channels: info.channels,
            ends: described
                .frames
                .map(|frames| described.lead.saturating_add(frames)),
        };
        if !wanted.ends {
            // Every frame to the last: what of them is padding is settled
            // when they are counted.
            wanted.last = None;
        }
        *choosing = match self.sound {
            Sound::Mp3 => Choosing::Mp3 {
                splitter: Splitter::default(),
                choice: Choice::new(wanted),
            },
            Sound::Aac => Choosing::Aac(Units {
                wanted,
                chosen: None,
                seen: 0,
                checksums: false,
            }),
        };
        let starts = self.copy.start.is_some_and(|start| start > 0);
        if !known && starts && self.replicated() {
            // Cut, and with band replication, which was not known when
            // the reading was made: made again to reach further back.
            let pass = Box::new((self.packets(), Choosing::Waiting));
            self.enter(Stage::Choosing(pass));
        }
        Ok(None)
    }

    /// The first pass is over: the muxer is made and started.
    fn settle(&mut self, output: &mut dyn Write) -> Result<Option<SoundStep>, ConvertError> {
        let Stage::Choosing(pass) = &self.stage else {
            return Ok(None);
        };
        let (reading, choosing) = &**pass;
        let (passed, cut_short) = reading.passed();
        let checksums = matches!(choosing, Choosing::Aac(units) if units.checksums);
        let (mut chosen, ends) = match choosing {
            Choosing::Waiting => return Err(changed()),
            Choosing::Mp3 { choice, .. } => {
                let (first, from) = choice.begin.ok_or_else(past_the_end)?;
                let chosen = Chosen {
                    first,
                    count: choice.tally.frames,
                    from,
                    to: choice.reached,
                    lead: choice.lead,
                    tail: choice.tail(),
                };
                (chosen, choice.wanted.ends)
            }
            Choosing::Aac(units) => (units.settled()?, units.wanted.ends),
        };
        let over = chosen
            .to
            .saturating_sub(self.shape.ends.unwrap_or(chosen.to));
        if !ends && over <= mp3_copy::MOST_TAIL {
            chosen.tail = over;
        } else if !ends {
            self.said.warnings.push(format!(
                "the file holds {over} samples more than its description frame says (several files joined, it may be): they are kept, and nothing is cut from the end"
            ));
        }
        chosen.tail = chosen.tail.min(chosen.to.saturating_sub(chosen.from));
        let name = self.sound.name();
        if passed > 0 {
            self.said.losses.push(format!(
                "{passed} bytes between the {name} frames are not audio and are left out"
            ));
        }
        if cut_short {
            self.said.losses.push(format!(
                "the last {name} frame is cut short and is left out"
            ));
        }
        self.say(&chosen, checksums);
        let muxer = self.muxer(&chosen, output)?;
        let copying = Copying {
            reading: self.packets(),
            chosen,
            muxer,
            index: 0,
            left: chosen.count,
        };
        self.enter(Stage::Copying(Box::new(copying)));
        Ok(None)
    }

    /// Says where a cut runs, and what an ADTS stream does not say.
    fn say(&mut self, chosen: &Chosen, checksums: bool) {
        let lead = match self.sound {
            Sound::Mp3 => self.stated_lead(chosen),
            Sound::Aac => 0,
        };
        let warnings = &mut self.said.warnings;
        let (name, target) = (self.sound.name(), self.target.name());
        let edges = self.target.edges();
        if checksums {
            warnings.push(format!(
                "the ADTS frames' checksums are dropped: a {target} file does not keep them"
            ));
        }
        let cut = self.copy.start.is_some() || self.copy.end.is_some();
        if cut {
            let seconds = |frame: u64| (frame as f64 - lead as f64) / f64::from(self.shape.rate);
            warnings.push(format!(
                "the copy is cut at whole {name} frames: it runs from {:.3} s to {:.3} s of the source, and its {edges} has a player play {:.3} s to {:.3} s",
                seconds(chosen.from),
                seconds(chosen.to),
                seconds(chosen.from + chosen.lead),
                seconds(chosen.to - chosen.tail)
            ));
        }
        if self.sound == Sound::Aac && self.copy.start.is_none() {
            warnings.push(format!(
                "an ADTS stream does not say how many samples of priming its encoder added: the {target} file has no {edges} to cut them, and a player plays them as it plays the ADTS stream's"
            ));
        }
    }

    /// The samples an MP3's description frame has a player leave out at
    /// its start.
    fn stated_lead(&self, chosen: &Chosen) -> u64 {
        let start = self.copy.start.unwrap_or(0) as f64 / 1e6;
        let start = (start * f64::from(self.shape.rate)).round() as u64;
        (chosen.from + chosen.lead).saturating_sub(start)
    }

    /// The container's muxer, started.
    fn muxer(&mut self, chosen: &Chosen, output: &mut dyn Write) -> Result<Muxer, ConvertError> {
        let rate = self.shape.rate;
        let metadata = std::mem::take(&mut self.metadata);
        let losses = &mut self.said.losses;
        match self.target {
            Target::Iso(brand) => {
                let codec = match self.sound {
                    Sound::Mp3 => media::Codec::Mp3,
                    Sound::Aac => media::Codec::Aac,
                };
                let mut track = media::Track::new(1, TrackKind::Audio, codec, rate);
                track.config = self.shape.private.clone();
                track.audio = Some(media::Audio {
                    sample_rate: rate,
                    channels: self.shape.channels,
                    bits: 16,
                });
                let media = Media {
                    timescale: rate,
                    duration: None,
                    tracks: vec![track],
                    metadata,
                };
                let copy = CopyOptions {
                    strip_metadata: self.copy.strip_metadata,
                    layout: self.copy.layout,
                    ..CopyOptions::default()
                };
                let started =
                    container::start_writer(&media, brand, &copy, &mut |loss| losses.push(loss));
                let (mut writer, _) = match started {
                    Ok(started) => started,
                    Err(NotStarted::Error(error)) => return Err(error),
                    Err(NotStarted::Refused(refusal)) => {
                        return Err(ConvertError::Unsupported(refusal.to_string()));
                    }
                };
                // Edits counted in samples, to be exact.
                writer.set_movie_timescale(rate);
                writer.set_priming(0, signed(chosen.lead));
                writer.set_padding(0, signed(chosen.tail));
                if self.sound == Sound::Aac && chosen.lead > 0 {
                    writer.set_roll(0, -1);
                }
                Ok(Muxer::Iso(Box::new(writer)))
            }
            Target::Matroska => {
                let codec = match self.sound {
                    Sound::Mp3 => stream::Codec::Mp3,
                    Sound::Aac => stream::Codec::Aac,
                };
                let mut track = stream::Track::new(1, stream::Kind::Audio, codec, rate);
                track.private = self.shape.private.clone();
                track.audio = Some(stream::Audio {
                    sample_rate: f64::from(rate),
                    channels: self.shape.channels,
                    bit_depth: 0,
                });
                let delay = rescale(signed(chosen.lead), 1_000_000_000, u64::from(rate));
                track.codec_delay = delay.max(0) as u64;
                let mut header = stream::Header {
                    tracks: vec![track],
                    ..stream::Header::default()
                };
                if !self.copy.strip_metadata {
                    header.metadata = metadata;
                } else if !metadata.is_empty() {
                    losses.push(said::TAGS_REMOVED.to_string());
                }
                let mut muxer = MatroskaMuxer::new(false);
                muxer.start(output, &header)?;
                Ok(Muxer::Matroska(Box::new(muxer)))
            }
        }
    }

    /// The second pass, a step of its reading: a chosen frame is written.
    fn copy(&mut self, output: &mut dyn Write) -> Result<Option<SoundStep>, ConvertError> {
        let Stage::Copying(copying) = &mut self.stage else {
            return Ok(None);
        };
        if copying.left == 0 {
            return self.finish(output).map(Some);
        }
        match copying.reading.advance().map_err(convert_error)? {
            Step::Need { offset, length } => Ok(Some(SoundStep::Need { offset, length })),
            Step::Info | Step::Chunk => Ok(None),
            Step::Done => Err(changed()),
            Step::Packet => {
                let index = copying.index;
                copying.index += 1;
                if index < copying.chosen.first {
                    return Ok(None);
                }
                copying.left -= 1;
                let (packet, at, frames) = copying.reading.packet();
                let data = match self.sound {
                    Sound::Mp3 => packet,
                    Sound::Aac => unframe(packet).ok_or_else(changed)?,
                };
                let chosen = &copying.chosen;
                let time = signed(at.checked_sub(chosen.from).ok_or_else(changed)?);
                match &mut copying.muxer {
                    Muxer::Iso(writer) => {
                        let time = PacketTime {
                            dts: time,
                            pts: time,
                            duration: Some(u32::try_from(frames).unwrap_or(u32::MAX)),
                            keyframe: true,
                        };
                        writer.write(0, time, data, output)?;
                    }
                    Muxer::Matroska(muxer) => {
                        // Padding longer than the last frame takes those
                        // before it too.
                        let stop = chosen.to - chosen.tail;
                        let ends = at.saturating_add(frames);
                        let discard = ends.saturating_sub(stop).min(frames);
                        muxer.packet(
                            output,
                            &stream::Packet {
                                track: 0,
                                pts: time - signed(chosen.lead),
                                dts: None,
                                duration: Some(frames),
                                keyframe: true,
                                discard_end: discard,
                                data,
                                origin: None,
                            },
                        )?;
                    }
                }
                Ok(Some(SoundStep::Wrote))
            }
        }
    }

    fn finish(&mut self, output: &mut dyn Write) -> Result<SoundStep, ConvertError> {
        let Stage::Copying(copying) = &mut self.stage else {
            return Ok(SoundStep::Done);
        };
        match &mut copying.muxer {
            Muxer::Iso(writer) => {
                let finished = writer.finish(output)?;
                self.said.warnings.extend(finished.warnings);
                let patches = finished.patches.into_iter();
                self.said.amendments = patches
                    .map(|patch| (patch.offset, patch.bytes, patch.what))
                    .collect();
                if self.copy.layout == Some(Layout::FastStart) {
                    self.said.warnings.push(LAYOUT_CROSSED.to_string());
                }
            }
            Muxer::Matroska(muxer) => {
                muxer.finish(output)?;
                self.said.amendments = muxer.amendments();
                let mut notes = Notes::default();
                muxer.notes(&mut notes);
                self.said.warnings.extend(notes.warnings);
                self.said.losses.extend(notes.losses);
            }
        }
        self.enter(Stage::Over);
        Ok(SoundStep::Done)
    }
}

impl Units {
    /// The stream's next frame, `frames` samples from `at` on.
    fn take(&mut self, at: u64, frames: u64) {
        let index = self.seen;
        self.seen += 1;
        let chosen = self.chosen.get_or_insert(Chosen {
            first: index,
            from: at,
            ..Chosen::default()
        });
        chosen.count += 1;
        chosen.to = at.saturating_add(frames);
    }

    fn settled(&self) -> Result<Chosen, ConvertError> {
        let mut chosen = self
            .chosen
            .filter(|chosen| chosen.to > self.wanted.first)
            .ok_or_else(past_the_end)?;
        chosen.lead = self.wanted.first.saturating_sub(chosen.from);
        chosen.tail = self
            .wanted
            .last
            .map_or(0, |last| chosen.to.saturating_sub(last));
        Ok(chosen)
    }
}

/// What a copy into `target` keeps and loses.
fn copied(sound: Sound, target: Target) -> String {
    let stream = match sound {
        Sound::Mp3 => {
            "the MP3 frames are copied as they are, not decoded; the description frame ahead of them is left out, the samples it has a player cut from the start and the end"
        }
        Sound::Aac => {
            "the ADTS frames' access units are copied as they are, not decoded, their setup in the track's description (a program configuration's, or with band replication restated as the first frame shows it); the frames' checksums are dropped; the stream does not say how much priming its encoder added, so a player plays it as the ADTS stream's does; the samples a cut leaves out"
        }
    };
    let edges = match target {
        Target::Iso(_) => "stated in the edit list",
        Target::Matroska => "stated as the codec delay and discard padding",
    };
    let tags = match target {
        Target::Iso(Brand::Mov) => {
            "tags are kept, but cover art and tags QuickTime has no atom for are dropped"
        }
        _ => "tags and pictures are kept",
    };
    format!(
        "{stream} {edges}; --start and --end cut at whole frames, a player playing the exact stretch; {tags}"
    )
}

/// The streams `sound` declines, and what is then done with them.
fn declined_streams(sound: Sound) -> &'static str {
    match sound {
        Sound::Mp3 => "a free-format stream",
        Sound::Aac => "a stream of frames of several raw data blocks",
    }
}

/// The fidelity of an ADTS stream into M4A: a copy, or what decoding and
/// encoding loses.
pub fn aac_into_m4a_fidelity() -> Fidelity {
    let text = format!(
        "{}; {} is decoded and encoded again: {}",
        copied(Sound::Aac, Target::Iso(Brand::M4a)),
        declined_streams(Sound::Aac),
        crate::converters::audio::M4A_WRITE
    );
    Fidelity::Conditional(Box::leak(text.into_boxed_str()))
}

/// Copies the sound file `reader` holds into `target`, written to
/// `output`; why not, in words, when the stream is one the copy declines
/// (nothing is written then).
pub fn run(
    reader: &mut dyn RewindableRead,
    sound: Sound,
    target: Target,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<Option<String>, ConvertError> {
    let length = length_of(reader)?;
    let chunk = Options::default().source_chunk;
    let mut copy = SoundCopy::new(sound, target, &context.options.copy, length, chunk, false);
    loop {
        match copy.advance(output)? {
            SoundStep::Need { offset, length } => {
                let bytes = fetch(reader, offset, length)?;
                copy.feed(offset, bytes)
                    .map_err(|message| ConvertError::Io(std::io::Error::other(message)))?;
            }
            SoundStep::Wrote => {}
            SoundStep::Done => break,
            SoundStep::Declined(why) => return Ok(Some(why)),
        }
    }
    unused_settings(sound.name(), context);
    let said = copy.said();
    for warning in said.warnings {
        context.warning(warning);
    }
    for loss in said.losses {
        context.loss(name, Location::default(), loss);
    }
    for (offset, bytes, what) in said.amendments {
        context.amend(offset, bytes, what);
    }
    Ok(None)
}

/// A pair from a sound file into a container that holds its frames.
pub struct SoundPair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    sound: Sound,
    target: Target,
    fidelity: Fidelity,
}

impl SoundPair {
    fn new(sound: Sound, target: Target) -> SoundPair {
        let from = match sound {
            Sound::Mp3 => &formats::MP3,
            Sound::Aac => &formats::AAC,
        };
        let to = match target {
            Target::Iso(Brand::Mp4) => &formats::MP4,
            Target::Iso(Brand::Mov) => &formats::MOV,
            Target::Iso(Brand::M4a) => &formats::M4A,
            Target::Matroska => &formats::MKV,
        };
        let mut text = copied(sound, target);
        let declined = declined_streams(sound);
        // `--codec copy` refuses what it cannot copy.
        text.push_str(&if to.id == formats::M4A.id {
            format!("; {declined} is refused")
        } else {
            format!("; {declined} is decoded and its samples written as FLAC, without loss")
        });
        SoundPair {
            name: Box::leak(format!("{}-to-{}", from.id, to.id).into_boxed_str()),
            from,
            to,
            sound,
            target,
            fidelity: Fidelity::Conditional(Box::leak(text.into_boxed_str())),
        }
    }

    /// What the pair is made of, for a copy run a step at a time
    /// (`converters::sliced`).
    pub(crate) fn route(&self) -> (Sound, Target) {
        (self.sound, self.target)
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

    /// The sound of a stream the copy declines, decoded and written as
    /// FLAC, whose frames the container's own pair takes.
    fn as_flac(
        &self,
        reader: &mut dyn RewindableRead,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let flac = formats::FLAC.id;
        let decode = crate::converters::audio::pairs()
            .iter()
            .find(|pair| pair.from.id == self.from.id && pair.to.id == flac)
            .map(|pair| pair.entry());
        let hold = crate::converters::media::pairs()
            .map(|pair| pair.entry())
            .chain(crate::converters::media::crossing_entries())
            .find(|entry| entry.from.id == flac && entry.to.id == self.to.id);
        let (Some(decode), Some(hold)) = (decode, hold) else {
            return Err(ConvertError::Unsupported(
                "the stream cannot be copied, and this build does not decode it".to_string(),
            ));
        };
        reader.rewind()?;
        let mut held = Vec::new();
        let input = Input::Rewindable(reader);
        decode.converter.convert(input, &mut held, context)?;
        let amendments = std::mem::take(&mut context.amendments);
        crate::event::amend_bytes(&mut held, &amendments);
        let mut held = Cursor::new(held);
        let input = Input::Rewindable(&mut held);
        hold.converter.convert(input, output, context)
    }
}

impl Converter for SoundPair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut reader = input.into_rewindable()?;
        let declined = run(
            &mut reader,
            self.sound,
            self.target,
            self.name,
            output,
            context,
        )?;
        let Some(why) = declined else {
            return Ok(());
        };
        if self.target == Target::Iso(Brand::M4a) {
            return Err(refused(self.sound, &why));
        }
        self.as_flac(&mut reader, output, context)?;
        context.loss(
            self.name,
            Location::default(),
            format!(
                "the {} stream is not copied as it is: {why}; it was decoded and its samples written as FLAC",
                self.sound.name()
            ),
        );
        Ok(())
    }

    /// The source is no container, but what is written is a stream copy:
    /// a second one after it could take the frames nowhere this module's
    /// pairs do not.
    fn copies_streams(&self) -> bool {
        true
    }

    /// A pair out of the container would decode what the source's own
    /// pair decodes directly.
    fn ends_plans(&self) -> bool {
        true
    }

    fn options(&self, _from: &'static Format, _to: &'static Format) -> Vec<Setting> {
        let mut options = vec![Setting::StripMetadata, Setting::Start, Setting::End];
        if let Target::Iso(brand) = self.target {
            options.push(Setting::Layout);
            if brand == Brand::M4a {
                options.push(Setting::Codec);
            }
        }
        options
    }
}

/// The refusal of `--codec copy` for a stream that is not copied.
pub fn refused(sound: Sound, why: &str) -> ConvertError {
    ConvertError::Unsupported(format!(
        "codec copy: the {} stream is not copied into M4A as it is ({why}); codec {} encodes it",
        match sound {
            Sound::Mp3 => "MP3",
            Sound::Aac => "ADTS",
        },
        AudioCodec::Aac.name()
    ))
}

/// Every pair of this module that the registry lists, built once.
pub fn pairs() -> &'static [SoundPair] {
    static PAIRS: OnceLock<Vec<SoundPair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let targets = [
            Target::Matroska,
            Target::Iso(Brand::Mp4),
            Target::Iso(Brand::Mov),
        ];
        [Sound::Mp3, Sound::Aac]
            .into_iter()
            .flat_map(|sound| targets.map(|target| SoundPair::new(sound, target)))
            .collect()
    })
}

/// The pairs that copy a sound file's frames into M4A, whatever else
/// joins the two formats: what `--codec copy` takes, and a copy that
/// never encodes.
fn into_m4a_pairs() -> &'static [(SoundPair, OnceLock<Entry>); 2] {
    static PAIRS: OnceLock<[(SoundPair, OnceLock<Entry>); 2]> = OnceLock::new();
    PAIRS.get_or_init(|| {
        [Sound::Mp3, Sound::Aac].map(|sound| {
            let pair = SoundPair::new(sound, Target::Iso(Brand::M4a));
            (pair, OnceLock::new())
        })
    })
}

pub fn into_m4a(from: &Format) -> Option<&'static Entry> {
    let (pair, entry) = into_m4a_pairs()
        .iter()
        .find(|(pair, _)| pair.from.id == from.id)?;
    Some(entry.get_or_init(|| pair.entry()))
}

/// The pair of this module that `entry` is, when it is one.
pub(crate) fn pair_of(entry: &Entry) -> Option<&'static SoundPair> {
    let is = |pair: &&'static SoundPair| std::ptr::addr_eq(entry.converter, *pair);
    pairs()
        .iter()
        .chain(into_m4a_pairs().iter().map(|(pair, _)| pair))
        .find(is)
}
