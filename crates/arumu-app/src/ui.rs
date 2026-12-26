//! Pieces shared by several views.

use std::rc::Rc;

use gpui::{
    App, ClipboardItem, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::table::{DataTable, TableDelegate, TableState};
use gpui_component::{
    ActiveTheme as _, ElementExt as _, Selectable as _, Sizable as _, WindowExt as _, h_flex,
    v_flex,
};

use crate::tr;

pub fn notify_error(window: &mut Window, cx: &mut App, error: impl ToString) {
    window.push_notification(Notification::error(error.to_string()), cx);
}

/// A striped table. The component pads it with empty rows up to the height it had in
/// the previous frame, so it is drawn again whenever that height changes.
pub fn striped_table<D: TableDelegate>(
    grid: &Entity<TableState<D>>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let key = ("table-height", grid.entity_id());
    let height = window.use_keyed_state(key, cx, |_, _| Pixels::ZERO);
    let grid = grid.clone();
    div()
        .size_full()
        .child(DataTable::new(&grid).stripe(!crate::display::current().plain_rows))
        .on_prepaint(move |bounds, window, cx| {
            if *height.read(cx) != bounds.size.height {
                height.update(cx, |height, _| *height = bounds.size.height);
                let grid = grid.clone();
                window.on_next_frame(move |_, cx| grid.update(cx, |_, cx| cx.notify()));
            }
        })
}

type Action = Rc<dyn Fn(&mut Window, &mut App)>;

/// Asks before doing something; `action` runs after the dialog has closed.
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: SharedString,
    detail: Option<SharedString>,
    accept: SharedString,
    action: impl Fn(&mut Window, &mut App) + 'static,
) {
    let action: Action = Rc::new(action);
    window.open_dialog(cx, move |dialog, _, cx| {
        let action = action.clone();
        let detail = detail.clone().map(|detail| {
            div()
                .id("confirm-detail")
                .max_h(px(320.))
                .overflow_y_scroll()
                .p_2()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .font_family(cx.theme().mono_font_family.clone())
                .child(detail)
        });
        dialog.title(title.clone()).w(px(640.)).child(
            v_flex().gap_3().children(detail).child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("cancel")
                            .label(tr("edit.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        div().debug_selector(|| "accept".into()).child(
                            Button::new("accept")
                                .primary()
                                .label(accept.clone())
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    action(window, cx);
                                }),
                        ),
                    ),
            ),
        )
    });
}

/// Shows SQL in a dialog, with a button to copy it.
pub fn show_sql(window: &mut Window, cx: &mut App, title: SharedString, sql: String) {
    let sql: SharedString = if sql.trim().is_empty() {
        tr("schema.no_changes")
    } else {
        sql.into()
    };
    window.open_dialog(cx, move |dialog, _, cx| {
        let lines = sql.lines().map(|line| {
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_sm()
                .child(SharedString::from(line.to_owned()))
        });
        let copy = sql.clone();
        dialog.title(title.clone()).w(px(720.)).child(
            v_flex()
                .gap_3()
                .child(
                    v_flex()
                        .id("sql-text")
                        .max_h(px(420.))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .children(lines),
                )
                .child(
                    h_flex().justify_end().child(
                        Button::new("copy-sql").label(tr("schema.copy")).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.to_string()))
                            },
                        ),
                    ),
                ),
        )
    });
}

/// A row of buttons of which one is selected.
pub fn choices<T: 'static>(
    id: &'static str,
    labels: &[SharedString],
    selected: usize,
    cx: &mut Context<T>,
    pick: fn(&mut T, usize, &mut Window, &mut Context<T>),
) -> impl IntoElement + use<T> {
    let buttons: Vec<Button> = labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            Button::new((id, index))
                .small()
                .label(label.clone())
                .selected(index == selected)
                .on_click(cx.listener(move |this, _, window, cx| {
                    pick(this, index, window, cx);
                    cx.notify();
                }))
        })
        .collect();
    h_flex().gap_1().flex_wrap().children(buttons)
}
