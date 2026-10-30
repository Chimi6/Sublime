//! An SVG file as a tree of elements in document order, with each
//! element's style properties cascaded: presentation attributes, then the
//! stylesheet's rules by specificity, then the `style` attribute, then
//! `!important` rules.

use std::collections::HashMap;

use super::css::{self, Element};
use crate::io::xml::{XmlEvent, XmlReader};

#[derive(Debug, Clone, Default)]
pub struct Node {
    /// The local name (`svg:path` is `path`; a foreign `inkscape:x` keeps
    /// its prefix, so nothing matches it).
    pub name: String,
    pub attributes: Vec<(String, String)>,
    /// Properties set by CSS (rules and the `style` attribute), which win
    /// over the attribute of the same name.
    pub styles: Vec<(String, String)>,
    pub children: Vec<usize>,
    pub parent: Option<usize>,
    /// The element's own text (a `<style>` sheet, a `<text>` string).
    pub text: String,
}

impl Node {
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// A style property: CSS first, then the presentation attribute.
    pub fn property(&self, name: &str) -> Option<&str> {
        self.styles
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .or_else(|| self.attribute(name))
            .map(str::trim)
    }

    /// A property CSS alone sets (`mix-blend-mode`, `isolation`): no
    /// presentation attribute of that name counts.
    pub fn css_property(&self, name: &str) -> Option<&str> {
        self.styles
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim())
    }

    /// The `href` (SVG 2) or `xlink:href` (SVG 1.1) target.
    pub fn href(&self) -> Option<&str> {
        self.attribute("href")
            .or_else(|| self.attribute("xlink:href"))
    }
}

#[derive(Debug, Default)]
pub struct Document {
    pub nodes: Vec<Node>,
    pub ids: HashMap<String, usize>,
    pub root: usize,
}

impl Document {
    pub fn parse(text: &str) -> Option<Document> {
        let expanded;
        let text = match expand_entities(text) {
            Some(text) => {
                expanded = text;
                expanded.as_str()
            }
            None => text,
        };
        let mut nodes: Vec<Node> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        // The namespace prefixes each open element declares.
        let mut scopes: Vec<Vec<(String, String)>> = Vec::new();
        let mut root = None;
        for event in XmlReader::new(text) {
            match event {
                XmlEvent::Start {
                    name,
                    attributes,
                    self_closing,
                } => {
                    let index = nodes.len();
                    let parent = stack.last().copied();
                    let declared: Vec<(String, String)> = attributes
                        .iter()
                        .filter_map(|(key, value)| {
                            let prefix = match *key {
                                "xmlns" => "",
                                other => other.strip_prefix("xmlns:")?,
                            };
                            Some((prefix.to_string(), value.trim().to_string()))
                        })
                        .collect();
                    scopes.push(declared);
                    let name = resolve_name(name, &scopes);
                    let attributes = attributes
                        .into_iter()
                        .map(|(key, value)| (resolve_attribute(key, &scopes), value.into_owned()))
                        .collect();
                    if self_closing {
                        scopes.pop();
                    }
                    nodes.push(Node {
                        name,
                        attributes,
                        parent,
                        ..Node::default()
                    });
                    match parent {
                        Some(parent) => nodes[parent].children.push(index),
                        None => {
                            if root.is_none() {
                                root = Some(index);
                            }
                        }
                    }
                    if !self_closing {
                        stack.push(index);
                    }
                }
                XmlEvent::End { .. } => {
                    stack.pop();
                    scopes.pop();
                }
                XmlEvent::Text(text) => {
                    if let Some(&current) = stack.last() {
                        nodes[current].text.push_str(&text);
                    }
                }
            }
        }
        let root = root?;
        if nodes[root].name != "svg" {
            return None;
        }
        let mut ids = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            if let Some(id) = node.attribute("id") {
                ids.entry(id.to_string()).or_insert(index);
            }
        }
        let mut document = Document { nodes, ids, root };
        document.cascade();
        Some(document)
    }

    /// The element `url(#id)`, `#id`, or `id` names.
    pub fn reference(&self, text: &str) -> Option<usize> {
        let text = text.trim();
        let inner = text
            .strip_prefix("url(")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or(text)
            .trim()
            .trim_matches(['"', '\'']);
        let id = inner.strip_prefix('#')?;
        self.ids.get(id).copied()
    }

    fn cascade(&mut self) {
        let mut sheet = String::new();
        for node in &self.nodes {
            let is_css = node
                .attribute("type")
                .is_none_or(|kind| kind.is_empty() || kind.eq_ignore_ascii_case("text/css"));
            if node.name == "style" && is_css {
                sheet.push_str(&node.text);
                sheet.push('\n');
            }
        }
        let rules = css::parse_stylesheet(&sheet);
        for index in 0..self.nodes.len() {
            // Rule declarations by importance, specificity, then order.
            let mut matched: Vec<Matched<'_>> = Vec::new();
            let mut order = 0;
            let element = ElementRef {
                document: self,
                index,
            };
            for rule in &rules {
                let best = rule
                    .selectors
                    .iter()
                    .filter(|selector| selector.matches(&element))
                    .map(|selector| selector.specificity)
                    .max();
                if let Some(specificity) = best {
                    for declaration in &rule.declarations {
                        matched.push((declaration.important, specificity, order, declaration));
                        order += 1;
                    }
                }
            }
            let inline = self.nodes[index]
                .attribute("style")
                .map(css::parse_declarations)
                .unwrap_or_default();
            if matched.is_empty() && inline.is_empty() {
                continue;
            }
            matched.sort_by(|first, second| {
                (first.0, first.1, first.2).cmp(&(second.0, second.1, second.2))
            });
            let mut styles: Vec<(String, String)> = Vec::new();
            let (important, normal): (Vec<_>, Vec<_>) =
                matched.into_iter().partition(|entry| entry.0);
            for entry in &normal {
                styles.push((entry.3.name.clone(), entry.3.value.clone()));
            }
            for declaration in inline.iter().filter(|declaration| !declaration.important) {
                styles.push((declaration.name.clone(), declaration.value.clone()));
            }
            for entry in &important {
                styles.push((entry.3.name.clone(), entry.3.value.clone()));
            }
            for declaration in inline.iter().filter(|declaration| declaration.important) {
                styles.push((declaration.name.clone(), declaration.value.clone()));
            }
            self.nodes[index].styles = styles;
        }
    }
}

/// The text with the doctype's internal subset removed and the general
/// entities it declares (`<!ENTITY name "value">`, as Illustrator wrote
/// them) put in place of their references; `None` when it declares none.
fn expand_entities(text: &str) -> Option<String> {
    let doctype = text.find("<!DOCTYPE")?;
    let open = doctype + text[doctype..].find('[')?;
    // The subset must open before the doctype's first `>`.
    if text[doctype..open].contains('>') {
        return None;
    }
    let close = open + text[open..].find("]")?;
    let end = close + text[close..].find('>')? + 1;
    let subset = &text[open + 1..close];
    let mut entities: Vec<(String, String)> = Vec::new();
    let mut rest = subset;
    while let Some(start) = rest.find("<!ENTITY") {
        let declaration = &rest[start + 8..];
        let declaration = declaration.trim_start();
        // Parameter entities (`%`) are for the subset itself: skipped.
        let name_end = declaration.find(char::is_whitespace)?;
        let name = &declaration[..name_end];
        let after = declaration[name_end..].trim_start();
        let quote = after.chars().next()?;
        if name != "%" && (quote == '"' || quote == '\'') {
            let value_end = after[1..].find(quote)? + 1;
            entities.push((name.to_string(), after[1..value_end].to_string()));
        }
        rest = &declaration[name_end..];
    }
    if entities.is_empty() {
        return None;
    }
    let mut body = format!("{}{}", &text[..doctype], &text[end..]);
    // Values may refer to entities declared before them: two passes.
    for _ in 0..2 {
        for (name, value) in &entities {
            let reference = format!("&{name};");
            if body.contains(&reference) {
                body = body.replace(&reference, value);
            }
        }
    }
    Some(body)
}

const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// The namespace bound to `prefix` where the element stands.
fn namespace<'a>(prefix: &str, scopes: &'a [Vec<(String, String)>]) -> Option<&'a str> {
    scopes
        .iter()
        .rev()
        .flat_map(|scope| scope.iter())
        .find(|(bound, _)| bound == prefix)
        .map(|(_, uri)| uri.as_str())
}

/// An element's name as the renderer knows it: the local name when it is
/// in the SVG namespace (or no namespace is declared, as in many files
/// written by hand), and a name nothing matches otherwise.
fn resolve_name(name: &str, scopes: &[Vec<(String, String)>]) -> String {
    let (prefix, local) = match name.split_once(':') {
        Some((prefix, local)) => (prefix, local),
        None => ("", name),
    };
    match namespace(prefix, scopes) {
        Some(SVG_NAMESPACE) => local.to_string(),
        Some(other) => format!("{{{other}}}{local}"),
        None if prefix.is_empty() => local.to_string(),
        None => name.to_string(),
    }
}

/// An attribute's name: XLink's under the `xlink:` prefix whatever the
/// file binds it to, others as written.
fn resolve_attribute(name: &str, scopes: &[Vec<(String, String)>]) -> String {
    if let Some((prefix, local)) = name.split_once(':')
        && prefix != "xmlns"
        && namespace(prefix, scopes) == Some(XLINK_NAMESPACE)
    {
        return format!("xlink:{local}");
    }
    name.to_string()
}

/// A declaration a rule gave an element: whether it is important, the
/// selector's specificity, and its order in the sheet.
type Matched<'a> = (bool, (u32, u32, u32), usize, &'a css::Declaration);

#[derive(Clone, Copy)]
struct ElementRef<'a> {
    document: &'a Document,
    index: usize,
}

impl Element for ElementRef<'_> {
    fn tag(&self) -> &str {
        &self.document.nodes[self.index].name
    }

    fn id(&self) -> Option<&str> {
        self.document.nodes[self.index].attribute("id")
    }

    fn has_class(&self, class: &str) -> bool {
        self.document.nodes[self.index]
            .attribute("class")
            .is_some_and(|classes| classes.split_whitespace().any(|own| own == class))
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.document.nodes[self.index].attribute(name)
    }

    fn parent(&self) -> Option<Self> {
        self.document.nodes[self.index]
            .parent
            .map(|parent| ElementRef {
                document: self.document,
                index: parent,
            })
    }

    fn is_first_child(&self) -> bool {
        match self.document.nodes[self.index].parent {
            Some(parent) => self.document.nodes[parent].children.first() == Some(&self.index),
            None => true,
        }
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
            .map(|child| document.nodes[*child].name.as_str())
            .collect();
        assert_eq!(names, vec!["rect", "circle"]);
        assert_eq!(document.reference("url(#p)"), Some(document.ids["p"]));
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
            .map(|node| node.name.as_str())
            .collect();
        assert_eq!(names, vec!["svg", "g", "rect", "{urn:other}rect"]);
    }

    #[test]
    fn doctype_entities_are_expanded() {
        let document = Document::parse(
            r#"<!DOCTYPE svg [ <!ENTITY ns_svg "http://www.w3.org/2000/svg"> <!ENTITY Shape "<rect id='r'/>"> ]>
            <svg xmlns="&ns_svg;">&Shape;</svg>"#,
        )
        .expect("an svg");
        assert!(document.ids.contains_key("r"));
        assert_eq!(
            document.nodes[document.root].attribute("xmlns"),
            Some("http://www.w3.org/2000/svg")
        );
    }

    #[test]
    fn a_non_svg_root_is_refused() {
        assert!(Document::parse("<html><body/></html>").is_none());
        assert!(Document::parse("not xml at all").is_none());
    }
}
