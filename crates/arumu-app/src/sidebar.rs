//! The tree of connections, databases and tables.

use gpui::{
    Context, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
    uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};

use crate::tr;
use crate::workspace::Workspace;

/// One visible line of the tree.
#[derive(Clone)]
pub(crate) enum Node {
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
        size: u64,
    },
}

/// What a line stands for, whatever its position after a rebuild.
pub(crate) type NodeKey = (String, Option<String>, Option<SharedString>);

impl Node {
    fn key(&self) -> NodeKey {
        match self {
            Node::Connection { name, .. } => (name.clone(), None, None),
            Node::Database {
                connection, name, ..
            } => (connection.clone(), Some(name.clone()), None),
            Node::Table {
                connection,
                database,
                name,
                ..
            } => (
                connection.clone(),
                Some(database.clone()),
                Some(name.clone()),
            ),
        }
    }
}

fn readable_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024. && unit + 1 < UNITS.len() {
        size /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

impl Workspace {
    /// Recomputes the visible lines after anything they show has changed.
    pub(crate) fn rebuild(&mut self, cx: &mut Context<Self>) {
        let wanted_database = self.db_filter.read(cx).value().to_lowercase();
        let wanted_table = self.table_filter.read(cx).value().to_lowercase();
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
                if !database.to_lowercase().contains(&wanted_database) {
                    continue;
                }
                let expanded = session.expanded.contains(database);
                nodes.push(Node::Database {
                    connection: name.clone(),
                    name: database.clone(),
                    expanded,
                });
                if let Some(tables) = session.tables.get(database).filter(|_| expanded) {
                    let matching = tables
                        .iter()
                        .filter(|(table, _)| table.to_lowercase().contains(&wanted_table));
                    nodes.extend(matching.map(|(table, size)| Node::Table {
                        connection: name.clone(),
                        database: database.clone(),
                        name: table.clone(),
                        size: *size,
                    }));
                }
            }
        }
        self.nodes = nodes;
        cx.notify();
    }

    /// The keyboard starts from the line clicked last.
    fn point_at(&mut self, key: NodeKey, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = Some(key);
        self.tree_focus.focus(window, cx);
        cx.notify();
    }

    /// Up and down walk the tree, opening tables on the way; enter does what a
    /// click does elsewhere.
    fn tree_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.nodes.len();
        if count == 0 || event.keystroke.modifiers.modified() {
            return;
        }
        let current = self
            .cursor
            .as_ref()
            .and_then(|key| self.nodes.iter().position(|node| node.key() == *key));
        let next = match event.keystroke.key.as_str() {
            "down" => current.map_or(0, |i| (i + 1) % count),
            "up" => current.map_or(count - 1, |i| (i + count - 1) % count),
            "enter" => {
                match current.map(|i| self.nodes[i].clone()) {
                    Some(Node::Connection {
                        name,
                        connected: false,
                    }) => self.connect(name, true, window, cx),
                    Some(Node::Database {
                        connection, name, ..
                    }) => self.toggle_database(connection, name, window, cx),
                    _ => {}
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        self.tree_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        let node = self.nodes[next].clone();
        self.cursor = Some(node.key());
        if let Node::Table {
            connection,
            database,
            name,
            ..
        } = node
        {
            self.open_table(connection, database, name, window, cx);
            self.tree_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn render_node(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let node = self.nodes[index].clone();
        let height = if self.settings.menu_density == "compact" {
            22.
        } else {
            28.
        };
        let key = node.key();
        let at_cursor = self.cursor.as_ref() == Some(&key);
        let row = h_flex()
            .id(index)
            .w_full()
            .h(px(height))
            .px_2()
            .gap_1()
            .text_sm()
            .cursor_pointer()
            .hover(|style| style.bg(cx.theme().accent))
            .debug_selector(move || format!("node-{index}"));
        let row = if at_cursor {
            row.bg(cx.theme().accent)
        } else {
            row
        };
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
                        this.point_at(key.clone(), window, cx);
                        if !this.sessions.contains_key(&name) {
                            this.connect(name.clone(), true, window, cx)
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
                    this.point_at(key.clone(), window, cx);
                    this.toggle_database(connection.clone(), name.clone(), window, cx)
                })),
            Node::Table {
                connection,
                database,
                name,
                size,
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
                    .child(div().flex_1().truncate().child(name.clone()))
                    // Zero where the engine does not report sizes.
                    .children((size > 0).then(|| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(readable_size(size))
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_table(
                            connection.clone(),
                            database.clone(),
                            name.clone(),
                            window,
                            cx,
                        );
                        this.point_at(key.clone(), window, cx);
                    }))
            }
        }
    }

    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tree = uniform_list(
            "tree",
            self.nodes.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|i| this.render_node(i, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.tree_scroll);
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .p_2()
                    .gap_1()
                    .child(
                        Button::new("new-connection")
                            .flex_1()
                            .label(tr("app.new_connection"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_form(None, None, window, cx)
                            })),
                    )
                    .child(
                        Button::new("refresh-tree")
                            .ghost()
                            .label("⟳")
                            .tooltip(tr("data.refresh"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.refresh_tree(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .label("⚙")
                            .tooltip(tr("settings.title"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .px_2()
                    .pb_2()
                    .gap_1()
                    .child(Input::new(&self.db_filter).small())
                    .child(Input::new(&self.table_filter).small()),
            )
            .children(self.saved.is_empty().then(|| {
                div()
                    .px_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr("app.no_connections"))
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.tree_focus)
                    .on_key_down(cx.listener(Self::tree_key))
                    .child(tree.size_full()),
            )
    }
}
