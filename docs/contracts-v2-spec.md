# 接口契约视图 v2 规划与设计规格

> [!NOTE]
> **已并入统一规格（归档留存）**：本规格定义的接口契约能力（分组共享下游去重、入参/返回/错误结构与嵌套字段展开、悬空/重合/`GET` 写异常信号）已合流至 [业务流程视图 v2 规划与设计规格](flow-v2-spec.md) 与 [工作台架构与统一布局规范](workbench-layout-spec.md)（3 组 8 视图架构）。后端 `contracts_view_with_context` 与 `handler_ports` 单一真值源继续保留复用，本文作为历史设计归档留存。

- **所属文档体系**：隶属 [karta 工作台架构与统一布局规范](workbench-layout-spec.md)（原 L2 第 3 节详设，现已并入第 4 节「业务流程 (`flow`)」）
- **目标产物**：后端投影 `crates/karta-view/src/boundaries/contracts.rs`（及 `contracts/` 子模块）、前端一等视图组件（左栏目录 + 中栏画布 + 右栏双 Tab 档案）

---

## 1. 视图定位与核心问题

**接口契约是顶栏「结构与依赖」工作台下的独立一等视图（`ViewKind = "contracts"`），不与其他视图捆绑二级切换条。**

它只回答一个工程问题：
> **仓库对外和对内暴露了哪些接口？谁在调、谁在处理、数据传向哪儿、哪些存在悬空调用/功能重复/语义冲突？**

核心立场：**Karta 不替开发者做主观武断的结论，而是把可回源码核实的静态结构事实按层次摆上台面。**

---

## 2. 后端投影数据契约（客观依据，不造假事实）

### 2.1 统一上下文入口

HTTP Bridge、WASM 与 MCP 必须通过唯一完整入口构建契约投影，严禁丢弃副作用或架构域上下文：

```rust
pub fn contracts_view_with_context(
    graph: &Graph,
    effects: Option<&EffectSummaryTable>,
    spec: Option<&ArchSpec>,
    options: &ContractOptions,
) -> ContractsView
```

### 2.2 端点档案与聚合拓扑数据模型

1. **`ContractEndpointCard`**（单接口事实底账）：
   - **基础身份**：`id`（规范 ID `endpoint:http|rpc|mcp:...`）、`protocol`、`method`、`path`、`label`、`health`（`connected` / `dangling_client` / `orphan_server`）、定义 `file:line`、`domain_id`；
   - **用途与弃用**：`doc`（优先端点文档、其次 handler 文档、其次 OpenAPI `summary`，缺失留空不编造）、`deprecated`（显式源码或 IDL 废弃标记）；
   - **处理方与数据契约（Schema / DTO）**：`handler_signatures`、按 handler 分组的 `handler_ports`（`signature / handler_name / structured / inputs / outputs / errors`，端口含 `binding / source / type_text / raw_type / dto_id`）与 `referenced_types`（含 `id / label / kind / file:line`、字段/变体摘要及 `request | response | error | reference` 角色）。后端一次解析签名并统一驱动主卡、DTO 下划线与边标签；显式请求语法优先，普通类型仅在自身或 `HasField` 字段含进程内运行时句柄时排除，禁止参数名黑名单。嵌套 DTO 沿 `HasField` 展开 1–2 跳，单端点共享 64 唯一节点预算，遇运行时子类型停止；
   - **调用规模**：生产 `caller_count`（去重）与独立统计的 `test_caller_count`（不受排除测试开关影响，不污染生产调用计数）；
   - **下游去向 `effects`**：`reads_tables`、`writes_tables`、`emits_events`、`external_calls`（每项带 `Must | May` 模态）与 `is_pure_utility`；
   - **单接口契约图 `flow`**：除 `calls_endpoint`、`handled_by`、`calls`、`reads_table`、`writes_table`、`publishes_event` 与外调边（每条 `calls_endpoint` 保留调用边自身真实触发 `line`）外，纳入入参/返回/错误 DTO 节点与 `has_field` 嵌套边，并透传 `DbTable` 已知列摘要与 `Struct`/`Enum` 字段摘要；同一 `(src, dst, relation)` 跨多行调用保留全部触发行证据供右栏查看，但在图上**聚合为单条带计数（如 `调用 ×3`）的边**，禁止画出多条重合平行线，同时弱化/过滤纯错误构造函数噪音（如 `::new` / `::default`）；
   - **客观治理信号 `signals`**：
     - `dangling_client`：有仓内调用但缺少服务端路由实现（**唯一红色高危告警**）；
     - `read_method_has_write_effect`：`GET`/`HEAD` 下游出现写副作用（附 `Must`/`May`）；
     - `cross_domain_drift`：路由或 handler 归属业务域与写库表归属域不一致；
     - `similar_endpoints`：下游资源 Jaccard 相似度候选及共享调用/表/类型列表；
     - `zero_in_repo_callers` / `zero_test_refs` / `no_downstream_effects`：**纯客观计数标签，属于中性事实，绝不计为红色故障**。

2. **`ContractGroupCard` 与 `group_edges`**：
   - 分组按「路由文件（默认） / 路径前缀 / 关联表 / 业务域（有 `ArchSpec` 时启用）」完整聚合，汇总数字不受目录单次输出上限影响；
   - `group_edges` 聚合真实的「调用方模块 → 分组」和「分组 → 处理方模块」连线及真实 `call_count / handler_count / dangling_count`，**绝不伪造分组间边**。

3. **下游重合度降噪规则**：
   - 倒排索引避免 $O(N^2)$ 计算；
   - 当仓库非空特征端点数 `>= 5` 时，在 `> 20%` 且 `>= 4` 个端点中出现的高频基础设施/框架类型（如 `AppState`、`AppError`）以及 `::new`/`::default` 构造函数调用从重合特征集中自动剔除（数据表保留）；
   - 不同 HTTP 动词（`GET` 与 `POST/PUT/DELETE` 等 CRUD 兄弟接口）之间不互判重合；
   - 仅共享 DTO 类型且无共享核心调用/数据表时，要求 `shared_types.len() >= 2 && jaccard_bps >= 5000`。

---

## 3. 三栏逐层元素职责（L1 全景 ↔ L2 分组共享下游 ↔ L3 单接口契约定义图）

> **全局外壳约束**：原型中右上角的 `[L1 契约全景 | L2 分组共享下游 | L3 单接口契约图]` 仅用于演示评审时快速跳转对比，**严禁放进正式产品的 44px `TopBar` 全局外壳**。真实产品完全依靠面包屑、左栏树与画布卡片完成自然往返。

### 3.1 三层视角总览与导航路径

核心判断：
- **L1 契约全景**：在 30+ 组 / 100+ 端点规模的真实仓库里若按单列 ELK 竖排卡片，会撑成数千像素高的细长面条，改为顶部耦合总览条 + 按目录/域聚簇的响应式卡片网格，适合跨组定位异常；
- **L2 分组共享下游去重图（默认主舞台）**：一个路由文件 / 业务域通常 3–12 条接口，同组接口合并去重下游服务、表与事件后，画布密度恰当，能一眼看出**漏鉴权/漏接公共服务、读接口写表、重复实现、共写同表**等真实问题；
- **L3 单接口契约定义图**：Karta 是以图表为主体的工作台，查看单条接口细节的目的不是看缩水版 L2 的 3–4 个调用框，也不是去右栏点源码拼参数，而是**用一张图直接看清这条接口的具体定义——路由与处理签名、入参/返回/错误 DTO 字段结构、嵌套类型、生产/测试调用方及读写表/事件承诺**。它与顶栏一等视图 `业务流程 (flow)` 严格正交（契约 L3 看「契约定义与数据边界」，`业务流程` 看「函数内部控制流分支、终态与事务边界」）。

| 层级 | 状态值（`ContractDisplay`） | 怎么进入 | 中栏画布定位 | 右栏 Tab 1（Tab 2 固定「证据与源码」） |
|---|---|---|---|---|
| **L2 分组共享下游图（默认）** | `"group"` | **打开视图默认落点**（优先含异常组，其次首个多接口主分组）；点左栏**分组名**；点 L1 **分组卡**；点 L3 面包屑**组名**；点右栏 `← 返回分组共享下游图` | 接口 → 处理函数 → 去重共享服务 → 去重表/事件（不设顶部静态伪列头条）；悬停临时预览、单击任意节点锁定上下游高亮且留在 L2、双击接口卡进入 L3 | **分组档案**（L2 锁定选中某条接口时切换为该接口的「接口档案」，顶部提供 `← 分组档案` 与 `单接口契约图 →`） |
| **L3 单接口契约定义图** | `"endpoint"` | 点左栏**单条接口**（左栏保持树层级直达 L3 不变）；双击 L2 **接口卡**；点 L2 选中接口档案顶部的 **`单接口契约图 →`**；点 L2 组内接口行尾下钻动作或 L1 异常条目 / 相似接口 | 以接口契约主卡为中心的可视化契约定义图：路由与入参/返回/错误签名 + DTO/Enum 字段类图（沿 `HasField` 展开 1–2 跳）+ 按需调用方（生产/测试）+ 聚合去噪后的核心服务与表（含列）/事件承诺 | **接口档案** |
| **L1 契约全景** | `"overview"` | 点画布头面包屑最左端 **`契约全景`** | 顶部模块耦合总览条 + 按目录/域聚簇的响应式分组卡片网格 | **全景摘要** |

### 3.2 左栏：纯接口契约导航与筛选（三层共用不变）

**严格自上而下固定顺序**：`搜索框 + 分组下拉 → 异常快捷芯片 → 解析选项（默认折叠白底圆角抽屉） → 单行分组目录树`；**严禁将「解析选项」摆在搜索框上方**，不放任何跨视图开关或盲输文本框。

| 层级 | 元素 | 唯一职责与呈现约束 |
|---|---|---|
| **第 1 层：快速定位与分组** | 唯一搜索框 + 分组下拉 | • 搜索框使用 `type="text"` 配**唯一自绘清空按钮 `×`**，即时按关键字匹配 URL 路径、路由文件、Method、签名、DTO 与读写表；<br>• 分组下拉提供 `路由文件` / `路径前缀` / `关联表`（仅有业务域的仓库才出现 `业务域`）。 |
| **第 2 层：异常快捷筛选** | 动态异常滤点芯片 | 仅渲染当前仓库**真实命中 > 0** 的治理芯片（`悬空 N`、`重合 M`、`GET 写`、`越界`、`已废弃`）；全仓未命中的芯片不占屏幕。 |
| **第 3 层：解析选项** | 默认折叠白底圆角 `<details>` 抽屉 | • 位于异常芯片正下方、目录树正上方，包裹为独立白底圆角卡片（`var(--bg-card)` + `1px solid var(--border-subtle)`）；仅放 **`排除测试`** 与 **`只看精确连线`**（多协议仓库才出现协议筛选按钮）；<br>• **污点隔离**：仅当抽屉内部选项相对默认值被改过时，标题显示 `· 已调整` 并在抽屉**最底端**提供 `恢复默认`；外部搜索词与芯片点击绝不触发抽屉重置按钮。 |
| **第 4 层：单行分组目录** | 折叠分组树（双交互拆分） | • **彻底删除「当前仅看单组」模式与对应提示条**：左栏始终保留完整过滤后的分组目录树；<br>• 自动裁去全部组共有的根目录前缀；未解析的悬空路由收归置顶 `未解析路由`（标 `悬空 N` 胶囊）；<br>• **分组头双交互拆分（左栏直达分工）**：左侧独立 `▸/▾` 按钮**仅折展**，右侧**组名按钮点击进入该组 L2**（L2 态高亮当前激活组）；点击组内具体接口行**直接进入 L3**（L3 态高亮当前激活接口）。左栏负责跨层精确直达，与 L2 画布内「单击锁定不跳层」互不干扰；<br>• 组内多个端点自动折叠公共 URL 前缀为 `…/`；每行严格单行：**`[Method] 简写路径 [极简异常圆点]`**，绝不塞签名和中性噪声胶囊；<br>• 若命中超大仓库单次预算上限，仅在目录树**最末尾**提供「继续加载」提示，不置顶暴露裸数字框。 |

**筛选作用域一致性硬约束**：
- **左栏全部 4 类筛选（搜索框、分组下拉、异常芯片、解析选项）必须同时作用于左栏目录与当前中栏画布**；
- 停留在 L1 或 L2 时，输入搜索词、切换分组或点击异常芯片仅实时过滤对应画布中的分组/接口集合，**绝不强制跳层**。

### 3.3 中栏：100% 纯画布舞台（三层各自提供独立信息价值）

- **画布头**：
  - 左槽上下文路径：`契约全景 / <分组名> / <Method 路径>`（前置段固定 `flex: none` 完整显示，仅末端项省略号截断，零重叠碰撞；每一级均可点回对应层）；
  - 右槽：核心计数胶囊（L1 显示 `G 组 · E 端点 ▾`，L2 显示 `E 接口 · N 去重节点 ▾`，L3 显示当前端点状态或 `E 端点 ▾`）。
- **L2 分组共享下游去重图（默认主视图）**：
  - 数据来源：纯前端基于当前分组内可见端点的真实 `endpoint.flow.nodes` / `endpoint.flow.edges` 合并去重（按稳定 `node.id` 去重，不含上游 `caller` 节点，**绝不伪造任何边**）；
  - 节点列结构（左到右分层排布，空列自动隐藏）：`接口 → 处理函数 → 共享服务（去重） → 表与事件（去重）`；**严禁在画布顶部放置静态等分列头条**（因画布可缩放、平移与自适应居中，顶部静态栏必然与画布节点列错位，且与卡片角色标和画布头计数胶囊冗余、易误导为二级导航）；
  - 接口卡片眉标与主标题重组：左列接口卡**不再印制冗余眉标「同组接口」**（面包屑与左栏已明示当前分组）；左上角眉标直接展示 **HTTP Method 语义色标**（`GET` / `POST` / `PUT` / `DEL` 等；非 HTTP 展示 `RPC` / `MCP`），卡片主标题仅展示简洁路径（避免 Method 与路径挤在一行过早截断），右上角仅在命中异常时放极简标签（如 `悬空` / `GET 写`）；
  - 名称消歧：对 `new`、`from_state`、`default`、`from` 等泛化短方法名，统一从 `node.id` 提取 `Type::method` 限定名（如 `Service::new`、`AppError::new`），避免多个不同服务同名混淆；
  - 共享权重排序：服务与表/事件按被同组接口命中的数量降序排列（共享最多的排在最上方）；命中 `≥ 2` 个接口的节点标注 `N/M 个接口共享`（主强调色），命中 1 个接口的保持中性提示；
  - **交互三段式拆分（悬停预览 / 单击锁定 / 双击下钻）**：
    - **悬停（Hover）**：悬停任意画布节点（或右栏「共享下游资源 / 组内接口」列表行）仅触发临时**上游 + 下游完整 BFS 传递高亮**预览，非连通节点与连线淡化；鼠标移开后回落至当前已锁定节点的高亮态（无锁定时恢复全图）；
    - **单击任意节点（含接口卡）——留在 L2 并锁定高亮**：
      - 单击**接口卡**：**不跳离 L2**，锁定（Pin）该接口的完整 BFS 上下游高亮链路，便于把鼠标移去右栏查阅详情时保持对照；右栏 Tab 1 切换为该接口的完整「接口档案」（头部提供 `← 分组档案` 与 `单接口契约图 →`），并同步选中该接口定义以便切至 Tab 2 查看源码；
      - 单击**处理函数 / 共享服务 / 表 / 事件**：同样**锁定**连向该节点的全部上游接口与下游链路，右栏切至 Tab 2「证据与源码」定位源码（用户仍可随时切回 Tab 1 查看分组档案）；
    - **取消锁定**：点击画布空白处、按 `Esc`、切换当前分组或改变筛选导致该节点不在当前组时，自动清除锁定态，高亮恢复全图，右栏 Tab 1 回到「分组档案」；
    - **进入 L3**：仅当**双击**接口卡，或点击右栏选中接口档案顶部的 **`单接口契约图 →`** 按钮时，才进入 L3 单接口契约定义图；
  - **方向切换一致性**：`L2` 与 `L3` 两个 ELK 画布均必须接入 `GraphStage` 统一方向切换（`LR → / TB ↓`），严禁出现 L3 有、L2 没的控制岛分裂。
- **L1 契约全景（适配 30+ 组 / 100+ 端点真实规模）**：
  - 顶部**模块耦合总览条**：横向展示 `调用方模块 (N 端点) ──► 当前筛选契约集合 (G 组 · E 端点) ──► 处理方模块 (M 端点)`，随左侧筛选实时刷新计数；
  - 下方**按目录/域聚簇的自适应卡片网格**：使用 `repeat(auto-fill, minmax(195px, 1fr))` 多列网格排布（如 `未解析路由` 置顶，其余按公共目录段或业务域分簇），彻底淘汰将 30+ 个分组单列竖排成数千像素高 ELK 长条的做法；
  - 每张分组卡片展示：组名、端点数、去重下游服务数，以及有区分度的异常/状态微标（`悬空` / `GET 写` / `重合` / `越界` / `已连通`，常态中性事实不贴标签）；
  - 点击任意分组卡片即进入该组 L2 分组共享下游去重图。
- **L3 单接口契约定义图**：
  - **左进 → 中契约 → 右 1（输出 DTO / 独立处理方）→ 右 2（下游承诺）分区布局（贴合 16:9 宽屏，严禁堆成一列竖塔）**：
    - **左列（输入契约 & 消费面）**：入参 DTO（`Struct`/`Enum`/`TypeAlias` 字段卡，沿 `HasField` 向外展开 1–2 跳嵌套子结构）位于接口主卡左侧，边由入参 DTO **向右连入**契约主卡（严禁反画成接口向右吐出入参）；存在仓内生产调用方或测试覆盖时排在最左侧连入，无调用方时不占空列；
    - **中列（接口契约主卡）**：聚焦路由契约本身（协议/Method 语义色标 + 完整路径 + 文档/废弃/告警标识 + 拆解后的入参/返回/错误契约摘要；点击查看路由注册绑定源码），**不再将单处理方吞入主卡，也不在主卡内重复印制不可点击的 `处理函数 <name>` 行**；**严禁把签名藏进 HTML `title` tooltip**；不保留中英文叠写双语标签（如 `POST 接口契约 HTTP CONTRACT`、`入参 CLIENT INPUT`、`REQUEST 入参结构`、`ERROR 错误类型` 一律精简为简洁中文/极简标），并**剥离框架依赖注入容器**（如 `State<AppState>` 不作为对外契约主体栏占据主卡高度）；
    - **右 1 列（输出契约与处理实现，上下严格分区零交叉）**：
      - **上区**：返回/错误类型 DTO 卡片（含字段/变体及 1–2 跳嵌套），由契约主卡向右连出；
      - **下区**：**独立可点击的 `处理方` 节点**（单处理方与多处理方逻辑完全统一，不再做单处理方约简），由契约主卡以 `处理` 边连入；点击该节点直接查看处理函数实现源码与自身业务逻辑（解决约简后只能点细连线才看到 handler 代码、甚至无下游调用时完全无法点看 handler 的问题）；
    - **右 2 列（下游行为承诺）**：由 **`处理方` 节点**（而非 HTTP 契约主卡）连出至鉴权守卫与核心业务服务（同 `(src, dst, relation)` 多行调用聚合为单边并标 `调用 ×N`，过滤/弱化纯构造噪音）→ 读写数据表（卡片内直接展示已知列与 `Must/May` 模态）/ 异步事件 / 外调接口；**严禁把处理方或下游服务夹在多个入参/出参 DTO 中间造成连线交叉**；
  - **图形克制与缩放体验**：保持横向均衡的高可读缩放比例（避免单列竖塔被压到 60% 以下）；L3 单接口图节点 `≤ 12` 自动关闭 MiniMap（避免小图右下角挂无用蓝块），ELK 层距 `≥ 84`，接入统一 `GraphStage` 方向切换（`LR → / TB ↓`）。

### 3.4 右栏：`<层级档案> | 证据与源码` 双 Tab（随层联动，扁平文档流）

- **容器纪律**：`min-width: 0; max-width: 100%; overflow-x: hidden`，长路径与长函数签名自动折行在右栏内，绝不裁切右上角 `×` 按钮和 `展开执行流 →` 按钮。
- **Tab 1 随 `contractDisplay` 动态切换标题与内容**：
  1. **L1 — `全景摘要`**：
     - 2×2 全仓健康摘要（总端点数 / 已连通 / 悬空调用 / 下游重合等真实计数）；
     - 异常与待核查清单（悬空调用 / GET 写 / 越界 / 重合），点击任一条直达对应分组（L2）或端点（L3）。
  2. **L2 — `分组档案`（锁定选中接口时原地切换为 `接口档案`）**：
     - 未锁定接口时，Tab 1 固定展示分组头（分组全名 + `E 条接口 · S 个共享下游资源`）；
     - **同组共性差异提示**（命中时出现）：组内带处理方的接口 `≥ 2`，且某服务被 `≥ 50%` 且 `≥ 2` 条接口调用、但仍有少数接口未调用时，列出未调用接口链接（点击进 L3 核查漏鉴权或漏接公共服务）；
     - **共享下游资源列表**（仅非空时出现）：带 `N/M` 比例徽标，**悬停与 L2 画布双向联动高亮整条链路**，点击查看源码并锁定该节点链路；
     - **组内接口列表**：每行 `Method 色标 + 简写路径 + 极简异常微标`，悬停与 L2 画布联动；**交互对齐画布**：单击行 = 在 L2 锁定选中该接口（高亮链路并在右栏展示其接口档案，不踢出 L2），行尾提供显式下钻按钮 `→`（或双击）进入 L3；
     - **锁定选中接口态**：在 L2 锁定选中某条接口后，Tab 1 标题与内容切换为该接口的「接口档案」，顶部提供 **`← 分组档案`**（解除接口锁定回到组摘要）与 **`单接口契约图 →`**（进入 L3）。
  3. **L3 — `接口档案`**（中栏画布已可视化呈现接口定义与 DTO 字段，**严禁右栏与中栏画布 100% 复读 DTO 字段明细**；进入 L3 时默认可展示该接口/handler 的「证据与源码」，Tab 1「接口档案」仅保留画布未展开的补充信息，**空维度整节隐藏，不为缺失字段画占位箱**）：
     - 固定对象头：Method 标 + 完整路径 + 状态/规模行（`HTTP · 路由文件:行号 · N 处理方 · M 仓内调用`）+ **`展开执行流 →`**（跳入 `业务流程` 视图，使用 `flex-wrap: wrap` / `flex-shrink: 0` 硬性防裁切，确保任何右栏宽度下 100% 完整可见、绝不裁掉右侧箭头或文字）+ 源码注释 `doc`（如有）；
     - 异常与越界（命中时优先置顶）：`悬空调用`、`GET 写副作用（Must/May）`、`跨域写表`、`已废弃`；
     - 原始完整签名：仅展示完整 handler 原始签名代码块，不再逐条复读画布已渲染的入参/返回/错误 DTO 字段清单；
     - 仓内调用方（仅 `> 0` 时出现）：模块名 + 调用函数名 + `file:line`，点击即跳至精确调用行；
     - 数据与下游去向（仅非空时出现）：分组呈现 `读表` / `写表` / `发事件` / `外调` 及 `Must/May` 模态（点表直跳 `数据模型`，点事件直跳 `异步事件`）；
     - 相似接口（置于档案最末，仅命中时出现）：目标接口 + 相似度 + 共享核心资源短名胶囊，超过 3 条自动折叠；
     - 底部回退动作：`← 返回分组共享下游图`。
- **Tab 2 — `证据与源码`**：组合公共 `SourceEvidencePanel`，在点击中栏任意卡片（接口、DTO、嵌套类型、调用点、服务、表）或聚合边时直达对应精确源码行与 200 行高亮预览，支持跳转 VS Code。

---

## 4. 现有实现差异核对与代码改造清单（零历史包袱）

> 本节基于当前仓库源码逐文件核对得出；所有改动严格遵循 [工作台架构与统一布局规范](workbench-layout-spec.md) L5.2「零历史包袱」铁律，不留旧枚举别名或兼容分支。

### 4.1 核心差异对照表

| 维度 | 当前仓库实现 | 目标设计（原型已验证） | 关键差异与问题 |
|---|---|---|---|
| **视图层级与默认落点** | `ContractDisplay = "diagnostics" \| "topology"`，默认 `"diagnostics"`（`web/src/api/types.ts:1049`、`web/src/state/recipe.ts:264`） | `"overview" \| "group" \| "endpoint"`，默认 `"group"` | 缺少 L2 分组共享下游去重图；默认落进 3–4 节点的单接口流向，主舞台空旷 |
| **分组点击语义** | `recipeAfterTopologyGroupClick` 设 `contractDisplay: "diagnostics"` + `contractGroup`（`contractsTopology.ts:293-300`），并传 `group` 给后端裁剪 | 纯前端聚焦该组进入 L2；后端请求固定 `group: null` 保持完整目录 | 当前点分组变成「滤左栏 + 看单接口」，产生「当前仅看单组」二级过滤陷阱 |
| **左栏分组头交互** | `.contract-tree-head` 是单个 `<button>` 仅触发折展，存在「当前仅看单组」横幅（`contractsDiagnostic.tsx:1174-1218`） | 左侧 `▸/▾` 仅折展，右侧组名进 L2；删除「当前仅看单组」横幅 | 无法从左栏直接切到分组视图，且左栏会丢失其他分组上下文 |
| **L1 全景画布布局** | ELK 单列竖排 `264×96` 节点、`nodeNode: 30`、`fitMinZoom={0.5}`（`contractsTopology.ts:27-35`、`ContractsView.tsx:436`） | 顶部模块耦合总览条 + 按目录/域聚簇的响应式卡片网格 | 30+ 组真实仓库竖排高达数千像素，裁切严重、折线与计数气泡拥挤 |
| **右栏 Tab 感知** | `registry/index.tsx:217-228` 与 `ContractDossierPanel`（`contractsDiagnostic.tsx:1638-1662`）写死 `"接口档案"` | 按层切换 `"全景摘要" \| "分组档案" \| "接口档案"`，L2 支持与画布双向悬停联动 | 切到全景后右栏仍停留在某一条旧端点档案，无法支撑跨组核查与差异提示 |
| **悬停高亮与聚焦态** | `useInteractiveGraph.ts:84-108` 仅高亮 1 跳邻边，`:206-214` 硬编码 `#0d9488`/`#d97706`；`graph.css:58-65` 未覆盖契约节点 | L2 支持上游+下游 BFS 完整链路高亮；全线使用语义 Token 并补齐契约节点聚焦态 | 悬停中间节点不能串亮整条路径，且悬停瞬间染回旧高饱和青/橙色 |
| **视觉 Token 一致性** | `views-business.css:449-453,479-480,566,663-664` 残留硬编码 `rgba(...)`；`ContractsControls.tsx:89-92` 为裸虚线 `<details>`；`App.tsx:234` 旧 `theme-color` | 统一使用 `tokens.css` 的 `--accent-bg/--sem-*-bg` 与淡边框；「解析选项」白底圆角卡片；`theme-color` 对齐 `#0E0E10`/`#FFFFFF` | 局部色彩发杂、视觉与 L3.5 Zinc 纯净中性规范不一致 |

### 4.2 逐文件改造清单

1. **状态与 URL 协议**
   - `web/src/api/types.ts`：`ContractDisplay` 直接改为 `"overview" | "group" | "endpoint"`（不保留 `"diagnostics" | "topology"` 别名）。
   - `web/src/state/recipe.ts`：`defaultRecipe().contractDisplay` 改为 `"group"`；`normalizeRecipe` 中非法值回落 `"group"`；`contractGroup` 语义明确为「当前 L2 聚焦分组 ID」。
   - `web/src/state/recipeUrl.ts`：`parseRecipe` 的 `contract_display` 允许值更新为 `["overview", "group", "endpoint"]`，旧值或非法值统一回落 `"group"`。
2. **请求边界解耦**
   - `web/src/state/params.ts`：`contractParams(recipe)` 固定传 `group: null`（不再把 `recipe.contractGroup` 传给后端），保证选中分组后左栏始终保有完整目录树；仅当超大仓库 `data.truncated === true` 且目标分组端点不在首批结果中时，由视图按需单独拉取该组端点供 L2 渲染，且绝不覆盖左栏目录数据。
3. **中栏三层画布改造**
   - 新增 `web/src/views/contracts/contractsGroupGraph.ts`：纯函数构建 L2 分组共享下游去重图（按 `node.id` 去重、排除上游 `caller`、提取 `qualifiedContractFlowLabel` 限定方法名、按命中数降序排序、计算同组共性差异 `deviations`、提供上游+下游 BFS 连通集合纯函数）。
   - 重构 `web/src/views/contracts/contractsTopology.ts`：将单列竖排 ELK 输入替换为 L1「模块耦合摘要 + 按目录/域聚簇卡片分组」纯模型；删除 `recipeAfterTopologyGroupClick`，改为导出 `recipeForContractOverview` / `recipeForContractGroup` / `recipeForContractEndpoint`。
   - 改造 `web/src/views/contracts/ContractsView.tsx`：
     - 主体由两分支改为 `overview` / `group` / `endpoint` 三分支；
     - 默认进入视图且 `contractGroup` 为空或不在当前可见组时，确定性回落到首选可见组（优先含异常组，其次首个多接口主分组），**不强制写入 `contractEndpoint` 把用户拉进 L3**；
     - L3 流向节点标签复用 `qualifiedContractFlowLabel`，统一卡片视觉层次并保持 `≤ 6` 关 MiniMap；
     - 同步三层面包屑（`契约全景 / <分组名> / <Method 路径>`）与右槽计数胶囊。
4. **左栏双交互拆分与去单组裁切**
   - `web/src/views/contracts/contractsDiagnostic.tsx`：
     - 删除 `ContractsOutline` 中 `当前仅看单组 [显示全部分组]` 区块，并移除 `buildCatalogSections` 按 `selectedGroupId` 过滤其他分组的分支；
     - 将 `.contract-tree-head` 拆分为独立折叠按钮（`▸/▾`，仅切换展开态）与组名按钮（点击调用 `recipeForContractGroup` 进入该组 L2，L2 态高亮激活组）；
     - 保留筛选作用域一致性：在 L1/L2 中输入搜索词、切换分组或点异常芯片时，同步过滤左栏与画布，不改变当前 `contractDisplay`。
   - `web/src/views/contracts/ContractsControls.tsx` 与 `web/src/views/contracts/contractsView.css`：将「解析选项」抽屉包为独立白底圆角卡片（`background: var(--bg-card)`、`border: 1px solid var(--border-subtle)`、`border-radius: 6px`）。
5. **右栏三态档案与悬停双向联动**
   - `web/src/views/contracts/contractsDiagnostic.tsx`：新增 `ContractOverviewDossier`（L1 全景摘要 + 可点击异常清单）与 `ContractGroupDossier`（L2 分组头 + 共性差异提示 + 可悬停共享下游资源 + 组内接口列表）；在 `ContractEndpointDossier` 底部补充 `← 返回分组共享下游图`。
   - `web/src/views/registry/index.tsx`：按 `recipe.contractDisplay` 动态设置 `right.label` 为 `"全景摘要"` / `"分组档案"` / `"接口档案"` 并渲染对应面板，透传双向悬停回调。
   - `web/src/App.tsx`：维护轻量的契约共享悬停节点状态（`contractHoverNodeId`）供中栏 L2 与右栏分组档案双向联动；将 `:234` 的 `meta[name="theme-color"]` 更新为暗 `#0E0E10` / 亮 `#FFFFFF`。
6. **图交互全链路高亮与旧色清理**
   - `web/src/hooks/useInteractiveGraph.ts`：新增可选高亮模式（默认保持既有 1 跳，L2 启用上游 + 下游 BFS 传递高亮）；将 `:206-214` 硬编码 `#0d9488` / `#d97706` 替换为 `var(--sem-trait)` / `var(--sem-fn)`。
   - `web/src/styles/graph.css`：在 `:58-65` 聚焦选择器中补齐 `.contract-flow-node` 与 `.contract-group-node` 的 `.focus-node` / `.secondary-compare` 样式。
7. **CSS 视觉 Token 统一**
   - `web/src/styles/views-business.css`：替换 `:449-453`、`:479-480`、`:566`、`:663-664` 等处残留的硬编码 `rgba(15,118,110,...)`、`rgba(180,83,9,...)`、`rgba(200,50,38,...)`、`rgba(124,58,237,...)`，统一采用 `tokens.css` 的 `--accent-bg/--accent-border`、`--sem-trait-bg/--sem-trait-border`、`--sem-fn-bg/--sem-fn-border`、`--sem-risk-bg/--sem-risk-border`；补充 L1 模块耦合条与目录聚簇网格、L2 列头与共享节点柔边、白底抽屉样式。
8. **测试同步重写（按 L5.2 铁律）**
   - 更新 `web/src/state/recipeUrl.test.ts`、`web/src/views/contracts/ContractsView.test.tsx`、`ContractsControls.test.tsx`、`contractsDiagnostic.test.tsx`、`contractsTopology.test.ts`；
   - 新增 `web/src/views/contracts/contractsGroupGraph.test.ts`，覆盖节点去重、排除 `caller`、命中计数排序、泛化方法名限定、同组共性差异检测与 BFS 上下游高亮；
   - 保持 `web/src/hooksRules.test.ts` 全绿。

### 4.3 L2 交互与视觉收口增量改造清单

1. `web/src/components/shell/GraphStage.tsx`：新增可选 `onNodeDoubleClick?: (node: N) => void`，转发 React Flow 的 `onNodeDoubleClick`。
2. `web/src/App.tsx`：在现有 `contractHoverNodeId` 旁新增 L2 锁定节点状态（`contractPinnedNodeId`），并在切换视图/层级/分组、更改筛选使节点不可见、点击画布空白或按 `Esc` 时自动清空。
3. `web/src/views/contracts/ContractsView.tsx`：
   - 删除顶部 `.contract-group-column-heads` 静态伪列头条；
   - 改造 `GroupNodeCard`：接口卡左上角改用 `contractMethodToken` 渲染 Method 色标（去掉「同组接口」冗余眉标），主标题仅展示简洁路径，右上角仅在异常时渲染极简徽标；
   - `ContractGroupStage` 合并焦点口径 `activeFocusId = hoverNodeId ?? pinnedNodeId` 驱动 BFS 链路高亮；
   - 拆分画布事件：`onNodeClick` 对接口卡与下游节点统一留在 L2 并锁定 `pinnedNodeId`（点接口卡激活右栏接口档案，点下游节点切 Tab 2 源码），`onNodeDoubleClick` 仅在接口卡上调用 `recipeForContractEndpoint` 进入 L3，`onPaneClick` 清除 `pinnedNodeId`。
4. `web/src/views/contracts/contractsDiagnostic/DossierPanel.tsx`、`GroupDossier.tsx`、`EndpointDossier.tsx` 与 `web/src/views/registry/index.tsx`：
   - `DossierPanel` 与 `registry/index.tsx` 在 `contractDisplay === "group"` 且 `pinnedNodeId` 命中当前组内某接口时，右栏 Tab 1 标题切为「接口档案」并渲染 `ContractEndpointDossier`（传入 `onBackGroup` 作为 `← 分组档案` 解除锁定、`onOpenEndpointFlow` 作为 `单接口契约图 →` 进入 L3）；
   - `GroupDossier` 的「组内接口」行改为单击锁定选中该接口、行尾 `→` 或双击进入 L3，并补齐 Method 色标（`contractMethodToken`）。
5. `web/src/views/contracts/contractsDiagnostic/Outline.tsx`：**保持现有方案 2 不变**（点组名进 L2，点具体接口行直接进 L3）。
6. `web/src/views/contracts/contractsView.css` 与对应单测（`ContractsView.test.tsx`、`contractsDiagnostic.test.tsx`）：清理伪列头样式，补充接口卡 Method 眉标/锁定态与行尾下钻样式，补全 L2 单击锁定、悬停回落锁定态、`Esc`/空白解锁与双击进 L3 的测试用例。

### 4.4 L3「单接口契约定义图」与 GraphStage 方向统一改造清单

- **后端静态提取与投影增强（Rust，全静态 AST 不猜）**：
  1. **语言解析器**（`crates/karta-rust/src/walk.rs` 及其他语言 crate 对应 `Struct`/`Enum` 提取处）：提取紧凑字段/变体摘要写入 `Node.signature`（与 `crates/karta-artifacts/src/data/orm.rs` 存表列风格一致，受长度上限约束，避免图体积膨胀）；
  2. **`crates/karta-view/src/boundaries/contracts/evidence.rs`**：
     - 结合 `handler` 签名输出 `handler_ports` 并对 `referenced_types` 标出契约角色（`request` / `response` / `error` / `reference`）；显式请求提取器/注解优先，显式注入与顶层运行时容器排除，普通类型按图内字段运行时句柄排除；
     - 沿图内 `Relation::HasField` 展开 1–2 跳嵌套子 DTO 节点与边进入单接口契约图载荷，单端点共享 64 唯一节点预算，运行时子类型不展开；
     - 透传 `DbTable` 已知列摘要与 `Struct`/`Enum` 字段摘要；
     - 按 `(src, dst, relation)` 聚合跨多行的重复调用边（保留全部源码触发行证据列表 + 展示计数 `call_count`），并弱化/过滤错误构造函数等纯构造噪音边。
- **公共画布平台收口（彻底根治 `LR/TB` 反复丢失）**：
  3. **`web/src/components/shell/GraphStage.tsx`**：移除静默可选的 `direction?` / `onToggleDirection?`，改为必填判别联合 `layoutDirection: { direction: "RIGHT" | "DOWN"; onToggle(): void } | "fixed"`（不声明即 TS 编译报错）；提供 `GraphDirectionContext` 与 `<DirectedHandles />` 公共句柄组件，消除每个自定义节点手写 `Position.Left/Right` 的样板；
  4. **`web/src/views/contracts/ContractsView.tsx`（`ContractGroupStage` L2）及 `DataModelView.tsx`、`EventsView.tsx` 等调用方**：统一接入 `layoutDirection`（分层 ELK 图支持 `LR/TB`，固定坐标/力导图显式标 `"fixed"`），并在 `web/src/workbenchLayoutContract.test.ts` 锁定守卫。
- **契约 L3 前端图表升级**：
  5. **`web/src/views/contracts/ContractsView.tsx`、`web/src/views/contracts/contractsDiagnostic/flow.ts`、`web/src/views/contracts/contractsDiagnostic/EndpointDossier.tsx`、`web/src/views/contracts/contractsView.css`**：
     - 将 `ContractLocalFlowPanel` 布局定为「左入参 → 中契约主卡 → 右 1（上区返回/错误 DTO / 下区独立 `处理方`）→ 右 2（核心服务/表列/事件）」：入参 DTO 位于主卡左侧分区且边方向为 `request_dto -> contract_card`；返回/错误 DTO 与独立 `处理方` 节点同在右 1 分区并通过 `MODEL_ORDER` 严格上下分离（上 DTO、下处理方，杜绝夹三明治交叉）；下游服务/表/事件置于右 2 分区，由 `处理方` 真实连出；
     - **彻底移除单处理方约简（`mergedHandler` 特例）**：单处理方与多处理方统一渲染独立可点击 `处理方` 节点（点主卡看路由绑定、点 `处理方` 看函数体逻辑、点服务看下游实现），主卡不再重复印制不可点的 `处理函数` 头部，消除 `endpoint` 直接虚线调用服务的失真边；
     - 清理卡片中英双语叠词，主卡隐藏/剥离 `State<AppState>` 等服务端框架注入项；
     - L3 画布设置 MiniMap 门槛 `nodes.length > 12`（`≤ 12` 关闭 MiniMap），点击任意卡片/边联动右栏「证据与源码」；
     - `EndpointDossier.tsx` 在 L3 态去掉与中栏重复的 DTO 字段卡片复读，并修复对象头 `展开执行流 →` 在 360px 右栏的横向裁切问题；同步更新单测。

---

## 5. 已抹除的废案清单与验收门禁

- **彻底抹除的废案**：
  1. 全仓 100+ 端点塞在同一张画布的竖面条总图与无边两列卡片墙（及 `contractsGraph.ts`）；
  2. 强把「接口契约 / 数据模型 / 异步事件」绑在一起的 `boundaries` 二级视图；
  3. 在主画布里再切出左目录右详情的四栏伪三栏布局；
  4. 逼人盲背仓库根路径的 `作用域` 文本框、`端点上限` 数字框，以及搜索触发的错位重置按钮；
  5. 旧两态「默认单接口 + 点分组过滤左栏形成『当前仅看单组』二级陷阱」方案；
  6. 30+ 分组单列竖排 ELK 长条拓扑（数千像素高、折线与计数气泡重叠）；
  7. 将演示原型右上角的 `[L1 | L2 | L3]` 快捷切换条放进正式产品 `TopBar`；
  8. L2 画布顶部脱离画布坐标系的静态等分伪列头条（`同组接口 N | 处理函数 N | 共享服务 N`）与接口卡片重复印制「同组接口」冗余眉标；
  9. L2 画布与「组内接口」列表中「单击接口即强制跳走至 L3」以及高亮仅靠悬停、移开鼠标即消失的割裂交互；
  10. L3 画布退化为仅含 3–4 个空壳盒子的缩水版 L2 调用图（将 handler 签名藏进 tooltip、把入参/出参 DTO 与字段定义全部埋在右栏列表里、同一对节点画出多条重叠平行调用线）；
  11. `GraphStage` 将方向切换设计为静默可选 prop，导致 L2/L3 与其他 ELK 视图控制岛分裂（漏传无编译报错）；
  12. L3 将全部入参/出参 DTO 与处理方混排在主卡右侧同一列形成竖塔（入参流向画反、处理方夹在入参中间导致连线交叉、整图缩至 59%、卡片中英双语叠词冗余、框架注入项占据主卡、右栏与中栏 100% 复读 DTO 字段）；
  13. L3 将单处理方约简吞入接口契约主卡（导致画布丢失中间处理环节与 handler 可点击入口、点主卡只看路由绑定代码、只能靠点中间调用连线才看到处理函数定义，且产生「HTTP 路由直接调用核心服务」的失真语义）。
- **必须满足的门禁**：
  1. Rust 端：`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check` 与 WASM 无默认特性编译通过；
  2. Web 端：`pnpm --dir web typecheck`、`pnpm --dir web test`（含 `hooksRules.test.ts` 与 `contractsGroupGraph.test.ts`）、`pnpm --dir web build` 通过；
  3. 真实规模仓库（30+ 组 / 100+ 端点）浏览器实测（`1440×900` 及常见分栏宽度）：**0 控制台报错**，分别核对 **L2（默认打开即饱满可读、无顶部伪列头、接口卡无「同组接口」冗余眉标、具备 `LR/TB` 方向切换、悬停预览、单击接口锁定高亮并在右栏查看接口档案且不离开 L2、空白/`Esc` 解锁回归分组档案、双击或点击 `单接口契约图 →` 进 L3）**、**L1（全部组一屏聚簇网格、无 3800px 竖排长条）**、**L3（具备 `LR/TB` 方向切换、左入参 → 中契约主卡 → 右 1（上区返回错误 DTO / 下区独立可点击处理方）→ 右 2（由处理方连出的核心服务与表列事件）、零交叉线、单/多处理方统一不约简（点主卡看路由绑定、点处理方看函数实现、点下游看核心服务）、无中英双语叠词与框架注入噪音、节点 `≤ 12` 关 MiniMap、聚合边无重合平行线、右栏不复读中栏 DTO 且 `展开执行流 →` 零裁切）**三层整屏效果；左栏目录无「当前仅看单组」/双 `×`，中栏面包屑无重叠，右栏所有长路径与签名 100% 不溢出裁切，且正式 `TopBar` 无演示快捷条。
