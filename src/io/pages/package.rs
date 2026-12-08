//! A Pages package as a whole: every ZIP entry, with the IWA streams
//! decoded into schema-named object trees and everything else kept as
//! bytes. Reading and writing are inverse: the objects re-encode to the
//! exact bytes of the streams they came from (the ZIP and Snappy layers
//! are rebuilt, so those bytes differ, their contents do not).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;

use super::schema::SCHEMA;
use super::{message_schema, type_name};
use crate::io::iwa::{
    IwaError, IwaObject, decompress_stream, parse_object_payloads, parse_objects,
};
use crate::io::protobuf::schema::Kind;
use crate::io::protobuf::tree::{NONE, Node, Tree, TreeError, write_varint};
use crate::io::snappy::compress_block;
use crate::io::zip::{ZipArchive, ZipError, ZipWriter};

/// Uncompressed bytes per IWA chunk when writing.
const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug)]
pub enum PackageError {
    Zip(ZipError),
    Iwa {
        stream: String,
        error: IwaError,
    },
    Tree {
        stream: String,
        error: TreeError,
    },
    Io(std::io::Error),
    /// The stream's headers do not describe its objects.
    Malformed {
        stream: String,
        what: &'static str,
    },
}

impl fmt::Display for PackageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackageError::Zip(error) => write!(formatter, "{error}"),
            PackageError::Iwa { stream, error } => write!(formatter, "{stream}: {error}"),
            PackageError::Tree { stream, error } => write!(formatter, "{stream}: {error}"),
            PackageError::Io(error) => write!(formatter, "{error}"),
            PackageError::Malformed { stream, what } => write!(formatter, "{stream}: {what}"),
        }
    }
}

impl std::error::Error for PackageError {}

impl From<ZipError> for PackageError {
    fn from(error: ZipError) -> Self {
        PackageError::Zip(error)
    }
}

impl From<std::io::Error> for PackageError {
    fn from(error: std::io::Error) -> Self {
        PackageError::Io(error)
    }
}

/// One message of an object: its registry type and its fields, as the
/// first entry of a chain in the stream's tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectMessage {
    pub message_type: u32,
    pub first: u32,
}

/// One object: its `ArchiveInfo` header chain and its messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub identifier: u64,
    pub info: u32,
    pub messages: Vec<ObjectMessage>,
}

/// A decoded `.iwa` entry: its objects and the tree that holds them.
pub struct Stream {
    pub name: String,
    pub tree: Tree,
    pub objects: Vec<Object>,
}

/// An entry of the package. A file (a picture, a movie, a preview, a
/// property list) that the ZIP stores uncompressed, as Pages writes them,
/// is the bytes of the input it was read from, not a copy: media is the
/// bulk of a large document, and most conversions never look at it.
pub enum Entry<'a> {
    Stream(Stream),
    File { name: String, bytes: Cow<'a, [u8]> },
}

impl Entry<'_> {
    pub fn name(&self) -> &str {
        match self {
            Entry::Stream(stream) => &stream.name,
            Entry::File { name, .. } => name,
        }
    }
}

/// A package read from bytes borrows its stored files from them (see
/// `Entry`); one built or read from JSON owns everything.
#[derive(Default)]
pub struct Package<'a> {
    pub entries: Vec<Entry<'a>>,
}

/// How much of the package to decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Every object of every stream: the lossless form.
    Everything,
    /// Everything, for the JSON form: a text storage's object attribute
    /// tables (most of a text document's fields) stay as their encoded
    /// bytes, which `json::write_json` writes as the messages they are
    /// without a tree entry per field.
    Json,
    /// The objects a document reader reaches from the document root, the
    /// package metadata, and the calculation engine, following object
    /// references but never through the hubs (the stylesheet, the theme,
    /// view and layout state) whose members are reached one by one from
    /// the text. A typical document uses seventy of its six hundred
    /// objects; the rest are presets and are left undecoded.
    Document,
    /// What a workbook reader needs: every object but the skipped types
    /// and the tables' row headers (sizes, which a cell's text does not
    /// need), each stream decoded and freed in turn. Not a walk from the
    /// root: older Numbers files leave references out of their object
    /// headers, so a walk misses tables' cells.
    Workbook,
}

/// How many decompressed bytes of streams `Scope::Document` keeps from its
/// first pass for its second. A text document's streams fit and are
/// decompressed once; a package of large tables goes past it and keeps the
/// one-stream-at-a-time peak it had.
const HELD_STREAMS: usize = 16 << 20;

/// What `Scope::Document`'s first pass keeps of an entry.
enum Kept<'a> {
    /// The second pass reads the entry.
    Nothing,
    /// An `.iwa` entry that is not a stream, as its bytes.
    File(Cow<'a, [u8]>),
    /// A stream, decompressed.
    Stream(Vec<u8>),
}

/// Object types the document walk starts from: the Pages document, the
/// package metadata, the calculation engine, and the Numbers document
/// (`TN.DocumentArchive`, a type Pages does not use).
pub(super) const ROOT_TYPES: [u32; 4] = [10000, 11006, 4000, 1];
/// Object types whose references are not followed: hubs that list every
/// style, theme preset, or view state in the package.
pub(super) const HUB_TYPES: [u32; 7] = [401, 10001, 210, 10133, 10131, 10147, 213];
/// Object types no reader looks at, left undecoded: the formula engine's
/// cell records, reference and name tracking, the tables' row and column
/// identity maps, header-name caches, filters, and categories. A large
/// spreadsheet's engine is mostly these.
/// `TST.HeaderStorageBucket`: a table's row or column sizes.
const ROW_HEADERS: u32 = 6006;
pub(super) const SKIPPED_TYPES: [u32; 11] = [
    4003, 4004, 4009, 6220, 6267, 6316, 6317, 6365, 6366, 6373, 6383,
];

/// `TST.TableModelArchive`, `TST.TableInfoArchive`, `TST.SummaryModelArchive`,
/// `TST.ColumnRowUIDMapArchive`, and `TST.GroupByArchive`.
pub(super) const TABLE_MODEL: u32 = 6001;
const TABLE_INFO: u32 = 6000;
const SUMMARY_MODEL: u32 = 6316;
const UID_MAP: u32 = 6267;
const GROUP_BY: u32 = 6373;

/// The objects of skipped types a table's view needs, among a stream's
/// objects (Numbers keeps a table's model, info, and maps in one stream):
/// for each table whose info names a view (`view_column_row_uids`, which
/// only pivot and categorised tables have), the uid maps of its info,
/// model, and summary model, and the summary model, which holds a pivot's
/// grand totals; and, when any does, the stream's categories
/// (`TST.GroupByArchive`, small for a table without them). Found by the
/// references each object's header lists.
fn view_objects(objects: &[crate::io::iwa::IwaObject<'_>]) -> HashSet<u64> {
    let types: HashMap<u64, u32> = objects
        .iter()
        .map(|object| (object.identifier, object.message_type().unwrap_or(0)))
        .collect();
    let of_type =
        |id: &u64, wanted: &[u32]| types.get(id).is_some_and(|kind| wanted.contains(kind));
    let references = |object: &crate::io::iwa::IwaObject<'_>| -> Vec<u64> {
        object
            .messages
            .iter()
            .flat_map(|message| message.object_references.iter().copied())
            .collect()
    };
    let mut keep = HashSet::new();
    let mut models = HashSet::new();
    for object in objects {
        if object.message_type() != Some(TABLE_INFO) {
            continue;
        }
        let refs = references(object);
        if !refs.iter().any(|id| of_type(id, &[UID_MAP])) {
            continue;
        }
        models.extend(
            refs.iter()
                .copied()
                .filter(|id| of_type(id, &[TABLE_MODEL])),
        );
        keep.extend(
            refs.into_iter()
                .filter(|id| of_type(id, &[UID_MAP, SUMMARY_MODEL])),
        );
    }
    if keep.is_empty() {
        return keep;
    }
    for object in objects {
        let message_type = object.message_type();
        if message_type == Some(GROUP_BY) {
            keep.insert(object.identifier);
        }
        let named = models.contains(&object.identifier)
            || (message_type == Some(SUMMARY_MODEL) && keep.contains(&object.identifier));
        if named {
            keep.extend(
                references(object)
                    .into_iter()
                    .filter(|id| of_type(id, &[UID_MAP])),
            );
        }
    }
    keep
}

impl<'a> Package<'a> {
    pub fn read(bytes: &'a [u8]) -> Result<Package<'a>, PackageError> {
        Package::read_scope(bytes, Scope::Everything)
    }

    pub fn read_scope(bytes: &'a [u8], scope: Scope) -> Result<Package<'a>, PackageError> {
        let archive = ZipArchive::parse(bytes)?;
        // A password-protected document carries its hint (`.iwph`) and
        // encrypts every stream.
        if archive.entries().iter().any(|entry| entry.name == ".iwph") {
            return Err(PackageError::Malformed {
                stream: ".iwph".to_string(),
                what: "the document is password-protected; remove the password in Pages or Numbers first",
            });
        }
        if let Some(package) = Package::read_bundle(&archive, scope)? {
            return Ok(package);
        }
        if scope == Scope::Workbook {
            return Package::read_workbook(&archive);
        }
        if scope == Scope::Document {
            return Package::read_document(&archive, HELD_STREAMS);
        }
        // Every entry is read first; the reachable set needs all streams'
        // object headers before any stream is decoded.
        let mut raw: Vec<(String, Cow<'a, [u8]>, bool)> = Vec::new();
        for entry in archive.entries() {
            if entry.is_directory() {
                continue;
            }
            let data = archive.contents(entry)?;
            // A stream Apple compressed with LZFSE (`bvxn`, the operation
            // log of a shared document) is kept as its bytes: nothing the
            // readers use is in it, and it is written back as it was.
            let is_stream = entry.name.ends_with(".iwa") && !data.starts_with(b"bvx");
            if is_stream {
                let decompressed = decompress_stream(&data).map_err(|error| PackageError::Iwa {
                    stream: entry.name.clone(),
                    error,
                })?;
                raw.push((entry.name.clone(), Cow::Owned(decompressed), true));
            } else {
                raw.push((entry.name.clone(), data, false));
            }
        }
        let deferred = match scope {
            Scope::Json => attribute_table_fields(),
            _ => Vec::new(),
        };
        let mut entries = Vec::with_capacity(raw.len());
        for (name, bytes, is_stream) in raw {
            if is_stream {
                let stream = decode_owned(&name, bytes.into_owned(), &|_| true, &deferred, true)?;
                entries.push(Entry::Stream(stream));
            } else {
                entries.push(Entry::File { name, bytes });
            }
        }
        Ok(Package { entries })
    }

    /// `Scope::Document`: the objects a document reader reaches, in two
    /// passes over the streams so that a large package never has two of
    /// them decompressed at once: the first keeps each object's
    /// identifier, type, and references for the walk; the second decodes
    /// the reachable objects alone. The first pass keeps what it
    /// decompressed while that stays under `held_limit` (`HELD_STREAMS`),
    /// so an ordinary document is decompressed once; past that the second
    /// pass reads and decompresses a stream again. Every other entry (the
    /// media) is read once, in the second pass, and so charged to the
    /// archive's budget once.
    fn read_document(
        archive: &ZipArchive<'a>,
        held_limit: usize,
    ) -> Result<Package<'a>, PackageError> {
        let decompress = |entry: &crate::io::zip::Entry, data: &[u8]| {
            decompress_stream(data).map_err(|error| PackageError::Iwa {
                stream: entry.name.clone(),
                error,
            })
        };
        let mut headers: Vec<ObjectHeader> = Vec::new();
        // What the first pass keeps of each entry for the second, by
        // position.
        let mut kept: Vec<Kept<'a>> = Vec::with_capacity(archive.entries().len());
        let mut held_bytes = 0usize;
        for entry in archive.entries() {
            if entry.is_directory() || !entry.name.ends_with(".iwa") {
                kept.push(Kept::Nothing);
                continue;
            }
            let data = archive.contents(entry)?;
            // A stream Apple compressed with LZFSE (`bvxn`, the operation
            // log of a shared document) is kept as its bytes: nothing the
            // readers use is in it, and it is written back as it was.
            if data.starts_with(b"bvx") {
                kept.push(Kept::File(data));
                continue;
            }
            let bytes = decompress(entry, &data)?;
            drop(data);
            let objects = parse_objects(&bytes).map_err(|error| PackageError::Iwa {
                stream: entry.name.clone(),
                error,
            })?;
            headers.extend(objects.iter().map(|object| {
                ObjectHeader {
                    identifier: object.identifier,
                    message_type: object.message_type().unwrap_or(0),
                    references: object
                        .messages
                        .iter()
                        .flat_map(|message| message.object_references.iter().copied())
                        .collect(),
                }
            }));
            drop(objects);
            if held_bytes + bytes.len() <= held_limit {
                held_bytes += bytes.len();
                kept.push(Kept::Stream(bytes));
            } else {
                kept.push(Kept::Nothing);
            }
        }
        let reachable = reachable_objects(&headers);
        drop(headers);
        let deferred = deferred_fields();
        let mut entries = Vec::new();
        for (entry, kept) in archive.entries().iter().zip(kept) {
            if entry.is_directory() {
                continue;
            }
            let is_stream = entry.name.ends_with(".iwa");
            let bytes = match kept {
                Kept::Stream(bytes) => bytes,
                Kept::Nothing if is_stream => decompress(entry, &archive.contents(entry)?)?,
                other => {
                    let bytes = match other {
                        Kept::File(bytes) => bytes,
                        _ => archive.contents(entry)?,
                    };
                    entries.push(Entry::File {
                        name: entry.name.clone(),
                        bytes,
                    });
                    continue;
                }
            };
            entries.push(Entry::Stream(decode_owned(
                &entry.name,
                bytes,
                &|identifier| reachable.contains(&identifier),
                &deferred,
                false,
            )?));
        }
        Ok(Package { entries })
    }

    /// `Scope::Workbook`: each stream decompressed, decoded without the
    /// skipped types and the row headers, and freed before the next, since
    /// the workbook reads every other object and needs no walk.
    fn read_workbook(archive: &ZipArchive<'a>) -> Result<Package<'a>, PackageError> {
        let deferred = deferred_fields();
        let mut entries = Vec::new();
        for entry in archive.entries() {
            if entry.is_directory() {
                continue;
            }
            let data = archive.contents(entry)?;
            if !entry.name.ends_with(".iwa") || data.starts_with(b"bvx") {
                entries.push(Entry::File {
                    name: entry.name.clone(),
                    bytes: data,
                });
                continue;
            }
            let bytes = decompress_stream(&data).map_err(|error| PackageError::Iwa {
                stream: entry.name.clone(),
                error,
            })?;
            drop(data);
            let objects = parse_objects(&bytes).map_err(|error| PackageError::Iwa {
                stream: entry.name.clone(),
                error,
            })?;
            let views = view_objects(&objects);
            let skipped: Vec<u64> = objects
                .iter()
                .filter(|object| {
                    let message_type = object.message_type().unwrap_or(0);
                    (SKIPPED_TYPES.contains(&message_type) || message_type == ROW_HEADERS)
                        && !views.contains(&object.identifier)
                })
                .map(|object| object.identifier)
                .collect();
            let keep = |identifier: u64| !skipped.contains(&identifier);
            entries.push(Entry::Stream(decode_objects(
                &entry.name,
                &bytes,
                objects,
                &keep,
                &deferred,
                false,
            )?));
        }
        Ok(Package { entries })
    }

    /// A package saved as a folder and then zipped (`Name.pages/Index.zip`
    /// beside `Name.pages/Data/...`): the objects are in the inner
    /// `Index.zip`. The outer files join the package under the names they
    /// have inside the folder.
    fn read_bundle(
        archive: &ZipArchive<'a>,
        scope: Scope,
    ) -> Result<Option<Package<'a>>, PackageError> {
        let entries = archive.entries();
        if entries.iter().any(|entry| entry.name.ends_with(".iwa")) {
            return Ok(None);
        }
        let Some(index) = entries
            .iter()
            .find(|entry| entry.name == "Index.zip" || entry.name.ends_with("/Index.zip"))
        else {
            return Ok(None);
        };
        let prefix = &index.name[..index.name.len() - "Index.zip".len()];
        let mut package = match archive.contents(index)? {
            Cow::Borrowed(inner) => Package::read_scope(inner, scope)?,
            Cow::Owned(inner) => Package::read_scope(&inner, scope)?.into_owned(),
        };
        for entry in entries {
            if entry.is_directory() || entry.name == index.name {
                continue;
            }
            let Some(name) = entry.name.strip_prefix(prefix) else {
                continue;
            };
            let bytes = archive.contents(entry)?;
            package.entries.push(Entry::File {
                name: name.to_string(),
                bytes,
            });
        }
        Ok(Some(package))
    }

    /// The package with its files copied out of the bytes it was read
    /// from, so it can outlive them.
    fn into_owned(self) -> Package<'static> {
        let entries = self
            .entries
            .into_iter()
            .map(|entry| match entry {
                Entry::Stream(stream) => Entry::Stream(stream),
                Entry::File { name, bytes } => Entry::File {
                    name,
                    bytes: Cow::Owned(bytes.into_owned()),
                },
            })
            .collect();
        Package { entries }
    }

    /// Writes the package as a ZIP with stored entries, as Pages does;
    /// streams are re-encoded and Snappy-compressed in 64 KiB chunks.
    pub fn write<W: std::io::Write>(&self, sink: W) -> Result<W, PackageError> {
        let mut zip = ZipWriter::new(sink);
        let mut encoded = Vec::new();
        let mut chunked = Vec::new();
        let mut block = Vec::new();
        // Each stream is compressed a chunk at a time as its objects are
        // encoded, so only the object being encoded (and not the whole
        // stream) is held uncompressed.
        let mut compress = |encoded: &mut Vec<u8>, chunked: &mut Vec<u8>, all: bool| {
            let mut start = 0;
            while encoded.len() - start >= CHUNK_SIZE || (all && start < encoded.len()) {
                let end = (start + CHUNK_SIZE).min(encoded.len());
                block.clear();
                compress_block(&encoded[start..end], &mut block);
                chunked.push(0);
                chunked.extend_from_slice(&(block.len() as u32).to_le_bytes()[..3]);
                chunked.extend_from_slice(&block);
                start = end;
            }
            encoded.drain(..start);
        };
        for entry in &self.entries {
            match entry {
                Entry::File { name, bytes } => zip.add(name, bytes)?,
                Entry::Stream(stream) => {
                    encoded.clear();
                    chunked.clear();
                    let mut scratch = ObjectScratch::default();
                    for object in &stream.objects {
                        encode_object(stream, object, &mut scratch, &mut encoded)?;
                        compress(&mut encoded, &mut chunked, false);
                    }
                    compress(&mut encoded, &mut chunked, true);
                    zip.add(&stream.name, &chunked)?;
                }
            }
        }
        Ok(zip.finish()?)
    }
}

/// An object's identifier, type, and references: what the reachability
/// walk needs of it.
struct ObjectHeader {
    identifier: u64,
    message_type: u32,
    references: Vec<u64>,
}

/// The identifiers a document reader reaches (see `Scope::Document`).
fn reachable_objects(objects: &[ObjectHeader]) -> HashSet<u64> {
    let mut index: HashMap<u64, usize> = HashMap::with_capacity(objects.len());
    let mut pending: Vec<u64> = Vec::new();
    for (position, object) in objects.iter().enumerate() {
        index.insert(object.identifier, position);
        if ROOT_TYPES.contains(&object.message_type) {
            pending.push(object.identifier);
        }
    }
    let mut reachable: HashSet<u64> = HashSet::new();
    while let Some(identifier) = pending.pop() {
        let Some(position) = index.get(&identifier) else {
            continue;
        };
        let object = &objects[*position];
        if SKIPPED_TYPES.contains(&object.message_type) || !reachable.insert(identifier) {
            continue;
        }
        if HUB_TYPES.contains(&object.message_type) {
            continue;
        }
        pending.extend(object.references.iter().copied());
    }
    reachable
}

/// Decodes one `.iwa` entry.
pub fn decode_stream(name: &str, compressed: &[u8]) -> Result<Stream, PackageError> {
    let bytes = decompress_stream(compressed).map_err(|error| PackageError::Iwa {
        stream: name.to_string(),
        error,
    })?;
    decode_owned(name, bytes, &|_| true, &[], true)
}

/// The fields `names` of the schema's message `message`, as the pairs a
/// tree's field lists hold, appended to `out`. One loop for every list:
/// each is a handful of lookups by name.
#[inline(never)]
pub(super) fn named_fields(message: &str, names: &[&str], out: &mut Vec<(u16, u32)>) {
    let Some(schema) = SCHEMA.message(message) else {
        return;
    };
    for name in names {
        if let Some((_, field)) = schema.slot_named(name) {
            out.push((schema.index(), field.number));
        }
    }
}

/// The attribute tables of `TSWP.StorageArchive`: the bulk of a text
/// stream, which the document reader parses itself (see
/// `Tree::deferred`).
#[inline(never)]
pub(super) fn deferred_fields() -> Vec<(u16, u32)> {
    let mut fields = Vec::new();
    named_fields(
        "TSWP.StorageArchive",
        &[
            "table_para_style",
            "table_char_style",
            "table_list_style",
            "table_smartfield",
            "table_attachment",
            "table_footnote",
            "table_insertion",
            "table_deletion",
            "table_section",
            "table_layout_style",
            "table_para_data",
            "table_para_starts",
        ],
        &mut fields,
    );
    // A table's layout cache, which no reader opens.
    named_fields("TST.TableInfoArchive", &["layout_engine"], &mut fields);
    // A data list's entries (a table's strings, styles, formats), which the
    // readers decode one at a time.
    named_fields("TST.TableDataList", &["entries"], &mut fields);
    // A tile's rows, which the table readers parse themselves (a row is nine
    // fields, and a large table has a million rows).
    named_fields("TST.Tile", &["rowInfos"], &mut fields);
    fields.extend(dropped_fields());
    fields
}

/// The fields of `TSWP.StorageArchive` that are object attribute tables,
/// which `Scope::Json` defers.
fn attribute_table_fields() -> Vec<(u16, u32)> {
    let storage = SCHEMA.message("TSWP.StorageArchive");
    let table = SCHEMA.message("TSWP.ObjectAttributeTable");
    let (Some(storage), Some(table)) = (storage, table) else {
        return Vec::new();
    };
    storage
        .fields()
        .filter(|field| field.kind == Kind::Message(table.index()))
        .map(|field| (storage.index(), field.number))
        .collect()
}

/// Deferred fields a reading scope does not keep at all: the package
/// metadata's map of every component and the objects it holds, which the
/// readers never open (they want its `datas`) and which is a tenth of a
/// table document's fields.
fn dropped_fields() -> Vec<(u16, u32)> {
    let mut fields = Vec::new();
    let names = ["components", "versioned_components"];
    named_fields("TSP.PackageMetadata", &names, &mut fields);
    fields
}

/// Fields a reading scope leaves out of the deferred messages that hold
/// them: a tile row's legacy (pre-BNC) copy of its cells, which Pages and
/// Numbers keep beside the current one and no reader opens (half a row's
/// bytes).
fn stripped_fields() -> Vec<(u16, u32)> {
    let mut fields = Vec::new();
    let names = ["cell_storage_buffer_pre_bnc", "cell_offsets_pre_bnc"];
    named_fields("TST.TileRowInfo", &names, &mut fields);
    fields
}

/// A tile row's cell offsets: two bytes a column for 255 columns, `FF FF`
/// where the row has no cell, so nearly all of a narrow table's row. The
/// readers stop at the end of the list, which is where an absent tail
/// leaves them anyway.
fn trimmed_fields() -> Vec<(u16, u32)> {
    let mut fields = Vec::new();
    named_fields("TST.TileRowInfo", &["cell_offsets"], &mut fields);
    fields
}

/// The stripped, dropped, and trimmed fields of a scoped read, looked up
/// in the schema once: a table document has a stream per table part.
fn scope_lists() -> &'static [Vec<(u16, u32)>; 3] {
    static LISTS: std::sync::OnceLock<[Vec<(u16, u32)>; 3]> = std::sync::OnceLock::new();
    LISTS.get_or_init(|| [stripped_fields(), dropped_fields(), trimmed_fields()])
}

/// Decodes the objects `keep` selects into a stream; the others keep
/// their identifier with no messages, so lookups by identifier still
/// resolve and readers see them as absent. `whole` is a read that loses
/// nothing (`Scope::Everything`, `Scope::Json`): each object keeps its
/// header, and no field is stripped, dropped, or trimmed, whatever is
/// deferred.
#[inline(never)]
pub(super) fn decode_objects(
    name: &str,
    bytes: &[u8],
    raw_objects: Vec<IwaObject<'_>>,
    keep: &dyn Fn(u64) -> bool,
    deferred: &[(u16, u32)],
    whole: bool,
) -> Result<Stream, PackageError> {
    let mut tree = scoped_tree(deferred, whole);
    tree.entries.reserve(bytes.len() / 8);
    tree.text.reserve(bytes.len() / 2);
    let objects = decode_into(&mut tree, name, raw_objects, keep, whole)?;
    settle(&mut tree);
    Ok(Stream {
        name: name.to_string(),
        tree,
        objects,
    })
}

/// `decode_objects` for a reader that is done with the decompressed
/// stream: the tree takes `bytes` as its byte buffer, so the text and the
/// deferred tables of a document are not copied out of it
/// (`Tree::decode_adopting`).
fn decode_owned(
    name: &str,
    bytes: Vec<u8>,
    keep: &dyn Fn(u64) -> bool,
    deferred: &[(u16, u32)],
    whole: bool,
) -> Result<Stream, PackageError> {
    let mut tree = scoped_tree(deferred, whole);
    tree.entries.reserve(bytes.len() / 8);
    let objects = tree.decode_adopting(bytes, |tree, bytes| {
        let raw_objects = parse_object_payloads(bytes).map_err(|error| PackageError::Iwa {
            stream: name.to_string(),
            error,
        })?;
        decode_into(tree, name, raw_objects, keep, whole)
    })?;
    settle(&mut tree);
    Ok(Stream {
        name: name.to_string(),
        tree,
        objects,
    })
}

/// An empty tree that decodes as a scope asks: `deferred` kept as bytes
/// and, unless the read is `whole`, the scoped lists applied.
fn scoped_tree(deferred: &[(u16, u32)], whole: bool) -> Tree {
    let mut tree = Tree::new(&SCHEMA);
    tree.deferred = deferred.to_vec();
    if !whole {
        let [stripped, dropped, trimmed] = scope_lists();
        tree.stripped = stripped.clone();
        tree.dropped = dropped.clone();
        tree.trimmed = trimmed.clone();
    }
    tree
}

/// Gives back what a decode reserved and no longer needs.
fn settle(tree: &mut Tree) {
    if !tree.deferred.is_empty() {
        // A scoped read keeps a fraction of what the stream's size
        // reserved, and a table document has thousands of streams; the
        // lists that steered the decode are done with.
        tree.entries.shrink_to_fit();
        tree.text.shrink_to_fit();
        tree.deferred = Vec::new();
        tree.stripped = Vec::new();
        tree.dropped = Vec::new();
        tree.trimmed = Vec::new();
    }
}

/// Decodes the objects `keep` selects into `tree`, in stream order.
fn decode_into(
    tree: &mut Tree,
    name: &str,
    raw_objects: Vec<IwaObject<'_>>,
    keep: &dyn Fn(u64) -> bool,
    whole: bool,
) -> Result<Vec<Object>, PackageError> {
    let info_schema = SCHEMA.message("TSP.ArchiveInfo");
    let mut objects = Vec::with_capacity(raw_objects.len());
    for raw in raw_objects {
        if !keep(raw.identifier) {
            objects.push(Object {
                identifier: raw.identifier,
                info: NONE,
                messages: Vec::new(),
            });
            continue;
        }
        // A scoped read keeps no header: its readers never open one, a
        // table has an object or two per cell, and such a package is not
        // written back (`encode_info` refuses an object without its
        // header).
        let info = if whole {
            tree.decode(raw.info, info_schema)
                .map_err(|error| PackageError::Tree {
                    stream: name.to_string(),
                    error,
                })?
        } else {
            NONE
        };
        let mut messages = Vec::with_capacity(raw.messages.len());
        for message in &raw.messages {
            let schema = message_schema(message.message_type);
            let first =
                tree.decode(message.payload, schema)
                    .map_err(|error| PackageError::Tree {
                        stream: name.to_string(),
                        error,
                    })?;
            messages.push(ObjectMessage {
                message_type: message.message_type,
                first,
            });
        }
        objects.push(Object {
            identifier: raw.identifier,
            info,
            messages,
        });
    }
    Ok(objects)
}

/// One message decoded as a scoped read decodes it: the only message of
/// the only object (identifier 0) of a stream of its own.
pub(super) fn decode_message(message_type: u32, payload: &[u8]) -> Result<Stream, PackageError> {
    let object = IwaObject {
        identifier: 0,
        messages: vec![crate::io::iwa::MessageInfo {
            message_type,
            object_references: Vec::new(),
            payload,
        }],
        offset: 0,
        info: &[],
    };
    let deferred = deferred_fields();
    decode_objects("", payload, vec![object], &|_| true, &deferred, false)
}

/// Re-encodes a stream's objects into one decompressed stream. Each
/// `MessageInfo.length` is set from its encoded message.
pub fn encode_stream(stream: &Stream, out: &mut Vec<u8>) -> Result<(), PackageError> {
    let mut scratch = ObjectScratch::default();
    for object in &stream.objects {
        encode_object(stream, object, &mut scratch, out)?;
    }
    Ok(())
}

/// Buffers `encode_object` reuses from one object to the next.
#[derive(Default)]
struct ObjectScratch {
    info_bytes: Vec<u8>,
    lengths: Vec<usize>,
}

/// Appends one object of a stream, its `ArchiveInfo` then its messages.
fn encode_object(
    stream: &Stream,
    object: &Object,
    scratch: &mut ObjectScratch,
    out: &mut Vec<u8>,
) -> Result<(), PackageError> {
    let tree = &stream.tree;
    let lengths = &mut scratch.lengths;
    lengths.clear();
    for message in &object.messages {
        lengths.push(tree.size(message.first));
    }
    // The info chain is encoded with lengths patched in place, on a
    // copy of the tree's entries only where needed: patch, encode, restore.
    let info_bytes = &mut scratch.info_bytes;
    info_bytes.clear();
    encode_info(tree, object.info, lengths, info_bytes).map_err(|what| {
        PackageError::Malformed {
            stream: stream.name.clone(),
            what,
        }
    })?;
    // Sized once: a text storage is megabytes, and growing to it by
    // doubling would hold up to twice that.
    out.reserve(10 + info_bytes.len() + lengths.iter().sum::<usize>());
    write_varint(out, info_bytes.len() as u64);
    out.extend_from_slice(info_bytes);
    for message in &object.messages {
        tree.encode(message.first, out)
            .map_err(|error| PackageError::Tree {
                stream: stream.name.clone(),
                error,
            })?;
    }
    Ok(())
}

/// Encodes an `ArchiveInfo` chain with each `MessageInfo.length` (field 3
/// of field 2) replaced by the given lengths. The tree is not modified:
/// the length entries are overridden while encoding.
fn encode_info(
    tree: &Tree,
    info: u32,
    lengths: &[usize],
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    // Copy the chain into a scratch tree with patched lengths. The info
    // chains are a few entries long, so this is cheap.
    let mut scratch = Tree::new(tree.schema);
    let mut message_index = 0usize;
    let first = copy_chain(
        tree,
        info,
        &mut scratch,
        &mut |scratch_entry: &mut crate::io::protobuf::tree::Entry, depth| {
            // A MessageInfo's length is field 3 at depth 1.
            if depth == 1 && scratch_entry.number == 3 {
                let length = *lengths
                    .get(message_index)
                    .ok_or("more message headers than messages")?;
                message_index += 1;
                scratch_entry.value = Node::Uint(length as u64);
            }
            Ok(())
        },
    )?;
    if message_index != lengths.len() {
        return Err("fewer message headers than messages");
    }
    scratch
        .encode(first, out)
        .map_err(|_| "header re-encoding failed")
}

/// Copies a chain (and its nested chains) into `scratch`, letting `patch`
/// adjust each copied entry. Returns the first entry in `scratch`.
fn copy_chain(
    tree: &Tree,
    first: u32,
    scratch: &mut Tree,
    patch: &mut dyn FnMut(&mut crate::io::protobuf::tree::Entry, usize) -> Result<(), &'static str>,
) -> Result<u32, &'static str> {
    copy_chain_at(tree, first, scratch, patch, 0)
}

fn copy_chain_at(
    tree: &Tree,
    first: u32,
    scratch: &mut Tree,
    patch: &mut dyn FnMut(&mut crate::io::protobuf::tree::Entry, usize) -> Result<(), &'static str>,
    depth: usize,
) -> Result<u32, &'static str> {
    let mut chain = crate::io::protobuf::tree::Chain::new();
    for (_, entry) in tree.chain(first) {
        let mut copy = *entry;
        copy.next = NONE;
        copy.value = match entry.value {
            Node::Str(span) => Node::Str(
                scratch
                    .push_bytes(tree.bytes(span))
                    .map_err(|_| "too large")?,
            ),
            Node::Bytes(span) => Node::Bytes(
                scratch
                    .push_bytes(tree.bytes(span))
                    .map_err(|_| "too large")?,
            ),
            Node::RawBytes(span) => Node::RawBytes(
                scratch
                    .push_bytes(tree.bytes(span))
                    .map_err(|_| "too large")?,
            ),
            Node::Deferred(span) => Node::Deferred(
                scratch
                    .push_bytes(tree.bytes(span))
                    .map_err(|_| "too large")?,
            ),
            Node::Message(nested) => {
                Node::Message(copy_chain_at(tree, nested, scratch, patch, depth + 1)?)
            }
            other => other,
        };
        patch(&mut copy, depth)?;
        scratch.push(&mut chain, copy).map_err(|_| "too large")?;
    }
    Ok(chain.first)
}

/// Name of an object's first message type.
pub fn object_type_name(object: &Object) -> &'static str {
    object
        .messages
        .first()
        .and_then(|message| type_name(message.message_type))
        .unwrap_or("?")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::Budget;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/tests/fixtures/pages/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(path).expect("fixture")
    }

    /// What reading the document should charge the archive's budget: each
    /// stream once for every time it is read (`stream_reads`: once when
    /// the first pass keeps it, twice when it does not) and every other
    /// entry once.
    fn document_charge(archive: &ZipArchive<'_>, stream_reads: u64) -> u64 {
        let mut charge = 0;
        let mut media = 0;
        for entry in archive.entries() {
            if entry.is_directory() {
                continue;
            }
            if entry.name.ends_with(".iwa") {
                charge += stream_reads * entry.uncompressed_size;
            } else {
                charge += entry.uncompressed_size;
                media += entry.uncompressed_size;
            }
        }
        assert!(media > 0, "the fixture carries media");
        charge
    }

    #[test]
    fn document_scope_charges_media_once() {
        let bytes = fixture("images.pages");
        let archive = ZipArchive::parse(&bytes).expect("archive");
        let charge = document_charge(&archive, 1);
        let archive = archive.with_budget(Budget::new(charge));
        let package = Package::read_document(&archive, HELD_STREAMS)
            .expect("media fits a budget it meets once");
        let files = package
            .entries
            .iter()
            .filter(|entry| matches!(entry, Entry::File { .. }))
            .count();
        assert!(files > 0);
    }

    /// Two readings of a package hold the same entries, objects, and trees.
    fn assert_same(left: &Package<'_>, right: &Package<'_>, what: &str) {
        assert_eq!(left.entries.len(), right.entries.len(), "{what}");
        for pair in left.entries.iter().zip(&right.entries) {
            match pair {
                (Entry::Stream(left), Entry::Stream(right)) => {
                    assert_eq!(left.name, right.name, "{what}");
                    // Compared as text: a tree holds floats, and a NaN is
                    // not equal to itself.
                    let entries = |stream: &Stream| format!("{:?}", stream.tree.entries);
                    assert!(entries(left) == entries(right), "{what} {}", left.name);
                    assert!(left.tree.text == right.tree.text, "{what} {}", left.name);
                    let identifiers = |stream: &Stream| -> Vec<(u64, usize)> {
                        stream
                            .objects
                            .iter()
                            .map(|object| (object.identifier, object.messages.len()))
                            .collect()
                    };
                    assert_eq!(identifiers(left), identifiers(right), "{what}");
                }
                (
                    Entry::File { name, bytes },
                    Entry::File {
                        name: other_name,
                        bytes: other_bytes,
                    },
                ) => {
                    assert_eq!(name, other_name, "{what}");
                    assert!(bytes == other_bytes, "{what} {name}");
                }
                _ => panic!("{what}: a stream in one reading is a file in the other"),
            }
        }
    }

    #[test]
    fn document_scope_reads_the_same_whether_or_not_it_keeps_its_streams() {
        for name in ["images.pages", "everything.pages", "table.pages"] {
            let bytes = fixture(name);
            let archive = ZipArchive::parse(&bytes).expect("archive");
            let kept = Package::read_document(&archive, HELD_STREAMS).expect("kept");
            // No room for any stream, then room for the small ones only:
            // the second pass decompresses the others again.
            for held_limit in [0, 4096] {
                let archive = ZipArchive::parse(&bytes).expect("archive");
                let again = Package::read_document(&archive, held_limit).expect("again");
                assert_same(&kept, &again, &format!("{name}, limit {held_limit}"));
            }
        }
    }

    #[test]
    fn document_scope_charges_a_stream_it_does_not_keep_twice() {
        let bytes = fixture("images.pages");
        let archive = ZipArchive::parse(&bytes).expect("archive");
        let charge = document_charge(&archive, 2);
        let within = ZipArchive::parse(&bytes)
            .expect("archive")
            .with_budget(Budget::new(charge));
        assert!(Package::read_document(&within, 0).is_ok());
        let short = archive.with_budget(Budget::new(charge - 1));
        assert!(matches!(
            Package::read_document(&short, 0),
            Err(PackageError::Zip(ZipError::TooLarge { .. }))
        ));
    }

    #[test]
    fn stored_files_are_the_input_bytes_in_every_scope() {
        let bytes = fixture("images.pages");
        let input = bytes.as_ptr_range();
        for scope in [
            Scope::Everything,
            Scope::Json,
            Scope::Document,
            Scope::Workbook,
        ] {
            let package = Package::read_scope(&bytes, scope).expect("package");
            let picture = package
                .entries
                .iter()
                .find_map(|entry| match entry {
                    Entry::File { name, bytes } if name == "Data/image1-31.png" => Some(bytes),
                    _ => None,
                })
                .expect("the picture");
            let Cow::Borrowed(picture) = picture else {
                panic!("{scope:?} copied a stored picture");
            };
            assert!(input.contains(&picture.as_ptr()));
        }
    }

    #[test]
    fn document_scope_still_stops_at_the_budget() {
        let bytes = fixture("images.pages");
        let archive = ZipArchive::parse(&bytes).expect("archive");
        let charge = document_charge(&archive, 1);
        let archive = archive.with_budget(Budget::new(charge - 1));
        assert!(matches!(
            Package::read_document(&archive, HELD_STREAMS),
            Err(PackageError::Zip(ZipError::TooLarge { .. }))
        ));
    }
}
