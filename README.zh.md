# karta

[English](README.md) · **中文**

[![CI](https://github.com/wong-aka-albert/karta/actions/workflows/ci.yml/badge.svg)](https://github.com/wong-aka-albert/karta/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)

karta 是一个用来读代码的工具。它把一个仓库读成一张图，然后在图上回答关于这个仓库结构的问题。

![karta 工作台的分层架构视图](docs/assets/ui-architecture.png)

> 图里解析的对象是 karta 本身。

## 它解决什么问题

karta 让你读懂一个陌生的代码仓库，理解它的结构和业务逻辑。

具体做法是三点：

1. **用分层架构图和依赖矩阵展示结构，并据此计算影响面。** 依赖关系可以按 crate、目录、文件逐级展开，也可以压成一张整体矩阵，用来判断这个仓库分了几层、谁依赖谁、有没有循环依赖。给出一处改动，它列出所有会被波及的位置，并且能跨端：改后端接口反查出前端调用点，改表反查出读写它的代码和子表。

2. **用执行流、接口契约和数据模型把业务逻辑串起来。** 一条 HTTP 请求从入口到数据库经过哪些中间件、守卫和提前返回，读写了哪些表、发出了哪些消息，都能在图上看到。HTTP 路由、SQL 建表、protobuf、消息队列这些信息不在源码语法里，karta 单独解析它们，再和代码连成同一张图，因此前端调用的接口能对上后端的处理函数，一张表被哪几个业务域同时写也能看出来。

3. **给每条关系标注证据等级。** 从语法树里直接看到的标为 `EXTRACTED`，按名字或导入推断出来的标为 `INFERRED`，推断只在唯一匹配时成立。这样图上的每一条线都能看出有多可信；`karta verify` 还会把边拿回源码逐条核对并给出比例。

## 支持的范围

| 类别 | 内容 |
|---|---|
| 解析语言 | Rust、JavaScript、TypeScript、Python、Go、Java、C、C++，均用 tree-sitter 解析 |
| 非语法结构 | HTTP 路由与客户端调用、SQL 建表与迁移、protobuf、OpenAPI 文档、MCP 工具注册、消息队列的生产与消费 |
| 查询 | 按名字或路径查符号、调用链、影响面、按 crate 或目录分组的仓库地图、文件级导入环 |
| 架构约束 | 用 `karta.arch.toml` 白名单声明哪些 crate 可以依赖哪些；检查结果分为一致、违规、缺失、未归档四种，支持 SARIF 输出 |
| 导出 | Mermaid、D2、LikeC4 三种工程图格式；可校验 Markdown 中的文档围栏是否过期 |

索引默认按文件时间戳增量重建，解析过程并行。非语法结构由 `karta-artifacts` 单独解析，产出 `endpoint:`、`table:`、`event:` 三类节点和七种跨端关系，具体列表见 [docs/design.md](docs/design.md)。导出上限为 300 个节点或 800 条边，超出时在首行标注 `TRUNCATED`。

## 安装与运行

```bash
git clone https://github.com/wong-aka-albert/karta.git && cd karta
cargo build --release -p karta-cli      # 产物是 target/release/karta

karta index .                           # 图写入 .karta/graph.json
karta viz --port 5173                   # 打开浏览器工作台
```

浏览器工作台需要单独构建：

```bash
cd web && pnpm install && pnpm build
# 可选：重算 WASM 部分，需要 nightly 工具链和 rust-src
pnpm build:wasm
```

## 命令

| 命令 | 说明 |
|---|---|
| `karta index [path]` | 建立图与索引清单，写入 `.karta/graph.json`；`--full` 强制全量重建 |
| `karta query` / `callers` / `callees` / `impact` | 符号、调用链、影响范围 |
| `karta code-map` / `import-cycles` / `stats` / `status` | 仓库地图、导入环、统计、索引状态 |
| `karta verify [--min-precision 0.99]` | 边的精度审计，可以接进 CI |
| `karta arch check` / `init` / `spec` | 架构检查、聚类草案、ArchSpec |
| `karta export --view … --format …` | 导出 Mermaid、D2 或 LikeC4 |
| `karta export --sync doc.md --check` | 检查文档围栏是否过期 |
| `karta viz [--port 5173]` | 打开浏览器工作台 |
| `karta mcp` | 以 stdio 方式启动 MCP server |
| `karta install` / `uninstall` | 把 MCP 配置和架构检查钩子写进宿主配置 |

## 三种使用方式

**浏览器工作台。** 运行 `karta viz` 后，它只监听 `127.0.0.1`，以只读方式打开前面提到的各个视图。这是这个工具主要的用法。

**命令行。** 适合脚本和 CI，也适合在终端里只问一个具体问题的时候。

**MCP。** 运行 `karta mcp` 会启动一个 stdio server，把同一份图以 MCP 工具的形式提供给 AI 编码助手，让它在改代码之前先拿到确切的结构信息。工具契约写在 [docs/protocol.md](docs/protocol.md)，这是唯一的事实来源。

## 已知限制

- `INFERRED` 边在动态语言上可能不准。把它当作 CI 门禁之前，先跑一次 `karta verify` 看当前的精度。
- 动态拼接的 URL、动态生成的 SQL 和动态的 topic 一律不解析。48 个 UI 事件名是有意不采集的。
- 目前只支持单个仓库。多仓库之间的联合拓扑还没有实现。
- `karta verify` 当前只对位置精度设阈值。身份可解释率会输出，但不参与退出码的判定。
- 浏览器工作台需要单独构建，不能只用 `cargo build` 得到。

## 代码结构

| 层 | crate | 依赖关系 |
|---|---|---|
| 引擎 | `karta-core`，含 `FragmentBuilder` 约束层 | 不依赖其它 crate；关闭默认 feature 后不做磁盘 I/O |
| 语法原语 | `karta-treesitter` | 依赖 `karta-core` 和 `tree-sitter`，本身不带任何语言语法 |
| 解析与制品 | `karta-rust`、`karta-js`、`karta-python`、`karta-go`、`karta-java`、`karta-cpp`、`karta-artifacts` | 都依赖 `karta-core`；六门语言之间互不依赖，只共同依赖 `karta-treesitter` |
| 宿主接入 | `karta-mcp`、`karta-viz-server`、`karta-viz-web` | 依赖 `karta-core`；`karta-viz-web` 只依赖 core，不越过 WASM 边界 |
| 入口 | `karta-cli` | 依赖以上全部，按 Cargo feature 装配语言解析器 |
| 界面 | `web`，React 加 ELK | 通过 HTTP 或 WASM 两种桥接取数据 |

依赖方向由 `karta.arch.toml` 检查。这个仓库本身就是一个用例：先 `karta index`，再 `karta verify`（位置精度 100%），然后 `karta arch check`（0 违规），最后 `karta export --sync docs/design.md --check`。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/design.md](docs/design.md) | 设计文档：图模型、解析、链接、查询，以及各视图的定义 |
| [docs/protocol.md](docs/protocol.md) | MCP 协议，工具契约的唯一事实来源 |
| [docs/viz-upgrade-plan.md](docs/viz-upgrade-plan.md) | 工作台与可视化的升级方案 |
| [docs/large-repo-viz-plan.md](docs/large-repo-viz-plan.md) | 大仓库可视化：逐级展开与全量 DSM |
| [docs/business-views-phase1-plan.md](docs/business-views-phase1-plan.md)、[phase2](docs/business-views-phase2-plan.md)、[phase3](docs/business-views-phase3-plan.md) | 跨边界业务视图的三个阶段 |
| [docs/ui-redesign-plan.md](docs/ui-redesign-plan.md) | 工作台界面去噪与排障路径重构 |
| [docs/lang-extractors-split-plan.md](docs/lang-extractors-split-plan.md) | 语言解析器拆分与薄底座 |
| [docs/agent-guardrails-plan.md](docs/agent-guardrails-plan.md) | MCP 工具面、架构护栏与工程交付 |

## 许可

MIT
