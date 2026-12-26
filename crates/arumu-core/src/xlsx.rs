//! Rows as an Excel workbook (`.xlsx`): a zip of a few XML parts, with one sheet.

use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;

use crate::{Error, Result, Value};

/// The name of the column at `index`: A, B, … Z, AA, AB, …
fn letters(mut index: usize) -> String {
    let mut name = String::new();
    loop {
        name.insert(0, (b'A' + (index % 26) as u8) as char);
        if index < 26 {
            return name;
        }
        index = index / 26 - 1;
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // XML has no place for most control characters.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

fn text_cell(at: &str, text: &str) -> String {
    format!(
        "<c r=\"{at}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
        escape(text)
    )
}

/// The workbook, with the column names as the first row. A cell of a numeric column that reads as
/// a number is a number, any other is text, and NULL is left empty.
pub fn workbook(columns: &[String], numeric: &[bool], rows: &[&[Value]]) -> Result<Vec<u8>> {
    let mut sheet = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>",
    );
    sheet.push_str("<row r=\"1\">");
    for (c, name) in columns.iter().enumerate() {
        sheet.push_str(&text_cell(&format!("{}1", letters(c)), name));
    }
    sheet.push_str("</row>");
    for (r, row) in rows.iter().enumerate() {
        let number = r + 2;
        sheet.push_str(&format!("<row r=\"{number}\">"));
        for (c, value) in row.iter().enumerate() {
            let at = format!("{}{number}", letters(c));
            match value {
                Value::Null => {}
                Value::Text(text) => {
                    let as_number = numeric.get(c).copied().unwrap_or(false)
                        && text.parse::<f64>().is_ok_and(f64::is_finite);
                    if as_number {
                        sheet.push_str(&format!("<c r=\"{at}\"><v>{text}</v></c>"));
                    } else {
                        sheet.push_str(&text_cell(&at, text));
                    }
                }
                Value::Binary(bytes) => sheet.push_str(&text_cell(
                    &at,
                    &format!("0x{}", crate::transfer::hex(bytes)),
                )),
            }
        }
        sheet.push_str("</row>");
    }
    sheet.push_str("</sheetData></worksheet>");

    const TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
        <Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
        </Types>";
    const ROOT: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
        </Relationships>";
    const BOOK: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
        <sheets><sheet name=\"Sheet1\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>";
    const BOOK_RELS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
        </Relationships>";

    let zipped = |e: zip::result::ZipError| Error::Invalid(format!("xlsx: {e}"));
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, body) in [
        ("[Content_Types].xml", TYPES),
        ("_rels/.rels", ROOT),
        ("xl/workbook.xml", BOOK),
        ("xl/_rels/workbook.xml.rels", BOOK_RELS),
        ("xl/worksheets/sheet1.xml", sheet.as_str()),
    ] {
        zip.start_file(name, options).map_err(zipped)?;
        zip.write_all(body.as_bytes())?;
    }
    Ok(zip.finish().map_err(zipped)?.into_inner())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    #[test]
    fn names_columns_like_a_spreadsheet() {
        assert_eq!(
            [0, 1, 25, 26, 27, 51, 52, 701, 702].map(letters),
            ["A", "B", "Z", "AA", "AB", "AZ", "BA", "ZZ", "AAA"]
        );
    }

    #[test]
    fn writes_a_sheet_that_can_be_read_back() {
        let columns = vec!["id".to_owned(), "note <b>".to_owned()];
        let rows = [
            vec![Value::text("7"), Value::text("a & b")],
            vec![Value::text("8.5"), Value::Null],
            vec![Value::text("x"), Value::Binary(vec![1, 255].into())],
        ];
        let borrowed: Vec<&[Value]> = rows.iter().map(Vec::as_slice).collect();
        let bytes = workbook(&columns, &[true, false], &borrowed).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut sheet = String::new();
        zip.by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut sheet)
            .unwrap();
        assert!(sheet.contains("<c r=\"A2\"><v>7</v></c>"), "{sheet}");
        assert!(sheet.contains("<c r=\"A3\"><v>8.5</v></c>"), "{sheet}");
        // Not a number in a numeric column: text. NULL: no cell. Text is escaped.
        assert!(sheet.contains("<c r=\"A4\" t=\"inlineStr\">"), "{sheet}");
        assert!(!sheet.contains("r=\"B3\""), "{sheet}");
        assert!(
            sheet.contains("a &amp; b") && sheet.contains("note &lt;b&gt;"),
            "{sheet}"
        );
        assert!(sheet.contains("0x01FF"), "{sheet}");
        for part in [
            "[Content_Types].xml",
            "_rels/.rels",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
        ] {
            assert!(zip.by_name(part).is_ok(), "{part}");
        }
    }
}
