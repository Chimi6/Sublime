//! MP3 copied, not decoded, out of a container (MP4, MOV, M4A, 3GP,
//! Matroska, WebM, MPEG-TS) into an MP3 file. The frames are the
//! source's byte for byte; what is made here is what goes before them:
//! an ID3 tag of the source's tags, and the frame that describes the
//! stream (`io::mp3::description`), whose delay and padding say in an
//! MP3's own way what the container's edit list or codec delay says: the
//! samples a player leaves out at the start and the end. The pairs into
//! MP3 run this first and decode and encode only what it declines: a
//! track of another codec, or a stream an MP3 file cannot hold as one.
//!
//! The packets come from the reading the decoding runs, as
//! `converters::aac_copy`'s do. They are read twice: once to choose the
//! frames and count them, so that the description is right when it is
//! written and a stream that has to be declined is declined before
//! anything is, and once to copy them.
//!
//! `--start` and `--end` cut at whole frames, with enough of them before
//! the start for the first one asked for to decode whole (its data may
//! begin in the frames before it, and its filters overlap them). The
//! description's delay and padding cover what is over, so a player that
//! reads them plays the stretch to the sample. The delay it can state is
//! about four frames; at a low bitrate the data may begin further back,
//! and then the copy starts that much early, and says so.

use std::collections::VecDeque;
use std::io::Write;

use crate::audio::decode::{Coding, Reading, Step};
use crate::converter::{ConvertError, Fidelity, Location, RewindableRead};
use crate::converters::aac_copy::{Copied, next_step, reading, unused_settings};
use crate::event::Context;
use crate::io::id3::{MAX_TAG_BYTES, write_id3};
use crate::io::mp3::description::{BYTES, Description, Extension, MOST, Tally, cuts, header_for};
use crate::io::mp3::header::Header;
use crate::io::mp3::{DECODER_DELAY, decode};
use crate::media::options::CopyOptions;

/// What a copy keeps and loses.
const COPY: &str = "an MP3 track (the first, or --audio-track's) is copied frame for frame, not decoded, behind a description frame that states its length and, from the source's edit list or codec delay, the samples a player cuts from its start and end (a cut of fewer than 529 samples at the start, or at the end alone, cannot be stated there and is a loss); --start and --end cut at whole frames, the description stating the exact stretch; tags and pictures go into an ID3 tag; other tracks are left out; a track of another codec, or one whose frames change sample rate or are free format of uneven lengths, is decoded and encoded again";

/// The most samples a description cuts from the start and from the end.
const MOST_LEAD: u64 = MOST + DECODER_DELAY;
pub(crate) const MOST_TAIL: u64 = MOST - DECODER_DELAY;

/// The packets asked for before the one a start falls in: the data of a
/// frame may begin 511 bytes back (255 below MPEG-1), eleven of the
/// smallest frames.
pub(crate) const PREROLL: u32 = 16;

/// The frames held while the one a stretch starts in is looked for.
const MOST_AHEAD: usize = 64;

/// The longest free-format frame readers look for (`io::mp3::reader`).
const MOST_FREE: usize = (1 << 13) - 1;

/// The fidelity of the pairs into MP3 from a container: a copy of an MP3
/// track, any other decoded and encoded, which loses what `decoded` says.
/// `holds`: the container is one that MP3 is put in; one that is not
/// (WebM) is as lossy as its other tracks.
pub fn fidelity(decoded: &Fidelity, holds: bool) -> Fidelity {
    let text = decoded.description().unwrap_or("");
    let text = Box::leak(format!("{COPY}: {text}").into_boxed_str());
    if holds {
        Fidelity::Conditional(text)
    } else {
        Fidelity::Lossy(text)
    }
}

/// Says why the sound was decoded and encoded and not copied, once it
/// was.
pub fn declined(name: &'static str, why: Option<String>, context: &mut Context<'_>) {
    if let Some(why) = why {
        context.loss(
            name,
            Location::default(),
            format!("{why}: it was decoded and encoded again as MP3, with loss"),
        );
    }
}

/// One frame of a packet.
pub(crate) struct Piece<'p> {
    pub(crate) header: Header,
    /// Its bytes, as many as the packet has.
    bytes: &'p [u8],
    /// The bytes its header says it takes.
    whole: usize,
    /// Samples of the packet's frames before it.
    before: u64,
}

/// Splits packets into the frames of one stream. Both passes run one,
/// so that they find the same frames.
#[derive(Default)]
pub(crate) struct Splitter {
    /// The stream's first frame's header.
    pub(crate) first: Option<Header>,
    /// A free-format stream's frame length, without padding.
    free: Option<usize>,
    /// Frames of damaged headers and bytes that are no frame, passed
    /// over as a decoder of the container's packets passes over them.
    damaged: u64,
    stray: u64,
}

fn header_at(packet: &[u8], at: usize) -> Option<Header> {
    let field = packet.get(at..at.checked_add(4)?)?;
    let header = Header::parse([field[0], field[1], field[2], field[3]])?;
    (header.layer == 3).then_some(header)
}

impl Splitter {
    /// Hands `take` each frame of `packet`; an error is why the stream
    /// cannot be copied.
    pub(crate) fn split(
        &mut self,
        packet: &[u8],
        take: &mut dyn FnMut(Piece<'_>),
    ) -> Result<(), String> {
        let mut at = 0;
        let mut before = 0u64;
        while let Some(header) = header_at(packet, at) {
            let left = packet.len() - at;
            let whole = header.frame_bytes().unwrap_or(left);
            let given = whole.min(left);
            let piece = Piece {
                header,
                bytes: &packet[at..at + given],
                whole,
                before,
            };
            before += header.samples() as u64;
            at += given;
            let first = *self.first.get_or_insert(header);
            if !first.same_stream(&header) {
                // Another stream's frame ends where the packet or the
                // next frame says it does; a damaged header does not.
                let ends =
                    given == whole && (at == packet.len() || header_at(packet, at).is_some());
                if ends {
                    return Err(
                        "the MP3 track changes sample rate or MPEG version on the way".to_string(),
                    );
                }
                self.damaged += 1;
                continue;
            }
            if whole < header.main_offset() {
                self.damaged += 1;
                continue;
            }
            if header.bitrate_index == 0 {
                self.free_format(&first, &header, whole)?;
            }
            take(piece);
        }
        self.stray += (packet.len() - at) as u64;
        Ok(())
    }

    /// Checks a free-format frame, whose length an MP3 file has no way
    /// to say: a reader finds it as the one distance between headers.
    fn free_format(&mut self, first: &Header, header: &Header, whole: usize) -> Result<(), String> {
        let base = whole - usize::from(header.padding);
        let known = *self.free.get_or_insert(base);
        let fits = (first.main_offset() + BYTES..MOST_FREE).contains(&base);
        if known != base || !fits || first.mode != header.mode {
            return Err(
                "the MP3 track is free format, and its frames are not of one length that an MP3 file's reader finds"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// A frame of the first pass.
struct Held {
    index: u64,
    /// The frame of the decode line it starts at, and how many it is.
    at: u64,
    samples: u64,
    header: Header,
    bytes: Vec<u8>,
    /// Bytes the source lacks of its end.
    missing: usize,
}

impl Held {
    /// How many bytes before the frame its data begins.
    fn reaches_back(&self) -> usize {
        let from = self.header.main_offset() - self.header.side_bytes();
        let side = self.bytes.get(from..).unwrap_or(&[]);
        decode::read_side(&self.header, side).map_or(0, |side| side.main_data_begin)
    }

    /// The bytes of data it holds, for itself and the frames after.
    fn room(&self) -> usize {
        self.bytes.len().saturating_sub(self.header.main_offset())
    }
}

/// The stretch of the decode line the copy is to play.
pub(crate) struct Wanted {
    pub(crate) first: u64,
    pub(crate) last: Option<u64>,
    /// `--start` and `--end` were given: no more frames than the stretch
    /// needs.
    pub(crate) starts: bool,
    pub(crate) ends: bool,
}

/// The first pass: which frames are copied, and what is said of them.
pub(crate) struct Choice {
    pub(crate) wanted: Wanted,
    /// Frames seen so far.
    seen: u64,
    /// Frames before the one the stretch starts in.
    ahead: VecDeque<Held>,
    /// The index of the first frame copied, and the decode-line frame it
    /// starts at.
    pub(crate) begin: Option<(u64, u64)>,
    /// Nothing more is copied.
    over: bool,
    pub(crate) tally: Tally,
    /// Samples the copied frames decode to: all, those before the
    /// stretch, and up to its end.
    samples: u64,
    pub(crate) lead: u64,
    end: u64,
    /// Where on the decode line the last frame copied ends.
    pub(crate) reached: u64,
    filled: u64,
    /// The bitrate indexes of the slowest and the fastest frame.
    slowest: u8,
    fastest: u8,
}

impl Choice {
    pub(crate) fn new(wanted: Wanted) -> Choice {
        Choice {
            wanted,
            seen: 0,
            ahead: VecDeque::new(),
            begin: None,
            over: false,
            tally: Tally::default(),
            samples: 0,
            lead: 0,
            end: 0,
            reached: 0,
            filled: 0,
            slowest: u8::MAX,
            fastest: 0,
        }
    }

    /// The stream's next frame, which starts at `at` on the decode line.
    pub(crate) fn frame(&mut self, piece: &Piece<'_>, at: u64) {
        let index = self.seen;
        self.seen += 1;
        if self.over {
            return;
        }
        let mut bytes = piece.bytes.to_vec();
        bytes.resize(piece.whole, 0);
        let held = Held {
            index,
            at,
            samples: piece.header.samples() as u64,
            header: piece.header,
            missing: piece.whole - piece.bytes.len(),
            bytes,
        };
        if self.begin.is_some() {
            return self.add(&held);
        }
        let holds_start = held.at + held.samples > self.wanted.first;
        self.ahead.push_back(held);
        if holds_start {
            self.start();
        } else if self.ahead.len() > MOST_AHEAD {
            self.ahead.pop_front();
        }
    }

    /// The last frame held is the one the stretch starts in: settles the
    /// first frame copied.
    fn start(&mut self) {
        let ahead = std::mem::take(&mut self.ahead);
        let Some(target) = ahead.back() else {
            return;
        };
        // The samples before the stretch when the copy begins at each.
        let mut lead = self.wanted.first.saturating_sub(target.at);
        let mut leads = vec![lead; ahead.len()];
        for place in (0..ahead.len() - 1).rev() {
            lead += ahead[place].samples;
            leads[place] = lead;
        }
        let mut begin = 0;
        if self.wanted.starts || ahead[0].index > 0 || leads[0] > MOST_LEAD {
            // The granule before the stretch's first frame has to decode
            // (one frame of MPEG-1, two below), and so its data to be
            // there.
            let settled = (ahead.len() - 1).saturating_sub(3 - target.header.granules());
            let mut lacks = ahead[settled].reaches_back();
            begin = settled;
            while begin > 0 && (lacks > 0 || leads[begin] < DECODER_DELAY) {
                begin -= 1;
                lacks = lacks.saturating_sub(ahead[begin].room());
            }
        }
        self.lead = leads[begin];
        self.begin = Some((ahead[begin].index, ahead[begin].at));
        for held in ahead.iter().skip(begin) {
            self.add(held);
        }
    }

    /// Copies a frame, unless it lies past the end.
    fn add(&mut self, held: &Held) {
        let ends = held.at + held.samples;
        if let Some(last) = self.wanted.last {
            let spare = if self.wanted.ends { 0 } else { MOST_TAIL };
            if held.at >= last && (self.wanted.ends || ends - last > spare) {
                self.over = true;
                return;
            }
        }
        let last = self.wanted.last.unwrap_or(u64::MAX);
        if held.at < last {
            self.end = self.samples + held.samples.min(last - held.at);
        }
        self.samples += held.samples;
        self.reached = ends;
        self.tally.add(&held.bytes);
        self.filled += u64::from(held.missing > 0);
        self.slowest = self.slowest.min(held.header.bitrate_index);
        self.fastest = self.fastest.max(held.header.bitrate_index);
    }

    /// Samples before the stretch that a description cannot have a
    /// player leave out.
    fn early(&self) -> u64 {
        self.lead.saturating_sub(MOST_LEAD)
    }

    /// Samples after the stretch.
    pub(crate) fn tail(&self) -> u64 {
        self.samples - self.end.min(self.samples)
    }
}

/// Copies the MP3 track of the container file `reader` holds into an MP3
/// file.
pub fn into_mp3(
    reader: &mut dyn RewindableRead,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<Copied, ConvertError> {
    let changed = || ConvertError::Malformed {
        location: Location::default(),
        message: "the file changed while it was read".to_string(),
    };
    let mut first_pass = reading(reader, PREROLL, context)?;
    let mut splitter = Splitter::default();
    let mut choice: Option<Choice> = None;
    let mut trim = 0;
    let mut trimmed = 0u64;
    loop {
        match next_step(&mut first_pass, reader)? {
            Step::Need { .. } | Step::Chunk => {}
            Step::Info => {
                let Some(described) = first_pass.described() else {
                    return Err(changed());
                };
                if described.coding != Coding::Mp3 {
                    let codec = described.coding.name();
                    return Ok(Copied::Declined(Some(format!(
                        "the audio track ({codec}) is not MP3"
                    ))));
                }
                let Some(wanted) = wanted(&first_pass, &context.options.copy) else {
                    return Ok(Copied::Declined(None));
                };
                choice = Some(Choice::new(wanted));
            }
            Step::Packet => {
                let Some(choice) = choice.as_mut() else {
                    return Err(changed());
                };
                let (packet, at, _) = first_pass.packet();
                let split = splitter.split(packet, &mut |piece| {
                    choice.frame(&piece, at.saturating_add(piece.before));
                });
                if let Err(why) = split {
                    return Ok(Copied::Declined(Some(why)));
                }
                trimmed += u64::from(trim > 0);
                trim = first_pass.packet_trim();
            }
            Step::Done => break,
        }
    }
    let past =
        || ConvertError::Unsupported("the start is at or past the end of the audio".to_string());
    if splitter.first.is_none() && context.options.copy.start.is_some() {
        return Err(past());
    }
    let (Some(mut choice), Some(header)) = (choice, splitter.first) else {
        return Ok(Copied::Declined(Some(
            "the MP3 track holds no MP3 frame".to_string(),
        )));
    };
    let Some((begin, begin_at)) = choice.begin else {
        return Err(past());
    };
    if !choice.over {
        // What the file says to drop from the end of the last packet.
        choice.end = choice.end.min(choice.samples.saturating_sub(trim));
    }
    let mut losses = first_pass.beside().left_out;
    for left in &mut losses {
        // The reading words it for a decoding.
        *left = left.replace("one audio track is decoded", "one is copied");
    }
    losses.extend(first_pass.warnings().iter().cloned());
    say_damage(&splitter, &choice, trimmed, &mut losses);

    unused_settings("MP3", context);
    let container_rate = first_pass.info().map_or(0, |info| info.sample_rate);
    if container_rate != header.sample_rate() {
        context.warning(format!(
            "the source states {container_rate} Hz for its MP3 track, whose frames are {} Hz: an MP3 file plays at the frames' rate",
            header.sample_rate()
        ));
    }
    let constant = choice.slowest == choice.fastest;
    let (header, length) = header_for(&header, constant, splitter.free);
    let (lead, tail) = (choice.lead, choice.tail());
    let stated = cuts(lead.min(MOST_LEAD), tail.min(MOST_TAIL));
    let slowest = Header {
        bitrate_index: choice.slowest.min(14),
        ..header
    };
    let description = Description {
        header,
        length,
        constant,
        kilobits: slowest.bitrate() / 1000,
        tally: Some(&choice.tally),
        quality: None,
        extension: stated.map(|(delay, padding)| Extension {
            delay,
            padding,
            lowpass: 0,
        }),
    };
    write_tags(&first_pass, name, output, context)?;
    output.write_all(&description.frame())?;

    // The second pass: the chosen frames, as they are.
    let mut second_pass = reading(reader, PREROLL, context)?;
    let mut splitter = Splitter::default();
    let mut index = 0;
    let mut frames = Vec::new();
    let past = begin + choice.tally.frames;
    while index < past {
        match next_step(&mut second_pass, reader)? {
            Step::Need { .. } | Step::Chunk | Step::Info => {}
            Step::Packet => {
                let (packet, _, _) = second_pass.packet();
                frames.clear();
                let split = splitter.split(packet, &mut |piece| {
                    if (begin..past).contains(&index) {
                        frames.extend_from_slice(piece.bytes);
                        let missing = piece.whole - piece.bytes.len();
                        frames.resize(frames.len() + missing, 0);
                    }
                    index += 1;
                });
                split.map_err(|_| changed())?;
                output.write_all(&frames)?;
            }
            Step::Done => return Err(changed()),
        }
    }

    for loss in losses {
        context.loss(name, Location::default(), loss);
    }
    say_edges(
        &second_pass,
        &choice,
        begin_at,
        stated.is_some(),
        name,
        context,
    );
    Ok(Copied::Done)
}

/// The stretch of the decode line asked for, as the reading settles it;
/// none when the track cannot be decoded, and so not counted.
pub(crate) fn wanted(reading: &Reading, copy: &CopyOptions) -> Option<Wanted> {
    let (described, info) = (reading.described()?, reading.info()?);
    if !info.decodable {
        return None;
    }
    let rate = f64::from(info.sample_rate);
    let frame_at = |microseconds: u64| (microseconds as f64 / 1e6 * rate).round() as u64;
    let last = match (copy.end.map(frame_at), described.frames) {
        (Some(end), Some(frames)) => Some(end.min(frames)),
        (end, frames) => end.or(frames),
    };
    let lead = described.lead;
    Some(Wanted {
        first: lead.saturating_add(copy.start.map_or(0, frame_at)),
        last: last.map(|last| lead.saturating_add(last)),
        starts: copy.start.is_some(),
        ends: copy.end.is_some(),
    })
}

/// Writes the source's tags ahead of the stream.
fn write_tags(
    reading: &Reading,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let metadata = reading.beside().metadata;
    if context.options.copy.strip_metadata || metadata.is_empty() {
        return Ok(());
    }
    let tag = write_id3(&metadata);
    if tag.len() > MAX_TAG_BYTES {
        context.loss(
            name,
            Location::default(),
            "the tags and pictures are too large for an ID3 tag and are dropped".to_string(),
        );
        return Ok(());
    }
    output.write_all(&tag)?;
    Ok(())
}

/// What was wrong with the source's frames.
fn say_damage(splitter: &Splitter, choice: &Choice, trimmed: u64, losses: &mut Vec<String>) {
    let counted = [
        (
            splitter.damaged,
            "damaged MP3 frames are left out, and the sound after each comes that much earlier",
        ),
        (
            splitter.stray,
            "bytes of the track are no MP3 frame and are left out",
        ),
        (
            choice.filled,
            "MP3 frames cut short in the source are filled out with zeros",
        ),
        (
            trimmed,
            "packets before the last are cut short by the source, which an MP3 file cannot say: they play whole",
        ),
    ];
    for (count, what) in counted {
        if count > 0 {
            losses.push(format!("{count} {what}"));
        }
    }
}

/// Says where the copy starts and ends: for a cut the real times, and
/// else what a player plays that the source cut. `stated`: the
/// description has a delay and a padding.
fn say_edges(
    reading: &Reading,
    choice: &Choice,
    begin_at: u64,
    stated: bool,
    name: &'static str,
    context: &mut Context<'_>,
) {
    let (Some(described), Some(info)) = (reading.described(), reading.info()) else {
        return;
    };
    let (lead, tail, early) = (choice.lead, choice.tail(), choice.early());
    let seconds =
        |frame: u64| (frame as f64 - described.lead as f64) / f64::from(info.sample_rate.max(1));
    if choice.wanted.starts || choice.wanted.ends {
        let whole = format!(
            "the copy is cut at whole MP3 frames: it runs from {:.3} s to {:.3} s of the source",
            seconds(begin_at),
            seconds(choice.reached)
        );
        let played = if stated {
            format!(
                "; its description frame has a player play {:.3} s to {:.3} s",
                seconds(begin_at + lead - early),
                seconds(choice.reached.saturating_sub(tail))
            )
        } else {
            " (so near its start that the description frame of an MP3 cannot state the exact stretch)"
                .to_string()
        };
        context.warning(whole + &played);
        if early > 0 {
            context.warning(format!(
                "the cut plays from {:.3} s before the start asked for, and may be silent until then: the data of its first frames begins further back than the description frame of an MP3 can have a player leave out",
                early as f64 / f64::from(info.sample_rate.max(1))
            ));
        }
        return;
    }
    if choice.over || begin_at > 0 {
        context.warning(
            "MP3 frames that the source's edit list leaves out whole are not copied".to_string(),
        );
    }
    let exact = stated && early == 0 && tail <= MOST_TAIL;
    if !exact && (lead, tail) != (0, 0) {
        context.loss(
            name,
            Location::default(),
            format!(
                "the source cuts {lead} samples from the start and {tail} from the end, which the description frame of an MP3 cannot state in full: a player plays what it is not told to leave out"
            ),
        );
    }
}
