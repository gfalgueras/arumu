//! Export of a database as a SQL script: which tables, what of them, and to which file.

use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use arumu_core::sql::Syntax;
use arumu_core::transfer::{DUMP_BATCH, DumpOptions, dump};
use arumu_core::{Connection, Result};
use gpui::{
    ClipboardItem, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::progress::Progress;
use gpui_component::select::Select;
use gpui_component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};

use crate::structure_forms::{Choice, choice, field, selected};
use crate::{backend, tr};

/// The numbers of rows per INSERT to choose from.
const ROWS_PER_INSERT: [usize; 5] = [1, 10, 100, 500, 1000];

const REFRESH: Duration = Duration::from_millis(100);

pub(crate) enum State {
    Choosing,
    Running,
    /// Rows written, or what went wrong.
    Done(std::result::Result<u64, String>),
}

/// Where a dump goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    File(PathBuf),
    Clipboard,
    /// A file for each table, in this folder.
    Folder(PathBuf),
}

pub struct ExportDatabase {
    destination: Choice,
    driver: Connection,
    database: String,
    tables: Vec<(String, bool)>,
    structure: bool,
    data: bool,
    drop: bool,
    create_database: bool,
    rows: Choice,
    finished: Arc<AtomicUsize>,
    selected: usize,
    pub(crate) state: State,
}

impl ExportDatabase {
    pub fn new(
        driver: Connection,
        database: String,
        tables: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        ExportDatabase {
            driver,
            database,
            tables: tables.into_iter().map(|t| (t, true)).collect(),
            structure: true,
            data: true,
            drop: true,
            create_database: false,
            rows: choice(
                ROWS_PER_INSERT
                    .iter()
                    .map(|n| SharedString::from(n.to_string()))
                    .collect(),
                ROWS_PER_INSERT
                    .iter()
                    .position(|&n| n == DUMP_BATCH)
                    .unwrap_or(0),
                window,
                cx,
            ),
            finished: Arc::new(AtomicUsize::new(0)),
            selected: 0,
            destination: choice(
                vec![
                    tr("export_db.to_file"),
                    tr("export_db.to_clipboard"),
                    tr("export_db.to_folder"),
                ],
                0,
                window,
                cx,
            ),
            state: State::Choosing,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_options(&mut self, structure: bool, data: bool, drop: bool) {
        (self.structure, self.data, self.drop) = (structure, data, drop);
    }

    #[cfg(test)]
    pub(crate) fn only(&mut self, names: &[&str]) {
        for (name, on) in &mut self.tables {
            *on = names.contains(&name.as_str());
        }
    }

    fn wanted(&self) -> Vec<String> {
        self.tables
            .iter()
            .filter(|(_, on)| *on)
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn ready(&self) -> bool {
        self.tables.iter().any(|(_, on)| *on) && (self.structure || self.data)
    }

    /// Asks where to write, as far as the destination chosen needs, and starts.
    fn choose_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match selected(&self.destination, cx) {
            1 => self.start(Target::Clipboard, window, cx),
            2 => {
                let folders = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: None,
                });
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Ok(Some(paths))) = folders.await else {
                        return;
                    };
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.start(Target::Folder(path), window, cx)
                    });
                })
                .detach();
            }
            _ => {
                let home = std::env::home_dir().unwrap_or_default();
                let name = format!("{}.sql", self.database);
                let path = cx.prompt_for_new_path(&home, Some(&name));
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Ok(Some(path))) = path.await else {
                        return;
                    };
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.start(Target::File(path), window, cx)
                    });
                })
                .detach();
            }
        }
    }

    /// Writes the chosen tables to `target`, and redraws as it goes.
    pub(crate) fn start(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() || !matches!(self.state, State::Choosing) {
            return;
        }
        self.state = State::Running;
        self.selected = self.wanted().len();
        let (driver, database, tables) =
            (self.driver.clone(), self.database.clone(), self.wanted());
        let options = DumpOptions {
            structure: self.structure,
            data: self.data,
            drop: self.drop,
            create_database: self.create_database,
            rows_per_insert: ROWS_PER_INSERT
                [selected(&self.rows, cx).min(ROWS_PER_INSERT.len() - 1)],
        };
        let finished = self.finished.clone();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result: Result<(u64, Option<String>)> = backend::run(async move {
                match target {
                    Target::File(path) => {
                        let mut out = BufWriter::new(File::create(&path)?);
                        let rows = dump(&*driver, &database, &tables, options, &finished, &mut out)
                            .await?;
                        Ok((rows, None))
                    }
                    Target::Clipboard => {
                        let mut out = Vec::new();
                        let rows = dump(&*driver, &database, &tables, options, &finished, &mut out)
                            .await?;
                        Ok((rows, Some(String::from_utf8_lossy(&out).into_owned())))
                    }
                    Target::Folder(folder) => {
                        let mut rows = 0;
                        for table in &tables {
                            let one = std::slice::from_ref(table);
                            let path = folder.join(format!("{table}.sql"));
                            let mut out = BufWriter::new(File::create(&path)?);
                            rows += dump(&*driver, &database, one, options, &finished, &mut out)
                                .await?;
                        }
                        Ok((rows, None))
                    }
                }
            })
            .await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.state = State::Done(match result {
                    Ok((rows, copied)) => {
                        if let Some(text) = copied {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                        Ok(rows)
                    }
                    Err(error) => Err(error.to_string()),
                });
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

    fn set_all(&mut self, on: bool, cx: &mut Context<Self>) {
        for (_, selected) in &mut self.tables {
            *selected = on;
        }
        cx.notify();
    }
}

impl Render for ExportDatabase {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.state {
            State::Choosing => self.render_choice(cx).into_any_element(),
            State::Running => {
                let done = self.finished.load(Ordering::Relaxed).min(self.selected);
                let percent = done as f32 * 100. / self.selected.max(1) as f32;
                v_flex()
                    .gap_3()
                    .child(Progress::new("export-progress").value(percent))
                    .child(
                        div().text_sm().child(SharedString::from(
                            rust_i18n::t!("export_db.progress", done = done, total = self.selected)
                                .to_string(),
                        )),
                    )
                    .into_any_element()
            }
            State::Done(result) => v_flex()
                .gap_3()
                .child(match result {
                    Ok(rows) => div().text_sm().child(SharedString::from(
                        rust_i18n::t!("export_db.done", tables = self.selected, rows = *rows)
                            .to_string(),
                    )),
                    Err(error) => div()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(SharedString::from(error.clone())),
                })
                .child(
                    h_flex().justify_end().child(
                        Button::new("export-close")
                            .label(tr("run_file.close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
                .into_any_element(),
        }
    }
}

impl ExportDatabase {
    fn render_choice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tables = self.tables.iter().enumerate().map(|(index, (name, on))| {
            Checkbox::new(("export-table", index))
                .label(SharedString::from(name.clone()))
                .checked(*on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    this.tables[index].1 = *checked;
                    cx.notify();
                }))
        });
        let option = |id: &'static str, label: &str, on: bool, set: fn(&mut Self, bool)| {
            Checkbox::new(id)
                .label(tr(label))
                .checked(on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    set(this, *checked);
                    cx.notify();
                }))
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("export-all")
                            .label(tr("export_db.all"))
                            .on_click(cx.listener(|this, _, _, cx| this.set_all(true, cx))),
                    )
                    .child(
                        Button::new("export-none")
                            .label(tr("export_db.none"))
                            .on_click(cx.listener(|this, _, _, cx| this.set_all(false, cx))),
                    ),
            )
            .child(
                v_flex()
                    .id("export-tables")
                    .gap_1()
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .children(tables),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(option(
                        "export-structure",
                        "export_db.structure",
                        self.structure,
                        |this, on| this.structure = on,
                    ))
                    .child(option(
                        "export-data",
                        "export_db.data",
                        self.data,
                        |this, on| this.data = on,
                    ))
                    .child(field(
                        "export_db.destination",
                        Select::new(&self.destination),
                    ))
                    .child(option(
                        "export-drop",
                        "export_db.drop",
                        self.drop,
                        |this, on| this.drop = on,
                    ))
                    .children((self.driver.syntax() == Syntax::MySql).then(|| {
                        option(
                            "export-database",
                            "export_db.create_database",
                            self.create_database,
                            |this, on| this.create_database = on,
                        )
                    }))
                    .child(field("export_db.rows_per_insert", Select::new(&self.rows))),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("export-start")
                        .primary()
                        .label(tr("export_db.export"))
                        .disabled(!self.ready())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.choose_target(window, cx)),
                        ),
                ),
            )
    }
}
