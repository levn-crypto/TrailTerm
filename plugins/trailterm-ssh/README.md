# TrailTerm Lite SSH (`trailterm-ssh`)

Ultra-lightweight SSH Terminal + SFTP File Manager plugin (Xshell + Xftp style) for **TrailTerm**.

## Highlights
- **Ultra-Lightweight**: Single-binary Rust plugin (~2.11 MB EXE, **0.94 MB ZIP**) with embedded `xterm.js 6.0.0` + `addon-fit 0.11.0`, ~18 ms startup, zero TrailTerm core changes.
- **Security First**:
  - `#![forbid(unsafe_code)]` across all plugin Rust code.
  - Windows **DPAPI (`CurrentUser`)** encrypted credentials bound to `(id, host, port, username, auth_method)`.
  - Private key files are picked via native Windows dialog and staged in Rust memory (never sent to browser DOM).
  - Strict **TOFU** host key verification (`known_hosts.rs`) before authentication; host key/algorithm changes are hard-blocked.
  - Loopback-only (`127.0.0.1:0`), constant-time `X-TrailTerm-Plugin-Token` auth, strict `Host` & `Origin` checks, one-time 15s WebSocket tickets, CSP `script-src 'self'`.
  - **SFTP Read-Only Lock** by default (`sftp_policy.rs`) with 30-second one-time confirmations for delete/overwrite and atomic temp-file downloads.
  - Safe **Send to Agent** (`terminal.inject`): strips ANSI/control characters and requires explicit preview confirmation (never auto-Enter).

## Build & Package (Offline after lock)
```powershell
Set-Location .\plugins\trailterm-ssh
cargo test --locked --offline
cargo clippy --all-targets --locked --offline -- -D warnings
cargo build --release --locked --offline
```

The release workflow creates `dist-release/trailterm-ssh-windows-x64.zip` (`plugin.json` + `trailterm-ssh.exe` + `LICENSE` + `THIRD-PARTY-NOTICES.txt` + `xterm-LICENSE.txt` + `addon-fit-LICENSE.txt`).

## License

[MIT](../../LICENSE). Retain the copyright and permission notice when distributing copies or substantial portions. Third-party components retain their own licenses.
