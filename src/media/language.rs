//! Languages as containers name them: MP4's media header and Matroska's
//! older element have room for a three-letter code (ISO 639-2) and no
//! more, where a page or a file name gives a two-letter one or a tag
//! (`pt-BR`).

/// Two-letter codes, each with its three-letter one (the terminology
/// code, which MP4 asks for).
const CODES: &str = "af afr am amh ar ara az aze be bel bg bul bn ben bs bos ca cat cs ces cy cym da dan de deu el ell en eng eo epo es spa et est eu eus fa fas fi fin fr fra ga gle gl glg gu guj he heb hi hin hr hrv hu hun hy hye id ind is isl it ita ja jpn ka kat kk kaz km khm kn kan ko kor ku kur ky kir la lat lb ltz lo lao lt lit lv lav mk mkd ml mal mn mon mr mar ms msa mt mlt my mya nb nob ne nep nl nld nn nno no nor pa pan pl pol ps pus pt por ro ron ru rus si sin sk slk sl slv so som sq sqi sr srp sv swe sw swa ta tam te tel tg tgk th tha tk tuk tl tgl tr tur uk ukr ur urd uz uzb vi vie zh zho zu zul";

/// The three-letter code of `language` (`en`, `en-GB`, `eng`), when it
/// has one.
pub fn three_letters(language: &str) -> Option<&str> {
    let first = language.split(['-', '_']).next().unwrap_or("");
    let letters = first.bytes().all(|byte| byte.is_ascii_lowercase());
    match (first.len(), letters) {
        (3, true) => Some(first),
        (2, true) => {
            let mut words = CODES.split(' ');
            while let (Some(two), Some(three)) = (words.next(), words.next()) {
                if two == first {
                    return Some(three);
                }
            }
            None
        }
        _ => None,
    }
}

/// Whether three letters say all `language` does.
pub fn is_plain(language: &str) -> bool {
    !language.contains(['-', '_']) && three_letters(language).is_some()
}

/// A language as a caller or a file name gives it, in the form tracks
/// keep; `None` for what is no language tag.
pub fn tidy(language: &str) -> Option<String> {
    let sound = (2..=35).contains(&language.len())
        && language.split('-').all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
    let (first, rest) = language.split_once('-').unwrap_or((language, ""));
    if !sound
        || !(2..=3).contains(&first.len())
        || !first.bytes().all(|byte| byte.is_ascii_alphabetic())
    {
        return None;
    }
    let first = first.to_ascii_lowercase();
    Some(if rest.is_empty() {
        first
    } else {
        format!("{first}-{rest}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_have_three_letters() {
        assert_eq!(three_letters("en"), Some("eng"));
        assert_eq!(three_letters("pt-BR"), Some("por"));
        assert_eq!(three_letters("jpn"), Some("jpn"));
        assert_eq!(three_letters("xx"), None);
        assert_eq!(three_letters(""), None);
        assert_eq!(CODES.split(' ').count() % 2, 0);
        assert_eq!(tidy("EN").as_deref(), Some("en"));
        assert_eq!(tidy("zh-Hant").as_deref(), Some("zh-Hant"));
        for bad in ["", "e", "1080p", "final", "en--", "en\n"] {
            assert_eq!(tidy(bad), None, "{bad}");
        }
    }
}
