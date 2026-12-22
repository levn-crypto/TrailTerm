# P0-02 Python 索引首切片契约

本契约锁定首个夹具的输出形状和断言。PRD 和开发手册继续约束 ID 算法、持久化、事件和 IPC。首切片使用 UTF-8、LF、项目根作为 source root。

| 对象 | 必须输出的字段 |
|---|---|
| 响应 | schema_version=1、workspace_id、snapshot_id、nodes、edges、unresolved |
| 节点 | identity_id、version_id、type、qualified_name、roles、signature_hash、content_hash、source |
| 源码证据 source | relative_path、file_version_id、content_hash、byte_range |
| 关系 | edge_key、edge_version_id、type、source_identity、target_identity、source_version、target_version、assertion、evidence |
| 未解析项 | source_identity、relation_type、reason、source |

- 节点的 content_hash 来自声明原字节。source 的 content_hash 来自整个文件。哈希格式为 `sha256:` 加 64 位小写十六进制。
- byte_range 由整数 start 和 end 组成，采用零基半开原字节区间，范围必须落在同一响应所引用的文件版本内。金标中的二元素数组依次对应 start 和 end。
- qualified_name 采用模块加声明名，例如 `pkg.service.total`。测试函数仍为 Function，roles 包含 test。两个 IMPORTS 端点均为 File。
- 普通关系按 type、source_identity、target_identity 聚合。同快照内边的两个 version 必须与节点成员一致。首个夹具的已确认关系使用 observed_static。未解析的外层动态调用进入 unresolved，reason 为 dynamic。
- 比较金标时先按路径和限定名绑定预期节点，再通过实际 ID 解析边端点。夹具 ID 仅供断言引用。每条必需记录必须唯一匹配。金标允许额外结构边和引用，另检查 forbidden_edges，禁止为外层动态调用猜出已确认目标。
- 比较全量与增量时固定 workspace、输入字节和解析配置，排序记录与证据后比较全部节点、边、位置、质量与诊断，包括确定性 ID 和哈希。snapshot_id、任务与事件的运行 ID、采集时间可不同。正文修改后检查入边的新目标版本。签名修改后检查旧目标已失效、别名重绑及调用参数诊断。

执行顺序为基线 → 独立正文修改副本 → 独立签名修改副本。签名场景中，别名绑定更新至新声明。在静态确认实参数量不匹配时，该调用点不贡献确认 CALLS 证据，另输出 `diagnostics` 项，包含 `code=argument_count_mismatch`、`source_identity`、`target_identity` 和调用点 `source`。同一聚合边若还有其他有效调用点，仍可保留。

机器可读断言见 [Python minimal v1 JSON 金标](../tests/golden/python-minimal-v1.json)，源文件哈希见 [人工金标](../tests/golden/python-minimal-v1.md)。跨模块接口见[语义 API 契约](semantic-api.md)。
