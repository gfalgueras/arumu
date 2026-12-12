//! The main window: connection tree on the left, data or query on the right.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use arumu_core::Driver as _;
use arumu_core::mysql::MySqlDriver;
use arumu_core::storage::{SavedConnection, Storage};
use gpui::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::{
    ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, h_resizable, resizable_panel, v_flex,
};

use crate::connection_form::{ConnectionForm, Submitted};
use crate::data_view::DataView;
use crate::history_panel::HistoryPanel;
use crate::query_tabs::QueryTab;
use crate::query_view::Target;
use crate::{CloseTab, NewTab, backend, tr};

pub(crate) struct Session {
    pub(crate) driver: Arc<MySqlDriver>,
    databases: Vec<String>,
    /// Loaded on first expansion.
    pub(crate) tables: HashMap<String, Vec<SharedString>>,
    expanded: HashSet<String>,
}

/// One visible line of the tree.
#[derive(Clone)]
enum Node {
    Connection {
        name: String,
        connected: bool,
    },
    Database {
        connection: String,
        name: String,
        expanded: bool,
    },
    Table {
        connection: String,
        database: String,
        name: SharedString,
    },
}

pub struct Workspace {
    pub(crate) storage: Storage,
    saved: Vec<SavedConnection>,
    pub(crate) sessions: HashMap<String, Session>,
    connecting: HashSet<String>,
    nodes: Vec<Node>,
    selected: Option<(String, String, SharedString)>,
    pub(crate) data: Entity<DataView>,
    pub(crate) tabs: Vec<QueryTab>,
    /// The query tab in view, or `None` for the table data.
    pub(crate) active: Option<String>,
    pub(crate) target: Option<Target>,
    pub(crate) history: Entity<HistoryPanel>,
    pub(crate) show_history: bool,
    pub(crate) focus: FocusHandle,
    pub(crate) pending_save: Option<Task<()>>,
    pub(crate) rename_subscription: Option<Subscription>,
    pub(crate) subscriptions: Vec<Subscription>,
    pub(crate) error: Option<SharedString>,
    form_subscription: Option<Subscription>,
}

impl Workspace {
    pub fn new(storage: Storage, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let data = cx.new(|cx| DataView::new(window, cx));
        let history = cx.new(|cx| HistoryPanel::new(storage.clone(), window, cx));
        let (saved, error) = match storage.connections() {
            Ok(saved) => (saved, None),
            Err(error) => (
                Vec::new(),
                Some(format!("connections.json: {error}").into()),
            ),
        };
        let mut this = Workspace {
            storage,
            saved,
            sessions: HashMap::new(),
            connecting: HashSet::new(),
            nodes: Vec::new(),
            selected: None,
            data,
            tabs: Vec::new(),
            active: None,
            target: None,
            history,
            show_history: false,
            focus: cx.focus_handle(),
            pending_save: None,
            rename_subscription: None,
            subscriptions: Vec::new(),
            error,
            form_subscription: None,
        };
        this.rebuild(cx);
        this.restore_tabs(window, cx);
        this.focus_active(window, cx);
        // Flush what the delayed save has not written yet.
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = view.update(cx, |this, cx| this.save_tabs(cx));
            true
        });
        let on_quit = cx.on_app_quit(|this, cx| {
            this.save_tabs(cx);
            async {}
        });
        this.subscriptions.push(on_quit);
        this
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let mut nodes = Vec::new();
        for connection in &self.saved {
            let name = connection.name.clone();
            let session = self.sessions.get(&name);
            nodes.push(Node::Connection {
                name: name.clone(),
                connected: session.is_some(),
            });
            let Some(session) = session else { continue };
            for database in &session.databases {
                let expanded = session.expanded.contains(database);
                nodes.push(Node::Database {
                    connection: name.clone(),
                    name: database.clone(),
                    expanded,
                });
                if let Some(tables) = session.tables.get(database).filter(|_| expanded) {
                    nodes.extend(tables.iter().map(|table| Node::Table {
                        connection: name.clone(),
                        database: database.clone(),
                        name: table.clone(),
                    }));
                }
            }
        }
        self.nodes = nodes;
        cx.notify();
    }

    fn connection(&self, name: &str) -> Option<&SavedConnection> {
        self.saved.iter().find(|c| c.name == name)
    }

    pub(crate) fn connect(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connection(&name).cloned() else {
            return;
        };
        if connection.engine != "mysql" {
            window.push_notification(Notification::warning(tr("conn.unsupported")), cx);
            return;
        }
        if !self.connecting.insert(name.clone()) {
            return;
        }
        self.error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let stored = backend::password(name.clone()).await;
            let password = stored
                .clone()
                .or_else(|| connection.plaintext_password().map(str::to_owned));
            // An Electron-encrypted password exists but cannot be read here.
            if password.is_none()
                && connection
                    .config
                    .password
                    .as_deref()
                    .is_some_and(|p| p.starts_with("enc:"))
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.connecting.remove(&name);
                    let message = tr("conn.reenter_password");
                    this.open_form(Some(connection), Some(message), window, cx);
                });
                return;
            }
            let config = connection.connection_config(password.unwrap_or_default());
            let response = backend::run(async move {
                let driver = MySqlDriver::connect(config).await?;
                let databases = driver.databases().await?;
                Ok((Arc::new(driver), databases))
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                // Dropped from `connecting` by an edit: the answer is stale.
                if !this.connecting.remove(&name) {
                    return;
                }
                match response {
                    Ok((driver, mut databases)) => {
                        databases.retain(|db| !connection.is_hidden(db));
                        this.set_target(
                            Some(Target {
                                driver: driver.clone(),
                                connection: name.clone(),
                                database: connection.config.database.clone(),
                            }),
                            cx,
                        );
                        this.sessions.insert(
                            name,
                            Session {
                                driver,
                                databases,
                                tables: HashMap::new(),
                                expanded: HashSet::new(),
                            },
                        );
                        this.rebuild(cx);
                    }
                    // 1045: access denied, so offer to correct the password.
                    Err(error @ arumu_core::Error::Server { code: 1045, .. }) => {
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
        if let Some(session) = self.sessions.remove(name) {
            self.data
                .update(cx, |data, cx| data.close(&session.driver, cx));
            if self
                .target
                .as_ref()
                .is_some_and(|t| Arc::ptr_eq(&t.driver, &session.driver))
            {
                self.set_target(None, cx);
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
        if !was_expanded {
            session.expanded.insert(database.clone());
        }
        let target = Target {
            driver: driver.clone(),
            connection: connection.clone(),
            database: Some(database.clone()),
        };
        self.set_target(Some(target), cx);
        if was_expanded {
            self.rebuild(cx);
            return;
        }
        self.rebuild(cx);

        // Reloaded on each expansion, so it follows changes made elsewhere.
        cx.spawn_in(window, async move |this, cx| {
            let wanted = database.clone();
            let response = backend::run(async move { driver.tables(&wanted).await }).await;
            let _ = this.update(cx, |this, cx| {
                match response {
                    Ok(tables) => {
                        if let Some(session) = this.sessions.get_mut(&connection) {
                            let names = tables.into_iter().map(|t| t.name.into()).collect();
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
            cx,
        );
        self.data.update(cx, |data, cx| {
            data.show(driver, database.clone(), table.to_string(), window, cx)
        });
        self.selected = Some((connection, database, table));
        self.activate(None, window, cx);
    }

    fn set_target(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.view
                .update(cx, |view, cx| view.set_target(target.clone(), cx));
        }
        self.target = target;
    }

    fn open_form(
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
            let password = match (typed.is_empty(), original) {
                (false, _) => Some(typed),
                (true, Some(original)) if renamed => backend::password(original).await,
                _ => None,
            };
            let stored = match password {
                Some(password) => backend::set_password(name.clone(), password).await,
                None => Ok(()),
            };
            let _ = this.update_in(cx, |this, window, cx| match stored {
                Ok(()) => this.connect(name, window, cx),
                Err(error) => {
                    let message = format!("{}: {error}", tr("conn.keyring_failed"));
                    window.push_notification(Notification::error(message), cx);
                }
            });
        })
        .detach();
    }

    fn render_node(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let node = self.nodes[index].clone();
        let row = h_flex()
            .id(index)
            .w_full()
            .h(px(28.))
            .px_2()
            .gap_1()
            .text_sm()
            .cursor_pointer()
            .hover(|style| style.bg(cx.theme().accent));
        match node {
            Node::Connection { name, connected } => {
                let busy = self.connecting.contains(&name);
                let label: SharedString = name.clone().into();
                let edit = name.clone();
                let close = name.clone();
                row.child(div().flex_1().truncate().child(label))
                    .children(busy.then(|| div().text_xs().child(tr("app.connecting"))))
                    .children(connected.then(|| {
                        Button::new(("close", index))
                            .ghost()
                            .xsmall()
                            .label("✕")
                            .tooltip(tr("conn.disconnect"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.disconnect(&close, cx)
                            }))
                    }))
                    .child(
                        Button::new(("edit", index))
                            .ghost()
                            .xsmall()
                            .label("✎")
                            .tooltip(tr("conn.edit"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let original = this.connection(&edit).cloned();
                                this.open_form(original, None, window, cx)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.sessions.contains_key(&name) {
                            this.connect(name.clone(), window, cx)
                        }
                    }))
            }
            Node::Database {
                connection,
                name,
                expanded,
            } => row
                .pl_5()
                .child(if expanded { "▾" } else { "▸" })
                .child(div().truncate().child(SharedString::from(name.clone())))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_database(connection.clone(), name.clone(), window, cx)
                })),
            Node::Table {
                connection,
                database,
                name,
            } => {
                let selected = self
                    .selected
                    .as_ref()
                    .is_some_and(|s| s.0 == connection && s.1 == database && s.2 == name);
                let row = if selected {
                    row.bg(cx.theme().accent)
                } else {
                    row
                };
                row.pl_10()
                    .child(div().truncate().child(name.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_table(
                            connection.clone(),
                            database.clone(),
                            name.clone(),
                            window,
                            cx,
                        )
                    }))
            }
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tree = uniform_list(
            "tree",
            self.nodes.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|i| this.render_node(i, cx)).collect::<Vec<_>>()
            }),
        );
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .child(
                div().p_2().child(
                    Button::new("new-connection")
                        .w_full()
                        .label(tr("app.new_connection"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_form(None, None, window, cx)
                        })),
                ),
            )
            .children(self.saved.is_empty().then(|| {
                div()
                    .px_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr("app.no_connections"))
            }))
            .child(tree.flex_1())
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.active_view() {
            Some(view) => h_flex()
                .items_stretch()
                .child(div().flex_1().min_w_0().child(view))
                .children(
                    self.show_history
                        .then(|| div().w(px(360.)).child(self.history.clone())),
                ),
            None => div().child(self.data.clone()),
        };
        let main = v_flex()
            .size_full()
            .child(self.render_tabs(cx))
            .children(
                self.error
                    .clone()
                    .map(|error| div().p_2().text_color(cx.theme().danger).child(error)),
            )
            .child(content.flex_1().min_h_0());

        div()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.add_tab(window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if let Some(id) = this.active.clone() {
                    this.close_tab(&id, window, cx);
                }
            }))
            .child(
                h_resizable("layout")
                    .child(
                        resizable_panel()
                            .size(px(260.))
                            .child(self.render_sidebar(cx)),
                    )
                    .child(resizable_panel().child(main)),
            )
    }
}
