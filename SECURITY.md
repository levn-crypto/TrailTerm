# Security and data flow / 安全与数据去向

## Private reports / 私下报告

Use **Security → Report a vulnerability** on the repository if available. If unavailable, ask for a private contact without posting exploit details or data. No public security mailbox has been designated. Include version, OS, impact and a minimal synthetic example only.

若仓库已启用私密漏洞报告，请从 Security 进入。入口不可用时只询问私密联系方式，勿在公开 Issue、PR 或截图中披露漏洞细节、真实路径、密钥、业务数据或完整会话。

## Data flow / 数据流向

The [Git exercise](README.md#try-a-change-in-five-minutes) needs no external AI service. Dependency installation may contact package registries. For other workflows, check the destination before sharing.

- **Local data** — Workspace indexing, checkpoints and session previews read local files. Session readers look under the home-directory paths listed below. Local summaries can still contain private information.
- **External programs** — Terminals, native plugins and pytest execute code with your account's access. CLIs may send terminal input and MCP results to their providers. Quota checks read local records or run `agy usage --json`, which may use the network.
- **Remote services** — AI commit messages and session handoffs use the saved API or CLI mode. A CLI may forward changes and project context to a remote service. With no configuration file, Auto selects the first available CLI. A configuration read error or failed request stops the operation. Workspace handoff summaries require API mode. Git remotes, databases, SSH hosts and JumpServer receive operations directed to them.
- **Plugin downloads** — Opening Marketplace with a saved source can fetch its index. Installation contacts package hosts or mirrors. A checksum supplied by the same registry cannot establish publisher identity. Clear the custom source to disable browsing.

| Feature | What to review before use |
| --- | --- |
| Local workspace / 本地工作区 | 文件、Git 差异、语义索引和检查点在本机处理，可能包含源码。仅打开可信项目。保留旧版 agent-editor 配置路径，无需手工改名。 |
| Session history / 历史 | 从用户目录下的 `.codex/sessions`、`.claude/projects`、`.pi/agent/sessions`、`.gemini/antigravity/brain`、`.gemini/antigravity-cli/brain` 以及 OpenCode 本地 SQLite 数据库（`$XDG_DATA_HOME/opencode/opencode.db`、`~/.local/share/opencode/opencode.db` 或 Windows `%LOCALAPPDATA%\opencode\opencode.db`）读取本机会话。预览、原生分叉和交接可能包含输入、输出或文件路径。 |
| Terminal and MCP / 终端与语义工具 | 终端程序按本机权限运行。发送文本、提供语义查询结果或粘贴交接内容后，CLI 可能转发至其服务商。核对目标、账号及内容，勿假设终端仅在本地处理。 |
| AI actions / AI 整理与提交信息 | 提交说明和会话交接使用已保存的 API 或 CLI 模式。CLI 可能将差异和项目上下文发往远程服务。没有配置文件时，自动模式选择首个可用的 CLI。配置读取或请求失败时会停止，不会切换服务。工作区交接摘要只支持 API 模式。 |
| Quota / 额度 | Codex 读取本机会话，Claude 可读取 statusLine 缓存，agy 调用 `agy usage --json`，外部命令可能联网。估算不代表账户余额。 |
| Plugins / 插件 | 默认不提供在线源。保存的自定义 HTTPS 源仍有效，打开市场可能请求索引，安装时会访问包地址或镜像。通过「市场源 → 清除自定义源」停用。SHA-256 用于核对包内容，不能证明来源。插件在用户权限下运行，可能读取文件及联网。检查 `~/.trailterm/plugins` 和 `~/.trailterm/plugin-data` 中的本地数据。 |
| Connections / 远程连接 | DB 查询发往所选数据库，SSH 命令与文件传输经过目标主机或 JumpServer。`trailterm-db` 当前对 MySQL / PostgreSQL / Redis 使用无 TLS 的明文 TCP，仅限本机、可信内网或经 SSH 隧道使用。使用低权限测试账号，把表结构或输出交给 Agent 前再次脱敏。 |
| Git and tests / Git 与测试 | 远程 Git 操作联系配置的远端。pytest 会执行项目代码和依赖，可访问本机文件与网络。 |
| Updates / 自动更新 | 启动时（可在设置中关闭）或手动点击检查更新时，仅请求 GitHub Releases 的 `latest.json`，不发送任何本机数据或设备标识。安装包下载后必须通过内置 Ed25519 公钥验签才会安装并重启。 |

Treat native plugins, CLIs and tests as programs with your user privileges. Review data before sending it to model endpoints, remote hosts or the clipboard. An offline index does not make external tools offline.
