//! Typed events, sinks, and the context passed to converters.

use std::time::Duration;

use crate::converter::{ConvertOptions, Fidelity, Location, Tier};

/// One step of a chosen path, as reported to sinks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub converter: &'static str,
    pub from: &'static str,
    pub to: &'static str,
    pub fidelity: Fidelity,
    pub tier: Tier,
}

/// Everything the library can tell the outside world.
#[derive(Debug, Clone)]
pub enum Event {
    PathChosen {
        hops: Vec<Hop>,
    },
    StepStarted {
        converter: &'static str,
    },
    StepFinished {
        converter: &'static str,
        elapsed: Duration,
    },
    LossDetected {
        converter: &'static str,
        location: Location,
        description: String,
    },
    /// Characters a written document had no font for, each set as `?`:
    /// how many, each script's share (most first), and the first few of
    /// them. It accompanies the `LossDetected` that says the same in
    /// words, for a caller that acts on it (a page fetching a font).
    UncoveredCharacters {
        converter: &'static str,
        characters: usize,
        scripts: Vec<(&'static str, usize)>,
        sample: String,
    },
    Progress {
        converter: &'static str,
        bytes_read: u64,
    },
    /// A stream copy was refused because the target container cannot
    /// hold some of the source's streams: which, and what holds each.
    /// It accompanies the error that says the same in words, for a
    /// caller that acts on it (a page offering to drop the stream or to
    /// re-encode it).
    StreamsUnsupported {
        converter: &'static str,
        refusal: crate::media::options::StreamsUnsupported,
    },
    Warning {
        message: String,
    },
    Debug {
        message: String,
    },
    /// A batch has moved on to one file.
    FileStarted {
        input: String,
        output: String,
    },
    /// One file of a batch failed; the batch goes on.
    FileFailed {
        input: String,
        message: String,
    },
    /// One input became several files (a workbook's sheets as CSVs, a PDF's
    /// pages as images), written into `directory`.
    PartsWritten {
        directory: String,
        files: Vec<String>,
    },
    /// The batch is over; on a dry run nothing was written and
    /// `converted` counts what would have been.
    BatchFinished {
        converted: u64,
        lossy: u64,
        failed: u64,
        skipped: u64,
        dry_run: bool,
    },
}

pub trait Sink {
    fn emit(&mut self, event: &Event);
}

/// Discards everything.
pub struct NullSink;

impl Sink for NullSink {
    fn emit(&mut self, _event: &Event) {}
}

/// Records every event. Produces the conversion report.
#[derive(Debug, Default)]
pub struct CollectingSink {
    events: Vec<Event>,
}

impl CollectingSink {
    pub fn new() -> Self {
        CollectingSink::default()
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn into_events(self) -> Vec<Event> {
        self.events
    }

    pub fn report(&self) -> ConversionReport {
        let mut losses = Vec::new();
        for event in &self.events {
            if let Event::LossDetected {
                converter,
                location,
                description,
            } = event
            {
                let record = LossRecord {
                    converter,
                    location: *location,
                    description: description.clone(),
                };
                losses.push(record);
            }
        }
        ConversionReport { losses }
    }
}

impl Sink for CollectingSink {
    fn emit(&mut self, event: &Event) {
        self.events.push(event.clone());
    }
}

/// Sends every event to several sinks in order.
pub struct MultiSink<'a> {
    sinks: Vec<&'a mut dyn Sink>,
}

impl<'a> MultiSink<'a> {
    pub fn new(sinks: Vec<&'a mut dyn Sink>) -> Self {
        MultiSink { sinks }
    }
}

impl Sink for MultiSink<'_> {
    fn emit(&mut self, event: &Event) {
        for sink in self.sinks.iter_mut() {
            sink.emit(event);
        }
    }
}

/// Bytes to write over what a converter has already written, once it
/// is done: a field at the start of a file that is only known at its
/// end (a FLAC stream's signature and length). A converter writes the
/// field as "not known", which its format allows, and asks for the
/// amendment; whoever owns the output applies it when the output can be
/// rewound (a file, a buffer) and says so when it cannot (a pipe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Amendment {
    /// Bytes from the start of the converter's output.
    pub offset: u64,
    pub bytes: Vec<u8>,
    /// What the bytes are, for the warning when they cannot be written.
    pub what: &'static str,
}

/// Writes `amendments` over `bytes`, an output held in memory. One that
/// does not lie within the output is ignored.
pub fn amend_bytes(bytes: &mut [u8], amendments: &[Amendment]) {
    for amendment in amendments {
        let target = usize::try_from(amendment.offset)
            .ok()
            .and_then(|start| bytes.get_mut(start..))
            .and_then(|rest| rest.get_mut(..amendment.bytes.len()));
        if let Some(target) = target {
            target.copy_from_slice(&amendment.bytes);
        }
    }
}

/// What a converter receives besides its input and output.
pub struct Context<'a> {
    pub sink: &'a mut dyn Sink,
    pub options: &'a ConvertOptions,
    /// What the plan's last converter asked to have written over its
    /// output; see `Amendment`.
    pub amendments: Vec<Amendment>,
    /// Whether whoever owns the output applies `amendments` (a file, a
    /// buffer): a writer that would otherwise hold its output until it
    /// knows a size (WAV, AIFF of unknown length) may then write as it
    /// goes and amend the size. False unless the owner says so.
    pub output_rewindable: bool,
}

impl<'a> Context<'a> {
    pub fn new(sink: &'a mut dyn Sink, options: &'a ConvertOptions) -> Self {
        Context {
            sink,
            options,
            amendments: Vec::new(),
            output_rewindable: false,
        }
    }

    /// Asks for `bytes` to be written at `offset` of this converter's
    /// output once it has finished.
    pub fn amend(&mut self, offset: u64, bytes: Vec<u8>, what: &'static str) {
        self.amendments.push(Amendment {
            offset,
            bytes,
            what,
        });
    }

    /// Warns that the output cannot be rewound, for each amendment left.
    pub fn abandon_amendments(&mut self) {
        for amendment in std::mem::take(&mut self.amendments) {
            self.warning(format!(
                "the output cannot be rewound, so {} is left unset",
                amendment.what
            ));
        }
    }

    pub fn emit(&mut self, event: Event) {
        self.sink.emit(&event);
    }

    #[inline(never)]
    pub fn loss(
        &mut self,
        converter: &'static str,
        location: Location,
        description: impl Into<String>,
    ) {
        let event = Event::LossDetected {
            converter,
            location,
            description: description.into(),
        };
        self.emit(event);
    }

    #[inline(never)]
    pub fn warning(&mut self, message: impl Into<String>) {
        let event = Event::Warning {
            message: message.into(),
        };
        self.emit(event);
    }

    pub fn debug(&mut self, message: impl Into<String>) {
        let event = Event::Debug {
            message: message.into(),
        };
        self.emit(event);
    }

    pub fn progress(&mut self, converter: &'static str, bytes_read: u64) {
        let event = Event::Progress {
            converter,
            bytes_read,
        };
        self.emit(event);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LossRecord {
    pub converter: &'static str,
    pub location: Location,
    pub description: String,
}

/// What actually happened during a conversion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversionReport {
    pub losses: Vec<LossRecord>,
}

impl ConversionReport {
    pub fn is_lossless(&self) -> bool {
        self.losses.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::{ConvertOptions, Location};

    #[test]
    fn collecting_sink_builds_a_report_from_loss_events() {
        let options = ConvertOptions::default();
        let mut sink = CollectingSink::new();
        let mut context = Context::new(&mut sink, &options);
        context.warning("just a warning");
        context.loss("fake", Location { line: 2, column: 1 }, "dropped a field");
        let report = sink.report();
        assert_eq!(report.losses.len(), 1);
        assert_eq!(report.losses[0].converter, "fake");
        assert_eq!(report.losses[0].description, "dropped a field");
        assert!(!report.is_lossless());
        assert_eq!(sink.events().len(), 2);
    }

    #[test]
    fn multi_sink_fans_out() {
        let options = ConvertOptions::default();
        let mut first = CollectingSink::new();
        let mut second = CollectingSink::new();
        {
            let mut multi = MultiSink::new(vec![&mut first, &mut second]);
            let mut context = Context::new(&mut multi, &options);
            context.debug("hi");
        }
        assert_eq!(first.events().len(), 1);
        assert_eq!(second.events().len(), 1);
    }

    #[test]
    fn empty_report_is_lossless() {
        let sink = CollectingSink::new();
        assert!(sink.report().is_lossless());
    }
}
