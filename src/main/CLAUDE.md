# Main Process (`src/main/`)

`index.ts` holds all IPC handlers, the in-memory `activeServers` list, config file persistence and window creation.

## Connection lifetime

DB-backed handlers go through `withDriver(serverName, database, fn)`; don't construct and connect a driver in a handler.

```ts
ipcMain.handle('api:myNewAction', async (_event, serverName: string, dbName: string) =>
  withDriver(serverName, dbName, driver => driver.someMethod(dbName)));
```

- `connection-pool.ts` leases idle drivers keyed by server + database. A driver is discarded if `fn` throws, and `fn` must not leave a transaction open.
- **Always pass the database.** PostgreSQL, SQLite and SQL Server ignore the `database` argument of most driver methods and act on whatever the connection was opened with.
- Call `connectionPool.evict(name)` when a server's config changes or it disconnects.
- `createDriver()` without `connect()` is used for dialect-only calls (capabilities, types, row-edit and schema previews), so those paths must not require a connection.
- The sidebar tree is cached on `activeServers`; `invalidateTree()` drops it (`api:executeSql` does so for DDL statements).

## Drivers

- Run statements through the driver's private `exec()`/`run()` helpers. They feed `queryLogger` and honor dry-run mode; a schema method that calls the client library directly would execute during a preview.
- Dry-run returns empty results, so statements that depend on a lookup can be missing from the preview.
- A new driver also needs `createDriver()`, the `type` unions in `shared/types/database.ts`, `queryLogger` wiring in `createWindow()`, and the connection form.

MySQL specifics:

- `exec()` uses `execute()` (prepared-statement protocol), which rejects some statements, including transaction control; `beginTransaction`/`commit`/`rollback` use the `mysql2` methods instead. User queries go through `exec()` too.
- `dateStrings: true`: DATE/DATETIME come back as strings to avoid timezone shifts.
- `information_schema` column-name casing varies by server version; read keys case-insensitively.
- Column `EXTRA` values and FK rules are interpolated into DDL, so they are checked against allowlists. Keep it that way.

## Errors

Throw `Error` with a user-readable message. `DB_ERROR_MESSAGES` maps error codes for `api:connect` only. `console.error` and uncaught exceptions are appended to `~/.arumu/error.log`.

## Config files (`~/.arumu/`)

- `connections.json`: passwords stored as `enc:<base64>` via `safeStorage`, plaintext if encryption is unavailable. Read and write through `getStoredServers()`/`saveStoredServers()`, which handle this.
- `state.json` (UI state), `settings.json` (language, theme, density, hotkeys)
- `query_history.json` (newest first, capped at 500), `snippets.json`
- `error.log`
