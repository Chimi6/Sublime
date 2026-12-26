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
//! For black and white of a page the light on it is divided out first
//! (`light`). Pixel art can be drawn as it is instead, by its squares (`pixels`).
//!
//! `Tracer` holds a picture between runs, with what no change of an
//! option undoes, so that a slider can be dragged. Nothing here knows
//! SVG: `io::svg::write` writes the drawing.

pub mod color;
pub mod edge;
pub mod fit;
pub mod labels;
pub mod light;
mod math;
pub mod order;
pub mod palette;
pub mod pixels;
pub mod raster;
pub mod regions;
pub mod shapes;

use std::rc::Rc;

use crate::draw::blend::Blend;
use crate::draw::compose::render_items;
use crate::draw::geom::{Path, Segment, Transform};
use crate::draw::list::{Fill, Item};
use crate::draw::paint::Paint;
use crate::draw::raster::FillRule;
use crate::draw::shape::Shape;
use crate::image::tracing::{Colors, DEFAULT_DESPECKLE, Outline, Threshold, TraceOptions};

use crate::limits::{Budget, DRAW_HELD, DRAW_WORK};

use edge::Crossing;
use labels::Labels;
use order::Order;
use palette::Survey;
use pixels::{Source, Squares};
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

/// The most pixels of a picture that may be pixel art, and how many times
/// larger it is made before its edges are looked for.
const SMALL_PIXELS: usize = 1 << 16;
const ENLARGED: usize = 4;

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
    /// How many of the picture's pixels one square is wide, in a drawing
    /// of the picture's pixels (`Outline::Pixels`), whose paths count in
    /// squares; the others' count in pixels.
    pub pixel_size: Option<u32>,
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
    /// It is drawn in fewer colours than were asked for: how many, and
    /// how many those were.
    pub fewer_colors: Option<(usize, u8)>,
    /// It is a small picture shaded pixel by pixel, its edges guessed.
    pub is_art: bool,
    /// Its pixels were enlarged so many times and compressed since: their
    /// colours are guessed.
    pub guessed_pixels: Option<usize>,
    /// Its pixels are drawn as they are, and it is no pixel art.
    pub is_worn: bool,
}

/// Why a picture is not drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Its pixels make more shapes than anything opens.
    TooDetailed,
    /// It is not held at its own size.
    TooLarge,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Refused::TooDetailed => {
                "the picture has too much detail to draw each pixel as a square: shapes pixels is for pixel art, small or enlarged without smoothing"
            }
            Refused::TooLarge => {
                "the picture is too large to draw each pixel as a square: 16 megapixels at most"
            }
        })
    }
}

impl std::error::Error for Refused {}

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
        if let Some((found, asked)) = self.fewer_colors {
            warnings.push(format!(
                "drawn in {found} colours, not the {asked} asked for: no more cover an area of their own (what compression or smoothing leaves along an edge is not counted)"
            ));
        }
        if self.is_art {
            warnings.push(
                "the picture is small and shaded pixel by pixel, which says little of where its edges run: they are rounded, and a larger picture traces better (shapes pixels keeps pixel art as it is)"
                    .to_string(),
            );
        }
        if let Some(size) = self.guessed_pixels {
            warnings.push(format!(
                "the pixels were enlarged {size} times and compressed since: each is drawn in the colour found in its middle, colours nearly alike as one"
            ));
        }
        if self.is_worn {
            warnings.push(
                "the picture has more colours than pixel art: it may have been smoothed, enlarged with blur or compressed, and every pixel is drawn as it is"
                    .to_string(),
            );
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
    threshold: Threshold,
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
    /// Pixel art made larger (`Labels::enlarged`), `ENLARGED` times.
    enlarged: Option<Raster>,
    labels: Labels,
    regions: Regions,
    outlines: Outlines,
    order: Order,
    crossings: Vec<Crossing>,
    despeckled: Option<u32>,
}

impl Outlined {
    /// How many times larger than the picture its edges were found.
    fn scale(&self) -> f64 {
        if self.enlarged.is_some() {
            ENLARGED as f64
        } else {
            1.0
        }
    }

    fn shapes<'a>(&'a self, raster: &'a Raster) -> Shapes<'a> {
        Shapes {
            raster: self.enlarged.as_ref().unwrap_or(raster),
            labels: &self.labels,
            regions: &self.regions,
            outlines: &self.outlines,
            order: &self.order,
            crossings: &self.crossings,
        }
    }

    /// How far a drawing of it is from the picture itself, drawn at its
    /// size: the mean square difference, or as far as can be when it is
    /// too much to draw.
    fn off(&self, raster: &Raster) -> f64 {
        let (width, height) = (raster.width, raster.height);
        let shapes = self.shapes(raster);
        let mut draft = shapes.draft(
            &TraceOptions::default(),
            1.0 / self.scale(),
            0.0,
            (width as u32, height as u32),
        );
        while !shapes.advance(&mut draft, usize::MAX) {}
        let paint = |layer: Layer| {
            let [red, green, blue, alpha] = layer.color.map(|part| f32::from(part) / 255.0);
            Item::Fill(Fill {
                shape: Shape::fill(Rc::new(layer.path), Transform::IDENTITY),
                rule: FillRule::NonZero,
                paint: Paint::Solid([red * alpha, green * alpha, blue * alpha, alpha]),
                clip: None,
                blend: Blend::Normal,
            })
        };
        let items: Vec<Item> = draft.layers.into_iter().map(paint).collect();
        let mut budget = Budget::new(DRAW_WORK);
        let Ok(drawn) = render_items(&items, width, height, &mut budget, DRAW_HELD) else {
            return f64::MAX;
        };
        let parts = raster.pixels.iter().flatten().zip(&drawn);
        let squares = parts.map(|(part, drawn)| {
            let off = f64::from(*part) / 255.0 - f64::from(*drawn);
            off * off
        });
        squares.sum::<f64>() / drawn.len().max(1) as f64
    }
}

/// How much farther from the picture its rounded drawing may be than the
/// plain one, as mean squares.
const ROUNDED_OFF: f64 = 1.2;

/// A run under way.
struct Run {
    options: TraceOptions,
    draft: Option<Draft>,
    squares: Option<Squares>,
}

/// A picture held for tracing, with what the last run found that the next
/// may use again: the colours when only the edges are asked for another
/// way, and the edges when only the curves are.
pub struct Tracer {
    raster: Raster,
    /// The picture before it was shrunk for its detail, for its pixels.
    whole: Option<Raster>,
    /// The colours of its see-through pixels (`Gather::faint`).
    faint: Vec<[u8; 3]>,
    survey: Survey,
    full: (u32, u32),
    factor: usize,
    /// Whether the raster has a pixel more on every side.
    is_framed: bool,
    /// The picture in grays, for black and white, and the threshold it
    /// was made with.
    toned: Option<(Threshold, Raster, Survey)>,
    sorted: Option<Sorted>,
    outlined: Option<Outlined>,
    run: Option<Run>,
}

impl Tracer {
    pub fn new(mut gathered: Gather) -> Tracer {
        let full = (gathered.full.0 as u32, gathered.full.1 as u32);
        let mut factor = gathered.factor.max(1);
        let is_whole = factor == 1;
        let faint = std::mem::take(&mut gathered.faint);
        let mut raster = gathered.finish();
        let mut survey = Survey::new(&raster);
        let mut whole = None;
        let is_busy = raster.pixels.len() - survey.flat_count > MOST_EDGES;
        if is_busy && raster.pixels.len() > PHOTO_PIXELS {
            let mut shrink = 2;
            while raster.width.div_ceil(shrink) * raster.height.div_ceil(shrink) > PHOTO_PIXELS {
                shrink += 1;
            }
            let shrunk = raster.shrunk(shrink);
            let before = std::mem::replace(&mut raster, shrunk);
            whole = is_whole.then_some(before);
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
            whole,
            faint,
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

    /// Traces the picture; fails only when its pixels are asked for
    /// (`Outline::Pixels`) and are too many.
    pub fn trace(&mut self, options: &TraceOptions) -> Result<Drawing, Refused> {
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
            squares: None,
        });
    }

    /// Carries the run on by some milliseconds' work: the drawing once it
    /// is done, an empty one when none was begun. A caller that no longer
    /// wants it stops calling, and may begin another.
    pub fn step(&mut self) -> Option<Result<Drawing, Refused>> {
        let Some(mut run) = self.run.take() else {
            return Some(Ok(Drawing::default()));
        };
        let drawing = match run.options.shapes {
            Outline::Curves => self.advance(&mut run).map(Ok),
            Outline::Pixels => self.squares(&mut run).transpose(),
        };
        if drawing.is_none() {
            self.run = Some(run);
        }
        drawing
    }

    /// `advance` for the picture's own pixels.
    fn squares(&self, run: &mut Run) -> Result<Option<Drawing>, Refused> {
        let Some(squares) = &run.squares else {
            let source = match &self.whole {
                Some(whole) => Source {
                    raster: whole,
                    inset: 0,
                    faint: &self.faint,
                },
                None if self.factor == 1 => Source {
                    raster: &self.raster,
                    inset: usize::from(self.is_framed),
                    faint: &self.faint,
                },
                None => return Err(Refused::TooLarge),
            };
            run.squares = Some(Squares::new(&source).ok_or(Refused::TooDetailed)?);
            return Ok(None);
        };
        Ok(Some(Drawing {
            width: self.full.0,
            height: self.full.1,
            pixel_size: Some(squares.size as u32),
            layers: squares.layers().ok_or(Refused::TooDetailed)?,
            notes: Notes {
                guessed_pixels: squares.is_guessed.then_some(squares.size),
                is_worn: squares.is_photo(),
                ..Notes::default()
            },
        }))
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
                    // What enlarging made of a speck of that size.
                    let blur = sorted.labels.blur;
                    (f64::from(DEFAULT_DESPECKLE) * blur * blur) as u32
                });
                let is_art = survey.is_shaded && !is_toned && raster.pixels.len() <= SMALL_PIXELS;
                let ask = |is_art| outlined(raster, sorted, run.options.despeckle, least, is_art);
                let mut found = ask(false);
                if is_art {
                    // Whether it is pixel art, or a small picture whose
                    // half-covered pixels say where its edges run, shows
                    // in which drawing of it is the nearer.
                    let rounded = ask(true);
                    if rounded.off(raster) <= ROUNDED_OFF * found.off(raster) {
                        found = rounded;
                    }
                }
                self.outlined = Some(found);
                return None;
            }
        };
        let enlarged = outlined.scale();
        let shapes = outlined.shapes(raster);
        let draft = run.draft.get_or_insert_with(|| {
            let origin = if self.is_framed { -enlarged } else { 0.0 };
            let scale = self.factor as f64 / enlarged;
            shapes.draft(&run.options, scale, origin, self.full)
        });
        if !shapes.advance(draft, STEP_SIDES) {
            return None;
        }
        Some(Drawing {
            width: self.full.0,
            height: self.full.1,
            pixel_size: None,
            layers: std::mem::take(&mut draft.layers),
            notes: Notes {
                is_photo: is_photo && palette.colors != Colors::BlackAndWhite,
                shrunk: self.factor,
                despeckled: outlined.despeckled,
                fewer_colors: match palette.colors {
                    Colors::Count(asked) => Some((outlined.labels.colored(), asked))
                        .filter(|(found, asked)| *found < usize::from(*asked)),
                    _ => None,
                },
                is_art: outlined.enlarged.is_some(),
                guessed_pixels: None,
                is_worn: false,
            },
        })
    }
}

/// The areas of `sorted` without specks of fewer pixels than `least`, and
/// their edges; of pixel art (`is_art`) rounded first.
fn outlined(
    raster: &Raster,
    sorted: &Sorted,
    despeckle: Option<u32>,
    least: u32,
    is_art: bool,
) -> Outlined {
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
    let mut regions = regions.unwrap_or_else(|| sorted.regions.clone());
    let mut enlarged = None;
    if is_art {
        let (larger, sorted) = labels.enlarged(ENLARGED);
        labels = sorted;
        regions = Regions::new(&larger, &labels);
        enlarged = Some(larger);
    }
    let raster = enlarged.as_ref().unwrap_or(raster);
    let outlines = Outlines::new(raster, &labels, &regions);
    let order = Order::new(&labels, &regions, &outlines);
    let crossings = shapes::crossings(raster, &labels, &outlines, &order);
    Outlined {
        palette: sorted.palette,
        despeckle,
        enlarged,
        labels,
        regions,
        outlines,
        order,
        crossings,
        despeckled,
    }
}
