//! The add/edit connection dialog.

use arumu_core::SslMode;
use arumu_core::storage::{CONNECTION_COLORS, SavedConfig, SavedConnection};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Window, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::tr;
use crate::ui::choices;

pub struct Submitted {
    pub connection: SavedConnection,
    /// Empty when the user did not type one.
    pub password: String,
}

struct Engine {
    id: &'static str,
    label: &'static str,
    /// Zero for a database file.
    port: u16,
    user: &'static str,
}

const ENGINES: [Engine; 3] = [
    Engine {
        id: "mysql",
        label: "MySQL / MariaDB",
        port: 3306,
        user: "root",
    },
    Engine {
        id: "postgres",
        label: "PostgreSQL",
        port: 5432,
        user: "postgres",
    },
    Engine {
        id: "sqlite",
        label: "SQLite",
        port: 0,
        user: "",
    },
];

pub struct ConnectionForm {
    /// The connection being edited, under the name it was saved with.
    pub original: Option<SavedConnection>,
    engine: usize,
    name: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    database: Entity<InputState>,
    file_path: Entity<InputState>,
    hidden: Entity<InputState>,
    ask_password: bool,
    comment: Entity<InputState>,
    /// Index in [`CONNECTION_COLORS`], or none.
    color: Option<usize>,
    on_start: bool,
    connect_timeout: Entity<InputState>,
    query_timeout: Entity<InputState>,
    startup: Entity<TextareaState>,
    /// 0 off, 1 encrypted, 2 verified, as in [`SslMode`].
    ssl: usize,
    ssl_ca: Entity<InputState>,
    compress: bool,
    ssh_host: Entity<InputState>,
    ssh_port: Entity<InputState>,
    ssh_user: Entity<InputState>,
    ssh_key: Entity<InputState>,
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
        let engine = original
            .as_ref()
            .and_then(|c| ENGINES.iter().position(|e| e.id == c.engine))
            .unwrap_or(0);
        let config = original
            .as_ref()
            .map(|c| c.config.clone())
            .unwrap_or(SavedConfig {
                host: "127.0.0.1".into(),
                port: ENGINES[0].port,
                user: ENGINES[0].user.into(),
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
        let database = input(config.database.unwrap_or_default(), cx);
        let file_path = input(config.file_path.unwrap_or_default(), cx);
        let hidden = input(config.default_filter.unwrap_or_default(), cx);
        let ask_password = original.as_ref().is_some_and(|c| c.asks_password());
        let comment = input(
            original
                .as_ref()
                .and_then(|c| c.comment().map(str::to_owned))
                .unwrap_or_default(),
            cx,
        );
        let color = original
            .as_ref()
            .and_then(|c| c.color())
            .and_then(|c| CONNECTION_COLORS.iter().position(|k| *k == c));
        let on_start = original.as_ref().is_some_and(|c| c.connects_on_start());
        let ssl = match SslMode::from_word(config.ssl.as_deref().unwrap_or_default()) {
            SslMode::Off => 0,
            SslMode::Encrypted => 1,
            SslMode::Verified => 2,
        };
        let ssl_ca = input(config.ssl_ca.clone().unwrap_or_default(), cx);
        let compress = config.compress.unwrap_or(false);
        let ssh_host = input(config.ssh_host.clone().unwrap_or_default(), cx);
        let ssh_port = input(
            config.ssh_port.map(|p| p.to_string()).unwrap_or_default(),
            cx,
        );
        let ssh_user = input(config.ssh_user.clone().unwrap_or_default(), cx);
        let ssh_key = input(config.ssh_key.clone().unwrap_or_default(), cx);
        let seconds = |value: Option<u64>| value.map(|s| s.to_string()).unwrap_or_default();
        let connect_timeout = input(seconds(config.connect_timeout), cx);
        let query_timeout = input(seconds(config.query_timeout), cx);
        let startup = {
            let script = config.startup_script.clone().unwrap_or_default();
            cx.new(|cx| TextareaState::new(window, cx).rows(3).default_value(script))
        };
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
            engine,
            name,
            host,
            port,
            user,
            password,
            database,
            file_path,
            hidden,
            ask_password,
            comment,
            color,
            on_start,
            connect_timeout,
            query_timeout,
            startup,
            ssl,
            ssl_ca,
            compress,
            ssh_host,
            ssh_port,
            ssh_user,
            ssh_key,
            message,
        }
    }

    pub(crate) fn pick_ssl(&mut self, index: usize, _: &mut Window, _: &mut Context<Self>) {
        self.ssl = index;
    }

    /// Picks the colour at `index` of the buttons: the first is no colour.
    pub(crate) fn pick_color(&mut self, index: usize, _: &mut Window, _: &mut Context<Self>) {
        self.color = index.checked_sub(1);
    }

    /// Switches engine, moving port and user that are still the old defaults.
    pub(crate) fn pick_engine(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (old, new) = (&ENGINES[self.engine], &ENGINES[index]);
        if new.port > 0 {
            let defaults = [
                (&self.port, old.port.to_string(), new.port.to_string()),
                (&self.user, old.user.to_owned(), new.user.to_owned()),
            ];
            for (input, was, becomes) in defaults {
                let value = input.read(cx).value();
                // SQLite has no defaults, so whatever is there is left over.
                if value.as_ref() == was || old.port == 0 {
                    input.update(cx, |input, cx| input.set_value(becomes, window, cx));
                }
            }
        }
        self.engine = index;
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        let file_path = self.file_path.clone();
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            if let Some(path) = paths.first() {
                let path = path.to_string_lossy().into_owned();
                let _ =
                    file_path.update_in(cx, |input, window, cx| input.set_value(path, window, cx));
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn set_limits(
        &mut self,
        query_timeout: &str,
        startup: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query_timeout = query_timeout.to_owned();
        self.query_timeout
            .update(cx, |input, cx| input.set_value(query_timeout, window, cx));
        let startup = startup.to_owned();
        self.startup
            .update(cx, |input, cx| input.set_value(startup, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn mark(
        &mut self,
        comment: &str,
        color: usize,
        on_start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let comment = comment.to_owned();
        self.comment
            .update(cx, |input, cx| input.set_value(comment, window, cx));
        self.pick_color(color, window, cx);
        self.on_start = on_start;
    }

    #[cfg(test)]
    pub(crate) fn fill_file(
        &mut self,
        name: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (input, value) in [(&self.name, name), (&self.file_path, path)] {
            let value = value.to_owned();
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
    }

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let filled = |value: String| (!value.is_empty()).then_some(value);
        let engine = &ENGINES[self.engine];
        let file = engine.port == 0;
        let name = text(&self.name);
        let mut connection = self.original.clone().unwrap_or_else(|| SavedConnection {
            name: String::new(),
            engine: String::new(),
            config: SavedConfig::default(),
            other: Default::default(),
        });
        let valid = if file {
            let path = text(&self.file_path);
            let valid = !path.is_empty();
            connection.config.file_path = Some(path);
            valid
        } else {
            let (host, user) = (text(&self.host), text(&self.user));
            let port = text(&self.port).parse::<u16>().ok().filter(|&p| p > 0);
            let valid = !host.is_empty() && !user.is_empty() && port.is_some();
            connection.config.host = host;
            connection.config.port = port.unwrap_or_default();
            connection.config.user = user;
            connection.config.database = filled(text(&self.database));
            connection.config.default_filter = filled(text(&self.hidden));
            valid
        };
        if name.is_empty() || !valid {
            self.message = Some(tr(if file {
                "conn.invalid_file"
            } else {
                "conn.invalid"
            }));
            cx.notify();
            return;
        }
        connection.name = name;
        connection.set_asks_password(!file && self.ask_password);
        // Seconds, or nothing for the default; anything else is a mistake.
        let seconds = |input: &Entity<InputState>| match text(input).as_str() {
            "" => Some(None),
            typed => typed.parse::<u64>().ok().map(Some),
        };
        let (Some(connect_timeout), Some(query_timeout)) =
            (seconds(&self.connect_timeout), seconds(&self.query_timeout))
        else {
            self.message = Some(tr("conn.invalid_seconds"));
            cx.notify();
            return;
        };
        connection.config.connect_timeout = connect_timeout.filter(|_| !file);
        connection.config.query_timeout = query_timeout;
        let ssh = !file && !text(&self.ssh_host).is_empty();
        let ssh_port = text(&self.ssh_port);
        if ssh && !ssh_port.is_empty() && ssh_port.parse::<u16>().ok().filter(|&p| p > 0).is_none()
        {
            self.message = Some(tr("conn.invalid"));
            cx.notify();
            return;
        }
        connection.config.ssh_host = ssh.then(|| text(&self.ssh_host));
        connection.config.ssh_port = ssh.then(|| ssh_port.parse().ok()).flatten();
        connection.config.ssh_user = filled(text(&self.ssh_user)).filter(|_| ssh);
        connection.config.ssh_key = filled(text(&self.ssh_key)).filter(|_| ssh);
        connection.config.ssl = (!file && self.ssl > 0).then(|| {
            [SslMode::Off, SslMode::Encrypted, SslMode::Verified][self.ssl.min(2)]
                .word()
                .to_owned()
        });
        connection.config.ssl_ca = (!file && self.ssl == 2)
            .then(|| text(&self.ssl_ca))
            .filter(|ca| !ca.is_empty());
        connection.config.compress =
            (!file && self.compress && engine.id == "mysql").then_some(true);
        connection.config.startup_script = filled(self.startup.read(cx).value().trim().to_owned());
        connection.set_comment(&text(&self.comment));
        connection.set_color(self.color.map(|i| CONNECTION_COLORS[i]));
        connection.set_connects_on_start(self.on_start);
        // Keeps an imported `mariadb` or `postgresql` as it was written.
        if self
            .original
            .as_ref()
            .is_none_or(|c| ENGINES.iter().position(|e| e.id == c.engine) != Some(self.engine))
        {
            connection.engine = engine.id.into();
        }
        let password = if file {
            String::new()
        } else {
            self.password.read(cx).value().to_string()
        };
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
        let colors: Vec<SharedString> = [
            tr("conn.color_none"),
            tr("conn.color_red"),
            tr("conn.color_orange"),
            tr("conn.color_green"),
            tr("conn.color_blue"),
            tr("conn.color_purple"),
        ]
        .into();
        let ssl_labels: Vec<SharedString> = [
            tr("conn.ssl_off"),
            tr("conn.ssl_encrypted"),
            tr("conn.ssl_verified"),
        ]
        .into();
        let labels = ENGINES.each_ref().map(|e| SharedString::from(e.label));
        let engines = choices("engine", &labels, self.engine, cx, Self::pick_engine);
        let fields = if ENGINES[self.engine].port == 0 {
            v_flex().gap_3().child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(field("conn.file", &self.file_path).flex_1())
                    .child(
                        Button::new("browse")
                            .label(tr("conn.browse"))
                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                    ),
            )
        } else {
            v_flex()
                .gap_3()
                .child(
                    h_flex()
                        .gap_2()
                        .child(field("conn.host", &self.host).flex_1())
                        .child(field("conn.port", &self.port).w_24()),
                )
                .child(field("conn.user", &self.user))
                .child(field("conn.password", &self.password))
                .child(
                    Checkbox::new("ask-password")
                        .label(tr("conn.ask_password"))
                        .checked(self.ask_password)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.ask_password = *checked;
                            cx.notify();
                        })),
                )
                .child(field("conn.database", &self.database))
                .child(
                    h_flex()
                        .gap_2()
                        .child(field("conn.ssh_host", &self.ssh_host).flex_1())
                        .child(field("conn.ssh_port", &self.ssh_port).w_24()),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(field("conn.ssh_user", &self.ssh_user).flex_1())
                        .child(field("conn.ssh_key", &self.ssh_key).flex_1()),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_sm().child(tr("conn.ssl")))
                        .child(choices("ssl", &ssl_labels, self.ssl, cx, Self::pick_ssl)),
                )
                .children((self.ssl == 2).then(|| field("conn.ssl_ca", &self.ssl_ca)))
                .children((ENGINES[self.engine].id == "mysql").then(|| {
                    Checkbox::new("compress")
                        .label(tr("conn.compress"))
                        .checked(self.compress)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.compress = *checked;
                            cx.notify();
                        }))
                }))
                .child(field("conn.hidden", &self.hidden))
        };
        v_flex()
            .gap_3()
            .children(
                self.message
                    .clone()
                    .map(|m| div().text_color(cx.theme().danger).child(m)),
            )
            .child(engines)
            .child(field("conn.name", &self.name))
            .child(fields)
            .child(field("conn.comment", &self.comment))
            .child(
                h_flex()
                    .gap_2()
                    .children(
                        (ENGINES[self.engine].port != 0)
                            .then(|| field("conn.connect_timeout", &self.connect_timeout).flex_1()),
                    )
                    .child(field("conn.query_timeout", &self.query_timeout).flex_1()),
            )
            .child(crate::structure_forms::field(
                "conn.startup",
                Textarea::new(&self.startup),
            ))
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child(tr("conn.color")))
                    .child(choices(
                        "color",
                        &colors,
                        self.color.map_or(0, |i| i + 1),
                        cx,
                        Self::pick_color,
                    )),
            )
            .child(
                Checkbox::new("on-start")
                    .label(tr("conn.on_start"))
                    .checked(self.on_start)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.on_start = *checked;
                        cx.notify();
                    })),
            )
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
