mod backend;
mod connection_form;
mod data_view;
mod grid;
mod history_panel;
mod query_tabs;
mod query_view;
#[cfg(test)]
mod tests;
mod workspace;

use arumu_core::storage::Storage;
use gpui::{AppContext as _, KeyBinding, SharedString, WindowOptions, actions};
use gpui_component::Root;

rust_i18n::i18n!("locales", fallback = "en");

actions!(arumu, [RunAll, RunStatement, NewTab, CloseTab]);

/// Translates a key from `locales/app.yml`.
fn tr(key: &str) -> SharedString {
    rust_i18n::t!(key).to_string().into()
}

/// The language saved in `settings.json`, or the system's when it is `auto`.
fn locale(storage: &Storage) -> &'static str {
    let saved = std::fs::read_to_string(storage.dir().join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json["language"].as_str().map(str::to_owned))
        .filter(|language| language != "auto")
        .or_else(|| std::env::var("LC_ALL").ok().filter(|v| !v.is_empty()))
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default();
    ["es", "ca", "fr"]
        .into_iter()
        .find(|l| saved.starts_with(l))
        .unwrap_or("en")
}

fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("f9", RunAll, None),
        KeyBinding::new("shift-f9", RunStatement, None),
        KeyBinding::new("ctrl-t", NewTab, None),
        KeyBinding::new("ctrl-w", CloseTab, None),
    ]);
}

fn main() {
    let Some(storage) = Storage::default_location() else {
        eprintln!("cannot find the home directory");
        std::process::exit(1);
    };
    let language = locale(&storage);
    rust_i18n::set_locale(language);

    gpui_platform::application()
        .with_assets(gpui_kit_assets::Assets)
        .run(move |cx| {
            gpui_component::init(cx);
            gpui_component::set_locale(language);
            bind_keys(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                app_id: Some("arumu".into()),
                ..Default::default()
            };
            cx.spawn(async move |cx| {
                let window = cx.update(|cx| {
                    cx.open_window(options, |window, cx| {
                        let workspace = cx.new(|cx| workspace::Workspace::new(storage, window, cx));
                        cx.new(|cx| Root::new(workspace, window, cx))
                    })
                });
                if let Err(error) = window.await {
                    eprintln!("cannot open the window: {error:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}
