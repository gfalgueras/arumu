//! How the structure of a table is laid out, as in the Electron editor: a card with the
//! columns (a toolbar, the pending changes, and a table with a cell for every property), and
//! under it a card with tabs for indexes, foreign keys and maintenance.

use arumu_core::{ColumnInfo, IndexKind, SchemaChange};
use gpui::{
    ClipboardItem, Context, Div, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::resizable::{resizable_panel, v_resizable};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit_assets::IconName as KitIcon;

use super::StructureView;
use crate::ui::show_sql;
use crate::{column_type, look, tr};

/// Widths of the cells of the columns table, and what is left for the comment.
const NAME: f32 = 190.;
const TYPE: f32 = 120.;
const LENGTH: f32 = 80.;
const SIGNEDNESS: f32 = 100.;
const NULLABLE: f32 = 60.;
const KEY: f32 = 60.;
const DEFAULT: f32 = 130.;
const COLLATION: f32 = 130.;
const GENERATED: f32 = 190.;
const EXTRA: f32 = 120.;
const ACTIONS: f32 = 70.;
const COMMENT_MIN: f32 = 140.;

fn cell(width: f32, content: impl IntoElement) -> Div {
    div().w(px(width)).flex_none().truncate().child(content)
}

fn rest(content: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w(px(COMMENT_MIN))
        .truncate()
        .child(content)
}

/// A small label in the colour of `color`: `UNSIGNED`, `YES`, `VIRTUAL`.
fn tag(text: &'static str, color: Hsla, bordered: bool) -> Div {
    let tag = div()
        .px_1p5()
        .py_0p5()
        .rounded(px(4.))
        .bg(color.opacity(0.1))
        .text_color(color)
        .font_weight(FontWeight::SEMIBOLD)
        .text_xs()
        .child(text);
    if bordered {
        tag.border_1().border_color(color.opacity(0.2))
    } else {
        tag
    }
}

/// `CREATE` or `ALTER` with a button to copy it: the two halves of one small control.
fn pill(
    id: &'static str,
    label: &'static str,
    color: Hsla,
    open: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    copy: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    h_flex()
        .rounded(px(4.))
        .border_1()
        .border_color(color.opacity(0.2))
        .bg(color.opacity(0.05))
        .overflow_hidden()
        .child(
            div()
                .id((id, 0usize))
                .px_2()
                .py_1()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .cursor_pointer()
                .hover(move |style| style.bg(color.opacity(0.1)))
                .on_click(open)
                .child(label),
        )
        .child(div().w(px(1.)).h(px(12.)).bg(color.opacity(0.2)))
        .child(
            div()
                .id((id, 1usize))
                .p_1()
                .cursor_pointer()
                .hover(move |style| style.bg(color.opacity(0.1)))
                .on_click(copy)
                .child(Icon::new(KitIcon::Copy).size(px(14.)).text_color(color)),
        )
}

impl StructureView {
    /// The column of the database that `column` comes from, following the renames made.
    fn origin(&self, column: &ColumnInfo) -> Option<&ColumnInfo> {
        let mut name = column.name.as_str();
        for pending in self.pending.iter().rev() {
            if let SchemaChange::ModifyColumn { old, column, .. } = &pending.change
                && column.name == name
            {
                name = &old.name;
            }
        }
        self.loaded.columns.iter().find(|c| c.name == name)
    }

    /// Whether another column now comes before it than in the database. Columns added or
    /// dropped do not count, only the order of those that were there.
    fn moved(&self, column: &ColumnInfo) -> bool {
        let Some(origin) = self.origin(column) else {
            return false;
        };
        let now: Vec<&str> = self
            .structure
            .columns
            .iter()
            .filter_map(|c| self.origin(c))
            .map(|c| c.name.as_str())
            .collect();
        let then: Vec<&str> = self
            .loaded
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .filter(|name| now.contains(name))
            .collect();
        let before = |list: &[&str]| {
            list.iter()
                .position(|n| *n == origin.name)
                .and_then(|i| i.checked_sub(1))
                .map(|i| list[i].to_owned())
        };
        before(&now) != before(&then)
    }

    /// `PRI`, `UNI` or `MUL`, as the key column of MySQL says it.
    fn key_of(&self, column: &ColumnInfo) -> Option<&'static str> {
        if column.primary_key {
            return Some("PRI");
        }
        let mut found = None;
        for index in &self.structure.indexes {
            if index.columns.first() != Some(&column.name) {
                continue;
            }
            if matches!(index.kind, IndexKind::Unique | IndexKind::Primary) {
                return Some("UNI");
            }
            found = Some("MUL");
        }
        found
    }

    /// A line of a table: `px-4 py-2`, `text-sm`, and a faint rule under it.
    fn line(cells: Vec<Div>, cx: &Context<Self>) -> Div {
        h_flex()
            .w_full()
            .min_h(px(36.))
            .px_4()
            .gap_3()
            .text_sm()
            .border_b_1()
            .border_color(cx.theme().table_row_border)
            .children(cells)
    }

    /// The head of a table: `bg-slate-100`, semibold, with a stronger rule.
    fn head(cells: Vec<Div>, cx: &Context<Self>) -> Div {
        Self::line(cells, cx)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(cx.theme().table_head_foreground)
            .bg(cx.theme().table_head)
            .border_color(cx.theme().border)
    }

    fn icon_button(id: (&'static str, usize), icon: KitIcon, tooltip: SharedString) -> Button {
        Button::new(id).ghost().xsmall().icon(icon).tooltip(tooltip)
    }

    fn render_column_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let column = &self.structure.columns[index];
        let origin = self.origin(column);
        let new = origin.is_none();
        let modified = origin.is_some_and(|o| o != column) || self.moved(column);
        let selected = self.selected == Some(index);
        // Only the colours, which are copied; the theme as a whole is not.
        let theme = cx.theme();
        let (muted, link, mono) = (
            theme.muted_foreground,
            theme.link,
            theme.mono_font_family.clone(),
        );
        let (foreground, border, subtle, primary) =
            (theme.foreground, theme.border, theme.muted, theme.primary);
        let hover = theme.list_hover.opacity(0.4);

        // The parts of the type, and the same for what the database has.
        let parts = column_type::split(&column.column_type);
        let was = origin.map(|o| column_type::split(&o.column_type));
        // A cell turns amber when it is not what the database has.
        let amber = look::amber(cx);
        let differs =
            |same: &dyn Fn(&ColumnInfo, &column_type::TypeParts) -> bool| match (origin, &was) {
                (Some(origin), Some(was)) => !same(origin, was),
                _ => false,
            };
        let tint = |changed: bool, color: Hsla| if changed { amber } else { color };
        let name_changed = differs(&|o, _| o.name == column.name);
        let type_changed = differs(&|_, w| w.base == parts.base && w.tail == parts.tail);
        let length_changed = differs(&|_, w| w.length == parts.length);
        let unsigned_changed = differs(&|_, w| w.unsigned == parts.unsigned);
        let nullable_changed = differs(&|o, _| o.nullable == column.nullable);
        let default_changed = differs(&|o, _| o.default == column.default);
        let collation_changed = differs(&|o, _| o.collation == column.collation);
        let generated_changed = differs(&|o, _| o.generated == column.generated);
        let extra_changed = differs(&|o, _| o.extra == column.extra);
        let comment_changed = differs(&|o, _| o.comment == column.comment);

        let key = self.key_of(column);
        let key_icon = column.primary_key.then(|| {
            Icon::new(KitIcon::Key)
                .size(px(12.))
                .text_color(look::gold(cx))
        });
        let generated = column.generated.clone();

        let mut row = h_flex()
            .id(("column", index))
            .debug_selector(move || format!("column-{index}"))
            .w_full()
            .items_center()
            .cursor_pointer()
            .hover(|style| style.bg(hover))
            .child(Self::line(
                vec![
                    cell(
                        NAME,
                        h_flex()
                            .gap_2()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tint(name_changed, foreground))
                            .children(key_icon)
                            .child(SharedString::from(column.name.clone())),
                    ),
                    cell(
                        TYPE,
                        div()
                            .font_family(mono.clone())
                            .text_color(tint(type_changed, look::type_color(&column.column_type)))
                            .child(SharedString::from(parts.base.clone())),
                    ),
                    cell(
                        LENGTH,
                        div()
                            .font_family(mono.clone())
                            .text_color(tint(length_changed, muted))
                            .child(SharedString::from(parts.length.clone())),
                    ),
                    cell(
                        SIGNEDNESS,
                        div().flex().justify_center().children(
                            parts
                                .unsigned
                                .then(|| tag("UNSIGNED", tint(unsigned_changed, link), false)),
                        ),
                    ),
                    cell(
                        NULLABLE,
                        div().flex().justify_center().children(
                            column
                                .nullable
                                .then(|| tag("YES", tint(nullable_changed, link), false)),
                        ),
                    ),
                    cell(
                        KEY,
                        div().flex().justify_center().children(key.map(|key| {
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(border)
                                .bg(subtle)
                                .font_family(mono.clone())
                                .text_xs()
                                .child(key)
                        })),
                    ),
                    cell(
                        DEFAULT,
                        div()
                            .font_family(mono.clone())
                            .italic()
                            .text_color(tint(default_changed, muted))
                            .child(SharedString::from(
                                column.default.clone().unwrap_or_default(),
                            )),
                    ),
                    cell(
                        COLLATION,
                        div()
                            .text_color(tint(collation_changed, muted))
                            .child(SharedString::from(
                                column.collation.clone().unwrap_or_default(),
                            )),
                    ),
                    cell(
                        GENERATED,
                        h_flex()
                            .gap_2()
                            .text_color(tint(generated_changed, muted))
                            .children(generated.as_ref().map(|(_, stored)| {
                                tag(
                                    if *stored { "STORED" } else { "VIRTUAL" },
                                    look::purple(cx),
                                    true,
                                )
                            }))
                            .child(div().font_family(mono.clone()).truncate().child(
                                SharedString::from(generated.map(|(e, _)| e).unwrap_or_default()),
                            )),
                    ),
                    cell(
                        EXTRA,
                        div()
                            .font_family(mono)
                            .text_xs()
                            .text_color(tint(extra_changed, muted))
                            .child(SharedString::from(column.extra.clone())),
                    ),
                    rest(
                        div()
                            .italic()
                            .text_xs()
                            .text_color(tint(comment_changed, muted))
                            .child(SharedString::from(column.comment.clone())),
                    ),
                    cell(
                        ACTIONS,
                        h_flex()
                            .child(
                                Self::icon_button(
                                    ("edit-column", index),
                                    KitIcon::Pencil,
                                    tr("conn.edit"),
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.edit_column(Some(index), None, window, cx)
                                    },
                                )),
                            )
                            .child(self.remove_button(
                                ("drop-column", index),
                                SchemaChange::DropColumn(column.name.clone()),
                                cx,
                            )),
                    ),
                ],
                cx,
            ))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if event.click_count() >= 2 {
                        this.selected = Some(index);
                        this.edit_column(Some(index), None, window, cx);
                    } else {
                        // Clicking the column picked picks none.
                        this.selected = if this.selected == Some(index) {
                            None
                        } else {
                            Some(index)
                        };
                    }
                    cx.notify();
                }),
            );
        // A new column is green, a changed one amber, and the one picked is outlined in blue.
        if new {
            row = row
                .bg(look::emerald(cx).opacity(0.05))
                .border_l_2()
                .border_color(look::emerald(cx).opacity(0.5));
        } else if modified {
            row = row
                .bg(amber.opacity(0.05))
                .border_l_2()
                .border_color(amber.opacity(0.5));
        }
        if selected {
            row = row
                .bg(primary.opacity(0.1))
                .border_1()
                .border_color(primary.opacity(0.3));
        }
        row
    }

    fn remove_button(
        &self,
        id: (&'static str, usize),
        change: SchemaChange,
        cx: &mut Context<Self>,
    ) -> Button {
        Self::icon_button(id, KitIcon::X, tr("schema.drop")).on_click(cx.listener(
            move |this, _, window, cx| {
                cx.stop_propagation();
                this.request(std::slice::from_ref(&change), window, cx)
            },
        ))
    }

    fn render_columns_table(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let head = Self::head(
            vec![
                cell(NAME, tr("schema.name")),
                cell(TYPE, tr("schema.type")),
                cell(LENGTH, tr("schema.length")),
                cell(
                    SIGNEDNESS,
                    div().text_center().child(tr("schema.signedness")),
                ),
                cell(NULLABLE, div().text_center().child(tr("schema.nullable"))),
                cell(KEY, div().text_center().child(tr("schema.key"))),
                cell(DEFAULT, tr("schema.default")),
                cell(COLLATION, tr("schema.collation")),
                cell(GENERATED, tr("schema.expression")),
                cell(EXTRA, tr("schema.extra")),
                rest(tr("schema.comment")),
                cell(ACTIONS, ""),
            ],
            cx,
        );
        let rows: Vec<_> = (0..self.structure.columns.len())
            .map(|index| self.render_column_row(index, cx))
            .collect();
        let width = NAME
            + TYPE
            + LENGTH
            + SIGNEDNESS
            + NULLABLE
            + KEY
            + DEFAULT
            + COLLATION
            + GENERATED
            + EXTRA
            + ACTIONS
            + COMMENT_MIN
            + 12. * 12.
            + 32.;
        div()
            .id("columns-scroll")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .child(v_flex().min_w(px(width)).child(head).children(rows))
    }

    /// The card with the columns: its toolbar, the pending changes, and the table.
    fn render_columns_card(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let pending = !self.pending.is_empty();
        let count = self.structure.columns.len();
        let selected = self.selected;
        let separator = || div().w(px(1.)).h(px(16.)).mx_1().bg(theme.border);

        let toolbar = h_flex()
            .px_4()
            .py_2()
            .gap_2()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(KitIcon::Table)
                            .size(px(16.))
                            .text_color(theme.link),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("schema.columns")),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("add-column")
                            .ghost()
                            .xsmall()
                            .icon(KitIcon::Plus)
                            .label(tr("schema.add_column"))
                            .text_color(theme.link)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let after = this.selected;
                                this.edit_column(None, after, window, cx)
                            })),
                    )
                    .child(separator())
                    .child(
                        Self::icon_button(("move", 0), KitIcon::ArrowUp, tr("schema.move_up"))
                            .disabled(!self.can_move(selected, true))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(at) = this.selected {
                                    this.move_column(at, true, window, cx)
                                }
                            })),
                    )
                    .child(
                        Self::icon_button(("move", 1), KitIcon::ArrowDown, tr("schema.move_down"))
                            .disabled(!self.can_move(selected, false))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(at) = this.selected {
                                    this.move_column(at, false, window, cx)
                                }
                            })),
                    )
                    .child(separator())
                    .child(pill(
                        "create",
                        "CREATE",
                        look::emerald(cx),
                        cx.listener(|this, _, window, cx| {
                            show_sql(
                                window,
                                cx,
                                tr("schema.view_create"),
                                this.structure.create.clone(),
                            )
                        }),
                        cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                this.structure.create.clone(),
                            ))
                        }),
                    ))
                    .child(pill(
                        "alter",
                        "ALTER",
                        if pending {
                            look::amber(cx)
                        } else {
                            theme.muted_foreground
                        },
                        cx.listener(|this, _, window, cx| {
                            show_sql(window, cx, tr("schema.view_alter"), this.script())
                        }),
                        cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(this.script()))
                        }),
                    )),
            );

        let message = self
            .error
            .clone()
            .map(|error| div().px_4().py_2().text_color(theme.danger).child(error))
            .or_else(|| {
                (self.loading && count == 0).then(|| {
                    div()
                        .px_4()
                        .py_2()
                        .text_color(theme.muted_foreground)
                        .child(tr("app.loading"))
                })
            });

        v_flex()
            .size_full()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .overflow_hidden()
            .child(toolbar)
            .children(pending.then(|| self.render_pending(cx)))
            .children(message)
            .child(self.render_columns_table(cx))
    }

    /// Whether the column picked can move that way: there is one, and room, and the engine
    /// can reorder columns.
    fn can_move(&self, selected: Option<usize>, up: bool) -> bool {
        let movable = self
            .source
            .as_ref()
            .is_some_and(|s| s.driver.syntax() == arumu_core::sql::Syntax::MySql);
        let Some(at) = selected else { return false };
        movable
            && if up {
                at > 0
            } else {
                at + 1 < self.structure.columns.len()
            }
    }

    /// The blue bar with the number of changes and what can be done with them.
    fn render_pending(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let count = self.pending.len();
        h_flex()
            .px_4()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.primary.opacity(0.1))
            .child(
                Icon::new(KitIcon::CircleAlert)
                    .size(px(14.))
                    .text_color(theme.link),
            )
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.link)
                    .child(SharedString::from(
                        rust_i18n::t!("schema.pending", count = count).to_string(),
                    )),
            )
            .child(
                Button::new("undo-change")
                    .xsmall()
                    .ghost()
                    .label(tr("schema.undo"))
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            .child(
                Button::new("discard-changes")
                    .xsmall()
                    .ghost()
                    .label(tr("schema.discard"))
                    .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
            )
            .child(
                Button::new("apply-changes")
                    .xsmall()
                    .primary()
                    .label(tr("schema.save_changes"))
                    .disabled(self.applying)
                    .on_click(cx.listener(|this, _, window, cx| this.commit(window, cx))),
            )
    }

    fn render_indexes(&self, cx: &mut Context<Self>) -> Vec<Div> {
        if self.structure.indexes.is_empty() {
            return vec![self.render_empty("schema.no_indexes", cx)];
        }
        let mut rows = vec![Self::head(
            vec![
                cell(220., tr("schema.name")),
                rest(tr("schema.columns")),
                cell(120., tr("schema.type")),
                cell(ACTIONS, ""),
            ],
            cx,
        )];
        let mono = cx.theme().mono_font_family.clone();
        let link = cx.theme().link;
        for (index, item) in self.structure.indexes.iter().enumerate() {
            let kind = super::index_kind(item.kind);
            let drop = SchemaChange::DropIndex(item.clone());
            rows.push(Self::line(
                vec![
                    cell(
                        220.,
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(SharedString::from(item.name.clone())),
                    ),
                    rest(
                        div()
                            .font_family(mono.clone())
                            .text_color(link)
                            .child(SharedString::from(item.columns.join(", "))),
                    ),
                    cell(120., div().text_xs().child(kind)),
                    cell(
                        ACTIONS,
                        h_flex()
                            .child(
                                Self::icon_button(
                                    ("edit-index", index),
                                    KitIcon::Pencil,
                                    tr("conn.edit"),
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.edit_index(Some(index), window, cx)
                                    },
                                )),
                            )
                            .child(self.remove_button(("drop-index", index), drop, cx)),
                    ),
                ],
                cx,
            ));
        }
        rows
    }

    fn render_foreign_keys(&self, cx: &mut Context<Self>) -> Vec<Div> {
        if self.structure.foreign_keys.is_empty() {
            return vec![self.render_empty("schema.no_foreign_keys", cx)];
        }
        let mut rows = vec![Self::head(
            vec![
                cell(200., tr("schema.name")),
                cell(160., tr("schema.columns")),
                cell(160., tr("schema.ref_table")),
                rest(tr("schema.ref_columns")),
                cell(110., tr("schema.on_update")),
                cell(110., tr("schema.on_delete")),
                cell(ACTIONS, ""),
            ],
            cx,
        )];
        let (mono, link) = (cx.theme().mono_font_family.clone(), cx.theme().link);
        let table = look::emerald(cx);
        let muted = cx.theme().muted_foreground;
        for (index, key) in self.structure.foreign_keys.iter().enumerate() {
            let drop = SchemaChange::DropForeignKey(key.name.clone());
            let rule = |text: &str| {
                div()
                    .font_family(mono.clone())
                    .text_size(px(10.))
                    .text_color(muted)
                    .child(SharedString::from(text.to_owned()))
            };
            rows.push(Self::line(
                vec![
                    cell(
                        200.,
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(SharedString::from(key.name.clone())),
                    ),
                    cell(
                        160.,
                        div()
                            .font_family(mono.clone())
                            .text_color(link)
                            .child(SharedString::from(key.columns.join(", "))),
                    ),
                    cell(
                        160.,
                        div()
                            .text_color(table)
                            .child(SharedString::from(key.referenced_table.clone())),
                    ),
                    rest(
                        div()
                            .font_family(mono.clone())
                            .text_color(link)
                            .child(SharedString::from(key.referenced_columns.join(", "))),
                    ),
                    cell(110., rule(&key.on_update)),
                    cell(110., rule(&key.on_delete)),
                    cell(
                        ACTIONS,
                        h_flex()
                            .child(
                                Self::icon_button(
                                    ("edit-key", index),
                                    KitIcon::Pencil,
                                    tr("conn.edit"),
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.edit_foreign_key(Some(index), window, cx)
                                    },
                                )),
                            )
                            .child(self.remove_button(("drop-key", index), drop, cx)),
                    ),
                ],
                cx,
            ));
        }
        rows
    }

    fn render_checks(&self, cx: &mut Context<Self>) -> Vec<Div> {
        if self.structure.checks.is_empty() {
            return vec![self.render_empty("schema.no_checks", cx)];
        }
        let mut rows = vec![Self::head(
            vec![
                cell(200., tr("schema.name")),
                rest(tr("schema.check_condition")),
                cell(ACTIONS, ""),
            ],
            cx,
        )];
        let (mono, link) = (cx.theme().mono_font_family.clone(), cx.theme().link);
        for (index, check) in self.structure.checks.iter().enumerate() {
            let drop = SchemaChange::DropCheck(check.name.clone());
            rows.push(Self::line(
                vec![
                    cell(
                        200.,
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(SharedString::from(check.name.clone())),
                    ),
                    rest(
                        div()
                            .font_family(mono.clone())
                            .text_color(link)
                            .child(SharedString::from(check.expression.clone())),
                    ),
                    cell(
                        ACTIONS,
                        h_flex()
                            .child(
                                Self::icon_button(
                                    ("edit-check", index),
                                    KitIcon::Pencil,
                                    tr("conn.edit"),
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.edit_check(Some(index), window, cx)
                                    },
                                )),
                            )
                            .child(self.remove_button(("drop-check", index), drop, cx)),
                    ),
                ],
                cx,
            ));
        }
        rows
    }

    fn render_partitions(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut rows = vec![Self::head(
            vec![
                cell(180., tr("schema.name")),
                cell(90., tr("schema.partition_method")),
                cell(160., tr("schema.partition_expression")),
                rest(tr("schema.partition_bounds")),
                cell(90., tr("schema.partition_rows")),
                cell(90., tr("schema.partition_size")),
            ],
            cx,
        )];
        let (mono, link) = (cx.theme().mono_font_family.clone(), cx.theme().link);
        for part in &self.structure.partitions {
            rows.push(Self::line(
                vec![
                    cell(
                        180.,
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(SharedString::from(part.name.clone())),
                    ),
                    cell(90., SharedString::from(part.method.clone())),
                    cell(
                        160.,
                        div()
                            .font_family(mono.clone())
                            .child(SharedString::from(part.expression.clone())),
                    ),
                    rest(
                        div()
                            .font_family(mono.clone())
                            .text_color(link)
                            .child(SharedString::from(part.bounds.clone())),
                    ),
                    cell(
                        90.,
                        SharedString::from(part.rows.map(|n| n.to_string()).unwrap_or_default()),
                    ),
                    cell(
                        90.,
                        SharedString::from(
                            part.size_bytes
                                .map(crate::sidebar::readable_size)
                                .unwrap_or_default(),
                        ),
                    ),
                ],
                cx,
            ));
        }
        rows
    }

    fn render_empty(&self, key: &str, cx: &Context<Self>) -> Div {
        div()
            .p_4()
            .italic()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(tr(key))
    }

    /// One card for every operation the engine has, and what the server said to the last.
    fn render_maintenance(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(source) = &self.source else {
            return Vec::new();
        };
        let theme = cx.theme().clone();
        let cards: Vec<Div> = source
            .driver
            .maintenance_operations()
            .iter()
            .enumerate()
            .map(|(index, &operation)| {
                let describe = match operation {
                    "ANALYZE" => tr("maintenance.analyze"),
                    "OPTIMIZE" => tr("maintenance.optimize"),
                    "CHECK" => tr("maintenance.check"),
                    "REPAIR" => tr("maintenance.repair"),
                    "VACUUM" => tr("maintenance.vacuum"),
                    _ => tr("maintenance.reindex"),
                };
                h_flex()
                    .gap_3()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .flex_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(operation),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(describe),
                            ),
                    )
                    .child(
                        Button::new(("maintain", index))
                            .small()
                            .label(tr("maintenance.run"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.maintain(operation, window, cx)
                            })),
                    )
            })
            .collect();
        let mut rows = vec![h_flex().p_3().gap_3().flex_wrap().children(cards)];
        if let Some((operation, lines)) = &self.maintenance {
            rows.push(
                v_flex()
                    .mx_3()
                    .mb_3()
                    .p_3()
                    .gap_1()
                    .rounded(px(8.))
                    .bg(theme.muted)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(SharedString::from(format!(
                                "{} · {operation}",
                                tr("maintenance.result")
                            ))),
                    )
                    .children(lines.iter().map(|line| {
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .child(SharedString::from(line.clone()))
                    })),
            );
        }
        rows
    }

    /// What the table has set as a whole, a line to each option the engine has.
    fn render_options(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(options) = &self.structure.options else {
            return Vec::new();
        };
        let none = SharedString::from("—");
        let shown = |value: Option<String>| match value.filter(|v| !v.is_empty()) {
            Some(value) => SharedString::from(value),
            None => none.clone(),
        };
        let entries = [
            ("schema.option_engine", options.engine.clone()),
            ("schema.option_row_format", options.row_format.clone()),
            ("schema.option_collation", options.collation.clone()),
            ("schema.option_comment", options.comment.clone()),
            (
                "schema.option_auto_increment",
                options.auto_increment.map(|n| n.to_string()),
            ),
        ];
        let muted = cx.theme().muted_foreground;
        entries
            .into_iter()
            .filter(|(_, value)| value.is_some())
            .map(|(label, value)| {
                Self::line(
                    vec![
                        cell(220., div().text_color(muted).child(tr(label))),
                        rest(div().child(shown(value))),
                    ],
                    cx,
                )
            })
            .collect()
    }

    /// The card under the columns: tabs for indexes, foreign keys, maintenance and options.
    fn render_tabs_card(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut tabs = vec![
            ("schema.indexes", self.structure.indexes.len()),
            ("schema.foreign_keys", self.structure.foreign_keys.len()),
        ];
        // Checks can be changed on some engines only.
        if self
            .source
            .as_ref()
            .is_some_and(|s| s.driver.supports_checks())
        {
            tabs.push(("schema.checks", self.structure.checks.len()));
        }
        if !self.structure.partitions.is_empty() {
            tabs.push(("schema.partitions", self.structure.partitions.len()));
        }
        tabs.push(("schema.maintenance", 0));
        // Where the engine has options to set, they have a tab of their own.
        if self.structure.options.is_some() {
            tabs.push(("schema.options", 0));
        }
        let section = self.section.min(tabs.len() - 1);
        let add = match tabs[section].0 {
            "schema.indexes" => Some(
                Button::new("add-index")
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::Plus)
                    .label(tr("schema.add_index"))
                    .text_color(theme.link)
                    .on_click(cx.listener(|this, _, window, cx| this.edit_index(None, window, cx))),
            ),
            "schema.foreign_keys" => Some(
                Button::new("add-key")
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::Plus)
                    .label(tr("schema.add_foreign_key"))
                    .text_color(theme.link)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.edit_foreign_key(None, window, cx)),
                    ),
            ),
            "schema.checks" => Some(
                Button::new("add-check")
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::Plus)
                    .label(tr("schema.add_check"))
                    .text_color(theme.link)
                    .on_click(cx.listener(|this, _, window, cx| this.edit_check(None, window, cx))),
            ),
            "schema.options" => Some(
                Button::new("edit-options")
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::Pencil)
                    .label(tr("schema.edit_options"))
                    .text_color(theme.link)
                    .on_click(cx.listener(|this, _, window, cx| this.edit_options(window, cx))),
            ),
            _ => None,
        };
        let rows = match tabs[section].0 {
            "schema.indexes" => self.render_indexes(cx),
            "schema.foreign_keys" => self.render_foreign_keys(cx),
            "schema.checks" => self.render_checks(cx),
            "schema.partitions" => self.render_partitions(cx),
            "schema.maintenance" => self.render_maintenance(cx),
            _ => self.render_options(cx),
        };
        let bar = TabBar::new("structure-tabs")
            .underline()
            .selected_index(section)
            .children(tabs.iter().enumerate().map(|(index, (label, count))| {
                let text = if *count > 0 {
                    format!("{} ({count})", tr(label))
                } else {
                    tr(label).to_string()
                };
                Tab::new()
                    .px_3()
                    .label(text)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = index;
                        cx.notify();
                    }))
            }))
            .suffix(h_flex().px_2().children(add));
        v_flex()
            .size_full()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .overflow_hidden()
            .child(bar)
            .child(
                div()
                    .id("structure-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .child(v_flex().min_w(px(900.)).children(rows)),
            )
    }
}

impl Render for StructureView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(source) = &self.source else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child(tr("app.pick_table"));
        };
        let _ = source;
        let top = self.render_columns_card(cx);
        let bottom = self.render_tabs_card(cx);
        v_flex().size_full().p_3().child(
            v_resizable("structure-split")
                .with_state(&self.split)
                .child(resizable_panel().size(px(340.)).child(top))
                .child(resizable_panel().child(bottom)),
        )
    }
}

#[cfg(test)]
mod tests {
    use arumu_core::{ColumnInfo, IndexInfo, IndexKind, Position, SchemaChange};
    use gpui::{AppContext as _, TestAppContext};

    use super::StructureView;
    use crate::structure_view::Pending;

    fn column(name: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            column_type: "int".into(),
            ..Default::default()
        }
    }

    fn pending(change: SchemaChange) -> Pending {
        Pending {
            change,
            statements: Vec::new(),
        }
    }

    #[gpui::test]
    fn knows_which_columns_changed(cx: &mut TestAppContext) {
        let view = cx.new(StructureView::new);
        view.update(cx, |view, cx| {
            let mut id = column("id");
            id.primary_key = true;
            view.loaded.columns = vec![id, column("name"), column("note")];
            view.loaded.indexes = vec![IndexInfo {
                name: "by_note".into(),
                columns: vec!["note".into()],
                kind: IndexKind::Index,
                ..Default::default()
            }];
            // Rename `name`, add a column after `id`, and move `note` to the front.
            view.pending.push(pending(SchemaChange::ModifyColumn {
                old: column("name"),
                column: column("title"),
                position: Position::Unchanged,
            }));
            view.pending.push(pending(SchemaChange::AddColumn {
                column: column("added"),
                position: Position::After("id".into()),
            }));
            view.pending.push(pending(SchemaChange::ModifyColumn {
                old: column("note"),
                column: column("note"),
                position: Position::First,
            }));
            view.replay(cx);

            let names: Vec<&str> = view
                .structure
                .columns
                .iter()
                .map(|c| c.name.as_str())
                .collect();
            assert_eq!(names, ["note", "id", "added", "title"]);
            let by_name = |name: &str| {
                view.structure
                    .columns
                    .iter()
                    .find(|c| c.name == name)
                    .unwrap()
            };

            // A renamed column is still the one of the database, a new one is not.
            assert_eq!(
                view.origin(by_name("title")).map(|c| c.name.as_str()),
                Some("name")
            );
            assert!(view.origin(by_name("added")).is_none());
            // Only the columns that were there can have moved, and a rename is no move.
            assert!(view.moved(by_name("note")));
            assert!(!view.moved(by_name("title")));
            assert!(!view.moved(by_name("added")));
            // The key as MySQL reports it.
            assert_eq!(view.key_of(by_name("id")), Some("PRI"));
            assert_eq!(view.key_of(by_name("note")), Some("MUL"));
            assert_eq!(view.key_of(by_name("title")), None);
            // Selecting a column that is gone selects none.
            view.selected = Some(9);
            view.replay(cx);
            assert_eq!(view.selected, None);
        });
    }
}
