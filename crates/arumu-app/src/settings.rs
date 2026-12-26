//! Language, theme, sidebar density and keyboard shortcuts.

use arumu_core::storage::{Hotkeys, Settings};
use gpui::{
    Action, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, KeyBinding, NoAction, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::theme::{Theme, ThemeMode, ThemeRegistry};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::display::{DATE_FORMATS, NULL_COLORS};
use crate::ui::choices;
use crate::{
    CloseTab, DuplicateLine, EditSelected, Find, FormatSql, MoveLineDown, MoveLineUp, NewTab,
    Reload, ReopenTab, RunAll, RunStatement, SelectNextOccurrence, ToggleComment, ZoomIn, ZoomOut,
    ZoomReset, tr,
};

const LANGUAGES: [(&str, &str); 5] = [
    ("auto", "Auto"),
    ("en", "English"),
    ("es", "Español"),
    ("ca", "Català"),
    ("fr", "Français"),
];
const THEMES: [&str; 3] = ["system", "light", "dark"];
const DENSITIES: [&str; 2] = ["standard", "compact"];

/// The language to use: the saved one, or the system's for `auto`.
pub fn language(settings: &Settings) -> &'static str {
    let wanted = Some(settings.language.clone())
        .filter(|l| !l.is_empty() && l != "auto")
        .or_else(|| std::env::var("LC_ALL").ok().filter(|v| !v.is_empty()))
        .or_else(|| std::env::var("LANG").ok())
        // Windows, and macOS from the Finder, set neither.
        .or_else(sys_locale::get_locale)
        .unwrap_or_default();
    ["es", "ca", "fr"]
        .into_iter()
        .find(|l| wanted.starts_with(l))
        .unwrap_or("en")
}

/// The size of the log panel, and the file it is also written to, which is in `dir`.
pub fn apply_log(settings: &Settings, dir: &std::path::Path) {
    let file = settings.log_to_file.then(|| dir.join("queries.log"));
    arumu_core::log::configure(settings.log_size as usize, file);
}

pub fn apply_language(settings: &Settings) {
    let language = language(settings);
    rust_i18n::set_locale(language);
    gpui_component::set_locale(language);
}

/// Replaces the stock light and dark themes with the Electron app's look: the slate and blue
/// palette of Tailwind, and One Dark in the SQL editor. Call it before `apply_theme`.
pub fn install_theme(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(error) = registry.load_themes_from_str(include_str!("../theme.json")) {
        eprintln!("cannot load the theme: {error:#}");
        return;
    }
    let light = registry.themes().get("Arumu Light").cloned();
    let dark = registry.themes().get("Arumu Dark").cloned();
    let theme = Theme::global_mut(cx);
    if let Some(light) = light {
        theme.light_theme = light;
    }
    if let Some(dark) = dark {
        theme.dark_theme = dark;
    }
}

pub fn apply_theme(theme: &str, window: Option<&mut Window>, cx: &mut App) {
    match theme {
        "light" => Theme::change(ThemeMode::Light, window, cx),
        "dark" => Theme::change(ThemeMode::Dark, window, cx),
        _ => Theme::sync_system_appearance(window, cx),
    }
}

/// `Ctrl+Shift+T` as GPUI writes it, or `None` if a part is missing.
fn normalize(hotkey: &str) -> Option<String> {
    let keys: Vec<String> = hotkey
        .split('+')
        .map(|key| match key.trim().to_lowercase().as_str() {
            "meta" | "super" => "cmd".into(),
            "control" => "ctrl".into(),
            "arrowup" => "up".into(),
            "arrowdown" => "down".into(),
            "arrowleft" => "left".into(),
            "arrowright" => "right".into(),
            other => other.to_owned(),
        })
        .collect();
    keys.iter().all(|k| !k.is_empty()).then(|| keys.join("-"))
}

/// The keys of a hotkey, or `None` if they cannot be bound.
fn keystroke(hotkey: &str, cx: &App) -> Option<String> {
    normalize(hotkey).filter(|keys| binding(keys, NoAction, cx).is_some())
}

fn configured(hotkeys: &Hotkeys, cx: &App) -> [String; 4] {
    let default = Hotkeys::default();
    let pick = |value: &str, default: &str| {
        keystroke(value, cx)
            .or_else(|| normalize(default))
            .unwrap_or_default()
    };
    [
        pick(&hotkeys.execute_all, &default.execute_all),
        pick(&hotkeys.execute_statement, &default.execute_statement),
        pick(&hotkeys.new_tab, &default.new_tab),
        pick(&hotkeys.close_tab, &default.close_tab),
    ]
}

fn binding(keys: &str, action: impl Action, cx: &App) -> Option<KeyBinding> {
    KeyBinding::load(keys, Box::new(action), None, false, None, cx).ok()
}

/// Binds the shortcuts, releasing those of `previous`.
pub fn bind_keys(previous: Option<&Hotkeys>, hotkeys: &Hotkeys, cx: &mut App) {
    if let Some(previous) = previous {
        let released = configured(previous, cx).map(|keys| binding(&keys, NoAction, cx));
        cx.bind_keys(released.into_iter().flatten());
    }
    let [all, statement, new, close] = configured(hotkeys, cx);
    let bindings = [
        // Before the configured ones, which may claim the same keys.
        binding("f5", Reload, cx),
        binding(&all, RunAll, cx),
        binding(&statement, RunStatement, cx),
        binding(&new, NewTab, cx),
        binding(&close, CloseTab, cx),
    ];
    cx.bind_keys(bindings.into_iter().flatten());
    cx.bind_keys([
        KeyBinding::new("enter", EditSelected, Some("DataGrid")),
        KeyBinding::new("ctrl-f", Find, Some("DataGrid")),
        KeyBinding::new("ctrl-shift-t", ReopenTab, None),
        KeyBinding::new("ctrl-/", ToggleComment, Some("QueryView")),
        KeyBinding::new("ctrl-shift-d", DuplicateLine, Some("QueryView")),
        KeyBinding::new("alt-up", MoveLineUp, Some("QueryView")),
        KeyBinding::new("alt-down", MoveLineDown, Some("QueryView")),
        KeyBinding::new("ctrl-d", SelectNextOccurrence, Some("QueryView")),
        KeyBinding::new("ctrl-=", ZoomIn, Some("QueryView")),
        KeyBinding::new("ctrl-+", ZoomIn, Some("QueryView")),
        KeyBinding::new("ctrl--", ZoomOut, Some("QueryView")),
        KeyBinding::new("ctrl-0", ZoomReset, Some("QueryView")),
        KeyBinding::new("ctrl-shift-f", FormatSql, Some("QueryView")),
    ]);
}

pub struct Saved(pub Settings);

pub struct SettingsDialog {
    settings: Settings,
    language: usize,
    theme: usize,
    density: usize,
    null_color: usize,
    date_format: usize,
    thousands: bool,
    row_numbers: bool,
    zebra: bool,
    bold_keys: bool,
    grid_font_size: Entity<InputState>,
    editor_font: Entity<InputState>,
    editor_font_size: Entity<InputState>,
    tab_width: Entity<InputState>,
    hard_tabs: bool,
    line_numbers: bool,
    indent_guides: bool,
    wrap: bool,
    whitespace: bool,
    log_size: Entity<InputState>,
    log_to_file: bool,
    confirm_close: bool,
    restore_session: bool,
    /// In the order of `configured`.
    hotkeys: [Entity<InputState>; 4],
    pub message: Option<SharedString>,
}

impl EventEmitter<Saved> for SettingsDialog {}

impl SettingsDialog {
    pub fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let keys = &settings.hotkeys;
        let hotkeys = [
            &keys.execute_all,
            &keys.execute_statement,
            &keys.new_tab,
            &keys.close_tab,
        ]
        .map(|key| {
            let key = key.clone();
            cx.new(|cx| InputState::new(window, cx).default_value(key))
        });
        let position =
            |values: &[&str], value: &str| values.iter().position(|v| *v == value).unwrap_or(0);
        let grid_font_size = settings.grid_font_size;
        let grid_font_size = cx.new(|cx| {
            InputState::new(window, cx).default_value(if grid_font_size == 0 {
                String::new()
            } else {
                grid_font_size.to_string()
            })
        });
        let number = |value: u32, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx).default_value(if value == 0 {
                    String::new()
                } else {
                    value.to_string()
                })
            })
        };
        let editor_font = settings.editor_font.clone();
        let editor_font = cx.new(|cx| InputState::new(window, cx).default_value(editor_font));
        SettingsDialog {
            log_size: number(settings.log_size, window, cx),
            log_to_file: settings.log_to_file,
            confirm_close: settings.confirm_close,
            restore_session: !settings.forget_session,
            editor_font,
            editor_font_size: number(settings.editor_font_size, window, cx),
            tab_width: number(settings.tab_width, window, cx),
            hard_tabs: settings.hard_tabs,
            line_numbers: !settings.hide_line_numbers,
            indent_guides: !settings.hide_indent_guides,
            wrap: !settings.no_wrap,
            whitespace: settings.show_whitespace,
            null_color: position(&NULL_COLORS, &settings.null_color),
            date_format: position(&DATE_FORMATS, &settings.date_format),
            thousands: settings.thousands,
            row_numbers: settings.row_numbers,
            zebra: !settings.plain_rows,
            bold_keys: settings.bold_keys,
            grid_font_size,
            language: position(&LANGUAGES.map(|(code, _)| code), &settings.language),
            theme: position(&THEMES, &settings.theme),
            density: position(&DENSITIES, &settings.menu_density),
            hotkeys,
            settings,
            message: None,
        }
    }

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let typed = self
            .hotkeys
            .each_ref()
            .map(|input| input.read(cx).value().trim().to_owned());
        let keys = typed.each_ref().map(|key| keystroke(key, cx));
        let repeated = (1..keys.len()).any(|i| keys[..i].contains(&keys[i]));
        if keys.contains(&None) || repeated {
            self.message = Some(tr("settings.invalid_hotkey"));
            cx.notify();
            return;
        }
        let [execute_all, execute_statement, new_tab, close_tab] = typed;
        let mut settings = self.settings.clone();
        settings.language = LANGUAGES[self.language].0.into();
        settings.theme = THEMES[self.theme].into();
        settings.menu_density = DENSITIES[self.density].into();
        settings.null_color = NULL_COLORS[self.null_color].into();
        settings.date_format = DATE_FORMATS[self.date_format].into();
        settings.thousands = self.thousands;
        settings.row_numbers = self.row_numbers;
        settings.plain_rows = !self.zebra;
        settings.bold_keys = self.bold_keys;
        let size = self.grid_font_size.read(cx).value().trim().to_owned();
        settings.grid_font_size = size
            .parse()
            .ok()
            .filter(|n| (6..=40).contains(n))
            .unwrap_or(0);
        let number = |input: &Entity<InputState>, range: std::ops::RangeInclusive<u32>| {
            let text = input.read(cx).value().trim().to_owned();
            text.parse().ok().filter(|n| range.contains(n)).unwrap_or(0)
        };
        settings.editor_font = self.editor_font.read(cx).value().trim().to_owned();
        settings.editor_font_size = number(&self.editor_font_size, 6..=60);
        settings.tab_width = number(&self.tab_width, 1..=16);
        settings.hard_tabs = self.hard_tabs;
        settings.hide_line_numbers = !self.line_numbers;
        settings.hide_indent_guides = !self.indent_guides;
        settings.no_wrap = !self.wrap;
        settings.show_whitespace = self.whitespace;
        settings.log_size = number(&self.log_size, 10..=100_000);
        settings.log_to_file = self.log_to_file;
        settings.confirm_close = self.confirm_close;
        settings.forget_session = !self.restore_session;
        settings.hotkeys = Hotkeys {
            close_tab,
            execute_all,
            execute_statement,
            new_tab,
        };
        cx.emit(Saved(settings));
    }
}

impl Render for SettingsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = |label: &str| div().text_sm().child(tr(label));
        let languages = LANGUAGES.map(|(_, name)| SharedString::from(name));
        let themes = [
            "settings.theme_system",
            "settings.theme_light",
            "settings.theme_dark",
        ]
        .map(tr);
        let densities = ["settings.density_standard", "settings.density_compact"].map(tr);
        let language = choices(
            "language",
            &languages,
            self.language,
            cx,
            |this, i, _, _| this.language = i,
        );
        let theme = choices("theme", &themes, self.theme, cx, |this, i, _, _| {
            this.theme = i
        });
        let density = choices("density", &densities, self.density, cx, |this, i, _, _| {
            this.density = i
        });
        let null_colors = [
            "settings.null_dim",
            "settings.null_red",
            "settings.null_orange",
            "settings.null_green",
            "settings.null_blue",
        ]
        .map(tr);
        let null_color = choices(
            "null-color",
            &null_colors,
            self.null_color,
            cx,
            |this, i, _, _| this.null_color = i,
        );
        let dates = [
            "settings.date_stored",
            "settings.date_dmy",
            "settings.date_mdy",
            "settings.date_dots",
        ]
        .map(tr);
        let date_format = choices(
            "date-format",
            &dates,
            self.date_format,
            cx,
            |this, i, _, _| this.date_format = i,
        );
        let toggle = |id: &'static str, label: &'static str, on: bool, set: fn(&mut Self, bool)| {
            Checkbox::new(id)
                .label(tr(label))
                .checked(on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    set(this, *checked);
                    cx.notify();
                }))
        };
        let toggles = v_flex()
            .gap_1()
            .child(toggle(
                "thousands",
                "settings.thousands",
                self.thousands,
                |t, on| t.thousands = on,
            ))
            .child(toggle(
                "row-numbers",
                "settings.row_numbers",
                self.row_numbers,
                |t, on| t.row_numbers = on,
            ))
            .child(toggle("zebra", "settings.zebra", self.zebra, |t, on| {
                t.zebra = on
            }))
            .child(toggle(
                "bold-keys",
                "settings.bold_keys",
                self.bold_keys,
                |t, on| t.bold_keys = on,
            ));
        let general_toggles = v_flex()
            .gap_1()
            .child(toggle(
                "log-to-file",
                "settings.log_to_file",
                self.log_to_file,
                |t, on| t.log_to_file = on,
            ))
            .child(toggle(
                "confirm-close",
                "settings.confirm_close",
                self.confirm_close,
                |t, on| t.confirm_close = on,
            ))
            .child(toggle(
                "restore-session",
                "settings.restore_session",
                self.restore_session,
                |t, on| t.restore_session = on,
            ));
        let editor_toggles = v_flex()
            .gap_1()
            .child(toggle(
                "hard-tabs",
                "settings.hard_tabs",
                self.hard_tabs,
                |t, on| t.hard_tabs = on,
            ))
            .child(toggle(
                "line-numbers",
                "settings.line_numbers",
                self.line_numbers,
                |t, on| t.line_numbers = on,
            ))
            .child(toggle(
                "indent-guides",
                "settings.indent_guides",
                self.indent_guides,
                |t, on| t.indent_guides = on,
            ))
            .child(toggle("wrap", "settings.wrap", self.wrap, |t, on| {
                t.wrap = on
            }))
            .child(toggle(
                "whitespace",
                "settings.whitespace",
                self.whitespace,
                |t, on| t.whitespace = on,
            ));
        let hotkeys: Vec<_> = [
            "settings.execute_all",
            "settings.execute_statement",
            "settings.new_tab",
            "settings.close_tab",
        ]
        .into_iter()
        .zip(&self.hotkeys)
        .map(|(label, input)| {
            h_flex()
                .gap_2()
                .child(div().flex_1().text_sm().child(tr(label)))
                .child(div().w_48().child(Input::new(input)))
        })
        .collect();
        v_flex()
            .id("settings-form")
            .gap_3()
            .max_h(px(600.))
            .overflow_y_scroll()
            .children(
                self.message
                    .clone()
                    .map(|m| div().text_color(cx.theme().danger).child(m)),
            )
            .child(section("settings.language"))
            .child(language)
            .child(section("settings.theme"))
            .child(theme)
            .child(section("settings.density"))
            .child(density)
            .child(section("settings.grid"))
            .child(null_color)
            .child(date_format)
            .child(toggles)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .child(tr("settings.grid_font_size")),
                    )
                    .child(div().w_24().child(Input::new(&self.grid_font_size))),
            )
            .child(section("settings.editor"))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().text_sm().child(tr("settings.editor_font")))
                    .child(div().w_48().child(Input::new(&self.editor_font))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .child(tr("settings.editor_font_size")),
                    )
                    .child(div().w_24().child(Input::new(&self.editor_font_size))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().text_sm().child(tr("settings.tab_width")))
                    .child(div().w_24().child(Input::new(&self.tab_width))),
            )
            .child(editor_toggles)
            .child(section("settings.general"))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().text_sm().child(tr("settings.log_size")))
                    .child(div().w_24().child(Input::new(&self.log_size))),
            )
            .child(general_toggles)
            .child(section("settings.hotkeys"))
            .children(hotkeys)
            .child(
                h_flex().justify_end().child(
                    Button::new("save-settings")
                        .primary()
                        .label(tr("tabs.save"))
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_hotkeys_as_the_electron_app_writes_them() {
        assert_eq!(normalize("Ctrl+Shift+T").as_deref(), Some("ctrl-shift-t"));
        assert_eq!(normalize("F9").as_deref(), Some("f9"));
        assert_eq!(normalize("Ctrl+"), None);
        assert_eq!(normalize(""), None);
    }
}
