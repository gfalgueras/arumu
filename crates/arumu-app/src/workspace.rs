//! The main window: connection tree on the left, the selected view on the right.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use arumu_core::storage::{SavedConnection, SessionState, Settings, Storage};
use arumu_core::{Connection, DbObject};
use gpui::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::notification::Notification;
use gpui_component::resizable::ResizableState;
use gpui_component::{
    ActiveTheme as _, TitleBar, WindowExt as _, h_flex, h_resizable, resizable_panel, v_flex,
};

use crate::completion::Schema;
use crate::connection_form::{ConnectionForm, Submitted};
use crate::data_view::DataView;
use crate::history_panel::{HistoryPanel, Picked};
use crate::panels::{LogPanel, SaveRequested, SnippetsPanel};
use crate::query_tabs::QueryTab;
use crate::query_view::Target;
use crate::server_view::{ProcessesView, VariablesView};
use crate::settings::{self, Saved, SettingsDialog};
use crate::sidebar::{Node, NodeKey};
use crate::structure_view::{Changed, StructureView};
use crate::ui::{confirm, notify_error};
use crate::{CloseTab, NewTab, Reload, ReopenTab, RunAll, RunStatement, backend, tr};

const ENGINES: [&str; 4] = ["mysql", "mariadb", "postgres", "sqlite"];
const SIDEBAR_WIDTH: f32 = 260.;
const EDITOR_HEIGHT: f32 = 280.;

pub(crate) struct Session {
    pub(crate) driver: Connection,
    pub(crate) databases: Vec<String>,
    /// Name and size on disk, loaded when a database is expanded.
    pub(crate) tables: HashMap<String, Vec<(SharedString, u64)>>,
    pub(crate) expanded: HashSet<String>,
    /// Views, routines, triggers and events, loaded with the tables.
    pub(crate) objects: HashMap<String, Vec<DbObject>>,
}

/// What fills the main area.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum View {
    Data,
    Structure,
    Processes,
    Variables,
    /// A query tab, by id.
    Query(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Panel {
    History,
    Snippets,
    Log,
}

pub struct Workspace {
    pub(crate) storage: Storage,
    pub(crate) settings: Settings,
    pub(crate) saved: Vec<SavedConnection>,
    pub(crate) sessions: HashMap<String, Session>,
    pub(crate) connecting: HashSet<String>,
    /// Databases to expand once a connection being restored is up.
    restoring: HashMap<String, Vec<String>>,
    /// Passwords typed for connections that ask for one, until they are used.
    typed_passwords: HashMap<String, String>,
    /// The field of the password being asked for.
    pub(crate) password_prompt: Option<Entity<InputState>>,
    /// The connection that was selected when the application closed.
    preferred: Option<String>,
    pub(crate) nodes: Vec<Node>,
    pub(crate) db_filter: Entity<InputState>,
    /// Whether the tables of a database are listed biggest first, instead of by name.
    pub(crate) sort_by_size: bool,
    pub(crate) table_filter: Entity<InputState>,
    /// Connection, database and table picked in the tree.
    pub(crate) selected: Option<(String, String, SharedString)>,
    pub(crate) view: View,
    pub(crate) data: Entity<DataView>,
    pub(crate) structure: Entity<StructureView>,
    pub(crate) processes: Entity<ProcessesView>,
    pub(crate) variables: Entity<VariablesView>,
    pub(crate) tabs: Vec<QueryTab>,
    /// The tabs closed in this session, the last closed at the end, to bring back.
    pub(crate) closed_tabs: Vec<arumu_core::storage::SavedTab>,
    pub(crate) target: Option<Target>,
    /// Table and column names of the target database, for completion.
    pub(crate) schema: Schema,
    pub(crate) history: Entity<HistoryPanel>,
    pub(crate) snippets: Entity<SnippetsPanel>,
    log: Entity<LogPanel>,
    pub(crate) panel: Option<Panel>,
    layout: Entity<ResizableState>,
    /// The tree line the arrow keys move from.
    pub(crate) cursor: Option<NodeKey>,
    pub(crate) tree_focus: FocusHandle,
    pub(crate) tree_scroll: UniformListScrollHandle,
    sidebar_width: f32,
    pub(crate) editor_split: Entity<ResizableState>,
    pub(crate) editor_height: f32,
    pub(crate) focus: FocusHandle,
    pub(crate) pending_save: Option<Task<()>>,
    pub(crate) rename_subscription: Option<Subscription>,
    pub(crate) subscriptions: Vec<Subscription>,
    pub(crate) error: Option<SharedString>,
    /// The connection form last opened.
    pub(crate) form: Option<Entity<ConnectionForm>>,
    form_subscription: Option<Subscription>,
    /// The form to create a database last opened.
    pub(crate) new_database: Option<Entity<crate::object_forms::DatabaseForm>>,
    /// The script file being run from the tree.
    pub(crate) file_run: Option<Entity<crate::run_file::RunFile>>,
    /// The database export last opened.
    pub(crate) database_export: Option<Entity<crate::export_db::ExportDatabase>>,
    /// The maintenance window last opened.
    pub(crate) maintenance: Option<Entity<crate::maintenance::Maintenance>>,
    /// The text search last opened.
    pub(crate) find_text: Option<Entity<crate::find_text::FindText>>,
    /// The edit of several tables last opened.
    pub(crate) bulk_edit: Option<Entity<crate::bulk_edit::BulkEdit>>,
    pub(crate) accounts: Option<Entity<crate::accounts_dialog::AccountManager>>,
    /// The comparison of two tables last opened.
    pub(crate) compare_tables: Option<Entity<crate::compare_tables::CompareTables>>,
    /// The insert of files last opened.
    pub(crate) insert_files: Option<Entity<crate::insert_files::InsertFiles>>,
    /// The table copy last opened.
    pub(crate) copy_table: Option<Entity<crate::copy_table::CopyTable>>,
    /// The form to rename or copy a table last opened.
    pub(crate) table_name: Option<Entity<crate::object_forms::TableNameForm>>,
    settings_subscription: Option<Subscription>,
    /// The question about closing was answered yes.
    close_confirmed: bool,
}

impl Workspace {
    pub fn new(storage: Storage, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut error = None;
        let mut report = |file: &str, e: arumu_core::Error| {
            error = Some(SharedString::from(format!("{file}: {e}")));
        };
        let saved = storage.connections().unwrap_or_else(|e| {
            report("connections.json", e);
            Vec::new()
        });
        let settings = storage.settings().unwrap_or_else(|e| {
            report("settings.json", e);
            Settings::default()
        });
        let session = storage.session().unwrap_or_else(|e| {
            report("state.json", e);
            SessionState::default()
        });

        let mut filter = |value: &str, placeholder: &str, cx: &mut Context<Self>| {
            let (value, placeholder) = (value.to_owned(), tr(placeholder));
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let db_filter = filter(&session.db_filter, "sidebar.search_db", cx);
        let table_filter = filter(&session.table_filter, "sidebar.search_table", cx);

        let data = cx.new(|cx| DataView::new(window, cx));
        let structure = cx.new(StructureView::new);
        let processes = cx.new(|cx| ProcessesView::new(window, cx));
        let variables = cx.new(|cx| VariablesView::new(window, cx));
        let history = cx.new(|cx| HistoryPanel::new(storage.clone(), window, cx));
        let snippets = cx.new(|_| SnippetsPanel::new(storage.clone()));
        let log = cx.new(|_| LogPanel::new());
        let layout = cx.new(|_| ResizableState::default());
        let editor_split = cx.new(|_| ResizableState::default());

        let mut subscriptions = vec![
            cx.subscribe_in(&history, window, |this, _, picked: &Picked, window, cx| {
                this.insert_query(&picked.0, window, cx)
            }),
            cx.subscribe_in(&snippets, window, |this, _, picked: &Picked, window, cx| {
                this.insert_query(&picked.0, window, cx)
            }),
            cx.subscribe_in(
                &snippets,
                window,
                |this, snippets, _: &SaveRequested, window, cx| {
                    let Some(view) = this.active_view() else {
                        return;
                    };
                    let sql = view.read(cx).sql(cx);
                    snippets.update(cx, |panel, cx| panel.ask_name(sql, window, cx));
                },
            ),
            cx.subscribe_in(&structure, window, |this, _, _: &Changed, window, cx| {
                this.data
                    .update(cx, |data, cx| data.structure_changed(window, cx));
                this.load_schema(window, cx);
            }),
        ];
        for input in [&db_filter, &table_filter] {
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.rebuild(cx);
                    this.schedule_save(cx);
                }
            }));
        }

        let mut this = Workspace {
            storage,
            settings,
            saved,
            sessions: HashMap::new(),
            connecting: HashSet::new(),
            restoring: HashMap::new(),
            typed_passwords: HashMap::new(),
            password_prompt: None,
            preferred: session.selected_server_name.clone(),
            nodes: Vec::new(),
            db_filter,
            sort_by_size: false,
            table_filter,
            selected: None,
            cursor: None,
            tree_focus: cx.focus_handle(),
            tree_scroll: UniformListScrollHandle::new(),
            view: View::Data,
            data,
            structure,
            processes,
            variables,
            tabs: Vec::new(),
            closed_tabs: Vec::new(),
            target: None,
            schema: Schema::default(),
            history,
            snippets,
            log,
            panel: None,
            layout,
            sidebar_width: session.sidebar_width.unwrap_or(SIDEBAR_WIDTH),
            editor_split,
            editor_height: session.query_editor_height.unwrap_or(EDITOR_HEIGHT),
            focus: cx.focus_handle(),
            pending_save: None,
            rename_subscription: None,
            subscriptions,
            error,
            form: None,
            form_subscription: None,
            new_database: None,
            file_run: None,
            database_export: None,
            maintenance: None,
            find_text: None,
            copy_table: None,
            insert_files: None,
            compare_tables: None,
            bulk_edit: None,
            accounts: None,
            table_name: None,
            settings_subscription: None,
            close_confirmed: false,
        };
        this.rebuild(cx);
        this.restore_tabs(window, cx);
        this.restore_connections(&session, window, cx);
        this.focus_active(window, cx);
        // Flush what the delayed save has not written yet.
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let Ok(ask) = view.update(cx, |this, cx| {
                this.save_state(cx);
                this.settings.confirm_close && !this.close_confirmed
            }) else {
                return true;
            };
            if ask {
                let view = view.clone();
                confirm(
                    window,
                    cx,
                    tr("app.confirm_close"),
                    None,
                    tr("app.close"),
                    move |window, cx| {
                        let _ = view.update(cx, |this, _| this.close_confirmed = true);
                        window.remove_window();
                    },
                );
            }
            !ask
        });
        let on_quit = cx.on_app_quit(|this, cx| {
            this.save_state(cx);
            async {}
        });
        this.subscriptions.push(on_quit);
        this
    }

    pub(crate) fn restore_connections(
        &mut self,
        session: &SessionState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remembered: &[String] = if self.settings.forget_session {
            &[]
        } else {
            &session.active_server_names
        };
        for name in remembered {
            if self.connection(name).is_none() {
                continue;
            }
            let prefix = format!("{name}:");
            let expanded = session
                .expanded_database_ids
                .iter()
                .filter_map(|id| id.strip_prefix(&prefix).map(str::to_owned))
                .collect();
            self.restoring.insert(name.clone(), expanded);
            self.connect(name.clone(), false, window, cx);
        }
        // The ones that always open, which the session may not have had open.
        let on_start: Vec<String> = self
            .saved
            .iter()
            .filter(|c| c.connects_on_start() && !remembered.contains(&c.name))
            .map(|c| c.name.clone())
            .collect();
        for name in on_start {
            self.connect(name, false, window, cx);
        }
    }

    /// What to restore at the next start, including connections still coming up.
    pub(crate) fn session_state(&self, cx: &gpui::App) -> SessionState {
        let mut active: Vec<String> = self
            .sessions
            .keys()
            .chain(self.restoring.keys())
            .cloned()
            .collect();
        active.sort();
        active.dedup();
        let open = self.sessions.iter().flat_map(|(name, session)| {
            session
                .expanded
                .iter()
                .map(move |database| format!("{name}:{database}"))
        });
        let pending = self.restoring.iter().flat_map(|(name, databases)| {
            databases
                .iter()
                .map(move |database| format!("{name}:{database}"))
        });
        let mut expanded: Vec<String> = open.chain(pending).collect();
        expanded.sort();
        let measured = |state: &Entity<ResizableState>, or: f32| {
            state
                .read(cx)
                .sizes()
                .first()
                .map_or(or, |size| size.as_f32())
        };
        SessionState {
            active_server_names: active,
            selected_server_name: self.target.as_ref().map(|t| t.connection.clone()),
            expanded_database_ids: expanded,
            db_filter: self.db_filter.read(cx).value().to_string(),
            table_filter: self.table_filter.read(cx).value().to_string(),
            sidebar_width: Some(measured(&self.layout, self.sidebar_width)),
            query_editor_height: Some(measured(&self.editor_split, self.editor_height)),
        }
    }

    pub(crate) fn connection(&self, name: &str) -> Option<&SavedConnection> {
        self.saved.iter().find(|c| c.name == name)
    }

    /// Asks for the password of a connection, then connects with it.
    pub(crate) fn ask_password(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        self.password_prompt = Some(input.clone());
        let view = cx.weak_entity();
        let title = SharedString::from(name.clone());
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, name, input) = (view.clone(), name.clone(), input.clone());
            dialog.title(title.clone()).w(px(380.)).child(
                v_flex()
                    .gap_3()
                    .child(div().text_sm().child(tr("conn.password")))
                    .child(Input::new(&input))
                    .child(
                        h_flex().justify_end().child(
                            Button::new("connect-with-password")
                                .primary()
                                .label(tr("tree.connect"))
                                .on_click({
                                    let input = input.clone();
                                    move |_, window, cx| {
                                        let password = input.read(cx).value().to_string();
                                        window.close_dialog(cx);
                                        let name = name.clone();
                                        let _ = view.update(cx, |this, cx| {
                                            this.use_password(name, password, window, cx)
                                        });
                                    }
                                }),
                        ),
                    ),
            )
        });
    }

    /// Connects with a password just typed.
    pub(crate) fn use_password(
        &mut self,
        name: String,
        password: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.typed_passwords.insert(name.clone(), password);
        self.connect(name, true, window, cx);
    }

    /// Unless `interactive`, a missing or wrong password is not asked for.
    pub(crate) fn connect(
        &mut self,
        name: String,
        interactive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.connection(&name).cloned() else {
            return;
        };
        // SQL Server and Oracle connections may exist in the file.
        if !ENGINES.contains(&connection.engine.as_str()) {
            self.restoring.remove(&name);
            if interactive {
                window.push_notification(Notification::warning(tr("conn.unsupported")), cx);
            }
            return;
        }
        // A password that is not kept is typed each time: asked for here, then this runs again.
        if connection.engine != "sqlite"
            && connection.asks_password()
            && !self.typed_passwords.contains_key(&name)
        {
            self.restoring.remove(&name);
            if interactive {
                self.ask_password(name, window, cx);
            }
            return;
        }
        if !self.connecting.insert(name.clone()) {
            return;
        }
        let typed = self.typed_passwords.remove(&name);
        self.error = None;
        cx.notify();
        let known_hosts = self.storage.dir().join("ssh_known_hosts");

        cx.spawn_in(window, async move |this, cx| {
            let file = connection.engine == "sqlite";
            let stored = if file || typed.is_some() {
                typed
            } else {
                backend::password(name.clone()).await
            };
            let password = stored
                .clone()
                .or_else(|| connection.plaintext_password().map(str::to_owned));
            // An Electron-encrypted password exists but cannot be read here.
            if !file
                && password.is_none()
                && connection
                    .config
                    .password
                    .as_deref()
                    .is_some_and(|p| p.starts_with("enc:"))
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.connecting.remove(&name);
                    this.restoring.remove(&name);
                    if interactive {
                        let message = tr("conn.reenter_password");
                        this.open_form(Some(connection), Some(message), window, cx);
                    }
                    cx.notify();
                });
                return;
            }
            let mut config = connection.connection_config(password.unwrap_or_default());
            // The SSH servers this application has met, apart from the user's own.
            config.ssh_known_hosts = known_hosts.to_string_lossy().into_owned();
            let engine = connection.engine.clone();
            let response = backend::run(async move {
                let driver = arumu_core::connect(&engine, config).await?;
                let databases = driver.databases().await?;
                Ok((driver, databases))
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                // Dropped from `connecting` by an edit: the answer is stale.
                if !this.connecting.remove(&name) {
                    return;
                }
                let expand = this.restoring.remove(&name).unwrap_or_default();
                match response {
                    Ok((driver, mut databases)) => {
                        databases.retain(|db| !connection.is_hidden(db));
                        let preferred = this.preferred.as_ref() == Some(&name);
                        // With a single database there is nothing to choose.
                        let only = (databases.len() == 1).then(|| databases[0].clone());
                        this.sessions.insert(
                            name.clone(),
                            Session {
                                driver: driver.clone(),
                                databases,
                                tables: HashMap::new(),
                                expanded: HashSet::new(),
                                objects: HashMap::new(),
                            },
                        );
                        if interactive || preferred || this.target.is_none() {
                            let target = Target {
                                driver,
                                connection: name.clone(),
                                database: connection.config.database.clone().or(only),
                            };
                            this.set_target(Some(target), window, cx);
                        }
                        for database in expand {
                            this.expand_database(name.clone(), database, window, cx);
                        }
                        this.rebuild(cx);
                        this.refresh_view(window, cx);
                        this.schedule_save(cx);
                    }
                    // Offer to correct the password.
                    Err(error) if error.is_auth() && interactive => {
                        let message = error.to_string().into();
                        this.open_form(Some(connection), Some(message), window, cx);
                    }
                    Err(error) => this.error = Some(format!("{name}: {error}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn disconnect(&mut self, name: &str, cx: &mut Context<Self>) {
        self.connecting.remove(name);
        self.restoring.remove(name);
        if let Some(session) = self.sessions.remove(name) {
            self.data
                .update(cx, |data, cx| data.close(&session.driver, cx));
            self.structure
                .update(cx, |view, cx| view.close(&session.driver, cx));
            if self
                .target
                .as_ref()
                .is_some_and(|t| Arc::ptr_eq(&t.driver, &session.driver))
            {
                self.target = None;
                self.schema.borrow_mut().clear();
                for tab in &self.tabs {
                    tab.view.update(cx, |view, cx| view.set_target(None, cx));
                }
                self.processes.update(cx, |view, cx| view.hide(cx));
            }
            let driver = session.driver;
            cx.background_spawn(backend::run(async move {
                driver.close().await;
                Ok(())
            }))
            .detach();
        }
        if self.selected.as_ref().is_some_and(|s| s.0 == name) {
            self.selected = None;
        }
        self.rebuild(cx);
        self.schedule_save(cx);
    }

    pub(crate) fn toggle_database(
        &mut self,
        connection: String,
        database: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get_mut(&connection) else {
            return;
        };
        let driver = session.driver.clone();
        let was_expanded = session.expanded.remove(&database);
        let target = Target {
            driver,
            connection: connection.clone(),
            database: Some(database.clone()),
        };
        self.set_target(Some(target), window, cx);
        if !was_expanded {
            self.expand_database(connection, database, window, cx);
        }
        self.rebuild(cx);
        self.schedule_save(cx);
    }

    /// Opens a database in the tree. Its tables are read again every time, so
    /// that changes made elsewhere show up.
    pub(crate) fn expand_database(
        &mut self,
        connection: String,
        database: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get_mut(&connection) else {
            return;
        };
        if !session.databases.contains(&database) {
            return;
        }
        session.expanded.insert(database.clone());
        let driver = session.driver.clone();
        cx.spawn_in(window, async move |this, cx| {
            let wanted = database.clone();
            let listed = driver.clone();
            let response = backend::run(async move { driver.tables(&wanted).await }).await;
            let other = database.clone();
            // Views and the rest are an addition: where they cannot be read, the tables show.
            let objects = backend::run(async move { listed.objects(&other).await })
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                match response {
                    Ok(tables) => {
                        if let Some(session) = this.sessions.get_mut(&connection) {
                            session.objects.insert(database.clone(), objects);
                            let names = tables
                                .into_iter()
                                .map(|t| (t.name.into(), t.size_bytes))
                                .collect();
                            session.tables.insert(database, names);
                        }
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                this.rebuild(cx);
            });
        })
        .detach();
    }

    /// Reads databases and the open table lists again.
    pub(crate) fn refresh_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (name, session) in &self.sessions {
            let (name, driver) = (name.clone(), session.driver.clone());
            cx.spawn_in(window, async move |this, cx| {
                let response = backend::run(async move { driver.databases().await }).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    let hidden = this.connection(&name).cloned();
                    let Some(session) = this.sessions.get_mut(&name) else {
                        return;
                    };
                    match response {
                        Ok(mut databases) => {
                            databases
                                .retain(|db| !hidden.as_ref().is_some_and(|c| c.is_hidden(db)));
                            session.databases = databases;
                            let expanded: Vec<String> = session.expanded.iter().cloned().collect();
                            for database in expanded {
                                this.expand_database(name.clone(), database, window, cx);
                            }
                        }
                        Err(error) => this.error = Some(error.to_string().into()),
                    }
                    this.rebuild(cx);
                });
            })
            .detach();
        }
        self.load_schema(window, cx);
    }

    fn reload_data(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.view, View::Data) {
            self.data.update(cx, |data, cx| data.load(window, cx));
        }
    }

    pub(crate) fn open_table(
        &mut self,
        connection: String,
        database: String,
        table: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(&connection) else {
            return;
        };
        let driver = session.driver.clone();
        self.set_target(
            Some(Target {
                driver: driver.clone(),
                connection: connection.clone(),
                database: Some(database.clone()),
            }),
            window,
            cx,
        );
        self.data.update(cx, |data, cx| {
            data.show(driver, database.clone(), table.to_string(), window, cx)
        });
        self.selected = Some((connection, database, table));
        let view = if self.view == View::Structure {
            View::Structure
        } else {
            View::Data
        };
        self.activate(view, window, cx);
    }

    /// Loads what the view in front shows, and pauses the others.
    pub(crate) fn refresh_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != View::Processes {
            self.processes.update(cx, |view, cx| view.hide(cx));
        }
        let driver = self.target.as_ref().map(|t| t.driver.clone());
        match self.view {
            View::Structure => {
                let Some((connection, database, table)) = &self.selected else {
                    return;
                };
                let Some(session) = self.sessions.get(connection) else {
                    return;
                };
                let tables = session
                    .tables
                    .get(database)
                    .map(|t| t.iter().map(|(name, _)| name.clone()).collect())
                    .unwrap_or_default();
                let (driver, database, table) =
                    (session.driver.clone(), database.clone(), table.to_string());
                self.structure.update(cx, |view, cx| {
                    view.show(driver, database, table, tables, window, cx)
                });
            }
            View::Processes => self
                .processes
                .update(cx, |view, cx| view.show(driver, window, cx)),
            View::Variables => self
                .variables
                .update(cx, |view, cx| view.show(driver, window, cx)),
            View::Data | View::Query(_) => {}
        }
    }

    pub(crate) fn set_target(
        &mut self,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for tab in &self.tabs {
            tab.view
                .update(cx, |view, cx| view.set_target(target.clone(), cx));
        }
        self.target = target;
        self.load_schema(window, cx);
    }

    /// Reads the names completion offers.
    pub(crate) fn load_schema(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let Some(database) = target.database else {
            self.schema.borrow_mut().clear();
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let driver = target.driver.clone();
            let response = backend::run(async move { driver.completions(&database).await }).await;
            let _ = this.update(cx, |this, _| {
                // Completion is a convenience: a failure only leaves it empty.
                *this.schema.borrow_mut() = response.unwrap_or_default();
            });
        })
        .detach();
    }

    /// Puts a query from a side panel in the editor in view.
    pub(crate) fn insert_query(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_view() else {
            return;
        };
        let sql = sql.to_owned();
        view.update(cx, |view, cx| {
            view.editor
                .update(cx, |editor, cx| editor.set_value(sql, window, cx));
        });
        self.focus_active(window, cx);
        self.schedule_save(cx);
    }

    pub(crate) fn toggle_panel(
        &mut self,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // History and snippets go into an editor, so there has to be one.
        let needs_editor = panel != Panel::Log;
        let hidden = needs_editor && self.active_view().is_none();
        self.panel = (self.panel != Some(panel) || hidden).then_some(panel);
        self.log.update(cx, |log, _| log.hide());
        match self.panel {
            Some(Panel::History) => self.history.update(cx, |panel, cx| panel.reload(cx)),
            Some(Panel::Snippets) => self.snippets.update(cx, |panel, cx| panel.reload(cx)),
            Some(Panel::Log) => self.log.update(cx, |panel, cx| panel.show(cx)),
            None => {}
        }
        if self.panel.is_some() && hidden {
            match self.tabs.first().map(|t| t.id.clone()) {
                Some(id) => self.activate(View::Query(id), window, cx),
                None => self.add_tab(window, cx),
            }
        }
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        let dialog = cx.new(|cx| SettingsDialog::new(settings, window, cx));
        self.settings_subscription = Some(cx.subscribe_in(
            &dialog,
            window,
            |this, _, saved: &Saved, window, cx| this.apply_settings(saved.0.clone(), window, cx),
        ));
        window.open_dialog(cx, move |frame, _, _| {
            frame
                .title(tr("settings.title"))
                .w(px(560.))
                .child(dialog.clone())
        });
    }

    pub(crate) fn apply_settings(
        &mut self,
        new: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.storage.save_settings(&new) {
            return notify_error(window, cx, format!("settings.json: {error}"));
        }
        settings::apply_language(&new);
        crate::display::set(&new);
        settings::apply_log(&new, self.storage.dir());
        for tab in &self.tabs {
            tab.view
                .update(cx, |view, cx| view.apply_options(window, cx));
        }
        settings::apply_theme(&new.theme, Some(window), cx);
        settings::bind_keys(Some(&self.settings.hotkeys), &new.hotkeys, cx);
        self.settings = new;
        for (input, key) in [
            (&self.db_filter, "sidebar.search_db"),
            (&self.table_filter, "sidebar.search_table"),
        ] {
            input.update(cx, |input, cx| input.set_placeholder(tr(key), window, cx));
        }
        window.close_dialog(cx);
        window.refresh();
    }

    pub(crate) fn open_form(
        &mut self,
        original: Option<SavedConnection>,
        message: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = tr(if original.is_some() {
            "conn.title_edit"
        } else {
            "conn.title_new"
        });
        let form = cx.new(|cx| ConnectionForm::new(original, message, window, cx));
        self.form = Some(form.clone());
        self.form_subscription = Some(cx.subscribe_in(
            &form,
            window,
            |this, form, event: &Submitted, window, cx| this.save(form.clone(), event, window, cx),
        ));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(480.)).child(form.clone())
        });
    }

    fn save(
        &mut self,
        form: Entity<ConnectionForm>,
        event: &Submitted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let original = form.read(cx).original.as_ref().map(|c| c.name.clone());
        let connection = event.connection.clone();
        let name = connection.name.clone();
        let renamed = original.as_deref() != Some(name.as_str());
        let fail = |message: SharedString, cx: &mut Context<Self>| {
            form.update(cx, |form, cx| {
                form.message = Some(message);
                cx.notify();
            });
        };
        if renamed && self.connection(&name).is_some() {
            return fail(tr("conn.duplicate"), cx);
        }

        let mut saved = self.saved.clone();
        match saved
            .iter_mut()
            .find(|c| Some(&c.name) == original.as_ref())
        {
            Some(existing) => *existing = connection,
            None => saved.push(connection),
        }
        if let Err(error) = self.storage.save_connections(&saved) {
            return fail(error.to_string().into(), cx);
        }
        self.saved = saved;
        window.close_dialog(cx);
        if let Some(original) = &original {
            self.disconnect(original, cx);
        }
        self.rebuild(cx);

        let typed = event.password.clone();
        cx.spawn_in(window, async move |this, cx| {
            // A renamed connection keeps its password under the new name.
            let old_name = if renamed { original.clone() } else { None };
            let password = match (typed.is_empty(), original) {
                (false, _) => Some(typed),
                (true, Some(original)) if renamed => backend::password(original).await,
                _ => None,
            };
            let stored = match password {
                Some(password) => backend::set_password(name.clone(), password).await,
                None => Ok(()),
            };
            // Only drop the old entry once the new one is safe: if storing
            // failed, the renamed connection would otherwise lose its password.
            if let Some(old_name) = old_name.filter(|_| stored.is_ok()) {
                let _ = backend::delete_password(old_name).await;
            }
            let _ = this.update_in(cx, |this, window, cx| match stored {
                Ok(()) => this.connect(name, true, window, cx),
                Err(error) => {
                    let message = format!("{}: {error}", tr("conn.keyring_failed"));
                    notify_error(window, cx, message);
                }
            });
        })
        .detach();
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.view {
            View::Data => div().child(self.data.clone()),
            View::Structure => div().child(self.structure.clone()),
            View::Processes => div().child(self.processes.clone()),
            View::Variables => div().child(self.variables.clone()),
            View::Query(_) => div().children(self.active_view()),
        };
        // History and snippets only make sense beside an editor.
        let panel = self.panel.and_then(|panel| match panel {
            Panel::Log => Some(div().child(self.log.clone())),
            _ if self.active_view().is_none() => None,
            Panel::History => Some(div().child(self.history.clone())),
            Panel::Snippets => Some(div().child(self.snippets.clone())),
        });
        let body = h_flex()
            .items_stretch()
            .child(content.flex_1().min_w_0().h_full())
            .children(panel.map(|panel| panel.w(px(360.)).h_full()));
        let main = v_flex()
            .size_full()
            .child(self.render_tabs(cx))
            .children(
                self.error
                    .clone()
                    .map(|error| div().p_2().text_color(cx.theme().danger).child(error)),
            )
            .child(body.flex_1().min_h_0());

        // Where the compositor draws no title bar (GNOME on Wayland), this one has the window
        // buttons; elsewhere it only shows the title.
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.add_tab(window, cx)))
            .on_action(cx.listener(|this, _: &ReopenTab, window, cx| this.reopen_tab(window, cx)))
            // Over a table, the keys that run a query read it again.
            .on_action(cx.listener(|this, _: &Reload, window, cx| this.reload_data(window, cx)))
            .on_action(cx.listener(|this, _: &RunAll, window, cx| this.reload_data(window, cx)))
            .on_action(
                cx.listener(|this, _: &RunStatement, window, cx| this.reload_data(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if let View::Query(id) = this.view.clone() {
                    this.close_tab(&id, window, cx);
                }
            }))
            .child(TitleBar::new().child("Arumu"))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("layout")
                        .with_state(&self.layout)
                        .child(
                            resizable_panel()
                                .size(px(self.sidebar_width))
                                .child(self.render_sidebar(cx)),
                        )
                        .child(resizable_panel().child(main)),
                ),
            )
    }
}
