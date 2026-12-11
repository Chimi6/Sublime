//! A stream copy out of Matroska, WebM, Ogg or MPEG-TS for a host that
//! holds neither the file read nor the file written: a browser copying
//! a `File` of a gigabyte. The pairs are `converters::media`'s, and so
//! is every byte written: the same demuxer, filter and muxer run, a
//! step at a time, over `media::stream::slices` (a `Window` of the
//! source fed slice by slice, a `Recorder` that hands the output over
//! as pieces: bytes made here, and ranges of the source for the frames
//! that are runs of it).
//!
//! `Sliced::advance` runs until the source has to be fed (`Need`), the
//! pieces made so far should be taken (`More`), or the file is whole
//! (`Done`). Memory is the window (a slice or two of the source), the
//! pieces not yet taken, and what the muxer keeps to write its index
//! (an MP4's sample tables, Matroska's cues): none of it grows with the
//! media's bytes.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use crate::audio::Source;
use crate::converter::ConvertError;
use crate::converters::container::{self, NotStarted};
use crate::converters::media::{self as pairs, Container, Route};
use crate::format::Format;
use crate::io::flac::stream::FlacStreamWriter;
use crate::io::isobmff::mux::{Brand, Mp4Writer, PacketTime};
use crate::io::matroska::{MatroskaMuxer, MatroskaReader};
use crate::io::mpegts::MpegTsReader;
use crate::io::ogg::{OggReader, OggWriter};
use crate::media::options::{CopyOptions, Layout, StreamsUnsupported};
use crate::media::stream::bridge::Pull;
use crate::media::stream::filter::{Filter, MediaOptions};
use crate::media::stream::slices::{Front, Piece, Recorder, Tape, Window};
use crate::media::stream::{Header, MediaError, MediaSink, Notes, Packet, Steps, Track, awaits};
use crate::media::{self, Data, Demuxer};

/// The pieces are to be taken when this many bytes of them wait.
const BATCH_BYTES: usize = 4 << 20;

/// And when this many pieces wait.
const BATCH_PIECES: usize = 4096;

/// How a copy is run.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    /// Whether the output's pieces are kept to be taken (`take`), or
    /// only measured: a first pass that learns the file's size and what
    /// to write over its start.
    pub keep: bool,
    /// The least bytes of a frame planned as a range of the source
    /// rather than copied through; zero plans none.
    pub least: usize,
    /// The bytes of the source asked for at a time.
    pub chunk: u64,
    /// Makes every read of the source wait once (`Window::reluctant`):
    /// for tests.
    #[doc(hidden)]
    pub reluctant: bool,
}

/// Why `advance` stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Feed these bytes of the source, then advance again.
    Need { offset: u64, length: u64 },
    /// Take the pieces made so far, then advance again.
    More,
    /// The file is whole: take the last pieces and the `outcome`.
    Done,
}

/// What a finished copy has to say.
#[derive(Debug, Default)]
pub struct Outcome {
    /// The pair that ran (`mkv-to-mp4`).
    pub name: &'static str,
    pub warnings: Vec<String>,
    pub losses: Vec<String>,
    /// What to write over the output now that its end is known, in
    /// order: each an offset and the bytes that go there.
    pub amendments: Vec<(u64, Vec<u8>)>,
    /// The output's length.
    pub size: u64,
}

/// A copy that failed, and what was said before it did.
#[derive(Debug)]
pub struct Failed {
    pub error: ConvertError,
    pub warnings: Vec<String>,
    pub losses: Vec<String>,
    /// The copy was refused for streams the target cannot hold: the
    /// refusal a conversion hands its caller as an event, whose words
    /// are the error's.
    pub refusal: Option<Box<StreamsUnsupported>>,
}

impl Failed {
    fn plain(error: ConvertError) -> Failed {
        Failed {
            error,
            warnings: Vec::new(),
            losses: Vec::new(),
            refusal: None,
        }
    }

    fn refused(refusal: StreamsUnsupported) -> Failed {
        Failed {
            error: ConvertError::Unsupported(refusal.to_string()),
            warnings: Vec::new(),
            losses: Vec::new(),
            refusal: Some(Box::new(refusal)),
        }
    }
}

/// What a muxer wants written over the output's start: each an offset
/// and the bytes that go there. Shared between the muxer's sink, which
/// the filter keeps, and the copy.
type Amendments = Rc<RefCell<Vec<(u64, Vec<u8>)>>>;

/// A demuxer that tells the window of each step it takes, so that what
/// was fed for the step is let go.
struct Stepped {
    reader: Box<dyn Steps>,
    window: Rc<RefCell<Window>>,
}

impl Stepped {
    /// A step that came back whole while a read was still waiting
    /// passed over the wait: its output would not be the file's.
    fn settled<T>(&mut self, result: Result<T, MediaError>) -> Result<T, MediaError> {
        let value = result?;
        let mut window = self.window.borrow_mut();
        if window.waits() {
            return Err(MediaError::Io(io::Error::other(
                "a read that waited for more of the file was passed over",
            )));
        }
        window.progress();
        Ok(value)
    }
}

impl Steps for Stepped {
    fn step(&mut self, sink: &mut dyn MediaSink) -> Result<bool, MediaError> {
        let stepped = self.reader.step(sink);
        self.settled(stepped)
    }

    fn end(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        let ended = self.reader.end(sink);
        self.settled(ended)
    }

    fn take_notes(&mut self) -> Notes {
        self.reader.take_notes()
    }
}

/// The muxer at the end of a copy between two stream containers.
enum Tail {
    Matroska { muxer: MatroskaMuxer, tape: Tape },
    Ogg(OggWriter<'static>),
    Flac(FlacStreamWriter<'static>),
}

/// `Tail` as the filter's sink, leaving what the muxer wants written
/// over the output's start where the copy finds it.
struct Ending {
    tail: Tail,
    amendments: Amendments,
}

impl MediaSink for Ending {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        match &mut self.tail {
            Tail::Matroska { muxer, tape } => muxer.start(tape, header),
            Tail::Ogg(writer) => writer.start(header),
            Tail::Flac(writer) => writer.start(header),
        }
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        match &mut self.tail {
            Tail::Matroska { muxer, tape } => muxer.packet(tape, packet),
            Tail::Ogg(writer) => writer.packet(packet),
            Tail::Flac(writer) => writer.packet(packet),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        let mut amendments = self.amendments.borrow_mut();
        match &mut self.tail {
            Tail::Matroska { muxer, tape } => {
                muxer.finish(tape)?;
                for (offset, bytes, _) in muxer.amendments() {
                    amendments.push((offset, bytes));
                }
            }
            Tail::Ogg(writer) => writer.finish()?,
            Tail::Flac(writer) => {
                writer.finish()?;
                amendments.extend(writer.amendment());
            }
        }
        Ok(())
    }

    fn done(&self) -> bool {
        match &self.tail {
            Tail::Matroska { .. } => false,
            Tail::Ogg(writer) => writer.done(),
            Tail::Flac(writer) => writer.done(),
        }
    }

    fn notes(&mut self, notes: &mut Notes) {
        match &mut self.tail {
            Tail::Matroska { muxer, .. } => muxer.notes(notes),
            Tail::Ogg(writer) => writer.notes(notes),
            Tail::Flac(writer) => writer.notes(notes),
        }
    }
}

/// Whether a file of `write` holds a track: what the filter asks.
fn accepts(write: Container) -> &'static dyn Fn(&Track) -> bool {
    match write {
        Container::Matroska => &|track| pairs::holds(Container::Matroska, track),
        Container::WebM => &|track| pairs::holds(Container::WebM, track),
        Container::Ogg => &|track| pairs::holds(Container::Ogg, track),
        Container::Opus => &|track| pairs::holds(Container::Opus, track),
        Container::Flac => &|track| pairs::holds(Container::Flac, track),
        Container::MpegTs => &|track| pairs::holds(Container::MpegTs, track),
    }
}

/// A copy between two stream containers: `converters::media::remux`, a
/// step at a time.
struct Passing {
    reader: Stepped,
    filter: Filter<'static>,
    amendments: Amendments,
    /// The id of the format written, for a refusal.
    target: &'static str,
    /// The demuxer has no more, or the filter wants no more.
    read_out: bool,
}

/// The muxer of a copy into MP4, MOV or M4A, once the source's
/// description is known.
struct Writing {
    /// For each of the demuxer's tracks, its number in the file
    /// written.
    tracks: Vec<Option<usize>>,
    writer: Mp4Writer,
    losses: Vec<String>,
}

/// A copy into MP4, MOV or M4A: `converters::media::IntoIso`, a packet
/// at a time.
struct Crossing {
    brand: Brand,
    copy: CopyOptions,
    /// The source is a Matroska file: the tags that describe the file
    /// itself stay behind.
    foreign: bool,
    pull: Pull<'static>,
    /// What is said before anything is read.
    first: Vec<String>,
    writing: Option<Writing>,
}

enum Stage {
    Passing(Box<Passing>),
    Crossing(Box<Crossing>),
    Over,
}

/// One stream copy, run as its source is fed.
pub struct Sliced {
    name: &'static str,
    window: Rc<RefCell<Window>>,
    recorder: Rc<RefCell<Recorder>>,
    stage: Stage,
    outcome: Option<Outcome>,
}

/// A stepping demuxer of a file of `container` that keeps its source.
/// `None` for a FLAC file, whose reader cannot take a step again.
fn reader(container: Container, source: Source<'static>) -> Option<Box<dyn Steps>> {
    Some(match container {
        Container::Matroska | Container::WebM => Box::new(MatroskaReader::owning(source)),
        Container::Ogg | Container::Opus => Box::new(OggReader::owning(source)),
        Container::MpegTs => Box::new(MpegTsReader::owning(source)),
        Container::Flac => return None,
    })
}

fn waits(error: &media::MediaError) -> bool {
    matches!(error, media::MediaError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
}

impl Sliced {
    /// The copy of a file of `length` bytes of `from` into `to` with
    /// `copy`'s options, when it is one of those run this way: out of
    /// Matroska, WebM, Ogg, an Opus file or MPEG-TS, into any container
    /// their pairs write. Nothing is read yet.
    pub fn open(
        from: &Format,
        to: &Format,
        copy: &CopyOptions,
        length: u64,
        settings: Settings,
    ) -> Option<Sliced> {
        let route = pairs::route(from, to)?;
        let mut window = Window::new(length, settings.chunk);
        if settings.reluctant {
            window.reluctant();
        }
        let window = Rc::new(RefCell::new(window));
        let recorder = Rc::new(RefCell::new(Recorder::new(settings.keep)));
        let source = Source::owned(Box::new(Front(window.clone())));
        let tape = || Tape(recorder.clone());
        // A frame is planned as a range only when the plan is kept.
        let least = Some(settings.least).filter(|least| settings.keep && *least > 0);
        let (name, stage) = match route {
            Route::Stream {
                name,
                read,
                write,
                target,
                most,
                id,
                sound_only,
            } => {
                let reader = Stepped {
                    reader: reader(read, source)?,
                    window: window.clone(),
                };
                let tail = match write {
                    Container::Matroska | Container::WebM => {
                        let mut muxer = MatroskaMuxer::new(write == Container::WebM);
                        if let Some(least) = least {
                            muxer.plan(recorder.borrow().claim(), least);
                        }
                        Tail::Matroska {
                            muxer,
                            tape: tape(),
                        }
                    }
                    Container::Ogg | Container::Opus => {
                        Tail::Ogg(OggWriter::owning(Box::new(tape())))
                    }
                    Container::Flac => Tail::Flac(FlacStreamWriter::owning(Box::new(tape()))),
                    Container::MpegTs => return None,
                };
                let amendments = Rc::new(RefCell::new(Vec::new()));
                let ending = Ending {
                    tail,
                    amendments: amendments.clone(),
                };
                let filter = Filter::owning(
                    Box::new(ending),
                    MediaOptions::from_copy(copy),
                    accepts(write),
                    target,
                    most,
                )
                .foreign(pairs::leaves_matroska(read, Some(write)))
                .target(id, sound_only);
                let passing = Passing {
                    reader,
                    filter,
                    amendments,
                    target: id,
                    read_out: false,
                };
                (name, Stage::Passing(Box::new(passing)))
            }
            Route::Iso { name, read, brand } => {
                let reader = Stepped {
                    reader: reader(read, source)?,
                    window: window.clone(),
                };
                let mut pull = Pull::over(Box::new(reader));
                // The fragmented layout gathers a piece before it
                // writes it: its packets go through the muxer. A pass
                // that only measures needs no packet's bytes at all.
                if copy.layout != Some(Layout::Fragmented) {
                    match (least, settings.keep) {
                        (Some(least), _) => pull.ranges(least),
                        (None, false) => pull.ranges(1),
                        (None, true) => {}
                    }
                }
                let mut first = Vec::new();
                if copy.layout == Some(Layout::FastStart) {
                    first.push(
                        "the index is written after the media when the container changes; convert the result into its own format to move it to the front".to_string(),
                    );
                }
                let crossing = Crossing {
                    brand,
                    copy: copy.clone(),
                    foreign: pairs::leaves_matroska(read, None),
                    pull,
                    first,
                    writing: None,
                };
                (name, Stage::Crossing(Box::new(crossing)))
            }
        };
        Some(Sliced {
            name,
            window,
            recorder,
            stage,
            outcome: None,
        })
    }

    /// The pair that runs (`mkv-to-mp4`).
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Takes the source's bytes at `offset`: what the last `Need` asked
    /// for.
    pub fn feed(&mut self, offset: u64, bytes: Vec<u8>) -> Result<(), &'static str> {
        self.window.borrow_mut().feed(offset, bytes)
    }

    /// The pieces made since the last call, in order, and the bytes of
    /// those that are bytes, end to end.
    pub fn take(&mut self) -> (Vec<Piece>, Vec<u8>) {
        self.recorder.borrow_mut().take()
    }

    /// What the finished copy has to say; once, after `Done`.
    pub fn outcome(&mut self) -> Option<Outcome> {
        self.outcome.take()
    }

    /// Bytes of the source fed so far, and the most held at once.
    pub fn read(&self) -> (u64, u64) {
        let window = self.window.borrow();
        (window.fed(), window.peak())
    }

    /// Ranges of the source planned so far, and the bytes they stand
    /// for.
    pub fn copies(&self) -> (u64, u64) {
        self.recorder.borrow().copies()
    }

    fn full(&self) -> bool {
        let (bytes, pieces) = self.recorder.borrow().waiting();
        bytes >= BATCH_BYTES || pieces >= BATCH_PIECES
    }

    /// The range to feed, when `waiting` (an error was a wait for
    /// bytes) and the window names one.
    fn wanted(&mut self, waiting: bool) -> Result<Option<Progress>, ConvertError> {
        if !waiting {
            return Ok(None);
        }
        let need = self.window.borrow_mut().need()?;
        Ok(need.map(|(offset, length)| Progress::Need { offset, length }))
    }

    /// Runs the copy until the source must be fed, the pieces should be
    /// taken, or it is done. After an error the copy is over.
    pub fn advance(&mut self) -> Result<Progress, Failed> {
        let stage = std::mem::replace(&mut self.stage, Stage::Over);
        let (stage, result) = match stage {
            Stage::Passing(mut passing) => {
                let result = self.pass(&mut passing);
                (Stage::Passing(passing), result)
            }
            Stage::Crossing(mut crossing) => {
                let result = self.cross(&mut crossing);
                (Stage::Crossing(crossing), result)
            }
            Stage::Over => (Stage::Over, Ok(Progress::Done)),
        };
        if matches!(result, Ok(Progress::Need { .. } | Progress::More)) {
            self.stage = stage;
        }
        result
    }

    fn pass(&mut self, passing: &mut Passing) -> Result<Progress, Failed> {
        let fail = Failed::plain;
        loop {
            if self.full() {
                return Ok(Progress::More);
            }
            let stepped = if passing.read_out {
                passing.reader.end(&mut passing.filter).map(|()| None)
            } else if passing.filter.done() {
                Ok(Some(false))
            } else {
                passing.reader.step(&mut passing.filter).map(Some)
            };
            match stepped {
                Ok(Some(more)) => passing.read_out = !more,
                Ok(None) => break,
                Err(error) => {
                    let waiting = awaits(&error);
                    if let Some(need) = self.wanted(waiting).map_err(fail)? {
                        return Ok(need);
                    }
                    // The filter's refusal of tracks the target cannot
                    // hold, before any other word of the failure.
                    let unheld = passing.filter.take_refused();
                    if !unheld.is_empty() {
                        let refusal = pairs::stream_refusal(
                            passing.target,
                            &unheld,
                            passing.filter.left_nothing(),
                        );
                        return Err(Failed::refused(refusal));
                    }
                    return Err(fail(error.into()));
                }
            }
        }
        let unheld = passing.filter.take_refused();
        if !unheld.is_empty() {
            let refusal =
                pairs::stream_refusal(passing.target, &unheld, passing.filter.left_nothing());
            return Err(Failed::refused(refusal));
        }
        let mut notes = passing.reader.take_notes();
        passing.filter.notes(&mut notes);
        self.outcome = Some(Outcome {
            name: self.name,
            warnings: notes.warnings,
            losses: notes.losses,
            amendments: std::mem::take(&mut passing.amendments.borrow_mut()),
            size: self.recorder.borrow().position(),
        });
        Ok(Progress::Done)
    }

    fn cross(&mut self, crossing: &mut Crossing) -> Result<Progress, Failed> {
        if crossing.writing.is_none() {
            if let Err(error) = crossing.pull.settle() {
                let fail = |error: ConvertError| Failed {
                    warnings: crossing.first.clone(),
                    ..Failed::plain(error)
                };
                return match self.wanted(waits(&error)).map_err(fail)? {
                    Some(need) => Ok(need),
                    None => Err(fail(error.into())),
                };
            }
            let mut media = crossing.pull.media().clone();
            if crossing.foreign {
                media::carried::keep_what_crosses(&mut media.metadata);
            }
            let mut losses = Vec::new();
            let started =
                container::start_writer(&media, crossing.brand, &crossing.copy, &mut |loss| {
                    losses.push(loss)
                });
            let (writer, tracks) = match started {
                Ok(started) => started,
                Err(NotStarted::Error(error)) => {
                    return Err(Self::crossed_out(crossing, losses, error));
                }
                Err(NotStarted::Refused(refusal)) => {
                    let error = ConvertError::Unsupported(refusal.to_string());
                    let mut failed = Self::crossed_out(crossing, losses, error);
                    failed.refusal = Some(Box::new(refusal));
                    return Err(failed);
                }
            };
            crossing.writing = Some(Writing {
                tracks,
                writer,
                losses,
            });
        }
        let mut tape = Tape(self.recorder.clone());
        loop {
            if self.full() {
                return Ok(Progress::More);
            }
            let packet = match crossing.pull.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(error) => {
                    let waiting = waits(&error);
                    let wanted = match self.wanted(waiting) {
                        Ok(wanted) => wanted,
                        Err(error) => return Err(Self::written_out(crossing, error)),
                    };
                    return match wanted {
                        Some(need) => Ok(need),
                        None => Err(Self::written_out(crossing, error.into())),
                    };
                }
            };
            let Some(writing) = &mut crossing.writing else {
                break;
            };
            let Some(track) = writing.tracks.get(packet.track).copied().flatten() else {
                continue;
            };
            let time = PacketTime {
                dts: packet.dts,
                pts: packet.pts,
                duration: Some(packet.duration),
                keyframe: packet.keyframe,
            };
            let written = match &packet.data {
                Data::Bytes(bytes) => writing.writer.write(track, time, bytes, &mut tape),
                // The muxer counts the packet and writes what comes
                // before it; the bytes themselves are the source's.
                Data::Range { offset, length } => writing
                    .writer
                    .account(track, time, *length, &mut tape)
                    .map(|()| self.recorder.borrow_mut().copy(*offset, *length)),
            };
            if let Err(error) = written {
                return Err(Self::written_out(crossing, error.into()));
            }
        }
        let Some(mut writing) = crossing.writing.take() else {
            return Ok(Progress::Done);
        };
        let finished = match writing.writer.finish(&mut tape) {
            Ok(finished) => finished,
            Err(error) => {
                return Err(Self::crossed_out(crossing, writing.losses, error.into()));
            }
        };
        let notes = crossing.pull.take_notes();
        let mut warnings = std::mem::take(&mut crossing.first);
        warnings.extend(finished.warnings);
        warnings.extend(notes.warnings);
        let mut losses = writing.losses;
        losses.extend(notes.losses);
        self.outcome = Some(Outcome {
            name: self.name,
            warnings,
            losses,
            amendments: finished
                .patches
                .into_iter()
                .map(|patch| (patch.offset, patch.bytes))
                .collect(),
            size: self.recorder.borrow().position(),
        });
        Ok(Progress::Done)
    }

    /// A copy into MP4 that failed once the source was open: what was
    /// left out before it did (`losses`) and what its demuxer tolerated
    /// and lost are still said, as a conversion says them.
    fn crossed_out(
        crossing: &mut Crossing,
        mut losses: Vec<String>,
        error: ConvertError,
    ) -> Failed {
        let notes = crossing.pull.take_notes();
        let mut warnings = std::mem::take(&mut crossing.first);
        warnings.extend(notes.warnings);
        losses.extend(notes.losses);
        Failed {
            error,
            warnings,
            losses,
            refusal: None,
        }
    }

    /// `crossed_out` for a copy that failed among its packets.
    fn written_out(crossing: &mut Crossing, error: ConvertError) -> Failed {
        let losses = crossing
            .writing
            .take()
            .map(|writing| writing.losses)
            .unwrap_or_default();
        Self::crossed_out(crossing, losses, error)
    }
}
