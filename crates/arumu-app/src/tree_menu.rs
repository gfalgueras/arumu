//! The right-click menu of the tree, and what its entries do.

use arumu_core::sql::objects::{Flush, Template, edit_script, new_object};
use arumu_core::{CancelHandle, DbObject, ObjectKind};
use gpui::{
    AppContext as _, ClipboardItem, Context, InteractiveElement as _, ParentElement as _,
    PathPromptOptions, SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity,
    Window, div, px,
};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};

use crate::accounts_dialog::AccountManager;
use crate::bulk_edit::BulkEdit;
use crate::compare_tables::CompareTables;
use crate::copy_table::{CopyTable, Destination};
use crate::export_db::ExportDatabase;
use crate::find_text::{FindText, OpenHit};
use crate::insert_files::InsertFiles;
use crate::maintenance::Maintenance;
use crate::object_forms::{DatabaseForm, Run, TableName, TableNameForm};
use crate::query_view::Target;
use crate::run_file::RunFile;
use crate::sidebar::Node;
use crate::ui::{confirm, notify_error, show_sql};
use crate::workspace::{View, Workspace};
use crate::{backend, tr};

/// What is done after a script has run.
pub(crate) type Then = Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// What an entry of the menu does to the line it was opened on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TreeAction {
    Connect,
    Disconnect,
    Edit,
    Refresh,
    OpenData,
    OpenStructure,
    CopyName,
    /// The accounts of the server and what each may do.
    Accounts,
    /// Changes the engine, collation or comment of several tables.
    BulkEdit,
    /// Shows what differs between the structure of the table and another one.
    CompareTables,
    /// Adds a row for each of several files.
    InsertFiles,
    /// Copies the table to another database or server.
    CopyTable,
    /// Asks for text and looks for it in every table of the database.
    FindText,
    /// Lists the tables and views of a database with their rows, size, engine and dates.
    TableDetails,
    /// Writes the name, quoted, in the query being written.
    InsertName,
    CopyCreate,
    CreateDatabase,
    AlterDatabase,
    DropDatabase,
    CreateTable,
    RenameTable,
    DuplicateTable,
    TruncateTable,
    DropTable,
    /// Shows the statement that creates a view, routine, trigger or event.
    ShowDefinition,
    /// Opens the definition in a new tab, to change and run.
    EditDefinition,
    /// Opens a new tab with a script to start a view, routine, trigger or event from.
    NewObject(ObjectKind),
    DropObject,
    /// Opens a new tab with a statement over the table.
    Generate(Template),
    /// Closes every open database of the connection in the tree.
    CollapseAll,
    DisconnectAll,
    /// Writes the saved connections to a file, without their passwords.
    ExportConnections,
    /// Adds the connections of such a file to the saved ones.
    ImportConnections,
    SortByName,
    SortBySize,
    /// Runs a `.sql` file on the database.
    RunFile,
    /// Writes some of the tables of the database to a `.sql` file.
    ExportDatabase,
    /// The version and other facts the server gives about itself.
    ServerInfo,
    /// How often each kind of command ran.
    CommandStatistics,
    /// Empties or reloads something of the MySQL server.
    Flush(Flush),
    /// Checks, analyzes or optimizes several tables of the database.
    Maintenance,
}

impl TreeAction {
    fn label(self) -> gpui::SharedString {
        tr(match self {
            TreeAction::Connect => "tree.connect",
            TreeAction::Disconnect => "conn.disconnect",
            TreeAction::Edit => "conn.edit",
            TreeAction::Refresh => "data.refresh",
            TreeAction::OpenData => "tree.open_data",
            TreeAction::OpenStructure => "tree.open_structure",
            TreeAction::CopyName => "tree.copy_name",
            TreeAction::TableDetails => "tree.table_details",
            TreeAction::FindText => "tree.find_text",
            TreeAction::CopyTable => "tree.copy_table",
            TreeAction::InsertFiles => "tree.insert_files",
            TreeAction::CompareTables => "tree.compare_tables",
            TreeAction::Accounts => "tree.accounts",
            TreeAction::BulkEdit => "tree.bulk_edit",
            TreeAction::InsertName => "tree.insert_name",
            TreeAction::CopyCreate => "tree.copy_create",
            TreeAction::CreateDatabase => "tree.create_database",
            TreeAction::AlterDatabase => "tree.alter_database",
            TreeAction::DropDatabase => "tree.drop_database",
            TreeAction::CreateTable => "tree.create_table",
            TreeAction::RenameTable => "tree.rename_table",
            TreeAction::DuplicateTable => "tree.duplicate_table",
            TreeAction::TruncateTable => "tree.truncate_table",
            TreeAction::DropTable => "tree.drop_table",
            TreeAction::ShowDefinition => "tree.show_definition",
            TreeAction::EditDefinition => "tree.edit_definition",
            TreeAction::NewObject(ObjectKind::View) => "tree.new_view",
            TreeAction::NewObject(ObjectKind::Procedure) => "tree.new_procedure",
            TreeAction::NewObject(ObjectKind::Function) => "tree.new_function",
            TreeAction::NewObject(ObjectKind::Trigger) => "tree.new_trigger",
            TreeAction::NewObject(ObjectKind::Event) => "tree.new_event",
            TreeAction::DropObject => "tree.drop_object",
            TreeAction::CollapseAll => "tree.collapse_all",
            TreeAction::DisconnectAll => "tree.disconnect_all",
            TreeAction::ExportConnections => "tree.export_connections",
            TreeAction::ImportConnections => "tree.import_connections",
            TreeAction::SortByName => "tree.sort_by_name",
            TreeAction::SortBySize => "tree.sort_by_size",
            TreeAction::RunFile => "tree.run_file",
            TreeAction::ExportDatabase => "tree.export_database",
            TreeAction::ServerInfo => "tree.server_info",
            TreeAction::CommandStatistics => "tree.command_statistics",
            TreeAction::Flush(Flush::Privileges) => "tree.flush_privileges",
            TreeAction::Flush(Flush::Tables) => "tree.flush_tables",
            TreeAction::Flush(Flush::Logs) => "tree.flush_logs",
            TreeAction::Flush(Flush::Status) => "tree.flush_status",
            TreeAction::Flush(Flush::Hosts) => "tree.flush_hosts",
            TreeAction::Maintenance => "tree.maintenance",
            TreeAction::Generate(Template::Select) => "tree.generate_select",
            TreeAction::Generate(Template::Insert) => "tree.generate_insert",
            TreeAction::Generate(Template::Update) => "tree.generate_update",
            TreeAction::Generate(Template::Delete) => "tree.generate_delete",
        })
    }
}

/// The entries of a line, in groups that the menu separates. `manage` is whether the engine
/// lets databases be created and dropped.
pub(crate) fn actions(node: &Node, manage: bool, alter: bool) -> Vec<Vec<TreeAction>> {
    use TreeAction::*;
    match node {
        Node::Connection { connected, .. } => vec![
            if *connected {
                vec![Disconnect, DisconnectAll]
            } else {
                vec![Connect]
            },
            vec![Edit],
            if *connected && manage {
                vec![Refresh, CollapseAll, ServerInfo, CommandStatistics]
            } else if *connected {
                vec![Refresh, CollapseAll, ServerInfo]
            } else {
                vec![]
            },
            if *connected {
                vec![SortByName, SortBySize]
            } else {
                vec![]
            },
            if *connected && manage {
                vec![CreateDatabase, Accounts]
            } else {
                vec![]
            },
            if *connected && manage && alter {
                arumu_core::sql::objects::Flush::ALL
                    .into_iter()
                    .map(TreeAction::Flush)
                    .collect()
            } else {
                vec![]
            },
            vec![ExportConnections, ImportConnections],
        ],
        Node::Database { .. } => vec![
            vec![
                CreateTable,
                RunFile,
                ExportDatabase,
                Maintenance,
                TableDetails,
                FindText,
            ],
            if manage { vec![BulkEdit] } else { vec![] },
            // What the engine can hold: databases that can be altered are MySQL's, those that
            // can only be managed PostgreSQL's, the rest SQLite's.
            [
                ObjectKind::View,
                ObjectKind::Procedure,
                ObjectKind::Function,
                ObjectKind::Trigger,
                ObjectKind::Event,
            ]
            .into_iter()
            .filter(|kind| match kind {
                ObjectKind::View | ObjectKind::Trigger => true,
                ObjectKind::Procedure | ObjectKind::Function => manage,
                ObjectKind::Event => manage && alter,
            })
            .map(NewObject)
            .collect(),
            vec![Refresh],
            vec![CopyName],
            if manage && alter {
                vec![AlterDatabase]
            } else {
                vec![]
            },
            if manage { vec![DropDatabase] } else { vec![] },
        ],
        Node::Table { view: true, .. } => vec![
            vec![OpenData, OpenStructure],
            vec![
                CopyName,
                InsertName,
                ShowDefinition,
                EditDefinition,
                CopyCreate,
            ],
            vec![Generate(Template::Select)],
            vec![DropObject],
            vec![Refresh],
        ],
        Node::Object { .. } => vec![
            vec![ShowDefinition, EditDefinition, CopyCreate],
            vec![CopyName],
            vec![DropObject],
        ],
        Node::Table { .. } => vec![
            vec![OpenData, OpenStructure],
            vec![CopyName, InsertName, CopyCreate],
            Template::ALL.into_iter().map(Generate).collect(),
            vec![RenameTable, DuplicateTable, CopyTable, CompareTables],
            vec![InsertFiles],
            vec![TruncateTable, DropTable],
            vec![Refresh],
        ],
    }
    .into_iter()
    .filter(|group| !group.is_empty())
    .collect()
}

pub(crate) fn menu(
    workspace: &WeakEntity<Workspace>,
    node: &Node,
    manage: bool,
    alter: bool,
    mut menu: PopupMenu,
) -> PopupMenu {
    for (index, group) in actions(node, manage, alter).into_iter().enumerate() {
        if index > 0 {
            menu = menu.separator();
        }
        for action in group {
            let (workspace, node) = (workspace.clone(), node.clone());
            menu = menu.item(
                PopupMenuItem::new(action.label()).on_click(move |_, window, cx| {
                    let (workspace, node) = (workspace.clone(), node.clone());
                    // Once the menu has gone, so that a dialog or input keeps the focus.
                    window.defer(cx, move |window, cx| {
                        let _ = workspace
                            .update(cx, |this, cx| this.tree_action(&node, action, window, cx));
                    });
                }),
            );
        }
    }
    menu
}

impl Workspace {
    pub(crate) fn tree_action(
        &mut self,
        node: &Node,
        action: TreeAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (action, node) {
            (TreeAction::Connect, Node::Connection { name, .. }) => {
                self.connect(name.clone(), true, window, cx)
            }
            (TreeAction::Disconnect, Node::Connection { name, .. }) => self.disconnect(name, cx),
            (TreeAction::DisconnectAll, Node::Connection { .. }) => {
                let names: Vec<String> = self.sessions.keys().cloned().collect();
                for name in names {
                    self.disconnect(&name, cx);
                }
            }
            (
                TreeAction::NewObject(kind),
                Node::Database {
                    connection, name, ..
                },
            ) => {
                let Some(session) = self.sessions.get(connection) else {
                    return;
                };
                match new_object(&*session.driver, name, kind) {
                    Ok(script) => self.open_query_in(connection, name, &script, window, cx),
                    Err(error) => notify_error(window, cx, error),
                }
            }
            (
                TreeAction::TableDetails,
                Node::Database {
                    connection, name, ..
                },
            ) => self.open_details(connection, name, window, cx),
            (
                TreeAction::FindText,
                Node::Database {
                    connection, name, ..
                },
            ) => self.open_find_text(connection, name, window, cx),
            (
                TreeAction::CopyTable,
                Node::Table {
                    connection,
                    database,
                    name,
                    ..
                },
            ) => self.open_copy_table(connection, database, name, window, cx),
            (
                TreeAction::BulkEdit,
                Node::Database {
                    connection, name, ..
                },
            ) => self.open_bulk_edit(connection, name, window, cx),
            (
                TreeAction::CompareTables,
                Node::Table {
                    connection,
                    database,
                    name,
                    ..
                },
            ) => self.open_compare(connection, database, name, window, cx),
            (
                TreeAction::InsertFiles,
                Node::Table {
                    connection,
                    database,
                    name,
                    ..
                },
            ) => self.choose_files(connection, database, name, window, cx),
            (TreeAction::ServerInfo, Node::Connection { name, .. }) => {
                self.open_server_info(name, window, cx)
            }
            (TreeAction::Flush(flush), Node::Connection { name, .. }) => {
                let statements = vec![flush.sql().to_owned()];
                self.run_script(name, None, statements, window, cx)
            }
            (TreeAction::CommandStatistics, Node::Connection { name, .. }) => {
                self.open_command_statistics(name, window, cx)
            }
            (TreeAction::ExportConnections, Node::Connection { .. }) => {
                self.export_connections(window, cx)
            }
            (TreeAction::ImportConnections, Node::Connection { .. }) => {
                self.choose_connections(window, cx)
            }
            (TreeAction::CollapseAll, Node::Connection { name, .. }) => {
                if let Some(session) = self.sessions.get_mut(name) {
                    session.expanded.clear();
                }
                self.rebuild(cx);
                self.schedule_save(cx);
            }
            (TreeAction::SortByName | TreeAction::SortBySize, Node::Connection { .. }) => {
                self.sort_by_size = action == TreeAction::SortBySize;
                self.rebuild(cx);
            }
            (TreeAction::Edit, Node::Connection { name, .. }) => {
                let original = self.connection(name).cloned();
                self.open_form(original, None, window, cx)
            }
            (TreeAction::Refresh, Node::Table { .. }) => self.refresh_view(window, cx),
            (
                TreeAction::Refresh,
                Node::Database {
                    connection, name, ..
                },
            ) => self.expand_database(connection.clone(), name.clone(), window, cx),
            (TreeAction::Refresh, Node::Connection { .. }) => self.refresh_tree(window, cx),
            (
                TreeAction::OpenData | TreeAction::OpenStructure,
                Node::Table {
                    connection,
                    database,
                    name,
                    ..
                },
            ) => {
                self.open_table(
                    connection.clone(),
                    database.clone(),
                    name.clone(),
                    window,
                    cx,
                );
                let view = if action == TreeAction::OpenData {
                    View::Data
                } else {
                    View::Structure
                };
                self.activate(view, window, cx);
            }
            (
                TreeAction::RunFile,
                Node::Database {
                    connection, name, ..
                },
            ) => self.choose_script(connection, name, window, cx),
            (
                TreeAction::ExportDatabase,
                Node::Database {
                    connection, name, ..
                },
            ) => self.open_export(connection, name, window, cx),
            (
                TreeAction::Maintenance,
                Node::Database {
                    connection, name, ..
                },
            ) => self.open_maintenance(connection, name, window, cx),
            (TreeAction::CreateDatabase, Node::Connection { name, .. }) => {
                self.open_database_form(name, None, window, cx)
            }
            (TreeAction::Accounts, Node::Connection { name, .. }) => {
                self.open_accounts(name, window, cx)
            }
            (
                TreeAction::AlterDatabase,
                Node::Database {
                    connection, name, ..
                },
            ) => self.open_database_form(connection, Some(name.clone()), window, cx),
            (
                TreeAction::DropDatabase,
                Node::Database {
                    connection, name, ..
                },
            ) => self.drop_database(connection, name, window, cx),
            (
                TreeAction::RenameTable | TreeAction::DuplicateTable,
                Node::Table {
                    connection,
                    database,
                    name,
                    ..
                },
            ) => self.name_table(connection, database, name, action, window, cx),
            (
                TreeAction::TruncateTable | TreeAction::DropTable,
                Node::Table {
                    connection,
                    database,
                    name,
                    ..
                },
            ) => self.empty_or_drop(connection, database, name, action, window, cx),
            (
                TreeAction::CreateTable,
                Node::Database {
                    connection, name, ..
                },
            ) => self.name_table(connection, name, "", action, window, cx),
            (
                TreeAction::InsertName,
                Node::Database {
                    connection, name, ..
                },
            ) => self.insert_name(connection, name, window, cx),
            (
                TreeAction::InsertName,
                Node::Table {
                    connection, name, ..
                },
            ) => self.insert_name(connection, name, window, cx),
            (
                TreeAction::InsertName,
                Node::Object {
                    connection, object, ..
                },
            ) => self.insert_name(connection, &object.name, window, cx),
            (TreeAction::CopyName, Node::Database { name, .. }) => {
                self.copy(name.clone(), window, cx)
            }
            (TreeAction::CopyName, Node::Table { name, .. }) => {
                self.copy(name.to_string(), window, cx)
            }
            (TreeAction::CopyName, Node::Object { object, .. }) => {
                self.copy(object.name.clone(), window, cx)
            }
            (
                TreeAction::ShowDefinition | TreeAction::EditDefinition | TreeAction::CopyCreate,
                Node::Table { view: true, .. } | Node::Object { .. },
            ) => self.object_definition(node, action, window, cx),
            (
                TreeAction::Generate(template),
                Node::Table {
                    connection,
                    database,
                    name,
                    ..
                },
            ) => {
                let Some(session) = self.sessions.get(connection) else {
                    return;
                };
                let (driver, database, table) =
                    (session.driver.clone(), database.clone(), name.to_string());
                cx.spawn_in(window, async move |this, cx| {
                    let result = backend::run(async move {
                        let columns = driver.columns(&database, &table).await?;
                        Ok(driver.template_sql(template, &database, &table, &columns))
                    })
                    .await;
                    let _ = this.update_in(cx, |this, window, cx| match result {
                        Ok(sql) => this.open_query_with(&sql, window, cx),
                        Err(error) => notify_error(window, cx, error),
                    });
                })
                .detach();
            }
            (TreeAction::DropObject, Node::Table { view: true, .. } | Node::Object { .. }) => {
                self.drop_object(node, window, cx)
            }
            (
                TreeAction::CopyCreate,
                Node::Table {
                    connection,
                    database,
                    name,
                    ..
                },
            ) => {
                let Some(session) = self.sessions.get(connection) else {
                    return;
                };
                let (driver, database, table) =
                    (session.driver.clone(), database.clone(), name.to_string());
                cx.spawn_in(window, async move |this, cx| {
                    let result =
                        backend::run(
                            async move { driver.create_statement(&database, &table).await },
                        )
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| match result {
                        Ok(sql) => this.copy(sql, window, cx),
                        Err(error) => notify_error(window, cx, error),
                    });
                })
                .detach();
            }
            _ => {}
        }
    }

    /// Asks where, and writes the saved connections there.
    fn export_connections(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = match arumu_core::storage::export_connections(&self.saved) {
            Ok(text) => text,
            Err(error) => return notify_error(window, cx, error),
        };
        let home = std::env::home_dir().unwrap_or_default();
        let path = cx.prompt_for_new_path(&home, Some("connections.json"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let written = cx
                .background_spawn(async move { std::fs::write(path, text) })
                .await;
            let _ = this.update_in(cx, |_, window, cx| match written {
                Ok(()) => window
                    .push_notification(Notification::success(tr("tree.connections_exported")), cx),
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Asks for a file of connections to add to the saved ones.
    fn choose_connections(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.import_connections(path, window, cx)
            });
        })
        .detach();
    }

    /// Adds the connections of a file, keeping the ones saved already.
    pub(crate) fn import_connections(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => return notify_error(window, cx, error),
        };
        let (all, skipped) = match arumu_core::storage::import_connections(&text, &self.saved) {
            Ok(result) => result,
            Err(error) => return notify_error(window, cx, error),
        };
        let added = all.len() - self.saved.len();
        if added > 0 {
            if let Err(error) = self.storage.save_connections(&all) {
                return notify_error(window, cx, format!("connections.json: {error}"));
            }
            self.saved = all;
            self.rebuild(cx);
        }
        let message = rust_i18n::t!(
            "tree.connections_imported",
            added = added,
            skipped = skipped
        );
        window.push_notification(Notification::success(message.to_string()), cx);
    }

    /// Shows what the server says about itself.
    pub(crate) fn open_server_info(
        &mut self,
        connection: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_facts(connection, false, window, cx)
    }

    /// Shows how often each kind of command ran on the server.
    pub(crate) fn open_command_statistics(
        &mut self,
        connection: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_facts(connection, true, window, cx)
    }

    /// Asks for files, then for the columns that take their contents and names.
    fn choose_files(
        &mut self,
        connection: &str,
        database: &str,
        table: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        let (connection, database, table) =
            (connection.to_owned(), database.to_owned(), table.to_owned());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_insert_files(&connection, &database, &table, paths, window, cx)
            });
        })
        .detach();
    }

    pub(crate) fn open_insert_files(
        &mut self,
        connection: &str,
        database: &str,
        table: &str,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let driver = session.driver.clone();
        let (database, table) = (database.to_owned(), table.to_owned());
        cx.spawn_in(window, async move |this, cx| {
            let (listing, db, name) = (driver.clone(), database.clone(), table.clone());
            let columns = backend::run(async move { listing.columns(&db, &name).await }).await;
            let _ = this.update_in(cx, |this, window, cx| match columns {
                Ok(columns) => {
                    let title = format!("{} · {table}", tr("tree.insert_files"));
                    let view = cx.new(|cx| {
                        InsertFiles::new(driver, database, table, columns, paths, window, cx)
                    });
                    this.insert_files = Some(view.clone());
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog.title(title.clone()).w(px(480.)).child(view.clone())
                    });
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// A dialog to compare a table with any other one of the databases that are open.
    fn open_compare(
        &mut self,
        connection: &str,
        database: &str,
        table: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let mut others: Vec<(String, String)> = session
            .tables
            .iter()
            .flat_map(|(db, tables)| {
                tables
                    .iter()
                    .map(move |(name, _)| (db.clone(), name.to_string()))
            })
            .filter(|(db, name)| !(db == database && name == table))
            .collect();
        others.sort();
        if others.is_empty() {
            return notify_error(window, cx, tr("compare.nothing"));
        }
        let driver = session.driver.clone();
        let title = format!("{} · {table}", tr("tree.compare_tables"));
        let (database, table) = (database.to_owned(), table.to_owned());
        let view = cx.new(|cx| CompareTables::new(driver, database, table, others, window, cx));
        self.compare_tables = Some(view.clone());
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(640.)).child(view.clone())
        });
    }

    /// A dialog with the accounts of the server, which it lists with their privileges.
    pub(crate) fn open_accounts(
        &mut self,
        connection: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let driver = session.driver.clone();
        cx.spawn_in(window, async move |this, cx| {
            let listing = driver.clone();
            let databases = backend::run(async move { listing.databases().await }).await;
            let _ = this.update_in(cx, |this, window, cx| match databases {
                Ok(databases) => {
                    let view = cx.new(|cx| AccountManager::new(driver, databases, window, cx));
                    this.accounts = Some(view.clone());
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog
                            .title(tr("tree.accounts"))
                            .w(px(760.))
                            .child(view.clone())
                    });
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// A dialog to give several tables of a database the same engine, collation or comment.
    fn open_bulk_edit(
        &mut self,
        connection: &str,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let (driver, database) = (session.driver.clone(), database.to_owned());
        cx.spawn_in(window, async move |this, cx| {
            let (listing, name) = (driver.clone(), database.clone());
            let lists = backend::run(async move {
                let tables = listing.tables(&name).await?;
                let engines = listing.engines().await.unwrap_or_default();
                let collations = listing.collations().await.unwrap_or_default();
                Ok((tables, engines, collations))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| match lists {
                Ok((tables, engines, collations)) => {
                    let names = tables.into_iter().map(|t| t.name).collect();
                    let collations = collations.into_iter().map(|c| c.name).collect();
                    let view = cx.new(|cx| {
                        BulkEdit::new(driver, database, names, engines, collations, window, cx)
                    });
                    this.bulk_edit = Some(view.clone());
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog
                            .title(tr("tree.bulk_edit"))
                            .w(px(520.))
                            .child(view.clone())
                    });
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// A dialog to copy a table to a database of any open server of the same kind.
    fn open_copy_table(
        &mut self,
        connection: &str,
        database: &str,
        table: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let driver = session.driver.clone();
        let syntax = driver.syntax();
        let mut names: Vec<&String> = self.sessions.keys().collect();
        names.sort();
        let mut destinations = Vec::new();
        for name in names {
            let other = &self.sessions[name];
            if other.driver.syntax() != syntax {
                continue;
            }
            for target in &other.databases {
                // Not onto itself.
                if name == connection && target == database {
                    continue;
                }
                destinations.push(Destination {
                    connection: name.clone(),
                    driver: other.driver.clone(),
                    database: target.clone(),
                });
            }
        }
        if destinations.is_empty() {
            return notify_error(window, cx, tr("copy.nowhere"));
        }
        let title = format!("{} · {table}", tr("tree.copy_table"));
        let (database, table) = (database.to_owned(), table.to_owned());
        let view = cx.new(|cx| CopyTable::new(driver, database, table, destinations, window, cx));
        self.copy_table = Some(view.clone());
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(520.)).child(view.clone())
        });
    }

    /// A dialog that looks for text in every table of a database, and opens the one picked.
    fn open_find_text(
        &mut self,
        connection: &str,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let driver = session.driver.clone();
        let (connection, database) = (connection.to_owned(), database.to_owned());
        let name = database.clone();
        let view = cx.new(|cx| FindText::new(driver, name, window, cx));
        let subscription = cx.subscribe_in(&view, window, {
            let (connection, database) = (connection.clone(), database.clone());
            move |this, _, hit: &OpenHit, window, cx| {
                window.close_dialog(cx);
                this.open_table(
                    connection.clone(),
                    database.clone(),
                    hit.table.clone().into(),
                    window,
                    cx,
                );
                let needle = hit.needle.clone();
                this.data.update(cx, |data, cx| {
                    data.filter
                        .update(cx, |input, cx| input.set_value(needle, window, cx));
                    data.apply_filter(window, cx);
                });
            }
        });
        self.subscriptions.push(subscription);
        self.find_text = Some(view.clone());
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(format!("{} · {database}", tr("tree.find_text")))
                .w(px(560.))
                .child(view.clone())
        });
    }

    /// Reads what each table of a database is, to list it in a dialog.
    fn open_details(
        &mut self,
        connection: &str,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let (driver, name) = (session.driver.clone(), database.to_owned());
        let title = SharedString::from(database.to_owned());
        cx.spawn_in(window, async move |this, cx| {
            let rows = backend::run(async move { driver.table_details(&name).await }).await;
            let _ = this.update_in(cx, |_, window, cx| match rows {
                Ok(rows) => show_details(window, cx, title, rows),
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    fn open_facts(
        &mut self,
        connection: &str,
        statistics: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let driver = session.driver.clone();
        let title = SharedString::from(if statistics {
            tr("tree.command_statistics").to_string()
        } else {
            connection.to_owned()
        });
        cx.spawn_in(window, async move |this, cx| {
            let facts = backend::run(async move {
                if statistics {
                    driver.command_statistics().await
                } else {
                    driver.server_info().await
                }
            })
            .await;
            let _ = this.update_in(cx, |_, window, cx| match facts {
                Ok(facts) => show_facts(window, cx, title, facts),
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Lists the tables of a database in a window to run maintenance on some of them.
    pub(crate) fn open_maintenance(
        &mut self,
        connection: &str,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let (driver, database) = (session.driver.clone(), database.to_owned());
        cx.spawn_in(window, async move |this, cx| {
            let (listing, name) = (driver.clone(), database.clone());
            let tables = backend::run(async move { listing.tables(&name).await }).await;
            let _ = this.update_in(cx, |this, window, cx| match tables {
                Ok(tables) => {
                    let names = tables.into_iter().map(|t| t.name).collect();
                    let view = cx.new(|_| Maintenance::new(driver, database, names));
                    this.maintenance = Some(view.clone());
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog
                            .title(tr("tree.maintenance"))
                            .w(px(520.))
                            .child(view.clone())
                    });
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Lists the tables of a database in a window where some are chosen to be written to a file.
    pub(crate) fn open_export(
        &mut self,
        connection: &str,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let (driver, database) = (session.driver.clone(), database.to_owned());
        self.database_export = None;
        cx.spawn_in(window, async move |this, cx| {
            let (listing, other, name) = (driver.clone(), driver.clone(), database.clone());
            let tables = backend::run(async move { listing.tables(&name).await }).await;
            let name = database.clone();
            // A view has no rows of its own to dump.
            let views: Vec<String> = backend::run(async move { other.objects(&name).await })
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|o| o.kind == ObjectKind::View)
                .map(|o| o.name)
                .collect();
            let _ = this.update_in(cx, |this, window, cx| match tables {
                Ok(tables) => {
                    let names = tables
                        .into_iter()
                        .map(|t| t.name)
                        .filter(|n| !views.contains(n))
                        .collect();
                    let form =
                        cx.new(|cx| ExportDatabase::new(driver, database, names, window, cx));
                    this.database_export = Some(form.clone());
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog
                            .title(tr("tree.export_database"))
                            .w(px(480.))
                            .overlay_closable(false)
                            .child(form.clone())
                    });
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Asks for a `.sql` file to run on the database.
    fn choose_script(
        &mut self,
        connection: &str,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        let (connection, database) = (connection.to_owned(), database.to_owned());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.run_script_file(&connection, &database, path, window, cx)
            });
        })
        .detach();
    }

    /// Reads the file, and runs its statements with a window that shows the progress.
    pub(crate) fn run_script_file(
        &mut self,
        connection: &str,
        database: &str,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let (driver, database) = (session.driver.clone(), database.to_owned());
        let name: SharedString = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            .into();
        cx.spawn_in(window, async move |this, cx| {
            let read = cx
                .background_spawn(async move { std::fs::read_to_string(path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let text = match read {
                    Ok(text) => text,
                    Err(error) => return notify_error(window, cx, error),
                };
                let syntax = driver.syntax();
                let statements: Vec<String> = arumu_core::sql::split_statements(&text, syntax)
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                if statements.is_empty() {
                    return notify_error(window, cx, tr("run_file.empty"));
                }
                let run = cx.new(|_| RunFile::new(name, statements.len(), driver));
                this.file_run = Some(run.clone());
                run.update(cx, |run, cx| {
                    run.begin(Some(database), statements, window, cx)
                });
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog
                        .title(tr("tree.run_file"))
                        .w(px(520.))
                        .overlay_closable(false)
                        .child(run.clone())
                });
            });
        })
        .detach();
    }

    /// Writes the name, quoted for the engine, where the cursor is in a query tab; one is made if
    /// there is none.
    pub(crate) fn insert_name(
        &mut self,
        connection: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let quoted = session.driver.escape_identifier(name);
        if self.tabs.is_empty() {
            self.add_tab(window, cx);
        }
        let view = match self.active_view() {
            Some(view) => view,
            None => {
                let id = self.tabs[0].id.clone();
                self.activate(View::Query(id), window, cx);
                self.tabs[0].view.clone()
            }
        };
        view.update(cx, |view, cx| view.insert_text(&quoted, window, cx));
        self.schedule_save(cx);
    }

    /// A new tab holding `sql`, that runs on the database of that connection.
    pub(crate) fn open_query_in(
        &mut self,
        connection: &str,
        database: &str,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.sessions.get(connection) {
            let target = Target {
                driver: session.driver.clone(),
                connection: connection.to_owned(),
                database: Some(database.to_owned()),
            };
            self.set_target(Some(target), window, cx);
        }
        self.open_query_with(sql, window, cx);
    }

    /// A new tab holding `sql`, so that what is already in the editors is not lost.
    pub(crate) fn open_query_with(
        &mut self,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_tab(window, cx);
        self.insert_query(sql, window, cx);
    }

    /// What a line stands for, when it is a view, routine, trigger or event.
    fn object_of(node: &Node) -> Option<(String, String, DbObject)> {
        match node {
            Node::Table {
                connection,
                database,
                name,
                view: true,
                ..
            } => Some((
                connection.clone(),
                database.clone(),
                DbObject {
                    kind: ObjectKind::View,
                    name: name.to_string(),
                    detail: None,
                },
            )),
            Node::Object {
                connection,
                database,
                object,
            } => Some((connection.clone(), database.clone(), object.clone())),
            _ => None,
        }
    }

    /// Reads the statement that creates an object, to show it or copy it.
    fn object_definition(
        &mut self,
        node: &Node,
        action: TreeAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((connection, database, object)) = Self::object_of(node) else {
            return;
        };
        let Some(session) = self.sessions.get(&connection) else {
            return;
        };
        let driver = session.driver.clone();
        let title: SharedString = format!("{} {}", object.kind.keyword(), object.name).into();
        let dialect = driver.clone();
        let (named, owner) = (database.clone(), object.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result =
                backend::run(async move { driver.object_definition(&database, &object).await })
                    .await;
            let (database, object) = (named, owner);
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(sql) if action == TreeAction::CopyCreate => this.copy(sql, window, cx),
                Ok(definition) if action == TreeAction::EditDefinition => {
                    match edit_script(&*dialect, &database, &object, &definition) {
                        Ok(script) => {
                            this.open_query_in(&connection, &database, &script, window, cx)
                        }
                        Err(error) => notify_error(window, cx, error),
                    }
                }
                Ok(sql) => show_sql(window, cx, title, sql),
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Asks, showing the statement, and drops a view, routine, trigger or event.
    fn drop_object(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) {
        let Some((connection, database, object)) = Self::object_of(node) else {
            return;
        };
        let Some(session) = self.sessions.get(&connection) else {
            return;
        };
        let sql = match session.driver.drop_object_sql(&database, &object) {
            Ok(sql) => sql,
            Err(error) => return notify_error(window, cx, error),
        };
        let workspace = cx.weak_entity();
        let statement = sql.clone();
        confirm(
            window,
            cx,
            tr("tree.drop_object"),
            Some(sql.into()),
            tr("tree.drop"),
            move |window, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    if object.kind == ObjectKind::View {
                        this.forget_table(&connection, &database, &object.name, cx);
                    }
                    let database = Some(database.clone());
                    this.run_script(&connection, database, vec![statement.clone()], window, cx)
                });
            },
        );
    }

    /// Asks for the name of a new database and creates it.
    pub(crate) fn open_database_form(
        &mut self,
        connection: &str,
        existing: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let (driver, connection) = (session.driver.clone(), connection.to_owned());
        let listed = driver.clone();
        self.new_database = None;
        cx.spawn_in(window, async move |this, cx| {
            // Without the list the form still works, with the server's default.
            let collations = backend::run(async move { listed.collations().await })
                .await
                .unwrap_or_default();
            // What an existing database has now.
            let reading = driver.clone();
            let known = existing.clone();
            let current = match known {
                Some(name) => backend::run(async move { reading.database_collation(&name).await })
                    .await
                    .ok()
                    .flatten(),
                None => None,
            };
            let existing = existing.map(|name| (name, current));
            let alter = existing.is_some();
            let _ = this.update_in(cx, |this, window, cx| {
                let form = cx.new(|cx| DatabaseForm::new(driver, existing, collations, window, cx));
                cx.subscribe_in(
                    &form,
                    window,
                    move |this, _, run: &Run, window, cx| match &run.0 {
                        Ok(statements) => {
                            window.close_dialog(cx);
                            this.run_script(&connection, None, statements.clone(), window, cx);
                        }
                        Err(error) => notify_error(window, cx, error.to_string()),
                    },
                )
                .detach();
                this.new_database = Some(form.clone());
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog
                        .title(tr(if alter {
                            "tree.alter_database"
                        } else {
                            "tree.create_database"
                        }))
                        .w(px(480.))
                        .child(form.clone())
                });
            });
        })
        .detach();
    }

    /// Asks, showing the statement, and drops a database.
    pub(crate) fn drop_database(
        &mut self,
        connection: &str,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let sql = match session.driver.drop_database_sql(database) {
            Ok(sql) => sql,
            Err(error) => return notify_error(window, cx, error),
        };
        let (workspace, connection) = (cx.weak_entity(), connection.to_owned());
        let database = database.to_owned();
        let statement = sql.clone();
        confirm(
            window,
            cx,
            tr("tree.drop_database"),
            Some(sql.into()),
            tr("tree.drop"),
            move |window, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    this.forget_database(&connection, &database, cx);
                    this.run_script(&connection, None, vec![statement.clone()], window, cx)
                });
            },
        );
    }

    /// Asks for the new name of a table, to rename it or to copy it.
    fn name_table(
        &mut self,
        connection: &str,
        database: &str,
        table: &str,
        action: TreeAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let (driver, connection) = (session.driver.clone(), connection.to_owned());
        let (database, table) = (database.to_owned(), table.to_owned());
        let mode = match action {
            TreeAction::CreateTable => TableName::Create,
            TreeAction::RenameTable => TableName::Rename,
            _ => TableName::Duplicate,
        };
        // The form of the last time is no longer the one to fill in.
        self.table_name = None;
        let reading = driver.clone();
        let (read_database, read_table) = (database.clone(), table.clone());
        cx.spawn_in(window, async move |this, cx| {
            // The definition is only needed to copy a table, and a failure shows up then.
            let create_sql = if mode == TableName::Duplicate {
                backend::run(
                    async move { reading.create_statement(&read_database, &read_table).await },
                )
                .await
                .unwrap_or_default()
            } else {
                String::new()
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let (database_name, table_name) = (database.clone(), table.clone());
                let form = cx.new(|cx| {
                    TableNameForm::new(mode, driver, database, table, create_sql, window, cx)
                });
                cx.subscribe_in(
                    &form,
                    window,
                    move |this, _, run: &Run, window, cx| match &run.0 {
                        Ok(statements) => {
                            window.close_dialog(cx);
                            if mode == TableName::Rename {
                                this.forget_table(&connection, &database_name, &table_name, cx);
                            }
                            let database = Some(database_name.clone());
                            // A new table is opened in its structure, to add the columns.
                            let then: Option<Then> = (mode == TableName::Create).then(|| {
                                let (connection, database, table) =
                                    (connection.clone(), database_name.clone(), run.1.clone());
                                Box::new(
                                    move |this: &mut Workspace,
                                          window: &mut Window,
                                          cx: &mut Context<Workspace>| {
                                        let open = this
                                            .sessions
                                            .get(&connection)
                                            .is_some_and(|s| s.expanded.contains(&database));
                                        if !open {
                                            this.toggle_database(
                                                connection.clone(),
                                                database.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                        this.open_table(
                                            connection.clone(),
                                            database,
                                            table.into(),
                                            window,
                                            cx,
                                        );
                                        this.activate(View::Structure, window, cx);
                                    },
                                ) as Then
                            });
                            this.run_script_then(
                                &connection,
                                database,
                                statements.clone(),
                                then,
                                window,
                                cx,
                            );
                        }
                        Err(error) => notify_error(window, cx, error.to_string()),
                    },
                )
                .detach();
                this.table_name = Some(form.clone());
                let title = tr(match mode {
                    TableName::Create => "tree.create_table",
                    TableName::Rename => "tree.rename_table",
                    TableName::Duplicate => "tree.duplicate_table",
                });
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog.title(title.clone()).w(px(480.)).child(form.clone())
                });
            });
        })
        .detach();
    }

    /// Asks, showing the statements, and empties or drops a table.
    fn empty_or_drop(
        &mut self,
        connection: &str,
        database: &str,
        table: &str,
        action: TreeAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let built = if action == TreeAction::DropTable {
            session
                .driver
                .drop_table_sql(database, table)
                .map(|sql| vec![sql])
        } else {
            session.driver.truncate_table_sql(database, table)
        };
        let statements = match built {
            Ok(statements) => statements,
            Err(error) => return notify_error(window, cx, error),
        };
        let (workspace, connection) = (cx.weak_entity(), connection.to_owned());
        let (database, table) = (database.to_owned(), table.to_owned());
        let (title, accept) = if action == TreeAction::DropTable {
            ("tree.drop_table", "tree.drop")
        } else {
            ("tree.truncate_table", "tree.truncate")
        };
        confirm(
            window,
            cx,
            tr(title),
            Some(statements.join(";\n").into()),
            tr(accept),
            move |window, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    if action == TreeAction::DropTable {
                        this.forget_table(&connection, &database, &table, cx);
                    }
                    let database = Some(database.clone());
                    this.run_script(&connection, database, statements.clone(), window, cx)
                });
            },
        );
    }

    /// Stops showing a table that is going away or changing its name.
    fn forget_table(
        &mut self,
        connection: &str,
        database: &str,
        table: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let driver = session.driver.clone();
        let shown = self
            .selected
            .as_ref()
            .is_some_and(|s| s.0 == connection && s.1 == database && *s.2 == *table);
        if shown {
            self.data.update(cx, |data, cx| data.close(&driver, cx));
            self.structure
                .update(cx, |view, cx| view.close(&driver, cx));
            self.selected = None;
        }
    }

    /// Stops showing what belongs to a database that is going away.
    fn forget_database(&mut self, connection: &str, database: &str, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.get_mut(connection) else {
            return;
        };
        session.expanded.remove(database);
        session.tables.remove(database);
        let driver = session.driver.clone();
        if self
            .selected
            .as_ref()
            .is_some_and(|s| s.0 == connection && s.1 == database)
        {
            self.data.update(cx, |data, cx| data.close(&driver, cx));
            self.structure
                .update(cx, |view, cx| view.close(&driver, cx));
            self.selected = None;
        }
        if self
            .target
            .as_ref()
            .is_some_and(|t| t.connection == connection && t.database.as_deref() == Some(database))
        {
            self.target = None;
            self.schema.borrow_mut().clear();
        }
    }

    /// Runs statements on a connection, then reads the tree again whatever came of it, as some
    /// may have run. A mistake is shown and the rest of the script is not run.
    pub(crate) fn run_script(
        &mut self,
        connection: &str,
        database: Option<String>,
        statements: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_script_then(connection, database, statements, None, window, cx)
    }

    /// As [`Workspace::run_script`], and `then` runs once every statement has worked.
    pub(crate) fn run_script_then(
        &mut self,
        connection: &str,
        database: Option<String>,
        statements: Vec<String>,
        then: Option<Then>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let driver = session.driver.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                let runs = driver
                    .execute(database.as_deref(), &statements, &CancelHandle::default())
                    .await?;
                match runs.into_iter().find_map(|run| run.outcome.err()) {
                    Some(error) => Err(error),
                    None => Ok(()),
                }
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        window.push_notification(Notification::success(tr("tree.done")), cx);
                        if let Some(then) = then {
                            then(this, window, cx);
                        }
                    }
                    Err(error) => notify_error(window, cx, error),
                }
                this.refresh_tree(window, cx);
            });
        })
        .detach();
    }

    /// Puts text on the clipboard and says so.
    pub(crate) fn copy(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification(Notification::info(tr("tree.copied")), cx);
    }
}

/// The sizes of a table list are written as people read them.
pub(crate) fn readable_details(mut rows: arumu_core::Rows) -> arumu_core::Rows {
    use arumu_core::Value;
    if let Some(size) = rows.columns.iter().position(|c| c == "Size") {
        for row in &mut rows.rows {
            if let Some(Value::Text(text)) = row.get(size)
                && let Ok(bytes) = text.parse::<u64>()
            {
                row[size] = Value::text(crate::sidebar::readable_size(bytes));
            }
        }
    }
    rows
}

/// A dialog with a table of what each table and view of a database is.
fn show_details(
    window: &mut Window,
    cx: &mut gpui::App,
    title: SharedString,
    rows: arumu_core::Rows,
) {
    let grid = cx.new(|cx| {
        gpui_component::table::TableState::new(crate::grid::Grid::default(), window, cx)
            .cell_selectable(true)
    });
    let count = rows.rows.len();
    grid.update(cx, |grid, cx| {
        grid.delegate_mut().set(readable_details(rows), &[]);
        grid.refresh(cx);
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        dialog
            .title(format!("{title}  ({count})"))
            .w(px(860.))
            .child(
                div()
                    .h(px(420.))
                    .child(crate::ui::striped_table(&grid, window, cx)),
            )
    });
}

/// A dialog with a name and a value on each line.
fn show_facts(
    window: &mut Window,
    cx: &mut gpui::App,
    title: SharedString,
    facts: Vec<(String, String)>,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;
        let lines = facts.iter().map(|(name, value)| {
            h_flex()
                .gap_3()
                .child(
                    div()
                        .w(px(140.))
                        .flex_none()
                        .text_sm()
                        .text_color(muted)
                        .child(SharedString::from(name.clone())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono.clone())
                        .text_sm()
                        .child(SharedString::from(value.clone())),
                )
        });
        dialog.title(title.clone()).w(px(520.)).child(
            v_flex()
                .id("facts")
                .gap_2()
                .max_h(px(420.))
                .overflow_y_scroll()
                .children(lines),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_offers_what_fits_it() {
        let table = Node::Table {
            connection: "c".into(),
            database: "d".into(),
            name: "t".into(),
            size: 0,
            view: false,
        };
        let all: Vec<TreeAction> = actions(&table, true, true).into_iter().flatten().collect();
        assert!(all.contains(&TreeAction::CopyCreate));
        assert!(all.contains(&TreeAction::OpenStructure));

        let database = Node::Database {
            connection: "c".into(),
            name: "d".into(),
            expanded: false,
        };
        let all: Vec<TreeAction> = actions(&database, true, true)
            .into_iter()
            .flatten()
            .collect();
        assert!(!all.contains(&TreeAction::CopyCreate));
        assert!(all.contains(&TreeAction::DropDatabase));
        // Not where the engine has no databases to drop.
        let all: Vec<TreeAction> = actions(&database, false, true)
            .into_iter()
            .flatten()
            .collect();
        assert!(!all.contains(&TreeAction::DropDatabase));

        // The FLUSH commands are for MySQL: an open connection that manages and alters databases.
        let open = Node::Connection {
            name: "c".into(),
            connected: true,
        };
        let flush = |manage, alter| {
            actions(&open, manage, alter)
                .into_iter()
                .flatten()
                .filter(|a| matches!(a, TreeAction::Flush(_)))
                .count()
        };
        assert_eq!(
            (flush(true, true), flush(true, false), flush(false, false)),
            (5, 0, 0)
        );

        // A connection that is not open can be opened, not closed or refreshed.
        let closed = Node::Connection {
            name: "c".into(),
            connected: false,
        };
        let all: Vec<TreeAction> = actions(&closed, true, true).into_iter().flatten().collect();
        assert!(all.contains(&TreeAction::Connect));
        assert!(!all.contains(&TreeAction::CreateDatabase));
        assert!(!all.contains(&TreeAction::Disconnect));
        assert!(!all.contains(&TreeAction::Refresh));
    }
}
