# INI

There is no INI specification; this is the dialect Sublime reads and
writes. It is read into the value hub (`src/io/ini/reader.rs`) and written
from it (`src/io/ini/writer.rs`). `ini -> json` and `json -> ini` are
direct; other formats are reached through JSON.

## Reading

| INI | Value |
|---|---|
| UTF-8 (BOM dropped; UTF-16 by its mark, Japanese encodings as other text), LF or CRLF | |
| a line starting `;` or `#`, after any blanks | comment, dropped and reported |
| `[name]`, blanks around the name trimmed, a comment allowed after `]` | a table; the name is kept whole (`[a.b]` is one name), a section given twice is merged |
| keys before the first section | members of the root |
| `key = value`, `key: value` (the first `=` or `:`), both sides trimmed | a string; nothing is read as a number or boolean |
| `key =` | `""` |
| a line with no `=` or `:` | the key with `null` |
| a line indented more than its key's line | continues the value on a new line, as Python's `configparser` does; blank lines between are kept |
| a value that is wholly `"..."`, a comment allowed after it | the text inside, with `\\ \" \n \r \t`; any other backslash is itself |
| a value that is wholly `'...'` | the text inside, as it is |
| a quoted key | as a quoted value |
| a key given again in its section | an array of its values, in order |

A `;` or `#` after an unquoted value is part of the value (paths, colours,
passwords). Keys and names keep their case. There is no interpolation
(`%(name)s`), no `\` line continuation, and no `include`.

Refused, with the line: a header not closed with `]` or followed by text, a
quoted key followed by neither `=` nor `:`, and a name that is both a key
and a section. A file in another `.conf` syntax (nginx, Apache) is not INI:
its lines read as keys with `null`.

## Writing

The root must be an object. Its plain members come first, then a `[section]`
per table. `null` is a bare key; an array repeats its key. A string is
quoted only when it must be (outer blanks, control characters, or a leading
quote that would be taken off). The writer never writes continuation lines:
a newline is `\n` inside quotes, which `configparser` does not decode.

## What a trip through JSON keeps and loses

`ini -> json` keeps every section, key, value, repeat, and order (a section
split in two is merged); comments are dropped, and quoting and layout are
not remembered.

`json -> ini` keeps strings, `null`, sections, and arrays of two or more
strings. It loses, and reports: numbers and booleans (text), a one-item
array (reads back as the item), an empty array (dropped), a table inside a
table (a section named `a.b`), a table or array inside an array (JSON text),
and a section name with a line break or a `]` followed by `;` or `#`
(changed).

Tested in `tests/data_formats.rs` against JSON made by Python's
`configparser` (`tests/fixtures/ini`).
