// No console window beside the application on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod accounts_dialog;
mod assets;
mod backend;
mod batch;
mod bulk_edit;
mod column_type;
mod compare_tables;
mod completion;
mod connection_form;
mod copy_table;
mod data_view;
mod default_kind;
mod display;
mod export_db;
mod filters;
mod find_text;
mod grid;
mod history_panel;
mod import_dialog;
mod insert_files;
mod look;
mod maintenance;
mod object_forms;
mod panels;
mod query_tabs;
mod query_view;
mod row_form;
mod run_file;
mod server_view;
mod settings;
mod sidebar;
mod structure_forms;
mod structure_view;
#[cfg(test)]
mod tests;
mod tree_menu;
mod ui;
mod workspace;

use arumu_core::storage::Storage;
use gpui::{AppContext as _, KeyBinding, Menu, MenuItem, SharedString, WindowOptions, actions};
use gpui_component::{Root, TitleBar};

rust_i18n::i18n!("locales", fallback = "en");

actions!(
    arumu,
    [
        RunAll,
        RunStatement,
        ToggleComment,
        DuplicateLine,
        MoveLineUp,
        MoveLineDown,
        SelectNextOccurrence,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ReopenTab,
        Find,
        FormatSql,
        NewTab,
        CloseTab,
        Reload,
        EditSelected,
        Quit
    ]
);

/// Translates a key from `locales/app.yml`.
fn tr(key: &str) -> SharedString {
    rust_i18n::t!(key).to_string().into()
}

fn main() {
    let Some(storage) = Storage::default_location() else {
        eprintln!("cannot find the home directory");
        std::process::exit(1);
    };
    // A file that cannot be read is reported by the window.
    let settings = storage.settings().unwrap_or_default();

    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            gpui_component::init(cx);
            settings::apply_language(&settings);
            display::set(&settings);
            settings::apply_log(&settings, storage.dir());
            settings::install_theme(cx);
            settings::apply_theme(&settings.theme, None, cx);
            settings::bind_keys(None, &settings.hotkeys, cx);
            // On macOS an application has to offer this itself.
            if cfg!(target_os = "macos") {
                cx.on_action(|_: &Quit, cx| cx.quit());
                cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
                let quit = MenuItem::action(tr("app.quit"), Quit);
                cx.set_menus([Menu::new("Arumu").items([quit])]);
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            // The title bar is drawn by the application: GNOME on Wayland has no server-side
            // decorations, so without it the window has no close button.
            let options = WindowOptions {
                app_id: Some("arumu".into()),
                ..TitleBar::window_options()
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
