# TrailTerm Plugin Template (`hello-split`)

Minimal, zero-dependency starter for building split-pane plugins for TrailTerm.

## Quick Start

1. Package this folder into a `.zip`:
   ```powershell
   pwsh -File .\package.ps1
   ```
2. Open TrailTerm → **Settings (⚙)** → **插件管理 (Manage Plugins)** → **导入本地包 (.zip)** and choose `hello-split.zip`.
3. Right-click inside any `pwsh` terminal → click **打开示例插件 (Hello Split)** to open it in a split pane alongside your terminal.

## Security Contract

- **Loopback Only**: Always bind `127.0.0.1:0` (ephemeral port >= 1024).
- **Handshake**: Emit `{"ready":true,"port":<port>,"protocol":1}\n` as the first line on `stdout`.
- **Host & Token Auth**: Reject requests whose `Host` header does not equal `127.0.0.1:<port>`, and verify `TRAILTERM_PLUGIN_TOKEN` via constant-time comparison.
- **Clean Environment**: TrailTerm starts plugins with `env_clear()`. Only OS runtime variables and `TRAILTERM_*` (`TRAILTERM_PLUGIN_ID`, `TRAILTERM_PLUGIN_TOKEN`, `TRAILTERM_BRIDGE_TOKEN`, `TRAILTERM_THEME`, `TRAILTERM_LOCALE`, `TRAILTERM_DATA_DIR`, and `TRAILTERM_WORKSPACE` only if `workspaceAccess: "readonly"`) are provided.
- **Sandboxed UI Bridge**: Plugins run inside `<iframe sandbox="allow-scripts allow-forms allow-same-origin">` with no Tauri IPC access. To insert text into the active terminal (never auto-executes Enter), declare `"terminal.inject"` in `plugin.json` and post:
  ```js
  window.parent.postMessage({ type: "trailterm:terminal.inject", bridgeToken, text }, "*");
  ```

## License

[MIT](LICENSE). Retain the copyright and permission notice when distributing copies or substantial portions. Third-party components retain their own licenses.
