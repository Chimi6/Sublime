//! An SVG file as a tree of elements in document order, with each
//! element's style properties cascaded: presentation attributes, then the
//! stylesheet's rules by specificity, then the `style` attribute, then
//! `!important` rules. Names and values are borrowed from the file's text.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use super::css::{self, Declaration, Element, Sheet};
use crate::io::xml::{XmlEvent, XmlReader};
use crate::limits::{Budget, DRAW_ELEMENTS, LimitError, NESTING};

#[derive(Debug, Clone, Default)]
pub struct Node<'a> {
    /// The local name (`svg:path` is `path`); a name that is not SVG's
    /// keeps what makes it so, and nothing matches it.
    pub name: Cow<'a, str>,
    pub attributes: Vec<(Cow<'a, str>, Cow<'a, str>)>,
    /// Properties set by CSS (rules and the `style` attribute), which win
    /// over the attribute of the same name, the last over the earlier.
    pub styles: Vec<Rc<Declaration>>,
    pub children: Vec<usize>,
    pub parent: Option<usize>,
}

/// The name of a node that holds the text between two tags.
pub const TEXT_NODE: &str = "#text";

const TOO_MANY: &str = "the drawing has more than the 250,000 elements read";

impl Node<'_> {
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_ref())
    }

    /// A style property: CSS first, then the presentation attribute.
    pub fn property(&self, name: &str) -> Option<&str> {
        self.css_property(name)
            .or_else(|| self.attribute(name).map(str::trim))
    }

    /// A property CSS alone sets (`mix-blend-mode`, `isolation`): no
    /// presentation attribute of that name counts.
    pub fn css_property(&self, name: &str) -> Option<&str> {
        self.styles
            .iter()
            .rev()
            .find(|declaration| declaration.name == name)
            .map(|declaration| declaration.value.trim())
    }

    /// The `href` (SVG 2) or `xlink:href` (SVG 1.1) target.
    pub fn href(&self) -> Option<&str> {
        self.attribute("href")
            .or_else(|| self.attribute("xlink:href"))
    }

    /// A text node's text.
    pub fn text(&self) -> Option<&str> {
        (self.name == TEXT_NODE)
            .then(|| self.attributes.first())
            .flatten()
            .map(|(_, value)| value.as_ref())
    }
}

#[derive(Debug, Default)]
pub struct Document<'a> {
    pub nodes: Vec<Node<'a>>,
    pub ids: HashMap<String, usize>,
    pub root: usize,
    /// `@font-face` rules: their declarations.
    pub font_faces: Vec<Vec<Declaration>>,
    /// Whether the sheet asks for another by `@import`.
    pub imports: bool,
    /// What applying the stylesheets took, in selectors tried.
    pub cascade_work: u64,
}

/// The most work matching a stylesheet to the elements may take, in
/// selectors tried: a real file's sheet costs a few per element.
const CASCADE_WORK: u64 = 20_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentError(pub &'static str);

/// The longest value a custom property is put in place for.
const MAX_SUBSTITUTED: usize = 1024;

/// The most namespace prefixes one element's declarations are kept of.
const MAX_PREFIXES: usize = 64;

/// The namespace prefixes each open element declares.
type Scopes<'a> = Vec<Vec<(&'a str, Cow<'a, str>)>>;

impl<'a> Document<'a> {
    /// Reads `text`, whose entities are already expanded
    /// (`expand_entities`).
    pub fn parse(text: &'a str) -> Result<Document<'a>, DocumentError> {
        let mut nodes: Vec<Node<'a>> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut scopes: Scopes<'a> = Vec::new();
        let mut root = None;
        // Whether the element open keeps its text: only text and sheets do.
        let mut in_text = 0usize;
        for event in XmlReader::new(text) {
            match event {
                XmlEvent::Start {
                    name,
                    attributes,
                    self_closing,
                } => {
                    // A second root is not part of the document.
                    if stack.is_empty() && root.is_some() {
                        break;
                    }
                    if stack.len() as u32 >= NESTING {
                        return Err(DocumentError(LimitError::TooDeep.message()));
                    }
                    if nodes.len() >= DRAW_ELEMENTS {
                        return Err(DocumentError(TOO_MANY));
                    }
                    let index = nodes.len();
                    let parent = stack.last().copied();
                    let mut declared = Vec::new();
                    for (key, value) in &attributes {
                        let prefix = match *key {
                            "xmlns" => "",
                            other => match other.strip_prefix("xmlns:") {
                                Some(prefix) => prefix,
                                None => continue,
                            },
                        };
                        if declared.len() < MAX_PREFIXES {
                            declared.push((prefix, value.clone()));
                        }
                    }
                    scopes.push(declared);
                    let name = resolve_name(name, &scopes);
                    let attributes = attributes
                        .into_iter()
                        .filter(|(key, _)| !key.starts_with("xmlns"))
                        .map(|(key, value)| (resolve_attribute(key, &scopes), value))
                        .collect();
                    if self_closing {
                        scopes.pop();
                    } else if in_text > 0 || matches!(name.as_ref(), "text" | "style") {
                        in_text += 1;
                    }
                    nodes.push(Node {
                        name,
                        attributes,
                        parent,
                        ..Node::default()
                    });
                    match parent {
                        Some(parent) => nodes[parent].children.push(index),
                        None => root = Some(index),
                    }
                    if !self_closing {
                        stack.push(index);
                    }
                }
                XmlEvent::End { .. } => {
                    stack.pop();
                    scopes.pop();
                    in_text = in_text.saturating_sub(1);
                }
                XmlEvent::Text(text) => {
                    if in_text > 0
                        && let Some(&parent) = stack.last()
                    {
                        let index = nodes.len();
                        nodes.push(Node {
                            name: Cow::Borrowed(TEXT_NODE),
                            attributes: vec![(Cow::Borrowed(""), text)],
                            parent: Some(parent),
                            ..Node::default()
                        });
                        nodes[parent].children.push(index);
                    }
                }
            }
        }
        let missing = DocumentError("not an SVG image: there is no <svg> root element");
        let root = root.ok_or(missing.clone())?;
        if nodes[root].name != "svg" {
            return Err(missing);
        }
        let mut ids = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            if let Some(id) = node.attribute("id") {
                ids.entry(id.to_string()).or_insert(index);
            }
        }
        let mut document = Document {
            nodes,
            ids,
            root,
            font_faces: Vec::new(),
            imports: false,
            cascade_work: 0,
        };
        document.cascade()?;
        Ok(document)
    }

    /// The element `url(#id)` or `#id` names.
    pub fn reference(&self, text: &str) -> Option<usize> {
        let text = text.trim();
        let inner = text
            .strip_prefix("url(")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or(text)
            .trim()
            .trim_matches(['"', '\'']);
        let id = inner.trim().strip_prefix('#')?;
        self.ids.get(id).copied()
    }

    /// An element's own text, its child elements' left out.
    fn own_text(&self, index: usize) -> String {
        self.nodes[index]
            .children
            .iter()
            .filter_map(|child| self.nodes[*child].text())
            .collect()
    }

    /// A value with `var(--name, fallback)` replaced by the property an
    /// ancestor sets or the fallback, and `light-dark(a, b)` by `a`.
    fn substitute(&self, index: usize, value: &str) -> String {
        let mut value = value.to_string();
        // Values within values: each round takes the innermost call.
        for _ in 0..8 {
            let Some((start, name)) = ["var(", "light-dark("]
                .iter()
                .filter_map(|name| Some((value.rfind(name)?, *name)))
                .max()
            else {
                break;
            };
            let inner = start + name.len();
            let Some(end) = css::closing_parenthesis(&value[inner..]) else {
                break;
            };
            let (first, second) = match css::split_arguments(&value[inner..inner + end]) {
                Some((first, second)) => (first.trim(), Some(second.trim())),
                None => (value[inner..inner + end].trim(), None),
            };
            let replacement = if name == "var(" {
                let mut ancestor = self.nodes[index].parent;
                let mut found = None;
                while let Some(at) = ancestor {
                    found = self.nodes[at].css_property(first);
                    if found.is_some() {
                        break;
                    }
                    ancestor = self.nodes[at].parent;
                }
                found.or(second).unwrap_or("").to_string()
            } else {
                first.to_string()
            };
            if replacement.len() > MAX_SUBSTITUTED {
                break;
            }
            value.replace_range(start..inner + end + 1, &replacement);
        }
        value
    }

    fn cascade(&mut self) -> Result<(), DocumentError> {
        let mut text = String::new();
        for (index, node) in self.nodes.iter().enumerate() {
            let is_css = node
                .attribute("type")
                .is_none_or(|kind| kind.is_empty() || kind.eq_ignore_ascii_case("text/css"));
            if node.name == "style" && is_css {
                text.push_str(&self.own_text(index));
                text.push('\n');
            }
        }
        let sheet = Sheet::parse(&text);
        let mut budget = Budget::new(CASCADE_WORK);
        for index in 0..self.nodes.len() {
            if self.nodes[index].name == TEXT_NODE {
                continue;
            }
            let element = ElementRef {
                document: self,
                index,
            };
            // Each declaration with its importance, specificity, and order.
            let matched = sheet
                .matching(&element, &mut budget)
                .map_err(|_| DocumentError("the stylesheet takes too long to apply"))?;
            let inline = self.nodes[index]
                .attribute("style")
                .map(css::parse_declarations)
                .unwrap_or_default();
            if matched.is_empty() && inline.is_empty() {
                continue;
            }
            let inline: Vec<Rc<Declaration>> = inline.into_iter().map(Rc::new).collect();
            let mut styles = Vec::with_capacity(matched.len() + inline.len());
            for important in [false, true] {
                let of_rank = |declaration: &&Rc<Declaration>| declaration.important == important;
                styles.extend(matched.iter().filter(of_rank).cloned());
                styles.extend(inline.iter().filter(of_rank).cloned());
            }
            for declaration in &mut styles {
                if declaration.value.contains("var(") || declaration.value.contains("light-dark(") {
                    let value = self.substitute(index, &declaration.value);
                    *declaration = Rc::new(Declaration {
                        name: declaration.name.clone(),
                        value,
                        important: declaration.important,
                    });
                }
            }
            self.nodes[index].styles = styles;
        }
        self.cascade_work = CASCADE_WORK - budget.left();
        self.font_faces = sheet.font_faces;
        self.imports = sheet.imports;
        Ok(())
    }
}

/// The deepest an entity's value may name another.
const ENTITY_NESTING: usize = 8;

/// The text with the doctype's internal subset removed and the general
/// entities it declares (`<!ENTITY name "value">`, as Illustrator wrote
/// them) put in place of their references; the text as it is when it
/// declares none. An error when they expand past what a file that size
/// could mean (a "billion laughs").
pub fn expand_entities(text: &str) -> Result<Cow<'_, str>, DocumentError> {
    let Some((body, entities)) = declared_entities(text) else {
        return Ok(Cow::Borrowed(text));
    };
    let limit = text.len().saturating_mul(4).saturating_add(1 << 20);
    let mut out = String::with_capacity(text.len());
    out.push_str(body.0);
    expand(body.1, &entities, 0, limit, &mut out)?;
    Ok(Cow::Owned(out))
}

/// Appends `text` with its references to `entities` replaced.
fn expand(
    text: &str,
    entities: &HashMap<&str, &str>,
    depth: usize,
    limit: usize,
    out: &mut String,
) -> Result<(), DocumentError> {
    const REFUSED: DocumentError = DocumentError("the file's entities expand without end");
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let named = after
            .bytes()
            .take(256)
            .position(|byte| byte == b';')
            .and_then(|end| Some((end, *entities.get(&after[..end])?)));
        match named {
            Some((end, value)) => {
                if depth == ENTITY_NESTING {
                    return Err(REFUSED);
                }
                expand(value, entities, depth + 1, limit, out)?;
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
        if out.len() > limit {
            return Err(REFUSED);
        }
    }
    out.push_str(rest);
    if out.len() > limit {
        return Err(REFUSED);
    }
    Ok(())
}

/// The text before and after the doctype.
type Around<'a> = (&'a str, &'a str);

/// What the doctype's internal subset declares; `None` with no subset or
/// no entity in it.
fn declared_entities(text: &str) -> Option<(Around<'_>, HashMap<&str, &str>)> {
    let doctype = text.find("<!DOCTYPE")?;
    let open = doctype + text[doctype..].find('[')?;
    // The subset must open before the doctype's first `>`.
    if text[doctype..open].contains('>') {
        return None;
    }
    let mut entities = HashMap::new();
    let mut rest = &text[open + 1..];
    let end = loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(']') {
            break after.find('>')? + 1 + (text.len() - after.len());
        }
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = &comment[comment.find("-->")? + 3..];
            continue;
        }
        if let Some(declaration) = rest.strip_prefix("<!ENTITY") {
            let declaration = declaration.trim_start();
            let name_end = declaration.find(char::is_whitespace)?;
            let after = declaration[name_end..].trim_start();
            let quote = after.chars().next()?;
            // Parameter entities (`%`) and external ones (`SYSTEM`) are
            // for a validating reader, and nothing is fetched: skipped.
            if quote == '"' || quote == '\'' {
                let value_end = after[1..].find(quote)? + 1;
                entities
                    .entry(&declaration[..name_end])
                    .or_insert(&after[1..value_end]);
                rest = &after[value_end + 1..];
            }
        }
        rest = &rest[rest.find('>')? + 1..];
    };
    if entities.is_empty() {
        return None;
    }
    Some(((&text[..doctype], &text[end..]), entities))
}

const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// The namespace bound to `prefix` where the element stands.
fn namespace<'s>(prefix: &str, scopes: &'s Scopes<'_>) -> Option<&'s str> {
    scopes
        .iter()
        .rev()
        .flat_map(|scope| scope.iter())
        .find(|(bound, _)| *bound == prefix)
        .map(|(_, uri)| uri.trim())
}

/// An element's name as the renderer knows it: the local name when it is
/// in the SVG namespace (or no namespace is declared, as in many files
/// written by hand), and a name nothing matches otherwise.
fn resolve_name<'a>(name: &'a str, scopes: &Scopes<'a>) -> Cow<'a, str> {
    let (prefix, local) = match name.split_once(':') {
        Some((prefix, local)) => (prefix, local),
        None => ("", name),
    };
    match namespace(prefix, scopes) {
        Some(SVG_NAMESPACE) => Cow::Borrowed(local),
        Some(_) => Cow::Owned(format!("{{}}{local}")),
        None if prefix.is_empty() => Cow::Borrowed(local),
        None => Cow::Borrowed(name),
    }
}

/// An attribute's name: XLink's under the `xlink:` prefix whatever the
/// file binds it to, others as written.
fn resolve_attribute<'a>(name: &'a str, scopes: &Scopes<'a>) -> Cow<'a, str> {
    if let Some((prefix, local)) = name.split_once(':')
        && prefix != "xlink"
        && namespace(prefix, scopes) == Some(XLINK_NAMESPACE)
    {
        return Cow::Owned(format!("xlink:{local}"));
    }
    Cow::Borrowed(name)
}

#[derive(Clone, Copy)]
struct ElementRef<'d, 'a> {
    document: &'d Document<'a>,
    index: usize,
}

impl ElementRef<'_, '_> {
    fn siblings(&self) -> &[usize] {
        match self.document.nodes[self.index].parent {
            Some(parent) => &self.document.nodes[parent].children,
            None => &[],
        }
    }

    fn is_edge<'s>(&self, mut siblings: impl Iterator<Item = &'s usize>) -> bool {
        siblings
            .find(|sibling| self.document.nodes[**sibling].name != TEXT_NODE)
            .is_none_or(|sibling| *sibling == self.index)
    }
}

impl Element for ElementRef<'_, '_> {
    fn tag(&self) -> &str {
        &self.document.nodes[self.index].name
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.document.nodes[self.index].attribute(name)
    }

    fn parent(&self) -> Option<Self> {
        let parent = self.document.nodes[self.index].parent?;
        Some(ElementRef {
            document: self.document,
            index: parent,
        })
    }

    fn is_first_child(&self) -> bool {
        self.is_edge(self.siblings().iter())
    }

    fn is_last_child(&self) -> bool {
        self.is_edge(self.siblings().iter().rev())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_tree_in_order_with_ids() {
        let document = Document::parse(
            r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"><g id="a"><rect/><circle/></g><path id="p"/></svg>"#,
        )
        .expect("an svg");
        let root = &document.nodes[document.root];
        assert_eq!(root.children.len(), 2);
        let group = &document.nodes[document.ids["a"]];
        let names: Vec<&str> = group
            .children
            .iter()
            .map(|child| document.nodes[*child].name.as_ref())
            .collect();
        assert_eq!(names, vec!["rect", "circle"]);
        assert_eq!(document.reference("url(#p)"), Some(document.ids["p"]));
        assert_eq!(document.reference("url( '#p' )"), Some(document.ids["p"]));
    }

    #[test]
    fn css_beats_attributes_and_style_beats_css() {
        let document = Document::parse(
            r#"<svg><style>.c{fill:red} #x{fill:green} rect{stroke:blue}</style>
            <rect class="c" fill="black"/><rect class="c" id="x"/><rect class="c" style="fill:yellow"/></svg>"#,
        )
        .expect("an svg");
        let rects: Vec<&Node> = document
            .nodes
            .iter()
            .filter(|node| node.name == "rect")
            .collect();
        assert_eq!(rects[0].property("fill"), Some("red"));
        assert_eq!(rects[1].property("fill"), Some("green"));
        assert_eq!(rects[2].property("fill"), Some("yellow"));
        assert_eq!(rects[0].property("stroke"), Some("blue"));
    }

    #[test]
    fn elements_outside_the_svg_namespace_are_not_svg() {
        let document = Document::parse(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><s:g xmlns="urn:other" xmlns:s="http://www.w3.org/2000/svg"><s:rect/><rect/></s:g></svg>"#,
        )
        .expect("an svg");
        let names: Vec<&str> = document
            .nodes
            .iter()
            .map(|node| node.name.as_ref())
            .collect();
        assert_eq!(names, vec!["svg", "g", "rect", "{}rect"]);
    }

    #[test]
    fn doctype_entities_are_expanded() {
        let text = expand_entities(
            r#"<!DOCTYPE svg [ <!ENTITY ns_svg "http://www.w3.org/2000/svg"> <!ENTITY Id "r"><!ENTITY Shape "<rect id='&Id;'/>"> ]>
            <svg xmlns="&ns_svg;">&Shape;&amp;</svg>"#,
        )
        .expect("expands");
        let document = Document::parse(&text).expect("an svg");
        assert!(document.ids.contains_key("r"));
        assert_eq!(document.nodes[document.root].name, "svg");
    }

    #[test]
    fn entities_that_multiply_are_refused() {
        let mut text = String::from("<!DOCTYPE svg [<!ENTITY a0 \"aaaaaaaaaa\">");
        for level in 1..8 {
            let inner = format!("&a{};", level - 1).repeat(20);
            text.push_str(&format!("<!ENTITY a{level} \"{inner}\">"));
        }
        text.push_str("]><svg>&a7;</svg>");
        assert!(expand_entities(&text).is_err());
        let cycle = "<!DOCTYPE svg [<!ENTITY a \"&b;\"><!ENTITY b \"&a;\">]><svg>&a;</svg>";
        assert!(expand_entities(cycle).is_err());
    }

    #[test]
    fn a_non_svg_root_is_refused() {
        assert!(Document::parse("<html><body/></html>").is_err());
        assert!(Document::parse("not xml at all").is_err());
    }
}
