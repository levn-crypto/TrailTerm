# Phase 0 语义查询契约 v1

首轮接入项目概览、索引状态、符号查询、调用查询和源码片段。请求含 request_id、workspace_id、可选 snapshot_id、limit 和 cursor，工具另带 identity_id、query 或源码区间。Core 从已认证连接取得权限，否则拒绝查询。

请求开始固定 head 或指定快照。响应含 request_id、workspace_id、snapshot_id、index_status、freshness、coverage、truncated、next_cursor、warnings 与 data。无 head 的索引状态返回 NotReady。分页绑定主体、授权版本、工作区、快照、过滤和排序条件。后续页继续读取原快照。游标失效返回明确错误。

错误信封含 code、message、request_id、retryable。最小错误集为 INVALID_ARGUMENT、PERMISSION_DENIED、NOT_FOUND、INDEX_NOT_READY、SNAPSHOT_EXPIRED、SOURCE_UNAVAILABLE、RESOURCE_EXHAUSTED、TIMEOUT。无覆盖时 coverage 标 partial 或 unknown。源码返回 file_version_id、完整文件 content_hash 与半开 byte_range。

验收时，先读取 S1 第一页，再发布 S2，用原游标读取 S1 第二页。另一工作区使用该游标应被拒绝。读取失败须与成功空结果区分。

## get_project_overview

MCP 参数是空对象。Core 按认证会话的工作区选取请求开始时的 head，以同一快照返回 snapshot_id、index_status、freshness、coverage 和 data。没有已发布的 head 时返回 INDEX_NOT_READY。

data 包含 status（SnapshotAvailable）、snapshot_seq（十进制字符串）、modules、files、symbols 与 languages。modules 统计已索引的 Module 节点，files 统计快照文件，symbols 统计 Class、Function、Variable 和 Interface 声明。languages 是按语言排序的 {language, files} 数组。Phase 0 按扩展名将 .py 与 .pyi 归入 python，其余文件归入 unknown。覆盖与索引任务信息缺失时按现有信封约定返回 unknown 或 null。

后续 get_index_status 可传入概览返回的 snapshot_id，继续读取同一快照。head 推进时，该快照的 freshness.head 为 stale。指定快照已经回收时返回 SNAPSHOT_EXPIRED。

## search_symbols

MCP 请求必须提供非空字面 query，可选 snapshot_id、kinds、languages、path_prefix、limit、cursor。query 与 path_prefix 最长为 128 个 UTF-8 字节。kinds 取 Project、Module、File、Class、Function、Variable、Interface，languages 取 python、unknown。path_prefix 按实际相对路径精确匹配整个路径或路径段前缀，使用斜杠。limit 默认 4，范围 1 到 8。

Core 先应用工作区、快照及过滤条件，再按精确限定名、精确路径、精确标识符、前缀、子串给候选排序。搜索使用 SQLite 的 ASCII 大小写折叠，query 作为普通文本处理。分数相同时按折叠后的限定名与 identity_id 排序。data.candidates 含 identity_id、version_id、type、qualified_name、score、match_reason 和 source。source 含 relative_path、file_version_id、content_hash 和半开 byte_range 对象。

页大小或 IPC 字节预算导致截断时返回 truncated 和 next_cursor。续页使用同一会话、原 query、等价过滤条件和原 limit，snapshot_id 可缺省或与原页相同。Core 保留每连接最近八个游标，并使用排序键继续读取已绑定的快照。游标失效或参数变化返回 INVALID_ARGUMENT，指定快照已回收返回 SNAPSHOT_EXPIRED。无已发布快照返回 INDEX_NOT_READY。单条候选无法放入响应时返回 RESOURCE_EXHAUSTED。

## get_symbol

请求需要非空 identity_id，可选 snapshot_id。ID 按 MCP 现有格式校验，最长 128 字节。Core 按认证会话的工作区和请求选定的快照查找成员。省略 snapshot_id 时读取请求开始时的 head。跟进 search_symbols 的候选时，将候选 identity_id 和搜索响应的 snapshot_id 一起传入，以取得同一 version_id、源码引用和位置。

data 包含 identity_id、version_id、type、qualified_name、language、roles、signature_hash、content_hash 和 source。顶层 data.content_hash 是符号声明内容的哈希，source.content_hash 是完整文件的哈希。source 还包含 relative_path、file_version_id 和半开 byte_range。Phase 0 将 .py 和 .pyi 标为 python，其余为 unknown。角色取自快照已保存的数组，缺失或无法解析时返回 null。signature、tier、source_kind、quality 在当前快照原型中返回 null。

选定快照中没有该身份时返回 NOT_FOUND。没有当前快照返回 INDEX_NOT_READY，已回收的指定快照返回 SNAPSHOT_EXPIRED。单条详情超过 IPC 响应上限时返回 RESOURCE_EXHAUSTED。

## get_symbol_source

请求需要 identity_id，可选 snapshot_id 和 max_bytes。省略 snapshot_id 时读取请求开始时的 head。从搜索或详情跟进时，用其返回的 identity_id 和 snapshot_id 固定版本。max_bytes 取整数 1 到 1024，默认 1024。Phase 0 单个捕获文件的读取及哈希校验上限为 8 MiB。

Core 在同一 SQLite 查询中核对已认证工作区、快照成员、文件版本和源码引用，并对捕获的完整文件重新计算 SHA-256。data 返回 identity_id、version_id、relative_path、file_version_id、完整文件 content_hash、encoding 为 utf-8 的 text，以及实际返回字节的半开 byte_range。读取维持快照绑定及捕获时的原始字节，保留换行。

达到 max_bytes 或 IPC 响应字节预算时，返回最长可容纳的 UTF-8 前缀及 truncated=true。该方法的 next_cursor 为 null。捕获文件、引用、范围、哈希或 UTF-8 校验失败时返回 SOURCE_UNAVAILABLE。超过捕获文件上限或无法容纳一个字符时返回 RESOURCE_EXHAUSTED。不存在的符号、未发布的 head 及已回收的指定快照分别返回 NOT_FOUND、INDEX_NOT_READY 和 SNAPSHOT_EXPIRED。

## get_callers

请求需要 identity_id，可选 snapshot_id、hops、include_inferred。hops 默认 1，范围 0 到 3，0 只返回中心节点。默认读取 observed_static，显式传 true 时也读取已存储的 inferred CALLS。省略 snapshot_id 时读取请求开始时的 head。Core 在同一读视图内沿 CALLS 的入向索引逐层遍历，按 identity_id 去重节点，核对边的两端与各自的节点成员版本。

data 包含 root_identity、nodes、edges、frontier、truncated_reason。节点返回身份、版本、类型、限定名、层数、相对路径与字节区间。边保留调用方到被调用方的方向，返回 edge_key、edge_version_id、type、端点身份及版本、assertion、resolution_status、evidence_count 和 representative_evidence。此原型中 resolved 表示两个端点已绑定到选定快照中的版本，快照新鲜度由 freshness 表示。代表证据从同一快照有效的捕获文件引用中按路径和区间确定性选择，包含完整文件哈希、文件版本和半开区间。覆盖缺失用 unknown 表示。

达到 500 节点、1500 边或 IPC 响应字节预算时，返回已收集的子图、truncated=true、未展开分支的 frontier 和截断原因。next_cursor 为 null。中心节点无法容纳时返回 RESOURCE_EXHAUSTED。身份不存在、未发布的 head 和指定快照已回收分别返回 NOT_FOUND、INDEX_NOT_READY 和 SNAPSHOT_EXPIRED。

## get_callees

参数、响应、证据规则与错误和 get_callers 相同。遍历从选定快照的中心节点沿 CALLS 出向边前进。边保留调用方到被调用方的方向。hops 默认 1、最大 3，0 只返回中心节点。叶节点返回中心节点及空 edges，并按快照的覆盖信息描述查询范围。节点按身份去重，已收集的回边保留；两种方向使用相同的截断行为和证据选择规则。

## 会话撤销、断连与脱敏审计

Core 与 Proxy 生成的错误信封均包含 `code`、`message`、`request_id`（Proxy 在发起 IPC 前拦截时为 `null`）和 `retryable`。Core 在工作区卸载或会话撤销后，立即使活跃 Session 及其先前签发的 `search_symbols` 分页游标失效，后续请求统一返回 `PERMISSION_DENIED`；同时运行在不同工作区的其他 Session 保持各自绑定不受影响。Core 断开或异常退出后，Proxy 返回 `CORE_UNAVAILABLE` 并关闭失效管道，不回退到其他工作区。Proxy 脱敏审计日志以 NDJSON 逐行即时刷盘至独立日志文件（不写 stdout），仅记录 `ts`、`tool`、`request_id`、`workspace_id`、`snapshot_id`、`status`、`error_code`、`truncated`、`elapsed_ms`，不记录凭据、管道路径、查询原文或源码正文。

撤销状态进入 Core 的在途读取取消和响应发送前复核。返回前观察到撤销时，源码、查询结果与新游标一并丢弃，并返回带原 request_id 的 PERMISSION_DENIED。租约事务在写入和 SQLite 提交钩子检查撤销，提交钩子拒绝时回滚。
