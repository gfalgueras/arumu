//! The tab bar: table data, then any number of query tabs, kept in `state.json`.

use std::time::Duration;

use arumu_core::storage::{SavedTab, TabState};
use gpui::{
    AppContext as _, ClickEvent, Context, Entity, Focusable as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, Subscription, Window, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};

use crate::history_panel::Picked;
use crate::query_view::{QueryEvent, QueryView};
use crate::tr;
use crate::workspace::Workspace;

/// `activeTab` when the table data is shown.
const DATA: &str = "data";
const SAVE_DELAY: Duration = Duration::from_secs(1);

pub(crate) struct QueryTab {
    pub(crate) id: String,
    pub(crate) name: SharedString,
    pub(crate) view: Entity<QueryView>,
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
                let exists = self.tabs.iter().any(|t| t.id == saved.active_tab);
                self.active = exists.then_some(saved.active_tab);
            }
            Ok(None) => self.add_tab(window, cx),
            Err(error) => {
                self.error = Some(format!("state.json: {error}").into());
                self.add_tab(window, cx);
            }
        }
        let history = self.history.clone();
        let subscription =
            cx.subscribe_in(&history, window, |this, _, picked: &Picked, window, cx| {
                let Some(view) = this.active_view() else {
                    return;
                };
                let sql = picked.0.clone();
                view.update(cx, |view, cx| {
                    view.editor
                        .update(cx, |editor, cx| editor.set_value(sql, window, cx));
                });
                this.focus_active(window, cx);
                this.schedule_save(cx);
            });
        self.subscriptions.push(subscription);
    }

    fn push_tab(&mut self, saved: SavedTab, window: &mut Window, cx: &mut Context<Self>) {
        let (storage, target) = (self.storage.clone(), self.target.clone());
        let view = cx.new(|cx| QueryView::new(storage, saved.query, target, window, cx));
        let subscription = cx.subscribe(&view, |this, _, event: &QueryEvent, cx| match event {
            QueryEvent::Edited => this.schedule_save(cx),
            QueryEvent::Ran if this.show_history => {
                this.history.update(cx, |history, cx| history.reload(cx));
            }
            QueryEvent::Ran => {}
        });
        self.tabs.push(QueryTab {
            id: saved.id,
            name: saved.name.into(),
            view,
            _subscription: subscription,
        });
    }

    pub(crate) fn active_view(&self) -> Option<Entity<QueryView>> {
        let id = self.active.as_ref()?;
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

    /// `None` shows the table data.
    pub(crate) fn activate(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active = id;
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
        };
        self.push_tab(saved, window, cx);
        self.activate(Some(id.to_string()), window, cx);
    }

    pub(crate) fn close_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.tabs.remove(index);
        if self.active.as_deref() == Some(id) {
            let neighbour = self.tabs.get(index.saturating_sub(1)).map(|t| t.id.clone());
            self.activate(neighbour, window, cx);
        } else {
            self.schedule_save(cx);
            cx.notify();
        }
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

    pub(crate) fn toggle_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_history = !self.show_history || self.active.is_none();
        if self.show_history {
            self.history.update(cx, |history, cx| history.reload(cx));
            // The history sits beside a query, so there has to be one in view.
            if self.active.is_none() {
                match self.tabs.first().map(|t| t.id.clone()) {
                    Some(id) => self.activate(Some(id), window, cx),
                    None => self.add_tab(window, cx),
                }
            }
        }
        cx.notify();
    }

    /// Saves once typing pauses; a newer change replaces the pending save.
    pub(crate) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, cx| this.save_tabs(cx));
        }));
    }

    pub(crate) fn save_tabs(&mut self, cx: &mut Context<Self>) {
        let state = TabState {
            query_tabs: self
                .tabs
                .iter()
                .map(|tab| SavedTab {
                    id: tab.id.clone(),
                    name: tab.name.to_string(),
                    query: tab.view.read(cx).sql(cx),
                })
                .collect(),
            active_tab: self.active.clone().unwrap_or_else(|| DATA.into()),
        };
        if let Err(error) = self.storage.save_tabs(&state) {
            self.error = Some(format!("state.json: {error}").into());
            cx.notify();
        }
    }

    pub(crate) fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = self
            .active
            .as_ref()
            .and_then(|id| self.tabs.iter().position(|t| &t.id == id))
            .map_or(0, |index| index + 1);
        let data = Tab::new()
            .label(tr("app.data"))
            .on_click(cx.listener(|this, _, window, cx| this.activate(None, window, cx)));
        let queries = self.tabs.iter().enumerate().map(|(index, tab)| {
            let (id, closed) = (tab.id.clone(), tab.id.clone());
            Tab::new()
                .label(tab.name.clone())
                .suffix(
                    Button::new(("close-tab", index))
                        .ghost()
                        .xsmall()
                        .label("✕")
                        .tooltip(tr("tabs.close"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(&closed, window, cx)
                        })),
                )
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.open_rename(id.clone(), window, cx)
                    } else {
                        this.activate(Some(id.clone()), window, cx)
                    }
                }))
        });
        TabBar::new("main-tabs")
            .selected_index(selected)
            .child(data)
            .children(queries)
            .suffix(
                h_flex()
                    .px_2()
                    .gap_1()
                    .child(
                        Button::new("new-tab")
                            .ghost()
                            .small()
                            .label("+")
                            .tooltip(tr("tabs.new"))
                            .on_click(cx.listener(|this, _, window, cx| this.add_tab(window, cx))),
                    )
                    .child(
                        Button::new("history")
                            .ghost()
                            .small()
                            .label(tr("history.title"))
                            .selected(self.show_history && self.active.is_some())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_history(window, cx)),
                            ),
                    ),
            )
    }
}
