//! Drives the real window, headless, against a MySQL or MariaDB server. Skipped
//! without one: `ARUMU_TEST_MYSQL=host:port:user:password cargo test`.

use std::time::{Duration, Instant};

use arumu_core::storage::Storage;
use arumu_core::{Driver as _, RowEdit, Value};
use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use gpui_component::{Root, WindowExt as _};

use crate::history_panel::Picked;
use crate::workspace::Workspace;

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

#[gpui::test]
fn browse_edit_and_query(cx: &mut TestAppContext) {
    let Ok(spec) = std::env::var("ARUMU_TEST_MYSQL") else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return;
    };
    let [host, port, user, password]: [&str; 4] = spec
        .splitn(4, ':')
        .collect::<Vec<_>>()
        .try_into()
        .expect("host:port:user:password");
    cx.executor().allow_parking();

    let dir = std::env::temp_dir().join(format!("arumu-ui-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A name no keyring will know, so the plaintext password is used.
    let name = format!("ui-test-{}", std::process::id());
    let json = serde_json::json!([{ "name": name, "type": "mysql", "config":
        { "host": host, "port": port.parse::<u16>().unwrap(), "user": user, "password": password } }]);
    std::fs::write(dir.join("connections.json"), json.to_string()).unwrap();

    cx.update(|cx| {
        gpui_component::init(cx);
        crate::bind_keys(cx);
    });
    let storage = Storage::new(&dir);
    let mut workspace: Option<Entity<Workspace>> = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(storage, window, cx));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();

    cx.update(|window, cx| workspace.update(cx, |this, cx| this.connect(name.clone(), window, cx)));
    wait(cx, "the connection", |cx| {
        cx.read(|cx| workspace.read(cx).sessions.contains_key(&name))
    });

    let driver = cx.read(|cx| workspace.read(cx).sessions[&name].driver.clone());
    let script = [
        "DROP DATABASE IF EXISTS arumu_ui_test",
        "CREATE DATABASE arumu_ui_test",
        "CREATE TABLE arumu_ui_test.people (id INT PRIMARY KEY, name VARCHAR(40))",
        "INSERT INTO arumu_ui_test.people VALUES (1, 'ana'), (2, 'bo'), (3, NULL)",
    ]
    .map(String::from);
    let result = crate::backend::run({
        let driver = driver.clone();
        async move { driver.execute(None, &script).await }
    });
    assert!(
        cx.foreground_executor()
            .block_test(result)
            .unwrap()
            .iter()
            .all(|run| run.outcome.is_ok())
    );

    let db = "arumu_ui_test".to_owned();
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
            let request = (driver.clone(), db.clone(), "people".into(), edit);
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

    // Opening the table showed the data; Ctrl+T from there opens a second tab.
    let tabs = |cx: &mut VisualTestContext| cx.read(|cx| workspace.read(cx).tabs.len());
    cx.simulate_keystrokes("ctrl-t");
    assert_eq!(tabs(cx), 2);
    // Ctrl+W must work with the focus inside the editor.
    cx.simulate_keystrokes("ctrl-w");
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

    // One history entry per statement, newest first.
    let history = Storage::new(&dir).history().unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].sql, "SELECT nope");
    assert!(history[0].error.is_some() && history[2].row_count == Some(2));
    assert_eq!(history[2].database.as_deref(), Some("arumu_ui_test"));

    // The panel lists them, and picking one replaces the editor's text.
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.toggle_history(window, cx)));
    cx.run_until_parked();
    let panel = cx.read(|cx| workspace.read(cx).history.clone());
    assert_eq!(cx.read(|cx| panel.read(cx).shown.len()), 3);
    cx.update(|_, cx| panel.update(cx, |_, cx| cx.emit(Picked("SELECT 7".into()))));
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| query.read(cx).sql(cx)), "SELECT 7");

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

    let drop = crate::backend::run(async move {
        driver
            .execute(None, &["DROP DATABASE arumu_ui_test".into()])
            .await
    });
    cx.foreground_executor().block_test(drop).unwrap();
    cx.update(|_, cx| workspace.update(cx, |this, cx| this.disconnect(&name, cx)));
    cx.run_until_parked();
    std::fs::remove_dir_all(dir).unwrap();
}
