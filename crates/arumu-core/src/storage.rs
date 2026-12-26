//! The files in `~/.arumu`, shared with the Electron app until it is removed.
//! Fields this version does not use are preserved when a file is rewritten.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Local, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::{ConnectionConfig, QueryOutput, Result, StatementRun};

const HISTORY_LIMIT: usize = 500;
/// Serializes the read-modify-write of the history between query tabs.
static HISTORY_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub sql: String,
    pub database: Option<String>,
    pub server_name: String,
    /// RFC 3339, in UTC.
    pub executed_at: String,
    /// Milliseconds.
    pub duration: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub other: Map<String, Json>,
}

impl HistoryEntry {
    pub fn new(sql: &str, server_name: &str, database: Option<&str>) -> Self {
        let now = Utc::now();
        HistoryEntry {
            id: format!("{}", now.timestamp_micros()),
            sql: sql.to_owned(),
            database: database.map(str::to_owned),
            server_name: server_name.to_owned(),
            executed_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
            ..Default::default()
        }
    }

    /// One entry per statement that ran.
    pub fn for_runs(
        statements: &[String],
        runs: &[StatementRun],
        server_name: &str,
        database: Option<&str>,
    ) -> Vec<Self> {
        statements
            .iter()
            .zip(runs)
            .enumerate()
            .map(|(i, (sql, run))| {
                let mut entry = HistoryEntry::new(sql, server_name, database);
                entry.id = format!("{}_{i}", entry.id);
                entry.duration = millis(run.duration);
                match &run.outcome {
                    Ok(outputs) => entry.row_count = Some(row_count(outputs)),
                    Err(error) => entry.error = Some(error.to_string()),
                }
                entry
            })
            .collect()
    }

    /// `executed_at` in the local time zone, or as stored if it cannot be read.
    pub fn local_time(&self) -> String {
        DateTime::parse_from_rfc3339(&self.executed_at).map_or_else(
            |_| self.executed_at.clone(),
            |t| {
                t.with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            },
        )
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Rows returned, or rows affected if the statement returned none.
fn row_count(outputs: &[QueryOutput]) -> u64 {
    let returned = outputs.iter().filter_map(|o| match o {
        QueryOutput::Rows(rows) => Some(rows.rows.len() as u64),
        QueryOutput::Done { .. } => None,
    });
    let affected = outputs.iter().map(|o| match o {
        QueryOutput::Done { affected_rows, .. } => *affected_rows,
        QueryOutput::Rows(_) => 0,
    });
    returned
        .reduce(|a, b| a + b)
        .unwrap_or_else(|| affected.sum())
}

/// A query tab, as kept in `state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTab {
    pub id: String,
    pub name: String,
    pub query: String,
    /// Kept at the front, and not closed by accident.
    pub pinned: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TabState {
    pub query_tabs: Vec<SavedTab>,
    /// A tab id, or `data`.
    pub active_tab: String,
}

/// What was open, restored at the next start.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionState {
    pub active_server_names: Vec<String>,
    pub selected_server_name: Option<String>,
    /// `server:database`.
    pub expanded_database_ids: Vec<String>,
    pub db_filter: String,
    pub table_filter: String,
    pub sidebar_width: Option<f32>,
    pub query_editor_height: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub sql: String,
    /// RFC 3339, in UTC.
    pub created_at: String,
}

impl Snippet {
    pub fn new(name: &str, sql: &str) -> Self {
        let now = Utc::now();
        Snippet {
            id: now.timestamp_micros().to_string(),
            name: name.to_owned(),
            sql: sql.to_owned(),
            created_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        }
    }
}

/// `settings.json`. Empty strings mean the default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// `auto`, `en`, `es`, `ca` or `fr`.
    pub language: String,
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// `standard` or `compact`.
    pub menu_density: String,
    pub hotkeys: Hotkeys,
    /// How the grids show values: `red`, `orange`, `green`, `blue` for NULL, or empty for dim.
    pub null_color: String,
    /// Group the digits of big numbers.
    pub thousands: bool,
    /// `dmy`, `mdy`, `dots`, or empty for dates as they are stored.
    pub date_format: String,
    pub row_numbers: bool,
    /// No alternating background in the rows of a grid.
    pub plain_rows: bool,
    /// Primary-key columns have bold headers.
    pub bold_keys: bool,
    /// Pixels; zero for the default size.
    pub grid_font_size: u32,
    /// The editor of queries: font family (empty for the theme's) and size in pixels.
    pub editor_font: String,
    pub editor_font_size: u32,
    /// Spaces in a tab; zero for the default.
    pub tab_width: u32,
    pub hard_tabs: bool,
    pub hide_line_numbers: bool,
    pub hide_indent_guides: bool,
    /// New tabs do not wrap long lines.
    pub no_wrap: bool,
    /// New tabs show the spaces and tabs.
    pub show_whitespace: bool,
    /// How many statements the log panel keeps; zero for the default.
    pub log_size: u32,
    /// Also write every statement to `queries.log`.
    pub log_to_file: bool,
    /// Ask before the window closes.
    pub confirm_close: bool,
    /// Do not reconnect to the servers that were open last time.
    pub forget_session: bool,
    #[serde(flatten)]
    pub other: Map<String, Json>,
}

/// Written like `Ctrl+Shift+T`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Hotkeys {
    pub close_tab: String,
    pub execute_all: String,
    pub execute_statement: String,
    pub new_tab: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Hotkeys {
            close_tab: "Ctrl+W".into(),
            execute_all: "F9".into(),
            execute_statement: "Shift+F9".into(),
            new_tab: "Ctrl+T".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedConnection {
    pub name: String,
    #[serde(rename = "type")]
    pub engine: String,
    pub config: SavedConfig,
    #[serde(flatten)]
    pub other: Map<String, Json>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SavedConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// `enc:…` values were encrypted by Electron and are left untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    /// The database file of an SQLite connection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    /// Seconds to wait for the server when connecting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_timeout: Option<u64>,
    /// Seconds a statement may take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_timeout: Option<u64>,
    /// The SSH server to go through.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_user: Option<String>,
    /// A private key file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_key: Option<String>,
    /// `off`, `encrypted` or `verified`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssl: Option<String>,
    /// A file of certificates to trust.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssl_ca: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compress: Option<bool>,
    /// Statements run when a connection opens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_script: Option<String>,
    /// Comma-separated database names to hide from the sidebar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_filter: Option<String>,
    #[serde(flatten)]
    pub other: Map<String, Json>,
}

/// The colours a connection can be marked with, by the name written in the file.
pub const CONNECTION_COLORS: [&str; 5] = ["red", "orange", "green", "blue", "purple"];

impl SavedConnection {
    /// The colour the connection is marked with, one of [`CONNECTION_COLORS`].
    pub fn color(&self) -> Option<&str> {
        self.other
            .get("color")
            .and_then(Json::as_str)
            .filter(|c| CONNECTION_COLORS.contains(c))
    }

    pub fn set_color(&mut self, color: Option<&str>) {
        match color {
            Some(color) => self
                .other
                .insert("color".into(), Json::String(color.into())),
            None => self.other.remove("color"),
        };
    }

    /// A note about the connection.
    pub fn comment(&self) -> Option<&str> {
        self.other
            .get("comment")
            .and_then(Json::as_str)
            .filter(|c| !c.is_empty())
    }

    pub fn set_comment(&mut self, comment: &str) {
        if comment.is_empty() {
            self.other.remove("comment");
        } else {
            self.other
                .insert("comment".into(), Json::String(comment.into()));
        }
    }

    /// Whether the connection opens when the application starts.
    pub fn connects_on_start(&self) -> bool {
        self.other
            .get("connectOnStart")
            .and_then(Json::as_bool)
            .unwrap_or(false)
    }

    pub fn set_connects_on_start(&mut self, on: bool) {
        if on {
            self.other.insert("connectOnStart".into(), Json::Bool(true));
        } else {
            self.other.remove("connectOnStart");
        }
    }

    /// Whether the password is typed each time the connection is opened, and never kept.
    pub fn asks_password(&self) -> bool {
        self.other
            .get("askPassword")
            .and_then(Json::as_bool)
            .unwrap_or(false)
    }

    pub fn set_asks_password(&mut self, on: bool) {
        if on {
            self.other.insert("askPassword".into(), Json::Bool(true));
        } else {
            self.other.remove("askPassword");
        }
    }

    /// The password, if the file holds it in a form that can be read here.
    pub fn plaintext_password(&self) -> Option<&str> {
        self.config
            .password
            .as_deref()
            .filter(|p| !p.is_empty() && !p.starts_with("enc:"))
    }

    pub fn connection_config(&self, password: String) -> ConnectionConfig {
        ConnectionConfig {
            host: self.config.host.clone(),
            port: self.config.port,
            user: self.config.user.clone(),
            password,
            database: self.config.database.clone().filter(|d| !d.is_empty()),
            connect_timeout: self.config.connect_timeout.unwrap_or(0),
            query_timeout: self.config.query_timeout.unwrap_or(0),
            startup: self.config.startup_script.clone().unwrap_or_default(),
            ssl: crate::SslMode::from_word(self.config.ssl.as_deref().unwrap_or_default()),
            ssl_ca: self.config.ssl_ca.clone().unwrap_or_default(),
            compress: self.config.compress.unwrap_or(false),
            ssh_host: self.config.ssh_host.clone().unwrap_or_default(),
            ssh_port: self.config.ssh_port.unwrap_or(22),
            ssh_user: self.config.ssh_user.clone().unwrap_or_default(),
            ssh_key: self.config.ssh_key.clone().unwrap_or_default(),
            ssh_known_hosts: String::new(),
            tunnel: None,
            // The Electron app fell back to the host field.
            file_path: self
                .config
                .file_path
                .clone()
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| self.config.host.clone()),
        }
    }

    pub fn is_hidden(&self, database: &str) -> bool {
        self.config.default_filter.as_deref().is_some_and(|f| {
            f.split(',')
                .any(|h| h.trim().eq_ignore_ascii_case(database))
        })
    }
}

#[derive(Debug, Clone)]
pub struct Storage {
    dir: PathBuf,
}

impl Storage {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Storage { dir: dir.into() }
    }

    /// `$ARUMU_DIR`, or else `~/.arumu`.
    pub fn default_location() -> Option<Self> {
        std::env::var_os("ARUMU_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".arumu")))
            .map(Storage::new)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Newest first.
    pub fn history(&self) -> Result<Vec<HistoryEntry>> {
        Ok(self.read_json("query_history.json")?.unwrap_or_default())
    }

    /// Records `entries`, given in execution order.
    pub fn add_history(&self, entries: Vec<HistoryEntry>) -> Result<()> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut history = self.history()?;
        history.splice(0..0, entries.into_iter().rev());
        history.truncate(HISTORY_LIMIT);
        self.write_json("query_history.json", &history)
    }

    pub fn clear_history(&self) -> Result<()> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.write_json("query_history.json", &Vec::<HistoryEntry>::new())
    }

    /// `None` if no tabs have been saved yet.
    pub fn tabs(&self) -> Result<Option<TabState>> {
        match self.read_json::<Map<String, Json>>("state.json")? {
            Some(state) if state.contains_key("queryTabs") => {
                Ok(Some(serde_json::from_value(Json::Object(state))?))
            }
            _ => Ok(None),
        }
    }

    /// Updates the tabs in `state.json`, keeping everything else in it.
    pub fn save_tabs(&self, tabs: &TabState) -> Result<()> {
        self.merge_state(tabs)
    }

    pub fn session(&self) -> Result<SessionState> {
        Ok(self.read_json("state.json")?.unwrap_or_default())
    }

    pub fn save_session(&self, session: &SessionState) -> Result<()> {
        self.merge_state(session)
    }

    /// Newest first.
    pub fn snippets(&self) -> Result<Vec<Snippet>> {
        Ok(self.read_json("snippets.json")?.unwrap_or_default())
    }

    pub fn save_snippets(&self, snippets: &[Snippet]) -> Result<()> {
        self.write_json("snippets.json", &snippets)
    }

    pub fn settings(&self) -> Result<Settings> {
        Ok(self.read_json("settings.json")?.unwrap_or_default())
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        self.write_json("settings.json", settings)
    }

    fn merge_state<T: Serialize>(&self, part: &T) -> Result<()> {
        let mut state: Map<String, Json> = self.read_json("state.json")?.unwrap_or_default();
        if let Json::Object(fields) = serde_json::to_value(part)? {
            state.extend(fields);
        }
        self.write_json("state.json", &state)
    }

    /// `None` if the file does not exist.
    fn read_json<T: serde::de::DeserializeOwned>(&self, file: &str) -> Result<Option<T>> {
        match fs::read_to_string(self.dir.join(file)) {
            Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn write_json<T: Serialize>(&self, file: &str, value: &T) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        write_atomically(
            &self.dir.join(file),
            serde_json::to_string_pretty(value)?.as_bytes(),
        )
    }

    /// A file that exists but cannot be parsed is an error, never an empty list:
    /// saving over it would destroy it.
    pub fn connections(&self) -> Result<Vec<SavedConnection>> {
        Ok(self.read_json("connections.json")?.unwrap_or_default())
    }

    pub fn save_connections(&self, connections: &[SavedConnection]) -> Result<()> {
        self.write_json("connections.json", &connections)
    }
}

/// The connections as a file to hand to someone else: what the saved file holds, without the
/// passwords.
pub fn export_connections(connections: &[SavedConnection]) -> Result<String> {
    let shared: Vec<SavedConnection> = connections
        .iter()
        .cloned()
        .map(|mut c| {
            c.config.password = None;
            c
        })
        .collect();
    serde_json::to_string_pretty(&shared).map_err(|e| crate::Error::Invalid(e.to_string()))
}

/// `existing` with the connections of an exported file added. A name that is already there is
/// left as it is, and counted in the second value. Passwords in the file are not taken.
pub fn import_connections(
    text: &str,
    existing: &[SavedConnection],
) -> Result<(Vec<SavedConnection>, usize)> {
    let incoming: Vec<SavedConnection> = serde_json::from_str(text)
        .map_err(|e| crate::Error::Invalid(format!("not a list of connections: {e}")))?;
    let mut all = existing.to_vec();
    let mut skipped = 0;
    for mut connection in incoming {
        if connection.name.trim().is_empty()
            || all
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(&connection.name))
        {
            skipped += 1;
            continue;
        }
        connection.config.password = None;
        all.push(connection);
    }
    Ok((all, skipped))
}

fn write_atomically(path: &Path, contents: &[u8]) -> Result<()> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, contents)?;
    fs::rename(&temporary, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_connections_without_their_passwords() {
        let one = r#"{"name":"a","type":"mysql","color":"red","config":{"host":"h","port":3306,
            "user":"u","password":"secret","defaultFilter":"sys"}}"#;
        let two = r#"{"name":"B","type":"postgres","config":{"host":"p","port":5432,"user":"v"}}"#;
        let saved: Vec<SavedConnection> = serde_json::from_str(&format!("[{one},{two}]")).unwrap();
        let file = export_connections(&saved).unwrap();
        assert!(!file.contains("secret"), "{file}");
        // What else the file had, such as a field of another version, goes along.
        assert!(
            file.contains("\"color\": \"red\"") && file.contains("sys"),
            "{file}"
        );

        // Into a list that has one of them, under another case: only the other comes in.
        let mine: Vec<SavedConnection> = serde_json::from_str(&format!("[{two}]")).unwrap();
        let mine: Vec<SavedConnection> = mine
            .into_iter()
            .map(|mut c| {
                c.name = "b".into();
                c
            })
            .collect();
        let (all, skipped) = import_connections(&file, &mine).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(
            all.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["b", "a"]
        );
        assert!(all[1].config.password.is_none());
        // Not a list of connections.
        assert!(import_connections("{}", &mine).is_err());
        assert!(import_connections("nonsense", &mine).is_err());
    }

    #[test]
    fn remembers_that_a_connection_asks_for_its_password() {
        let json = r#"{"name":"a","type":"mysql","config":{"host":"h","port":3306,"user":"u"}}"#;
        let mut connection: SavedConnection = serde_json::from_str(json).unwrap();
        assert!(!connection.asks_password());
        connection.set_asks_password(true);
        let written = serde_json::to_string(&connection).unwrap();
        assert!(written.contains("\"askPassword\":true"), "{written}");
        let again: SavedConnection = serde_json::from_str(&written).unwrap();
        assert!(again.asks_password());
        connection.set_asks_password(false);
        assert!(
            !serde_json::to_string(&connection)
                .unwrap()
                .contains("askPassword")
        );
    }

    #[test]
    fn marks_a_connection_with_colour_comment_and_startup() {
        let json = r#"{"name":"a","type":"mysql","color":"fuchsia","config":{"host":"h","port":3306,"user":"u"}}"#;
        let mut connection: SavedConnection = serde_json::from_str(json).unwrap();
        // A colour that is not in the palette is kept in the file but not used.
        assert_eq!(connection.color(), None);
        connection.set_color(Some("red"));
        connection.set_comment("production");
        connection.set_connects_on_start(true);
        let again: SavedConnection =
            serde_json::from_str(&serde_json::to_string(&connection).unwrap()).unwrap();
        assert_eq!(again.color(), Some("red"));
        assert_eq!(again.comment(), Some("production"));
        assert!(again.connects_on_start());
        connection.set_color(None);
        connection.set_comment("");
        connection.set_connects_on_start(false);
        let written = serde_json::to_string(&connection).unwrap();
        assert!(
            !written.contains("color")
                && !written.contains("comment")
                && !written.contains("connectOnStart"),
            "{written}"
        );
    }

    #[test]
    fn reads_the_encryption_of_a_connection() {
        let json = r#"{"name":"a","type":"postgres","config":{"host":"h","port":5432,"user":"u",
            "ssl":"verified","sslCa":"/ca.pem","compress":true}}"#;
        let connection: SavedConnection = serde_json::from_str(json).unwrap();
        let config = connection.connection_config(String::new());
        assert_eq!(config.ssl, crate::SslMode::Verified);
        assert_eq!((config.ssl_ca.as_str(), config.compress), ("/ca.pem", true));
        // Anything else is no encryption, and what is not written does not come back.
        let none: SavedConnection = serde_json::from_str(
            r#"{"name":"a","type":"mysql","config":{"host":"h","port":1,"user":"u","ssl":"weird"}}"#,
        )
        .unwrap();
        assert_eq!(
            none.connection_config(String::new()).ssl,
            crate::SslMode::Off
        );
        let plain: SavedConnection = serde_json::from_str(
            r#"{"name":"a","type":"mysql","config":{"host":"h","port":1,"user":"u"}}"#,
        )
        .unwrap();
        assert!(!serde_json::to_string(&plain).unwrap().contains("ssl"));
    }

    #[test]
    fn keeps_what_the_electron_app_wrote() {
        let dir = std::env::temp_dir().join(format!("arumu-test-{}", std::process::id()));
        let storage = Storage::new(&dir);
        assert!(storage.connections().unwrap().is_empty());

        fs::create_dir_all(&dir).unwrap();
        let original = r#"[{"name":"a","type":"mysql","config":{"host":"h","port":3306,
            "user":"u","password":"enc:abc","defaultFilter":"sys, mysql","filePath":""}}]"#;
        fs::write(dir.join("connections.json"), original).unwrap();

        let loaded = storage.connections().unwrap();
        assert_eq!(loaded[0].plaintext_password(), None);
        assert!(loaded[0].is_hidden("MySQL"));
        storage.save_connections(&loaded).unwrap();

        let rewritten: Json =
            serde_json::from_str(&fs::read_to_string(dir.join("connections.json")).unwrap())
                .unwrap();
        assert_eq!(rewritten, serde_json::from_str::<Json>(original).unwrap());

        fs::write(dir.join("connections.json"), "not json").unwrap();
        assert!(storage.connections().is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_history_and_tabs_compatible() {
        let dir = std::env::temp_dir().join(format!("arumu-state-{}", std::process::id()));
        let storage = Storage::new(&dir);
        assert!(storage.tabs().unwrap().is_none());

        let entry = |sql: &str| HistoryEntry::new(sql, "server", None);
        storage.add_history(vec![entry("a"), entry("b")]).unwrap();
        storage
            .add_history(vec![entry("c"); HISTORY_LIMIT - 1])
            .unwrap();
        let history = storage.history().unwrap();
        // Newest first, and the oldest dropped at the limit.
        assert_eq!(
            (history.len(), history[HISTORY_LIMIT - 1].sql.as_str()),
            (HISTORY_LIMIT, "b")
        );
        storage.clear_history().unwrap();
        assert!(storage.history().unwrap().is_empty());

        fs::write(
            dir.join("state.json"),
            r#"{"sidebarWidth":300,"activeTab":"data"}"#,
        )
        .unwrap();
        assert!(storage.tabs().unwrap().is_none());
        let tabs = TabState {
            query_tabs: vec![SavedTab {
                id: "1".into(),
                name: "n".into(),
                query: "q".into(),
                pinned: true,
            }],
            active_tab: "1".into(),
        };
        storage.save_tabs(&tabs).unwrap();
        assert_eq!(storage.tabs().unwrap(), Some(tabs));
        let state: Json = storage.read_json("state.json").unwrap().unwrap();
        assert_eq!(state["sidebarWidth"], 300);
        fs::remove_dir_all(dir).unwrap();
    }
}
