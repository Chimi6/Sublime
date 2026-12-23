//! A drawing as a list of what to paint, in order, in device pixels:
//! filled shapes (a stroke is one), pictures, groups composited with an
//! opacity, a blend mode, a clip, or a mask, and drawings put through a
//! filter. A reader of a vector format builds the list; `compose` draws
//! it.

use std::rc::Rc;

use super::blend::Blend;
use super::filter::Filtered;
use super::geom::{Rect, Transform};
use super::paint::Paint;
use super::raster::FillRule;
use super::shape::Shape;
use crate::image::Image;

pub enum Item {
    Fill(Fill),
    Picture(Picture),
    Group(Group),
    Filtered(Box<Filtered>),
}

pub struct Fill {
    pub shape: Shape,
    pub rule: FillRule,
    pub paint: Paint,
    /// Cuts the fill itself, with no layer made for it.
    pub clip: Option<Rc<Clip>>,
    /// How its colours combine with what is beneath it.
    pub blend: Blend,
}

/// How a picture's pixels become the device's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sampling {
    /// The one the device pixel's centre lies in.
    Nearest,
    /// Between the four around it.
    Linear,
    /// From the sixteen around it.
    Cubic,
}

pub struct Picture {
    /// Straight RGBA, eight bits a channel.
    pub image: Rc<Image>,
    /// From device pixels to the picture's pixels.
    pub inverse: Transform,
    /// Where the picture is drawn: its rectangle, mapped.
    pub area: Shape,
    pub sampling: Sampling,
    pub opacity: f32,
    pub clip: Option<Rc<Clip>>,
    pub blend: Blend,
}

pub struct Group {
    pub items: Vec<Item>,
    pub opacity: f32,
    /// How the group's colours combine with what is beneath it.
    pub blend: Blend,
    pub clip: Option<Rc<Clip>>,
    pub mask: Option<Rc<Mask>>,
    pub bounds: Rect,
    /// Whether the group is drawn on nothing (as a drawing's groups are)
    /// and then set on what is beneath; one that is not is drawn on a copy
    /// of that, so blend modes inside it meet what lies under the group.
    pub isolated: bool,
}

impl Group {
    /// The items shown through `clip` alone; `None` when it shows nothing.
    pub fn clipped(items: Vec<Item>, clip: Clip) -> Option<Group> {
        let bounds = bounds_of(&items).intersect(&clip.bounds());
        (!bounds.is_empty()).then(|| Group {
            items,
            opacity: 1.0,
            blend: Blend::Normal,
            clip: Some(Rc::new(clip)),
            mask: None,
            bounds,
            isolated: true,
        })
    }
}

/// The union of shapes, each with its clip rule (and its own clip, when
/// a shape in the clip path has one), cut by an outer clip.
pub struct Clip {
    pub shapes: Vec<ClipShape>,
    pub clip: Option<Rc<Clip>>,
}

pub struct ClipShape {
    pub shape: Shape,
    pub rule: FillRule,
    pub clip: Option<Rc<Clip>>,
}

impl Clip {
    /// A clip to one shape.
    pub fn to_shape(shape: Shape, rule: FillRule) -> Clip {
        Clip {
            shapes: vec![ClipShape {
                shape,
                rule,
                clip: None,
            }],
            clip: None,
        }
    }

    /// The bounds the clip can show: its shapes', within its own clip's.
    pub fn bounds(&self) -> Rect {
        let mut bounds = Rect::EMPTY;
        for shape in &self.shapes {
            let own = match &shape.clip {
                Some(clip) => shape.shape.bounds.intersect(&clip.bounds()),
                None => shape.shape.bounds,
            };
            bounds = bounds.union(&own);
        }
        match &self.clip {
            Some(outer) => bounds.intersect(&outer.bounds()),
            None => bounds,
        }
    }
}

pub struct Mask {
    pub items: Vec<Item>,
    /// The mask's region: nothing outside it shows.
    pub region: Shape,
    pub luminance: bool,
    /// Whether the luminance is taken in linear light.
    pub linear: bool,
    /// What each value of the mask becomes, in 256 steps.
    pub transfer: Option<Rc<[f32; 256]>>,
    pub mask: Option<Rc<Mask>>,
}

impl Item {
    pub fn bounds(&self) -> Rect {
        match self {
            Item::Fill(fill) => fill.shape.bounds,
            Item::Picture(picture) => picture.area.bounds,
            Item::Group(group) => group.bounds,
            Item::Filtered(filtered) => filtered.bounds,
        }
    }

    /// The bounds of what the item draws, exactly (its shapes flattened).
    pub fn exact_bounds(&self) -> Rect {
        match self {
            Item::Fill(fill) => fill.shape.exact_bounds(),
            Item::Picture(picture) => picture.area.exact_bounds(),
            Item::Group(group) => {
                let mut bounds = Rect::EMPTY;
                for item in &group.items {
                    bounds = bounds.union(&item.exact_bounds());
                }
                bounds.intersect(&group.bounds)
            }
            Item::Filtered(filtered) => filtered.bounds,
        }
    }
}

/// The union of the items' bounds.
pub fn bounds_of(items: &[Item]) -> Rect {
    items
        .iter()
        .fold(Rect::EMPTY, |bounds, item| bounds.union(&item.bounds()))
}
