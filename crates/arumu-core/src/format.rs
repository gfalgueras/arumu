//! Rows written as text in the formats a person pastes or saves: CSV, JSON, HTML, Markdown,
//! SQL and the rest. Used to copy rows from a grid and to export them.

use crate::transfer::hex;
use crate::{Dialect, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowFormat {
    Csv,
    /// Tab separated, which spreadsheets take when pasted.
    Tsv,
    Json,
    Html,
    Xml,
    Markdown,
    SqlInsert,
    Latex,
    Wiki,
    Php,
}

impl RowFormat {
    pub const ALL: [RowFormat; 10] = [
        RowFormat::Csv,
        RowFormat::Tsv,
        RowFormat::Json,
        RowFormat::Html,
        RowFormat::Xml,
        RowFormat::Markdown,
        RowFormat::SqlInsert,
        RowFormat::Latex,
        RowFormat::Wiki,
        RowFormat::Php,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RowFormat::Csv => "CSV",
            RowFormat::Tsv => "Tab separated",
            RowFormat::Json => "JSON",
            RowFormat::Html => "HTML",
            RowFormat::Xml => "XML",
            RowFormat::Markdown => "Markdown",
            RowFormat::SqlInsert => "SQL INSERT",
            RowFormat::Latex => "LaTeX",
            RowFormat::Wiki => "Wiki",
            RowFormat::Php => "PHP array",
        }
    }

    /// The file extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            RowFormat::Csv => "csv",
            RowFormat::Tsv => "tsv",
            RowFormat::Json => "json",
            RowFormat::Html => "html",
            RowFormat::Xml => "xml",
            RowFormat::Markdown => "md",
            RowFormat::SqlInsert => "sql",
            RowFormat::Latex => "tex",
            RowFormat::Wiki => "wiki",
            RowFormat::Php => "php",
        }
    }
}

/// What a value says as text; `None` for NULL.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Text(text) => Some(text.to_string()),
        Value::Binary(bytes) => Some(format!("0x{}", hex(bytes))),
    }
}

/// Whether a column type holds numbers, so that JSON writes them as numbers.
/// What rows are written as: one of the text formats, or an Excel workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Text(RowFormat),
    Xlsx,
}

impl Output {
    /// Every choice, in the order a list shows them.
    pub fn all() -> Vec<Output> {
        RowFormat::ALL
            .into_iter()
            .map(Output::Text)
            .chain([Output::Xlsx])
            .collect()
    }

    pub fn label(self) -> &'static str {
        match self {
            Output::Text(format) => format.label(),
            Output::Xlsx => "Excel (xlsx)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Output::Text(format) => format.extension(),
            Output::Xlsx => "xlsx",
        }
    }

    /// The bytes of a file holding `rows`.
    pub fn render<D: Dialect + ?Sized>(
        self,
        dialect: &D,
        table: &str,
        columns: &[String],
        numeric: &[bool],
        rows: &[&[Value]],
    ) -> crate::Result<Vec<u8>> {
        match self {
            Output::Text(format) => {
                Ok(format_rows(dialect, format, table, columns, numeric, rows).into_bytes())
            }
            Output::Xlsx => crate::xlsx::workbook(columns, numeric, rows),
        }
    }
}

/// Which columns of a result hold only numbers, for the formats that write them bare. A column
/// with nothing in it is not one.
pub fn guess_numeric(columns: &[String], rows: &[Vec<Value>]) -> Vec<bool> {
    (0..columns.len())
        .map(|at| {
            let mut seen = false;
            for row in rows {
                match row.get(at) {
                    Some(Value::Text(text)) => {
                        if !text.parse::<f64>().is_ok_and(f64::is_finite) {
                            return false;
                        }
                        seen = true;
                    }
                    Some(Value::Null) | None => {}
                    Some(Value::Binary(_)) => return false,
                }
            }
            seen
        })
        .collect()
}

pub fn is_numeric(column_type: &str) -> bool {
    let lower = column_type.trim().to_lowercase();
    [
        "int",
        "tinyint",
        "smallint",
        "mediumint",
        "bigint",
        "decimal",
        "numeric",
        "float",
        "double",
        "real",
        "serial",
        "number",
        "money",
    ]
    .iter()
    .any(|t| {
        lower.starts_with(t)
            && lower[t.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphabetic())
    }) && !lower.starts_with("interval")
        && !lower.starts_with("point")
}

fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A number JSON accepts as it is: no sign but a minus, no leading zeros, no `inf` or `nan`.
fn json_number(text: &str) -> bool {
    let body = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = body.split_once('.').unwrap_or((body, "0"));
    !whole.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && (whole == "0" || !whole.starts_with('0'))
        && !fraction.is_empty()
        && fraction.bytes().all(|b| b.is_ascii_digit())
}

fn html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn latex(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\textbackslash{}"),
            '&' | '%' | '$' | '#' | '_' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            '~' => out.push_str("\\textasciitilde{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn php(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// A field of delimited text, quoted when it holds the delimiter, a quote or a line break.
fn delimited(value: &Value, delimiter: char) -> String {
    let Some(text) = text(value) else {
        return String::new();
    };
    if text.contains([delimiter, '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// `rows` written in `format`. `table` names the table for the formats that need one, and
/// `numeric` says which columns hold numbers (missing means text).
pub fn format_rows<D: Dialect + ?Sized>(
    dialect: &D,
    format: RowFormat,
    table: &str,
    columns: &[String],
    numeric: &[bool],
    rows: &[&[Value]],
) -> String {
    let cell = |row: &[Value], at: usize| text(row.get(at).unwrap_or(&Value::Null));
    let mut out = String::new();
    match format {
        RowFormat::Csv | RowFormat::Tsv => {
            let (delimiter, joiner) = if format == RowFormat::Csv {
                (',', ",")
            } else {
                ('\t', "\t")
            };
            let head: Vec<String> = columns
                .iter()
                .map(|c| delimited(&Value::text(c.as_str()), delimiter))
                .collect();
            out += &head.join(joiner);
            out.push('\n');
            for row in rows {
                let fields: Vec<String> = row.iter().map(|v| delimited(v, delimiter)).collect();
                out += &fields.join(joiner);
                out.push('\n');
            }
        }
        RowFormat::Json => {
            out.push_str("[\n");
            for (index, row) in rows.iter().enumerate() {
                let fields: Vec<String> = columns
                    .iter()
                    .enumerate()
                    .map(|(at, name)| {
                        let value = match cell(row, at) {
                            None => "null".to_owned(),
                            Some(t) if numeric.get(at) == Some(&true) && json_number(&t) => t,
                            Some(t) => json_string(&t),
                        };
                        format!("{}: {value}", json_string(name))
                    })
                    .collect();
                out += &format!("  {{{}}}", fields.join(", "));
                out.push_str(if index + 1 < rows.len() { ",\n" } else { "\n" });
            }
            out.push(']');
            out.push('\n');
        }
        RowFormat::Html => {
            out.push_str("<table>\n  <thead>\n    <tr>");
            for name in columns {
                out += &format!("<th>{}</th>", html(name));
            }
            out.push_str("</tr>\n  </thead>\n  <tbody>\n");
            for row in rows {
                out.push_str("    <tr>");
                for at in 0..columns.len() {
                    out += &format!(
                        "<td>{}</td>",
                        cell(row, at).map_or(String::new(), |t| html(&t))
                    );
                }
                out.push_str("</tr>\n");
            }
            out.push_str("  </tbody>\n</table>\n");
        }
        RowFormat::Xml => {
            out += &format!(
                "<?xml version=\"1.0\"?>\n<table_data name=\"{}\">\n",
                html(table)
            );
            for row in rows {
                out.push_str("  <row>\n");
                for (at, name) in columns.iter().enumerate() {
                    match cell(row, at) {
                        Some(t) => {
                            out += &format!(
                                "    <field name=\"{}\">{}</field>\n",
                                html(name),
                                html(&t)
                            )
                        }
                        None => {
                            out += &format!("    <field name=\"{}\" null=\"true\" />\n", html(name))
                        }
                    }
                }
                out.push_str("  </row>\n");
            }
            out.push_str("</table_data>\n");
        }
        RowFormat::Markdown => {
            let escape = |t: &str| t.replace('|', "\\|").replace(['\n', '\r'], " ");
            let head: Vec<String> = columns.iter().map(|c| escape(c)).collect();
            out += &format!("| {} |\n", head.join(" | "));
            out += &format!("| {} |\n", vec!["---"; columns.len()].join(" | "));
            for row in rows {
                let fields: Vec<String> = (0..columns.len())
                    .map(|at| cell(row, at).map_or("NULL".to_owned(), |t| escape(&t)))
                    .collect();
                out += &format!("| {} |\n", fields.join(" | "));
            }
        }
        RowFormat::SqlInsert => {
            let names: Vec<String> = columns
                .iter()
                .map(|c| dialect.escape_identifier(c))
                .collect();
            let table = dialect.escape_identifier(table);
            for row in rows {
                let values: Vec<String> = (0..columns.len())
                    .map(|at| match row.get(at).unwrap_or(&Value::Null) {
                        Value::Null => "NULL".to_owned(),
                        Value::Text(t) => dialect.escape_literal(t),
                        Value::Binary(b) => dialect.binary_literal(b),
                    })
                    .collect();
                out += &format!(
                    "INSERT INTO {table} ({}) VALUES ({});\n",
                    names.join(", "),
                    values.join(", ")
                );
            }
        }
        RowFormat::Latex => {
            out += &format!(
                "\\begin{{tabular}}{{{}|}}\n\\hline\n",
                "|l".repeat(columns.len())
            );
            let head: Vec<String> = columns.iter().map(|c| latex(c)).collect();
            out += &format!("{} \\\\\n\\hline\n", head.join(" & "));
            for row in rows {
                let fields: Vec<String> = (0..columns.len())
                    .map(|at| cell(row, at).map_or(String::new(), |t| latex(&t)))
                    .collect();
                out += &format!("{} \\\\\n", fields.join(" & "));
            }
            out.push_str("\\hline\n\\end{tabular}\n");
        }
        RowFormat::Wiki => {
            let one_line = |t: &str| t.replace(['\n', '\r'], " ");
            out.push_str("{| class=\"wikitable\"\n");
            let head: Vec<String> = columns.iter().map(|c| one_line(c)).collect();
            out += &format!("! {}\n", head.join(" !! "));
            for row in rows {
                out.push_str("|-\n");
                let fields: Vec<String> = (0..columns.len())
                    .map(|at| cell(row, at).map_or(String::new(), |t| one_line(&t)))
                    .collect();
                out += &format!("| {}\n", fields.join(" || "));
            }
            out.push_str("|}\n");
        }
        RowFormat::Php => {
            out.push_str("$data = array(\n");
            for row in rows {
                let fields: Vec<String> = columns
                    .iter()
                    .enumerate()
                    .map(|(at, name)| {
                        let value = cell(row, at).map_or("null".to_owned(), |t| php(&t));
                        format!("{} => {value}", php(name))
                    })
                    .collect();
                out += &format!("  array({}),\n", fields.join(", "));
            }
            out.push_str(");\n");
        }
    }
    out
}

/// A hex dump of the first `limit` bytes, sixteen to a line, with the offset and the text.
pub fn hex_dump(bytes: &[u8], limit: usize) -> String {
    let mut out = String::new();
    for (line, chunk) in bytes
        .iter()
        .take(limit)
        .collect::<Vec<_>>()
        .chunks(16)
        .enumerate()
    {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{:02X}", **b)).collect();
        let text: String = chunk
            .iter()
            .map(|b| {
                if (0x20..0x7f).contains(*b) {
                    **b as char
                } else {
                    '.'
                }
            })
            .collect();
        out += &format!("{:08X}  {:<47}  {text}\n", line * 16, hex.join(" "));
    }
    if bytes.len() > limit {
        out += &format!("… {} more bytes\n", bytes.len() - limit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::Syntax;

    struct Plain;
    impl Dialect for Plain {
        fn escape_identifier(&self, name: &str) -> String {
            format!("`{}`", name.replace('`', "``"))
        }
        fn escape_literal(&self, value: &str) -> String {
            format!("'{}'", value.replace('\'', "''"))
        }
        fn placeholder(&self, _: usize) -> String {
            "?".into()
        }
        fn syntax(&self) -> Syntax {
            Syntax::MySql
        }
    }

    fn sample() -> (Vec<String>, Vec<Vec<Value>>) {
        (
            vec!["id".into(), "name".into()],
            vec![
                vec![Value::text("1"), Value::text("a \"b\", <c>")],
                vec![Value::text("2"), Value::Null],
            ],
        )
    }

    fn write(format: RowFormat) -> String {
        let (columns, rows) = sample();
        let refs: Vec<&[Value]> = rows.iter().map(|r| r.as_slice()).collect();
        format_rows(&Plain, format, "t", &columns, &[true, false], &refs)
    }

    #[test]
    fn writes_every_format() {
        assert_eq!(
            write(RowFormat::Csv),
            "id,name\n1,\"a \"\"b\"\", <c>\"\n2,\n"
        );
        assert_eq!(
            write(RowFormat::Tsv),
            "id\tname\n1\t\"a \"\"b\"\", <c>\"\n2\t\n"
        );
        assert_eq!(
            write(RowFormat::Json),
            "[\n  {\"id\": 1, \"name\": \"a \\\"b\\\", <c>\"},\n  {\"id\": 2, \"name\": null}\n]\n"
        );
        let html = write(RowFormat::Html);
        assert!(
            html.contains("<td>a &quot;b&quot;, &lt;c&gt;</td>"),
            "{html}"
        );
        assert!(html.contains("<th>id</th>") && html.contains("<td></td>"));
        let xml = write(RowFormat::Xml);
        assert!(
            xml.contains("<table_data name=\"t\">") && xml.contains("null=\"true\""),
            "{xml}"
        );
        assert_eq!(
            write(RowFormat::Markdown),
            "| id | name |\n| --- | --- |\n| 1 | a \"b\", <c> |\n| 2 | NULL |\n"
        );
        assert_eq!(
            write(RowFormat::SqlInsert),
            "INSERT INTO `t` (`id`, `name`) VALUES ('1', 'a \"b\", <c>');\nINSERT INTO `t` (`id`, `name`) VALUES ('2', NULL);\n"
        );
        let tex = write(RowFormat::Latex);
        assert!(
            tex.starts_with("\\begin{tabular}{|l|l|}") && tex.contains("1 & a \"b\", <c> \\\\"),
            "{tex}"
        );
        assert!(write(RowFormat::Wiki).contains("| 1 || a \"b\", <c>\n"));
        assert!(write(RowFormat::Php).contains("array('id' => '1', 'name' => 'a \"b\", <c>'),"));
    }

    #[test]
    fn json_numbers_only_where_they_are_valid() {
        let columns = vec!["n".to_owned()];
        let one = |v: &str| {
            let rows = [vec![Value::text(v)]];
            let refs: Vec<&[Value]> = rows.iter().map(|r| r.as_slice()).collect();
            format_rows(&Plain, RowFormat::Json, "t", &columns, &[true], &refs)
        };
        assert!(one("12").contains(": 12}"));
        assert!(one("-1.5").contains(": -1.5}"));
        // Not numbers JSON can hold, so they stay text.
        assert!(one("012").contains(": \"012\"}"));
        assert!(one("NaN").contains(": \"NaN\"}"));
        assert!(one("1e5").contains(": \"1e5\"}"));
        assert!(
            is_numeric("int(11) unsigned") && is_numeric("DECIMAL(10,2)") && is_numeric("bigint")
        );
        assert!(!is_numeric("varchar(10)") && !is_numeric("interval") && !is_numeric("point"));
    }

    #[test]
    fn dumps_bytes_in_hex_and_text() {
        let dump = hex_dump(b"Hello, world!\x00\x01 and more", 20);
        let first = dump.lines().next().unwrap();
        assert!(first.starts_with("00000000  48 65 6C 6C 6F"), "{first}");
        assert!(first.ends_with("Hello, world!.. "), "{first:?}");
        assert_eq!(
            dump.lines().nth(1).unwrap().split("  ").next(),
            Some("00000010")
        );
        assert!(dump.ends_with("… 4 more bytes\n"), "{dump}");
        assert_eq!(hex_dump(b"", 10), "");
    }

    #[test]
    fn guesses_which_result_columns_are_numbers() {
        let columns = vec![
            "a".to_owned(),
            "b".to_owned(),
            "c".to_owned(),
            "d".to_owned(),
        ];
        let rows = vec![
            vec![Value::text("1"), Value::text("1"), Value::Null, Value::Null],
            vec![
                Value::text("2.5"),
                Value::text("x"),
                Value::Null,
                Value::text("7"),
            ],
        ];
        // Only numbers; a word among them; nothing at all; a number and NULLs.
        assert_eq!(guess_numeric(&columns, &rows), [true, false, false, true]);
        assert_eq!(guess_numeric(&columns, &[]), [false; 4]);
    }
}
