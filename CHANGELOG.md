# Changelog

## v0.1.0

- Added session inspection and verified native per-turn forking for Codex (`thread/fork`), Claude Code (`--fork-session --resume-session-at` with active-branch/sidechain/tool-only UUID parsing, exact `cwd` verification, and unlinked cross-workspace UI hints), Pi (pre-PTY verified `createBranchedSession`), and OpenCode v2 (`session_v2`/`session_message`/`session_part` SQLite reader, `opencode api session.fork`, and v1 fallback), plus preview-before-send context handoff for AGY preserving Turn #1 goals.
- Added read-only external/image file previews with local-volume, symlink/junction, and sensitive-path guards, clickable file links across terminal output and AI records, and zone-based file drag-and-drop (live terminal panes insert escaped paths; the top preview pill and non-terminal zones open/preview).
- Replaced file-tree deletion prompts with a native Recycle Bin confirmation dialog enforcing workspace locks, target-type checks, and symlink/junction rejection.
- Hardened AI CLI/curl validators, DB plugin XSS/CSP handling, plugin host checks, and workspace bounds.
- Added macOS ARM64 and Linux x64 native support: POSIX external file preview (`openat`/`O_NOFOLLOW`/`fstatfs` local-volume checks), shared `ae-credentials` crate (macOS Keychain and Linux Secret Service over session D-Bus with no plaintext fallback, plus serialized `trailterm-db` writes), unified Unix CLI discovery (`unix_cli` covering `PATH`, Homebrew, npm, pnpm, Volta, Bun, mise, asdf, and Cargo), and macOS/Ubuntu CI verification (`macos-15` and `ubuntu-latest`).
- Added `.github/workflows/desktop-release.yml` and `scripts/release-unix.sh` for `v*` tags and manual dispatch to build unsigned, unnotarized draft releases across Windows x64 (NSIS/MSI), macOS ARM64 (`.dmg` with `icon.icns` and bundled `ae-proxy` sidecar check), and Linux x64 (`.deb`/`.AppImage`), including unified `SHA256SUMS.txt`, per-platform notices/`MPL-SOURCES`, `objc2`/`dlopen2` license supplements, and CycloneDX SBOM.

## Pre-v0.1.0 · Early Windows source preview

- Added English and Chinese build instructions and a disposable Git review exercise.
- Removed the legacy default plugin source and its download entries. Existing custom HTTPS sources remain configured. Local ZIP import remains available.
- Stopped automatic retries after registry failures. Custom registry metadata can no longer assign official or trusted status.
- Preserved existing configuration paths, crate names and protocol identifiers. No manual data migration is required for this change.
