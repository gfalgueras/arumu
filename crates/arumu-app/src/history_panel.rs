//! The list of past queries, newest first.

use std::ops::Range;

use arumu_core::storage::{HistoryEntry, Storage};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};

use crate::tr;

/// The user picked a query to put back in the editor.
pub struct Picked(pub String);

pub struct HistoryPanel {
    storage: Storage,
    search: Entity<InputState>,
    entries: Vec<HistoryEntry>,
    /// Indices of the entries matching the search.
    pub(crate) shown: Vec<usize>,
    error: Option<SharedString>,
    _subscription: Subscription,
}

impl EventEmitter<Picked> for HistoryPanel {}

impl HistoryPanel {
    pub fn new(storage: Storage, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("history.search")));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter(cx);
            }
        });
        HistoryPanel {
            storage,
            search,
            entries: Vec::new(),
            shown: Vec::new(),
            error: None,
            _subscription: subscription,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match self.storage.history() {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
            }
            Err(error) => {
                self.entries = Vec::new();
                self.error = Some(format!("query_history.json: {error}").into());
            }
        }
        self.filter(cx);
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let wanted = self.search.read(cx).value().to_lowercase();
        let matches = |text: &str| text.to_lowercase().contains(&wanted);
        self.shown = (0..self.entries.len())
            .filter(|&i| {
                let entry = &self.entries[i];
                wanted.is_empty()
                    || matches(&entry.sql)
                    || entry.database.as_deref().is_some_and(matches)
            })
            .collect();
        cx.notify();
    }

    fn confirm_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog.title(tr("history.confirm_clear")).w(px(420.)).child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("keep")
                            .label(tr("edit.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("clear")
                            .danger()
                            .label(tr("history.clear"))
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                let _ = view.update(cx, |this, cx| {
                                    if let Err(error) = this.storage.clear_history() {
                                        this.error = Some(error.to_string().into());
                                    }
                                    this.reload(cx);
                                });
                            }),
                    ),
            )
        });
    }

    fn render_entry(&self, row: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let entry = &self.entries[self.shown[row]];
        // Only the start is visible, so long scripts are not copied per frame.
        let preview: Vec<&str> = entry.sql.split_whitespace().take(30).collect();
        let mut details = vec![entry.local_time(), entry.server_name.clone()];
        details.extend(entry.database.clone());
        details.push(format!("{} ms", entry.duration));
        if let Some(count) = entry.row_count {
            details.push(rust_i18n::t!("query.rows", count = count).to_string());
        }
        let sql = entry.sql.clone();

        v_flex()
            .id(row)
            .w_full()
            .h(px(48.))
            .px_2()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style.bg(cx.theme().accent))
            .child(
                div()
                    .truncate()
                    .text_sm()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(preview.join(" ")),
            )
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(if entry.error.is_some() {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(details.join(" · ")),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Picked(sql.clone()))))
    }
}

impl Render for HistoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "history",
            self.shown.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|i| this.render_entry(i, cx)).collect::<Vec<_>>()
            }),
        );
        v_flex()
            .size_full()
            .border_l_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.search).small()))
                    .child(
                        Button::new("clear-history")
                            .small()
                            .label(tr("history.clear"))
                            .disabled(self.entries.is_empty())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_clear(window, cx)),
                            ),
                    ),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().px_2().text_color(cx.theme().danger).child(error)),
            )
            .children(self.entries.is_empty().then(|| {
                div()
                    .px_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr("history.empty"))
            }))
            .child(list.flex_1())
    }
}
