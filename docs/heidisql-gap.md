# HeidiSQL features the Rust app does not have yet

Inventory made against HeidiSQL 12 (menus, context menus, tabs and dialogs), checked against what `crates/` implements. `[x]` is done in this list's work, `[ ]` is pending, `(skip)` is left out on purpose and says why. Each item is one commit once implemented and tested.

Already in the Rust app and therefore not listed: saved connections (MySQL/MariaDB, PostgreSQL, SQLite), tree of databases and tables with sizes and filters, table data with sort/filter/pages, row insert/edit/delete, CSV import, CSV and SQL export of a table, structure editing (columns, indexes, foreign keys, CREATE/ALTER, maintenance), SQL editor with tabs, history, snippets, completion and explain, process list, server variables and status, settings, session restore.

## A. Database tree

- [x] A1. Right-click menu on the tree (connection, database, table), the base for the rest
- [x] A2. Copy name and Copy CREATE statement of a table
- [x] A3. Create database (name, character set, collation)
- [x] A4. Drop database
- [x] A5. Alter database (character set, collation)
- [x] A6. Drop table(s), with confirmation
- [x] A7. Truncate table (HeidiSQL: "Empty table")
- [x] A8. Rename table
- [x] A9. Duplicate table (structure only, or with data)
- [x] A10. Create new table
- [x] A11. Views in the tree: list, open data, show CREATE, drop
- [x] A12. Stored procedures and functions in the tree: list, show CREATE, drop
- [x] A13. Triggers in the tree: list, show CREATE, drop
- [x] A14. Events in the tree (MySQL): list, show CREATE, drop
- [x] A15. Edit a view, routine, trigger or event as SQL text in a tab, and start new ones from a script; MySQL scripts understand DELIMITER
- [x] A16. Details of the tables (kind, rows, size, engine, dates, comment) in a dialog from the database menu
- [x] A17. Sort the tables of the tree by name or size; collapse all
- [x] A18. "Disconnect all" in the connection menu
- [x] A19. Put a table name in the editor (tree menu: Insert the name in the query; dragging is not done)

## B. Table structure

- [x] B1. Table options: engine, row format, collation, comment, auto-increment (MySQL; comment on PostgreSQL)
- [x] B2. Column default kinds: none, NULL, text, expression, and ON UPDATE CURRENT_TIMESTAMP
- [x] B3. Check constraints (list, add, edit, drop) on MySQL/MariaDB and PostgreSQL; SQLite needs the table rebuilt (B6)
- [x] B4. Index method (BTREE/HASH…), prefix length (MySQL) and sort order of each column
- [x] B5. Partitions: a read-only tab with name, method, expression, values, rows and size (MySQL, MariaDB and PostgreSQL)
- [x] B6. SQLite rebuilds the table to change a column (type, null, default, position), drop a key column, and add or drop foreign keys and the primary key; refuses when it would lose checks, collations or expression indexes
- [x] B7. Engine and collation of a new table: the Options tab of its structure (no separate choice at creation)

## C. Table data (grid)

- [x] C1. Select several rows (shift/ctrl click) and delete them together
- [x] C2. Copy selected rows as CSV, JSON, HTML, Markdown, SQL INSERT, LaTeX, Wiki
- [x] C3. Duplicate row
- [x] C4. Quick filter from a cell (equal, not equal, like, greater, less, is null)
- [x] C5. Choose which columns to show (Columns button; remembered per table while the app runs)
- [x] C6. Find text in the loaded rows (Ctrl+F)
- [x] C7. Foreign key lookup: a cell of a single-column foreign key offers the first 500 rows of the referenced table to pick from
- [x] C8. Calendar (and time of day) in the editor of a date, datetime or timestamp cell
- [x] C9. Memo editor (several lines) for text cells, hex dump of binary cells, load a file into a cell and save a cell to a file (no image viewer)
- [x] C10. Export the shown page, the marked rows or all matching rows to any text format or an Excel workbook
- [x] C11. Export the result of a query tab (button beside its status, same formats)
- [x] C12. Batch edits: with Batch on, edits are kept, shown on the rows (changed, deleted, added) and posted together or dropped; inserts from the form and files in cells still run at once
- [x] C13. Row count is exact (count(*)); the rows can reload every 5, 10, 30 or 60 s
- [x] C14. Sort by several columns (Ctrl or Shift on a column head adds it; a third click takes it out)
- (skip) C15. Show the SQL that loaded the data: the statement log already shows it

## D. SQL editor

- [x] D1. Run the selection, and run the current statement (already there: F9 runs the selection if there is one, Shift+F9 the statement at the cursor)
- [x] D2. Format (beautify) SQL
- [x] D3. Comment and uncomment lines (Ctrl+/)
- [x] D4. Open and save .sql files (drag and drop and recent files left out)
- [x] D5. Find and replace in the editor (built into the editor component)
- [x] D6. Several result sets of a script, one tab each (already there)
- [x] D7. Bind parameters (`:name`) asked in a dialog
- [x] D8. Insert SQL functions from a menu (keywords come from completion)
- [x] D9. Query helpers: generate SELECT, INSERT, UPDATE, DELETE for the table in the tree (CREATE is "Copy CREATE")
- [x] D10. Run with "continue after errors" (Electron parity), per tab
- [x] D11. Word wrap and show whitespace toggles; zoom with Ctrl+= / Ctrl+- / Ctrl+0 (per tab)
- [x] D12. Duplicate line (Ctrl+Shift+D), move line (Alt+Up/Down), select the next occurrence (Ctrl+D)
- [x] D13. Reopen a closed tab (Ctrl+Shift+T; the last ten that had text)
- [x] D13b. Pin a tab (right click on a tab): it goes to the front, shows a pin and cannot be closed

## E. Tools

- [x] E1. Run SQL file (without opening it in the editor), with progress (database menu)
- [x] E2. Export database as SQL (several tables, structure/data/drop options, to a file)
- [x] E2b. Export to the clipboard or to one file per table
- [x] E2c. Options for the dump (create database, rows per INSERT)
- [x] E3. Insert files as rows (table menu): contents into a column, the file name into another
- [x] E4. Find text in all the tables of a database (database menu); a hit opens its table filtered by the text
- [x] E5. Edit several tables at once: engine, collation, comment (database menu; PostgreSQL only has the comment)
- [x] E6. Table maintenance for several tables at once (check, analyze, optimize, repair; database menu)
- [x] E7. Copy a table (structure and rows) to another database or server of the same kind (table menu)
- [x] E8. Compare the structure of two tables (columns, indexes, foreign keys, checks) from the table menu
- [x] E9. Users and privileges (MySQL: accounts, host, privileges on the server or a database; PostgreSQL: roles, attributes and database privileges); statements are shown before they run
- [x] E10. Command statistics (uptime is in Server information)
- [x] E11. Flush privileges, tables, logs and other FLUSH commands (MySQL)
- [x] E12. Export and import the saved connections (connection menu; passwords are never written or read)

## F. Connection

- [x] F1. SSL/TLS (MySQL, PostgreSQL): none, encrypted, or verified against the system roots and an optional certificate file (client certificates are not offered)
- [x] F2. SSH tunnel through the system ssh (key or agent; no password login)
- [x] F3. Unix socket (MySQL, PostgreSQL): a host that is a path (named pipes are Windows only)
- [x] F4. Connection timeout, query timeout and TCP keep-alive (PostgreSQL)
- [x] F5. Compression (MySQL); other options come as asked
- [x] F6. Startup script run on each connection that opens
- [x] F7. Per-connection colour and comment; "Connect on startup"
- [x] F8. Auto reconnect on a lost connection (PostgreSQL reopens a closed client; MySQL opens one connection per statement)
- [x] F9. Prompt for the password at connect time
- [x] F10. Server version and details shown for the connection

## G. Preferences

- [x] G1. Data formats: NULL colour, thousands separator, date format (applied to values that look like numbers and dates)
- [x] G2. Fonts of the editor (family and size) and the grid (size)
- [x] G3. Grid options: row numbers, zebra rows, bold primary-key headers, grid font size
- [x] G4. Editor options: tab width, hard tabs, line numbers, indent guides, wrapping and whitespace by default (auto indent and current-line highlight are the editor's own)
- [x] G5. Size of the query log, and also writing it to queries.log, which rotates at 1 MiB
- [x] G6. Ask before closing the window; do not reconnect to the servers that were open (close dialog is untested)

## Order

A1, A2, A3, A4, A6, A7, A8, A9, A10, A5, A11, A12, A13, A14, C1, C2, C3, C4, D1, D3, D2, D4, D9, E1, E2, C5, C6, B1, B2, then the rest as the code allows. The first ones come first because they are the base of the following ones (the tree menu) or the most used.
