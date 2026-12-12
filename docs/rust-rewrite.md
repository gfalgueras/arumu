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
| Fedora and similar | RPM | CI: glibc 2.35 or newer | built and inspected on Fedora; the Ubuntu build has not run |
| Debian, Ubuntu | DEB | CI: Ubuntu 22.04, Debian 12 or newer | format checked with `dpkg-deb`; not installed yet |
| Windows | MSI (WiX 5) | x64 | never built |
| macOS | DMG | Apple silicon; ad-hoc signed, not notarized | never built |

The Linux packages are named `arumu`, version 2.0.0, so installing one replaces the Electron RPM (1.0.x). A DEB built by `scripts/dev package deb` on Fedora needs Fedora's glibc: it is only good for checking the packaging.

## Layout

- `crates/arumu-core`: database drivers (MySQL/MariaDB, PostgreSQL, SQLite), SQL building, CSV/SQL transfer, `~/.arumu` files. No UI dependencies.
- `crates/arumu-app`: the GPUI application (binary `arumu`).
- `packaging/`: `package.py` and the files each package needs.
- `.github/workflows/rust.yml`: checks, tests and keeps the packages as artifacts. It publishes nothing.

The UI uses `gpui-component`, which is built against the `gpui-pre` snapshot rather than the official `gpui` 0.3.0 crate. The pinned versions in `crates/arumu-app/Cargo.toml` move together.

## Tests

```bash
scripts/dev test   # starts throwaway MariaDB and PostgreSQL servers
cargo test         # tests needing a server are skipped unless these are set:
ARUMU_TEST_MYSQL=host:port:user:password ARUMU_TEST_PG=host:port:user:password cargo test
```

SQLite is always tested. With MariaDB, the window is also driven headless (`crates/arumu-app/src/tests.rs`). The tests create and drop databases whose names start with `arumu_`.

## Differences from the Electron app

- A script stops at the first failing statement; the Electron app runs the rest.
- Structure changes are confirmed and run one at a time, so the preview is exactly what runs.
- In the new-row form an empty field takes the column's default; type `''` for an empty string.
- SQLite can add, rename and drop columns and manage indexes. Changes that need the table rebuilt, including foreign keys, are refused.
- PostgreSQL shows the `public` schema only (as before), and connects without TLS (as before).
- A result set keeps at most 200,000 rows, and says so when it is cut.
- A new row is filled in a form, not in the grid.
- Filter conditions are written into the search box as a `WHERE` text, where they can be adjusted.
- Editing in a cell saves a value; `NULL`, SQL expressions and multi-line text are in the right-click menu (Edit…).
- The statement log is always newest first. There is no welcome screen.

## Status

Done:

- [x] Saved connections for MySQL/MariaDB, PostgreSQL and SQLite; hidden databases
- [x] Tree with database and table filters, table sizes, manual refresh
- [x] Table data: pages (first, previous, next, last), sort, search and filter conditions; insert, edit and delete rows with SQL preview
- [x] Editing in the cell; cell menu (copy, paste, set NULL or a usual value, delete row); "don't ask again" for the session
- [x] Arrow keys and enter in the tree
- [x] CSV import with column mapping; CSV and SQL export
- [x] Structure: columns, indexes, foreign keys, CREATE statement, table maintenance
- [x] SQL editor: highlighting, schema-aware completion, run, explain, cancel
- [x] Query tabs, history, snippets and statement log
- [x] Process list (auto refresh, kill), server variables and status
- [x] Settings (language, theme, sidebar density, shortcuts) and session restore
- [x] Interface in en, es, ca, fr
- [x] RPM and DEB packages; CI workflow

Pending:

- [ ] SQL Server and Oracle (the Electron connection form does not offer them either)
- [ ] Windows and macOS: run the CI, fix what it finds, and try the app on each (shortcuts use Ctrl on macOS too)
- [ ] Intel Macs, code signing and notarization, if needed
- [ ] Publishing a release of this version (`release-rpm.yml` still releases the Electron app)

Not verified yet: the CI workflow has never run; a real MySQL 8 server (only MariaDB 11.8), in particular `caching_sha2_password` without TLS; saving to the system keyring; mouse interaction and visual appearance.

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

Still open: results are read whole before they are shown, rather than streamed.

Day-to-day commands: `scripts/dev` (run it without arguments for help).
