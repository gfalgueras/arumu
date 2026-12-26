//! The last statements sent to any server, for the log panel.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{Local, NaiveTime};

/// How many lines the panel keeps, unless the settings say otherwise.
pub const DEFAULT_CAPACITY: usize = 500;
/// The file of the log is started again when it grows past this.
const FILE_LIMIT: u64 = 1 << 20;
const MAX_SQL_CHARS: usize = 300;

#[derive(Debug, Clone)]
pub struct LogLine {
    /// When it finished, on this computer's clock.
    pub time: NaiveTime,
    pub sql: String,
    pub duration: Duration,
    pub error: Option<String>,
}

static LINES: Mutex<VecDeque<LogLine>> = Mutex::new(VecDeque::new());
static VERSION: AtomicU64 = AtomicU64::new(0);
static CAPACITY: AtomicUsize = AtomicUsize::new(DEFAULT_CAPACITY);
static FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// How many lines are kept (zero for the default), and the file every statement is also
/// written to, if any. When the file passes a megabyte it becomes `<file>.1`, the one before
/// that one is lost, and a new one starts.
pub fn configure(capacity: usize, file: Option<PathBuf>) {
    let capacity = if capacity == 0 {
        DEFAULT_CAPACITY
    } else {
        capacity
    };
    CAPACITY.store(capacity, Ordering::SeqCst);
    let mut lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
    while lines.len() > capacity {
        lines.pop_front();
    }
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = file;
    VERSION.fetch_add(1, Ordering::SeqCst);
}

fn write_to_file(sql: &str, duration: Duration, error: Option<&str>) {
    let Some(path) = FILE.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
        return;
    };
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > FILE_LIMIT) {
        let mut old = path.clone().into_os_string();
        old.push(".1");
        let _ = std::fs::rename(&path, old);
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    let single_line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let outcome = error.map_or_else(|| "ok".to_owned(), |e| format!("error: {e}"));
    let _ = writeln!(
        file,
        "{}\t{} ms\t{outcome}\t{single_line}",
        Local::now().format("%Y-%m-%d %H:%M:%S"),
        duration.as_millis()
    );
}

pub(crate) fn record(sql: &str, duration: Duration, error: Option<String>) {
    write_to_file(sql, duration, error.as_deref());
    let end = sql
        .char_indices()
        .nth(MAX_SQL_CHARS)
        .map_or(sql.len(), |(i, _)| i);
    let mut lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
    while lines.len() >= CAPACITY.load(Ordering::SeqCst) {
        lines.pop_front();
    }
    lines.push_back(LogLine {
        time: Local::now().time(),
        sql: sql[..end].to_owned(),
        duration,
        error,
    });
    VERSION.fetch_add(1, Ordering::SeqCst);
}

/// Changes whenever a line is added or the log is cleared.
pub fn version() -> u64 {
    VERSION.load(Ordering::SeqCst)
}

/// Newest first.
pub fn lines() -> Vec<LogLine> {
    LINES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .rev()
        .cloned()
        .collect()
}

pub fn clear() {
    LINES.lock().unwrap_or_else(|e| e.into_inner()).clear();
    VERSION.fetch_add(1, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_lines_and_writes_a_file_that_rotates() {
        let dir = std::env::temp_dir().join(format!("arumu-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("queries.log");
        configure(3, Some(file.clone()));
        for n in 0..5 {
            record(
                &format!("SELECT   {n}\nFROM logged_by_the_test"),
                Duration::from_millis(2),
                (n == 4).then(|| "boom".to_owned()),
            );
        }
        // Other tests record too, so only what is certain is asserted.
        assert!(lines().len() <= 3);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("SELECT 3 FROM logged_by_the_test"), "{text}");
        assert!(text.contains("error: boom\tSELECT 4 FROM"), "{text}");
        // A file that passed the limit is set aside and started again.
        std::fs::write(&file, vec![b'x'; FILE_LIMIT as usize + 1]).unwrap();
        record("SELECT after", Duration::ZERO, None);
        assert!(dir.join("queries.log.1").exists());
        let fresh = std::fs::read_to_string(&file).unwrap();
        assert!(
            fresh.contains("SELECT after") && fresh.len() < 200,
            "{fresh}"
        );
        configure(0, None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
