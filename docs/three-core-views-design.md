# Karta 三大核心视图重构与演进设计方案

> 状态：已定稿（7 项架构决策已锁定，按 Phase 1–4 分阶段实施）
> v1 补充决策：当前版本即首个正式版本，不提供旧 URL、旧 Schema 或旧 API/响应兼容层。
> 目标：将当前分散、信息密度偏低的 11 视图收束并升级为直接回答三大核心工程问题的 **3 张高信息密度核心视图**（多粒度依赖关系图、业务领域与治理图、业务流程全生命周期与状态变更图），同时严守 [AGENTS.md](../AGENTS.md) §3 依赖边界与纯计算核心纪律。
> 读者：本仓开发者、代码评审者、前端工作台与 MCP 工具维护者。

---

## 1. 背景定位与总体架构

当前版本虽然已经具备 11 个视图（`architecture` / `dsm` / `treemap` / `reflexion` / `flow` / `butterfly` / `path` / `events` / `domain` / `contracts` / `data_model`），但在实际工程理解中仍存在「图很多，但关键问题回答不透」的痛点：

1. **图 1 — 多粒度依赖关系图**：首期聚焦单仓库内（含多 Crate / Monorepo）的 **域与域、Crate 与 Crate、包与包、文件与文件** 之间的真实依赖关系、依赖通道（源码导入 / 运行期 HTTP-RPC / 异步事件 / 共享表）、循环归因与最低成本拆环方案，并可无损下钻到精确 `file:line`（多仓库 `Project ↔ Project` 联合拓扑列为后续待办，待单仓验证理想后再扩展）。
2. **图 2 — 业务领域与治理图**：需要精准回答 **一个业务领域包含哪些文件**，打破物理目录或单一扇入阈值的局限，剥离共享底座（`SharedKernel` / `Infra`），识别域内四类边界角色与封装泄露，并打通「算法推断 → 人工审核 → 回写 `karta.arch.toml`（Schema v2） → CI 门禁」治理闭环。
3. **图 3 — 业务流程全生命周期与状态变更图**：需要回答 **一条业务请求（如 `GET /api/users/{id}`）从发起 HTTP 到返回响应的完整生命周期**——经历了哪些框架中间件/守卫/拦截器、哪些条件分支与早退（401/404/429/500）、以及造成了哪些跨过程状态变更（DB 读写与事务回滚抵消、缓存读写/失效、MQ 事件、外部 HTTP/RPC、内存/`&mut`/内部可变性写入）。

三张图绝不能建成三套孤立烟囱，而应共享同一套底层事实与索引底座：

```mermaid
flowchart TB
  subgraph Base["共享底层底座 (Schema v3 + 依赖隔离)"]
    Lang["六语言提取器 + 清单解析 (karta-rust/js/python/go/java/cpp + karta-artifacts)"]
    Scip["可选离线高精度层 (karta-scip, 仅 CLI)"]
    Core["karta-core: 原子图 + EdgeScope/Provenance + HierarchyModel + 文件级双 CSR"]
    Lang --> Core
    Scip -. "L0 ExactCompiler (opt-in)" .-> Core
  end

  subgraph Views["三大核心视图投影 (纯计算, WASM 全量兼容)"]
    V1["图 1: 多粒度依赖关系图 (双正交树 + 双层 SCC + MFAS 拆环 + DSM)"]
    V2["图 2: 业务领域与治理图 (SArF 护栏 + 五信号 PPR/Leiden + 四角色)"]
    V3["图 3: 业务流程生命周期图 (Pipeline IR + 按需 Business ICFG + 副作用摘要 + Outcome Matrix)"]
    Core --> V1
    Core --> V2
    Core --> V3
  end

  subgraph Delivery["交付与治理闭环"]
    Web["web/ (Graph Web Worker + ELK Worker + Canvas DSM + React Flow)"]
    Mcp["karta-mcp (低 Token 决策树 / 域文件 / 架构检查)"]
    Cli["karta-cli & karta-viz-server (CI 门禁 / 本地只读 Bridge / 可选无损回写)"]
    V1 --> Web
    V2 --> Web
    V3 --> Web
    V1 --> Mcp
    V2 --> Mcp
    V3 --> Mcp
    V1 --> Cli
    V2 --> Cli
  end
```

---

## 2. 实码基线对账（纠正三篇调研中的 6 处偏差）

在将三篇专题调研落地为本仓工程方案前，必须先对照仓库现有实现纠正调研中与实码不符之处，避免后续开发走弯路：

| # | 调研报告假设 | 仓库实际代码现状 | 落地修正策略 |
|---|---|---|---|
| **1** | 调研认为 `sql.rs` 仍用正则抽取原始 SQL，需要首次引入 `sqlparser-rs` | [crates/karta-artifacts/src/sql.rs](../crates/karta-artifacts/src/sql.rs) **已使用 `sqlparser = "0.58"` AST 解析**（覆盖 DDL、外键、DML `ReadsTable`/`WritesTable` 与 CTE 作用域）；且 [AGENTS.md](../AGENTS.md) §3 硬性规定 `sqlparser` 只允许存在于 `karta-artifacts`，不得进入 `karta-core` 与 `karta-viz-web` | 直接在 `karta-artifacts` 内部扩展事务语句（`BEGIN`/`COMMIT`/`ROLLBACK`/`SAVEPOINT`）与 ORM/SQL 绑定即可，严禁把 `sqlparser` 泄露给 `karta-core` 或 WASM |
| **2** | 调研 2 假设 `cluster.rs` 使用 Infomap 与 LPA 且边权直接用原始计数 | [crates/karta-core/src/view/cluster.rs](../crates/karta-core/src/view/cluster.rs) **已实现纯 Rust 确定性加权 Leiden**（含 `local_moving`、`refine` 连通性细分、`aggregate` 与 `1 + ln(1 + ref_count)` 阻尼边权），支持错位文件初筛 | 保留现有 Leiden 确定性内核并升级为支持 **CPM 目标**（消除分辨率极限）；把改造重心放在**真正缺失的** SArF Dedication 软降权、Shared Kernel 三重护栏、业务锚点 PPR、ZBR 词法融合、Git 共变与四类边界角色 |
| **3** | 调研 2 假设 `arch_toml.rs` 已使用 `toml_edit::DocumentMut` 无损编辑，且存在 `[[component]]`/`[domains]` 两套 Schema、`archSpec.ts` 存 `localStorage` | [crates/karta-core/src/view/arch_toml.rs](../crates/karta-core/src/view/arch_toml.rs) 仅用只读 `toml 0.9` 解析；仓库只有**一套** `karta.arch.toml` v1 Schema（`[[modules]]`/`[[allow]]`/`[[forbid]]`，见 [karta.arch.toml](../karta.arch.toml)）；[web/src/state/archSpec.ts](../web/src/state/archSpec.ts) 是离线零依赖 TS 子集解析器，而非 `localStorage` 草稿器 | 在宿主层引入 `toml_edit` 实现无损编辑；直接升级 `karta.arch.toml` 至**不兼容 v1 的 Schema `version = 2`**（`[domains.<id>]` 为一等公民），并同步迁移 [karta.arch.toml](../karta.arch.toml) 与 [archSpec.ts](../web/src/state/archSpec.ts)（见 ADR-5） |
| **4** | 调研 1/3 假设 `manifest.rs` 解析 `Cargo.toml`/`package.json` 等包清单、`mount.rs` 负责多仓挂载 | [crates/karta-core/src/manifest.rs](../crates/karta-core/src/manifest.rs) 是**索引文件戳与覆盖度清单**；[crates/karta-core/src/mount.rs](../crates/karta-core/src/mount.rs) 是**跨文件 HTTP 路由前缀挂载**（`.nest("/api", ...)`）；目前物理分组仅靠 [crates/karta-core/src/view/mod.rs](../crates/karta-core/src/view/mod.rs) 中 `group_of()` 的 10 行路径前缀规则 | 在 `karta-artifacts` 新增**包清单解析器**，并在 `karta-core` 新增纯数据 `HierarchyModel`（先落地单仓库 4 级，`project_id` 预留给后续多仓库待办） |
| **5** | 调研 1 假设 `flow.rs` 用 BFS 遍历并已包含跨边界关系 | [crates/karta-core/src/view/flow.rs](../crates/karta-core/src/view/flow.rs) 实际使用**深度优先 `walk()`**，但默认只走 `Relation::Calls`，丢弃了 `CallsEndpoint`/`HandledBy`/`ReadsTable`/`WritesTable`/`PublishesEvent`/`SubscribesEvent`；且 `flow.rs` 与 [crates/karta-viz-web/src/lib.rs](../crates/karta-viz-web/src/lib.rs) 硬约束入口必须是 `Function`/`Method`，**无法直接以 `ApiEndpoint` 作为入口** | 扩展入口解析与 `entry_flow_view`，支持直接以 `endpoint:*`（HTTP/RPC/MCP）或 `event:*` 为业务起点，串联中间件管道与函数内轻量 CFG |
| **6** | 调研 1/3 直接在复合嵌套图上开启 `considerModelOrder` 并依赖 `edgeCoords: 'ROOT'` | [web/src/layout/routes.ts](../web/src/layout/routes.ts) 已自行实现容器原点累加修正边坐标；而 [web/src/layout/archGraph.ts](../web/src/layout/archGraph.ts) 明确注释 **`elkjs 0.11.1` 在 `INCLUDE_CHILDREN` 嵌套复合节点下开启 `considerModelOrder` 会读取未定义对象导致 Worker 崩溃** | 图 3 采用**扁平图 + `groupModelOrder`（无复合父容器）**彻底避开嵌套容器崩溃；图 1 升级并验证 `elkjs` 版本后方可对复合图启用 `edgeCoords: 'ROOT'` 与半交互重排 |

---

## 3. 共享底座升级（三图统一的基建层）

所有共享底座改造严格遵守 [AGENTS.md](../AGENTS.md) §3 依赖方向：`karta-core` 保持纯计算、零语法解析库、零 `toml`/文件系统硬依赖（文件系统辅助继续置于 `fs` feature 后）；`karta-viz-web` 以 `default-features = false` 编译，零磁盘/时钟/`sqlparser` 依赖。

### 3.1 图模型 Schema v2 → v3（[crates/karta-core/src/graph.rs](../crates/karta-core/src/graph.rs)）

将 [crates/karta-core/src/manifest.rs](../crates/karta-core/src/manifest.rs) 的 `EXTRACTOR_VERSION` 从 `10` 升至 `11`，图文件 `schema` 从 `2` 升至 `3`（不静默兼容错误语义，旧索引触发重建）。`Edge` 结构体追加两个带 `#[serde(default)]` 的正交字段：

1. **`scope: EdgeScope`**（默认 `Production`）：
   - `Production`：生产运行时代码依赖；
   - `Test`：`#[cfg(test)]`、测试目录文件、`*_test.*` 与 SCIP Test 角色边；
   - `TypeOnly`：编译期擦除的纯类型导入/签名引用（如 TS `import type`、纯接口类型标注）；
   - `BuildDev`：`[dev-dependencies]`、`[build-dependencies]`、`devDependencies` 与构建脚本；
   - `Generated`：代码生成产物（protobuf 生成桩、ORM 生成代码等）。
   > 价值：彻底终结「测试边、TS 纯类型导入、`devDependencies` 把业务模块粘连成假循环和跨城耦合」的问题，三张视图默认仅以 `Production` 参与拓扑与聚类计算，需要时可一键切换显示 `TypeOnly`/`Test`。

2. **`provenance: Provenance`**（默认 `HeuristicAst`，与既有 `Confidence` 协同）：
   - `ExactCompiler`（封顶置信度 `1.00`）：SCIP 编译器符号引用、Manifest 显式依赖声明；
   - `ContractAnchored`（封顶 `0.95`）：`.proto`、`OpenAPI operationId`、MCP 注册、精确路径+方法匹配；
   - `StaticNormalized`（封顶 `0.85`）：归一化 URL 模板精确匹配、常量还原 MQ Topic、同数据源 SQL AST 读写；
   - `HeuristicAst`（封顶 `0.60`）：Tree-sitter 名称/导入启发式解析；
   - `Speculative`（封顶 `0.30`）：动态路径、多义候选提示或反射线索（仅提示告警，不参与架构门禁与环路判定）。
   > 价值：避免多语言混合仓库中精确语言与启发式语言的边混算导致度中心性、PageRank 与架构审计失真。

3. **`Relation` 新增 `ManifestDep`**：
   - 表达包清单级别（`Cargo.toml` / `package.json` / `go.mod` / `pom.xml`）的显式依赖关系，解决完全限定路径调用（如 `karta_artifacts::registry()`）未写 `use` 导致架构反射中出现 `Absent` 误报的问题。

### 3.2 纯数据物理层级模型 `HierarchyModel` 与清单提取

- **纯数据模型（`crates/karta-core/src/hierarchy.rs`）**：定义 `PhysicalUnitKind`（`Workspace` / `Package` / `Directory` / `File`，并预留 `Project` 变体给后续多仓库待办）与 `PhysicalUnit { id, label, kind, parent, root_path, project_id, language }`，并在运行期构建欧拉序区间 `(tin, tout)` 支持 $O(1)$ 祖先查询；当仓库无任何清单文件时，无缝回退为现有 `group_of()` 规则。
- **清单静态解析（`crates/karta-artifacts/src/manifests.rs`）**：严守不引入重型外部解析器且不执行被索引仓脚本的原则，静态抽取：
  - **Rust**：`Cargo.toml`（`[workspace].members`、`[package].name`、`[dependencies]`/`[dev-dependencies]`/`[build-dependencies]`、`path` 本地依赖）；
  - **JS/TS**：根 `package.json`（`workspaces`）与子包 `package.json`（`name`、`exports`、`dependencies`/`devDependencies`/`peerDependencies`）；
  - **Go**：`go.work`（`use`/`replace`）与 `go.mod`（`module`/`require`/`replace`）；
  - **Java / Python / C++**：`pom.xml`/`settings.gradle`、`pyproject.toml`（`[project]`）、`compile_commands.json`（作为构建单元边界提示）。
  - 产出两类结果：写入图清单/图的 `HierarchyModel` 节点归属，以及 `Package` → `Package` 的 `Relation::ManifestDep`（带对应 `EdgeScope::Production` 或 `BuildDev`）。
  - *多仓库待办边界*：Phase 1–3 先把单仓库（含大型 Monorepo）的包清单层级与域映射打透；待单仓实测理想后，再基于已预留的 `project_id` 扩展 `karta.workspace.toml` / CLI 多 `--project` 联合挂载（`Project ↔ Project`）。

### 3.3 纯 Rust 共享文件级 CSR 索引（`crates/karta-core/src/view/file_graph.rs`）

三张视图与审计都要在文件级依赖图上做高频查询与幂迭代。在 `karta-core` 内自研零外部依赖、全量兼容 `wasm32` 的紧凑双 CSR（正向 + 反向）：
- 离散排序映射 `FileId(u32)`（按路径字典序）与 `EdgeId(u32)`（按 `graph.edges()` 稳定序）；
- 存储每对 `(src_file, dst_file)` 按 `(EdgeScope, Relation, Provenance)` 分桶的聚合统计及紧凑 `Vec<EdgeId>` 切片（无需引入 `petgraph` 或 `roaring`，保持 `karta-core` 零重依赖且保留 100% 无损下钻能力）。

### 3.4 WASM 主线程解耦（`web/` + `crates/karta-viz-web`）

当前 `VizEngine` 在浏览器主线程同步反序列化 `graph.json` 并运行聚类/流分析，大仓库下易冻结 UI。在 `web/src/workers/` 新增独立的 **`graph.worker.ts`** 托管 `VizEngine`，与 `elk.worker.ts` 解耦；主线程通过异步消息代理调用视图投影，确保 1 万+ 文件级别下 UI 零卡顿。

---

## 4. 图 1 详细设计：多粒度依赖关系图

回答核心问题：**单仓库内域与域、Crate 与 Crate、包与包、文件与文件之间究竟是什么关系？有没有环？怎么拆？**（多仓库 `Project ↔ Project` 作为后续待办在验证单仓效果后接入。）

### 4.1 双正交包含树与多级混合展开前沿

图 1 在同一组叶子 `FileId` 上正交挂载两棵树，由用户一键切换视图视角或组合投影：

1. **物理包含树**（Phase 1 单仓 4 级，预留 `Project` 顶层扩展）：`Workspace → Crate/Package（清单包单元） → Directory/Module → File（→ Symbol）`；
2. **逻辑包含树**（来自图 2 输出）：`LogicalSystem → Domain → Role/Subdomain → File`（外加独立停靠的 `SharedKernel`、`Infra` 与 `Unassigned` 桶）。

支持**混合展开前沿（Mixed Frontier）**：用户可只展开某个关心的 `Crate` 或 `Domain` 到包/文件级，其余兄弟容器保持折叠；投影算法将每条通过 `EdgeScope` 与 `Provenance` 过滤的原子边提升至其两端在当前前沿上的可见祖先节点（同祖先内部边消化在容器内，不产生容器自环）。

### 4.2 多维聚合边与无损证据链

替换当前仅靠单一 `ref_count` 导致的“一个文件高频调工具函数掩盖架构耦合”问题：
- **聚合边载荷**（`ArchEdge` v2）：
  - `unique_file_pairs`: 去重后的跨界源文件对数（真实架构耦合广度）；
  - `raw_ref_count`: 原始符号引用总数；
  - `src_file_ratio` / `dst_file_ratio`: 源/目标容器受影响文件占比（Laval eDSM 耦合浓度）；
  - `channel_counts`: 按通道细分（`code` / `type_only` / `manifest` / `http_rpc` / `event` / `shared_table`）；
  - `max_provenance`: 决定实线（`ExactCompiler`/`ContractAnchored`/`StaticNormalized`）还是虚线提示（`HeuristicAst`/`Speculative`）。
- **协议瘦身与无损下钻**：主视图接口与 DSM 单元不再内联几十 KB 样本，点击任意粗粒度边或矩阵格时通过 `/api/view/contributing`（或 Worker 查询）按 `EdgeId` 切片返回完整树形证据：`Domain/Crate → Package → FilePair → 具体 Symbol 与 file:line`。

### 4.3 双层 Tarjan SCC 归因与纯 Rust MFAS 拆环（`crates/karta-core/src/view/cycles.rs`）

1. **双层 SCC 归因**：对每个容器级 SCC，抽取其内部所有跨容器原子文件边构成诱导子图并重跑 Tarjan SCC：
   - 若文件诱导子图**无环** → 标为 **`ContainerTangle`（容器聚合纠缠）**，根因是目录/包划分错位，提示移动 1–2 个边界文件即可消环；
   - 若文件诱导子图**有环** → 标为 **`TrueFileCycle`（真实代码环）**，需要通过接口抽取或依赖反转切断耦合。
2. **纯 Rust 最小反馈弧集（MFAS）拆环推荐**：
   - 在 `cycles.rs` 实现约 120 行纯 Rust **Demetrescu–Finocchi 局部比率算法**（多项式时间、$L$-近似保证，全量兼容 WASM）；
   - 边重构成本权重公式：$w(e) = \text{unique\_file\_pairs}(e) \times \text{cost\_factor}(\text{relation})$，其中 `TypeOnly` (0.3) < `References` (1.0) < `Calls` (1.5) < `Implements`/`Inherits` (3.0) < `WritesTable` (4.0)；
   - 输出 `BreakCycleSuggestion { edges_to_break, total_cost, broken_scc_count }`，同步在视图中计算组件不稳定性 $I = C_e / (C_a + C_e)$ 与 **Lakos CCD / ACD / NCCD** 系统耦合度指标。

### 4.4 六语言静态断链补齐与可选离线 SCIP 精度层

为确保依赖图“算得准”，分两层推进：

1. **Phase A：六语言零构建静态补齐（必选基线，全仓通用）**
   - **`karta-js`**：引入 MIT 协议纯 Rust **`oxc_resolver`**（泛型 `FileSystem` 兼容内存/WASM）替代手工路径解析，完整覆盖 `tsconfig.json` `paths`/`references` 与 `package.json#exports`；增加 Barrel 文件（`index.ts` / `export *`）重导出链坍缩 Pass，并将 `import type` 与纯类型用法准确标记 `EdgeScope::TypeOnly`。
   - **`karta-rust`**：在 `karta-rust` 内建模块树目录解析与类型/值/宏三命名空间不动点工作列表（Worklist），消解 `pub use` 与 `glob::*` 重导出断链；`#[cfg(test)]` 块与 `tests/` 边统一标记 `EdgeScope::Test`。
   - **`karta-go` / `karta-cpp` / `karta-python` / `karta-java`**：`karta-go` 补齐 `go.work` 与同包多文件符号合并；`karta-cpp` 读取 `compile_commands.json` 还原 `-I`/`-isystem`/`-D`；`karta-python` 补全 `__init__.py` 重导出与 L1–L3 局部类型推导（`self.method()`、参数注解、构造赋值）；`karta-java` 补齐同包/通配符/`import static`。
   - **`karta-artifacts` 跨服务契约精度**：URL 路由与客户端引入按 HTTP Method 分桶的**段前缀 Trie（Segment Trie）**与同文件常量传播；SQL 共享表耦合结合数据源配置与 AST 读写分离标注为「只读共享 / 读写耦合 / 高危双写」。

2. **Phase B：严格 Opt-in 离线 SCIP 精度层（Phase 4 接入，严守 `AGENTS.md §10`）**
   - 新建独立 crate **`crates/karta-scip`**，**仅由 `karta-cli` 依赖**，绝不进入 `karta-core` 与 `karta-viz-web`；
   - 通过 `karta index --scip <path/to/index.scip>`（可多次传参覆盖多语言）或加载缓存的 `.scip` 文件运行单文件**区间包含扫描**派生 `Provenance::ExactCompiler` 的 `Calls` 边、`local N` 按相对路径隔离命名空间，并映射 `Test`/`Generated` 角色位；默认 `karta index` 始终保持零构建脚本执行。

### 4.5 前端渲染与「拓扑 ↔ DSM ↔ 源码」三视图闭环

- **复合正交拓扑图（≤ 500 活跃节点）**：
  - 评估将 `elkjs` 升级至支持稳定 `org.eclipse.elk.json.edgeCoords: 'ROOT'` 与 `shapeCoords: 'PARENT'` 的版本，并做复合图 `considerModelOrder` 崩溃回归测试；在确认安全前，复合容器仅保留稳定节点输入顺序与半交互位置回填，不盲目启用会引发 `elkjs 0.11.1` 崩溃的选项；
  - 边样式严格区分：实线（源码/高置信契约）vs 虚线（跨端/启发式），同对容器多通道边默认折叠为单条复合边 + 通道微徽章；当活跃节点 > 500 时顶部提示平滑切换至 DSM 矩阵。
- **DSM 矩阵升级（[web/src/views/DsmView.tsx](../web/src/views/DsmView.tsx) + [web/src/views/dsmCanvas.ts](../web/src/views/dsmCanvas.ts)）**：
  - **排序模式**：默认 Lattix 组件分区（Tarjan SCC 聚拢 + 拓扑排序呈块下三角），可选 AEAP/ALAP 分层带化（自动将高扇入 `SharedKernel` 沉底）；
  - **Direct / Indirect 切换**：一键切换直连边与 SCC 内部传递闭包视角，暴露多跳隐式循环；
  - **语义着色与拆环引导**：蓝 = 列依赖行、绿 = 行依赖列、黑 = 互依、红框 = SCC 块、橙色角标 = MFAS 推荐拆环格；
  - **三视图联动**：单击非空单元格在右侧 `RightInspector` 展示无损文件对与 `file:line` 证据链；双击或点击「查看局部依赖图」在侧边微画布渲染仅包含该单元格相关文件的极简 ELK 子图。

---

## 5. 图 2 详细设计：业务领域与治理图（归属、边界与治理闭环）

回答核心问题：**一个业务域究竟包含哪些文件？哪些属于共享底座？各文件在域内承担什么边界职责？**

### 5.1 双阶段 Shared Kernel / Infra 剥离与三道防过剥离护栏

废除单纯按入度阈值硬删节点的粗糙做法，采用两阶段处理：

- **阶段 A（亲和图边权软降权）**：对进入域发现引擎的生产作用域依赖边应用 **SArF Dedication 衰减**：
  $$w'(u \to v) = \frac{w_{\text{base}}(u \to v)}{\max(1, \text{in\_deg}_{\text{prod}}(v))^\beta} \quad (\text{默认 } \beta = 1.0)$$
  高扇入公共工具的粘连权重被自然稀释，专属业务依赖得以完整保留，不丢失任何节点拓扑信息。
- **阶段 B（后置底座归类 + 三道防过剥离护栏）**：在多信号域归属初算完成后，同时满足以下 **3 项正向条件** 且未被 **3 道护栏** 拦截的文件，归入 `SharedKernel`（共享领域原语）或 `Infra`（纯技术基础设施）：
  - **正向条件**：
    1. 按语言独立分桶的生产作用域唯一上游文件数 $\ge P_{85}(\text{lang})$（且 $\ge 4$）；
    2. 跨候选域归一化香农熵 $H_{\text{norm}}(v) \ge 0.70$，且上游覆盖 $\ge 3$ 个独立候选域（拦截“只在一个业务域内被 30 个文件高频调用的核心模型”）；
    3. HITS 呈现高 Authority、低 Hub（纯供给方而非高层业务编排器）。
  - **三道防过剥离护栏**：
    1. **业务资产锚点保护**：独占定义/写入特定业务表、挂载业务路由前缀或声明领域事件发布的文件，**禁止剥离**，保留在其所属业务域并标为 `ExportedApi`；
    2. **纯类型契约识别**：跨域入边中 $> 70\%$ 为 `EdgeScope::TypeOnly` 且包含领域词元时，归为 `SharedContract`（共享契约/DTO）而非 `Infra`；
    3. **Git 演化同步保护**：若 Git 共变 $> 60\%$ 集中于单一业务域，说明该文件随该域同步演进，拦截剥离并留在该域。

### 5.2 五信号半监督归属引擎（`crates/karta-core/src/view/domain_engine/`）

全部算法纯 Rust 实现，全量兼容 `wasm32`（Git 历史通道采用 Native 提取快照、WASM 消费降级机制）：

```text
[S1: P0 显式规则锁定] ──(conf = 1.00, 吸收态种子)──┐
[S2: 业务资产锚点] (DB写表/路由前缀/Proto/事件发布) ──┼─► 归一化多视图亲和图 W ─► 阻尼 PPR (α=0.25)
[S3: 静态结构依赖] (SArF 衰减后语义加权) ────────────┤                              │
[S4: ZBR 词法 TF-IDF] (去分层停用词, Top-8, 绝不画依赖边) ┤                              ▼
[S5: Git 共变] (Native流式numstat+6级去噪 / WASM读快照)┘                    覆盖率 < 阈值? ──► Leiden (CPM) 兜底
                                                                                      │
                                                                                      ▼
                                                                   [主域 + 次域 + Margin + 熵 + Provenance 证据]
```

1. **渠道融合权重**：$W = 0.55\, W_{\text{struct}} + 0.25\, W_{\text{lex}} + 0.20\, W_{\text{git}}$（单节点行归一化后融合；无 Git 历史或 WASM 无共变快照时自动重配为 $0.69 / 0.31 / 0.00$）。
2. **结构语义权重（$W_{\text{struct}}$）**：`WritesTable` (`3.0`) > `Route→Handler` (`2.5`) > `Calls` (`1.5 × Dedication`) / `Implements` (`1.2 × Dedication`) > `ReadsTable`/`PublishesEvent` (`1.0`，若同表被 $>3$ 域读则降为 `0.3`) > `TypeOnly` (`0.2`) > `Test`/`SubscribesEvent` (`0.0`，测试文件最终直接继承其主要被测生产文件所属域）。
3. **ZBR 分区加权词法（$W_{\text{lex}}$）**：复用已抽标识符做 CamelCase/snake_case 切词，**强制剔除技术分层停用词**（`controller`/`service`/`handler`/`repo`/`repository`/`model`/`dto`/`util`/`impl`/`manager`/`test`），避免 `controllers/` 下不同业务文件互相粘连；仅取余弦相似度 $\ge 0.25$ 的 Top-8 最近邻并做局部间隙截断。词法相似度**仅用于域归属计算与自动域名提炼，绝不渲染为依赖边**。
4. **Git 共变与六级去噪（`crates/karta-core/src/cochange.rs`，Native `fs` 特性）**：通过流式 `git log --all --numstat --no-renames`（不引入重型 `git2` C 绑定）采集近 12–18 个月历史，执行六级去噪（跳过非 squash merge、过滤 `[bot]`/dependabot/renovate、读取 `.git-blame-ignore-revs` 排除格式化提交、硬过滤触及 $> 30\text{–}50$ 文件的重构提交、逆提交规模加权、180 天半衰期指数衰减），输出极简紧凑共变快照供 WASM 端使用。
5. **可审计 Provenance 输出**：每个文件输出 `primary_domain`、`secondary_domain`、置信度（受来源档位封顶：`explicit_rule=1.00`, `anchor_direct=0.95`, `multi_signal_consensus=0.90`, `single_signal_propagated=0.75`, `unsupervised_cluster=0.65`）、Top-1/Top-2 `margin`、归一化归属熵 $H$、冲突标 `conflict`（两强信号分歧且 `margin < 0.15`）与五信号逐项贡献明细。

### 5.3 域内四类边界角色与物理-逻辑错位量化

- **四类边界角色（`DomainBoundaryRole`）**：
  - `Entrypoint`：挂载路由/gRPC/事件消费/`main` 入口且域外无代码直接调用；
  - `ExportedApi`：跨域生产扇入 $> 0$ 且具公共导出可见性（`pub use` / barrel `index.ts` / 非 `internal/` / `@NamedInterface` / Proto-OpenAPI 契约）；
  - `DataAccess`：包含表读写、ORM 实体、下游 HTTP/RPC 客户端或事件发布；
  - `Internal`：域内私有业务逻辑（跨域扇入 $= 0$ 或位于私有边界内）。
  - **边界违规自动检出**：`Internal` 文件被域外生产代码直接引用 → **`EncapsulationLeak`（封装泄露高危告警）**；`Entrypoint` 直接命中 `DataAccess` → **`MixedDirectDbAccess`（胖控制器次标签告警）**。
- **错位与异味度量（扩展 [crates/karta-core/src/audit.rs](../crates/karta-core/src/audit.rs)）**：
  - 全仓新增 **V-measure**（同质性 + 完整性）、**Eaddy 关注点散射度 DoS 与聚焦度 DoF**，精准暴露“表面目录看似整齐、实际已开始腐化”的漂移单体；
  - 文件/域级新增：**跨多域纠缠文件**、**仅被测试引用的死文件**、**上帝域**与**贫血域**（基于 TurboMQ 内聚因子 $CF_i$）。

### 5.4 三形态视图、人机审计闭环与 MCP 增强

- **前端三种互补视图（共享选区与过滤状态）**：
  1. **角色分区边界图（默认升级 [DomainView.tsx](../web/src/views/DomainView.tsx)）**：域容器内部采用 4 区固定排布（`Entrypoint` → `ExportedApi` / `Internal` → `DataAccess`），底部独立停靠 `SharedKernel / Infra Dock`，卡片展示置信条、来源微徽章与封装泄露红框；
  2. **双视角 Treemap（升级 [TreemapView.tsx](../web/src/views/TreemapView.tsx)）**：视角 A 为 **Distribution Map**（外框按物理目录、内部色块按逻辑域着色，色斑碎裂一眼暴露分层错位）；视角 B 为 **逻辑域热点图**（外框按逻辑域、面积按 LOC/修订数、颜色按置信度/熵/变更热点）；
  3. **物理-逻辑 Alluvial / Sankey 映射图（新增 `DomainAlignmentView.tsx`）**：左列物理 Crate/目录 ↔ 右列逻辑 Domain + SharedKernel + Unassigned，顶栏实时展示 V-measure 与平均 DoS/DoF。
- **人机治理闭环与无损回写**：
  - 右侧 `RightInspector` 增加**低置信/冲突审计队列**，支持查看五信号贡献与源码行、拖拽/下拉改派归属或标记 `SharedKernel`；内置 **MDL Glob 归并压缩**（某物理目录 $\ge 85\%$ 文件同属一域时自动折叠为 `include` glob 规则，仅少数例外生成 `exclude` + 显式路径）。
  - **安全回写机制（ADR-1）**：`karta-viz-server` **默认保持只读**；仅当显式传入 `--allow-write` 启动参数时，开放回环接口 `POST /api/arch/spec/preview-diff` 与 `PUT /api/arch/spec`（校验路径严格位于工作区根内 + `If-Match` SHA-256 防并发覆盖 + `toml_edit::DocumentMut` 无损回写保留原文件注释与键序）。在 Phase 2 落地时同步修订 [AGENTS.md](../AGENTS.md) §3 与 [docs/design.md](../docs/design.md) §4 的权限说明；WASM 离线模式则提供同格式 Diff 预览与导出。
- **`karta.arch.toml` Schema v2（ADR-5，不兼容 v1）**：直接升级至领域一等公民配置模型（无需保留 v1 `[[modules]]` 兼容层），同步迁移仓库根 [karta.arch.toml](../karta.arch.toml)、[arch_toml.rs](../crates/karta-core/src/view/arch_toml.rs)、[reflexion.rs](../crates/karta-core/src/view/reflexion.rs) 与 [archSpec.ts](../web/src/state/archSpec.ts)：

```toml
version = 2
mode = "allowlist" # allowlist | denylist

[discovery]
weights = { struct = 0.55, lexical = 0.25, cochange = 0.20 }
cochange_half_life_days = 180

[domains.core]
label = "核心图引擎"
kind = "closed"                    # closed | open (open 映射 SharedKernel / Infra)
locked = true
include_globs = ["crates/karta-core/**"]
exclude_globs = ["**/tests/**"]
pinned_files = []                  # 单文件显式强制归属（MDL 压缩后的例外集）
exported_api_globs = ["crates/karta-core/src/lib.rs"]
anchors = { tables = [], route_prefixes = [], topics = [] }
allowed_dependencies = []          # 支持 "domain_id" 或细粒度 "domain_id::api"

[[forbid]]
from = "core"
to = "*"
reason = "karta-core 不得依赖任何宿主、语言解析器或制品提取器"
```
- **MCP 能力增强**：在 [crates/karta-mcp/src/tools/views.rs](../crates/karta-mcp/src/tools/views.rs) 新增 **`query_domain_files`** 工具，直接返回指定域的文件清单、边界角色分类、置信度与 Provenance 依据，彻底解答 AI Agent “某个业务域包含哪些文件”的问题。

---

## 6. 图 3 详细设计：业务流程全生命周期与状态变更图

回答核心问题：**从发起请求（如 `GET /api/users/{id}`）到拿到响应为止，究竟经过了哪些框架层与业务节点、走过哪些分支与早退、造成了哪些状态变更？**

### 6.1 入口泛化与统一请求生命周期管道 IR（`karta-core/src/pipeline.rs`）

1. **修复入口限制**：扩展 [flow.rs](../crates/karta-core/src/view/flow.rs) 与宿主路由，`entry_flow_view` 除支持 `Function`/`Method` 外，**直接支持以 `ApiEndpoint`（如 `endpoint:http:GET:/api/users/{param}`）和 `EventChannel` 作为入口**，并在入口选择页默认按 HTTP 端点 / RPC / 事件消费者分组置顶呈现；同时强化前端 TS/JS 发起侧（`fetch`/`axios`/封装 API Client → `CallsEndpoint`）与后端 `HandledBy` 的拼装，让同一流程视图可贯通「前端触发 → HTTP 端点 → 后端管道/处理 → 响应回传」。
2. **七槽位统一管道 IR**：在 `karta-core/src/pipeline.rs` 定义语言无关的 `RequestPipelineIr`（包含 7 个标准生命周期槽位）：
   `PreRouting` → `RouteMatch` → `PreGuard` → `PreTransform` → `HandlerCore` → `PostTransform` → `TeardownAndAsync`
3. **洋葱拆分、首期锁定框架与全局异常缝合（`karta-artifacts/src/pipeline/`）**：
   - **首期聚焦的技术栈黄金矩阵（ADR-7）**：
     - **TS/JS（前端发起与响应消费）**：重点追踪前端路由触发、API Client 请求封装（`fetch`/`axios`）、拦截器（request/response interceptors）及响应/错误分支消费；
     - **Rust (`Axum`)**：还原 `Router::layer` 反转洋葱序 vs `ServiceBuilder` 正序、`route_layer` 仅路由命中触发、`from_fn` 早退与 `HandleErrorLayer`/`IntoResponse` 错误映射；
     - **Go (`Gin`)**：还原 `router.Use`/`group.Use` 正序入栈与 `c.Next()` LIFO 出栈、`c.Abort()` 不自动 `return` 陷阱与 `c.IsAborted()` 防护、`c.Error(err)` + `Recovery` 错误映射；
     - **Java (`Spring Boot`)**：还原 Servlet Filter → `HandlerInterceptor.preHandle` → `@Around`/`@Before` AOP（含同类自调用失效豁免）→ `postHandle`（异常跳过）→ `afterCompletion` 及 `@ControllerAdvice`/`@ExceptionHandler`/`@ResponseStatus` 映射；
     - **Python (`FastAPI`)**：还原 ASGI LIFO 中间件栈、Pydantic 422 校验、`Depends`/`yield` 依赖树（含 `scope="request"` 响应后清理 vs `scope="function"`）与 `@app.exception_handler`。
     - *其余后端框架（Actix-web / Chi / Echo / Express / Fastify / NestJS）将在后续迭代按同一 7 槽位 IR 平滑接入。*
   - 在路由提取与 [mount.rs](../crates/karta-core/src/mount.rs) 基础上采集带作用域、方向（`Fifo` vs `LifoOnion`）和声明序号的 `MiddlewareBinding`；
   - **Onion Split（洋葱配对拆分）**：识别中间件函数体内的续体调用点（`next.run`、`c.Next`、`chain.doFilter`、`call_next`、`yield` 等），自动将中间件拆为 `PrePhase`（入栈段）与 `PostPhase`（出栈段），并在未到达续体调用的早退返回路径上直接生成指向对应 HTTP 状态码的短路边；
   - 构建全仓 `ExceptionMappingTable`，把未捕获异常与 `?`/`Err` 传播边按抛出阶段缝合至对应的错误响应终态。

### 6.2 两段式按需懒构图架构（严守 `karta-core` 零 tree-sitter 约束）

为保证全仓索引速度和 `karta-core` 零语法库依赖，严禁在全仓索引期构建并持久化完整 CFG，采用**「冷索引全仓摘要 + 交互期单端点按需懒构建」**两段式设计：

1. **冷索引期（全仓预计算，极低内存）**：
   - 六个语言 crate 与 `karta-artifacts` 在单遍扫描时顺带提取每个函数的**局部直接副作用（`RawEffect`）**、**异常抛出集（`MayThrow`）**及 **DI/接口实现绑定**；
   - `karta-core/src/effects.rs` 在全仓调用图上运行 **Tarjan SCC 缩点 + 单调不动点迭代**，自底向上预计算全仓紧凑 `EffectSummaryTable`（每函数约 64 字节，含 `Must`/`May` 模态位掩码、资源表/缓存/Topic/外部端点列表与参数写索引）。
2. **交互查询期（单端点按需懒构建 Business ICFG）**：
   - **Trait 抽象边界**：在 `karta-core` 定义纯数据 `BusinessCfg`/`BusinessIcfg` 与 `CfgExtractor` trait（`lower_business_cfg(&self, file: &SourceFile, fn_spans: &[Span]) -> Result<Vec<FnCfg>>`），由各语言 crate 实现具体 AST 降级；
   - **宿主与 WASM 分级调度（ADR-3）**：
     - **Native 模式**（`karta-viz-server` / `karta-mcp` / `karta-cli`）：当查询某端点时，先利用管道 IR 与静态调用锥体定位可达文件（通常仅 3–55 个文件），仅对这些文件调用对应语言提取器按需构建轻量 Business CFG，并写入按 `(file_hash, fn_id)` 键控的内存 LRU 缓存；
     - **浏览器纯 WASM 离线模式**（`karta-viz-web`）：严守零磁盘 I/O 与零 tree-sitter 约束，在独立 Graph Web Worker 中优先加载 CLI 预构建的端点 CFG/ICFG 快照；若未加载快照，则**透明降级为「带 `EffectSummaryTable` 跨过程副作用摘要的调用流」**并提示可用模式，绝不静默丢信息。
   - **轻量 Business CFG 规约**（参考 Semgrep IL 降级与 CodeQL 无节点分裂原则）：
     - 仅保留入口/出口、条件分支（提取可读归一化谓词如 `cache_hit?`/`user_found?` 并分语义类 `Guard`/`AuthCheck`/`CacheCheck`/`BizRule`）、循环头（SESE Hammock 块+`is_back_edge`）、业务调用、副作用原语、显式早退与异常边界；相邻纯内存计算折叠为基本块，未支持语法安全降级为 `OpaqueStep` 占位节点；
     - 语言专属惯用法：Rust `?`/`let ... else` 自动展开为早退分叉；Go `v, err := call(); if err != nil { return ... }` 折叠为紧凑调用+早退叉，`defer` 维护 LIFO 栈挂接至出口前；JS/TS/Java/Python `try/catch/finally` 与 `await` 遵循无分裂单副本原则。

### 6.3 静态多态消歧、防路径爆炸与全谱系状态变更归因

1. **多态与 DI 消歧级联（按优先级命中即停）**：
   - `L0 ExactCompiler`（若已导入 `.scip`）：直接读取精确接收者与 `relationships`；
   - `L1 DiContainerBound`：静态扫描 Spring `@Service`/`@Autowired`/`@Bean`/`@Aspect`（豁免 `this.foo()` 自调用）、NestJS `@Module({ providers })`、FastAPI `Depends(...)`、Axum `with_state`/Go `wire_gen.go`；
   - `L2 LocalTypeInferred`：函数 CFG 内单趟前向类型传播（变量注解、构造表达式、字段类型）；
   - `L3 RtaInstantiated`：CHA 实现集与**生产代码实例化集合**求交（自动过滤测试 Mock），候选 $\le 3$ 展开为虚线多态分支，$> 3$ 折叠为多态网关；
   - `L4 UnresolvedDynamic`：反射/动态回调显式标为 `DynamicSink` 提示节点，不沉默丢边。
2. **防路径爆炸四护栏**：
   - 后支配汇合点图态合并（不按路径指数复制子图）；
   - 工具函数与纯胶水自动折叠（`EffectSummary` 为空且无业务早退/异常分支的函数默认折叠为单行摘要，支持点击展开）；
   - 预算截断与递归归约（`max_depth = 6`、`max_nodes = 180..400`），命中调用栈直接连 `BackEdge`，**触及深度/预算上限时将 `EffectSummaryTable` 中的子树汇总副作用粘贴到边界节点上，保证“图可折叠、副作用零漏报”**；
   - SESE 循环区域折叠。
3. **五大类状态变更与事务回滚抵消**：
   - 覆盖：① **SQL/ORM 与事务**（`DbRead`/`DbWrite`/`TxBegin`/`TxCommit`/`TxRollback`/`TxSavepoint`，专项建模 Rust `sqlx` 早退 Drop 隐式回滚与逃逸 `&Pool` 写入、Spring 7 种 `@Transactional` 传播与受检异常不回滚陷阱）；② **Redis/缓存**（按官方 `COMMAND` readonly/write 标志区分 `CacheRead`/`CacheWrite`/`CacheInvalidate`）；③ **MQ 事件**（区分普通 `EventEmit` 与可随 DB 回滚的 Transactional Outbox）；④ **外部 HTTP/RPC**（按 RFC 9110 区分安全只读 `ExternalRead` 与写接口 `ExternalWrite(idempotent)`）；⑤ **内存/`&mut`/内部可变性/上下文修改**（忽略局部新对象，追踪入参/`&mut self`/Rust `RefCell`·`Mutex`·`Atomic`/请求上下文 `ReqContext`·`Session` 写入）；
   - **回滚抵消与一致性红警**：ICFG 沿控制流传播 `TxStack`，早退进入回滚边界时将同事务内 `DbWrite` 降标为 `DbWrite[RolledBack]`，而同路径上已执行的非 Outbox `EventEmit`、`CacheWrite`、`ExternalWrite` 保留 `Committed` 并标出 **不可逆分布式一致性风险告警**。

### 6.4 Outcome Matrix 自动生成与前端横泳道 ELK 配方

1. **Outcome Matrix 算法（`crates/karta-core/src/view/outcome.rs`）**：
   - 收集所有出度为 0 的终态 `(status, outcome_label, is_early_exit)`；
   - 在反转 ICFG 上建**后支配树**并计算 **Ferrante 控制依赖图（CDG）**，天然过滤掉对结果无影响的内部开关分支（如日志等级判断）；
   - 按 `(http_status, distinct_effect_signature)` 等价合并路径条件并做轻量布尔化简与矛盾剪枝；
   - 提取每个 4xx/5xx 的最近 **Early Exit Anchor** 与跨终态读写状态差异，自动输出如 `GET /api/users/{id}` 的全部可达结果行（429 零 I/O / 401 零 I/O / 200 缓存命中纯读 / 404 读透未命中 / 200 查库+暗中回写缓存与发布审计事件）。
2. **前端横泳道 ELK 精准配方（彻底规避复合泳道 2× 绕圈缺陷）**：
   - 放弃 `INCLUDE_CHILDREN` 嵌套泳道容器（跨泳道 `Domain → Data & Cache → Domain` 往返必引发父图二元环大绕圈，且在 `elkjs 0.11.1` 会与 `considerModelOrder` 冲突）；
   - 改用**扁平有向图 + `elk.direction: RIGHT` + `groupModelOrder` 强制垂向泳道带**（`0=Middleware`, `1=Domain`, `2=Data & Cache`，配合 `cmGroupOrderStrategy: 'ENFORCED'`）+ `MODEL_ORDER` 破环防主干倒置；
   - 分支菱形设 `FIXED_SIDE`（WEST 入、EAST 主干、SOUTH 早退/失败），红色早退胶囊紧贴触发菱形停靠而不设 `layerConstraint: LAST`；ELK 排布后前端线性投影出水平泳道背景带。
3. **四种视图形态同源投影**：
   - ① **横泳道分支流 + 底部联动 Outcome Matrix**（默认，悬停/点击矩阵行即时高亮路径）；
   - ② **纵向时序交互图**（展示中间件 `PrePhase`/`PostPhase` 洋葱入栈出栈与事务窗口）；
   - ③ **折叠决策路径树**（零画布排版风险，**同步作为 `karta-mcp` `entry_flow` 的低 Token 文本/YAML 输出格式**）；
   - ④ **精简副作用摘要视图**（基于 CDG 的反向副作用切片，过滤纯透传节点，专为 Code Review 审计读写边界）。

---

## 7. 信息架构与顶栏导航整合方案（11 视图 → 3 大核心工作台）

为彻底消除“视图分散鸡肋、找不到重点”的体验问题，将 [web/src/state/navCategories.ts](../web/src/state/navCategories.ts) 的顶栏从「3 组 11 个平铺子视图」收束为 **3 大核心视图为主、专题视图并入内部标签页或二级钻取**。v1 URL 直接使用当前工作台与子形态，不做历史映射：

| 核心工作台 | 回答的问题 | 整合与吸收范围 | v1 当前形态 |
|---|---|---|---|
| **1. 依赖全景（Dependencies）** | 域/Crate/包/文件之间的关系、循环与拆环 | 默认展示多粒度复合拓扑（`物理树` / `逻辑域树` 一键切换）↔ 超过 500 节点或一键切至 **DSM 矩阵**；局部聚焦保留 **蝴蝶流（Butterfly）** 与 **两点路径（Path）** 作为选中节点/单元格的侧栏/下钻模式 | 复合拓扑 / DSM / Butterfly / Path / HTTP / DB / Event 通道 |
| **2. 业务领域与治理（Domains）** | 一个业务领域包含哪些文件、底座在哪、边界是否腐化 | 工具栏切换三形态：**角色分区边界图（默认）** / **双视角 Treemap** / **物理-逻辑 Alluvial 映射图**；右栏内置低置信审计队列与 `karta.arch.toml` v2 规则反射校验面板 | 领域边界 / Treemap / Alluvial / 规则反射 |
| **3. 业务流程与状态（Flow & State）** | 从发起请求到响应经历的节点、分支与状态变更 | 入口优先展示 HTTP/RPC/MCP 端点与事件通道；工具栏切换四形态：**横泳道流+Outcome Matrix（默认）** / **纵向时序** / **折叠决策树** / **精简副作用切片** | 横泳道流 / 时序 / 决策树 / 副作用切片 |

---

## 8. 分阶段落地路线与验收门禁

结合仓库复杂度与风险可控原则，规划为 **4 个递进阶段（总周期约 13–16 周）**：

| 阶段 | 核心交付范围 | 主要改造落点 | 硬性验收门禁 |
|---|---|---|---|
| **Phase 1：共享底座 + 图 1 单仓静态闭环**（3–4 周） | `Graph` Schema v3（`EdgeScope` + `Provenance` + `ManifestDep`）、单仓 4 级 `HierarchyModel` + 包清单解析、纯 Rust 文件级双 CSR、图 1 双正交树混合投影、双层 Tarjan SCC 归因 + MFAS 拆环、`oxc_resolver`/Rust `pub use`/Go `go.work`/C++ `compile_commands.json` 补齐、DSM 蓝绿黑/Indirect/局部 ELK 三视图联动、WASM 迁入 Graph Web Worker | `karta-core/src/{graph,hierarchy,manifest,link}.rs`、`karta-core/src/view/{arch,dsm,cycles,file_graph}.rs`、`karta-artifacts/src/manifests.rs`、`karta-{rust,js,go,cpp,python}/`、`karta-viz-web/`、`web/` | 1) `cargo fmt`/`clippy -D warnings`/`test`/WASM 编译全绿；<br>2) `Test`/`TypeOnly` 不再产生架构假环；<br>3) 单仓 4 级聚合边 100% 无损下钻 `file:line`；<br>4) 六语言断链回归召回率显著提升且无跨语言中心性偏斜 |
| **Phase 2：图 2 业务领域与治理闭环**（3–4 周） | SArF Dedication 衰减 + 三重防过剥离护栏、五信号归属引擎（P0 + 锚点 PPR + Leiden CPM + ZBR TF-IDF + 流式 Git 共变与快照）、四类边界角色与封装泄露检出、V-measure & Eaddy DoS/DoF、`karta.arch.toml` v2 升级、Domains 三形态视图、审计队列 + MDL Glob 压缩 + `--allow-write` + `toml_edit` 无损回写、MCP `query_domain_files` | `karta-core/src/{cochange,audit}.rs`、`karta-core/src/view/{domain_engine/*,domain,treemap,reflexion,arch_toml}.rs`、`karta-mcp/src/tools/views.rs`、`karta-viz-server/src/api.rs`、`web/src/views/{DomainView,TreemapView,DomainAlignmentView}.tsx`、`karta.arch.toml` | 1) 在多层分包对照仓与本仓自举回归上 V-measure 与域归属显著优于基线；<br>2) 高扇入核心实体误剥离率趋近 0%；<br>3) `toml_edit` 回写 100% 保留原有注释与键序且仅 `--allow-write` 可写；<br>4) WASM 无 Git 快照时平滑降级 |
| **Phase 3：图 3 业务流程静态闭环**（4–5 周） | 以 `ApiEndpoint`/`EventChannel` 为入口（含 TS 前端触发端串联）、统一七槽位 `RequestPipelineIr` + **Axum / Gin / Spring Boot / FastAPI** 洋葱拆分与全局异常表、全仓 Tarjan SCC 紧凑 `EffectSummaryTable`（SQL 事务/Redis/MQ/RFC9110/内存可变性）、各语言按需 `CfgExtractor` + LRU 缓存、L1–L3 多态与 DI 消歧、Outcome Matrix 自动生成、扁平 `groupModelOrder` 横泳道 ELK + 四形态切换 + WASM 降级 + MCP 低 Token 决策树 | `karta-core/src/{pipeline,cfg,effects,icfg,outcome}.rs`、`karta-core/src/view/flow.rs`、`karta-artifacts/src/{pipeline/*,sql,orm,events,clients}.rs`、`karta-*/src/`、`karta-mcp/src/tools/views.rs`、`web/src/views/Flow*.tsx` | 1) TS 前端 + Axum/Gin/Spring Boot/FastAPI 黄金微基准仓管道顺序 100% 还原；<br>2) 端点级跨过程副作用（含 `sqlx` Drop/Spring 事务回滚抵消）与 Outcome Matrix 完整输出；<br>3) Vitest 几何断言零节点重叠、零跨泳道大绕圈、零主干顺序反转；<br>4) WASM 交互零主线程卡顿 |
| **Phase 4：可选高精度增强与全回归门禁**（3 周） | 新建 `crates/karta-scip`（opt-in `--scip` 导入 L0 精确边）、OTLP JSON（Native+WASM）/Protobuf（Native）与 AppMap 三级拓扑对齐校准（`VerifiedRuntime` / `RuntimeObservedOnly` / p95 延迟 / `UncoveredInTraces`）、多基准仓消融 + OTel 真值差分门禁 + Vitest 布局美学 CI 门禁 | 新建 `crates/karta-scip/`、`karta-core/src/telemetry.rs`、`karta-cli/`、`karta-viz-server/`、基准测试集与 `.github/workflows/` | 1) `--scip` 与编译器真值对齐且不污染默认零构建体验；<br>2) OTel Trace 注入后成功补齐动态代理并叠加延迟热路径；<br>3) 全部 4 个 `AGENTS.md §6` CI 门禁通过 |

> **后续待办（Backlog，单仓库效果验证理想后启动）**：多仓库联合索引（`karta.workspace.toml` / CLI 多 `--project` 挂载），基于已预留的 `PhysicalUnit::Project` 打通跨独立仓 `Project ↔ Project` 依赖拓扑。

---

## 9. 已锁定架构决策记录（ADR）

以下 **7 项核心架构决策** 已全部确认锁定，作为后续各阶段开发的冻结边界：

| 编号 | 决策议题 | 最终锁定方案 | 约束与影响范围 |
|---|---|---|---|
| **ADR-1** | `karta-viz-server` 写回权限 | **默认只读 + 显式 `--allow-write` 启用本地回环 `If-Match` 无损回写（`toml_edit`）** | 零 `--allow-write` 时 100% 维持现行只读契约；Phase 2 实施时同步更新 [AGENTS.md](../AGENTS.md) §3 与 [docs/design.md](../docs/design.md) §4 |
| **ADR-2** | 顶栏导航与信息架构 | **收束为 3 大核心工作台**：`依赖全景` / `业务领域与治理` / `业务流程与状态` | 原 11 视图内化为模式切换、通道过滤或下钻面板；v1 URL 只使用当前工作台与子形态，不做历史映射 |
| **ADR-3** | 浏览器 WASM 端对图 3 的边界 | **静态 WASM 消费 CLI/Server 预构快照；无快照时透明降级为带 `EffectSummary` 的调用流** | 严守 `karta-viz-web` 零磁盘/零 tree-sitter/零 `sqlparser` 边界，WASM 实例迁入独立 `graph.worker.ts` |
| **ADR-4** | 多仓库（`Project ↔ Project`）接入时机 | **设为待办**：Phase 1–3 先聚焦单仓库（含多 Crate/Monorepo）做到高准确率与高密度，验证理想后再扩多仓 | `HierarchyModel` 预留 `project_id` 字段，确保后续零返工扩展 |
| **ADR-5** | `karta.arch.toml` Schema 演进 | **不兼容 v1，直接升级至 Schema `version = 2`（`[domains.<id>]` + `[discovery]`）** | Phase 2 同步迁移本仓 [karta.arch.toml](../karta.arch.toml)、`arch_toml.rs`、`reflexion.rs` 与前端 `archSpec.ts` |
| **ADR-6** | 总体落地节奏 | **Phase 1（底座+图 1）→ Phase 2（图 2）→ Phase 3（图 3 静态核）→ Phase 4（SCIP + OTel 增强）** | 前一阶段产出直接服务下一阶段，把外部工具链强依赖集中收口到 Phase 4 |
| **ADR-7** | 图 3 首期框架与语言优先级 | **TS 前端发起端 + 后端 4 大框架（Rust `Axum` / Go `Gin` / Java `Spring Boot` / Python `FastAPI`）** | Phase 3 必须跑通 TS 前端请求触发到这 4 大后端框架的完整管道、分支与状态变更黄金基准；其余框架后续按统一 IR 接入 |
