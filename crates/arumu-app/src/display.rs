//! How the grids show their values and the editor looks: the options of Settings that every
//! grid and editor reads.

use std::cell::RefCell;
use std::rc::Rc;

use arumu_core::storage::Settings;

/// What the settings say about showing a value; read by the cells as they are drawn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Display {
    /// `red`, `orange`, `green`, `blue`, or empty for a dim text colour.
    pub null_color: String,
    pub thousands: bool,
    /// `dmy`, `mdy`, `dots`, or empty for the date as it is stored.
    pub date_format: String,
    pub row_numbers: bool,
    pub plain_rows: bool,
    pub bold_keys: bool,
    /// In pixels; zero for the default.
    pub grid_font_size: u32,
    pub editor_font: String,
    pub editor_font_size: u32,
    pub tab_width: u32,
    pub hard_tabs: bool,
    pub hide_line_numbers: bool,
    pub hide_indent_guides: bool,
    pub no_wrap: bool,
    pub show_whitespace: bool,
}

// The window lives on one thread, and so does what it shows; a thread of its own for each test
// keeps them from changing each other's grids.
thread_local! {
    static CURRENT: RefCell<Rc<Display>> = RefCell::new(Rc::new(Display::default()));
}

pub const NULL_COLORS: [&str; 5] = ["", "red", "orange", "green", "blue"];
pub const DATE_FORMATS: [&str; 4] = ["", "dmy", "mdy", "dots"];

/// What the settings ask for.
pub fn set(settings: &Settings) {
    let display = Display {
        null_color: settings.null_color.clone(),
        thousands: settings.thousands,
        date_format: settings.date_format.clone(),
        row_numbers: settings.row_numbers,
        plain_rows: settings.plain_rows,
        bold_keys: settings.bold_keys,
        grid_font_size: settings.grid_font_size,
        editor_font: settings.editor_font.clone(),
        editor_font_size: settings.editor_font_size,
        tab_width: settings.tab_width,
        hard_tabs: settings.hard_tabs,
        hide_line_numbers: settings.hide_line_numbers,
        hide_indent_guides: settings.hide_indent_guides,
        no_wrap: settings.no_wrap,
        show_whitespace: settings.show_whitespace,
    };
    CURRENT.with(|current| *current.borrow_mut() = Rc::new(display));
}

/// Shared, so that a cell can ask for it without copying the strings in it.
pub fn current() -> Rc<Display> {
    CURRENT.with(|current| current.borrow().clone())
}

/// `1234567.5` as `1,234,567.5`; anything that is not a plain number stays as it is.
pub fn with_thousands(text: &str) -> Option<String> {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (whole, fraction) = match rest.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (rest, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    // A leading zero is a code (a postcode, a phone number), not a quantity.
    if !digits(whole)
        || whole.len() < 4
        || whole.starts_with('0')
        || fraction.is_some_and(|f| !digits(f))
    {
        return None;
    }
    let mut grouped = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    Some(match fraction {
        Some(fraction) => format!("{sign}{grouped}.{fraction}"),
        None => format!("{sign}{grouped}"),
    })
}

/// `2024-03-09` or `2024-03-09 13:45:00` written in `format`; anything else stays as it is.
pub fn with_date_format(text: &str, format: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let shaped = |at: usize, digits: usize| {
        bytes
            .get(at..at + digits)
            .is_some_and(|d| d.iter().all(u8::is_ascii_digit))
    };
    if bytes.len() < 10
        || !(shaped(0, 4) && bytes[4] == b'-' && shaped(5, 2) && bytes[7] == b'-' && shaped(8, 2))
        || bytes.len() > 10 && !matches!(bytes[10], b' ' | b'T')
    {
        return None;
    }
    let (year, month, day) = (&text[..4], &text[5..7], &text[8..10]);
    let rest = &text[10..];
    let date = match format {
        "dmy" => format!("{day}/{month}/{year}"),
        "mdy" => format!("{month}/{day}/{year}"),
        "dots" => format!("{day}.{month}.{year}"),
        _ => return None,
    };
    Some(format!("{date}{rest}"))
}

/// The text a cell shows for `text`, with the options applied.
pub fn shown(text: &str, display: &Display) -> Option<String> {
    if display.thousands
        && let Some(grouped) = with_thousands(text)
    {
        return Some(grouped);
    }
    if !display.date_format.is_empty() {
        return with_date_format(text, &display.date_format);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_thousands_of_plain_numbers_only() {
        assert_eq!(
            with_thousands("1234567.50").as_deref(),
            Some("1,234,567.50")
        );
        assert_eq!(with_thousands("-1000").as_deref(), Some("-1,000"));
        assert_eq!(with_thousands("999"), None);
        assert_eq!(with_thousands("07001"), None);
        assert_eq!(with_thousands("12a456"), None);
        assert_eq!(with_thousands("1234.x"), None);
        assert_eq!(with_thousands("1e10"), None);
    }

    #[test]
    fn rewrites_dates_and_leaves_the_time() {
        assert_eq!(
            with_date_format("2024-03-09", "dmy").as_deref(),
            Some("09/03/2024")
        );
        assert_eq!(
            with_date_format("2024-03-09 13:45:00", "mdy").as_deref(),
            Some("03/09/2024 13:45:00")
        );
        assert_eq!(
            with_date_format("2024-03-09T01:02:03", "dots").as_deref(),
            Some("09.03.2024T01:02:03")
        );
        assert_eq!(with_date_format("2024-03-09x", "dmy"), None);
        assert_eq!(with_date_format("12-03-2024", "dmy"), None);
        assert_eq!(with_date_format("2024-03-09", ""), None);
    }
}
