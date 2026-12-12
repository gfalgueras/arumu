# Shared Types (`src/shared/types/database.ts`)

Types shared by main and renderer, imported as `@shared/types/database`. The alias is declared in `electron.vite.config.ts`, both tsconfigs and `vitest.config.ts`.

- `IDatabaseDriver`: a new method must be implemented in all five drivers, then exposed over IPC.
- The engine `type` union is repeated on `ServerInfo`, `StoredServer` and `createDriver()` in `main/index.ts`.
- `ColumnInfo.type` is the base type name, with `length` held separately. `_id` is a renderer-only key used to detect renames when diffing schemas.
- `CellValue` separates a bound literal (`value`) from SQL passed through verbatim (`expr`).
- `AppState.expandedDatabaseIds` entries are `"serverName:dbName"`.
