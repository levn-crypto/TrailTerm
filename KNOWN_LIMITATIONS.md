# Known limitations

[English quick start](README.md) · [中文快速上手](README.zh-CN.md)

| When this happens | What to do |
| --- | --- |
| No public installer or marketplace entries | Build on Windows x64. Import a trusted ZIP or configure a trusted HTTPS registry. Clearing the custom source disables online browsing. Existing custom sources are retained. |
| A CLI or its history is missing | Check PATH in the project terminal and confirm the workspace. Local transcript formats vary. Start a fresh session and provide a reviewed diff if resume fails. See [CLI coverage](CONTRIBUTING.md#cli-coverage). |
| Review changes is missing or cannot start | Use a bound message history and open the Git root with at least one commit. The comparison scans at most 4,000 paths with a 16 MiB text budget per scan. Binary, unreadable or over-budget content may lack a preview. Check Git and the files directly. |
| A plugin cannot send a long schema | A single insertion above 4,096 UTF-16 code units is rejected. Select a smaller excerpt, review it and check the destination terminal. If the target closed, choose the intended terminal again. |
| An agent cannot query an open plugin | The semantic MCP proxy provides code context. Share selected plugin text manually. Review [data flow](SECURITY.md) before sending. |

Desktop installation, upgrade and removal on clean Windows systems still need validation. Native macOS arm64 and Ubuntu x64 CI covers Rust builds and tests. Interactive desktop sessions and installers still need validation.

On macOS and Linux, CLI discovery checks absolute PATH entries first, then common directories including `.local/bin` and `.npm-global/bin` under your home directory and `/opt/homebrew/bin`. External previews reject symlinks and unrecognized volumes. Use physical paths such as `/private/tmp` on macOS. API keys and database passwords require an unlocked Keychain or Linux Secret Service.

## 中文

| 遇到的问题 | 处理办法 |
| --- | --- |
| 找不到安装包或插件市场为空 | 当前提供 Windows x64 源码构建步骤。插件可导入可信 ZIP 或配置可信 HTTPS 源。已有自定义源会保留，清除后停止在线浏览。 |
| 找不到 CLI 或历史会话 | 在项目终端检查 PATH 和工作目录。不同版本的本地记录格式可能变化。恢复失败时新建会话，手动提供核对过的差异。参见 [CLI 验证范围](CONTRIBUTING.md#cli-coverage)。 |
| 没有「期间改动」或无法记录起点 | 确认终端已有绑定的消息记录，打开至少有一次提交的 Git 根目录。单次扫描最多 4,000 个路径，文本总预算 16 MiB。二进制、不可读或超预算内容可能没有预览，请用 Git 和原文件复核。 |
| 长表结构无法发送 | 单次超过 4,096 个 UTF-16 代码单元时会拒绝整段投递。选择较短片段并核对目标终端。目标关闭时，重新选择正确的终端。 |
| Agent 无法直接查询插件 | 语义 MCP 提供代码上下文。插件内容需要手动选取并分享。发送前先核对[数据去向](SECURITY.md)。 |

干净 Windows 环境中的安装、升级和卸载仍待验证。macOS arm64 与 Ubuntu x64 已接入 Rust 原生编译和测试。交互式桌面会话及安装包仍待验证。

macOS 与 Linux 优先搜索 PATH 中的绝对目录，再检查 `~/.local/bin`、`~/.npm-global/bin`、`/opt/homebrew/bin` 等目录。外部预览拒绝符号链接和未识别的卷，macOS 可使用 `/private/tmp` 等真实路径。保存 API 密钥或数据库密码前，请解锁钥匙串或 Linux Secret Service。
