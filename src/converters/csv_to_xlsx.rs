//! Delimited rows -> workbook: one sheet, streamed row by row.

use std::io::Write;

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Tier};
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
use crate::io::csv::{CsvReader, Record};
use crate::io::xlsx::XlsxWriter;

const PROGRESS_INTERVAL: u64 = 4096;
const FIDELITY_NOTE: &str = crate::converters::sheets::workbook_note!(
    "plain decimals of up to fifteen digits become numbers, ISO 8601 dates, dates and times, and times become dates shown in the same form, TRUE and FALSE become booleans, everything else stays text; one sheet, named by --sheet or Sheet1"
);

pub struct CsvToXlsx {
    pub name: &'static str,
    pub from: &'static Format,
    pub delimiter: u8,
}

pub static CSV_TO_XLSX: CsvToXlsx = CsvToXlsx {
    name: "csv-to-xlsx",
    from: &formats::CSV,
    delimiter: b',',
};

pub static TSV_TO_XLSX: CsvToXlsx = CsvToXlsx {
    name: "tsv-to-xlsx",
    from: &formats::TSV,
    delimiter: b'\t',
};

impl Converter for CsvToXlsx {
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
        let sheet_name = context.options.sheet.as_deref().unwrap_or("Sheet1");
        let mut writer = XlsxWriter::new(
            output,
            sheet_name,
            context.options.effort.unwrap_or_default(),
        )?;
        let mut record = Record::new();
        let mut count: u64 = 0;
        while reader.read_record(&mut record)? {
            writer.write_row(record.fields())?;
            count += 1;
            if count % PROGRESS_INTERVAL == 0 {
                context.progress(self.name, reader.bytes_consumed());
            }
        }
        let (sink, overflows) = writer.finish()?;
        sink.flush()?;
        crate::converters::sheets::report(self.name, overflows, context);
        Ok(())
    }
}

impl CsvToXlsx {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: &formats::XLSX,
            fidelity: Fidelity::Conditional(FIDELITY_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_contract() {
        assert_eq!(CSV_TO_XLSX.entry().name, "csv-to-xlsx");
        assert_eq!(TSV_TO_XLSX.entry().from.id, "tsv");
        assert_eq!(CSV_TO_XLSX.entry().to.id, "xlsx");
        assert_eq!(
            CSV_TO_XLSX.entry().fidelity,
            Fidelity::Conditional(FIDELITY_NOTE)
        );
    }
}
