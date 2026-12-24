//! The format families a build can leave out, one Cargo feature each, and
//! which of them this build has. A build that names no family has all of
//! them; one that names some (`--features images,data`) has only those,
//! and says "not in this build" for the formats of the rest.
//!
//! A converter is in a build when the families of both its formats are
//! (`src/registry.rs`), and a module when a converter in the build needs
//! it (`src/io/mod.rs`, `src/converters/mod.rs`). The planner knows
//! nothing of families: what is not in the registry has no path.
//!
//! One format is in two: FLAC is `audio`'s, and `media` carries it
//! (`Family::carries`). The pairs that decode or encode it come with
//! `audio`, the ones that copy its frames with `media`.

use crate::format::Format;
use crate::format::formats;

/// A family: the formats it brings and whether this build has it.
pub struct Family {
    /// The Cargo feature that brings it (`images`).
    pub name: &'static str,
    pub formats: &'static [&'static Format],
    /// Formats of another family this one converts too, without that
    /// family's code: `media` copies a FLAC file's frames into and out
    /// of its containers, and has no FLAC codec. Such a format is in a
    /// build that has either family, with the pairs of the ones it has.
    pub carries: &'static [&'static Format],
    pub present: bool,
}

/// Every family of the full product, in the order `Cargo.toml` lists them.
pub static FAMILIES: [Family; 15] = [
    Family {
        name: "data",
        formats: &[
            &formats::CSV,
            &formats::TSV,
            &formats::JSON,
            &formats::JSONL,
            &formats::YAML,
            &formats::TOML,
            &formats::XML,
            &formats::INI,
            &formats::MSGPACK,
            &formats::CBOR,
            &formats::PLIST,
            &formats::BPLIST,
        ],
        carries: &[],
        present: cfg!(any(feature = "data", not(feature = "trimmed"))),
    },
    // Data formats fewer pages want, apart from `data` for the size of its
    // bundle: they are read into rows and JSON (it turns `data` on).
    Family {
        name: "data-extra",
        formats: &[
            &formats::SQLITE,
            &formats::NPY,
            &formats::NPZ,
            &formats::VCF,
            &formats::ICS,
        ],
        carries: &[],
        present: cfg!(any(feature = "data-extra", not(feature = "trimmed"))),
    },
    Family {
        name: "spreadsheets",
        formats: &[&formats::XLSX, &formats::ODS],
        carries: &[],
        present: cfg!(any(feature = "spreadsheets", not(feature = "trimmed"))),
    },
    Family {
        name: "documents",
        formats: &[
            &formats::MARKDOWN,
            &formats::MARKDOWN_JSON,
            &formats::HTML,
            &formats::TEXT,
            &formats::DOCX,
            &formats::ODT,
            &formats::RTF,
            &formats::EPUB,
        ],
        carries: &[],
        present: cfg!(any(feature = "documents", not(feature = "trimmed"))),
    },
    Family {
        name: "pdf",
        formats: &[&formats::PDF],
        carries: &[],
        present: cfg!(any(feature = "pdf", not(feature = "trimmed"))),
    },
    // Pages drawn as pictures: no format of its own, but what `pdf` reads
    // turned into what `images` writes (it turns both on).
    Family {
        name: "pdf-render",
        formats: &[],
        carries: &[],
        present: cfg!(any(feature = "pdf-render", not(feature = "trimmed"))),
    },
    Family {
        name: "iwork",
        formats: &[&formats::PAGES, &formats::PAGES_JSON, &formats::NUMBERS],
        carries: &[],
        present: cfg!(any(feature = "iwork", not(feature = "trimmed"))),
    },
    Family {
        name: "images",
        formats: &[
            &formats::PNG,
            &formats::GIF,
            &formats::JPEG,
            &formats::WEBP,
            &formats::BMP,
            &formats::TGA,
            &formats::QOI,
            &formats::PBM,
            &formats::PGM,
            &formats::PPM,
            &formats::PAM,
            &formats::ICO,
            &formats::CUR,
            &formats::TIFF,
        ],
        carries: &[],
        present: cfg!(any(feature = "images", not(feature = "trimmed"))),
    },
    Family {
        name: "heic",
        formats: &[&formats::HEIC],
        carries: &[],
        present: cfg!(any(feature = "heic", not(feature = "trimmed"))),
    },
    Family {
        name: "svg",
        formats: &[&formats::SVG],
        carries: &[],
        present: cfg!(any(feature = "svg", not(feature = "trimmed"))),
    },
    // Animations read and written by frames. The images family reads a GIF,
    // a WebP and a PNG with frames as the first of them.
    Family {
        name: "animation",
        formats: &[&formats::APNG],
        carries: &[],
        present: cfg!(any(feature = "animation", not(feature = "trimmed"))),
    },
    Family {
        name: "audio",
        formats: &[
            &formats::WAV,
            &formats::AIFF,
            &formats::FLAC,
            &formats::MP3,
            &formats::AAC,
        ],
        carries: &[],
        present: cfg!(any(feature = "audio", not(feature = "trimmed"))),
    },
    // Apart so that a build can leave it out: `io::wma` rests on constants
    // taken from FFmpeg's header, under the LGPL (NOTICE). It turns `audio`
    // and `media` on.
    Family {
        name: "wma",
        formats: &[&formats::WMA],
        carries: &[],
        present: cfg!(any(feature = "wma", not(feature = "trimmed"))),
    },
    // The containers, copied stream for stream and never decoded. A FLAC
    // file is `audio`'s, which has its codec; this family carries its
    // frames as they are to and from Ogg, Matroska and MP4.
    Family {
        name: "media",
        formats: &[
            &formats::MP4,
            &formats::MOV,
            &formats::M4A,
            &formats::THREE_GP,
            &formats::MKV,
            &formats::WEBM,
            &formats::OGG,
            &formats::OPUS,
            &formats::MPEGTS,
            &formats::SRT,
            &formats::VTT,
            &formats::ASS,
        ],
        carries: &[&formats::FLAC],
        present: cfg!(any(feature = "media", not(feature = "trimmed"))),
    },
    Family {
        name: "game",
        formats: &[&formats::Z64, &formats::V64, &formats::N64],
        carries: &[],
        present: cfg!(any(feature = "game", not(feature = "trimmed"))),
    },
];

/// Whether this build leaves any family out.
pub const TRIMMED: bool = cfg!(feature = "trimmed");

/// Whether a family this build has converts `format`: its own, or one
/// that carries it.
pub fn in_a_family_present(format: &Format) -> bool {
    FAMILIES.iter().any(|family| {
        family.present
            && family
                .formats
                .iter()
                .chain(family.carries)
                .any(|member| member.id == format.id)
    })
}

/// The family a format belongs to.
pub fn family_of(format: &Format) -> Option<&'static Family> {
    FAMILIES
        .iter()
        .find(|family| family.formats.iter().any(|member| member.id == format.id))
}

/// What this build has, for a message: `the images and heic families`.
pub fn this_build() -> String {
    let names: Vec<&str> = FAMILIES
        .iter()
        .filter(|family| family.present)
        .map(|family| family.name)
        .collect();
    match names.as_slice() {
        [] => "no family".to_string(),
        [one] => format!("the {one} family"),
        [first @ .., last] => format!("the {} and {last} families", first.join(", ")),
    }
}

/// A format of the full product this build does not convert, named by its
/// id or, with `by_extension`, by one of its extensions (ASCII case
/// ignored): its family is left out, or every format it converts to or
/// from is.
pub fn not_in_build(name: &str, by_extension: bool) -> Option<&'static Format> {
    let lowered = name.to_ascii_lowercase();
    let present = crate::registry::all_formats();
    FAMILIES
        .iter()
        .flat_map(|family| family.formats.iter().copied())
        .filter(|format| !present.contains(format))
        .find(|format| {
            if by_extension {
                format.extensions.contains(&lowered.as_str())
            } else {
                format.id == lowered
            }
        })
}

/// What a build says of a format it does not convert: that it is not in
/// this build, and which family brings it.
pub fn not_in_build_message(format: &Format) -> String {
    let built = this_build();
    match family_of(format) {
        Some(family) if family.present => format!(
            "'{}' ({}) is not in this build: it converts only to and from formats of families this build leaves out (it has {built})",
            format.id, format.display_name
        ),
        Some(family) => format!(
            "'{}' ({}) is not in this build: it comes with the {} family, and this build has {built}",
            format.id, format.display_name, family.name
        ),
        None => format!("'{}' is not in this build", format.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every format of the full product is in one family, every format a
    /// family carries is another's, and every format the build converts
    /// is in a family it has (or one that carries it).
    #[test]
    fn every_format_is_in_one_family() {
        let mut seen: Vec<&str> = Vec::new();
        for family in &FAMILIES {
            for format in family.formats {
                assert!(!seen.contains(&format.id), "{} twice", format.id);
                seen.push(format.id);
            }
        }
        for family in &FAMILIES {
            for format in family.carries {
                assert!(seen.contains(&format.id), "{} is in no family", format.id);
                let own = family.formats.iter().any(|member| member.id == format.id);
                assert!(!own, "{} is {}'s own", format.id, family.name);
            }
        }
        for format in crate::registry::all_formats() {
            assert!(seen.contains(&format.id), "{} is in no family", format.id);
            assert!(
                in_a_family_present(format),
                "{} converts in a build without its family",
                format.id
            );
        }
    }

    /// The full build converts every format of every family.
    #[cfg(not(feature = "trimmed"))]
    #[test]
    fn the_full_build_has_every_format() {
        let present = crate::registry::all_formats();
        for family in &FAMILIES {
            assert!(family.present, "{}", family.name);
            for format in family.formats {
                assert!(present.contains(format), "{} is not converted", format.id);
                assert!(not_in_build(format.id, false).is_none());
            }
        }
    }

    /// A trimmed build converts no format of a family it leaves out, and
    /// says so of every format it does not convert.
    #[cfg(feature = "trimmed")]
    #[test]
    fn a_trimmed_build_names_what_it_leaves_out() {
        let present = crate::registry::all_formats();
        for family in &FAMILIES {
            for format in family.formats {
                if !in_a_family_present(format) {
                    assert!(!present.contains(format), "{} is converted", format.id);
                }
                let absent = not_in_build(format.id, false).is_some();
                assert_eq!(absent, !present.contains(format), "{}", format.id);
                if absent {
                    let message = not_in_build_message(format);
                    assert!(message.contains("is not in this build"), "{message}");
                    assert!(message.contains(&this_build()), "{message}");
                }
            }
        }
    }
}
