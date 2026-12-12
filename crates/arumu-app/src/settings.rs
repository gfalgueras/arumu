//! Language, theme, sidebar density and keyboard shortcuts.

use arumu_core::storage::{Hotkeys, Settings};
use gpui::{
    Action, App, AppContext as _, Context, Entity, EventEmitter, IntoElement, KeyBinding, NoAction,
    ParentElement as _, Render, SharedString, Styled as _, Window, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::theme::{Theme, ThemeMode};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::ui::choices;
use crate::{CloseTab, NewTab, RunAll, RunStatement, tr};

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

pub fn apply_language(settings: &Settings) {
    let language = language(settings);
    rust_i18n::set_locale(language);
    gpui_component::set_locale(language);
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
        binding(&all, RunAll, cx),
        binding(&statement, RunStatement, cx),
        binding(&new, NewTab, cx),
        binding(&close, CloseTab, cx),
    ];
    cx.bind_keys(bindings.into_iter().flatten());
}

pub struct Saved(pub Settings);

pub struct SettingsDialog {
    settings: Settings,
    language: usize,
    theme: usize,
    density: usize,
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
        SettingsDialog {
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
            .gap_3()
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
