//! The SQL editor and its results.

use std::sync::Arc;

use arumu_core::mysql::MySqlDriver;
use arumu_core::sql::{split_statements, statement_at};
use arumu_core::storage::{HistoryEntry, Storage};
use arumu_core::{Driver as _, QueryOutput, StatementRun};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Editor, EditorState, InputEvent};
use gpui_component::notification::Notification;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::table::{DataTable, TableState};
use gpui_component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};

use crate::grid::Grid;
use crate::{RunAll, RunStatement, backend, tr};

/// Where queries run; follows the sidebar selection and is shared by all tabs.
#[derive(Clone)]
pub struct Target {
    pub driver: Arc<MySqlDriver>,
    pub connection: String,
    pub database: Option<String>,
}

pub enum QueryEvent {
    Edited,
    /// A script finished and was added to the history.
    Ran,
}

pub struct QueryView {
    storage: Storage,
    pub(crate) editor: Entity<EditorState>,
    target: Option<Target>,
    pub(crate) results: Vec<Entity<TableState<Grid>>>,
    active: usize,
    pub(crate) messages: Vec<SharedString>,
    pub(crate) error: Option<SharedString>,
    pub(crate) running: bool,
    _subscription: Subscription,
}

impl EventEmitter<QueryEvent> for QueryView {}

impl QueryView {
    pub fn new(
        storage: Storage,
        sql: String,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .default_value(sql)
        });
        let subscription = cx.subscribe(&editor, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.emit(QueryEvent::Edited);
            }
        });
        QueryView {
            storage,
            editor,
            target,
            results: Vec::new(),
            active: 0,
            messages: Vec::new(),
            error: None,
            running: false,
            _subscription: subscription,
        }
    }

    pub fn set_target(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        self.target = target;
        cx.notify();
    }

    pub fn sql(&self, cx: &gpui::App) -> String {
        self.editor.read(cx).value().to_string()
    }

    pub(crate) fn run_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let selection = editor.selected_value();
        let sql = if selection.trim().is_empty() {
            editor.value()
        } else {
            selection
        };
        let statements = split_statements(&sql)
            .into_iter()
            .map(str::to_owned)
            .collect();
        self.run(statements, window, cx);
    }

    fn run_statement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let sql = editor.value();
        let statement = statement_at(&sql, editor.cursor()).map(str::to_owned);
        self.run(statement.into_iter().collect(), window, cx);
    }

    fn run(&mut self, statements: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        if self.running || statements.is_empty() {
            return;
        }
        let storage = self.storage.clone();
        self.running = true;
        self.error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            // History is written here so that closing the tab does not lose it.
            let response = backend::run(async move {
                let database = target.database.as_deref();
                let runs = target.driver.execute(database, &statements).await?;
                let entries =
                    HistoryEntry::for_runs(&statements, &runs, &target.connection, database);
                Ok((runs, storage.add_history(entries).err()))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.running = false;
                match response {
                    Ok((runs, history_error)) => {
                        this.show(runs, window, cx);
                        if let Some(error) = history_error {
                            let message = format!("query_history.json: {error}");
                            window.push_notification(Notification::error(message), cx);
                        }
                        cx.emit(QueryEvent::Ran);
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show(&mut self, runs: Vec<StatementRun>, window: &mut Window, cx: &mut Context<Self>) {
        self.results.clear();
        self.messages.clear();
        self.active = 0;
        for (index, run) in runs.into_iter().enumerate() {
            let outputs = match run.outcome {
                Ok(outputs) => outputs,
                Err(error) => {
                    let (number, error) = (index + 1, error.to_string());
                    let message = rust_i18n::t!("query.failed", number = number, error = error);
                    self.error = Some(message.to_string().into());
                    continue;
                }
            };
            for output in outputs {
                let message = match output {
                    QueryOutput::Rows(rows) => {
                        let count = rows.rows.len();
                        let mut grid = Grid::default();
                        grid.set(rows, None);
                        self.results
                            .push(cx.new(|cx| TableState::new(grid, window, cx)));
                        rust_i18n::t!("query.rows", count = count)
                    }
                    QueryOutput::Done { affected_rows, .. } => {
                        rust_i18n::t!("query.affected", count = affected_rows)
                    }
                };
                self.messages.push(message.to_string().into());
            }
        }
    }
}

impl Render for QueryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.target.is_none() || self.running;
        let label = self.target.as_ref().map(|t| match &t.database {
            Some(database) => SharedString::from(format!("{} · {database}", t.connection)),
            None => t.connection.clone().into(),
        });
        let status = if self.running {
            vec![tr("query.running")]
        } else if self.target.is_none() {
            vec![tr("query.no_connection")]
        } else {
            self.messages.clone()
        };
        let tabs = (self.results.len() > 1).then(|| {
            TabBar::new("results")
                .selected_index(self.active)
                .on_click(cx.listener(|this, index: &usize, _, cx| {
                    this.active = *index;
                    cx.notify();
                }))
                .children((1..=self.results.len()).map(|number| {
                    Tab::new().label(rust_i18n::t!("query.result", number = number).to_string())
                }))
        });

        v_flex()
            .size_full()
            .key_context("QueryView")
            .on_action(cx.listener(|this, _: &RunAll, window, cx| this.run_all(window, cx)))
            .on_action(
                cx.listener(|this, _: &RunStatement, window, cx| this.run_statement(window, cx)),
            )
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(
                        Button::new("run-all")
                            .primary()
                            .label(tr("query.run_all"))
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, window, cx| this.run_all(window, cx))),
                    )
                    .child(
                        Button::new("run-statement")
                            .label(tr("query.run_statement"))
                            .disabled(disabled)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.run_statement(window, cx)),
                            ),
                    )
                    .child(div().flex_1())
                    .children(label.map(|l| div().text_sm().child(l))),
            )
            .child(
                div()
                    .h(px(280.))
                    .px_2()
                    .child(Editor::new(&self.editor).h_full()),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().p_2().text_color(cx.theme().danger).child(error)),
            )
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_3()
                    .flex_wrap()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .children(status.into_iter().map(|s| div().child(s))),
            )
            .children(tabs)
            .child(
                div().flex_1().min_h_0().children(
                    self.results
                        .get(self.active)
                        .map(|grid| DataTable::new(grid).stripe(true)),
                ),
            )
    }
}
