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
More dimensions are refused for tables. In JSON dimensions nest as arrays
and records are objects; `nan` and infinities are strings (reported).

An `.npz`'s arrays are treated as a workbook's sheets: one file each in CSV
and TSV, one sheet each in a spreadsheet, a member each in JSON (one array
alone is written as itself); `--sheet` picks one by name or number. Members
that are not `.npy` are left out (reported).

In a spreadsheet an integer past 2^53 is written as text, with a warning.

## Writing

CSV and TSV become one `.npy` (other tables reach it through CSV). Every
cell must be a number, `True`/`False`, or empty (`nan`, reported). A first
row with any other cell is a header: the array is then a record array with a
field per column, each typed on its own. Without a header the columns share
a type. Types: `b1`, `i8`, `u8` (values past `i8`), else `f8`. One column is
a 1-D array. Leading zeros and digits past `f8`'s precision are lost
(reported). `.npz` is not written.

## Limits

Headers to 1 MiB, 64 dimensions, field names to 256 bytes, 16384 values a
record, and 2^20 elements for an array whose elements or rows are empty
(no bytes hold such a shape to anything). A shape that needs more bytes than
the file has is refused; bytes past the array are ignored with a warning.

Tested in `tests/npy.rs` against files made from the format description with
Python's `struct` and `zipfile` (`tests/fixtures/npy/make.py`; NumPy itself
was not available), and `tests/fixtures/hostile`.
