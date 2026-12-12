//! The add/edit connection dialog.

use arumu_core::storage::{SavedConfig, SavedConnection};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::tr;

pub struct Submitted {
    pub connection: SavedConnection,
    /// Empty when the user did not type one.
    pub password: String,
}

pub struct ConnectionForm {
    /// The connection being edited, under the name it was saved with.
    pub original: Option<SavedConnection>,
    name: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    hidden: Entity<InputState>,
    pub message: Option<SharedString>,
}

impl EventEmitter<Submitted> for ConnectionForm {}

impl ConnectionForm {
    pub fn new(
        original: Option<SavedConnection>,
        message: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = original
            .as_ref()
            .map(|c| c.config.clone())
            .unwrap_or(SavedConfig {
                host: "127.0.0.1".into(),
                port: 3306,
                user: "root".into(),
                ..Default::default()
            });
        let mut input = |value: String, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let name = input(
            original
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_default(),
            cx,
        );
        let host = input(config.host, cx);
        let port = input(config.port.to_string(), cx);
        let user = input(config.user, cx);
        let hidden = input(config.default_filter.unwrap_or_default(), cx);
        let placeholder = if original.is_some() {
            tr("conn.password_keep")
        } else {
            SharedString::default()
        };
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
        });
        ConnectionForm {
            original,
            name,
            host,
            port,
            user,
            password,
            hidden,
            message,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let (name, host, user) = (text(&self.name), text(&self.host), text(&self.user));
        let port = text(&self.port).parse::<u16>().ok().filter(|&p| p > 0);
        let Some(port) = port.filter(|_| !name.is_empty() && !host.is_empty() && !user.is_empty())
        else {
            self.message = Some(tr("conn.invalid"));
            cx.notify();
            return;
        };
        let password = self.password.read(cx).value().to_string();
        let hidden = text(&self.hidden);

        let mut connection = self.original.clone().unwrap_or_else(|| SavedConnection {
            name: String::new(),
            engine: "mysql".into(),
            config: SavedConfig::default(),
            other: Default::default(),
        });
        connection.name = name;
        connection.config.host = host;
        connection.config.port = port;
        connection.config.user = user;
        connection.config.default_filter = (!hidden.is_empty()).then_some(hidden);
        cx.emit(Submitted {
            connection,
            password,
        });
    }
}

impl Render for ConnectionForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = |label: &str, input: &Entity<InputState>| {
            v_flex()
                .gap_1()
                .child(div().text_sm().child(tr(label)))
                .child(Input::new(input))
        };
        v_flex()
            .gap_3()
            .children(
                self.message
                    .clone()
                    .map(|m| div().text_color(cx.theme().danger).child(m)),
            )
            .child(field("conn.name", &self.name))
            .child(
                h_flex()
                    .gap_2()
                    .child(field("conn.host", &self.host).flex_1())
                    .child(field("conn.port", &self.port).w_24()),
            )
            .child(field("conn.user", &self.user))
            .child(field("conn.password", &self.password))
            .child(field("conn.hidden", &self.hidden))
            .child(
                h_flex().justify_end().child(
                    Button::new("save-connection")
                        .primary()
                        .label(tr("conn.save"))
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                ),
            )
    }
}
