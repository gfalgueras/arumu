# Arumu in Rust + GPUI

Branch `rust-rewrite`. The goal is maximum performance. Decisions taken:

- MySQL/MariaDB first; other engines after it works end to end.
- Linux first, without ruling out Windows and macOS.
- Reuse the `~/.arumu` files. Passwords encrypted by Electron are not decrypted: the user types them once and they go to the system keyring.
- The Electron app stays until the Rust one reaches parity, then `src/` and the Node tooling are deleted.

## Build and run

Fedora/Nobara:

```bash
sudo dnf install gcc-c++ libxcb-devel libxkbcommon-devel libxkbcommon-x11-devel \
  wayland-devel fontconfig-devel freetype-devel vulkan-loader-devel
# Rust 1.88 or newer, from https://rustup.rs (or: scripts/dev setup)
cargo run --release
```

## Layout

- `crates/arumu-core`: database drivers, SQL building, `~/.arumu` files. No UI dependencies.
- `crates/arumu-app`: the GPUI application (binary `arumu`).

The UI uses `gpui-component`, which is built against the `gpui-pre` snapshot rather than the official `gpui` 0.3.0 crate. The pinned versions in `crates/arumu-app/Cargo.toml` move together.

## Tests

```bash
cargo test                       # server tests are skipped
ARUMU_TEST_MYSQL=127.0.0.1:3306:user:password cargo test
```

With a server, this also drives the window headless (`crates/arumu-app/src/tests.rs`). The tests create and drop the databases `arumu_core_test` and `arumu_ui_test`.

## Differences from the Electron app

- A script stops at the first failing statement; the Electron app runs the rest.

## Status

Done:

- [x] Saved connections: add, edit, connect, disconnect, hidden databases
- [x] Database and table tree
- [x] Table data: pages of 500, sort by header, raw `WHERE` or free-text filter
- [x] Edit a cell (value, NULL, SQL expression) and delete a row, with SQL preview
- [x] SQL editor with highlighting; run all, selection or statement; several result sets
- [x] Interface in en, es, ca, fr
- [x] Query tabs: add, close, rename (double click), Ctrl+T and Ctrl+W, restored from `state.json`
- [x] Query history: one entry per statement, search, reuse, clear; same file as the Electron app

Pending for parity:

- [ ] Insert rows from the grid
- [ ] Table structure: columns, indexes, foreign keys, ALTER preview, CREATE statement
- [ ] CSV import; CSV and SQL export
- [ ] Snippets, query log
- [ ] Schema-aware autocomplete
- [ ] Process list, server variables, table maintenance
- [ ] Settings (theme, language, hotkeys) and restoring the last session
- [ ] Sidebar filters, table sizes, manual refresh
- [ ] PostgreSQL, SQLite, then SQL Server and Oracle
- [ ] Packaging (RPM, AppImage) and CI
- [ ] Windows and macOS

Performance work still open:

- [ ] Cancel a running query
- [ ] Stream or cap very large results (they are held in memory whole)
- [ ] Measure startup, memory and scrolling against the Electron build

Not verified yet: a real MySQL 8 server (only MariaDB 11.8), in particular `caching_sha2_password` without TLS; saving to the system keyring; mouse interaction and visual appearance.

Day-to-day commands: `scripts/dev` (run it without arguments for help).
