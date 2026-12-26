//! The tree of connections, databases and tables.

use gpui::{
    Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, px, relative, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit_assets::IconName as KitIcon;

use crate::tree_menu::TreeAction;
use crate::workspace::Workspace;
use crate::{look, tr};
use arumu_core::{DbObject, ObjectKind};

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
        /// A view, which is browsed like a table.
        view: bool,
    },
    /// A routine, trigger or event.
    Object {
        connection: String,
        database: String,
        object: DbObject,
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
            Node::Object {
                connection,
                database,
                object,
            } => (
                connection.clone(),
                Some(database.clone()),
                // Not the name alone: a trigger may be named like a table.
                Some(format!("{}:{}", object.kind.keyword(), object.name).into()),
            ),
        }
    }
}

pub(crate) fn readable_size(bytes: u64) -> String {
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

/// The tables in the order the tree shows them: by name, or the biggest first.
pub(crate) fn ordered<'a>(
    tables: impl Iterator<Item = &'a (SharedString, u64)>,
    by_size: bool,
) -> Vec<&'a (SharedString, u64)> {
    let mut tables: Vec<_> = tables.collect();
    if by_size {
        tables.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
        });
    } else {
        tables.sort_by_key(|(name, _)| name.to_lowercase());
    }
    tables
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
                    let matching = ordered(
                        tables
                            .iter()
                            .filter(|(table, _)| table.to_lowercase().contains(&wanted_table)),
                        self.sort_by_size,
                    );
                    let objects = session.objects.get(database);
                    let is_view = |table: &SharedString| {
                        objects.is_some_and(|objects| {
                            objects
                                .iter()
                                .any(|o| o.kind == ObjectKind::View && o.name == **table)
                        })
                    };
                    nodes.extend(matching.into_iter().map(|(table, size)| Node::Table {
                        connection: name.clone(),
                        database: database.clone(),
                        name: table.clone(),
                        size: *size,
                        view: is_view(table),
                    }));
                    // Routines, triggers and events come after the tables, grouped by kind.
                    let mut others: Vec<&DbObject> = objects
                        .into_iter()
                        .flatten()
                        .filter(|o| {
                            o.kind != ObjectKind::View
                                && o.name.to_lowercase().contains(&wanted_table)
                        })
                        .collect();
                    others.sort_by_key(|o| (o.kind as u8, o.name.clone()));
                    nodes.extend(others.into_iter().map(|object| Node::Object {
                        connection: name.clone(),
                        database: database.clone(),
                        object: object.clone(),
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
        let compact = self.settings.menu_density == "compact";
        // The tree is a uniform list, so every line has the height of a database line in the
        // Electron app (`py-1.5` with `text-sm`, or `py-0.5` with `text-xs`).
        let height = if compact { 22. } else { 32. };
        let key = node.key();
        let at_cursor = self.cursor.as_ref() == Some(&key);
        let (hover, active, link) = (
            cx.theme().list_hover,
            cx.theme().list_active,
            cx.theme().link,
        );
        let workspace = cx.weak_entity();
        let menu_node = node.clone();
        let manage = match &node {
            Node::Connection { name, .. } => name,
            Node::Database { connection, .. }
            | Node::Table { connection, .. }
            | Node::Object { connection, .. } => connection,
        };
        let manage = self
            .sessions
            .get(manage)
            .is_some_and(|s| s.driver.can_manage_databases());
        let alter = self
            .sessions
            .get(match &node {
                Node::Connection { name, .. } => name,
                Node::Database { connection, .. }
                | Node::Table { connection, .. }
                | Node::Object { connection, .. } => connection,
            })
            .is_some_and(|s| s.driver.can_alter_database());
        let row = h_flex()
            .id(index)
            .relative()
            .w_full()
            .h(px(height))
            .pr_2()
            .gap_2()
            .overflow_hidden()
            .cursor_pointer()
            .text_color(cx.theme().sidebar_foreground)
            .hover(move |style| style.bg(hover))
            .debug_selector(move || format!("node-{index}"));
        let row = if compact {
            row.text_xs()
        } else {
            row.text_sm()
        };
        // A fixed width for the icons, so that names line up.
        let icon = |name: KitIcon, size: f32, color: Hsla| {
            Icon::new(name).size(px(size)).text_color(color)
        };
        let element = match node {
            Node::Connection { name, connected } => {
                let busy = self.connecting.contains(&name);
                let label: SharedString = name.clone().into();
                let edit = name.clone();
                let close = name.clone();
                let saved = self.connection(&name);
                let marker = saved
                    .and_then(|c| c.color())
                    .and_then(|color| look::marker(cx, color));
                let comment = saved.and_then(|c| c.comment().map(str::to_owned));
                let server = if let Some(marker) = marker {
                    marker
                } else if at_cursor {
                    link
                } else if connected {
                    look::emerald(cx)
                } else {
                    cx.theme().muted_foreground
                };
                // `py-2 px-4`, a blue bar and tint when selected.
                let row = row.pl_4().h(px(if compact { 24. } else { 36. }));
                let row = if at_cursor {
                    row.bg(active).border_l_2().border_color(cx.theme().primary)
                } else {
                    row
                };
                row.child(icon(
                    KitIcon::Server,
                    if compact { 16. } else { 18. },
                    server,
                ))
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .children((!compact).then_some(comment).flatten().map(|comment| {
                    div()
                        .flex_none()
                        .max_w(px(90.))
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(SharedString::from(comment))
                }))
                .children(
                    busy.then(|| div().text_xs().text_color(link).child(tr("app.connecting"))),
                )
                .children(connected.then(|| {
                    Button::new(("close", index))
                        .ghost()
                        .xsmall()
                        .icon(KitIcon::X)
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
                        .icon(KitIcon::Pencil)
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
            } => {
                let active_database = self
                    .selected
                    .as_ref()
                    .is_some_and(|s| s.0 == connection && s.1 == name);
                let row = if at_cursor {
                    row.bg(active).text_color(link)
                } else {
                    row
                };
                let chevron = if expanded {
                    KitIcon::ChevronDown
                } else {
                    KitIcon::ChevronRight
                };
                row.pl(px(if compact { 20. } else { 32. }))
                    .child(icon(
                        chevron,
                        if compact { 11. } else { 14. },
                        cx.theme().muted_foreground,
                    ))
                    .child(icon(
                        KitIcon::Database,
                        if compact { 12. } else { 16. },
                        look::blue(cx),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(SharedString::from(name.clone())),
                    )
                    .children(active_database.then(|| {
                        icon(
                            KitIcon::Check,
                            if compact { 10. } else { 12. },
                            look::emerald(cx),
                        )
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.point_at(key.clone(), window, cx);
                        this.toggle_database(connection.clone(), name.clone(), window, cx)
                    }))
            }
            Node::Table {
                connection,
                database,
                name,
                size,
                view,
            } => {
                let selected = self
                    .selected
                    .as_ref()
                    .is_some_and(|s| s.0 == connection && s.1 == database && s.2 == name);
                // The biggest table of the database fills the line; the rest in proportion.
                let largest = self
                    .nodes
                    .iter()
                    .filter_map(|node| match node {
                        Node::Table {
                            connection: c,
                            database: d,
                            size,
                            ..
                        } if *c == connection && *d == database => Some(*size),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(0);
                let share = if largest > 0 {
                    size as f32 / largest as f32
                } else {
                    0.
                };
                let row = if selected {
                    row.bg(active).text_color(link)
                } else {
                    row
                };
                let table = if selected { link } else { look::slate(cx) };
                row.pl(px(if compact { 28. } else { 40. }))
                    .children((!compact && share > 0.).then(|| {
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(relative(share))
                            .bg(look::blue(cx).opacity(0.1))
                    }))
                    .child(icon(
                        if view { KitIcon::Eye } else { KitIcon::Table },
                        if compact { 11. } else { 14. },
                        table,
                    ))
                    .child(div().flex_1().truncate().child(name.clone()))
                    // Zero where the engine does not report sizes.
                    .children((size > 0).then(|| {
                        div()
                            .text_size(px(10.))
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
            Node::Object {
                connection,
                database,
                object,
            } => {
                let kind = object.kind;
                let at_cursor = self.cursor.as_ref() == Some(&key);
                let row = if at_cursor { row.bg(active) } else { row };
                let (symbol, color) = match kind {
                    ObjectKind::View => (KitIcon::Eye, look::slate(cx)),
                    ObjectKind::Procedure => (KitIcon::Cog, look::emerald(cx)),
                    ObjectKind::Function => (KitIcon::SquareFunction, look::emerald(cx)),
                    ObjectKind::Trigger => (KitIcon::Zap, look::gold(cx)),
                    ObjectKind::Event => (KitIcon::CalendarClock, look::purple(cx)),
                };
                let line = Node::Object {
                    connection,
                    database,
                    object: object.clone(),
                };
                row.pl(px(if compact { 28. } else { 40. }))
                    .child(icon(symbol, if compact { 11. } else { 14. }, color))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child(SharedString::from(object.name.clone())),
                    )
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            this.point_at(key.clone(), window, cx);
                            if event.click_count() >= 2 {
                                this.tree_action(&line, TreeAction::ShowDefinition, window, cx);
                            }
                        }),
                    )
            }
        };
        element.context_menu(move |menu, _, _| {
            crate::tree_menu::menu(&workspace, &menu_node, manage, alter, menu)
        })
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
                            .primary()
                            .icon(KitIcon::Plus)
                            .label(tr("app.new_connection"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_form(None, None, window, cx)
                            })),
                    )
                    .child(
                        Button::new("refresh-tree")
                            .ghost()
                            .icon(KitIcon::RefreshCw)
                            .tooltip(tr("data.refresh"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.refresh_tree(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .icon(KitIcon::Settings)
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

#[cfg(test)]
mod tests {
    use gpui::SharedString;

    use super::ordered;

    #[test]
    fn lists_tables_by_name_or_by_size() {
        let tables: Vec<(SharedString, u64)> = vec![
            ("pets".into(), 16),
            ("Zebras".into(), 4096),
            ("apples".into(), 16),
            ("people".into(), 800),
        ];
        let names = |by_size| -> Vec<String> {
            ordered(tables.iter(), by_size)
                .into_iter()
                .map(|(name, _)| name.to_string())
                .collect()
        };
        // By name, whatever the case.
        assert_eq!(names(false), ["apples", "people", "pets", "Zebras"]);
        // Biggest first, and by name among those the same size.
        assert_eq!(names(true), ["Zebras", "people", "apples", "pets"]);
    }
}
