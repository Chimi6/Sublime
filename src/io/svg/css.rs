//! The CSS an SVG carries in `<style>` and `style` attributes: rules of
//! type, class, id, universal, and attribute-presence selectors, with
//! descendant and child combinators and `:first-child`, ordered by
//! specificity and `!important`. Other pseudo-classes, and at-rules other
//! than `@media` (whose rules apply as if it matched), match nothing.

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
    /// A part this reader cannot match (`:hover`, `::before`).
    unsupported: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    /// The rightmost compound first, each with the combinator to its left.
    parts: Vec<(Compound, Option<Combinator>)>,
    pub specificity: (u32, u32, u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

/// What a selector is matched against: an element and its ancestry.
pub trait Element {
    fn tag(&self) -> &str;
    fn id(&self) -> Option<&str>;
    fn has_class(&self, class: &str) -> bool;
    fn attribute(&self, name: &str) -> Option<&str>;
    fn parent(&self) -> Option<Self>
    where
        Self: Sized;
    fn is_first_child(&self) -> bool;
}

pub fn parse_stylesheet(text: &str) -> Vec<Rule> {
    let text = strip_comments(text);
    let mut rules = Vec::new();
    parse_block(&text, &mut rules);
    rules
}

fn parse_block(text: &str, rules: &mut Vec<Rule>) {
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if rest.starts_with('@') {
            // An at-rule ends at `;` or at its block.
            let semicolon = rest.find(';');
            let brace = rest.find('{');
            match (semicolon, brace) {
                (Some(semicolon), Some(brace)) if semicolon < brace => {
                    rest = &rest[semicolon + 1..];
                }
                (_, Some(brace)) => {
                    let Some(end) = matching_brace(rest, brace) else {
                        break;
                    };
                    if rest.starts_with("@media") {
                        parse_block(&rest[brace + 1..end], rules);
                    }
                    rest = &rest[end + 1..];
                }
                (Some(semicolon), None) => rest = &rest[semicolon + 1..],
                (None, None) => break,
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
            rules.push(Rule {
                selectors,
                declarations,
            });
        }
        rest = &rest[end + 1..];
    }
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
fn split_outside_parentheses(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0;
    for (index, ch) in text.char_indices() {
        match (quote, ch) {
            (Some(open), close) if close == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, other) if other == separator && depth <= 0 => {
                parts.push(&text[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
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

impl Selector {
    pub fn matches<E: Element + Clone>(&self, element: &E) -> bool {
        matches_from(&self.parts, 0, element)
    }
}

fn matches_from<E: Element + Clone>(
    parts: &[(Compound, Option<Combinator>)],
    index: usize,
    element: &E,
) -> bool {
    let (compound, combinator) = &parts[index];
    if !compound_matches(compound, element) {
        return false;
    }
    let Some(combinator) = combinator else {
        return true;
    };
    match combinator {
        Combinator::Child => element
            .parent()
            .is_some_and(|parent| matches_from(parts, index + 1, &parent)),
        Combinator::Descendant => {
            let mut ancestor = element.parent();
            while let Some(current) = ancestor {
                if matches_from(parts, index + 1, &current) {
                    return true;
                }
                ancestor = current.parent();
            }
            false
        }
    }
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
        .any(|id| element.id() != Some(id.as_str()))
    {
        return false;
    }
    if compound
        .classes
        .iter()
        .any(|class| !element.has_class(class))
    {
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
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct Fake {
        chain: Vec<(&'static str, &'static str, &'static str)>,
    }

    impl Element for Fake {
        fn tag(&self) -> &str {
            self.chain[0].0
        }
        fn id(&self) -> Option<&str> {
            Some(self.chain[0].1).filter(|id| !id.is_empty())
        }
        fn has_class(&self, class: &str) -> bool {
            self.chain[0].2.split_whitespace().any(|own| own == class)
        }
        fn attribute(&self, _name: &str) -> Option<&str> {
            None
        }
        fn parent(&self) -> Option<Self> {
            (self.chain.len() > 1).then(|| Fake {
                chain: self.chain[1..].to_vec(),
            })
        }
        fn is_first_child(&self) -> bool {
            true
        }
    }

    #[test]
    fn reads_rules_and_skips_comments_and_at_rules() {
        let rules = parse_stylesheet(
            "/* x */ @import url(a.css); .cls-1{fill:#f00;stroke:none} @font-face{src:x} @media screen{ #a > path{opacity:.5 !important} }",
        );
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].declarations[0].name, "fill");
        assert!(rules[1].declarations[0].important);
    }

    #[test]
    fn matches_with_combinators() {
        let element = Fake {
            chain: vec![("path", "", "a b"), ("g", "group", ""), ("svg", "", "")],
        };
        let matches =
            |text: &str| parse_selector(text).is_some_and(|selector| selector.matches(&element));
        assert!(matches(".a.b"));
        assert!(matches("path.a"));
        assert!(matches("#group > path"));
        assert!(matches("svg path"));
        assert!(!matches("svg > path"));
        assert!(!matches("rect"));
        assert!(!matches("path:hover"));
        assert!(matches("*"));
    }

    #[test]
    fn specificity_counts_ids_classes_and_types() {
        let selector = parse_selector("#a .b path").expect("parses");
        assert_eq!(selector.specificity, (1, 1, 1));
    }

    #[test]
    fn declarations_keep_data_urls_whole() {
        let declarations = parse_declarations("fill:url(data:image/png;base64,AAA=); stroke : red");
        assert_eq!(declarations.len(), 2);
        assert_eq!(declarations[0].value, "url(data:image/png;base64,AAA=)");
        assert_eq!(declarations[1].name, "stroke");
    }
}
