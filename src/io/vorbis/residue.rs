//! Residues: what is left of a block's spectrum once its floor is
//! divided out, coded as vectors from codebooks in up to eight passes
//! of growing detail (section 8). The three types differ in how the
//! vectors are laid into the spectrum: type 0 strides them across a
//! partition, type 1 lays them end to end, and type 2 does as type 1
//! over all the channels of a submap woven into one.

use super::bits::BitReader;
use super::codebook::Codebook;
use crate::audio::AudioError;

fn damaged(what: &str) -> AudioError {
    AudioError::malformed(format!("the Vorbis setup header is damaged: {what}"))
}

pub struct Residue {
    kind: u32,
    begin: usize,
    end: usize,
    partition_size: usize,
    classifications: u32,
    classbook: u8,
    /// For each classification, the book of each pass; `None` where the
    /// pass adds nothing.
    books: Vec<[Option<u8>; 8]>,
    /// The passes that have a book in any classification.
    passes: usize,
}

/// What residue decode works in, kept between packets.
#[derive(Default)]
pub struct Scratch {
    /// Each partition's classification, a row for each channel.
    classes: Vec<u8>,
    /// The channels of a type 2 residue as one vector.
    woven: Vec<f32>,
}

/// The channels one residue is decoded into.
pub struct Submap<'a> {
    /// Which of the stream's channels, in order.
    pub channels: &'a [usize],
    /// For each of them, whether nothing is coded for it in this block.
    pub skip: &'a [bool],
    /// The values of one channel's vector: half the block size.
    pub half: usize,
}

impl Residue {
    /// Reads one residue's configuration from the setup header; `books`
    /// is the count of the stream's codebooks.
    pub fn read(reader: &mut BitReader<'_>, books: usize) -> Result<Residue, AudioError> {
        let cut = || damaged("it ends inside a residue");
        let book = |index: u32| {
            if (index as usize) < books {
                Ok(index as u8)
            } else {
                Err(damaged(
                    "a residue names a codebook the stream does not have",
                ))
            }
        };
        let kind = reader.field(16).ok_or_else(cut)?;
        if kind > 2 {
            return Err(damaged("a residue of an unknown type"));
        }
        let begin = reader.field(24).ok_or_else(cut)? as usize;
        let end = reader.field(24).ok_or_else(cut)? as usize;
        let partition_size = reader.field(24).ok_or_else(cut)? as usize + 1;
        let classifications = reader.field(6).ok_or_else(cut)? + 1;
        let classbook = book(reader.field(8).ok_or_else(cut)?)?;
        let mut cascades = Vec::with_capacity(classifications as usize);
        for _ in 0..classifications {
            let low = reader.field(3).ok_or_else(cut)?;
            let high = if reader.mark().ok_or_else(cut)? {
                reader.field(5).ok_or_else(cut)?
            } else {
                0
            };
            cascades.push(high << 3 | low);
        }
        let mut stages = Vec::with_capacity(classifications as usize);
        let mut passes = 0;
        for cascade in cascades {
            let mut stage = [None; 8];
            for (pass, slot) in stage.iter_mut().enumerate() {
                if cascade & 1 << pass != 0 {
                    *slot = Some(book(reader.field(8).ok_or_else(cut)?)?);
                    passes = passes.max(pass + 1);
                }
            }
            stages.push(stage);
        }
        Ok(Residue {
            kind,
            begin,
            end,
            partition_size,
            classifications,
            classbook,
            books: stages,
            passes,
        })
    }

    /// Decodes the residue of one submap's channels into `spectra`
    /// (each channel's vector zeroed beforehand). The end of the packet
    /// ends the decode and keeps what was read.
    pub fn decode(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
        spectra: &mut [Vec<f32>],
        submap: &Submap<'_>,
        scratch: &mut Scratch,
    ) {
        if self.kind != 2 {
            self.decode_vectors(reader, books, spectra, submap, &mut scratch.classes);
            return;
        }
        if submap.skip.iter().all(|skipped| *skipped) {
            return;
        }
        let width = submap.channels.len();
        scratch.woven.clear();
        scratch.woven.resize(submap.half * width, 0.0);
        let whole = Submap {
            channels: &[0],
            skip: &[false],
            half: submap.half * width,
        };
        let woven = std::slice::from_mut(&mut scratch.woven);
        self.decode_vectors(reader, books, woven, &whole, &mut scratch.classes);
        for (place, channel) in submap.channels.iter().enumerate() {
            let Some(spectrum) = spectra.get_mut(*channel) else {
                continue;
            };
            let strand = scratch.woven.iter().skip(place).step_by(width);
            for (value, woven) in spectrum.iter_mut().zip(strand) {
                *value = *woven;
            }
        }
    }

    /// Section 8.6.2 for vectors of `submap.half` values.
    fn decode_vectors(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
        vectors: &mut [Vec<f32>],
        submap: &Submap<'_>,
        classes: &mut Vec<u8>,
    ) -> Option<()> {
        let length = submap.half;
        let begin = self.begin.min(length);
        let end = self.end.min(length);
        let partitions = end.saturating_sub(begin) / self.partition_size;
        if partitions == 0 || self.passes == 0 {
            return None;
        }
        let classbook = books.get(usize::from(self.classbook))?;
        let class_words = classbook.dimensions;
        let rows = submap.channels.len().min(submap.skip.len());
        classes.clear();
        classes.resize(partitions * rows, 0);
        for pass in 0..self.passes {
            let mut partition = 0;
            while partition < partitions {
                if pass == 0 {
                    for row in 0..rows {
                        if submap.skip[row] {
                            continue;
                        }
                        let mut packed = classbook.entry(reader)?;
                        let row = &mut classes[row * partitions..(row + 1) * partitions];
                        for word in (0..class_words).rev() {
                            if let Some(class) = row.get_mut(partition + word) {
                                *class = (packed % self.classifications) as u8;
                            }
                            packed /= self.classifications;
                        }
                    }
                }
                let group_end = partitions.min(partition.saturating_add(class_words));
                while partition < group_end {
                    for row in 0..rows {
                        if submap.skip[row] {
                            continue;
                        }
                        let class = classes[row * partitions + partition];
                        let Some(book) = self.books[usize::from(class)][pass] else {
                            continue;
                        };
                        let book = books.get(usize::from(book))?;
                        let start = begin + partition * self.partition_size;
                        let vector = vectors.get_mut(submap.channels[row])?;
                        let target = vector.get_mut(start..start + self.partition_size)?;
                        if self.kind == 0 {
                            add_strided(book, reader, target)?;
                        } else {
                            add_in_order(book, reader, target)?;
                        }
                    }
                    partition += 1;
                }
            }
        }
        Some(())
    }
}

/// Type 0: each vector's values go a stride apart, the first of every
/// vector first.
fn add_strided(book: &Codebook, reader: &mut BitReader<'_>, target: &mut [f32]) -> Option<()> {
    let stride = target.len() / book.dimensions;
    for first in 0..stride {
        let vector = book.vector(reader)?;
        for (place, scalar) in vector.iter().enumerate() {
            target[first + place * stride] += scalar;
        }
    }
    Some(())
}

/// Types 1 and 2: the vectors one after another.
#[inline]
fn add_in_order(book: &Codebook, reader: &mut BitReader<'_>, target: &mut [f32]) -> Option<()> {
    let mut chunks = target.chunks_exact_mut(book.dimensions);
    for chunk in &mut chunks {
        let vector = book.vector(reader)?;
        for (value, scalar) in chunk.iter_mut().zip(vector) {
            *value += scalar;
        }
    }
    let rest = chunks.into_remainder();
    if !rest.is_empty() {
        let vector = book.vector(reader)?;
        for (value, scalar) in rest.iter_mut().zip(vector) {
            *value += scalar;
        }
    }
    Some(())
}
