//! Runs a plan: one hop directly, several hops as a threaded chain, or,
//! where there are no threads and no clock (WebAssembly), as a sequence
//! of in-memory hops.

use std::io::Write;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

use crate::converter::{ConvertError, Entry, Input, Location, MemoryParts, Parts};
use crate::event::{Context, Event};
use crate::planner::Plan;
#[cfg(not(target_arch = "wasm32"))]
use crate::planner::chain::run_chain;

pub fn execute(
    plan: &Plan,
    input: Input<'_>,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    if plan.hops.is_empty() {
        return Err(ConvertError::Unsupported(
            "plan has no conversion steps".to_string(),
        ));
    }
    if plan.hops.len() == 1 {
        return run_hop(plan.hops[0], input, output, context);
    }
    if let [first, second] = plan.hops.as_slice()
        && let Some(joined) = first.converter.joined_with(second)
    {
        return run_joined(first, second, joined, input, output, context);
    }
    #[cfg(target_arch = "wasm32")]
    {
        execute_in_memory(plan, input, output, context)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        run_chain(plan, input, output, context)
    }
}

/// Runs a chain one hop at a time through in-memory buffers: no threads,
/// so it works everywhere, at the cost of holding each intermediate whole.
pub fn execute_in_memory(
    plan: &Plan,
    mut input: Input<'_>,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let Some((last, first_hops)) = plan.hops.split_last() else {
        return Err(ConvertError::Unsupported(
            "plan has no conversion steps".to_string(),
        ));
    };
    let mut buffer = Vec::new();
    let mut is_first = true;
    // The first container pair spends the options that choose tracks
    // and cut the span; the hops after it copy everything.
    let mut media_spent = false;
    for converter in first_hops {
        let mut early_options = context.options.before_last_hop();
        if media_spent {
            early_options = early_options.after_media_hop();
        }
        media_spent |= converter.converter.copies_streams();
        let mut early = Context::new(&mut *context.sink, &early_options);
        let mut next = Vec::new();
        if is_first {
            run_hop(converter, Input::Stream(&mut input), &mut next, &mut early)?;
            is_first = false;
        } else {
            let mut source: &[u8] = &buffer;
            run_hop(converter, Input::Stream(&mut source), &mut next, &mut early)?;
        }
        buffer = next;
    }
    if is_first {
        run_hop(last, input, output, context)
    } else if media_spent {
        let last_options = context.options.after_media_hop();
        let mut source: &[u8] = &buffer;
        let (result, amendments) = {
            let mut last_context = Context::new(&mut *context.sink, &last_options);
            last_context.output_rewindable = context.output_rewindable;
            let result = run_hop(last, Input::Stream(&mut source), output, &mut last_context);
            (result, last_context.amendments)
        };
        context.amendments.extend(amendments);
        result
    } else {
        let mut source: &[u8] = &buffer;
        run_hop(last, Input::Stream(&mut source), output, context)
    }
}

/// Runs a plan into `parts`: when the plan ends in a format that holds one
/// part (CSV, an image) and a hop can split its input (a workbook into
/// sheets, a PDF into pages), each part gets its own output, the hops after
/// the split running once per part. Otherwise the whole result is one part.
pub fn execute_parts(
    plan: &Plan,
    input: Input<'_>,
    parts: &mut dyn Parts,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let target_splits = plan
        .hops
        .last()
        .is_some_and(|last| last.to.holds_one_part());
    let split_at = plan
        .hops
        .iter()
        .position(|hop| hop.converter.splits())
        .filter(|_| target_splits);
    let Some(split_at) = split_at else {
        let output = parts.part("")?;
        return execute(plan, input, output, context);
    };
    let (before, rest) = plan.hops.split_at(split_at);
    let Some((splitter, after)) = rest.split_first() else {
        return Err(ConvertError::Unsupported(
            "plan has no conversion steps".to_string(),
        ));
    };
    if before.is_empty() {
        return split_and_finish(splitter, after, input, parts, context);
    }
    // The hops before the split make one input for it.
    let head = Plan {
        hops: before.to_vec(),
    };
    let mut prepared = Vec::new();
    let head_options = context.options.before_last_hop();
    let mut head_context = Context::new(&mut *context.sink, &head_options);
    execute(&head, input, &mut prepared, &mut head_context)?;
    let mut source: &[u8] = &prepared;
    split_and_finish(splitter, after, Input::Stream(&mut source), parts, context)
}

/// Runs the splitting hop, then the hops after it once per part.
fn split_and_finish(
    splitter: &'static Entry,
    after: &[&'static Entry],
    input: Input<'_>,
    parts: &mut dyn Parts,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    if after.is_empty() {
        // The split writes the final parts directly, streaming.
        return run_hop_parts(splitter, input, parts, context);
    }
    let mut split = MemoryParts::default();
    let split_options = context.options.before_last_hop();
    let mut split_context = Context::new(&mut *context.sink, &split_options);
    run_hop_parts(splitter, input, &mut split, &mut split_context)?;
    let tail = Plan {
        hops: after.to_vec(),
    };
    for (name, bytes) in split.parts {
        let output = parts.part(&name)?;
        let mut source: &[u8] = &bytes;
        execute(&tail, Input::Stream(&mut source), output, context)?;
    }
    Ok(())
}

fn run_hop_parts(
    converter: &'static Entry,
    input: Input<'_>,
    parts: &mut dyn Parts,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    context.emit(Event::StepStarted {
        converter: converter.name,
    });
    #[cfg(not(target_arch = "wasm32"))]
    let started = Instant::now();
    crate::io::xml::take_dropped();
    let result = converter.converter.convert_parts(input, parts, context);
    report_dropped(converter.name, context);
    #[cfg(not(target_arch = "wasm32"))]
    let elapsed = started.elapsed();
    #[cfg(target_arch = "wasm32")]
    let elapsed = std::time::Duration::ZERO;
    context.emit(Event::StepFinished {
        converter: converter.name,
        elapsed,
    });
    result
}

/// Reports the characters an XML writer dropped during the step as a loss.
fn report_dropped(converter: &'static str, context: &mut Context<'_>) {
    let dropped = crate::io::xml::take_dropped();
    if dropped > 0 {
        context.loss(
            converter,
            Location::default(),
            format!("{dropped} character(s) XML 1.0 cannot carry (control characters) dropped"),
        );
    }
}

/// Runs two hops as the one converter that does both, reported as the
/// two steps they are.
fn run_joined(
    first: &'static Entry,
    second: &'static Entry,
    joined: &'static dyn crate::converter::Converter,
    input: Input<'_>,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    for step in [first, second] {
        context.emit(Event::StepStarted {
            converter: step.name,
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    let started = Instant::now();
    crate::io::xml::take_dropped();
    let result = joined.convert(input, output, context);
    report_dropped(second.name, context);
    #[cfg(not(target_arch = "wasm32"))]
    let elapsed = started.elapsed();
    #[cfg(target_arch = "wasm32")]
    let elapsed = std::time::Duration::ZERO;
    for step in [first, second] {
        context.emit(Event::StepFinished {
            converter: step.name,
            elapsed,
        });
    }
    result
}

pub(super) fn run_hop(
    converter: &'static Entry,
    input: Input<'_>,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    context.emit(Event::StepStarted {
        converter: converter.name,
    });
    #[cfg(not(target_arch = "wasm32"))]
    let started = Instant::now();
    crate::io::xml::take_dropped();
    let result = converter.converter.convert(input, output, context);
    report_dropped(converter.name, context);
    #[cfg(not(target_arch = "wasm32"))]
    let elapsed = started.elapsed();
    #[cfg(target_arch = "wasm32")]
    let elapsed = std::time::Duration::ZERO;
    context.emit(Event::StepFinished {
        converter: converter.name,
        elapsed,
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::{ConvertOptions, Converter, Entry, Fidelity, Input, Tier};
    use crate::event::{CollectingSink, Event};
    use crate::format::{Category, Format};
    use std::io::{Read, Write};

    static A: Format = Format {
        id: "a",
        display_name: "A",
        extensions: &["a"],
        magic: None,
        category: Category::Data,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };
    static B: Format = Format {
        id: "b",
        display_name: "B",
        extensions: &["b"],
        magic: None,
        category: Category::Data,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };
    static C: Format = Format {
        id: "c",
        display_name: "C",
        extensions: &["c"],
        magic: None,
        category: Category::Data,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };
    static D: Format = Format {
        id: "d",
        display_name: "D",
        extensions: &["d"],
        magic: None,
        category: Category::Data,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };

    struct Upper;
    struct Exclaim;
    struct Fails;
    struct Tail;
    struct WritesALot;

    impl Converter for Upper {
        fn convert(
            &self,
            mut input: Input<'_>,
            output: &mut dyn Write,
            context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            let mut text = String::new();
            input.read_to_string(&mut text)?;
            context.debug("upper ran");
            output.write_all(text.to_uppercase().as_bytes())?;
            Ok(())
        }
    }

    impl Converter for Exclaim {
        fn convert(
            &self,
            mut input: Input<'_>,
            output: &mut dyn Write,
            context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            let mut text = String::new();
            input.read_to_string(&mut text)?;
            context.debug("exclaim ran");
            output.write_all(text.as_bytes())?;
            output.write_all(b"!")?;
            Ok(())
        }
    }

    impl Converter for Fails {
        fn convert(
            &self,
            _input: Input<'_>,
            _output: &mut dyn Write,
            _context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            Err(ConvertError::Unsupported("boom".to_string()))
        }
    }

    impl Converter for Tail {
        fn convert(
            &self,
            mut input: Input<'_>,
            output: &mut dyn Write,
            context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            let mut buffer = Vec::new();
            input.read_to_end(&mut buffer)?;
            context.debug("tail ran");
            output.write_all(&buffer)?;
            output.write_all(b"?")?;
            Ok(())
        }
    }

    impl Converter for WritesALot {
        fn convert(
            &self,
            _input: Input<'_>,
            output: &mut dyn Write,
            _context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            let payload = vec![b'x'; 1024 * 1024];
            output.write_all(&payload)?;
            Ok(())
        }
    }

    static UPPER: Entry = Entry {
        name: "upper",
        from: &A,
        to: &B,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
        converter: &Upper,
    };
    static EXCLAIM: Entry = Entry {
        name: "exclaim",
        from: &B,
        to: &C,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
        converter: &Exclaim,
    };
    static FAILS: Entry = Entry {
        name: "fails",
        from: &B,
        to: &C,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
        converter: &Fails,
    };
    static TAIL: Entry = Entry {
        name: "tail",
        from: &C,
        to: &D,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
        converter: &Tail,
    };
    static WRITES_A_LOT: Entry = Entry {
        name: "writes_a_lot",
        from: &A,
        to: &B,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
        converter: &WritesALot,
    };

    fn run(plan: &Plan, input: &[u8]) -> (Result<(), ConvertError>, Vec<u8>, CollectingSink) {
        let options = ConvertOptions::default();
        let mut sink = CollectingSink::new();
        let mut output = Vec::new();
        let result = {
            let mut context = Context::new(&mut sink, &options);
            let mut source: &[u8] = input;
            execute(plan, Input::Stream(&mut source), &mut output, &mut context)
        };
        (result, output, sink)
    }

    fn step_names(sink: &CollectingSink) -> Vec<String> {
        let mut names = Vec::new();
        for event in sink.events() {
            match event {
                Event::StepStarted { converter } => names.push(format!("start {converter}")),
                Event::StepFinished { converter, .. } => names.push(format!("finish {converter}")),
                Event::Debug { message } => names.push(message.clone()),
                _ => {}
            }
        }
        names
    }

    #[test]
    fn single_hop_runs_directly() {
        let plan = Plan { hops: vec![&UPPER] };
        let (result, output, sink) = run(&plan, b"hi");
        result.unwrap();
        assert_eq!(output, b"HI");
        assert_eq!(
            step_names(&sink),
            vec!["start upper", "upper ran", "finish upper"]
        );
    }

    #[test]
    fn two_hops_chain_through_a_pipe_and_replay_events_in_order() {
        let plan = Plan {
            hops: vec![&UPPER, &EXCLAIM],
        };
        let (result, output, sink) = run(&plan, b"hi");
        result.unwrap();
        assert_eq!(output, b"HI!");
        assert_eq!(
            step_names(&sink),
            vec![
                "start upper",
                "upper ran",
                "finish upper",
                "start exclaim",
                "exclaim ran",
                "finish exclaim"
            ]
        );
    }

    /// Upper, which with Exclaim after it runs as `Both`.
    struct Joins;
    struct Both;

    impl Converter for Joins {
        fn convert(
            &self,
            input: Input<'_>,
            output: &mut dyn Write,
            context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            Upper.convert(input, output, context)
        }

        fn joined_with(&self, next: &'static Entry) -> Option<&'static dyn Converter> {
            (next.name == EXCLAIM.name).then_some(&Both as &'static dyn Converter)
        }
    }

    impl Converter for Both {
        fn convert(
            &self,
            mut input: Input<'_>,
            output: &mut dyn Write,
            context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            let mut text = String::new();
            input.read_to_string(&mut text)?;
            context.debug("both ran");
            output.write_all(format!("{}!", text.to_uppercase()).as_bytes())?;
            Ok(())
        }
    }

    static JOINS: Entry = Entry {
        name: "joins",
        from: &A,
        to: &B,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
        converter: &Joins,
    };

    #[test]
    fn two_hops_that_join_run_as_one_and_are_reported_as_two() {
        let plan = Plan {
            hops: vec![&JOINS, &EXCLAIM],
        };
        let (result, output, sink) = run(&plan, b"hi");
        result.unwrap();
        assert_eq!(output, b"HI!");
        assert_eq!(
            step_names(&sink),
            vec![
                "start joins",
                "start exclaim",
                "both ran",
                "finish joins",
                "finish exclaim"
            ]
        );
        // With any other converter after it, and in a longer plan, the
        // hops run as themselves.
        let plan = Plan {
            hops: vec![&JOINS, &EXCLAIM, &TAIL],
        };
        let (result, _, sink) = run(&plan, b"hi");
        result.unwrap();
        assert!(!step_names(&sink).contains(&"both ran".to_string()));
        assert!(step_names(&sink).contains(&"exclaim ran".to_string()));
    }

    #[test]
    fn downstream_failure_is_reported_not_broken_pipe() {
        let plan = Plan {
            hops: vec![&UPPER, &FAILS],
        };
        let (result, _, _) = run(&plan, b"hi");
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "boom");
    }

    #[test]
    fn empty_plan_is_an_error() {
        let plan = Plan { hops: vec![] };
        let (result, _, _) = run(&plan, b"hi");
        let error = result.unwrap_err();
        assert!(matches!(error, ConvertError::Unsupported(_)));
    }

    fn step_lifecycle_events(sink: &CollectingSink) -> Vec<String> {
        let mut names = Vec::new();
        for event in sink.events() {
            match event {
                Event::StepStarted { converter } => names.push(format!("start {converter}")),
                Event::StepFinished { converter, .. } => names.push(format!("finish {converter}")),
                _ => {}
            }
        }
        names
    }

    #[test]
    fn three_hops_stream_a_large_payload() {
        let plan = Plan {
            hops: vec![&UPPER, &EXCLAIM, &TAIL],
        };
        let input = vec![b'a'; 1024 * 1024];
        let (result, output, sink) = run(&plan, &input);
        result.unwrap();
        let expected_prefix = vec![b'A'; 1024 * 1024];
        assert_eq!(&output[..1024 * 1024], expected_prefix.as_slice());
        assert_eq!(&output[1024 * 1024..], b"!?");
        assert_eq!(
            step_lifecycle_events(&sink),
            vec![
                "start upper",
                "finish upper",
                "start exclaim",
                "finish exclaim",
                "start tail",
                "finish tail",
            ]
        );
    }

    #[test]
    fn upstream_broken_pipe_is_suppressed_in_favor_of_downstream_error() {
        let plan = Plan {
            hops: vec![&WRITES_A_LOT, &FAILS],
        };
        let (result, _, _) = run(&plan, b"hi");
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "boom");
    }
}
