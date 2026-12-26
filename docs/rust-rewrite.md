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
scripts/dev package   # RPM (or DEB) in .dev/dist
```

## Packages

Native binaries in each platform's standard package; no AppImage. `packaging/package.py` builds them, and `.github/workflows/rust.yml` does it in CI: checks and tests first, then one build per operating system (compiled code cannot be shared between them), with dependencies cached between runs. A single Linux build on Ubuntu 22.04 gives both the RPM and the DEB, which are then installed on clean Fedora, Ubuntu and Debian images.

| Platform | Package | Runs on | State |
|---|---|---|---|
| Fedora and similar | RPM | CI: glibc 2.35 or newer | built in CI on Ubuntu; installs on a clean Fedora 44 |
| Debian, Ubuntu | DEB | CI: Ubuntu 22.04, Debian 12 or newer | installs on a clean Ubuntu 22.04 and Debian 12 |
| Windows | MSI (WiX 5) | x64 | built and installed in CI; the app has not been tried |
| macOS | DMG | Apple silicon; ad-hoc signed, not notarized | built in CI; the app has not been tried |

The Linux packages are named `arumu`, version 2.0.0, so installing one replaces the Electron RPM (1.0.x). The RPM keeps the binary in `/usr/libexec/arumu` and recreates `/usr/bin/arumu` after the transaction, because the Electron package's uninstall script deletes it even when upgrading. A DEB built by `scripts/dev package deb` on Fedora needs Fedora's glibc: it is only good for checking the packaging.

## Releasing

A `v*.*.*` tag runs `.github/workflows/release.yml`: all of `rust.yml`, then a GitHub release with the four packages and the DNF repository on GitHub Pages (with the three latest releases). The tag must match the version in `Cargo.toml` (`v2.0.0` now), and be on a commit that has these workflows. Anyone with the repository configured gets it with `dnf upgrade`; they type their passwords once again, as they are not read from Electron's files.

To go back: `sudo dnf downgrade arumu-1.0.16`, then `sudo ln -sf /opt/Arumu/arumu /usr/bin/arumu`, as the old package's scripts leave the command missing (the menu entry works without it). The passwords Electron saved are still in `connections.json`.

## Layout

- `crates/arumu-core`: database drivers (MySQL/MariaDB, PostgreSQL, SQLite), SQL building, CSV/SQL transfer, `~/.arumu` files. No UI dependencies.
- `crates/arumu-app`: the GPUI application (binary `arumu`).
- `packaging/`: `package.py` and the files each package needs.
- `.github/workflows/rust.yml`: checks, tests and keeps the packages as artifacts; `release.yml` publishes them.

The UI uses `gpui-component`, which is built against the `gpui-pre` snapshot rather than the official `gpui` 0.3.0 crate. The pinned versions in `crates/arumu-app/Cargo.toml` move together.

## Tests

```bash
scripts/dev test   # starts throwaway MariaDB and PostgreSQL servers
cargo test         # tests needing a server are skipped unless these are set:
ARUMU_TEST_MYSQL=host:port:user:password ARUMU_TEST_PG=host:port:user:password cargo test
```

The tests have also passed against MySQL 8.4 (`caching_sha2_password`, no TLS); to use a server of your own, set `ARUMU_TEST_MYSQL`. SQLite is always tested. With MariaDB, the window is also driven headless (`crates/arumu-app/src/tests.rs`). The tests create and drop databases whose names start with `arumu_`.

## Differences from the Electron app

- A script stops at the first failing statement unless the "Continue after errors" box of the tab is ticked (the Electron app always runs the rest).
- Pending structure changes run in the order they were made, each as its own statement, and can be undone one by one. PostgreSQL and SQLite apply all or none; MySQL keeps those that ran.
- In the new-row form an empty field takes the column's default; type `''` for an empty string.
- SQLite makes the changes it cannot do in place (type, nullability, default or position of a column, dropping a key column, foreign keys, the primary key) by building the table again and copying the rows (`sqlite/rebuild.rs`; the script is shown first and runs as one transaction). A table with checks, collations, generated columns, partial or expression indexes is refused rather than losing them.
- PostgreSQL shows the `public` schema only (as before), and connects without TLS (as before).
- A result set keeps at most 200,000 rows, and says so when it is cut.
- A new row is filled in a form, not in the grid.
- Filter conditions are written into the search box as a `WHERE` text, where they can be adjusted.
- Editing in a cell saves a value; `NULL`, SQL expressions and multi-line text are in the right-click menu (Edit…).
- Structure is edited in dialogs, not in the cell: double-click a column (or its pencil) to open one. The type is picked from the engine's list (`Admin::column_types`), with its length and UNSIGNED (`supports_unsigned`, MySQL only) apart.
- Indexes carry a method, a prefix length (MySQL) and the order of each column; partitions are listed read only.
- The statement log is always newest first, and marks `UPDATE`, `DELETE` and `INSERT` without colouring whole lines.
- Statements are written to `queries.log` in `~/.arumu` only if the setting asks for it.
- There is no welcome screen.
- Quick filters from a cell do not escape `%` and `_` in a LIKE. A new PostgreSQL database takes an encoding, not a collation, and its encoding cannot be altered. A script file (Run SQL file) stops at the first failing statement and says which.

## Status

Done:

- [x] Saved connections for MySQL/MariaDB, PostgreSQL and SQLite; hidden databases
- [x] Tree with database and table filters, table sizes, manual refresh
- [x] Table data: pages (first, previous, next, last), sort, search and filter conditions; insert, edit and delete rows with SQL preview
- [x] Editing in the cell; cell menu (copy, paste, set NULL or a usual value, delete row); "don't ask again" for the session
- [x] Arrow keys and enter in the tree
- [x] Keyboard in table data: arrows move between cells, Enter edits, Escape deselects, F5 or the run shortcuts read the table again
- [x] CSV import with column mapping; CSV and SQL export
- [x] Structure: columns, indexes, foreign keys, CREATE statement, table maintenance; pending changes with Copy ALTER, apply or discard
- [x] SQL editor: highlighting, schema-aware completion, run, explain, cancel
- [x] Query tabs, history, snippets and statement log (with the time of each statement)
- [x] Page, sort, filter and column widths kept per table; editing of existing indexes and foreign keys; moving columns (MySQL); Cmd+Q and application menu on macOS
- [x] Process list (auto refresh, kill), server variables and status
- [x] Settings (language, theme, sidebar density, shortcuts) and session restore
- [x] Interface in en, es, ca, fr
- [x] Look of the Electron app: Tailwind slate and blue palette in light and dark, One Dark in the SQL editor (`crates/arumu-app/theme.json`, loaded by `settings::install_theme`); a title bar drawn by the app where the compositor draws none (GNOME on Wayland)
- [x] Lucide icons as in Electron (`assets.rs` adds the ones the component bundle lacks; a test checks each one loads), sidebar geometry by density with the table-size bar, underlined tabs, column types coloured by family, log badges (`look.rs`)
- [x] Structure laid out as in Electron (`structure_view/layout.rs`): columns card with toolbar (add after the selected column, move up/down, CREATE and ALTER pills that show or copy the SQL), table with length, signedness, key (PRI/UNI/MUL), expression and virtuality; rows tinted green (new) or amber (changed or moved) from the pending changes; resizable card with Indexes, Foreign keys and Maintenance tabs, where the server's answer stays in a Result area
- [x] HeidiSQL features, one commit each (list and what is left: [heidisql-gap.md](heidisql-gap.md)):
  - Tree menu (`tree_menu.rs`) with connect, copy name and CREATE, create/alter/drop database, new/rename/duplicate/empty/drop table; views, routines, triggers and events listed with their definition and drop (`Admin::objects`); Run SQL file with progress (`run_file.rs`, the engines count finished statements on `CancelHandle`); Export as SQL (`export_db.rs`, `transfer::dump`); Generate SELECT/INSERT/UPDATE/DELETE into a new tab
  - Grid: mark rows with Ctrl/Shift and delete them together, copy rows as CSV/TSV/JSON/HTML/XML/Markdown/SQL/LaTeX/Wiki/PHP (`format.rs`), duplicate row, filter by a cell's value, choose columns to show, Ctrl+F in the rows
  - SQL editor: Ctrl+/ comment, Ctrl+Shift+F format (`sql/edit.rs`), open and save `.sql` files
  - Structure: table options (engine, row format, collation, comment, auto-increment; the comment on PostgreSQL), column default by kind and ON UPDATE (`default_kind.rs`)
- [x] RPM and DEB packages; CI workflow
- [x] The rest of the HeidiSQL inventory ([heidisql-gap.md](heidisql-gap.md) ticks each item), also one commit each. Beyond the list above:
  - Connections: colour and comment, password asked on each open, Unix socket, timeouts and startup script, TLS and compression, SSH tunnel, export and import of the saved list
  - Server: details of the connection, command statistics, flush, users and privileges (`accounts.rs`, `accounts_dialog.rs`)
  - Tables: check constraints, index method/prefix/order, SQLite rebuilds, comparing two tables (`compare.rs`), options of several tables at once (`bulk.rs`), copy to another database or server, find text in all tables (`search.rs`), table details
  - Data: batch edits posted or dropped together (`batch.rs`), calendar and foreign key pickers in the cell editor, memo editor, hex view, files in and out of cells and as rows, auto refresh, export of rows or of a query result in any format and as Excel (`format.rs`, `xlsx.rs`), display options for the grids (`display.rs`)
  - Editor: edit views and routines as scripts with `DELIMITER`, `:name` parameters, line editing, zoom, word wrap, options for font, tabs and guides, pinned tabs, reopen a closed tab

Pending:

- [ ] SQL Server and Oracle (the Electron connection form does not offer them either)
- [ ] Windows and macOS: try the app on each (shortcuts use Ctrl on macOS too, as before)
- [ ] Intel Macs, code signing and notarization, if needed
- [x] First release of this version: v2.0.0 (2026-12-12)

Not verified yet: saving to the system keyring; mouse interaction and visual appearance (the recent dialogs and settings sections, pinning a tab with a right click, the confirmation on close).

## Performance

Release build on the development machine, MariaDB on the same host:

| Measure | Value |
|---|---|
| Binary / RPM | 63 MB / 16 MB |
| Resident memory, idle | 197 MB (42 MB not shared with files) |
| CPU time | about 1.7 s while starting, then none while idle |
| Query returning 500 / 10,000 / 200,000 rows of 4 columns | 1 ms / 5 ms / 78 ms |
| Table page of 500 rows at offset 100,000 | 14 ms |

Query times are from the driver, not including drawing; only visible cells are formatted. Rerun them with `scripts/dev test --release -p arumu-core --test bench -- --ignored --nocapture` and look for `bench:` in `.dev/last.log`. Not compared with the Electron build (Node is not installed here), and scrolling is not measured.

Drawing: `scripts/dev run` is a debug build, and GPUI at `opt-level` 0 is about six times slower than at 2 (a page of 500 rows by 14 columns: 94 ms a frame, against 15 ms with the dependencies optimized and 9 ms with this crate at `opt-level` 1 as well). The `dev` profile in `Cargo.toml` therefore optimizes both (the first build after changing it takes a few minutes; later ones are as quick as before). `a_page_of_rows_is_drawn_quickly` in `crates/arumu-app/src/tests.rs` prints `FRAME` with the time of a frame and fails above 100 ms. Per cell, the right-click menu is the dearest part (a trigger each, about a fifth of the frame), but the table only offers a menu per row, and the cell menu needs submenus, so it stays on the cell.

Still open: results are read whole before they are shown, rather than streamed.

Day-to-day commands: `scripts/dev` (run it without arguments for help).
