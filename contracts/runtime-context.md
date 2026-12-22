# Phase 0 Context 投递契约 v1

Context 审查版本与投递尝试严格分离，对应持久化表见 [context-delivery-v1.sql](context-delivery-v1.sql)。

## 1. 上下文构建、排序与预算

- **输入与目标定位**：用户显式选定的符号跳过歧义搜索，质量因子固定为 `1.0`。关键词/模糊需求走词法分词检索与 1 跳图检查，多候选分数接近或无匹配时返回候选清单要求人工确认，不静默选第一条。
- **固定快照与去重**：所有片段来自同一 `(workspace_id, snapshot_id, source_manifest_hash)`，读取捕获源码前重算完整文件 SHA-256；按 `(file_version_id, byte_range)` 合并重叠源码区间。每段必须携带 `source_location`、`file_version_id`、`content_hash`（完整文件哈希）、`byte_range`、`evidence` 及 `untrusted_data=true` 边界标记；`tier < 3` 或 `confidence < 0.8` 显式标记 `inferred=true`。
- **排序公式**：`distance_factor = 1 / (1 + hop_distance)`；`base_score = 0.5*rel + 0.2*dist + 0.2*sel + 0.1*rec`；`score = base_score * (tier_weight * confidence)`。多路径取最短可用 hop 并去重，同分按 `identity_id` 稳定排序。
- **三种预算模式**：
  - `reported`：提供可核验的模型窗口与当前占用，计算 `T_available` 与 `T = max(0, min(user_budget, floor(C * 0.60), T_available))`；`T_available <= 0` 返回 `NO_CONTEXT_BUDGET`。
  - `estimated`：模型窗口已知但占用为估计，显式 `estimated=true` 并列明所有假设。
  - `package_only`：未知剩余窗口时返回 `remaining_context="unknown"`，仅限制最终序列化包大小（默认 8,000 token，可配置）。
- **最终包计数与超预算规则**：对最终序列化内容（含任务、约束、元数据、分隔符、omissions 摘要）计数；无精确 tokenizer 时使用保守估算器并标注 `tokenizer_id`、`estimator_version` 和 `estimated=true`。
  - 固定任务/约束开销超过总预算直接返回 `FIXED_OVERHEAD_OVER_BUDGET`，不静默丢弃安全约束。
  - 固定桶比例：目标源码 30%、直接 Callers 15%、直接 Callees 15%、相关测试 15%、数据结构 10%、弹性余量 15%。
  - 目标源码超过 30% 桶但 `<= T` 时允许显式借用弹性余量及其他非必需桶，并写入 `budget_breakdown`。
  - 完整目标源码超过 `T` 时默认返回 `TARGET_SOURCE_OVER_BUDGET` 且不生成可发送包；仅在用户显式允许降级时产出 `degraded=true` 包，并记录精确省略字节区间与原因。

## 2. 审查版本与脱敏

- `review_state` 为 `DRAFT / REVIEWED / SUPERSEDED`。
- 编辑生成 `context_revision + 1`（`DRAFT`）并将旧版本置为 `SUPERSEDED`；被用户改写的源码片段标为 `user_edited=true` 并保留 `original_file_version_id` 与 `original_content_hash`。
- 打包与编辑后执行敏感片段脱敏（如密钥/Token 模式）并记录脱敏命中摘要，重新计数并计算规范化 `content_hash`。
- 审查批准绑定 `(context_id, context_revision, content_hash)`。

## 3. 投递前置校验与状态机

投递前必须逐项通过：
1. `review_state == REVIEWED`（否则 `NOT_REVIEWED` 或 `REVISION_SUPERSEDED`）；
2. 实算序列化 `content_hash` 与已审核哈希一致（否则 `CONTENT_HASH_MISMATCH`）；
3. 目标 Session 未撤销、且 `workspace_id` 与 `auth_revision` 与包一致（否则 `PERMISSION_DENIED`）；
4. 当前 workspace `head` 与包的 `snapshot_id` / `source_manifest_hash` 一致，或经用户显式允许旧快照发送（否则 `SOURCE_STALE`）；
5. 若该 `(context_id, context_revision, session_id)` 已有未处置的 `UNKNOWN` 尝试，禁止自动重发，必须用户显式确认创建新尝试（否则 `UNKNOWN_REQUIRES_USER_CONFIRMATION`）。

每次投递尝试状态：`PREPARED → DISPATCHING → CONFIRMED / FAILED / UNKNOWN / CANCELLED`：
- 先落盘 `PREPARED`（含唯一 `idempotency_key`），再进入 `DISPATCHING` 并调用适配器；重复 `idempotency_key` 幂等返回原尝试，不二次调用传输层。
- 明确在写入前失败（`transport_written=0`）进入 `FAILED`；写入后断连、超时或取消进入 `UNKNOWN`。
- PTY 写入成功仅记 `transport_written=1` 与 `UNKNOWN`（`delivery=manual/unconfirmed`），仅在用户显式手动确认后转 `CONFIRMED`（`confirmation_source="user_manual_confirm"`）。
- Core 在 `DISPATCHING` 后崩溃重启时，恢复扫描自动将遗留尝试置为 `UNKNOWN`（`confirmation_source="crash_recovery"`），不自动重发。
- Codex App Server 0.172.0 的 `turn/start` 携带 `threadId`、`input` 和用于关联的 `clientUserMessageId`。响应中的 `turn.id` 与同一 thread 的 `turn/started` 匹配后可形成 `protocol_ack`。`turn/completed` 单独记录模型回合结果。早期 0.172.0 实测中，相同的 `clientUserMessageId` 仍生成不同回合。投递适配器通过本地幂等键拦截重复写入，UNKNOWN 继续要求明确确认后才可重发。

### 本地事务边界

[完整性迁移](context-delivery-integrity-v1.sql) 应在基础投递表之后应用。调用方遇到迁移错误时回滚整笔事务。旧记录会先校验审查包绑定和确认字段。提交后，审查版本与投递绑定受数据库触发器保护，同一上下文版本和会话同时最多一个 PREPARED 或 DISPATCHING。

存储层从宿主接收可信会话的工作区、会话 ID、授权版本、模式及活跃状态。prepare 与 claim 使用 BEGIN IMMEDIATE，核对同库中的审查状态、序列化负载 SHA-256 和当前快照清单。重复幂等键且绑定一致返回原尝试；绑定不同返回 CONFLICT。claim 只有在 PREPARED 条件更新并提交后才交付所审查的字节。

适配器按原尝试和预期状态记录写入及确认。写入事实只能从 0 变为 1。结构化确认需要相关的原生回执标识，PTY 或手工投递通过用户明确确认进入 CONFIRMED。启动恢复在独占 Core 启动阶段运行，遗留的 DISPATCHING 按 UNKNOWN 保留。此时 transport_written 为 0 表示尚未取得写入事实。

### Windows 显式目标构建探针

从已固定快照的符号和直接关系建立 DRAFT。构建与目标编辑使用宿主提供的相对路径和内容策略。package_only 使用 UTF-8 字节上界计量完整 JSON，记录目标预算借用与关联省略数。编辑重新序列化，校验预算并生成新的内容哈希，在同一事务中替代旧版本。审查只接受匹配的上下文 ID、版本、内容哈希和授权绑定。

### 重叠范围与窗口证据

只有同一快照、路径、文件版本及完整文件哈希下具有非空交集的区间会合并。联合片段保留原成员的身份及关系，并重新执行内容策略。合并被拒绝时保留已有片段并记录省略。

Windows 探针的 reported 与 estimated 接收可信宿主提供的窗口证据。occupied 是当前占用量，reserved 是额外保留量，二者由宿主去重。effective token_budget 取用户上限、窗口 60% 向下取整与剩余额度三者的最小值。estimated 要求提供估计假设；window_evidence.usage_estimated 表示占用来源是否为估计。最终包仍按完整 JSON 的 UTF-8 字节上界估算，package_only 的剩余窗口为 unknown。Codex 的 `modelContextWindow` 提供窗口大小。`last` 与 `total` 用量不足以核验当前占用，缺少可信占用证据时按 `package_only` 处理。
