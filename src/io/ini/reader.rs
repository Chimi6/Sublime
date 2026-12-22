//! INI into the value hub. The root table holds the keys before the first
//! section and one table per `[section]`; every value is a string, a key
//! with no `=` or `:` is null, and a key given twice becomes an array.

use crate::converter::Location;
use crate::value::{Children, Data, MemberIndex, Span, Tree};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IniError {
    pub location: Location,
    pub message: String,
}

#[derive(Debug)]
pub struct Parsed {
    pub tree: Tree,
    /// What was dropped, each said once.
    pub notes: Vec<String>,
}

/// A key whose value may still be continued by deeper-indented lines.
struct Open {
    node: u32,
    indent: usize,
    value: String,
    /// Empty lines seen since the value's last line.
    blank: usize,
}

struct Reader {
    tree: Tree,
    index: MemberIndex,
    /// The table keys are added to.
    section: u32,
    /// Nodes that are arrays because their key was given twice.
    open: Option<Open>,
    comments: bool,
    line: u64,
}

pub fn parse(text: &str) -> Result<Parsed, IniError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut tree = Tree::with_capacity(text.len());
    let root = tree.push_table(Span::default());
    tree.root = root;
    let mut reader = Reader {
        tree,
        index: MemberIndex::default(),
        section: root,
        open: None,
        comments: false,
        line: 0,
    };
    for line in text.split('\n') {
        reader.line += 1;
        reader.read_line(line.strip_suffix('\r').unwrap_or(line))?;
    }
    reader.close();
    let mut notes = Vec::new();
    if reader.comments {
        notes.push("comments are dropped".to_string());
    }
    Ok(Parsed {
        tree: reader.tree,
        notes,
    })
}

impl Reader {
    fn error<T>(&self, message: impl Into<String>) -> Result<T, IniError> {
        Err(IniError {
            location: Location {
                line: self.line,
                column: 0,
            },
            message: message.into(),
        })
    }

    fn read_line(&mut self, line: &str) -> Result<(), IniError> {
        let content = line.trim();
        if content.is_empty() {
            if let Some(open) = &mut self.open {
                open.blank += 1;
            }
            return Ok(());
        }
        if content.starts_with([';', '#']) {
            self.comments = true;
            return Ok(());
        }
        let indent = line.len() - line.trim_start().len();
        if let Some(open) = &mut self.open
            && indent > open.indent
        {
            for _ in 0..=open.blank {
                open.value.push('\n');
            }
            open.blank = 0;
            open.value.push_str(content);
            return Ok(());
        }
        self.close();
        if let Some(rest) = content.strip_prefix('[') {
            return self.open_section(rest);
        }
        self.read_key(content, indent)
    }

    /// Stores a continued value.
    fn close(&mut self) {
        if let Some(open) = self.open.take() {
            let span = self.tree.intern(&open.value);
            self.tree.nodes[open.node as usize].data = Data::Text(span);
        }
    }

    /// `rest` is the header after its `[`: the name runs to the first `]`
    /// that only blanks or a comment follow.
    fn open_section(&mut self, rest: &str) -> Result<(), IniError> {
        let end = rest.match_indices(']').find(|(at, _)| {
            let after = rest[at + 1..].trim_start();
            after.is_empty() || after.starts_with([';', '#'])
        });
        let Some((end, _)) = end else {
            return self.error("a section header is not closed with ]");
        };
        if !rest[end + 1..].trim_start().is_empty() {
            self.comments = true;
        }
        let name = rest[..end].trim();
        let root = self.tree.root;
        self.section = match self.index.find(&self.tree, root, name) {
            Some(found) if self.tree.data(found).is_table() => found,
            Some(_) => return self.error(format!("[{name}] is also a key")),
            None => {
                let key = self.tree.intern(name);
                let table = self.tree.push_table(key);
                self.tree.append(root, table);
                self.index.record(&self.tree, root, table);
                table
            }
        };
        Ok(())
    }

    fn read_key(&mut self, content: &str, indent: usize) -> Result<(), IniError> {
        let (key, rest) = match quoted(content) {
            Some((key, after)) => {
                let after = after.trim_start();
                if after.is_empty() {
                    (key, None)
                } else if let Some(value) = after.strip_prefix(['=', ':']) {
                    (key, Some(value))
                } else {
                    return self.error("a quoted key must be followed by = or :");
                }
            }
            None => match content.find(['=', ':']) {
                Some(at) => (
                    content[..at].trim_end().to_string(),
                    Some(&content[at + 1..]),
                ),
                None => (content.to_string(), None),
            },
        };
        let mut continued = None;
        let data = match rest.map(str::trim) {
            None => Data::Null,
            Some(value) => {
                let whole = quoted(value).filter(|(_, after)| {
                    let after = after.trim_start();
                    after.is_empty() || after.starts_with([';', '#'])
                });
                match whole {
                    Some((text, after)) => {
                        if !after.trim_start().is_empty() {
                            self.comments = true;
                        }
                        Data::Text(self.tree.intern(&text))
                    }
                    None => {
                        continued = Some(value.to_string());
                        Data::Null
                    }
                }
            }
        };
        let node = self.add(&key, data)?;
        if let Some(value) = continued {
            self.open = Some(Open {
                node,
                indent,
                value,
                blank: 0,
            });
        }
        Ok(())
    }

    /// Adds `key` to the current section; a second value turns the member
    /// into an array. Returns the node holding this value.
    fn add(&mut self, key: &str, data: Data) -> Result<u32, IniError> {
        let section = self.section;
        let Some(found) = self.index.find(&self.tree, section, key) else {
            let key = self.tree.intern(key);
            let node = self.tree.push(key, data);
            self.tree.append(section, node);
            self.index.record(&self.tree, section, node);
            return Ok(node);
        };
        match self.tree.data(found) {
            Data::Table(_) => return self.error(format!("{key} is both a key and a section")),
            Data::Array(_) => {}
            first => {
                let item = self.tree.push(Span::default(), first);
                self.tree.nodes[found as usize].data = Data::Array(Children::EMPTY);
                self.tree.append(found, item);
            }
        }
        let item = self.tree.push(Span::default(), data);
        self.tree.append(found, item);
        Ok(item)
    }
}

/// A quoted string at the start of `text` and what follows it: double
/// quotes take `\\ \" \n \r \t` (any other backslash is itself), single
/// quotes are literal. `None` when `text` does not start with a quoted
/// string that closes.
pub(super) fn quoted(text: &str) -> Option<(String, &str)> {
    let mut characters = text.char_indices();
    let (_, quote) = characters.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut value = String::new();
    while let Some((at, character)) = characters.next() {
        if character == quote {
            return Some((value, &text[at + 1..]));
        }
        if character != '\\' || quote == '\'' {
            value.push(character);
            continue;
        }
        let (_, escaped) = characters.next()?;
        match escaped {
            '\\' => value.push('\\'),
            '"' => value.push('"'),
            'n' => value.push('\n'),
            'r' => value.push('\r'),
            't' => value.push('\t'),
            other => {
                value.push('\\');
                value.push(other);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::json::from_tree::compact_text;

    fn json(ini: &str) -> String {
        let parsed = parse(ini).unwrap();
        compact_text(&parsed.tree, parsed.tree.root)
    }

    #[test]
    fn sections_quotes_duplicates_and_continuations() {
        assert_eq!(
            json("a=1\n[s]\n k : v ; not a comment\n"),
            r#"{"a":"1","s":{"k":"v ; not a comment"}}"#
        );
        assert_eq!(
            json("q = \"  x\\n\" # c\np = 'C:\\new'\nbare\n"),
            r#"{"q":"  x\n","p":"C:\\new","bare":null}"#
        );
        assert_eq!(
            json("k=1\nk=2\n[s]\n[t]\n[s]\nz=\n"),
            r#"{"k":["1","2"],"s":{"z":""},"t":{}}"#
        );
        assert_eq!(
            json("k = one\n  two\n\n  three\nj=4\n"),
            r#"{"k":"one\ntwo\n\nthree","j":"4"}"#
        );
        assert_eq!(
            json("[s]\n\ta = 1\n\tb = 2\n"),
            r#"{"s":{"a":"1","b":"2"}}"#
        );
    }

    #[test]
    fn refuses_open_headers_and_clashing_names() {
        assert!(parse("[s\n").is_err());
        assert!(parse("[s] x\n").is_err());
        assert!(parse("s=1\n[s]\n").is_err());
        assert!(parse("\"k\" v\n").is_err());
    }
}
