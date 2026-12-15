# 001: Recreate Billing Project in Pure Blaze
**Goal:** Recreate `/mnt/Projects/Billing` completely inside `/mnt/Projects/Blaze/billing_blaze/` using pure Blaze (`.bl`) without modifying `/mnt/Projects/Billing` or Blaze's Rust compiler/VM, and document every roadblock encountered.

**Done when:**
- [x] `billing_blaze/database.bl` passes CRUD, search, analytics, SQLi-safety, and tariff checks against SQLite.
- [x] `billing_blaze/bill_generator.bl` generates A4 HTML receipts (3 themes) and WhatsApp text receipts (and documents PDF generation roadblocks).
- [x] `billing_blaze/backup_manager.bl` creates valid ZIP backups in pure Blaze (or documents exact compression/ZIP roadblocks) and handles backup config/listing.
- [x] `billing_blaze/server.bl` serves the web UI (`static/index.html` with `__INITIAL_DATA__`) and all `/api/*` REST endpoints over `aio` TCP sockets.
- [x] `billing_blaze/desktop_app.bl` + `updater.bl` + `tests/test_billing.bl` run end-to-end via `blaze run`, and a full roadblock report is compiled from actual execution results.

## Approach
Build the entire backend (`paths.bl`, `version.bl`, `database.bl`, `bill_generator.bl`, `backup_manager.bl`, `updater.bl`, `server.bl`, `desktop_app.bl`) in pure Blaze (`.bl`) under `/mnt/Projects/Blaze/billing_blaze/`, running on the Blaze VM (`john/blaze/target/debug/blaze run`) and also testing `blaze build --target native` to verify AOT roadblocks. Reuse the self-contained HTML/CSS/JS frontend (`static/index.html` copied into `billing_blaze/static/`) served by our pure-Blaze `aio` HTTP/1.1 server, since Blaze `wasm32` UI bindings are not implemented yet. Never shell out to Python or external CLI helpers (`zip`, `sqlite3`, `wkhtmltopdf`) to fake missing stdlib features — implement pure-Blaze solutions where feasible (e.g., STORE-mode ZIP + CRC32, SQL escaping, HTTP/1.1 parser) and log every missing capability or bug as a concrete roadblock.

## Steps
- [x] 1. Scaffold `billing_blaze/` (`VERSION`, `paths.bl`, `version.bl`, `static/index.html`) and verify local module imports & formatting (`blaze run`). → verify: `blaze run billing_blaze/version.bl`
- [x] 2. Implement `billing_blaze/database.bl` (schema, WAL, default settings/tariffs, CRUD, search, analytics, SQL escaping). → verify: database unit tests pass via `blaze run`
- [x] 3. Implement `billing_blaze/bill_generator.bl` (A4 HTML receipt generator, WhatsApp receipt, PDF roadblock test). → verify: HTML & WhatsApp output checks pass
- [x] 4. Implement `billing_blaze/backup_manager.bl` (pure-Blaze ZIP archive builder with CRC-32, manifest, config, backup listing, Google Drive roadblock). → verify: generated `.zip` verified with `unzip -t` / Python `zipfile` check
- [x] 5. Implement `billing_blaze/updater.bl` and `billing_blaze/server.bl` (async HTTP/1.1 parser, router, static serving, `__INITIAL_DATA__` injection, all `/api/*` endpoints). → verify: live HTTP API tests against running server pass
- [x] 6. Implement `billing_blaze/desktop_app.bl` (port probe, server startup, browser/GUI fallback) + `tests/test_billing.bl` (porting `test_billing_system.py` + `counsel_of_five_test.py`) + test `blaze build --target native` + compile complete roadblocks report. → verify: full test suite passes via `blaze run`

## Risks / open questions
- `sqlite` module lacks parameterized queries, `changes()`, and `close()`.
- `net.http` cannot read binary responses (`.exe` updater downloads) and `fs` lacks `mtime`.
- `zip`/`zlib`, PDF rendering (`QPdfWriter`), Linux GUI/WebView (`pywebview`), and `wasm32` DOM UI do not exist in Blaze.
- Single-threaded `aio` loop vs concurrent requests and large (`~250 KB`) HTML responses over `aio.tcp_write`.

## Out of scope
- Modifying `/mnt/Projects/Billing` (strictly read-only).
- Modifying Blaze's Rust compiler/VM (`john/blaze/src/`) to add missing features.
- Windows Inno Setup `.exe` installer packaging (`packaging/`).
