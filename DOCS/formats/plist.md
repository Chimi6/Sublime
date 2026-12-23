# Apple property lists

XML property lists and binary ones (`bplist00`), read into the value hub
(`src/io/plist/xml_reader.rs`, `binary_reader.rs`) and written from it
(`xml_writer.rs`, `binary_writer.rs`). Two format names: `plist` is written
as XML, `bplist` as binary; both read either form, told apart by the first
bytes. So `sublime convert Info.plist Info.bplist` makes the binary form and
`--to plist` the XML one. Direct with JSON, MessagePack, and CBOR.

## Reading

| Property list | Value | JSON |
|---|---|---|
| dict, array | table, array, in order | object, array |
| string (ASCII or UTF-16) | string | string |
| integer (XML: decimal or `0x`; binary: 1 to 16 bytes) | integer, in full | number |
| real | float; in XML its digits where a double would change them | number; infinities and NaN strings (reported) |
| true, false | boolean | same |
| date | date and time in UTC | string (reported) |
| data | binary | base64 string (reported) |
| UID (binary) | `{"CF$UID": n}`, as `plutil` writes it | same |
| set, ordered set (binary) | array (reported) | array |
| null (binary) | null | null |
| a key that is not a string (binary) | its JSON text (reported) | string |

Refused: a `<plist>` without exactly one value, an element that is not a
property list's, a truncated or unbalanced document; in binary, a missing or
impossible trailer, a reference or length outside the file, a UTF-16 or
ASCII string that is cut, containers nested past 256 (which is where one
holding itself ends), and shared objects that expand past 128 MiB (or 16
times a larger file). The XML reader is the Office formats' lenient one with
the structure checked: it does not reject every file a strict XML parser
would.

Keys that are not strings may spell 16 MiB of JSON text in one file; past
that it is refused (a map as a key of a map doubles its quoting at every
level).

## Writing

XML is laid out as `plistlib` writes it (tabs, `<data>` wrapped at 76
columns). Binary is object for object what `plistlib` writes: equal scalars
are one object, and a table holding only `CF$UID` with a non-negative
integer is a UID. A string that is not a date is never turned into one.

Property lists have no null: nulls in a table or array are dropped
(reported), and a null document is refused. In XML, a date is whole seconds
in UTC (a fraction or another offset is reported), and control characters
other than tab, newline, and carriage return are dropped (reported). A date
without an offset becomes a string (reported).

An integer is -9223372036854775808 to 18446744073709551615, the range
`plistlib` writes and Apple's reader takes (in binary the upper half has
sixteen bytes, as `plistlib` writes it); both refuse a file with a longer
one, so that is a string with all its digits (a warning). A decimal in XML
is a `<real>` as written, which readers round to a double themselves. In
binary it is a double: rounded where it has more digits (a loss), without
the zeros at its end (a warning), and a string past a double's range (a
warning).

## What a trip through JSON keeps and loses

`plist -> json -> plist` keeps strings, integers, reals,
booleans, tables, arrays, and UIDs (as their `CF$UID` table). Dates and data
come back as strings, not `<date>` and `<data>`; infinities and NaN as
strings. Going through MessagePack or CBOR instead keeps dates, data, and
UIDs.

`json -> plist -> json` keeps everything but nulls, control characters in the
XML form, and the numbers above. An object
`{"CF$UID": 3}` is written as a UID and reads back the same.

Tested in `tests/data_formats.rs` against files and values made by Python's
`plistlib` (`tests/fixtures/plist`), truncation at every byte, lengths and
references far past the file, self-reference, shared-object expansion, and
deep nesting.
