//! A virtualized grid over a result set, with a menu on each cell.

use std::rc::Rc;

use arumu_core::{CellValue, Rows, Sort, SortDirection, Value};
use gpui::{
    App, ClipboardItem, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, Styled as _, WeakEntity, Window, div, px,
};
use gpui_component::input::{Escape, Input, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_component::{ActiveTheme as _, Sizable as _};

use crate::tr;

/// Longer cells are cut for display; the full value is kept.
const MAX_SHOWN_CHARS: usize = 300;

type SortHandler = Rc<dyn Fn(Option<Sort>, &mut Window, &mut App)>;
type ActionHandler = Rc<dyn Fn(CellAction, usize, usize, &mut Window, &mut App)>;

/// What a cell asks of the table it belongs to.
#[derive(Clone)]
pub enum CellAction {
    Edit,
    Paste,
    Set(CellValue),
    DeleteRow,
}

/// The cell being edited in place.
pub struct CellEditor {
    pub row: usize,
    pub column: usize,
    pub input: Entity<InputState>,
}

#[derive(Default)]
pub struct Grid {
    pub data: Rows,
    columns: Vec<Column>,
    on_sort: Option<SortHandler>,
    on_action: Option<ActionHandler>,
    /// Values the menu offers to set in each column, besides `NULL`.
    pub quick: Vec<Vec<(SharedString, CellValue)>>,
    pub editor: Option<CellEditor>,
    /// Column widths the user has dragged, for the columns of those names.
    pub widths: Option<(Vec<String>, Vec<Pixels>)>,
}

impl Grid {
    /// A grid over a table: its headers ask `on_sort` to reorder the data, and
    /// its cells ask `on_action` to change it.
    pub fn editable(
        on_sort: impl Fn(Option<Sort>, &mut Window, &mut App) + 'static,
        on_action: impl Fn(CellAction, usize, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Grid {
            on_sort: Some(Rc::new(on_sort)),
            on_action: Some(Rc::new(on_action)),
            ..Default::default()
        }
    }

    pub fn set(&mut self, data: Rows, sort: Option<&Sort>) {
        self.columns = data
            .columns
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let longest = data
                    .rows
                    .iter()
                    .take(100)
                    .filter_map(|row| display(&row[i]))
                    .map(|s| s.chars().count())
                    .max()
                    .unwrap_or(0)
                    .max(name.chars().count() + 3);
                let width = (longest as f32 * 8. + 24.).clamp(70., 420.);
                let dragged = self.widths.as_ref().filter(|w| w.0 == data.columns);
                let width = dragged
                    .and_then(|w| w.1.get(i).copied())
                    .unwrap_or(px(width));
                // Columns are keyed by position: results may repeat names.
                let column = Column::new(i.to_string(), name.clone()).width(width);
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
        self.editor = None;
    }

    /// The whole value of a cell, as copied to the clipboard.
    fn full_text(&self, row: usize, column: usize) -> String {
        match self.data.rows.get(row).and_then(|r| r.get(column)) {
            Some(Value::Text(text)) => text.to_string(),
            Some(Value::Binary(bytes)) => {
                let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
                format!("0x{hex}")
            }
            Some(Value::Null) | None => String::new(),
        }
    }
}

fn cell_menu(
    grid: &WeakEntity<TableState<Grid>>,
    (row, column): (usize, usize),
    menu: PopupMenu,
    cx: &mut App,
) -> PopupMenu {
    let Some(state) = grid.upgrade() else {
        return menu;
    };
    let delegate = state.read(cx).delegate();
    let text = delegate.full_text(row, column);
    let menu = menu.item(
        PopupMenuItem::new(tr("cell.copy")).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        }),
    );
    let Some(on_action) = delegate.on_action.clone() else {
        return menu;
    };
    let item = |label: SharedString, action: CellAction| {
        let on_action = on_action.clone();
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let (on_action, action) = (on_action.clone(), action.clone());
            // Once the menu has gone, so that a dialog or input keeps the focus.
            window.defer(cx, move |window, cx| {
                on_action(action, row, column, window, cx)
            });
        })
    };
    let mut menu = menu
        .item(item(tr("cell.paste"), CellAction::Paste))
        .separator()
        .item(item(tr("cell.edit"), CellAction::Edit))
        .item(item(
            tr("edit.set_null"),
            CellAction::Set(CellValue::Value(Value::Null)),
        ));
    for (label, value) in delegate.quick.get(column).into_iter().flatten() {
        menu = menu.item(item(label.clone(), CellAction::Set(value.clone())));
    }
    menu.separator()
        .item(item(tr("edit.delete_row"), CellAction::DeleteRow))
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
        self.data.rows.len()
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
        let at = (row_ix, col_ix);
        if let Some(editor) = self.editor.as_ref().filter(|e| (e.row, e.column) == at) {
            let cancel = cx.listener(|table, _: &Escape, window, cx| {
                table.delegate_mut().editor = None;
                // The input goes away, and shortcuts need something focused.
                table.focus_handle(cx).focus(window, cx);
                cx.notify();
            });
            return div()
                .size_full()
                .on_action(cancel)
                .child(Input::new(&editor.input).xsmall())
                .into_any_element();
        }
        // Only the cells on screen are formatted, so large results cost nothing.
        let value = self.data.rows.get(row_ix).and_then(|row| row.get(col_ix));
        let cell = div()
            .id(("cell", row_ix << 16 | col_ix))
            .debug_selector(move || format!("cell-{row_ix}-{col_ix}"))
            .size_full()
            .flex()
            .items_center();
        // `text-xs`, and NULL in italics and a dimmer slate, as in the Electron grid.
        let text = div().w_full().truncate().text_xs();
        let cell = cell.child(match value.and_then(display) {
            Some(value) => text.child(value),
            None => text
                .italic()
                .text_color(cx.theme().muted_foreground.opacity(0.7))
                .child("NULL"),
        });
        let grid = cx.weak_entity();
        cell.context_menu(move |menu, _, cx| cell_menu(&grid, at, menu, cx))
            .into_any_element()
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        match self.data.rows.get(row_ix).and_then(|row| row.get(col_ix)) {
            Some(Value::Text(text)) => text.to_string(),
            _ => String::new(),
        }
    }
}
