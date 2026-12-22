# CBOR

Concise Binary Object Representation,
[RFC 8949](https://www.rfc-editor.org/rfc/rfc8949), read into the value hub
(`src/io/cbor/reader.rs`) and written from it (`src/io/cbor/writer.rs`).
Direct with JSON and MessagePack (and the property lists).

## Reading

| CBOR | Value | JSON |
|---|---|---|
| unsigned and negative integers | integer; past 64-bit signed a float (reported) | number |
| half, single, double floats | float | number; infinities and NaN strings (reported) |
| false, true, null | same | same |
| undefined | null (reported) | null |
| other simple values | their number (reported) | number |
| byte string, definite or in chunks | binary | base64 string (reported) |
| text string, definite or in chunks | string | string |
| array, map, definite or indefinite | array, table, in order, repeated keys kept | same |
| a map key that is not a text string | its JSON text, bytes their base64 (reported) | string |
| tag 0 (date and time text), tag 1 (epoch seconds) | date and time | string (reported) |
| tag 1004 (date text), tag 100 (days) | date | string (reported) |
| tags 2 and 3 (big numbers) | integer, or past 64-bit signed a float (reported) | number |
| tag 55799 (self-described CBOR) | ignored | |
| any other tag, and a date tag on a value it does not fit | dropped, the value kept (reported) | |

The file is one data item (not a CBOR sequence). Refused, with the byte
offset: anything not well-formed (reserved additional information, a break
out of place, an indefinite integer or tag, a chunk of another type,
data after the item), a length past the end of the file, a text string that
is not UTF-8, and arrays, maps, and tags nested past 256.

Keys that are not strings may spell 16 MiB of JSON text in one file; past
that it is refused (a map as a key of a map doubles its quoting at every
level).

## Writing

The preferred serialisation of section 4.1: definite lengths, the shortest
heads, and the shortest float that holds the value (NaN as `f97e00`). Binary
is a byte string. A date and time with an offset is tag 0, a date alone tag
1004, and one without an offset a plain string (reported). Map keys keep
their order: this is not the deterministic encoding of section 4.2.

## What a trip through JSON keeps and loses

`json -> cbor -> json` keeps everything JSON holds.

`cbor -> json -> cbor` keeps null, booleans, integers to 64-bit signed,
floats, text, arrays, and maps with text keys. It loses byte strings (come
back as base64 text), date tags (text), other tags, undefined, simple
values, other key types, infinities and NaN (text), and big numbers past the
signed range (a float, rounded). Indefinite lengths and longer forms are not
remembered.

Tested in `tests/data_formats.rs` against the examples of RFC 8949 appendix A
(`tests/fixtures/cbor/appendix-a.txt`), truncation at every byte, lengths far
past the file, and deep nesting.
