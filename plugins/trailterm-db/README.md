# TrailTerm Lite DB (`trailterm-db`)

Ultra-lightweight standalone database & vector DB split-pane plugin for TrailTerm.

## Supported Engines

- **Relational SQL**: MySQL / MariaDB, PostgreSQL (with automatic `pgvector` column detection & similarity query helper), SQLite
- **Key-Value**: Redis / Valkey (safe `SCAN` cursor browser, TTL/type inspection, structured value view, guarded command console)
- **Vector Databases**: Qdrant, Milvus (RESTful v2), Chroma (v2 / v1) — collection metadata, point scrolling, top-K vector similarity search

## Security Highlights

- `#![forbid(unsafe_code)]`, single native binary. Linux builds require pkg-config and libdbus-1-dev.
- Loopback-only (`127.0.0.1:0`), strict `Host` and `Origin` validation (anti-DNS-rebinding), constant-time 256-bit token authentication, strict CSP (`script-src 'self'`, `frame-ancestors`, externalized `/app.js`).
- Connection passwords & API keys are encrypted with Windows DPAPI (`CurrentUser`, purpose-bound entropy, `dpapi2:` format; legacy `dpapi:` remains readable) in `~/.trailterm/plugin-data/trailterm-db/connections.json` and are never returned to the browser UI in plaintext. macOS uses Keychain and Linux uses Secret Service over the session D-Bus. On those platforms the file stores an opaque reference bound to the connection ID. Unlock the credential store before saving or reading passwords. No plaintext fallback is used.
- **No TLS/SSL yet for MySQL / PostgreSQL / Redis**: database connections currently use plain TCP. Use only on localhost, trusted private networks, or through an SSH tunnel.
- **Read-Only Mode** (on by default) and **High-Risk Operation Confirmation** (`DROP`, `TRUNCATE`, `DELETE`/`UPDATE` without `WHERE`, Redis `FLUSHALL`/`DEL`, etc.) are client-side guards and do not replace a least-privilege database user.
- "发结构给终端" sends only sanitized schema / collection metadata to the adjacent terminal (never credentials or raw rows).

## Build & Package

```powershell
pwsh -File .\plugins\trailterm-db\package.ps1
```

Then import `plugins/trailterm-db/dist/trailterm-db-windows-x64.zip` in TrailTerm via **设置 ⚙ → 扩展插件 → 插件管理 → 导入本地包 (.zip)**.

The package script requires Python 3.11+ and includes `LICENSE` and `THIRD-PARTY-NOTICES.txt`.

## License

[MIT](../../LICENSE). Retain the copyright and permission notice when distributing copies or substantial portions. Third-party components retain their own licenses.
