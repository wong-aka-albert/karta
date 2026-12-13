# Karta Phase 3 实施计划：图 3 业务流程全生命周期、条件分支与状态变更闭环

> 状态：第三轮整改完成（`review.md` 第二轮 R2-H1～H6、R2-M1～M9 与 5 项 R2-P2 已全部修复并补回归；全量自验通过，等待下一轮独立复审）。
> 第三轮验证记录：workspace fmt/Clippy/test、`flow_engine` 17 项、`flow_facts_regression` 10 项、`flow_view_regression` 18 项、`icfg_regression` 19 项、`cfg_round2_regression` 4 项、`icfg_round2_regression` 10 项、`view_round2_regression` 8 项、五栈 `flow_golden` 5 项、真实 `flow_self_bootstrap`、前端 540 项与真实 ReactFlow/ELK 门禁、WASM/生产构建及依赖隔离全部通过。
> 第三轮真实仓库与浏览器验证：临时目录自举索引 344 文件、7,481 节点、25,466 边，生成 47 个流程快照；verify 16,611/16,611，arch check 为 0 违规/0 未归档。`GET /api/export` 为单决策根、11 节点/10 边/1 个可达终态，并在默认预算下诚实标记 `max_nodes` 截断；真实 `flow_cmd::run` 为 164 节点/16 个终态/1 个根，同样不超默认预算。Chrome 已逐一复验四种形态、矩阵锁定、实际连线与副作用切片，控制台无错误。
> 设计依赖：[three-core-views-design.md](three-core-views-design.md) §6 与已锁定的 ADR-1～ADR-7，以及 Phase 1（Graph Schema v3、`RouteTrie`、`graph.worker.ts`）与 Phase 2（`domain_engine`、`FileGraph`、增量 `GraphFile` 可选字段模式与三大工作台导航）基座。
> v1 / ADR-2 决策：彻底收束至顶栏「业务流程与状态（`flow`）」工作台，以统一 `BusinessFlowView` 作为唯一事实源，承载 **横泳道分支流 + Outcome Matrix（默认）/ 纵向时序 / 折叠决策路径树 / 精简副作用切片** 四种互补形态；不保留旧版 `timeline`/`topology`（仅做无条件 `Calls` 切片的 `EntryFlowView`）平行路径或历史兼容字段。
> ADR-3 / ADR-6 / ADR-7 范围与排除边界：
> 1. **Phase 3 聚焦静态业务流程全闭环**（ADR-7 黄金五栈优先：**TS/JS 前端请求发起与响应消费** + 4 大后端框架 **Rust `Axum` / Go `Gin` / Java `Spring Boot` / Python `FastAPI`**）；
> 2. **浏览器 WASM 端（ADR-3）** 在独立 `graph.worker.ts` 中优先消费 CLI/Server 预构建端点 CFG/ICFG 快照；未加载快照时透明降级为「`RequestPipelineIr` + `EffectSummaryTable` 注解的调用流」并显式标注 `analysis_mode = "degraded_summary_only"`，绝不静默丢弃副作用信息；
> 3. **明确不纳入 Phase 3 的边界**：
>    - 离线 `.scip` 精确层（`crates/karta-scip` / `--scip`）与 OTLP / AppMap / eBPF 运行期动静校准（`telemetry.rs`、Docker Compose 实测真值 CI 差分）留到 **Phase 4**（本阶段在类型中预留 `DispatchProvenance::ExactCompiler` 与校准扩展槽，零返工接入）；
>    - 其余后端框架（Actix-web / Chi / Echo / Express / Fastify / NestJS）在统一七槽位 `RequestPipelineIr` 契约下留作后续增量规则插件，不阻塞 Phase 3；
>    - 多仓库 `Project ↔ Project` 联合索引留待单仓库效果验证完成后的 Backlog（ADR-4）。

---

## 1. 进度总览（4 批次 × 10 个原子 Step）

| 批次 | Step | 核心交付内容 | 依赖前置 |
|---|---|---|---|
| **Batch 3A** | Step 1 | 流程底座纯数据模型、增量持久化与入口泛化：`RequestPipelineIr`（7 槽位）、`FlowFileFacts`/`FlowIndex`、`EXTRACTOR_VERSION: 12 → 13`、`GraphFile.flow_index` 可选持久化、`EntryKind` 置顶 HTTP/RPC/MCP/Event 入口、TS `CallsEndpoint` → `ApiEndpoint` → `HandledBy` 端到端串联 | 无 |
| **Batch 3A** | Step 2 | ADR-7 黄金五栈请求管道、DI 绑定与全局异常映射静态还原：Rust `Axum`、Go `Gin`、Java `Spring Boot`、Python `FastAPI`、TS/JS API Client + 拦截器，与 `mount.rs` 路由前缀树协同并构建有序 `ExceptionMappingTable` | Step 1 |
| **Batch 3B** | Step 3 | 五大类状态变更与事务原语提取：`karta-artifacts` 升级 SQL 事务语句 / ORM 事务传播（`sqlx` Drop 隐式回滚与 `&Pool` 逃逸、`Spring @Transactional` 7 种传播）/ Redis 官方 `COMMAND` 读写表 / MQ Outbox vs 非事务发布 / RFC 9110 外部请求幂等性 + 五语言局部 `StateMut`/`MayThrow`/逃逸过滤 | Step 1 |
| **Batch 3B** | Step 4 | 全仓 Tarjan SCC 缩点 + 单调不动点自底向上 `EffectSummaryTable`（`crates/karta-core/src/effects.rs`）：每函数 ~64 字节紧凑位掩码与池化资源表、`Must`/`May` 模态降级律、`BindScope` 局部过滤与增量脏祖先重算 | Step 3 |
| **Batch 3B** | Step 5 | `karta-core` 纯数据 `BusinessCfg` / `CfgExtractor` trait / 洋葱配对拆分（`split_onion_cfg`）与多语言按需 CFG 降级器（`crates/karta-core/src/cfg.rs` + `karta-{rust,go,java,python,js,cpp}/src/cfg.rs`） | Step 1, Step 3 |
| **Batch 3C** | Step 6 | 按需懒构建 `BusinessIcfg`、`(file_hash, fn_id)` LRU 缓存、L1–L4 多态/DI 消歧级联、四重防路径爆炸护栏（后支配点合并、纯胶水折叠、递归归约与截断副作用粘贴、SESE 折叠）与 `TxStack` 事务回滚抵消引擎（`crates/karta-core/src/icfg.rs`） | Step 2, Step 4, Step 5 |
| **Batch 3C** | Step 7 | 基于反转图 Cooper–Harvey–Kennedy 后支配树与 Ferrante CDG 的 `OutcomeMatrix` 自动生成、轻量 DNF 化简与矛盾剪枝、最近 `EarlyExitAnchor`、跨终态读写差异、反向 CDG 副作用切片与 WASM 无快照降级投影（`crates/karta-core/src/view/outcome.rs`、`view/flow.rs`） | Step 6 |
| **Batch 3C** | Step 8 | Native Bridge / CLI / MCP / WASM 全端接线与快照闭环：`karta-cli` 注入 `CfgExtractorRegistry` 与 `flow` / `--flow-snapshots`、`karta-viz-server` `/api/view/flow` 升级与源码路径逃逸防护、`karta-mcp` `entry_flow` 低 Token 决策树/Outcome Matrix + `docs/protocol.md` 同步、`karta-viz-web` 快照装载与降级 | Step 7 |
| **Batch 3D** | Step 9 | 前端扁平 `groupModelOrder` 横泳道 ELK 布局引擎（含 `elkjs 0.11.0` 实测验证与线性带投影兜底）、`OutcomeMatrixPanel` 联动高亮、`业务流程与状态` 四形态工作台 UI 与 WASM 降级横幅（`web/src/layout/flowSwimlaneLayout.ts`、`web/src/views/Flow*.tsx`、`web/src/workers/`） | Step 8 |
| **Batch 3D** | Step 10 | 核心算法单测集成套件（`flow_engine.rs`）、ADR-7 黄金五栈双场景微基准回归（`flow_golden.rs`：场景 A `GET /api/users/{id}` + 场景 B `POST /api/orders`）、前端 Vitest 真实 ELK 几何门禁（`flowSwimlaneLayout.test.ts`）与全量 DoD 验收 | Step 7, Step 9 |

---

## 2. 依赖边界与架构红线（严守 [AGENTS.md](../AGENTS.md) §3 & ADR-1～ADR-7）

1. **`karta-core` 与 `karta-viz-web` 零解析器 / 零重型依赖铁律**：
   - `karta-core` 新增 `pipeline.rs`、`effects.rs`、`cfg.rs`、`icfg.rs` 与 `view/outcome.rs` **不得引入任何新第三方 crate**；全部使用标准库集合（确定性 `BTreeMap`/`BTreeSet` 与有序数组）及既有 `serde`/`serde_json`。
   - `karta-core` 中**绝对禁止**出现 `tree-sitter`、`sqlparser`、`oxc_resolver`、任何语言语法节点种类字符串或异步运行时。
   - `sqlparser`（`0.58`，Apache-2.0）与 `oxc_resolver`（MIT）继续严格隔离在 `karta-artifacts` 内部；`karta-viz-web` 继续以 `--no-default-features` 编译 `wasm32-unknown-unknown`，依赖树零 `fs`、`toml`、`toml_edit`、`sqlparser`、`oxc_resolver`、tree-sitter、`ignore` 与系统时钟。
2. **宿主与语言解析器的依赖反转（`CfgExtractorRegistry`）**：
   - 保持 [AGENTS.md](../AGENTS.md) §3 既有依赖拓扑：`karta-viz-server`（[Cargo.toml](../crates/karta-viz-server/Cargo.toml)）与 `karta-mcp`（[Cargo.toml](../crates/karta-mcp/Cargo.toml)）**不直接依赖六个语言 crate**（`karta-rust`/`karta-js`/`karta-python`/`karta-go`/`karta-java`/`karta-cpp`）；
   - 六门语言 crate **彼此零依赖**，各自实现 `karta_core::CfgExtractor` trait；
   - `karta-cli`（[main.rs](../crates/karta-cli/src/main.rs)）继续作为统一装配点，在启动 `karta viz`、`karta mcp` 与 `karta flow` 时注入 `Arc<CfgExtractorRegistry>`（若内嵌库调用方或测试未注入 `CfgExtractorRegistry`，服务平滑降级为 `RequestPipelineIr` + `EffectSummaryTable` 摘要模式而不崩溃）。
3. **`karta-treesitter` 纪律不可突破**：
   - [crates/karta-treesitter/src/lib.rs](../crates/karta-treesitter/src/lib.rs) 当前 149 行，只允许极少量通用 AST 位置/子节点/文本原语（如字节范围 `byte_range`、按字段取子节点），**非测试源码必须始终 ≤ 250 行**，严禁出现语言名、`karta_core::Language` 分支或 AST 节点种类字符串。
4. **两段式冷热分离与源码安全读取纪律**：
   - 冷索引期（`karta index` / `--auto-index` / `--watch`）**只提取** `RawEffect`、`MayThrow`、DI/管道绑定，并运行全仓 Tarjan SCC 计算紧凑 `EffectSummaryTable` 与 `FlowIndex`（`SCHEMA_VERSION` 保持 `3`，在 `GraphFile` 以 `#[serde(default)]` 追加可选 `flow_index: Option<FlowIndex>`，并递增 `EXTRACTOR_VERSION: 12 → 13` 自动触发重建）；**绝不**在全仓索引期生成或落盘所有函数的完整 CFG；
   - 查询期仅对目标端点通过静态调用锥体定位的可达文件（通常 3–55 个文件）按需调用 `CfgExtractor`，并存入按 `(file_hash, fn_id)` 键控的内存 LRU 缓存；Native 端读盘必须校验 `fs::canonicalize` 后位于工作区 `root` 内并限制单文件体积，拒绝 `..`/符号链接逃逸；
   - 不执行任何被索引仓库代码或构建脚本（§10）。
5. **前端横泳道 ELK `0.11.0` 铁律**：
   - [web/package.json](../web/package.json) 当前锁定 `"elkjs": "^0.11.0"`；正如 Phase 1/2 已验证规则，**严禁**对横泳道使用 `INCLUDE_CHILDREN` 嵌套泳道父容器——否则跨泳道往返（`Domain → Data & Cache → Domain`）会在 ELK 父图产生二元环导致整边外绕 2 倍，且 `0.11.x` 在嵌套容器下启用 `considerModelOrder` 会崩溃；
   - 横泳道一律采用**扁平有向图 + `elk.direction: RIGHT` + `groupModelOrder` + `MODEL_ORDER` 破环 + `FIXED_SIDE` 端口约束**；同时在 Step 9 建立真实 `elkjs` Vitest 门禁，若 `elkjs 0.11.x` 对部分 `groupModelOrder` 选项表现受限，则内建确定性垂向带投影后处理兜底确保 Y 带严格有序、零重叠。
6. **严守 [AGENTS.md](../AGENTS.md) §5 / §7**：
   - 全仓库库代码 `#![forbid(unsafe_code)]`，生产路径 **0 `unwrap()`/`expect()`**，核心层不 `println!`/`eprintln!`，全部输出排序稳定（不依赖 `HashMap` 迭代顺序）；
   - 中文注释与文件顶部模块结构说明；**严禁**在文档、代码注释、测试夹具或 commit 中出现任何私有参考仓库名称、路径、URL 或作者名。

---

## 3. 批间并行依赖图

```mermaid
flowchart LR
  subgraph B3A["Batch 3A：入口泛化与管道 IR"]
    S1["Step 1: FlowIndex 与入口泛化"]
    S2["Step 2: 黄金五栈管道与异常映射"]
  end

  subgraph B3B["Batch 3B：副作用摘要与轻量 CFG"]
    S3["Step 3: 五类状态变更与事务原语"]
    S4["Step 4: Tarjan SCC 摘要表"]
    S5["Step 5: CfgExtractor 与多语言 CFG"]
  end

  subgraph B3C["Batch 3C：ICFG、Outcome 与全端协议"]
    S6["Step 6: 懒 ICFG、多态消歧与回滚抵消"]
    S7["Step 7: 后支配树 Outcome Matrix 与投影"]
    S8["Step 8: CLI / Bridge / MCP / WASM 接线"]
  end

  subgraph B3D["Batch 3D：前端四形态与五栈门禁"]
    S9["Step 9: 横泳道 ELK 与四形态工作台 UI"]
    S10["Step 10: 五栈微基准与 Vitest 几何门禁"]
  end

  S1 --> S2
  S1 --> S3
  S3 --> S4
  S1 --> S5
  S3 --> S5
  S2 --> S6
  S4 --> S6
  S5 --> S6
  S6 --> S7
  S7 --> S8
  S8 --> S9
  S7 --> S10
  S9 --> S10
```

> 并行提示：Batch 3A 完成后，**Step 2（五栈管道还原）** 与 **Step 3（五类副作用原语）** 可完全并行；**Step 4（Tarjan SCC 摘要）** 与 **Step 5（多语言按需 CFG）** 依赖 Step 3 后亦可并行；Batch 3D 中 **Step 9（前端 UI）** 与 **Step 10（五栈黄金微基准夹具搭建）** 可同步推进。

---

## 4. 逐 Step 详细技术规格

### Batch 3A：入口泛化、七槽位管道 IR 与框架管道还原

#### Step 1：流程底座纯数据模型、增量持久化与入口泛化

- **改动 / 新建文件**：
  - 新建 `crates/karta-core/src/pipeline.rs`
  - [crates/karta-core/src/extract.rs](../crates/karta-core/src/extract.rs)
  - [crates/karta-core/src/manifest.rs](../crates/karta-core/src/manifest.rs)（`EXTRACTOR_VERSION: 12 → 13`）
  - [crates/karta-core/src/store.rs](../crates/karta-core/src/store.rs)（`GraphFile` 追加可选 `flow_index: Option<FlowIndex>`，保持 `SCHEMA_VERSION = 3`）
  - [crates/karta-core/src/graph.rs](../crates/karta-core/src/graph.rs)（`Graph` 挂载可选 `flow_index: Option<FlowIndex>`）
  - [crates/karta-core/src/index.rs](../crates/karta-core/src/index.rs)（支持按文件缓存与合并 `FlowFileFacts`）
  - [crates/karta-core/src/view/flow.rs](../crates/karta-core/src/view/flow.rs)（入口发现与入口节点校验泛化）
  - [crates/karta-core/src/lib.rs](../crates/karta-core/src/lib.rs)
- **核心数据结构与入口规则**：
  1. **`FileFragment` 扩展**：在 [extract.rs](../crates/karta-core/src/extract.rs) 中向 `FileFragment` 追加 `pub flow_facts: FlowFileFacts`（带 `#[serde(default)]`），用于在单遍扫描及制品补充阶段顺带记录：
     - `raw_effects: Vec<RawEffect>`（函数局部直接副作用）；
     - `may_throw: Vec<MayThrowFact>`（函数内抛出的错误类型/状态提示）；
     - `di_bindings: Vec<DiBinding>`（接口/Trait 到实现或 `@Bean`/`Depends`/`with_state` 绑定）；
     - `middlewares: Vec<MiddlewareBinding>`（路由中间件/守卫/拦截器挂载）；
     - `exception_mappings: Vec<ExceptionMapping>`（全局与局部异常处理映射）；
     - `frontend_clients: Vec<ClientInterceptorFact>`（前端 HTTP 客户端实例及请求/响应拦截器）。
  2. **七槽位 `RequestPipelineIr` 与入口泛化**：
     ```rust
     #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
     #[serde(rename_all = "snake_case")]
     pub enum PipelineSlot {
         PreRouting,       // ASGI Middleware / Servlet Filter / Echo Pre
         RouteMatch,       // 路由匹配与 404/405 兜底，决定 Axum route_layer 触发范围
         PreGuard,         // 鉴权/限流/NestJS Guard/Spring preHandle/FastAPI Depends 前置
         PreTransform,     // 请求体解析与校验（Pydantic 422 / RequestBodyAdvice）
         HandlerCore,      // 核心 Handler（受 AOP / @Around / Onion 包裹）
         PostTransform,    // 响应序列化/Interceptor 后置/Spring postHandle/onSend
         TeardownAndAsync, // Spring afterCompletion / FastAPI scope="request" yield 清理 / BackgroundTasks
     }

     #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
     #[serde(rename_all = "snake_case")]
     pub enum EntryKind {
         HttpEndpoint,   // ApiEndpoint (endpoint:http:...)
         RpcEndpoint,    // ApiEndpoint (endpoint:rpc:...)
         McpEndpoint,    // ApiEndpoint (endpoint:mcp:...)
         EventChannel,   // EventChannel (event:...)
         HandlerPattern, // 未绑定端点节点时的 Handler 函数模式
         BinaryMain,     // main / CLI 入口
         PublicApiRoot,  // 无生产调用方的公共 API 函数
     }
     ```
  3. **打破 `Function`/`Method` 入口硬限制并打通 TS 前端串联**：
     - [view/flow.rs](../crates/karta-core/src/view/flow.rs) 的 `discover_entry_points` 与 `entry_flow_view` 解除 `!matches!(node.kind, NodeKind::Function | NodeKind::Method)` 硬拦截，全面接纳 `NodeKind::ApiEndpoint` 与 `NodeKind::EventChannel`；
     - **置顶优先级排序**：`HttpEndpoint` → `RpcEndpoint` → `McpEndpoint` → `EventChannel` → `HandlerPattern` → `BinaryMain` → `PublicApiRoot`，解决用户打开入口页找不到 HTTP API 的核心痛点；
     - 当选中 `ApiEndpoint` 入口时，若图中存在前端 TS/JS 发起侧经 `Relation::CallsEndpoint` 连向该端点的调用者，支持参数 `include_callers: bool`（默认 `true`），把「前端发起函数（含请求/响应拦截器）→ `CallsEndpoint` → `ApiEndpoint` → `HandledBy` → 后端管道/Handler」拼成一条完整端到端业务流。
  4. **增量缓存协同**：
     - 在 [index.rs](../crates/karta-core/src/index.rs) 的 `FileCache` / `IndexManifest` 中持久化各未变更文件的 `FlowFileFacts`（如同现有的 `mounts` 持久化机制），增量重建仅重采变更文件，合并后执行一次全仓管道归并与摘要重算，写入 `GraphFile.flow_index`。
- **单测 / 验收点**：
  - `discover_entry_points` 对含 HTTP 端点、Event 通道与普通函数的图稳定置顶 `HttpEndpoint`；
  - 从 `endpoint:http:GET:/api/users/{param}` 发起查询不再报错，能同时解析前端 TS `CallsEndpoint` 调用方与后端 `HandledBy` 处理函数；
  - 增量重建复用未改文件的 `FlowFileFacts`，输出与全量构建字节一致。

---

#### Step 2：ADR-7 黄金五栈请求管道、DI 绑定与全局异常映射静态还原

- **改动 / 新建文件**：
  - 新建 `crates/karta-artifacts/src/pipeline/mod.rs`
  - 新建 `crates/karta-artifacts/src/pipeline/axum.rs`
  - 新建 `crates/karta-artifacts/src/pipeline/gin.rs`
  - 新建 `crates/karta-artifacts/src/pipeline/spring.rs`
  - 新建 `crates/karta-artifacts/src/pipeline/fastapi.rs`
  - 新建 `crates/karta-artifacts/src/pipeline/ts_client.rs`
  - [crates/karta-artifacts/src/lib.rs](../crates/karta-artifacts/src/lib.rs)（新增或集成进 `ContractExtractor::enrich_source`，保持注册名稳态口径并借 `EXTRACTOR_VERSION = 13` 刷新缓存）
  - [crates/karta-artifacts/src/routes.rs](../crates/karta-artifacts/src/routes.rs) & [crates/karta-core/src/mount.rs](../crates/karta-core/src/mount.rs)（挂载点同步传递作用域中间件与路由顺序）
- **五栈精确执行语义与 DI/异常还原规则**：
  1. **Rust `Axum` / Tower（`axum.rs`）**：
     - 还原 `Router::layer(...)` **反转洋葱序**（同一 Router 上后调用 `.layer()` 的位于最外层，先入栈、后出栈）vs `tower::ServiceBuilder::new().layer(a).layer(b)` **正序**（`a` 外层、`b` 内层）；
     - 区分 `.layer(...)`（路由未命中也经过，如 CORS/Tracing）与 `.route_layer(...)`（仅作用在此前已注册路由，404 不经过，避免鉴权 `route_layer` 把 404 错转为 401）；
     - 识别 `middleware::from_fn` / `from_fn_with_state` 作为包裹中间件候选（续体标记 `next.run`）；
     - 识别 `HandleErrorLayer` 与 Handler/Err 实现 `IntoResponse` 的状态码分支映射，写入 `ExceptionMapping`；
     - 追踪 `Router::with_state(...)` 注入的状态类型绑定。
  2. **Go `Gin`（`gin.rs`）**：
     - 识别 `gin.Default()` 隐式预置 `[Logger, Recovery]`（位于 `PreRouting`/`PreGuard`）；
     - 沿 `router.Use(...)` → `group := router.Group(prefix); group.Use(...)` → 单路由内联 `GET(path, mw1, mw2, handler)` 收集按**声明正序**排列的 `HandlersChain`（严格遵守 `Use()` 只作用于其后注册的路由）；
     - 中间件体内部标注 `c.Next()` 续体点（拆出 LIFO 后置段），识别 `c.Abort()` / `c.AbortWithStatus*()` / `c.IsAborted()` 规则（明确标注：`c.Abort()` 置位而不自动 `return`，上游中间件 `c.Next()` 之后未检查 `!c.IsAborted()` 的代码仍会执行）；
     - 识别 `c.Error(err)` 挂载错误与前置错误处理中间件在 `c.Next()` 后的集中状态码转换；
     - 采集 `wire.Build(...)` / `wire_gen.go` 与 `New*` 手动构造装配进入 `DiBinding`。
  3. **Java `Spring Boot`（`spring.rs`）**：
     - 按官方文档精确顺序组装 7 槽位：Servlet `Filter`（`OncePerRequestFilter`、Spring Security 链、`@Order` 排序）→ `HandlerInterceptor.preHandle`（正序）→ `@InitBinder` / `RequestBodyAdvice`（`PreTransform`）→ Spring AOP 代理（`@Around` 前 → `@Before`；**显式豁免同类内 `this.method()` 自调用绕过代理**）→ Controller / Service → AOP 后置（`@AfterReturning` / `@AfterThrowing` / `@After` / `@Around` 后）→ `HandlerInterceptor.postHandle`（逆序，且标注 Controller 抛异常时**完全跳过 `postHandle`**）→ `HandlerInterceptor.afterCompletion`（逆序，且仅针对之前返回 `true` 的拦截器执行）→ Filter 后置；
     - 扫描 `@ControllerAdvice` / `@RestControllerAdvice`、`@ExceptionHandler(...)`、`@ResponseStatus(...)` 与控制器局部 `@ExceptionHandler`，按 Spring `HandlerExceptionResolver` 优先级构建 `ExceptionMappingTable`；
     - 扫描 `@Service`/`@Repository`/`@Component`/`@Bean`/`@Primary`/`@Qualifier` 构建接口到非测试 Bean 的 `DiBinding`。
  4. **Python `FastAPI`（`fastapi.rs`）**：
     - 还原 `app.add_middleware(...)` 与 `@app.middleware("http")` 的 **ASGI 逆序 LIFO 栈**（后添加在最外层）；
     - 显式生成 `PreTransform` 槽位的 **Pydantic 参数校验守卫**（失败短路至 `422 Unprocessable Entity`）；
     - 沿 `APIRouter(dependencies=[Depends(...)])`、路由 `dependencies=[Depends(...)]` 与参数 `Depends(fn)` 展开依赖树（含请求内缓存去重）：区分 `Depends(fn)` 默认 `scope="request"`（`yield` 清理放在响应发送与中间件出栈**之后** `TeardownAndAsync` 槽位）与显式 `Depends(fn, scope="function")`（清理在响应发送**之前** `PostTransform` 槽位），以及 `yield` 内 `try ... except` 捕获 Handler 异常的路径；
     - 扫描 `@app.exception_handler(ExcType)` 与 `HTTPException(status_code=...)` 构建异常映射。
  5. **TS/JS 前端请求与拦截器（`ts_client.rs` + 扩展 [clients.rs](../crates/karta-artifacts/src/clients.rs)）**：
     - 扫描 `axios.create(...)` 实例、`*.interceptors.request.use(onFulfilled, onRejected)` 与 `*.interceptors.response.use(onFulfilled, onRejected)`，按实例挂接为 `PreGuard`/`PreTransform`（注入 Auth Header）与 `PostTransform`（401 刷新 Token / 错误统一转译）前端阶段；
     - 扫描封装 `fetch` 函数中的 `!res.ok` / `res.status === 401|404` 响应分支，补全「Frontend Caller → Request Interceptor → `CallsEndpoint` → Backend Endpoint → Response Interceptor」前端闭环。
  6. **全仓路由管道组装（`karta-core/src/pipeline.rs`）**：
     - 扩展 `mount::apply` 协同传递子路由绑定；输入端点 ID、路由注册点及 `FlowIndex`，确定性输出该端点的有序 `RequestPipelineIr`（包含各槽位已绑定中间件、挂载顺序索引、触发作用域及可用异常处理器）。
- **单测 / 验收点**：
  - Axum 双层嵌套：`router.route("/items", ...).route_layer(auth).layer(trace)` 产出的入栈顺序严格为 `trace(Pre) → RouteMatch → auth(Pre) → Handler → auth(Post) → trace(Post)`，且 404 不经过 `auth`；
  - Gin：`Default() + group.Use(auth)` 产出的顺序为 `Logger → Recovery → auth → handler → Recovery(after) → Logger(after)`，正确标记 `c.Abort()` 后的 `c.IsAborted()` 检查；
  - Spring Boot：同时含 `Filter`、`HandlerInterceptor`、`@Aspect`、`@RestControllerAdvice` 时生成全部 7 槽位顺序与异常跳过 `postHandle` 标记；
  - FastAPI：后注册 `MiddlewareB` 包裹先注册 `MiddlewareA`；区分 `scope="request"` 与 `scope="function"` 的 `yield` 清理位置。

---

### Batch 3B：五大类状态变更、自底向上摘要与按需轻量 Business CFG

#### Step 3：五大类状态变更与事务原语提取

- **改动 / 新建文件**：
  - [crates/karta-artifacts/src/sql.rs](../crates/karta-artifacts/src/sql.rs)（基于 `sqlparser = "0.58"` AST 扩展 `BEGIN`/`START TRANSACTION`/`COMMIT`/`ROLLBACK`/`SAVEPOINT`）
  - [crates/karta-artifacts/src/orm.rs](../crates/karta-artifacts/src/orm.rs) & [crates/karta-artifacts/src/embedded.rs](../crates/karta-artifacts/src/embedded.rs)（覆盖 `sqlx`、`diesel`、`sea-orm`、`database/sql`、`gorm`、`ent`、`Spring JPA/@Transactional`、`SQLAlchemy`、`Prisma/TypeORM/Drizzle`）
  - 新建 `crates/karta-artifacts/src/cache.rs`（Redis / Memcached 官方命令读写矩阵）
  - [crates/karta-artifacts/src/events.rs](../crates/karta-artifacts/src/events.rs)（区分普通 `EventEmit` 与 Transactional Outbox，如 Spring Modulith `event_publication` 表或 `@ApplicationModuleListener`）
  - [crates/karta-artifacts/src/clients.rs](../crates/karta-artifacts/src/clients.rs)（增加 Go `net/http` / Java `RestTemplate`·`WebClient`·`Feign` / Python `httpx`·`requests` / gRPC Stub，并按 RFC 9110 §9.2 标定读写与幂等性）
  - [crates/karta-rust/src/walk.rs](../crates/karta-rust/src/walk.rs)、[crates/karta-go/src/walk.rs](../crates/karta-go/src/walk.rs)、[crates/karta-java/src/walk.rs](../crates/karta-java/src/walk.rs)、[crates/karta-python/src/walk.rs](../crates/karta-python/src/walk.rs)、[crates/karta-js/src/walk.rs](../crates/karta-js/src/walk.rs)（采集局部 `StateMut` 与 `MayThrow`，并剔除函数内新分配局部对象的写入）
- **五大类状态变更检测规格**：
  1. **SQL / ORM 与事务语义（`DbRead` / `DbWrite` / `TxBegin` / `TxCommit` / `TxRollback` / `TxSavepoint`）**：
     - **Rust `sqlx`**：识别 `pool.begin().await`（`TxBegin`）、`tx.begin().await`（`TxSavepoint`）、`tx.commit().await`（`TxCommit`）、`tx.rollback().await`（`TxRollback`）；记录写入绑定的执行器变量名——若函数在事务作用域内直接对 `&pool` 而非 `&mut *tx` 执行写操作，标记 `tx_escaped: true`（即使事务回滚该写操作仍已提交）；若事务变量绑定后存在未调 `commit()` 的 `?`/early-return 分支，在 Step 6 自动生成 `ImplicitDropRollback`；
     - **Java `Spring @Transactional`**：抽取 `propagation`（7 种全部建模：`REQUIRED`、`REQUIRES_NEW`、`NESTED`、`MANDATORY`、`NEVER`、`NOT_SUPPORTED`、`SUPPORTS`）、`rollbackFor` / `noRollbackFor`；标注“默认仅对未受检异常（`RuntimeException`/`Error`）回滚，受检异常不回滚”及“同类内自调用绕过事务代理”。
  2. **Redis / Memcached 缓存（`CacheRead` / `CacheWrite` / `CacheInvalidate`）**：
     - 依据 Redis 官方 `COMMAND` readonly/write 标志与 ACL 类别内置跨客户端（`redis-rs`、`go-redis`、`ioredis`/`node-redis`、`Jedis`/`Lettuce`、`redis-py`）映射字典：
       - 只读：`GET`, `MGET`, `HGET`, `HGETALL`, `EXISTS`, `SISMEMBER`, `ZSCORE`, `TTL`, `LLEN` → `CacheRead`；
       - 写入：`SET`, `SETEX`, `PSETEX`, `SETNX`, `HSET`, `INCR`, `DECR`, `INCRBY`, `ZADD`, `LPUSH`, `RPUSH`, `SADD`, `PUBLISH`, 未标 `no-writes` 的 `EVAL`/`EVALSHA` → `CacheWrite`；
       - 失效：`DEL`, `UNLINK`, `FLUSHDB`, `FLUSHALL`, `EXPIRE`, `PEXPIRE`, `HDEL` → `CacheInvalidate`。
  3. **MQ / 异步事件（`EventEmit { broker, topic, transactional_outbox }`）**：
     - 结合事务上下文与已知 Outbox 表/注解（如 `event_publication`、同事务内先写 Outbox 表），设置 `transactional_outbox: bool`，决定回滚路径上是随 DB 一并回滚还是触发不可逆风险。
  4. **外部 HTTP / RPC（`ExternalRead` / `ExternalWrite { target, idempotent }`）**：
     - 按 **RFC 9110 §9.2**：`GET`/`HEAD`/`OPTIONS`/`TRACE` → `ExternalRead`；`PUT`/`DELETE` → `ExternalWrite { idempotent: true }`；`POST`/`PATCH` → `ExternalWrite { idempotent: false }`；gRPC 按只读方法前缀（`Get`/`List`/`Check`/`Watch`）vs 写入方法区分。
  5. **内存 / `&mut` / 内部可变性 / 上下文与 Session 修改（`StateMut { scope, target }`）**：
     - **逃逸判别（参考 Salcianu–Rinard）**：修改函数体内新构造局部对象（如 `let mut buf = ...; buf.push(...)`）视为纯计算直接忽略，仅记录写入 `Param` / `SelfField` / `GlobalStatic` / `ReqContext` / `Session`；
     - **Rust 专项**：除 `&mut self`/`&mut T` 参数字段写外，检测 `RefCell::borrow_mut`、`Cell::set`/`replace`、`Mutex::lock`、`RwLock::write`、`Atomic*::store/fetch_*` 与 `UnsafeCell`（因 `&self` 仍可能写共享状态）；
     - **Go/TS/Java/Python**：Go 指针接收者字段写、`c.Set(...)`、`context.WithValue`；TS `req.* =`、`res.locals.* =`；Java `HttpSession.setAttribute`、`ThreadLocal.set`、setter/字段赋；Python `request.state.* =`、`self.* =`。
- **单测 / 验收点**：
  - `sqlx` `pool.begin()` + `&mut *tx` vs 误用 `&pool` 均准确识别，缺失 `commit` 路径标记待推断隐式 Drop 回滚；
  - Redis `HGET` 判 `CacheRead`、`SETEX` 判 `CacheWrite`、`DEL` 判 `CacheInvalidate`；
  - Rust `&self` 方法调用 `self.cache.borrow_mut().insert(...)` 准确识别为 `StateMut(SelfField)`，而函数内局部 `Vec::push` 被过滤不产生副作用噪音。

---

#### Step 4：全仓 Tarjan SCC 缩点 + 单调不动点自底向上 `EffectSummaryTable`

- **改动 / 新建文件**：
  - 新建 `crates/karta-core/src/effects.rs`
  - [crates/karta-core/src/graph.rs](../crates/karta-core/src/graph.rs) & [crates/karta-core/src/store.rs](../crates/karta-core/src/store.rs)（`FlowIndex` 持有一个全局 `EffectSummaryTable`）
  - [crates/karta-core/src/lib.rs](../crates/karta-core/src/lib.rs)
- **紧凑数据结构与不动点算法**：
  1. **每函数 ~64 字节核心摘要 + 池化资源索引**：
     ```rust
     #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
     #[serde(rename_all = "snake_case")]
     pub enum EffectModality {
         Must, // 从入口到所有正常出口支配路径上必发生
         May,  // 位于条件分支或仅部分多态候选上
     }

     /// 位掩码常量：bit0..=15 为 Must 掩码，bit16..=31 为 May 掩码（涵盖 DB R/W、Tx、Cache R/W/Del、MQ Outbox/NonOutbox、Ext R/W、StateMut 等）
     #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
     pub struct CompactEffectSummary {
         pub symbol_id: u32,        // 函数在表中的紧凑索引
         pub must_bits: u32,
         pub may_bits: u32,
         pub mutated_params: u16,   // 入参/self 被写索引位掩码
         pub tx_flags: u16,         // TxPropagation + HasRollbackRisk 等位
         pub scc_id: u32,
         pub is_pure_utility: bool, // 无副作用、无外部早退与业务异常的纯辅助函数
         pub resource_range: (u32, u32), // 指向共享 ResourcePool 切片 [start..end]
     }
     ```
  2. **Tarjan SCC 缩点 + 逆拓扑单调不动点迭代**：
     - 在全仓 `Production` 作用域调用图（融合源码 `Calls` 与静态确定的 DI 绑定边）上运行 Tarjan 强连通分量缩点；
     - 按逆拓扑序（先叶被调者、后上层调用者）遍历每个 SCC；分量内做单调不动点迭代：
       - 若调用点位于条件分支内或对应边是多态候选（非单目标），被调者的 `Must` 摘要在并入调用者时强制降格为 `May`；
       - 通过 `BindScope` 仅保留写到调用者入参、`self` 或全局/外部资源的副作用，剔除被调者局部不逃逸变更；
       - 因为去重后的 `(EffectBit, ResourceId)` 集合构成有限高度半格，且传递函数单调，算法保证在有限轮收敛，输出按字典序稳定排序。
  3. **增量更新**：单文件修改时，仅重跑该文件函数所属 SCC 及其逆调用图可到达的上游祖先 SCC，而不重算无关子图。
- **单测 / 验收点**：
  - 构造 A→B（条件分支内调 C 写表）→D（必经路径读缓存）调用链：验证 `C` 汇总给 `B` 时从 `Must` 降格为 `May`，且直调 `D` 在 `A` 中保持 `Must`；
  - 构造互递归 `f ↔ g` 写不同两张表：Tarjan SCC 不动点收敛且不遗漏任一表写副作用；
  - 10,000 函数合成摘要表总内存实测控制在预设上限（≤ 5 MB）且迭代耗时稳定。

---

#### Step 5：`karta-core` 纯数据 `BusinessCfg` / `CfgExtractor` trait 与多语言按需 CFG 降级器

- **改动 / 新建文件**：
  - 新建 `crates/karta-core/src/cfg.rs`
  - 新建 `crates/karta-rust/src/cfg.rs`、`crates/karta-go/src/cfg.rs`、`crates/karta-java/src/cfg.rs`、`crates/karta-python/src/cfg.rs`、`crates/karta-js/src/cfg.rs`、`crates/karta-cpp/src/cfg.rs`（仅 15–30 行轻量适配使 trait 全语言覆盖），并在各 crate `lib.rs` 导出 `Extractor` 同时实现 `CfgExtractor`
  - [crates/karta-treesitter/src/lib.rs](../crates/karta-treesitter/src/lib.rs)（按需增加极薄原语 `byte_range` / `child_by_field`，严格保持总非测试行 ≤ 250 行且零语言/AST 常量）
  - [crates/karta-core/src/lib.rs](../crates/karta-core/src/lib.rs)
- **`BusinessCfg` 与 `CfgExtractor` 核心设计**：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
  #[serde(rename_all = "snake_case")]
  pub enum BranchSemantic {
      AuthCheck,  // 鉴权/Token/权限校验
      Guard,      // 限流/前置卫语句/参数校验
      CacheCheck, // 缓存命中判断
      NullCheck,  // Option/Nullable/Err 判断
      BizRule,    // 业务规则/库存/余额/状态机分支
      ErrorCheck, // 显式错误检查（Go if err != nil 等）
  }

  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(rename_all = "snake_case")]
  pub enum CfgNodeKind {
      Entry,
      ActionBlock,    // 折叠纯局部计算的业务操作块
      CallSite,       // 函数/方法/接口调用点（含接收者表达式线索与实参线索）
      BranchHead,     // 条件分支菱形
      LoopHeader,     // SESE 循环头
      EffectPrim,     // 直接可见的副作用/事务原语（DB/Redis/MQ/HTTP/StateMut）
      Continuation,   // 中间件续体点（next.run / c.Next / chain.doFilter / call_next / yield）
      EarlyExit,      // 显式早退 return / raise / throw / Err(?)
      NormalExit,     // 正常返回终态
      ExceptionExit,  // 未捕获异常出口
      OpaqueStep,     // 未覆盖复杂语法安全降级占位节点（永不崩溃或跳过）
  }

  pub trait CfgExtractor: Send + Sync {
      fn language(&self) -> Language;
      fn lower_business_cfg(
          &self,
          file: &SourceFile<'_>,
          fn_spans: &[FnCfgTarget],
      ) -> Result<Vec<BusinessCfg>>;
  }
  ```
  - **六语言核心降级规约**（借鉴 Semgrep IL 降级与 CodeQL 无节点分裂原则）：
    1. **可读谓词归一化**：剥离多余括号，将 `cache.get(id).is_some()` / `cached != null` 归一化为 `cache_hit?`，将 `user.is_none()` / `user == nil` 归一化为 `user_found?` / `user == None`，并分类为 `BranchSemantic`；
    2. **Rust (`karta-rust/src/cfg.rs`)**：`try_expression` (`expr?`) 展开为隐式二分支节点（`Ok/Some` 沿主干，`Err(e)/None` 连出 `EarlyExit(PropagateError)` 并带类型线索）；`let Ok/Some(...) = ... else { return ... }` 与 `match` 错误臂直接连向早退终态；
    3. **Go (`karta-go/src/cfg.rs`)**：识别 `v, err := call(); if err != nil { return ..., err }` 惯用法，**自动折叠为紧凑的「调用点 + 失败早退分叉」**防止满屏碎菱形；对 `defer` 语句维护局部 LIFO 栈，在函数所有 `return` 出口前逆序挂接含副作用的清理节点（如 `defer tx.Rollback()`、`defer mu.Unlock()`）；
    4. **Java / Python / TS (`karta-{java,python,js}/src/cfg.rs`)**：`try/catch/except/finally` 与 `await` **严禁节点分裂**——`try` 块内所有显式 `throw`/`raise` 与 `MayThrow` 调用连出 `ExceptionEdge` 指向匹配 `catch`/`except` 分支，`finally` 作为单副本后置块挂接在正常出口与异常出口汇合之后；
    5. **SESE 循环区域**：`for`/`while`/`loop`/`.forEach`/`.map` 抽象为包含 `LoopHeader`、单次展开循环体、标记 `is_back_edge = true` 的回边及 `LoopExit` 边的单入口单出口 Hammock 块；
    6. **洋葱拆分纯函数（`split_onion_cfg`）**：在 `karta-core/src/cfg.rs` 实现语言无关拆分算法——给定包含 `Continuation` 节点的中间件 `BusinessCfg`，将其从 `Continuation` 处拆为 `PrePhase`（含到 `EarlyExit` 的短路出口）与 `PostPhase`（接收上游响应/异常回流）。
- **单测 / 验收点**：
  - `karta-treesitter/src/lib.rs` 静态行数核查 `<= 250` 行且零语言名/AST 常量；
  - 五语言 CFG 单测：验证 Rust `?`、`let ... else`；Go `if err != nil` 折叠与 `defer` LIFO 逆序挂接；Java/Python/TS `try/catch/finally` 单副本无指数膨胀；未支持宏/语法安全落成 `OpaqueStep`；
  - `split_onion_cfg` 对包含续体前鉴权早退与续体后审计日志的中间件正确产出 `PrePhase`（带早退分叉）和 `PostPhase`。

---

### Batch 3C：跨过程 ICFG、多态消歧、回滚抵消、Outcome Matrix 与全端协议

#### Step 6：按需懒构建 `BusinessIcfg`、LRU 缓存、多态消歧与事务回滚抵消

- **改动 / 新建文件**：
  - 新建 `crates/karta-core/src/icfg.rs`
  - [crates/karta-core/src/lib.rs](../crates/karta-core/src/lib.rs)
- **核心引擎规格**：
  1. **按需源码供应 trait 与 `(file_hash, fn_id)` LRU 缓存**：
     - 在 `karta-core` 定义纯数据 `SourceSlice { path, hash, language, source }` 与 `pub trait SourceReader { fn read_source(&self, rel_path: &str) -> Result<Option<SourceSlice>>; }`（仅在 `cfg.rs`/`icfg.rs` 注入；Native 实现放在宿主或 `#[cfg(feature = "fs")]`，WASM 无磁盘读取）；
     - `LazyCfgCache` 以 `(file_hash: String, fn_id: String)` 为键，默认容量 256 函数；命中缓存直接复用，文件变更 `file_hash` 改变自然失效。
  2. **五级多态与 DI 消歧级联（L0 预留，Phase 3 实现 L1–L4）**：
     - `DispatchProvenance`: `ExactCompiler`（Phase 4 预留） / `DiContainerBound`（L1） / `LocalTypeInferred`（L2） / `RtaInstantiated`（L3） / `UnresolvedDynamic`（L4）；
     - **L1 (`DiContainerBound`)**：查 `FlowIndex.di_bindings`（Spring `@Service`/`@Bean`/`@Qualifier`/`@Primary` + `@Aspect` 且豁免同类 `this.foo()` 自调用、FastAPI `Depends`、Axum `with_state`、Go `wire`）；唯一生产绑定直接单目标展开；
     - **L2 (`LocalTypeInferred`)**：在当前函数 `BusinessCfg` 内跑单趟前向局部类型传播（变量注解、`Struct::new`/`new Foo()`/`&Impl{}`、接收者字段类型）；
     - **L3 (`RtaInstantiated`)**：CHA 实现集（`Implements`/`Inherits`）与**全仓生产代码（剔除 `EdgeScope::Test` / Mock）中实际构造或注册的类型集合**求交集；候选 `<= 3` 展开为 `DynamicDispatch` 虚线候选分支；`> 3` 折叠为聚合 `PolymorphicGateway` 节点；
     - **L4 (`UnresolvedDynamic`)**：遇到反射（`Class.forName`、`importlib`）、高阶未知回调，显式生成 `DynamicSink` 警告节点（等待 Phase 4 OTel 校准补齐）。
  3. **防路径爆炸四重护栏**：
     - **后支配汇合点图态合并**：不沿分支指数复制后续子图；
     - **纯胶水与工具函数自动折叠**：结合 `EffectSummaryTable`——凡 `is_pure_utility == true`（副作用为空且无外部早退/业务异常分支）的函数，默认折叠为调用块内单行标注 `folded_pure: true`，并允许按 `expanded_fn_ids: BTreeSet<String>` 按需展开；
     - **上下文预算截断 + 递归归约 + 截断摘要零漏报**：交互默认 `max_depth = 6, max_nodes = 180`（最大 400）；命中 `call_stack` 直接连 `BackEdge(Recursive)`；触及深度或节点预算截断时，**强制从 `EffectSummaryTable` 读取被截断子树的汇总副作用粘贴在边界节点上**；
     - **SESE 循环区域折叠**：循环体默认以 SESE 块收纳内部摘要，标出循环内是否存在 DB/RPC 写入（N+1 提示）。
  4. **事务栈传播与回滚抵消算法（`TxStack`）**：
     - 沿 `RequestPipelineIr` 拼接后的 `BusinessIcfg` 做前向数据流/控制流遍历维护活跃事务栈 `TxStack`（支持嵌套 `Savepoint`、Spring `REQUIRES_NEW` 独立挂起栈、`tx_escaped` 逃逸标注）；
     - 当路径经过 `EarlyExit` / `ExceptionEdge` 离开事务作用域触发 `TxRollback`（显式 rollback、Rust `sqlx` Drop 隐式回滚、或 Spring `rollbackFor` 匹配未受检异常）：
       - 同一物理事务内且非 `tx_escaped` 的 `DbWrite` 与 `transactional_outbox == true` 的事件标记为 `EffectStatus::RolledBack`；
       - 同路径上已执行的 `CacheWrite`、非 Outbox `EventEmit`、`ExternalWrite`、`REQUIRES_NEW` 提交及 `tx_escaped` DB 写入保留 `EffectStatus::Committed` 并同时附加 **`IrreversibleConsistencyRisk` 红色一致性预警**。
- **单测 / 验收点**：
  - L3 RTA：接口有 `ProdRepo` 和测试目录 `MockRepo` 时，`MockRepo` 被生产作用域自动过滤，`ProdRepo` 单目标展开；
  - 预算截断：故意设 `max_depth = 2`，验证第 2 层边界截断节点依然精确携带第 4 层深处 `writes_table(audit_logs)` 摘要，副作用零漏报；
  - `TxStack`：`POST /orders` 先写库 + 发非 Outbox Kafka 事件（或写 Redis），随后库存不足早退触发 `sqlx` Drop 回滚 → `DbWrite(orders)` 标 `RolledBack`，`EventEmit`/`CacheWrite` 标 `Committed` + `IrreversibleConsistencyRisk`；Spring 检查 `CheckedException` 默认不回滚、同类 `this.innerTx()` 不新开事务。

---

#### Step 7：后支配树 CDG、`OutcomeMatrix` 自动生成与四种投影

- **改动 / 新建文件**：
  - 新建 `crates/karta-core/src/view/outcome.rs`
  - [crates/karta-core/src/view/flow.rs](../crates/karta-core/src/view/flow.rs)（全面升级为 `BusinessFlowView` 统一投影 + `degraded_summary_only` 无 CFG 降级通道）
  - [crates/karta-core/src/view/mod.rs](../crates/karta-core/src/view/mod.rs) & [crates/karta-core/src/lib.rs](../crates/karta-core/src/lib.rs)
- **核心算法与统一视图载荷**：
  1. **Cooper–Harvey–Kennedy 后支配树（`ipdom`）+ Ferrante 控制依赖图（CDG）**：
     - 构造反转控制流图（引入虚拟汇合终态 `VirtualExit` 连接所有出度为 0 的 `NormalExit`/`EarlyExit`/`ExceptionExit`）；
     - 计算精确后支配树 `ipdom`；
     - 对每条分支出边 `u -> v`，若 `v` 不后支配 `u`，则沿 `ipdom` 链从 `v` 向上至（不含）`ipdom(u)` 的所有节点控制依赖于边 `u -> v`；以此剔除对任何终态和副作用均无影响的无关开关分支（如 `if log_enabled`）。
  2. **结果等价合并与轻量布尔谓词化简（`OutcomeMatrix`）**：
     - 提取所有终态 `(http_status, outcome_label, is_early_exit)` 及其归因路径与效应签名 `distinct_effect_signature`（区分不同读/写/回滚状态组合）；
     - 将抵达同一 `(http_status, distinct_effect_signature)` 等价类的路径守卫合取并合并成析取范式（DNF）；
     - 执行轻量符号化简：消除互补项（$(A \land B) \lor (A \land \neg B) \Rightarrow A$）、剪除显式矛盾不可行分支（$A \land \neg A$）；
     - 对每个 `4xx`/`5xx` 终态，在后支配链上定位最近且失败边唯一指向该错误的守卫作为 **`EarlyExitAnchor`**，提取跳数、读取集、写入/变更集（带 `RolledBack` / `IrreversibleConsistencyRisk` 标识）与跨终态差异。
  3. **四形态同源投影与 `BusinessFlowView` 统一结构**：
     - `BusinessFlowView` 包含：
       - `analysis_mode`: `"full_icfg"` | `"cached_snapshot"` | `"degraded_summary_only"`；
       - `entry`: 入口元信息 + 可选前端调用方联动信息；
       - `pipeline`: 7 槽位 `RequestPipelineIr`；
       - `icfg_nodes` & `icfg_edges`: 带泳道分层标签（`client` / `middleware` / `domain` / `data_cache`）、端口暗示、副作用列表、`is_back_edge`、`folded_pure`、`roll_backed` 与静态 `file:line`；
       - `sequence_events`: 基于 `PrePhase`/`PostPhase` 洋葱序与事务 `BEGIN..COMMIT/ROLLBACK` 区间带派生的确定性时序列表；
       - `decision_tree`: 无无限复制（汇合点标 `converges_to` 引用）的折叠决策树结构（兼顾前端交互渲染与 MCP 低 Token 序列化）；
       - `side_effect_slice`: 基于后支配树 CDG 反向切片出的 `SideEffectSlice`（仅保留直接产生副作用或控制副作用/终态分支的关键守卫，过滤纯透传胶水）；
       - `outcomes`: `Vec<OutcomeRow>`。
     - **纯内存降级路径（ADR-3，无 CFG/无快照时）**：当 `CfgExtractor` 缺失且无预构快照（如离线 WASM 直接载入 `graph.json`）时，`flow.rs` 自动从 `Graph` + `FlowIndex`（管道中间件序列 + `EffectSummaryTable` + 静态 `Calls`/`CallsEndpoint`/`HandledBy`/`ReadsTable`/`WritesTable`/`PublishesEvent`）确定性构建降级版 `BusinessFlowView`：展示中间件管道框 + 带跨过程 `Must`/`May` 副作用标注的调用步骤，设定 `analysis_mode = "degraded_summary_only"`，并附带 `upgrade_hint` 提示使用 Native CLI 预生成快照或运行 `karta viz`。
- **单测 / 验收点**：
  - `GET /api/users/{id}` ICFG 自动推导 5–6 条独立 `OutcomeRow`（`429`、`401`、`200 Cache Hit`、`404`、`200 DB Read + WriteBack`、`500`），且无关 `debug_log` 条件被 CDG 过滤不进入结果谓词；
  - `P && !P` 不可行矛盾路径被剪除，不产生幽灵 Outcome 行；
  - 反向 CDG 切片剔除纯透传中间函数，保留全部读写与决定写/不写的守卫；
  - 无 `CfgExtractor` 且无快照调用时，`analysis_mode == "degraded_summary_only"` 且 `EffectSummaryTable` 副作用仍完整附着。

---

#### Step 8：Native Bridge / CLI / MCP / WASM 全端接线与快照闭环

- **改动 / 新建文件**：
  - [crates/karta-viz-server/src/lib.rs](../crates/karta-viz-server/src/lib.rs) & [crates/karta-viz-server/src/api.rs](../crates/karta-viz-server/src/api.rs)（`Bridge` 持有可选 `Arc<CfgExtractorRegistry>` + `LazyCfgCache`；升级 `GET /api/view/flow` 接纳 `entry`、`expanded`、`include_callers`、`snapshot_mode` 等参数；新增 `POST /api/view/flow/batch-snapshots` 供前端可选下载）
  - [crates/karta-mcp/src/service.rs](../crates/karta-mcp/src/service.rs) & [crates/karta-mcp/src/tools/views.rs](../crates/karta-mcp/src/tools/views.rs)（`GraphService` 持有可选 `Arc<CfgExtractorRegistry>` + `LazyCfgCache`；升级 `entry_flow` 工具）
  - [crates/karta-cli/src/main.rs](../crates/karta-cli/src/main.rs)（向 `Bridge` 与 `GraphService` 注入全语言 `CfgExtractorRegistry`；新增 `karta flow <entry>`、`karta index --flow-snapshots` 或 `karta export --flow-snapshots` 输出 `.karta/flow-snapshots/<hash>.json`）
  - [crates/karta-viz-web/src/lib.rs](../crates/karta-viz-web/src/lib.rs)（新增 `load_flow_snapshot(json)` / `flow(entry, options_json)` 接入 `BusinessFlowView` 与透明降级）
  - [docs/protocol.md](../docs/protocol.md)（同步 `entry_flow` 新输入参数、低 Token `decision_tree`/`outcome_matrix`/`side_effects` 输出格式与示例）
- **关键协议与安全约束**：
  1. **MCP `entry_flow` 低 Token 输出（AI Agent 核心消费面）**：
     - `entry_flow` 保留 `entry`（可选；省略时按 `EntryKind` 置顶返回 HTTP/RPC/MCP/Event 候选列表）；
     - 新增 `mode`: `"decision_tree"`（默认，低 Token 缩进文本树 + `outcome_matrix` 紧凑表格） | `"outcome_matrix"` | `"side_effects"` | `"full_json"`，严格预算化输出，不向 Agent 上下文倾倒整张节点坐标 JSON；
     - 同步更新 [docs/protocol.md](../docs/protocol.md)（满足 [AGENTS.md](../AGENTS.md) §5/§6 门禁）。
  2. **Bridge 安全读盘与失效**：
     - `karta-viz-server` 的 `SourceReader` 实现对所有文件路径执行 `fs::canonicalize` 并验证位于 `self.root` 内，单文件不超过 `IndexOptions::max_file_bytes`，绝不暴露工作区外文件；
     - 当磁盘文件比 `GraphFile` 内容更新时，按新内容的 FNV-1a Hash 实时刷新 `LazyCfgCache` 并在响应中带出 `source_stale_warning` 提示刷新索引。
  3. **WASM 快照包与零兼容切换（ADR-2 / ADR-3）**：
     - `karta-viz-web` `VizEngine` 删除旧 `EntryFlowView` 返回格式约束（`NodeKind::Function | Method` 检查解除），直接返回统一 `BusinessFlowView` JSON；支持传入预构建 `FlowSnapshotBundle`（可选离线下载自 Bridge 或由静态站点一同托管的 `.karta/flow-snapshots.json`）。
- **单测 / 验收点**：
  - `karta-viz-server` 路由回归测试：`GET /api/view/flow?entry=endpoint:http:GET:/api/users/{param}` 返回完整 `BusinessFlowView` 含 `pipeline`、`outcomes`、`icfg_nodes`，且注入 `../secret` 路径时 `SourceReader` 拒绝逃逸；
  - `karta-mcp` 工具契约测试：`entry_flow` 返回 `decision_tree` 与 `outcome_matrix`，Token/体积显著小于等效扁平步表，且 `entry` 为 `ApiEndpoint` 时正常产出完整生命周期；
  - `cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features` 保持 0 错误且依赖树无任何禁入 crate。

---

### Batch 3D：前端四形态工作台、横泳道 ELK 引擎与黄金五栈基准验收

#### Step 9：前端扁平横泳道 ELK 引擎、`OutcomeMatrixPanel` 与四形态工作台 UI

- **改动 / 新建文件**：
  - [web/src/api/types.ts](../web/src/api/types.ts)、[web/src/api/params.ts](../web/src/api/params.ts)、[web/src/state/recipe.ts](../web/src/state/recipe.ts)、[web/src/state/navCategories.ts](../web/src/state/navCategories.ts)（`flowMode: "swimlane" | "sequence" | "decision_tree" | "side_effects"`，默认 `"swimlane"`）
  - 新建 `web/src/layout/flowSwimlaneLayout.ts`（取代旧版仅支持调用链的复合容器布局逻辑）
  - [web/src/layout/elk.worker.ts](../web/src/layout/elk.worker.ts)（如需要针对扁平图保留节点/端口精确坐标而不触发复合路径重写）
  - [web/src/workers/wasmProjection.ts](../web/src/workers/wasmProjection.ts) & [web/src/workers/graphHandler.ts](../web/src/workers/graphHandler.ts)（接入 `loadFlowSnapshot` 与结果缓存）
  - 重构 [web/src/views/FlowView.tsx](../web/src/views/FlowView.tsx)（入口选择按 HTTP/RPC/MCP 端点 → 事件通道 → Handler 置顶分组，并显示 WASM 降级状态条）与 [web/src/views/FlowToolbar.tsx](../web/src/views/FlowToolbar.tsx)（四形态一键切换 + 「显示纯工具节点」开关 + 「串联前端触发端」开关）
  - 新建 `web/src/views/FlowSwimlane.tsx`、`web/src/components/OutcomeMatrixPanel.tsx`、`web/src/views/FlowSequence.tsx`、`web/src/views/FlowDecisionTree.tsx`、`web/src/views/FlowSideEffectSlice.tsx`、`web/src/styles/views-flow.css`
  - [web/src/components/RightInspector.tsx](../web/src/components/RightInspector.tsx)（展示节点谓词、副作用详情、`RolledBack`/`IrreversibleConsistencyRisk` 警示、多态消歧等级及可折叠纯工具展开按钮）
- **ELK 横泳道精确配方与四形态 UI**：
  1. **扁平图 + `groupModelOrder` + 垂向泳道带投影（规避 `#8302` 2× 绕圈与 `0.11.x` 崩溃）**：
     - 4 条固定水平泳道（自上而下）：`0 = Client / Frontend`（可选隐藏）、`1 = Middleware / Pipeline`、`2 = Domain / Handler`、`3 = Data & Cache & External`；
     - 输入 **完全扁平**的 `children` 列表给 ELK（绝不创建泳道父容器节点），配置：
       - `elk.algorithm: 'layered'`
       - `elk.direction: 'RIGHT'`
       - `elk.edgeRouting: 'ORTHOGONAL'`
       - `elk.layered.cycleBreaking.strategy: 'MODEL_ORDER'`（主干节点按拓扑主序输入，防止循环回边翻转主时间轴）
       - `elk.layered.considerModelOrder.components: 'MODEL_ORDER'`
       - `elk.layered.considerModelOrder.groupModelOrder.cmGroupOrderStrategy: 'ENFORCED'`、`cmEnforcedGroupOrders: '[0, 1, 2, 3]'` 及节点 `crossingMinimizationId = laneIndex`
       - 分支菱形节点设 `elk.portConstraints: 'FIXED_SIDE'`：`WEST` 接收上行入边、`EAST` 出主干/通过边、`SOUTH` 出失败/早退/未命中分支；
       - 红色早退胶囊（`401`/`404`/`429`/`500`）**严禁设置 `layerConstraint: LAST`**，而是紧贴触发它的菱形右侧/下方子轨道停靠；
     - **线性带校验与兜底投影**：ELK 返回坐标后，线性扫描各泳道 Y 区间；若因 `elkjs 0.11.0` 局部版本特异导致某跨泳道节点 Y 带交叠，则以确定性算法按 `laneIndex` 对各泳道纵坐标区间执行最小偏移重整并同步平移正交边拐点，确保 100% 泳道不交错且零节点重叠。
  2. **四种互补工作台形态**：
     - **形态 1：横泳道分支流 + 底部 `OutcomeMatrixPanel`（默认）**：顶部横泳道画布展示分支菱形、红色早退胶囊与副作用颜色徽章（蓝读/琥珀写/红回滚抵消或一致告警/虚线纯胶水折叠）；底部矩阵列出全部可达终态、触发条件、早退锚点、读写状态变更，**悬停或点击矩阵任意行即时高亮对应 ICFG 路径并弱化其余分支**；
     - **形态 2：纵向时序图（`FlowSequence.tsx`）**：基于 `sequence_events` 绘制参与者生命线、中间件 `PrePhase`/`PostPhase` 洋葱嵌套条、事务 `BEGIN..COMMIT/ROLLBACK` 锁窗口与 FastAPI `request` 响应后清理段；
     - **形态 3：折叠决策路径树（`FlowDecisionTree.tsx`）**：键盘可导览的多级折叠决策树 + 右侧副作用/状态码标签列，专治超复杂编排与长分支；
     - **形态 4：精简副作用切片（`FlowSideEffectSlice.tsx`）**：基于 `side_effect_slice` 仅呈现直接变更状态及控制变更的守卫，服务于 Code Review 与 PR 数据一致性审计。
- **单测 / 验收点**：
  - `web/src/state/navCategories.test.ts` 与 `recipe.ts` 单测：覆盖 4 个 `flowMode` URL 编解码与工作台状态一致性；
  - `web/src/workers/boundary.test.ts`：确认主线程仍不直接 import WASM 引擎；
  - `FlowToolbar` / `FlowView` 组件测试：验证置顶 HTTP 端点选择器、4 形态切换及 `degraded_summary_only` 状态提示横幅。

---

#### Step 10：核心算法套件、黄金五栈微基准回归与真实 ELK Vitest 几何门禁

- **改动 / 新建文件**：
  - 新建 `crates/karta-core/tests/flow_engine.rs`（纯核心算法、SCC 摘要、ICFG、回滚抵消、CDG Outcome Matrix 与降级模式回归）
  - 新建 `crates/karta-cli/tests/flow_golden.rs`（ADR-7 黄金五栈端到端全仓真实解析微基准）
  - 新建 `web/src/layout/flowSwimlaneLayout.test.ts`（在 Node/Vitest 下调用真实 `elkjs` 引擎跑几何硬断言）
- **黄金五栈微基准测试设计（`flow_golden.rs`）**：
  在内存中用 `tempfile` 构造 **同构两套真实可解析但无需编译/不执行代码的黄金多栈工程**：
  1. **场景 A：`GET /api/users/{id}` 全生命周期链路**（同时覆盖 **TS 前端 `apiClient.ts`（`axios.create` + 请求/响应拦截器 + `getUserById`）** → **Rust `Axum` / Go `Gin` / Java `Spring Boot` / Python `FastAPI` 四份同构后端实现**）：
     - 中间件：Tracing(外) → RateLimit(429, route_layer/分组) → AuthJWT(401)；
     - 业务分支：Redis 缓存命中（`200` 纯 `CacheRead`）vs 未命中穿透 DB；DB 查询为空（`404`，`CacheRead + DbRead`）；DB 成功 → 暗中回写 Redis（`CacheWrite`）+ 发布审计事件（`EventEmit`，`200`）；注入未捕获异常 → 全局异常映射（`500`）。
     - **硬断言**：
       - 四大后端 + TS 前端的 7 槽位管道序列 **100%** 还原官方执行序（含 Axum `route_layer` 404 不经过鉴权、FastAPI `Depends(yield)` `request` 作用域与 422 校验、Spring `postHandle` 异常跳过）；
       - 串联 TS `CallsEndpoint` → `endpoint:http:GET:/api/users/{param}` → `HandledBy` 全链无断点；
       - Outcome Matrix 100% 覆盖全部预期终态（`429`、`401`、`200 Cache Hit`、`404`、`200 DB Read + Implicit Writes`、`500`），且正确揭露看似只读 GET 接口内的隐性写操作 `CacheWrite` + `EventEmit`。
  2. **场景 B：`POST /api/orders` 复杂事务、回滚抵消与多态消歧链路**（覆盖 Axum `sqlx` + Spring Boot `@Transactional` + Gin `gorm/tx` + FastAPI `SQLAlchemy`）：
     - 包含 `DI 接口多态调用`（生产 `PostgresInventoryRepo` vs 测试 `MockInventoryRepo`）；
     - 正常路径写入 `orders`/`order_items` 并提交；
     - 库存不足早退路径触发 DB 回滚（Axum `sqlx` Drop 隐式回滚 / Spring 运行时异常回滚），同时前面已执行的非 Outbox 事件/缓存写保留 `Committed` 并标出 `IrreversibleConsistencyRisk`；
     - 专项验证 Spring 受检异常不回滚陷阱、Spring 同类 `this.innerMethod()` 自调用绕过 `@Transactional`/`@Aspect`、Gin `c.Abort()` 后上游 `c.Next()` 后续代码未检查 `c.IsAborted()` 提示。
- **前端 Vitest 真实 ELK 几何门禁（`flowSwimlaneLayout.test.ts`）**：
  - 将上述 `GET /api/users/{id}` 与 `POST /api/orders` 的真实 `BusinessFlowView` 注入真实 `elkjs` 布局管线，断言：
    1. 节点重叠面积 `=== 0`（利用既有 `geometry.ts`）；
    2. 同一泳道（如 `Domain`）内主干节点 X 坐标单调递增（`x[i] < x[i+1]`），无循环回边导致的倒置；
    3. 4 条水平泳道 Y 坐标区间严格有序分离：`Client.y_max < Middleware.y_min`、`Middleware.y_max < Domain.y_min`、`Domain.y_max < DataCache.y_min`；
    4. 红色早退胶囊紧贴其触发菱形（水平/垂直距离有界，未横穿全图停在末端）；
    5. 跨泳道往返边（`Domain → Data & Cache → Domain`）路由包络不出现超越全图外缘 2 倍长度的回绕环。

---

## 5. Phase 3 性能容量预算与黄金五栈验收矩阵

### 5.1 资源与计算延迟预算

| 维度 | 目标上限（Native CLI/Server） | 目标上限（WASM Worker） | 关键保障机制 |
|---|---|---|---|
| **全仓冷索引副作用摘要表（10,000 文件 / ~80,000 函数）** | $\le 5\text{ MB}$；Tarjan SCC $< 15\text{ ms}$ | $\le 5\text{ MB}$；$< 30\text{ ms}$ | `CompactEffectSummary` 固定字节位掩码 + 池化资源串；仅 `Production` 图运行 SCC |
| **全仓冷索引副作用摘要表（100,000 文件 / ~800,000 函数）** | $\le 49\text{ MB}$；增量文件重算 $< 10\text{ ms}$ | 建议增量同步 / 分片摘要 | 增量构建仅重跑受影响文件及逆调用祖先 SCC |
| **单端点 `GET /api/users/{id}`（~12 文件 / 28 函数）** | 冷构图 $< 25\text{ ms}$；热缓存 $< 5\text{ ms}$ | 加载快照 $< 5\text{ ms}$；降级 $< 15\text{ ms}$ | 仅对可达锥体按需解析 CFG + `(file_hash, fn_id)` LRU |
| **复杂编排 `POST /api/orders`（~28–55 文件）** | 冷构图 $< 50\text{ ms}$；热缓存 $< 10\text{ ms}$ | 加载快照 $< 10\text{ ms}$ | 四重防路径爆炸护栏（合并态 ICFG + 纯胶水折叠 + SESE + 预算截断） |

### 5.2 黄金五栈定量回归门禁矩阵（`crates/karta-cli/tests/flow_golden.rs` + Vitest）

| 门禁维度 | 校验机制与核心断言点 | 必须达成的验收指标 |
|---|---|---|
| **隐式管道执行序** | TS 客户端拦截器 + Axum（`layer` vs `route_layer`）/ Gin（`Use` + `c.Next` + `Abort`）/ Spring Boot（Filter → Interceptor → AOP → Advice，豁免自调用）/ FastAPI（LIFO + 422 + `Depends/yield`） | **100%** 严格对齐框架官方规范 |
| **跨过程副作用与回滚抵消** | 折叠纯工具函数后的 DB/Redis/MQ/External/内存写入全召回，只读路径零误报写副作用，早退路径准确标注 `DbWrite[RolledBack]` 与 `IrreversibleConsistencyRisk` | 黄金基准 **Recall ≥ 95%、Precision ≥ 90%**（关键事务/隐性写 0 漏报） |
| **Outcome Matrix 终态覆盖** | 全部可达 HTTP 状态码、缓存命中/穿透分支、矛盾剪枝与最近 `EarlyExitAnchor` | 黄金双场景 **100%** 终态命中、0 幽灵矛盾路径 |
| **横泳道 ELK 几何美学** | `flowSwimlaneLayout.test.ts` 对真实 `elkjs` 输出的盒体与路径几何检测 | 重叠面积 = `0`、泳道 Y 带严格分离、主干 X 倒置 = `0`、跨泳道外绕回圈 = `0` |
| **依赖边界与 WASM 隔离** | `cargo tree` 审计 `karta-core`、`karta-viz-web`、`karta-viz-server`、`karta-mcp`；`karta-treesitter` 非测试行数核查 | 0 越界依赖、`karta-treesitter` ≤ `250` 行、0 `unwrap()`/`expect()` |

---

## 6. Phase 3 终验收清单（Definition of Done）

所有改动合并前必须在本仓根目录逐项通过以下命令并录得全绿输出：

```powershell
# 1. Rust 代码规范、Lint 与全工作区测试
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p karta-core --test flow_engine
cargo test -p karta-cli --test flow_golden
cargo test -p karta-cli --test flow_self_bootstrap

# 2. 依赖隔离与 WASM 零 I/O / 零解析器门禁
cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features
cargo tree -p karta-viz-web --target wasm32-unknown-unknown --no-default-features
cargo tree -p karta-core --no-default-features

# 3. 前端类型、真实 ELK 几何门禁、WASM 与生产构建
pnpm --dir web run typecheck
pnpm --dir web test
pnpm --dir web run build:wasm
pnpm --dir web run build

# 4. 本仓自举与端到端冒烟（输出至系统临时目录，严禁污染工作区 `.karta`）
$out = Join-Path $env:TEMP 'phase3_check.json'
cargo run -p karta-cli -- index . --full --out $out
cargo run -p karta-cli -- verify --graph $out
cargo run -p karta-cli -- arch check --graph $out
cargo run -p karta-cli -- flow --graph $out
```

---

## 7. 首轮审查整改的回归地图

| 审查项 | 主要回归门禁 |
|---|---|
| P0-1、P1-UI-1～5、P2-1～4 | `web/src/views/flowSwimlane.test.tsx` 的真实 ReactFlow 建边与无 Handle 负向对照；`flowView.test.tsx`、`OutcomeMatrixPanel.test.tsx`、`flowSwimlaneLayout.test.ts`；Chrome 四形态实拍 |
| P0-2、P0-4～6、P1-CORE-5～7 | `crates/karta-core/tests/flow_view_regression.rs`：原始终态快照、管道无旁路、单根、传递 CDG、DNF、异常作用域、决策/时序与统一事务重放 |
| P0-3、P0-7、P1-CORE-1/4/9 | `crates/karta-core/tests/icfg_regression.rs`：返回边、多目标、互递归、DI/自调用、传播矩阵、保守 CallSite、严格节点预算 |
| P1-CORE-2/3/8、P2-5 | `crates/karta-core/tests/flow_facts_regression.rs`：逐资源模态、跨调用 `may_throw`、finally 出口、挂载事实改写、全量/增量口径与调用方预算 |
| P0-8、P1-ART-1～5 | `crates/karta-artifacts/src/pipeline/tests.rs`：框架证据门禁、五栈洋葱顺序、注解/依赖/状态码边界与 TS Client 误报 |
| P0-9、P0-10、P1-CFG-1～6 | 六个语言 crate 各自 `src/cfg.rs` 的内联回归：Continuation、精确目标选择、分支/循环/注释、语言专项语法与确定性 |
| P1-ART-6～7 | `cache.rs`/`state_effects.rs` 内联测试及 `crates/karta-artifacts/tests/state_cache_regression.rs` |
| P1-HOST-1～2 | `karta-viz-server`/`karta-viz-web` 单测、Worker `graphHandler`/`wasmProjection`/`graphWorkerClient` 测试；真实 Bridge 默认缓存与预算变化后现场构建对照 |
| 真实仓库主链路 | `crates/karta-cli/tests/flow_self_bootstrap.rs`：真实 `/api/export` 的单根、预算、可达终态、无递归响应与无非 Axum 中间件污染 |

保守静态分析边界仍显式保留：无法唯一消歧的动态调用继续折叠或降级；语法降级器对无法可靠建模的复杂
语言结构返回 `OpaqueStep`/`target_not_found`，不猜调用边。巨型单函数超过节点预算时保留入口与摘要边界，
并以 `truncated/max_nodes` 告知用户，不为了凑出完整 Outcome 而伪造成功终态。

---

## 8. 第二轮审查整改的回归地图

| 第二轮审查项 | 修复与回归门禁 |
|---|---|
| R2-H1、R2-H3、R2-H4、R2-M1 | `icfg.rs` 的网关调用栈、入口预算、Spring 挂起/SUPPORTS/NESTED 与接口 DI 证据；`icfg_round2_regression.rs` 10 项覆盖嵌套多态返回、精确预算碰撞和事务矩阵 |
| R2-H2 | `cfg_round2_regression.rs` 4 项与 `icfg_round2_regression.rs`：异常/正常 finally 边型、早退必须过 cleanup、同函数 finally 跳决不提前结算事务 |
| R2-M2 与 4 项核心 R2-P2 | `view_round2_regression.rs` 8 项：按调用上下文展开、控制器下游异常映射、owner_fn 端点隔离、复用文件限定改写、DNF 保留否定化简进度 |
| R2-H5、R2-M7 | `pipeline/tests.rs`：多行注释遮罩、Gin 别名导入、ServiceBuilder/交错槽位、Spring 文件门禁、工作区相对测试路径及 Python 整除 |
| R2-H6、R2-M3～M6 | 五个涉及语言 crate 的 `src/cfg.rs` 内联回归；JS switch/comment/Continuation、Go defer 与类型证据、Python yield/pair、Rust/C++ 穷尽分支与精确目标选择 |
| R2-M8 | `state_round2_regression.rs` 7 项生产入口端到端测试；`text.rs` 语言注释口径与 `state_effects.rs` 五类扫描边界 |
| R2-M9 与 Worker R2-P2 | `flowSwimlane.test.tsx` 普通回滚/不可逆风险及尺寸同源；`graphHandler.test.ts` 成功、拒绝、异常三种装载下同 tick 缓存失效 |
| 真实调用锥 | `flow_self_bootstrap.rs` 同时验证 `/api/export` 与 `flow_cmd::run`，要求真实根、多个 run 终态、非空时序和默认节点硬预算 |
