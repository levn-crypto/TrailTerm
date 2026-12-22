# TrailTerm Lite JumpServer (`trailterm-jumpserver`)

Ultra-lightweight **JumpServer Bastion** terminal plugin (100% over **HTTPS/WSS 443**, no port `2222` required) for **TrailTerm**.

## Highlights
- **Ultra-Lightweight**: Single-binary Rust plugin (**1.94 MB EXE**, **0.92 MB ZIP**, 47 crates) with embedded `xterm.js 6.0.0` + `addon-fit 0.11.0`, ~1.1 MB private RAM, zero TrailTerm core changes.
- **Pure 443 HTTPS + WSS + ZMODEM (`sz`/`rz`)**:
  - Authenticates with personal JumpServer **AccessKey (ID + Secret)** via HTTP Signature (`HMAC-SHA256`).
  - Supports JumpServer **v2.28+** (`/api/v1/perms/users/assets/`, Luna tree fallback, `system-users`, `/api/v1/authentication/connection-token/`) with automatic v3/v4 `permed_accounts` fallback.
  - Connects to KoKo Web Terminal over `/koko/ws/terminal/` & `/koko/ws/token/` with multi-tab concurrent sessions inside one split pane.
  - Pure-Rust **ZMODEM (`sz` / `rz`)** file transfer over 443 WSS with explicit user confirmation modal, native Windows file dialogs, CRC-16/CRC-32 verification, atomic `.tmp` saves, and 512 MB cap.
- **Security First**:
  - `#![forbid(unsafe_code)]` across all plugin Rust code.
  - Windows **DPAPI (`CurrentUser`)** encrypted AccessKey Secrets bound to `(id, base_url, access_key_id)` — never returned to the UI or written in plaintext.
  - Strict WebPKI TLS 1.2/1.3 certificate validation + optional **TOFU SHA-256 leaf cert pinning** for intranet self-signed certificates (hard-blocks certificate changes; never blindly disables TLS verification).
  - Loopback-only (`127.0.0.1:0`), constant-time `X-TrailTerm-Plugin-Token`, strict `Host` & `Origin` checks, 15-second one-time WebSocket tickets, CSP `script-src 'self'`.
  - Safe **Send to Agent** (`terminal.inject`): strips ANSI/control characters and requires explicit preview confirmation (never auto-Enter).

## Build & Package (Offline after lock)
```powershell
Set-Location .\plugins\trailterm-jumpserver
cargo test --locked --offline
cargo clippy --all-targets --locked --offline -- -D warnings
cargo build --release --locked --offline
```

The release workflow creates `dist-release/trailterm-jumpserver-windows-x64.zip` (`plugin.json` + `trailterm-jumpserver.exe` + `LICENSE` + `THIRD-PARTY-NOTICES.txt` + `xterm-LICENSE.txt` + `addon-fit-LICENSE.txt`).

## License

[MIT](../../LICENSE). Retain the copyright and permission notice when distributing copies or substantial portions. Third-party components retain their own licenses.
