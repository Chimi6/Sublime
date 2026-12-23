//! Every pair between the hub formats (JSON, TOML, YAML, XML): one reader
//! per format into the value tree, one writer per format out of it. Each
//! pair is a `HubPair` value: the two formats, a name, and the fidelity
//! the reader's and writer's conditions add up to. No pair has a reader or
//! writer of its own, so what one target reads every target reads.

use std::io::{Read, Write};

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::input::{decoded_input, read_text_document};
use crate::document::left_out::Item;
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
use crate::io::contentline::{self, Dialect};
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
use crate::io::ical::ICALENDAR;
use crate::io::json::{self, JsonWriter, from_tree};
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
use crate::io::vcard::VCARD;
use crate::io::{cbor, ini, msgpack, plist, toml, xml, yaml};
use crate::limits;
use crate::value::number::Tally;
use crate::value::{ChunkedText, Data, Span, Tree};

#[derive(Clone, Copy)]
pub enum HubFormat {
    Json,
    Toml,
    Yaml,
    Xml,
    Ini,
    Msgpack,
    Cbor,
    /// Read in either form, written as XML.
    Plist,
    /// Read in either form, written as binary.
    Bplist,
    /// vCard or iCalendar.
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    ContentLines(&'static Dialect),
}

pub struct HubPair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    pub read: HubFormat,
    pub write: HubFormat,
    pub fidelity: Fidelity,
}

impl Converter for HubPair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let (tree, node) = read(self.read, input, self.name, context)?;
        tree.left_out.report(self.name, context);
        write(self.write, &tree, node, output, self.name, context)
    }
}

impl HubPair {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: self.fidelity,
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// Reads the input into a tree; what the reader could not keep is
/// reported as losses.
fn read(
    format: HubFormat,
    mut input: Input<'_>,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(Tree, u32), ConvertError> {
    match format {
        HubFormat::Json => {
            let mut tree = json::parse(input)?;
            for note in std::mem::take(&mut tree.notes) {
                context.loss(name, Location::default(), note);
            }
            let root = tree.root;
            Ok((tree, root))
        }
        HubFormat::Ini => {
            let text = read_text_document(&mut input)?;
            let parsed = ini::parse(&text)?;
            for note in parsed.notes {
                context.loss(name, Location::default(), note);
            }
            let root = parsed.tree.root;
            Ok((parsed.tree, root))
        }
        HubFormat::Msgpack => {
            let parsed = msgpack::parse(&read_binary_document(&mut input)?)?;
            for note in parsed.notes {
                context.loss(name, Location::default(), note);
            }
            Ok((parsed.tree, parsed.root))
        }
        HubFormat::Cbor => {
            let parsed = cbor::parse(&read_binary_document(&mut input)?)?;
            for note in parsed.notes {
                context.loss(name, Location::default(), note);
            }
            Ok((parsed.tree, parsed.root))
        }
        HubFormat::Plist | HubFormat::Bplist => {
            let parsed = read_plist(&mut input)?;
            for note in parsed.notes {
                context.loss(name, Location::default(), note);
            }
            Ok((parsed.tree, parsed.root))
        }
        #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
        HubFormat::ContentLines(dialect) => {
            let tree = read_content_lines(&mut input, dialect, name, context)?;
            let root = tree.root;
            Ok((tree, root))
        }
        HubFormat::Toml => {
            let text = read_text_document(&mut input)?;
            let tree = toml::parse(&text)?;
            let root = tree.root;
            Ok((tree, root))
        }
        // One document is its value, several an array of them, none null.
        HubFormat::Yaml => {
            let text = read_text_document(&mut input)?;
            let parsed = yaml::parse(&text)?;
            for note in parsed.notes {
                context.loss(name, Location::default(), note);
            }
            let mut tree = parsed.tree;
            if parsed.documents.len() > 1 {
                let count = parsed.documents.len();
                tree.left_out.add_many(Item::Documents, count);
            }
            let node = match parsed.documents.as_slice() {
                [] => tree.push(Span::default(), Data::Null),
                [single] => *single,
                documents => {
                    let array = tree.push_array(Span::default());
                    for document in documents {
                        tree.append(array, *document);
                    }
                    array
                }
            };
            Ok((tree, node))
        }
        HubFormat::Xml => {
            // Japanese XML (`encoding="Shift_JIS"`) is decoded as it is read.
            let mut rest = None;
            let mut input = decoded_input(input, &mut rest)?;
            let parsed = xml::tree::parse_reader(&mut input)?;
            for note in parsed.notes {
                context.loss(name, Location::default(), note);
            }
            let root = parsed.tree.root;
            Ok((parsed.tree, root))
        }
    }
}

/// Writes the subtree at `node`; what the writer could not keep is
/// reported as losses, what it had to reshape as warnings.
fn write(
    format: HubFormat,
    tree: &Tree,
    node: u32,
    output: &mut dyn Write,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let mut numbers = Tally::default();
    write_format(format, tree, node, output, name, context, &mut numbers)?;
    numbers.report(name, context);
    Ok(())
}

fn write_format(
    format: HubFormat,
    tree: &Tree,
    node: u32,
    output: &mut dyn Write,
    name: &'static str,
    context: &mut Context<'_>,
    numbers: &mut Tally,
) -> Result<(), ConvertError> {
    match format {
        HubFormat::Json => {
            let mut writer = JsonWriter::new(output);
            from_tree::write_tree(tree, node, &mut writer, name, context)?;
            writer.flush()?;
            Ok(())
        }
        HubFormat::Toml => {
            match tree.data(node) {
                Data::Table(_) => {}
                Data::Array(_) => return Err(not_a_table("an array")),
                _ => return Err(not_a_table("a scalar")),
            }
            let mut losses = Vec::new();
            let mut text = ChunkedText::new(output);
            toml::write_document(tree, node, &mut text, &mut losses, numbers);
            text.finish()?;
            for path in losses {
                context.loss(
                    name,
                    Location::default(),
                    format!("{path}: null has no TOML form, dropped"),
                );
            }
            Ok(())
        }
        HubFormat::Ini => {
            if !tree.data(node).is_table() {
                return Err(ConvertError::Unsupported(
                    "an INI file is a table; the input is not an object".to_string(),
                ));
            }
            let mut losses = Vec::new();
            let mut text = ChunkedText::new(output);
            ini::write_document(tree, node, &mut text, &mut losses);
            text.finish()?;
            for loss in losses {
                context.loss(name, Location::default(), loss);
            }
            Ok(())
        }
        HubFormat::Msgpack => {
            let mut bytes = Vec::new();
            let mut losses = Vec::new();
            msgpack::write_document(tree, node, &mut bytes, &mut losses, numbers);
            write_binary_document(&bytes, losses, output, name, context)
        }
        HubFormat::Cbor => {
            let mut bytes = Vec::new();
            let mut losses = Vec::new();
            cbor::write_document(tree, node, &mut bytes, &mut losses, numbers);
            write_binary_document(&bytes, losses, output, name, context)
        }
        HubFormat::Plist => {
            require_value(tree, node)?;
            let mut losses = Vec::new();
            let mut text = ChunkedText::new(output);
            plist::write_xml(tree, node, &mut text, &mut losses, numbers);
            text.finish()?;
            for loss in losses {
                context.loss(name, Location::default(), loss);
            }
            Ok(())
        }
        HubFormat::Bplist => {
            require_value(tree, node)?;
            let mut bytes = Vec::new();
            let mut losses = Vec::new();
            plist::write_binary(tree, node, &mut bytes, &mut losses, numbers);
            write_binary_document(&bytes, losses, output, name, context)
        }
        #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
        HubFormat::ContentLines(dialect) => {
            let written = contentline::write(tree, node, dialect)
                .map_err(|message| ConvertError::Unsupported(message.into_owned()))?;
            write_binary_document(written.out.as_bytes(), written.notes, output, name, context)
        }
        HubFormat::Yaml => {
            let mut text = ChunkedText::new(output);
            yaml::write_document(tree, node, &mut text);
            text.finish()?;
            Ok(())
        }
        HubFormat::Xml => {
            let mut warnings = Vec::new();
            let mut text = ChunkedText::new(output);
            let written = xml::writer::write_document(tree, node, &mut text, &mut warnings);
            if let Err(message) = written {
                return Err(ConvertError::Unsupported(message));
            }
            text.finish()?;
            for warning in warnings {
                context.warning(warning);
            }
            Ok(())
        }
    }
}

/// Reads a binary document whole, within the budget every reader keeps.
pub fn read_binary_document(input: &mut Input<'_>) -> Result<Vec<u8>, ConvertError> {
    let mut bytes = Vec::new();
    input.take(limits::BUDGET + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limits::BUDGET {
        return Err(std::io::Error::from(limits::LimitError::OverBudget).into());
    }
    Ok(bytes)
}

/// Contacts or a calendar.
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub fn read_content_lines(
    input: &mut Input<'_>,
    dialect: &Dialect,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<Tree, ConvertError> {
    let parsed = contentline::parse(&read_binary_document(input)?, dialect).map_err(|error| {
        ConvertError::Malformed {
            location: Location {
                line: error.line,
                column: 0,
            },
            message: error.message.into_owned(),
        }
    })?;
    for note in parsed.notes {
        context.loss(name, Location::default(), note);
    }
    Ok(parsed.tree)
}

fn write_binary_document(
    bytes: &[u8],
    losses: Vec<String>,
    output: &mut dyn Write,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    output.write_all(bytes)?;
    output.flush()?;
    for loss in losses {
        context.loss(name, Location::default(), loss);
    }
    Ok(())
}

/// A property list in the form its first bytes say.
fn read_plist(input: &mut Input<'_>) -> Result<plist::Parsed, ConvertError> {
    let bytes = read_binary_document(input)?;
    if bytes.starts_with(plist::BINARY_MAGIC) {
        return Ok(plist::binary_reader::parse(&bytes)?);
    }
    let mut source = bytes.as_slice();
    let text = read_text_document(&mut Input::Stream(&mut source))?;
    Ok(plist::xml_reader::parse(&text)?)
}

/// A property list has no null to be.
fn require_value(tree: &Tree, node: u32) -> Result<(), ConvertError> {
    if tree.data(node) == Data::Null {
        return Err(ConvertError::Unsupported(
            "a property list cannot be null".to_string(),
        ));
    }
    Ok(())
}

fn not_a_table(what: &str) -> ConvertError {
    ConvertError::Unsupported(format!("a TOML document is a table; the input is {what}"))
}

const TOML_READ: &str = "comments are dropped; dates and times become strings";
const XML_READ: &str = "attributes become @-keys, text #text, repeated elements arrays, every value a string; comments, processing instructions, the doctype, and the order of text against elements in mixed content are dropped";
const XML_WRITE: &str = "a document without one root member is wrapped in <root>, and numbers, booleans, and dates become text";

#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub static VCF_TO_JSON: HubPair = HubPair {
    name: "vcf-to-json",
    from: &formats::VCF,
    to: &formats::JSON,
    read: HubFormat::ContentLines(&VCARD),
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(
        "every card and property is kept; quoted-printable and charsets are decoded, and lines that are not properties are dropped",
    ),
};

#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub static JSON_TO_VCF: HubPair = HubPair {
    name: "json-to-vcf",
    from: &formats::JSON,
    to: &formats::VCF,
    read: HubFormat::Json,
    write: HubFormat::ContentLines(&VCARD),
    fidelity: Fidelity::Conditional("the JSON must be cards as vcf-to-json writes them"),
};

#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub static ICS_TO_JSON: HubPair = HubPair {
    name: "ics-to-json",
    from: &formats::ICS,
    to: &formats::JSON,
    read: HubFormat::ContentLines(&ICALENDAR),
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(
        "every component and property is kept, recurrence rules as written; lines that are not properties are dropped",
    ),
};

#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub static JSON_TO_ICS: HubPair = HubPair {
    name: "json-to-ics",
    from: &formats::JSON,
    to: &formats::ICS,
    read: HubFormat::Json,
    write: HubFormat::ContentLines(&ICALENDAR),
    fidelity: Fidelity::Conditional("the JSON must be calendars as ics-to-json writes them"),
};

pub static TOML_TO_JSON: HubPair = HubPair {
    name: "toml-to-json",
    from: &formats::TOML,
    to: &formats::JSON,
    read: HubFormat::Toml,
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(
        "comments are dropped; dates, times, infinities, and NaN become strings",
    ),
};

pub static JSON_TO_TOML: HubPair = HubPair {
    name: "json-to-toml",
    from: &formats::JSON,
    to: &formats::TOML,
    read: HubFormat::Json,
    write: HubFormat::Toml,
    fidelity: Fidelity::Conditional(
        "the root must be an object; nulls are dropped; integers beyond 64-bit signed become text; of a key given twice the last value is kept",
    ),
};

pub static YAML_TO_JSON: HubPair = HubPair {
    name: "yaml-to-json",
    from: &formats::YAML,
    to: &formats::JSON,
    read: HubFormat::Yaml,
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(
        "comments are dropped, anchors are expanded, tags outside the core schema are dropped, keys become strings, infinities and NaN become strings, a multi-document stream becomes an array",
    ),
};

/// JSON is a subset of YAML, so nothing is lost but what the tree cannot
/// hold.
pub static JSON_TO_YAML: HubPair = HubPair {
    name: "json-to-yaml",
    from: &formats::JSON,
    to: &formats::YAML,
    read: HubFormat::Json,
    write: HubFormat::Yaml,
    fidelity: Fidelity::Conditional("of a key given twice the last value is kept"),
};

pub static XML_TO_JSON: HubPair = HubPair {
    name: "xml-to-json",
    from: &formats::XML,
    to: &formats::JSON,
    read: HubFormat::Xml,
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(XML_READ),
};

pub static JSON_TO_XML: HubPair = HubPair {
    name: "json-to-xml",
    from: &formats::JSON,
    to: &formats::XML,
    read: HubFormat::Json,
    write: HubFormat::Xml,
    fidelity: Fidelity::Conditional(
        "@-keys become attributes, #text the text, arrays repeated elements; the root object must have one member, otherwise it is wrapped in <root>; numbers, booleans, and nulls become text",
    ),
};

pub static TOML_TO_YAML: HubPair = HubPair {
    name: "toml-to-yaml",
    from: &formats::TOML,
    to: &formats::YAML,
    read: HubFormat::Toml,
    write: HubFormat::Yaml,
    fidelity: Fidelity::Conditional(TOML_READ),
};

pub static YAML_TO_TOML: HubPair = HubPair {
    name: "yaml-to-toml",
    from: &formats::YAML,
    to: &formats::TOML,
    read: HubFormat::Yaml,
    write: HubFormat::Toml,
    fidelity: Fidelity::Conditional(
        "comments are dropped, anchors are expanded, tags outside the core schema are dropped, keys become strings; the document must be a mapping and nulls are dropped",
    ),
};

pub static TOML_TO_XML: HubPair = HubPair {
    name: "toml-to-xml",
    from: &formats::TOML,
    to: &formats::XML,
    read: HubFormat::Toml,
    write: HubFormat::Xml,
    fidelity: Fidelity::Conditional(XML_WRITE),
};

pub static XML_TO_TOML: HubPair = HubPair {
    name: "xml-to-toml",
    from: &formats::XML,
    to: &formats::TOML,
    read: HubFormat::Xml,
    write: HubFormat::Toml,
    fidelity: Fidelity::Conditional(
        "attributes become @-keys, text #text, repeated elements arrays, every value a string; comments, processing instructions, the doctype, and mixed-content order are dropped; empty elements are dropped",
    ),
};

pub static YAML_TO_XML: HubPair = HubPair {
    name: "yaml-to-xml",
    from: &formats::YAML,
    to: &formats::XML,
    read: HubFormat::Yaml,
    write: HubFormat::Xml,
    fidelity: Fidelity::Conditional(
        "comments are dropped, anchors are expanded, tags outside the core schema are dropped, keys become strings; a document without one root member is wrapped in <root>, and numbers, booleans, and nulls become text",
    ),
};

pub static XML_TO_YAML: HubPair = HubPair {
    name: "xml-to-yaml",
    from: &formats::XML,
    to: &formats::YAML,
    read: HubFormat::Xml,
    write: HubFormat::Yaml,
    fidelity: Fidelity::Conditional(XML_READ),
};

pub static INI_TO_JSON: HubPair = HubPair {
    name: "ini-to-json",
    from: &formats::INI,
    to: &formats::JSON,
    read: HubFormat::Ini,
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional("comments are dropped"),
};

pub static JSON_TO_INI: HubPair = HubPair {
    name: "json-to-ini",
    from: &formats::JSON,
    to: &formats::INI,
    read: HubFormat::Json,
    write: HubFormat::Ini,
    fidelity: Fidelity::Conditional(
        "the root must be an object; numbers, booleans, and dates become text; nested tables become dotted sections; arrays become repeated keys (empty and one-item arrays are not kept); arrays and tables inside arrays become JSON text",
    ),
};

pub static MSGPACK_TO_JSON: HubPair = HubPair {
    name: "msgpack-to-json",
    from: &formats::MSGPACK,
    to: &formats::JSON,
    read: HubFormat::Msgpack,
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(
        "binary becomes base64 strings, timestamps, infinities, and NaN become strings, extension types are dropped, keys become strings",
    ),
};

/// MessagePack holds every JSON value.
pub static JSON_TO_MSGPACK: HubPair = HubPair {
    name: "json-to-msgpack",
    from: &formats::JSON,
    to: &formats::MSGPACK,
    read: HubFormat::Json,
    write: HubFormat::Msgpack,
    fidelity: Fidelity::Conditional(
        "decimals of more digits than a 64-bit float holds are rounded, integers beyond 64 bits become text, zeros at the end of a decimal are dropped; of a key given twice the last value is kept",
    ),
};

pub static CBOR_TO_JSON: HubPair = HubPair {
    name: "cbor-to-json",
    from: &formats::CBOR,
    to: &formats::JSON,
    read: HubFormat::Cbor,
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(
        "byte strings become base64 strings, dates, infinities, and NaN become strings, other tags are dropped, undefined becomes null, keys become strings",
    ),
};

/// CBOR holds every JSON value.
pub static JSON_TO_CBOR: HubPair = HubPair {
    name: "json-to-cbor",
    from: &formats::JSON,
    to: &formats::CBOR,
    read: HubFormat::Json,
    write: HubFormat::Cbor,
    fidelity: Fidelity::Conditional(
        "numbers of more than 4096 digits become text, zeros at the end of a decimal are dropped; of a key given twice the last value is kept",
    ),
};

pub static CBOR_TO_MSGPACK: HubPair = HubPair {
    name: "cbor-to-msgpack",
    from: &formats::CBOR,
    to: &formats::MSGPACK,
    read: HubFormat::Cbor,
    write: HubFormat::Msgpack,
    fidelity: Fidelity::Conditional(
        "tags other than dates, big numbers, and decimal fractions are dropped, undefined becomes null, keys become strings, a date's offset is not kept, a date without a time becomes a string, integers beyond 64 bits become text, decimals of more digits than a 64-bit float holds are rounded, zeros at the end of a decimal are dropped",
    ),
};

pub static MSGPACK_TO_CBOR: HubPair = HubPair {
    name: "msgpack-to-cbor",
    from: &formats::MSGPACK,
    to: &formats::CBOR,
    read: HubFormat::Msgpack,
    write: HubFormat::Cbor,
    fidelity: Fidelity::Conditional("extension types are dropped, keys become strings"),
};

pub static PLIST_TO_JSON: HubPair = HubPair {
    name: "plist-to-json",
    from: &formats::PLIST,
    to: &formats::JSON,
    read: HubFormat::Plist,
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(
        "data becomes base64 strings, dates, infinities, and NaN become strings, sets become arrays, keys that are not strings become strings",
    ),
};

pub static BPLIST_TO_JSON: HubPair = HubPair {
    name: "bplist-to-json",
    from: &formats::BPLIST,
    to: &formats::JSON,
    read: HubFormat::Bplist,
    write: HubFormat::Json,
    fidelity: Fidelity::Conditional(
        "data becomes base64 strings, dates, infinities, and NaN become strings, sets become arrays, keys that are not strings become strings",
    ),
};

pub static JSON_TO_PLIST: HubPair = HubPair {
    name: "json-to-plist",
    from: &formats::JSON,
    to: &formats::PLIST,
    read: HubFormat::Json,
    write: HubFormat::Plist,
    fidelity: Fidelity::Conditional(
        "nulls are dropped (the document cannot be null); characters XML cannot hold are dropped, and a date keeps whole seconds, integers beyond 64 bits become text",
    ),
};

pub static JSON_TO_BPLIST: HubPair = HubPair {
    name: "json-to-bplist",
    from: &formats::JSON,
    to: &formats::BPLIST,
    read: HubFormat::Json,
    write: HubFormat::Bplist,
    fidelity: Fidelity::Conditional(
        "nulls are dropped (the document cannot be null), integers beyond 64 bits become text, decimals of more digits than a 64-bit float holds are rounded, zeros at the end of a decimal are dropped",
    ),
};

pub static PLIST_TO_BPLIST: HubPair = HubPair {
    name: "plist-to-bplist",
    from: &formats::PLIST,
    to: &formats::BPLIST,
    read: HubFormat::Plist,
    write: HubFormat::Bplist,
    fidelity: Fidelity::Conditional(
        "sets become arrays, keys that are not strings become strings, integers beyond 64 bits become text, decimals of more digits than a 64-bit float holds are rounded, zeros at the end of a decimal are dropped",
    ),
};

pub static BPLIST_TO_PLIST: HubPair = HubPair {
    name: "bplist-to-plist",
    from: &formats::BPLIST,
    to: &formats::PLIST,
    read: HubFormat::Bplist,
    write: HubFormat::Plist,
    fidelity: Fidelity::Conditional(
        "sets become arrays, keys that are not strings become strings, characters XML cannot hold are dropped, and a date keeps whole seconds, integers beyond 64 bits become text",
    ),
};

pub static MSGPACK_TO_PLIST: HubPair = HubPair {
    name: "msgpack-to-plist",
    from: &formats::MSGPACK,
    to: &formats::PLIST,
    read: HubFormat::Msgpack,
    write: HubFormat::Plist,
    fidelity: Fidelity::Conditional(
        "extension types are dropped, nulls are dropped, keys become strings, characters XML cannot hold are dropped, and a date keeps whole seconds",
    ),
};

pub static MSGPACK_TO_BPLIST: HubPair = HubPair {
    name: "msgpack-to-bplist",
    from: &formats::MSGPACK,
    to: &formats::BPLIST,
    read: HubFormat::Msgpack,
    write: HubFormat::Bplist,
    fidelity: Fidelity::Conditional(
        "extension types are dropped, nulls are dropped, keys become strings",
    ),
};

pub static PLIST_TO_MSGPACK: HubPair = HubPair {
    name: "plist-to-msgpack",
    from: &formats::PLIST,
    to: &formats::MSGPACK,
    read: HubFormat::Plist,
    write: HubFormat::Msgpack,
    fidelity: Fidelity::Conditional(
        "sets become arrays, keys that are not strings become strings, integers beyond 64 bits become text, decimals of more digits than a 64-bit float holds are rounded, zeros at the end of a decimal are dropped",
    ),
};

pub static BPLIST_TO_MSGPACK: HubPair = HubPair {
    name: "bplist-to-msgpack",
    from: &formats::BPLIST,
    to: &formats::MSGPACK,
    read: HubFormat::Bplist,
    write: HubFormat::Msgpack,
    fidelity: Fidelity::Conditional(
        "sets become arrays, keys that are not strings become strings, integers beyond 64 bits become text",
    ),
};

pub static CBOR_TO_PLIST: HubPair = HubPair {
    name: "cbor-to-plist",
    from: &formats::CBOR,
    to: &formats::PLIST,
    read: HubFormat::Cbor,
    write: HubFormat::Plist,
    fidelity: Fidelity::Conditional(
        "tags other than dates, big numbers, and decimal fractions are dropped, undefined and simple values change, nulls are dropped, keys become strings, characters XML cannot hold are dropped, and a date keeps whole seconds, a date without a time becomes a string, integers beyond 64 bits become text",
    ),
};

pub static CBOR_TO_BPLIST: HubPair = HubPair {
    name: "cbor-to-bplist",
    from: &formats::CBOR,
    to: &formats::BPLIST,
    read: HubFormat::Cbor,
    write: HubFormat::Bplist,
    fidelity: Fidelity::Conditional(
        "tags other than dates, big numbers, and decimal fractions are dropped, undefined and simple values change, nulls are dropped, keys become strings, a date without a time becomes a string, integers beyond 64 bits become text, decimals of more digits than a 64-bit float holds are rounded, zeros at the end of a decimal are dropped",
    ),
};

pub static PLIST_TO_CBOR: HubPair = HubPair {
    name: "plist-to-cbor",
    from: &formats::PLIST,
    to: &formats::CBOR,
    read: HubFormat::Plist,
    write: HubFormat::Cbor,
    fidelity: Fidelity::Conditional("sets become arrays, keys that are not strings become strings"),
};

pub static BPLIST_TO_CBOR: HubPair = HubPair {
    name: "bplist-to-cbor",
    from: &formats::BPLIST,
    to: &formats::CBOR,
    read: HubFormat::Bplist,
    write: HubFormat::Cbor,
    fidelity: Fidelity::Conditional("sets become arrays, keys that are not strings become strings"),
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pair is named for its two formats, and only those from JSON
    /// that lose nothing declare themselves lossless.
    #[test]
    fn pairs_declare_their_contracts() {
        let pairs: [&HubPair; 34] = [
            &PLIST_TO_JSON,
            &BPLIST_TO_JSON,
            &JSON_TO_PLIST,
            &JSON_TO_BPLIST,
            &PLIST_TO_BPLIST,
            &BPLIST_TO_PLIST,
            &MSGPACK_TO_PLIST,
            &MSGPACK_TO_BPLIST,
            &PLIST_TO_MSGPACK,
            &BPLIST_TO_MSGPACK,
            &CBOR_TO_PLIST,
            &CBOR_TO_BPLIST,
            &PLIST_TO_CBOR,
            &BPLIST_TO_CBOR,
            &CBOR_TO_JSON,
            &JSON_TO_CBOR,
            &CBOR_TO_MSGPACK,
            &MSGPACK_TO_CBOR,
            &MSGPACK_TO_JSON,
            &JSON_TO_MSGPACK,
            &INI_TO_JSON,
            &JSON_TO_INI,
            &TOML_TO_JSON,
            &JSON_TO_TOML,
            &YAML_TO_JSON,
            &JSON_TO_YAML,
            &XML_TO_JSON,
            &JSON_TO_XML,
            &TOML_TO_YAML,
            &YAML_TO_TOML,
            &TOML_TO_XML,
            &XML_TO_TOML,
            &YAML_TO_XML,
            &XML_TO_YAML,
        ];
        for pair in pairs {
            let entry = pair.entry();
            assert_eq!(entry.name, format!("{}-to-{}", entry.from.id, entry.to.id));
            assert!(matches!(entry.fidelity, Fidelity::Conditional(_)));
        }
    }
}
