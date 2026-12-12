# Renderer (`src/renderer/`)

Vue 3 SPA with no Node.js access. All backend calls go through `services/api.ts`; never call `window.electronAPI.invoke` from a component.

## State (`App.vue`)

There is no store: `App.vue` owns server, selection, tab and layout state, and children emit events up to it.

- `servers` is a `shallowRef`. Replace the array and the changed objects; in-place mutation does not re-render.
- `activeTab` is `'data'`, `'schema'`, `'processes'`, `'variables'` or a query tab id.
- Selecting a server or database clears the narrower selection and moves off a tab that is no longer visible. Selecting a table does not switch tabs.
- Persistence: a deep `watch` saves after 1 s through `api.saveAppState()`, and `initApp()` restores and reconnects servers. A new persisted field needs `AppState`, the watch sources, `saveState` and `initApp`. The selected database and table are deliberately not restored.
- `services/tableDataCache.ts` is an LRU of loaded table pages; invalidate it when a server's data or schema is refreshed.

## Errors and logging

`showError(title, detail?)` from `errorService.ts` adds an entry to `logService.ts`, which `LogPanel` renders together with the `query:log` feed from the drivers.

## Hotkeys

`hotkeys.ts` holds a reactive map with defaults Close Tab `Ctrl+W`, New Tab `Ctrl+T`, Execute All `F9`, Execute Statement `Shift+F9`. Use `matchesHotkey()` for DOM events and `toCodeMirrorKey()` for CodeMirror keymaps.

## Styling

Tailwind v4 utilities, no `tailwind.config.js`. Dark mode is the `dark` class on `document.documentElement`.

| | Light | Dark |
|---|---|---|
| Background | `slate-50` | `slate-950` |
| Card/panel | `slate-100` | `slate-900` |
| Border | `slate-200` | `slate-800` |

Accent: `blue-500` / `blue-600`.
