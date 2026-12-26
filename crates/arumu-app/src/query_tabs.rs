//! The tab bar: the table's data and structure, the server views, then any
//! number of query tabs, kept in `state.json`.

use std::time::Duration;

use arumu_core::storage::{SavedTab, TabState};
use gpui::{
    AppContext as _, ClickEvent, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, Styled as _, Subscription, Window, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit_assets::IconName as KitIcon;

use crate::query_view::{QueryEvent, QueryView, Shared};
use crate::workspace::{Panel, View, Workspace};

/// How many closed tabs can be brought back.
const CLOSED_TABS_KEPT: usize = 10;
use crate::{look, tr};

const SAVE_DELAY: Duration = Duration::from_secs(1);
/// The views before the query tabs, with their `activeTab` in `state.json`.
const FIXED: [(View, &str, &str); 4] = [
    (View::Data, "data", "app.data"),
    (View::Structure, "schema", "app.structure"),
    (View::Processes, "processes", "app.processes"),
    (View::Variables, "variables", "app.variables"),
];

pub(crate) struct QueryTab {
    pub(crate) id: String,
    pub(crate) name: SharedString,
    pub(crate) view: Entity<QueryView>,
    pub(crate) pinned: bool,
    _subscription: Subscription,
}

impl Workspace {
    /// Reopens the saved tabs, or one empty tab if there are none yet.
    pub(crate) fn restore_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.storage.tabs() {
            Ok(Some(saved)) => {
                for tab in saved.query_tabs {
                    self.push_tab(tab, window, cx);
                }
                let fixed = FIXED
                    .iter()
                    .find(|(_, name, _)| *name == saved.active_tab)
                    .map(|(view, _, _)| view.clone());
                let exists = self.tabs.iter().any(|t| t.id == saved.active_tab);
                self.view = match fixed {
                    Some(view) => view,
                    None if exists => View::Query(saved.active_tab),
                    None => View::Data,
                };
            }
            Ok(None) => self.add_tab(window, cx),
            Err(error) => {
                self.error = Some(format!("state.json: {error}").into());
                self.add_tab(window, cx);
            }
        }
    }

    fn push_tab(&mut self, saved: SavedTab, window: &mut Window, cx: &mut Context<Self>) {
        let shared = Shared {
            storage: self.storage.clone(),
            target: self.target.clone(),
            schema: self.schema.clone(),
            split: self.editor_split.clone(),
            editor_height: self.editor_height,
        };
        let view = cx.new(|cx| QueryView::new(shared, saved.query, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &QueryEvent, window, cx| match event {
                QueryEvent::Edited => this.schedule_save(cx),
                QueryEvent::Ran => {
                    if this.panel == Some(Panel::History) {
                        this.history.update(cx, |history, cx| history.reload(cx));
                    }
                    // The script may have created or altered tables.
                    this.load_schema(window, cx);
                }
            },
        );
        self.tabs.push(QueryTab {
            id: saved.id,
            name: saved.name.into(),
            view,
            pinned: saved.pinned,
            _subscription: subscription,
        });
    }

    pub(crate) fn active_view(&self) -> Option<Entity<QueryView>> {
        let View::Query(id) = &self.view else {
            return None;
        };
        self.tabs
            .iter()
            .find(|t| &t.id == id)
            .map(|t| t.view.clone())
    }

    /// Keyboard shortcuts only reach what is focused, so follow the tab.
    pub(crate) fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match self.active_view() {
            Some(view) => view.read(cx).editor.focus_handle(cx),
            None => self.focus.clone(),
        };
        window.focus(&handle, cx);
    }

    pub(crate) fn activate(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        self.refresh_view(window, cx);
        self.focus_active(window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn add_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Milliseconds, like the Electron app, bumped past any tab made just now.
        let mut id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        while self.tabs.iter().any(|t| t.id == id.to_string()) {
            id += 1;
        }
        let mut number = self.tabs.len() + 1;
        let name = loop {
            let name = rust_i18n::t!("tabs.default_name", number = number).to_string();
            if !self.tabs.iter().any(|t| t.name.as_ref() == name) {
                break name;
            }
            number += 1;
        };
        let saved = SavedTab {
            id: id.to_string(),
            name,
            query: String::new(),
            pinned: false,
        };
        self.push_tab(saved, window, cx);
        self.activate(View::Query(id.to_string()), window, cx);
    }

    /// Brings back the tab closed last, with its text, under a new id.
    pub(crate) fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut saved) = self.closed_tabs.pop() else {
            return;
        };
        while self.tabs.iter().any(|t| t.id == saved.id) {
            saved.id = format!("{}1", saved.id);
        }
        let id = saved.id.clone();
        self.push_tab(saved, window, cx);
        self.activate(View::Query(id), window, cx);
    }

    pub(crate) fn close_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        // A pinned tab is unpinned first, so that it is not closed by mistake.
        if self.tabs[index].pinned {
            return;
        }
        let closed = self.tabs.remove(index);
        // Kept, unless there was nothing in it, to bring back with Ctrl+Shift+T.
        let query = closed.view.read(cx).sql(cx);
        if !query.trim().is_empty() {
            self.closed_tabs.push(SavedTab {
                id: closed.id.clone(),
                name: closed.name.to_string(),
                query,
                pinned: false,
            });
            let surplus = self.closed_tabs.len().saturating_sub(CLOSED_TABS_KEPT);
            self.closed_tabs.drain(..surplus);
        }
        if self.view == View::Query(id.to_owned()) {
            let neighbour = self
                .tabs
                .get(index.saturating_sub(1))
                .map_or(View::Data, |t| View::Query(t.id.clone()));
            self.activate(neighbour, window, cx);
        } else {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Pins a tab, which then goes to the front and cannot be closed, or lets it go again.
    pub(crate) fn toggle_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        tab.pinned = !tab.pinned;
        // Pinned tabs first, each group in the order it had.
        self.tabs.sort_by_key(|t| !t.pinned);
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn rename_tab(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id)
            && !name.is_empty()
        {
            tab.name = name.to_owned().into();
            self.schedule_save(cx);
            cx.notify();
        }
    }

    fn open_rename(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        let current = tab.name.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let renamed = id.clone();
        self.rename_subscription = Some(cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let name = input.read(cx).value();
                    this.rename_tab(&renamed, &name, cx);
                    window.close_dialog(cx);
                }
            },
        ));
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, id, field) = (view.clone(), id.clone(), input.clone());
            dialog.title(tr("tabs.rename")).w(px(420.)).child(
                v_flex().gap_3().child(Input::new(&input)).child(
                    h_flex().justify_end().child(
                        Button::new("rename")
                            .primary()
                            .label(tr("tabs.save"))
                            .on_click(move |_, window, cx| {
                                let name = field.read(cx).value();
                                window.close_dialog(cx);
                                let _ = view.update(cx, |this, cx| this.rename_tab(&id, &name, cx));
                            }),
                    ),
                ),
            )
        });
    }

    /// Saves once typing pauses; a newer change replaces the pending save.
    pub(crate) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, cx| this.save_state(cx));
        }));
    }

    /// Writes the tabs and what is open to `state.json`.
    pub(crate) fn save_state(&mut self, cx: &mut Context<Self>) {
        let active_tab = match &self.view {
            View::Query(id) => id.clone(),
            view => FIXED
                .iter()
                .find(|(fixed, _, _)| fixed == view)
                .map_or_else(|| "data".into(), |(_, name, _)| (*name).to_owned()),
        };
        let tabs = TabState {
            query_tabs: self
                .tabs
                .iter()
                .map(|tab| SavedTab {
                    id: tab.id.clone(),
                    name: tab.name.to_string(),
                    query: tab.view.read(cx).sql(cx),
                    pinned: tab.pinned,
                })
                .collect(),
            active_tab,
        };
        let saved = self
            .storage
            .save_tabs(&tabs)
            .and_then(|()| self.storage.save_session(&self.session_state(cx)));
        if let Err(error) = saved {
            self.error = Some(format!("state.json: {error}").into());
            cx.notify();
        }
    }

    pub(crate) fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = match &self.view {
            View::Query(id) => self
                .tabs
                .iter()
                .position(|t| &t.id == id)
                .map_or(0, |index| index + FIXED.len()),
            view => FIXED
                .iter()
                .position(|(fixed, _, _)| fixed == view)
                .unwrap_or(0),
        };
        let fixed: Vec<Tab> = FIXED
            .iter()
            .map(|(view, _, label)| {
                // A server for the views of the server, a table for those of the table.
                let icon = match view {
                    View::Processes | View::Variables => KitIcon::Server,
                    _ => KitIcon::Table,
                };
                let view = view.clone();
                Tab::new()
                    .px_3()
                    .prefix(Icon::new(icon).size(px(12.)).text_color(look::blue(cx)))
                    .label(tr(label))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate(view.clone(), window, cx)
                    }))
            })
            .collect();
        let queries: Vec<Tab> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let (id, closed, pinning) = (tab.id.clone(), tab.id.clone(), tab.id.clone());
                // A pinned tab shows a pin, which lets it go; the others have the cross.
                let button = if tab.pinned {
                    Button::new(("unpin-tab", index))
                        .ghost()
                        .xsmall()
                        .icon(KitIcon::Pin)
                        .tooltip(tr("tabs.unpin"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_pin(&closed, cx)
                        }))
                } else {
                    Button::new(("close-tab", index))
                        .ghost()
                        .xsmall()
                        .icon(KitIcon::X)
                        .tooltip(tr("tabs.close"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(&closed, window, cx)
                        }))
                };
                Tab::new()
                    .pl_3()
                    .pr_1()
                    .label(tab.name.clone())
                    .suffix(button)
                    // Right click pins and unpins.
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, _, _, cx| this.toggle_pin(&pinning, cx)),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() == 2 {
                            this.open_rename(id.clone(), window, cx)
                        } else {
                            this.activate(View::Query(id.clone()), window, cx)
                        }
                    }))
            })
            .collect();
        let panels = [
            (
                Panel::History,
                "history",
                "history.title",
                KitIcon::RotateCcwClock,
            ),
            (
                Panel::Snippets,
                "snippets",
                "snippets.title",
                KitIcon::Bookmark,
            ),
            (Panel::Log, "log", "log.title", KitIcon::FileText),
        ]
        .map(|(panel, id, label, icon)| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon)
                .label(tr(label))
                .selected(self.panel == Some(panel))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.toggle_panel(panel, window, cx)),
                )
        });
        TabBar::new("main-tabs")
            .underline()
            .selected_index(selected)
            .children(fixed)
            .children(queries)
            .suffix(
                h_flex()
                    .px_2()
                    .gap_1()
                    .child(
                        Button::new("new-tab")
                            .ghost()
                            .small()
                            .icon(KitIcon::Plus)
                            .tooltip(tr("tabs.new"))
                            .on_click(cx.listener(|this, _, window, cx| this.add_tab(window, cx))),
                    )
                    .children(panels),
            )
    }
}
