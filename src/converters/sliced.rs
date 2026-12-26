//! A stream copy out of Matroska, WebM, Ogg, MPEG-TS or a FLAC file,
//! and out of MP4, MOV, M4A or 3GP into those, for a host that holds
//! neither the file read nor the file written: a browser copying a
//! `File` of a gigabyte. The pairs are `converters::media`'s, and so
//! is every byte written: the same demuxer, filter and muxer run, a
//! step at a time, over `media::stream::slices` (a `Window` of the
//! source fed slice by slice, a `Recorder` that hands the output over
//! as pieces: bytes made here, and ranges of the source for the frames
//! that are runs of it).
//!
//! An MP4 is read by its index: the boxes are read where they lie (the
//! index may be at the end), a few kilobytes at a time, then the
//! samples by their offsets, the slices that hold each track's next
//! sample kept in hand (`Window::mark`). Into Matroska a sample that
//! will be a range of the source is not read at all (`Drain::blind`).
//!
//! An MP3 file or an ADTS stream goes into a container the same way
//! (`converters::sound_copy`), read twice.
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
use crate::converters::media::{self as pairs, Container, FromIso, Route};
use crate::converters::subtitles::{self, Added, Cueing, Texts};
use crate::format::Format;
use crate::io::flac::stream::{FlacPacketReader, FlacStreamWriter};
use crate::io::isobmff::demux::Mp4Demuxer;
use crate::io::isobmff::mux::{Brand, Mp4Writer, PacketTime};
use crate::io::matroska::{MatroskaMuxer, MatroskaReader};
use crate::io::mpegts::MpegTsReader;
use crate::io::ogg::{OggReader, OggWriter};
use crate::media::options::{CopyOptions, Layout, StreamsUnsupported, SubtitleFile};
use crate::media::stream::bridge::{Drain, Pull};
use crate::media::stream::filter::{Filter, MediaOptions};
use crate::media::stream::slices::{Front, Piece, Reach, Recorder, Tape, Window};
use crate::media::stream::{Header, MediaError, MediaSink, Notes, Packet, Steps, Track, awaits};
use crate::media::{self, Data, Demuxer};

/// The pieces are to be taken when this many bytes of them wait.
const BATCH_BYTES: usize = 4 << 20;

/// And when this many pieces wait.
const BATCH_PIECES: usize = 4096;

/// The most bytes asked for at a time while an MP4's index is read:
/// its boxes are read where they lie, and what is fed for them is held
/// until the index is whole.
const INDEX_CHUNK: u64 = 64 << 10;

/// A copy that leaves tracks out of an MP4 reads across what lies
/// between the kept tracks' samples when it is this short: one read
/// rather than two.
const SPARSE_GAP: u64 = 64 << 10;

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
    texts: Texts,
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
    /// What is said of the file once it is written, last.
    last: Vec<String>,
    /// Subtitle files to put in, until the source's description is known;
    /// then on their way among its packets.
    added: Vec<Added>,
    cueing: Option<Cueing>,
    writing: Option<Writing>,
}

/// A copy out of MP4, MOV, M4A or 3GP: `converters::media::FromIso`,
/// a packet at a time.
struct Draining {
    pair: &'static FromIso,
    options: MediaOptions,
    reach: Reach,
    /// The file's index, once it is read.
    demuxer: Option<Mp4Demuxer>,
    drain: Option<Drain>,
    filter: Filter<'static>,
    texts: Texts,
    amendments: Amendments,
    /// Packets of at least this many bytes are handed on unread
    /// (`Drain::blind`): the muxer names them as ranges or only counts
    /// them.
    blind: Option<u64>,
    /// The bytes asked for at a time once the index is read.
    chunk: u64,
    /// Some tracks are left out: each read asks for the run of the kept
    /// tracks' samples it starts, not for a chunk of the file.
    sparse: bool,
}

/// A FLAC file cut into FLAC: `converters::flac_cut`, which reads
/// the window itself.
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
struct Cutting {
    cut: crate::converters::flac_cut::FlacCut,
    tape: Tape,
}

/// An MP3 file or an ADTS stream into a container:
/// `converters::sound_copy`, which reads the source itself.
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
struct Sounding {
    sound: crate::converters::sound_copy::SoundCopy,
    /// The formats, for a refusal.
    from: &'static str,
    to: &'static str,
    tape: Tape,
}

enum Stage {
    Passing(Box<Passing>),
    Crossing(Box<Crossing>),
    Draining(Box<Draining>),
    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    Cutting(Box<Cutting>),
    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    Sounding(Box<Sounding>),
    Over,
}

/// One stream copy, run as its source is fed.
pub struct Sliced {
    name: &'static str,
    window: Rc<RefCell<Window>>,
    recorder: Rc<RefCell<Recorder>>,
    stage: Stage,
    outcome: Option<Outcome>,
    /// The subtitle files to put in, until the first step reads them, and
    /// what reading them tolerated and lost.
    files: Vec<SubtitleFile>,
    said: Notes,
    /// What a finished copy of a sound file read (`read`), which keeps no
    /// window here.
    read_over: Option<(u64, u64)>,
}

/// A stepping demuxer of a file of `container` that keeps its source.
fn reader(container: Container, source: Source<'static>) -> Box<dyn Steps> {
    match container {
        Container::Matroska | Container::WebM => Box::new(MatroskaReader::owning(source)),
        Container::Ogg | Container::Opus => Box::new(OggReader::owning(source)),
        Container::MpegTs => Box::new(MpegTsReader::owning(source)),
        Container::Flac => Box::new(FlacPacketReader::owning(source)),
    }
}

/// The muxer at the end of a copy into `write`, planning frames of
/// `least` bytes and more as ranges of the source when it can. `None`
/// for MPEG-TS, which is not written.
fn tail(write: Container, recorder: &Rc<RefCell<Recorder>>, least: Option<usize>) -> Option<Tail> {
    let tape = || Tape(recorder.clone());
    Some(match write {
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
        Container::Ogg | Container::Opus => Tail::Ogg(OggWriter::owning(Box::new(tape()))),
        Container::Flac => Tail::Flac(FlacStreamWriter::owning(Box::new(tape()))),
        Container::MpegTs => return None,
    })
}

/// Puts what `said` holds before `warnings` and `losses`, once.
fn put_before(said: &mut Notes, warnings: &mut Vec<String>, losses: &mut Vec<String>) {
    warnings.splice(..0, said.warnings.drain(..));
    losses.splice(..0, said.losses.drain(..));
}

fn waits(error: &media::MediaError) -> bool {
    matches!(error, media::MediaError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
}

impl Sliced {
    /// The copy of a file of `length` bytes of `from` into `to` with
    /// `copy`'s options, when it is one of those run this way: out of
    /// Matroska, WebM, Ogg, an Opus file, MPEG-TS or a FLAC file into
    /// any container their pairs write, and out of MP4, MOV, M4A or 3GP
    /// into those; `None` when the pair the registry plans for the two
    /// formats is another. Nothing is read yet.
    pub fn open(
        from: &'static Format,
        to: &'static Format,
        copy: &CopyOptions,
        length: u64,
        settings: Settings,
    ) -> Option<Sliced> {
        // The pair a conversion runs, and no other: where two pairs
        // join the same formats (M4A into FLAC with the audio family),
        // the copy is made this way only when it is the one planned.
        // A copy never encodes: the codec of a file into M4A is kept
        // unless another is asked for.
        let planned =
            crate::registry::plan_with(from, to, &Default::default(), copy.is_set(), copy, true)
                .ok()?;
        let [hop] = planned.hops.as_slice() else {
            return None;
        };
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if let Some(pair) = crate::converters::sound_copy::pair_of(hop) {
            let (sound, target) = pair.route();
            let (chunk, reluctant) = (settings.chunk, settings.reluctant);
            let recorder = Rc::new(RefCell::new(Recorder::new(settings.keep)));
            let sounding = Sounding {
                sound: crate::converters::sound_copy::SoundCopy::new(
                    sound, target, copy, length, chunk, reluctant,
                ),
                from: from.id,
                to: to.id,
                tape: Tape(recorder.clone()),
            };
            return Some(Sliced {
                name: pair.name,
                window: Rc::new(RefCell::new(Window::new(length, chunk))),
                recorder,
                stage: Stage::Sounding(Box::new(sounding)),
                outcome: None,
                files: Vec::new(),
                said: Notes::default(),
                read_over: None,
            });
        }
        let route = pairs::route(hop)?;
        let mut window = Window::new(length, settings.chunk);
        if settings.reluctant {
            window.reluctant();
        }
        let window = Rc::new(RefCell::new(window));
        let recorder = Rc::new(RefCell::new(Recorder::new(settings.keep)));
        // A FLAC file cut into FLAC is cut to the sample, its edges
        // encoded again, where the build has the codec.
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if let Route::Stream {
            name,
            read: Container::Flac,
            write: Container::Flac,
            ..
        } = &route
            && (copy.start.is_some() || copy.end.is_some())
        {
            let seconds = |microseconds: u64| microseconds as f64 / 1_000_000.0;
            let cut = crate::converters::flac_cut::FlacCut::new(
                window.clone(),
                copy.start.map(seconds),
                copy.end.map(seconds),
                copy.strip_metadata,
            );
            let cutting = Cutting {
                cut,
                tape: Tape(recorder.clone()),
            };
            return Some(Sliced {
                name,
                window,
                recorder,
                stage: Stage::Cutting(Box::new(cutting)),
                outcome: None,
                files: Vec::new(),
                said: Notes::default(),
                read_over: None,
            });
        }
        // A frame is planned as a range only when the plan is kept.
        let least = Some(settings.least).filter(|least| settings.keep && *least > 0);
        // Where the file written holds no subtitles, the option is none of
        // the pair's.
        let takes_text = match &route {
            Route::Stream { write, .. } | Route::FromIso { write, .. } => pairs::holds_text(*write),
            Route::Iso { brand, .. } => *brand != Brand::M4a,
        };
        let files = match takes_text {
            true => copy.subtitles.clone(),
            false => Vec::new(),
        };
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
                let source = Source::owned(Box::new(Front::new(window.clone())));
                let reader = Stepped {
                    reader: reader(read, source),
                    window: window.clone(),
                };
                let tail = tail(write, &recorder, least)?;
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
                    texts: Texts::default(),
                    amendments,
                    target: id,
                    read_out: false,
                };
                (name, Stage::Passing(Box::new(passing)))
            }
            Route::Iso { name, read, brand } => {
                let source = Source::owned(Box::new(Front::new(window.clone())));
                let reader = Stepped {
                    reader: reader(read, source),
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
                // Said of the file once it is written (`cross`), never
                // of a copy refused or failed.
                let mut last = Vec::new();
                if copy.layout == Some(Layout::FastStart) {
                    last.push(pairs::LAYOUT_CROSSED.to_string());
                }
                let crossing = Crossing {
                    brand,
                    copy: copy.clone(),
                    foreign: pairs::leaves_matroska(read, None),
                    pull,
                    last,
                    added: Vec::new(),
                    cueing: None,
                    writing: None,
                };
                (name, Stage::Crossing(Box::new(crossing)))
            }
            Route::FromIso {
                pair,
                write,
                target,
                most,
                sound_only,
            } => {
                let amendments = Rc::new(RefCell::new(Vec::new()));
                let ending = Ending {
                    tail: tail(write, &recorder, least)?,
                    amendments: amendments.clone(),
                };
                let options = MediaOptions::from_copy(copy);
                // Out of the MP4 family: what the file says of itself
                // stays.
                let filter =
                    Filter::owning(Box::new(ending), options, accepts(write), target, most)
                        .foreign(true)
                        .target(pair.to.id, sound_only);
                // Matroska writes a frame it plans as a range, and one it
                // only counts, without its bytes; the other muxers read
                // what they write (a page's checksum, a frame's header).
                let matroska = matches!(write, Container::Matroska | Container::WebM);
                let blind = match (least, settings.keep) {
                    _ if !matroska => None,
                    (Some(least), _) => Some(least as u64),
                    (None, false) => Some(1),
                    (None, true) => None,
                };
                window
                    .borrow_mut()
                    .set_chunk(settings.chunk.min(INDEX_CHUNK));
                let draining = Draining {
                    pair,
                    options,
                    reach: Reach::new(window.clone()),
                    demuxer: None,
                    drain: None,
                    filter,
                    texts: Texts::default(),
                    amendments,
                    blind,
                    chunk: settings.chunk,
                    sparse: false,
                };
                (pair.name, Stage::Draining(Box::new(draining)))
            }
        };
        Some(Sliced {
            name,
            window,
            recorder,
            stage,
            outcome: None,
            files,
            said: Notes::default(),
            read_over: None,
        })
    }

    /// The pair that runs (`mkv-to-mp4`).
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Takes the source's bytes at `offset`: what the last `Need` asked
    /// for.
    pub fn feed(&mut self, offset: u64, bytes: Vec<u8>) -> Result<(), &'static str> {
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if let Stage::Sounding(sounding) = &mut self.stage {
            return sounding.sound.feed(offset, bytes);
        }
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
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if let Stage::Sounding(sounding) = &self.stage {
            return sounding.sound.read();
        }
        if let Some(read) = self.read_over {
            return read;
        }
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
        self.read_files()?;
        let mut result = self.run();
        match &mut result {
            Ok(Progress::Done) => {
                if let Some(outcome) = &mut self.outcome {
                    put_before(&mut self.said, &mut outcome.warnings, &mut outcome.losses);
                }
            }
            Ok(_) => {}
            Err(failed) => put_before(&mut self.said, &mut failed.warnings, &mut failed.losses),
        }
        result
    }

    /// Reads the subtitle files to put in, at the first step.
    fn read_files(&mut self) -> Result<(), Failed> {
        let files = std::mem::take(&mut self.files);
        if files.is_empty() {
            return Ok(());
        }
        let added = match subtitles::read_files(&files, &mut self.said) {
            Ok(added) => added,
            Err(error) => {
                self.stage = Stage::Over;
                let said = std::mem::take(&mut self.said);
                return Err(Failed {
                    warnings: said.warnings,
                    losses: said.losses,
                    ..Failed::plain(error.into())
                });
            }
        };
        match &mut self.stage {
            Stage::Passing(passing) => passing.texts = Texts::new(added),
            Stage::Draining(draining) => draining.texts = Texts::new(added),
            Stage::Crossing(crossing) => crossing.added = added,
            _ => {}
        }
        Ok(())
    }

    fn run(&mut self) -> Result<Progress, Failed> {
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
            Stage::Draining(mut draining) => {
                let result = self.drain(&mut draining);
                (Stage::Draining(draining), result)
            }
            #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
            Stage::Cutting(mut cutting) => {
                let result = self.cutting(&mut cutting);
                (Stage::Cutting(cutting), result)
            }
            #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
            Stage::Sounding(mut sounding) => {
                let result = self.sounding(&mut sounding);
                (Stage::Sounding(sounding), result)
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
                {
                    let mut sink = passing.texts.over(&mut passing.filter);
                    passing.reader.end(&mut sink).map(|()| None)
                }
            } else if passing.filter.done() {
                Ok(Some(false))
            } else {
                {
                    let mut sink = passing.texts.over(&mut passing.filter);
                    passing.reader.step(&mut sink).map(Some)
                }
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
                let fail = Failed::plain;
                return match self.wanted(waits(&error)).map_err(fail)? {
                    Some(need) => Ok(need),
                    None => Err(fail(error.into())),
                };
            }
            let mut media = crossing.pull.media().clone();
            if crossing.foreign {
                media::carried::keep_what_crosses(&mut media.metadata);
            }
            if !crossing.added.is_empty() {
                let added = std::mem::take(&mut crossing.added);
                let cueing = crossing.cueing.insert(Cueing::new(media, added));
                media = cueing.media().clone();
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
            let packet = match &mut crossing.cueing {
                Some(cueing) => cueing.next_packet(&mut crossing.pull),
                None => crossing.pull.next_packet(),
            };
            let packet = match packet {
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
        let mut warnings = finished.warnings;
        warnings.extend(notes.warnings);
        warnings.append(&mut crossing.last);
        let mut losses = writing.losses;
        losses.extend(finished.losses);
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

    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    fn sounding(&mut self, sounding: &mut Sounding) -> Result<Progress, Failed> {
        use crate::converters::sound_copy::SoundStep;
        loop {
            if self.full() {
                return Ok(Progress::More);
            }
            let step = sounding.sound.advance(&mut sounding.tape);
            match step.map_err(Failed::plain)? {
                SoundStep::Need { offset, length } => return Ok(Progress::Need { offset, length }),
                SoundStep::Wrote => {}
                SoundStep::Done => break,
                // A copy never encodes: a conversion decodes such a
                // stream.
                SoundStep::Declined(why) => {
                    return Err(Failed::plain(ConvertError::Unsupported(format!(
                        "the {} stream is not copied into {} as it is ({why}); convert decodes it and writes its samples",
                        sounding.from, sounding.to
                    ))));
                }
            }
        }
        self.read_over = Some(sounding.sound.read());
        let said = sounding.sound.said();
        let amendments = said.amendments.into_iter();
        self.outcome = Some(Outcome {
            name: self.name,
            warnings: said.warnings,
            losses: said.losses,
            amendments: amendments
                .map(|(offset, bytes, _)| (offset, bytes))
                .collect(),
            size: self.recorder.borrow().position(),
        });
        Ok(Progress::Done)
    }

    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    fn cutting(&mut self, cutting: &mut Cutting) -> Result<Progress, Failed> {
        use crate::converters::flac_cut::CutStep;
        if self.full() {
            return Ok(Progress::More);
        }
        match cutting.cut.advance(&mut cutting.tape) {
            Ok(CutStep::Need { offset, length }) => Ok(Progress::Need { offset, length }),
            Ok(CutStep::Done) => {
                let done = cutting.cut.done();
                self.outcome = Some(Outcome {
                    name: self.name,
                    warnings: done.warnings,
                    losses: done.losses,
                    amendments: vec![done.amendment],
                    size: self.recorder.borrow().position(),
                });
                Ok(Progress::Done)
            }
            Err(error) => Err(Failed::plain(error)),
        }
    }

    /// The refusal of a copy out of MP4 for tracks the filter turned
    /// down, if it did.
    fn turned_down(draining: &mut Draining) -> Option<Failed> {
        let unheld = draining.filter.take_refused();
        if unheld.is_empty() {
            return None;
        }
        let nothing_left = draining.filter.left_nothing();
        let refusal = pairs::stream_refusal(draining.pair.to.id, &unheld, nothing_left);
        Some(Failed::refused(refusal))
    }

    fn drain(&mut self, draining: &mut Draining) -> Result<Progress, Failed> {
        let fail = Failed::plain;
        if draining.demuxer.is_none() {
            // The index is read over from the start until every box it
            // wants is in: a read that waited, even one the reader
            // passed over, is fed and the read taken again.
            let opened = Mp4Demuxer::open(&mut draining.reach);
            let waited = self.window.borrow().waits();
            if waited && let Some(need) = self.wanted(true).map_err(fail)? {
                return Ok(need);
            }
            let demuxer = opened.map_err(|error| fail(error.into()))?;
            {
                let mut window = self.window.borrow_mut();
                window.progress();
                window.set_chunk(draining.chunk);
            }
            let unheld = draining.pair.unheld(demuxer.media(), draining.options);
            if !unheld.is_empty() {
                let flavor = Some(draining.pair.flavor());
                let refusal = pairs::refusal(draining.pair.to.id, &unheld, flavor);
                return Err(Failed::refused(refusal));
            }
            let started = Drain::start(
                demuxer.media(),
                &mut draining.texts.over(&mut draining.filter),
            );
            let mut drain = match started {
                Ok(drain) => drain,
                Err(error) => {
                    let failed = Self::turned_down(draining);
                    return Err(failed.unwrap_or_else(|| fail(error.into())));
                }
            };
            if let Some(least) = draining.blind {
                drain.blind(least);
            }
            // Where tracks are left out, their samples are not read: a
            // read asks for the samples it starts of the tracks kept.
            let tracks = demuxer.media().tracks.len();
            draining.sparse = (0..tracks).any(|track| !drain.reads(track, 0));
            if draining.sparse {
                self.window.borrow_mut().set_chunk(1);
            }
            draining.demuxer = Some(demuxer);
            draining.drain = Some(drain);
        }
        loop {
            if self.full() {
                return Ok(Progress::More);
            }
            let (Some(demuxer), Some(drain)) = (&mut draining.demuxer, &mut draining.drain) else {
                return Ok(Progress::Done);
            };
            let stepped = drain.step(
                demuxer,
                &mut draining.reach,
                &mut draining.texts.over(&mut draining.filter),
            );
            match stepped {
                Ok(true) => self.window.borrow_mut().progress(),
                Ok(false) => break,
                Err(error) => {
                    if awaits(&error) {
                        // Each track's next sample to be read stays in
                        // hand, wherever it lies.
                        let mut places: Vec<u64> = demuxer
                            .next_samples()
                            .into_iter()
                            .filter(|(track, _, length)| drain.reads(*track, *length))
                            .map(|(_, offset, _)| offset)
                            .collect();
                        places.extend(drain.waiting_at());
                        self.window.borrow_mut().mark(&places);
                        if draining.sparse
                            && let Some(at) = drain.waiting_at()
                        {
                            let reads = |track: usize| drain.reads(track, 0);
                            let end = demuxer.run_end(at, &reads, SPARSE_GAP, draining.chunk);
                            self.window.borrow_mut().reach_to(end);
                        }
                        if let Some(need) = self.wanted(true).map_err(fail)? {
                            return Ok(need);
                        }
                    }
                    let failed = Self::turned_down(draining);
                    return Err(failed.unwrap_or_else(|| fail(error.into())));
                }
            }
        }
        let Some(drain) = draining.drain.take() else {
            return Ok(Progress::Done);
        };
        let finished = drain.finish(&mut draining.texts.over(&mut draining.filter));
        if let Some(failed) = Self::turned_down(draining) {
            return Err(failed);
        }
        let mut notes = finished.map_err(|error| fail(error.into()))?;
        // As `converters::media::write_through` asks it, after `drain`.
        draining.filter.notes(&mut notes);
        self.outcome = Some(Outcome {
            name: self.name,
            warnings: notes.warnings,
            losses: notes.losses,
            amendments: std::mem::take(&mut draining.amendments.borrow_mut()),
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
        let warnings = notes.warnings;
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
