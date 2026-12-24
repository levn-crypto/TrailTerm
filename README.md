<p align="center">
  <img src="apps/desktop/src-tauri/icons/icon.png" width="88" height="88" alt="">
</p>
<h1 align="center">TrailTerm</h1>

<p align="center"><strong>A local-first terminal workspace for coding agents and code review</strong></p>

[简体中文](README.zh-CN.md) · [Download](https://github.com/levn-crypto/TrailTerm/releases) · [Highlights](#highlights) · [Build from source](#build-from-source) · [Five-minute demo](#try-a-change-in-five-minutes) · [Data and security](SECURITY.md) · [Roadmap](ROADMAP.md)

Run your own CLI, check what changed in Git, and leave a handoff for the next session. Open a database or SSH panel beside the terminal when you need context from a running system.

**Windows x64 · macOS ARM64 & Linux x64 (unsigned CI previews) · v0.1.0 · [MIT](LICENSE)**

Check [GitHub Releases](https://github.com/levn-crypto/TrailTerm/releases) for **Windows x64** NSIS/MSI, **macOS ARM64** `.dmg` and **Linux x64** `.deb` / `.AppImage` installers. Verify downloads against `SHA256SUMS.txt`. If an installer is unavailable, [build from source](#build-from-source) and run `npm --prefix apps/desktop run bundle:windows` or `npm --prefix apps/desktop run bundle:unix`.

The [release workflow](.github/workflows/desktop-release.yml) prepares a draft for `v*` tags with per-platform notices, `MPL-SOURCES` archives and a CycloneDX SBOM. Preview builds are **unsigned and unnotarized**. Windows SmartScreen or macOS Gatekeeper may warn you. Interactive desktop sessions on macOS and Linux still need real-machine validation. The default online plugin registry remains disabled. The [local Git demo](#try-a-change-in-five-minutes) needs no API key.

![TrailTerm showing a Python pricing diff, two passing tests and two changed files in the Git panel](.github/assets/terminal-review.png)

*Reviewing a rounding fix in a sample checkout project. The terminal shows the diff and pytest results alongside the Git panel.*

## What you can do

| Task | Workflow |
| --- | --- |
| Check an agent's edits | Run tests in the integrated terminal and inspect staged and unstaged files in Git. |
| Inspect & fork agent sessions | Browse local history for **Codex, Claude Code, Pi, OpenCode (v2), and AGY**. Fork natively from a chosen turn into a new terminal session (verified with automatic handoff fallback; AGY uses preview-before-send context handoff). Code files remain shared. |
| Preview files & drop paths | Click file paths (`file:line:col`, tracebacks, Markdown links) in terminal output or AI records for read-only text/image preview with local-volume, symlink, and sensitive-path guards. Drop files onto any live terminal pane (including splits) to insert escaped paths, or onto the top preview pill / non-terminal areas to open/preview. |
| Move files safely to Recycle Bin | Delete workspace files or folders from the file tree via a confirmation dialog with workspace-lock, type, and symlink/junction checks. |
| Share context from a service | Open [DB](plugins/trailterm-db/README.md), [SSH](plugins/trailterm-ssh/README.md) or [JumpServer](plugins/trailterm-jumpserver/README.md). Review the selected text and target terminal before sending. |
| Trace a symbol | Explore the local code graph or query it from a compatible MCP client through `ae-proxy`. |
| Hand off unfinished work | Mark a starting point, review subsequent changes, then copy a summary into another session. |

[CLI coverage](CONTRIBUTING.md#cli-coverage) · [Known limitations](KNOWN_LIMITATIONS.md) · [Contributing](CONTRIBUTING.md) · [Changes](CHANGELOG.md)

## Highlights

### Five-agent session history & native turn forking

Open local history in one dialog and fork directly from a chosen turn into a new terminal pane. Forking isolates conversation context only — workspace code files stay shared. Unverified forks fall back automatically to a reviewable handoff packet.

| Agent | Session source | Mode |
| --- | --- | --- |
| **Codex** | `~/.codex/sessions` JSONL | Native `thread/fork` (`lastTurnId`) with boundary verification |
| **Claude Code** | `~/.claude/projects` JSONL (active branch) | Native `--fork-session --resume-session-at` (exact `cwd` required; unlinked cross-workspace UI hint) |
| **Pi** | `~/.pi/agent/sessions` JSONL tree | Pre-PTY verified `createBranchedSession` |
| **OpenCode (v2)** | Local SQLite (`session_v2` / v1 fallback) | Native `opencode api session.fork` (`--session`) |
| **AGY** | Local transcript | Preview-before-send context handoff (preserves Turn #1 goal) |

- **Zone-based drag-and-drop & read-only previews** — Drop files onto any live terminal pane (including splits) to insert escaped paths, or onto the top preview pill / non-terminal areas to preview text or images. Clickable links in terminal output and AI records enforce local-volume, symlink/junction, and sensitive-path checks.
- **Safe Recycle Bin & OS-native credentials** — File-tree deletions use a confirmation dialog with workspace locks, target-type checks, and symlink/junction rejection. Saved API keys and DB passwords use **Windows DPAPI**, **macOS Keychain**, or **Linux Secret Service** over D-Bus with zero plaintext fallback.

## Build from source

### Windows x64

Start in the repository root in PowerShell. Install Git, PowerShell 7, Node.js 22.14 with npm, rustup with Rust 1.95.0 (MSVC), Visual Studio C++ Build Tools with Windows SDK, and WebView2 Runtime. The first build downloads dependencies. Run one command at a time and stop on errors.

```powershell
cargo fetch --locked
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo build --locked --release -p ae-proxy
cargo build --locked --release -p agent-editor-desktop --features tauri/custom-protocol
.\target\release\ae-proxy.exe --health
.\target\release\TrailTerm.exe
```

Expect an `ae-proxy` health response with `ok` set to true. Keep both executables together. To package Windows NSIS/MSI installers with checksums, third-party notices, and a CycloneDX SBOM, run `npm --prefix apps/desktop run bundle:windows`. If a rebuild fails with access denied, close the instance using that output directory.

### macOS ARM64 & Linux x64 (preview)

Install Rust `1.95.0`, Node.js `22.14`, and Python `3.11+` (for `tomllib` in `scripts/third_party.py`). On Linux (Ubuntu 22.04+ recommended), also install the Tauri, AppImage, and Secret Service build packages:

```bash
sudo apt-get install -y --no-install-recommends \
  build-essential pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev \
  librsvg2-dev libssl-dev libxdo-dev libdbus-1-dev dbus-daemon gnome-keyring \
  patchelf file libfuse2
```

From the repository root, fetch locked dependencies and bundle the native installer (`.dmg` on macOS ARM64; `.deb` and `.AppImage` on Linux x64):

```bash
cargo fetch --locked
npm --prefix apps/desktop ci --ignore-scripts
npm --prefix apps/desktop run bundle:unix
```

- **Credential storage**: API keys and database passwords require an unlocked **macOS Keychain** or **Linux Secret Service** (over the session D-Bus). Plaintext fallback is never used.
- **Unsigned / unnotarized**: macOS and Linux bundles are currently unsigned test candidates without Apple notarization. macOS Gatekeeper will warn or block an unsigned `.app`/`.dmg` until explicitly allowed; see [known limitations](KNOWN_LIMITATIONS.md) for current platform caveats.

## Try a change in five minutes

After building, run this in a second PowerShell window. It creates a disposable Git repository and prints its path.

```powershell
$demo = Join-Path $env:TEMP ("trailterm-" + [guid]::NewGuid())
git init -q $demo
Set-Content (Join-Path $demo "price.py") "rate = 1"
git -C $demo add price.py
git -C $demo -c user.name=Demo -c user.email=demo@example.invalid commit -qm baseline
Set-Content (Join-Path $demo "price.py") "rate = 2"
$demo
```

Choose **Open project**, paste the printed path and open the directory. In **Git → Changes**, select `price.py`. You should see `rate = 1` replaced by `rate = 2`. If stale, use **Refresh Diff / Events**. Compare with `git -C $demo diff` in the shell where you created the demo. No remote or account is required for this exercise.

You can stop here. This exercise uses local Git. Leave AI settings blank and skip CLI sign-in, plugins and MCP. The temporary repository remains in your temp directory.

## Connect your tools

- **Agent** — Open a terminal in the project, check the working directory and run an installed CLI such as `codex`, `claude`, `pi`, `opencode`, or `agy`. Sign-in and billing belong to that CLI. See [CLI coverage and fallbacks](CONTRIBUTING.md#cli-coverage).
- **Database** — With Python installed, run `.\plugins\trailterm-db\package.ps1` from the root after fetching dependencies. Import `plugins/trailterm-db/dist/trailterm-db-windows-x64.zip` in the plugin manager, then right-click a terminal to open the enabled plugin. Use a disposable database and verify the target before sending schema text. [DB](plugins/trailterm-db/README.md) · [SSH](plugins/trailterm-ssh/README.md) · [JumpServer](plugins/trailterm-jumpserver/README.md)
- **Review** — In a terminal with a bound message history, open the message directory and choose **Review changes → Mark start now**. Make a change, then **Compare now → Generate handoff summary**. Check the diff before sharing. Other processes can change the same files. Without history, use Git as above.

Read [where data goes](SECURITY.md) before enabling AI features or installing native plugins. See [contributing and controlled pytest](CONTRIBUTING.md), [changes](CHANGELOG.md) and [distribution notices](third-party/README.md).

[MIT](LICENSE) covers original application, official plugin and template code. Third-party components retain their licenses, including [xterm.js](plugins/shared/xterm-LICENSE.txt) and [addon-fit](plugins/shared/addon-fit-LICENSE.txt).
