//! Drives the real window, headless, against a MySQL or MariaDB server. Skipped
//! without one: `ARUMU_TEST_MYSQL=host:port:user:password cargo test`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use arumu_core::sql::objects::Template;
use arumu_core::storage::{Settings, Storage};
use arumu_core::transfer::ExportFormat;
use arumu_core::{
    Account, AccountChange, CancelHandle, CellValue, ColumnInfo, Connection, Position, RowEdit,
    SchemaChange, Value,
};
use gpui::{
    App as GpuiApp, AppContext as _, Context, Empty, Entity, IntoElement, Modifiers, MouseButton,
    Render, TestAppContext, VisualTestContext, Window,
};
use gpui_component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_component::{Root, WindowExt as _};

use crate::history_panel::Picked;
use crate::sidebar::Node;
use crate::tree_menu::TreeAction;
use crate::ui::striped_table;
use crate::workspace::{Panel, View, Workspace};

/// Database work happens on other threads, so poll until the view catches up.
fn wait(cx: &mut VisualTestContext, what: &str, done: impl Fn(&mut VisualTestContext) -> bool) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Removes a test's folder. The application saves its session a moment after a change, so a
/// file can appear while the folder is being emptied; try again until it stays empty.
fn remove_dir(dir: &std::path::Path) {
    for _ in 0..50 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A window connected to the test server, with `database` holding `people`.
struct App<'a> {
    cx: &'a mut VisualTestContext,
    workspace: Entity<Workspace>,
    driver: Connection,
    name: String,
    dir: PathBuf,
    db: String,
}

fn start<'a>(cx: &'a mut TestAppContext, database: &str) -> Option<App<'a>> {
    let Ok(spec) = std::env::var("ARUMU_TEST_MYSQL") else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return None;
    };
    let [host, port, user, password]: [&str; 4] = spec
        .splitn(4, ':')
        .collect::<Vec<_>>()
        .try_into()
        .expect("host:port:user:password");
    cx.executor().allow_parking();

    let id = format!("{database}-{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("arumu-ui-{id}"));
    std::fs::create_dir_all(&dir).unwrap();
    // A name no keyring will know, so the plaintext password is used.
    let name = format!("ui-test-{id}");
    let json = serde_json::json!([{ "name": name, "type": "mysql", "config":
        { "host": host, "port": port.parse::<u16>().unwrap(), "user": user, "password": password } }]);
    std::fs::write(dir.join("connections.json"), json.to_string()).unwrap();

    cx.update(|cx| {
        gpui_component::init(cx);
        crate::settings::bind_keys(None, &Default::default(), cx);
    });
    let storage = Storage::new(&dir);
    let mut workspace: Option<Entity<Workspace>> = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(storage, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();

    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.connect(name.clone(), true, window, cx))
    });
    wait(cx, "the connection", |cx| {
        cx.read(|cx| workspace.read(cx).sessions.contains_key(&name))
    });
    let driver = cx.read(|cx| workspace.read(cx).sessions[&name].driver.clone());

    let script = [
        format!("DROP DATABASE IF EXISTS {database}"),
        format!("CREATE DATABASE {database}"),
        format!("CREATE TABLE {database}.people (id INT PRIMARY KEY, name VARCHAR(40))"),
        format!("INSERT INTO {database}.people VALUES (1, 'ana'), (2, 'bo'), (3, NULL)"),
    ];
    execute(cx, &driver, script.to_vec());
    // The new database appears in the tree after a refresh.
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.refresh_tree(window, cx)));
    wait(cx, "the new database", |cx| {
        cx.read(|cx| {
            let session = &workspace.read(cx).sessions[&name];
            session.databases.iter().any(|d| d == database)
        })
    });
    Some(App {
        cx,
        workspace,
        driver,
        name,
        dir,
        db: database.to_owned(),
    })
}

fn execute(cx: &mut VisualTestContext, driver: &Connection, script: Vec<String>) {
    let driver = driver.clone();
    let result = crate::backend::run(async move {
        driver
            .execute(None, &script, &CancelHandle::default())
            .await
    });
    let runs = cx.foreground_executor().block_test(result).unwrap();
    assert!(runs.iter().all(|run| run.outcome.is_ok()), "{runs:?}");
}

impl App<'_> {
    fn finish(self) {
        let App {
            cx,
            workspace,
            driver,
            name,
            dir,
            db,
        } = self;
        execute(cx, &driver, vec![format!("DROP DATABASE {db}")]);
        cx.update(|_, cx| workspace.update(cx, |this, cx| this.disconnect(&name, cx)));
        cx.run_until_parked();
        remove_dir(&dir);
    }
}

#[gpui::test]
fn browse_edit_and_query(cx: &mut TestAppContext) {
    let Some(app) = start(cx, "arumu_ui_test") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let (driver, name, dir) = (app.driver.clone(), app.name.clone(), app.dir.clone());
    let db = app.db.clone();

    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_database(name.clone(), db.clone(), window, cx)
        })
    });
    wait(cx, "the table list", |cx| {
        cx.read(|cx| workspace.read(cx).sessions[&name].tables.contains_key(&db))
    });

    let data = cx.read(|cx| workspace.read(cx).data.clone());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_table(name.clone(), db.clone(), "people".into(), window, cx)
        })
    });
    let loaded = |cx: &mut VisualTestContext| cx.read(|cx| !data.read(cx).loading);
    wait(cx, "the rows", loaded);
    assert_eq!(
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len()),
        3
    );

    // A column can be left out of the view; the ones that stay keep their data, and the last one
    // cannot be hidden.
    let shown = |cx: &mut VisualTestContext| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().shown_names())
    };
    let all = shown(cx);
    assert!(all.len() >= 2, "{all:?}");
    cx.update(|_, cx| data.update(cx, |this, cx| this.set_column_shown(&all[0], false, cx)));
    assert_eq!(shown(cx), all[1..]);
    let second = cx.read(|cx| {
        let grid = data.read(cx).grid.read(cx);
        let delegate = grid.delegate();
        let text = gpui_component::table::TableDelegate::cell_text(delegate, 0, 0, cx);
        (delegate.data_column(0), text)
    });
    assert_eq!(second.0, Some(1));
    let expected = cx.read(
        |cx| match &data.read(cx).grid.read(cx).delegate().data.rows[0][1] {
            Value::Text(text) => text.to_string(),
            _ => String::new(),
        },
    );
    assert_eq!(second.1, expected);
    for name in &all[1..] {
        cx.update(|_, cx| data.update(cx, |this, cx| this.set_column_shown(name, false, cx)));
    }
    assert_eq!(shown(cx).len(), 1);
    cx.update(|_, cx| data.update(cx, |this, cx| this.set_column_shown(&all[0], true, cx)));
    assert_eq!(shown(cx).len(), 2);
    for name in &all {
        cx.update(|_, cx| data.update(cx, |this, cx| this.set_column_shown(name, true, cx)));
    }
    assert_eq!(shown(cx), all);

    // A click on a head sorts by that column; with Shift it adds to the columns sorted by.
    let sort_by = |cx: &mut VisualTestContext, column: usize, how| {
        let grid = cx.read(|cx| data.read(cx).grid.clone());
        cx.update(|window, cx| {
            grid.update(cx, |table, cx| {
                table.delegate_mut().perform_sort(column, how, window, cx)
            })
        });
        cx.run_until_parked();
    };
    let names = |cx: &mut VisualTestContext| -> Vec<String> {
        cx.read(|cx| {
            data.read(cx)
                .sort
                .iter()
                .map(|s| s.column.clone())
                .collect()
        })
    };
    sort_by(cx, 0, ColumnSort::Descending);
    assert_eq!(names(cx), ["id"]);
    cx.simulate_event(gpui::ModifiersChangedEvent {
        modifiers: Modifiers::shift(),
        capslock: Default::default(),
    });
    sort_by(cx, 1, ColumnSort::Ascending);
    assert_eq!(names(cx), ["id", "name"]);
    cx.simulate_event(gpui::ModifiersChangedEvent {
        modifiers: Modifiers::default(),
        capslock: Default::default(),
    });
    sort_by(cx, 1, ColumnSort::Default);
    assert!(names(cx).is_empty());
    wait(cx, "the rows sorted again", loaded);

    // Looking for text marks the cells that hold it, and the arrows go from one to the next.
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.toggle_find(window, cx);
            this.find.update(cx, |f, cx| f.set_value("A", window, cx));
            this.search(window, cx);
        })
    });
    let (found, expected) = cx.read(|cx| {
        let view = data.read(cx);
        let delegate = view.grid.read(cx).delegate();
        let mut expected = Vec::new();
        for (r, row) in delegate.data.rows.iter().enumerate() {
            for (c, value) in row.iter().enumerate() {
                if matches!(value, Value::Text(t) if t.to_lowercase().contains('a')) {
                    expected.push((r, c));
                }
            }
        }
        (view.matches.clone(), expected)
    });
    assert_eq!(found, [(0, 1)]);
    assert_eq!(found, expected);
    // With one cell found, going on comes round to it again, and the table selects it.
    cx.update(|window, cx| data.update(cx, |this, cx| this.step(true, window, cx)));
    cx.read(|cx| {
        let view = data.read(cx);
        assert_eq!(view.at_match, 0);
        let grid = view.grid.read(cx);
        assert_eq!(grid.delegate().current_match, Some((0, 1)));
        assert_eq!(grid.selected_cell(), Some((0, 1)));
    });
    cx.update(|window, cx| data.update(cx, |this, cx| this.toggle_find(window, cx)));
    assert!(cx.read(|cx| data.read(cx).grid.read(cx).delegate().found.is_empty()));

    // The arrows walk the tree from the line clicked last, opening tables.
    let index = cx.read(|cx| {
        let nodes = &workspace.read(cx).nodes;
        nodes
            .iter()
            .position(|n| matches!(n, Node::Database { name, .. } if *name == db))
            .expect("the database")
    });
    let line = cx
        .debug_bounds(Box::leak(format!("node-{index}").into_boxed_str()))
        .expect("its line");
    // Clicking collapses it, and enter expands it again.
    cx.simulate_click(line.center(), Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    wait(cx, "the table reached by keyboard", loaded);
    assert!(cx.read(|cx| workspace.read(cx).selected.is_some()));

    // Looking at a table again keeps its filter and order.
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.filter
                .update(cx, |f, cx| f.set_value("ana", window, cx));
            this.apply_filter(window, cx);
        });
        workspace.update(cx, |this, cx| {
            this.open_table(name.clone(), db.clone(), "people".into(), window, cx)
        })
    });
    wait(cx, "the remembered rows", loaded);
    assert_eq!(cx.read(|cx| data.read(cx).total), 1);
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.filter.update(cx, |f, cx| f.set_value("", window, cx));
            this.apply_filter(window, cx);
        })
    });
    wait(cx, "every row", loaded);

    // The dialogs open and draw.
    cx.update(|window, cx| data.update(cx, |this, cx| this.edit_cell(1, 1, window, cx)));
    cx.run_until_parked();
    let edit = RowEdit::Delete {
        key: vec![("id".into(), Value::text("3"))],
    };
    cx.update(|window, cx| data.update(cx, |this, cx| this.confirm(edit, window, cx)));
    cx.run_until_parked();

    cx.update(|window, cx| {
        let edit = RowEdit::Delete {
            key: vec![("id".into(), Value::text("3"))],
        };
        data.update(cx, |_, cx| {
            let request = (driver.clone(), db.clone(), "people".into(), vec![edit]);
            crate::data_view::DataView::apply(request, window, cx)
        })
    });
    wait(cx, "the reload after deleting", |cx| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len() == 2)
    });

    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.filter
                .update(cx, |f, cx| f.set_value("bo", window, cx));
            this.apply_filter(window, cx);
        })
    });
    wait(cx, "the search", loaded);
    assert_eq!(cx.read(|cx| data.read(cx).total), 1);

    // The dialogs opened above are modal, so shortcuts wait until they close.
    cx.update(|window, cx| window.close_all_dialogs(cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();

    // A built condition is written into the box and applied.
    let filters = cx.read(|cx| data.read(cx).filters.clone());
    cx.update(|window, cx| filters.update(cx, |f, cx| f.add("name".into(), window, cx)));
    cx.update(|window, cx| filters.update(cx, |f, cx| f.type_into("o'no", window, cx)));
    wait(cx, "the condition", |cx| {
        loaded(cx) && cx.read(|cx| data.read(cx).total == 0)
    });
    assert_eq!(
        cx.read(|cx| data.read(cx).filter.read(cx).value().to_string()),
        "WHERE `name` = 'o\\'no'"
    );
    cx.update(|window, cx| filters.update(cx, |f, cx| f.type_into("bo", window, cx)));
    wait(cx, "the matching row", |cx| {
        loaded(cx) && cx.read(|cx| data.read(cx).total == 1)
    });

    // F5 and the keys that run a query read the table again.
    for key in ["f5", "f9", "shift-f9"] {
        cx.simulate_keystrokes(key);
        assert!(cx.read(|cx| data.read(cx).loading), "{key} reloads");
        wait(cx, "the reload", loaded);
    }

    // Enter edits the cell clicked, which stays selected through a reload.
    let selected =
        |cx: &mut VisualTestContext| cx.read(|cx| data.read(cx).grid.read(cx).selected_cell());
    let editing = |cx: &mut VisualTestContext| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().editor.is_some())
    };
    let cell = cx.debug_bounds("cell-0-1").expect("the cell is drawn");
    cx.simulate_click(cell.center(), Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("f5");
    wait(cx, "the reload", loaded);
    assert_eq!(selected(cx), Some((0, 1)));
    cx.simulate_keystrokes("left");
    assert_eq!(selected(cx), Some((0, 0)));
    cx.simulate_keystrokes("right");
    assert_eq!(selected(cx), Some((0, 1)));
    cx.simulate_keystrokes("enter");
    assert!(editing(cx));
    cx.simulate_keystrokes("escape");
    assert!(!editing(cx));
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx), None);
    // In the filter box Enter still applies the filter.
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.filter.update(cx, |f, cx| f.focus(window, cx));
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    assert!(!editing(cx));
    wait(cx, "the filtered rows", loaded);

    // Editing in the cell, without being asked twice.
    let first = |cx: &mut VisualTestContext| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows[0][1].clone())
    };
    cx.update(|_, cx| data.update(cx, |this, _| this.skip_update = true));
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.edit_in_place(0, 1, Some("bobby".into()), window, cx)
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    assert!(cx.read(|cx| data.read(cx).grid.read(cx).delegate().editor.is_none()));
    assert_eq!(first(cx), Value::text("bo"));
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.edit_in_place(0, 1, Some("bobby".into()), window, cx)
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    // Saving does not open the input again.
    assert!(!editing(cx));
    // The condition still asks for "bo".
    wait(cx, "the edited row to drop out", |cx| {
        loaded(cx) && cx.read(|cx| data.read(cx).total == 0)
    });
    cx.update(|window, cx| filters.update(cx, |f, cx| f.type_into("bobby", window, cx)));
    wait(cx, "the edited row", |cx| {
        loaded(cx) && cx.read(|cx| data.read(cx).total == 1)
    });
    assert_eq!(first(cx), Value::text("bobby"));

    // The cell's menu opens with the right button and copies the value.
    let cell = cx.debug_bounds("cell-0-1").expect("the cell is drawn");
    cx.simulate_mouse_down(cell.center(), MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(cell.center(), MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("bobby".into())
    );

    // Opening the table showed the data; Ctrl+T from there opens a second tab.
    let tabs = |cx: &mut VisualTestContext| cx.read(|cx| workspace.read(cx).tabs.len());
    cx.simulate_keystrokes("ctrl-t");
    assert_eq!(tabs(cx), 2);
    // Ctrl+W must work with the focus inside the editor.
    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(tabs(cx), 1);

    // A tab with something in it comes back, with its text, after being closed.
    cx.simulate_keystrokes("ctrl-t");
    let fresh = cx.read(|cx| workspace.read(cx).active_view()).unwrap();
    cx.update(|window, cx| {
        fresh.update(cx, |this, cx| {
            this.editor
                .update(cx, |e, cx| e.set_value("SELECT 'back'", window, cx))
        })
    });
    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(tabs(cx), 1);
    cx.simulate_keystrokes("ctrl-shift-t");
    assert_eq!(tabs(cx), 2);
    let back = cx.read(|cx| workspace.read(cx).active_view()).unwrap();
    assert_eq!(cx.read(|cx| back.read(cx).sql(cx)), "SELECT 'back'");
    // Closed again for good, since nothing is left to bring back after that one.
    cx.update(|window, cx| {
        back.update(cx, |this, cx| {
            this.editor.update(cx, |e, cx| e.set_value("", window, cx))
        })
    });
    cx.simulate_keystrokes("ctrl-w");
    assert_eq!(tabs(cx), 1);
    cx.simulate_keystrokes("ctrl-shift-t");
    assert_eq!(tabs(cx), 1);

    let query = cx.read(|cx| workspace.read(cx).active_view()).unwrap();
    let sql = "SELECT * FROM people;\nUPDATE people SET name = 'x';\nSELECT nope";
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.editor.update(cx, |e, cx| e.set_value(sql, window, cx));
        })
    });
    cx.simulate_keystrokes("f9");
    wait(cx, "the script", |cx| {
        cx.read(|cx| !query.read(cx).running && !query.read(cx).messages.is_empty())
    });
    cx.read(|cx| {
        let query = query.read(cx);
        assert_eq!(query.results.len(), 1);
        assert_eq!(query.messages.len(), 2);
        assert!(query.error.as_ref().is_some_and(|e| e.contains("nope")));
    });
    // Ctrl+/ comments the line of the cursor, and again takes the comment off.
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.editor.update(cx, |e, cx| {
                e.set_value("SELECT 1;\nSELECT 2;", window, cx);
                e.set_selected_range(3..3, cx);
            });
        })
    });
    let text = |cx: &mut VisualTestContext| cx.read(|cx| query.read(cx).sql(cx));
    cx.simulate_keystrokes("ctrl-/");
    assert_eq!(text(cx), "-- SELECT 1;\nSELECT 2;");
    cx.simulate_keystrokes("ctrl-/");
    assert_eq!(text(cx), "SELECT 1;\nSELECT 2;");

    // Ctrl+Shift+F lays the script out: a clause to a line, keywords in capitals.
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.editor.update(cx, |e, cx| {
                e.set_value("select a,b from people where id=1", window, cx)
            })
        })
    });
    cx.simulate_keystrokes("ctrl-shift-f");
    let formatted = text(cx);
    assert!(
        formatted.starts_with("SELECT") && formatted.contains("\nFROM"),
        "{formatted}"
    );
    assert!(formatted.contains("WHERE"), "{formatted}");

    // A script is saved to a file and read back into the editor.
    let file = std::env::temp_dir().join(format!("arumu-ui-script-{}.sql", std::process::id()));
    let path = file.clone();
    cx.update(|window, cx| query.update(cx, |this, cx| this.save_to(path, window, cx)));
    wait(cx, "the file", |cx| {
        file.exists() && cx.read(|cx| query.read(cx).file.as_ref() == Some(&file))
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), formatted);
    std::fs::write(&file, "SELECT 'from a file';").unwrap();
    let path = file.clone();
    cx.update(|window, cx| query.update(cx, |this, cx| this.open_file(path, window, cx)));
    wait(cx, "the text", |cx| text(cx) == "SELECT 'from a file';");
    std::fs::remove_file(&file).unwrap();

    // One history entry per statement, newest first.
    let history = Storage::new(&dir).history().unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].sql, "SELECT nope");
    assert!(history[0].error.is_some() && history[2].row_count == Some(2));
    assert_eq!(history[2].database.as_deref(), Some("arumu_ui_test"));

    // The panel lists them, and picking one replaces the editor's text.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.toggle_panel(Panel::History, window, cx))
    });
    cx.run_until_parked();
    let panel = cx.read(|cx| workspace.read(cx).history.clone());
    assert_eq!(cx.read(|cx| panel.read(cx).shown.len()), 3);
    cx.update(|_, cx| panel.update(cx, |_, cx| cx.emit(Picked("SELECT 7".into()))));
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| query.read(cx).sql(cx)), "SELECT 7");

    // Told to go on after errors, a script runs what follows a failure and reports each.
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.keep_going = true;
            this.editor.update(cx, |e, cx| {
                e.set_value(
                    "SELECT nope1;\nSELECT 1;\nSELECT nope2;\nSELECT 2",
                    window,
                    cx,
                )
            });
        })
    });
    cx.simulate_keystrokes("f9");
    wait(cx, "the script that goes on", |cx| {
        cx.read(|cx| !query.read(cx).running && query.read(cx).results.len() == 2)
    });
    cx.read(|cx| {
        let error = query.read(cx).error.clone().unwrap();
        assert!(
            error.contains("nope1") && error.contains("nope2"),
            "{error}"
        );
    });
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.keep_going = false;
            this.editor
                .update(cx, |e, cx| e.set_value("SELECT 7", window, cx));
        })
    });

    // Lines can be duplicated and moved, and a word selected again where it occurs.
    cx.update(|window, cx| {
        let editor = query.read(cx).editor.clone();
        editor.update(cx, |e, cx| {
            e.set_value("SELECT id\nFROM t\nWHERE id = 1", window, cx);
            e.set_selected_range(4..4, cx);
            e.focus(window, cx);
        })
    });
    let text = |cx: &mut VisualTestContext| {
        cx.read(|cx| query.read(cx).editor.read(cx).value().to_string())
    };
    cx.simulate_keystrokes("ctrl-shift-d");
    assert_eq!(text(cx), "SELECT id\nSELECT id\nFROM t\nWHERE id = 1");
    cx.simulate_keystrokes("alt-down");
    assert_eq!(text(cx), "SELECT id\nFROM t\nSELECT id\nWHERE id = 1");
    cx.simulate_keystrokes("alt-up alt-up");
    assert_eq!(text(cx), "SELECT id\nSELECT id\nFROM t\nWHERE id = 1");
    cx.update(|_, cx| {
        let editor = query.read(cx).editor.clone();
        editor.update(cx, |e, cx| e.set_selected_range(8..8, cx))
    });
    cx.simulate_keystrokes("ctrl-d ctrl-d");
    cx.read(|cx| assert_eq!(query.read(cx).editor.read(cx).selected_range(), 17..19));

    // The editor can wrap lines, show whitespace and zoom, with the keyboard for the zoom.
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.toggle_wrap(window, cx);
            this.toggle_whitespace(window, cx);
        })
    });
    cx.read(|cx| {
        let view = query.read(cx);
        assert_eq!((view.wrap, view.whitespace), (false, true));
    });
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.toggle_wrap(window, cx);
            this.toggle_whitespace(window, cx);
        })
    });
    cx.update(|window, cx| {
        let editor = query.read(cx).editor.clone();
        editor.update(cx, |e, cx| e.focus(window, cx))
    });
    cx.simulate_keystrokes("ctrl-= ctrl-= ctrl--");
    cx.read(|cx| assert_eq!(query.read(cx).zoom, 1));
    cx.simulate_keystrokes("ctrl-0");
    cx.read(|cx| assert_eq!(query.read(cx).zoom, 0));

    // A function chosen from the menu is written at the cursor, with the cursor inside it.
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.editor
                .update(cx, |e, cx| e.set_value("SELECT ", window, cx));
            this.editor.update(cx, |e, cx| {
                let end = e.value().len();
                e.set_selected_range(end..end, cx);
            });
            this.insert_function("LOWER", window, cx);
        })
    });
    cx.read(|cx| {
        let editor = query.read(cx).editor.read(cx);
        assert_eq!(editor.value().to_string(), "SELECT LOWER()");
        assert_eq!(editor.selected_range(), 13..13);
    });

    // Parameters with a colon are asked for, and what is typed goes in as a value.
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.editor.update(cx, |e, cx| {
                e.set_value("SELECT :n + 1 AS v, :s AS t, ':n' AS kept", window, cx)
            });
        })
    });
    cx.simulate_keystrokes("f9");
    cx.run_until_parked();
    let asked = cx
        .read(|cx| query.read(cx).asked.clone())
        .expect("the parameters asked");
    assert_eq!(
        asked.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        ["n", "s"]
    );
    cx.update(|window, cx| {
        asked[0].1.update(cx, |i, cx| i.set_value("41", window, cx));
        asked[1]
            .1
            .update(cx, |i, cx| i.set_value("it's", window, cx));
        query.update(cx, |this, cx| this.submit_parameters(window, cx));
    });
    wait(cx, "the bound query", |cx| {
        cx.read(|cx| !query.read(cx).running && query.read(cx).results.len() == 1)
    });
    cx.read(|cx| {
        let grid = query.read(cx).results[0].read(cx);
        let row: Vec<String> = grid.delegate().data.rows[0]
            .iter()
            .map(|v| match v {
                Value::Text(t) => t.to_string(),
                _ => String::new(),
            })
            .collect();
        assert_eq!(row, ["42", "it's", ":n"]);
    });
    // The result is written to a file in a format, with the numbers bare in JSON.
    {
        use arumu_core::format::{Output, RowFormat};
        let path = std::env::temp_dir().join(format!("arumu-result-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        cx.update(|window, cx| {
            query.update(cx, |this, cx| {
                this.write_result(Output::Text(RowFormat::Json), path.clone(), window, cx)
            })
        });
        wait(cx, "the result file", |_| path.exists());
        cx.run_until_parked();
        let json = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(
            json.contains("42") && !json.contains("\"42\"") && json.contains("it's"),
            "{json}"
        );
    }
    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.editor
                .update(cx, |e, cx| e.set_value("SELECT 7", window, cx));
        })
    });

    // Tabs are saved after a pause, and come back in a new window.
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let id = this.tabs[0].id.clone();
            this.rename_tab(&id, "Mine", cx);
        })
    });
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    let saved = Storage::new(&dir).tabs().unwrap().unwrap();
    let tab = &saved.query_tabs[0];
    assert_eq!(
        (tab.name.as_str(), tab.query.as_str()),
        ("Mine", "SELECT 7")
    );
    assert_eq!(saved.active_tab, tab.id);
    cx.update(|window, cx| {
        let reopened = cx.new(|cx| Workspace::new(Storage::new(&dir), window, cx));
        let view = reopened
            .read(cx)
            .active_view()
            .expect("the saved tab is active");
        assert_eq!(view.read(cx).sql(cx), "SELECT 7");
        assert_eq!(reopened.read(cx).tabs[0].name.as_ref(), "Mine");
    });

    // A new window reconnects and reopens what was open.
    let session = Storage::new(&dir).session().unwrap();
    assert_eq!(session.active_server_names, std::slice::from_ref(&name));
    assert_eq!(session.expanded_database_ids, [format!("{name}:{db}")]);
    let reopened =
        cx.update(|window, cx| cx.new(|cx| Workspace::new(Storage::new(&dir), window, cx)));
    wait(cx, "the restored connection", |cx| {
        cx.read(|cx| {
            reopened
                .read(cx)
                .sessions
                .get(&name)
                .is_some_and(|s| s.expanded.contains(&db) && s.tables.contains_key(&db))
        })
    });

    // The tree folds, lists the tables by size, and every connection closes together.
    let line = Node::Connection {
        name: name.clone(),
        connected: true,
    };
    let has_tables = |cx: &mut VisualTestContext| {
        cx.read(|cx| {
            reopened
                .read(cx)
                .nodes
                .iter()
                .any(|n| matches!(n, Node::Table { .. }))
        })
    };
    assert!(has_tables(cx));
    cx.update(|window, cx| {
        reopened.update(cx, |this, cx| {
            this.tree_action(&line, TreeAction::SortBySize, window, cx)
        })
    });
    assert!(cx.read(|cx| reopened.read(cx).sort_by_size));
    assert!(has_tables(cx));
    cx.update(|window, cx| {
        reopened.update(cx, |this, cx| {
            this.tree_action(&line, TreeAction::CollapseAll, window, cx)
        })
    });
    assert!(!has_tables(cx));
    cx.update(|window, cx| {
        reopened.update(cx, |this, cx| {
            this.tree_action(&line, TreeAction::DisconnectAll, window, cx)
        })
    });
    assert!(cx.read(|cx| reopened.read(cx).sessions.is_empty()));

    app.finish();
}

#[gpui::test]
fn manage_data_structure_and_server(cx: &mut TestAppContext) {
    let Some(app) = start(cx, "arumu_ui_manage") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let (name, dir) = (app.name.clone(), app.dir.clone());
    let db = app.db.clone();

    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_database(name.clone(), db.clone(), window, cx);
            this.open_table(name.clone(), db.clone(), "people".into(), window, cx);
        })
    });
    let data = cx.read(|cx| workspace.read(cx).data.clone());
    let rows = {
        let data = data.clone();
        move |cx: &mut VisualTestContext, count: usize| {
            cx.read(|cx| {
                !data.read(cx).loading
                    && data.read(cx).grid.read(cx).delegate().data.rows.len() == count
            })
        }
    };
    wait(cx, "the rows", |cx| rows(cx, 3));

    // Insert a row through the form.
    let form =
        cx.update(|window, cx| data.update(cx, |this, cx| this.open_insert(window, cx).unwrap()));
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            form.type_into("id", "4", window, cx);
            form.type_into("name", "CONCAT('d', 'i')", window, cx);
            form.submit(cx);
        })
    });
    wait(cx, "the inserted row", |cx| rows(cx, 4));

    // Import a CSV file.
    let csv = dir.join("in.csv");
    std::fs::write(&csv, "ID,name\n5,\"e,f\"\n6,\n").unwrap();
    cx.update(|window, cx| data.update(cx, |this, cx| this.open_import(csv, window, cx)));
    wait(cx, "the mapping dialog", |cx| {
        cx.read(|cx| data.read(cx).import_dialog.is_some())
    });
    let dialog = cx.read(|cx| data.read(cx).import_dialog.clone()).unwrap();
    cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.submit(cx)));
    wait(cx, "the imported rows", |cx| rows(cx, 6));

    // Export everything.
    let out = dir.join("out.csv");
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.export(ExportFormat::Csv, true, window, cx)
        })
    });
    cx.simulate_new_path_selection({
        let out = out.clone();
        move |_| Some(out)
    });
    wait(cx, "the exported file", |_| {
        std::fs::read_to_string(&out).is_ok_and(|text| text.lines().count() == 7)
    });
    assert!(
        std::fs::read_to_string(&out)
            .unwrap()
            .contains("4,di\n5,\"e,f\"\n6,\n")
    );
    cx.update(|window, cx| window.close_all_dialogs(cx));

    // The structure of the selected table, and a change to it.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.activate(View::Structure, window, cx))
    });
    let structure = cx.read(|cx| workspace.read(cx).structure.clone());
    let columns = {
        let structure = structure.clone();
        move |cx: &mut VisualTestContext, count: usize| {
            cx.read(|cx| {
                !structure.read(cx).loading && structure.read(cx).structure.columns.len() == count
            })
        }
    };
    wait(cx, "the columns", |cx| columns(cx, 2));
    let change = SchemaChange::AddColumn {
        column: ColumnInfo {
            name: "nickname".into(),
            column_type: "varchar(10)".into(),
            nullable: true,
            ..Default::default()
        },
        position: Position::Unchanged,
    };
    cx.update(|window, cx| {
        structure.update(cx, |this, cx| {
            this.request(std::slice::from_ref(&change), window, cx)
        })
    });
    cx.run_until_parked();
    // It is shown before being run.
    assert!(cx.read(|cx| structure.read(cx).structure.columns.len() == 3));
    assert_eq!(cx.read(|cx| structure.read(cx).pending_count()), 1);
    cx.update(|window, cx| structure.update(cx, |this, cx| this.apply(window, cx)));
    wait(cx, "the new column", |cx| {
        columns(cx, 3) && cx.read(|cx| structure.read(cx).pending_count() == 0)
    });
    wait(cx, "the completion names", |cx| {
        cx.read(|cx| {
            let schema = workspace.read(cx).schema.borrow();
            schema
                .iter()
                .any(|(_, c)| c.contains(&"nickname".to_owned()))
        })
    });

    // A column can be moved.
    cx.update(|window, cx| {
        structure.update(cx, |this, cx| {
            this.move_column(2, true, window, cx);
            this.apply(window, cx);
        })
    });
    wait(cx, "the new order", |cx| {
        cx.read(|cx| {
            let structure = structure.read(cx);
            let names = structure.structure.columns.iter().map(|c| c.name.as_str());
            !structure.loading
                && structure.pending_count() == 0
                && names.eq(["id", "nickname", "name"])
        })
    });

    // The partitions of a table show, and a table without any has none.
    let driver = driver_of(cx, &workspace, &name);
    execute(
        cx,
        &driver,
        vec![format!(
            "CREATE TABLE `{db}`.parted (id INT, year INT) PARTITION BY RANGE (year) \
             (PARTITION a VALUES LESS THAN (10), PARTITION b VALUES LESS THAN MAXVALUE)"
        )],
    );
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_table(name.clone(), db.clone(), "parted".into(), window, cx)
        })
    });
    wait(cx, "the partitions", |cx| {
        cx.read(|cx| {
            let s = structure.read(cx);
            !s.loading && s.structure.partitions.len() == 2
        })
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_table(name.clone(), db.clone(), "people".into(), window, cx)
        })
    });
    wait(cx, "the table without partitions", |cx| {
        cx.read(|cx| {
            let s = structure.read(cx);
            !s.loading && s.structure.partitions.is_empty() && s.structure.columns.len() == 3
        })
    });

    // The options of the table show, and a change to them is prepared, shown and applied.
    let options = cx.read(|cx| structure.read(cx).structure.options.clone());
    let old = options.expect("MariaDB has options on a table");
    assert!(old.engine.is_some() && old.comment.is_some());
    let new = arumu_core::TableOptions {
        comment: Some("people of the test".into()),
        ..old.clone()
    };
    cx.update(|window, cx| {
        structure.update(cx, |this, cx| {
            this.request(&[SchemaChange::SetOptions { old, new }], window, cx)
        })
    });
    assert_eq!(cx.read(|cx| structure.read(cx).pending_count()), 1);
    assert_eq!(
        cx.read(|cx| structure
            .read(cx)
            .structure
            .options
            .clone()
            .unwrap()
            .comment),
        Some("people of the test".to_owned())
    );
    cx.update(|window, cx| structure.update(cx, |this, cx| this.apply(window, cx)));
    wait(cx, "the options to be saved", |cx| {
        cx.read(|cx| {
            let structure = structure.read(cx);
            !structure.loading && structure.pending_count() == 0
        })
    });
    assert_eq!(
        cx.read(|cx| structure
            .read(cx)
            .structure
            .options
            .clone()
            .unwrap()
            .comment),
        Some("people of the test".to_owned())
    );

    // A check is prepared, shown with the pending changes, applied and found again.
    let check = arumu_core::CheckConstraint {
        name: "named".into(),
        expression: "`id` > 0".into(),
    };
    cx.update(|window, cx| {
        structure.update(cx, |this, cx| {
            this.request(&[SchemaChange::AddCheck(check)], window, cx)
        })
    });
    assert_eq!(cx.read(|cx| structure.read(cx).structure.checks.len()), 1);
    cx.update(|window, cx| structure.update(cx, |this, cx| this.apply(window, cx)));
    wait(cx, "the check to be saved", |cx| {
        cx.read(|cx| {
            let structure = structure.read(cx);
            !structure.loading
                && structure.pending_count() == 0
                && structure.structure.checks.len() == 1
        })
    });
    assert_eq!(
        cx.read(|cx| structure.read(cx).structure.checks[0].name.clone()),
        "named"
    );

    // Server views.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.activate(View::Processes, window, cx))
    });
    let processes = cx.read(|cx| workspace.read(cx).processes.clone());
    wait(cx, "the processes", |cx| {
        cx.read(|cx| {
            !processes
                .read(cx)
                .grid
                .read(cx)
                .delegate()
                .data
                .rows
                .is_empty()
        })
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.activate(View::Variables, window, cx))
    });
    let variables = cx.read(|cx| workspace.read(cx).variables.clone());
    wait(cx, "the variables", |cx| {
        cx.read(|cx| {
            !variables
                .read(cx)
                .grid
                .read(cx)
                .delegate()
                .data
                .rows
                .is_empty()
        })
    });

    // Completion while typing in a query tab.
    cx.update(|window, cx| {
        let id = workspace.read(cx).tabs[0].id.clone();
        workspace.update(cx, |this, cx| this.activate(View::Query(id), window, cx))
    });
    let query = cx.read(|cx| workspace.read(cx).active_view()).unwrap();
    cx.simulate_input("SELECT * FROM peo");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    // The test keyboard also types a newline for Enter, which a real one does not.
    assert_eq!(
        cx.read(|cx| query.read(cx).sql(cx)).trim_end(),
        "SELECT * FROM people"
    );

    // Explain, then cancel a slow query.
    let finished = {
        let query = query.clone();
        move |cx: &mut VisualTestContext| {
            cx.read(|cx| !query.read(cx).running && !query.read(cx).messages.is_empty())
        }
    };
    cx.update(|window, cx| query.update(cx, |this, cx| this.explain(window, cx)));
    wait(cx, "the plan", &finished);
    assert_eq!(cx.read(|cx| query.read(cx).results.len()), 1);
    assert!(Storage::new(&dir).history().unwrap().is_empty());

    cx.update(|window, cx| {
        query.update(cx, |this, cx| {
            this.editor
                .update(cx, |e, cx| e.set_value("SELECT SLEEP(30)", window, cx));
            this.run_all(window, cx);
        })
    });
    // Starts the script, then gives the server time to be running it.
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(500));
    cx.update(|window, cx| query.update(cx, |this, cx| this.cancel(window, cx)));
    // Depending on the server, a cancelled SLEEP returns a row or an error.
    wait(cx, "the cancelled query", |cx| {
        cx.read(|cx| !query.read(cx).running)
    });

    // Side panels.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_panel(Panel::Snippets, window, cx)
        })
    });
    let snippets = cx.read(|cx| workspace.read(cx).snippets.clone());
    cx.update(|window, cx| snippets.update(cx, |this, cx| this.add("one", "SELECT 1", window, cx)));
    cx.run_until_parked();
    assert_eq!(Storage::new(&dir).snippets().unwrap()[0].name, "one");
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.toggle_panel(Panel::Log, window, cx))
    });
    cx.run_until_parked();

    // Settings take effect at once: the new shortcut replaces the old one.
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.open_settings(window, cx)));
    cx.run_until_parked();
    let mut settings = Settings {
        language: "es".into(),
        theme: "dark".into(),
        menu_density: "compact".into(),
        ..Default::default()
    };
    settings.hotkeys.new_tab = "Ctrl+Y".into();
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.apply_settings(settings.clone(), window, cx)
        })
    });
    cx.run_until_parked();
    assert_eq!(Storage::new(&dir).settings().unwrap(), settings);
    let tabs = |cx: &mut VisualTestContext| cx.read(|cx| workspace.read(cx).tabs.len());
    cx.simulate_keystrokes("ctrl-t");
    assert_eq!(tabs(cx), 1);
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(tabs(cx), 2);
    // The editor options reach the tabs there are, and those made afterwards.
    let editor = Settings {
        no_wrap: true,
        show_whitespace: true,
        tab_width: 4,
        ..settings.clone()
    };
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.apply_settings(editor.clone(), window, cx)
        })
    });
    cx.simulate_keystrokes("ctrl-y");
    cx.read(|cx| {
        let this = workspace.read(cx);
        assert_eq!(this.tabs.len(), 3);
        for tab in &this.tabs {
            let view = tab.view.read(cx);
            assert!(!view.wrap && view.whitespace);
        }
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.apply_settings(settings.clone(), window, cx)
        })
    });
    cx.read(|cx| {
        assert!(workspace.read(cx).tabs.iter().all(|t| t.view.read(cx).wrap));
    });
    crate::settings::apply_language(&Settings {
        language: "en".into(),
        ..Default::default()
    });

    app.finish();
}

/// Needs no server, so it runs everywhere.
#[gpui::test]
fn add_and_browse_an_sqlite_file(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = std::env::temp_dir().join(format!("arumu-ui-sqlite-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notes.sqlite");
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::settings::bind_keys(None, &Default::default(), cx);
    });
    let mut workspace: Option<Entity<Workspace>> = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(Storage::new(&dir), window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();

    // The form, switched to SQLite, saves and connects.
    let form = cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.open_form(None, None, window, cx));
        workspace.read(cx).form.clone().unwrap()
    });
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            form.pick_engine(2, window, cx);
            form.fill_file("local", &file.to_string_lossy(), window, cx);
            form.mark("scratch", 4, true, window, cx);
            form.set_limits("7", "PRAGMA cache_size = 2000", window, cx);
            form.submit(cx);
        })
    });
    wait(cx, "the connection", |cx| {
        cx.read(|cx| workspace.read(cx).sessions.contains_key("local"))
    });
    let saved = Storage::new(&dir).connections().unwrap();
    assert_eq!(saved[0].engine, "sqlite");
    // The comment, the colour (the fourth of the palette) and the startup flag are kept.
    assert_eq!(
        (
            saved[0].comment(),
            saved[0].color(),
            saved[0].connects_on_start()
        ),
        (Some("scratch"), Some("blue"), true)
    );
    assert_eq!(saved[0].config.query_timeout, Some(7));
    assert_eq!(
        saved[0].config.startup_script.as_deref(),
        Some("PRAGMA cache_size = 2000")
    );
    // A connection that connects on start opens when the application restores its session.
    cx.update(|_, cx| workspace.update(cx, |this, cx| this.disconnect("local", cx)));
    cx.read(|cx| assert!(!workspace.read(cx).sessions.contains_key("local")));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.restore_connections(&Default::default(), window, cx)
        })
    });
    wait(cx, "the connection that opens on start", |cx| {
        cx.read(|cx| workspace.read(cx).sessions.contains_key("local"))
    });

    let driver = cx.read(|cx| workspace.read(cx).sessions["local"].driver.clone());
    let script = [
        "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT)",
        "INSERT INTO notes VALUES (1, 'hi')",
    ]
    .map(String::from);
    execute(cx, &driver, script.to_vec());

    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_database("local".into(), "main".into(), window, cx);
            this.open_table("local".into(), "main".into(), "notes".into(), window, cx);
        })
    });
    let data = cx.read(|cx| workspace.read(cx).data.clone());
    wait(cx, "the rows", |cx| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len() == 1)
    });
    cx.update(|window, cx| data.update(cx, |this, cx| this.edit_cell(0, 1, window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.close_all_dialogs(cx));

    // Rows are written in the other formats: the page, the marked rows and every row.
    {
        use crate::data_view::Scope;
        use arumu_core::format::{Output, RowFormat};
        execute(
            cx,
            &driver,
            vec!["INSERT INTO notes VALUES (2, 'two')".into()],
        );
        cx.update(|window, cx| data.update(cx, |this, cx| this.load(window, cx)));
        wait(cx, "two rows", |cx| {
            cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len() == 2)
        });
        // With row numbers on, the grid has a column of them before those of the data, and the
        // columns of the data are still found.
        crate::display::set(&Settings {
            row_numbers: true,
            bold_keys: true,
            ..Default::default()
        });
        cx.update(|window, cx| data.update(cx, |this, cx| this.load(window, cx)));
        wait(cx, "the numbered rows", |cx| {
            cx.read(|cx| data.read(cx).grid.read(cx).delegate().lead() == 1)
        });
        cx.read(|cx| {
            let grid = data.read(cx).grid.read(cx);
            let delegate = grid.delegate();
            assert_eq!(delegate.data_column(0), None);
            assert_eq!(delegate.data_column(2), Some(1));
            assert!(delegate.keys.contains("id"), "{:?}", delegate.keys);
        });
        crate::display::set(&Settings::default());
        cx.update(|window, cx| data.update(cx, |this, cx| this.load(window, cx)));
        wait(cx, "the plain rows", |cx| {
            cx.read(|cx| data.read(cx).grid.read(cx).delegate().lead() == 0)
        });
        // A cell is filled from a file, written to one, and put back.
        let body = |cx: &mut VisualTestContext| {
            cx.read(
                |cx| match &data.read(cx).grid.read(cx).delegate().data.rows[0][1] {
                    Value::Text(t) => t.to_string(),
                    other => format!("{other:?}"),
                },
            )
        };
        let file = dir.join("memo.txt");
        std::fs::write(&file, "from a file\nsecond line").unwrap();
        cx.update(|window, cx| {
            data.update(cx, |this, cx| {
                this.set_from_file(0, 1, file.clone(), window, cx)
            })
        });
        wait(cx, "the cell to take the file", |cx| {
            body(cx) == "from a file\nsecond line"
        });
        let saved = dir.join("saved.txt");
        cx.update(|window, cx| {
            data.update(cx, |this, cx| {
                this.write_cell(0, 1, saved.clone(), window, cx)
            })
        });
        wait(cx, "the cell to be written", |_| saved.exists());
        cx.run_until_parked();
        assert_eq!(
            std::fs::read_to_string(&saved).unwrap(),
            "from a file\nsecond line"
        );
        std::fs::write(&file, "hi").unwrap();
        cx.update(|window, cx| {
            data.update(cx, |this, cx| {
                this.set_from_file(0, 1, file.clone(), window, cx)
            })
        });
        wait(cx, "the cell to be put back", |cx| body(cx) == "hi");
        let out = dir.join("exported");
        std::fs::create_dir_all(&out).unwrap();
        let write = |cx: &mut VisualTestContext, format, scope, name: &str| {
            let path = out.join(name);
            cx.update(|window, cx| {
                data.update(cx, |this, cx| {
                    this.write_as(format, scope, path.clone(), window, cx)
                })
            });
            wait(cx, "the file", |_| path.exists());
            cx.run_until_parked();
            std::fs::read_to_string(path).unwrap()
        };
        let json = write(cx, Output::Text(RowFormat::Json), Scope::Page, "page.json");
        assert!(
            json.contains("\"hi\"") && json.contains("\"two\""),
            "{json}"
        );
        cx.update(|window, cx| {
            data.update(cx, |this, cx| {
                this.grid
                    .update(cx, |grid, _| grid.delegate_mut().marked.insert(1));
                let _ = (window, cx);
            })
        });
        let md = write(
            cx,
            Output::Text(RowFormat::Markdown),
            Scope::Marked,
            "marked.md",
        );
        assert!(md.contains("two") && !md.contains("hi"), "{md}");
        let xml = write(cx, Output::Text(RowFormat::Xml), Scope::All, "all.xml");
        assert!(xml.contains("hi") && xml.contains("two"), "{xml}");
        // The workbook is a zip, which starts with PK.
        cx.update(|window, cx| {
            let path = out.join("all.xlsx");
            data.update(cx, |this, cx| {
                this.write_as(Output::Xlsx, Scope::All, path, window, cx)
            })
        });
        wait(cx, "the workbook", |_| out.join("all.xlsx").exists());
        cx.run_until_parked();
        let book = std::fs::read(out.join("all.xlsx")).unwrap();
        assert_eq!(&book[..2], b"PK");
        cx.update(|_, cx| {
            data.update(cx, |this, cx| {
                this.grid
                    .update(cx, |grid, _| grid.delegate_mut().marked.clear())
            })
        });
        execute(cx, &driver, vec!["DELETE FROM notes WHERE id = 2".into()]);
        cx.update(|window, cx| data.update(cx, |this, cx| this.load(window, cx)));
        wait(cx, "one row again", |cx| {
            cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len() == 1)
        });
    }

    // With the rows set to reload by themselves, a row written elsewhere turns up; stopped, not.
    cx.update(|window, cx| data.update(cx, |this, cx| this.set_auto_refresh(5, window, cx)));
    execute(
        cx,
        &driver,
        vec!["INSERT INTO notes VALUES (2, 'later')".into()],
    );
    cx.executor().advance_clock(Duration::from_secs(6));
    wait(cx, "the rows to reload", |cx| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len() == 2)
    });
    cx.update(|window, cx| data.update(cx, |this, cx| this.set_auto_refresh(0, window, cx)));
    execute(cx, &driver, vec!["DELETE FROM notes WHERE id = 2".into()]);
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(data.read(cx).grid.read(cx).delegate().data.rows.len(), 2));
    cx.update(|window, cx| data.update(cx, |this, cx| this.load(window, cx)));
    wait(cx, "the rows to go back", |cx| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len() == 1)
    });

    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.activate(View::Structure, window, cx))
    });
    let structure = cx.read(|cx| workspace.read(cx).structure.clone());
    wait(cx, "the columns", |cx| {
        cx.read(|cx| !structure.read(cx).loading && structure.read(cx).structure.columns.len() == 2)
    });

    // The columns are drawn, a click picks one and another click picks none.
    cx.run_until_parked();
    let line = cx.debug_bounds("column-1").expect("the column is drawn");
    cx.simulate_click(line.center(), Modifiers::default());
    assert_eq!(cx.read(|cx| structure.read(cx).selected()), Some(1));
    cx.run_until_parked();
    cx.simulate_click(line.center(), Modifiers::default());
    assert_eq!(cx.read(|cx| structure.read(cx).selected()), None);

    // The second change is wrong, so neither is made.
    let add = SchemaChange::AddColumn {
        column: ColumnInfo {
            name: "extra".into(),
            column_type: "text".into(),
            nullable: true,
            ..Default::default()
        },
        position: Position::Unchanged,
    };
    cx.update(|window, cx| {
        structure.update(cx, |this, cx| {
            this.request(&[add.clone(), add.clone()], window, cx);
            this.apply(window, cx);
        })
    });
    wait(cx, "the failure", |cx| {
        cx.read(|cx| !structure.read(cx).loading && structure.read(cx).structure.columns.len() == 4)
    });
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| structure.read(cx).pending_count()), 2);
    cx.update(|window, cx| {
        structure.update(cx, |this, cx| {
            this.undo(cx);
            this.apply(window, cx);
        })
    });
    wait(cx, "the column", |cx| {
        cx.read(|cx| {
            let structure = structure.read(cx);
            !structure.loading
                && structure.pending_count() == 0
                && structure.structure.columns.len() == 3
        })
    });

    // A pinned tab goes to the front and stays when it is closed.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.add_tab(window, cx);
            let last = this.tabs.last().unwrap().id.clone();
            this.toggle_pin(&last, cx);
            assert_eq!(this.tabs[0].id, last);
            this.close_tab(&last, window, cx);
            assert!(this.tabs.iter().any(|t| t.id == last), "a pinned tab stays");
            this.toggle_pin(&last, cx);
            assert!(!this.tabs[0].pinned);
        })
    });
    // A column that refers to another table offers the rows of that table to pick from.
    execute(
        cx,
        &driver,
        vec![
            "CREATE TABLE owners (id INTEGER PRIMARY KEY, name TEXT)".into(),
            "INSERT INTO owners VALUES (1, 'ana'), (2, 'bo')".into(),
            "CREATE TABLE cats (id INTEGER PRIMARY KEY, owner_id INTEGER REFERENCES owners(id))"
                .into(),
            "INSERT INTO cats VALUES (1, 2)".into(),
        ],
    );
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_table("local".into(), "main".into(), "cats".into(), window, cx)
        })
    });
    wait(cx, "the cats", |cx| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len() == 1)
    });
    cx.update(|window, cx| data.update(cx, |this, cx| this.edit_cell(0, 1, window, cx)));
    wait(cx, "the lookup", |cx| {
        cx.read(|cx| data.read(cx).lookup_subscription.is_some())
    });
    cx.update(|window, cx| assert!(window.has_active_dialog(cx)));
    cx.update(|window, cx| window.close_all_dialogs(cx));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_table("local".into(), "main".into(), "notes".into(), window, cx)
        })
    });
    wait(cx, "the notes again", |cx| {
        cx.read(|cx| {
            let d = data.read(cx);
            !d.loading
                && d.grid
                    .read(cx)
                    .delegate()
                    .data
                    .columns
                    .contains(&"body".to_owned())
        })
    });
    // A date column has a calendar in its editor, and a plain one has none.
    execute(
        cx,
        &driver,
        vec![
            "CREATE TABLE events (id INTEGER PRIMARY KEY, day DATE)".into(),
            "INSERT INTO events VALUES (1, '2024-03-09')".into(),
        ],
    );
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_table("local".into(), "main".into(), "events".into(), window, cx)
        })
    });
    wait(cx, "the events", |cx| {
        cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows.len() == 1)
    });
    cx.update(|window, cx| data.update(cx, |this, cx| this.edit_cell(0, 1, window, cx)));
    cx.run_until_parked();
    cx.read(|cx| assert!(data.read(cx).calendar_subscription.is_some()));
    cx.update(|window, cx| window.close_all_dialogs(cx));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_table("local".into(), "main".into(), "notes".into(), window, cx)
        })
    });
    wait(cx, "the notes once more", |cx| {
        cx.read(|cx| {
            let d = data.read(cx);
            !d.loading
                && d.grid
                    .read(cx)
                    .delegate()
                    .data
                    .columns
                    .contains(&"body".to_owned())
        })
    });
    // SQLite rebuilds the table to change the type of a column, and keeps the rows.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.activate(View::Structure, window, cx))
    });
    let structure = cx.read(|cx| workspace.read(cx).structure.clone());
    wait(cx, "the structure of the notes", |cx| {
        cx.read(|cx| {
            let s = structure.read(cx);
            !s.loading && s.structure.columns.iter().any(|c| c.name == "body")
        })
    });
    let rows_before = count_rows(cx, &driver, "notes");
    let old = cx.read(|cx| {
        let s = structure.read(cx);
        s.structure
            .columns
            .iter()
            .find(|c| c.name == "body")
            .cloned()
            .unwrap()
    });
    let change = SchemaChange::ModifyColumn {
        column: ColumnInfo {
            column_type: "VARCHAR(80)".into(),
            ..old.clone()
        },
        old,
        position: Position::Unchanged,
    };
    cx.update(|window, cx| {
        structure.update(cx, |this, cx| {
            this.request(std::slice::from_ref(&change), window, cx);
            this.apply(window, cx)
        })
    });
    wait(cx, "the new type", |cx| {
        cx.read(|cx| {
            let s = structure.read(cx);
            let body = s.structure.columns.iter().find(|c| c.name == "body");
            !s.loading
                && s.pending_count() == 0
                && body.is_some_and(|c| c.column_type == "VARCHAR(80)")
        })
    });
    assert_eq!(count_rows(cx, &driver, "notes"), rows_before);
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.activate(View::Data, window, cx)));

    // Edits can be kept, shown as if made, and posted together or dropped.
    let body = |cx: &mut VisualTestContext| {
        cx.read(|cx| {
            let d = data.read(cx);
            let grid = d.grid.read(cx);
            let column = grid
                .delegate()
                .data
                .columns
                .iter()
                .position(|c| c == "body");
            let row = grid.delegate().data.rows.first().cloned();
            (column, row)
        })
    };
    let (Some(at), Some(first)) = body(cx) else {
        panic!("the notes have no rows or no body")
    };
    let key = vec![("id".to_owned(), first[0].clone())];
    cx.update(|_, cx| {
        data.update(cx, |this, _| {
            this.batch = true;
            this.skip_update = true;
        })
    });
    let edit = RowEdit::Update {
        key: key.clone(),
        column: "body".into(),
        value: CellValue::Value(Value::text("batched hi")),
    };
    cx.update(|window, cx| data.update(cx, |this, cx| this.confirm(edit, window, cx)));
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| data.read(cx).queued.len()), 1);
    assert_eq!(body(cx).1.unwrap()[at], Value::text("batched hi"));
    assert_eq!(
        count_rows(cx, &driver, "notes WHERE body = 'batched hi'"),
        0
    );
    // It still shows after the rows are read again.
    cx.update(|window, cx| data.update(cx, |this, cx| this.load(window, cx)));
    wait(cx, "the rows again", |cx| {
        cx.read(|cx| !data.read(cx).loading)
            && body(cx)
                .1
                .is_some_and(|r| r[at] == Value::text("batched hi"))
    });
    assert!(cx.read(|cx| {
        let d = data.read(cx);
        d.grid.read(cx).delegate().marks.changed.contains(&(0, at))
    }));
    cx.update(|window, cx| data.update(cx, |this, cx| this.post(window, cx)));
    wait(cx, "the post", |cx| {
        cx.read(|cx| data.read(cx).queued.is_empty())
            && count_rows(cx, &driver, "notes WHERE body = 'batched hi'") == 1
    });
    // What is dropped never reaches the table.
    let edit = RowEdit::Delete { key };
    cx.update(|window, cx| data.update(cx, |this, cx| this.confirm(edit, window, cx)));
    cx.run_until_parked();
    assert!(cx.read(|cx| {
        let d = data.read(cx);
        d.grid.read(cx).delegate().marks.removed.contains(&0)
    }));
    let before = count_rows(cx, &driver, "notes");
    cx.update(|window, cx| data.update(cx, |this, cx| this.discard(window, cx)));
    wait(cx, "the rows after dropping", |cx| {
        cx.read(|cx| {
            let d = data.read(cx);
            !d.loading && d.queued.is_empty() && d.grid.read(cx).delegate().marks.removed.is_empty()
        })
    });
    assert_eq!(count_rows(cx, &driver, "notes"), before);
    cx.update(|_, cx| {
        data.update(cx, |this, _| {
            this.batch = false;
            this.skip_update = false;
        })
    });

    // Files become rows: bytes in one column, the name in another.
    execute(
        cx,
        &driver,
        vec!["CREATE TABLE files (id INTEGER PRIMARY KEY, name TEXT, data BLOB)".into()],
    );
    let (one, two) = (dir.join("one.bin"), dir.join("two.bin"));
    std::fs::write(&one, [0u8, 1, 2, 255]).unwrap();
    std::fs::write(&two, [9u8; 3]).unwrap();
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_insert_files("local", "main", "files", vec![one, two], window, cx)
        })
    });
    wait(cx, "the files dialog", |cx| {
        cx.read(|cx| workspace.read(cx).insert_files.is_some())
    });
    let inserting = cx.read(|cx| workspace.read(cx).insert_files.clone().unwrap());
    cx.update(|window, cx| {
        inserting.update(cx, |this, cx| {
            this.pick(2, 2, window, cx);
            this.insert(window, cx)
        })
    });
    wait(cx, "the files to be added", |cx| {
        cx.read(|cx| inserting.read(cx).outcome.is_some())
    });
    cx.read(|cx| assert_eq!(inserting.read(cx).outcome.clone(), Some(Ok(2))));
    assert_eq!(
        count_rows(
            cx,
            &driver,
            "files WHERE length(data) = 4 AND name = 'one.bin'"
        ),
        1
    );
    cx.update(|window, cx| window.close_all_dialogs(cx));
    // Text is looked for in every table, and the table that holds it opens with it as filter.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let database = Node::Database {
                connection: "local".into(),
                name: "main".into(),
                expanded: true,
            };
            this.tree_action(&database, TreeAction::FindText, window, cx)
        })
    });
    cx.run_until_parked();
    let finder = cx.read(|cx| workspace.read(cx).find_text.clone().unwrap());
    cx.update(|window, cx| {
        finder.update(cx, |this, cx| {
            this.type_text("hi", window, cx);
            this.search(window, cx)
        })
    });
    wait(cx, "the search", |cx| {
        cx.read(|cx| finder.read(cx).hits.is_some())
    });
    cx.read(|cx| {
        let (needle, hits) = finder.read(cx).hits.clone().unwrap();
        assert_eq!(needle, "hi");
        assert!(
            hits.iter()
                .any(|h| h.table == "notes" && h.column == "body" && h.rows == 1),
            "{hits:?}"
        );
    });
    cx.update(|_, cx| {
        finder.update(cx, |_, cx| {
            cx.emit(crate::find_text::OpenHit {
                table: "notes".into(),
                needle: "hi".into(),
            })
        })
    });
    cx.run_until_parked();
    cx.read(|cx| {
        assert_eq!(
            workspace.read(cx).data.read(cx).filter.read(cx).value(),
            "hi"
        );
    });
    cx.update(|window, cx| window.close_all_dialogs(cx));
    // The details of the tables open in a dialog.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let database = Node::Database {
                connection: "local".into(),
                name: "main".into(),
                expanded: true,
            };
            this.tree_action(&database, TreeAction::TableDetails, window, cx)
        })
    });
    cx.run_until_parked();
    wait(cx, "the table details", |cx| {
        cx.update(|window, cx| window.has_active_dialog(cx))
    });
    cx.update(|window, cx| window.close_dialog(cx));
    // The tree menu writes the name of the table, quoted, in the query tab.
    let line = Node::Table {
        connection: "local".into(),
        database: "main".into(),
        name: "notes".into(),
        size: 0,
        view: false,
    };
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.add_tab(window, cx);
            this.tree_action(&line, TreeAction::InsertName, window, cx)
        })
    });
    cx.read(|cx| {
        let view = workspace.read(cx).active_view().unwrap();
        assert_eq!(
            view.read(cx).editor.read(cx).value().to_string(),
            "\"notes\""
        );
    });
    // The tree menu copies the CREATE statement and the name of the table.
    let line = Node::Table {
        connection: "local".into(),
        database: "main".into(),
        name: "notes".into(),
        size: 0,
        view: false,
    };
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&line, TreeAction::CopyCreate, window, cx)
        })
    });
    wait(cx, "the CREATE statement", |cx| {
        cx.read(|cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| text.contains("CREATE TABLE") && text.contains("notes"))
        })
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&line, TreeAction::CopyName, window, cx)
        })
    });
    assert_eq!(
        cx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("notes".to_owned())
    );
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&line, TreeAction::OpenData, window, cx)
        })
    });
    assert!(cx.read(|cx| workspace.read(cx).view == View::Data));

    // Generating a statement opens a tab with it, over the columns of the table.
    let tabs = cx.read(|cx| workspace.read(cx).tabs.len());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&line, TreeAction::Generate(Template::Insert), window, cx)
        })
    });
    wait(cx, "the generated tab", |cx| {
        cx.read(|cx| workspace.read(cx).tabs.len() == tabs + 1)
    });
    let query = cx.read(|cx| workspace.read(cx).active_view()).unwrap();
    let sql = cx.read(|cx| query.read(cx).sql(cx));
    assert!(
        sql.starts_with("INSERT INTO \"notes\" (") && sql.contains("VALUES ("),
        "{sql}"
    );

    // A script file runs without being opened, with its progress; a failure stops it.
    let script = std::env::temp_dir().join(format!("arumu-ui-run-{}.sql", std::process::id()));
    let run_file = |cx: &mut VisualTestContext, text: &str| {
        std::fs::write(&script, text).unwrap();
        let path = script.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.run_script_file("local", "main", path, window, cx)
            })
        });
        wait(cx, "the file to run", |cx| {
            cx.read(|cx| {
                workspace.read(cx).file_run.as_ref().is_some_and(|run| {
                    matches!(run.read(cx).state, crate::run_file::State::Finished { .. })
                })
            })
        });
        cx.read(|cx| workspace.read(cx).file_run.clone().unwrap())
    };
    let run = run_file(
        cx,
        "CREATE TABLE ran (n INTEGER);\nINSERT INTO ran VALUES (1);\n-- a note\nINSERT INTO ran VALUES (2);",
    );
    cx.read(|cx| {
        let run = run.read(cx);
        assert_eq!(run.done(), 3);
        assert!(matches!(
            run.state,
            crate::run_file::State::Finished { failure: None, .. }
        ));
    });
    cx.update(|window, cx| window.close_dialog(cx));
    let run = run_file(
        cx,
        "INSERT INTO ran VALUES (3);\nINSERT INTO nope VALUES (1);\nINSERT INTO ran VALUES (4);",
    );
    cx.read(|cx| {
        let run = run.read(cx);
        assert_eq!(run.done(), 2);
        assert!(matches!(
            &run.state,
            crate::run_file::State::Finished { failure: Some((sql, _)), .. } if sql.contains("nope")
        ));
    });
    std::fs::remove_file(&script).unwrap();

    // A database is exported as a script: the tables chosen, structure and data.
    cx.update(|window, cx| window.close_dialog(cx));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.open_export("local", "main", window, cx))
    });
    wait(cx, "the export window", |cx| {
        cx.read(|cx| workspace.read(cx).database_export.is_some())
    });
    let export = cx.read(|cx| workspace.read(cx).database_export.clone().unwrap());
    let dump = std::env::temp_dir().join(format!("arumu-ui-dump-{}.sql", std::process::id()));
    let path = dump.clone();
    cx.update(|window, cx| {
        export.update(cx, |export, cx| {
            export.only(&["ran"]);
            export.set_options(true, true, true);
            export.start(crate::export_db::Target::File(path), window, cx)
        })
    });
    wait(cx, "the export", |cx| {
        cx.read(|cx| matches!(export.read(cx).state, crate::export_db::State::Done(_)))
    });
    cx.read(|cx| {
        assert!(matches!(
            export.read(cx).state,
            crate::export_db::State::Done(Ok(3))
        ));
    });
    let text = std::fs::read_to_string(&dump).unwrap();
    assert!(text.contains("DROP TABLE IF EXISTS \"ran\""), "{text}");
    assert!(
        text.contains("CREATE TABLE ran") && text.contains("INSERT INTO \"ran\""),
        "{text}"
    );
    assert!(!text.contains("notes"), "{text}");
    std::fs::remove_file(&dump).unwrap();

    // The same, to the clipboard and to a file for each table.
    for folder in [false, true] {
        cx.update(|window, cx| window.close_dialog(cx));
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.open_export("local", "main", window, cx))
        });
        cx.run_until_parked();
        wait(cx, "the export window", |cx| {
            cx.read(|cx| workspace.read(cx).database_export.is_some())
        });
        let export = cx.read(|cx| workspace.read(cx).database_export.clone().unwrap());
        let out = dir.join("per-table");
        std::fs::create_dir_all(&out).unwrap();
        let target = if folder {
            crate::export_db::Target::Folder(out.clone())
        } else {
            crate::export_db::Target::Clipboard
        };
        cx.update(|window, cx| {
            export.update(cx, |export, cx| {
                export.only(&["notes", "ran"]);
                export.set_options(true, true, false);
                export.start(target, window, cx)
            })
        });
        wait(cx, "the export", |cx| {
            cx.read(|cx| matches!(export.read(cx).state, crate::export_db::State::Done(_)))
        });
        cx.read(|cx| {
            if let crate::export_db::State::Done(result) = &export.read(cx).state {
                assert!(result.is_ok(), "{result:?}");
            }
        });
        if folder {
            let one = std::fs::read_to_string(out.join("ran.sql")).unwrap();
            assert!(
                one.contains("INSERT INTO \"ran\"") && !one.contains("notes"),
                "{one}"
            );
            assert!(out.join("notes.sql").exists());
        } else {
            let copied = cx.read(|cx| cx.read_from_clipboard().and_then(|i| i.text()));
            let copied = copied.unwrap();
            assert!(
                copied.contains("CREATE TABLE ran") && copied.contains("notes"),
                "{copied}"
            );
        }
    }

    // The server information opens in a dialog.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.open_server_info("local", window, cx))
    });
    cx.run_until_parked();
    cx.update(|window, cx| assert!(window.has_active_dialog(cx)));
    cx.update(|window, cx| window.close_dialog(cx));

    // Maintenance runs on the tables ticked, and each answers for itself.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_maintenance("local", "main", window, cx)
        })
    });
    wait(cx, "the maintenance window", |cx| {
        cx.read(|cx| workspace.read(cx).maintenance.is_some())
    });
    let maintenance = cx.read(|cx| workspace.read(cx).maintenance.clone().unwrap());
    cx.update(|window, cx| {
        maintenance.update(cx, |this, cx| {
            this.only(&["notes", "ran"]);
            this.run("ANALYZE", window, cx);
        })
    });
    wait(cx, "the maintenance", |cx| {
        cx.read(|cx| maintenance.read(cx).answers.is_some())
    });
    cx.read(|cx| {
        let maintenance = maintenance.read(cx);
        let (operation, answers) = maintenance.answers.as_ref().unwrap();
        assert_eq!(*operation, "ANALYZE");
        let tables: Vec<&str> = answers.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(tables, ["notes", "ran"]);
        assert!(answers.iter().all(|(_, a)| a.is_ok()), "{answers:?}");
        assert!(!maintenance.running);
    });
    cx.update(|window, cx| window.close_dialog(cx));

    // Connections of a file are added to the saved ones; those already there stay.
    let shared = dir.join("shared.json");
    std::fs::write(
        &shared,
        r#"[{"name":"extra","type":"sqlite","config":{"host":"","port":0,"user":"","password":"x","filePath":"/tmp/extra.db"}},
            {"name":"LOCAL","type":"sqlite","config":{"host":"","port":0,"user":""}}]"#,
    )
    .unwrap();
    let path = shared.clone();
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.import_connections(path, window, cx))
    });
    let names: Vec<String> = cx.read(|cx| {
        workspace
            .read(cx)
            .saved
            .iter()
            .map(|c| c.name.clone())
            .collect()
    });
    assert_eq!(names, ["local", "extra"]);
    let stored = Storage::new(&dir).connections().unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored[1].config.password.is_none());

    cx.update(|_, cx| workspace.update(cx, |this, cx| this.disconnect("local", cx)));
    cx.run_until_parked();
    remove_dir(&dir);
}

/// Two rows, counting how many get painted, padding rows included.
struct TwoRows {
    painted: usize,
}

impl TableDelegate for TwoRows {
    fn columns_count(&self, _: &GpuiApp) -> usize {
        1
    }

    fn rows_count(&self, _: &GpuiApp) -> usize {
        2
    }

    fn column(&self, _: usize, _: &GpuiApp) -> Column {
        Column::new("value", "value")
    }

    fn render_td(
        &mut self,
        _: usize,
        _: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        Empty
    }

    fn render_last_empty_col(
        &mut self,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        self.painted += 1;
        Empty
    }
}

/// The dialog of a column, in a window of its own.
struct ColumnDialog(Entity<crate::structure_forms::ColumnForm>);

impl Render for ColumnDialog {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

static FAMILIES: [arumu_core::TypeFamily; 1] = [arumu_core::TypeFamily {
    name: "Integer",
    types: &["INT", "VARCHAR"],
}];

/// A column's default is chosen by kind and comes out as SQL; `ON UPDATE` goes in and out.
#[gpui::test]
fn column_defaults_are_chosen_by_kind(cx: &mut TestAppContext) {
    use crate::default_kind::DefaultKind;
    use crate::structure_forms::{ColumnForm, Submitted};
    cx.update(gpui_component::init);
    let column = ColumnInfo {
        name: "seen".into(),
        column_type: "timestamp".into(),
        nullable: true,
        default: Some("'it''s'".into()),
        extra: "DEFAULT_GENERATED on update CURRENT_TIMESTAMP".into(),
        ..Default::default()
    };
    let columns = vec![column];
    let (view, cx) = cx.add_window_view(|window, cx| {
        ColumnDialog(
            cx.new(|cx| ColumnForm::new(&columns, Some(0), None, &FAMILIES, true, window, cx)),
        )
    });
    let form = cx.read(|cx| view.read(cx).0.clone());
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = sent.clone();
    let _watch = cx.update(|_, cx| {
        cx.subscribe(&form, move |_, change: &Submitted, _| {
            if let Some(SchemaChange::ModifyColumn { column, .. }) = change.0.first() {
                log.borrow_mut()
                    .push((column.default.clone(), column.extra.clone()));
            }
        })
    });
    let save = |cx: &mut VisualTestContext, kind, typed: &str, on_update| {
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.set_default(kind, typed, on_update, window, cx);
                form.save(cx);
            })
        });
        cx.run_until_parked();
    };
    // What the column has shows as it is, and saving it again changes nothing.
    cx.update(|_, cx| form.update(cx, |form, cx| form.save(cx)));
    cx.run_until_parked();
    assert_eq!(
        sent.borrow().last().cloned(),
        Some((
            Some("'it''s'".to_owned()),
            "DEFAULT_GENERATED on update CURRENT_TIMESTAMP".to_owned()
        ))
    );
    save(cx, DefaultKind::Text, "o'k", false);
    assert_eq!(
        sent.borrow().last().cloned(),
        Some((Some("'o''k'".to_owned()), "DEFAULT_GENERATED".to_owned()))
    );
    save(cx, DefaultKind::Null, "ignored", true);
    assert_eq!(
        sent.borrow().last().cloned(),
        Some((
            Some("NULL".to_owned()),
            "DEFAULT_GENERATED on update CURRENT_TIMESTAMP".to_owned()
        ))
    );
    save(cx, DefaultKind::Expression, "CURRENT_TIMESTAMP", true);
    assert_eq!(
        sent.borrow().last().map(|(d, _)| d.clone()),
        Some(Some("CURRENT_TIMESTAMP".to_owned()))
    );
    save(cx, DefaultKind::Nothing, "ignored", true);
    assert_eq!(sent.borrow().last().map(|(d, _)| d.clone()), Some(None));
}

struct Striped(Entity<TableState<TwoRows>>);

impl Render for Striped {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        striped_table(&self.0, window, cx)
    }
}

/// The stripes reach the bottom without waiting for an unrelated redraw.
/// How many rows a table has, asked of the server directly.
fn driver_of(cx: &mut VisualTestContext, workspace: &Entity<Workspace>, name: &str) -> Connection {
    cx.read(|cx| workspace.read(cx).sessions[name].driver.clone())
}

fn count_rows(cx: &mut VisualTestContext, driver: &Connection, table: &str) -> u64 {
    let (driver, sql) = (driver.clone(), format!("SELECT count(*) FROM {table}"));
    let result =
        crate::backend::run(
            async move { driver.execute(None, &[sql], &CancelHandle::default()).await },
        );
    let runs = cx.foreground_executor().block_test(result).unwrap();
    match &runs[0].outcome {
        Ok(outputs) => match &outputs[0] {
            arumu_core::QueryOutput::Rows(rows) => match &rows.rows[0][0] {
                Value::Text(n) => n.parse().unwrap(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        },
        Err(error) => panic!("{error}"),
    }
}

#[gpui::test]
fn copy_rename_empty_and_drop_tables_from_the_tree(cx: &mut TestAppContext) {
    let Some(app) = start(cx, "arumu_ui_tables") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let (name, db, driver) = (app.name.clone(), app.db.clone(), app.driver.clone());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_database(name.clone(), db.clone(), window, cx)
        })
    });
    let tables = |cx: &mut VisualTestContext| -> Vec<String> {
        cx.read(|cx| {
            workspace.read(cx).sessions[&name]
                .tables
                .get(&db)
                .map(|t| t.iter().map(|(n, _)| n.to_string()).collect())
                .unwrap_or_default()
        })
    };
    wait(cx, "the tables", |cx| tables(cx) == ["people"]);
    let line = |table: &str| Node::Table {
        connection: name.clone(),
        database: db.clone(),
        name: table.to_owned().into(),
        size: 0,
        view: false,
    };
    let accept = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let accept = cx.debug_bounds("accept").expect("the question is asked");
        cx.simulate_click(accept.center(), Modifiers::default());
    };

    // A copy with its rows, through the form.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&line("people"), TreeAction::DuplicateTable, window, cx)
        })
    });
    wait(cx, "the form", |cx| {
        cx.read(|cx| workspace.read(cx).table_name.is_some())
    });
    let form = cx.read(|cx| workspace.read(cx).table_name.clone().unwrap());
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            form.set_name("people_copy", window, cx);
            form.submit(cx);
        })
    });
    wait(cx, "the copy", |cx| tables(cx) == ["people", "people_copy"]);
    assert_eq!(count_rows(cx, &driver, &format!("{db}.people_copy")), 3);

    // Renamed.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&line("people_copy"), TreeAction::RenameTable, window, cx)
        })
    });
    wait(cx, "the form", |cx| {
        cx.read(|cx| workspace.read(cx).table_name.is_some())
    });
    let form = cx.read(|cx| workspace.read(cx).table_name.clone().unwrap());
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            form.set_name("pets", window, cx);
            form.submit(cx);
        })
    });
    wait(cx, "the new name", |cx| tables(cx) == ["people", "pets"]);

    // Emptied after asking.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&line("pets"), TreeAction::TruncateTable, window, cx)
        })
    });
    accept(cx);
    let (server, table) = (driver.clone(), format!("{db}.pets"));
    wait(cx, "the table to empty", |cx| {
        count_rows(cx, &server, &table) == 0
    });
    assert_eq!(count_rows(cx, &driver, &format!("{db}.people")), 3);

    // And dropped after asking.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&line("pets"), TreeAction::DropTable, window, cx)
        })
    });
    accept(cx);
    wait(cx, "the table to go", |cx| tables(cx) == ["people"]);

    // A new table opens in its structure, with the key to build on.
    let database = Node::Database {
        connection: name.clone(),
        name: db.clone(),
        expanded: true,
    };
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&database, TreeAction::CreateTable, window, cx)
        })
    });
    wait(cx, "the form", |cx| {
        cx.read(|cx| workspace.read(cx).table_name.is_some())
    });
    let form = cx.read(|cx| workspace.read(cx).table_name.clone().unwrap());
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            form.set_name("fresh", window, cx);
            form.submit(cx);
        })
    });
    wait(cx, "the new table", |cx| tables(cx) == ["fresh", "people"]);
    let structure = cx.read(|cx| workspace.read(cx).structure.clone());
    wait(cx, "its structure", |cx| {
        cx.read(|cx| {
            workspace.read(cx).view == View::Structure
                && !structure.read(cx).loading
                && structure.read(cx).structure.columns.len() == 1
        })
    });
    app.finish();
}

#[gpui::test]
fn delete_the_rows_marked_with_the_keyboard_and_a_click(cx: &mut TestAppContext) {
    let Some(app) = start(cx, "arumu_ui_marked") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let (name, db) = (app.name.clone(), app.db.clone());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_database(name.clone(), db.clone(), window, cx);
            this.open_table(name.clone(), db.clone(), "people".into(), window, cx);
        })
    });
    let data = cx.read(|cx| workspace.read(cx).data.clone());
    wait(cx, "the rows", |cx| {
        cx.read(|cx| {
            !data.read(cx).loading && data.read(cx).grid.read(cx).delegate().data.rows.len() == 3
        })
    });
    let marked = |cx: &mut VisualTestContext| -> Vec<usize> {
        cx.read(|cx| {
            data.read(cx)
                .grid
                .read(cx)
                .delegate()
                .marked
                .iter()
                .copied()
                .collect()
        })
    };

    // A copy of a row starts as that row, and a new one is added by the form.
    let form = cx.update(|window, cx| {
        data.update(cx, |this, cx| this.duplicate_row(1, window, cx).unwrap())
    });
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            // `id` is the key, which a copy must not repeat, so it is typed.
            form.type_into("id", "4", window, cx);
            form.submit(cx);
        })
    });
    wait(cx, "the copy", |cx| {
        cx.read(|cx| {
            let data = data.read(cx);
            !data.loading && data.grid.read(cx).delegate().data.rows.len() == 4
        })
    });
    let copy = cx.read(|cx| data.read(cx).grid.read(cx).delegate().data.rows[3].clone());
    assert_eq!(copy, [Value::text("4"), Value::text("bo")]);
    cx.update(|window, cx| window.close_all_dialogs(cx));

    // Ctrl and click marks the first row and the third; the menu then speaks of both.
    let ctrl = Modifiers {
        control: true,
        ..Default::default()
    };
    let first = cx.debug_bounds("cell-0-1").expect("the cell is drawn");
    cx.simulate_click(first.center(), Modifiers::default());
    let third = cx.debug_bounds("cell-2-1").expect("the cell is drawn");
    cx.simulate_click(third.center(), ctrl);
    assert_eq!(marked(cx), [0, 2]);
    let rows = cx.read(|cx| data.read(cx).grid.read(cx).delegate().rows_for(2));
    assert_eq!(rows, [0, 2]);
    // A plain click on another cell leaves no marks.
    let middle = cx.debug_bounds("cell-1-1").expect("the cell is drawn");
    cx.simulate_click(middle.center(), Modifiers::default());
    assert!(marked(cx).is_empty());
    // Shift and click marks the range from the row clicked last.
    cx.simulate_click(
        third.center(),
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    assert_eq!(marked(cx), [1, 2]);
    cx.simulate_click(first.center(), ctrl);
    assert_eq!(marked(cx), [0, 1, 2]);
    cx.simulate_click(middle.center(), ctrl);
    assert_eq!(marked(cx), [0, 2]);

    // Copying from one of them copies both, as numbers where the column holds them.
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.act(
                crate::grid::CellAction::CopyRows(arumu_core::format::RowFormat::Json),
                0,
                1,
                window,
                cx,
            )
        })
    });
    let copied = cx
        .read(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("something was copied");
    assert!(
        copied.contains("\"id\": 1,") && copied.contains("\"id\": 3,"),
        "{copied}"
    );
    assert!(!copied.contains("\"id\": 2"), "{copied}");
    assert!(
        copied.contains("\"name\": \"ana\"") || copied.contains("\"name\": null"),
        "{copied}"
    );

    // Deleting from one of them deletes both.
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.skip_delete = true;
            this.act(crate::grid::CellAction::DeleteRow, 0, 1, window, cx)
        })
    });
    wait(cx, "the rows to go", |cx| {
        cx.read(|cx| {
            let data = data.read(cx);
            !data.loading && data.grid.read(cx).delegate().data.rows.len() == 2
        })
    });
    assert!(marked(cx).is_empty());
    app.finish();
}

#[gpui::test]
fn filter_by_the_value_of_a_cell(cx: &mut TestAppContext) {
    let Some(app) = start(cx, "arumu_ui_quick") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let (name, db) = (app.name.clone(), app.db.clone());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_database(name.clone(), db.clone(), window, cx);
            this.open_table(name.clone(), db.clone(), "people".into(), window, cx);
        })
    });
    let data = cx.read(|cx| workspace.read(cx).data.clone());
    let rows = |cx: &mut VisualTestContext, count: usize| {
        cx.read(|cx| {
            let data = data.read(cx);
            !data.loading && data.grid.read(cx).delegate().data.rows.len() == count
        })
    };
    wait(cx, "the rows", |cx| rows(cx, 3));

    // The value of the cell becomes a condition, written in the box too.
    cx.update(|window, cx| {
        data.update(cx, |this, cx| {
            this.act(
                crate::grid::CellAction::Filter(crate::filters::QuickFilter::Equals),
                1,
                1,
                window,
                cx,
            )
        })
    });
    wait(cx, "the filtered rows", |cx| rows(cx, 1));
    let written = cx.read(|cx| data.read(cx).filter.read(cx).value().to_string());
    assert_eq!(written, "WHERE `name` = 'bo'");
    app.finish();
}

#[gpui::test]
fn views_routines_and_triggers_show_in_the_tree(cx: &mut TestAppContext) {
    let Some(app) = start(cx, "arumu_ui_objects") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let (name, db, driver) = (app.name.clone(), app.db.clone(), app.driver.clone());
    execute(
        cx,
        &driver,
        vec![
            format!("CREATE VIEW {db}.names AS SELECT name FROM {db}.people"),
            format!("CREATE PROCEDURE {db}.hello() SELECT 1"),
            format!(
                "CREATE TRIGGER {db}.noted BEFORE INSERT ON {db}.people FOR EACH ROW SET NEW.name = 'x'"
            ),
        ],
    );
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_database(name.clone(), db.clone(), window, cx)
        })
    });
    let kinds = |cx: &mut VisualTestContext| -> Vec<String> {
        cx.read(|cx| {
            workspace
                .read(cx)
                .nodes
                .iter()
                .filter_map(|node| match node {
                    Node::Table { name, view, .. } => {
                        Some(format!("{}{name}", if *view { "view:" } else { "table:" }))
                    }
                    Node::Object { object, .. } => Some(format!(
                        "{}:{}",
                        object.kind.keyword().to_lowercase(),
                        object.name
                    )),
                    _ => None,
                })
                .collect()
        })
    };
    wait(cx, "the objects", |cx| {
        kinds(cx)
            == [
                "view:names",
                "table:people",
                "procedure:hello",
                "trigger:noted",
            ]
    });
    let node = |cx: &mut VisualTestContext, kind: &str| {
        cx.read(|cx| {
            workspace
                .read(cx)
                .nodes
                .iter()
                .find(|node| match node {
                    Node::Table { view, .. } => kind == "view" && *view,
                    Node::Object { object, .. } => object.kind.keyword().to_lowercase() == kind,
                    _ => false,
                })
                .cloned()
                .unwrap()
        })
    };

    // The definition of a view is copied, and a procedure is dropped after asking.
    let view = node(cx, "view");
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&view, TreeAction::CopyCreate, window, cx)
        })
    });
    wait(cx, "the definition", |cx| {
        cx.read(|cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| text.to_uppercase().contains("VIEW") && text.contains("names"))
        })
    });
    // Editing the view opens its definition in a new tab, written to replace it, and it runs.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&view, TreeAction::EditDefinition, window, cx)
        })
    });
    let tab_text = |cx: &mut VisualTestContext| {
        cx.read(|cx| {
            let view = workspace.read(cx).active_view()?;
            Some(view.read(cx).editor.read(cx).value().to_string())
        })
    };
    wait(cx, "the definition in a tab", |cx| {
        tab_text(cx).is_some_and(|t| t.contains("DROP VIEW IF EXISTS") && t.contains("names"))
    });
    cx.update(|window, cx| {
        let view = workspace.read(cx).active_view().unwrap();
        view.update(cx, |this, cx| this.run_all(window, cx))
    });
    wait(cx, "the view to be written again", |cx| {
        cx.read(|cx| {
            let view = workspace.read(cx).active_view().unwrap();
            let view = view.read(cx);
            !view.running && view.error.is_none() && view.messages.len() == 2
        })
    });
    // A new routine starts from a script that runs as it is, with the delimiter it needs.
    let database = Node::Database {
        connection: name.clone(),
        name: db.clone(),
        expanded: true,
    };
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(
                &database,
                TreeAction::NewObject(arumu_core::ObjectKind::Procedure),
                window,
                cx,
            )
        })
    });
    cx.run_until_parked();
    let script = tab_text(cx).unwrap();
    assert!(
        script.starts_with("DELIMITER //") && script.contains("CREATE PROCEDURE"),
        "{script}"
    );
    let procedure = node(cx, "procedure");
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&procedure, TreeAction::DropObject, window, cx)
        })
    });
    cx.run_until_parked();
    let accept = cx.debug_bounds("accept").expect("the question is asked");
    cx.simulate_click(accept.center(), Modifiers::default());
    wait(cx, "the procedure to go", |cx| {
        kinds(cx) == ["view:names", "table:people", "trigger:noted"]
    });
    // Several tables are given a comment at once.
    cx.update(|window, cx| {
        let database = Node::Database {
            connection: name.clone(),
            name: db.clone(),
            expanded: true,
        };
        workspace.update(cx, |this, cx| {
            this.tree_action(&database, TreeAction::BulkEdit, window, cx)
        })
    });
    wait(cx, "the bulk edit", |cx| {
        cx.read(|cx| workspace.read(cx).bulk_edit.is_some())
    });
    let bulk = cx.read(|cx| workspace.read(cx).bulk_edit.clone().unwrap());
    cx.update(|window, cx| {
        bulk.update(cx, |this, cx| {
            this.only(&["people"]);
            this.comment_all("bulk comment", window, cx);
            this.apply(window, cx)
        })
    });
    wait(cx, "the comment", |cx| {
        cx.read(|cx| bulk.read(cx).outcome.is_some())
    });
    cx.read(|cx| {
        let outcome = bulk.read(cx).outcome.clone().unwrap();
        assert_eq!(outcome, Ok(1), "{outcome:?}");
    });
    let options = {
        let (driver, db) = (driver_of(cx, &workspace, &name), db.clone());
        cx.foreground_executor()
            .block_test(crate::backend::run(async move {
                driver.table_options(&db, "people").await
            }))
            .unwrap()
            .unwrap()
    };
    assert_eq!(options.comment.as_deref(), Some("bulk comment"));
    cx.update(|window, cx| window.close_all_dialogs(cx));
    // The accounts of the server: one is made, given a privilege, and dropped.
    cx.update(|window, cx| {
        let connection = Node::Connection {
            name: name.clone(),
            connected: true,
        };
        workspace.update(cx, |this, cx| {
            this.tree_action(&connection, TreeAction::Accounts, window, cx)
        })
    });
    wait(cx, "the account manager", |cx| {
        cx.read(|cx| workspace.read(cx).accounts.is_some())
    });
    let accounts = cx.read(|cx| workspace.read(cx).accounts.clone().unwrap());
    let probe = Account {
        name: "ui_probe".into(),
        host: "%".into(),
    };
    execute(
        cx,
        &driver,
        vec!["DROP USER IF EXISTS 'ui_probe'@'%'".into()],
    );
    cx.update(|window, cx| {
        accounts.update(cx, |this, cx| {
            let create = AccountChange::Create {
                account: probe.clone(),
                password: "secret".into(),
            };
            this.apply(vec![create], window, cx)
        })
    });
    wait(cx, "the new account", |cx| {
        cx.read(|cx| accounts.read(cx).accounts().contains(&probe))
    });
    let at = cx.read(|cx| {
        let list = accounts.read(cx);
        list.accounts().iter().position(|a| *a == probe).unwrap()
    });
    cx.update(|window, cx| {
        accounts.update(cx, |this, cx| {
            this.select(at, window, cx);
            this.toggle("PROCESS", true, cx);
            this.save_privileges(window, cx)
        })
    });
    cx.run_until_parked();
    let accept = cx.debug_bounds("accept").expect("the statements are shown");
    cx.simulate_click(accept.center(), Modifiers::default());
    wait(cx, "the privilege", |cx| {
        cx.read(|cx| accounts.read(cx).held() == ["PROCESS"])
    });
    cx.update(|window, cx| {
        accounts.update(cx, |this, cx| {
            this.apply(vec![AccountChange::Drop(probe.clone())], window, cx)
        })
    });
    wait(cx, "the account to go", |cx| {
        cx.read(|cx| !accounts.read(cx).accounts().contains(&probe))
    });
    cx.update(|window, cx| window.close_all_dialogs(cx));
    // The table goes to another database, with its rows.
    let other = format!("{db}_copy");
    let driver = driver_of(cx, &workspace, &name);
    execute(cx, &driver, vec![format!("CREATE DATABASE `{other}`")]);
    cx.update(|_, cx| {
        workspace.update(cx, |this, _| {
            this.sessions
                .get_mut(&name)
                .unwrap()
                .databases
                .push(other.clone())
        })
    });
    let people = Node::Table {
        connection: name.clone(),
        database: db.clone(),
        name: "people".into(),
        size: 0,
        view: false,
    };
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&people, TreeAction::CopyTable, window, cx)
        })
    });
    cx.run_until_parked();
    let copier = cx.read(|cx| workspace.read(cx).copy_table.clone().unwrap());
    cx.update(|window, cx| {
        copier.update(cx, |this, cx| {
            this.pick(&other, window, cx);
            this.copy(window, cx)
        })
    });
    wait(cx, "the copy", |cx| {
        cx.read(|cx| copier.read(cx).outcome.is_some())
    });
    cx.read(|cx| {
        let outcome = copier.read(cx).outcome.clone().unwrap();
        assert!(outcome.is_ok(), "{outcome:?}");
    });
    assert_eq!(count_rows(cx, &driver, &format!("`{other}`.`people`")), 3);
    cx.update(|window, cx| window.close_all_dialogs(cx));
    execute(cx, &driver, vec![format!("DROP DATABASE `{other}`")]);
    // The structure of two tables is compared.
    execute(
        cx,
        &driver,
        vec![format!(
            "CREATE TABLE {db}.rival (id BIGINT PRIMARY KEY, extra TEXT)"
        )],
    );
    cx.update(|_, cx| {
        workspace.update(cx, |this, _| {
            this.sessions
                .get_mut(&name)
                .unwrap()
                .tables
                .get_mut(&db)
                .unwrap()
                .push(("rival".into(), 0))
        })
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.tree_action(&people, TreeAction::CompareTables, window, cx)
        })
    });
    cx.run_until_parked();
    let comparison = cx.read(|cx| workspace.read(cx).compare_tables.clone().unwrap());
    cx.update(|window, cx| {
        comparison.update(cx, |this, cx| {
            this.pick("rival", window, cx);
            this.run(window, cx)
        })
    });
    wait(cx, "the comparison", |cx| {
        cx.read(|cx| comparison.read(cx).result.is_some())
    });
    cx.read(|cx| {
        let differences = comparison.read(cx).result.clone().unwrap().unwrap();
        let names: Vec<(&str, &str)> = differences
            .iter()
            .map(|d| (d.kind, d.name.as_str()))
            .collect();
        assert!(names.contains(&("column", "id")), "{names:?}");
        assert!(
            names.contains(&("column", "name")) && names.contains(&("column", "extra")),
            "{names:?}"
        );
    });
    cx.update(|window, cx| window.close_all_dialogs(cx));
    execute(cx, &driver, vec![format!("DROP TABLE {db}.rival")]);
    app.finish();
}

#[gpui::test]
fn create_and_drop_databases_from_the_tree(cx: &mut TestAppContext) {
    let Some(app) = start(cx, "arumu_ui_databases") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let name = app.name.clone();
    let created = "arumu_ui_created";
    execute(
        cx,
        &app.driver,
        vec![format!("DROP DATABASE IF EXISTS {created}")],
    );

    // The form names the database, and the tree then lists it.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_database_form(&name, None, window, cx)
        })
    });
    wait(cx, "the form", |cx| {
        cx.read(|cx| workspace.read(cx).new_database.is_some())
    });
    let form = cx.read(|cx| workspace.read(cx).new_database.clone().unwrap());
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            form.set_name(created, window, cx);
            form.submit(cx);
        })
    });
    wait(cx, "the new database", |cx| {
        cx.read(|cx| {
            workspace.read(cx).sessions[&name]
                .databases
                .iter()
                .any(|d| d == created)
        })
    });

    // Its collation is changed through the same form.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_database_form(&name, Some(created.to_owned()), window, cx)
        })
    });
    wait(cx, "the form", |cx| {
        cx.read(|cx| workspace.read(cx).new_database.is_some())
    });
    let form = cx.read(|cx| workspace.read(cx).new_database.clone().unwrap());
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            form.pick_collation("latin1_general_ci", window, cx);
            form.submit(cx);
        })
    });
    let (server, database) = (app.driver.clone(), created.to_owned());
    wait(cx, "the collation", |cx| {
        let (server, database) = (server.clone(), database.clone());
        let result = crate::backend::run(async move { server.database_collation(&database).await });
        cx.foreground_executor()
            .block_test(result)
            .unwrap()
            .as_deref()
            == Some("latin1_general_ci")
    });

    // Dropping asks first, and then the database is gone from the tree.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.drop_database(&name, created, window, cx)
        })
    });
    cx.run_until_parked();
    let accept = cx.debug_bounds("accept").expect("the question is asked");
    cx.simulate_click(accept.center(), Modifiers::default());
    wait(cx, "the database to go", |cx| {
        cx.read(|cx| {
            !workspace.read(cx).sessions[&name]
                .databases
                .iter()
                .any(|d| d == created)
        })
    });
    app.finish();
}

#[gpui::test]
fn a_connection_can_ask_for_its_password(cx: &mut TestAppContext) {
    let Some(app) = start(cx, "arumu_ui_password") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let name = app.name.clone();
    let password = cx.read(|cx| {
        workspace
            .read(cx)
            .connection(&name)
            .and_then(|c| c.plaintext_password().map(str::to_owned))
            .unwrap_or_default()
    });

    // Marked so, the connection asks before it connects, and does not connect on its own.
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.disconnect(&name, cx);
            for saved in this.saved.iter_mut().filter(|c| c.name == name) {
                saved.set_asks_password(true);
            }
        })
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.connect(name.clone(), true, window, cx))
    });
    cx.run_until_parked();
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        assert!(workspace.password_prompt.is_some());
        assert!(!workspace.sessions.contains_key(&name) && !workspace.connecting.contains(&name));
    });
    cx.update(|window, cx| assert!(window.has_active_dialog(cx)));

    // With the password typed it connects, and the next time asks again.
    cx.update(|window, cx| {
        window.close_dialog(cx);
        workspace.update(cx, |this, cx| {
            this.use_password(name.clone(), password.clone(), window, cx)
        })
    });
    wait(cx, "the connection", |cx| {
        cx.read(|cx| workspace.read(cx).sessions.contains_key(&name))
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.disconnect(&name, cx);
            this.password_prompt = None;
            this.connect(name.clone(), true, window, cx)
        })
    });
    cx.run_until_parked();
    cx.read(|cx| assert!(workspace.read(cx).password_prompt.is_some()));
    app.finish();
}

#[gpui::test]
fn a_connection_can_be_encrypted_and_compressed(cx: &mut TestAppContext) {
    let Ok(ca) = std::env::var("ARUMU_TEST_TLS_CA") else {
        eprintln!("skipped: ARUMU_TEST_TLS_CA is not set");
        return;
    };
    let Some(app) = start(cx, "arumu_ui_tls") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let name = app.name.clone();

    // Written as the form writes it, the options reach the driver when the connection opens.
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.disconnect(&name, cx);
            for saved in this.saved.iter_mut().filter(|c| c.name == name) {
                saved.config.ssl = Some("verified".into());
                saved.config.ssl_ca = Some(ca.clone());
                saved.config.compress = Some(true);
            }
        })
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.connect(name.clone(), true, window, cx))
    });
    wait(cx, "the encrypted connection", |cx| {
        cx.read(|cx| workspace.read(cx).sessions.contains_key(&name))
    });
    let driver = cx.read(|cx| workspace.read(cx).sessions[&name].driver.clone());
    let asked = |what: &str| {
        format!(
            "SELECT VARIABLE_VALUE FROM information_schema.SESSION_STATUS WHERE VARIABLE_NAME = '{what}'"
        )
    };
    let status = |cx: &mut VisualTestContext, what: &str| {
        let (driver, sql) = (driver.clone(), asked(what));
        let runs = cx
            .foreground_executor()
            .block_test(crate::backend::run(async move {
                driver.execute(None, &[sql], &Default::default()).await
            }));
        match &runs.unwrap()[0].outcome.as_ref().unwrap()[0] {
            arumu_core::QueryOutput::Rows(rows) => match &rows.rows[0][0] {
                Value::Text(text) => text.to_string(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    };
    assert_ne!(status(cx, "SSL_CIPHER"), "");
    assert_eq!(status(cx, "COMPRESSION"), "ON");
    app.finish();
}

#[gpui::test]
fn a_connection_can_go_through_an_ssh_server(cx: &mut TestAppContext) {
    let Ok(ssh) = std::env::var("ARUMU_TEST_SSH") else {
        eprintln!("skipped: ARUMU_TEST_SSH is not set");
        return;
    };
    let [host, port, user, key]: [&str; 4] =
        ssh.splitn(4, ':').collect::<Vec<_>>().try_into().unwrap();
    let Some(app) = start(cx, "arumu_ui_ssh") else {
        return;
    };
    let (cx, workspace) = (&mut *app.cx, app.workspace.clone());
    let name = app.name.clone();

    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.disconnect(&name, cx);
            for saved in this.saved.iter_mut().filter(|c| c.name == name) {
                saved.config.ssh_host = Some(host.into());
                saved.config.ssh_port = port.parse().ok();
                saved.config.ssh_user = Some(user.into());
                saved.config.ssh_key = Some(key.into());
            }
        })
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.connect(name.clone(), true, window, cx))
    });
    wait(cx, "the connection through ssh", |cx| {
        cx.read(|cx| workspace.read(cx).sessions.contains_key(&name))
    });
    // The servers met are kept in the folder of the application, not in the user's own file.
    assert!(app.dir.join("ssh_known_hosts").exists());
    let driver = cx.read(|cx| workspace.read(cx).sessions[&name].driver.clone());
    assert_eq!(count_rows(cx, &driver, "arumu_ui_ssh.people"), 3);
    app.finish();
}

#[gpui::test]
fn stripes_fill_a_new_table(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (view, cx) = cx.add_window_view(|window, cx| {
        Striped(cx.new(|cx| TableState::new(TwoRows { painted: 0 }, window, cx)))
    });
    let table = cx.read(|cx| view.read(cx).0.clone());
    cx.run_until_parked();
    cx.update(|_, cx| table.update(cx, |table, _| table.delegate_mut().painted = 0));
    // Test windows only run frame callbacks when asked to.
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let painted = cx.read(|cx| table.read(cx).delegate().painted);
    assert!(painted > 10, "only {painted} rows painted");
}

/// The Electron palette (Tailwind slate and blue) is what the window ends up using.
#[gpui::test]
fn the_theme_follows_the_electron_palette(cx: &mut TestAppContext) {
    use gpui_component::ActiveTheme as _;

    let same = |color: gpui::Hsla, hex: u32| {
        let (a, b) = (color.to_rgb(), gpui::rgb(hex));
        (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01
    };
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::settings::install_theme(cx);

        crate::settings::apply_theme("dark", None, cx);
        assert!(same(cx.theme().background, 0x020617), "slate-950");
        assert!(same(cx.theme().primary, 0x2563eb), "blue-600");
        assert!(same(cx.theme().sidebar, 0x0f172a), "slate-900");

        crate::settings::apply_theme("light", None, cx);
        assert!(same(cx.theme().background, 0xf8fafc), "slate-50");
        assert!(same(cx.theme().border, 0xe2e8f0), "slate-200");
    });
}

struct GridProbe(Entity<TableState<crate::grid::Grid>>);

impl Render for GridProbe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::ui::striped_table(&self.0, window, cx)
    }
}

/// A page of rows is drawn quickly: what each cell costs is paid every frame.
#[gpui::test]
fn a_page_of_rows_is_drawn_quickly(cx: &mut TestAppContext) {
    use arumu_core::Rows;
    cx.update(gpui_component::init);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let grid = cx.new(|cx| {
            TableState::new(crate::grid::Grid::default(), window, cx).cell_selectable(true)
        });
        GridProbe(grid)
    });
    let grid = cx.read(|cx| view.read(cx).0.clone());
    let columns: Vec<String> = (0..14).map(|c| format!("column_{c}")).collect();
    let rows = (0..500)
        .map(|r| {
            (0..14)
                .map(|c| match c % 4 {
                    0 => Value::text((r * 1000 + c).to_string()),
                    1 => Value::text(format!("some text of the row {r}, column {c}")),
                    2 => Value::Null,
                    _ => Value::text("2024-03-09 13:45:00"),
                })
                .collect()
        })
        .collect();
    cx.update(|_, cx| {
        grid.update(cx, |grid, cx| {
            grid.delegate_mut().set(
                Rows {
                    columns,
                    rows,
                    truncated: false,
                },
                &[],
            );
            grid.refresh(cx);
        })
    });
    cx.run_until_parked();
    let frames = 60;
    let started = std::time::Instant::now();
    for _ in 0..frames {
        cx.update(|_, cx| grid.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
    }
    let each = started.elapsed() / frames;
    eprintln!("FRAME {each:?}");
    assert!(each.as_millis() < 100, "a frame takes {each:?}");
}
