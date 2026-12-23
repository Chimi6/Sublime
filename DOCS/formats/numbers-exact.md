# Numbers, digit for digit

What becomes of a number that 64 bits or a double do not hold, or that a
double would write shorter, in every pair of data formats
(`src/value/number.rs`). Apple's spreadsheet format is in
[`numbers.md`](numbers.md).

The hub holds an integer that fits 64 bits signed as one, and a decimal as a
double if the double writes it again: at most 15 significant digits and no
zeros at its end. Any other number travels as its text. Ordinary numbers
cost what they did; the others cost their digits.

| Target | Integer past 64 bits | Decimal longer than a double | `1.10` | `1e400` |
|---|---|---|---|---|
| JSON, JSON Lines, YAML, XML, INI | kept | kept | kept | kept |
| CSV, TSV | kept | kept | kept | kept |
| Excel, OpenDocument, Numbers | kept, a text cell | kept, a text cell | kept, a text cell | kept, a text cell |
| TOML | string past 64-bit signed, warning | kept | kept | string, warning |
| XML property list | integer to 64-bit unsigned, then string, warning | kept | kept | kept |
| binary property list, MessagePack | integer to 64-bit unsigned, then string, warning | rounded, **loss** | 1.1, warning | string, warning |
| CBOR | kept, a big number | kept, a decimal fraction | 1.1, warning | kept, a decimal fraction |

Each line is said once, with the count and the first such number.

- **Kept means in the file.** JavaScript's `JSON.parse` reads every number as
  a double, from 2^53 up rounded; Python reads integers in full and decimals
  as doubles unless asked for `Decimal`. That is the reader's doing, as with
  the file the number came from.
- **TOML.** The specification asks for 64-bit signed integers and an error
  for one a reader cannot hold. Python's `tomllib` takes any length, but
  Rust's `toml` refuses the whole file, for a longer integer and for a float
  past a double's range. A string is read by all of them and keeps
  the digits; a float would round an identifier.
- **A double holds a decimal** if, written to as many digits, it gives those
  digits: `0.30000000000000004` and `0.10000000000000001` (as C prints 0.1)
  are kept, `0.12345678901234567890123` is not.
- **Exponents.** `1e3` is written `1000.0`: the same number in the hub's
  spelling, which YAML 1.1 readers take for a number too (`1e3` is a string
  to them). An exponent is never written out past a double's range, so
  `1e999999999` stays that long.
- **Long numbers.** Text formats take any length. For CBOR a number of more
  than 4,096 digits is a string: turning digits into bytes takes the square
  of their number.
- **YAML's hexadecimal and octal integers** past 64 bits (`0x`, `0o`) are
  integers in decimal, up to 4,096 digits; a longer one stays a string.
- **NumPy, SQLite, vCard, iCalendar.** Arrays keep 64-bit integers, signed
  and unsigned, and doubles exactly; a table's number an array's type rounds is
  a loss. SQLite's values are 64-bit integers, doubles and text, each as it is.
  Cards and calendars are text.
- **Minus zero** keeps its sign: `-0` in text, a float in the binary formats.

## Cost

Release binary, one performance core of the bench machine, least processor
time of nine runs, against `feat/1.9` before the change (2026-12-23).
Ordinary records (48 MB: integers, short decimals, text) convert within 2%
of what they did, in the same memory: JSON to YAML, MessagePack and CBOR,
YAML and MessagePack to JSON, CSV to JSON and JSON to CSV. Records with
three decimals of 16 or 17 digits each (48 MB) take 10% more memory, being
kept as text; they are 10% faster into YAML and 6% faster out of it, and
14% slower into MessagePack and CBOR, which check each against its double.

Tested for every pair, from the table in `tests/exact_numbers.rs`.
