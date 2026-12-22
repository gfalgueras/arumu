//! Side panels: saved snippets and the log of statements sent.

use std::ops::Range;
use std::time::Duration;

use arumu_core::log;
use arumu_core::storage::{Snippet, Storage};
use gpui::{
    App, AppContext as _, Context, EventEmitter, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, Window, div, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};

use gpui_kit_assets::IconName as KitIcon;

use crate::history_panel::Picked;
use crate::look;
use crate::tr;
use crate::ui::{confirm, notify_error};

const LOG_POLL: Duration = Duration::from_millis(500);

/// The user asked to save the query in view.
pub struct SaveRequested;

pub struct SnippetsPanel {
    storage: Storage,
    pub(crate) snippets: Vec<Snippet>,
    error: Option<SharedString>,
}

impl EventEmitter<Picked> for SnippetsPanel {}
impl EventEmitter<SaveRequested> for SnippetsPanel {}

impl SnippetsPanel {
    pub fn new(storage: Storage) -> Self {
        SnippetsPanel {
            storage,
            snippets: Vec::new(),
            error: None,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match self.storage.snippets() {
            Ok(snippets) => {
                self.snippets = snippets;
                self.error = None;
            }
            Err(error) => {
                self.snippets = Vec::new();
                self.error = Some(format!("snippets.json: {error}").into());
            }
        }
        cx.notify();
    }

    /// Asks for a name for `sql`.
    pub fn ask_name(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        if sql.trim().is_empty() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("snippets.name")));
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, field, sql) = (view.clone(), input.clone(), sql.clone());
            dialog.title(tr("snippets.save")).w(px(420.)).child(
                v_flex().gap_3().child(Input::new(&input)).child(
                    h_flex().justify_end().child(
                        Button::new("save-snippet")
                            .primary()
                            .label(tr("tabs.save"))
                            .on_click(move |_, window, cx| {
                                let name = field.read(cx).value().trim().to_owned();
                                if name.is_empty() {
                                    return;
                                }
                                window.close_dialog(cx);
                                let _ =
                                    view.update(cx, |this, cx| this.add(&name, &sql, window, cx));
                            }),
                    ),
                ),
            )
        });
    }

    /// Adds in front of the others.
    pub(crate) fn add(
        &mut self,
        name: &str,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change(window, cx, |snippets| {
            snippets.insert(0, Snippet::new(name, sql))
        });
    }

    fn change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Vec<Snippet>),
    ) {
        // Read again, so that a file that cannot be read is never overwritten.
        let result = self.storage.snippets().and_then(|mut snippets| {
            change(&mut snippets);
            self.storage.save_snippets(&snippets)
        });
        if let Err(error) = result {
            notify_error(window, cx, format!("snippets.json: {error}"));
        }
        self.reload(cx);
    }

    fn confirm_delete(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snippet) = self.snippets.get(row) else {
            return;
        };
        let id = snippet.id.clone();
        let title = rust_i18n::t!("snippets.confirm_delete", name = snippet.name).to_string();
        let view = cx.weak_entity();
        confirm(
            window,
            cx,
            title.into(),
            None,
            tr("snippets.delete"),
            move |window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.change(window, cx, |snippets| snippets.retain(|s| s.id != id))
                });
            },
        );
    }

    fn render_snippet(&self, row: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let snippet = &self.snippets[row];
        let preview: Vec<&str> = snippet.sql.split_whitespace().take(30).collect();
        let sql = snippet.sql.clone();
        h_flex()
            .id(row)
            .w_full()
            .h(px(48.))
            .px_2()
            .cursor_pointer()
            .hover(|style| style.bg(cx.theme().accent))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .child(SharedString::from(snippet.name.clone())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(cx.theme().muted_foreground)
                            .child(preview.join(" ")),
                    ),
            )
            .child(
                Button::new(("delete-snippet", row))
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::X)
                    .tooltip(tr("snippets.delete"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.confirm_delete(row, window, cx)
                    })),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Picked(sql.clone()))))
    }
}

impl Render for SnippetsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "snippets",
            self.snippets.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .map(|i| this.render_snippet(i, cx))
                    .collect::<Vec<_>>()
            }),
        );
        v_flex()
            .size_full()
            .border_l_1()
            .border_color(cx.theme().border)
            .child(
                div().p_2().child(
                    Button::new("save-current")
                        .w_full()
                        .small()
                        .label(tr("snippets.save"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SaveRequested))),
                ),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().px_2().text_color(cx.theme().danger).child(error)),
            )
            .children(self.snippets.is_empty().then(|| {
                div()
                    .px_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr("snippets.empty"))
            }))
            .child(list.flex_1())
    }
}

/// Marks the statements that change rows, as a small pill: `UPD` amber, `DEL` rose, `INS`
/// emerald.
fn change_badge(sql: &str, cx: &App) -> Option<(&'static str, Hsla, Hsla)> {
    let word = sql.split_whitespace().next()?.to_uppercase();
    let label = match word.as_str() {
        "UPDATE" => "UPD",
        "DELETE" => "DEL",
        "INSERT" => "INS",
        _ => return None,
    };
    let (text, back) = look::badge(&word, cx)?;
    Some((label, text, back))
}

pub struct LogPanel {
    lines: Vec<log::LogLine>,
    version: u64,
    poll: Option<Task<()>>,
}

impl LogPanel {
    pub fn new() -> Self {
        LogPanel {
            lines: Vec::new(),
            version: 0,
            poll: None,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let version = log::version();
        if version != self.version {
            self.version = version;
            self.lines = log::lines();
            cx.notify();
        }
    }

    /// Follows the log while the panel is on screen.
    pub fn show(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOG_POLL).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub fn hide(&mut self) {
        self.poll = None;
    }

    fn render_line(&self, row: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let line = &self.lines[row];
        let text: Vec<&str> = line.sql.split_whitespace().take(30).collect();
        let time = line.time.format("%H:%M:%S");
        let millis = line.duration.as_millis();
        let detail = match &line.error {
            Some(error) => format!("{time} · {error}"),
            None => format!("{time} · {millis} ms"),
        };
        let badge = change_badge(&line.sql, cx);
        v_flex()
            .w_full()
            .h(px(40.))
            .px_2()
            .justify_center()
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .children(badge.map(|(label, color, back)| {
                        div()
                            .px_1()
                            .rounded(px(4.))
                            .bg(back)
                            .text_color(color)
                            .text_size(px(9.))
                            .font_weight(FontWeight::BOLD)
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(label)
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(text.join(" ")),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(if line.error.is_some() {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(detail),
            )
    }
}

impl Render for LogPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "log",
            self.lines.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|i| this.render_line(i, cx)).collect::<Vec<_>>()
            }),
        );
        v_flex()
            .size_full()
            .border_l_1()
            .border_color(cx.theme().border)
            .child(
                h_flex().p_2().justify_end().child(
                    Button::new("clear-log")
                        .small()
                        .label(tr("history.clear"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            log::clear();
                            this.refresh(cx);
                        })),
                ),
            )
            .child(list.flex_1())
    }
}
