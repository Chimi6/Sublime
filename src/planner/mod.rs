//! Builds the format graph from the registry and finds the cheapest path.

#[cfg(not(target_arch = "wasm32"))]
mod chain;
pub mod execute;
#[cfg(not(target_arch = "wasm32"))]
pub mod pipe;

use std::fmt;

use crate::converter::{Entry, FidelityKind};
use crate::event::Hop;
use crate::format::{Category, Format};

pub use execute::{execute, execute_in_memory, execute_parts};

pub struct Plan {
    pub hops: Vec<&'static Entry>,
}

impl fmt::Debug for Plan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&'static str> = self.hops.iter().map(|hop| hop.name).collect();
        formatter
            .debug_struct("Plan")
            .field("hops", &names)
            .finish()
    }
}

impl Plan {
    pub fn from(&self) -> &'static Format {
        self.hops[0].from
    }

    pub fn to(&self) -> &'static Format {
        let last_index = self.hops.len() - 1;
        self.hops[last_index].to
    }

    /// The options some hop honours (`Converter::options`). An image is
    /// resized only by the last hop, the one that writes it.
    pub fn options(&self) -> Vec<crate::format::Setting> {
        let mut options: Vec<crate::format::Setting> = Vec::new();
        let last = self.hops.len().saturating_sub(1);
        for (index, hop) in self.hops.iter().enumerate() {
            for option in hop.converter.options(hop.from, hop.to) {
                if option.resizes() && index != last {
                    continue;
                }
                if !options.contains(&option) {
                    options.push(option);
                }
            }
        }
        options
    }

    pub fn worst_fidelity(&self) -> FidelityKind {
        let mut worst = FidelityKind::Lossless;
        for hop in &self.hops {
            let kind = hop.fidelity.kind();
            if kind > worst {
                worst = kind;
            }
        }
        worst
    }

    pub fn is_lossless(&self) -> bool {
        self.worst_fidelity() == FidelityKind::Lossless
    }

    pub fn loss_descriptions(&self) -> Vec<&'static str> {
        let mut descriptions = Vec::new();
        for hop in &self.hops {
            if let Some(text) = hop.fidelity.description() {
                descriptions.push(text);
            }
        }
        descriptions
    }

    pub fn describe(&self) -> Vec<Hop> {
        let mut hops = Vec::with_capacity(self.hops.len());
        for converter in &self.hops {
            let hop = Hop {
                converter: converter.name,
                from: converter.from.id,
                to: converter.to.id,
                fidelity: converter.fidelity,
                tier: converter.tier,
            };
            hops.push(hop);
        }
        hops
    }
}

#[derive(Debug, Clone, Default)]
pub struct PlanOptions {
    pub strict: bool,
    pub via: Option<&'static Format>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PlanError {
    SameFormat(&'static str),
    NoPath {
        from: &'static str,
        to: &'static str,
        pruned: Vec<&'static str>,
    },
    /// A path the options rule out, in words: what they ask for this
    /// build cannot do (`--codec aac` with no AAC encoder), or a copy
    /// cannot (`--codec copy` of samples).
    Refused(String),
}

impl fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::SameFormat(id) => {
                write!(
                    formatter,
                    "input and output are both '{id}'; nothing to convert"
                )
            }
            PlanError::NoPath { from, to, pruned } => {
                #[cfg(feature = "trimmed")]
                if pruned.is_empty() {
                    write!(
                        formatter,
                        "no conversion path from '{from}' to '{to}' in this build, which has {}",
                        crate::families::this_build()
                    )?;
                    if *to == "gif" && !cfg!(feature = "animation") {
                        // The images family reads GIF.
                        formatter.write_str("; writing GIF comes with the animation family")?;
                    }
                    return Ok(());
                }
                if pruned.is_empty() {
                    write!(formatter, "no conversion path from '{from}' to '{to}'")
                } else {
                    let names = pruned.join(", ");
                    write!(
                        formatter,
                        "no lossless path from '{from}' to '{to}'; a path exists through lossy or conditional converters ({names}); drop --strict to allow it"
                    )
                }
            }
            PlanError::Refused(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for PlanError {}

pub fn plan(
    converters: &'static [Entry],
    from: &'static Format,
    to: &'static Format,
    options: &PlanOptions,
) -> Result<Plan, PlanError> {
    if from == to {
        return Err(PlanError::SameFormat(from.id));
    }
    let via = match options.via {
        Some(via) => via,
        None => return search(converters, from, to, options.strict, Ends::ANY),
    };
    let via_is_endpoint = via == from || via == to;
    if via_is_endpoint {
        return search(converters, from, to, options.strict, Ends::ANY);
    }
    let failure = match through(converters, from, via, to, options.strict) {
        Ok(plan) => return Ok(plan),
        Err(failure) => failure,
    };
    let legs_exist = search(converters, from, via, options.strict, Ends::ANY).is_ok()
        && search(converters, via, to, options.strict, Ends::ANY).is_ok();
    if !via.also_pictures && !legs_exist {
        return Err(failure);
    }
    // Each leg may exist on its own (an image into PDF, PDF into text;
    // PDF into Markdown, Markdown into CSV) while the two do not join:
    // the failure is the whole path's.
    let mut pruned = Vec::new();
    if options.strict
        && let Ok(plan) = through(converters, from, via, to, false)
    {
        for hop in plan.hops {
            if !hop.fidelity.is_lossless() {
                pruned.push(hop.name);
            }
        }
    }
    Err(PlanError::NoPath {
        from: from.id,
        to: to.id,
        pruned,
    })
}

/// What a hop takes a format as: what its category says it holds, or, for
/// a format that can also be nothing but pictures on pages
/// (`Format::also_pictures`, PDF), pictures.
///
/// A hop between such a format and an image format reads or writes
/// pictures (an image set on a page, a page's embedded image); any other
/// hop reads or writes what the category says (text, tables). The two are
/// separate places in the graph, so no path enters one and leaves by the
/// other: an image set on a page never yields text, and pages set from
/// text never yield an embedded image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holding {
    Own,
    Pictures,
}

impl Holding {
    /// What a hop between `format` and `other` takes `format` as.
    fn of(format: &Format, other: &Format) -> Holding {
        if format.also_pictures && other.category == Category::Image {
            Holding::Pictures
        } else {
            Holding::Own
        }
    }

    /// Everything a hop can take `format` as.
    fn all(format: &Format) -> &'static [Holding] {
        if format.also_pictures {
            &[Holding::Own, Holding::Pictures]
        } else {
            &[Holding::Own]
        }
    }
}

/// Whether a hop carries a document's tables and nothing else: one from
/// a document format into a data format (Markdown into CSV, a workbook,
/// JSON rows). After a converter that writes documents without tables
/// (`Converter::drops_tables`) it has nothing to carry, so no path puts
/// one after the other, however many document formats lie between.
fn needs_table(converter: &Entry) -> bool {
    converter.from.category == Category::Document && converter.to.category == Category::Data
}

/// What a search's first hop must take its input as and its last hop its
/// output: anything, except on the two sides of a waypoint, which must
/// agree. And whether what the search starts from has already lost its
/// tables (the leg before a waypoint dropped them).
#[derive(Debug, Clone, Copy)]
struct Ends {
    start: Option<Holding>,
    end: Option<Holding>,
    without_tables: bool,
}

impl Ends {
    const ANY: Ends = Ends {
        start: None,
        end: None,
        without_tables: false,
    };
}

/// The path from `from` to `to` by way of `via`: the best path into it and
/// the best out of it that take it as the same thing.
fn through(
    converters: &'static [Entry],
    from: &'static Format,
    via: &'static Format,
    to: &'static Format,
    strict: bool,
) -> Result<Plan, PlanError> {
    let mut failure: Option<PlanError> = None;
    for held in Holding::all(via) {
        let into = Ends {
            start: None,
            end: Some(*held),
            without_tables: false,
        };
        let first_leg = search(converters, from, via, strict, into);
        let without_tables = first_leg
            .as_ref()
            .is_ok_and(|leg| leg.hops.iter().any(|hop| hop.converter.drops_tables()));
        let out_of = Ends {
            start: Some(*held),
            end: None,
            without_tables,
        };
        let second_leg = search(converters, via, to, strict, out_of);
        match (first_leg, second_leg) {
            (Ok(first_leg), Ok(second_leg)) => {
                let mut hops = first_leg.hops;
                hops.extend(second_leg.hops);
                return Ok(Plan { hops });
            }
            (Err(error), _) | (Ok(_), Err(error)) => {
                if failure.is_none() {
                    failure = Some(error);
                }
            }
        }
    }
    Err(failure.unwrap_or(PlanError::NoPath {
        from: from.id,
        to: to.id,
        pruned: Vec::new(),
    }))
}

fn search(
    converters: &'static [Entry],
    from: &'static Format,
    to: &'static Format,
    strict: bool,
    ends: Ends,
) -> Result<Plan, PlanError> {
    let unrestricted = dijkstra(converters, from, to, false, ends);
    if !strict {
        return match unrestricted {
            Some(plan) => Ok(plan),
            None => Err(PlanError::NoPath {
                from: from.id,
                to: to.id,
                pruned: Vec::new(),
            }),
        };
    }
    let restricted = dijkstra(converters, from, to, true, ends);
    if let Some(plan) = restricted {
        return Ok(plan);
    }
    let mut pruned = Vec::new();
    if let Some(plan) = unrestricted {
        for hop in plan.hops {
            if !hop.fidelity.is_lossless() {
                pruned.push(hop.name);
            }
        }
    }
    Err(PlanError::NoPath {
        from: from.id,
        to: to.id,
        pruned,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PathCost {
    cost: u32,
    hops: u32,
    tier: u32,
}

impl PathCost {
    fn key(&self) -> (u32, u32, u32) {
        (self.cost, self.hops, self.tier)
    }
}

/// A place in the graph: a format, what the hops there take it as,
/// whether what arrives there has lost its tables on the way, and whether
/// the hop that arrives there copied streams between containers
/// (`Converter::copies_streams`). Two such hops never follow one another:
/// the second can hold nothing the first's two containers do not already
/// share, so where there is no pair from the first's input to the second's
/// output the two in a row would copy nothing.
type Node = (&'static str, Holding, bool, bool);

/// Readable Dijkstra over a graph of at most a few hundred formats. A
/// format that can also be nothing but pictures is two places (`Holding`),
/// and a format reached with and without its tables is two more, found as
/// the search reaches them.
fn dijkstra(
    converters: &'static [Entry],
    from: &'static Format,
    to: &'static Format,
    lossless_only: bool,
    ends: Ends,
) -> Option<Plan> {
    let mut edges: Vec<&'static Entry> = Vec::new();
    for converter in converters {
        let allowed = !lossless_only || converter.fidelity.is_lossless();
        if allowed {
            edges.push(converter);
        }
    }

    let mut nodes: Vec<Node> = Vec::new();
    let mut best: Vec<Option<PathCost>> = Vec::new();
    let mut incoming: Vec<Option<(usize, usize)>> = Vec::new();
    let mut visited: Vec<bool> = Vec::new();
    for held in Holding::all(from) {
        let allowed = ends.start.is_none_or(|start| start == *held);
        if allowed {
            nodes.push((from.id, *held, ends.without_tables, false));
            best.push(Some(PathCost {
                cost: 0,
                hops: 0,
                tier: 0,
            }));
            incoming.push(None);
            visited.push(false);
        }
    }

    let mut target: Option<usize> = None;
    while let Some(current) = pick_next(&best, &visited) {
        let (current_id, current_held, without_tables, copied) = nodes[current];
        let is_target = current_id == to.id && ends.end.is_none_or(|end| end == current_held);
        if is_target {
            target = Some(current);
            break;
        }
        visited[current] = true;
        let current_cost = match best[current] {
            Some(cost) => cost,
            None => break,
        };
        let arrived_by = incoming[current].and_then(|(edge, _)| edges.get(edge));
        let is_ended = arrived_by.is_some_and(|converter| {
            converter.converter.ends_plans() || converter.converter.stands_alone()
        });
        if is_ended {
            continue;
        }
        let is_start = arrived_by.is_none();
        for (edge_index, converter) in edges.iter().enumerate() {
            if edge_source(converter) != (current_id, current_held) {
                continue;
            }
            if without_tables && needs_table(converter) {
                continue;
            }
            if !is_start && converter.converter.stands_alone() {
                continue;
            }
            let copies = converter.converter.copies_streams();
            if copied && copies {
                continue;
            }
            let (neighbor_id, neighbor_held) = edge_target(converter);
            let neighbor_node = (
                neighbor_id,
                neighbor_held,
                without_tables || converter.converter.drops_tables(),
                copies,
            );
            let neighbor = match nodes.iter().position(|node| *node == neighbor_node) {
                Some(index) => index,
                None => {
                    nodes.push(neighbor_node);
                    best.push(None);
                    incoming.push(None);
                    visited.push(false);
                    nodes.len() - 1
                }
            };
            let candidate = PathCost {
                cost: current_cost.cost + converter.fidelity.cost(),
                hops: current_cost.hops + 1,
                tier: current_cost.tier + converter.tier.rank(),
            };
            let is_better = match best[neighbor] {
                None => true,
                Some(existing) => {
                    let existing_edge = incoming[neighbor].map(|(edge, _)| edge);
                    let existing_name = incoming_name(&edges, existing_edge);
                    beats(candidate, existing, converter.name, existing_name)
                }
            };
            if is_better {
                best[neighbor] = Some(candidate);
                incoming[neighbor] = Some((edge_index, current));
            }
        }
    }

    // A start has no incoming edge: every edge costs something.
    let mut hops: Vec<&'static Entry> = Vec::new();
    let mut cursor = target?;
    while let Some((edge_index, previous)) = incoming[cursor] {
        hops.push(edges[edge_index]);
        cursor = previous;
    }
    hops.reverse();
    Some(Plan { hops })
}

/// Where a converter's hop starts: its input format, as the hop reads it.
fn edge_source(converter: &Entry) -> (&'static str, Holding) {
    (converter.from.id, Holding::of(converter.from, converter.to))
}

/// Where a converter's hop ends: its output format, as the hop writes it.
fn edge_target(converter: &Entry) -> (&'static str, Holding) {
    (converter.to.id, Holding::of(converter.to, converter.from))
}

fn pick_next(best: &[Option<PathCost>], visited: &[bool]) -> Option<usize> {
    let mut chosen: Option<usize> = None;
    for (index, candidate) in best.iter().enumerate() {
        if visited[index] {
            continue;
        }
        let candidate_cost = match candidate {
            Some(cost) => cost,
            None => continue,
        };
        let is_better = match chosen {
            None => true,
            Some(chosen_index) => match best[chosen_index] {
                Some(chosen_cost) => candidate_cost.key() < chosen_cost.key(),
                None => true,
            },
        };
        if is_better {
            chosen = Some(index);
        }
    }
    chosen
}

fn incoming_name(edges: &[&'static Entry], edge_index: Option<usize>) -> &'static str {
    match edge_index {
        Some(index) => edges[index].name,
        None => "",
    }
}

fn beats(
    candidate: PathCost,
    existing: PathCost,
    candidate_name: &str,
    existing_name: &str,
) -> bool {
    if candidate.key() != existing.key() {
        return candidate.key() < existing.key();
    }
    candidate_name < existing_name
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::{ConvertError, Converter, Fidelity, Input, Tier};
    use crate::event::Context;
    use std::io::Write;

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

    struct Fake {
        name: &'static str,
        from: &'static Format,
        to: &'static Format,
        fidelity: Fidelity,
        tier: Tier,
    }

    impl Converter for Fake {
        fn convert(
            &self,
            _input: Input<'_>,
            _output: &mut dyn Write,
            _context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            Err(ConvertError::Unsupported("fake".to_string()))
        }
    }

    impl Fake {
        fn entry(&'static self) -> Entry {
            Entry {
                name: self.name,
                from: self.from,
                to: self.to,
                fidelity: self.fidelity,
                tier: self.tier,
                converter: self,
            }
        }
    }

    fn graph(fakes: &[&'static Fake]) -> &'static [Entry] {
        let entries: Vec<Entry> = fakes.iter().map(|fake| fake.entry()).collect();
        Box::leak(entries.into_boxed_slice())
    }

    static A_B: Fake = Fake {
        name: "a-b",
        from: &A,
        to: &B,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
    };
    static B_C: Fake = Fake {
        name: "b-c",
        from: &B,
        to: &C,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
    };
    static C_D: Fake = Fake {
        name: "c-d",
        from: &C,
        to: &D,
        fidelity: Fidelity::Lossless,
        tier: Tier::Native,
    };
    static A_D_LOSSY: Fake = Fake {
        name: "a-d-lossy",
        from: &A,
        to: &D,
        fidelity: Fidelity::Lossy("drops"),
        tier: Tier::Native,
    };
    static A_C_COND: Fake = Fake {
        name: "a-c-cond",
        from: &A,
        to: &C,
        fidelity: Fidelity::Conditional("maybe"),
        tier: Tier::Native,
    };
    static A_B_EXTERNAL: Fake = Fake {
        name: "a-b-ext",
        from: &A,
        to: &B,
        fidelity: Fidelity::Lossless,
        tier: Tier::External,
    };

    /// A picture format, and a format of pages that holds writing or
    /// nothing but pictures, as PDF does.
    static PICTURE: Format = Format {
        id: "picture",
        display_name: "Picture",
        extensions: &["picture"],
        magic: None,
        category: Category::Image,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };
    static OTHER_PICTURE: Format = Format {
        id: "other-picture",
        display_name: "Other picture",
        extensions: &["other"],
        magic: None,
        category: Category::Image,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };
    static PAGES: Format = Format {
        id: "pages",
        display_name: "Pages",
        extensions: &["pages"],
        magic: None,
        category: Category::Document,
        also_pictures: true,
        read_options: &[],
        write_options: &[],
    };

    const fn fake(name: &'static str, from: &'static Format, to: &'static Format) -> Fake {
        Fake {
            name,
            from,
            to,
            fidelity: Fidelity::Lossless,
            tier: Tier::Native,
        }
    }

    static PICTURE_PAGES: Fake = fake("picture-pages", &PICTURE, &PAGES);
    static PAGES_PICTURE: Fake = fake("pages-picture", &PAGES, &PICTURE);
    static OTHER_PICTURE_PICTURE: Fake = fake("other-picture", &OTHER_PICTURE, &PICTURE);
    static PAGES_OTHER_PICTURE: Fake = fake("pages-other", &PAGES, &OTHER_PICTURE);
    static A_PAGES: Fake = fake("a-pages", &A, &PAGES);
    static PAGES_A: Fake = fake("pages-a", &PAGES, &A);
    static PAGES_B: Fake = fake("pages-b", &PAGES, &B);
    static PICTURE_A: Fake = fake("picture-a", &PICTURE, &A);

    /// Every converter into and out of the pages format.
    fn paged() -> &'static [Entry] {
        graph(&[
            &PICTURE_PAGES,
            &PAGES_PICTURE,
            &OTHER_PICTURE_PICTURE,
            &PAGES_OTHER_PICTURE,
            &A_PAGES,
            &PAGES_A,
            &PAGES_B,
        ])
    }

    fn planned(
        converters: &'static [Entry],
        from: &'static Format,
        to: &'static Format,
    ) -> Result<Vec<&'static str>, PlanError> {
        plan(converters, from, to, &PlanOptions::default()).map(|plan| names(&plan))
    }

    fn no_path(from: &'static str, to: &'static str) -> PlanError {
        PlanError::NoPath {
            from,
            to,
            pruned: Vec::new(),
        }
    }

    #[test]
    fn pictures_set_on_pages_are_never_read_as_writing() {
        let converters = paged();
        assert_eq!(
            planned(converters, &PICTURE, &A),
            Err(no_path("picture", "a"))
        );
        assert_eq!(
            planned(converters, &PICTURE, &B),
            Err(no_path("picture", "b"))
        );
        assert_eq!(
            planned(converters, &OTHER_PICTURE, &A),
            Err(no_path("other-picture", "a"))
        );
    }

    #[test]
    fn pages_set_from_writing_are_never_read_as_pictures() {
        let converters = paged();
        assert_eq!(
            planned(converters, &A, &PICTURE),
            Err(no_path("a", "picture"))
        );
        assert_eq!(
            planned(converters, &A, &OTHER_PICTURE),
            Err(no_path("a", "other-picture"))
        );
    }

    #[test]
    fn every_hop_into_and_out_of_pages_stays() {
        let converters = paged();
        assert_eq!(
            planned(converters, &PICTURE, &PAGES),
            Ok(vec!["picture-pages"])
        );
        assert_eq!(
            planned(converters, &PAGES, &PICTURE),
            Ok(vec!["pages-picture"])
        );
        assert_eq!(planned(converters, &A, &PAGES), Ok(vec!["a-pages"]));
        assert_eq!(planned(converters, &PAGES, &A), Ok(vec!["pages-a"]));
        // And the paths that start at pages or end there, whichever way
        // the pages are taken.
        assert_eq!(
            planned(converters, &OTHER_PICTURE, &PAGES),
            Ok(vec!["other-picture", "picture-pages"])
        );
        assert_eq!(planned(converters, &PAGES, &B), Ok(vec!["pages-b"]));
    }

    #[test]
    fn a_path_goes_through_pages_taken_one_way() {
        let converters = paged();
        // Writing in, writing out.
        assert_eq!(planned(converters, &A, &B), Ok(vec!["a-pages", "pages-b"]));
        // Pictures in, pictures out.
        assert_eq!(
            planned(converters, &PICTURE, &OTHER_PICTURE),
            Ok(vec!["picture-pages", "pages-other"])
        );
    }

    #[test]
    fn a_converter_that_reads_pictures_into_writing_joins_the_two() {
        // What crosses is declared by a converter between the two kinds
        // (a reader of the text in a picture), never by the pages.
        let converters = graph(&[&PICTURE_PAGES, &PAGES_A, &PICTURE_A, &A_B]);
        assert_eq!(
            planned(converters, &PICTURE, &B),
            Ok(vec!["picture-a", "a-b"])
        );
    }

    #[test]
    fn via_pages_joins_only_legs_that_take_them_the_same_way() {
        let converters = paged();
        let via = PlanOptions {
            strict: false,
            via: Some(&PAGES),
        };
        let crossing = plan(converters, &PICTURE, &A, &via).unwrap_err();
        assert_eq!(crossing, no_path("picture", "a"));
        let crossing_back = plan(converters, &A, &PICTURE, &via).unwrap_err();
        assert_eq!(crossing_back, no_path("a", "picture"));
        let writing = plan(converters, &A, &B, &via).unwrap();
        assert_eq!(names(&writing), vec!["a-pages", "pages-b"]);
        let pictures = plan(converters, &PICTURE, &OTHER_PICTURE, &via).unwrap();
        assert_eq!(names(&pictures), vec!["picture-pages", "pages-other"]);
    }

    static DOCUMENT: Format = Format {
        id: "document",
        display_name: "Document",
        extensions: &["document"],
        magic: None,
        category: Category::Document,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };
    static OTHER_DOCUMENT: Format = Format {
        id: "other-document",
        display_name: "Other document",
        extensions: &["other-document"],
        magic: None,
        category: Category::Document,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };

    /// A converter whose reader finds no tables, as PDF's does.
    struct WithoutTables {
        name: &'static str,
        from: &'static Format,
        to: &'static Format,
    }

    impl Converter for WithoutTables {
        fn convert(
            &self,
            _input: Input<'_>,
            _output: &mut dyn Write,
            _context: &mut Context<'_>,
        ) -> Result<(), ConvertError> {
            Err(ConvertError::Unsupported("fake".to_string()))
        }

        fn drops_tables(&self) -> bool {
            true
        }
    }

    impl WithoutTables {
        fn entry(&'static self) -> Entry {
            Entry {
                name: self.name,
                from: self.from,
                to: self.to,
                fidelity: Fidelity::Lossless,
                tier: Tier::Native,
                converter: self,
            }
        }
    }

    static PAGES_DOCUMENT: WithoutTables = WithoutTables {
        name: "pages-document",
        from: &PAGES,
        to: &DOCUMENT,
    };
    static PAGES_DOCUMENT_WITH_TABLES: Fake = fake("pages-document-tables", &PAGES, &DOCUMENT);
    static DOCUMENT_OTHER: Fake = fake("document-other", &DOCUMENT, &OTHER_DOCUMENT);
    static OTHER_DOCUMENT_A: Fake = fake("other-a", &OTHER_DOCUMENT, &A);
    static DOCUMENT_A: Fake = fake("document-a", &DOCUMENT, &A);
    static OTHER_DOCUMENT_PAGES: Fake = fake("other-pages", &OTHER_DOCUMENT, &PAGES);

    /// Pages read without their tables, documents, and the converters
    /// that carry a document's tables into the data format `a`.
    fn tabled(reader: Entry) -> &'static [Entry] {
        let mut entries = vec![reader];
        for fake in [
            &DOCUMENT_OTHER,
            &OTHER_DOCUMENT_A,
            &DOCUMENT_A,
            &OTHER_DOCUMENT_PAGES,
            &A_B,
        ] {
            entries.push(fake.entry());
        }
        Box::leak(entries.into_boxed_slice())
    }

    #[test]
    fn a_reader_that_finds_no_tables_never_feeds_a_converter_of_tables() {
        let converters = tabled(PAGES_DOCUMENT.entry());
        // Not at once, not a document later, and not on to other data.
        assert_eq!(planned(converters, &PAGES, &A), Err(no_path("pages", "a")));
        assert_eq!(planned(converters, &PAGES, &B), Err(no_path("pages", "b")));
        // The documents are reached as before.
        assert_eq!(
            planned(converters, &PAGES, &DOCUMENT),
            Ok(vec!["pages-document"])
        );
        assert_eq!(
            planned(converters, &PAGES, &OTHER_DOCUMENT),
            Ok(vec!["pages-document", "document-other"])
        );
        // A document that was never read from pages keeps its tables.
        assert_eq!(planned(converters, &DOCUMENT, &A), Ok(vec!["document-a"]));
        assert_eq!(
            planned(converters, &OTHER_DOCUMENT, &B),
            Ok(vec!["other-a", "a-b"])
        );
    }

    #[test]
    fn a_reader_that_finds_tables_brings_the_paths_back() {
        let converters = tabled(PAGES_DOCUMENT_WITH_TABLES.entry());
        assert_eq!(
            planned(converters, &PAGES, &A),
            Ok(vec!["pages-document-tables", "document-a"])
        );
        assert_eq!(
            planned(converters, &PAGES, &B),
            Ok(vec!["pages-document-tables", "document-a", "a-b"])
        );
    }

    #[test]
    fn via_does_not_give_the_tables_back() {
        let converters = tabled(PAGES_DOCUMENT.entry());
        for via in [&DOCUMENT, &OTHER_DOCUMENT] {
            let options = PlanOptions {
                strict: false,
                via: Some(via),
            };
            let error = plan(converters, &PAGES, &A, &options).unwrap_err();
            assert_eq!(error, no_path("pages", "a"));
        }
        // Through pages and out again, the tables are still gone.
        let options = PlanOptions {
            strict: false,
            via: Some(&OTHER_DOCUMENT),
        };
        let kept = plan(converters, &DOCUMENT, &A, &options).unwrap();
        assert_eq!(names(&kept), vec!["document-other", "other-a"]);
    }

    fn names(plan: &Plan) -> Vec<&'static str> {
        plan.hops.iter().map(|hop| hop.name).collect()
    }

    #[test]
    fn prefers_three_lossless_hops_over_one_lossy_hop() {
        let converters = graph(&[&A_B, &B_C, &C_D, &A_D_LOSSY]);
        let plan = plan(converters, &A, &D, &PlanOptions::default()).unwrap();
        assert_eq!(names(&plan), vec!["a-b", "b-c", "c-d"]);
        assert!(plan.is_lossless());
    }

    #[test]
    fn takes_the_lossy_hop_when_it_is_the_only_way() {
        let converters = graph(&[&A_D_LOSSY]);
        let plan = plan(converters, &A, &D, &PlanOptions::default()).unwrap();
        assert_eq!(names(&plan), vec!["a-d-lossy"]);
        assert_eq!(plan.worst_fidelity(), FidelityKind::Lossy);
        assert_eq!(plan.loss_descriptions(), vec!["drops"]);
    }

    #[test]
    fn strict_refuses_lossy_and_names_the_pruned_edges() {
        let converters = graph(&[&A_D_LOSSY, &A_C_COND, &C_D]);
        let options = PlanOptions {
            strict: true,
            via: None,
        };
        let error = plan(converters, &A, &D, &options).unwrap_err();
        match error {
            PlanError::NoPath { pruned, .. } => assert_eq!(pruned, vec!["a-c-cond"]),
            other => panic!("wrong error {other:?}"),
        }
    }

    #[test]
    fn via_forces_a_waypoint() {
        let converters = graph(&[&A_B, &B_C, &C_D, &A_D_LOSSY, &A_C_COND]);
        let options = PlanOptions {
            strict: false,
            via: Some(&C),
        };
        let plan = plan(converters, &A, &D, &options).unwrap();
        assert_eq!(names(&plan), vec!["a-b", "b-c", "c-d"]);
    }

    #[test]
    fn via_equal_to_an_endpoint_is_ignored() {
        let converters = graph(&[&A_B, &B_C]);
        let via_from = PlanOptions {
            strict: false,
            via: Some(&A),
        };
        let via_to = PlanOptions {
            strict: false,
            via: Some(&C),
        };
        let first = plan(converters, &A, &C, &via_from).unwrap();
        let second = plan(converters, &A, &C, &via_to).unwrap();
        assert_eq!(names(&first), vec!["a-b", "b-c"]);
        assert_eq!(names(&second), vec!["a-b", "b-c"]);
    }

    #[test]
    fn no_path_is_an_error() {
        let converters = graph(&[&A_B]);
        let error = plan(converters, &A, &D, &PlanOptions::default()).unwrap_err();
        let is_no_path = matches!(error, PlanError::NoPath { .. });
        assert!(is_no_path);
    }

    #[test]
    fn same_format_is_an_error() {
        let converters = graph(&[&A_B]);
        let error = plan(converters, &A, &A, &PlanOptions::default()).unwrap_err();
        assert_eq!(error, PlanError::SameFormat("a"));
    }

    #[test]
    fn native_beats_external_on_a_tie() {
        let converters = graph(&[&A_B_EXTERNAL, &A_B]);
        let plan = plan(converters, &A, &B, &PlanOptions::default()).unwrap();
        assert_eq!(names(&plan), vec!["a-b"]);
    }

    #[test]
    fn describe_lists_hops() {
        let converters = graph(&[&A_B]);
        let plan = plan(converters, &A, &B, &PlanOptions::default()).unwrap();
        let hops = plan.describe();
        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].converter, "a-b");
        assert_eq!(hops[0].from, "a");
        assert_eq!(hops[0].to, "b");
    }
}
