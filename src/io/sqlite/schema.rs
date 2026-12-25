//! Reads a table's columns out of the SQL that made it: `CREATE TABLE` as
//! SQLite stores it, with every way SQLite takes of quoting a name, its
//! comments, and its constraints. Only what decides how rows are stored
//! and named is kept: names, types' affinity, the primary key, defaults
//! (for rows older than their column), and generated columns. Nothing is
//! evaluated.

use super::SqliteError;
use super::record::Value;

/// The longest definition read. SQLite's own limit is a million bytes.
const LONGEST: usize = 4 << 20;
/// The most columns SQLite can be built to allow.
const MOST_COLUMNS: usize = 32_767;

/// How a column's type steers the values stored in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Affinity {
    Integer,
    Text,
    /// None: values stay as they came.
    Blob,
    Real,
    Numeric,
}

/// What a row without a value for a column has there.
#[derive(Debug, Clone, PartialEq)]
pub enum DefaultValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
    /// An expression, which is not worked out.
    Expression,
}

impl DefaultValue {
    pub fn value(&self) -> Value<'_> {
        match self {
            DefaultValue::Null => Value::Null,
            DefaultValue::Integer(number) => Value::Integer(*number),
            DefaultValue::Real(number) => Value::Real(*number),
            DefaultValue::Text(text) => Value::Text(text.as_str().into()),
            DefaultValue::Blob(bytes) => Value::Blob(bytes),
            DefaultValue::Expression => Value::Unknown,
        }
    }
}

/// Where a row keeps a column's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `INTEGER PRIMARY KEY`: the rowid itself.
    Rowid,
    /// The record's value of this number, from 0.
    Field(usize),
    /// Nowhere: worked out when read (`GENERATED ALWAYS AS ... VIRTUAL`).
    Computed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub affinity: Affinity,
    pub default: DefaultValue,
    pub place: Place,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    pub columns: Vec<Column>,
    pub without_rowid: bool,
    /// How many values a row's record has at most.
    pub stored: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A bare word: a name or a keyword.
    Word,
    /// A name in double quotes, brackets or backticks.
    Quoted,
    /// Text in single quotes, which SQLite also takes for a name.
    Text,
    Number,
    Blob,
    Symbol(u8),
}

#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
}

impl Token<'_> {
    #[inline(never)]
    fn is(&self, word: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(word)
    }

    fn is_any(&self, words: &[&str]) -> bool {
        words.iter().any(|word| self.is(word))
    }

    fn is_symbol(&self, symbol: u8) -> bool {
        self.kind == Kind::Symbol(symbol)
    }

    fn is_name(&self) -> bool {
        matches!(self.kind, Kind::Word | Kind::Quoted | Kind::Text)
    }

    /// The name or text without its quotes, doubled ones made single.
    fn unquoted(&self) -> String {
        if !matches!(self.kind, Kind::Quoted | Kind::Text) {
            return self.text.to_string();
        }
        let quote = self.text.chars().next().unwrap_or('"');
        let inner = self.text.get(1..self.text.len() - 1).unwrap_or("");
        match quote {
            '[' => inner.to_string(),
            _ => {
                let doubled = [quote, quote].iter().collect::<String>();
                inner.replace(&doubled, quote.encode_utf8(&mut [0; 4]))
            }
        }
    }
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte >= 0x80
}

/// The definition's words, comments and white space left out.
fn tokens(sql: &str) -> Result<Vec<Token<'_>>, SqliteError> {
    if sql.len() > LONGEST {
        return Err(SqliteError::Definition("it is too long"));
    }
    let bytes = sql.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let start = at;
        let next = bytes.get(at + 1).copied();
        let run = |from: usize, wanted: &dyn Fn(u8) -> bool| {
            bytes[from..]
                .iter()
                .position(|byte| !wanted(*byte))
                .map_or(bytes.len(), |count| from + count)
        };
        let kind = match byte {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0C => {
                at += 1;
                continue;
            }
            b'-' if next == Some(b'-') => {
                at = run(at, &|byte| byte != b'\n');
                continue;
            }
            b'/' if next == Some(b'*') => {
                // One left open runs to the end, as SQLite has it.
                at = sql
                    .get(at + 2..)
                    .and_then(|rest| rest.find("*/"))
                    .map_or(bytes.len(), |length| at + 2 + length + 2);
                continue;
            }
            b'\'' | b'"' | b'`' => {
                at = quoted_end(bytes, at)?;
                if byte == b'\'' {
                    Kind::Text
                } else {
                    Kind::Quoted
                }
            }
            b'[' => {
                at = run(at, &|byte| byte != b']') + 1;
                if at > bytes.len() {
                    return Err(SqliteError::Definition("a quoted name is never closed"));
                }
                Kind::Quoted
            }
            b'x' | b'X' if next == Some(b'\'') => {
                at = quoted_end(bytes, at + 1)?;
                Kind::Blob
            }
            b'0'..=b'9' => {
                at = number_end(bytes, at);
                Kind::Number
            }
            b'.' if next.is_some_and(|byte| byte.is_ascii_digit()) => {
                at = number_end(bytes, at);
                Kind::Number
            }
            byte if is_word_byte(byte) => {
                at = run(at, &is_word_byte);
                Kind::Word
            }
            byte => {
                at += 1;
                Kind::Symbol(byte)
            }
        };
        found.push(Token {
            kind,
            text: sql.get(start..at).unwrap_or(""),
        });
    }
    Ok(found)
}

/// Just past the quote that closes the one at `start`.
fn quoted_end(bytes: &[u8], start: usize) -> Result<usize, SqliteError> {
    let quote = bytes[start];
    let mut at = start + 1;
    while let Some(&byte) = bytes.get(at) {
        at += 1;
        if byte == quote {
            if bytes.get(at) != Some(&quote) {
                return Ok(at);
            }
            at += 1;
        }
    }
    Err(SqliteError::Definition("a quoted name is never closed"))
}

/// Just past a number: digits, a fraction, an exponent with its sign, a
/// hexadecimal's letters, and the `_` between digits.
fn number_end(bytes: &[u8], start: usize) -> usize {
    let hexadecimal = matches!(bytes.get(start + 1), Some(b'x' | b'X'));
    let mut at = start;
    while let Some(&byte) = bytes.get(at) {
        let sign = matches!(byte, b'+' | b'-')
            && !hexadecimal
            && at > start
            && matches!(bytes[at - 1], b'e' | b'E');
        if !(is_word_byte(byte) || byte == b'.' || sign) {
            break;
        }
        at += 1;
    }
    at
}

/// The tokens still to read.
struct Reader<'t, 'a> {
    tokens: &'t [Token<'a>],
    at: usize,
}

impl<'t, 'a> Reader<'t, 'a> {
    fn peek(&self) -> Option<Token<'a>> {
        self.tokens.get(self.at).copied()
    }

    fn take(&mut self) -> Option<Token<'a>> {
        let token = self.peek()?;
        self.at += 1;
        Some(token)
    }

    fn take_word(&mut self, word: &str) -> bool {
        let found = self.peek().is_some_and(|token| token.is(word));
        self.at += usize::from(found);
        found
    }

    fn take_symbol(&mut self, symbol: u8) -> bool {
        let found = self.peek().is_some_and(|token| token.is_symbol(symbol));
        self.at += usize::from(found);
        found
    }

    /// The tokens between a parenthesis just taken and the one closing it.
    fn enclosed(&mut self) -> Result<&'t [Token<'a>], SqliteError> {
        let start = self.at;
        let mut depth = 1u32;
        while let Some(token) = self.take() {
            if token.is_symbol(b'(') {
                depth += 1;
            } else if token.is_symbol(b')') {
                depth -= 1;
                if depth == 0 {
                    return Ok(&self.tokens[start..self.at - 1]);
                }
            }
        }
        Err(SqliteError::Definition("a parenthesis is never closed"))
    }

    /// Skips one token, or a parenthesis and all it encloses.
    fn skip(&mut self) -> Result<(), SqliteError> {
        if self.take().is_some_and(|token| token.is_symbol(b'(')) {
            self.enclosed()?;
        }
        Ok(())
    }

    /// Whether a column's or constraint's text ends here.
    fn at_end_of_item(&self) -> bool {
        self.peek()
            .is_none_or(|token| token.is_symbol(b',') || token.is_symbol(b')'))
    }
}

/// A column of the primary key as the key lists it.
struct KeyPart {
    name: String,
    collation: Option<String>,
}

/// A column as read, before the table's key decides where it is stored.
struct Declared {
    name: String,
    declared_type: String,
    affinity: Affinity,
    default: DefaultValue,
    collation: Option<String>,
    computed: bool,
}

/// What the primary key is, wherever it was declared.
#[derive(Default)]
struct Key {
    parts: Vec<KeyPart>,
    /// `INTEGER PRIMARY KEY DESC` on the column itself is, by an old quirk
    /// SQLite keeps, a key beside the rowid and not the rowid.
    beside: bool,
}

/// Words that start a constraint, and so end a column's type.
const CONSTRAINTS: [&str; 10] = [
    "CONSTRAINT",
    "PRIMARY",
    "NOT",
    "NULL",
    "UNIQUE",
    "CHECK",
    "DEFAULT",
    "COLLATE",
    "REFERENCES",
    "AS",
];
/// Words that start a constraint of the table.
const TABLE_CONSTRAINTS: [&str; 5] = ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"];

/// Whether the definition is a virtual table's (FTS, R-tree).
pub fn is_virtual(sql: &str) -> bool {
    let words: Vec<&str> = sql.split_ascii_whitespace().take(2).collect();
    matches!(words.as_slice(), [create, second]
        if create.eq_ignore_ascii_case("CREATE") && second.eq_ignore_ascii_case("VIRTUAL"))
}

/// Reads a `CREATE TABLE` statement.
pub fn definition(sql: &str) -> Result<Definition, SqliteError> {
    let tokens = tokens(sql)?;
    let mut reader = Reader {
        tokens: &tokens,
        at: 0,
    };
    // Up to the parenthesis: CREATE TABLE and a name of one or two parts.
    // The names in the parenthesis are what is wanted.
    if !reader.take_word("CREATE") {
        return Err(SqliteError::Definition("it is not a CREATE TABLE"));
    }
    while let Some(token) = reader.peek() {
        if token.is_symbol(b'(') {
            break;
        }
        reader.at += 1;
    }
    if !reader.take_symbol(b'(') {
        return Err(SqliteError::Definition("it lists no columns"));
    }
    let mut columns: Vec<Declared> = Vec::new();
    let mut key = Key::default();
    let mut constraints = false;
    loop {
        constraints |= reader
            .peek()
            .is_some_and(|token| token.is_any(&TABLE_CONSTRAINTS));
        if constraints {
            table_constraint(&mut reader, &mut key)?;
        } else {
            if columns.len() == MOST_COLUMNS {
                return Err(SqliteError::Definition("it lists too many columns"));
            }
            columns.push(column(&mut reader, &mut key)?);
        }
        match reader.take() {
            Some(token) if token.is_symbol(b',') => {}
            Some(token) if token.is_symbol(b')') => break,
            _ => return Err(SqliteError::Definition("a parenthesis is never closed")),
        }
    }
    let mut without_rowid = false;
    let mut strict = false;
    while let Some(token) = reader.take() {
        if token.is("WITHOUT") {
            without_rowid = true;
        } else if token.is("STRICT") {
            strict = true;
        }
    }
    if strict {
        for column in &mut columns {
            if column.declared_type.eq_ignore_ascii_case("ANY") {
                column.affinity = Affinity::Blob;
            }
        }
    }
    Ok(placed(columns, key, without_rowid))
}

fn column(reader: &mut Reader<'_, '_>, key: &mut Key) -> Result<Declared, SqliteError> {
    let name = reader
        .take()
        .filter(Token::is_name)
        .ok_or(SqliteError::Definition("a column has no name"))?
        .unquoted();
    let mut declared_type = String::new();
    while let Some(token) = reader.peek() {
        let generated = token.is("GENERATED")
            && reader
                .tokens
                .get(reader.at + 1)
                .is_some_and(|next| next.is("ALWAYS"));
        if generated || token.is_any(&CONSTRAINTS) || reader.at_end_of_item() {
            break;
        }
        reader.at += 1;
        if token.is_symbol(b'(') {
            // `VARCHAR(80)`: its size decides nothing.
            reader.enclosed()?;
            declared_type.push_str("()");
            continue;
        }
        if !declared_type.is_empty() {
            declared_type.push(' ');
        }
        declared_type.push_str(&token.unquoted());
    }
    let mut column = Declared {
        name,
        affinity: affinity(&declared_type),
        declared_type,
        default: DefaultValue::Null,
        collation: None,
        computed: false,
    };
    let mut default: Option<&[Token<'_>]> = None;
    while !reader.at_end_of_item() {
        let Some(token) = reader.take() else {
            break;
        };
        if token.is_any(&["CONSTRAINT", "REFERENCES", "MATCH", "SET"]) {
            // A name follows, or `SET NULL` and `SET DEFAULT`.
            if !reader.at_end_of_item() {
                reader.at += 1;
            }
        } else if token.is("COLLATE") {
            column.collation = reader.take().map(|name| name.unquoted());
        } else if token.is("PRIMARY") {
            reader.take_word("KEY");
            key.beside = reader.take_word("DESC");
            key.parts = vec![KeyPart {
                name: column.name.clone(),
                collation: None,
            }];
        } else if token.is("DEFAULT") {
            let start = reader.at;
            if reader
                .peek()
                .is_some_and(|token| token.is_symbol(b'-') || token.is_symbol(b'+'))
            {
                reader.at += 1;
            }
            reader.skip()?;
            default = reader.tokens.get(start..reader.at);
        } else if token.is("AS") && reader.take_symbol(b'(') {
            reader.enclosed()?;
            column.computed = !reader.take_word("STORED");
        } else if token.is_symbol(b'(') {
            reader.enclosed()?;
        }
    }
    if let Some(tokens) = default {
        column.default = default_value(tokens, column.affinity);
    }
    Ok(column)
}

fn table_constraint(reader: &mut Reader<'_, '_>, key: &mut Key) -> Result<(), SqliteError> {
    while !reader.at_end_of_item() {
        if reader.take_word("CONSTRAINT") {
            reader.take();
            continue;
        }
        if reader.take_word("PRIMARY") {
            reader.take_word("KEY");
            if reader.take_symbol(b'(') {
                key.beside = false;
                key.parts = key_parts(reader.enclosed()?);
            }
            continue;
        }
        reader.skip()?;
    }
    Ok(())
}

/// The columns a `PRIMARY KEY (...)` lists.
fn key_parts(tokens: &[Token<'_>]) -> Vec<KeyPart> {
    tokens
        .split(|token| token.is_symbol(b','))
        .filter_map(|part| {
            let name = part.iter().find(|token| token.is_name())?.unquoted();
            let collation = part
                .iter()
                .position(|token| token.is("COLLATE"))
                .filter(|at| *at > 0)
                .and_then(|at| part.get(at + 1))
                .map(Token::unquoted);
            Some(KeyPart { name, collation })
        })
        .collect()
}

/// Decides where each column is stored. A rowid table's records hold its
/// columns in order; one WITHOUT ROWID holds the key's columns first, in
/// the key's order, and then the others.
fn placed(columns: Vec<Declared>, key: Key, without_rowid: bool) -> Definition {
    let mut places = vec![Place::Computed; columns.len()];
    let mut stored = 0;
    let by_name: crate::map::HashMap<String, usize> = columns
        .iter()
        .enumerate()
        .rev()
        .map(|(index, column)| (column.name.to_ascii_lowercase(), index))
        .collect();
    let find = |name: &str| by_name.get(&name.to_ascii_lowercase()).copied();
    let mut rowid = None;
    if without_rowid {
        // A column the key names twice is stored once, unless compared by
        // two collations.
        let mut taken = crate::map::HashSet::new();
        for part in &key.parts {
            let Some(index) = find(&part.name) else {
                continue;
            };
            let collation = part
                .collation
                .as_deref()
                .or(columns[index].collation.as_deref())
                .unwrap_or("BINARY")
                .to_ascii_uppercase();
            if !taken.insert((index, collation)) {
                continue;
            }
            if places[index] == Place::Computed {
                places[index] = Place::Field(stored);
            }
            stored += 1;
        }
    } else if let [only] = key.parts.as_slice()
        && !key.beside
    {
        rowid = find(&only.name).filter(|index| {
            columns[*index]
                .declared_type
                .eq_ignore_ascii_case("INTEGER")
        });
    }
    for (index, column) in columns.iter().enumerate() {
        if column.computed || places[index] != Place::Computed {
            continue;
        }
        places[index] = Place::Field(stored);
        stored += 1;
    }
    if let Some(index) = rowid {
        // The record keeps a NULL in its place.
        places[index] = Place::Rowid;
    }
    Definition {
        columns: columns
            .into_iter()
            .zip(places)
            .map(|(column, place)| Column {
                name: column.name,
                affinity: column.affinity,
                default: column.default,
                place,
            })
            .collect(),
        without_rowid,
        stored,
    }
}

/// A declared type's affinity, by the words it holds (section 3.1 of
/// SQLite's datatype document).
fn affinity(declared: &str) -> Affinity {
    let upper = declared.to_ascii_uppercase();
    let holds = |words: &[&str]| words.iter().any(|word| upper.contains(word));
    if upper.is_empty() {
        Affinity::Blob
    } else if holds(&["INT"]) {
        Affinity::Integer
    } else if holds(&["CHAR", "CLOB", "TEXT"]) {
        Affinity::Text
    } else if holds(&["BLOB"]) {
        Affinity::Blob
    } else if holds(&["REAL", "FLOA", "DOUB"]) {
        Affinity::Real
    } else {
        Affinity::Numeric
    }
}

/// A default as the value a row gets: a literal, signed or in parentheses,
/// turned to the column's affinity as SQLite turns it. Only a constant can
/// be the default of a column added to rows that exist.
fn default_value(tokens: &[Token<'_>], affinity: Affinity) -> DefaultValue {
    let mut tokens = tokens;
    let mut negative = false;
    loop {
        match tokens {
            [first, inner @ .., last] if first.is_symbol(b'(') && last.is_symbol(b')') => {
                tokens = inner;
            }
            [first, rest @ ..] if first.is_symbol(b'+') => tokens = rest,
            [first, rest @ ..] if first.is_symbol(b'-') => {
                negative = !negative;
                tokens = rest;
            }
            _ => break,
        }
    }
    let [token] = tokens else {
        return DefaultValue::Expression;
    };
    match token.kind {
        Kind::Number => number_default(token.text, negative, affinity),
        _ if negative => DefaultValue::Expression,
        Kind::Blob => blob_literal(token.text).map_or(DefaultValue::Expression, DefaultValue::Blob),
        Kind::Word if token.is("NULL") => DefaultValue::Null,
        Kind::Word if token.is("TRUE") => number_default("1", false, affinity),
        Kind::Word if token.is("FALSE") => number_default("0", false, affinity),
        Kind::Word if token.text.to_ascii_uppercase().starts_with("CURRENT_") => {
            DefaultValue::Expression
        }
        // A bare or quoted word is its own text.
        Kind::Word | Kind::Quoted | Kind::Text => {
            let text = token.unquoted();
            let number = match affinity {
                Affinity::Integer | Affinity::Real | Affinity::Numeric => {
                    numeric(text.trim_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']))
                }
                _ => None,
            };
            number.map_or(DefaultValue::Text(text), |number| fitted(number, affinity))
        }
        Kind::Symbol(_) => DefaultValue::Expression,
    }
}

fn number_default(literal: &str, negative: bool, affinity: Affinity) -> DefaultValue {
    let mut text: String = literal.chars().filter(|digit| *digit != '_').collect();
    if let Some(digits) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        let Ok(bits) = u64::from_str_radix(digits, 16) else {
            return DefaultValue::Expression;
        };
        text = (bits as i64).to_string();
    }
    if negative {
        text = match text.strip_prefix('-') {
            Some(positive) => positive.to_string(),
            None => format!("-{text}"),
        };
    }
    let Some(number) = numeric(&text) else {
        return DefaultValue::Expression;
    };
    match (affinity, number) {
        // A small integer is respelled, anything else kept as written.
        (Affinity::Text, DefaultValue::Integer(number)) => DefaultValue::Text(number.to_string()),
        (Affinity::Text, _) => DefaultValue::Text(text),
        (_, number) => fitted(number, affinity),
    }
}

/// A plain number's value: an integer when it is written as one and fits.
fn numeric(text: &str) -> Option<DefaultValue> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let plain = digits
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !plain || !digits.bytes().any(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if digits.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(number) = text.parse::<i64>()
    {
        return Some(DefaultValue::Integer(number));
    }
    text.parse::<f64>().ok().map(DefaultValue::Real)
}

/// A number as a column of `affinity` stores it.
fn fitted(number: DefaultValue, affinity: Affinity) -> DefaultValue {
    match (affinity, number) {
        (Affinity::Real, DefaultValue::Integer(number)) => DefaultValue::Real(number as f64),
        (Affinity::Integer | Affinity::Numeric, DefaultValue::Real(number))
            if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 =>
        {
            DefaultValue::Integer(number as i64)
        }
        (_, number) => number,
    }
}

/// The bytes of `x'0aFF'`.
fn blob_literal(text: &str) -> Option<Vec<u8>> {
    let digits = text.get(2..text.len().checked_sub(1)?)?;
    if !digits.is_ascii() || digits.len() % 2 != 0 {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(sql: &str) -> Definition {
        definition(sql).unwrap()
    }

    fn names(sql: &str) -> Vec<String> {
        read(sql)
            .columns
            .into_iter()
            .map(|column| column.name)
            .collect()
    }

    fn places(sql: &str) -> Vec<Place> {
        read(sql)
            .columns
            .into_iter()
            .map(|column| column.place)
            .collect()
    }

    fn default(sql: &str) -> DefaultValue {
        read(&format!("CREATE TABLE t(a, b {sql})")).columns[1]
            .default
            .clone()
    }

    #[test]
    fn names_in_every_quoting_and_comments_between() {
        assert_eq!(
            names(
                "CREATE TABLE \"a(b\" ( -- (first\n plain int, \"say \"\"hi\"\"\" text, [a b], `c``d` /* , x */ , 'e''f', \"\" , été)"
            ),
            ["plain", "say \"hi\"", "a b", "c`d", "e'f", "", "été"]
        );
        assert!(definition("CREATE TABLE t(a /* open").is_err());
    }

    #[test]
    fn constraints_are_not_columns() {
        assert_eq!(
            names(
                "CREATE TABLE IF NOT EXISTS main.t(a INTEGER NOT NULL DEFAULT (1+(2)) CHECK (a > 0, b), b VARCHAR(10, 2) REFERENCES p(x) ON DELETE SET DEFAULT ON UPDATE SET NULL DEFERRABLE, \"check\" CONSTRAINT primary UNIQUE ON CONFLICT REPLACE, CONSTRAINT k PRIMARY KEY (a) FOREIGN KEY (b) REFERENCES q(y), CHECK (b))"
            ),
            ["a", "b", "check"]
        );
    }

    #[test]
    fn the_rowid_stands_for_an_integer_primary_key() {
        let rowid = [Place::Rowid, Place::Field(1)];
        let kept = [Place::Field(0), Place::Field(1)];
        assert_eq!(places("CREATE TABLE t(a integer primary key, b)"), rowid);
        assert_eq!(
            places("CREATE TABLE t(a \"INTEGER\" PRIMARY KEY ASC, b)"),
            rowid
        );
        assert_eq!(
            places("CREATE TABLE t(a INTEGER, b, PRIMARY KEY(A COLLATE nocase DESC))"),
            rowid
        );
        assert_eq!(places("CREATE TABLE t(a INT PRIMARY KEY, b)"), kept);
        assert_eq!(
            places("CREATE TABLE t(a INTEGER PRIMARY KEY DESC, b)"),
            kept
        );
        assert_eq!(
            places("CREATE TABLE t(a INTEGER, b, PRIMARY KEY(a, b))"),
            kept
        );
    }

    #[test]
    fn without_rowid_stores_the_key_first() {
        assert_eq!(
            places("CREATE TABLE t(a, b, c INTEGER, d, PRIMARY KEY(c, a, C)) WITHOUT ROWID"),
            [
                Place::Field(1),
                Place::Field(2),
                Place::Field(0),
                Place::Field(3)
            ]
        );
        // One column under two collations is stored twice.
        assert_eq!(
            places("CREATE TABLE t(b, a, PRIMARY KEY(a, a COLLATE NOCASE)) WITHOUT ROWID, STRICT"),
            [Place::Field(2), Place::Field(0)]
        );
    }

    #[test]
    fn generated_columns() {
        assert_eq!(
            places(
                "CREATE TABLE t(a, b INT GENERATED ALWAYS AS (a*2), c AS (a) STORED, d AS (a) VIRTUAL NOT NULL, e)"
            ),
            [
                Place::Field(0),
                Place::Computed,
                Place::Field(1),
                Place::Computed,
                Place::Field(2)
            ]
        );
    }

    #[test]
    fn affinities() {
        let expected = [
            ("CHARINT", Affinity::Integer),
            ("VARCHAR(9)", Affinity::Text),
            ("BLOB", Affinity::Blob),
            ("", Affinity::Blob),
            ("DOUBLE PRECISION", Affinity::Real),
            ("DECIMAL(10,5)", Affinity::Numeric),
            ("ANY", Affinity::Numeric),
        ];
        for (declared, affinity) in expected {
            let found = read(&format!("CREATE TABLE t(a {declared})"));
            assert_eq!(found.columns[0].affinity, affinity, "{declared}");
        }
        let strict = read("CREATE TABLE t(a ANY) STRICT");
        assert_eq!(strict.columns[0].affinity, Affinity::Blob);
    }

    #[test]
    fn defaults_take_the_columns_affinity() {
        assert_eq!(default("INTEGER DEFAULT '5'"), DefaultValue::Integer(5));
        assert_eq!(default("INTEGER DEFAULT 5.0"), DefaultValue::Integer(5));
        assert_eq!(default("REAL DEFAULT 1"), DefaultValue::Real(1.0));
        assert_eq!(
            default("TEXT DEFAULT -1.50"),
            DefaultValue::Text("-1.50".into())
        );
        assert_eq!(default("DEFAULT ((-0x10))"), DefaultValue::Integer(-16));
        assert_eq!(default("DEFAULT TRUE"), DefaultValue::Integer(1));
        assert_eq!(default("DEFAULT word"), DefaultValue::Text("word".into()));
        assert_eq!(
            default("TEXT DEFAULT 'it''s' NOT NULL"),
            DefaultValue::Text("it's".into())
        );
        assert_eq!(default("DEFAULT x'00fF'"), DefaultValue::Blob(vec![0, 255]));
        assert_eq!(default("DEFAULT NULL"), DefaultValue::Null);
        assert_eq!(default("DEFAULT (abs(1))"), DefaultValue::Expression);
        assert_eq!(
            default("DEFAULT -9223372036854775808"),
            DefaultValue::Integer(i64::MIN)
        );
    }

    #[test]
    fn a_definition_cut_anywhere_ends_cleanly() {
        let sql = "CREATE TABLE \"t\"(a INTEGER PRIMARY KEY, [b] TEXT DEFAULT ('x') /* c */, c AS (a), PRIMARY KEY(a)) STRICT";
        for length in 0..sql.len() {
            let _ = definition(&sql[..length]);
        }
        assert!(is_virtual("create  virtual\ntable x using fts5(a)"));
        assert!(!is_virtual(sql));
    }
}
