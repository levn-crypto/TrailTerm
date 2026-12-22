# Phase 0 事件契约 v1

图发布与事件入库共用事务。进程内通知只触发读取。事件含 schema_version、workspace_id、event_seq、event_type 和 payload。graph.snapshot.updated 的 payload 含 snapshot_id 与 parent_snapshot_id。每个 workspace 单调分配 event_seq，线传十进制字符串，客户端用 BigInt 比较。

订阅先注册通知，再读取同一读事务中的 head 与事件水位。回放请求使用消费游标，固定本轮 replay_until。返回 events、subscription_watermark、global_watermark、replay_until、has_more、retention_floor。即使筛选后 events 为空，也以实际扫描位置推进 subscription_watermark。客户端成功应用才保存游标。过滤器变化重建订阅，过期返回 RESYNC_REQUIRED。

验收用例为扫描 101 至 110 无匹配，服务器高水位 120。返回空页、消费水位 110、has_more=true。下一页从 111 开始。重复页按 workspace_id 与 event_seq 去重。

## P0-05 发布栅栏与事件保留边界

补充 DDL 见 [events-replay-v1.sql](events-replay-v1.sql)。每次快照发布在单一 `BEGIN IMMEDIATE` 写事务中执行串行发布栅栏：

1. 核对 `expected_epoch == workspaces.epoch`（不匹配返回 `PUBLISH_STALE_EPOCH`，拦截旧索引或迟到 LSP 任务）；
2. 核对 `expected_head == workspace_heads.snapshot_id`（CAS 失败返回 `PUBLISH_STALE_HEAD`）；
3. 核对每个已捕获文件的 `generation >= 上一已发布快照中同路径 generation` 且实际字节 SHA-256 与声明一致（失败返回 `PUBLISH_STALE_GENERATION` 或 `PUBLISH_SOURCE_MISMATCH`）；
4. 若携带图成员（`snapshot_nodes`、`snapshot_edges`、`snapshot_edge_evidence`），在同一事务中校验节点身份唯一性（冲突返回 `PUBLISH_IDENTITY_COLLISION`）与边端点/证据同快照成员一致性（悬空端点、版本错配或证据越界返回 `PUBLISH_MEMBER_INCONSISTENT`），任一失败整笔回滚，保留旧一致 head 与既有 `workspace_dirty_scopes`；
5. 若本批次为 3 跳反向依赖边界或有界批次，同事务更新 `workspace_dirty_scopes` 持久记录未收敛范围及 hop 深度；只要 `workspace_dirty_scopes` 非空，工作区状态必须保持 `DIRTY`，不得宣称 `READY` / 全项目最新；
6. 全部校验通过后，同事务写入快照、文件清单、捕获源码、图成员、dirty 范围、head 与 `graph.snapshot.updated` 事件并递增 `workspaces.last_event_seq`。

事件回放按 `workspace_event_retention.retention_floor` 判定游标是否过期：当 `after_seq + 1 < retention_floor` 且存在已裁切历史时返回 `RESYNC_REQUIRED`；未过期时严格在 `(after_seq, replay_until]` 上按 `scan_limit` 扫描原始序号窗口，即使过滤后 `events` 为空也将 `subscription_watermark` 推进至实际扫描上限，所有 `event_seq` 与水位均以十进制字符串输出，确保 `> 2^53` 的 64 位序号不丢精度。
