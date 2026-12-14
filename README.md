# karta

确定性的代码图服务：从源码解析符号、调用与跨端契约，给人和 AI coding agent 一个能回到
`file:line` 核对的答案。

[![CI](https://github.com/wong-aka-albert/karta/actions/workflows/ci.yml/badge.svg)](https://github.com/wong-aka-albert/karta/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)

![karta 工作台 · 分层架构视图](docs/assets/ui-architecture.png)

> 图里的仓库就是 karta 自己：9 个 crate 分组，边上的 `×N` 是聚合后的依赖条数，虚线
> `HTTP ×21` 是 `web` → `karta-viz-server` 的跨边界调用，右下角是全局缩略图。

## 它解决什么问题

grep 能告诉你字符串在哪，但答不了「改这个 trait 会波及谁」「这条 HTTP 路由被谁调用」
「这张表被哪几个域同时写」。让模型猜，又会漂。karta 把这类问题变成可核对的边：

- 每条边都带 `file:line` 与证据等级——`EXTRACTED`（AST 直接可见）或 `INFERRED`（按名字/导入
  解析，唯一才落边，多义直接丢弃并计数）；
- `karta verify` 把边拿回源码逐条复核，位置精度或身份可解释率低于阈值就非零退出，可当 CI 门禁；
- 同一个引擎同时服务 CLI、MCP 和浏览器里的 WASM 只读工作台，三处口径不会分叉。

## 能力

**索引**　Rust、JavaScript、TypeScript、Python、C、C++、Java、Go，tree-sitter 原生解析；抽取
符号、调用、引用、导入与实现关系；默认按文件戳增量重建，并行解析。

**跨端制品**　`karta-artifacts` 额外解析非 AST 制品——HTTP 路由与客户端调用、MCP 工具注册、
`.proto`、白名单 OpenAPI/Swagger JSON、SQL DDL/迁移、Diesel/Prisma/SQLAlchemy Schema 与源码
内嵌 SQL、AsyncAPI 与 Kafka/RabbitMQ/NATS/Redis/显式总线调用，产出语言无关的 `endpoint:` /
`table:` / `event:` 节点，以及 `calls_endpoint`、`handled_by`、`reads_table`、`writes_table`、
`foreign_key`、`publishes_event`、`subscribes_event` 七种关系。跨语言的发布方与消费方按归一化
topic 精确汇合；动态 URL/SQL/topic 与 48 个 UI 事件名一律不猜；`sqlparser` 只被这一个 crate 依赖。

**查询**　`query` 按名字或路径查符号；`callers` / `callees` 查调用链；`impact` 评估一处或多处
改动的波及面（可跨端：改后端接口能反查到前端调用点，改表能反查到读写方与子表）；`code-map`
出按 crate / 目录分组的仓库地图；`import-cycles` 查文件级导入环。

**审计**　`verify` 把 `calls` / `references` / `has_field` / `implements` / `inherits` 与 5 种
跨端关系拿回源码逐条核对，输出位置精度与身份可解释率。

**架构治理**　`karta.arch.toml` 用 allowlist 声明「谁可以依赖谁」，`karta arch check` 把它反射
到真实依赖边上，给出 `一致 / 违规 / 缺失 / 未归档` 四态；`--format sarif` 可直接进 GitHub
Code Scanning。

**可视化**　`karta viz` 起一个只监听 `127.0.0.1` 的只读工作台，11 个视图分三类：

| 大类 | 视图 |
|---|---|
| 模块结构 | 分层架构、DSM、Treemap、域聚类与反射 |
| 调用流转 | 执行流、蝴蝶流、路径追踪、异步事件流 |
| 领域与契约 | 领域模型、接口契约、数据模型 |

图视图用 ELK 正交避让，支持 Audit Lens、Blast Radius、精确 `file:line` 定位与 ViewRecipe URL
恢复；分层架构可逐级钻进目录/文件，DSM 用单张 Canvas 2D 绘制（2,000 项矩阵单帧 <3ms）；接口
契约图给出 HTTP/RPC/MCP 端点的联通、悬空、孤立健康态，数据模型图给出表读写所有权、`⚠ 多域共写`
与 1–2 跳局部 ERD。

**MCP**　stdio server 提供 20 个工具（见下文），另声明 `resources/list` / `resources/read` 与
`ui://karta/micro-view` 离线单文件微视图。

**导出**　`karta export --view <kind> --format mermaid|d2|likec4` 把任一视图导成工程图 DSL
（≤300 节点 / ≤800 边，超限在首行标 `TRUNCATED`）；`--sync doc.md [--check]` 同步 Markdown
里 `<!-- karta:start … end -->` 围栏，有围栏过期即非零退出，可直接当文档防过期门禁。

## 快速开始

```bash
git clone https://github.com/wong-aka-albert/karta.git && cd karta
cargo build --release -p karta-cli      # 产物：target/release/karta

karta index .                           # 图写到 .karta/graph.json
karta viz --port 5173                   # 打开只读工作台
```

Web 工作台从源码构建：

```bash
cd web && pnpm install && pnpm build
# 可选：重算纯计算 WASM（需 nightly + rust-src；体积只打印，不设门禁）
pnpm build:wasm
```

## 命令

| 命令 | 说明 |
|---|---|
| `karta index [path]` | 构建图与索引清单（`.karta/graph.json`），`--full` 强制全量 |
| `karta query` / `callers` / `callees` / `impact` | 符号、调用链、波及面 |
| `karta code-map` / `import-cycles` / `stats` / `status` | 仓库地图、导入环、统计、索引状态 |
| `karta verify [--min-precision 0.99]` | 边精度审计，可当门禁 |
| `karta arch check` / `init` / `spec` | 架构四态校验、聚类草案、ArchSpec |
| `karta export --view … --format …` | 导出 Mermaid / D2 / LikeC4 |
| `karta export --sync doc.md --check` | 文档围栏一致性门禁 |
| `karta viz [--port 5173]` | Web 工作台 |
| `karta mcp` | stdio MCP server（原生监听与 Sync-on-Read 默认开启；`--watch` 仅兼容旧脚本） |
| `karta install` / `uninstall` | 把 MCP 条目与架构终检 Hook 合入宿主配置 |

## 接入 MCP

一条命令写项目级配置（Claude Code / Cursor / Codex，可三端同时）：

```bash
karta install --target all --with-hooks
```

等价的手写配置：

```json
{"mcpServers": {"karta": {"command": "karta",
  "args": ["mcp", "--graph", "/abs/path/.karta/graph.json"]}}}
```

工具：`find_symbol`、`callers`、`callees`、`trace_path`、`impact`、`symbol_context`、
`architecture`、`code_map`、`entry_flow`、`domain_model`、`query_contracts`、`query_tables`、
`query_domain_files`、`query_architecture_check`、`query_events`、`export_diagram`、`graph_stats`、
`import_cycles`、`status`、`refresh`。普通客户端的 `content[0].text` 契约保持不变。

## 结构

| 层 | crate | 依赖 |
|---|---|---|
| 引擎 | `karta-core`（含 `FragmentBuilder` 纪律层） | 无；`--no-default-features` 下零磁盘 I/O |
| 语法原语 | `karta-treesitter` | → `karta-core` + `tree-sitter`（不含任何语言 grammar） |
| 解析与制品 | `karta-rust`、`karta-js`、`karta-python`、`karta-go`、`karta-java`、`karta-cpp`、`karta-artifacts` | → `karta-core`；六门语言彼此零依赖，只共同依赖 `karta-treesitter` |
| 宿主接入 | `karta-mcp`、`karta-viz-server`、`karta-viz-web` | → `karta-core`（viz-web 只依赖 core，不出 WASM 边界） |
| 入口 | `karta-cli` | → 以上全部；按 Cargo feature 装配语言 provider |
| UI | `web`（React + ELK） | 只经 HTTP / WASM 两种 Bridge 取数 |

依赖方向由 `karta.arch.toml` 守着。本仓库自身就是自举用例：`karta index` → `karta verify`
（位置精度 100%）→ `karta arch check`（0 违规）→ `karta export --sync docs/design.md --check`。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/design.md](docs/design.md) | 设计文档：图模型、解析、链接、查询与各视图口径 |
| [docs/protocol.md](docs/protocol.md) | MCP 协议（工具契约的唯一事实源） |
| [docs/viz-upgrade-plan.md](docs/viz-upgrade-plan.md) | 可视化与工作台升级方案 |
| [docs/large-repo-viz-plan.md](docs/large-repo-viz-plan.md) | 大仓库可视化：逐级钻取、DSM 全量矩阵 |
| [docs/business-views-phase1-plan.md](docs/business-views-phase1-plan.md)、[phase2](docs/business-views-phase2-plan.md)、[phase3](docs/business-views-phase3-plan.md) | 跨边界业务视图三阶段 |
| [docs/ui-redesign-plan.md](docs/ui-redesign-plan.md) | 工作台 UI 去噪与单线排障重构 |
| [docs/lang-extractors-split-plan.md](docs/lang-extractors-split-plan.md) | 语言解析器平权拆分与薄底座（`FragmentBuilder` / `karta-treesitter`） |
| [docs/agent-guardrails-plan.md](docs/agent-guardrails-plan.md) | MCP 工具面、架构护栏与工程交付 |

## 许可

MIT