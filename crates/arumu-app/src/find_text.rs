//! Looking for a piece of text in every table of a database.

use arumu_core::Connection;
use arumu_core::search::{Hit, find_text};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};

use crate::{backend, tr};

/// A table was picked from the answers, to be opened with the text as its filter.
pub struct OpenHit {
    pub table: String,
    pub needle: String,
}

pub struct FindText {
    driver: Connection,
    database: String,
    input: Entity<InputState>,
    pub(crate) running: bool,
    /// The table being read.
    progress: std::sync::Arc<std::sync::Mutex<String>>,
    /// What was searched for and what was found.
    pub(crate) hits: Option<(String, Vec<Hit>)>,
    error: Option<SharedString>,
    _subscription: gpui::Subscription,
}

impl EventEmitter<OpenHit> for FindText {}

impl FindText {
    pub fn new(
        driver: Connection,
        database: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("find.placeholder")));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.search(window, cx);
                }
            });
        FindText {
            driver,
            database,
            input,
            running: false,
            progress: Default::default(),
            hits: None,
            error: None,
            _subscription: subscription,
        }
    }

    #[cfg(test)]
    pub(crate) fn type_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub(crate) fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let needle = self.input.read(cx).value().to_string();
        if self.running || needle.is_empty() {
            return;
        }
        self.running = true;
        self.hits = None;
        self.error = None;
        cx.notify();
        let (driver, database) = (self.driver.clone(), self.database.clone());
        let (looked_for, progress) = (needle.clone(), self.progress.clone());
        cx.spawn_in(window, async move |this, cx| {
            let found = backend::run(async move {
                find_text(&driver, &database, &looked_for, |table| {
                    if let Ok(mut current) = progress.lock() {
                        *current = table.to_owned();
                    }
                })
                .await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.running = false;
                match found {
                    Ok(hits) => this.hits = Some((needle, hits)),
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for FindText {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let status = if self.running {
            let table = self.progress.lock().map(|t| t.clone()).unwrap_or_default();
            Some(format!("{} {table}", tr("find.searching")))
        } else {
            self.hits.as_ref().map(|(_, hits)| {
                if hits.is_empty() {
                    tr("find.none").to_string()
                } else {
                    format!("{} {}", hits.len(), tr("find.columns"))
                }
            })
        };
        let rows =
            self.hits.iter().flat_map(|(needle, hits)| {
                hits.iter().enumerate().map(|(index, hit)| {
                    let (table, needle) = (hit.table.clone(), needle.clone());
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(mono.clone())
                                .text_sm()
                                .truncate()
                                .child(SharedString::from(format!("{}.{}", hit.table, hit.column))),
                        )
                        .child(div().text_xs().text_color(muted).child(SharedString::from(
                            format!("{} {}", hit.rows, tr("find.rows")),
                        )))
                        .child(
                            Button::new(("open-hit", index))
                                .small()
                                .label(tr("find.open"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(OpenHit {
                                        table: table.clone(),
                                        needle: needle.clone(),
                                    })
                                })),
                        )
                })
            });
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.input)))
                    .child(
                        Button::new("find-text")
                            .primary()
                            .label(tr("find.search"))
                            .disabled(self.running)
                            .on_click(cx.listener(|this, _, window, cx| this.search(window, cx))),
                    ),
            )
            .children(
                self.error
                    .clone()
                    .map(|e| div().text_color(cx.theme().danger).child(e)),
            )
            .children(status.map(|s| {
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(SharedString::from(s))
            }))
            .child(
                v_flex()
                    .id("find-hits")
                    .gap_1()
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}
