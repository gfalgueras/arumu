//! A read-only, virtualized grid over a result set.

use std::rc::Rc;

use arumu_core::{Rows, Sort, SortDirection, Value};
use gpui::{
    App, Context, IntoElement, ParentElement as _, SharedString, Styled as _, Window, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::table::{Column, ColumnSort, TableDelegate, TableState};

/// Longer cells are cut for display; the full value is kept.
const MAX_SHOWN_CHARS: usize = 300;

type SortHandler = Rc<dyn Fn(Option<Sort>, &mut Window, &mut App)>;

#[derive(Default)]
pub struct Grid {
    pub data: Rows,
    columns: Vec<Column>,
    /// Display text per cell, `None` for NULL, prepared once so that scrolling
    /// does not allocate.
    shown: Vec<Vec<Option<SharedString>>>,
    on_sort: Option<SortHandler>,
}

impl Grid {
    /// A grid whose headers ask `on_sort` to reorder the data.
    pub fn sortable(on_sort: impl Fn(Option<Sort>, &mut Window, &mut App) + 'static) -> Self {
        Grid {
            on_sort: Some(Rc::new(on_sort)),
            ..Default::default()
        }
    }

    pub fn set(&mut self, data: Rows, sort: Option<&Sort>) {
        self.shown = data
            .rows
            .iter()
            .map(|row| row.iter().map(display).collect())
            .collect();
        self.columns = data
            .columns
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let longest = self
                    .shown
                    .iter()
                    .take(100)
                    .filter_map(|row| row[i].as_ref())
                    .map(|s| s.chars().count())
                    .max()
                    .unwrap_or(0)
                    .max(name.chars().count() + 3);
                let width = (longest as f32 * 8. + 24.).clamp(70., 420.);
                // Columns are keyed by position: results may repeat names.
                let column = Column::new(i.to_string(), name.clone()).width(px(width));
                if self.on_sort.is_none() {
                    return column;
                }
                match sort.filter(|s| s.column == *name).map(|s| s.direction) {
                    Some(SortDirection::Ascending) => column.ascending(),
                    Some(SortDirection::Descending) => column.descending(),
                    None => column.sortable(),
                }
            })
            .collect();
        self.data = data;
    }
}

fn display(value: &Value) -> Option<SharedString> {
    match value {
        Value::Null => None,
        Value::Text(text) => {
            let end = text.char_indices().nth(MAX_SHOWN_CHARS).map(|(i, _)| i);
            let line = text[..end.unwrap_or(text.len())].replace(['\n', '\r'], " ");
            Some(
                if end.is_some() {
                    format!("{line}…")
                } else {
                    line
                }
                .into(),
            )
        }
        Value::Binary(bytes) => {
            let hex: String = bytes.iter().take(32).map(|b| format!("{b:02X}")).collect();
            let more = if bytes.len() > 32 { "…" } else { "" };
            Some(format!("0x{hex}{more}").into())
        }
    }
}

impl TableDelegate for Grid {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.shown.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let (Some(on_sort), Some(column)) = (self.on_sort.clone(), self.data.columns.get(col_ix))
        else {
            return;
        };
        let direction = match sort {
            ColumnSort::Ascending => Some(SortDirection::Ascending),
            ColumnSort::Descending => Some(SortDirection::Descending),
            ColumnSort::Default => None,
        };
        let sort = direction.map(|direction| Sort {
            column: column.clone(),
            direction,
        });
        // The handler reloads this table, so it cannot run inside its update.
        window.defer(cx, move |window, cx| on_sort(sort, window, cx));
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        match self.shown.get(row_ix).and_then(|row| row.get(col_ix)) {
            Some(Some(text)) => div().truncate().child(text.clone()),
            _ => div().text_color(cx.theme().muted_foreground).child("NULL"),
        }
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        match self.data.rows.get(row_ix).and_then(|row| row.get(col_ix)) {
            Some(Value::Text(text)) => text.to_string(),
            _ => String::new(),
        }
    }
}
