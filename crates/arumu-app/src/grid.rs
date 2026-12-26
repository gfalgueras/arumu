//! A virtualized grid over a result set, with a menu on each cell.

use std::collections::BTreeSet;
use std::rc::Rc;

use arumu_core::format::RowFormat;

use crate::filters::QuickFilter;
use arumu_core::{CellValue, Rows, Sort, SortDirection, Value};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, ClickEvent, ClipboardItem, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _,
    Styled as _, WeakEntity, Window, div, px,
};
use gpui_component::input::{Escape, Input, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_component::{ActiveTheme as _, Sizable as _};

use crate::tr;

/// Longer cells are cut for display; the full value is kept.
const MAX_SHOWN_CHARS: usize = 300;

/// A click on a column head: the column, the order it now has (`None` to stop sorting by it),
/// and whether it joins the other columns sorted by (Ctrl or Shift) or replaces them.
pub struct SortChange {
    pub column: String,
    pub direction: Option<SortDirection>,
    pub add: bool,
}

type SortHandler = Rc<dyn Fn(SortChange, &mut Window, &mut App)>;
type ActionHandler = Rc<dyn Fn(CellAction, usize, usize, &mut Window, &mut App)>;

/// What a cell asks of the table it belongs to.
#[derive(Clone)]
pub enum CellAction {
    Edit,
    Paste,
    Set(CellValue),
    /// Opens the form to add a row that starts as a copy of this one.
    DuplicateRow,
    /// Filters the table by the value of this cell.
    Filter(QuickFilter),
    DeleteRow,
    /// Copies the rows the action is for, written in a format.
    CopyRows(RowFormat),
    /// Puts the contents of a file in the cell.
    LoadFile,
    /// Writes the value of the cell to a file.
    SaveFile,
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
    /// Rows picked together with Ctrl or Shift and a click, which the selection of the table
    /// (one cell or one row) cannot hold.
    pub marked: BTreeSet<usize>,
    /// The row a range of marked rows starts from.
    anchor: Option<usize>,
    /// Columns the user has left out of the view, by name.
    pub hidden: BTreeSet<String>,
    /// The columns of `data` that are shown, in order: what the table's own indexes mean.
    shown: Vec<usize>,
    /// The cells that hold the text being looked for, as (row, column of the data).
    pub found: BTreeSet<(usize, usize)>,
    /// The one of them the search is on.
    pub current_match: Option<(usize, usize)>,
    /// The columns of the primary key, by name, which the settings can have in bold.
    pub keys: BTreeSet<String>,
    /// Whether the first column of the table counts the rows, as the settings ask.
    numbered: bool,
    /// The cells and rows that hold edits not posted yet.
    pub marks: crate::batch::Marks,
}

/// The columns sorted by once `change` is made: alone, or among the ones there were, where the
/// column keeps its place if it was already one of them.
pub fn sorted_by(current: &[Sort], change: &SortChange) -> Vec<Sort> {
    let sort = change.direction.map(|direction| Sort {
        column: change.column.clone(),
        direction,
    });
    if !change.add {
        return sort.into_iter().collect();
    }
    let mut sorts = current.to_vec();
    match (sorts.iter().position(|s| s.column == change.column), sort) {
        (Some(at), Some(sort)) => sorts[at] = sort,
        (Some(at), None) => {
            sorts.remove(at);
        }
        (None, Some(sort)) => sorts.push(sort),
        (None, None) => {}
    }
    sorts
}

/// The rows marked after a click on `row`: with `toggle` (Ctrl) it is added or taken out, with
/// `range` (Shift) every row from `anchor` to it is added, and with neither only it is left,
/// which is no mark at all.
pub fn marked_after(
    marked: &BTreeSet<usize>,
    anchor: Option<usize>,
    row: usize,
    toggle: bool,
    range: bool,
) -> BTreeSet<usize> {
    if range {
        let from = anchor.unwrap_or(row);
        let mut rows = if toggle {
            marked.clone()
        } else {
            BTreeSet::new()
        };
        rows.extend(from.min(row)..=from.max(row));
        rows
    } else if toggle {
        let mut rows = marked.clone();
        // The row the cursor was on counts as picked once another is added to it.
        if rows.is_empty() {
            rows.extend(anchor);
        }
        if !rows.remove(&row) {
            rows.insert(row);
        }
        rows
    } else {
        BTreeSet::new()
    }
}

impl Grid {
    /// A grid over a table: its headers ask `on_sort` to reorder the data, and
    /// its cells ask `on_action` to change it.
    pub fn editable(
        on_sort: impl Fn(SortChange, &mut Window, &mut App) + 'static,
        on_action: impl Fn(CellAction, usize, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Grid {
            on_sort: Some(Rc::new(on_sort)),
            on_action: Some(Rc::new(on_action)),
            ..Default::default()
        }
    }

    /// The cells, row by row, of the columns shown whose text holds `needle`, ignoring case.
    pub fn find(&self, needle: &str) -> Vec<(usize, usize)> {
        if needle.is_empty() {
            return Vec::new();
        }
        let needle = needle.to_lowercase();
        let mut found = Vec::new();
        for (row, values) in self.data.rows.iter().enumerate() {
            for &column in &self.shown {
                let holds = match values.get(column) {
                    Some(Value::Text(text)) => text.to_lowercase().contains(&needle),
                    _ => false,
                };
                if holds {
                    found.push((row, column));
                }
            }
        }
        found
    }

    /// The names of the columns shown.
    pub fn shown_names(&self) -> Vec<String> {
        self.shown
            .iter()
            .filter_map(|&i| self.data.columns.get(i).cloned())
            .collect()
    }

    /// The column of the data that the table's column `shown` stands for.
    pub fn data_column(&self, shown: usize) -> Option<usize> {
        self.shown.get(shown.checked_sub(self.lead())?).copied()
    }

    /// How many columns of the table come before the ones of the data: the row numbers.
    pub fn lead(&self) -> usize {
        usize::from(self.numbered)
    }

    /// The table's column that shows the column `data` of the data, if it is not hidden.
    pub fn shown_column(&self, data: usize) -> Option<usize> {
        self.shown
            .iter()
            .position(|&i| i == data)
            .map(|at| at + self.lead())
    }

    pub fn set(&mut self, data: Rows, sort: &[Sort]) {
        self.marks = Default::default();
        // Every column shows if the hidden ones are all there is.
        let mut shown: Vec<usize> = (0..data.columns.len())
            .filter(|&i| !self.hidden.contains(&data.columns[i]))
            .collect();
        if shown.is_empty() {
            shown = (0..data.columns.len()).collect();
        }
        let names: Vec<String> = shown.iter().map(|&i| data.columns[i].clone()).collect();
        self.numbered = crate::display::current().row_numbers;
        let numbers = self.numbered.then(|| {
            let digits = data.rows.len().max(1).to_string().len();
            Column::new("#", "#")
                .width(px(24. + digits as f32 * 8.))
                .text_right()
                .resizable(false)
                .movable(false)
                .selectable(false)
        });
        self.columns = numbers
            .into_iter()
            .chain(shown.iter().enumerate().map(|(position, &i)| {
                let name = &data.columns[i];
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
                let dragged = self.widths.as_ref().filter(|w| w.0 == names);
                let width = dragged
                    .and_then(|w| w.1.get(position).copied())
                    .unwrap_or(px(width));
                // Columns are keyed by position: results may repeat names.
                let column = Column::new(i.to_string(), name.clone()).width(width);
                if self.on_sort.is_none() {
                    return column;
                }
                match sort.iter().find(|s| s.column == *name).map(|s| s.direction) {
                    Some(SortDirection::Ascending) => column.ascending(),
                    Some(SortDirection::Descending) => column.descending(),
                    None => column.sortable(),
                }
            }))
            .collect();
        self.data = data;
        self.shown = shown;
        self.editor = None;
        self.marked.clear();
        self.anchor = None;
    }

    /// A click on a cell of `row`, with the keys held.
    pub fn click_row(&mut self, row: usize, toggle: bool, range: bool) {
        self.marked = marked_after(&self.marked, self.anchor, row, toggle, range);
        if !range {
            self.anchor = Some(row);
        }
    }

    /// The rows an action on `row` is for: all that are marked if it is one of them.
    pub fn rows_for(&self, row: usize) -> Vec<usize> {
        if self.marked.contains(&row) {
            self.marked.iter().copied().collect()
        } else {
            vec![row]
        }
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
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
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
        .item(item(tr("cell.load_file"), CellAction::LoadFile))
        .item(item(tr("cell.save_file"), CellAction::SaveFile))
        .item(item(
            tr("edit.set_null"),
            CellAction::Set(CellValue::Value(Value::Null)),
        ));
    for (label, value) in delegate.quick.get(column).into_iter().flatten() {
        menu = menu.item(item(label.clone(), CellAction::Set(value.clone())));
    }
    let rows = delegate.rows_for(row).len();
    let copy_on_action = on_action.clone();
    let copy_label = if rows > 1 {
        rust_i18n::t!("cell.copy_rows_n", count = rows)
            .to_string()
            .into()
    } else {
        tr("cell.copy_row")
    };
    let filter_on_action = on_action.clone();
    let menu = menu.submenu(tr("cell.filter"), window, cx, move |mut sub, _, _| {
        for quick in QuickFilter::ALL {
            let on_action = filter_on_action.clone();
            sub = sub.item(
                PopupMenuItem::new(quick.label()).on_click(move |_, window, cx| {
                    let on_action = on_action.clone();
                    window.defer(cx, move |window, cx| {
                        on_action(CellAction::Filter(quick), row, column, window, cx)
                    });
                }),
            );
        }
        sub
    });
    let menu = menu.submenu(copy_label, window, cx, move |mut sub, _, _| {
        for format in RowFormat::ALL {
            let on_action = copy_on_action.clone();
            sub = sub.item(
                PopupMenuItem::new(format.label()).on_click(move |_, window, cx| {
                    let on_action = on_action.clone();
                    window.defer(cx, move |window, cx| {
                        on_action(CellAction::CopyRows(format), row, column, window, cx)
                    });
                }),
            );
        }
        sub
    });
    let delete = if rows > 1 {
        rust_i18n::t!("edit.delete_rows", count = rows)
            .to_string()
            .into()
    } else {
        tr("edit.delete_row")
    };
    menu.separator()
        .item(item(tr("edit.duplicate_row"), CellAction::DuplicateRow))
        .item(item(delete, CellAction::DeleteRow))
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
        let (Some(on_sort), Some(column)) = (
            self.on_sort.clone(),
            self.data_column(col_ix)
                .and_then(|i| self.data.columns.get(i)),
        ) else {
            return;
        };
        let direction = match sort {
            ColumnSort::Ascending => Some(SortDirection::Ascending),
            ColumnSort::Descending => Some(SortDirection::Descending),
            ColumnSort::Default => None,
        };
        let keys = window.modifiers();
        let change = SortChange {
            column: column.clone(),
            direction,
            add: keys.secondary(cx) || keys.shift,
        };
        // The handler reloads this table, so it cannot run inside its update.
        window.defer(cx, move |window, cx| on_sort(change, window, cx));
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let name = self.columns[col_ix].name.clone();
        let key = self
            .data_column(col_ix)
            .and_then(|i| self.data.columns.get(i));
        let bold =
            crate::display::current().bold_keys && key.is_some_and(|k| self.keys.contains(k));
        let _ = cx;
        div()
            .w_full()
            .when(bold, |th| th.font_weight(gpui::FontWeight::BOLD))
            .child(name)
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if self.numbered && col_ix == 0 {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_end()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child((row_ix + 1).to_string())
                .into_any_element();
        }
        // The table counts the columns it shows; the rest of the program, those of the data.
        let Some(col_ix) = self.data_column(col_ix) else {
            return div().into_any_element();
        };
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
        let marked = self.marked.contains(&row_ix);
        let (edited, removed, added) = (
            self.marks.changed.contains(&at),
            self.marks.removed.contains(&row_ix),
            self.marks.added.contains(&row_ix),
        );
        let cell = div()
            .id(("cell", row_ix << 16 | col_ix))
            .debug_selector(move || format!("cell-{row_ix}-{col_ix}"))
            .size_full()
            .flex()
            .items_center()
            .when(marked, |cell| cell.bg(cx.theme().primary.opacity(0.15)))
            .when(added, |cell| cell.bg(cx.theme().success.opacity(0.2)))
            .when(removed, |cell| {
                cell.bg(cx.theme().danger.opacity(0.2)).line_through()
            })
            .when(edited, |cell| cell.bg(cx.theme().info.opacity(0.25)))
            .when(self.found.contains(&at), |cell| {
                let strong = self.current_match == Some(at);
                cell.bg(cx.theme().warning.opacity(if strong { 0.55 } else { 0.25 }))
            })
            .on_click(cx.listener(move |table, event: &ClickEvent, _, cx| {
                let keys = event.modifiers();
                let toggle = keys.secondary(cx);
                table.delegate_mut().click_row(row_ix, toggle, keys.shift);
                cx.notify();
            }));
        // `text-xs`, and NULL in italics and a dimmer slate, as in the Electron grid.
        let options = crate::display::current();
        let text = div().w_full().truncate();
        let text = match options.grid_font_size {
            0 => text.text_xs(),
            size => text.text_size(px(size as f32)),
        };
        let null_color = match options.null_color.as_str() {
            "red" => cx.theme().danger,
            "orange" => cx.theme().warning,
            "green" => cx.theme().success,
            "blue" => cx.theme().info,
            _ => cx.theme().muted_foreground.opacity(0.7),
        };
        let cell = cell.child(match value.and_then(display) {
            Some(value) => match crate::display::shown(&value, &options) {
                Some(changed) => text.child(SharedString::from(changed)),
                None => text.child(value),
            },
            None => text.italic().text_color(null_color).child("NULL"),
        });
        let grid = cx.weak_entity();
        cell.context_menu(move |menu, window, cx| cell_menu(&grid, at, menu, window, cx))
            .into_any_element()
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        let col_ix = self.data_column(col_ix).unwrap_or(usize::MAX);
        match self.data.rows.get(row_ix).and_then(|row| row.get(col_ix)) {
            Some(Value::Text(text)) => text.to_string(),
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use arumu_core::{Rows, Value};

    use super::{Grid, marked_after};

    fn rows(items: &[usize]) -> BTreeSet<usize> {
        items.iter().copied().collect()
    }

    #[test]
    fn sorts_by_one_column_or_several() {
        use super::{SortChange, sorted_by};
        use arumu_core::{Sort, SortDirection::*};
        let by = |column: &str, direction| Sort {
            column: column.into(),
            direction,
        };
        let change = |column: &str, direction, add| SortChange {
            column: column.into(),
            direction,
            add,
        };
        let now = [by("a", Ascending), by("b", Descending)];
        // A click alone sorts by that column only, and ends the sort when it has no order left.
        assert_eq!(
            sorted_by(&now, &change("c", Some(Ascending), false)),
            [by("c", Ascending)]
        );
        assert!(sorted_by(&now, &change("a", None, false)).is_empty());
        // With Ctrl or Shift the column joins the rest, keeping its place if it was there.
        assert_eq!(
            sorted_by(&now, &change("c", Some(Descending), true)),
            [by("a", Ascending), by("b", Descending), by("c", Descending)]
        );
        assert_eq!(
            sorted_by(&now, &change("a", Some(Descending), true)),
            [by("a", Descending), by("b", Descending)]
        );
        assert_eq!(
            sorted_by(&now, &change("a", None, true)),
            [by("b", Descending)]
        );
        assert_eq!(sorted_by(&now, &change("z", None, true)), now);
    }

    #[test]
    fn finds_text_in_the_columns_shown() {
        let mut grid = Grid::default();
        let text = |t: &str| Value::text(t);
        let data = Rows {
            columns: vec!["id".into(), "name".into(), "note".into()],
            rows: vec![
                vec![text("1"), text("Ana"), text("banana")],
                vec![text("2"), Value::Null, text("none")],
                vec![text("3"), text("ANNA"), text("x")],
            ],
            truncated: false,
        };
        grid.set(data.clone(), &[]);
        // Row by row, whatever the case, and a NULL holds nothing.
        assert_eq!(grid.find("an"), [(0, 1), (0, 2), (2, 1)]);
        assert_eq!(grid.find("ZZ"), []);
        assert_eq!(grid.find(""), []);
        // A column left out is not looked in.
        grid.hidden.insert("note".into());
        grid.set(data, &[]);
        assert_eq!(grid.find("an"), [(0, 1), (2, 1)]);
        assert_eq!(grid.shown_column(1), Some(1));
        assert_eq!(grid.shown_column(2), None);
    }

    #[test]
    fn row_numbers_shift_the_columns_of_the_table() {
        use super::Grid;
        use arumu_core::storage::Settings;
        let data = || Rows {
            columns: vec!["a".into(), "b".into()],
            rows: vec![vec![Value::text("1"), Value::text("2")]],
            truncated: false,
        };
        let mut grid = Grid::default();
        grid.set(data(), &[]);
        assert_eq!(
            (grid.lead(), grid.data_column(0), grid.shown_column(1)),
            (0, Some(0), Some(1))
        );
        crate::display::set(&Settings {
            row_numbers: true,
            ..Default::default()
        });
        let mut grid = Grid::default();
        grid.set(data(), &[]);
        assert_eq!(grid.lead(), 1);
        // The first column of the table is the numbers; the others are those of the data.
        assert_eq!(grid.data_column(0), None);
        assert_eq!(grid.data_column(2), Some(1));
        assert_eq!(grid.shown_column(0), Some(1));
        assert_eq!(grid.columns.len(), 3);
        crate::display::set(&Settings::default());
    }

    #[test]
    fn marks_rows_with_ctrl_and_shift() {
        let none = BTreeSet::new();
        // Ctrl adds a row, and the one the cursor was on comes with it.
        let first = marked_after(&none, Some(2), 5, true, false);
        assert_eq!(first, rows(&[2, 5]));
        // And takes one away again.
        assert_eq!(marked_after(&first, Some(5), 2, true, false), rows(&[5]));
        // Shift marks everything between the anchor and the row, whichever is first.
        assert_eq!(
            marked_after(&none, Some(2), 4, false, true),
            rows(&[2, 3, 4])
        );
        assert_eq!(
            marked_after(&none, Some(4), 2, false, true),
            rows(&[2, 3, 4])
        );
        // Both together keep what was marked.
        assert_eq!(
            marked_after(&rows(&[9]), Some(2), 3, true, true),
            rows(&[2, 3, 9])
        );
        // Without a key the marks are gone.
        assert!(marked_after(&first, Some(2), 7, false, false).is_empty());
        // A range with no anchor is the row alone.
        assert_eq!(marked_after(&none, None, 6, false, true), rows(&[6]));
    }
}
