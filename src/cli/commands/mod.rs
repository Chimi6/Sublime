//! One module per command.

pub mod batch;
pub mod check;
pub mod convert;
pub mod formats;
pub mod inspect;
pub mod merge;
pub mod paths;

/// The options a conversion runs with, from its flags; `file` is a
/// single input file.
pub(crate) fn convert_options(
    args: &crate::cli::args::ConvertArgs,
    file: Option<std::path::PathBuf>,
) -> Result<crate::converter::ConvertOptions, crate::cli::CliError> {
    Ok(crate::converter::ConvertOptions {
        strict: args.strict,
        sheet: args.sheet.clone(),
        quality: args.quality,
        bitrate: args.bitrate,
        effort: args.effort,
        dither: args.dither,
        delimiter: args.delimiter,
        base: file
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf),
        file,
        page: args.page,
        pages: args.drawn.pages.clone(),
        dpi: args.drawn.dpi.map(|dpi| dpi.0),
        font: font_option(args.font.as_deref())?,
        fonts: Vec::new(),
        resize: (*args.resize).clone(),
        trace: args.trace.clone(),
        copy: with_subtitles(&args.copy)?,
        adts_tags: args.adts_tags,
        images: args.images,
    })
}

/// The options given on the command line that a conversion might honour.
fn given_settings(args: &crate::cli::args::ConvertArgs) -> Vec<crate::format::Setting> {
    use crate::format::Setting;
    let mut given = Vec::new();
    if args.quality.is_some() {
        given.push(Setting::Quality { default: 0 });
    }
    if args.effort.is_some() {
        given.push(Setting::Effort);
    }
    if args.dither.is_some() {
        given.push(Setting::Dither);
    }
    if args.bitrate.is_some() {
        given.push(Setting::Bitrate);
    }
    if args.sheet.is_some() {
        given.push(Setting::Sheet);
    }
    if args.page.is_some() {
        given.push(Setting::Page);
    }
    if args.drawn.pages.is_some() {
        given.push(Setting::Pages);
    }
    if args.drawn.dpi.is_some() {
        given.push(Setting::Dpi);
    }
    if args.font.is_some() {
        given.push(Setting::Font);
    }
    if args.delimiter.is_some() {
        given.push(Setting::Delimiter);
    }
    let resize = &args.resize;
    let resizing = [
        (resize.width.is_some(), Setting::Width),
        (resize.height.is_some(), Setting::Height),
        (resize.fit.is_some(), Setting::Fit),
        (resize.scale.is_some(), Setting::Scale),
        (resize.sizes.is_some(), Setting::Sizes),
    ];
    for (is_given, setting) in resizing {
        if is_given {
            given.push(setting);
        }
    }
    given.extend(copy_settings(&args.copy));
    given.extend(args.trace.given());
    if args.adts_tags {
        given.push(Setting::AdtsTags);
    }
    if args.images.is_some() {
        given.push(Setting::Images);
    }
    given
}

/// The stream-copy options given, as settings.
pub(crate) fn copy_settings(
    copy: &crate::media::options::CopyOptions,
) -> Vec<crate::format::Setting> {
    use crate::format::Setting;
    let given = [
        (copy.no_audio, Setting::NoAudio),
        (copy.no_video, Setting::NoVideo),
        (copy.no_subtitles, Setting::NoSubtitles),
        (copy.audio_track.is_some(), Setting::AudioTrack),
        (copy.subtitle_track.is_some(), Setting::SubtitleTrack),
        (!copy.subtitles.is_empty(), Setting::Subtitles),
        (copy.strip_metadata, Setting::StripMetadata),
        (copy.rotate.is_some(), Setting::Rotate),
        (copy.start.is_some(), Setting::Start),
        (copy.end.is_some(), Setting::End),
        (copy.layout.is_some(), Setting::Layout),
        (copy.drop_unsupported, Setting::DropUnsupported),
        (copy.codec.is_some(), Setting::Codec),
    ];
    given
        .into_iter()
        .filter(|(is_given, _)| *is_given)
        .map(|(_, setting)| setting)
        .collect()
}

/// Each option given that nothing being converted honours (`honoured`,
/// what every hop of every plan reads or writes): a warning, or under
/// `--strict` a usage error before anything is written. `what` names the
/// conversion (`png -> csv`).
pub(crate) fn check_unused_options(
    args: &crate::cli::args::ConvertArgs,
    honoured: &[crate::format::Setting],
    what: &str,
    renderer: &mut dyn crate::event::Sink,
) -> Result<(), crate::cli::CliError> {
    for setting in given_settings(args) {
        if honoured.iter().any(|other| other.same(&setting)) {
            continue;
        }
        let message = format!("{} has no effect on {what}", setting.flag());
        if args.strict {
            return Err(crate::cli::CliError::Usage(format!("{message} (--strict)")));
        }
        renderer.emit(&crate::event::Event::Warning { message });
    }
    Ok(())
}

/// The most bytes read of a `--subtitles` file.
const SUBTITLE_BYTES: u64 = crate::limits::SUBTITLES_HELD;

/// The stream-copy options, with the `--subtitles` files read.
fn with_subtitles(
    copy: &crate::media::options::CopyOptions,
) -> Result<crate::media::options::CopyOptions, crate::cli::CliError> {
    use std::io::Read;
    let mut copy = copy.clone();
    for file in &mut copy.subtitles {
        std::fs::File::open(&file.file)
            .and_then(|opened| opened.take(SUBTITLE_BYTES).read_to_end(&mut file.bytes))
            .map_err(|error| crate::cli::CliError::Io {
                action: format!("reading the subtitles {}", file.file),
                error,
            })?;
    }
    Ok(copy)
}

/// The `--font` file, read once for every conversion that sets text.
pub(crate) fn font_option(
    path: Option<&str>,
) -> Result<Option<std::sync::Arc<Vec<u8>>>, crate::cli::CliError> {
    let Some(path) = path else {
        return Ok(None);
    };
    std::fs::read(path)
        .map(|bytes| Some(std::sync::Arc::new(bytes)))
        .map_err(|error| crate::cli::CliError::Io {
            action: format!("reading the font {path}"),
            error,
        })
}

/// An input: a file, or an iWork document saved as a package folder
/// (`Budget.numbers/Index/...`), zipped in memory into the single-file
/// form the readers take.
pub(crate) enum InputSource {
    File(std::fs::File),
    Package(std::io::Cursor<Vec<u8>>),
}

impl std::io::Read for InputSource {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            InputSource::File(file) => file.read(buffer),
            InputSource::Package(bytes) => bytes.read(buffer),
        }
    }

    /// Forwarded so a file sizes the buffer from its length instead of
    /// growing it by doubling (a whole HEIC is read this way).
    fn read_to_end(&mut self, buffer: &mut Vec<u8>) -> std::io::Result<usize> {
        match self {
            InputSource::File(file) => file.read_to_end(buffer),
            InputSource::Package(bytes) => bytes.read_to_end(buffer),
        }
    }
}

impl crate::converter::RewindableRead for InputSource {
    fn rewind(&mut self) -> std::io::Result<()> {
        match self {
            InputSource::File(file) => crate::converter::RewindableRead::rewind(file),
            InputSource::Package(bytes) => crate::converter::RewindableRead::rewind(bytes),
        }
    }

    fn seek_to(&mut self, position: u64) -> std::io::Result<()> {
        match self {
            InputSource::File(file) => file.seek_to(position),
            InputSource::Package(bytes) => bytes.seek_to(position),
        }
    }

    fn length(&self) -> Option<u64> {
        match self {
            InputSource::File(file) => crate::converter::RewindableRead::length(file),
            InputSource::Package(bytes) => crate::converter::RewindableRead::length(bytes),
        }
    }
}

/// Opens `path`: a package folder is zipped, anything else opened.
pub(crate) fn open_input(path: &std::path::Path) -> std::io::Result<InputSource> {
    if is_package_folder(path) {
        return zip_folder(path).map(|bytes| InputSource::Package(std::io::Cursor::new(bytes)));
    }
    std::fs::File::open(path).map(InputSource::File)
}

/// A Pages, Numbers, or Keynote document saved as a folder rather than a
/// file: one document, not a folder of inputs.
pub(crate) fn is_package_folder(path: &std::path::Path) -> bool {
    let iwork = path.extension().is_some_and(|extension| {
        ["pages", "numbers", "key"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    });
    iwork && path.is_dir() && (path.join("Index").is_dir() || path.join("Index.zip").is_file())
}

/// The folder's files as a stored ZIP, named relative to it.
fn zip_folder(root: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    crate::order::sort(&mut files);
    let mut zip = crate::io::zip::ZipWriter::new(Vec::new());
    for path in files {
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let name: Vec<String> = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        zip.add(&name.join("/"), &std::fs::read(&path)?)?;
    }
    zip.finish()
}

/// Merging images into a PDF in a build without the images or the pdf
/// family: it says so (`merge.rs` is the command).
#[cfg(not(any(all(feature = "images", feature = "pdf"), not(feature = "trimmed"))))]
pub mod merge {
    use crate::cli::args::ConvertArgs;
    use crate::cli::{CliError, ExitCode};
    use crate::event::Sink;

    pub fn run(_args: &ConvertArgs, _renderer: &mut dyn Sink) -> Result<ExitCode, CliError> {
        Err(CliError::Usage(
            "merging images into a PDF is not in this build: it needs the images and pdf families"
                .to_string(),
        ))
    }
}
