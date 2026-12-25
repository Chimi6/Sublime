//! A PDF document: its cross-reference data (tables and streams, every
//! revision, or rebuilt by scanning when broken), objects resolved on
//! demand (from object streams too), and its pages in order.

use crate::map::HashMap;
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use crate::io::pdf::PdfError;
use crate::io::pdf::crypt::Decryptor;
use crate::io::pdf::filter;
use crate::io::pdf::object::{Dictionary, Object, Parser};

#[cold]
#[inline(never)]
fn fail(message: impl Into<String>) -> PdfError {
    PdfError(message.into())
}

/// Where an object lives.
#[derive(Clone, Copy, Debug)]
enum Entry {
    Offset(usize),
    InStream { stream: u32, index: usize },
}

/// A page and the resources it inherits.
#[derive(Clone)]
pub struct Page {
    pub dictionary: Dictionary,
    pub resources: Option<Dictionary>,
    /// Its media box, crop box and rotation, its own or inherited.
    pub media_box: Option<Object>,
    pub crop_box: Option<Object>,
    pub rotate: Option<Object>,
}

/// What a page takes from the nodes above it when it has none of its own.
#[derive(Clone, Default)]
struct Inherited {
    resources: Option<Dictionary>,
    media_box: Option<Object>,
    crop_box: Option<Object>,
    rotate: Option<Object>,
}

/// A document's cross-references and object streams without its bytes, so
/// that an open file can be put down and taken up again.
pub struct Index {
    entries: HashMap<u32, Entry>,
    trailer: Dictionary,
    object_streams: HashMap<u32, ObjectStream>,
    decryptor: Option<Decryptor>,
}

/// The objects of one object stream, with their numbers.
type ObjectStream = Rc<[(u32, Object)]>;

pub struct Document<'a> {
    bytes: &'a [u8],
    entries: HashMap<u32, Entry>,
    trailer: Dictionary,
    /// Decoded object streams, by object number: shared, so a lookup
    /// copies the one object it wants and not the stream.
    object_streams: RefCell<HashMap<u32, ObjectStream>>,
    /// Lookups under way: a stream's `/Length` or an object stream that
    /// leads back to itself is refused instead of overflowing the stack.
    lookups: std::cell::Cell<u32>,
    /// For an encrypted file: what decrypts it, and the object each stream
    /// met so far is, by where its data starts.
    decryptor: Option<Decryptor>,
    streams: RefCell<HashMap<usize, (u32, u16)>>,
}

impl<'a> Document<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Document<'a>, PdfError> {
        if !bytes.starts_with(b"%PDF-") && find(bytes, b"%PDF-", 0).is_none_or(|at| at > 1024) {
            // Some have lost their first line and nothing else.
            if find(bytes, b" obj", 0).is_none_or(|at| at > 1024) {
                return Err(fail("not a PDF"));
            }
        }
        let mut document = Document {
            bytes,
            entries: HashMap::new(),
            trailer: Dictionary::default(),
            lookups: std::cell::Cell::new(0),
            object_streams: RefCell::new(HashMap::new()),
            decryptor: None,
            streams: RefCell::new(HashMap::new()),
        };
        let read = document.read_cross_references();
        if read.is_err() || document.trailer.get(b"Root").is_none() || document.catalog().is_err() {
            document.rebuild()?;
        }
        if document.trailer.get(b"Encrypt").is_some() {
            document.unlock()?;
        }
        Ok(document)
    }

    /// Takes up a document put down by `into_index`, over the same bytes.
    #[inline(never)]
    pub fn resume(bytes: &'a [u8], index: Index) -> Document<'a> {
        Document {
            bytes,
            entries: index.entries,
            trailer: index.trailer,
            object_streams: RefCell::new(index.object_streams),
            lookups: std::cell::Cell::new(0),
            decryptor: index.decryptor,
            streams: RefCell::new(HashMap::new()),
        }
    }

    #[inline(never)]
    pub fn into_index(self) -> Index {
        Index {
            entries: self.entries,
            trailer: self.trailer,
            object_streams: self.object_streams.into_inner(),
            decryptor: self.decryptor,
        }
    }

    /// Finds the key of an encrypted file that opens with no password.
    fn unlock(&mut self) -> Result<(), PdfError> {
        let encrypt = self.trailer.get(b"Encrypt").cloned();
        let encrypt = self.resolve(&encrypt.unwrap_or(Object::Null))?;
        let Some(encrypt) = encrypt.as_dictionary() else {
            return Err(fail("the PDF's encryption dictionary is damaged"));
        };
        let encrypt = self.settled(encrypt, 0);
        let id = self
            .trailer
            .get(b"ID")
            .and_then(|id| self.resolve(id).ok())
            .and_then(|id| id.as_array().and_then(|ids| ids.first().cloned()));
        let id = match id {
            Some(Object::String(id)) => id,
            _ => Vec::new(),
        };
        self.decryptor = Some(Decryptor::new(&encrypt, &id)?);
        // What was read on the way here was read as it lies in the file.
        self.object_streams.borrow_mut().clear();
        self.streams.borrow_mut().clear();
        Ok(())
    }

    /// A dictionary with the references in it followed, a few levels down.
    fn settled(&self, dictionary: &Dictionary, depth: usize) -> Dictionary {
        let entries = dictionary.0.iter().map(|(key, value)| {
            let value = self.resolve(value).unwrap_or(Object::Null);
            let value = match value {
                Object::Dictionary(inner) if depth < 4 => {
                    Object::Dictionary(self.settled(&inner, depth + 1))
                }
                other => other,
            };
            (key.clone(), value)
        });
        Dictionary(entries.collect())
    }

    /// A stream's data as it is before its filters: decrypted, in a file
    /// that is encrypted.
    pub fn raw(&self, dictionary: &Dictionary, range: std::ops::Range<usize>) -> Cow<'a, [u8]> {
        let bytes = &self.bytes[range.clone()];
        let Some(decryptor) = &self.decryptor else {
            return Cow::Borrowed(bytes);
        };
        let owner = self.streams.borrow().get(&range.start).copied();
        match owner {
            Some((number, generation)) if !decryptor.leaves(dictionary) => {
                Cow::Owned(decryptor.stream(bytes, number, generation))
            }
            _ => Cow::Borrowed(bytes),
        }
    }

    /// The document's trailer dictionary entry `key`, followed.
    pub fn catalog_entry(&self, key: &[u8]) -> Option<Object> {
        let catalog = self.catalog().ok()?;
        self.resolve(catalog.get(key)?).ok()
    }

    /// Reads the cross-reference sections from the last back through
    /// every earlier revision (`/Prev`); newer entries win.
    fn read_cross_references(&mut self) -> Result<(), PdfError> {
        let tail_start = self.bytes.len().saturating_sub(4096);
        let at = rfind(self.bytes, b"startxref", tail_start)
            .ok_or_else(|| fail("PDF has no startxref"))?;
        let mut parser = Parser::new(self.bytes, at + 9);
        let mut offset = parser
            .object()?
            .as_integer()
            .ok_or_else(|| fail("bad startxref"))? as usize;
        let mut seen = Vec::new();
        let mut first_trailer = None;
        while !seen.contains(&offset) && seen.len() < 64 {
            seen.push(offset);
            let trailer = self.read_section(offset)?;
            // A hybrid file points at an extra stream from its table.
            if let Some(stream_at) = trailer.get(b"XRefStm").and_then(Object::as_integer) {
                let _ = self.read_section(stream_at as usize);
            }
            let previous = trailer.get(b"Prev").and_then(Object::as_integer);
            if first_trailer.is_none() {
                first_trailer = Some(trailer);
            }
            match previous {
                Some(previous) => offset = previous as usize,
                None => break,
            }
        }
        self.trailer = first_trailer.ok_or_else(|| fail("PDF has no trailer"))?;
        Ok(())
    }

    /// One section: a table and its trailer, or a cross-reference stream.
    fn read_section(&mut self, offset: usize) -> Result<Dictionary, PdfError> {
        let mut parser = Parser::new(self.bytes, offset);
        if parser.keyword(b"xref") {
            loop {
                parser.skip();
                if parser.keyword(b"trailer") {
                    let trailer = parser.object()?;
                    return trailer
                        .as_dictionary()
                        .cloned()
                        .ok_or_else(|| fail("bad PDF trailer"));
                }
                let start = parser
                    .object()?
                    .as_integer()
                    .ok_or_else(|| fail("bad xref section"))?;
                let count = parser
                    .object()?
                    .as_integer()
                    .ok_or_else(|| fail("bad xref section"))?;
                for index in 0..count.max(0) {
                    let place = parser
                        .object()?
                        .as_integer()
                        .ok_or_else(|| fail("bad xref entry"))?;
                    let _generation = parser.object()?;
                    parser.skip();
                    let kind = self.bytes.get(parser.at).copied();
                    parser.at += 1;
                    let number = (start + index) as u32;
                    if kind == Some(b'n') && place > 0 {
                        self.entries
                            .entry(number)
                            .or_insert(Entry::Offset(place as usize));
                    }
                }
            }
        }
        // A cross-reference stream.
        let (_, _, object) = Parser::new(self.bytes, offset)
            .indirect(&mut |length| length.as_integer().map(|n| n as usize))?;
        let Object::Stream(dictionary, range) = object else {
            return Err(fail("PDF cross-reference is neither a table nor a stream"));
        };
        let data = filter::decode(&dictionary, &self.bytes[range])?;
        let widths: Vec<usize> = dictionary
            .get(b"W")
            .and_then(Object::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Object::as_integer)
                    .map(|w| {
                        usize::try_from(w)
                            .ok()
                            .filter(|w| *w <= 8)
                            .unwrap_or(usize::MAX)
                    })
                    .collect()
            })
            .unwrap_or_default();
        // A field is at most 8 bytes; a negative or larger width is damage.
        if widths.len() != 3 || widths.contains(&usize::MAX) {
            return Err(fail("bad cross-reference stream widths"));
        }
        let size = dictionary
            .get(b"Size")
            .and_then(Object::as_integer)
            .unwrap_or(0);
        let index: Vec<i64> = dictionary
            .get(b"Index")
            .and_then(Object::as_array)
            .map(|items| items.iter().filter_map(Object::as_integer).collect())
            .unwrap_or_else(|| vec![0, size]);
        let row = widths.iter().sum::<usize>();
        let field = |bytes: &[u8]| {
            bytes
                .iter()
                .fold(0usize, |value, byte| value << 8 | usize::from(*byte))
        };
        let mut rows = data.chunks_exact(row.max(1));
        for pair in index.chunks_exact(2) {
            for number in pair[0]..pair[0].saturating_add(pair[1]) {
                let Some(entry) = rows.next() else { break };
                let kind = if widths[0] == 0 {
                    1
                } else {
                    field(&entry[..widths[0]])
                };
                let second = field(&entry[widths[0]..widths[0] + widths[1]]);
                let third = field(&entry[widths[0] + widths[1]..]);
                let number = number as u32;
                match kind {
                    1 => {
                        self.entries.entry(number).or_insert(Entry::Offset(second));
                    }
                    2 => {
                        self.entries.entry(number).or_insert(Entry::InStream {
                            stream: second as u32,
                            index: third,
                        });
                    }
                    _ => {}
                }
            }
        }
        Ok(dictionary)
    }

    /// Rebuilds the cross references by scanning for `n g obj`, and the
    /// trailer from the last one (or the catalog) found.
    fn rebuild(&mut self) -> Result<(), PdfError> {
        self.entries.clear();
        let mut at = 0;
        let mut trailer = None;
        while let Some(found) = find(self.bytes, b" obj", at) {
            at = found + 4;
            // Back up over `number generation` before ` obj`.
            let mut start = found;
            let mut spaces = 0;
            while start > 0 {
                let byte = self.bytes[start - 1];
                if byte.is_ascii_digit() {
                    start -= 1;
                } else if byte == b' ' && spaces == 0 {
                    spaces += 1;
                    start -= 1;
                } else {
                    break;
                }
            }
            let mut parser = Parser::new(self.bytes, start);
            if let Ok((number, _, object)) = parser.indirect(&mut |_| None) {
                self.entries.insert(number, Entry::Offset(start));
                if let Some(dictionary) = object.as_dictionary() {
                    if dictionary.get(b"Root").is_some() {
                        trailer = Some(dictionary.clone());
                    }
                    if dictionary.get(b"Type").and_then(Object::as_name) == Some(b"ObjStm") {
                        self.index_object_stream(number);
                    }
                }
                at = at.max(parser.at);
            }
        }
        let mut search = 0;
        while let Some(found) = find(self.bytes, b"trailer", search) {
            search = found + 7;
            if let Ok(Object::Dictionary(dictionary)) = Parser::new(self.bytes, found + 7).object()
            {
                if dictionary.get(b"Root").is_some() {
                    trailer = Some(dictionary);
                }
            }
        }
        if trailer.is_none() {
            let catalog = self.entries.keys().copied().find(|number| {
                self.get(*number)
                    .ok()
                    .and_then(|object| {
                        object.as_dictionary().and_then(|d| {
                            d.get(b"Type").and_then(Object::as_name).map(<[u8]>::to_vec)
                        })
                    })
                    .is_some_and(|kind| kind == b"Catalog")
            });
            if let Some(number) = catalog {
                trailer = Some(Dictionary(vec![(
                    b"Root".to_vec(),
                    Object::Reference(number, 0),
                )]));
            }
        }
        self.trailer = trailer.ok_or_else(|| fail("PDF has no catalog"))?;
        Ok(())
    }

    /// Records the objects of an object stream found by the scan.
    fn index_object_stream(&mut self, stream: u32) {
        if let Ok(objects) = self.object_stream(stream) {
            for (index, (number, _)) in objects.iter().enumerate() {
                self.entries
                    .entry(*number)
                    .or_insert(Entry::InStream { stream, index });
            }
        }
    }

    fn object_stream(&self, stream: u32) -> Result<ObjectStream, PdfError> {
        if let Some(objects) = self.object_streams.borrow().get(&stream) {
            return Ok(Rc::clone(objects));
        }
        let Object::Stream(dictionary, range) = self.get(stream)? else {
            return Err(fail("object stream is not a stream"));
        };
        let data = filter::decode(&dictionary, &self.raw(&dictionary, range))?;
        let count = dictionary
            .get(b"N")
            .and_then(Object::as_integer)
            .unwrap_or(0)
            .max(0) as usize;
        let first = dictionary
            .get(b"First")
            .and_then(Object::as_integer)
            .unwrap_or(0)
            .max(0) as usize;
        let mut header = Parser::new(&data, 0);
        // Each entry takes at least two bytes, whatever `/N` claims.
        let mut places = Vec::with_capacity(count.min(data.len() / 2));
        for _ in 0..count {
            let number = header
                .object()?
                .as_integer()
                .ok_or_else(|| fail("bad object stream"))? as u32;
            let offset = header
                .object()?
                .as_integer()
                .ok_or_else(|| fail("bad object stream"))? as usize;
            places.push((number, offset));
        }
        let mut objects = Vec::with_capacity(places.len());
        for (number, offset) in places {
            let object = Parser::new(&data, first + offset).object()?;
            objects.push((number, object));
        }
        let objects: ObjectStream = objects.into();
        self.object_streams
            .borrow_mut()
            .insert(stream, Rc::clone(&objects));
        Ok(objects)
    }

    /// An object by number. A stream's range is into the file's bytes.
    pub fn get(&self, number: u32) -> Result<Object, PdfError> {
        let lookups = self.lookups.get();
        if lookups >= 16 {
            return Err(fail("PDF objects refer to each other in a loop"));
        }
        self.lookups.set(lookups + 1);
        let object = self.get_in(number);
        self.lookups.set(lookups);
        object
    }

    fn get_in(&self, number: u32) -> Result<Object, PdfError> {
        match self.entries.get(&number) {
            Some(Entry::Offset(offset)) => {
                let bytes = self.bytes;
                let mut length = |value: &Object| -> Option<usize> {
                    match value {
                        Object::Integer(length) => Some(*length as usize),
                        Object::Reference(number, _) => self
                            .get(*number)
                            .ok()?
                            .as_integer()
                            .map(|length| length as usize),
                        _ => None,
                    }
                };
                let (own, generation, mut object) =
                    Parser::new(bytes, *offset).indirect(&mut length)?;
                if let Some(decryptor) = &self.decryptor {
                    decryptor.strings(&mut object, own, generation);
                    if let Object::Stream(_, range) = &object {
                        self.streams
                            .borrow_mut()
                            .insert(range.start, (own, generation));
                    }
                }
                Ok(object)
            }
            Some(Entry::InStream { stream, index }) => {
                let objects = self.object_stream(*stream)?;
                objects
                    .iter()
                    .find(|(found, _)| *found == number)
                    .or_else(|| objects.get(*index))
                    .map(|(_, object)| object.clone())
                    .ok_or_else(|| fail("object missing from its object stream"))
            }
            None => Ok(Object::Null),
        }
    }

    /// Follows a reference (a few levels at most).
    pub fn resolve(&self, object: &Object) -> Result<Object, PdfError> {
        let mut current = object.clone();
        for _ in 0..16 {
            match current {
                Object::Reference(number, _) => current = self.get(number)?,
                other => return Ok(other),
            }
        }
        Err(fail("PDF references loop"))
    }

    /// A stream object's data with its filters applied (a DCT stream is
    /// left as its JPEG bytes).
    pub fn stream_data(&self, object: &Object) -> Result<(Dictionary, Vec<u8>), PdfError> {
        match self.resolve(object)? {
            Object::Stream(dictionary, range) => {
                let data = filter::decode(&dictionary, &self.raw(&dictionary, range))?;
                Ok((dictionary, data))
            }
            _ => Err(fail("expected a PDF stream")),
        }
    }

    /// A dictionary with the references in it followed, not those further
    /// down.
    #[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
    pub fn shallow(&self, dictionary: &Dictionary) -> Dictionary {
        let entries = dictionary.0.iter().map(|(key, value)| {
            let value = match value {
                // Upwards is a way round, and nothing looks there.
                Object::Reference(..) if key == b"Parent" => Object::Null,
                Object::Reference(..) => self.resolve(value).unwrap_or(Object::Null),
                other => other.clone(),
            };
            (key.clone(), value)
        });
        Dictionary(entries.collect())
    }

    /// A stream's data with its filters applied, as much of it as there is
    /// when it is damaged.
    #[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
    pub fn whole_stream(&self, object: &Object) -> Option<Vec<u8>> {
        match self.resolve(object).ok()? {
            Object::Stream(dictionary, range) => {
                let raw = self.raw(&dictionary, range);
                filter::unwrap(&dictionary, &raw).ok().map(|part| part.data)
            }
            _ => None,
        }
    }

    fn catalog(&self) -> Result<Dictionary, PdfError> {
        let root = self
            .trailer
            .get(b"Root")
            .ok_or_else(|| fail("PDF has no catalog"))?;
        self.resolve(root)?
            .as_dictionary()
            .cloned()
            .ok_or_else(|| fail("PDF catalog is not a dictionary"))
    }

    /// The pages in order, each with the resources it inherits.
    pub fn pages(&self) -> Result<Vec<Page>, PdfError> {
        let catalog = self.catalog()?;
        let root = catalog
            .get(b"Pages")
            .ok_or_else(|| fail("PDF has no pages"))?;
        let mut pages = Vec::new();
        let mut visited = Vec::new();
        let walked = self.walk(root, &Inherited::default(), &mut pages, &mut visited, 0);
        if pages.is_empty() {
            // A tree that leads nowhere: the pages there are, in the order
            // of their numbers.
            let mut numbers: Vec<u32> = self.entries.keys().copied().collect();
            numbers.sort_unstable();
            for number in numbers {
                let Ok(Object::Dictionary(dictionary)) = self.get(number) else {
                    continue;
                };
                if dictionary.get(b"Type").and_then(Object::as_name) == Some(b"Page") {
                    let node = Object::Reference(number, 0);
                    let _ = self.walk(&node, &Inherited::default(), &mut pages, &mut visited, 0);
                }
            }
        }
        if pages.is_empty() {
            walked?;
        }
        Ok(pages)
    }

    fn walk(
        &self,
        node: &Object,
        inherited: &Inherited,
        pages: &mut Vec<Page>,
        visited: &mut Vec<u32>,
        depth: usize,
    ) -> Result<(), PdfError> {
        if depth > 64 {
            return Err(fail("PDF page tree too deep"));
        }
        if let Object::Reference(number, _) = node {
            if visited.contains(number) {
                return Ok(());
            }
            visited.push(*number);
        }
        let dictionary = match self.resolve(node)? {
            Object::Dictionary(dictionary) => dictionary,
            _ => return Ok(()),
        };
        let resources = match dictionary.get(b"Resources") {
            Some(resources) => self.resolve(resources)?.as_dictionary().cloned(),
            None => inherited.resources.clone(),
        };
        let own = |key: &[u8], above: &Option<Object>| {
            dictionary
                .get(key)
                .and_then(|object| self.resolve(object).ok())
                .or_else(|| above.clone())
        };
        let media_box = own(b"MediaBox", &inherited.media_box);
        let crop_box = own(b"CropBox", &inherited.crop_box);
        let rotate = own(b"Rotate", &inherited.rotate);
        match dictionary.get(b"Kids").map(|kids| self.resolve(kids)) {
            Some(Ok(Object::Array(kids))) => {
                let inherited = Inherited {
                    resources,
                    media_box,
                    crop_box,
                    rotate,
                };
                for kid in &kids {
                    self.walk(kid, &inherited, pages, visited, depth + 1)?;
                }
            }
            _ => pages.push(Page {
                dictionary,
                resources,
                media_box,
                crop_box,
                rotate,
            }),
        }
        Ok(())
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

pub(crate) fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + from)
}

fn rfind(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack[from..]
        .windows(needle.len())
        .rposition(|window| window == needle)
        .map(|at| at + from)
}
