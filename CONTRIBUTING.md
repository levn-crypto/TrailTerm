# Contributing to TrailTerm

Follow the [Windows build](README.md#build-on-windows) or [中文构建步骤](README.zh-CN.md#从源码构建). Work from the repository root. Use a short-lived branch and keep unrelated formatting out of the diff. Retain the internal `agent-editor-desktop`, `ae-core` and `ae-proxy` names for compatibility.

## Checks

After dependency setup, run a focused offline test first.

```powershell
cargo test -p agent-editor-desktop --locked --offline registry_requires_a_source
```

For broader changes, run the relevant suites. Python is needed for the packaging tests.

```powershell
npm --prefix apps/desktop run verify
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
python -B -m unittest discover -s scripts -p test_plugin_release.py
git diff --check
```

If dependencies are missing, run `cargo fetch --locked` and `npm --prefix apps/desktop ci` online. Include lockfile changes only with intentional dependency changes. Review [third-party notices](third-party/README.md) when changing dependencies or packaging.

## CLI coverage

These are integration paths in the source. No CLI version is certified by this preview. Report the exact version you tested. Use PowerShell's Get-Command for discovery, then launch the CLI in the project terminal.

Windows x64 check on 2026-12-22: `claude --version` returned 2.1.333 and `agy --version` returned 1.5.32. PowerShell did not find `codex` on PATH in this test environment. These checks cover executable discovery and version output only. Authenticated sessions, resume and MCP calls were not exercised.

| CLI | Discovery | Launch | Local history | Fork / Resume | Handoff | Semantic MCP |
| --- | --- | --- | --- | --- | --- | --- |
| Codex | Get-Command codex | codex | sessions JSONL | Native `thread/fork` (`lastTurnId`) / `codex resume ID` | Verified fallback packet | TOML configuration |
| Claude Code | Get-Command claude | claude | projects JSONL (active branch) | Native `--fork-session --resume-session-at` (exact cwd required) / `claude --resume ID` | Cross-workspace UI hint + fallback | Check client configuration |
| Pi | Get-Command pi | pi | `~/.pi/agent/sessions` JSONL tree | Pre-PTY verified `createBranchedSession` / `--session` | Verified fallback packet | Check client configuration |
| OpenCode (v2) | Get-Command opencode | opencode | `opencode.db` (`session_v2` / v1 fallback) | Native `opencode api session.fork` / `opencode --session ID` | v1 DB preview / fallback packet | Check client configuration |
| agy | Get-Command agy | agy | local transcript | New session (`--prompt-interactive`) | Preview-before-send context handoff | JSON configuration |

If history is missing or a CLI changes formats, start a fresh terminal and paste a reviewed Git diff. Check the MCP panel and proxy health separately. A working shell does not establish MCP connectivity. Plugin tools are not exposed through the semantic proxy.

## Controlled pytest runs

The Tests panel requires a trusted Python interpreter with pytest installed. After independently verifying the interpreter, pin it in the PowerShell session used to launch TrailTerm.

```powershell
$env:AE_TEST_PYTHON = (Get-Command python.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$env:AE_TEST_PYTHON_SHA256 = (Get-FileHash -LiteralPath $env:AE_TEST_PYTHON -Algorithm SHA256).Hash
& $env:AE_TEST_PYTHON -m pytest --version
```

Review the resolved path before pinning. The hash detects later changes to the executable. It does not verify the initial installation or installed packages. Recheck the interpreter after upgrades. Missing settings disable controlled runs only. Terminal commands and the separate `AE_SMOKE_PYTHON` smoke harness are unaffected.


## Submitting a change

Describe the problem, steps using disposable data, expected and observed behavior, and checks run. Remove usernames, tokens, internal addresses and session content. Use [private reporting](SECURITY.md) for vulnerabilities. Avoid pushing plugin release tags during testing.
