//! Conditions on a table's columns, built without writing SQL.

use arumu_core::Connection;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_component::{IndexPath, Sizable as _, h_flex};

use gpui_kit_assets::IconName as KitIcon;

use crate::tr;

const OPERATORS: [&str; 10] = [
    "=",
    "!=",
    ">",
    ">=",
    "<",
    "<=",
    "LIKE",
    "NOT LIKE",
    "IS NULL",
    "IS NOT NULL",
];

type Operator = Entity<SelectState<SearchableVec<SharedString>>>;

struct Condition {
    id: usize,
    column: String,
    operator: Operator,
    value: Entity<InputState>,
    /// Joined to the previous condition with `OR` rather than `AND`.
    or: bool,
    _subscriptions: [Subscription; 2],
}

/// The conditions have changed and should be applied.
pub struct Changed;

#[derive(Default)]
pub struct FilterBar {
    pub columns: Vec<String>,
    conditions: Vec<Condition>,
    next_id: usize,
}

impl EventEmitter<Changed> for FilterBar {}

impl FilterBar {
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.columns.clear();
        self.conditions.clear();
        cx.notify();
    }

    fn operator(condition: &Condition, cx: &gpui::App) -> &'static str {
        let selected = condition.operator.read(cx).selected_index(cx);
        OPERATORS[selected.map_or(0, |i| i.row)]
    }

    /// The `WHERE` text for the table box. Conditions still lacking a value are
    /// left out.
    pub fn condition(&self, driver: &Connection, cx: &gpui::App) -> String {
        let mut sql = String::new();
        for condition in &self.conditions {
            let operator = Self::operator(condition, cx);
            let value = condition.value.read(cx).value();
            let unary = operator.starts_with("IS");
            if !unary && value.is_empty() {
                continue;
            }
            sql.push_str(match (sql.is_empty(), condition.or) {
                (true, _) => "WHERE ",
                (false, true) => " OR ",
                (false, false) => " AND ",
            });
            sql.push_str(&driver.escape_identifier(&condition.column));
            sql.push(' ');
            sql.push_str(operator);
            if !unary {
                sql.push(' ');
                sql.push_str(&driver.escape_literal(&value));
            }
        }
        sql
    }

    pub(crate) fn add(&mut self, column: String, window: &mut Window, cx: &mut Context<Self>) {
        let options: Vec<SharedString> = OPERATORS.iter().map(|&o| o.into()).collect();
        let options = SearchableVec::new(options);
        let operator = cx.new(|cx| SelectState::new(options, Some(IndexPath::new(0)), window, cx));
        let value = cx.new(|cx| InputState::new(window, cx).placeholder(tr("filter.value")));
        let subscriptions = [
            cx.subscribe(
                &operator,
                |_, _, _: &SelectEvent<SearchableVec<SharedString>>, cx| {
                    cx.emit(Changed);
                    cx.notify();
                },
            ),
            cx.subscribe(&value, |_, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    cx.emit(Changed);
                }
            }),
        ];
        value.update(cx, |value, cx| value.focus(window, cx));
        self.next_id += 1;
        self.conditions.push(Condition {
            id: self.next_id,
            column,
            operator,
            value,
            or: false,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn type_into(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.conditions.last().expect("a condition").value.clone();
        value.update(cx, |value, cx| value.set_value(text.to_owned(), window, cx));
        cx.emit(Changed);
    }

    fn remove(&mut self, id: usize, cx: &mut Context<Self>) {
        self.conditions.retain(|c| c.id != id);
        cx.emit(Changed);
        cx.notify();
    }

    fn toggle_or(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(condition) = self.conditions.iter_mut().find(|c| c.id == id) {
            condition.or = !condition.or;
            cx.emit(Changed);
            cx.notify();
        }
    }
}

impl Render for FilterBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let columns = self.columns.clone();
        let add = Button::new("add-filter")
            .small()
            .label(tr("filter.add"))
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(px(320.));
                columns.iter().fold(menu, |menu, column| {
                    let (view, column) = (view.clone(), column.clone());
                    let item = PopupMenuItem::new(column.clone()).on_click(move |_, window, cx| {
                        let (view, column) = (view.clone(), column.clone());
                        // Once the menu has gone, so that the input keeps the focus.
                        window.defer(cx, move |window, cx| {
                            view.update(cx, |this, cx| this.add(column, window, cx));
                        });
                    });
                    menu.item(item)
                })
            });
        let conditions = self.conditions.iter().enumerate().map(|(i, condition)| {
            let id = condition.id;
            let unary = Self::operator(condition, cx).starts_with("IS");
            h_flex()
                .gap_1()
                .children((i > 0).then(|| {
                    Button::new(("conjunction", id))
                        .small()
                        .label(if condition.or { "OR" } else { "AND" })
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_or(id, cx)))
                }))
                .child(div().text_sm().child(condition.column.clone()))
                .child(
                    div()
                        .w(px(130.))
                        .child(Select::new(&condition.operator).small()),
                )
                .children((!unary).then(|| {
                    div()
                        .w(px(150.))
                        .child(Input::new(&condition.value).small())
                }))
                .child(
                    Button::new(("remove-filter", id))
                        .ghost()
                        .small()
                        .icon(KitIcon::X)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove(id, cx))),
                )
        });
        h_flex().gap_3().flex_wrap().child(add).children(conditions)
    }
}
