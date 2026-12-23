//! Pictures traced into drawings: flat areas of colour with lines and
//! curves for edges. For logos, icons and line art.
//!
//! The steps, each a module: the picture is held with its colours as its
//! pixels mix them (`raster`, `color`); its few colours are found
//! (`palette`) and every pixel given to one (`labels`); areas of one
//! colour are gathered with their outlines (`regions`) and put in the
//! order they are painted (`order`); each edge is placed more finely than
//! a pixel by how far it covers the pixels it crosses (`edge`), and lines
//! and curves are fitted to it (`fit`); `shapes` puts the paths together.
//!
//! `Tracer` holds a picture between runs, with what no change of an
//! option undoes, so that a slider can be dragged. Nothing here knows
//! SVG: `io::svg::write` writes the drawing.

pub mod color;
pub mod edge;
pub mod fit;
pub mod labels;
mod math;
pub mod order;
pub mod palette;
pub mod raster;
pub mod regions;
pub mod shapes;

use crate::draw::geom::{Path, Segment};
use crate::image::tracing::{Colors, DEFAULT_DESPECKLE, TraceOptions};

use edge::Crossing;
use labels::Labels;
use order::Order;
use palette::Survey;
use raster::{Gather, Raster};
use regions::{Outlines, Regions};
use shapes::{Draft, Shapes};

/// The pixels on edges past which a picture is taken for a photo and
/// traced at a lower resolution: a logo of 16 megapixels has a tenth.
const MOST_EDGES: usize = 400_000;

/// The pixels a photo is traced at, at most.
const PHOTO_PIXELS: usize = 1_000_000;

/// The areas past which a picture is not what tracing is for, and the
/// specks left out of one when nothing is said of them.
const PHOTO_REGIONS: usize = 3_000;
const PHOTO_DESPECKLE: u32 = 12;

/// The most areas drawn: past them larger and larger specks are left out.
const MOST_REGIONS: usize = 20_000;

/// The sides of pixels one step of a run fits lines and curves to.
const STEP_SIDES: usize = 40_000;

/// Some shapes of one colour.
#[derive(Debug, Clone)]
pub struct Layer {
    /// Red, green, blue and alpha.
    pub color: [u8; 4],
    pub path: Path,
}

/// A traced picture: layers, the bottom first.
#[derive(Debug, Clone, Default)]
pub struct Drawing {
    pub width: u32,
    pub height: u32,
    pub layers: Vec<Layer>,
    pub notes: Notes,
}

impl Drawing {
    /// How many points its lines and curves join at.
    pub fn nodes(&self) -> usize {
        let segments = self.layers.iter().flat_map(|layer| &layer.path.segments);
        segments
            .filter(|segment| !matches!(segment, Segment::Close))
            .count()
    }
}

/// What was made of the picture beyond what was asked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Notes {
    /// It has the detail of a photo.
    pub is_photo: bool,
    /// One pixel traced is so many of the picture's each way.
    pub shrunk: usize,
    /// Areas of fewer pixels were left out, more than was asked.
    pub despeckled: Option<u32>,
}

impl Notes {
    /// The notes in words, for whoever asked for the drawing.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.is_photo {
            warnings.push(
                "the picture has the detail of a photo: tracing is for logos, icons and line art, and makes a photo a large drawing that does not look like it"
                    .to_string(),
            );
        }
        if self.shrunk > 1 {
            warnings.push(format!(
                "the picture is traced at 1/{} of its size, for its detail or its pixels",
                self.shrunk
            ));
        }
        if let Some(area) = self.despeckled {
            warnings.push(format!(
                "areas of fewer than {area} pixels are left out: the picture has too many to draw"
            ));
        }
        warnings
    }
}

/// What the colours of a run follow from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Palette {
    colors: Colors,
    threshold: Option<u8>,
}

/// The picture's areas before any speck is left out.
struct Sorted {
    palette: Palette,
    labels: Labels,
    regions: Regions,
}

/// The picture's areas with their edges found: what the lines and curves
/// are fitted to.
struct Outlined {
    palette: Palette,
    despeckle: Option<u32>,
    labels: Labels,
    regions: Regions,
    outlines: Outlines,
    order: Order,
    crossings: Vec<Crossing>,
    despeckled: Option<u32>,
}

/// A run under way.
struct Run {
    options: TraceOptions,
    draft: Option<Draft>,
}

/// A picture held for tracing, with what the last run found that the next
/// may use again: the colours when only the edges are asked for another
/// way, and the edges when only the curves are.
pub struct Tracer {
    raster: Raster,
    survey: Survey,
    full: (u32, u32),
    factor: usize,
    /// Whether the raster has a pixel more on every side.
    is_framed: bool,
    /// The picture in grays, for black and white, and the threshold it
    /// was made with.
    toned: Option<(Option<u8>, Raster, Survey)>,
    sorted: Option<Sorted>,
    outlined: Option<Outlined>,
    run: Option<Run>,
}

impl Tracer {
    pub fn new(gathered: Gather) -> Tracer {
        let full = (gathered.full.0 as u32, gathered.full.1 as u32);
        let mut factor = gathered.factor.max(1);
        let mut raster = gathered.finish();
        let mut survey = Survey::new(&raster);
        let is_busy = raster.pixels.len() - survey.flat_count > MOST_EDGES;
        if is_busy && raster.pixels.len() > PHOTO_PIXELS {
            let mut shrink = 2;
            while raster.width.div_ceil(shrink) * raster.height.div_ceil(shrink) > PHOTO_PIXELS {
                shrink += 1;
            }
            raster = raster.shrunk(shrink);
            factor *= shrink;
            survey = Survey::new(&raster);
        }
        let is_framed = raster.pixels.iter().any(|pixel| pixel[3] < 128);
        if is_framed {
            raster = raster.framed();
            survey = Survey::new(&raster);
        }
        Tracer {
            raster,
            survey,
            full,
            factor,
            is_framed,
            toned: None,
            sorted: None,
            outlined: None,
            run: None,
        }
    }

    /// Traces the picture.
    pub fn trace(&mut self, options: &TraceOptions) -> Drawing {
        self.begin(options);
        loop {
            if let Some(drawing) = self.step() {
                return drawing;
            }
        }
    }

    /// Starts a run, which `step` carries on; one under way is dropped.
    pub fn begin(&mut self, options: &TraceOptions) {
        self.run = Some(Run {
            options: options.clone(),
            draft: None,
        });
    }

    /// Carries the run on by some milliseconds' work: the drawing once it
    /// is done, an empty one when none was begun. A caller that no longer
    /// wants it stops calling, and may begin another.
    pub fn step(&mut self) -> Option<Drawing> {
        let Some(mut run) = self.run.take() else {
            return Some(Drawing::default());
        };
        let drawing = self.advance(&mut run);
        if drawing.is_none() {
            self.run = Some(run);
        }
        drawing
    }

    fn advance(&mut self, run: &mut Run) -> Option<Drawing> {
        let palette = Palette {
            colors: run.options.colors,
            threshold: run.options.threshold,
        };
        let is_toned = palette.colors == Colors::BlackAndWhite;
        let is_stale = self
            .toned
            .as_ref()
            .is_none_or(|(threshold, _, _)| *threshold != palette.threshold);
        if is_toned && is_stale {
            let toned = labels::toned(&self.raster, palette.threshold);
            let survey = Survey::new(&toned);
            self.toned = Some((palette.threshold, toned, survey));
            return None;
        }
        let (raster, survey) = match &self.toned {
            Some((_, raster, survey)) if is_toned => (raster, survey),
            _ => (&self.raster, &self.survey),
        };
        let sorted = match &self.sorted {
            Some(sorted) if sorted.palette == palette => sorted,
            _ => {
                let labels = Labels::new(raster, survey, &run.options);
                let regions = Regions::new(raster, &labels);
                self.sorted = Some(Sorted {
                    palette,
                    labels,
                    regions,
                });
                return None;
            }
        };
        let is_photo = sorted.regions.regions.len() > PHOTO_REGIONS;
        let outlined = match &self.outlined {
            Some(outlined)
                if outlined.palette == palette && outlined.despeckle == run.options.despeckle =>
            {
                outlined
            }
            _ => {
                let least = run.options.despeckle.unwrap_or(if is_photo {
                    PHOTO_DESPECKLE
                } else {
                    DEFAULT_DESPECKLE
                });
                self.outlined = Some(outlined(raster, sorted, run.options.despeckle, least));
                return None;
            }
        };
        let shapes = Shapes {
            raster,
            labels: &outlined.labels,
            regions: &outlined.regions,
            outlines: &outlined.outlines,
            order: &outlined.order,
            crossings: &outlined.crossings,
        };
        let draft = run.draft.get_or_insert_with(|| {
            let origin = if self.is_framed { -1.0 } else { 0.0 };
            shapes.draft(&run.options, self.factor as f64, origin, self.full)
        });
        if !shapes.advance(draft, STEP_SIDES) {
            return None;
        }
        Some(Drawing {
            width: self.full.0,
            height: self.full.1,
            layers: std::mem::take(&mut draft.layers),
            notes: Notes {
                is_photo: is_photo && palette.colors != Colors::BlackAndWhite,
                shrunk: self.factor,
                despeckled: outlined.despeckled,
            },
        })
    }
}

/// The areas of `sorted` without specks of fewer pixels than `least`, and
/// their edges.
fn outlined(raster: &Raster, sorted: &Sorted, despeckle: Option<u32>, least: u32) -> Outlined {
    let mut labels = sorted.labels.clone();
    let mut regions: Option<Regions> = None;
    let mut least = least;
    let mut despeckled = None;
    // Areas that met by losing what lay between them may be specks still
    // together: once more, but not for ever.
    for _ in 0..3 {
        let from = regions.as_ref().unwrap_or(&sorted.regions);
        if !from.despeckle(&mut labels, least) {
            break;
        }
        regions = Some(Regions::new(raster, &labels));
    }
    while regions.as_ref().unwrap_or(&sorted.regions).regions.len() > MOST_REGIONS {
        least = least.max(1) * 2;
        despeckled = Some(least);
        let from = regions.as_ref().unwrap_or(&sorted.regions);
        from.despeckle(&mut labels, least);
        regions = Some(Regions::new(raster, &labels));
    }
    let regions = regions.unwrap_or_else(|| sorted.regions.clone());
    let outlines = Outlines::new(raster, &labels, &regions);
    let order = Order::new(&labels, &regions, &outlines);
    let crossings = shapes::crossings(raster, &labels, &outlines, &order);
    Outlined {
        palette: sorted.palette,
        despeckle,
        labels,
        regions,
        outlines,
        order,
        crossings,
        despeckled,
    }
}
