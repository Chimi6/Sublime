//! Which script a character belongs to, by its Unicode block: the name a
//! person (or a page choosing which font to fetch) knows it by. Used to
//! say what a document needed when no font had it.

/// The first and last code point of a run of blocks, and its script.
type Range = (u32, u32, &'static str);

/// Ranges in ascending order, so a character is found by binary search.
const RANGES: &[Range] = &[
    (0x0000, 0x024F, "Latin"),
    (0x0250, 0x02FF, "Phonetic"),
    (0x0300, 0x036F, "Combining marks"),
    (0x0370, 0x03FF, "Greek"),
    (0x0400, 0x052F, "Cyrillic"),
    (0x0530, 0x058F, "Armenian"),
    (0x0590, 0x05FF, "Hebrew"),
    (0x0600, 0x06FF, "Arabic"),
    (0x0700, 0x074F, "Syriac"),
    (0x0750, 0x077F, "Arabic"),
    (0x0780, 0x07BF, "Thaana"),
    (0x08A0, 0x08FF, "Arabic"),
    (0x0900, 0x097F, "Devanagari"),
    (0x0980, 0x09FF, "Bengali"),
    (0x0A00, 0x0A7F, "Gurmukhi"),
    (0x0A80, 0x0AFF, "Gujarati"),
    (0x0B00, 0x0B7F, "Oriya"),
    (0x0B80, 0x0BFF, "Tamil"),
    (0x0C00, 0x0C7F, "Telugu"),
    (0x0C80, 0x0CFF, "Kannada"),
    (0x0D00, 0x0D7F, "Malayalam"),
    (0x0D80, 0x0DFF, "Sinhala"),
    (0x0E00, 0x0E7F, "Thai"),
    (0x0E80, 0x0EFF, "Lao"),
    (0x0F00, 0x0FFF, "Tibetan"),
    (0x1000, 0x109F, "Myanmar"),
    (0x10A0, 0x10FF, "Georgian"),
    (0x1100, 0x11FF, "Hangul"),
    (0x1200, 0x139F, "Ethiopic"),
    (0x13A0, 0x13FF, "Cherokee"),
    (0x1400, 0x167F, "Canadian Aboriginal"),
    (0x1780, 0x17FF, "Khmer"),
    (0x1800, 0x18AF, "Mongolian"),
    (0x1C80, 0x1C8F, "Cyrillic"),
    (0x1D00, 0x1DBF, "Phonetic"),
    (0x1DC0, 0x1DFF, "Combining marks"),
    (0x1E00, 0x1EFF, "Latin"),
    (0x1F00, 0x1FFF, "Greek"),
    (0x2000, 0x206F, "Punctuation"),
    (0x2070, 0x209F, "Symbols"),
    (0x20A0, 0x20CF, "Currency"),
    (0x20D0, 0x20FF, "Combining marks"),
    (0x2100, 0x218F, "Symbols"),
    (0x2190, 0x21FF, "Arrows"),
    (0x2200, 0x22FF, "Math"),
    (0x2300, 0x24FF, "Symbols"),
    (0x2500, 0x259F, "Box drawing"),
    (0x25A0, 0x27BF, "Symbols"),
    (0x27C0, 0x27EF, "Math"),
    (0x27F0, 0x27FF, "Arrows"),
    (0x2800, 0x28FF, "Braille"),
    (0x2900, 0x297F, "Arrows"),
    (0x2980, 0x2AFF, "Math"),
    (0x2B00, 0x2BFF, "Symbols"),
    (0x2C60, 0x2C7F, "Latin"),
    (0x2D00, 0x2D2F, "Georgian"),
    (0x2D30, 0x2D7F, "Tifinagh"),
    (0x2D80, 0x2DDF, "Ethiopic"),
    (0x2DE0, 0x2DFF, "Cyrillic"),
    (0x2E00, 0x2E7F, "Punctuation"),
    (0x2E80, 0x2FDF, "Han"),
    (0x3000, 0x303F, "CJK punctuation"),
    (0x3040, 0x30FF, "Kana"),
    (0x3100, 0x312F, "Bopomofo"),
    (0x3130, 0x318F, "Hangul"),
    (0x31A0, 0x31BF, "Bopomofo"),
    (0x31C0, 0x31EF, "Han"),
    (0x31F0, 0x31FF, "Kana"),
    (0x3200, 0x33FF, "CJK punctuation"),
    (0x3400, 0x4DBF, "Han"),
    (0x4E00, 0x9FFF, "Han"),
    (0xA000, 0xA4CF, "Yi"),
    (0xA640, 0xA69F, "Cyrillic"),
    (0xA720, 0xA7FF, "Latin"),
    (0xA960, 0xA97F, "Hangul"),
    (0xAB30, 0xAB6F, "Latin"),
    (0xAC00, 0xD7FF, "Hangul"),
    (0xE000, 0xF8FF, "Private use"),
    (0xF900, 0xFAFF, "Han"),
    (0xFB00, 0xFB06, "Latin"),
    (0xFB13, 0xFB17, "Armenian"),
    (0xFB1D, 0xFB4F, "Hebrew"),
    (0xFB50, 0xFDFF, "Arabic"),
    (0xFE00, 0xFE0F, "Combining marks"),
    (0xFE10, 0xFE1F, "CJK punctuation"),
    (0xFE20, 0xFE2F, "Combining marks"),
    (0xFE30, 0xFE4F, "CJK punctuation"),
    (0xFE70, 0xFEFF, "Arabic"),
    (0xFF00, 0xFF60, "CJK punctuation"),
    (0xFF61, 0xFF9F, "Kana"),
    (0xFFA0, 0xFFDC, "Hangul"),
    (0xFFE0, 0xFFEF, "CJK punctuation"),
    (0x1B000, 0x1B16F, "Kana"),
    (0x1D400, 0x1D7FF, "Math"),
    (0x1F000, 0x1FAFF, "Emoji"),
    (0x20000, 0x323AF, "Han"),
];

/// The script `char` is written in (`Cyrillic`, `Han`, `Kana`, `Arabic`,
/// ...), or `Other` for a block not listed.
pub fn script(char: char) -> &'static str {
    let code = u32::from(char);
    let found = RANGES.binary_search_by(|(first, last, _)| {
        if code < *first {
            std::cmp::Ordering::Greater
        } else if code > *last {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Equal
        }
    });
    match found {
        Ok(index) => RANGES[index].2,
        Err(_) => "Other",
    }
}

/// Characters no font covers: how many, in which scripts, and the first
/// few of them, so a report can say what font the document wanted.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Uncovered {
    pub count: usize,
    /// Each script met and its characters, in the order first met.
    pub scripts: Vec<(&'static str, usize)>,
    /// The first distinct characters, up to `SAMPLE_CHARACTERS`.
    pub sample: String,
}

/// How many distinct characters an `Uncovered` keeps to show.
const SAMPLE_CHARACTERS: usize = 12;

impl Uncovered {
    pub fn add(&mut self, char: char) {
        self.count += 1;
        let name = script(char);
        match self.scripts.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => self.scripts.push((name, 1)),
        }
        if self.sample.chars().count() < SAMPLE_CHARACTERS && !self.sample.contains(char) {
            self.sample.push(char);
        }
    }

    /// Counts what another account has too.
    pub fn merge(&mut self, other: Uncovered) {
        for char in other.sample.chars() {
            self.add(char);
        }
        // The sample was counted as it was added: the rest without it.
        let sampled = other.sample.chars().count();
        self.count += other.count - sampled;
        for (name, count) in other.scripts {
            let in_sample = other
                .sample
                .chars()
                .filter(|char| script(*char) == name)
                .count();
            if let Some((_, known)) = self.scripts.iter_mut().find(|(known, _)| *known == name) {
                *known += count - in_sample;
            } else {
                self.scripts.push((name, count));
            }
        }
    }

    /// The scripts with the most characters first (ties as first met).
    pub fn ranked(&self) -> Vec<(&'static str, usize)> {
        let mut scripts = self.scripts.clone();
        crate::order::sort_by_key(&mut scripts, |(_, count)| std::cmp::Reverse(*count));
        scripts
    }

    /// The scripts and their counts, largest first, and the sample:
    /// `Cyrillic 6, Han 2, Kana 1 (Привет日本語)`.
    pub fn describe(&self) -> String {
        let listed: Vec<String> = self
            .ranked()
            .iter()
            .map(|(name, count)| format!("{name} {count}"))
            .collect();
        format!("{} ({})", listed.join(", "), self.sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_ascend_without_overlap() {
        for pair in RANGES.windows(2) {
            assert!(pair[0].0 <= pair[0].1, "{:?}", pair[0]);
            assert!(pair[0].1 < pair[1].0, "{:?} then {:?}", pair[0], pair[1]);
        }
    }

    #[test]
    fn characters_are_named_by_script() {
        for (char, name) in [
            ('é', "Latin"),
            ('П', "Cyrillic"),
            ('日', "Han"),
            ('の', "Kana"),
            ('カ', "Kana"),
            ('。', "CJK punctuation"),
            ('한', "Hangul"),
            ('ש', "Hebrew"),
            ('ع', "Arabic"),
            ('→', "Arrows"),
            ('✓', "Symbols"),
            ('😀', "Emoji"),
            ('𠀋', "Han"),
            ('\u{16A0}', "Other"),
            ('\u{10FFFF}', "Other"),
        ] {
            assert_eq!(script(char), name, "{char}");
        }
    }
}
