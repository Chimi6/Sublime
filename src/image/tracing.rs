//! What a picture traced into a drawing is asked to be: the options of
//! the conversions into SVG, which the command line and the WebAssembly
//! module name in every build (`src/trace` does the tracing).

use crate::format::Setting;

/// The colours a drawing is made in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Colors {
    /// As many as the picture is found to have.
    #[default]
    Auto,
    /// At most so many, `MIN_COLORS` to `MAX_COLORS`.
    Count(u8),
    /// Black shapes on white, parted by a lightness.
    BlackAndWhite,
}

/// The lightness that parts black from white.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Threshold {
    /// Found from the picture: one for all of it, or, when it is a page
    /// under uneven light, as `Local`.
    #[default]
    Auto,
    /// For each place by the paper around it.
    Local,
    /// This one, 0 to 255.
    At(u8),
}

impl Threshold {
    /// `auto`, `local`, or a lightness.
    pub fn parse(text: &str) -> Option<Threshold> {
        match text {
            "auto" => Some(Threshold::Auto),
            "local" => Some(Threshold::Local),
            lightness => lightness.parse().ok().map(Threshold::At),
        }
    }
}

/// What the shapes of a drawing are made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Outline {
    /// Lines and curves along the picture's edges.
    #[default]
    Curves,
    /// The picture's own pixels, for pixel art: each a square, in its own
    /// colour.
    Pixels,
}

/// The fewest and the most colours that can be asked for.
pub const MIN_COLORS: u8 = 2;
pub const MAX_COLORS: u8 = 64;

/// `smoothing` when none is given.
pub const DEFAULT_SMOOTHING: u8 = 50;
/// `corners` when none is given.
pub const DEFAULT_CORNERS: u8 = 50;
/// `despeckle` when none is given, in pixels.
pub const DEFAULT_DESPECKLE: u32 = 4;
/// The largest speck that can be asked to be left out.
pub const MAX_DESPECKLE: u32 = 10_000;

/// How a picture is traced.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraceOptions {
    pub shapes: Outline,
    pub colors: Colors,
    /// Below which lightness black and white is black.
    pub threshold: Threshold,
    /// 0 (every wobble of the edge kept) to 100 (the fewest curves).
    pub smoothing: Option<u8>,
    /// 0 (every corner rounded) to 100 (every turn a corner).
    pub corners: Option<u8>,
    /// Areas of fewer pixels go to the colour around them.
    pub despeckle: Option<u32>,
}

impl Colors {
    /// `auto`, `bw`, or a count.
    pub fn parse(text: &str) -> Option<Colors> {
        match text {
            "auto" => Some(Colors::Auto),
            "bw" => Some(Colors::BlackAndWhite),
            count => count
                .parse::<u8>()
                .ok()
                .filter(|count| (MIN_COLORS..=MAX_COLORS).contains(count))
                .map(Colors::Count),
        }
    }
}

impl Outline {
    pub const ALL: [Outline; 2] = [Outline::Curves, Outline::Pixels];

    pub fn name(self) -> &'static str {
        match self {
            Outline::Curves => "curves",
            Outline::Pixels => "pixels",
        }
    }

    pub fn parse(text: &str) -> Option<Outline> {
        Outline::ALL.into_iter().find(|kind| kind.name() == text)
    }
}

impl TraceOptions {
    /// Sets the option `name` (the command line's flag without its
    /// dashes) from its value; `None` when it does not take that.
    pub fn set(&mut self, name: &str, value: &str) -> Option<()> {
        match name {
            "shapes" => self.shapes = Outline::parse(value)?,
            "colors" => self.colors = Colors::parse(value)?,
            "threshold" => self.threshold = Threshold::parse(value)?,
            "smoothing" => self.smoothing = Some(share(value)?),
            "corners" => self.corners = Some(share(value)?),
            "despeckle" => {
                let area = value.parse().ok().filter(|area| *area <= MAX_DESPECKLE)?;
                self.despeckle = Some(area);
            }
            _ => return None,
        }
        Some(())
    }

    /// What the option `name` takes, for one who gave it something else.
    pub fn expected(name: &str) -> &'static str {
        match name {
            "shapes" => "curves or pixels",
            "colors" => "auto, a number from 2 to 64, or bw",
            "threshold" => "auto, local, or a number from 0 to 255",
            "despeckle" => "an area in pixels from 0 to 10000",
            _ => "a number from 0 to 100",
        }
    }

    /// The options given.
    pub fn given(&self) -> Vec<Setting> {
        let given = [
            (self.shapes != Outline::Curves, Setting::Shapes),
            (self.colors != Colors::Auto, Setting::Colors),
            (self.threshold != Threshold::Auto, Setting::Threshold),
            (self.smoothing.is_some(), Setting::Smoothing),
            (self.corners.is_some(), Setting::Corners),
            (self.despeckle.is_some(), Setting::Despeckle),
        ];
        given
            .into_iter()
            .filter(|(is_given, _)| *is_given)
            .map(|(_, setting)| setting)
            .collect()
    }

    /// Why these options do not go together, if they do not.
    pub fn conflict(&self) -> Option<&'static str> {
        if self.shapes == Outline::Pixels && self.given().len() > 1 {
            return Some(
                "--shapes pixels draws every pixel as it is: --colors, --threshold, --smoothing, --corners and --despeckle do not go with it",
            );
        }
        let is_misplaced =
            self.threshold != Threshold::Auto && self.colors != Colors::BlackAndWhite;
        is_misplaced.then_some("--threshold parts black from white: it goes with --colors bw")
    }
}

fn share(value: &str) -> Option<u8> {
    value.parse().ok().filter(|share| *share <= 100)
}
