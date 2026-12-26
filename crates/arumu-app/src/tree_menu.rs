//! The right-click menu of the tree, and what its entries do.

use gpui::{ClipboardItem, Context, WeakEntity, Window};
use gpui_component::WindowExt as _;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;

use crate::sidebar::Node;
use crate::ui::notify_error;
use crate::workspace::{View, Workspace};
use crate::{backend, tr};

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
    CopyCreate,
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
            TreeAction::CopyCreate => "tree.copy_create",
        })
    }
}

/// The entries of a line, in groups that the menu separates.
pub(crate) fn actions(node: &Node) -> Vec<Vec<TreeAction>> {
    use TreeAction::*;
    match node {
        Node::Connection { connected, .. } => vec![
            vec![if *connected { Disconnect } else { Connect }],
            vec![Edit],
            if *connected { vec![Refresh] } else { vec![] },
        ],
        Node::Database { .. } => vec![vec![Refresh], vec![CopyName]],
        Node::Table { .. } => vec![
            vec![OpenData, OpenStructure],
            vec![CopyName, CopyCreate],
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
    mut menu: PopupMenu,
) -> PopupMenu {
    for (index, group) in actions(node).into_iter().enumerate() {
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
            (TreeAction::CopyName, Node::Database { name, .. }) => {
                self.copy(name.clone(), window, cx)
            }
            (TreeAction::CopyName, Node::Table { name, .. }) => {
                self.copy(name.to_string(), window, cx)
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

    /// Puts text on the clipboard and says so.
    pub(crate) fn copy(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification(Notification::info(tr("tree.copied")), cx);
    }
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
        };
        let all: Vec<TreeAction> = actions(&table).into_iter().flatten().collect();
        assert!(all.contains(&TreeAction::CopyCreate));
        assert!(all.contains(&TreeAction::OpenStructure));

        let database = Node::Database {
            connection: "c".into(),
            name: "d".into(),
            expanded: false,
        };
        let all: Vec<TreeAction> = actions(&database).into_iter().flatten().collect();
        assert!(!all.contains(&TreeAction::CopyCreate));

        // A connection that is not open can be opened, not closed or refreshed.
        let closed = Node::Connection {
            name: "c".into(),
            connected: false,
        };
        let all: Vec<TreeAction> = actions(&closed).into_iter().flatten().collect();
        assert!(all.contains(&TreeAction::Connect));
        assert!(!all.contains(&TreeAction::Disconnect));
        assert!(!all.contains(&TreeAction::Refresh));
    }
}
