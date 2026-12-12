//! Dialogs that describe one change to a table.

use arumu_core::admin::FOREIGN_KEY_RULES;
use arumu_core::{ColumnInfo, ForeignKey, IndexInfo, IndexKind, Position, SchemaChange};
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

use crate::tr;
use crate::ui::choices;

pub struct Submitted(pub Vec<SchemaChange>);

type Choice = Entity<SelectState<SearchableVec<SharedString>>>;

fn input<T: 'static>(value: &str, window: &mut Window, cx: &mut Context<T>) -> Entity<InputState> {
    let value = value.to_owned();
    cx.new(|cx| InputState::new(window, cx).default_value(value))
}

fn choice<T: 'static>(
    options: Vec<SharedString>,
    selected: usize,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Choice {
    let options = SearchableVec::new(options);
    cx.new(|cx| SelectState::new(options, Some(IndexPath::new(selected)), window, cx))
}

fn selected<T: 'static>(choice: &Choice, cx: &Context<T>) -> usize {
    choice.read(cx).selected_index(cx).map_or(0, |i| i.row)
}

fn field(label: &str, control: impl IntoElement) -> gpui::Div {
    v_flex()
        .gap_1()
        .child(div().text_sm().child(tr(label)))
        .child(control)
}

fn save_button<T: 'static>(cx: &mut Context<T>, submit: fn(&mut T, &mut Context<T>)) -> gpui::Div {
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
    column_type: Entity<InputState>,
    default: Entity<InputState>,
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
    pub fn new(
        columns: &[ColumnInfo],
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let original = index.and_then(|i| columns.get(i)).cloned();
        let shown = original.clone().unwrap_or_else(|| ColumnInfo {
            column_type: "varchar(255)".into(),
            nullable: true,
            ..Default::default()
        });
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
        ColumnForm {
            name: input(&shown.name, window, cx),
            column_type: input(&shown.column_type, window, cx),
            default: input(shown.default.as_deref().unwrap_or(""), window, cx),
            comment: input(&shown.comment, window, cx),
            collation: input(shown.collation.as_deref().unwrap_or(""), window, cx),
            expression: input(&expression, window, cx),
            position: choice(positions, 0, window, cx),
            nullable: shown.nullable,
            auto_increment: shown.extra.to_ascii_lowercase().contains("auto_increment"),
            stored,
            original,
            others,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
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
            column_type: text(&self.column_type),
            nullable: self.nullable,
            primary_key: false,
            default: filled(text(&self.default)),
            extra,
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
                    .child(field("schema.name", Input::new(&self.name)).flex_1())
                    .child(field("schema.type", Input::new(&self.column_type)).flex_1()),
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
            .child(field(
                "schema.default_expression",
                Input::new(&self.default),
            ))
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
}

impl EventEmitter<Submitted> for IndexForm {}

impl IndexForm {
    pub fn new(
        columns: Vec<String>,
        original: Option<IndexInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = original.as_ref();
        let kind = shown.and_then(|i| INDEX_KINDS.iter().position(|k| k.0 == i.kind));
        IndexForm {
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
        let index = IndexInfo {
            name: self.name.read(cx).value().trim().to_owned(),
            columns: self.columns.picked.clone(),
            kind: INDEX_KINDS[self.kind].0,
        };
        // An index cannot be altered: it is dropped and created again.
        let changes = match &self.original {
            Some(original) if *original == index => Vec::new(),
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
            .child(save_button(cx, Self::submit))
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
