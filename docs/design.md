# karta 设计文档

> 状态：v1 依赖全景已落地：Schema 3、静态清单层级、六语言作用域、文件级双 CSR、双层 SCC/MFAS、Arch/DSM 证据树与三工作台。
> v1 不提供旧 URL、旧 Schema 或旧 API/响应适配层。此前的 P0/P1 与 P2 多语言/跨边界视图均已完成，
> (JavaScript / TypeScript / Python / C++ / Java / Go),
> 新鲜度闭环已闭合(过期检测、启动时增量索引、后台看守)。图模型/查询/MCP/CLI/外部图导入、
> Rust tree-sitter 解析器、跨文件链接、增量索引、并发解析与取消、精度审计与差分测试均已落地。
> 业务视图 Phase 2A/2B 也已完成:接口契约图(`Contracts`)、数据模型与表读写所有权图(`DataModel`)、
> 非 AST 制品提取 crate `karta-artifacts`(HTTP/MCP 契约、`.proto`、白名单 OpenAPI、SQL DDL/ORM)。
> 图 2 业务领域与治理闭环已落地：ArchSpec v2、五信号领域引擎、四角色边界图、双视角 Treemap、
> Alluvial、Git 共变、MDL/保真 Diff/If-Match 回写、MCP `architecture(operation=domains)` 与 L0–L6 离线消融门禁。
> 图 3 业务流程全生命周期已落地：五栈七槽位请求管道、五类副作用与 SCC 摘要、六语言按需 CFG、
> 懒 ICFG/事务路径重放、Outcome Matrix、Native/MCP/WASM 快照协议与四形态前端共用 `BusinessFlowView`。
> 剩余 P2:多 root 路由、Streamable HTTP、配置分层。
> 读者：本仓开发者、集成 karta 的宿主开发者、代码评审者。

## 1. 问题与定位

AI coding agent 每天都在做三类定位：

1. **定义在哪**：这个名字对应哪个文件、哪一行、什么签名；
2. **谁在用它**：改这个函数/类型，谁会受影响；
3. **仓库长什么样**：这个 crate/模块的入口和热点在哪。

`grep` + `read` 能回答第 1 类的文本匹配，但回答不了调用关系、影响面和仓库结构；
全量读文件则代价太高。karta 用一个**确定性、可解释、预算化**的图来回答这三类问题，
并且每个答案都带 `file:line`，让 agent 回到源码核实。

交付形态：

- **MCP server（默认）**：进程隔离，任何支持 MCP 的 agent 都能用；
- **Rust 引擎（`karta-model` / `karta-index` / `karta-analysis` / `karta-view`）**：四层单向依赖、宿主无关，可被 CLI、服务、其他语言嵌入；关闭 `fs` 特性时保持纯内存/WASM 可用。

## 2. 目标与非目标

### 2.1 目标

- 从源码 AST 构建**符号/引用/调用/导入**图，不依赖 LLM；
- 提供稳定的查询面：找符号、调用者、被调用者、影响面、仓库地图、导入环；
- 每条边有置信度，歧义不猜；
- 索引可增量、可重建、可原子替换；
- 单机、离线、低依赖；大仓库有明确的时间/内存/文件数上限；
- 通过 MCP 暴露给任意 agent，同时保留可嵌入的库接口。

### 2.2 非目标

- 不做 LLM 语义抽取（文档/PDF/图片/视频）；
- 不做 PR 看板、云服务、多人协作；默认只读的本地 Web 工作台与离线 MCP 微视图属于交付面，
  唯一写面是用户显式开启的本地 ArchSpec 安全回写；
- 不在服务端执行被索引仓库的代码，不跑构建脚本；
- 不追求 100% 名字解析精度；宁可漏边，不可造边；
- 不把整张图塞进模型上下文。

## 3. 设计原则

1. **确定性**：同一份源码、同一版本解析器 → 同一份图；输出排序稳定。
2. **可解释**：`EXTRACTED`（AST 直接看到）/`INFERRED`（名字/导入推断）二选一。
3. **保守解析**：解析不到唯一目标就返回候选或丢弃边，绝不猜。
4. **源码锚点**：所有结果带 `file:line`，模型必须能核实。
5. **预算化**：深度、条数、访问节点数、输出 token 都有上限。
6. **失败可降级**：图缺失/损坏 → 明确错误；agent 退回 grep/read。
7. **宿主无关**：核心不认 agent、不认终端、不认 MCP。

## 4. 总体架构

```
┌──────────────────────────────────┐
│ MCP client (agent / editor)      │
└──────────────┬───────────────────┘
               │ stdio JSON-RPC (NDJSON)
┌──────────────▼───────────────────┐
│ karta-mcp                    │
│  protocol / tools / service      │
└──────────────┬───────────────────┘
               │
┌──────────────▼───────────────────┐
│ karta-view                       │
│  arch / boundaries / domain      │
│  flow / governance / export      │
└──────────────┬───────────────────┘
               │
┌──────────────▼───────────────────┐
│ karta-analysis                   │
│  query / audit / cfg / icfg      │
│  flow                            │
└──────────────┬───────────────────┘
               │
┌──────────────▼───────────────────┐
│ karta-index                      │
│  extract / link / index          │
│  manifest / session / store      │
└──────────────┬───────────────────┘
               │
┌──────────────▼───────────────────┐
│ karta-model                      │
│  graph / hierarchy / filter      │
│  pipeline / effects / language   │
└──────────────┬───────────────────┘
               │ Extractor / ArtifactExtractor
┌──────────────▼───────────────────┐
│ providers（依赖 model/index/analysis）│
│  karta-rust    (Rust)            │
│  karta-js      (JS/TS)           │
│  karta-python  (Python)          │
│  karta-go      (Go)              │
│  karta-java    (Java)            │
│  karta-cpp     (C/C++)           │
│  karta-treesitter                │
│   薄原语(无 grammar、无遍历流)    │
│  karta-artifacts                 │
│   契约与 SQL/ORM 制品(非 AST)     │
└──────────────────────────────────┘
```

依赖方向严格向下：

| crate | 职责 | 不允许 |
|---|---|---|
| `karta-cli` | 参数、终端格式化、进程入口 | 分析逻辑、直接读源码 |
| `karta-viz-server` | 默认只读的回环 HTTP Bridge、静态资源与安全源码读取；显式 `--allow-write` 的 ArchSpec 局部回写 | 任意路径写操作、非回环监听、图算法 |
| `karta-viz-web` | 纯内存图查询/视图的 WASM 绑定 | 磁盘 I/O、文件遍历、系统时钟、`karta-artifacts`/`sqlparser` |
| `karta-mcp` | JSON-RPC/MCP、工具调度、图服务 | 图算法、源码解析、直接依赖 `karta-artifacts` |
| `karta-model` | 宿主无关图模型、层级/清单纯数据、pipeline/effects/filter/ordered 等底层契约与工具 | 索引落盘、查询、视图、语法/SQL/TOML、MCP/CLI/异步运行时/宿主类型 |
| `karta-index` | 文件发现、提取协议与 `FragmentBuilder` 纪律层、跨文件链接、清单/增量会话与图持久化 | 分析/视图、语法或 SQL 解析库、MCP/CLI/异步运行时/宿主类型 |
| `karta-analysis` | 图查询、精度审计、流程发现、CFG/ICFG 与业务流程纯数据查询 | 视图投影/导出、索引落盘、语法或 SQL 解析库、MCP/CLI/异步运行时/宿主类型 |
| `karta-view` | 只读图投影（`arch`/`boundaries`/`domain`/`flow`/`governance`）与图导出（`export`） | MCP/CLI/HTTP/异步运行时、语法或 SQL 解析库；关闭 `fs` 时禁止磁盘 I/O 与 TOML |
| `karta-treesitter` | tree-sitter 薄原语(解析、具名子节点、1 基行号、文本、单行签名) | 任何具体语言 grammar、`Language` 枚举分支、遍历骨架或 `LangSpec` |
| `karta-rust` | Rust 解析器(parser provider) | 图算法、落盘、查询、打印、其它语言 crate |
| `karta-js` | JavaScript/TypeScript 解析器 | 图算法、落盘、查询、打印、其它语言 crate |
| `karta-python` | Python 解析器 | 图算法、落盘、查询、打印、其它语言 crate |
| `karta-go` | Go 解析器 | 图算法、落盘、查询、打印、其它语言 crate |
| `karta-java` | Java 解析器 | 图算法、落盘、查询、打印、其它语言 crate |
| `karta-cpp` | C/C++ 解析器 | 图算法、落盘、查询、打印、其它语言 crate |
| `karta-artifacts` | 非 AST 制品提取器（HTTP/MCP 契约、`.proto`、白名单 OpenAPI、SQL DDL/ORM/嵌入式 SQL） | 图算法、落盘、查询、打印、文件发现 |

`karta-artifacts` 是**唯一**允许依赖 `sqlparser` 的 crate；四层引擎 crate
（`karta-model` / `karta-index` / `karta-analysis` / `karta-view`）保持零语法解析库依赖。
各层直接依赖真实所属 crate：语言解析器依赖 `karta-model` / `karta-index` / `karta-analysis`
与 `karta-treesitter`，`karta-artifacts` 依赖 `karta-model` / `karta-index`，宿主 crate
（`karta-cli` / `karta-mcp` / `karta-viz-server` / `karta-viz-web`）只从这四个引擎 crate
按需取 API，不存在跨层通配符“迁移桥”。`karta-viz-web` 对四个引擎 crate 全部以
`default-features = false` 编译，依赖树里不出现 `karta-artifacts` 或 `sqlparser`。组装层宿主
`karta-cli` 通过 `karta_artifacts::registry()` 拿到统一的 `contracts` + `data` + `events`
注册表，不各自注册；`karta-mcp` 只向下依赖四层引擎 crate，只消费 `karta-cli` 装配后的图。

可视化只保留 Web/WASM/HTTP 路径，没有原生 GUI 渲染依赖。workspace 最低 Rust 为 1.88，
日常构建使用 stable；仅 WASM 的 `build-std` 尺寸优化使用 nightly `rust-src`。
本仓库的模块依赖由下面的自举图守护——它就是
`karta export --sync docs/design.md` 生成的，`karta export --sync docs/design.md --check`
在 CI 里比对（代码改了没同步就非 0 退出）：

<!-- karta:start view=architecture format=mermaid reduce=1 max_nodes=60 max_edges=120 -->
```mermaid
flowchart TB
  n0["karta-cli"]
  n1["karta-viz-web"]
  n2["web"]
  n3["karta-artifacts"]
  n4["karta-cpp"]
  n5["karta-go"]
  n6["karta-java"]
  n7["karta-js"]
  n8["karta-mcp"]
  n9["karta-python"]
  n10["karta-rust"]
  n11["karta-viz-server"]
  n12["karta-treesitter"]
  n13["karta-view"]
  n14["karta-analysis"]
  n15["karta-index"]
  n16["karta-model"]
  n17["(root) · 孤立"]
  n18["scripts · 孤立"]
  n14 -->|×8| n15
  n3 -->|×213| n15
  n0 -->|×3| n3
  n0 -->|×3| n4
  n0 -->|×3| n5
  n0 -->|×3| n6
  n0 -->|×3| n7
  n0 -->|×27| n8
  n0 -->|×3| n9
  n0 -->|×3| n10
  n0 -->|×7| n11
  n4 -->|×59| n14
  n4 -->|×104| n12
  n5 -->|×73| n14
  n5 -->|×96| n12
  n15 -->|×245| n16
  n6 -->|×61| n14
  n6 -->|×107| n12
  n7 -->|×62| n14
  n7 -->|×111| n12
  n8 -->|×41| n13
  n9 -->|×72| n14
  n9 -->|×109| n12
  n10 -->|×70| n14
  n10 -->|×101| n12
  n12 -->|×2| n16
  n13 -->|×131| n14
  n11 -->|×72| n13
  n1 -->|×42| n13
  n2 -->|×27| n11
```
<!-- karta:end -->

## 5. 数据模型

### 5.1 节点

```json
{
  "id": "crates/foo/src/lib.rs::Agent::run",
  "label": "run",
  "kind": "method",
  "file": "crates/foo/src/lib.rs",
  "line": 120,
  "end_line": 160,
  "signature": "fn run(&mut self, turn: Turn) -> Result<()>",
  "language": "rust"
}
```

- `id`：稳定身份，不是展示名。文件节点 `file:<rel>`；符号节点
  `<rel>::<作用域>::<名字>`；跨端中间节点见 §5.4。
- `kind`：`file/module/function/method/struct/enum/trait/impl/type_alias/const/static/macro/api_endpoint/db_table/unknown`。
- `api_endpoint`/`db_table` 是**语言无关的规范中间节点**（`is_canonical()` 为真）：
  `language` 恒为 `null`，`label` 由 ID 派生（`endpoint:http:GET:/api/view/arch` → `GET /api/view/arch`，
  `table:users` → `users`），不参与「同名符号」候选竞争（`rank()` 与文件同级、`is_symbol()` 为假）。
- `line/end_line` 1 基；未知为 0。文件节点的 `end_line` 是真实源码行数（空文件按 1 展示），
  行数与文件语言由 `Node::file_with_meta` 一并写入，并在增量复用时保留。
- `file` 一律工作区相对路径、`/` 分隔。
- 测试路径、可见性与入口点分别由 `is_test_heuristic`、`visibility_heuristic`、
  `is_entry_point_heuristic` 从路径和签名确定性派生，不修改图 schema。

### 5.2 边

```json
{
  "src": "crates/foo/src/lib.rs::Agent::run",
  "dst": "crates/foo/src/lib.rs::Session::append",
  "relation": "calls",
  "confidence": "EXTRACTED",
  "file": "crates/foo/src/lib.rs",
  "line": 132
}
```

关系：`contains/calls/references/has_field/imports/implements/inherits/uses/defines`，
以及 5 种跨边界关系：

| 关系 | 方向 | 含义 |
|---|---|---|
| `calls_endpoint` | 客户端函数/文件 → `api_endpoint` | 发起 HTTP/RPC/MCP 调用（`file:line` 指向调用处） |
| `handled_by` | `api_endpoint` → 服务端处理函数/文件 | 路由注册/分发器绑定的处理器（`file:line` 指向定义/分发处） |
| `reads_table` | 函数/文件 → `db_table` | 读表 |
| `writes_table` | 函数/文件 → `db_table` | 写表 |
| `foreign_key` | 子表 `db_table` → 父表 `db_table` | 外键（方向永远是子 → 父） |

`calls_endpoint` 与 `handled_by` 严格同向拼接成 `Client → Endpoint → Handler`：`trace_paths`
因此能从调用处一路走到后端处理器，`impact` 也能从后端接口反向穿回所有调用点；
`architecture` 与 `dsm` 无需特殊分支就能经由端点把前端和后端文件连通。5 条关系同时进
`FilterOptions::default().relations`、`DEFAULT_IMPACT_RELATIONS` 与 `verify` 默认审计集合。
`has_field` 只表达字段/枚举变体的拥有关系（拥有方 → 字段类型）；函数签名、类型别名与常量位置仍用
`references`，同位置不双写。字段类型会递归解包 `Vec<Arc<Item>>` 等容器，并过滤语言内建类型。
置信度：`EXTRACTED/INFERRED`。每条边另有：
- `scope=production|test|type_only|build_dev|generated`，默认视图隔离 Test/TypeOnly/BuildDev；
- `provenance=exact_compiler|contract_anchored|static_normalized|heuristic_ast|speculative`，
  精度分数依次为 1.00/0.95/0.85/0.60/0.30，可按最低精度过滤；
- `manifest_dep` 表达内部包清单依赖，由 Cargo/npm/Go 等清单静态生成，不执行构建命令。

### 5.3 图文件

```json
{
  "schema": 3,
  "root": "/abs/path/to/repo",
  "generated_at_ms": 1795922285082,
  "nodes": [],
  "edges": [],
  "hierarchy": [
    {"id":"pkg:crates/karta-model","label":"karta-model","kind":"package","parent":"workspace:.","root_path":"crates/karta-model"}
  ],
  "unresolved": [],
  "dropped": [],
  "warnings": []
}
```

- `schema != SCHEMA_VERSION` → 拒绝加载与查询；当前为 **5**。v1 不做旧 Schema 迁移，
  不一致的缓存只能触发全量重建，不能复用分片。
- `hierarchy` 持久化 `Workspace → Package → Directory → File` 的 `PhysicalUnit` 纯数据树；
  运行期 `ContainmentIndex` 用欧拉进入/离开时间做 O(1) 祖先判断，无清单时按图回退构建。
- `unresolved` 是链接的**输入**（解析器产出的全部引用，含已解析），`dropped` 是链接的
  **输出**（没能落成边的引用）。任何"盲区/未解析"统计都必须读 `dropped`，读
  `unresolved` 会把已解析的引用也算成盲区。
- 节点按 `id`、边按 `(src,dst,relation,file,line,scope,provenance)` 排序后再写盘，保证稳定。
- 悬空边 → 加载失败；索引损坏要响亮，不静默丢边。

### 5.4 稳定 ID 规则

| 场景 | ID |
|---|---|
| 文件 | `file:src/lib.rs` |
| 自由函数 | `src/lib.rs::run` |
| 模块内函数 | `src/parser.rs::parser::parse` |
| impl 方法 | `src/agent.rs::Agent::run` |
| trait 方法 | `src/store.rs::Store::get`（与 impl 方法同一套作用域规则） |
| 嵌套定义 | 用 `::` 连接作用域；重名时由解析器带上父作用域 |
| HTTP 端点 | `endpoint:http:<METHOD>:<canonical_path>`，如 `endpoint:http:GET:/api/view/arch` |
| gRPC RPC | `endpoint:rpc:<Package.Service/Method>`，如 `endpoint:rpc:demo.Api/Ping` |
| MCP 工具 | `endpoint:mcp:<tool_name>`，与 `tools/list` 注册名严格一致 |
| 数据库表 | `table:<normalized_name>`，如 `table:users` |

端点/表 ID 的归一化规则（全部是「归一化不出来的就丢弃」，不猜）：

- HTTP 方法大写，只接受 1–16 位字母（扩展方法如 `PROPFIND` 保留）；
- 路径必须 `/` 开头；去掉 `?query`/`#fragment` 与多余尾斜杠；路径参数
  `:id` / `{userId}` / `{id:int}` / `<int:id>` / `${expr}` 统一归一成 `{param}`；
  全部段都是参数（`/:id`）或静态段里残留空白/引号/`{}`/`<>` 等拼串痕迹时返回 `None`；
- 表名去引号/反引号/方括号、丢弃显式 schema 前缀（`public."Users"` → `users`）、转小写；
- RPC 的 `service`/`method` 只接受字母数字与 `_`/`.`；MCP 工具名只做空白收敛，不折叠大小写。

端点/表节点的 `signature` 用于区分「真实定义」与「占位物化」：`unresolved_endpoint`
表示链接阶段只见到调用方（契约漂移），`implicit_table` 表示只有读写、没有 DDL/ORM 定义
（隐式表）。视图与审计都据此判断，绝不把占位当定义。

ID 不保证跨重命名稳定；查询层负责在 ID 变化时仍能按 label/file 找到候选。

`impl` 块**不单独建节点**：方法直接挂在类型作用域下（`Agent::run`），否则
`impl Agent` 的节点 ID 会和 `struct Agent` 撞车（同 ID 后写覆盖）。`NodeKind::Impl`
保留给外部图导入使用。

## 6. 抽取

### 6.1 接口

```rust
pub trait Extractor: Send + Sync {
    fn language(&self) -> Language;
    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment>;
}

pub struct FileFragment {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,              // 只能在单文件内确定的边
    pub unresolved: Vec<UnresolvedRef>, // 知道名字、不知道身份的目标
    pub mounts: Vec<Mount>,            // 跨文件路由挂载事实（只有制品解析器填）
}

pub struct Mount {
    pub prefix: Option<String>, // 静态前缀；None = 动态/多义，不猜
    pub target: String,         // 被挂载的路由函数路径文本
    pub parent: Option<String>, // 挂载动作所在函数（前缀沿 router 树往下传）
    pub file: String,
    pub line: u32,
}

pub struct UnresolvedRef {
    pub src: NodeId,        // 引用方节点
    pub relation: Relation, // calls/references/has_field/implements/inherits
    pub name: String,       // 目标短名
    pub qualifier: String,  // 限定路径（可空）
    pub method_owner: Option<String>, // 静态 receiver 类型；普通引用为 None
    pub file: String,
    pub line: u32,
}
```

- 解析器只负责「一段源码 → 节点/边分片 + 未解析引用」；
- 文件发现、大小限制、缓存、合并、链接、落盘由 `index` 统一负责；
- 解析器不碰 I/O、不打印、不持有全局可变状态；
- 单文件看不到整个工作区，所以跨文件目标只记名字，由 `link` 阶段决定落边还是丢弃；
- 非 AST 制品（路由/MCP 注册/.proto/OpenAPI/SQL/ORM）走并列的 `ArtifactExtractor` 通道，
  产出同样形状的 `FileFragment`，见 §6.6。

### 6.2 Rust v1 范围（已实现，见 `karta-rust`）

节点：

- `fn`（自由函数/关联函数）、`impl` 方法；
- `struct`/`enum`/`trait`/`type`/`const`/`static`/`macro_rules!`；
- `mod`（内联/文件模块），文件节点。

边：

| 边 | 来源 | 置信度 |
|---|---|---|
| `contains` | 文件→项、mod→项、impl→方法 | EXTRACTED |
| `calls` | `ExprCall`/`ExprMethodCall`，同文件按词法作用域解析 | EXTRACTED |
| `calls` | 跨文件：静态 receiver owner 唯一方法 / 名字全局唯一 / 限定路径 / 导入收窄（§7.1） | INFERRED |
| `imports` | `use` 与 `mod x;` 路径→候选模块文件 | EXTRACTED |
| `references` | 函数签名、类型别名、常量与其它非字段类型路径 | EXTRACTED（目标唯一时） |
| `has_field` | 字段/枚举变体类型；递归解包泛型容器 | EXTRACTED（同文件）/ INFERRED（跨文件唯一链接） |
| `implements` | `impl Trait for Type` | EXTRACTED |

实现口径补充：

- `contains`：文件→条目、内联 `mod`→条目、类型→方法；`impl` 块不建节点；
- `imports`：`use` 与 `mod x;` 都落成文件级 `imports` 边；路径按 Rust 模块约定
  映射成候选文件（`a/b.rs`、`a/b/mod.rs`），候选不存在由索引丢弃；
- 跨 crate 的 `use`（`use bevy_ecs::system::Query;`）：首段当 crate 名，按常见
  workspace 布局（`crates/<name>/src`、`<name>/src`、`src/<name>`…）给出该 crate 的
  根文件与模块候选。**目录名与 `use` 里的写法可能只差连字符**（包名 `karta-view`
  在 `use` 里写作 `karta_view`），所以 `-`/`_` 两种拼法都给。解析器拿不到仓库布局，
  多给的候选由索引按“文件是否存在”丢弃，所以外部库（`use serde::…`）不会落边，
  同 workspace 的 crate 之间才有；
- 限定名解析纪律(全语言共用):`Type::method()` 的限定段**至少保留一段**,不能退化成
  "当前作用域 + 名字"(否则 `impl App` 里的 `Cell::new()` 会连到 `App::new`);
  尾段对不上任何作用域时只允许靠**导入关系**确认,绝不按名字猜
  (`futures::stream::unfold` 不会连到本仓的 `TextFinder::unfold`)；
- 同文件 `calls`：解析顺序见 §7.1；**方法调用只在 receiver 类型确定时解析**
  （`self.x()` 或带显式类型标注的变量 `store: &Store`），名字对上但类型未知
  （`name.fmt(f)` 里的 `str`）一律丢弃——`.fmt()` 属于 `Display for &str`，不是本文件
  的 `ColorWhen::fmt`。同文件未命中时发带 `method_owner` 的引用，跨文件仅接受同 owner、
  `Method`、同 crate/import 可达且唯一的候选，多义时不借 import 猜测；
- 调用边的 `line` 指向**被调用的名字**所在行，不是整条链的起点（多行链式调用时
  agent 点开就是那一行）；
- 局部变量/参数的调用（闭包、函数指针）不落 `calls` 边，避免名字撞车；
- 内建类型过滤是定义感知的（§6.4）：本文件定义了同名类型时引用保留。

不做（v1）：trait 动态派发、泛型实例化、宏展开、glob import 多义消解、
条件编译分支求值。这些都要求“宁可漏，不可错”。

### 6.2.1 其它语言（已实现，见各自的平权 crate）

每门语言一个独立 provider crate(`karta-js` / `karta-python` / `karta-go` /
`karta-java` / `karta-cpp`),各自握有自己的 AST 遍历控制流、作用域规则、字段提取与
导入路径映射;**彼此零依赖**,只向下依赖 `karta-model` / `karta-index` / `karta-analysis` 与薄工具层 `karta-treesitter`。
图谱纪律(§6.2.2)不在语言之间复制,统一收敛在 `karta-index::extract::FragmentBuilder`。

| 语言 | crate | 条目 | 作用域 | 导入→文件 |
|---|---|---|---|
| JavaScript | `karta-js` | `function_declaration`、`method_definition`、`const f = () => {}`、类字段箭头函数 | `class_declaration` | 相对说明符(省略扩展名/`index.*`) |
| TypeScript | `karta-js` | JS 的全部 + `interface`/`type`/`enum`/`abstract class`/`method_signature` | 类、`namespace` | 同上;`./x.js` 同时尝试 `x.ts`/`x.tsx`(ESM 习惯) |
| Python | `karta-python` | `function_definition`(类内即方法) | `class_definition` | 点分模块:绝对导入从工作区根、`from .`/`..` 按点数退目录;`x.py` 与 `x/__init__.py` |
| Java | `karta-java` | `method_declaration`/`constructor_declaration`(类内即方法)、`class`/`interface`/`enum`/`record` | 类/接口/枚举 | `import a.b.C;` → `a/b/C.java`,并尝试 `src/main/java`、`src/test/java`、`src` 三种源码根;`import a.b.*;` 与 `package a.b;` 落成包节点 |
| Go | `karta-go` | `function_declaration`、`method_declaration`(接收者即作用域) | 包(`package x` 是所有符号的作用域) | `import "example.com/mod/pkg/util"` → 按后缀匹配包目录(`mod/pkg/util`、`pkg/util`、`util`),不存在的丢掉 |
| C/C++ | `karta-cpp` | `function_definition`(含 `void Foo::bar() {}`) | `class`/`struct`/`namespace` | `#include "x.h"` → 同名 `.h` + **同名实现文件**(`.cpp`/`.cc`/`.cxx`) |

#### 6.2.2 引擎无关纪律层(`karta-index::extract::FragmentBuilder`)

稳定 ID 拼装、作用域栈、本文件符号登记、词法消歧与限定路径收窄、定义感知的内建过滤、
统一产出 `FileFragment` 全部收敛为 `FragmentBuilder`(见 §6.1)。语言 crate 只调用三个原语:

- `push_symbol` / `push_edge` / `push_file_import` — 登记节点与确定的边;
- `emit_call` — 调用边或未解析引用(局部变量遮蔽、限定路径至少保留一段);
- `emit_type_relation` — `references`/`has_field`/`implements`/`inherits`(内建过滤、自引用跳过)。

限定路径有两种策略:`QualifierPolicy::RustPath`(`crate`/`self`/`super`/`Self` 前缀,
Rust 专用)与 `QualifierPolicy::Standard`(其余五门语言)。这样将来某门语言换成
Oxc/SCIP 前端时,协议纪律零改动。

共同纪律(与 Rust 相同):

- 方法调用只在 receiver 是 `self`/`this`(或限定的 `Foo::bar()`)时解析,其它一律丢;
- 调用边的 `line` 指向被调用的名字所在行;
- 非字段类型位置(TS 注解/`implements`、Python 基类、C++ 参数等)产生 `references`；
  类/结构体字段产生 `has_field`。覆盖 JS 类字段、TS interface/type/object 与带访问性或 readonly 的
  参数属性、Go 命名/嵌入字段、Java 字段与 record component、C++ 字段声明，以及 Python 类顶层
  显式注解和 `__init__` 中 `self.attr: Type`。函数内局部注解、无类型 `self.attr = x` 不猜；
  字段容器泛型统一解包，内建名过滤；
- 非 UTF-8 源码(GBK 注释等)按替换字符解码后继续解析,不整文件跳过——跳过会把
  "没抽到"变成假否定。

已知边界:C++ 的函数声明(头文件里的原型)不建节点,只认定义;模板偏特化、
宏生成代码、Python 装饰器改写签名、TS 的 `declare module` 都不建模。

#### 包级导入(Java/Go)

Java 与 Go 的导入单位是**包/目录**,解析器不可能知道目录里有哪些文件。处理办法:

- 解析器写 `file:<dir>/` 的导入边;
- 索引阶段把它改指一个 `dir:<path>` 节点(种类 `module`),该节点 `contains` 目录下的文件;
- 链接收窄时,"被导入"既可以是具体文件,也可以是目录前缀;
- `import_cycles` 查循环时再按 `contains` 展开回文件级。

为什么不展开成"每个文件一条边":一个 3 千文件的仓库会产生几十万条边、上百 MB 的图
(实测 546k 边 / 176 MB),而信息量只是"这个文件依赖那个包"。包节点把边数从
O(导入数 × 包内文件) 降到 O(导入数),同一个仓库降到 130k 边 / 78 MB。

包内符号在 Go/Java 里不需要 import 就互相可见,所以链接阶段把**同目录**也算作可达;
这条规则只对 `go`/`java` 生效(`graph::directory_is_package`),Rust/Python/JS/C++ 仍然
按文件级模块判断。

### 6.3 解析器选型

- 首选 tree-sitter：容错（编辑到一半的源码也能解析）、span 精确、增量友好、
  多语言同一套接口；
- 备选 Rust 专用解析器（如 `syn`）：无 grammar/ABI 依赖，但语法错误会让整文件失败；
- 不引入 `rust-analyzer`/`ra_ap_*` 作为 v1 依赖：编译体积和版本耦合过大。
  将来需要精确 call hierarchy 时，作为并列 provider 接入（LSP/SCIP），不替换 v1。

### 6.4 内建符号过滤

- 过滤语言 prelude/标准库类型（`String`/`Vec`/`Option`/`Result` 等），否则它们会
  占据度数榜首；
- 过滤是**定义感知**的：本文件定义了同名类型时，引用必须保留；
- 过滤表按语言维护，不放进跨语言共享表。

### 6.5 错误处理

- 单文件解析失败：记录警告，保留旧分片（增量时），不中断整个索引；
- 非 UTF-8/超大文件：跳过并记警告；
- 解析器 panic：索引器用 `catch_unwind` 隔离（已实现），单文件失败不影响整图。

### 6.6 非 AST 制品抽取（`karta-artifacts`，已实现）

跨端契约与数据模型的事实大多不在 AST 里（路由字符串、注册表、SQL、ORM 宏），因此
在 `Extractor` 之外并列一条**制品抽取**通道。它复用同一套 `FileFragment`，所以链接、
增量、审计、视图全部零改造就覆盖到新边。

```rust
pub trait ArtifactExtractor: Send + Sync {
    fn name(&self) -> &'static str;                       // 进清单，参与增量口径
    fn detect_artifact(&self, path: &str) -> Option<ArtifactFileKind>;
    fn extract_artifact(&self, path: &str, source: &str) -> Result<FileFragment>;
    fn enrich_source(&self, file: &SourceFile<'_>, existing: &FileFragment) -> Result<FileFragment>;
}
```

两类入口：

1. **独立制品文件**（`.sql`/`.proto`/`.prisma`/白名单 OpenAPI JSON）由认领它的提取器
   直接产出完整分片；识别只看文件名白名单（`ArtifactFileKind::from_path`），
   **绝不盲扫通用 `.json`**：`package-lock.json`/`tsconfig.json`/`graph.json` 一律不碰。
   `.json` 只在文件名为 `openapi.json`、`swagger.json`、`openapi.*.json`、`*.openapi.json`、
   `swagger.*.json`、`*.swagger.json` 时才算 OpenAPI；
2. **普通源码文件**先跑主语言 AST，再串行跑每个提取器的 `enrich_source`；补充分片按
   「节点同 ID 保留既有者、边与未解析引用追加去重」合并（`merge_fragment`），
   所以增量复用逻辑不需要为新边写特例。

本仓注册三个提取器（`karta_artifacts::registry()`，由组装层 `karta-cli` 统一装配；
`karta-mcp` 只消费装配后的图，不直接依赖制品层）：

| 提取器 | 认领的独立制品 | 源码补充扫描 |
|---|---|---|
| `contracts`（2A） | `.proto`、白名单 OpenAPI JSON | HTTP 服务端路由/客户端调用、MCP 工具注册 |
| `data`（2B） | `.sql`、`.prisma` | Diesel/Prisma/SQLAlchemy Schema、嵌入式 SQL 读写 |
| `events`（视图 11） | 白名单 AsyncAPI JSON | Kafka/RabbitMQ/NATS/Redis Pub-Sub/事件总线的发布/订阅引用 |

**覆盖范围（宁漏不猜）**

| 来源 | 规则 | 产出 |
|---|---|---|
| Rust HTTP 服务端 | Axum `Router::route` + 静态 `.nest` 前缀、Actix 属性宏、显式 `(method, path) =>` 分支（内联臂指向所在分发方法） | `api_endpoint` + `handled_by` |
| JS/TS / Python / Go / Java 服务端 | Express/Fastify `.get/.post`（+`app.use(prefix, router)`）、FastAPI/Flask 装饰器（+`APIRouter(prefix=)`/`include_router(prefix=)`）、Gin 方法路由（+`Group`）、Spring `@GetMapping`/`@RequestMapping`（+类级前缀） | 同上 |
| HTTP 客户端 | JS/TS `fetch`、`axios.*`、封装型 `this.request(...)`；Rust `reqwest::get`/`reqwest::Client` 变量与 `.send()` 链 | `calls_endpoint` 引用（不建节点） |
| MCP | `tools/list` 注册名与分发器匹配臂的**交集**（缺一不产） | `endpoint:mcp:<name>` + `handled_by` |
| Protobuf | `package`/`service`/`rpc` 词法扫描（`service` 之外的 `rpc` 不产端点） | `endpoint:rpc:<Pkg.Svc/Method>` |
| OpenAPI/Swagger JSON | 顶层 `paths` 的方法键，`operationId`/`summary` 进 `signature` | `api_endpoint` |
| SQL DDL/迁移 | `sqlparser` 0.58.0（`GenericDialect` 为主，PostgreSQL/MySQL/SQLite 保守回退，整份失败时按 `;` 逐条重试） | `table:<name>`（前 8 列摘要进 `signature`）、列/表级 `REFERENCES` 与 `ALTER TABLE … ADD FOREIGN KEY` → `foreign_key`、DML → 读写 |
| ORM Schema | Diesel `table!`/`joinable!`、Prisma `model`/`@@map`/`@relation`、SQLAlchemy `__tablename__`/`ForeignKey("parent.col")` | 表定义 + 外键（+ Diesel 精确读写：`insert_into(users::table)` 里的 `::table` 静态归一为 `users`，不产 `table:table` 假表） |
| 源码嵌入式 SQL | 三段门禁：SQL 动词粗筛 → 占位符（`$1`/`?`/`:name`/`%(name)s`/`%s`/`@p0`/`{}`）归一 → `sqlparser` AST 解析通过 | `reads_table`/`writes_table` |

**已知保守边界（都是有意为之，不是缺陷）**

- 动态 URL（`fetch(url)`、`` `${base}${path}` ``）与动态 SQL（拼接、`format!` 参数）一律不猜；
  封装型 `request(...)` 只认 `/api/` 或 `/v<数字>/` 起头的字面量，静态资源后缀直接跳过；
- OpenAPI 只认上文白名单里的 JSON 文件名，`openapi.yaml` 不解析；只读 `paths` 一层——
  不展开 `servers`/`basePath` 前缀、不解析 `$ref`、不做 schema 校验，超过 4 MiB 的文档跳过；
- 解析入口先剥离 UTF-8 BOM：Windows 编辑器/导出脚本常带 `U+FEFF`，`sqlparser` 会把它当成
  首条语句的一部分，导致第一段 `CREATE TABLE` 解析失败、退化成「只有读写没有定义」的隐式表；
  BOM 只占首行零宽位置，剥离不改变任何 `file:line`；
- 嵌入式 SQL 必须落在**可核实的数据库调用上下文**里（Rust 的 `sqlx` 宏与
  `sqlx/diesel/rusqlite/tokio_postgres/…` 限定模块、已知 DB 方法名；TS/JS 带接收者的 DB
  方法；Python 带接收者的方法与 SQLAlchemy 的 `text(...)`）。日志/提示文案里恰好是合法
  SQL 的字符串不会被提取——只有「调用上下文 + AST 解析通过」双门禁都过才算事实；
- 动态 `.nest`/`Group`/`APIRouter` 前缀导致整组丢弃，不用拼接猜测；
- JVM/Go 常量表达式路径、跨文件路由拼接（超过一层静态前缀）不做；
- Prisma 外键的证据行取**父表的物理定义行**（`@@map` 行或 `model` 行），不是
  `@relation(...)` 字段行：这样目标名一定出现在行上，位置精度可核实；`@relation` 只在字段
  类型能在同一 schema 内解析成模型、且 `fields:`/`references:` 都写全时才发；
- 无 `CREATE TABLE` 的 `.sql`（只有 DML 的脚本）只产读写引用，节点由 DDL/ORM 或链接阶段
  物化的隐式表承担。

SQL 解析深度由 `sqlparser` 自带的 recursion limit 兜底（默认 50），不引入 `stacker`；
`sqlparser` 只开 `std` 特性（`serde`/`bigdecimal`/`visitor`/`recursive-protection` 全部关闭）。

## 7. 解析与置信度

### 7.1 解析顺序

单文件阶段（解析器内，落 `EXTRACTED` 边）：

1. 同文件词法作用域：当前 impl/trait 的方法 → 外层内联 `mod` → 文件顶层；
2. 同文件唯一同名；
3. 限定路径（`crate::a::b::C` / `self::` / `super::` / `Self::`）按上面两级的
   作用域链匹配。
4. 局部变量/参数名优先，命中则不当作函数调用。

跨文件阶段（`link`，落 `INFERRED` 边）：

5. 静态 receiver 方法引用先按 `method_owner` + `Method` + 可达性收窄，唯一才落边，多义直接丢弃，
   不进入 import 二次消歧；
6. 普通引用按名字全局唯一且目标种类相容（`calls` 只认 function/method，`references`/`has_field` 只认类型类；
   `has_field` 仅允许 struct/enum/trait/type_alias，且多义字段链接一律丢弃）；
7. 仍多义 → 用限定路径的最后一段收窄候选的作用域；
8. 仍多义 → 用调用方文件的 `imports` 边收窄；
9. 仍然多义 → **丢弃并计数**（`manifest.link.ambiguous`），绝不猜。

计数进清单（`manifest.link`），`status` 工具可查：`resolved`/`ambiguous`/`missing`/
`pruned_edges`。

### 7.2 置信度

- `EXTRACTED`：AST 里直接能看到的事实（定义、`contains`、同文件调用、显式
  `impl Trait for Type`）；
- `INFERRED`：跨文件名字解析、`use` 推导、trait 方法推断；
- 查询结果默认不区分展示，但 `status(operation=stats)` 给出分布；调用方可以只信
  `EXTRACTED`（P2 加过滤参数）。

### 7.3 歧义策略

- `resolve_target` 解析不到唯一节点时返回 `Ambiguous { candidates }`；
- 工具把候选列表原样交给模型，由模型收窄（加文件限定、用完整 ID）；
- **绝不**用“第一个匹配”或“度数最高”来猜。

### 7.4 跨端规范引用的链接与占位物化

跨语言/跨端连接**不按名字猜**：先按完整规范 ID 精确汇合；HTTP 客户端的静态字面量路径还可以通过全仓段级路由索引归并到已定义的参数端点：

1. 只有**定义方**产出 `api_endpoint`/`db_table` 节点（路由注册、MCP 注册、`.proto`、
   OpenAPI、DDL、ORM Schema），节点 `file:line` 锚定权威定义处；
2. 调用方/读写方只发 `UnresolvedRef { relation: calls_endpoint|reads_table|writes_table|foreign_key,
   name: "endpoint:…" | "table:…" }`，不建节点；
3. 链接阶段对这些引用**跳过语言隔离**（前端 TS 调 Rust 后端合法）：
   - 图里已有该 ID 且种类相符 → 直接落边（`INFERRED`；同文件/同 DDL 内可见时为 `EXTRACTED`）；
   - HTTP `calls_endpoint` 的精确 ID 不存在时，链接器从图中真实 HTTP 端点建立按 method 分桶的只读 Segment Trie，逐段匹配静态段、单段参数与尾通配；静态程度最高者胜出，同精度多义直接丢弃。`GET /users/42` 因而可以跨文件连到 `GET /users/{param}`，不同 method、段数不符或多义时均不猜；
   - 图里没有该 ID 且没有唯一 HTTP 段级路由命中 → 按确定性顺序物化占位节点（`file:line` 取**引用发生处**，
     `signature` 为 `unresolved_endpoint`/`implicit_table`），再落边。因此
     `Graph::validate()` 永远没有悬空边，契约漂移与隐式表能被视图精确标出；
   - 同一 ID 被别种节点占用（外部导入的脏数据）或 ID 派生不出展示名 → 丢弃并计入
     `ambiguous`/`missing`，不造节点；
4. 占位是**可被覆盖的**：真正的定义方后写入即覆盖占位，增量重建后占位自然消失。
   HTTP 字面量占位不作为文件事实复用，也不能挡住后来出现的参数路由；没有路由命中时仍保留原占位。
   定义方被删除时，下一轮构建会退回占位（契约漂移重新可见），不会静默留一条假联通边；
5. `verify` 对这些边单独给口径（§14.1.1）：目标是规范节点时身份天然唯一，
   `handled_by` 按普通函数/方法的身份证据核对；位置核对按端点静态路径前缀 / RPC 方法名 /
   MCP 工具名、表按忽略大小写与引号的短名比对，避免 `/api/users/{param}` 与源码里
   `/api/users/${id}` 这类归一化差异被误报。

### 7.5 路由挂载前缀与端点身份

路由注册（`.route("/posts", …)`）与挂载（`.nest("/api", routes::public::router())`）通常在
**不同文件**里，单文件视野只能记下"谁挂在谁下面"。因此：

1. 制品解析器把 `nest`（带前缀）与 `merge`（空前缀，`prefix: Some("")`）都记成 `Mount`，
   连同挂载动作所在的函数（`parent`）；
2. 索引阶段按模块路径约定把 `target` 解析成"文件 + 函数"（基准是挂载文件所在模块目录，
   `crate::`/`self::`/`super::`/首段为 crate 名分别处理；解析不出就**不动**并告警）；
3. 前缀沿 router 树递归合成：`merge` 不增加前缀但继续往下传，`nest` 追加；
   同一 router 被挂多个前缀 → 产出多个端点（这正是 `/api/posts` 与 `/apis/console/posts`
   必须分开的原因）；
4. 重写在**合并之前**逐文件分片做：两个 router 各自注册 `/posts` 时 ID 相同，合并后只剩
   一个节点，身份就再也分不开；合并后再按"剥旧前缀 + 加新前缀"跑一遍，使增量重建与
   挂载改动都能收敛（幂等）；
5. 动态前缀、解析不出的目标、成环 → 保持未加前缀并计入警告，绝不猜路径。

## 8. 索引与增量

### 8.1 文件发现

- 使用 `ignore` 的 `WalkBuilder`：遵守 `.gitignore`/`.git/info/exclude`；
- 跳过隐藏文件、符号链接、`.git`/`.karta`/`target`/`node_modules`/`dist`/`build`/`vendor`；
- 只保留可识别语言且在 `languages` 配置里的文件；另有一类**制品白名单**不受 `languages`
  约束：扩展名 `.sql`/`.proto`/`.prisma`，以及文件名命中 OpenAPI 白名单（见 §6.6）的 `.json`；
- 单文件大小上限（默认 1 MiB）、文件数上限（默认 20,000）；
- 结果按相对路径排序，保证确定性。

### 8.2 清单

工程清单与代码/普通 JSON 制品分通道发现，仅认领 `Cargo.toml`、`package.json`、`go.work/go.mod`、
`pom.xml`、`settings.gradle[.kts]`、`pyproject.toml`、`tsconfig.json` 与 `compile_commands.json`。
`karta-artifacts::StaticManifestProvider` 安全读盘后交给纯函数解析，支持 workspace 成员、依赖作用域、
本地 path/replace 对齐与包入口；不执行 `cargo metadata`、`npm`、`go list`、`mvn` 等构建命令。
索引层只消费模型层的 `ManifestModel` 纯数据，因此 `karta-model` / `karta-index` / `karta-analysis` / `karta-view` 不反向依赖制品 crate 或 `toml` 清单实现；`toml` 仅用于 `karta-artifacts` 的清单解析与 `karta-view` 开启 `fs` 时的 `karta.arch.toml` 读写。
内部包依赖生成 `ManifestDep`，文件层级与入口随图持久化；外部依赖不猜边。

```json
{
  "schema": 1,
  "extractor": "cpp,go,java,javascript,python,rust,typescript,artifact:contracts,artifact:data,artifact:events,manifest:manifests",
  "extractor_version": 13,
  "root": "/abs/path",
  "generated_at_ms": 0,
  "files": {
    "src/lib.rs": {"size": 1234, "mtime_ms": 1795922285082, "mtime_subms_ns": 123456, "hash": "9f2c1b7a43d0e551", "lines": 42, "racy": true}
  },
  "link": {"resolved": 296, "ambiguous": 72, "missing": 307, "pruned_edges": 230},
  "mounts": {
    "crates/app/src/lib.rs": [
      {"prefix": "/api", "target": "routes::public::router", "parent": "app_router", "file": "crates/app/src/lib.rs", "line": 7}
    ]
  },
  "stats": {"files": 19, "parsed": 2, "reused": 17, "removed": 0, "failed": 0},
  "warnings": []
}
```

- 清单与图文件同目录（`manifest.json`）；
- 清单 schema 用独立的 `MANIFEST_SCHEMA_VERSION`（当前 1）：图文件加语义字段时要拒旧图，
  但清单只要新增字段带默认值就仍兼容，不该跟着一起失效；
- `mounts` 按文件记录挂载事实：挂载点可能出自一个**没变**的文件（`lib.rs`），而前缀要作用到
  另一个文件里注册的端点，所以这份事实必须跨增量持久化；
- 变更判定按 `size + mtime_ms + mtime_subms_ns` 短路，元数据变化或竞态窗内条目再比内容戳
  （`hash`，64 位 FNV-1a），避免 `touch`/`git checkout` 造成无谓重解析；
- `racy` 采用 25 ms 保守窗口，覆盖粗时钟与 NTFS 时间戳刷新粒度：旧条目带 `racy`、文件修改时间
  距上次同步不足 25 ms，或完整时间戳不等时，不允许被 `(size,mtime)` 相等短路，必须读内容复核；
  本轮未读盘复核的旧 `racy` 条目继续保留该位。`mtime_subms_ns`/`racy` 都有 serde 默认值，清单 schema 仍为 1；
- `lines` 持久化真实行数且带 `#[serde(default)]`：旧清单缺省为 0，下一次构建只在
  这类旧条目上补读一次源码；行数与 `hash` 都来自同一次一致读，不二次读盘；
- `extractor` 是**语言集 + 制品解析器名 + 清单提供器**（`artifact:<name>` / `manifest:<name>`）的逗号串，
  `extractor_version` 当前为 **13**；解析器集合、注册名、
  root 或图 schema 任一变化都全量重建，不混用旧分片；
- `stats` 是本次构建的增量统计，`status` 工具直接透出。

### 8.3 增量（已实现）

1. 扫描当前文件集；
2. 对比清单：`size`+`mtime` 未变且已有 `lines` → 直接复用（连文件都不读）；
   旧清单缺 `lines` → 补读一次并保留分片；`size` 未变但 `mtime` 变了 → 读内容比
   `hash`，一致则复用；否则重新解析；
3. 复用文件的**节点、`EXTRACTED` 边、未解析引用**从上一次的图文件取回，但 HTTP 字面量占位属于链接派生物，不复用；
   `INFERRED` 边一律丢弃重算（新增同名符号会让旧边变成多义，不能留）；
4. 制品文件的处理与普通源码完全同构：独立制品（`.sql`/`.proto`/`.prisma`/OpenAPI）
   直接产出分片并进 `FileStamp`；普通源码的 `enrich_source` 产物在**同一次解析**里
   合并进该文件分片，因此复用旧分片就等于复用契约/读写边，增量路径不需要为它们写特例；
5. 一致读**稳定**后的解析失败（含 panic）保留旧分片，旧戳标 `racy`，下次构建自动重试；
   一致读确认文件仍在写入时，能解析就使用最后读到的字节并强制 `racy`，不得用更旧分片冒充本次写入；
   半写字节仍解析失败则**丢弃该文件的旧分片并清空内容哈希**，图里如实少这些符号并在下次查询重试，
   不能让一份空分片依靠旧哈希永久顶替真实源码；
6. 合并后重写图与清单；
7. 迁移不满足（语言集/制品解析器集合/解析器版本/root/schema 不一致）→ 静默降级为全量重建。

制品解析器名进清单的副作用是**可见的**：注册表从「只有 `contracts`」变成
`contracts + data`，或改名，都会让上一轮缓存整体失效并全量重建——旧分片里带着上一版
契约边留在图里比多解析一遍危险得多。

未解析引用随图文件一起落盘（`GraphFile.unresolved`），这是增量能保持
`INFERRED` 边不消失的前提；同一轮链接的失败明细写成 `GraphFile.dropped`，供盲区统计使用
（两者不是一回事，见 §5.3）。JS/TS/Go/C++ 的原始模块说明符以 `UnresolvedRef(Imports)` 持久化；
C++ 引号与尖括号 include 都保留原始请求，同时保留引号 include 的相对候选兜底；编译数据库命中后
抑制同一语句的候选边，只留 `ExactCompiler`，未命中时才保留候选。每轮先交
`ManifestProvider::resolve_modules`，再进入符号链接；TS/Go 静态规则
命中标 `StaticNormalized`。Go 工作区根包用目录目标 `./` 表示，索引装配为稳定 `dir:.` 包节点；根包
只覆盖直属根文件，限定调用可与非根包一样落到函数符号。空目标与其它 `.` 路径仍不合法。外部包与
无目标说明符不按符号名猜，也不计为 missing。

验收：`incremental_rebuild_matches_full_rebuild` 断言"改两个文件后的增量结果"
与"同目录全量重建"逐边相等。

### 8.4 并发与取消（已实现）

- 文件解析按 CPU 数并行（`IndexOptions::threads`，`0` = 自动，`1` = 串行）；
  文件列表按 `threads` 等分成块，每块一个 `std::thread::scope` 线程；
- **合并顺序固定为扫描顺序**：线程只产出逐文件结果，合并在主线程按序进行，
  所以线程数不影响节点/边/警告的顺序（有 `parallel_build_matches_serial_build`
  逐边断言）；
- 单文件 panic 在线程内被 `catch_unwind` 隔离，线程本身崩溃只记一条警告；
- 取消：`IndexOptions::cancel` 传 `CancelToken`，在每个文件解析前检查一次；
  一旦置位，构建返回 `KartaError::Cancelled`，**不写任何文件**，调用方保留旧图。
  取消不打断正在跑的解析，代价最多是"当前文件白解析一次"；
- 查询读旧图，重建写新图后原子换指针；重建期间不长时间持写锁。

### 8.5 Sync-on-Read 新鲜度闭环（已实现）

"图是旧的"比"没有图"更危险：它会用确定的口吻给出假否定。实时路径把事件采集、查询同步与磁盘落盘拆开：

1. **事件只记脏集**：`notify` 仍只在 `karta-cli`。OS 回调只把事件投入通道；泵线程再分类到
   `BTreeSet`、64 项热集和原子 `dirty_epoch`，回调本身零 I/O。`Err`、`need_rescan()`、监听初始化
   失败或通道断开都置 `rescan_needed`。原子保存保留重命名目标，工程清单与 ignore 文件置
   `structural_dirty`。Linux 按有效源码目录做非递归注册（嵌套新目录递归补挂、启动空目录也注册），
   Windows/macOS 用递归监听并在用户态套用同一排除口径。Linux cookie 只由泵线程在处理完前置事件后
   推进 `AtomicU64` 并广播 Condvar，多个并发围栏各等自己的序号，既不会抢跑于脏集也不会互相窃取；
2. **查询入口读屏障**：`karta-mcp` 定义 `GraphSynchronizer`，由 CLI 注入会话实现。`auto` 排空事件，
   核验脏集/查询直指路径/热集/工程清单，再按平台执行 stat、目录 mtime 或同步 cookie 围栏；
   `strict` 与溢出/监听不可用走全量发现和 stat 对账；`snapshot` 是显式跳过同步的旧快照逃生口。
   `changed_files` 允许 Agent 把刚写的路径直接并入脏集，并对这批显式写入强制内容哈希复核，
   即使 `(size,mtime)` 被保留也不能短路复用；普通 `file/scope` 关注路径只做 L0 核验，不白白触发构建。
   MCP 边界区分严格路径键与模糊符号/端点键：`/api/...` HTTP 路由查询不会被当成绝对文件路径拒绝，
   显式 `file:` 仍走严格规范化。查询链不再存在固定 3 秒脏检盲窗；
3. **单飞与可取消预热**：同代同步由 Mutex/Condvar 合流，等待者复用同一代结果；静默 250 ms 的后台预热
   若已过时会被 `CancelToken` 取消。`FlightGuard` 的 `Drop` 保证即使构建 panic 也清 running 并广播，
   不会把后续所有查询永久挂死。所有发布经同一发布锁串行，并带会话源版本守卫，晚到的旧图不能覆盖
   新图或回滚 state/围栏/落盘；共变 `git log` 在 backend 锁外采集，再短锁应用。单飞明确区分
   Completed/Coalesced/Preempted/Skipped，只有真正被新写入取消才消耗追赶预算；发布前按
   structural/rescan、parsed/removed 与完整清单影响字段判断是否有实质重建，图数据变了绝不做
   “只 adopt 围栏”的空发布；
4. **纯内存增量会话**：`IncrementalSession` 复用每文件 AST/制品分片与旧共变快照，热路径不重读
   `graph.json`/`manifest.json`、不重跑 `git log`。满足「无结构变化、无增删、脏文件 <5%、
   mount/规范中间节点/imports 签名不变」时，符号桶局部重链只处理脏文件与受影响名字（含完整节点 ID）
   的引用方；生产 `StaticManifestProvider` 也走同一局部路径。函数体编辑符号签名不变走 early cutoff。
   继承边只能恢复规范占位节点，绝不从旧图复活已删除源码符号；任一守卫不满足即回退内存全链；
5. **不可变单快照**：图、清单、dropped、stale 与同步摘要一次以 `Arc<ServiceSnapshot>` 发布。
   工具调用在屏障后只取一次快照，整个响应使用同一 `generation`；同步器绑定服务时对齐初始代次，
   干净查询的解析/删除计数归零，不会继承上一轮发布摘要。同步摘要按请求返回，不写全局快照。
   若同步期间后台又发布了新代，响应改用该快照自己的权威摘要，绝不把旧代耗时改个 generation 冒充新代。
   失败保留旧代，但 `freshness` 必须标 `stale`/`degraded_reason`。`refresh` 有同步器时执行
   `force_refresh`，纯静态嵌入才磁盘 reload，且 static `strict` 不受节流；
6. **异步合并落盘**：`DiskCheckpointer` 单槽保存最新代，静默 1.5 s、最长 10 s 后原子写图与清单；
   写失败保留该代等待重试，stdio EOF 后同步 `flush` 并对旧线程 join。Viz Bridge 在 API 入口用
   「manifest_before → graph → manifest_after → graph_after」成对窗口和解析后复核热重载自己的不可变
   单快照；启动装载也走同一 seqlock，无法合窗时标未提交并在下一次请求纠正，损坏/半提交不覆盖旧代。

普通源码读取使用读前/读后元数据核验，Windows 短锁与活跃写入最多三次 `5/15/35 ms` 退避。
最终仍在写入时使用最后一次字节做容错解析并保留 `racy`，而不是退回更旧的 `reuse_failed` 分片；
半写/解析失败路径会作为 `SessionSync.failed_paths`/`unstable_paths` 返回，CLI 延迟到下一次查询重试，
当次响应标 `stale`，既静默丢失更新也不当场空转追赶。`Graph::seal()` 在链接完成后释放永久去重集，
后续变更再惰性重建。

### 8.6 语言覆盖度（已实现）

`IndexManifest::coverage` 按语言记 `files`/`extracted`。两者不等说明这个语言的解析器
还没接入,`status` 直接给出,`warnings` 里也有一条。这样"没抽到"和"代码里没有"
在输出上就是两件事。

**没有解析器的语言也进图**:只产文件节点,按扩展名标 `php`/`csharp`/`ruby`/`shell`…。
否则 mediawiki 这类仓库在 `coverage` 里连"有 3188 个 PHP 文件"都看不到,
`find_symbol` 的空结果会被当成"代码里没有"(实测就是这么发现的)。

**制品文件同样计入覆盖度**:有 `code_tag` 的按语言标签(`.sql` → `sql`、`.proto` → `protobuf`),
没有的按制品种类(`prisma`/`openapi`)。被提取器认领并成功解析即算 `extracted`,
所以「`.sql` 有 42 个文件但 0 个 extracted」会直接暴露解析器的退化。

结果被 `limit` 截断时(CLI 与 MCP)显式说明,避免"只有 30 个调用点"这种假结论。

### 8.6.1 误连防治（dogfooding 后加的硬规则）

真实仓库上抓到的四类误连，都改成了"宁可丢边"：

| 现象 | 根因 | 规则 |
| --- | --- | --- |
| `Cell::new()` 连到同文件唯一的 `App::new` | 限定路径退化成"当前作用域 + 名字" | 限定段至少保留一段；`crate`/`self`/`super`/`Self` 才允许退到根 |
| `futures::stream::unfold` 连到本仓 `TextFinder::unfold` | 尾段对不上时按名字猜 | 尾段对不上：单段直接丢，多段只认导入关系 |
| `fmt.Errorf` / `w.Header().Set` 连到本仓同名函数 | 把外部包/调用结果当限定名 | 只有裸标识符才算包/类型限定；单段限定名对不上就丢 |
| Go 的 `time.Duration` 连到 TS 的 `Duration` | 唯一名跨语言 | 链接与审计都按语言隔离 |

另外两条：参数/字段的**名字**不是类型引用（`func(options *Options)` 里的 `options`
曾被当成类型引用，连到 `dir:modules/options` 包节点）；审计的"唯一名"计数同样要按
语言分桶，否则合法边会被判成"无法解释"。

### 8.6.3 影响面的两层口径

`impact` 返回两样东西,口径不同:

- `sites`:明细,受 `limit` 限制(默认 50),超了置 `truncated` 并提示;
- `files`:受影响文件聚合,**不受 `limit` 影响**(只受 `max_visited` 防爆上限)。

为什么分开:核心类型有上千条入边,如果按截断后的明细聚合,用户看到的"影响 24 个
文件"与真实的 467 个差一个数量级。改动前 bevy 的 `Entity` 就是这么被低估的。

### 8.6.2 文件发现与排除（可配置 + 可追溯）

扫描阶段有三层过滤,加一层"看证据"的门控:

| 层 | 规则 | 能否关 |
| --- | --- | --- |
| 隐藏项 | `.` 开头的文件/目录(被 git 跟踪的会救回来) | 否 |
| 目录名 | `.git` `.karta` `.venv` `target` `node_modules` `dist` `build` `vendor`(任意层级) | 否(但可 `--include` 覆盖) |
| 忽略文件 | `.gitignore`(仅在 git 仓库内生效) | `--no-gitignore` |
| 排除模式 | `--exclude <PATTERN>` 与 `<root>/.kartaignore`(gitignore 语法) | 清空即可 |
| 证据门控 | `build`/`dist`/`vendor` 三个名字先看证据再决定 | 否 |

**证据门控**解决的问题:源码目录恰好叫 `build` 会被整棵剪掉,而 `status` 上看不出
任何异常(索引"成功"、覆盖度 100%)。规则:

1. 目录里有产物/依赖副本标记(`CMakeCache.txt`、`CMakeFiles`、`build.ninja`、
   `.ninja_log`、`modules.txt`、`autoload.php`)→ 剪;
2. 目录里有被 `git ls-files --cached` 跟踪的文件 → **保留**;
3. 其余(git 不可用、或里面没有跟踪文件)→ 剪,与旧行为一致。

`target`/`node_modules` 不参与门控:它们几乎不可能是源码。git 不可用时门控退回
"按名字剪",探不到证据不改变语义。

优先级从高到低:**`--include` > 用户排除(`--exclude`/`.kartaignore`)> 证据门控
> 目录名默认表**。用户显式排除的目录不再走门控——否则 `--exclude dist/` 会被
"dist 里有 git 跟踪的文件"救回来,这是意图被启发式覆盖。

**tracked 豁免**(与门控共用同一次 `git ls-files`):遍历阶段被**忽略规则**——
隐藏项(`.github/` 这类点目录)或 `.gitignore`——跳过的文件根本不会被产出,所以
遍历结束后按 tracked 列表补一遍:只补真正是代码、尺寸合格、且没被用户显式排除、
也没落在被剪目录下的那些。命中数量记在 `status.restored_files`,并产生一条 warning。

覆盖的是**两条**忽略来源,不只是 `.gitignore`:实测 bevy 0.20 的仓库版比 tarball 版
多出 5 个文件,全部是 `.github/` 下被 git 跟踪的脚本/测试;
易错场景还有 `.gitignore` 里写了 `src/gen/` 却用 `git add -f` 提交了生成代码。

**被跳过的东西一律报告**(这是本节的重点):

| 输出项 | 含义 |
| --- | --- |
| `status.pruned_dirs` | 按规则整目录剪掉的目录(排序,`/` 结尾) |
| `status.kept_dirs` | 按证据保留下来的目录 |
| `status.excluded_files` | 被排除模式忽略的单个文件数 |

`karta index` 也会打印"跳过目录: …"和一条 `warning`。这样"索引是全的"这个
假设可以被核对,而不是靠相信。

**配置一致性**:`mcp --auto-index` 与 `--watch` 在 MCP 进程里自己跑索引,必须与
CLI 用同一份排除配置,否则 CLI 建好的图会被 MCP 重建出不同的内容。实现上由
`ScanOptions` 一处转成 `IndexOptions`,两条路径共用。

`status.files` 只数**文件节点**。包级语言(Java/Go)的 `dir:pkg` 节点 `file` 字段
是目录路径,按 distinct file 值统计会把目录算成文件(gitea 实测会多报 371 个)。

实测（602 个 Rust 文件、约 9k 节点 / 15.6k 边，debug 构建，取 3 次中位数）：
串行 1.18 s，自动线程数 0.50 s（≈2.4×），两种线程数产出完全相同的图。

### 8.5.1 落盘

- 同目录临时文件采用 `.<文件名>.<pid>.<seq>.tmp`，序号来自进程内 `AtomicU64`，不同线程/进程不共用临时名；
- 写完后 rename 替换；Windows 短锁与替换冲突按有界退避重试，失败清理本轮临时文件；
- 目录不存在时自动创建；
- 索引损坏 → 全量重建；不静默降级。

### 8.6 多 workspace

- v0.1：一个 server 进程服务一份图（`--graph` 绑定）；
- P2：server 按 canonical root 分桶缓存，请求带 `root`；root 由宿主注入，
  客户端不能借 `root` 越界读别的仓库；
- CLI 天然单 workspace；web 宿主需要多 root 时复用同一服务。

## 9. 查询

### 9.1 `find_symbol`

评分（从高到低）：

1. label 精确匹配；
2. ID 精确匹配；
3. label 前缀；
4. label 子串；
5. 多词全部命中（label 或 file）；
6. ID/文件路径包含；
7. 签名包含。

同分按 `kind` 优先级、文件、行、label、ID 排序；默认 20 条，上限 100。

### 9.2 `symbol_context` 的 callers / callees 操作

- 只走 `calls` 边；
- BFS，默认深度 1，上限 4；默认 30 条，上限 200；
- 每个结果带：
  - `node_file:node_line`：另一端（调用者/被调用者）的定义位置；
  - `call_file:call_line`：调用发生的位置；
  - `depth`、`relation`、`confidence`。
- 去重键 `(节点 ID, call_file, call_line, relation)`；并行边不重复计数。

### 9.3 `trace_path` / 符号上下文

- `trace_paths` 使用迭代 BFS 枚举简单路径，最短路径优先；`limit` 限制路径数，
  `max_visited` 限制路径状态数，逐路径排除重复节点以处理环；
- 路径子图包含排序后的 `paths/nodes/edges`，每条边保留 `confidence` 与 `file:line`；
  不可达返回空路径和 `reachable=false`，不作为错误；
- `symbol_context` 分别按 `hops_in/hops_out` 做双向预算化 BFS，输出三栏 `ContextNode`；
  节点带父作用域、定义文件、出入度，父作用域由节点 ID 与 `contains` 归属边共同恢复；
- MCP `trace_path` 的两端都先经 `resolve_target`，多义时透传候选，不猜测。

### 9.4 `impact`

- 反向 BFS，默认关系集：
  `calls/imports/references/has_field/implements/inherits/uses`，加上 5 条跨边界关系
  `calls_endpoint/handled_by/reads_table/writes_table/foreign_key`；
  `contains` 只用于把「目标本身是文件」映射到文件内符号作为起点；
- 默认深度 2，上限 4；默认 50 条，上限 500；
- 输出 `files`（按命中数排序）与 `sites`（具体节点）；
- 预算截断时 `truncated=true`，提示缩小范围。
- 跨端穿透已验证：改后端接口 → 沿 `handled_by` 反查到端点 → 再沿 `calls_endpoint`
  反查到前端调用处；改表结构 → 反查到所有读/写方与子表（`foreign_key` 方向是子→父，
  所以「改父表」会命中引用它的子表）。

### 9.5 `architecture(operation=map)`

- 分组键：`crates/<name>`、`src`、其他顶层目录、根文件 → `.`；
- 每组统计文件数、符号数；列度数最高的 1–3 个符号；
- `budget` 近似 token：200–8000；分组上限 4–40；
- 输出是紧凑文本，不是 JSON；末尾提示用 `find_symbol` 精确定位。

### 9.6 `architecture(operation=cycles)`

- CLI `cycles`、MCP `architecture(operation=cycles)` 与架构视图 `file_cycles` 共用 `karta-view` 的 `dependency_cycles`，不在入口层各自实现 SCC；
- 与架构视图共用 `dependency_scan` 和 `FilterOptions`，但代码环只统计编译期通道 `calls/imports/references/has_field/implements/inherits/uses`（以及开启时的纯类型边）；HTTP/RPC、事件、共享表、清单依赖仍保留为架构边并参与展示与耦合度，但不把文件标成代码模块环；默认隐藏测试；
- 纯 `mod x;` 声明不构成依赖方向；文件内部依赖不是文件级环；
- 保持架构视图原有全部边、表节点 `file` 归属规则与耦合度不变；环判定、SCC 归因与 MFAS 使用同一代码通道子图，因此 SQL 耦合边继续可见，但不会把写表与 import 混成一个代码模块环；
- 用 SCC 求文件强连通分量，分量内文件字典序；组按文件数降序、文件列表字典序排序；CLI/MCP 默认最多 20 组、上限 200；
- `karta import-cycles` 是显式的 import-only 诊断，不等价于 `karta cycles`。

### 9.7 预算与确定性

- 所有遍历有 `depth/limit/max_visited`；
- 所有输出排序稳定；
- 不返回整张图；不做无界字符串拼接。

### 9.8 视图投影（`karta-view`）

- 视图层位于 `karta-view`，按 `arch` / `boundaries` / `domain` / `flow` / `governance` 五个二级子域与 `export` 导出子域组织（共享叶子原语在 `domain/shared`）；它是同步纯数据投影，不依赖 HTTP、MCP、异步运行时或图形库；主要视图包括
  `architecture_view`、`business_flow_view`、`domain_model_view`、`butterfly_view`、`trace_paths`、
  `dsm_view`、`treemap_view`、`contracts_view`、`data_model_view`、`domain_governance_view`、
  `events_view` 与规则内核 `evaluate_reflexion`/`reflexion_view`。
  旧 `entry_flow_view` 只保留为摘要/导出内部投影，不再是 Bridge、MCP、WASM 或前端的平行协议；
- 架构图先展开 Java/Go `dir:` 包导入，再以共享 SCC 缩点拓扑计算循环边、拓扑层和
  DAG 传递冗余；与图中其它节点完全没有依赖的分组才进 `isolated_groups`
  （只跟自己内部有依赖的单根目录仍留在主图——否则单 crate 仓库首屏会整块空白，
  逐级展开也无从谈起）。「有没有依赖」按完整依赖图判定，作用域投影滤掉的跨作用域边
  与文件内部符号互调都算数：只含一个源文件的子目录不会因为同文件调用不成文件对、
  跨 crate 边又落在作用域外，就被整块收进 `isolated_groups`。顶层 `src/` 只作源码根，
  投影时省略该层但保留 `tests/` 与各子域目录等真实目录；纯 `mod` 父入口声明边不参与文件级
  SCC，若同时存在真实调用/引用仍如实标环；
- **统一逐级一层展开**（没有全量展开模式）：`expanded_containers` 只对命中的分组/目录
  生效，每个容器只产出直属文件与一级子目录，节点上的必填 `direct_child_count`
  （直接子目录数 + 直属文件数）让前端在折叠态就能算出"再展开一层"的代价；
  每个容器与每个可见目录都准确回填，前端据此做预算护栏而不是靠猜；
- **逻辑路径与真实目录前缀分开回传**：`ArchNode::path` 是投影后的逻辑路径（顶层分组省略
  `src/` 源码根，`expanded_containers` 与 URL 认它），`ArchNode::scope_path` 是磁盘上的
  真实目录（`scope` 认它）。把两者混用会让「进入此目录」在带 `src/` 的仓库里得到空视图；
- **目录作用域 `ArchOptions::scope`**：把任意目录（如 `src` 或 `src/api`）设为投影根，
  该目录的一级子目录成为顶层分组、直属文件直接成为顶层文件节点，作用域外的分组与边
  整体消失；归一化后的前缀回显在 `ArchitectureView::scope`，供面包屑与 URL 往返；
- `tree_mode=physical|logical_domain` 选择物理包树或与图 2 共用五信号归属的逻辑域树；Arch 节点带
  `unit_kind` 与 Martin `instability`。聚合边保留 `unique_file_pairs/raw_ref_count`、
  源/目标文件覆盖率、六通道计数、最高来源精度、`evidence_ids` 与 MFAS 标记；
  `inline_samples=false` 时不内联样本。`contributing_view` 返回唯一的
  `Package → FilePair → CallSite` 证据树，支持 `pkg/group/dir/file` 端点、scope、tree_mode
  与 EdgeId 过滤，每个调用点都保留原始 `src/dst/relation/confidence/file:line/scope/provenance`；
- `ArchitectureView` 输出 Lakos `CCD/ACD/NCCD`、双层 SCC 归因（`ContainerTangle` 与
  `TrueFileCycle`）和确定性 Demetrescu–Finocchi MFAS 极小拆环边集；文件级双 CSR 的正反邻接
  共用同一套原子文件对，下钻不重跑另一套猜测逻辑；
- 跨容器边默认收敛到折叠分组边界，只有同组内部、两组均展开或显式设置
  `expand_cross_edges` 时才落到文件端点，避免展开核心分组后外部边炸成蛛网；
- **跨边界关系默认参与架构投影**（`calls_endpoint`/`handled_by`/`reads_table`/`writes_table`/
  `foreign_key`）：`web → karta-viz-server` 的 16 条 HTTP 调用、业务目录经共享表产生的
  耦合都是真实架构依赖，默认关掉会让「分层架构」与「接口契约/数据模型」对同一仓库给出
  互相矛盾的结论（`web` 无跨组连边 vs 16 条已联通 HTTP 边）。这类边统一画成虚线，
  标签带 `HTTP ×N` / `表 ×N` 前缀，语义色来自契约/数据色板；顶层 `isolated_groups` 的提示
  也明确写出"源码直连与 HTTP/表跨边界关系都算在内"；
- **BusinessFlow 是唯一业务流程协议**：入口按 HTTP → RPC → MCP → Event → Handler → main → public API
  排序；HTTP 入口可串联 TS `CallsEndpoint`、端点与后端 `HandledBy`。索引期只持久化 `FlowFileFacts`、
  七槽位 `RequestPipelineIr` 和 Tarjan SCC 不动点生成的紧凑 `EffectSummaryTable`，不在全仓生成 CFG；
  查询期由 CLI 注入的 `CfgExtractorRegistry` 对可达函数按需降级，按 `(file_hash, fn_id)` 进入 LRU。
  摘要表以 `resource_scopes` 平行保存 `StateScope`，跨过程传播不丢 `Param` / `SelfField` 等证据；
  同文件调用边与跨文件未解析引用都记录条件模态，链接后按完整 ID 优先、目标短名回退匹配，
  条件分支中的 callee `Must` 向 caller 传播时降级为 `May`；
  `SelfField` 只在同一接收者类型内保持，跨接收者上下文降级为 `Unknown`，避免把局部 builder 当成共享状态。
  ICFG 继续消费完整写集；契约 `GET 写` 只报告数据库/缓存/事件/外部写及 `GlobalStatic` / `Session` /
  同接收者 `SelfField`，不把 `Param` / `ReqContext` / `Unknown` 的局部状态变更冒充跨请求写。
  前置管道超出节点预算时接入明确的 summarized boundary（极小规模下保留原边并标 `truncated`），
  不得先删除 `entry → handler` 再留下孤立入口和空 Outcome。
  Native 源码读取同时执行路径规范化、root 包含检查、符号链接逃逸拒绝与文件大小上限；
- `BusinessFlowView` 同时携带 `pipeline`、`icfg_nodes/edges`、`sequence_events`、`decision_tree`、
  `side_effect_slice` 与 `outcomes`。`analysis_mode` 明确区分 `full_icfg`、`cached_snapshot` 和
  `degraded_summary_only`；快照缺失或 WASM 无解析器时仍返回管道与摘要，绝不伪装成完整 CFG。
  Outcome 使用 CHK 后支配树/Ferrante CDG、矛盾剪枝和 DNF 化简；每条终态路径独立重放事务栈，
  区分正常提交、早退回滚、非 Outbox 事件/缓存等不可逆写入及一致性风险，避免共享节点串状态；
- DomainModel 只取 Struct/Enum/Trait/TypeAlias，容器按顶层分组或文件组织，类型卡片带方法采样和角色
  启发式（不写回图）。字段聚合与签名引用严格分离；完全没有 `has_field` 的旧图才启用带标记的
  `references` 降级。全仓中心度 TopN 先给各组代表名额，作用域模式先保核心再保直接外部邻居；
- 蝴蝶流无焦点只给 `architecture(operation=map)` Top 10 推荐；有焦点时输出三栏富节点与侧别无损的
  `ButterflyEdge`（原证据字段 + `src_side/dst_side`）。`limit/max_visited` 保持两侧总预算，
  双侧各有独立配额，候选按 `EXTRACTED`、全图度数和稳定证据排序，高扇入不再饿死下游；
  前端与三种 DSL 导出都用 `(side,id)` 定位卡片。Type/Trait 镜头包含 `TypeAlias`，非类型焦点显示明确空态；
  DSM 支持 `component_partition`（Lattix）、`aeap_banding`、`alap_banding`
  三种排序，以及 Direct/Indirect 传递闭包。SCC 环块、行/格标红、上三角代码层违例与 MFAS
  统一只按编译期代码通道判定，与分层架构及 CLI/MCP `cycles` 同源；SQL/HTTP/事件边仍保留为
  矩阵格并参与方向与传递闭包，但不冒充代码环。单元格带方向、MFAS、文件对数、来源精度和
  `evidence_ids`，不再内联证据样本；
- Treemap 支持 `physical_distribution`（物理目录嵌套、领域着色）与
  `logical_domain_hotspot`（业务域/Dock 嵌套）双视角，文件叶子带 LOC、符号数、跨组耦合、
  未解析数、孤立符号、领域置信度/熵/角色与 Git 修订热点；两模式文件与 LOC 守恒；
  Audit Lens 输出完整覆盖率、未解析清单、可点击孤立符号与边审计；
  Blast Radius 复用 `impact_many` 输出 d=0/1/2/3 节点和受影响文件；
- **Contracts**（视图 8）只消费 `calls_endpoint`/`handled_by`：
  - 协议（`http`/`rpc`/`mcp`）从规范 ID 精确派生，派生不出的端点保守跳过；
  - 健康态只看真实边：有调用方且有处理方 = `connected`；只有调用方 = `dangling_client`
    （含链接阶段物化的 `unresolved_endpoint` 占位）；没有任何站内调用方 = `orphan_server`
    （端点定义与处理方仍然保留）。既无调用方、也不是定义的占位节点没有可核实事实，直接跳过；
  - 输出 `summary`（`total_endpoints`/`connected_count`/`dangling_client_count`/
    `orphan_server_count`）、`client_groups`/`server_groups`（按 `group_of(file)` 聚合的模块容器）、
    `endpoints` 卡片（`protocol`/`method`/`path`/`label`/`health`/`signature`/`caller_count`/
    `handler_count`/`file`/`line`）、`parties`（只含真正落在输出边上的去重调用方/处理方）、
    带 `file:line` 的 `edges`、`truncated` 与 `total_count`；
  - 过滤顺序固定为 protocols → health → path_prefix → scope → 排序 → 限量；排序键是
    协议 → 路径 → ID，所以截断时先丢哪一条完全可复现。`summary`/`total_count` 是
    **过滤后、限量前**口径，健康汇总与可见端点集合永远自洽；
  - `scope` 除调用方/处理方外也匹配**真实定义**所在文件，否则「只在服务端定义、站内没人调用」
    的接口会在模块作用域里被过滤器吃掉——而那正是 `orphan_server` 要展示的东西；
- **DataModel**（视图 9）只消费 `reads_table`/`writes_table`/`foreign_key`：
  - 所有权状态按优先级从严到宽命中：`implicit_only`（占位表，代码有读写但仓库无 DDL/ORM）>
    `shared_write`（≥2 个顶层业务分组写入）> `single_owner`（恰好 1 个）> `read_only`
    （没有任何写入方，含「只被读」与「只有 DDL、业务还没用上」，用 `read_count` 区分）；
  - **隐式表同时被多域共写时两条风险都保留**：状态取更高优先的 `implicit_only`，
    `is_shared_write` 仍为真、`writer_groups` 仍列全部分组，`summary` 的
    `shared_write_count`/`implicit_count` 各自计数，UI 可以同时挂两个徽章；
  - 两种模式：`ownership` 输出模块容器（含读写方 `parties`）+ 表卡片 + `reads_table`/
    `writes_table`/表间 `foreign_key` 边；`erd` 只输出焦点表 1–2 跳外键切片（邻域扩展按无向，
    输出边**不反向**，方向永远是子→父），`parties` 恒为空；
  - 表卡片的 `columns_summary` 来自定义的 `signature`（前 8 列），隐式表没有列摘要；
    `foreign_key_out_count`/`foreign_key_in_count` 把「子表引用了几张父表」与「被几张表引用」分开；
  - 排序是风险优先（共写 → 隐式 → 单域 → 只读 → 只有定义），同风险按中心度**降序**、ID 升序；
    ERD 切片按跳数升序、ID 升序。`truncated` 只在预算真的截掉东西时为真（ERD 里
    `tables.len() < total_count` 是正常现象）；焦点表缺失返回空投影 + `hints`，
    绝不静默换成「随便一张表」；
  - 空态与「被筛掉」是两件事：没有任何表时给能力边界说明（支持 `.sql`/Diesel/Prisma/SQLAlchemy/
    嵌入式 SQL），有表但被过滤排除时给「已生效筛选」明细；两者都不渲染空画布假装成功；
- **文件级领域治理**（`domain_engine` / `domain_governance_view` / `domain_alignment_view`）：
  - 统一管线为 P0 规则/pin → 表写入、HTTP/RPC/MCP、事件发布锚点 → 三通道 Top-4 阻尼 PPR →
    ACDC 孤儿接纳与确定性 Leiden CPM → SharedKernel/SharedContract/Infra 护栏 → 测试继承 →
    Entrypoint/ExportedApi/DataAccess/Internal 角色与泄露检测 → 审计和治理投影；
  - 旧版独立依赖聚类引擎（`cluster_view` / γ 手调 / 错位候选）已删除；零配置发现、归属建议与
    `arch init` 草案统一由本引擎和 MDL 提供，工作台也不再保留第二套分域结果；
  - 结构通道使用生产作用域过滤、SArF Dedication、关系/精度权重和共享读表降权；ZBR 词法
    采用多语切词、技术停用词、TF-IDF、倒排 Top-8；Git 共变经机器人/锁文件/生成物/大提交/
    时间窗口去噪后限每文件 Top-12。词法与共变只影响归属，**绝不物化为架构依赖边**；
  - SharedKernel/SharedContract/Infra 自动剥离照常判定所有实现文件和门面。**同包纯入口门面**
    由 `FacadeIndex` 单独识别：标准入口名（`lib.rs`/`mod.rs`/`index.ts(x)`/`index.js(x)`/
    `__init__.py` 等）、没有独立符号定义（允许 `Module` 声明）、且生产/类型作用域的
    `imports`/`references` 只转发到同一物理包内的文件；`manifest_dep` 是 crate 依赖声明，
    不算模块转发。护栏照常给门面初判，随后仅对符合资格的纯门面做归属对齐：转发目标全部
    属于同一业务域则随该域（`market/src/lib.rs` 仍归 market），全部属于同一 Dock 则同坞
    （`fin-types/src/lib.rs` 与源文件同归共享值对象）。目标跨域、没有可解析转发目标、
    自制 `helper.rs` 等非标准入口、或门面被锁定/锚定时均保持护栏原判，不额外豁免；
  - 物理-逻辑 Alluvial 把红线语义拆成互斥的三类，后两类不进入错放率分子：
    1. **同包纯门面**：`DomainFile.is_pure_facade` 为真，绑定所属物理包，正常蓝/随 Dock 展示；
    2. **共享内核热点**：非门面、归属 `shared_kernel`，且跨物理包的外部入边来自至少三个
       不同业务域；连向 `shared_kernel` 用中性灰，单独汇总为 `shared_hotspot_file_count`
       （“共享 N 文件”）；
    3. **真错放**：非门面、归属某个业务域 L（不是 Dock），L 不是该物理包主域（同名业务域
       优先，否则包内文件数多数）；与同包文件的入/出耦合权重不足全部业务耦合的一半，且
       与跨包业务域的入/出耦合 ≥70% 集中在 L；共享底座/契约/基础设施耦合不参与该分母。
       只有这类文件令 `is_misplaced=true` 并计入 `misplaced_file_count`。
    Ribbon 还透出 `facade_file_count`，样本按真错放 → 共享热点 → 同包门面 → 正常排序；
    视图顶层给出两类总数字段以兼容缺省 0。下钻只改变展示作用域，类别始终按完整治理数据与
    文件所属物理包计算，不因分组聚合把热点或门面洗成错放，也不因目录纯度掩盖真错放；
  - `CochangeSnapshot` 是 `Graph`/`GraphFile` 的可选纯数据挂载，Schema 仍为 3；库默认不启动
    Git，`karta index` 默认采集并可用 `--no-git`/`--git-days` 控制，无快照时按行重配权重；
  - 每文件保留五信号贡献、置信度/margin/熵、主/次角色和精确 `file:line` 泄露证据；域级输出
    异味与 Martin 不稳定性。V-measure、homogeneity/completeness、Eaddy DoS/DoF 和目录纯度
    与 Alluvial 共用同一列联表；
  - `crates/karta-view/tests/domain_eval.rs` 以纯 Rust MoJoFM（含/剔除 Dock）、c2c@33/50/66、
    ARI 和 false-strip rate 执行 L0–L6 回归；技术分层 L2 的 MoJoFM/ARI 必须 ≥0.85，高扇入
    核心业务实体误剥离率必须为 0；
  - MDL 仅对完整分配表折叠 ≥85% 主导目录，少量人工改派只生成精确 pin；`arch_init_draft`
    直接消费新引擎与 MDL，不再使用旧公共目录启发式；
  - WASM Worker 缓存同一图上的三通道亲和、锚点、文件级边与 PPR 状态；正常 pin 改派先以
    ACL 残差推送更新至多三跳邻域，再用同一投影实现刷新归属/角色/审计。解锁改派、过滤参数或
    非 pin 结构变化会明确失效并回退全量，避免“增量近似”与全量口径分叉；
- **规则求值与逻辑反射**（`evaluate_reflexion` / `reflexion_view`）：
  - 无损求值层 `evaluate_reflexion(graph, spec, filters)` 产出完整模块、全量跨模块边、缺失规则、
    未归档文件、摘要与提醒；作用域、`violations_only` 与预算只属于展示投影 `into_view()`。
    规则状态查询 `edge_states()` 让主画布不受 200 条展示预算影响；CLI 门禁、基线、SARIF 与
    成环判定消费全量边，列表截断前按 `Divergent` 优先再按 `(src, dst)` 排序；
  - 领域引擎把 `include_tests`/`exact_only` 透传为同一套 `FilterOptions`，Web 反射摘要与同口径
    CLI 校验逐字段一致；过滤只影响规则求值的输入，不改变五信号自动归类管线；
  - `ArchSpec` 仅支持 **Schema v2**：`[domains.<id>]`、`include_globs`/`exclude_globs`、
    `pinned_files`、`exported_api_globs`、业务锚点、`allowed_dependencies` 与 `[[forbid]]`；
    v1 `[[modules]]`/`[[allow]]` 直接拒绝，不做隐藏兼容层。开放域允许任意域依赖，
    `target::api` 同时校验关系与目标文件公开门面；
  - TOML 读取与 `toml_edit` 0.22 无损局部编辑只在 core `fs` 特性/宿主 crate
    （MIT/Apache-2.0）；SHA-256 是标准库纯 Rust 实现，WASM 依赖树没有 TOML、Git 或系统时钟；
  - WASM 使用 `VizEngine::domains(spec_json, options_json)`（内嵌规则反射）、`arch_draft(options_json)`
    及领域/Alluvial/Treemap 接口，`ArchSpec` 由宿主或 `web/src/api/archSpec.ts` 的零依赖 v2
    解析器提供。离线草案只返回 `{content,modules,format:"toml"}`，不写盘；离线补丁只产
    纯数据与 Unified Diff，不假装写盘；Bridge 写回必须显式 `--allow-write` 和匹配 `If-Match`；
- **离线源码查看**（`web/src/api/remoteSource.ts`）：`?mode=wasm&src=<URL 模板>` 让 WASM 端
  直接从源站读文件，不需要 Bridge。模板含 `{path}`，例如
  `https://raw.githubusercontent.com/<owner>/<repo>/refs/heads/main/{path}`；查看器不认识
  托管商，只做占位符替换，GitLab/自建镜像同理。约束与实现：
  - 源站必须允许 CORS（`raw.githubusercontent.com` 发 `Access-Control-Allow-Origin: *`）；
    私有仓不做（要 token 就违背零安装），未提交/已移动/超限文件一律降级为 `available: false`；
  - **整份读取**：`total_lines` 是「向上/向下加载」与「查看完整文件」的判断依据，必须真实，
    因此不做流式掐断；超过 2 MB 的文件直接放弃内联，不做「只给窗口但给真实总行数」的半状态
    （那等于每翻一次窗口重下一遍）；
  - 当前文件全文留一个槽，翻上下文是纯字符串切片、零网络；另有 32 条窗口切片 LRU；
    失败结果不进缓存，允许重试；单次窗口与 Bridge 同为 2,000 行；
  - `capabilities.source` 从类级常量改为**实例派生**（配置了模板才为 `true`），
    `vscode://` 链接只在 Bridge 模式出现（WASM 下 `root` 是产图者机器路径，对访客是死链）。

  - 无依赖段级 glob：`**` 跨零或多级目录、`*` 段内任意串、`?` 单字符；全局 pin 优先，
    其后按 `[domains.<id>]` 声明顺序仲裁（先 exclude 再 include）；
  - 跨域依赖按（禁止规则 → 文件级授权/`::api` → allowlist）归入 `Convergent` / `Divergent`，
    授权但图里没有边 = `Absent`，不属于任何域的文件 = `Unmapped`；每条 `Divergent` 带原因与
    最多 10 条真实调用处；
  - `arch_init_draft` 由五信号完整归属经 MDL 压缩生成可提交 v2 草案，`allowed_dependencies`
    来自真实跨域边，同一张图两次生成逐字节一致；
  - 本仓自举 `karta.arch.toml` 守护 `AGENTS.md` §3 的 crate 依赖方向：
    `karta arch check` 当前 0 违规、0 未归档；加一条 `[[forbid]] cli → core` 立即返回
    非 0 并给出 `crates/karta-cli/src/main.rs:24` 的导入证据；
  - 写入期三件护栏原语（全部纯计算、零新依赖，`wasm32` 同样可用）：
    `check_proposed_dependency` 给**动笔前**的拟议依赖判决（`[[forbid]]` 优先、allowlist 判定、
    模块级成环 BFS、最多 3 个合法中转模块）；`ArchBaseline` 提供 `shrink-only` 棘轮
    （额度只降不升、绝不吸收新违规、清偿即删条目）与过期白名单预警；`reflexion_to_sarif`
    输出 OASIS SARIF 2.1.0，并用不含行号的 FNV-1a 指纹抗行号漂移；
  - CLI 侧把它们串成闭环：`arch check --changed`（`git diff` + 未跟踪文件 → 波及模块）、
    `--baseline/--update-baseline`（老仓第一天冻结存量债务）、`--format sarif`（先写完
    报告再返回非零，CI 才拿得到）、`--hook-exit`（退出码 `2` 对齐编码代理 Hook）、
    `--include-tests`/`--extracted-only`（与 Web 同一过滤口径，缺省仍隐藏测试、保留推断边）；
- **异步事件流**（视图 11 的 `events_view`）：
  - 通道身份只来自规范 ID `event:<broker>:<topic>`：`<broker>` 归一到 `kafka`/`amqp`/`nats`/
    `redis`/`bus`（SDK 名绝不进 ID），topic 去引号转小写、只允许字母数字与 `.` `_` `-` `:`；
    含 `${…}`/`format!`/`*`/`#` 的动态拼接或通配一律丢弃；
  - 四项已锁定的提取边界：首批只覆盖 AsyncAPI JSON / Kafka / RabbitMQ / NATS / Redis Pub-Sub /
    语义明确的事件总线；`UI_EVENTS` 黑名单（48 个 DOM/流事件名）与"接收者名必须含
    bus/broker/pubsub"两道硬门槛挡住前端回调噪声；同文件顶层纯字面量常量做 1 跳折叠；
  - 权威定义只来自 `asyncapi*.json`/`*.asyncapi.json`（`<broker>` 取 `servers.*.protocol`，
    一个都没有时诚实落到 `bus`）；源码里的发布/订阅一律发 `event:` 未解析引用，链接阶段先按
    "字典序首个发布方、否则首个消费方"物化占位通道再连边——孤儿消费者也不会丢；
  - 三态只看真实边：`Connected`/`Unconsumed`/`OrphanConsumer`；两侧都没有边的通道不进结果
    （数量写进 `hints`）。排序 broker → topic → ID，`summary` 是过滤后、限量前口径；
  - `publishes_event`/`subscribes_event` 同时在 `FilterOptions::default()` 与
    `DEFAULT_IMPACT_RELATIONS` 里，所以 `impact` 从消费者能反向穿透到发布方、`trace_paths`
    能从发布方正向走到跨语言消费者（本仓夹具：`send_order → event:kafka:order.created → wire`）；
  - 位置审计按 topic 或"同文件等值常量名"核对，`karta verify` 在事件夹具上位置精度与
    身份可解释率都是 100.0%（含 `publishes_event 1/1`、`subscribes_event 2/2`）；
- 所有视图使用显式稳定排序；综合夹具断言乱序输入的 JSON 逐字节一致，真实本仓
  `.karta` 的 release 集成测试对每次投影执行 100ms 预算；
- 视图内部的聚合容器用 `crate::ordered::{OrderedMap, OrderedSet}`（有序 `Vec` + 二分查找），
  不是 `BTreeMap`/`BTreeSet`：语义、迭代顺序、覆盖与相等性完全等价（`ordered.rs` 里逐条对比
  标准库实现），但 `BTreeMap<K, V>` 的节点搜索/分裂/合并在每个 `(K, V)` 上都会复制一份，
  实测 46 个实例化占 WASM 代码段 181 KiB（见 §10.6）。**对外公开且参与序列化的
  `BTreeMap` 字段保持标准库类型**（`GraphStats`、`ArchNode::relation_counts`、
  `AuditReport`、`IndexManifest`），只有内部聚合用有序容器；查找仍是 O(log n)，
  插入/删除是 O(n) 内存搬移，而视图聚合都受既有预算上限约束（≤ 400 节点 / 2,000 边 / 200 端点）；
- `ViewRecipe` 只序列化视图、焦点、路径端点、展开容器、跨容器细线、过滤、叠加层开关，以及
  BusinessFlow 的四形态与调用展开深度/触发端/纯工具开关、DomainModel 的降噪参数、Contracts 的
  分组/信号/显示态/协议/搜索与当前端点、DataModel 的模式/焦点表/仅共写/外键跳数；
  不保存坐标，旧 JSON 缺字段取默认值。Web 默认开启传递约简；

### 9.9 工程图导出（`karta-view::export`）

- 导出器只消费**已算好的视图投影**（[`ViewSnapshot`] 11 个变体），把它归一化成一份中间图
  `Diagram`（节点/分组/边/时序消息 + 形状 + 告警标记），再由 `mermaid`/`d2`/`likec4`
  三个渲染器输出文本——不重复实现任何图过滤、排序、SCC 或折叠逻辑；
- **确定性**：节点按视图 Vec 顺序分配 `n0`、`n1`…（`IdMap` 用 `BTreeMap` 只做查找），
  同一张图两次导出逐字节一致（11 视图 × 3 格式的黄金断言）；
- **防语法破坏转义**：标签统一走 `clean_label`（`"`→`'`、`<`/`>`→`‹`/`›`、`{}`→`()`、
  `;`→`,`、`#`→`♯`、`|`→`¦`、压缩空白、上限 80 字符），LikeC4 再把 `'` 换成 `’`，
  原始路径/泛型/HTTP 模板永远进不了 DSL 的结构边界；
- **模式选择**：`architecture`/`reflexion`/`contracts`/`events`/`dsm`/`treemap`/`butterfly`/`path`
  → `flowchart`（有子节点的模块才用 `subgraph`，未展开时模块本身是节点，避免空容器吞边），
  `flow` → `sequenceDiagram`，`domain` → `classDiagram`，`data_model` → `erDiagram`；
  D2 用 `shape: class`/`sql_table`/`sequence_diagram` 与 `style.stroke-dash` 表达同一份语义，
  LikeC4 统一压平为 `specification { … } model { … } views { … }`（时序/类/ER 的成员与列摘要
  进 `description`），任何视图都能进 C4 文档站点；
- **出口预算**：默认 ≤300 节点 / ≤800 边（硬上限同值），超限截断并丢掉两端不在输出里的边，
  文件首行注释写 `TRUNCATED: showing N / M`；空视图照常渲染，但带一句诚实 `note:`；
- **注释符按格式走**：注释头是 `karta export · view=… format=… title=…`，前缀分别是
  Mermaid `%%`、D2 `#`、LikeC4 `//`（`ExportFormat::comment_prefix()`），CLI/Web/MCP 产出的
  文本可以直接喂给外部渲染器；
- `export_view` 是三种宿主（CLI / Bridge / MCP）共用的适配入口：视图参数用
  `ExportViewOptions`（focus/to/scope/mode/reduce/expand/topic_prefix/depth/hops），
  `reflexion` 的 `ArchSpec` 由宿主解析后传入——TOML 依旧不进 `viz-web`；
- **文档同步闭环**：`karta export --sync doc.md` 扫描
  `<!-- karta:start view=… format=… -->` 围栏，重新生成同一个视图并原子替换围栏内的代码块
  （保留手工正文，本格式的注释头在 Markdown 里剥掉）；`--check` 只比对不写盘，任何过期围栏都以
  非 0 退出。围栏属性未知、重复、`..` 逃逸、`spec` 绝对路径、嵌套/未闭合一律报错并给行号，
  绝不静默改坏文档；
- **WASM 面**：`viz-web` 暴露 `export_diagram(request_json)`，离线工作台点「导出 ▾」
  走的还是同一份 `export_view`（只是 `GraphFile` 来自内存），三种 DSL 都能离线产出；
  导出 `reflexion` 视图需要宿主解析好的 `ArchSpec`（规则详情随 `domains()` 投影下发），
  没给规则时返回明确错误，不返回空图。包体大小只作观测指标（当前 588.6 KiB），
  不再设门禁：导出器与 11 个视图映射该编进去就编进去；

## 10. MCP 接口

### 10.1 传输

- v0.1：stdio，NDJSON JSON-RPC 2.0；
- stdout 只写协议帧；日志/诊断走 stderr；
- 单行请求上限 8 MiB；
- P2：Streamable HTTP，复用同一套工具定义。

### 10.2 生命周期

```
client → initialize
server → {protocolVersion, capabilities.tools, serverInfo}
client → notifications/initialized
client → tools/list
client → tools/call {name, arguments}
```

- 通知（无 `id`）不响应；
- 工具执行失败 → `result.isError=true` + 文本；
- 协议错误（未知方法/JSON 解析失败）→ JSON-RPC `error`。

### 10.3 工具面

两批收敛已完成，从 20 到 8；完整映射见 [MCP 工具收敛](mcp-tool-consolidation.md)。

| 工具 | 关键参数 | 输出 |
|---|---|---|
| `find_symbol` | `query`、`kind?`、`limit?` | JSON `{hits}` |
| `trace_path` | `from`、`to`、`depth?`、`limit?`、`relations?` | JSON 路径子图 `{paths,nodes,edges,truncated}` |
| `impact` | `target`、`depth?`、`relations?`、`limit?` | JSON `{target,files,sites,truncated}` |
| `symbol_context` | `symbol`、`operation=context|callers|callees`、`hops_in/out?`、`depth?`、`relations?` | 双向邻域或单向 `{target,sites}` |
| `architecture` | `operation=topology|map|cycles|domains|check|proposed` 及对应预算/过滤参数 | 拓扑证据、文本地图、文件环、业务域文件、四态校验或拟议依赖预检 |
| `status` | `operation=status|stats|refresh` | 索引状态、详细 `GraphStats` 或强制同步后的新状态 |
| `entry_flow` | `entry?`、`mode=decision_tree|outcome_matrix|side_effects|full_json`、`include_callers?`、`expanded?` | 默认缩进决策树 + 紧凑 Outcome Matrix；候选/降级提示或统一 `BusinessFlowView` |
| `query_contracts` | `kind=contracts|tables|events` 及对应协议/健康/归属过滤 | 端点、表读写/外键或事件发布/订阅的预算化证据 |

`karta mcp --toolset core|full` 当前两档均暴露同一套 8 个工具，保留已有配置；
已退场旧名称不作为别名保留，每个工具都带只读 `annotations`。`operation`/`kind`
有独立的二级参数白名单，不能把其他操作的过滤参数静默忽略。

`karta verify`（边精度审计）与夹具差分测试属于**维护手段**，不进 agent 工具面：
模型需要的是"回答问题"，不是"检查索引自己"。

成功结果统一带诚实度信封（`freshness` / `blindspot_warning` / `unresolved_in_file`），
`NOT_FOUND` / `AMBIGUOUS` / `GRAPH_MISSING` 返回 `isError:false` 的引导体而不是报错——
用 `isError` 判"工具坏了"会让 agent 直接放弃代码图。详细 schema 与示例见 [protocol.md](protocol.md)。

### 10.4 root 与多 workspace

- v0.1：服务绑定单图；请求带 `root` 时校验是否一致，不一致直接报错；
- P2：一个 server 按 root 分桶；root 必须是 canonical 路径，客户端不能借它越界；
- 这与宿主的 session scope 对齐：root 由宿主注入，不由模型自由填写。

### 10.5 版本

- MCP 协议版本跟客户端协商（v0.1 固定声明）；
- v1 工具与响应只使用 `protocol.md` 的当前定义，不做历史字段或旧 URL 适配；
- 图文件 `schema` 独立版本化，不与 crate 版本绑定；当前只接受 Schema 3。

### 10.6 默认只读 Bridge、受控 ArchSpec 回写与纯 WASM

- `karta viz` 默认通过 `karta-viz-server` 启动同步只读服务，仅绑定
  `127.0.0.1`；`--port 0` 自动选端口，`--no-open` 禁止打开浏览器，`--dev-ui <dir>`
  指定只读静态资源目录；`--allow-write` 才开放带 `If-Match` 的固定 ArchSpec 局部回写，
  没有原生窗口或遗留渲染分支；
- 服务循环只顺序执行**路由与图读取**，**响应写出在独立线程**，且每个响应带
  `Connection: close`（排除同连接 pipelining 造成的并发写）。因此「大响应 + 慢/不读客户端」
  只会占住自己的写线程，不会再把整个只读服务拖到 `/api/status` 都不应答；回归测试
  `stalled_large_response_does_not_block_other_requests` 用 8 MiB 静态资源 + 读 1 KiB 即停的
  TCP 客户端钉住这条不变量；
- HTTP API 为 `/api/status`、`/api/search`、`/api/view/{arch,flow,domain,domains,alignment,contracts,data,contributing,butterfly,path,dsm,treemap,events}`、
  `/api/arch/draft`、`GET /api/arch/spec`、`POST /api/arch/spec/preview-diff`、
  `PUT /api/arch/spec`、`/api/export`、`/api/overlay/audit`、`POST /api/overlay/impact`、
  `/api/git-diff`、`/api/source` 与 `POST /api/view/flow/batch-snapshots`——共 25 个路由
  （`karta-artifacts` 自举测试逐条断言「服务端路由 ↔ 前端调用」）；旧独立聚类/反射路由已删除，业务流单入口接口支持
  `snapshot_mode=auto|cached|full|degraded`，批量接口生成离线快照包。`auto` 只在请求口径与
  快照生成口径一致且源码不 stale 时复用；预算、调用方、展开集合等任一有效参数偏离，或源码已变化，
  都改为现场构建。显式 `cached` 仍尊重用户选择，但通过 `upgrade_hint`/`source_stale_warning` 揭示偏差。
  GET spec 返回
  `{toml,spec,sha256,writable}`，预览只读，
  PUT 的 403/428/412/400/200 状态机见 `docs/protocol.md` §5；
  `/api/export` 只读返回 `{content, format, view, truncated, node_count, edge_count, hints}`，
  非法 `view`/`format` 或 `path` 视图缺 `focus`/`to` 一律 400；
  参数、过滤与预算直接适配 `karta-analysis` 查询，不在服务层实现图算法。
  `/api/view/contracts` 接受 `protocols`/`health`/`scope`/`path_prefix`/`group`/`limit`（默认 100），
  `/api/view/data` 接受 `mode=ownership|erd`/`focus_table`/`scope`/`shared_writes_only`/`erd_hops`/`limit`
  （默认 `ownership`/1/80），非法枚举值返回 400，越界预算由核心确定性收敛；
  `/api/view/arch` 接受 `tree_mode`/`inline_samples`/`cycle_report`，`/api/view/dsm` 接受
  `granularity=package|group|directory|file`、`sequencing`/`indirect`，`/api/view/contributing`
  接受 `src/dst/scope/tree_mode/edge_ids/limit`；三者共用 `include_type_only`/`include_build_dev`/
  `min_provenance` 等过滤，非法枚举与非法精度值均返回 400；
- `/api/source` 拒绝绝对路径、任何 `..` 与盘符前缀，并对候选路径执行 `canonicalize`
  和 `starts_with(root)`；符号链接逃逸同样拒绝。每次最多返回 200 行；
- 非 Git 工作区的 `/api/git-diff` 返回 `{"files":[],"available":false}`，不是 500；
- 四层引擎 crate 默认特性均为 `fs`；`karta-viz-web` 对 `karta-model` / `karta-index` /
  `karta-analysis` / `karta-view` 全部使用 `default-features = false`。清单与状态类型仍可
  序列化，但文件发现/索引、增量会话、磁盘加载、`karta.arch.toml` 解析和源码精度审计都不
  编译；`ignore`、`toml`、`toml_edit` 都是 `fs` 可选依赖，WASM 不编译它们；
- `VizEngine` 接收 `graph.json` 与可选清单，输出查询/视图 JSON 字符串，含 `contracts()`、
  `data_model()`、`events()`、`domains()`、`alignment()`、可选 spec 的 `treemap()`、
  `arch_draft(options_json)`、`preview_mdl_patch()`、
  `recomputeDomainIncremental()`、`contributing(src, dst, options_json)`、`load_flow_snapshot(json)`、
  `flow(entry, options_json)` 与 `export_diagram()`；这些视图方法与桥接端共用同一份
  `ContributingOptions`/`ContractOptions`/`DataModelOptions`/`EventsOptions`/
  `DomainEngineOptions`/`ArchInitOptions`/`ExportRequest` 口径。快照装载返回真实
  `{loaded,views,error?}`，非法/空载荷不得伪报成功；Worker 无论装载成功或失败都失效旧 `flow`
  查询缓存，其他视图缓存不受影响。
  `npm run build:wasm` 使用 nightly `build-std=std,panic_abort` + `optimize_for_size`、wasm-bindgen
  和 Binaryen `-Oz --converge`；体积只打印、不设门禁（压体积不是目标，功能完整性优先）；
- WASM 包体优化不改变公开 API：视图内部用 `crate::ordered::{OrderedMap, OrderedSet}`（见 §9.8），
  避免 46 个 `BTreeMap`/`BTreeSet` 实例化重复复制 B 树算法；公开序列化字段仍保留标准库类型，
  再经 Binaryen `-Oz --converge` 收敛。图 3 第三轮整改后实测约 **1334.8 KiB**；第二轮为 1333.4 KiB，
  首轮为 1303.0 KiB，图 2 为 968.3 KiB，上一版为 943.5 KiB，
  第三阶段历史值为 556,754（543.7 KiB，含 events/export），更早为 504,253（492.4 KiB，仅 events）、
  459,061（448.3 KiB，EntryFlow/DomainModel）、435,013（424.8 KiB）。`build-wasm.mjs` 仍开
  `-Z location-detail=none -C panic=immediate-abort` 换体积，但**不再对体积设硬门禁**——
  超了就打印实际数字，不拿构建失败挡住功能；
- `web/` 是严格 TypeScript + React 三栏工作台（外壳与视图解耦）。`DataClient` 同时由 `HttpBridgeClient`
  与 `WasmClient` 实现，不使用 mock 数据；顶部提供 3 工作台 + 10 个平级一等视图入口、`Ctrl K` 与导出，
  10 个主视图各自分别定义自己的左栏（导航/筛选）、中栏（纯画布舞台）与右栏（专有档案/证据与源码），
  并通过对象点击跨视图直跳；统一布局与逐视图规格见 [工作台架构与统一布局规范](workbench-layout-spec.md)；
- **顶栏是 44px 单行布局**：`结构与依赖`/`业务领域与治理`/`业务流程与状态` 三大工作台做成 split 按钮——
  点大类文字直接进入该组「最近访问的子视图」（`lastViewInCategory`，记忆在
  `localStorage`，读写失败退化为内存记忆），点右侧独立 chevron 才打开该组子视图的
  **锚定浮层**（对当前仓库扫描为 0 的视图项标灰展示 `(0)`）。浮层是 `position: fixed` 的 overlay，
  **不占文档流高度**，顶栏下面直接就是工作区网格；没有 32px 二级子视图条，也没有双行顶栏。**点击已激活大类的主文字区就是开关该组浮层**
  （旧实现是静默 no-op，必须精准点中窄 chevron），只有未激活大类才是「直达最近视图」；
  同时最多展开一个大类，点浮层外、Escape/Tab、切换视图/历史/URL 变化、窗口 resize 都会关闭它并把焦点还给 chevron；
  浮层内 ↑↓←→/Home/End 组内循环。URL `#v=<view_id>` 直接对应 10 个平级一等视图；Graph Worker 独立加载 VizEngine/WASM，主线程只保留请求与渲染；
- 跨视图联动各自落在**已有工具栏**里，不新增全局布局行：执行流选中入口时 Flow 工具栏出现
  「在路径追踪中查下游 →」（携带 `path.from = focus`）；接口契约选中服务端 Handler 时契约
  工具栏出现「展开执行流 →」（携带 `flow.focus = handler`）；
- BusinessFlow 四形态共用一份载荷：默认扁平 ELK 横泳道 + Outcome Matrix，另有纵向时序、
  可键盘折叠决策树与 CDG 副作用切片。泳道只用扁平 `children`、RIGHT/MODEL_ORDER/FIXED_SIDE，
  不建立嵌套泳道父容器；确定性线性带投影保证 Client < Middleware < Domain < Data & Cache、
  零节点重叠且早退不被推到全图末尾。每个自定义卡片都挂载与 ELK 端口同 ID 的 ReactFlow
  `Handle`，边显式绑定 `sourceHandle`/`targetHandle`；SSR 组件门禁含无 Handle 的负向对照，
  防止纯几何测试漏掉真实建边失败。矩阵悬停预览与点击锁定是独立状态，画布路径按稳定端点身份
  高亮；折叠纯工具节点会收缩边而不是截断主干。
  DomainModel 使用复合容器类图，预算护栏与数据模型同款：软 250 节点给「仍然渲染」柔性确认，
  硬护栏 1,200 节点以上才阻止渲染并要求缩小 scope。两者边端点用独立几何绘制实心/空心三角与菱形，
  线身止于符号边界；
- **接口契约视图（`contracts`）**采用工作台原生三栏自治与 L1 / L2 / L3 三层自然往返（详设与逐文件改造清单见 [接口契约视图 v2 规格](contracts-v2-spec.md)）：
  左栏固定为唯一模糊搜索框 + 分组下拉 + 真实命中的异常芯片 + 默认折叠白底圆角「解析选项」（仅排除测试/精确连线，不暴露作用域与裸上限框）+ 单行分组目录树（取消「当前仅看单组」裁切；左侧 `▸/▾` 仅折展，点组名进 L2，点接口直达 L3）；
  中栏采用三层视角：**L2 分组共享下游去重图（默认）**合并同组接口的真实 `flow` 并标注 `N/M` 共享次数（不设顶部静态伪列头条、接口卡以 Method 色标为眉标），支持悬停预览与单击锁定高亮不跳层（双击或点 `单接口契约图 →` 进 L3），**L1 契约全景**为顶部模块耦合条 + 按目录/域聚簇的响应式分组卡片网格（淘汰 30+ 组竖排长条），**L3 单接口契约定义图**采用左入参 → 中契约主卡（剥离框架注入与双语叠词、不约简单处理方）→ 右 1（上区返回/错误 DTO、下区独立可点击 `处理方`）→ 右 2（由处理方连出的服务/表列/事件）分区布局（沿 `HasField` 展开 1–2 跳且单端点嵌套 DTO 共享 64 唯一节点预算；显式请求语法优先，普通类型按自身及 `HasField` 字段中的运行时句柄排除；前端主卡、DTO 下划线与边标签统一消费后端 `handler_ports`，不再复拆签名、按需调用方、同对节点多行调用聚合为 `调用 ×N`，不将接口定义藏于 tooltip 或右栏）；L2/L3 均接入 `GraphStage` 统一 `LR/TB` 方向切换（ELK 层距 ≥ 84，L3 节点 ≤ 12 关 MiniMap），面包屑 `契约全景 / <分组名> / <Method 路径>` 负责自然往返，不在顶栏新增演示快捷切换条；
  右栏提供 `<全景摘要 / 分组档案 / 接口档案> | 证据与源码` 双 Tab，Tab 1 随层级联动（L2 含同组共性差异提示与共享下游悬停/锁定联动，锁定接口时原地切换为「接口档案」；L3 不复读中栏 DTO，聚焦补充信息、跨视图跳转与源码核验，空维度整节隐藏）。只有 `dangling_client` 使用红色告警，无仓内调用为中性事实。
  core 的 `contracts_view_with_context` 从同代 `FlowIndex.effect_summary`、可选 `ArchSpec`、真实图边
  投影签名、DTO、测试计数、表/事件/外调、GET 写副作用、Jaccard 重合（含高频基础设施过滤与跨 HTTP 动词隔离）和跨域写表；`Node.doc` 与 `deprecated` 显式提取，绝不自动生成业务说明；
- **数据模型视图（`data_model`）**为独立一等视图（详设与逐文件改造清单见 [数据模型视图 v2 规格](data-model-v2-spec.md)），取消割裂的「读写所有权 | 外键关系图 (ERD)」互斥模式开关与多余切换器，采用全视图零模式切换的 **L1 纯表关系骨架图 ↔ L3 纯 1 跳单表解剖图** 两层自然往返：
  左栏固定为唯一模糊搜索框、动态风险芯片（`多域共写` / `隐式表`）、默认折叠白底圆角「解析选项」（仅 `排除测试` 与 `只看精确连线`，`重置` 内联 `<summary>` 标题行右侧零抖动）与单行风险置顶表目录（不手打 `table:...`），点击任意表直达 L3；
  画布头右槽严格遵守 L1.3，仅保留唯一 1 枚可点击展开的公共 `<MetricsPopover>` 计数胶囊（严禁塞入分段切换器、叠加开关或跳数按钮，严禁降级为死 `<span>`）；
  **L1 数据全景**唯一形态为纯表关系骨架图（剥离读写函数与大容器，默认只画 `FK + SQL JOIN` 实线骨架；0 显式外键/JOIN 仓库自动以业务协同虚线兜底，受 `extracted_only` 约束）；
  **L3 单表解剖图**专注 1 跳三列自然流向——左列按业务域容器归组的读写方（**同一个函数既读又写同一张表时只有一张卡**，角标同显 `读` `写`，冲突写域高亮）、中列焦点表逐行展开列定义（隐式表诚实提示无 DDL/ORM 定义）、右列直接 1 跳关联表（上区 `FK` 与 SQL `JOIN ON` 实线经 ELK `FIXED_POS` + 公共 `<RowPortHandles />` 精确绑到对应列行，下区 `同事务共写` / `同函数共读写` 虚线默认展示、卡片级补充，覆盖无外键微服务仓库且绝不按列名猜测假外键）；追踪更远关联直接双击右列邻表漫游；启用 `softNodeFocus: true`、`LR/TB` 方向切换与 `≤ 12` 关 MiniMap；
  右栏提供 `<全景摘要 / 表档案> | 证据与源码` 双 Tab（L1 只留 2×2 健康摘要 + 风险清单；L3 不复读中栏列定义，聚焦 DDL/ORM 跳转、多域共写冲突拆解与跨视图跳接口契约）；零表时在主区给出支持的 DDL/ORM 口径空态说明；
- ELK 计算全部在 Worker 中。由于 `elk.bundled` 的伪 Worker 与真实 Worker 语义冲突，
  `elk.worker.ts` 只运行官方 API，`elk-engine.worker.ts` 运行算法；两层 requestId 闸门
  丢弃旧结果。架构图使用 DOWN 分层，蝴蝶流使用 RIGHT 三栏，边带对数权重和精确证据；
- 各 React Flow 图均使用 ELK `ORTHOGONAL` 走廊；BusinessFlow 横泳道是扁平图特例，不使用
  `INCLUDE_CHILDREN`。架构边挂到源/目标的最低共同祖先容器，Worker
  同时保留节点父相对坐标和每条 `section` 的拐点，并按 `edge.container` 的祖先原点转换为
  画布绝对坐标；`ElkOrthogonalEdge` 绘制圆角折线、固定尺寸实心箭头和弧长中点标签。
  不得退回丢失拐点的默认贝塞尔直连；节点拖动时才回退动态 SmoothStep；
- 图视图统一画布交互：滚轮/捏合始终缩放，鼠标中键拖动平移；另提供不依赖中键的
  空格手型模式（临时 `nodesDraggable=false`，从卡片上开始拖也是平移）。DSM 单张 Canvas
  复用同一 `canvasViewport` 策略：滚轮以指针为锚点缩放，中键或空格+左键拖动平移，
  不再把普通滚轮当原生纵向滚动；DsmLocalGraph 也改用公共 `GraphStage`/`DirectedHandles`，
  不再单独手写一套 ReactFlow 外壳；
- `useInteractiveGraph` 统一各拓扑视图的拖动/复位与聚焦：边聚焦保留两端并淡化其余元素，
  节点聚焦以橙色表示出边、青绿色表示入边、红色表示循环；选中边沿流向显示虚线动画。
  展开容器空白区不拦截内部边，标题栏仍可拖动；布局或展开变化后重新 `fitView`，MiniMap
  容器使用半透明填充；
- `NavHistory<ViewRecipe>` 支持后退、前进与分叉截断。过滤器通过共享参数投影传给客户端，
  搜索、Pin、单节点展开与 1–3 跳深度均只改变语义状态；
- 复合容器使用 ELK `INCLUDE_CHILDREN`、BFS 环处理、NETWORK_SIMPLEX 节点放置和
  LAYER_SWEEP 交叉最小化；Worker 保留相对父坐标，React Flow 使用 `parentId`。核心与视图输入
  采用确定性排序；`MODEL_ORDER` 不支持 `INCLUDE_CHILDREN` 嵌套子图（ELK 0.12 会显式拒绝，
  0.11 表现为内部空引用），故复合图不启用该选项。分组与“还有文件的目录”都能双击或按钮
  **逐级展开一层**，卡片右上角 `+ / −` 旁常驻 `↘` 进入该目录作用域；首屏单根大目录
  （如 422 个文件但只有 12 个直接子项的 `src/`）按 `direct_child_count` 估算后自动展开一层；
- 活跃节点预算为 500：预算内用复合 ELK，超限时明确提示并一键切到 DSM；
  展开操作用 `direct_child_count` 估算投影后的真实节点数，收起容器时 `collapseWithDescendants` 级联剔除
  后代目录，URL 里不会残留孤立展开路径；
- 聚合边点击通过 `/api/view/contributing` 的 Package → FilePair → CallSite 树展开，
  不以少量样例冒充完整清单；DSM 格子携带 `evidence_ids`，文件对只查询该对文件。
  每条明细保留原始 src/dst、关系、置信度、scope/provenance 与 `file:line`，点击后定位右栏源码；
- DSM 核心只序列化单向 `RowUsesCol` 及互依/传递格，前端投影为单向直接格补转置的
  `ColUsesRow` 蓝格，不复制协议证据。互依保持黑色、传递闭包不补反向格；蓝格与原绿格共用
  evidence IDs，提示、Contributing 请求和局部拓扑都按真实的列→行方向解析；
- 路径追踪器的 A/B 端点通过 `PathEndpointTreeDialog` 按物理目录 → 文件 → 文件内符号逐层选择；core `symbol_tree` 为 Bridge / WASM 提供同一按需层级，不使用自由文本 ID；目录树与符号搜索在同一面板并存，清空搜索返回目录树。选完空缺的另一端后自动查询；路径默认 `depth=0` 不限跳数，仅保留结果条数与访问状态安全预算，旧 URL 的 1..=3 跳仍可作为显式上限，旧默认 4 自动迁移为不限深度；另提供最短路径切换和边证据；并行调用边只产生一个节点级
  BFS 状态，但所有调用行都保留。不可达显式显示，不当作异常；
- Treemap 使用独立 Canvas 2D 与递归 squarify，面积指标和连续颜色指标可切换，支持 DPR、
  ResizeObserver、悬停指标、键盘选择与点击文件钻入蝴蝶流。Vitest 验证面积比例、1000 节点
  边界，以及 5000 文件布局 + 命中 `<30ms`；
- TopBar 可激活 Audit Lens 与 Blast Radius。Audit 展示含零覆盖语言的完整清单、位置/身份
  精度、未解析和孤立符号；Blast 优先使用选中节点，否则使用真实 `git diff --name-only`，
  支持 d1–d3 重算。d1/2/3 在架构、蝴蝶、路径、DSM 和 Treemap 中统一为红/橙/黄，
  面板显示对应图例；
- diff 中未纳入图索引的 `file:` 震源由 Bridge 跳过，全部未索引时返回空波及面而非 400。
  显式符号未找到仍是协议错误。两个面板都只读，诊断行可直接定位右栏源码；
- DSM 是**单张 Canvas 2D 矩阵**：没有逐格 DOM。滚动/悬停/缩放只改 ref 并请求一帧，
  React 不参与逐格更新；冻结行列头、SCC 块、主对角线、上三角标记、十字准星与选中框
  都在同一帧里画完。原生滚动条由 `.dsm-space` 的内容尺寸撑出，canvas 用 sticky 钉在可视区，
  供滚动条、方向键与辅助技术定位；普通滚轮与 Ctrl/⌘+滚轮都由矩阵接管为以光标为锚点的缩放
  （1–40px），鼠标中键与空格+左键拖动平移，工具栏另有 −/+/适应。语义缩放分三档：1–7px 只画非空热力点与循环块，
  8–19px 加网格与行名，≥20px 才画计数数字。命中测试是 O(1) 坐标反算，
  绘制只遍历行索引里的非空单元格（跳过全部空白格），每帧耗时写进 `canvas.dataset.drawMs`
  作为稳定探针。实测本仓 165×165 全量、28px 精读档单帧 **1.6–2.5ms**；
  7,200 文件夹具截断到 2,000×2,000（15,971 个非空单元格）时，2px 热力档视口
  403×589、绘制 3,211 格仍只要 **2.6ms**，36px 档 2.2ms；视口内 DOM 单元格恒为 0。
  **DSM 默认全量不截断**：`DsmOptions::limit = 0` 表示「全部」，内部统一受
  `DSM_MAX_LIMIT = 20,000` 封顶（HTTP/WASM/配方同名同义，不再有 1,000/2,000 分裂默认值）；
  显式给上限时按耦合强度（出入引用数）选行/列，同分按路径，结果对同一份图完全确定；
  投影额外给出 `total_items`（截断前总数），工具栏显式写出 `已显示 50/165 · 截断` 并说明
  "未显示的项不参与矩阵"——按路径字典序切前 N 会把大仓库的矩阵削成"文件名靠前"的一段，
  看上去像项目真的没有别的依赖；
- DSM 支持**四档粒度**（包 / 分组 / 目录 / 文件）与**目录作用域 `DsmOptions::scope`**：
  作用域内按直接下一级子目录分桶、直属文件直接成文件项（目录里只有直属文件时自动摊平成
  文件级，不会退化成 1×1 黑盒）；行/列选择与 `file → item` 映射出自同一张
  `OrderedMap`，分桶口径与投影映射不可能对不上号。工具栏有 `全部 / src / api` 面包屑，
  **双击可下钻的左侧行头**直接进入内部矩阵（分组先看目录聚合、目录再摊成文件级），
  单击行头额外给一个 `下钻 x ↘` 快捷入口；几千行大矩阵首次打开时按规模自适应
  初始格子边长（3/6/12px），先看到整体依赖热力与对角循环块；
- 蝴蝶流可切换 Type/Trait 镜头，无焦点推荐也过滤为类型节点；邻域允许单侧 0 跳，
  `(0,0)` 配方统一归一化为 `(0,1)`。邻域与路径两种模式共用 `GraphStage`，`fitIdentity`
  只绑定查询与 ELK 原始布局，hover、选中、Pin 和当前高亮路径不会触发重新 Fit。EntryFlow 的 focus 兼作入口，
  Flow/Domain/Contracts/DataModel 各自带独立的隐藏测试开关，不污染旧视图的共享过滤；
  契约图默认只消费 `calls_endpoint`/`handled_by`，数据模型默认只消费
  `reads_table`/`writes_table`/`foreign_key`（Web 侧显式传同一组 `relations`），
  不会被别的视图改过的共享口径带偏。
  `ViewRecipe` 的全部语义
  字段（不含布局坐标）规范化后写入 URL hash 与 `localStorage`，刷新、复制 URL 和
  hashchange 均可恢复；Blast 激活状态会从持久化焦点或 diff 自动重算。

### 10.7 MCP Apps 离线微视图

- `initialize` 同时声明 `resources` 与 `extensions["io.modelcontextprotocol/ui"]`；
  `resources/list` 返回 `ui://karta/micro-view`，`resources/read` 返回
  `text/html;profile=mcp-app` 的内嵌单文件 HTML，未知 URI 是 `-32602`；
- `architecture`（`operation=map` 结果）、`impact`、`trace_path` 的定义含
  `_meta.ui.resourceUri`。结果新增 `structuredContent`，硬上限 20 节点/40 边，附 ViewRecipe；
  原 `content[0].text` 的纯文本/JSON 序列化路径完全不变；
- `web/mcp.html` 与 `microView.ts` 独立构建为 `karta-mcp/src/micro_view.html`。
  HTML 通过 `ui/initialize`、`ui/notifications/tool-result` 和 `ui/open-link` 做 postMessage
  JSON-RPC 交互；CSP 禁止网络连接，不引用 CDN、外部脚本或字体。

## 11. 配置

### 11.1 CLI（v0.1）

| 参数 | 默认 | 说明 |
|---|---|---|
| `index <path>` | `.` | 工作区根 |
| `--out <file>` | `<path>/.karta/graph.json` | 图输出 |
| `--max-files <n>` | 20000 | 文件上限 |
| `--full` | 关 | 忽略上次的图，强制全量重建 |
| `index --flow-snapshots` | 关 | 索引后按需构建端点/事件 ICFG，原子写入图旁 `flow-snapshots.json` |
| `flow [entry] --mode <decision_tree\|outcome_matrix\|side_effects\|full_json>` | `decision_tree` | 无 entry 列候选；有 entry 输出统一业务流投影，`--no-include-callers` 可断开前端调用方 |
| `--threads <n>` | 0（按 CPU） | 并行解析线程数，1 = 串行 |
| `--graph <file>` | `.karta/graph.json` | 查询/服务用图 |
| `--root <dir>` | 从图路径推断 | `mcp` 的源码根(`<root>/.karta/graph.json`) |
| `--auto-index` | 关 | `mcp` 启动时先跑一次增量索引 |
| `--watch [secs]` | 兼容保留 | 原生监听与静默预热在 `mcp` 默认开启；该参数只兼容旧脚本，数值不再控制防抖。监听不可用时查询期自动升级全量对账 |
| `--toolset <core\|full>` | `core` | `mcp` 向模型暴露的工具档位(10 / 20);`tools/call` 不受档位限制 |
| `arch check --format <text\|json\|sarif>` | `text` | 架构校验输出;`--json` 仍是 `--format json` 的别名 |
| `arch check --changed` | 关 | 只校验 Git 变更(`git diff` + 未跟踪文件)波及的模块 |
| `arch check --baseline <file>` | — | 只把超出基线的违规当阻断(存量债务只提示) |
| `arch check --update-baseline <file>` | — | 写入/收缩基线(默认只减不增,`--force-baseline` 才重置) |
| `arch check --hook-exit` | 关 | 阻断时退出码 `2`,对齐编码代理 Hook 契约 |
| `install` / `uninstall` | — | 把 MCP 条目(可选 `--with-hooks` 架构终检 Hook)无损合入/移出宿主项目级配置 |
| `impact <target>...` | 一个或多个 | 多目标影响面（并集） |
| `viz --port <n>` | 0 | 仅 127.0.0.1；0 自动选择空闲端口 |
| `viz --no-open` | 关 | 启动 Bridge 但不自动打开浏览器 |
| `viz --dev-ui <dir>` | `<root>/web/dist` | 只读静态前端目录 |
| `viz --allow-write` | 关 | 仅开放带 `If-Match` 的根 `karta.arch.toml` 保真局部原子回写 |
| `--depth/--limit/--max` | 见各命令 | 查询预算 |

### 11.2 配置（P2）

```toml
[karta]
root = "."
index_dir = ".karta"
languages = ["rust", "typescript"]
max_files = 20000
max_file_bytes = 1048576
```

配置优先级：命令行 > 环境变量 > 工作区配置 > 用户配置 > 默认。

### 11.3 上限

| 项 | 默认 | 硬上限 |
|---|---|---|
| 单文件字节 | 1 MiB | 8 MiB |
| 文件数 | 20,000 | 100,000 |
| 查询深度 | 1/2 | 4 |
| 查询条数 | 20–50 | 200–500 |
| MCP 单行 | — | 8 MiB |
| architecture(map) 预算 | 1200 | 8000 |
| BusinessFlow 深度 / 节点 / Outcome 路径 / 批量快照入口 | 6 / 180 / 512 / 64 | 8 / 400 / 512 / 512（CLI 快照硬上限） |
| DomainModel 类型（MCP 默认 50） | 80 | 200（MCP 150） |
| Contracts 下钻端点（MCP 默认 40） | 100 | 200 |
| Contracts 单端点每侧参与方 | — | 12（MCP 紧凑输出） |
| DataModel 表（MCP 默认 40） | 80 | 200 |
| DataModel ERD 外键跳数 | 1 | 2 |
| DataModel 单表每侧读写方 / 外键 | — | 12 / 12（MCP 紧凑输出） |
| 视图防御性边预算（契约/数据） | — | 4,000（核心投影） |

## 12. 性能

目标（本机、SSD、release 构建）：

| 场景 | 目标 |
|---|---|
| 冷索引（约 20 万行 Rust） | < 3 s |
| 增量（改 1 个文件） | < 200 ms |
| `find_symbol` p95 | < 20 ms |
| `symbol_context(operation=callers)` / `impact` p95 | < 50 ms |
| 常驻内存（20 万行） | < 150 MB |

测量方法：

- 固定一份仓库快照 + 固定机器；
- 冷索引：删 `.karta/` 后 `karta index` 三次取中位数；
- 增量：touch 一个文件后重索引；
- 查询：每个查询跑 100 次取 p95；
- 内存：进程 RSS 峰值。

## 13. 安全

- **不执行被索引仓库的代码**：不跑 `cargo`/`npm`/构建脚本/宏；
- **制品解析同样只做静态分析**：SQL 只在进程内用 `sqlparser` 解析文本，不连数据库、
  不执行 DDL/DML、不读 `.env` 或迁移配置之外的任何凭据；
- **路径边界**：只索引 root 内文件；拒绝 `..`/符号链接逃逸；Windows 路径归一化；
- **资源上限**：文件大小/数量、遍历深度、输出条数、单行请求；
- **panic 隔离**：解析器调用包 `catch_unwind`，单文件失败不拖垮进程（已实现）；
- **stdio 纪律**：stdout 只写协议，日志走 stderr；避免协议被日志污染；
- **不信任图文件**：加载时校验 schema、悬空边、字段类型；损坏即拒绝；
- **无网络**：v0.1 不发起任何出站请求。

## 14. 测试与验收

### 14.1 测试层（当前实现）

- **单测**：图模型、查询排序、解析歧义、增量、并发、存储往返、审计；BusinessFlow 验证五栈管道、
  SCC 摘要、六语言 CFG/洋葱拆分、懒 ICFG、调用上下文、逐路径事务回滚、CDG/DNF/早退锚点和快照降级；
  DomainModel 验证字段、作用域、角色、降噪和旧图降级，Contracts 验证协议/健康态/过滤/预算与占位节点语义，
  DataModel 验证四种所有权状态、双风险共存、ERD 切片与预算，综合夹具比较各视图 JSON；
- **流程黄金门禁**：`karta-view/tests/flow_engine.rs` 覆盖核心算法；`karta-cli/tests/flow_golden.rs`
  用真实解析器跑 TS + Axum/Gin/Spring/FastAPI 双场景，断言全终态、隐性写、提交/回滚和一致性风险；
  `flowSwimlaneLayout.test.ts` 直接调用真实 elkjs，硬性检查零重叠、泳道带、主干方向、早退距离与边包络；
- **解析器夹具**：`karta-rust/src/tests.rs` 与 `karta-{js,python,go,java,cpp}/src/tests.rs`，
  逐条断言节点 ID / 边 / 未解析引用；
- **制品提取夹具（已实现）**：`karta-artifacts/src/tests.rs` 覆盖 Axum/Actix/显式 match 分支、
  Express/Fastify、FastAPI/Flask、Gin、Spring、fetch/axios/reqwest、MCP 注册+分发器交集、
  `.proto`、白名单 OpenAPI、SQL DDL/DML、Diesel/Prisma/SQLAlchemy 与嵌入式 SQL 的三段门禁；
  `karta-cli/tests/artifacts_data_e2e.rs` 用多语言 SQL/ORM 夹具跑「索引 → 表定义/外键/读写边 → verify」，
  `karta-cli/tests/artifacts_self_bootstrap.rs` 对**真实** `web/src/api/client.ts` 与 `karta-viz-server/src/api/`
  断言 26 个 `/api/...` 端点的 `calls_endpoint`+`handled_by` 全联通且直达各自具名 handler，并对真实 `tools.rs`
  断言最终收敛后的 8 个 MCP 工具端点；跨 crate 联调（含 Go 根包、C/C++ 编译数据库）统一位于组装层
  `karta-cli/tests/`，语言与制品 crate 的 dev 依赖不再反向耦合；
- **端到端平台**：`karta-{rust,js,python,go,java,cpp}/tests/cross_file.rs`
  在真实目录树上跑 index + link，含"增量结果 = 全量结果"；`karta-cli/tests/multi_lang_e2e.rs`
  用混合多语言工作区验证 coverage 覆盖每门语言、且同名符号不跨语言误连；
- **差分（已实现）**：`karta-rust/tests/differential.rs`
  1. 定义覆盖：语法树里每个条目都必须有节点（名字 + 行号一致）；
  2. 调用完整性：语法树里每个自由函数调用都必须落成 `calls` 边或未解析引用；
  3. 基准图快照：`fixtures/expected_graph.json` 逐行比对，差异按"新增/消失"解释，
     `KARTA_RECORD=1` 重录。
- **精度审计（已实现）**：`karta verify` 把边拿回源码核对，输出位置精度与身份
  可解释率（口径见下）；
- **端到端**：解析器 + 索引 + 链接在真实目录上跑通，断言"增量结果 == 全量结果"；
- **性能**：固定快照 + 基线，回归超过 20% 需要说明。

### 14.1.1 精度口径

- **位置精度**：边的 `file:line` 附近（默认 2 行窗口）确实出现目标名。这是对着
  源码核对的独立真值，能抓出解析器的行号/目标错配。
- **身份可解释率**：`INFERRED` 边必须能用「名字全图唯一 / 调用点写了限定路径 /
  调用方 import 了目标文件」之一解释；解释不了说明链接阶段越权猜了。
  目标是规范节点（端点/表）的边按 ID 精确汇合，身份天然唯一；`handled_by` 与普通调用同一套
  证据口径。
- **5 种跨端关系**默认进入审计集合，位置核对按「端点静态路径前缀 / RPC 方法名 / MCP 工具名」
  与「忽略大小写与引号的表短名」比对——归一化路径 `/api/users/{param}` 在源码里写成
  `/api/users/${userId}` 不算误报。
- Review 收口后（`EXTRACTOR_VERSION = 9`），本仓最终索引为 165 文件、2570 节点、8156 边；连续第二次构建重解析 0、
  复用 165，图计数保持一致。`verify` 实测 **5282 条受审边，位置精度与身份可解释率均为 100%**：
  `calls` 3258/3258、`calls_endpoint` 16/16、`handled_by` 32/32、`has_field` 490/490、
  `implements` 15/15、`inherits` 10/10、`references` 1461/1461（证据：extracted 3185 /
  unique_name 1798 / qualified 266 / imported 33）。本仓没有数据库表读写边；多语言 SQL/ORM
  夹具的 27 条 `reads_table`/`writes_table`/`foreign_key` 边另经端到端审计，位置与身份均为 100%。

> 这两项是**可解释性**指标，不是"与外部工具对比的绝对正确率"。P1 出口条件里的
> "call 边 precision ≥ 90%"按此口径判定；真正的外部对比见 §14.3。

**多语言实测（release 构建，2026-02 本机）**

| 语料 | 文件 | 节点 | 边 | 位置精度 | 身份可解释 | 耗时 |
|---|---|---|---|---|---|---|
| 本仓（Rust） | 28 | 641 | 2028 | 100% | 100% | 0.38 s |
| 真实 Python 工程 | 216 | 1467 | 2569 | 100% | 100% | 0.28 s |
| 真实 C++ 工程 | 61 | 476 | 710 | 100% | 100% | 0.04 s |
| 真实 JS 工程 | 75 | 1718 | 5200 | 100% | 100% | 0.33 s |
| 真实 TS 工程 | 3269 | 20579 | 58341 | 100% | 100% | 1.74 s |
| 真实 Java 工程 | 521 | 2854 | 7760 | 100% | 100% | 0.18 s |
| 真实 Go 工程 | 3297 | 22755 | 130462 | 100% | 100% | 3.6 s |

### 14.2 验收（每个 PR）

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] 新查询/新工具：有单测 + `protocol.md` schema
- [ ] 失败路径：有明确错误，不 panic
- [ ] 性能：不超基线 20%

### 14.3 真实价值验证（P1 后）

选 10 个代表性任务（找定义、追调用链、评估改动面、理解模块），对比：

| 指标 | 基线（grep/read） | karta | 目标 |
|---|---|---|---|
| read/grep 次数 |  |  | −30% |
| 输入 token |  |  | −20% |
| 首次定位正确率 |  |  | 不降 |
| 任务完成时间 |  |  | 不升 |

没有这组数据，不宣称“提升了 agent 效率”。

## 15. 路线图

| 阶段 | 内容 | 退出条件 |
|---|---|---|
| P0（当前） | 图模型/查询/存储、node-link 导入、MCP stdio、CLI、文档 | `cargo test` 全绿；MCP 握手/查询可用 |
| P1（已完成） | Rust tree-sitter 解析器、增量索引、并发解析与取消、call 边精度审计、差分测试 | ✅ 602 文件全量 0.5 s；定义覆盖 100%（差分测试断言）；位置精度 100%、身份可解释率 100% |
| P2（进行中） | ✅ JS/TS/Python/C++/Java/Go 解析器、✅ 包级导入、✅ 新鲜度闭环（stale/auto-index/watch）、✅ 语言覆盖度、✅ 接口契约图（Phase 2A）、✅ 数据模型与表读写所有权（Phase 2B）；余下：多 root、Streamable HTTP、配置分层 | 六语言真机精度 100%；自举夹具断言 16 个 HTTP `/api/...` 端点 `calls_endpoint`+`handled_by` 全联通、16 个 MCP 工具端点全部发现且各有一条 `handled_by`；多 root 与 HTTP 未做 |
| P3 | 可嵌入 crate、repo map 注入、watcher、更多语言 | 宿主集成测试通过 |

### 15.1 功能完备度（自检）

按"agent 会问什么"逐条对照，全部有实测路径：

| 问题 | 工具/命令 | 状态 |
|---|---|---|
| 定义在哪、签名是什么 | `find_symbol` / `query` | ✅ |
| 一个文件里有什么 | `query <path>` | ✅ |
| 谁调用它 / 它调用谁 | `symbol_context(operation=callers|callees)` | ✅ |
| 改这里会波及什么 | `impact` | ✅ |
| 这次改了这几个文件，还要看哪些 | `impact <file>...` / `targets: [...]` | ✅ |
| 仓库长什么样 | `architecture(operation=map)` / `status(operation=stats)` | ✅ |
| 有没有循环依赖 | `architecture(operation=cycles)` | ✅ |
| 图还能不能信（是否过期） | `status.stale` + 空结果 `note` | ✅ |
| 哪些语言没被抽取 | `status.coverage` | ✅ |
| 索引要不要重建、能不能自动更新 | `--auto-index` / `--watch` | ✅ |
| 这个前端调用打到哪个后端处理器 | `query_contracts` / 接口契约视图 | ✅ |
| 哪些接口没人调用、哪些调用没有对应路由 | `query_contracts`（`health` 过滤） | ✅ |
| 改这个接口会波及哪些客户端/处理器 | `impact <endpoint:...>` / Blast Radius | ✅ |
| 这张表被哪些模块读写、有没有多域共写 | `query_contracts(kind=tables)` / 数据模型视图 | ✅ |
| 表结构怎么连（外键邻域） | `query_contracts(kind=tables, table=...)` / 数据模型 ERD 模式 | ✅ |
| 代码里读了没有 DDL 的表（隐式表） | `query_contracts(kind=tables)`（`implicit_count` + 徽章） | ✅ |

仍未做（都是 P2 基础设施，不是查询能力）：多 root 路由、Streamable HTTP、配置分层、
发布工程（CI/跨平台验证/版本标签）。

## 16. 开放问题

1. **trait 方法解析**：v1 只按名字 + impl 块匹配；是否需要更精确的 receiver 类型推断？
2. **宏**：`macro_rules!` 生成的项是否展开？v1 不展开，可能漏边。
3. ~~**内容 hash**：用 `blake3` 还是 `sha2`？~~ 已定：`karta-index` 内置 64 位
   FNV-1a。它只用于"内容变没变"，碰撞概率与文件规模无关，不值得为此引入加密哈希
   依赖；若将来要做跨机器缓存共享，再换 `blake3`。
4. **存储格式**：JSON 便于调试；10 万节点以上是否换二进制（postcard/bincode）？
5. **多 root 路由**：一个 server 多 root，还是每 root 一个进程？前者省内存，后者隔离好。
6. **Windows 长路径**：是否需要 `\\?\` 前缀与 260 字符兼容层？
7. **权限**：只读工具默认放行；索引写 `.karta/` 是否算“写操作”？（当前不算，
   它是宿主元数据。）

## 附录：依赖表

| 依赖 | 用途 | 备注 |
|---|---|---|
| `serde`/`serde_json` | 图/清单/协议序列化 | 核心依赖 |
| `thiserror` | 错误类型 | 核心依赖 |
| `ignore` | `.gitignore` 感知的文件遍历 | 仅核心 `fs` 特性；WASM 不编译 |
| `toml` 0.9 | `karta.arch.toml` 与 Cargo/Python 清单解析 | MIT/Apache-2.0；仅 `karta-view` 的 `fs` 特性、`karta-artifacts` 清单解析与宿主 crate 使用；**不进** `karta-viz-web` 依赖树 |
| `toml_edit` 0.22（当前锁定 0.22.27） | ArchSpec v2 保真局部补丁与 Unified Diff 前的文档编辑 | MIT/Apache-2.0；`default-features=false` + `parse/display`，仅 `karta-view` 的 `fs`；MSRV 1.88 兼容，**不进** WASM；SHA-256 为纯 Rust 自实现，无新增哈希 crate |
| `oxc_resolver` 11.23.0 | TS paths/extends/references、package exports 与扩展名回溯 | MIT；**仅** `karta-artifacts`，使用纯内存 `FileSystem`，不执行构建、不读源码内容、不进四层引擎/WASM；11.24+ 的更高 MSRV 不引入 |
| `tiny_http` 0.12 | 同步只读本地 HTTP Bridge | MIT/Apache-2.0；仅 `karta-viz-server` |
| `wasm-bindgen` 0.2.120 | `VizEngine` WASM 绑定 | MIT/Apache-2.0；仅 `karta-viz-web` |
| `tree-sitter` | 语法树运行期 | `karta-treesitter` 与各语言 crate；**不进**四层引擎 crate 或 `karta-viz-web` |
| `tree-sitter-rust` | Rust 语法树 | 仅 `karta-rust` |
| `tree-sitter-javascript` / `-typescript` | JS/TS 语法树 | 仅 `karta-js` |
| `tree-sitter-python` / `-go` / `-java` / `-cpp` | 各语言语法树 | 分别仅 `karta-python` / `karta-go` / `karta-java` / `karta-cpp` |
| `sqlparser` 0.58.0 | `.sql` DDL/迁移与源码嵌入式 SQL 的 AST 解析 | **Apache-2.0**；`default-features=false` + `features=["std"]`（serde/bigdecimal/visitor/recursive-protection 全关）；**仅** `karta-artifacts` 依赖，四层引擎 crate 与 `karta-viz-web` 的依赖树里没有它 |
| `clap` | CLI 参数 | 仅 CLI |
| `notify` 8 | `karta mcp` 的原生 OS 文件事件（inotify / ReadDirectoryChangesW / FSEvents） | CC0-1.0 或 Artistic-2.0；**仅** `karta-cli` 依赖，四层引擎 crate / `karta-mcp` / `karta-viz-web` 的依赖树里没有它；不可用时查询期自动升级全量对账，不阻断启动 |
| `tempfile` | 测试临时目录 | 仅 dev |
| `react` / `react-dom` | Web 工作台组件 | MIT；仅 `web/` |
| `@xyflow/react` | 富节点关系图与交互 | MIT；仅 `web/` |
| `elkjs` 0.11 | 独立 Worker 分层布局 | EPL-2.0；仅 `web/`，为计划指定布局引擎 |
| `vite` / `typescript` | Web 构建与严格类型检查 | MIT/Apache-2.0；仅 `web/` |
| `vitest` | Web 单元测试 | MIT；仅 `web/` dev |
| `binaryen` 132 | `wasm-opt -Oz` 尺寸优化 | Apache-2.0；仅 `web/` 构建期 dev |

`tree-sitter` 只进入各语言 provider；`sqlparser` 与 `oxc_resolver` 只进入 `karta-artifacts`。
核心层与 WASM 侧不依赖语法实现、SQL 解析库或模块解析器；双 CSR、欧拉序、Tarjan 与 MFAS
均用 Rust 标准库实现。