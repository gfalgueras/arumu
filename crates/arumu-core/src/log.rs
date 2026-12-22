//! The last statements sent to any server, for the log panel.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{Local, NaiveTime};

const CAPACITY: usize = 500;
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

pub(crate) fn record(sql: &str, duration: Duration, error: Option<String>) {
    let end = sql
        .char_indices()
        .nth(MAX_SQL_CHARS)
        .map_or(sql.len(), |(i, _)| i);
    let mut lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
    if lines.len() == CAPACITY {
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
