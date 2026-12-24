//! The CSS an SVG carries in `<style>` and `style` attributes: rules of
//! type, class, id, universal, and attribute-presence selectors, with
//! descendant and child combinators, `:first-child` and `:last-child`,
//! ordered by specificity and `!important`. `@media` rules apply when a
//! light screen would match, `@font-face` is kept for the text, and other
//! pseudo-classes and at-rules match nothing.

use std::collections::HashMap;
use std::rc::Rc;

use crate::limits::{Budget, LimitError};

#[derive(Debug, Clone, PartialEq)]
pub struct Declaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Compound {
    tag: Option<String>,
    ids: Vec<String>,
    classes: Vec<String>,
    attributes: Vec<(String, Option<String>)>,
    first_child: bool,
    last_child: bool,
    /// A part this reader cannot match (`:hover`, `::before`).
    unsupported: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Selector {
    /// The rightmost compound first, each with the combinator to its left.
    parts: Vec<(Compound, Option<Combinator>)>,
    specificity: Specificity,
}

/// Ids, then classes and attributes, then types.
type Specificity = (u32, u32, u32);

#[derive(Debug, Clone, PartialEq)]
struct Rule {
    selectors: Vec<Selector>,
    declarations: Vec<Rc<Declaration>>,
}

/// What a selector is matched against: an element and its ancestry.
pub trait Element {
    fn tag(&self) -> &str;
    fn attribute(&self, name: &str) -> Option<&str>;
    fn parent(&self) -> Option<Self>
    where
        Self: Sized;
    fn is_first_child(&self) -> bool;
    fn is_last_child(&self) -> bool;
}

/// A stylesheet: its rules, reached by what their selectors ask of the
/// element itself, so an element tries only the rules that could match.
#[derive(Debug, Default)]
pub struct Sheet {
    rules: Vec<Rule>,
    /// `(rule, selector)` by the id, class or tag the selector's last
    /// part names, and those that name none.
    by_id: HashMap<String, Vec<(usize, usize)>>,
    by_class: HashMap<String, Vec<(usize, usize)>>,
    by_tag: HashMap<String, Vec<(usize, usize)>>,
    others: Vec<(usize, usize)>,
    pub font_faces: Vec<Vec<Declaration>>,
    pub imports: bool,
}

impl Sheet {
    pub fn parse(text: &str) -> Sheet {
        let text = strip_comments(text);
        let mut sheet = Sheet::default();
        parse_block(&text, &mut sheet, 0);
        for (rule_index, rule) in sheet.rules.iter().enumerate() {
            for (selector_index, selector) in rule.selectors.iter().enumerate() {
                let place = (rule_index, selector_index);
                let Some((last, _)) = selector.parts.first() else {
                    continue;
                };
                if last.unsupported {
                    continue;
                }
                let bucket = if let Some(id) = last.ids.first() {
                    sheet.by_id.entry(id.clone()).or_default()
                } else if let Some(class) = last.classes.first() {
                    sheet.by_class.entry(class.clone()).or_default()
                } else if let Some(tag) = &last.tag {
                    sheet.by_tag.entry(tag.clone()).or_default()
                } else {
                    &mut sheet.others
                };
                bucket.push(place);
            }
        }
        sheet
    }

    /// The declarations that apply to `element`, the winning ones last
    /// (their importance aside). Each selector tried takes from `budget`.
    pub fn matching<E: Element + Clone>(
        &self,
        element: &E,
        budget: &mut Budget,
    ) -> Result<Vec<Rc<Declaration>>, LimitError> {
        let mut found: Vec<(Specificity, usize)> = Vec::new();
        let id_bucket = element.attribute("id").and_then(|id| self.by_id.get(id));
        let class_buckets = element
            .attribute("class")
            .unwrap_or("")
            .split_whitespace()
            .filter_map(|class| self.by_class.get(class));
        let buckets = id_bucket
            .into_iter()
            .chain(class_buckets)
            .chain(self.by_tag.get(element.tag()))
            .chain(std::iter::once(&self.others));
        for bucket in buckets {
            for &(rule, selector) in bucket {
                budget.take(1)?;
                let selector = &self.rules[rule].selectors[selector];
                if matches_from(&selector.parts, 0, element, budget)? == Match::Yes {
                    found.push((selector.specificity, rule));
                }
            }
        }
        // A rule several of whose selectors match counts once, with the
        // most specific: the later of its places overrides alike.
        crate::order::sort(&mut found);
        for (_, rule) in &found {
            budget.take(self.rules[*rule].declarations.len() as u64)?;
        }
        Ok(found
            .iter()
            .flat_map(|(_, rule)| self.rules[*rule].declarations.iter().cloned())
            .collect())
    }
}

/// The deepest `@media` in `@media` read.
const MAX_BLOCKS: usize = 8;

fn parse_block(text: &str, sheet: &mut Sheet, depth: usize) {
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        // What hides a sheet from readers that know no `<style>`.
        for marker in ["<!--", "-->"] {
            rest = rest.trim_start_matches(marker).trim_start();
        }
        if rest.is_empty() {
            break;
        }
        if rest.starts_with('@') {
            sheet.imports |= rest.starts_with("@import");
            // An at-rule ends at `;` or at its block.
            match at_rule_end(rest) {
                Some((semicolon, b';')) => rest = &rest[semicolon + 1..],
                Some((brace, _)) => {
                    let Some(end) = matching_brace(rest, brace) else {
                        break;
                    };
                    let inner = &rest[brace + 1..end];
                    let condition = rest[..brace].trim();
                    if condition == "@font-face" {
                        sheet.font_faces.push(parse_declarations(inner));
                    } else if let Some(media) = condition.strip_prefix("@media")
                        && applies(media)
                        && depth < MAX_BLOCKS
                    {
                        parse_block(inner, sheet, depth + 1);
                    }
                    rest = &rest[end + 1..];
                }
                None => break,
            }
            continue;
        }
        let Some(brace) = rest.find('{') else {
            break;
        };
        let Some(end) = matching_brace(rest, brace) else {
            break;
        };
        let selectors: Vec<Selector> = rest[..brace]
            .split(',')
            .filter_map(parse_selector)
            .collect();
        let declarations = parse_declarations(&rest[brace + 1..end]);
        if !selectors.is_empty() && !declarations.is_empty() {
            sheet.rules.push(Rule {
                selectors,
                declarations: declarations.into_iter().map(Rc::new).collect(),
            });
        }
        rest = &rest[end + 1..];
    }
}

/// Whether a `@media` condition holds for a picture on a light screen:
/// one that asks for print, a dark scheme, or its negation does not.
fn applies(condition: &str) -> bool {
    let condition = condition.to_ascii_lowercase();
    condition.split(',').any(|query| {
        let query = query.trim();
        let refused = query.contains("print") || query.contains("dark");
        if query.starts_with("not ") {
            refused
        } else {
            !refused
        }
    })
}

fn matching_brace(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (index, byte) in text.bytes().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `name: value; ...`, as in a rule's block or a `style` attribute.
pub fn parse_declarations(text: &str) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    let text = strip_comments(text);
    for part in split_outside_parentheses(&text, ';') {
        let Some((name, value)) = part.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let mut value = value.trim();
        let mut important = false;
        if let Some(index) = value.to_ascii_lowercase().rfind("!important") {
            important = true;
            value = value[..index].trim_end();
        }
        if name.is_empty() || value.is_empty() {
            continue;
        }
        declarations.push(Declaration {
            name,
            value: value.to_string(),
            important,
        });
    }
    declarations
}

/// Splits on `separator` except inside parentheses or quotes (a data URL
/// in `url(...)` holds semicolons).
fn split_outside_parentheses(text: &str, separator: char) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let text = rest?;
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        for (index, ch) in text.char_indices() {
            match (quote, ch) {
                (Some(open), close) if close == open => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(ch),
                (None, '(') => depth += 1,
                (None, ')') => depth -= 1,
                (None, other) if other == separator && depth <= 0 => {
                    rest = Some(&text[index + ch.len_utf8()..]);
                    return Some(&text[..index]);
                }
                _ => {}
            }
        }
        rest = None;
        Some(text)
    })
}

/// The first `;` or `{` outside parentheses and quotes, and which it is.
fn at_rule_end(text: &str) -> Option<(usize, u8)> {
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    for (index, byte) in text.bytes().enumerate() {
        match (quote, byte) {
            (Some(open), close) if close == open => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'(') => depth += 1,
            (None, b')') => depth -= 1,
            (None, b';' | b'{') if depth <= 0 => return Some((index, byte)),
            _ => {}
        }
    }
    None
}

/// Where the parenthesis open before `text` closes.
pub fn closing_parenthesis(text: &str) -> Option<usize> {
    let mut depth = 0i32;
    text.bytes().position(|byte| {
        match byte {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        depth < 0
    })
}

/// The words of a value, a function's parentheses keeping it one word.
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0i32;
    text.split(move |ch: char| {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        depth <= 0 && ch.is_ascii_whitespace()
    })
    .filter(|word| !word.is_empty())
}

/// A function's arguments split at its first comma.
pub fn split_arguments(text: &str) -> Option<(&str, &str)> {
    let first = split_outside_parentheses(text, ',').next()?;
    (first.len() < text.len()).then(|| (first, &text[first.len() + 1..]))
}

fn parse_selector(text: &str) -> Option<Selector> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut compounds: Vec<(Compound, Option<Combinator>)> = Vec::new();
    let mut pending: Option<Combinator> = None;
    let mut specificity = (0, 0, 0);
    let normalized = text.replace('>', " > ");
    for token in normalized.split_whitespace() {
        if token == ">" {
            pending = Some(Combinator::Child);
            continue;
        }
        let combinator = if compounds.is_empty() {
            None
        } else {
            Some(pending.take().unwrap_or(Combinator::Descendant))
        };
        pending = None;
        let compound = parse_compound(token, &mut specificity)?;
        compounds.push((compound, combinator));
    }
    // Stored right to left: each compound carries the combinator that
    // links it to the next one to its left.
    let mut parts = Vec::with_capacity(compounds.len());
    for index in (0..compounds.len()).rev() {
        let combinator = compounds[index].1;
        parts.push((compounds[index].0.clone(), combinator));
    }
    Some(Selector { parts, specificity })
}

fn parse_compound(token: &str, specificity: &mut (u32, u32, u32)) -> Option<Compound> {
    let mut compound = Compound::default();
    let bytes = token.as_bytes();
    let mut index = 0;
    let name_end = |from: usize| -> usize {
        let mut end = from;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric()
                || matches!(bytes[end], b'-' | b'_')
                || bytes[end] >= 0x80)
        {
            end += 1;
        }
        end
    };
    while index < bytes.len() {
        match bytes[index] {
            b'*' => index += 1,
            b'#' => {
                let end = name_end(index + 1);
                compound.ids.push(token[index + 1..end].to_string());
                specificity.0 += 1;
                index = end;
            }
            b'.' => {
                let end = name_end(index + 1);
                compound.classes.push(token[index + 1..end].to_string());
                specificity.1 += 1;
                index = end;
            }
            b'[' => {
                let close = token[index..].find(']')? + index;
                let inner = &token[index + 1..close];
                let attribute = match inner.split_once('=') {
                    Some((name, value)) if !name.ends_with(['~', '|', '^', '$', '*']) => (
                        name.trim().to_string(),
                        Some(value.trim().trim_matches(['"', '\'']).to_string()),
                    ),
                    Some(_) => {
                        compound.unsupported = true;
                        (String::new(), None)
                    }
                    None => (inner.trim().to_string(), None),
                };
                compound.attributes.push(attribute);
                specificity.1 += 1;
                index = close + 1;
            }
            b':' => {
                let start = index;
                index += 1;
                if bytes.get(index) == Some(&b':') {
                    index += 1;
                }
                let end = name_end(index);
                let pseudo = &token[start..end];
                if pseudo == ":first-child" {
                    compound.first_child = true;
                } else if pseudo == ":last-child" {
                    compound.last_child = true;
                } else {
                    compound.unsupported = true;
                }
                specificity.1 += 1;
                index = end;
                // Arguments, as in `:not(...)`, belong to an unsupported one.
                if bytes.get(index) == Some(&b'(') {
                    let close = token[index..].find(')')? + index;
                    compound.unsupported = true;
                    index = close + 1;
                }
            }
            _ => {
                let end = name_end(index);
                if end == index {
                    return None;
                }
                compound.tag = Some(token[index..end].to_string());
                specificity.2 += 1;
                index = end;
            }
        }
    }
    Some(compound)
}

/// What trying a selector's parts from an element told.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Match {
    Yes,
    /// Not from here; from an ancestor it might.
    NotHere,
    /// From no ancestor either, so none needs trying.
    Never,
}

/// Matches the parts from `index` leftward, starting at `element`. The
/// `Never` answer keeps the ancestors from being walked again for each
/// part, so the work is the depth times the parts, not its power.
fn matches_from<E: Element + Clone>(
    parts: &[(Compound, Option<Combinator>)],
    index: usize,
    element: &E,
    budget: &mut Budget,
) -> Result<Match, LimitError> {
    budget.take(1)?;
    let (compound, combinator) = &parts[index];
    if !compound_matches(compound, element) {
        return Ok(Match::NotHere);
    }
    let Some(combinator) = combinator else {
        return Ok(Match::Yes);
    };
    let mut ancestor = element.parent();
    if *combinator == Combinator::Child {
        return match ancestor {
            Some(parent) => matches_from(parts, index + 1, &parent, budget),
            None => Ok(Match::Never),
        };
    }
    while let Some(current) = ancestor {
        let told = matches_from(parts, index + 1, &current, budget)?;
        if told != Match::NotHere {
            return Ok(told);
        }
        ancestor = current.parent();
    }
    Ok(Match::Never)
}

fn compound_matches<E: Element>(compound: &Compound, element: &E) -> bool {
    if compound.unsupported {
        return false;
    }
    if let Some(tag) = &compound.tag
        && tag != element.tag()
    {
        return false;
    }
    if compound
        .ids
        .iter()
        .any(|id| element.attribute("id") != Some(id.as_str()))
    {
        return false;
    }
    let has_class = |class: &String| {
        element
            .attribute("class")
            .is_some_and(|classes| classes.split_whitespace().any(|own| own == class))
    };
    if !compound.classes.iter().all(has_class) {
        return false;
    }
    for (name, value) in &compound.attributes {
        match (element.attribute(name), value) {
            (None, _) => return false,
            (Some(actual), Some(expected)) if actual != expected => return false,
            _ => {}
        }
    }
    if compound.first_child && !element.is_first_child() {
        return false;
    }
    !compound.last_child || element.is_last_child()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An element and its ancestors: tag, id, and class of each.
    #[derive(Clone)]
    struct Fake {
        chain: Vec<(&'static str, &'static str, &'static str)>,
    }

    impl Element for Fake {
        fn tag(&self) -> &str {
            self.chain[0].0
        }
        fn attribute(&self, name: &str) -> Option<&str> {
            let value = match name {
                "id" => self.chain[0].1,
                "class" => self.chain[0].2,
                _ => "",
            };
            Some(value).filter(|value| !value.is_empty())
        }
        fn parent(&self) -> Option<Self> {
            (self.chain.len() > 1).then(|| Fake {
                chain: self.chain[1..].to_vec(),
            })
        }
        fn is_first_child(&self) -> bool {
            true
        }
        fn is_last_child(&self) -> bool {
            false
        }
    }

    fn values(sheet: &str, element: &Fake) -> Vec<String> {
        Sheet::parse(sheet)
            .matching(element, &mut Budget::new(1_000_000))
            .expect("within the budget")
            .iter()
            .map(|declaration| declaration.value.clone())
            .collect()
    }

    #[test]
    fn reads_rules_and_skips_comments_and_at_rules() {
        let sheet = Sheet::parse(
            "/* x */ @import url(a;b.css); .cls-1{fill:#f00;stroke:none} @font-face{src:x} @media screen{ #a > path{opacity:.5 !important} } @media print{a{b:c}} @media (prefers-color-scheme: dark){a{b:c}}",
        );
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].declarations[0].name, "fill");
        assert!(sheet.rules[1].declarations[0].important);
        assert!(sheet.imports);
        assert_eq!(sheet.font_faces.len(), 1);
    }

    #[test]
    fn matches_with_combinators() {
        let element = Fake {
            chain: vec![("path", "", "a b"), ("g", "group", ""), ("svg", "", "")],
        };
        let matches = |text: &str| !values(&format!("{text}{{x:y}}"), &element).is_empty();
        assert!(matches(".a.b"));
        assert!(matches("path.a"));
        assert!(matches("#group > path"));
        assert!(matches("svg path"));
        assert!(!matches("svg > path"));
        assert!(!matches("rect"));
        assert!(!matches("path:hover"));
        assert!(!matches("path:last-child"));
        assert!(matches("*"));
    }

    #[test]
    fn the_more_specific_rule_wins_and_then_the_later() {
        let element = Fake {
            chain: vec![("path", "x", "a")],
        };
        let sheet = "#x{f:id} path{f:tag} .a{f:one} .a{f:two}";
        assert_eq!(values(sheet, &element), ["tag", "one", "two", "id"]);
    }

    #[test]
    fn a_selector_of_many_parts_does_not_multiply() {
        // Deep nesting under a long selector that fails at its left end.
        let element = Fake {
            chain: vec![("g", "", ""); 60],
        };
        let selector = format!("a {}", "g ".repeat(30));
        assert!(values(&format!("{selector}{{x:y}}"), &element).is_empty());
    }

    #[test]
    fn declarations_keep_data_urls_whole() {
        let declarations = parse_declarations("fill:url(data:image/png;base64,AAA=); stroke : red");
        assert_eq!(declarations.len(), 2);
        assert_eq!(declarations[0].value, "url(data:image/png;base64,AAA=)");
        assert_eq!(declarations[1].name, "stroke");
    }
}
