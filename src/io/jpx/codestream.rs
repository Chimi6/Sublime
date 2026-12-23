//! The codestream: its markers, the tiles, and the packets that carry
//! each code-block's data a layer at a time.

use super::block::{self, Segment};
use super::wavelet::{self, Band};
use super::{Result, fail, u16_at, u32_at};

/// The most pixels an image has, over all its components.
const MOST_SAMPLES: u64 = 1 << 29;
/// The most code-blocks and precincts held for a tile.
const MOST_BLOCKS: usize = 1 << 22;

pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub depth: u32,
    /// Each component's samples at the picture's size, 0 to 255.
    pub planes: Vec<Vec<u8>>,
}

#[derive(Clone, Copy)]
struct Component {
    depth: u32,
    is_signed: bool,
    /// Subsampling across and down.
    step: (usize, usize),
}

struct Size {
    /// The image on the reference grid, and the tiles'.
    area: [usize; 4],
    tile: (usize, usize),
    tile_origin: (usize, usize),
    components: Vec<Component>,
}

/// How a component is coded (`COD`, `COC`).
#[derive(Clone)]
struct Coding {
    levels: usize,
    /// The code-blocks' sides, as powers of two.
    block: (u32, u32),
    style: u8,
    is_reversible: bool,
    /// The precincts' sides at each resolution, as powers of two.
    precincts: Vec<(u32, u32)>,
}

/// How a component's coefficients are quantized (`QCD`, `QCC`).
#[derive(Clone)]
struct Quantization {
    style: u8,
    guard: u32,
    /// Exponent and mantissa of each subband's step.
    steps: Vec<(u32, u32)>,
}

/// One order packets come in, and as far as it goes (`POC`).
#[derive(Clone, Copy)]
struct Progression {
    resolutions: (usize, usize),
    components: (usize, usize),
    layers: usize,
    order: u8,
}

/// All that says how a tile is coded: the image's, with its own on top.
#[derive(Clone)]
struct Settings {
    has_starts: bool,
    has_ends: bool,
    order: u8,
    layers: usize,
    is_mixed: bool,
    coding: Vec<Option<Coding>>,
    quantization: Vec<Option<Quantization>>,
    /// Whether a component's own setting stands over the common one.
    own_coding: Vec<bool>,
    own_quantization: Vec<bool>,
    shifts: Vec<u32>,
    progressions: Vec<Progression>,
}

fn size(data: &[u8]) -> Option<Size> {
    let area = [
        u32_at(data, 12)?,
        u32_at(data, 16)?,
        u32_at(data, 4)?,
        u32_at(data, 8)?,
    ];
    let count = u16_at(data, 36)?;
    let mut components = Vec::with_capacity(count);
    for index in 0..count {
        let entry = data.get(38 + 3 * index..41 + 3 * index)?;
        components.push(Component {
            depth: u32::from(entry[0] & 0x7F) + 1,
            is_signed: entry[0] & 0x80 != 0,
            step: (usize::from(entry[1]), usize::from(entry[2])),
        });
    }
    Some(Size {
        area,
        tile: (u32_at(data, 20)?, u32_at(data, 24)?),
        tile_origin: (u32_at(data, 28)?, u32_at(data, 32)?),
        components,
    })
}

/// The part `COD` and `COC` have in common, from the level count on.
fn coding(data: &[u8], has_precincts: bool) -> Option<Coding> {
    let levels = usize::from(*data.first()?);
    let block = (
        u32::from(data.get(1)? & 15) + 2,
        u32::from(data.get(2)? & 15) + 2,
    );
    if levels > 32 || block.0 > 10 || block.1 > 10 || block.0 + block.1 > 12 {
        return None;
    }
    let precincts = (0..=levels)
        .map(|level| {
            if !has_precincts {
                return Some((15, 15));
            }
            let sides = *data.get(5 + level)?;
            Some((u32::from(sides & 15), u32::from(sides >> 4)))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Coding {
        levels,
        block,
        style: *data.get(3)?,
        is_reversible: *data.get(4)? == 1,
        precincts,
    })
}

fn quantization(data: &[u8]) -> Option<Quantization> {
    let first = *data.first()?;
    let style = first & 31;
    let rest = &data[1..];
    let steps = if style == 0 {
        rest.iter().map(|byte| (u32::from(byte >> 3), 0)).collect()
    } else {
        rest.chunks_exact(2)
            .map(|pair| {
                let value = u32::from(u16::from_be_bytes([pair[0], pair[1]]));
                (value >> 11, value & 0x7FF)
            })
            .collect()
    };
    Some(Quantization {
        style,
        guard: u32::from(first >> 5),
        steps,
    })
}

impl Settings {
    fn new(components: usize) -> Settings {
        Settings {
            has_starts: false,
            has_ends: false,
            order: 0,
            layers: 1,
            is_mixed: false,
            coding: vec![None; components],
            quantization: vec![None; components],
            own_coding: vec![false; components],
            own_quantization: vec![false; components],
            shifts: vec![0; components],
            progressions: Vec::new(),
        }
    }

    /// Takes in one marker segment; `None` when it is damaged.
    fn read(&mut self, marker: u8, data: &[u8]) -> Option<()> {
        let count = self.coding.len();
        let wide = usize::from(count > 256) + 1;
        let component = |at: usize| match wide {
            1 => data.get(at).map(|byte| usize::from(*byte)),
            _ => u16_at(data, at),
        };
        match marker {
            0x52 => {
                let style = *data.first()?;
                self.has_starts = style & 2 != 0;
                self.has_ends = style & 4 != 0;
                self.order = *data.get(1)?;
                self.layers = u16_at(data, 2)?;
                self.is_mixed = *data.get(4)? != 0;
                let coding = coding(data.get(5..)?, style & 1 != 0)?;
                for (slot, is_own) in self.coding.iter_mut().zip(&self.own_coding) {
                    if !is_own {
                        *slot = Some(coding.clone());
                    }
                }
            }
            0x53 => {
                let index = component(0)?;
                let style = *data.get(wide)?;
                let coding = coding(data.get(wide + 1..)?, style & 1 != 0)?;
                *self.coding.get_mut(index)? = Some(coding);
                self.own_coding[index] = true;
            }
            0x5C => {
                let quantization = quantization(data)?;
                for (slot, is_own) in self.quantization.iter_mut().zip(&self.own_quantization) {
                    if !is_own {
                        *slot = Some(quantization.clone());
                    }
                }
            }
            0x5D => {
                let index = component(0)?;
                *self.quantization.get_mut(index)? = Some(quantization(data.get(wide..)?)?);
                self.own_quantization[index] = true;
            }
            0x5E => {
                let index = component(0)?;
                *self.shifts.get_mut(index)? = u32::from(*data.get(wide + 1)?).min(37);
            }
            0x5F => {
                for entry in data.chunks_exact(5 + 2 * wide) {
                    let number = |at: usize| match wide {
                        1 => Some(usize::from(*entry.get(at)?)),
                        _ => u16_at(entry, at),
                    };
                    let end = number(4 + wide)?;
                    self.progressions.push(Progression {
                        resolutions: (usize::from(entry[0]), usize::from(entry[3 + wide])),
                        components: (number(1)?, if end == 0 { 256 } else { end }),
                        layers: u16_at(entry, 1 + wide)?,
                        order: entry[4 + 2 * wide],
                    });
                }
            }
            _ => {}
        }
        Some(())
    }
}

/// A tile's own settings and its data, its parts joined.
struct Tile {
    index: usize,
    settings: Settings,
    data: Vec<u8>,
}

pub fn decode(data: &[u8], reduce: u32) -> Result<Picture> {
    let mut at = 2;
    let mut found: Option<(Size, Settings)> = None;
    let mut tiles: Vec<Tile> = Vec::new();
    while let Some(marker) = u16_at(data, at) {
        if marker == 0xFFD9 {
            break;
        }
        let (Some(length), true) = (u16_at(data, at + 2), marker >= 0xFF00) else {
            break;
        };
        let Some(body) = data.get(at + 4..at + 2 + length.max(2)) else {
            break;
        };
        match marker {
            0xFF51 => {
                let Some(size) = size(&data[at + 2..]) else {
                    return fail("a JPEG 2000 header is cut short");
                };
                let settings = Settings::new(size.components.len());
                found = Some((size, settings));
            }
            0xFF60 | 0xFF61 => return fail("JPEG 2000 packed packet headers are not supported"),
            0xFF90 => {
                let Some((_, settings)) = &found else {
                    return fail("a JPEG 2000 tile before its header");
                };
                let (Some(index), Some(length)) = (u16_at(body, 0), u32_at(body, 2)) else {
                    break;
                };
                let end = match length {
                    0 => data.len(),
                    length => (at + length).min(data.len()),
                };
                let known = tiles.iter().position(|tile| tile.index == index);
                let place = known.unwrap_or_else(|| {
                    tiles.push(Tile {
                        index,
                        settings: settings.clone(),
                        data: Vec::new(),
                    });
                    tiles.len() - 1
                });
                let tile = &mut tiles[place];
                let mut inner = at + 12;
                let mut is_first = known.is_none();
                while let Some(marker) = u16_at(data, inner) {
                    if marker == 0xFF93 {
                        inner += 2;
                        break;
                    }
                    let Some(length) = u16_at(data, inner + 2) else {
                        break;
                    };
                    let body = data
                        .get(inner + 4..inner + 2 + length.max(2))
                        .unwrap_or(&[]);
                    if marker == 0xFF60 || marker == 0xFF61 {
                        return fail("JPEG 2000 packed packet headers are not supported");
                    }
                    if marker == 0xFF5F && std::mem::take(&mut is_first) {
                        // A tile's own orders stand in for the image's.
                        tile.settings.progressions.clear();
                    }
                    let _ = tile.settings.read((marker & 0xFF) as u8, body);
                    inner += 2 + length.max(2);
                }
                if inner < end {
                    tile.data.extend_from_slice(&data[inner..end]);
                }
                at = end.max(at + 12);
                continue;
            }
            _ => {
                if let Some((_, settings)) = &mut found
                    && settings.read((marker & 0xFF) as u8, body).is_none()
                {
                    return fail("a JPEG 2000 header is damaged");
                }
            }
        }
        at += 2 + length.max(2);
    }
    let Some((size, settings)) = found else {
        return fail("no JPEG 2000 header");
    };
    assemble(&size, &settings, &tiles, reduce)
}

/// `value / 2^power`, up.
fn up(value: usize, power: usize) -> usize {
    if power >= usize::BITS as usize {
        return usize::from(value > 0);
    }
    (value + ((1usize << power) - 1)) >> power
}

/// An area's corners each divided by a step, up.
fn over(area: [usize; 4], step: (usize, usize)) -> [usize; 4] {
    [
        area[0].div_ceil(step.0),
        area[1].div_ceil(step.1),
        area[2].div_ceil(step.0),
        area[3].div_ceil(step.1),
    ]
}

fn assemble(size: &Size, settings: &Settings, tiles: &[Tile], reduce: u32) -> Result<Picture> {
    let area = size.area;
    let is_sound = area[0] < area[2]
        && area[1] < area[3]
        && area[2] < 1 << 31
        && area[3] < 1 << 31
        && size.tile.0 > 0
        && size.tile.1 > 0
        && size.tile_origin.0 <= area[0]
        && size.tile_origin.1 <= area[1]
        && size.tile_origin.0 + size.tile.0 > area[0]
        && size.tile_origin.1 + size.tile.1 > area[1]
        && !size.components.is_empty()
        && size
            .components
            .iter()
            .all(|part| part.step.0 > 0 && part.step.1 > 0 && part.depth <= 16);
    if !is_sound {
        return fail("a JPEG 2000 header is out of range");
    }
    // No component can be halved more often than it has levels.
    let least = tiles
        .iter()
        .map(|tile| &tile.settings)
        .chain([settings])
        .flat_map(|settings| settings.coding.iter().flatten())
        .map(|coding| coding.levels)
        .min()
        .unwrap_or(0);
    let reduce = (reduce as usize).min(least);
    let (width, height) = (
        up(area[2], reduce) - up(area[0], reduce),
        up(area[3], reduce) - up(area[1], reduce),
    );
    let samples = (width as u64 * height as u64).saturating_mul(size.components.len() as u64);
    if samples > MOST_SAMPLES || width == 0 || height == 0 {
        return fail("a JPEG 2000 image is too large");
    }
    let shapes: Vec<[usize; 4]> = size
        .components
        .iter()
        .map(|part| over(area, part.step).map(|side| up(side, reduce)))
        .collect();
    let mut planes: Vec<Vec<u8>> = shapes
        .iter()
        .map(|shape| vec![0u8; (shape[2] - shape[0]) * (shape[3] - shape[1])])
        .collect();
    let across = (area[2] - size.tile_origin.0).div_ceil(size.tile.0);
    for tile in tiles {
        let (column, row) = (tile.index % across, tile.index / across);
        let left = size.tile_origin.0 + column * size.tile.0;
        let top = size.tile_origin.1 + row * size.tile.1;
        let own = [
            left.max(area[0]),
            top.max(area[1]),
            (left + size.tile.0).min(area[2]),
            (top + size.tile.1).min(area[3]),
        ];
        if own[0] >= own[2] || own[1] >= own[3] {
            continue;
        }
        let parts = decode_tile(size, tile, own, reduce)?;
        for (((plane, shape), samples), component) in planes
            .iter_mut()
            .zip(&shapes)
            .zip(&parts)
            .zip(&size.components)
        {
            let place = over(own, component.step).map(|side| up(side, reduce));
            let stride = shape[2] - shape[0];
            let wide = place[2] - place[0];
            if wide == 0 {
                continue;
            }
            for (row, line) in samples.chunks_exact(wide).enumerate() {
                let start = (place[1] - shape[1] + row) * stride + place[0] - shape[0];
                plane[start..start + wide].copy_from_slice(line);
            }
        }
    }
    // Components kept at fewer samples are brought to the picture's size.
    for (plane, shape) in planes.iter_mut().zip(&shapes) {
        let (wide, high) = (shape[2] - shape[0], shape[3] - shape[1]);
        if (wide, high) == (width, height) || wide == 0 || high == 0 {
            plane.resize(width * height, 0);
            continue;
        }
        let mut whole = Vec::with_capacity(width * height);
        for row in 0..height {
            let line = &plane[(row * high / height) * wide..][..wide];
            whole.extend((0..width).map(|column| line[column * wide / width]));
        }
        *plane = whole;
    }
    Ok(Picture {
        width,
        height,
        depth: size.components[0].depth,
        planes,
    })
}

/// A code-block: its place in its band, and its data as it comes in.
struct Block {
    area: [usize; 4],
    is_known: bool,
    /// Bit planes that are all zeros, and the bits a length takes.
    empty_planes: u32,
    length_bits: u32,
    passes: usize,
    segments: Vec<Segment>,
}

/// A tree that tells the least of each four (B.10.2).
struct Tree {
    /// Each level's sides, the leaves' first, and where its nodes start.
    levels: Vec<(usize, usize, usize)>,
    /// A node's value so far, and whether it is settled.
    nodes: Vec<(u32, bool)>,
}

impl Tree {
    fn new(width: usize, height: usize) -> Tree {
        let (mut wide, mut high, mut count) = (width, height, 0);
        let mut levels = Vec::new();
        loop {
            levels.push((wide, high, count));
            count += wide * high;
            if wide * high <= 1 {
                break;
            }
            (wide, high) = (wide.div_ceil(2), high.div_ceil(2));
        }
        Tree {
            levels,
            nodes: vec![(0, false); count],
        }
    }

    /// Whether the leaf's value is below `limit`, reading what it takes.
    fn below(&mut self, bits: &mut HeaderBits<'_>, x: usize, y: usize, limit: u32) -> Option<bool> {
        let mut least = 0;
        let mut last = (0, false);
        for (level, (wide, _, start)) in self.levels.iter().enumerate().rev() {
            let node = &mut self.nodes[start + (y >> level) * wide + (x >> level)];
            node.0 = node.0.max(least);
            while !node.1 && node.0 < limit {
                if bits.bit()? == 1 {
                    node.1 = true;
                } else {
                    node.0 += 1;
                }
            }
            least = node.0;
            last = *node;
        }
        Some(last.1 && last.0 < limit)
    }

    fn value(&mut self, bits: &mut HeaderBits<'_>, x: usize, y: usize) -> Option<u32> {
        let mut limit = 1;
        while !self.below(bits, x, y, limit)? {
            limit += 1;
            if limit > 80 {
                return None;
            }
        }
        Some(limit - 1)
    }
}

/// Bits of packet headers, a zero after each byte of ones left out.
struct HeaderBits<'a> {
    data: &'a [u8],
    at: usize,
    held: u32,
    left: u32,
}

impl HeaderBits<'_> {
    fn bit(&mut self) -> Option<u32> {
        if self.left == 0 {
            let was_ones = self.held == 0xFF;
            self.held = u32::from(*self.data.get(self.at)?);
            self.at += 1;
            self.left = if was_ones { 7 } else { 8 };
        }
        self.left -= 1;
        Some(self.held >> self.left & 1)
    }

    fn bits(&mut self, count: u32) -> Option<usize> {
        (0..count).try_fold(0usize, |value, _| Some(value << 1 | self.bit()? as usize))
    }

    /// The byte after the header.
    fn end(&mut self) -> usize {
        if self.held == 0xFF && self.left < 8 {
            self.at += 1;
        }
        self.at
    }
}

/// The code-blocks of one band in one precinct.
struct Cell {
    /// Blocks across, and the first and last of them in the tile's list.
    wide: usize,
    first: usize,
    count: usize,
    inclusion: Tree,
    planes: Tree,
}

/// One resolution of one component: where it lies and its precincts.
struct Resolution {
    bands: Vec<usize>,
    /// Cells by precinct, a band after another within each.
    precincts: Vec<Vec<Cell>>,
    /// How many layers of each precinct were read.
    layers: Vec<usize>,
    /// Each precinct's corner on the reference grid.
    corners: Vec<(usize, usize)>,
}

struct BandInfo {
    area: [usize; 4],
    /// The bit planes it has, and its quantization step.
    planes: u32,
    step: f32,
    kind: usize,
    blocks: Vec<usize>,
}

fn decode_tile(size: &Size, tile: &Tile, area: [usize; 4], reduce: usize) -> Result<Vec<Vec<u8>>> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut bands: Vec<BandInfo> = Vec::new();
    let mut resolutions: Vec<Vec<Resolution>> = Vec::new();
    let settings = &tile.settings;
    for (index, component) in size.components.iter().enumerate() {
        let (Some(coding), Some(quantization)) =
            (&settings.coding[index], &settings.quantization[index])
        else {
            return fail("a JPEG 2000 component is not described");
        };
        let own = over(area, component.step);
        let mut levels = Vec::new();
        for level in 0..=coding.levels {
            levels.push(resolution(
                component,
                coding,
                quantization,
                settings.shifts[index],
                own,
                area,
                level,
                &mut bands,
                &mut blocks,
            )?);
        }
        resolutions.push(levels);
    }
    read_packets(tile, &mut resolutions, &mut blocks);
    let mut planes: Vec<Plane> = Vec::with_capacity(size.components.len());
    for (index, component) in size.components.iter().enumerate() {
        let Some(coding) = &settings.coding[index] else {
            return fail("a JPEG 2000 component is not described");
        };
        let own = over(area, component.step);
        let kept = coding.levels - reduce.min(coding.levels);
        let shift = settings.shifts[index];
        let of = |level: usize| -> Vec<Band> {
            resolutions[index][level]
                .bands
                .iter()
                .map(|band| Band {
                    area: bands[*band].area,
                    kind: bands[*band].kind,
                    index: *band,
                })
                .collect()
        };
        let areas: Vec<[usize; 4]> = (0..=kept)
            .map(|level| own.map(|side| up(side, coding.levels - level)))
            .collect();
        let levels: Vec<Vec<Band>> = (0..=kept).map(of).collect();
        planes.push(if coding.is_reversible {
            let coefficients = |band: usize| {
                let info = &bands[band];
                gather(info, &blocks, coding.style, shift, |value, half, sign| {
                    ((value + half) >> 1) * sign
                })
            };
            Plane::Whole(wavelet::rebuild(&areas, &levels, &coefficients))
        } else {
            let coefficients = |band: usize| {
                let info = &bands[band];
                gather(info, &blocks, coding.style, shift, |value, half, sign| {
                    ((value + half) * sign) as f32 * 0.5 * info.step
                })
            };
            Plane::Real(wavelet::rebuild(&areas, &levels, &coefficients))
        });
    }
    if settings.is_mixed && planes.len() >= 3 {
        unmix(&mut planes);
    }
    Ok(planes
        .iter()
        .zip(&size.components)
        .map(|(plane, component)| plane.bytes(component))
        .collect())
}

/// A component's samples before they are bytes.
enum Plane {
    Whole(Vec<i32>),
    Real(Vec<f32>),
}

impl Plane {
    fn bytes(&self, component: &Component) -> Vec<u8> {
        let depth = component.depth;
        let shift = if component.is_signed {
            0
        } else {
            1i32 << (depth - 1)
        };
        let most = (1i32 << depth) - 1;
        let byte = |value: i32| {
            // A signed sample's range is moved to start at none.
            let value = if component.is_signed {
                value + (1 << (depth - 1))
            } else {
                value + shift
            };
            let value = value.clamp(0, most);
            match depth {
                8 => value as u8,
                _ => ((value as u32 * 255 + most as u32 / 2) / most as u32) as u8,
            }
        };
        match self {
            Plane::Whole(samples) => samples.iter().map(|value| byte(*value)).collect(),
            Plane::Real(samples) => samples
                .iter()
                .map(|value| byte((value + 0.5).floor() as i32))
                .collect(),
        }
    }
}

/// Undoes the mixing of the first three components (annex G).
fn unmix(planes: &mut [Plane]) {
    let [first, second, third, ..] = planes else {
        return;
    };
    match (first, second, third) {
        (Plane::Whole(y), Plane::Whole(u), Plane::Whole(v)) => {
            for ((y, u), v) in y.iter_mut().zip(u).zip(v) {
                let green = *y - ((*u + *v) >> 2);
                let (red, blue) = (*v + green, *u + green);
                (*y, *u, *v) = (red, green, blue);
            }
        }
        (Plane::Real(y), Plane::Real(b), Plane::Real(r)) => {
            for ((y, b), r) in y.iter_mut().zip(b).zip(r) {
                let red = *y + 1.402 * *r;
                let green = *y - 0.344_13 * *b - 0.714_14 * *r;
                let blue = *y + 1.772 * *b;
                (*y, *b, *r) = (red, green, blue);
            }
        }
        _ => {}
    }
}

/// A band's coefficients, its blocks decoded. `value` makes one of a
/// magnitude counted in halves, half of the finest step read, and a sign.
fn gather<T: Copy + Default>(
    band: &BandInfo,
    blocks: &[Block],
    style: u8,
    shift: u32,
    value: impl Fn(i32, i32, i32) -> T,
) -> Vec<T> {
    let (wide, high) = (band.area[2] - band.area[0], band.area[3] - band.area[1]);
    let mut out = vec![T::default(); wide * high];
    for index in &band.blocks {
        let block = &blocks[*index];
        if block.segments.is_empty() || block.empty_planes >= band.planes {
            continue;
        }
        let sides = (block.area[2] - block.area[0], block.area[3] - block.area[1]);
        let planes = (band.planes - block.empty_planes).min(30);
        let made = block::decode(sides, planes, band.kind, style, &block.segments);
        for (row, line) in made.chunks_exact(sides.0).enumerate() {
            let start = (block.area[1] - band.area[1] + row) * wide + block.area[0] - band.area[0];
            for (slot, sample) in out[start..].iter_mut().zip(line) {
                if sample.magnitude == 0 {
                    continue;
                }
                let mut magnitude = (sample.magnitude as i32) << 1;
                let mut half = 1i32 << sample.plane;
                // What a region of interest was raised by.
                if shift > 0 && sample.magnitude >> shift.min(31) > 0 {
                    magnitude >>= shift.min(31);
                    half = (half >> shift.min(31)).max(1);
                }
                let sign = if sample.is_negative { -1 } else { 1 };
                *slot = value(magnitude, half, sign);
            }
        }
    }
    out
}

/// Lays out one resolution: its bands, precincts and code-blocks.
#[allow(clippy::too_many_arguments)]
fn resolution(
    component: &Component,
    coding: &Coding,
    quantization: &Quantization,
    shift: u32,
    own: [usize; 4],
    tile: [usize; 4],
    level: usize,
    bands: &mut Vec<BandInfo>,
    blocks: &mut Vec<Block>,
) -> Result<Resolution> {
    let above = coding.levels - level;
    let area = own.map(|side| up(side, above));
    let (wide, high) = coding.precincts[level];
    // Which band: 0 the smallest picture, 1 across, 2 down, 3 both.
    let kinds: &[usize] = if level == 0 { &[0] } else { &[1, 2, 3] };
    let halved = if level == 0 { above } else { above + 1 };
    if level > 0 && (wide == 0 || high == 0) {
        return fail("a JPEG 2000 precinct is too small");
    }
    let mut own_bands = Vec::new();
    for kind in kinds {
        let shifted = |side: usize, is_high: bool| {
            let back = if is_high && halved > 0 && halved <= 32 {
                1 << (halved - 1)
            } else {
                0
            };
            up(side.saturating_sub(back), halved)
        };
        let band = [
            shifted(own[0], kind & 1 == 1),
            shifted(own[1], kind & 2 == 2),
            shifted(own[2], kind & 1 == 1),
            shifted(own[3], kind & 2 == 2),
        ];
        let place = if level == 0 {
            0
        } else {
            3 * (level - 1) + kind
        };
        let (exponent, mantissa) = match quantization.style {
            1 => {
                // Told for the smallest band alone.
                let (exponent, mantissa) = quantization.steps.first().copied().unwrap_or((0, 0));
                (
                    exponent.saturating_sub(level.saturating_sub(1) as u32),
                    mantissa,
                )
            }
            _ => match quantization.steps.get(place) {
                Some(step) => *step,
                None => return fail("a JPEG 2000 band has no step"),
            },
        };
        let gain = [0, 1, 1, 2][*kind];
        let power = (component.depth + gain) as i32 - exponent as i32;
        bands.push(BandInfo {
            area: band,
            planes: (quantization.guard + exponent + shift).saturating_sub(1),
            step: 2f32.powi(power) * (1.0 + mantissa as f32 / 2048.0),
            kind: *kind,
            blocks: Vec::new(),
        });
        own_bands.push(bands.len() - 1);
    }
    let mut precincts = Vec::new();
    let mut corners = Vec::new();
    let is_empty = area[0] >= area[2] || area[1] >= area[3];
    if !is_empty {
        let columns = area[0] >> wide..up(area[2], wide as usize);
        let rows = area[1] >> high..up(area[3], high as usize);
        if columns.len().saturating_mul(rows.len()) > MOST_BLOCKS {
            return fail("a JPEG 2000 tile has too many precincts");
        }
        for row in rows.clone() {
            for column in columns.clone() {
                // Its corner on the reference grid, or the tile's own.
                let corner = |at: usize, power: u32, step: usize, first: usize| {
                    let whole = (at << power)
                        .checked_shl(above as u32)
                        .unwrap_or(usize::MAX);
                    whole.saturating_mul(step).max(first)
                };
                corners.push((
                    corner(row, high, component.step.1, tile[1]),
                    corner(column, wide, component.step.0, tile[0]),
                ));
                let mut cells = Vec::new();
                for band in &own_bands {
                    let less = u32::from(level > 0);
                    let (wide, high) = (wide - less, high - less);
                    let info = &mut bands[*band];
                    let part = [
                        (column << wide).max(info.area[0]),
                        (row << high).max(info.area[1]),
                        ((column + 1) << wide).min(info.area[2]),
                        ((row + 1) << high).min(info.area[3]),
                    ];
                    let first = blocks.len();
                    let (mut across, mut down) = (0, 0);
                    if part[0] < part[2] && part[1] < part[3] {
                        let (block_wide, block_high) =
                            (coding.block.0.min(wide), coding.block.1.min(high));
                        let columns = part[0] >> block_wide..up(part[2], block_wide as usize);
                        let rows = part[1] >> block_high..up(part[3], block_high as usize);
                        (across, down) = (columns.len(), rows.len());
                        if blocks.len() + across.saturating_mul(down) > MOST_BLOCKS {
                            return fail("a JPEG 2000 tile has too many blocks");
                        }
                        for y in rows {
                            for x in columns.clone() {
                                info.blocks.push(blocks.len());
                                blocks.push(Block {
                                    area: [
                                        (x << block_wide).max(part[0]),
                                        (y << block_high).max(part[1]),
                                        ((x + 1) << block_wide).min(part[2]),
                                        ((y + 1) << block_high).min(part[3]),
                                    ],
                                    is_known: false,
                                    empty_planes: 0,
                                    length_bits: 3,
                                    passes: 0,
                                    segments: Vec::new(),
                                });
                            }
                        }
                    }
                    cells.push(Cell {
                        wide: across,
                        first,
                        count: across * down,
                        inclusion: Tree::new(across, down),
                        planes: Tree::new(across, down),
                    });
                }
                precincts.push(cells);
            }
        }
    }
    Ok(Resolution {
        bands: own_bands,
        layers: vec![0; precincts.len()],
        precincts,
        corners,
    })
}

/// Where a packet belongs: component, resolution, precinct.
type Place = (usize, usize, usize);

/// Goes through a tile's packets in the order they come, as far as the
/// data reaches.
fn read_packets(tile: &Tile, resolutions: &mut [Vec<Resolution>], blocks: &mut [Block]) {
    let settings = &tile.settings;
    let whole = Progression {
        resolutions: (0, 33),
        components: (0, usize::MAX),
        layers: settings.layers,
        order: settings.order,
    };
    let progressions = match settings.progressions.as_slice() {
        [] => vec![whole],
        own => own.to_vec(),
    };
    let mut at = 0;
    for progression in progressions {
        let mut places: Vec<(Place, (usize, usize))> = Vec::new();
        let last = progression.components.1.min(resolutions.len());
        for component in progression.components.0.min(last)..last {
            let levels = &resolutions[component];
            let end = progression.resolutions.1.min(levels.len());
            for level in progression.resolutions.0.min(end)..end {
                for (precinct, corner) in levels[level].corners.iter().enumerate() {
                    places.push(((component, level, precinct), *corner));
                }
            }
        }
        let layers = progression.layers.min(settings.layers);
        match progression.order {
            0 | 1 => places
                .sort_by_key(|((component, level, precinct), _)| (*level, *component, *precinct)),
            2 => places.sort_by_key(|((component, level, precinct), corner)| {
                (*level, *corner, *component, *precinct)
            }),
            3 => places.sort_by_key(|((component, level, precinct), corner)| {
                (*corner, *component, *level, *precinct)
            }),
            _ => places.sort_by_key(|((component, level, precinct), corner)| {
                (*component, *corner, *level, *precinct)
            }),
        }
        let mut read = |layer: usize, (component, level, precinct): Place| {
            let resolution = &mut resolutions[component][level];
            if resolution.layers[precinct] != layer {
                return Some(());
            }
            resolution.layers[precinct] += 1;
            let Some(style) = settings.coding[component]
                .as_ref()
                .map(|coding| coding.style)
            else {
                return None;
            };
            let cells = &mut resolution.precincts[precinct];
            at = packet(&tile.data, at, layer, cells, blocks, settings, style)?;
            Some(())
        };
        let is_done = match progression.order {
            0 => (0..layers)
                .try_for_each(|layer| places.iter().try_for_each(|(place, _)| read(layer, *place))),
            1 => places
                .chunk_by(|(first, _), (second, _)| first.1 == second.1)
                .try_for_each(|level| {
                    (0..layers).try_for_each(|layer| {
                        level.iter().try_for_each(|(place, _)| read(layer, *place))
                    })
                }),
            _ => places
                .iter()
                .try_for_each(|(place, _)| (0..layers).try_for_each(|layer| read(layer, *place))),
        };
        if is_done.is_none() {
            return;
        }
    }
}

/// Reads one packet from `at`; where the next begins, or `None` when the
/// data ends or makes no sense.
fn packet(
    data: &[u8],
    mut at: usize,
    layer: usize,
    cells: &mut [Cell],
    blocks: &mut [Block],
    settings: &Settings,
    style: u8,
) -> Option<usize> {
    if at >= data.len() {
        return None;
    }
    if settings.has_starts && data.get(at..at + 2) == Some(&[0xFF, 0x91]) {
        at += 6;
    }
    let mut bits = HeaderBits {
        data,
        at,
        held: 0,
        left: 0,
    };
    // Each block's new pieces: its number, passes and bytes.
    let mut pieces: Vec<(usize, usize, usize)> = Vec::new();
    if bits.bit()? == 1 {
        for cell in cells.iter_mut() {
            for index in 0..cell.count {
                let (x, y) = (index % cell.wide, index / cell.wide);
                let number = cell.first + index;
                let block = &mut blocks[number];
                let is_included = if block.is_known {
                    bits.bit()? == 1
                } else {
                    cell.inclusion.below(&mut bits, x, y, layer as u32 + 1)?
                };
                if !is_included {
                    continue;
                }
                if !block.is_known {
                    block.empty_planes = cell.planes.value(&mut bits, x, y)?;
                    block.is_known = true;
                }
                let mut passes = passes(&mut bits)?;
                while bits.bit()? == 1 {
                    block.length_bits += 1;
                    if block.length_bits > 32 {
                        return None;
                    }
                }
                while passes > 0 {
                    // Passes up to where the coder next stops.
                    let taken = passes.min(block::until_stop(style, block.passes));
                    let size = block.length_bits + taken.ilog2();
                    pieces.push((number, taken, bits.bits(size)?));
                    block.passes += taken;
                    passes -= taken;
                }
            }
        }
    }
    at = bits.end();
    if settings.has_ends && data.get(at..at + 2) == Some(&[0xFF, 0x92]) {
        at += 2;
    }
    let mut done: std::collections::HashMap<usize, usize> = Default::default();
    for (number, passes, length) in pieces {
        let block = &mut blocks[number];
        let end = at.checked_add(length)?;
        let part = data.get(at..end.min(data.len()))?;
        // Passes before these: those of the packet are counted already.
        let before = done
            .entry(number)
            .or_insert_with(|| block.segments.iter().map(|segment| segment.passes).sum());
        block::append(&mut block.segments, style, *before, passes, part);
        *before += passes;
        if end > data.len() {
            return None;
        }
        at = end;
    }
    Some(at)
}

/// How many coding passes a packet adds to a block (table B.4).
fn passes(bits: &mut HeaderBits<'_>) -> Option<usize> {
    if bits.bit()? == 0 {
        return Some(1);
    }
    if bits.bit()? == 0 {
        return Some(2);
    }
    let few = bits.bits(2)?;
    if few < 3 {
        return Some(3 + few);
    }
    let more = bits.bits(5)?;
    if more < 31 {
        return Some(6 + more);
    }
    Some(37 + bits.bits(7)?)
}
