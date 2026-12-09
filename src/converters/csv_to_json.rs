//! Delimited rows -> JSON. The header row becomes the keys and every value
//! is a string. One converter covers CSV and TSV in, and a JSON array or
//! JSON Lines out.

use std::io::Write;

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
use crate::io::csv::{CsvReader, Record};
use crate::io::json::{JsonWriter, PreparedKey};

const PROGRESS_INTERVAL: u64 = 4096;

pub struct CsvToJson {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    /// `,` or `\t`.
    pub delimiter: u8,
    /// One object per line instead of one array.
    pub lines: bool,
}

pub static CSV_TO_JSON: CsvToJson = CsvToJson {
    name: "csv-to-json",
    from: &formats::CSV,
    to: &formats::JSON,
    delimiter: b',',
    lines: false,
};

pub static TSV_TO_JSON: CsvToJson = CsvToJson {
    name: "tsv-to-json",
    from: &formats::TSV,
    to: &formats::JSON,
    delimiter: b'\t',
    lines: false,
};

pub static CSV_TO_JSONL: CsvToJson = CsvToJson {
    name: "csv-to-jsonl",
    from: &formats::CSV,
    to: &formats::JSONL,
    delimiter: b',',
    lines: true,
};

pub static TSV_TO_JSONL: CsvToJson = CsvToJson {
    name: "tsv-to-jsonl",
    from: &formats::TSV,
    to: &formats::JSONL,
    delimiter: b'\t',
    lines: true,
};

impl Converter for CsvToJson {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut rest = None;
        let (delimiter, input) =
            crate::converters::input::delimited_input(input, self.delimiter, context, &mut rest)?;
        // Through `dyn Read`: one CSV reader in the binary for every source.
        let mut input = input;
        let mut reader = CsvReader::with_delimiter(&mut input as &mut dyn std::io::Read, delimiter);
        let mut writer = JsonWriter::new(output);
        let mut record = Record::new();

        if !self.lines {
            writer.begin_array()?;
        }
        let has_header = reader.read_record(&mut record)?;
        if !has_header {
            if !self.lines {
                writer.end_array()?;
            }
            writer.flush()?;
            return Ok(());
        }
        let (names, renamed) = unique_keys(record.fields());
        if renamed > 0 {
            let location = Location { line: 1, column: 1 };
            let description = format!(
                "{renamed} header cell(s) blank or repeated; keys made unique (`name_2`, `column_N`)"
            );
            context.loss(self.name, location, description);
        }
        let keys: Vec<PreparedKey> = names
            .iter()
            .map(|name| JsonWriter::<&mut dyn Write>::prepare_key(name))
            .collect();

        let mut record_count: u64 = 0;
        loop {
            let has_record = reader.read_record(&mut record)?;
            if !has_record {
                break;
            }
            record_count += 1;
            write_object(self.name, &keys, &record, &mut writer, context)?;
            if self.lines {
                writer.raw("\n")?;
            }
            if record_count % PROGRESS_INTERVAL == 0 {
                context.progress(self.name, reader.bytes_consumed());
            }
        }
        if !self.lines {
            writer.end_array()?;
        }
        writer.flush()?;
        Ok(())
    }
}

impl CsvToJson {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: Fidelity::Lossless,
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// The header cells as JSON keys that are all different: a blank cell
/// becomes `column_N` (its 1-based position) and a repeat of an earlier key
/// gets `_2`, `_3`, and so on. Also the count of cells renamed.
fn unique_keys<'a>(header: impl Iterator<Item = &'a str>) -> (Vec<String>, usize) {
    let header: Vec<&str> = header.collect();
    let mut names: Vec<String> = Vec::with_capacity(header.len());
    let mut renamed = 0;
    for (index, cell) in header.iter().enumerate() {
        let mut name = match cell.is_empty() {
            true => format!("column_{}", index + 1),
            false => cell.to_string(),
        };
        // A made-up key steps aside for a later header cell spelled like it.
        let mut made_up = cell.is_empty();
        let base = name.clone();
        let mut count = 1;
        while names.contains(&name) || (made_up && header[index + 1..].contains(&name.as_str())) {
            count += 1;
            name = format!("{base}_{count}");
            made_up = true;
        }
        if made_up {
            renamed += 1;
        }
        names.push(name);
    }
    (names, renamed)
}

fn write_object<W: Write>(
    name: &'static str,
    keys: &[PreparedKey],
    record: &Record,
    writer: &mut JsonWriter<W>,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let key_count = keys.len();
    let field_count = record.len();
    let common_count = key_count.min(field_count);

    writer.begin_object()?;
    for (index, key) in keys.iter().enumerate().take(common_count) {
        let value = record.field(index).unwrap_or("");
        writer.prepared_key(key)?;
        writer.string(value)?;
    }
    writer.end_object()?;

    if field_count < key_count {
        let missing = key_count - field_count;
        let message = format!(
            "line {}: row has {missing} fewer field(s) than the header; missing keys omitted",
            record.line()
        );
        context.warning(message);
    }
    if field_count > key_count {
        let extra = field_count - key_count;
        let location = Location {
            line: record.line(),
            column: key_count as u64 + 1,
        };
        let description =
            format!("row has {extra} more field(s) than the header; extra fields dropped");
        context.loss(name, location, description);
    }
    Ok(())
}

/// Tables (each as CSV) as one JSON file: one table as the array
/// `csv-to-json` makes of it, several as an object of those arrays keyed by
/// their names (the shape `xlsx-to-json` writes and `json-to-xlsx` reads).
pub fn tables_to_json(
    tables: &[(String, Vec<u8>)],
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let mut arrays: Vec<Vec<u8>> = Vec::with_capacity(tables.len());
    for (_, csv) in tables {
        let mut json = Vec::new();
        let mut source: &[u8] = csv;
        CSV_TO_JSON.convert(Input::Stream(&mut source), &mut json, context)?;
        arrays.push(json);
    }
    if let [only] = arrays.as_slice() {
        output.write_all(only)?;
        return Ok(());
    }
    let mut names = crate::converter::PartNames::default();
    let mut writer = crate::io::json::JsonWriter::new(&mut *output);
    writer.begin_object()?;
    for (index, ((name, _), json)) in tables.iter().zip(&arrays).enumerate() {
        // Keys stay unique: a repeated name is numbered.
        let key = names.stem(name, index);
        writer.key(&key)?;
        let text = String::from_utf8_lossy(json);
        writer.raw(text.trim_end())?;
    }
    writer.end_object()?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::ConvertOptions;
    use crate::event::{CollectingSink, Event};

    fn convert(input: &[u8]) -> (String, CollectingSink) {
        let options = ConvertOptions::default();
        let mut sink = CollectingSink::new();
        let mut output = Vec::new();
        {
            let mut context = Context::new(&mut sink, &options);
            let mut source: &[u8] = input;
            let converter = &CSV_TO_JSON;
            converter
                .convert(Input::Stream(&mut source), &mut output, &mut context)
                .unwrap();
        }
        (String::from_utf8(output).unwrap(), sink)
    }

    #[test]
    fn converts_rows_to_objects() {
        let (json, sink) = convert(b"name,age\nAda,36\nLin,29\n");
        assert_eq!(
            json,
            "[{\"name\":\"Ada\",\"age\":\"36\"},{\"name\":\"Lin\",\"age\":\"29\"}]"
        );
        assert!(sink.report().is_lossless());
    }

    #[test]
    fn empty_input_is_an_empty_array() {
        let (json, _) = convert(b"");
        assert_eq!(json, "[]");
    }

    #[test]
    fn header_only_is_an_empty_array() {
        let (json, _) = convert(b"a,b\n");
        assert_eq!(json, "[]");
    }

    #[test]
    fn short_row_omits_missing_keys_and_warns() {
        let (json, sink) = convert(b"a,b,c\n1,2\n");
        assert_eq!(json, "[{\"a\":\"1\",\"b\":\"2\"}]");
        let has_warning = sink
            .events()
            .iter()
            .any(|event| matches!(event, Event::Warning { .. }));
        assert!(has_warning);
        assert!(sink.report().is_lossless());
    }

    #[test]
    fn long_row_drops_extras_and_reports_loss() {
        let (json, sink) = convert(b"a,b\n1,2,3,4\n");
        assert_eq!(json, "[{\"a\":\"1\",\"b\":\"2\"}]");
        let report = sink.report();
        assert_eq!(report.losses.len(), 1);
        assert_eq!(report.losses[0].location.line, 2);
        assert!(report.losses[0].description.contains("2 more"));
    }

    #[test]
    fn values_are_escaped() {
        let (json, _) = convert(b"q\n\"he said \"\"hi\"\"\"\n");
        assert_eq!(json, "[{\"q\":\"he said \\\"hi\\\"\"}]");
    }

    #[test]
    fn declares_contract() {
        let converter = &CSV_TO_JSON;
        assert_eq!(converter.entry().name, "csv-to-json");
        assert_eq!(converter.entry().from.id, "csv");
        assert_eq!(converter.entry().to.id, "json");
        assert_eq!(converter.entry().fidelity, Fidelity::Lossless);
        assert_eq!(converter.entry().tier, Tier::Native);
    }
}
