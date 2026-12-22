//! `mix-blend-mode`: how a group's colours combine with what is beneath
//! it, by the W3C Compositing and Blending specification. Every mode is
//! composited source-over; the mode only changes the colour where both
//! layers have alpha.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    /// Colours and alphas added, each capped at one.
    PlusLighter,
}

impl Blend {
    pub fn parse(text: &str) -> Option<Blend> {
        Some(match text.trim() {
            "normal" => Blend::Normal,
            "multiply" => Blend::Multiply,
            "screen" => Blend::Screen,
            "overlay" => Blend::Overlay,
            "darken" => Blend::Darken,
            "lighten" => Blend::Lighten,
            "color-dodge" => Blend::ColorDodge,
            "color-burn" => Blend::ColorBurn,
            "hard-light" => Blend::HardLight,
            "soft-light" => Blend::SoftLight,
            "difference" => Blend::Difference,
            "exclusion" => Blend::Exclusion,
            "hue" => Blend::Hue,
            "saturation" => Blend::Saturation,
            "color" => Blend::Color,
            "luminosity" => Blend::Luminosity,
            "plus-lighter" => Blend::PlusLighter,
            _ => return None,
        })
    }
}

/// Composites premultiplied `source` (already scaled by its coverage)
/// onto premultiplied `backdrop` with `mode`.
pub fn blend(mode: Blend, source: [f32; 4], backdrop: &mut [f32]) {
    if mode == Blend::PlusLighter {
        let alpha = (source[3] + backdrop[3]).min(1.0);
        for channel in 0..3 {
            backdrop[channel] = (source[channel] + backdrop[channel]).min(alpha);
        }
        backdrop[3] = alpha;
        return;
    }
    let source_alpha = source[3];
    let backdrop_alpha = backdrop[3];
    if mode == Blend::Normal || backdrop_alpha <= 0.0 || source_alpha <= 0.0 {
        let keep = 1.0 - source_alpha;
        for channel in 0..4 {
            backdrop[channel] = source[channel] + backdrop[channel] * keep;
        }
        return;
    }
    let straight_source = [
        source[0] / source_alpha,
        source[1] / source_alpha,
        source[2] / source_alpha,
    ];
    let straight_backdrop = [
        backdrop[0] / backdrop_alpha,
        backdrop[1] / backdrop_alpha,
        backdrop[2] / backdrop_alpha,
    ];
    let mixed = match mode {
        Blend::Hue => set_luminosity(
            set_saturation(straight_source, saturation(straight_backdrop)),
            luminosity(straight_backdrop),
        ),
        Blend::Saturation => set_luminosity(
            set_saturation(straight_backdrop, saturation(straight_source)),
            luminosity(straight_backdrop),
        ),
        Blend::Color => set_luminosity(straight_source, luminosity(straight_backdrop)),
        Blend::Luminosity => set_luminosity(straight_backdrop, luminosity(straight_source)),
        separable => [
            separate(separable, straight_source[0], straight_backdrop[0]),
            separate(separable, straight_source[1], straight_backdrop[1]),
            separate(separable, straight_source[2], straight_backdrop[2]),
        ],
    };
    let both = source_alpha * backdrop_alpha;
    for channel in 0..3 {
        backdrop[channel] = (1.0 - backdrop_alpha) * source[channel]
            + (1.0 - source_alpha) * backdrop[channel]
            + both * mixed[channel].clamp(0.0, 1.0);
    }
    backdrop[3] = source_alpha + backdrop_alpha - both;
}

fn separate(mode: Blend, source: f32, backdrop: f32) -> f32 {
    match mode {
        Blend::Multiply => source * backdrop,
        Blend::Screen => source + backdrop - source * backdrop,
        Blend::Overlay => hard_light(backdrop, source),
        Blend::Darken => source.min(backdrop),
        Blend::Lighten => source.max(backdrop),
        Blend::ColorDodge => {
            if backdrop <= 0.0 {
                0.0
            } else if source >= 1.0 {
                1.0
            } else {
                (backdrop / (1.0 - source)).min(1.0)
            }
        }
        Blend::ColorBurn => {
            if backdrop >= 1.0 {
                1.0
            } else if source <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - backdrop) / source).min(1.0)
            }
        }
        Blend::HardLight => hard_light(source, backdrop),
        Blend::SoftLight => {
            if source <= 0.5 {
                backdrop - (1.0 - 2.0 * source) * backdrop * (1.0 - backdrop)
            } else {
                let curve = if backdrop <= 0.25 {
                    ((16.0 * backdrop - 12.0) * backdrop + 4.0) * backdrop
                } else {
                    backdrop.sqrt()
                };
                backdrop + (2.0 * source - 1.0) * (curve - backdrop)
            }
        }
        Blend::Difference => (source - backdrop).abs(),
        Blend::Exclusion => source + backdrop - 2.0 * source * backdrop,
        _ => source,
    }
}

fn hard_light(source: f32, backdrop: f32) -> f32 {
    if source <= 0.5 {
        backdrop * 2.0 * source
    } else {
        let doubled = 2.0 * source - 1.0;
        backdrop + doubled - backdrop * doubled
    }
}

fn luminosity(color: [f32; 3]) -> f32 {
    0.3 * color[0] + 0.59 * color[1] + 0.11 * color[2]
}

fn saturation(color: [f32; 3]) -> f32 {
    color[0].max(color[1]).max(color[2]) - color[0].min(color[1]).min(color[2])
}

fn set_luminosity(color: [f32; 3], target: f32) -> [f32; 3] {
    let shift = target - luminosity(color);
    clip_color([color[0] + shift, color[1] + shift, color[2] + shift])
}

fn clip_color(color: [f32; 3]) -> [f32; 3] {
    let light = luminosity(color);
    let low = color[0].min(color[1]).min(color[2]);
    let high = color[0].max(color[1]).max(color[2]);
    let mut out = color;
    if low < 0.0 {
        for channel in &mut out {
            *channel = light + (*channel - light) * light / (light - low);
        }
    }
    if high > 1.0 {
        for channel in &mut out {
            *channel = light + (*channel - light) * (1.0 - light) / (high - light);
        }
    }
    out
}

fn set_saturation(color: [f32; 3], target: f32) -> [f32; 3] {
    let high = color[0].max(color[1]).max(color[2]);
    let low = color[0].min(color[1]).min(color[2]);
    if high <= low {
        return [0.0; 3];
    }
    let mut out = [0.0; 3];
    for channel in 0..3 {
        out[channel] = (color[channel] - low) * target / (high - low);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiply_of_opaque_colours_multiplies() {
        let mut backdrop = [0.5, 1.0, 0.0, 1.0];
        blend(Blend::Multiply, [0.5, 0.5, 1.0, 1.0], &mut backdrop);
        assert_eq!(backdrop, [0.25, 0.5, 0.0, 1.0]);
    }

    #[test]
    fn over_nothing_every_mode_is_the_source() {
        let mut backdrop = [0.0; 4];
        blend(Blend::Difference, [0.2, 0.4, 0.6, 1.0], &mut backdrop);
        assert_eq!(backdrop, [0.2, 0.4, 0.6, 1.0]);
    }

    #[test]
    fn luminosity_keeps_the_backdrop_hue() {
        let mut backdrop = [1.0, 0.0, 0.0, 1.0];
        blend(Blend::Luminosity, [1.0, 1.0, 1.0, 1.0], &mut backdrop);
        // White's luminosity on red: as light as possible while still red.
        assert!(backdrop[0] >= backdrop[1] && (backdrop[1] - backdrop[2]).abs() < 1e-6);
    }
}
