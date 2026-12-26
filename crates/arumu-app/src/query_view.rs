//! The SQL editor and its results.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use arumu_core::sql::functions;
use arumu_core::sql::params::{bind, literal, parameters};
use arumu_core::sql::{Syntax, split_statements, statement_at};
use arumu_core::storage::{HistoryEntry, Storage};
use arumu_core::{CancelHandle, Connection, QueryOutput, StatementRun};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, SharedString, Styled as _, Subscription, Window,
    div, px,
};
use gpui_component::Selectable as _;
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Editor, EditorState, Input, InputEvent, InputState, TabSize};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::resizable::{ResizableState, resizable_panel, v_resizable};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::table::TableState;
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};

use gpui_kit_assets::IconName as KitIcon;

use crate::completion::{Schema, SqlCompletions};
use crate::grid::Grid;
use crate::structure_forms::choice;
use crate::ui::{notify_error, striped_table};
use crate::{
    DuplicateLine, FormatSql, MoveLineDown, MoveLineUp, RunAll, RunStatement, SelectNextOccurrence,
    ToggleComment, ZoomIn, ZoomOut, ZoomReset, backend, tr,
};
use arumu_core::format::Output;
use gpui_component::Sizable as _;
use gpui_component::select::Select;

/// Where queries run; follows the sidebar selection and is shared by all tabs.
#[derive(Clone)]
pub struct Target {
    pub driver: Connection,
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
    /// Set while a script runs.
    cancel: Option<(Connection, Arc<CancelHandle>)>,
    /// Sizes of the editor and the results, shared by all tabs.
    split: Entity<ResizableState>,
    editor_height: f32,
    /// The file the script was opened from or saved to.
    pub(crate) file: Option<PathBuf>,
    /// Whether a script goes on with the statements after one that fails.
    pub(crate) keep_going: bool,
    /// Whether long lines continue on the next line.
    pub(crate) wrap: bool,
    /// Whether spaces and tabs are drawn.
    pub(crate) whitespace: bool,
    /// Steps of the text size from the usual one.
    pub(crate) zoom: i32,
    /// The `:name` parameters being asked for, with what is typed for each.
    pub(crate) asked: Option<Vec<(String, Entity<InputState>)>>,
    /// What was typed for each parameter last, to offer again.
    typed: std::collections::BTreeMap<String, String>,
    /// The script that waits for the values of its parameters, and whether to record it.
    waiting: (Vec<String>, bool),
    _subscription: Subscription,
}

/// What the workspace gives every query tab.
pub struct Shared {
    pub storage: Storage,
    pub target: Option<Target>,
    pub schema: Schema,
    pub split: Entity<ResizableState>,
    pub editor_height: f32,
}

impl EventEmitter<QueryEvent> for QueryView {}

impl QueryView {
    pub fn new(shared: Shared, sql: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .default_value(sql)
        });
        let completions = Rc::new(SqlCompletions(shared.schema));
        editor.update(cx, |editor, _| {
            editor.lsp_mut().completion_provider = Some(completions)
        });
        let subscription = cx.subscribe(&editor, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.emit(QueryEvent::Edited);
            }
        });
        let mut view = QueryView {
            storage: shared.storage,
            editor,
            target: shared.target,
            results: Vec::new(),
            active: 0,
            messages: Vec::new(),
            error: None,
            running: false,
            cancel: None,
            split: shared.split,
            editor_height: shared.editor_height,
            file: None,
            keep_going: false,
            wrap: !crate::display::current().no_wrap,
            whitespace: crate::display::current().show_whitespace,
            zoom: 0,
            asked: None,
            typed: Default::default(),
            waiting: (Vec::new(), true),
            _subscription: subscription,
        };
        view.apply_options(window, cx);
        view
    }

    pub fn set_target(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        self.target = target;
        cx.notify();
    }

    pub fn sql(&self, cx: &gpui::App) -> String {
        self.editor.read(cx).value().to_string()
    }

    /// How the server being queried splits statements.
    fn syntax(&self) -> Syntax {
        self.target
            .as_ref()
            .map_or(Syntax::MySql, |t| t.driver.syntax())
    }

    pub(crate) fn run_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let syntax = self.syntax();
        let editor = self.editor.read(cx);
        let selection = editor.selected_value();
        let sql = if selection.trim().is_empty() {
            editor.value()
        } else {
            selection
        };
        let statements = split_statements(&sql, syntax)
            .into_iter()
            .map(str::to_owned)
            .collect();
        self.run_asking(statements, true, window, cx);
    }

    /// Shows the plan of the selection's first statement, or of the one at the
    /// cursor. Not recorded in the history.
    pub(crate) fn explain(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let syntax = self.syntax();
        let editor = self.editor.read(cx);
        let selection = editor.selected_value();
        let sql = editor.value();
        let statement = if selection.trim().is_empty() {
            statement_at(&sql, editor.cursor(), syntax).map(str::to_owned)
        } else {
            split_statements(&selection, syntax)
                .first()
                .map(|s| (*s).to_owned())
        };
        // SQLite's plain EXPLAIN lists bytecode, not the plan.
        let explain = if syntax == Syntax::Sqlite {
            "EXPLAIN QUERY PLAN"
        } else {
            "EXPLAIN"
        };
        let statements = statement.map(|s| format!("{explain} {s}"));
        self.run(statements.into_iter().collect(), false, window, cx);
    }

    /// Asks for a `.sql` file and puts its text in the editor.
    pub(crate) fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| this.open_file(path, window, cx));
        })
        .detach();
    }

    /// Replaces the script with the text of a file.
    pub(crate) fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let read = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let text = cx
                .background_spawn(async move { std::fs::read_to_string(read) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match text {
                Ok(text) => {
                    this.editor
                        .update(cx, |editor, cx| editor.set_value(text, window, cx));
                    this.file = Some(path);
                    cx.emit(QueryEvent::Edited);
                    cx.notify();
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Writes the script to the file it came from, or asks where to put it.
    pub(crate) fn save_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.file.clone() {
            return self.save_to(path, window, cx);
        }
        let home = std::env::home_dir().unwrap_or_default();
        let path = cx.prompt_for_new_path(&home, Some("untitled.sql"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| this.save_to(path, window, cx));
        })
        .detach();
    }

    pub(crate) fn save_to(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.sql(cx);
        let target = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { std::fs::write(target, text) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    this.file = Some(path);
                    window.push_notification(Notification::success(tr("query.saved")), cx);
                    cx.notify();
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Writes `text` where the cursor is, and gives the editor the focus.
    pub(crate) fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.editor.update(cx, |editor, cx| {
            editor.insert(text, window, cx);
            editor.focus(window, cx);
        });
    }

    /// Writes a function where the cursor is, with the cursor inside its parentheses.
    pub(crate) fn insert_function(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, back) = functions::snippet(name);
        self.editor.update(cx, |editor, cx| {
            editor.insert(text, window, cx);
            let at = editor.cursor() - back;
            editor.set_selected_range(at..at, cx);
        });
        self.editor
            .update(cx, |editor, cx| editor.focus(window, cx));
    }

    /// Lays out the selection, or the whole script when nothing is selected.
    pub(crate) fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let syntax = self.syntax();
        let (text, selection) = {
            let editor = self.editor.read(cx);
            (editor.value().to_string(), editor.selected_range())
        };
        let range = if selection.is_empty() {
            0..text.len()
        } else {
            selection
        };
        let formatted = arumu_core::sql::edit::format(&text[range.clone()], syntax);
        let formatted = formatted.trim_end().to_owned();
        if formatted == text[range.clone()] {
            return;
        }
        let end = range.start + formatted.len();
        self.editor.update(cx, |editor, cx| {
            editor.set_selected_range(range, cx);
            editor.replace(formatted, window, cx);
            editor.set_selected_range(end..end, cx);
        });
    }

    /// Gives the editor what the settings say: tabs, line numbers, guides, wrapping, spaces.
    pub(crate) fn apply_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = crate::display::current();
        let tab = TabSize {
            tab_size: if options.tab_width == 0 {
                TabSize::default().tab_size
            } else {
                options.tab_width as usize
            },
            hard_tabs: options.hard_tabs,
        };
        (self.wrap, self.whitespace) = (!options.no_wrap, options.show_whitespace);
        let (wrap, whitespace) = (self.wrap, self.whitespace);
        self.editor.update(cx, |editor, cx| {
            editor.set_tab_size(tab, cx);
            editor.set_line_number(!options.hide_line_numbers, window, cx);
            editor.set_indent_guides(!options.hide_indent_guides, window, cx);
            editor.set_soft_wrap(wrap, window, cx);
            editor.set_show_whitespaces(whitespace, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        let wrap = self.wrap;
        self.editor
            .update(cx, |editor, cx| editor.set_soft_wrap(wrap, window, cx));
        cx.notify();
    }

    pub(crate) fn toggle_whitespace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.whitespace = !self.whitespace;
        let show = self.whitespace;
        self.editor.update(cx, |editor, cx| {
            editor.set_show_whitespaces(show, window, cx)
        });
        cx.notify();
    }

    /// Asks for a format, then where, then writes the result shown.
    fn choose_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        let formats = choice(
            Output::all()
                .into_iter()
                .map(|o| SharedString::from(o.label()))
                .collect(),
            0,
            window,
            cx,
        );
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, formats) = (view.clone(), formats.clone());
            dialog.title(tr("data.export")).w(px(380.)).child(
                v_flex().gap_3().child(Select::new(&formats)).child(
                    h_flex().justify_end().child(
                        Button::new("export-result-go")
                            .primary()
                            .label(tr("data.export"))
                            .on_click(move |_, window, cx| {
                                let at = formats.read(cx).selected_index(cx).map_or(0, |i| i.row);
                                let all = Output::all();
                                let output = all[at.min(all.len() - 1)];
                                window.close_dialog(cx);
                                let _ = view
                                    .update(cx, |this, cx| this.export_result(output, window, cx));
                            }),
                    ),
                ),
            )
        });
    }

    /// Asks where to write the result shown, then writes it.
    pub(crate) fn export_result(
        &mut self,
        output: Output,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = std::env::home_dir().unwrap_or_default();
        let name = format!("result.{}", output.extension());
        let path = cx.prompt_for_new_path(&home, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.write_result(output, path, window, cx)
            });
        })
        .detach();
    }

    /// Writes the result shown to `path`.
    pub(crate) fn write_result(
        &mut self,
        output: Output,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(grid), Some(target)) = (self.results.get(self.active), self.target.clone())
        else {
            return;
        };
        let data = grid.read(cx).delegate().data.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                let numeric = arumu_core::format::guess_numeric(&data.columns, &data.rows);
                let rows: Vec<&[arumu_core::Value]> = data.rows.iter().map(Vec::as_slice).collect();
                let bytes =
                    output.render(&*target.driver, "result", &data.columns, &numeric, &rows)?;
                std::fs::write(&path, bytes)?;
                Ok(data.rows.len() as u64)
            })
            .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(count) => {
                    let message = rust_i18n::t!("data.exported", count = count).to_string();
                    window.push_notification(Notification::success(message), cx);
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Applies a change of the editor text that `edit` describes.
    fn apply(
        &mut self,
        edit: arumu_core::sql::edit::Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.set_selected_range(edit.range, cx);
            editor.replace(edit.replacement, window, cx);
            editor.set_selected_range(edit.selection, cx);
        });
    }

    fn text_and_selection(&self, cx: &Context<Self>) -> (String, std::ops::Range<usize>) {
        let editor = self.editor.read(cx);
        (editor.value().to_string(), editor.selected_range())
    }

    pub(crate) fn duplicate_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (text, selection) = self.text_and_selection(cx);
        let edit = arumu_core::sql::edit::duplicate_lines(&text, selection);
        self.apply(edit, window, cx);
    }

    pub(crate) fn move_line(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (text, selection) = self.text_and_selection(cx);
        if let Some(edit) = arumu_core::sql::edit::move_lines(&text, selection, up) {
            self.apply(edit, window, cx);
        }
    }

    /// Selects the word at the cursor, and then the next place that text is found.
    pub(crate) fn select_next_occurrence(&mut self, cx: &mut Context<Self>) {
        let (text, selection) = self.text_and_selection(cx);
        if let Some(found) = arumu_core::sql::edit::next_occurrence(&text, selection) {
            self.editor
                .update(cx, |editor, cx| editor.set_selected_range(found, cx));
        }
    }

    /// Makes the text bigger or smaller by `steps`, or the usual size for none.
    pub(crate) fn zoom_by(&mut self, steps: Option<i32>, cx: &mut Context<Self>) {
        self.zoom = steps.map_or(0, |s| (self.zoom + s).clamp(-4, 16));
        cx.notify();
    }

    /// Comments out the lines of the selection or the cursor, or takes the comment off.
    pub(crate) fn toggle_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (text, selection) = {
            let editor = self.editor.read(cx);
            (editor.value().to_string(), editor.selected_range())
        };
        let Some(edit) = arumu_core::sql::edit::toggle_comment(&text, selection) else {
            return;
        };
        self.editor.update(cx, |editor, cx| {
            editor.set_selected_range(edit.range.clone(), cx);
            editor.replace(edit.replacement.clone(), window, cx);
            editor.set_selected_range(edit.selection.clone(), cx);
        });
    }

    pub(crate) fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((driver, handle)) = self.cancel.clone() else {
            return;
        };
        cx.spawn_in(window, async move |_, cx| {
            let result = backend::run(async move { driver.cancel(&handle).await }).await;
            if let Err(error) = result {
                let _ = cx.update(|window, cx| notify_error(window, cx, error));
            }
        })
        .detach();
    }

    fn run_statement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let syntax = self.syntax();
        let editor = self.editor.read(cx);
        let sql = editor.value();
        let statement = statement_at(&sql, editor.cursor(), syntax).map(str::to_owned);
        self.run_asking(statement.into_iter().collect(), true, window, cx);
    }

    /// Runs the statements, after asking for the values of the `:name` parameters they have.
    fn run_asking(
        &mut self,
        statements: Vec<String>,
        record: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let syntax = self.syntax();
        let mut names: Vec<String> = Vec::new();
        for statement in &statements {
            for name in parameters(statement, syntax) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if names.is_empty() || self.running {
            return self.run(statements, record, window, cx);
        }
        let inputs: Vec<(String, Entity<InputState>)> = names
            .into_iter()
            .map(|name| {
                let typed = self.typed.get(&name).cloned().unwrap_or_default();
                let input = cx.new(|cx| InputState::new(window, cx).default_value(typed));
                (name, input)
            })
            .collect();
        self.asked = Some(inputs.clone());
        self.waiting = (statements, record);
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let fields = inputs.iter().map(|(name, input)| {
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .child(SharedString::from(format!(":{name}"))),
                    )
                    .child(Input::new(input))
            });
            let view = view.clone();
            dialog.title(tr("query.parameters")).w(px(420.)).child(
                v_flex().gap_3().children(fields).child(
                    h_flex().justify_end().child(
                        Button::new("run-with-values")
                            .primary()
                            .label(tr("edit.run"))
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                let _ =
                                    view.update(cx, |this, cx| this.submit_parameters(window, cx));
                            }),
                    ),
                ),
            )
        });
    }

    /// Runs what waited for its parameters, with the values typed.
    pub(crate) fn submit_parameters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(asked), Some(target)) = (self.asked.take(), self.target.clone()) else {
            return;
        };
        let (statements, record) = std::mem::take(&mut self.waiting);
        let mut values = std::collections::BTreeMap::new();
        for (name, input) in asked {
            let typed = input.read(cx).value().to_string();
            values.insert(name.clone(), literal(&*target.driver, &typed));
            self.typed.insert(name, typed);
        }
        let syntax = self.syntax();
        let bound = statements
            .iter()
            .map(|s| bind(s, syntax, &values))
            .collect();
        self.run(bound, record, window, cx);
    }

    fn run(
        &mut self,
        statements: Vec<String>,
        record: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.target.clone() else {
            return;
        };
        if self.running || statements.is_empty() {
            return;
        }
        let storage = self.storage.clone();
        let handle = Arc::new(CancelHandle::default());
        handle.keep_going(self.keep_going);
        self.cancel = Some((target.driver.clone(), handle.clone()));
        self.running = true;
        self.error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            // History is written here so that closing the tab does not lose it.
            let response = backend::run(async move {
                let database = target.database.as_deref();
                let runs = target
                    .driver
                    .execute(database, &statements, &handle)
                    .await?;
                if !record {
                    return Ok((runs, None));
                }
                let entries =
                    HistoryEntry::for_runs(&statements, &runs, &target.connection, database);
                Ok((runs, storage.add_history(entries).err()))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.running = false;
                this.cancel = None;
                match response {
                    Ok((runs, history_error)) => {
                        this.show(runs, window, cx);
                        if let Some(error) = history_error {
                            let message = format!("query_history.json: {error}");
                            notify_error(window, cx, message);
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
        let mut failures: Vec<String> = Vec::new();
        for (index, run) in runs.into_iter().enumerate() {
            let outputs = match run.outcome {
                Ok(outputs) => outputs,
                Err(error) => {
                    let (number, error) = (index + 1, error.to_string());
                    let message = rust_i18n::t!("query.failed", number = number, error = error);
                    failures.push(message.to_string());
                    continue;
                }
            };
            for output in outputs {
                let message = match output {
                    QueryOutput::Rows(rows) => {
                        let count = rows.rows.len();
                        if rows.truncated {
                            let message = rust_i18n::t!("query.truncated", count = count);
                            self.messages.push(message.to_string().into());
                        }
                        let mut grid = Grid::default();
                        grid.set(rows, &[]);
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
        // Each one that failed, when the script went on after them.
        if !failures.is_empty() {
            self.error = Some(failures.join("\n").into());
        }
    }
}

impl Render for QueryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        let options = crate::display::current();
        let size = match options.editor_font_size {
            0 => cx.theme().mono_font_size,
            size => px(size as f32),
        };
        let editor = div().size_full().px_2().child(
            Editor::new(&self.editor)
                .h_full()
                .when(!options.editor_font.is_empty(), |editor| {
                    editor.font_family(options.editor_font.clone())
                })
                .text_size(size + px(self.zoom as f32)),
        );
        let results = v_flex()
            .size_full()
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
                    .children(status.into_iter().map(|s| div().child(s)))
                    .children((!self.results.is_empty()).then(|| {
                        Button::new("export-result")
                            .xsmall()
                            .icon(KitIcon::Download)
                            .label(tr("data.export"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_export(window, cx)),
                            )
                    })),
            )
            .children(tabs)
            .child(
                div().flex_1().min_h_0().children(
                    self.results
                        .get(self.active)
                        .map(|grid| striped_table(grid, window, cx)),
                ),
            );

        v_flex()
            .size_full()
            .key_context("QueryView")
            .on_action(cx.listener(|this, _: &FormatSql, window, cx| this.format(window, cx)))
            .on_action(
                cx.listener(|this, _: &DuplicateLine, window, cx| this.duplicate_line(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &MoveLineUp, window, cx| this.move_line(true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &MoveLineDown, window, cx| this.move_line(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectNextOccurrence, _, cx| {
                    this.select_next_occurrence(cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_by(Some(1), cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_by(Some(-1), cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom_by(None, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleComment, window, cx| this.toggle_comment(window, cx)),
            )
            .on_action(cx.listener(|this, _: &RunAll, window, cx| this.run_all(window, cx)))
            .on_action(
                cx.listener(|this, _: &RunStatement, window, cx| this.run_statement(window, cx)),
            )
            .child(
                // The toolbar of the Electron editor: a card with a rule and a faint shadow.
                h_flex()
                    .m_2()
                    .p_2()
                    .gap_2()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(px(8.))
                    .bg(cx.theme().popover)
                    .child(
                        Button::new("run-all")
                            .success()
                            .icon(KitIcon::Play)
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
                    .child(
                        Button::new("explain")
                            .icon(KitIcon::Zap)
                            .label(tr("query.explain"))
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, window, cx| this.explain(window, cx))),
                    )
                    .child(
                        Button::new("open-file")
                            .icon(KitIcon::FolderOpen)
                            .tooltip(tr("query.open_file"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_file(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("save-file")
                            .icon(KitIcon::Save)
                            .tooltip(tr("query.save_file"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_file(window, cx)),
                            ),
                    )
                    .child({
                        let view = cx.entity();
                        let syntax = self.syntax();
                        Button::new("functions")
                            .icon(KitIcon::SquareFunction)
                            .tooltip(tr("query.functions"))
                            .dropdown_menu(move |menu, window, cx| {
                                functions::functions(syntax).into_iter().fold(
                                    menu,
                                    |menu, (kind, names)| {
                                        let view = view.clone();
                                        menu.submenu(
                                            kind_label(kind),
                                            window,
                                            cx,
                                            move |sub, _, _| {
                                                names.iter().fold(sub, |sub, name| {
                                                    let (view, name) = (view.clone(), *name);
                                                    sub.item(PopupMenuItem::new(name).on_click(
                                                        move |_, window, cx| {
                                                            let view = view.clone();
                                                            // Once the menu has gone, so that the editor has the focus.
                                                            window.defer(cx, move |window, cx| {
                                                                view.update(cx, |this, cx| {
                                                                    this.insert_function(
                                                                        name, window, cx,
                                                                    )
                                                                });
                                                            });
                                                        },
                                                    ))
                                                })
                                            },
                                        )
                                    },
                                )
                            })
                    })
                    .child(
                        Button::new("format")
                            .icon(KitIcon::WandSparkles)
                            .tooltip(tr("query.format"))
                            .on_click(cx.listener(|this, _, window, cx| this.format(window, cx))),
                    )
                    .child(
                        Button::new("wrap")
                            .icon(KitIcon::TextWrap)
                            .tooltip(tr("query.wrap"))
                            .selected(self.wrap)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_wrap(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("whitespace")
                            .icon(KitIcon::Pilcrow)
                            .tooltip(tr("query.whitespace"))
                            .selected(self.whitespace)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_whitespace(window, cx)
                            })),
                    )
                    .child(
                        Button::new("comment")
                            .icon(KitIcon::Slash)
                            .tooltip(tr("query.comment"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_comment(window, cx)),
                            ),
                    )
                    .children(self.running.then(|| {
                        Button::new("cancel-query")
                            .danger()
                            .label(tr("query.cancel"))
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)))
                    }))
                    .child(
                        Checkbox::new("keep-going")
                            .label(tr("query.keep_going"))
                            .checked(self.keep_going)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.keep_going = *checked;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .children(label.map(|l| div().text_sm().child(l))),
            )
            .child(
                div().flex_1().min_h_0().child(
                    v_resizable("query-split")
                        .with_state(&self.split)
                        .child(resizable_panel().size(px(self.editor_height)).child(editor))
                        .child(resizable_panel().child(results)),
                ),
            )
    }
}

/// The name of a group of functions.
fn kind_label(kind: functions::Kind) -> SharedString {
    use functions::Kind;
    match kind {
        Kind::Text => tr("functions.text"),
        Kind::Number => tr("functions.number"),
        Kind::Date => tr("functions.date"),
        Kind::Aggregate => tr("functions.aggregate"),
        Kind::Control => tr("functions.control"),
        Kind::Json => tr("functions.documents"),
    }
}
