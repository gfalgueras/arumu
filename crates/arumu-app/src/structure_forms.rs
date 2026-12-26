//! Dialogs that describe one change to a table.

use arumu_core::admin::{FOREIGN_KEY_RULES, ROW_FORMATS};
use arumu_core::{
    CheckConstraint, ColumnInfo, ForeignKey, IndexInfo, IndexKind, Position, SchemaChange,
    TableOptions, TypeFamily,
};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::select::{SearchableVec, Select, SelectState};
use gpui_component::{IndexPath, h_flex, v_flex};

use crate::column_type::{self, TypeParts};
use crate::default_kind::{DefaultKind, KINDS, classify, compose, has_on_update, with_on_update};
use crate::tr;
use crate::ui::choices;

pub struct Submitted(pub Vec<SchemaChange>);

pub(crate) type Choice = Entity<SelectState<SearchableVec<SharedString>>>;

pub(crate) fn input<T: 'static>(
    value: &str,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Entity<InputState> {
    let value = value.to_owned();
    cx.new(|cx| InputState::new(window, cx).default_value(value))
}

pub(crate) fn choice<T: 'static>(
    options: Vec<SharedString>,
    selected: usize,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Choice {
    let options = SearchableVec::new(options);
    cx.new(|cx| SelectState::new(options, Some(IndexPath::new(selected)), window, cx))
}

pub(crate) fn selected<T: 'static>(choice: &Choice, cx: &Context<T>) -> usize {
    choice.read(cx).selected_index(cx).map_or(0, |i| i.row)
}

pub(crate) fn field(label: &str, control: impl IntoElement) -> gpui::Div {
    v_flex()
        .gap_1()
        .child(div().text_sm().child(tr(label)))
        .child(control)
}

pub(crate) fn save_button<T: 'static>(
    cx: &mut Context<T>,
    submit: fn(&mut T, &mut Context<T>),
) -> gpui::Div {
    h_flex().justify_end().child(
        Button::new("save-change")
            .primary()
            .label(tr("tabs.save"))
            .on_click(cx.listener(move |this, _, _, cx| submit(this, cx))),
    )
}

/// Columns picked in the order they were ticked.
struct ColumnPicker {
    columns: Vec<String>,
    picked: Vec<String>,
}

impl ColumnPicker {
    fn render<T: 'static>(
        &self,
        cx: &mut Context<T>,
        picker: fn(&mut T) -> &mut ColumnPicker,
    ) -> impl IntoElement + use<T> {
        let boxes: Vec<Checkbox> = self
            .columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let position = self.picked.iter().position(|p| p == column);
                let label = match position {
                    Some(n) => format!("{column} ({})", n + 1),
                    None => column.clone(),
                };
                let column = column.clone();
                Checkbox::new(("column", index))
                    .label(label)
                    .checked(position.is_some())
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        let picked = &mut picker(this).picked;
                        picked.retain(|p| *p != column);
                        if *checked {
                            picked.push(column.clone());
                        }
                        cx.notify();
                    }))
            })
            .collect();
        h_flex()
            .id("column-picker")
            .gap_3()
            .flex_wrap()
            .max_h(px(200.))
            .overflow_y_scroll()
            .children(boxes)
    }
}

pub struct ColumnForm {
    /// The column being changed; `None` when adding one.
    original: Option<ColumnInfo>,
    others: Vec<String>,
    name: Entity<InputState>,
    /// The types of the engine, and the one picked.
    types: Vec<SharedString>,
    type_choice: Choice,
    length: Entity<InputState>,
    unsigned: bool,
    /// Whether the engine has unsigned numbers, and which of the types are numbers.
    unsigned_ok: bool,
    numeric: Vec<String>,
    /// The type as the column had it, for its spelling and what follows the length.
    parts: TypeParts,
    /// What kind of default, and what was typed for a text or an expression.
    default_kind: Choice,
    default: Entity<InputState>,
    /// Whether the column is refreshed with the time of each change, which MySQL has.
    on_update: bool,
    comment: Entity<InputState>,
    collation: Entity<InputState>,
    expression: Entity<InputState>,
    position: Choice,
    nullable: bool,
    auto_increment: bool,
    stored: bool,
}

impl EventEmitter<Submitted> for ColumnForm {}

impl ColumnForm {
    /// `index` is the column to change, or `None` to add one, which goes after `after`.
    pub fn new(
        columns: &[ColumnInfo],
        index: Option<usize>,
        after: Option<usize>,
        families: &'static [TypeFamily],
        unsigned_ok: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let original = index.and_then(|i| columns.get(i)).cloned();
        // A new column is an integer called `new_column_N`, as in the Electron editor.
        let integer = families
            .iter()
            .flat_map(|family| family.types.iter())
            .find(|t| t.starts_with("INT"))
            .copied()
            .unwrap_or("INT");
        let shown = original.clone().unwrap_or_else(|| ColumnInfo {
            name: format!("new_column_{}", columns.len() + 1),
            column_type: integer.to_lowercase(),
            nullable: true,
            ..Default::default()
        });
        let parts = column_type::split(&shown.column_type);
        let mut types: Vec<SharedString> = families
            .iter()
            .flat_map(|family| family.types.iter())
            .map(|t| SharedString::from(*t))
            .collect();
        let at = match types
            .iter()
            .position(|t| t.eq_ignore_ascii_case(&parts.base))
        {
            Some(at) => at,
            None => {
                types.push(parts.base.to_uppercase().into());
                types.len() - 1
            }
        };
        let numeric = families
            .iter()
            .filter(|family| matches!(family.name, "Integer" | "Real"))
            .flat_map(|family| family.types.iter())
            .map(|t| t.to_string())
            .collect();
        let others: Vec<String> = columns
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != index)
            .map(|(_, c)| c.name.clone())
            .collect();
        // Keep where it is (or at the end), first, or after another column.
        let mut positions = vec![tr("schema.position_keep"), tr("schema.position_first")];
        positions.extend(others.iter().map(|name| {
            SharedString::from(rust_i18n::t!("schema.position_after", column = name).to_string())
        }));
        let (expression, stored) = shown.generated.clone().unwrap_or_default();
        let default = classify(shown.default.as_deref());
        // Where a new column goes: after the one that was selected.
        let position = match (index, after) {
            (None, Some(after)) if after < others.len() => 2 + after,
            _ => 0,
        };
        ColumnForm {
            name: input(&shown.name, window, cx),
            type_choice: choice(types.clone(), at, window, cx),
            types,
            length: input(&parts.length, window, cx),
            unsigned: parts.unsigned,
            unsigned_ok,
            numeric,
            parts,
            default_kind: choice(
                KINDS.map(|k| tr(k.label())).to_vec(),
                KINDS.iter().position(|k| *k == default.0).unwrap_or(0),
                window,
                cx,
            ),
            default: input(&default.1, window, cx),
            on_update: has_on_update(&shown.extra),
            comment: input(&shown.comment, window, cx),
            collation: input(shown.collation.as_deref().unwrap_or(""), window, cx),
            expression: input(&expression, window, cx),
            position: choice(positions, position, window, cx),
            nullable: shown.nullable,
            auto_increment: shown.extra.to_ascii_lowercase().contains("auto_increment"),
            stored,
            original,
            others,
        }
    }

    /// Whether the type picked can be unsigned, and the engine has that.
    fn can_be_unsigned(&self, cx: &Context<Self>) -> bool {
        let picked = &self.types[selected(&self.type_choice, cx)];
        self.unsigned_ok && self.numeric.iter().any(|t| t.eq_ignore_ascii_case(picked))
    }

    /// Picks the kind of default, types for it and sets `ON UPDATE`, as the dialog's controls do.
    #[cfg(test)]
    pub(crate) fn set_default(
        &mut self,
        kind: DefaultKind,
        typed: &str,
        on_update: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = KINDS.iter().position(|k| *k == kind).unwrap();
        self.default_kind.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::new(at)), window, cx)
        });
        self.default.update(cx, |input, cx| {
            input.set_value(typed.to_owned(), window, cx)
        });
        self.on_update = on_update;
    }

    #[cfg(test)]
    pub(crate) fn save(&mut self, cx: &mut Context<Self>) {
        self.submit(cx)
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        // The spelling the column had, unless another type was picked.
        let picked = self.types[selected(&self.type_choice, cx)].to_string();
        let column_type = column_type::compose(
            &self.parts,
            &picked,
            &text(&self.length),
            self.unsigned && self.can_be_unsigned(cx),
        );
        let filled = |value: String| (!value.is_empty()).then_some(value);
        let mut extra = self
            .original
            .as_ref()
            .map_or(String::new(), |c| c.extra.clone());
        let had = extra.to_ascii_lowercase().contains("auto_increment");
        if self.auto_increment && !had {
            extra = format!("{extra} auto_increment").trim().to_owned();
        } else if !self.auto_increment && had {
            extra = extra.to_ascii_lowercase().replace("auto_increment", "");
        }
        let column = ColumnInfo {
            name: text(&self.name),
            column_type,
            nullable: self.nullable,
            primary_key: false,
            default: compose(
                KINDS[selected(&self.default_kind, cx)],
                self.default.read(cx).value().as_ref(),
                self.unsigned_ok,
            ),
            extra: if self.unsigned_ok {
                with_on_update(&extra, self.on_update)
            } else {
                extra
            },
            comment: self.comment.read(cx).value().to_string(),
            collation: filled(text(&self.collation)),
            generated: filled(text(&self.expression)).map(|e| (e, self.stored)),
        };
        let position = match selected(&self.position, cx) {
            0 => Position::Unchanged,
            1 => Position::First,
            n => Position::After(self.others[n - 2].clone()),
        };
        let change = match &self.original {
            Some(original) => SchemaChange::ModifyColumn {
                old: original.clone(),
                column,
                position,
            },
            None => SchemaChange::AddColumn { column, position },
        };
        cx.emit(Submitted(vec![change]));
    }
}

impl Render for ColumnForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(field("schema.name", Input::new(&self.name)).flex_1())
                    .child(field("schema.type", Select::new(&self.type_choice)).flex_1())
                    .child(field("schema.length", Input::new(&self.length)).w(px(110.)))
                    .children(self.can_be_unsigned(cx).then(|| {
                        div().pb_2().child(
                            Checkbox::new("unsigned")
                                .label("UNSIGNED")
                                .checked(self.unsigned)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.unsigned = *checked;
                                    cx.notify();
                                })),
                        )
                    })),
            )
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        Checkbox::new("nullable")
                            .label(tr("schema.nullable"))
                            .checked(self.nullable)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.nullable = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("auto-increment")
                            .label("AUTO_INCREMENT")
                            .checked(self.auto_increment)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.auto_increment = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(
                        field("schema.default_kind", Select::new(&self.default_kind)).w(px(180.)),
                    )
                    .children(
                        matches!(
                            KINDS[selected(&self.default_kind, cx)],
                            DefaultKind::Text | DefaultKind::Expression
                        )
                        .then(|| div().flex_1().child(Input::new(&self.default))),
                    )
                    .children(self.unsigned_ok.then(|| {
                        div().pb_2().child(
                            Checkbox::new("on-update")
                                .label("ON UPDATE CURRENT_TIMESTAMP")
                                .checked(self.on_update)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.on_update = *checked;
                                    cx.notify();
                                })),
                        )
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(field("schema.comment", Input::new(&self.comment)).flex_1())
                    .child(field("schema.collation", Input::new(&self.collation)).flex_1()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(field("schema.generated", Input::new(&self.expression)).flex_1())
                    .child(
                        Checkbox::new("stored")
                            .label("STORED")
                            .checked(self.stored)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.stored = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(field("schema.position", Select::new(&self.position)))
            .child(save_button(cx, Self::submit))
    }
}

const INDEX_KINDS: [(IndexKind, &str); 5] = [
    (IndexKind::Index, "INDEX"),
    (IndexKind::Unique, "UNIQUE"),
    (IndexKind::Primary, "PRIMARY"),
    (IndexKind::Fulltext, "FULLTEXT"),
    (IndexKind::Spatial, "SPATIAL"),
];

pub struct IndexForm {
    /// The index being changed; `None` when adding one.
    original: Option<IndexInfo>,
    name: Entity<InputState>,
    kind: usize,
    columns: ColumnPicker,
    /// The methods the engine offers, and the choice among them and the default.
    methods: Option<(Choice, &'static [&'static str])>,
    /// Whether a column can be indexed by its first characters only.
    prefix: bool,
    /// For each column of the table: how long a prefix, and whether from the greatest.
    details: Vec<(Entity<InputState>, bool)>,
}

impl EventEmitter<Submitted> for IndexForm {}

impl IndexForm {
    pub fn new(
        columns: Vec<String>,
        original: Option<IndexInfo>,
        (methods, prefix): (&'static [&'static str], bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = original.as_ref();
        let kind = shown.and_then(|i| INDEX_KINDS.iter().position(|k| k.0 == i.kind));
        let details = columns
            .iter()
            .map(|column| {
                let at = shown.and_then(|i| i.columns.iter().position(|c| c == column));
                let length = at
                    .and_then(|at| shown?.lengths.get(at).copied().flatten())
                    .map_or(String::new(), |n| n.to_string());
                let desc = at
                    .and_then(|at| shown?.descending.get(at).copied())
                    .unwrap_or(false);
                (input(&length, window, cx), desc)
            })
            .collect();
        let methods = (!methods.is_empty()).then(|| {
            let mut options = vec![SharedString::from("—")];
            options.extend(methods.iter().map(|m| SharedString::from(*m)));
            let at = shown
                .and_then(|i| {
                    methods
                        .iter()
                        .position(|m| m.eq_ignore_ascii_case(&i.method))
                })
                .map_or(0, |at| at + 1);
            (choice(options, at, window, cx), methods)
        });
        IndexForm {
            methods,
            prefix,
            details,
            name: input(shown.map_or("", |i| &i.name), window, cx),
            kind: kind.unwrap_or(0),
            columns: ColumnPicker {
                columns,
                picked: shown.map(|i| i.columns.clone()).unwrap_or_default(),
            },
            original,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let at = |column: &String| self.columns.columns.iter().position(|c| c == column);
        let picked = &self.columns.picked;
        let mut lengths = Vec::new();
        let mut descending = Vec::new();
        for column in picked {
            let (length, desc) = at(column).map_or((None, false), |i| {
                let (input, desc) = &self.details[i];
                (input.read(cx).value().trim().parse::<u32>().ok(), *desc)
            });
            lengths.push(if self.prefix { length } else { None });
            descending.push(desc);
        }
        let method = self
            .methods
            .as_ref()
            .map_or(String::new(), |(choice, methods)| {
                selected(choice, cx)
                    .checked_sub(1)
                    .map_or(String::new(), |i| methods[i].to_owned())
            });
        let index = IndexInfo {
            name: self.name.read(cx).value().trim().to_owned(),
            columns: picked.clone(),
            kind: INDEX_KINDS[self.kind].0,
            method,
            lengths,
            descending,
        };
        // An index cannot be altered: it is dropped and created again.
        let changes = match &self.original {
            Some(original) if original.same_as(&index) => Vec::new(),
            Some(original) => vec![
                SchemaChange::DropIndex(original.clone()),
                SchemaChange::AddIndex(index),
            ],
            None => vec![SchemaChange::AddIndex(index)],
        };
        cx.emit(Submitted(changes));
    }
}

impl Render for IndexForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let kinds = INDEX_KINDS.map(|(_, label)| SharedString::from(label));
        let kinds = choices("kind", &kinds, self.kind, cx, |this, index, _, _| {
            this.kind = index
        });
        v_flex()
            .gap_3()
            .child(field("schema.name", Input::new(&self.name)))
            .child(kinds)
            .child(field(
                "schema.columns",
                self.columns.render(cx, |this: &mut Self| &mut this.columns),
            ))
            .children(
                self.methods
                    .as_ref()
                    .map(|(method, _)| field("schema.index_method", Select::new(method))),
            )
            .children(self.render_details(cx))
            .child(save_button(cx, Self::submit))
    }
}

impl IndexForm {
    /// For each column picked, how much of it is indexed and in which order.
    fn render_details(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.columns.picked.is_empty() || (!self.prefix && self.methods.is_none()) {
            return None;
        }
        let rows = self.columns.picked.iter().filter_map(|column| {
            let index = self.columns.columns.iter().position(|c| c == column)?;
            let (length, desc) = &self.details[index];
            Some(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .w(px(140.))
                            .text_sm()
                            .child(SharedString::from(column.clone())),
                    )
                    .children(self.prefix.then(|| {
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(div().text_xs().child(tr("schema.index_length")))
                            .child(div().w(px(70.)).child(Input::new(length)))
                    }))
                    .child(
                        Checkbox::new(("index-desc", index))
                            .label(tr("schema.descending"))
                            .checked(*desc)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.details[index].1 = *checked;
                                cx.notify();
                            })),
                    ),
            )
        });
        Some(v_flex().gap_1().children(rows))
    }
}

pub struct ForeignKeyForm {
    /// The key being changed; `None` when adding one.
    original: Option<ForeignKey>,
    name: Entity<InputState>,
    columns: ColumnPicker,
    tables: Vec<SharedString>,
    table: Choice,
    referenced: Entity<InputState>,
    on_update: Choice,
    on_delete: Choice,
}

impl EventEmitter<Submitted> for ForeignKeyForm {}

impl ForeignKeyForm {
    pub fn new(
        columns: Vec<String>,
        tables: Vec<SharedString>,
        original: Option<ForeignKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The first rule leaves the engine's default.
        let mut rules = vec![SharedString::from("—")];
        rules.extend(FOREIGN_KEY_RULES.map(SharedString::from));
        let shown = original.as_ref();
        let rule = |name: Option<&String>| {
            let found = name.and_then(|n| FOREIGN_KEY_RULES.iter().position(|r| r == n));
            found.map_or(0, |i| i + 1)
        };
        let table = shown.and_then(|k| tables.iter().position(|t| **t == k.referenced_table));
        let referenced = shown.map_or("id".to_owned(), |k| k.referenced_columns.join(", "));
        ForeignKeyForm {
            name: input(shown.map_or("", |k| &k.name), window, cx),
            columns: ColumnPicker {
                columns,
                picked: shown.map(|k| k.columns.clone()).unwrap_or_default(),
            },
            table: choice(tables.clone(), table.unwrap_or(0), window, cx),
            tables,
            referenced: input(&referenced, window, cx),
            on_update: choice(rules.clone(), rule(shown.map(|k| &k.on_update)), window, cx),
            on_delete: choice(rules, rule(shown.map(|k| &k.on_delete)), window, cx),
            original,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let rule = |choice: &Choice| {
            selected(choice, cx)
                .checked_sub(1)
                .map_or(String::new(), |i| FOREIGN_KEY_RULES[i].to_owned())
        };
        let referenced = self.referenced.read(cx).value();
        let key = ForeignKey {
            name: self.name.read(cx).value().trim().to_owned(),
            columns: self.columns.picked.clone(),
            referenced_table: self
                .tables
                .get(selected(&self.table, cx))
                .map_or(String::new(), |t| t.to_string()),
            referenced_columns: referenced
                .split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_owned)
                .collect(),
            on_update: rule(&self.on_update),
            on_delete: rule(&self.on_delete),
        };
        let changes = match &self.original {
            Some(original) if *original == key => Vec::new(),
            Some(original) => vec![
                SchemaChange::DropForeignKey(original.name.clone()),
                SchemaChange::AddForeignKey(key),
            ],
            None => vec![SchemaChange::AddForeignKey(key)],
        };
        cx.emit(Submitted(changes));
    }
}

impl Render for ForeignKeyForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(field("schema.name", Input::new(&self.name)))
            .child(field(
                "schema.columns",
                self.columns.render(cx, |this: &mut Self| &mut this.columns),
            ))
            .child(field("schema.referenced_table", Select::new(&self.table)))
            .child(field(
                "schema.referenced_columns",
                Input::new(&self.referenced),
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(field("schema.on_update", Select::new(&self.on_update)).flex_1())
                    .child(field("schema.on_delete", Select::new(&self.on_delete)).flex_1()),
            )
            .child(save_button(cx, Self::submit))
    }
}

/// A condition every row of the table has to meet.
pub struct CheckForm {
    /// The check being changed; `None` when adding one.
    original: Option<CheckConstraint>,
    name: Entity<InputState>,
    expression: Entity<InputState>,
}

impl EventEmitter<Submitted> for CheckForm {}

impl CheckForm {
    pub fn new(
        original: Option<CheckConstraint>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = original.as_ref();
        CheckForm {
            name: input(shown.map_or("", |c| &c.name), window, cx),
            expression: input(shown.map_or("", |c| &c.expression), window, cx),
            original,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let check = CheckConstraint {
            name: self.name.read(cx).value().trim().to_owned(),
            expression: self.expression.read(cx).value().trim().to_owned(),
        };
        let changes = match &self.original {
            Some(original) if *original == check => Vec::new(),
            Some(original) => vec![
                SchemaChange::DropCheck(original.name.clone()),
                SchemaChange::AddCheck(check),
            ],
            None => vec![SchemaChange::AddCheck(check)],
        };
        cx.emit(Submitted(changes));
    }
}

impl Render for CheckForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(field("schema.name", Input::new(&self.name)))
            .child(field(
                "schema.check_condition",
                Input::new(&self.expression),
            ))
            .child(save_button(cx, Self::submit))
    }
}

/// The options of a table as a whole: the ones the engine has are the ones shown.
pub struct TableOptionsForm {
    original: TableOptions,
    engines: Vec<SharedString>,
    engine: Choice,
    row_format: Choice,
    collations: Vec<SharedString>,
    collation: Choice,
    comment: Entity<InputState>,
    auto_increment: Entity<InputState>,
}

impl EventEmitter<Submitted> for TableOptionsForm {}

/// `options` with `current` in it, even if the server does not list it, and where it is.
fn with_current(options: Vec<String>, current: Option<&str>) -> (Vec<SharedString>, usize) {
    let mut options: Vec<SharedString> = options.into_iter().map(SharedString::from).collect();
    let at = current.map(|c| {
        options
            .iter()
            .position(|o| o.eq_ignore_ascii_case(c))
            .unwrap_or_else(|| {
                options.insert(0, SharedString::from(c.to_owned()));
                0
            })
    });
    (options, at.unwrap_or(0))
}

impl TableOptionsForm {
    pub fn new(
        original: TableOptions,
        engines: Vec<String>,
        collations: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (engines, engine_at) = with_current(engines, original.engine.as_deref());
        let (collations, collation_at) = with_current(collations, original.collation.as_deref());
        let (formats, format_at) = with_current(
            ROW_FORMATS.map(String::from).to_vec(),
            original.row_format.as_deref(),
        );
        TableOptionsForm {
            engine: choice(engines.clone(), engine_at, window, cx),
            engines,
            row_format: choice(formats, format_at, window, cx),
            collation: choice(collations.clone(), collation_at, window, cx),
            collations,
            comment: input(original.comment.as_deref().unwrap_or(""), window, cx),
            auto_increment: input(
                &original
                    .auto_increment
                    .map_or(String::new(), |n| n.to_string()),
                window,
                cx,
            ),
            original,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let mut new = self.original.clone();
        if new.engine.is_some() {
            new.engine = self
                .engines
                .get(selected(&self.engine, cx))
                .map(|e| e.to_string());
        }
        if new.row_format.is_some() {
            new.row_format = ROW_FORMATS
                .get(selected(&self.row_format, cx))
                .map(|f| (*f).to_owned())
                .or(new.row_format);
        }
        if new.collation.is_some() {
            new.collation = self
                .collations
                .get(selected(&self.collation, cx))
                .map(|c| c.to_string());
        }
        if new.comment.is_some() {
            new.comment = Some(self.comment.read(cx).value().to_string());
        }
        if new.auto_increment.is_some() {
            // What is not a number leaves the counter as it was.
            let typed = self.auto_increment.read(cx).value();
            new.auto_increment = typed.trim().parse().ok().or(new.auto_increment);
        }
        let changes = if new == self.original {
            Vec::new()
        } else {
            vec![SchemaChange::SetOptions {
                old: self.original.clone(),
                new,
            }]
        };
        cx.emit(Submitted(changes));
    }
}

impl Render for TableOptionsForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has = &self.original;
        v_flex()
            .gap_3()
            .children(
                has.engine
                    .is_some()
                    .then(|| field("schema.option_engine", Select::new(&self.engine))),
            )
            .children(
                has.row_format
                    .is_some()
                    .then(|| field("schema.option_row_format", Select::new(&self.row_format))),
            )
            .children(
                has.collation
                    .is_some()
                    .then(|| field("schema.option_collation", Select::new(&self.collation))),
            )
            .children(
                has.comment
                    .is_some()
                    .then(|| field("schema.option_comment", Input::new(&self.comment))),
            )
            .children(has.auto_increment.is_some().then(|| {
                field(
                    "schema.option_auto_increment",
                    Input::new(&self.auto_increment),
                )
            }))
            .child(save_button(cx, Self::submit))
    }
}
