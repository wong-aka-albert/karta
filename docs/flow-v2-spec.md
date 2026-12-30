# 业务流程视图 v2 规划与设计规格（整合接口契约 · 异步事件 · 执行流程）

- **所属文档体系**：隶属 [karta 工作台架构与统一布局规范](workbench-layout-spec.md) L2 第 4 节「业务流程 (`flow`)」详设
- **目标产物**：
  - 后端投影（既有模块复用与增量增强）：`crates/karta-view/src/boundaries/contracts.rs`、`crates/karta-view/src/boundaries/contracts/evidence.rs`（`handler_ports` 单一真值源）、`crates/karta-view/src/boundaries/events.rs`、`crates/karta-analysis/src/flow.rs`、`crates/karta-analysis/src/icfg.rs`、`crates/karta-view/src/flow/outcome.rs`、`crates/karta-view/src/flow/business_flow.rs`
  - 前端统一一等视图（重写/新建）：`web/src/views/controls/FlowControls.tsx`、`web/src/views/flow/FlowView.tsx`、`FlowOverviewGrid.tsx`（新建）、`FlowGroupGraph.tsx`（迁入原分组共享下游去重图核心）、`FlowEventsGraph.tsx`（迁入原三列发布-订阅图核心）、`FlowExecutionCanvas.tsx`（新建，支持原地展开出入参/嵌套结构/消费方）、`FlowDossierPanel.tsx`（新建）、`web/src/views/registry/index.tsx`、`web/src/state/recipe.ts`、`web/src/state/recipeUrl.ts`

---

## 1. 视图定位、合并原则与动静边界

### 1.1 为什么把 `接口契约` + `异步事件` + `执行流程` 合一

原工作台将三者拆成 3 个顶栏视图（并导致「结构与依赖」拥挤为 6 项、「业务流程与状态」只剩 1 项孤岛），本质是按后端提取器拆分，而非按用户心智组织。三者实际位于**同一条动态因果线**上：

```text
前端调用 / 外部触发 / 进程启动 ──► 对外接口 / 事件 / 任务入口 ──► 分支 · 事务 · 写入表 ──► 发布异步事件 ──► 下游消费者执行流
```

合并为顶栏 **`业务与数据`** 工作台下的默认一等视图 **`业务流程 (flow)`** 后，全工作台从「10 视图（6 + 3 + 1）」收紧为均衡的 **「3 组 8 视图（3 + 2 + 3）」**：

| 顶栏工作台 | 一等视图 | 定位 |
|---|---|---|
| **结构与依赖** | `分层架构` / `依赖矩阵` / `符号关系` | 纯代码静态依赖与环路 |
| **业务与数据** | **`业务流程`（动）** / `数据模型`（静） | **动态入口与执行闭环** + **静态表资产与读写所有权** |
| **领域与治理** | `业务域边界` / `代码体量图` / `物理-逻辑对齐` | 架构边界规则、体量分布与目录对齐 |

### 1.2 为什么 `数据模型 (data_model)` 保持独立（动静双向直跳）

`数据模型` 不与 `业务流程` 强合，原因在于两者的中心轴与 L1 形态完全对偶：

- **中心轴相反**：`业务流程` 以**入口**为中心，正向回答「一次请求进来经过哪些步骤、分支、事务与下游事件」；`数据模型` 以**表**为中心，反向回答「全仓还有哪些模块在**多域共写**这张表、表间有哪些显式外键 / `SQL JOIN` / 同事务骨架、哪些表缺 DDL 定义（隐式表）」。
- **L1 画布形态互斥**：`业务流程` L1 是入口分组总览网格；`数据模型` L1 是纯表关系骨架图（ERD），强合将迫使 L1 重新引入模式切换器。
- **最佳协作方式是双向直跳**：
  - 在 `业务流程` L3 看到 `写入数据` / `读取数据` 卡片（或右栏「数据与外部变更」表项）时，提供轻量跳转 **`单表剖析 ↗`** → 直跳 `data_model` L3 该表解剖图；
  - 在 `数据模型` L3 看到左列读写函数时，提供 **`查看执行流 →`** → 回跳 `flow` L3 该函数所在入口流程。

### 1.3 收口原则与确定性静态分析立场

- **彻底移除割裂形态切换**：
  - 移除 `接口契约`、`异步事件` 作为顶栏独立视图壳的存在；
  - 移除原 `业务流程` 的 4 形态切换器（`横泳道 | 时序 | 决策树 | 副作用切片`、`FlowRenderMode`、`flowMode`）、底部 `OutcomeMatrixPanel` 大表与 4 条固定空背景横泳道带；
  - **取消独立的「执行流程 ↔ 契约定义」二选一切换**：接口入参、返回、错误结构（含嵌套字段表）与事件消费方全部改为 **L3 流程图内的原地 `+ 展开 / − 收起` 与下钻**。
- **纯确定性静态分析（本期不引入 LLM 边车）**：
  - 所有节点标题、分支表达式、字面量状态码、异常名、结构字段、中间件与副作用资源均来自确定性静态提取；
  - **不在卡片、右栏档案或数据契约中为未来的 LLM 解释预留空字段、空标题或占位块**，保证界面文案与静态分析真值 100% 一致。
- **零编译术语与内部字段泄露**：用户可见文案严禁出现 §3.3.4 禁词对照表所列任何内部枚举、字段名或学术缩写。

---

## 2. 后端复用与确定性增强契约

### 2.1 三大既有后端投影天然解耦，完整复用不推翻

后端三个投影接口保持独立与纯粹，前端统一视图按需组合消费，无需另起后端管线：

| 既有后端投影 | 主要模块 | 在统一 `业务流程` 视图中的职责 |
|---|---|---|
| **`contracts_view_with_context`** | `crates/karta-view/src/boundaries/contracts.rs`、`contracts/evidence.rs` | 支撑左栏对外接口目录与异常信号（悬空 / 重合 / `GET` 写 / 越界 / 已废弃）、L1 接口分组、L2A 同组共享下游去重图、以及 **L3 入口/出口原地展开的入参/返回/错误结构与嵌套字段表（复用 `handler_ports` 的 handler 级 `inputs / outputs / errors` 单一真值源，已过滤运行时句柄；不把 handler 级端口伪装成逐分支精确类型）** |
| **`events_view`** | `crates/karta-view/src/boundaries/events.rs` | 支撑左栏异步事件目录与断链信号（无人消费 / 孤立订阅）、L1 事件通道、L2B 三列发布-订阅拓扑图、以及 **L3 发布事件节点原地展开的消费方列表** |
| **`BusinessFlowView`** | `crates/karta-analysis/src/flow.rs`、`icfg.rs`、`crates/karta-view/src/flow/{outcome,business_flow}.rs` | 支撑左栏核心任务与风险信号、L3 执行主干、条件早退/异常退出、虚线事务范围框、执行结果与数据/外部变更聚合 |

### 2.2 五项确定性后端精确契约

1. **调用展开的身份与状态（取代模糊的布尔标记）**
   - `IcfgNode` 新增（`#[serde(default)]`）：
     - `expand_target: Option<String>`：存储可按需展开的已解析**被调函数稳定 ID**（与表示调用所在函数的 `fn_id` 严格区分）；仅当目标在图内唯一解析且未达深度预算时非空，`expand_target.is_some()` 即表示该节点可点击 `+ 展开`。
   - 前端维护独立于架构容器展开（`recipe.expanded`）的 **`flowExpandedFns`**（非 URL 持久状态；在切换入口 `entry` 或图代次 `generation` 变化时自动清空），由 `flowParams` 显式透传给 `/api/view/flow?expanded=...`。
   - 后端 `expanded_fn_ids` 语义从「仅放行 `folded_pure`」统一扩展为放行「默认折叠的跨函数调用目标 + 纯工具辅助函数」。
   - **函数级展开语义（明确为预期行为）**：`expanded_fn_ids` 按**被调函数稳定 ID** 生效，而非按单次调用点生效；同一被调函数在当前图中出现多处调用点时，点击任意一处 `+ 展开` 后，所有引用该函数的调用点同步展开；单测与验收按「函数级展开」验证，不按「单调用点独立展开」验收。
2. **语义压缩后的证据重映射与确定性边界**
   - 固定后端执行流水线顺序：**① 控制流与事务结算（`reconcile_transactions`）→ ② 终态与切片投影（`outcome_projection`）→ ③ 展示层语义压缩，同时产出 `raw_id → display_id` 重映射表**；
   - 将所有 `OutcomeRow.path_node_ids` 与 `early_exit_anchor.node_id` 按 `raw_id → display_id` 确定性重映射到压缩后的可见卡片 ID（去重保序），保证右栏「执行结果」悬停/锁定高亮与跳转绝不断链；
   - 合并后的步骤卡片保留 `merged_spans`（或首行主锚点 + 合并语句位置列表）供右栏源码核实；
   - **严格压缩边界**：仅合并**单入单出、无分支、无副作用、同函数（`fn_id`）、同 `tx_scope`** 的相邻普通步骤（`ActionBlock` / `OpaqueStep`）；绝不丢弃任何分支或副作用节点；若压缩后仍超过 20 节点则如实渲染（超预算由既有 `max_depth`/`max_nodes` 触发 `truncated` 与顶部按需提示条）。
3. **`tx_scope` 事务作用域推导规则**
   - 在 `reconcile_transactions` 的多路径重放（`replay_path`）中，同步记录每个节点命中时的活跃事务栈顶 `TxBegin` 节点稳定 ID；
   - **唯一归属才赋值**：仅当节点在所有可达路径上均落入**同一个** `TxBegin` 作用域时，赋予 `tx_scope = Some(begin_node_id)`；嵌套 `REQUIRES_NEW` / `Nested` 产生独立栈帧，取最内层活跃事务 ID；
   - **保守放弃**：遇循环跨事务边界、不同分支进入不同事务、或部分路径在事务内/部分路径在事务外时，保守置 `tx_scope = None`，宁漏不硬框。
4. **`has_write_effect` 与 `has_consistency_risk` 真值来源、风险映射载体及严格分层归属**
   - **`flowShowPure`（「显示辅助函数」）驱动语义**：复用既有前端 `flowShowPure` / `show_pure` 展示口径；默认关闭时纯工具节点（`folded_pure`）静默旁路；开启时**保留纯工具折叠摘要卡**（携带 `expand_target`），**不额外新增** `expand_pure_helpers` 参数，也不在前端二次自动全展；用户如需查看某辅助函数内部流程，直接点击该摘要卡的 `+ 展开`（走同一套 `flowExpandedFns` / `expanded_fn_ids` 按需展开）。
   - **严格分层**（遵守 `karta-viz-server / karta-viz-web → karta-view → karta-analysis` 单向依赖，`karta-analysis` 绝不反向依赖 `karta-view`）：
     - **`karta-analysis/src/flow.rs`（原始确定性事实层）**：`EntryCandidate` 新增 `has_write_effect` 与 `has_consistency_risk`（均带 `#[serde(default)]`）。本层**仅**基于同代 `FlowIndex.effect_summary`（`EffectSummaryTable`）计算 `has_write_effect`——命中 `EffectKind::is_write()` 中的外部/持久化写入子集 **`DbWrite | CacheWrite | CacheInvalidate | EventEmit | ExternalWrite`**（显式排除纯内存 `StateMut`，避免内部字段变更误报为对外可见「写」）；`has_consistency_risk` 在本层默认 `false`；
     - **`karta-view/src/flow/business_flow.rs`（统一装配 helper，Native/WASM/CLI 共用）**：若存在同代已结算的批快照（`FlowSnapshotBundle`），汇总对应入口/处理函数的 `icfg_nodes[*].effects[*].consistency_risk.is_some()` 回填风险位；无对应批快照时保持 `false`，**绝不基于 `tx_flags` 猜测虚报**。
   - **统一风险映射载体（覆盖全部接口，不只 Top 15）**：仅靠 `BusinessFlowView.candidates/tasks` 的字段无法覆盖全部 Contracts 接口。`BusinessFlowView` 新增带 `#[serde(default)]` 的 `entry_risks: BTreeMap<NodeId, EntryRiskFlags>`，其中 `EntryRiskFlags { has_write_effect: bool, has_consistency_risk: bool }` 定义在 `karta-view`：
     - 键为规范入口稳定 ID：Contracts 的 endpoint ID、核心任务候选 ID；接口若多 handler，写效果取其全部 handler 的 `FlowIndex` 摘要并集，一致性风险取该入口同代快照的已结算风险；
     - 由统一装配 helper 一次性生成，Contracts 接口卡与核心任务卡都按 ID join 同一份 `entry_risks`，保证 L1/左栏风险微标、`事务风险` 筛选计数与点进 L3 的结论同源；
     - Events 通道不使用该映射，继续使用自身 `connected / unconsumed / orphan` 健康口径；`事务风险` 芯片只筛接口与任务，选中时无风险的事件通道不显示。
   - **风险文案口径红线**：无同代批快照时 `has_consistency_risk = false` 仅表示**「未发现或暂无可核实结论」**，界面严禁展示「确认无风险」类断言；延续减法原则，仅存在确定性结算风险时展示 `风险` 微标，常态不贴中性标签。
5. **「核心任务」的完整入口范围、真实类别与分层归属**
   - 对外接口由 `contracts_view_with_context` 全量提供、异步事件由 `events_view` 全量提供后，独立任务入口不再与 HTTP/RPC/Event 共享 `discover_entry_points` 的 `min(15)` 混排上限。
   - **只用现有真实 `EntryKind` 类别**（`HttpEndpoint / RpcEndpoint / McpEndpoint / EventChannel / HandlerPattern / BinaryMain / PublicApiRoot`，不存在 `EntryKind::Function`）：独立任务定义为 `node.kind ∈ {Function, Method}` 且 `entry_kind ∈ {HandlerPattern, BinaryMain, PublicApiRoot}`；覆盖 CLI/命令处理函数、`main` 启动入口与无生产调用方的核心函数。**本期不宣称提取定时调度任务**：现有图没有 cron / `@Scheduled` / 调度器注册事实，不新增 `ScheduledTask` 类别，界面统一称「核心任务」而非「定时任务」。
   - **严格分层分工**（`karta-analysis` 不接触 `contracts` / `events` 投影）：
     - **`karta-analysis/src/flow.rs`**：输出符合条件的原始任务候选列表（带 `has_write_effect`，`has_consistency_risk = false`），不共享 `discover_entry_points` 的 15 条均衡上限；原始列表按稳定排序完整返回，供装配层先剔除再取预算；
     - **`karta-view/src/flow/business_flow.rs`（统一装配 helper）**：调用同层 `contracts` / `events` 投影取得 handler 与 consumer 集合，剔除已被覆盖的函数防左栏重复，再取独立预算（默认 Top 50），并写入 `BusinessFlowView` 新增的独立字段（全部带 `#[serde(default)]`，**保持既有 `BusinessFlowView.candidates` 语义不变**）：
       - `tasks: Vec<EntryCandidate>`
       - `task_total: usize`（过滤与去重后的核心任务总数）
       - `task_truncated: bool`（是否触达 Top 50 截断上限，供左栏按需展示截断提示）。
6. **旧快照版本门禁（防止静默使用旧口径）**
   - `FlowSnapshotBundle.schema` 由 `1` 提升为 **`2`**；新版「结算 → 投影 → 压缩 → 重映射」流水线与批快照生成统一写 `schema: 2`。
   - Native `karta-viz-server`、WASM `karta-viz-web`、CLI 的装载路径统一检查：`schema < 2` 的快照视为**过旧不可用于统一 Flow v2**，默认请求不得命中它；按需降级为现场构建并在顶部提示「流程快照版本过旧，已现场构建；重新生成批快照可恢复缓存」。
   - `#[serde(default)]` 只保证旧 JSON 可解析、不崩溃，**不等于旧快照具备新功能**（旧快照没有 `tx_scope / expand_target / merged_spans / 压缩重映射`）；`snapshot_options_compatible` 必须同时要求版本匹配。`batch-snapshots` 重建后写 `schema: 2`。

### 2.3 静态展示口径与能力边界（宁漏不猜）

| 维度 | 确定性展示口径 | 静态边界（宁漏不猜） |
|---|---|---|
| 步骤标题与条件表达式 | 直接展示源码真实函数名、调用名与分支谓词（超长单行省略，悬停/右栏看全文） | 不编造自然语言改写 |
| 返回状态码与异常 | 仅在源码提取到字面量状态码、错误枚举或异常类型时展示 | 动态计算状态码不猜测；非 HTTP 入口统一展示 `正常返回` / `提前返回` / `异常退出` |
| 前置管道与前端触发端 | 仅展示真实中间件名称与前端调用方 | 无中间件或无前端触发端时自动隐藏，不画空占位 |
| 运行模式降级 | WASM 纯内存无盘环境、摘要降级、预算截断或索引过期时，中栏顶部按需显示单条克制提示条 | 正常全量静态态不常驻提示条 |
| 外部动态目标 | 动态拼接 SQL、运行时构造 URL、反射派发保留客观提示 | 不猜测目标表名、URL 或隐藏接收方 |
| 跨文件事务边界 | 仅在同事务作用域可确定性追踪时绘入虚线事务框 | 跨文件 `&mut Tx` 等无法静态闭合的事务不硬框，避免假阳性 |

### 2.4 前端三投影协调、筛选一致性与缓存失效契约

1. **单一筛选真值（零计数漂移）**：废弃分裂的 `contractHideTests` / `eventsHideTests`，统一视图只维护一份 `flowHideTests` 与统一的 **`filters.extracted_only`（前端 `recipe.filters.extracted_only` / 查询参数 `extracted_only` 布尔口径，不引入阈值字段）**，同步透传给 `Contracts` / `Events` / `BusinessFlow` 三个查询，确保左栏目录、L1 卡片与 `<MetricsPopover>` 计数同口径。
2. **按代次缓存与不重发**：前端按 `(generation, filterSignature)` 缓存三套目录投影与 `handler_ports` 契约结构；在 L1 / L2A / L2B / L3 之间切换时直接复用目录缓存，不重复发目录请求。
3. **代次切换统一失效**：当图代次 `generation` 变化（如增量重索引后刷新）时，统一清空三套缓存、`handler_ports` 缓存、`flowExpandedFns` 与原地展开结构状态，避免跨代次错配。
4. **部分失败优雅降级**：三个子投影任一失败（例如 `Events` 超时/出错）均不得白屏整页；其余大类正常渲染，失败大类在左栏与 L1 标明失败态，中栏顶部按需横幅显示 1 条精确错误提示与「重试」动作。

---

## 3. 三栏逐层元素职责（3 层 4 画布，零模式切换器）

### 3.1 3 层 4 画布总览与闭环导航

全视图**零模式切换器**——画布形态完全由当前点击的对象类型自然决定，一条真实业务链路可以在同一个视图内闭环漫游：

| 层级 | 画布形态 | 怎么进入 | 面包屑（`<ViewContextPath>`） | 右栏 Tab 1（Tab 2 固定「证据与源码」） |
|---|---|---|---|---|
| **L1** | **入口全景**（分组响应式卡片网格 + 三投影计数概览条） | 默认根态；点面包屑 **`入口全景`** | `入口全景` | **`全景摘要`** |
| **L2A** | **API 分组共享下游去重图** | 点左栏某个接口组名；点 L1 接口组卡 | `入口全景 / <组名>` | **`分组档案`**（锁定节点时切 **`节点摘要`**） |
| **L2B** | **异步事件发布-订阅拓扑图** | 点左栏 `异步事件` 或具体 Topic；点 L1 事件卡；点 L3 事件卡 **`拓扑 ↗`** | `入口全景 / 异步事件` 或 `入口全景 / 异步事件 / <topic>` | **`通道档案`** |
| **L3** | **单入口全貌图**（执行流主干 + 原地展开出入参/消费方；悬空调用为特例） | 点左栏任意接口/任务；双击 L2A 接口卡；点 L2B 消费方/发布方；点 L3 展开的消费方卡 | `入口全景 / <组或事件> / <入口>` | **`流程档案`** |

### 3.2 左栏：`FlowControls`（全层常驻不变，统一导航目录）

彻底删除「已选入口大卡片」、左侧「返回入口候选」按钮与 4 形态切换器。自上而下固定 **4 层**：

1. **唯一模糊搜索框**：`type="text"` 配唯一自绘清空按钮 `×`，同时匹配路由路径、方法、函数名、Topic、Broker、文件名与所属分组。
2. **动态异常/风险芯片**：仅渲染当前仓库**真实命中 `> 0`** 的芯片（`悬空`、`重合`、`GET 写`、`无人消费`、`孤立订阅`、`事务风险`），互斥筛选；筛选同时作用于目录树与 L1 卡片，不强制跳层。`事务风险` 的真值来自 `BusinessFlowView.entry_risks`，只标/筛对外接口与核心任务；事件通道保留自身健康口径，选中 `事务风险` 时无命中事件不显示。
3. **默认折叠白底圆角「解析选项」**：
   - 容器必须设置 `flex: none; overflow: visible;`（确保展开后全部选项完整可见，不被弹性布局压缩裁切）；
   - 偏离默认值时标题显示 `· 已调整`，**`重置` 按钮内联在 `<summary>` 标题行最右侧**（点击 `preventDefault`/`stopPropagation` 阻止折展），**严禁在抽屉底部动态增行导致下方目录产生纵向抖动**；
   - 仅保留 5 项全局有效控件：`排除测试`、`只看精确连线`、`包含前端触发端`、`显示辅助函数`、`展开深度 (1–8)`。
4. **统一三大类目录树（空类整段隐藏）**：
   - **`对外接口 (N)`**：标题行右侧内联轻量分组下拉 **`[按业务域 / 按路由文件 / 按路径前缀 / 按关联表 ▾]`**（仅作用于对外接口大类，零 `disabled` 假耦合）；左侧 `▸/▾` 仅折展，**点组名进 L2A，点单条接口进 L3**；每行只留「彩色 Method + 简写路径 + 至多 1 个有区分度微标」；
   - **`异步事件 (M)`**：按 Broker（如 `Kafka` / `Redis` / `NATS`）分组；点大类标题进 L2B 总览，点单条 Topic 进 L2B 单通道拓扑；无 MQ 仓库整段隐藏；
   - **`核心任务 (K)`**：非 HTTP/Event 的可执行入口（CLI/命令函数、启动入口、核心函数），点击直接进 L3；不将未经提取的定时调度函数单列。

### 3.3 中栏：`ViewShell` + `<GraphStage>`

#### 3.3.1 统一画布头（40px）与按需提示条

- **左槽 `<ViewContextPath>`**：根态 `入口全景`，下钻逐级可点回退，**无 `←` 箭头**；加载、报错、空态同样传递同一条路径，禁止回退成 `全局`。
- **右槽 `<MetricsPopover>`**：唯一 1 枚可点击展开的计数胶囊，浮层仅显示纯中文指标明细（L1 入口/通道/异常数，L2A 接口/共享服务/表数，L2B 通道/已连通/断链数，L3 主流程步骤/已展开结构卡片/执行结果/变更数/事务框/方向）。
- **按需提示条**：平时 `0px`，仅在降级、截断或索引过期时展开 1 条克制提示。

#### 3.3.2 L1 入口全景

- 顶部只显示**三投影计数概览条**（全部取自已有汇总字段，不做无真值的因果推断）：`对外接口 N（M 组） · 异步事件 K（已连通 C / 断链 D） · 核心任务 T（触达 Top 50 时附截断提示）`；不展示当前未提取的「定时调度」来源，也不画跨三投影传递的「触达核心服务 / 数据表」箭头；
- 下方三大类响应式卡片网格（`对外接口分组`、`异步事件通道`、`核心任务`，空类整块隐藏）；每张卡片最多 **2 行 + 至多 1 个有区分度微标**（常态只读无风险卡片不贴噪声标）。

#### 3.3.3 L2A / L2B 横向拓扑画布

- **L2A API 分组共享下游去重图**：复用既有分组去重合并算法（`接口 → 处理函数 → 共享核心服务（标 N/M 共享）→ 数据表与事件`）；悬停临时预览上下游完整路径，**单击留在 L2A 锁定路径并在右栏原地查阅节点摘要**，点空白/`Esc` 解锁，**双击接口卡进 L3 全貌图**。
- **L2B 异步事件发布-订阅拓扑图**：复用既有三列正交图（`发布方 → 事件通道（已连通 / 无人消费 / 孤立订阅）→ 消费方`）；**点击任意消费方或发布方直接进对应 L3 执行流程**，实现「事件 → 下游消费流」闭环。

#### 3.3.4 L3 单入口全貌图（核心创新：原地展开与下钻）

- **舞台、ELK 统一建模与排版契约**：
  - 使用公共 `<GraphStage>` + `useGraphDirection("DOWN")` + `<DirectedHandles />`，默认纵向 **`TB ↓`**、左下控制岛支持一键切换 **`LR →`**；
  - **ELK 统一有向图建模（双方向自动重排，零硬编码两套坐标）**：入参结构建模为有向边 `入参结构 → 入口`，返回结构为 `正常返回 → 返回结构`，错误结构为 `早退/异常 → 错误结构`，消费方为 `发布事件 → 消费方`，事务框作为 ELK compound 容器（复合边挂在最低共同祖先并保留 `sections` 转绝对坐标）；切 `TB ↓ ↔ LR →` 时交给 ELK 随主轴旋转自然重排；
  - **展开结构预算与折叠**：沿用既有契约结构预算——单入口展开结构卡片总数上限 **`64`**、单结构字段超上限折为 `+N 字段`、嵌套结构展开深度 **`≤ 2` 跳**；触达上限时停止继续展开并给出克制提示；
  - **MiniMap 阈值**：按**画布当前实际渲染的总节点数（含已展开的结构卡与消费方卡）**判定 `≤ 6` 自动关闭 MiniMap；有标签分层图**层距 `≥ 84`**；右上角默认折叠 **`? 图例`** 浮层；
  - **节点零竖向裁切规范**：卡片须按内容档位预留充足固定/最小高度与内边距（常规节点与带底栏结构芯片节点分两档），内部行元素强制 `flex: none`，严禁因紧凑固定高度把主标题或副标题裁切半截。
- **ELK `layered` 自然分层与原地展开语言（与架构视图 `+ / −` 展开一致）**：
  - 统一有向边固定为：`前端调用方 → 入口`、`入参结构（及嵌套上游）→ 入口`、`入口 → 主干步骤 → 正常返回 → 返回结构`、`早退/异常 → 错误结构`、`发布事件 → 消费方`；不硬写额外定位容器，完全接受 **ELK `layered` 自然方向语义**：
    - **`TB ↓`（默认）**：前端调用方与入参结构（含嵌套上游）自然落在入口**上方** → 主干自上而下（早退/异常分支自然分列旁侧分支，不硬承诺全部压死在最右一列）→ 返回结构、错误结构与展开的事件消费方自然落在对应节点的**下方**；
    - **`LR →`（切换）**：前端调用方与入参结构自然落在入口**左侧** → 主干从左到右 → 返回结构、错误结构与展开的事件消费方自然落在对应节点的**右侧**。
  - **原地展开交互**：
    1. **入口与入参**：当「解析选项 → 包含前端触发端」勾选时，展示前端调用方卡（取消即隐藏）；入口卡底栏带紧凑可点击芯片（如 **`入参 CreateOrderReq +`**），点击 `+` 原地展开逐行字段表；含引用类型的字段行继续带 **`+`**，可递归展开嵌套结构体/枚举（`≤ 2` 跳）；
    2. **主干与事务**：前置中间件 → 业务步骤 → 条件判断 → 跨函数调用（带 **`+ 展开 / − 收起`** 按需函数级展开）→ 虚线圆角**事务范围框**（包裹同 `tx_scope` 的写表与事务内事件）；
    3. **事件与数据节点衔接**：
       - **`发布事件`** 节点自带 **`+ N 消费方`**（点击原地展开消费方卡，点击消费方卡直接**下钻**进该消费者 L3 流程）与 **`拓扑 ↗`**（跳 L2B 完整多对多拓扑）；
       - **`读取数据` / `写入数据`** 节点提供轻量跨视图 **`单表剖析 ↗`**（直跳独立 `data_model` 视图 L3 单表解剖图）；
    4. **出口与返回/错误**：结构芯片只取自该接口 `handler_ports` 的 **handler 级声明**，不是逐分支类型推断——`正常返回` 卡挂 `outputs` 中的声明返回结构（芯片 `声明返回 <Resp> +`），`异常退出` 卡挂 `errors` 中的声明错误结构（芯片 `声明错误 <Err> +`），点击原地展开字段表（含嵌套枚举/结构体继续展开）；`提前返回` 卡只显示 ICFG 已提取的字面量状态码/异常名，不挂未经证明属于该分支的 handler 级结构。多 handler 的端口逐 handler 独立保留并标注所属 handler，不混合成伪单一签名；非 HTTP/RPC/MCP 入口无 `handler_ports` 时不渲染声明返回/错误结构芯片；芯片文案统一用 `声明返回` / `声明错误`，避免被理解为该出口必然返回该类型；
    5. **悬空调用特例**：前端调用未匹配后端路由时（如 `POST /api/checkout`），直接落在 L3（前端调用方 → 悬空路由警示卡，保留可展开入参），不引入独立视图或模式。
- **5 类语义卡片（统一纯白底 / 暗色 `#1C1C20` + 3px 左侧语义强调条）**：

| 卡片类别 | 左强调条语义色 | 展示口径 |
|---|---|---|
| **入口 / 前置步骤** | 主交互蓝 | 协议/类型短标或真实中间件名 + 路径/函数名 + 源码位置（入口带入参折叠芯片） |
| **判断分支** | 警示琥珀 | 眉标 `条件判断` + 源码真实条件表达式 |
| **执行 / 调用步骤** | 中性灰（或蓝） | 眉标 `步骤` / `调用` + 函数名或合并摘要（可展开时带 `+ 展开`） |
| **数据 / 外部变更** | 警示琥珀（风险改赤红） | 眉标 `读取数据` / `写入数据` / `外部调用` / `发布事件` + 资源名（表带 `单表剖析 ↗`，事件带 `+ N 消费方` / `拓扑 ↗`） |
| **执行结果** | 成功绿 / 警示琥珀 / 异常赤红 | 眉标 `正常返回` / `提前返回` / `异常退出` + 字面量状态码/异常名；正常返回/异常退出可带接口级 `声明返回` / `声明错误` 折叠芯片，提前返回不贴未经分支级证明的结构 |

- **内部枚举 / 术语 → 用户可见中文对照表（严禁原样露出）**：

| 禁止出现在 UI 的内部词 | 统一替换的用户文案 |
|---|---|
| `ICFG` / `ICFG 深度` | `执行流程` / `展开深度` |
| `Entry` | `入口` |
| `ActionBlock` / `OpaqueStep` / `Continuation` | `步骤` |
| `CallSite` | `调用` |
| `BranchHead` / `LoopHeader` | `条件判断` / `循环` |
| `EffectPrim` | `读取数据` / `写入数据` / `发布事件` / `外部调用` |
| `NormalExit` / `EarlyExit` / `ExceptionExit` | `正常返回` / `提前返回` / `异常退出` |
| `DynamicGateway` / `DynamicSink` | `动态派发` |
| `Truncated` | `已达展开上限` |
| `Must` / `May` | `必然执行` / `条件执行` |
| `tx_escaped` | `事务外写入风险` |
| `folded_pure` | 默认静默旁路；开关文案 `显示辅助函数`（开启后显示折叠摘要卡，点击 `+ 展开` 再展开内部流程） |
| `flowMode` / `card.flow` / `api_endpoint` / `group_edges` | 严禁出现在用户界面 |

### 3.4 右栏：`RightShell` 双 Tab（扁平文档流、空节整节隐藏）

- **Tab 1 随当前画布自动切换**：
  - L1：**`全景摘要`**（2×2 健康计数 + 全部异常/风险待查清单，点条目直达 L2A/L2B/L3）；
  - L2A：**`分组档案`**（共享热点服务、重合/越界提示；锁定节点时原地切换为 **`节点摘要`**，提供 `进入单入口全貌 →` 与 `← 返回分组`）；
  - L2B：**`通道档案`**（Broker、完整 Topic、发布方与消费方列表，均带 `展开执行流 →`）；
  - L3：**`流程档案`**（新建 `FlowDossierPanel.tsx`）：
    1. 顶部对象头 + **`展开全部出入参` / `收起全部出入参`** 快捷按钮（仅存在出入参结构时渲染）；
    2. **执行结果**（替代原底部 `OutcomeMatrixPanel`）：悬停临时预览高亮对应 `path_node_ids`；**单击锁定路径，锁定状态下悬停其它行绝不得覆盖或破坏锁定**；再点已锁定行、点画布空白或按 `Esc` 解除锁定；
    3. **数据与外部变更**：按资源聚合展示动作、确定性（`必然执行` / `条件执行`）与风险标（如 `事务外写入风险`）；点击条目高亮中栏步骤；数据表条目带 **`单表剖析 ↗`**（跳 `data_model` L3），事件条目带 **`N 个消费方 · 拓扑 →`**（跳 L2B）。
- **Tab 2 固定 `证据与源码`**（共享 `SourceEvidencePanel`，定位选中节点或边的真实 `file:line`）。

---

## 4. 零包袱清理清单与契约守卫同步

遵循 [工作台架构与统一布局规范](workbench-layout-spec.md) L5.2「零历史包袱」铁律：

| 类别 | 目标路径 / 字段 | 处理方式 |
|---|---|---|
| 顶栏与前端 `ViewKind` | `contracts`、`events` 独立一等视图注册项与独立顶栏菜单入口 | **移除**（后端 API 保留供统一前端复用）；遵循 L5.2 零历史包袱铁律：`#v=contracts`、`#v=events` 与旧 `flow_mode` 仅在 `parseRecipe` 中安全回落至 `#v=flow`（L1 入口全景，不报错崩页） |
| 旧深链碎片 URL 参数 | `contract_group`、`contract_endpoint`、`contract_display`、`contract_hide_tests`、`event_channel`、`event_hide_tests`、`event_brokers`、`event_health`、`event_scope`、`event_topic_prefix`、`flow_mode` | **明确丢弃**，不维护旧深链映射适配层；统一视图仅保留精简新参数（`flow_level` / `flow_group` / `flow_topic` / `focus` / `flow_group_by` / `flow_signal` / `flow_hide_tests` / `flow_depth` / `include_callers` / `show_pure`） |
| 原 `contracts` / `events` 独立视图外壳 | `web/src/views/contracts/ContractsView.tsx`、`ContractsControls.tsx`、`web/src/views/events/EventsView.tsx`、`EventsControls.tsx` | 复用迁出纯计算/去重图/三列拓扑核心模块至 `web/src/views/flow/` 后**删除旧外壳** |
| 原 `flow` 7 个旧形态文件 | `web/src/views/flow/FlowSequence.tsx`、`FlowDecisionTree.tsx`、`FlowSideEffectSlice.tsx`、`OutcomeMatrixPanel.tsx`、`OutcomeMatrixPanel.test.tsx`、`FlowSwimlane.tsx`、`flowSwimlane.test.tsx` | **删除** |
| 冗余状态字段 | `web/src/state/recipe.ts`：`FlowRenderMode`、`FLOW_RENDER_MODES`、`FLOW_RENDER_MODE_LABELS`、`isFlowRenderMode`、`flowMode` 及分裂的 `contractHideTests`、`eventsHideTests` | **删除**；`recipeUrl.ts` 停止写出旧参数 |
| 导出参数适配（诚实投影，不新增 v2 导出器） | `web/src/state/exportParams.ts` | 本期不新增逐层 DSL 导出能力，也不声称导出等同当前像素：统一 `flow` 按层级映射到既有三投影并在导出说明中标注口径——L1/L2A → `contracts` 全量契约导出（**不按当前分组裁剪**）；L2B → `events` 导出（带当前 `topic_prefix` 时是前缀结果，不是单通道精确子图）；L3 → 既有 `flow` 的 `EntryFlowView` 调用步骤导出（**不含分支、事务框、执行结果与原地展开结构**）。若后续需要当前画布像素级导出，另立 v2 导出器专项。 |
| 保留沿用的选项 | `flowDepth`（`1–8`）、`flowHideTests`、`flowIncludeCallers`、`flowShowPure` 及对应 `params.ts` 字段（另新增 `flowExpandedFns` 经 `flowParams` 透传 `?expanded=...`） | **保留并统一** |
| 方向契约守卫（三张主画布全覆盖） | `web/src/graphDirectionContract.test.ts` | **`FlowExecutionCanvas`（L3）、`FlowGroupGraph`（L2A）、`FlowEventsGraph`（L2B）三张主画布全部接入 `<GraphStage>` + `useGraphDirection` + `<DirectedHandles />`**；**移除** `FlowSwimlane` 两处历史豁免，实现零豁免 |
| 布局与文案守卫 | `web/src/workbenchLayoutContract.test.ts`、`web/src/views/registry/index.tsx` | 同步校验 **3 组 8 视图**、统一左栏四层（无模式切刀/无返回按钮）、`<ViewContextPath>` 根态 `入口全景`、`<MetricsPopover>` 唯一计数胶囊及 §3.3.4 禁词守卫 |

---

## 5. 分批实施与验收门禁（Definition of Done）

- **Batch 1（后端精确契约与分层落地）**：
  - `karta-analysis` 层（不反向依赖 `karta-view`）：在 `icfg.rs` 为 `IcfgNode` 补齐 `expand_target: Option<String>` 与 `tx_scope: Option<String>`（`#[serde(default)]`），统一 `expanded_fn_ids` 放行折叠调用与纯工具（函数级展开），在 `reconcile_transactions` 按唯一活跃 `TxBegin` 保守推导 `tx_scope`；在 `flow.rs` 为 `EntryCandidate` 补齐 `has_write_effect`（命中 `EffectKind::is_write()` 排除纯内存 `StateMut`）与默认 `false` 的 `has_consistency_risk`，并按 `node.kind ∈ {Function, Method}` 且 `entry_kind ∈ {HandlerPattern, BinaryMain, PublicApiRoot}` 输出完整稳定排序的原始任务候选（不新增 `EntryKind::Function` / `ScheduledTask`）；
  - `karta-view` / `karta-viz-server` 统一装配 helper（Native/WASM/CLI 共用）：在 `business_flow.rs` 固定「结算 → 投影 → 压缩（含 `raw_id → display_id` 重映射与 `merged_spans`）」流水线，结合 `contracts` / `events` 投影剔除已覆盖函数并生成 `BusinessFlowView.{tasks, task_total, task_truncated, entry_risks}`（均 `#[serde(default)]`，保持既有 `candidates` 语义不变）；`entry_risks` 覆盖全部 Contracts endpoint ID 与核心任务 ID，仅用同代 `FlowIndex` 与 `FlowSnapshotBundle` 回填写/风险位；
  - 快照版本门禁：`FlowSnapshotBundle.schema` 升至 `2`，批快照生成写 `2`；Native/WASM/CLI 装载与 `snapshot_options_compatible` 拒绝 `schema < 2` 的旧快照命中默认请求，必要时提示「流程快照版本过旧，已现场构建」并回退现场构建；更新 `crates/karta-cli/tests/flow_golden.rs` 及旧快照回落测试。
- **Batch 2（顶栏 3 组 8 视图 + 三投影协调 + L1/L2A/L2B）**：收口 `registry/index.tsx`、`recipe.ts`、`recipeUrl.ts`、`exportParams.ts`（删除旧碎片深链参数、统一 `flowHideTests` / `filters.extracted_only`、实现按 `(generation, filterSignature)` 缓存与部分失败降级；导出仅按 §4 映射既有三投影并在导出说明中如实标注范围，不伪造 L3 全貌导出）；重写 `FlowControls.tsx`（4 层结构、`flex: none; overflow: visible`、`重置` 内联 `<summary>` 右侧 `0px` 抖动）；新建 `FlowOverviewGrid.tsx`，迁入并让 `FlowGroupGraph.tsx`、`FlowEventsGraph.tsx` 均接入 `<GraphStage>` + `<DirectedHandles />`；清理原独立 `contracts`/`events` 外壳与 `flowMode`。
- **Batch 3（L3 ELK 原地展开全貌图 + 流程档案 + 旧文件清理）**：新建 `FlowExecutionCanvas.tsx`（ELK `layered` 自然方向有向图建模、独立 `flowExpandedFns` 透传 `?expanded=...`、单入口结构预算 `64` / 嵌套 `≤ 2` 跳、原地展开 handler 级入参/声明返回/声明错误/嵌套字段表/消费方 + 悬空特例 + `TB ↓`/`LR →` 自动重排 + 充足节点高度零裁切）与 `FlowDossierPanel.tsx`（含一键全展/全收、执行结果悬停预览/点击锁定不破锁、资源聚合）；删除 7 个旧 `flow` 文件并移除 `graphDirectionContract.test.ts` 豁免。
- **Batch 4（双向直跳与全量门禁验收）**：接通 `业务流程 ↔ 数据模型` 双向直跳（`单表剖析 ↗` ↔ `查看执行流 →`）；完成全量门禁与真实浏览器验收。

### 量化验收清单

- [ ] `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全通过；
- [ ] `pnpm --dir web typecheck`、`pnpm --dir web test -- --run`、`pnpm --dir web build` 全通过（含 `graphDirectionContract.test.ts`、`workbenchLayoutContract.test.ts`、`hooksRules.test.ts` 零豁免）；
- [ ] 顶栏确认 3 组 8 视图（无 1 项孤岛下拉），`#v=contracts` / `#v=events` / 旧 `flow_mode=...` 访问不报错且新 URL 不含 `flow_mode`；
- [ ] `FlowGroupGraph`、`FlowEventsGraph`、`FlowExecutionCanvas` 三张主画布全部接入 `<GraphStage>` + `useGraphDirection` + `<DirectedHandles />`，`graphDirectionContract.test.ts` 零豁免；
- [ ] 三份投影共享单一 `flowHideTests` / `filters.extracted_only`，图代次变化时三套缓存、`handler_ports` 与 `flowExpandedFns` 全部正确失效，单投影失败不白屏整页；
- [ ] 典型 HTTP 写接口 L3 初次打开落在可读范围（目标 8–20 节点），压缩后 `OutcomeRow` 悬停/锁定高亮与源码锚点无断链；原地展开 handler 级入参、嵌套结构体、声明返回/声明错误结构与事件消费方均受 `64` 结构预算与 `≤ 2` 跳限制、零交叉零裁切，提前返回不贴未经分支级证明的结构，事件消费方可下钻至下游 L3 流程；
- [ ] `BusinessFlowView.entry_risks` 覆盖全部 Contracts endpoint 与核心任务；`事务风险` 芯片筛选计数、左栏/L1 微标与 L3 已结算风险一致；旧 `schema < 2` 快照不被默认请求静默命中，回退现场构建并给出提示；导出说明如实反映降级范围（不把旧 `flow` 调用导出或全量契约导出冒充当前画布）；
- [ ] `业务流程` L3 写表节点点 `单表剖析 ↗` 可直跳 `data_model` L3 对应表；`data_model` L3 读写函数点 `查看执行流 →` 可回跳 `flow` L3；
- [ ] 右栏「执行结果」悬停预览路径、单击锁定后悬停其它行不破锁定，点空白/`Esc` 解锁；左栏「解析选项」展开完整显示且「重置」触发下方目录 `0px` 跳动；
- [ ] 全屏 `1440×900` 真实浏览器亮/暗双主题逐角核查：零黑话、零横向溢出、零文字碰撞/竖向裁切、当前总节点（含展开卡片）`≤ 6` 关 MiniMap、有标签分层图层距 `≥ 84`。
