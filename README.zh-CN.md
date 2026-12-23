<p align="center">
  <img src="apps/desktop/src-tauri/icons/icon.png" width="88" height="88" alt="">
</p>
<h1 align="center">TrailTerm</h1>

<p align="center"><strong>在 Windows 终端里运行编程 Agent、审查改动、交接任务</strong></p>

[English](README.md) · [从源码构建](#从源码构建) · [五分钟体验](#五分钟体验一次代码审查) · [数据与安全](SECURITY.md) · [路线图](ROADMAP.md)

在终端里使用你熟悉的 CLI，随时核对 Git 改动，把未完成的任务交给下一次会话。需要查看表结构或远程日志时，可以在终端旁打开数据库或 SSH 面板。

**Windows x64 · v0.2.0 预览版 · [MIT](LICENSE)**

可在本地执行 `npm --prefix apps/desktop run bundle:windows` 生成 Windows NSIS/MSI 安装包，或通过 [`.github/workflows/desktop-release.yml`](.github/workflows/desktop-release.yml) 在 `v*` 标签上自动构建草稿 Release（未签名预览构建；默认在线插件源仍未启用）。[本地 Git 样例](#五分钟体验一次代码审查)无需 API 密钥。

![TrailTerm 终端显示价格计算差异和两项通过的测试，右侧 Git 面板列出两个改动文件](.github/assets/terminal-review.png)

*示例项目正在修正折扣金额的舍入方式。左侧终端显示代码差异和 pytest 结果，右侧 Git 面板列出待审查的文件。*

## 日常工作流

| 任务 | 在 TrailTerm 中操作 |
| --- | --- |
| 核对 Agent 改了什么 | 在 PowerShell 中运行测试，在 Git 面板检查已暂存和未暂存的文件。 |
| 查看与分叉 Agent 会话 | 查看 **Codex、Claude Code、Pi、OpenCode（v2）和 AGY** 的本地历史会话；支持从指定轮次原生分叉到新终端（分叉后校验，失败自动降级交接包；AGY 采用预览确认的上下文交接）。工作区代码文件仍共享。 |
| 只读预览与分区拖放 | 单击终端输出或 AI 记录中的文件路径（`file:line:col`、报错堆栈、Markdown 链接）进行只读文本/图片预览（内置本地卷、符号链接与敏感路径校验）。拖文件到任意活跃终端窗格（含分屏）直接插入转义路径，拖到顶部预览胶囊或非终端区域则打开/预览。 |
| 安全移入回收站 | 在文件树右键通过确认弹窗移入系统回收站，校验工作区锁、目标类型及符号链接/联接点。 |
| 补充真实环境信息 | 打开[数据库](plugins/trailterm-db/README.md)、[SSH](plugins/trailterm-ssh/README.md) 或 [JumpServer](plugins/trailterm-jumpserver/README.md)，选取内容，核对目标终端后再发送。 |
| 追踪代码符号 | 浏览本地语义星图，或配置兼容的 MCP 客户端通过 `ae-proxy` 查询。 |
| 交接未完成的工作 | 手动记录起点，核对期间改动，生成摘要并复制到下一次会话。 |

[CLI 验证范围](CONTRIBUTING.md#cli-coverage) · [已知限制](KNOWN_LIMITATIONS.md#中文) · [参与开发](CONTRIBUTING.md) · [变更记录](CHANGELOG.md)

## 从源码构建

准备 Git、PowerShell 7、Node.js 22.14 和 npm、rustup 与 Rust 1.95.0 MSVC 工具链、Visual Studio C++ 生成工具及 Windows SDK、WebView2 Runtime。在仓库根目录用 PowerShell 逐条执行，任何一步出错先停下排查。首次构建需联网下载依赖。

```powershell
cargo fetch --locked
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo build --locked --release -p ae-proxy
cargo build --locked --release -p agent-editor-desktop --features tauri/custom-protocol
.\target\release\ae-proxy.exe --health
.\target\release\TrailTerm.exe
```

健康检查应返回组件 `ae-proxy` 和 `ok: true`。请将两个程序保留在同一目录。如需打包 NSIS/MSI 安装包、校验和、第三方声明与 CycloneDX SBOM，可执行 `npm --prefix apps/desktop run bundle:windows`。重新构建时若提示拒绝访问，先关闭占用该输出目录的实例。

## 五分钟体验一次代码审查

构建完成后，在另一个 PowerShell 窗口执行以下命令。它会创建一个独立的临时 Git 仓库，最后一行打印路径。

```powershell
$demo = Join-Path $env:TEMP ("trailterm-" + [guid]::NewGuid())
git init -q $demo
Set-Content (Join-Path $demo "price.py") "rate = 1"
git -C $demo add price.py
git -C $demo -c user.name=Demo -c user.email=demo@example.invalid commit -qm baseline
Set-Content (Join-Path $demo "price.py") "rate = 2"
$demo
```

1. 点击「打开项目」，粘贴输出路径，选择「打开此目录」。
2. 在「Git → 更改」选择 `price.py`，应看到 `rate = 1` 改成了 `rate = 2`。
3. 若没有显示，点击「刷新 Diff / 事件」。回到创建样例的窗口执行 `git -C $demo diff` 核对。整个样例无需远程仓库或账号。

到这里就完成了本地体验。可以留空 AI 设置，跳过 CLI 登录、插件安装和 MCP 配置。样例仓库保留在系统临时目录中。

## 接入日常工具

- **终端 Agent**　打开项目终端，用 `Get-Location` 确认目录，启动已安装的 `codex`、`claude`、`pi`、`opencode` 或 `agy`。登录与计费由对应 CLI 处理。找不到命令时，用 `Get-Command codex` 核对 PATH。参见 [CLI 能力与替代路径](CONTRIBUTING.md#cli-coverage)。
- **数据库**　安装 Python，完成上述依赖下载后，在仓库根目录运行 `.\plugins\trailterm-db\package.ps1`。在插件管理中选择「导入本地包 (.zip)」，打开 `plugins/trailterm-db/dist/trailterm-db-windows-x64.zip`。启用后右键单击终端打开插件。先连接测试库，只选测试表，发送表结构前核对目标终端和内容。另见 [DB](plugins/trailterm-db/README.md)、[SSH](plugins/trailterm-ssh/README.md)、[JumpServer](plugins/trailterm-jumpserver/README.md)。
- **审查与交接**　在已有消息记录并完成绑定的终端打开「消息目录 → 期间改动 → 从现在开始记录」。修改文件后，选择「核对期间改动」，逐项查看并标记已审阅，再「生成交接摘要」并检查后复制。期间可能有其他进程写入，不能凭摘要断定改动作者。没有消息目录时可先使用 Git 面板。

启用 AI 或安装原生插件前，请阅读[数据去向与安全说明](SECURITY.md)。另见[参与开发与受控 pytest](CONTRIBUTING.md)、[变更记录](CHANGELOG.md)、[分发声明](third-party/README.md)。

主程序、自研插件及模板的原创代码采用 [MIT](LICENSE)。第三方组件保留原许可，包括 [xterm.js](plugins/shared/xterm-LICENSE.txt) 和 [addon-fit](plugins/shared/addon-fit-LICENSE.txt)。
