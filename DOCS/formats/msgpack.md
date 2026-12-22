# MessagePack

The [MessagePack specification](https://github.com/msgpack/msgpack/blob/master/spec.md),
read into the value hub (`src/io/msgpack/reader.rs`) and written from it
(`src/io/msgpack/writer.rs`). `msgpack -> json` and `json -> msgpack` are
direct.

## Reading

| MessagePack | Value | JSON |
|---|---|---|
| nil, false, true | null, boolean | same |
| positive and negative fixint, int 8 to 64, uint 8 to 64 | integer | number |
| uint 64 above 9223372036854775807 | float (reported) | number |
| float 32, float 64 | float | number; infinities and NaN strings (reported) |
| fixstr, str 8 to 32 | string (not UTF-8: binary, reported) | string |
| bin 8 to 32 | binary | base64 string (reported) |
| array, map | array, table, in order, repeated keys kept | same |
| a map key that is not a string | its JSON text, binary its base64 (reported) | string |
| ext -1, timestamp 32, 64, 96 | date and time in UTC, to the nanosecond | `"YYYY-MM-DDTHH:MM:SS[.f]Z"` (reported) |
| a timestamp outside the years 0 to 9999 | its whole seconds (reported) | number |
| any other ext, fixext 1 to 16 and ext 8 to 32 | its data as binary, the type dropped (reported) | base64 string |

The file is one value. Refused, with the byte offset: an empty file, data
after the value, a length past the end of the file, the marker `0xc1`, a
timestamp of a wrong length or with a billion nanoseconds, and nesting
past 256.

Keys that are not strings may spell 16 MiB of JSON text in one file; past
that it is refused (a map as a key of a map doubles its quoting at every
level).

## Writing

Each value takes its shortest form; floats are always float 64. Binary is
`bin`. A date and time with an offset is a timestamp in UTC (the offset is
reported as lost); one without becomes a string (reported).

## What a trip through JSON keeps and loses

`json -> msgpack -> json` keeps everything JSON holds. (JSON integers past
64 bits are already floats when read.)

`msgpack -> json -> msgpack` keeps null, booleans, integers to 64-bit
signed, finite floats, strings, arrays, and maps with string keys. It loses:
float 32's width (the value is the same), binary (comes back as a base64
string), timestamps (strings), extension types (dropped), other key types
(strings), infinities and NaN (strings), and uint 64 past the signed range
(a float, rounded). Encodings longer than needed are not remembered.

Tested in `tests/data_formats.rs` against every format of the specification
(`tests/fixtures/msgpack/types.txt`), truncation at every byte, lengths far
past the file, and deep nesting.
