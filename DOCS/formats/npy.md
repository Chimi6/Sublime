# NumPy arrays

`.npy` (one array) and `.npz` (a ZIP of them), read by `src/io/npy`;
written from numeric tables. Follows the format as NumPy publishes it
(`numpy.lib.format`), versions 1 to 3.

## Reading

To CSV, TSV, JSON, Excel and OpenDocument. Nothing is unpickled: an array of
Python objects (dtype `O`) is refused by name.

| dtype | Read as |
|---|---|
| `b1` | `True`, `False` |
| `i1` to `i8`, `u1` to `u8` | integers, exact |
| `f2`, `f4`, `f8` | the shortest decimal that reads back to the same value at that precision |
| `f12`, `f16`, `c24`, `c32` | x86 extended precision, rounded to 64 bits (reported) |
| `c8`, `c16` | text, `1.5-2.0j` |
| `S`, `U` | strings, trailing NULs removed; bytes that are not UTF-8 are read as Latin-1 (reported) |
| `V` | base64 (reported) |
| records | named columns |
| `M8`, `m8` (dates, durations) | refused |

Both byte orders, C and Fortran order.

A 1-D array is one column and a 2-D array a table, neither with a header
row. A record array of one dimension is a table under a header of its field
names; a field inside a field is `outer.inner`, a field's own array
`name[0]`, `name[0][1]`. Unnamed void fields are padding and are skipped.
More dimensions are refused for tables. Arrays put after the first in one
`.npy` (`np.save` on an open file) are dropped, and counted as a loss. In JSON dimensions nest as arrays
and records are objects; `nan` and infinities are strings (reported).

An `.npz`'s arrays are treated as a workbook's sheets: one file each in CSV
and TSV, one sheet each in a spreadsheet, a member each in JSON (one array
alone is written as itself); `--sheet` picks one by name or number. An array
that cannot be what the others become (more dimensions than a table has, a
type that is not read) is left out and reported as a loss with the reason;
it is refused when it is the one picked, or when no other is left. Into
one table, and what goes through one (Markdown, HTML, documents), the first
array that is a table goes, and the others are a loss. Members
that are not `.npy` are left out (reported).

In a spreadsheet an integer past 2^53 is written as text, with a warning.

## Writing

CSV and TSV become one `.npy` (other tables reach it through CSV). Every
cell must be a number, `True`/`False`, or empty (`nan`, reported). A first
row with any other cell is a header: the array is then a record array with a
field per column, each typed on its own. Without a header the columns share
a type. Types: `b1`, `i8`, `u8` (values past `i8`), else `f8`. One column is
a 1-D array. Leading zeros, and digits or exponents past what `f8` holds, are
lost (reported). `.npz` is not written.

## Limits

Headers to 1 MiB, 64 dimensions, field names to 256 bytes, 16384 values a
record, and 2^20 elements for an array whose elements or rows are empty
(no bytes hold such a shape to anything). A shape that needs more bytes than
the file has is refused; bytes past the array are ignored with a warning.

The header is rewritten as JSON and read by the JSON reader, with its limits.

## Checked against

NumPy 2.5 (`scripts/data-check`): 672 arrays of every type read here, in both
byte orders, both memory orders, format versions 1 to 3 and eleven shapes from
none to four dimensions, with nan, infinities, the smallest and largest values,
aligned and padded records, titles and nested fields, all read the same.
NumPy's own `python3.npy` and `win64python2.npy` read the same and its object
arrays are refused. Tables written as `.npy` load in NumPy with the types and
values meant, byte for byte what `np.save` writes but where a field's name is
not ASCII or has a quote. `np.load` refuses a header past 10,000 bytes (some 500
named columns) unless given a larger `max_header_size`; a warning says so.
