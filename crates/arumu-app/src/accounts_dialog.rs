//! The accounts of a server and the privileges each one holds.

use std::collections::BTreeSet;

use arumu_core::accounts::privilege_changes;
use arumu_core::{Account, AccountChange, Connection};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::select::{SearchableVec, Select, SelectEvent};
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};

use crate::structure_forms::{Choice, choice, field, selected};
use crate::ui::{confirm, notify_error};
use crate::{backend, tr};

pub struct AccountManager {
    driver: Connection,
    accounts: Vec<Account>,
    selected: Option<usize>,
    /// Where privileges are held: the server (or the role), then each database.
    scopes: Vec<String>,
    scope: Choice,
    /// What the account holds at the scope, and what the boxes now say.
    held: Vec<String>,
    pub(crate) picked: BTreeSet<String>,
    name: Entity<InputState>,
    host: Entity<InputState>,
    password: Entity<InputState>,
    new_password: Entity<InputState>,
    /// Bumped on every read, so that a late answer is dropped.
    generation: u64,
    pub(crate) loading: bool,
    _subscription: Subscription,
}

impl AccountManager {
    pub fn new(
        driver: Connection,
        databases: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut scopes = vec![String::new()];
        scopes.extend(databases);
        let labels: Vec<SharedString> = scopes
            .iter()
            .map(|scope| {
                if scope.is_empty() {
                    tr(if driver.syntax() == arumu_core::sql::Syntax::MySql {
                        "accounts.server"
                    } else {
                        "accounts.role"
                    })
                } else {
                    scope.clone().into()
                }
            })
            .collect();
        let scope = choice(labels, 0, window, cx);
        let subscription = cx.subscribe_in(
            &scope,
            window,
            |this, _, _: &SelectEvent<SearchableVec<SharedString>>, window, cx| {
                this.read_privileges(window, cx)
            },
        );
        let text =
            |placeholder: &str, masked: bool, window: &mut Window, cx: &mut Context<Self>| {
                let placeholder = tr(placeholder);
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(masked)
                        .placeholder(placeholder)
                })
            };
        let mut manager = AccountManager {
            accounts: Vec::new(),
            selected: None,
            scopes,
            scope,
            held: Vec::new(),
            picked: BTreeSet::new(),
            name: text("accounts.name", false, window, cx),
            host: text("accounts.host", false, window, cx),
            password: text("accounts.password", true, window, cx),
            new_password: text("accounts.new_password", true, window, cx),
            generation: 0,
            loading: false,
            driver,
            _subscription: subscription,
        };
        manager.read_accounts(window, cx);
        manager
    }

    fn has_hosts(&self) -> bool {
        self.driver.syntax() == arumu_core::sql::Syntax::MySql
    }

    #[cfg(test)]
    pub(crate) fn accounts(&self) -> &[Account] {
        &self.accounts
    }

    #[cfg(test)]
    pub(crate) fn held(&self) -> &[String] {
        &self.held
    }

    fn scope_name(&self, cx: &Context<Self>) -> String {
        self.scopes
            .get(selected(&self.scope, cx))
            .cloned()
            .unwrap_or_default()
    }

    /// Reads the accounts again, keeping the one picked if it is still there.
    pub(crate) fn read_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keep = self.selected_account();
        let driver = self.driver.clone();
        self.loading = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let accounts = backend::run(async move { driver.accounts().await }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match accounts {
                    Ok(accounts) => {
                        this.selected = keep.and_then(|k| accounts.iter().position(|a| *a == k));
                        this.accounts = accounts;
                    }
                    Err(error) => notify_error(window, cx, error),
                }
                this.read_privileges(window, cx);
            });
        })
        .detach();
    }

    fn selected_account(&self) -> Option<Account> {
        self.accounts.get(self.selected?).cloned()
    }

    pub(crate) fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(index);
        self.read_privileges(window, cx);
    }

    /// What the account picked holds at the scope picked.
    fn read_privileges(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.held.clear();
        self.picked.clear();
        cx.notify();
        let Some(account) = self.selected_account() else {
            return;
        };
        let (driver, scope) = (self.driver.clone(), self.scope_name(cx));
        cx.spawn_in(window, async move |this, cx| {
            let held = backend::run(async move { driver.privileges(&account, &scope).await }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                match held {
                    Ok(held) => {
                        this.picked = held.iter().cloned().collect();
                        this.held = held;
                    }
                    Err(error) => notify_error(window, cx, error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle(&mut self, privilege: &str, on: bool, cx: &mut Context<Self>) {
        if on {
            self.picked.insert(privilege.to_owned());
        } else {
            self.picked.remove(privilege);
        }
        cx.notify();
    }

    /// Shows the statements for `changes` and runs them once accepted.
    fn request(
        &mut self,
        changes: Vec<AccountChange>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut statements = Vec::new();
        for change in &changes {
            match self.driver.account_change_sql(change) {
                Ok(sql) => statements.extend(sql),
                Err(error) => return notify_error(window, cx, error),
            }
        }
        if statements.is_empty() {
            return;
        }
        let preview: SharedString = statements
            .iter()
            .map(|s| format!("{s};\n"))
            .collect::<String>()
            .into();
        let view = cx.weak_entity();
        confirm(
            window,
            cx,
            tr("edit.confirm"),
            Some(preview),
            tr("edit.run"),
            move |window, cx| {
                let changes = changes.clone();
                let _ = view.update(cx, |this, cx| this.apply(changes, window, cx));
            },
        );
    }

    /// Runs the statements of `changes`, then reads what the server has.
    pub(crate) fn apply(
        &mut self,
        changes: Vec<AccountChange>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let driver = self.driver.clone();
        self.loading = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run({
                let driver = driver.clone();
                async move {
                    for change in &changes {
                        let statements = driver.account_change_sql(change)?;
                        for run in driver
                            .execute(None, &statements, &Default::default())
                            .await?
                        {
                            run.outcome?;
                        }
                    }
                    Ok(())
                }
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok(()) => {
                        this.password
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.new_password
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Err(error) => notify_error(window, cx, error),
                }
                this.read_accounts(window, cx);
            });
        })
        .detach();
    }

    pub(crate) fn save_privileges(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(account) = self.selected_account() else {
            return;
        };
        let wanted: Vec<String> = self.picked.iter().cloned().collect();
        let changes = privilege_changes(&account, &self.scope_name(cx), &self.held, &wanted);
        self.request(changes, window, cx);
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let account = Account {
            name: self.name.read(cx).value().trim().to_owned(),
            host: self.host.read(cx).value().trim().to_owned(),
        };
        let password = self.password.read(cx).value().to_string();
        self.request(
            vec![AccountChange::Create { account, password }],
            window,
            cx,
        );
    }

    fn set_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(account) = self.selected_account() else {
            return;
        };
        let password = self.new_password.read(cx).value().to_string();
        self.request(
            vec![AccountChange::Password { account, password }],
            window,
            cx,
        );
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(account) = self.selected_account() {
            self.request(vec![AccountChange::Drop(account)], window, cx);
        }
    }
}

impl Render for AccountManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let rows = self.accounts.iter().enumerate().map(|(index, account)| {
            let on = self.selected == Some(index);
            div()
                .id(("account", index))
                .px_2()
                .py_1()
                .text_sm()
                .cursor_pointer()
                .when(on, |row| row.bg(theme.primary.opacity(0.15)))
                .child(SharedString::from(account.label()))
                .on_click(cx.listener(move |this, _, window, cx| this.select(index, window, cx)))
        });
        let scope = self.scope_name(cx);
        let boxes = self
            .driver
            .privilege_names(&scope)
            .iter()
            .enumerate()
            .map(|(index, name)| {
                Checkbox::new(("privilege", index))
                    .label(SharedString::from(*name))
                    .checked(self.picked.contains(*name))
                    .disabled(self.selected.is_none())
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.toggle(name, *checked, cx)
                    }))
            });
        let chosen = self.selected.is_some();
        let list = v_flex()
            .id("accounts")
            .w(px(220.))
            .h(px(380.))
            .overflow_y_scroll()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .children(rows);
        let details = v_flex()
            .gap_3()
            .flex_1()
            .child(field("accounts.where", Select::new(&self.scope)))
            .child(
                h_flex()
                    .id("privileges")
                    .gap_3()
                    .flex_wrap()
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .children(boxes),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("accounts-save")
                        .primary()
                        .label(tr("accounts.save"))
                        .disabled(!chosen || self.loading)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.save_privileges(window, cx)),
                        ),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.new_password)))
                    .child(
                        Button::new("accounts-set-password")
                            .label(tr("accounts.set_password"))
                            .disabled(!chosen || self.loading)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.set_password(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("accounts-delete")
                            .danger()
                            .label(tr("accounts.delete"))
                            .disabled(!chosen || self.loading)
                            .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
                    ),
            );
        v_flex()
            .gap_3()
            .child(h_flex().gap_3().items_start().child(list).child(details))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.name)))
                    .children(
                        self.has_hosts()
                            .then(|| div().w(px(120.)).child(Input::new(&self.host))),
                    )
                    .child(div().flex_1().child(Input::new(&self.password)))
                    .child(
                        Button::new("accounts-create")
                            .label(tr("accounts.create"))
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                    ),
            )
    }
}
