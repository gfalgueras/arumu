# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Arumu is a desktop SQL manager (HeidiSQL-inspired): Electron + Vue 3 + TypeScript + Tailwind CSS v4, built with `electron-vite`, packaged with `electron-builder`, managed with `pnpm`.

## Rust rewrite (branch `rust-rewrite`)

The app is being rewritten in Rust + GPUI in `crates/`; new work goes there. The Electron app in `src/`, described below, is the reference to port from until parity. Decisions, status and pending work: [docs/rust-rewrite.md](docs/rust-rewrite.md), which should be updated as features land.

**Use `scripts/dev` instead of raw cargo, MariaDB or registry commands.** It sets up the environment and prints only what matters; full output is in `.dev/last.log`.

```bash
scripts/dev check                  # fmt, clippy, i18n
scripts/dev test [filter]          # starts throwaway MariaDB and PostgreSQL servers
scripts/dev db seed | sql "…" | stop
scripts/dev pg seed | sql "…" | stop
scripts/dev package                # release build and package (RPM or DEB)
scripts/dev run -t 6               # smoke launch with sample MariaDB, PostgreSQL and SQLite connections (no -t: stays open)
scripts/dev api gpui-component -i TableState     # signatures; also: REGEX, -s FILE:A-B
scripts/dev outline PATH…          # definitions with line numbers, instead of reading whole files
scripts/dev crate NAME… | doctor | setup
```

- Keep `arumu-core` free of UI dependencies; database and keyring work runs on Tokio through `arumu-app/src/backend.rs`, never on the UI thread.
- A script runs on one connection (`Driver::execute`), so transactions and session variables work.
- Three engines implement `Driver` + `Admin` (MySQL, PostgreSQL, SQLite); a new method needs all three. `tests/engines.rs` runs the same journey through SQLite and PostgreSQL.
- Structure changes go through `Admin::schema_change_sql`, whose output is both previewed and executed.
- `gpui` here is the `gpui-pre` snapshot that `gpui-component` pins. Check APIs against the sources in the Cargo registry, not documentation for official GPUI.
- UI strings go through `tr()` / `t!`, with all four languages in `crates/arumu-app/locales/app.yml`.

# Electron app

## Commands

```bash
pnpm install
pnpm dev             # Electron app with hot reload
pnpm build           # bundle into out/
pnpm dist            # build + installers into release/
pnpm typecheck       # tsc (main/preload/shared) + vue-tsc (renderer)
pnpm lint            # ESLint on src/
pnpm test            # vitest, watch mode, all suites
pnpm test:unit       # tests/unit, no Docker
pnpm test:drivers    # tests/drivers, Docker via testcontainers (SQLite needs none)
pnpm test:smoke      # boots out/ in Linux containers; run pnpm build first

pnpm exec vitest run tests/drivers/sqlite.test.ts                 # one file
pnpm exec vitest run tests/drivers/sqlite.test.ts -t "addColumn"  # one test by name
```

- Use Node 22.13+ (the SQLite driver and its tests use `node:sqlite`); the README's "18+" is outdated.
- The Oracle suite skips itself if its container fails to start, and smoke tests skip if `out/` is missing, so a green run does not prove either ran.
- `tests/` is outside both `typecheck` and `lint`.
- The pre-commit hook runs `eslint --fix` on staged `src/` files. CI runs only on `v*.*.*` tags (`release-rpm.yml`: build, driver and smoke tests, RPM + DNF repo on GitHub Pages) and runs neither typecheck nor lint.

## Architecture

All database and filesystem work happens in the main process. A request crosses these layers:

```
Vue component → renderer/services/api.ts → preload allowlist → ipcMain.handle (main/index.ts)
              → withDriver() → connection pool → IDatabaseDriver implementation
```

**A new IPC channel needs three edits**: the handler in `src/main/index.ts`, `ALLOWED_INVOKE_CHANNELS` in `src/preload/index.ts`, and a typed wrapper in `src/renderer/services/api.ts`.

The reverse direction is narrower: each driver class has a static `queryLogger`, wired up in `createWindow()`, which pushes every statement over `query:log` to the renderer's `LogPanel`.

### Five drivers, one interface

`IDatabaseDriver` (`src/shared/types/database.ts`) is implemented by the MySQL, PostgreSQL, SQLite, SQL Server and Oracle drivers in `src/main/drivers/`. A new interface method must be implemented in all five. Engine differences are exposed to the UI through `getCapabilities()` and `getSupportedTypes()`.

The connection form only offers MySQL, PostgreSQL and SQLite; SQL Server and Oracle have drivers and tests but cannot be selected in the UI.

### Shared pipelines

These replaced per-driver or renderer-side SQL building; extend them instead of adding another copy.

- **Grid row edits**: the renderer sends a `RowEdit`; `drivers/dml.ts` builds bound, dialect-correct SQL, and also the display string for the confirmation dialog.
- **Schema changes**: `renderer/services/schemaDiff.ts` produces `SchemaChanges`; `drivers/schema-migration.ts` both applies it and previews it (by replaying it in the driver's dry-run mode). It is transactional only where `supportsTransactionalDDL` is true (not MySQL or Oracle).
- **Table filter box**: `drivers/filter.ts` decides between raw `WHERE` SQL and a `LIKE` search across all columns.
- **CSV import**: `insertRows()` with `drivers/bulk-insert.ts` batching, inside one transaction.

## Conventions

- **SQL**: quote with the driver's `escapeIdentifier()` / `escapeStringLiteral()`, never by hand, and bind values as parameters.
- **IPC payloads**: Vue proxies and BigInts cannot cross. `api.ts` passes objects through `clean()`; drivers sanitize result rows.
- **i18n**: user-visible renderer strings use `$t('section.key')`; add each key to all four languages (`en`, `es`, `ca`, `fr`) in `i18n.ts`.
- **Bundling**: runtime libraries are bundled into the main output, so they belong in `devDependencies`. Only native modules that must stay external (`oracledb`) go in `dependencies` and `NATIVE_EXTERNALS` in `electron.vite.config.ts`.
- **UI**: reuse the primitives in `renderer/components/ui/`.

## Where to read more

- [src/main/CLAUDE.md](src/main/CLAUDE.md): connection lifetime, driver rules, files in `~/.arumu/`
- [src/renderer/CLAUDE.md](src/renderer/CLAUDE.md): app state, persistence, errors, hotkeys, styling
- [src/preload/CLAUDE.md](src/preload/CLAUDE.md): IPC allowlists
- [src/shared/CLAUDE.md](src/shared/CLAUDE.md): shared types
