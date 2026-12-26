//! Runs a `.sql` file on a connection without opening it in the editor, showing how far it got.

use std::sync::Arc;
use std::time::{Duration, Instant};

use arumu_core::{CancelHandle, Connection, StatementRun};
use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};

use crate::{backend, tr};

/// How often the bar is redrawn while the script runs.
const REFRESH: Duration = Duration::from_millis(100);

pub(crate) enum State {
    Running,
    Finished {
        elapsed: Duration,
        /// The failed statement and what the server said, or why nothing could run.
        failure: Option<(String, String)>,
    },
}

pub struct RunFile {
    file: SharedString,
    total: usize,
    driver: Connection,
    handle: Arc<CancelHandle>,
    cancelled: bool,
    pub(crate) state: State,
}

impl RunFile {
    pub fn new(file: impl Into<SharedString>, total: usize, driver: Connection) -> Self {
        RunFile {
            file: file.into(),
            total,
            driver,
            handle: Arc::new(CancelHandle::default()),
            cancelled: false,
            state: State::Running,
        }
    }

    /// Starts the script, and the redraws that follow it.
    pub fn begin(
        &mut self,
        database: Option<String>,
        statements: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (driver, handle) = (self.driver.clone(), self.handle.clone());
        let started = Instant::now();
        cx.spawn_in(window, async move |this, cx| {
            let sent = statements.clone();
            let result =
                backend::run(
                    async move { driver.execute(database.as_deref(), &sent, &handle).await },
                )
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.state = State::Finished {
                    elapsed: started.elapsed(),
                    failure: failure(&statements, result),
                };
                cx.notify();
            });
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                let running = this.update(cx, |this, cx| {
                    cx.notify();
                    matches!(this.state, State::Running)
                });
                if !running.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancelled = true;
        let (driver, handle) = (self.driver.clone(), self.handle.clone());
        cx.spawn_in(window, async move |_, _| {
            let _ = backend::run(async move { driver.cancel(&handle).await }).await;
        })
        .detach();
    }

    pub(crate) fn done(&self) -> usize {
        self.handle.done()
    }
}

/// The statement that failed and the reason, if the script did not run to its end.
fn failure(
    statements: &[String],
    result: arumu_core::Result<Vec<StatementRun>>,
) -> Option<(String, String)> {
    match result {
        Err(error) => Some((String::new(), error.to_string())),
        Ok(runs) => {
            let last = runs.last()?;
            let error = last.outcome.as_ref().err()?;
            let sql = statements.get(runs.len() - 1).cloned().unwrap_or_default();
            Some((sql, error.to_string()))
        }
    }
}

/// The start of a statement, for a message.
fn excerpt(sql: &str) -> String {
    let line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

impl Render for RunFile {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let done = self.done().min(self.total);
        let percent = if self.total == 0 {
            100.
        } else {
            done as f32 * 100. / self.total as f32
        };
        let muted = cx.theme().muted_foreground;
        let summary = match &self.state {
            State::Running => rust_i18n::t!("run_file.progress", done = done, total = self.total),
            State::Finished {
                failure: None,
                elapsed,
                ..
            } => rust_i18n::t!(
                "run_file.finished",
                count = done,
                seconds = format!("{:.1}", elapsed.as_secs_f32())
            ),
            State::Finished { .. } if self.cancelled => {
                rust_i18n::t!("run_file.cancelled", done = done, total = self.total)
            }
            State::Finished { .. } => {
                rust_i18n::t!("run_file.failed", done = done, total = self.total)
            }
        };
        let detail = match &self.state {
            State::Finished {
                failure: Some((sql, message)),
                ..
            } if !self.cancelled => Some(if sql.is_empty() {
                message.clone()
            } else {
                format!("{message}\n{}", excerpt(sql))
            }),
            _ => None,
        };
        let running = matches!(self.state, State::Running);
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .truncate()
                    .child(self.file.clone()),
            )
            .child(Progress::new("run-file-progress").value(percent))
            .child(
                div()
                    .text_sm()
                    .child(SharedString::from(summary.to_string())),
            )
            .children(detail.map(|text| {
                div()
                    .id("run-file-error")
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(SharedString::from(text))
            }))
            .child(h_flex().justify_end().child(if running {
                Button::new("run-file-cancel")
                    .danger()
                    .label(tr("query.cancel"))
                    .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)))
            } else {
                Button::new("run-file-close")
                    .label(tr("run_file.close"))
                    .on_click(|_, window, cx| window.close_dialog(cx))
            }))
    }
}
