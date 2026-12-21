# MCP 工具收敛：20 → 8

> 状态：两批均已实施，当前与最终目标均为 8 个。
> 原则：按核心问题合并任务入口，不新增万能 facade，不在 `tools/call` 暗留旧名称；核心图算法与工作台投影继续复用现有 core。

## 1. 服务对象与价值判据

MCP 首要服务 **执行编码任务的 coding agent**（本项目宿主包括 Talli）：它们需要定位、理解、评估改动并核验边界，通常还可使用 read/grep 和 CLI。它不是给人类替代工作台的视图 API，也不是 core 函数的一一翻译层。

当前没有工具调用遥测，因此“高/低价值”只按**任务必要性、信息独特性、现有通道的替代成本、Schema 与维护开销**评估，不伪造使用率。

| 功能 | 对 coding agent 的价值 | 收敛决定 |
| --- | --- | --- |
| 定义查找、单符号上下文、调用遍历、两点路径、影响面 | 直接决定读哪里、怎么改、改后看什么，高频且核心 | 保留任务；方向变体并入 `symbol_context` |
| 入口业务流、架构拓扑、规则/拟议依赖检查 | 回答行为与架构红线，不能由 grep 等价替代 | 保留；同域检查操作并入 `architecture` |
| 契约、数据表、事件的参与方与健康证据 | 跨端改动的高价值事实，普通模块拓扑不完整表达 | 保留能力；按跨边界问题合并，不删过滤与证据 |
| 仓库地图、文件环、业务域文件、图统计、刷新 | 有用，但属于冷启动、整体健康或运行状态的子操作 | 合并，不另占工具名 |
| `domain_model` 的作用域级类型图 | 对类型建模走查有用，但偏批量展示；常见 agent 任务是单类型定义与关系上下文 | 本批只删除独立 MCP 适配；core 保留。若实际任务证明需要批量类型投影，再以 `architecture` 的同类操作恢复，不能声称 `symbol_context` 等价覆盖 |
| `export_diagram` | 对设计文档/PR 有用，但属于产物生成，不回答代码问题；目标宿主可用 CLI `karta export` | 本批从 MCP 删除，CLI/core/Workbench 保留；本阶段不为“只有 MCP 且无 CLI”的宿主保留重复通道 |
| MCP Apps 微视图 | 是宿主展示增强，不是 agent 推理的输入前提 | 只保留仍有独立展示价值的地图/影响/路径；旧 callers/callees 图形分支随重复入口退场 |

合并只允许发生在**同一核心问题**内；`operation`/`kind` 不是把任意旧函数塞进万能 facade 的借口。保留能力也不等于保留旧工具名或旧 Schema。

## 2. 三类核心问题与最终入口

1. **我要读什么、这段代码如何工作**：`find_symbol`、`symbol_context`、`entry_flow`。
2. **谁依赖谁、两点如何连通、改动会影响什么**：`symbol_context`、`trace_path`、`impact`。
3. **整体结构、业务/数据/事件边界是否健康**：`architecture`、`query_contracts`。

跨三类问题共享一个运行状态入口 `status`，承担状态、详细图统计和强制刷新。最终共 **8 个**：

`find_symbol`、`symbol_context`、`impact`、`trace_path`、`architecture`、`entry_flow`、`query_contracts`、`status`。

## 3. 全部 20 个工具的保留 / 合并 / 删除映射

| 原工具 | 处理 | 目标入口与参数 | 批次 |
| --- | --- | --- | --- |
| `find_symbol` | 保留 | `find_symbol` | 已保留 |
| `callers` | 合并 | `symbol_context(operation=callers)` | 第一批 |
| `callees` | 合并 | `symbol_context(operation=callees)` | 第一批 |
| `trace_path` | 保留 | `trace_path` | 已保留 |
| `impact` | 保留 | `impact` | 已保留 |
| `symbol_context` | 保留并承接双向遍历 | `operation=context/callers/callees` | 第一批 |
| `architecture` | 保留并承接整体结构查询 | `operation=topology/map/cycles/domains/check/proposed` | 已完成 |
| `code_map` | 合并 | `architecture(operation=map)` | 第二批 |
| `graph_stats` | 合并 | `status(operation=stats)` | 第一批 |
| `import_cycles` | 合并 | `architecture(operation=cycles)` | 第一批 |
| `status` | 保留并承接运行操作 | `operation=status/stats/refresh` | 已完成 |
| `refresh` | 合并 | `status(operation=refresh)`，始终强制同步 | 第二批 |
| `entry_flow` | 保留 | `entry_flow` | 已保留 |
| `domain_model` | 删除 MCP 入口 | core `domain_model_view` 保留；不声称单符号上下文等价覆盖批量类型图 | 第一批 |
| `query_contracts` | 保留并承接跨边界查询 | `kind=contracts/tables/events` | 已完成 |
| `query_tables` | 合并 | `query_contracts(kind=tables)` | 第二批 |
| `query_domain_files` | 合并 | `architecture(operation=domains)` | 第二批 |
| `query_architecture_check` | 合并 | `architecture(operation=check/proposed)` | 第二批 |
| `query_events` | 合并 | `query_contracts(kind=events)` | 第二批 |
| `export_diagram` | 从 MCP 删除 | CLI `karta export` 与 core 导出保留，不经过 MCP 重包 | 第一批 |

## 4. 实施结果（20 → 8）

- 删除 `callers`、`callees` 的独立 Schema、注册项与分发臂；遍历实现改由 `symbol_context.operation` 调用，原返回结构在该操作下保持 `{target,sites}`。
- `graph_stats` 并入 `status(operation=stats)`；缺省 `status` 行为不变。
- `import_cycles` 并入 `architecture(operation=cycles)`；缺省拓扑行为不变，环结果仍由 core `import_cycles` 计算。
- 删除 `domain_model` 的 MCP 适配与测试；core `domain_model_view` 暂不因本次工具面收敛而删除。
- 删除 `export_diagram` 的 MCP 适配与测试；CLI、Bridge/WASM 和 core 导出协议不变。
- 第一批后微视图保留地图、影响、路径；第二批把地图微视图迁到 `architecture(operation=map)`。

第二批已完成：
- `code_map` → `architecture(operation=map)`；`query_domain_files` → `architecture(operation=domains)`；
  `query_architecture_check` → `architecture(operation=check/proposed)`。
- `query_tables` / `query_events` → `query_contracts(kind=tables/events)`。
- `refresh` → `status(operation=refresh)`；该操作绕过普通读屏障并始终强制同步。
- 上述 6 个旧名称与第一批 6 个旧名称一样，在 Schema、注册表和 `tools/call` 中全部退场。
- 对 operation/kind 做二级参数白名单；`proposed` 的 from/to 在同步前校验，其他操作的参数不会静默生效或忽略。
- Core/Full 当前同暴露 8 个工具，保留 CLI 档位配置但不再复制一套工具面。
