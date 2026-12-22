//! A package read a stream at a time: which stream holds each object is
//! learnt in one pass over the streams, and after it an object is decoded
//! when a reader asks, from a stream decompressed then and dropped once
//! others take its room. What `Package::read_scope` holds whole (every
//! reachable object's tree, and the file they came from) is here the
//! objects asked for: a document's tables are read one after another, and
//! the largest decides the peak, not their sum.

use std::borrow::Cow;
use std::collections::HashSet;
use std::rc::Rc;

use super::package::{
    Entry, HUB_TYPES, Package, PackageError, ROOT_TYPES, SKIPPED_TYPES, TABLE_MODEL,
    decode_objects, deferred_fields,
};
use crate::io::iwa::parse_object_payloads;
use crate::io::iwa::{IwaError, ObjectScan, ObjectSlot, decompress_stream, object_slots};
use crate::io::protobuf::schema::Kind;
use crate::io::protobuf::{FieldReader, Value, read_varint};
use crate::io::zip::SeekArchive;

/// How many decompressed bytes of streams stay loaded. A stream larger
/// than this is used and dropped.
const HELD: usize = 8 << 20;
/// `TSP.PackageMetadata`: a root no table reader needs, and with our own
/// writer's component map the largest object of a package of tables.
const PACKAGE_METADATA: u32 = 11006;
/// The calculation engine and its formula owners' dependencies: read
/// once, for the tables' merged cells.
const ENGINE_TYPES: [u32; 2] = [4000, 4008];
/// A table's tiles, data lists, and rich text payloads: what is loaded
/// table by table.
const PART_TYPES: [u32; 3] = [6002, 6005, 6218];
/// The types of object that, named by a text's attachment or footnote
/// table, put something outside the text that names them: a drawable
/// (a table, a text box, a chart), a footnote, a table of contents.
/// The schema's every type with a `contained_storage`, or a `drawable`
/// of its own or its `super`'s (a test holds the list to that).
const ATTACHING_TYPES: [u32; 3] = [2003, 2008, 2241];
/// Identifiers, streams, and positions share a word in the lists that
/// are sorted: an identifier has 40 bits, the others 24.
const IDENTIFIER_BITS: u32 = 40;
const PLACE_BITS: u32 = 24;

/// Identifiers `start..start + count`, all in one stream.
#[derive(Clone, Copy)]
struct Run {
    start: u64,
    count: u32,
    stream: u32,
}

/// A stream decompressed, with where its objects are.
pub(super) struct Loaded {
    bytes: Vec<u8>,
    /// In stream order.
    slots: Vec<ObjectSlot>,
    /// Identifier and position in `slots`, in one word and in order, when
    /// the stream's own order is not by identifier.
    by_identifier: Vec<u64>,
}

impl Loaded {
    #[inline(never)]
    fn position(&self, identifier: u64) -> Option<usize> {
        if self.by_identifier.is_empty() {
            return self
                .slots
                .binary_search_by_key(&identifier, |slot| slot.identifier)
                .ok();
        }
        let found = self
            .by_identifier
            .binary_search_by_key(&identifier, |packed| packed >> PLACE_BITS)
            .ok()?;
        Some((self.by_identifier[found] & ((1 << PLACE_BITS) - 1)) as usize)
    }

    /// The object's type and its first message's bytes.
    #[inline(never)]
    pub(super) fn payload(&self, identifier: u64) -> Option<(u32, &[u8])> {
        let slot = self.slots[self.position(identifier)?];
        let payload = self
            .bytes
            .get(slot.payload_start as usize..slot.payload_end as usize)?;
        Some((slot.message_type, payload))
    }

    /// Appends the objects the header of the object at `position` lists
    /// as referenced: what a walk follows from it.
    fn listed(&self, position: usize, out: &mut Vec<u64>) {
        let slot = self.slots[position];
        let Some(header) = self
            .bytes
            .get(slot.start as usize..slot.payload_start as usize)
        else {
            return;
        };
        // The header after its length: `ArchiveInfo`, whose field 2 is a
        // `MessageInfo`, whose field 5 lists the references.
        let Ok((_, prefix)) = read_varint(header, 0) else {
            return;
        };
        for info in FieldReader::new(&header[prefix..]).flatten() {
            let Value::Bytes(message) = info.value else {
                continue;
            };
            if info.number != 2 {
                continue;
            }
            for field in FieldReader::new(message).flatten() {
                match field.value {
                    Value::Varint(value) if field.number == 5 => out.push(value),
                    Value::Bytes(packed) if field.number == 5 => {
                        let mut offset = 0;
                        while let Ok((value, length)) = read_varint(packed, offset) {
                            out.push(value);
                            offset += length;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Appends what the header of `identifier` lists to `out`.
    #[inline(never)]
    pub(super) fn references(&self, identifier: u64, out: &mut Vec<u64>) {
        if let Some(position) = self.position(identifier) {
            self.listed(position, out);
        }
    }
}

/// An object a walk took.
struct Taken {
    /// Its stream and its place there, in one word.
    place: u64,
    kind: u32,
    identifier: u64,
}

/// What a document reader reaches without opening a table.
pub(super) struct Reached {
    /// The document's objects but the calculation engine's, each table
    /// model without the lists, tiles, and cells it names, and the
    /// package's other files by name.
    pub(super) package: Package<'static>,
    /// The calculation engines, in the package's order, and the formula
    /// owners reached, by identifier: read in pieces (`engine`,
    /// `objects`) for the tables' merged cells.
    pub(super) engines: Vec<u64>,
    pub(super) owners: Vec<u64>,
    /// How many of the objects reached a text can attach.
    pub(super) attached: u64,
    /// Each table model and the objects its header lists.
    pub(super) models: Vec<(u64, Vec<u64>)>,
}

pub struct Lazy<'r> {
    archive: SeekArchive<'r>,
    /// The archive entry of each stream, in the archive's order.
    streams: Vec<usize>,
    /// Sorted by `start`, disjoint.
    runs: Vec<Run>,
    /// The streams loaded.
    held: Vec<(u32, Rc<Loaded>)>,
    /// A stream kept loaded whatever its size (`pin`).
    pinned: Option<(u32, Rc<Loaded>)>,
    compressed: Vec<u8>,
    deferred: Vec<(u16, u32)>,
    /// The objects of the types a walk starts from, but the package
    /// metadata, which `metadata` names.
    roots: Vec<u64>,
    metadata: Vec<u64>,
    /// How many objects of the attaching types the package holds.
    pub(super) attachments: u64,
}

/// `TSCE.DependencyTrackerArchive.formula_owner_info`: the owners a
/// calculation engine holds itself, several for every table.
fn engine_owners_field() -> Option<(u16, u32)> {
    let engine = super::schema::SCHEMA.message("TSCE.CalculationEngineArchive")?;
    let (_, tracker) = engine.slot_named("dependency_tracker")?;
    let Kind::Message(tracker) = tracker.kind else {
        return None;
    };
    let tracker = super::schema::SCHEMA.message_at(tracker)?;
    let (_, owners) = tracker.slot_named("formula_owner_info")?;
    Some((tracker.index(), owners.number))
}

fn iwa(name: &str, error: IwaError) -> PackageError {
    PackageError::Iwa {
        stream: name.to_string(),
        error,
    }
}

impl<'r> Lazy<'r> {
    /// Reads every stream once for where its objects are. `None` for a
    /// package this reader leaves to `Package::read_scope`: one with a
    /// password, one zipped inside another, one that gives an identifier
    /// to two objects or one past 40 bits, and one that keeps table parts
    /// in a stream too large to hold between tables.
    pub fn open(archive: SeekArchive<'r>) -> Result<Option<Lazy<'r>>, PackageError> {
        let mut lazy = Lazy {
            archive,
            streams: Vec::new(),
            runs: Vec::new(),
            held: Vec::new(),
            pinned: None,
            compressed: Vec::new(),
            deferred: deferred_fields(),
            roots: Vec::new(),
            metadata: Vec::new(),
            attachments: 0,
        };
        let mut readable = true;
        for index in 0..lazy.archive.entries().len() {
            let entry = &lazy.archive.entries()[index];
            if entry.name == ".iwph" {
                return Ok(None);
            }
            if entry.is_directory() || !entry.name.ends_with(".iwa") {
                continue;
            }
            // What the stream will be numbered, if it is one.
            let stream = lazy.streams.len() as u32;
            let (runs, roots, metadata) = (&mut lazy.runs, &mut lazy.roots, &mut lazy.metadata);
            let attachments = &mut lazy.attachments;
            let mut holds_parts = false;
            let mut object = |identifier: u64, kind: u32| {
                readable &= identifier >> IDENTIFIER_BITS == 0;
                holds_parts |= PART_TYPES.contains(&kind);
                match runs.last_mut() {
                    Some(run)
                        if run.stream == stream
                            && run.count < u32::MAX
                            && run.start + u64::from(run.count) == identifier =>
                    {
                        run.count += 1;
                    }
                    _ => runs.push(Run {
                        start: identifier,
                        count: 1,
                        stream,
                    }),
                }
                if kind == PACKAGE_METADATA {
                    metadata.push(identifier);
                } else if ROOT_TYPES.contains(&kind) {
                    roots.push(identifier);
                }
                *attachments += u64::from(ATTACHING_TYPES.contains(&kind));
            };
            // The entry a piece at a time: our own writer's package
            // metadata is a stream as large as the tables together.
            let mut scan = Some(ObjectScan::default());
            let mut first = true;
            let mut failure = None;
            lazy.archive.read_pieces(index, &mut |piece| {
                // A stream Apple compressed with LZFSE (`bvx`) is not one
                // of objects.
                if std::mem::take(&mut first) && piece.starts_with(b"bvx") {
                    scan = None;
                }
                let Some(scan) = &mut scan else {
                    return false;
                };
                match scan.push(piece, &mut object) {
                    Ok(()) => true,
                    Err(error) => {
                        failure = Some(error);
                        false
                    }
                }
            })?;
            let name = &lazy.archive.entries()[index].name;
            if let Some(error) = failure {
                return Err(iwa(name, error));
            }
            let Some(scan) = scan else {
                continue;
            };
            let size = scan.finish().map_err(|error| iwa(name, error))?;
            readable &= !(holds_parts && size > HELD);
            lazy.streams.push(index);
        }
        let places = 1usize << PLACE_BITS;
        if !readable || lazy.streams.is_empty() || lazy.runs.len() >= places {
            return Ok(None);
        }
        // Sorted as words of start and place: one sort serves every list.
        let mut order: Vec<u64> = lazy
            .runs
            .iter()
            .enumerate()
            .map(|(place, run)| run.start << PLACE_BITS | place as u64)
            .collect();
        order.sort_unstable();
        let runs: Vec<Run> = order
            .iter()
            .map(|packed| lazy.runs[(packed & (places as u64 - 1)) as usize])
            .collect();
        let disjoint = runs
            .windows(2)
            .all(|pair| pair[0].start + u64::from(pair[0].count) <= pair[1].start);
        if !disjoint || lazy.streams.len() >= places {
            return Ok(None);
        }
        lazy.runs = runs;
        Ok(Some(lazy))
    }

    /// The package's files that are not streams, by name and empty: what
    /// tells a reader a picture's file is there without holding it.
    fn files(&self) -> Vec<Entry<'static>> {
        let mut streams = self.streams.iter().copied().peekable();
        let mut files = Vec::new();
        for (index, entry) in self.archive.entries().iter().enumerate() {
            if streams.next_if_eq(&index).is_some() || entry.is_directory() {
                continue;
            }
            files.push(Entry::File {
                name: entry.name.clone(),
                bytes: Cow::Borrowed(&[]),
            });
        }
        files
    }

    #[inline(never)]
    fn stream_of(&self, identifier: u64) -> Option<u32> {
        let after = self.runs.partition_point(|run| run.start <= identifier);
        let run = self.runs.get(after.checked_sub(1)?)?;
        (identifier - run.start < u64::from(run.count)).then_some(run.stream)
    }

    fn name(&self, stream: u32) -> &str {
        &self.archive.entries()[self.streams[stream as usize]].name
    }

    /// Forgets the streams loaded.
    pub(super) fn release(&mut self) {
        self.held.clear();
        self.pinned = None;
    }

    /// Keeps the stream that holds `identifier` loaded until `release`,
    /// however large: for a reader about to take many of its objects in
    /// turn (the calculation engine's stream, with every formula owner).
    pub(super) fn pin(&mut self, identifier: u64) -> Result<(), PackageError> {
        if let Some(stream) = self.stream_of(identifier) {
            self.pinned = None;
            self.pinned = Some((stream, self.load(stream)?));
        }
        Ok(())
    }

    #[inline(never)]
    fn load(&mut self, stream: u32) -> Result<Rc<Loaded>, PackageError> {
        let held = self.held.iter().chain(&self.pinned);
        if let Some((_, loaded)) = held.into_iter().find(|(held, _)| *held == stream) {
            return Ok(Rc::clone(loaded));
        }
        let index = self.streams[stream as usize];
        self.archive.read(index, false, &mut self.compressed)?;
        let name = self.name(stream);
        let bytes = decompress_stream(&self.compressed).map_err(|error| iwa(name, error))?;
        let mut slots = Vec::new();
        object_slots(&bytes, &mut |slot| slots.push(slot)).map_err(|error| iwa(name, error))?;
        if slots.len() >> PLACE_BITS != 0 {
            return Err(PackageError::Malformed {
                stream: name.to_string(),
                what: "the stream holds more objects than can be read one at a time",
            });
        }
        let ascending = slots
            .windows(2)
            .all(|pair| pair[0].identifier < pair[1].identifier);
        let mut by_identifier = Vec::new();
        if !ascending {
            by_identifier.extend(
                slots
                    .iter()
                    .enumerate()
                    .map(|(position, slot)| slot.identifier << PLACE_BITS | position as u64),
            );
            by_identifier.sort_unstable();
        }
        let loaded = Rc::new(Loaded {
            bytes,
            slots,
            by_identifier,
        });
        let size = loaded.bytes.len();
        if size <= HELD {
            // Room is made by letting go of everything: what a table
            // needs is loaded together and comes back in one piece.
            let total: usize = self.held.iter().map(|(_, held)| held.bytes.len()).sum();
            if total + size > HELD {
                self.held.clear();
            }
            self.held.push((stream, Rc::clone(&loaded)));
        }
        Ok(loaded)
    }

    /// The stream that holds `identifier`, loaded.
    #[inline(never)]
    pub(super) fn holder(&mut self, identifier: u64) -> Result<Option<Rc<Loaded>>, PackageError> {
        match self.stream_of(identifier) {
            Some(stream) => self.load(stream).map(Some),
            None => Ok(None),
        }
    }

    /// The objects reached from `roots` by the references their headers
    /// list, as `Scope::Document` reaches them (not the skipped types,
    /// not through the hubs), and not through a table model unless
    /// `through_tables`, when what its header lists goes to `models`
    /// instead; an object `known` has is neither taken nor passed.
    /// Returns the objects taken.
    fn walk(
        &mut self,
        roots: &[u64],
        through_tables: bool,
        known: &dyn Fn(u64) -> bool,
        models: &mut Vec<(u64, Vec<u64>)>,
    ) -> Result<Vec<Taken>, PackageError> {
        let identifiers = (1u64 << IDENTIFIER_BITS) - 1;
        let mut taken: HashSet<u64> = HashSet::new();
        let mut found: Vec<Taken> = Vec::new();
        // Each a stream and an identifier in it, in one word.
        let mut waiting: Vec<u64> = Vec::new();
        for root in roots {
            if let Some(stream) = self.stream_of(*root) {
                waiting.push(u64::from(stream) << IDENTIFIER_BITS | root);
            }
        }
        let mut pending: Vec<u64> = Vec::new();
        while let Some(next) = waiting.last().copied() {
            // Everything that waits for this stream, at one load of it.
            let stream = (next >> IDENTIFIER_BITS) as u32;
            waiting.retain(|packed| {
                let here = (packed >> IDENTIFIER_BITS) as u32 == stream;
                if here {
                    pending.push(packed & identifiers);
                }
                !here
            });
            let loaded = self.load(stream)?;
            while let Some(identifier) = pending.pop() {
                let Some(position) = loaded.position(identifier) else {
                    continue;
                };
                let slot = loaded.slots[position];
                let kind = slot.message_type;
                if !roots.contains(&identifier) && known(identifier) {
                    continue;
                }
                if SKIPPED_TYPES.contains(&kind) || !taken.insert(identifier) {
                    continue;
                }
                found.push(Taken {
                    place: u64::from(stream) << 32 | position as u64,
                    kind,
                    identifier,
                });
                if HUB_TYPES.contains(&kind) {
                    continue;
                }
                let mut listed = Vec::new();
                loaded.listed(position, &mut listed);
                if kind == TABLE_MODEL && !through_tables {
                    listed.sort_unstable();
                    models.push((identifier, listed));
                    continue;
                }
                for reference in listed {
                    match self.stream_of(reference) {
                        Some(holder) if holder == stream => pending.push(reference),
                        Some(holder) => {
                            waiting.push(u64::from(holder) << IDENTIFIER_BITS | reference);
                        }
                        None => {}
                    }
                }
            }
        }
        Ok(found)
    }

    /// The objects at `found` (each a stream and a place in it) decoded
    /// as a scoped read decodes them, a stream of the package for each
    /// stream that holds any, in the archive's order and theirs.
    fn decode(
        &mut self,
        mut found: Vec<u64>,
        engine: bool,
    ) -> Result<Package<'static>, PackageError> {
        // An engine keeps its owners as their bytes, read one at a time.
        let mut deferred = Vec::new();
        if engine {
            deferred.extend_from_slice(&self.deferred);
            deferred.extend(engine_owners_field());
        }
        found.sort_unstable();
        found.dedup();
        let mut entries = Vec::new();
        let mut at = 0;
        while at < found.len() {
            let stream = (found[at] >> 32) as u32;
            let loaded = self.load(stream)?;
            let name = self.name(stream);
            let mut objects = Vec::new();
            let mut size = 0usize;
            while at < found.len() && (found[at] >> 32) as u32 == stream {
                let slot = loaded.slots[(found[at] & u64::from(u32::MAX)) as usize];
                let object = &loaded.bytes[slot.start as usize..slot.end as usize];
                size += object.len();
                objects.extend(parse_object_payloads(object).map_err(|error| iwa(name, error))?);
                at += 1;
            }
            // Sized by what is decoded, not by the stream it is in; an
            // engine is mostly its owners' bytes, kept as they are.
            let size = if engine { size / 8 } else { size };
            let sizing = &loaded.bytes[..size.min(loaded.bytes.len())];
            let deferred = if engine { &deferred } else { &self.deferred };
            let decoded = decode_objects(name, sizing, objects, &|_| true, deferred, false)?;
            entries.push(Entry::Stream(decoded));
        }
        Ok(Package { entries })
    }

    /// What a document reader reaches without opening a table, but the
    /// package metadata.
    pub(super) fn outline(&mut self) -> Result<Reached, PackageError> {
        let roots = self.roots.clone();
        let mut models = Vec::new();
        let found = self.walk(&roots, false, &|_| false, &mut models)?;
        let attached = found
            .iter()
            .filter(|taken| ATTACHING_TYPES.contains(&taken.kind))
            .count() as u64;
        let mut engines = Vec::new();
        let mut owners = Vec::new();
        let mut rest = Vec::new();
        for taken in &found {
            match ENGINE_TYPES.iter().position(|kind| *kind == taken.kind) {
                // In the package's order, as a reader meets them.
                Some(0) => engines.push(taken.place),
                Some(_) => owners.push(taken.identifier),
                None => rest.push(taken.place),
            }
        }
        engines.sort_unstable();
        let engines = engines
            .iter()
            .filter_map(|place| found.iter().find(|taken| taken.place == *place))
            .map(|taken| taken.identifier)
            .collect();
        owners.sort_unstable();
        drop(found);
        let mut package = self.decode(rest, false)?;
        package.entries.extend(self.files());
        Ok(Reached {
            package,
            engines,
            owners,
            attached,
            models,
        })
    }

    /// The package metadata, which names the files of the pictures.
    pub(super) fn metadata(&mut self) -> Result<Package<'static>, PackageError> {
        let roots = self.metadata.clone();
        self.reached(&roots, &|_| false)
    }

    /// A calculation engine alone, its own formula owners left as their
    /// bytes.
    pub(super) fn engine(&mut self, identifier: u64) -> Result<Package<'static>, PackageError> {
        let found = self.places(&[identifier])?;
        self.decode(found, true)
    }

    /// The objects `identifiers` alone, decoded.
    #[inline(never)]
    pub(super) fn objects(
        &mut self,
        identifiers: &[u64],
    ) -> Result<Package<'static>, PackageError> {
        let found = self.places(identifiers)?;
        self.decode(found, false)
    }

    /// Where the objects `identifiers` are, but those of skipped types.
    fn places(&mut self, identifiers: &[u64]) -> Result<Vec<u64>, PackageError> {
        let mut found = Vec::with_capacity(identifiers.len());
        for identifier in identifiers {
            let Some(stream) = self.stream_of(*identifier) else {
                continue;
            };
            let loaded = self.load(stream)?;
            if let Some(position) = loaded.position(*identifier)
                && !SKIPPED_TYPES.contains(&loaded.slots[position].message_type)
            {
                found.push(u64::from(stream) << 32 | position as u64);
            }
        }
        Ok(found)
    }

    /// Everything reached from `roots` that `known` does not have,
    /// through table models too: a table whole, or a style and its
    /// parents.
    pub(super) fn reached(
        &mut self,
        roots: &[u64],
        known: &dyn Fn(u64) -> bool,
    ) -> Result<Package<'static>, PackageError> {
        let found = self.walk(roots, true, known, &mut Vec::new())?;
        self.decode(found.iter().map(|taken| taken.place).collect(), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::pages::message_schema;

    fn attaches(message_type: u32) -> bool {
        let Some(schema) = message_schema(message_type) else {
            return false;
        };
        if schema.slot_named("contained_storage").is_some()
            || schema.slot_named("drawable").is_some()
        {
            return true;
        }
        match schema.slot_named("super") {
            Some((_, field)) => match field.kind {
                Kind::Message(index) => crate::io::pages::schema::SCHEMA
                    .message_at(index)
                    .is_some_and(|base| base.slot_named("drawable").is_some()),
                _ => false,
            },
            None => false,
        }
    }

    #[test]
    fn the_attaching_types_are_the_ones_the_schema_gives() {
        // What `Reader::attachment` looks for in an attachment: a
        // `contained_storage` (a footnote), or a `drawable`, its own or
        // its `super`'s.
        let found: Vec<u32> = (0..20_000u32).filter(|kind| attaches(*kind)).collect();
        assert_eq!(found, ATTACHING_TYPES);
    }
}
