//! Colours measured two ways: as the pixels mix them, and as the eye
//! tells them apart (Oklab, Björn Ottosson 2020, with alpha beside it).

use std::sync::OnceLock;

use super::math::{cube_root, to_the_2_4};
use super::raster::Pixel;

/// A colour as pixels mix: red, green, blue times alpha, and alpha, each
/// 0 to 255.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Mixed(pub [f32; 4]);

impl From<Pixel> for Mixed {
    fn from(pixel: Pixel) -> Mixed {
        Mixed(pixel.map(f32::from))
    }
}

impl Mixed {
    pub fn minus(self, other: Mixed) -> Mixed {
        let mut difference = self.0;
        for (value, taken) in difference.iter_mut().zip(other.0) {
            *value -= taken;
        }
        Mixed(difference)
    }

    pub fn dot(self, other: Mixed) -> f32 {
        let [red, green, blue, alpha] = self.0;
        red * other.0[0] + green * other.0[1] + blue * other.0[2] + alpha * other.0[3]
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn distance(self, other: Mixed) -> f32 {
        self.minus(other).length()
    }

    /// Where this colour lies on the way from `start` to `end`, 0 to 1,
    /// and how far off that line it is.
    pub fn between(self, start: Mixed, end: Mixed) -> (f32, f32) {
        let whole = end.minus(start);
        let from_start = self.minus(start);
        let square = whole.dot(whole);
        if square <= f32::EPSILON {
            return (0.0, from_start.length());
        }
        let share = (from_start.dot(whole) / square).clamp(0.0, 1.0);
        let mut off = from_start.0;
        for (value, step) in off.iter_mut().zip(whole.0) {
            *value -= share * step;
        }
        (share, Mixed(off).length())
    }

    /// The nearest pixel, its colour no longer multiplied by its alpha.
    pub fn plain(self) -> [u8; 4] {
        let alpha = self.0[3];
        if alpha < 0.5 {
            return [0; 4];
        }
        let part = |value: f32| (value * 255.0 / alpha).round().clamp(0.0, 255.0) as u8;
        [
            part(self.0[0]),
            part(self.0[1]),
            part(self.0[2]),
            alpha.round().clamp(0.0, 255.0) as u8,
        ]
    }

    /// The colour as it is told apart by eye.
    pub fn seen(self) -> Seen {
        let alpha = self.0[3] / 255.0;
        if alpha <= 0.0 {
            return Seen([0.0; 4]);
        }
        // A little stray light, as a screen has in a room: without it
        // the darkest colours, all black to the eye, lie far apart.
        let linear =
            |value: f32| 0.0025 + linear_of((value / alpha).round().clamp(0.0, 255.0) as u8);
        let (red, green, blue) = (linear(self.0[0]), linear(self.0[1]), linear(self.0[2]));
        let long = cube_root(0.412_221_46 * red + 0.536_332_55 * green + 0.051_445_995 * blue);
        let medium = cube_root(0.211_903_5 * red + 0.680_699_5 * green + 0.107_396_96 * blue);
        let short = cube_root(0.088_302_46 * red + 0.281_718_85 * green + 0.629_978_7 * blue);
        let lightness = 0.210_454_26 * long + 0.793_617_8 * medium - 0.004_072_047 * short;
        let green_red = 1.977_998_5 * long - 2.428_592_2 * medium + 0.450_593_7 * short;
        let blue_yellow = 0.025_904_037 * long + 0.782_771_77 * medium - 0.808_675_77 * short;
        Seen([
            lightness * alpha,
            green_red * alpha,
            blue_yellow * alpha,
            alpha,
        ])
    }
}

fn linear_of(value: u8) -> f32 {
    static TABLE: OnceLock<[f32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = [0.0; 256];
        for (index, entry) in table.iter_mut().enumerate() {
            let encoded = index as f64 / 255.0;
            let linear = if encoded <= 0.040_45 {
                encoded / 12.92
            } else {
                to_the_2_4((encoded + 0.055) / 1.055)
            };
            *entry = linear as f32;
        }
        table
    });
    table[usize::from(value)]
}

/// A colour as the eye tells it: Oklab's three parts times alpha, and
/// alpha. Black and white are 1 apart; 0.02 is about what is just seen.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Seen(pub [f32; 4]);

impl Seen {
    pub fn distance_squared(self, other: Seen) -> f32 {
        let mut total = 0.0;
        for (value, against) in self.0.iter().zip(other.0) {
            total += (value - against) * (value - against);
        }
        total
    }

    pub fn distance(self, other: Seen) -> f32 {
        self.distance_squared(other).sqrt()
    }
}
