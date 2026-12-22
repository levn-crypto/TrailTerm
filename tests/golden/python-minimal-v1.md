# Python minimal 金标 v1

项目根为 `tests/fixtures/python/minimal`，同时作为 Python source root。文件使用 UTF-8、LF。SHA-256 以原始字节计算。

| 项目相对路径 | 字节数 | SHA-256 |
|---|---:|---|
| pkg/__init__.py | 1 | 01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b |
| pkg/math_ops.py | 49 | b414e3e8a1cc84d091471727544c353f60db59fc2bea10ee562ece77410915be |
| pkg/service.py | 140 | 3b9a03be4626e479851e7b9a84b062d3dfa2aa358b16307a58fd00fd555c94d3 |
| tests/test_service.py | 74 | 15835c9e927e1024d7332f67f2b6ead06a08e6e9199d33f47d20e1e6b96b8202 |

## 静态断言

位置为零基半开字节区间，行号从 1 起算。声明范围不包含结尾换行。

| 文件 | Function | 行 | 字节区间 | 角色 |
|---|---|---:|---|---|
| pkg/math_ops.py | add | 1 | [0,48) | 普通函数 |
| pkg/service.py | total | 3 | [35,82) | 普通函数 |
| pkg/service.py | invoke | 6 | [84,139) | 普通函数 |
| tests/test_service.py | test_total | 3 | [31,73) | test |

| 关系或状态 | 源 | 目标 | 证据区间 |
|---|---|---|---|
| IMPORTS | pkg/service.py | pkg/math_ops.py | [0,33) |
| IMPORTS | tests/test_service.py | pkg/service.py | [0,29) |
| CALLS | total | add，别名 plus | [72,82) |
| CALLS | test_total | total | [60,68) |
| TESTS，observed_static | test_total | total | [60,68) |
| unresolved，dynamic | invoke | 外层调用的目标未知 | [118,139) |

内层 `getattr(obj, name)` 是内置函数调用，按外部符号处理。外层调用保留独立的动态目标诊断。以上断言聚焦确定关系及关键负例，结构边与普通引用可另加断言。测试角色只附在函数声明上。

## 增量用例

1. 从基线复制项目到临时目录。在 `math_ops.py` 中将 `return a + b` 改为 `return a + b + 1`。预期 add 的 identity 不变、version 改变。total 的源码与自身 version 保持，入向 CALLS 的目标 version 重绑，调用证据仍为原区间。恢复字节后应复用原内容版本。
2. 在独立基线副本中将 add 的签名改为 `def add(a: int, b: int, c: int) -> int:`，保留原函数体。预期 add identity 与 version 改变，重新解析 total 的调用。导入仍指向原模块，别名绑定更新至新声明。调用点输出 `argument_count_mismatch` 和已绑定目标，该位置不贡献确认 CALLS 证据。

每次修改后，用相同 workspace、配置与文件字节分别生成全量和增量结果。比较关系、源码范围、诊断与确定性 ID/hash。基线已做 Python AST 语法及坐标复核，项目源码未导入执行。金标待独立复核，解析器待接入。
