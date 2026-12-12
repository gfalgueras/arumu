//! The server's processes and variables.

use std::time::Duration;

use arumu_core::{Connection, Rows, Value};
use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Task, Window, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::table::{TableEvent, TableState};
use gpui_component::{ActiveTheme as _, Disableable as _, Selectable as _, h_flex, v_flex};

use crate::grid::Grid;
use crate::ui::{choices, confirm, notify_error, striped_table};
use crate::{backend, tr};

const AUTO_REFRESH: Duration = Duration::from_secs(3);

fn empty(cx: &gpui::App) -> gpui::Div {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .text_color(cx.theme().muted_foreground)
        .child(tr("server.not_connected"))
}

fn same(a: Option<&Connection>, b: Option<&Connection>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn set_grid(grid: &Entity<TableState<Grid>>, rows: Rows, cx: &mut gpui::App) {
    grid.update(cx, |grid, cx| {
        grid.delegate_mut().set(rows, None);
        grid.refresh(cx);
    });
}

pub struct ProcessesView {
    driver: Option<Connection>,
    pub(crate) grid: Entity<TableState<Grid>>,
    selected: Option<u64>,
    auto_refresh: Option<Task<()>>,
    loading: bool,
    error: Option<SharedString>,
    _subscription: Subscription,
}

impl ProcessesView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let grid = cx.new(|cx| TableState::new(Grid::default(), window, cx).row_selectable(true));
        let subscription = cx.subscribe(&grid, |this, grid, event: &TableEvent, cx| {
            let row = match *event {
                TableEvent::SelectRow(row) | TableEvent::SelectCell(row, _) => row,
                _ => return,
            };
            let data = &grid.read(cx).delegate().data;
            let column = data
                .columns
                .iter()
                .position(|c| c.eq_ignore_ascii_case("id"));
            this.selected = match column.and_then(|c| data.rows.get(row)?.get(c)) {
                Some(Value::Text(id)) => id.parse().ok(),
                _ => None,
            };
            cx.notify();
        });
        ProcessesView {
            driver: None,
            grid,
            selected: None,
            auto_refresh: None,
            loading: false,
            error: None,
            _subscription: subscription,
        }
    }

    /// Reads the process list of `driver`.
    pub fn show(
        &mut self,
        driver: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !same(self.driver.as_ref(), driver.as_ref()) {
            self.driver = driver;
            self.selected = None;
            self.error = None;
            self.loading = false;
            set_grid(&self.grid, Rows::default(), cx);
        }
        self.load(window, cx);
    }

    /// Stops refreshing while the view is not on screen.
    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.auto_refresh = None;
        cx.notify();
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(driver) = self.driver.clone() else {
            return;
        };
        if self.loading {
            return;
        }
        self.loading = true;
        cx.spawn_in(window, async move |this, cx| {
            let response = backend::run({
                let driver = driver.clone();
                async move { driver.processes().await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if !same(this.driver.as_ref(), Some(&driver)) {
                    return;
                }
                this.loading = false;
                match response {
                    Ok(rows) => {
                        this.error = None;
                        set_grid(&this.grid, rows, cx);
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_auto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_refresh = match self.auto_refresh {
            Some(_) => None,
            None => Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTO_REFRESH).await;
                    if this
                        .update_in(cx, |this, window, cx| this.load(window, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })),
        };
        cx.notify();
    }

    fn confirm_kill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        let view = cx.weak_entity();
        let title = rust_i18n::t!("server.confirm_kill", id = id).to_string();
        confirm(
            window,
            cx,
            title.into(),
            None,
            tr("server.kill"),
            move |window, cx| {
                let _ = view.update(cx, |this, cx| this.kill(id, window, cx));
            },
        );
    }

    fn kill(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(driver) = self.driver.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move { driver.kill_process(id).await }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(error) = result {
                    notify_error(window, cx, error);
                }
                this.selected = None;
                this.load(window, cx);
            });
        })
        .detach();
    }
}

impl Render for ProcessesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.driver.is_none() {
            return empty(cx);
        }
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("kill")
                            .danger()
                            .label(tr("server.kill"))
                            .disabled(self.selected.is_none())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_kill(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("auto-refresh")
                            .label(tr("server.auto_refresh"))
                            .selected(self.auto_refresh.is_some())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_auto(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("refresh-processes")
                            .label(tr("data.refresh"))
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                    ),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().px_2().text_color(cx.theme().danger).child(error)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(striped_table(&self.grid, window, cx)),
            )
    }
}

pub struct VariablesView {
    driver: Option<Connection>,
    /// Settings, then runtime counters.
    data: [Rows; 2],
    section: usize,
    search: Entity<InputState>,
    pub(crate) grid: Entity<TableState<Grid>>,
    error: Option<SharedString>,
    _subscription: Subscription,
}

impl VariablesView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("server.search")));
        let grid = cx.new(|cx| TableState::new(Grid::default(), window, cx).cell_selectable(true));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter(cx);
            }
        });
        VariablesView {
            driver: None,
            data: Default::default(),
            section: 0,
            search,
            grid,
            error: None,
            _subscription: subscription,
        }
    }

    pub fn show(
        &mut self,
        driver: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !same(self.driver.as_ref(), driver.as_ref()) {
            self.driver = driver;
            self.data = Default::default();
            self.error = None;
            self.filter(cx);
        }
        self.load(window, cx);
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(driver) = self.driver.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let response = backend::run({
                let driver = driver.clone();
                async move { driver.variables().await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if !same(this.driver.as_ref(), Some(&driver)) {
                    return;
                }
                match response {
                    Ok((variables, status)) => {
                        this.error = None;
                        this.data = [variables, status];
                        this.filter(cx);
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let wanted = self.search.read(cx).value().to_lowercase();
        let all = &self.data[self.section];
        let rows = all
            .rows
            .iter()
            .filter(|row| {
                wanted.is_empty()
                    || row.iter().any(|value| {
                        matches!(value, Value::Text(t) if t.to_lowercase().contains(&wanted))
                    })
            })
            .cloned()
            .collect();
        let shown = Rows {
            columns: all.columns.clone(),
            rows,
            truncated: false,
        };
        set_grid(&self.grid, shown, cx);
        cx.notify();
    }
}

impl Render for VariablesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.driver.is_none() {
            return empty(cx);
        }
        let labels = ["server.variables", "server.status"].map(tr);
        let sections = choices(
            "variables",
            &labels,
            self.section,
            cx,
            |this, index, _, cx| {
                this.section = index;
                this.filter(cx);
            },
        );
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(sections)
                    .child(div().flex_1().child(Input::new(&self.search)))
                    .child(
                        Button::new("refresh-variables")
                            .label(tr("data.refresh"))
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                    ),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().px_2().text_color(cx.theme().danger).child(error)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(striped_table(&self.grid, window, cx)),
            )
    }
}
