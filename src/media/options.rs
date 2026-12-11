//! What a stream copy may be asked to do on the way, whatever the
//! containers: leave tracks out, remove tags, turn the picture, cut a
//! stretch, and choose where the index goes. One struct for every
//! container's converters, so a flag means the same for each.

/// Where a written file's index goes, for containers that have the
/// choice (`--layout`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Layout {
    /// Before the media: the file plays while it is still arriving.
    #[default]
    FastStart,
    /// After the media.
    End,
    /// In pieces through the file, each with its own index.
    Fragmented,
}

impl Layout {
    pub const ALL: [Layout; 3] = [Layout::FastStart, Layout::End, Layout::Fragmented];

    pub fn name(&self) -> &'static str {
        match self {
            Layout::FastStart => "faststart",
            Layout::End => "end",
            Layout::Fragmented => "fragmented",
        }
    }

    pub fn parse(text: &str) -> Option<Layout> {
        Layout::ALL.into_iter().find(|layout| layout.name() == text)
    }
}

/// The options of a stream copy. Times are microseconds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CopyOptions {
    pub no_audio: bool,
    pub no_video: bool,
    /// The one audio track to keep, counted from 1.
    pub audio_track: Option<u32>,
    pub strip_metadata: bool,
    /// Degrees clockwise: 90, 180 or 270.
    pub rotate: Option<u16>,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub layout: Option<Layout>,
}

impl CopyOptions {
    /// Whether any option is given.
    pub fn is_set(&self) -> bool {
        *self != CopyOptions::default()
    }

    /// Why the options cannot all be honoured, when they cannot.
    pub fn conflict(&self) -> Option<&'static str> {
        if let (Some(start), Some(end)) = (self.start, self.end)
            && end <= start
        {
            return Some("--end must be later than --start");
        }
        None
    }
}

/// A time as `--start` and `--end` take it: seconds (`90`, `12.5`) or
/// `[hours:]minutes:seconds` (`1:30`, `0:01:30.5`), as microseconds.
pub fn parse_time(text: &str) -> Option<u64> {
    let mut seconds = 0f64;
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        let plain = !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (last && byte == b'.'));
        if !plain {
            return None;
        }
        let value: f64 = part.parse().ok()?;
        // Minutes and seconds after a larger unit stay under sixty.
        if index > 0 && value >= 60.0 {
            return None;
        }
        seconds = seconds * 60.0 + value;
    }
    let micros = seconds * 1e6;
    (micros.is_finite() && micros < 1e17).then_some(micros.round() as u64)
}

/// A turn as `--rotate` takes it: 90, 180 or 270 (and 0, no turn).
pub fn parse_rotate(text: &str) -> Option<u16> {
    match text {
        "0" => Some(0),
        "90" => Some(90),
        "180" => Some(180),
        "270" => Some(270),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_parse_as_seconds_or_clock() {
        assert_eq!(parse_time("90"), Some(90_000_000));
        assert_eq!(parse_time("12.5"), Some(12_500_000));
        assert_eq!(parse_time("1:30"), Some(90_000_000));
        assert_eq!(parse_time("0:01:30.5"), Some(90_500_000));
        assert_eq!(parse_time("2:00:00"), Some(7_200_000_000));
        for bad in ["", "-1", "1:", "a", "1:2:3:4", "1e9", "1:75:00", "1.5:00"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn layouts_and_turns_parse() {
        assert_eq!(Layout::parse("end"), Some(Layout::End));
        assert_eq!(Layout::parse("moov"), None);
        assert_eq!(parse_rotate("270"), Some(270));
        assert_eq!(parse_rotate("45"), None);
        assert!(!CopyOptions::default().is_set());
    }
}
