# Karta Phase 1 实施计划：共享底座与图 1（单仓多粒度依赖全景）

> 状态：已完成（偏差与调整见 [phase1-deps-implementation-deviations.md](phase1-deps-implementation-deviations.md)）；设计依赖为 [three-core-views-design.md](three-core-views-design.md) 已锁定的 ADR-1～ADR-7。
> 验证：Rust workspace 测试/全目标 Clippy/rustfmt、前端 385 测试与构建、WASM 构建、本仓全量/增量语义一致性、`verify`/`arch check`/导出一致性均通过。
> v1 决策：当前版本即首个正式版本，不提供旧 URL、旧 Schema 或旧 API/响应兼容层；所有入口直接使用本方案的新协议。
> 范围：
> 1. **共享底座**：Graph Schema v3（`EdgeScope` / `Provenance` / `Relation::ManifestDep`）、单仓 4 级纯数据 `HierarchyModel`、纯 Rust 文件级双 CSR 索引、前端 WASM `graph.worker.ts` 解耦；
> 2. **图 1 核心闭环**：包清单静态解析、六语言零构建断链补齐、双正交包含树混合展开、多维聚合边与无损下钻、双层 Tarjan SCC 归因 + Demetrescu–Finocchi MFAS 拆环、DSM 升级与「拓扑 ↔ DSM ↔ 源码」三视图联动、顶栏 3 大工作台收束与 v1 统一 URL 协议。
> 不纳入 Phase 1 的边界：多仓库 `Project ↔ Project` 联合索引（ADR-4 待办）、`karta.arch.toml` v2 与五信号业务领域引擎（Phase 2）、按需 Business CFG 与状态变更图（Phase 3）、`karta-scip` 与 OTel/AppMap 对齐（Phase 4）。

---

## 1. 进度总览（4 批次 × 10 个原子 Step）

| 批次 | Step | 核心交付内容 | 依赖前置 |
|---|---|---|---|
| **Batch 1A** | Step 1 | 图模型 Schema v3：`EdgeScope`、`Provenance`、`Relation::ManifestDep`、`SCHEMA_VERSION = 3`、`EXTRACTOR_VERSION = 11`、`FilterOptions` 扩展 | 无 |
| **Batch 1A** | Step 2 | 纯数据 `HierarchyModel`（欧拉序 $O(1)$ 祖先查询）与纯 Rust 文件级双 CSR 索引（`file_graph.rs`） | Step 1 |
| **Batch 1B** | Step 3 | 包清单静态解析（`crates/karta-artifacts/src/manifests.rs`）与 `index.rs` 装配 `HierarchyModel` + `ManifestDep` | Step 1, Step 2 |
| **Batch 1B** | Step 4 | Rust 与 JS/TS 高频断链补齐（Rust `Test` 标记 + 三命名空间 `pub use`/glob 不动点；JS/TS `TypeOnly` + Barrel 坍缩 + `oxc_resolver` 索引期集成） | Step 1, Step 3 |
| **Batch 1B** | Step 5 | Go / C++ / Python / Java 断链补齐 + `karta-artifacts` URL 段前缀 Trie、常量传播与 SQL 共享表读写/双写分级 | Step 1, Step 3 |
| **Batch 1C** | Step 6 | 双层 Tarjan SCC 归因（`ContainerTangle` vs `TrueFileCycle`）+ 纯 Rust Demetrescu–Finocchi MFAS 拆环 + Lakos CCD/ACD/NCCD 与 Martin $I$（`cycles.rs`） | Step 2 |
| **Batch 1C** | Step 7 | `ArchView` v2（物理/逻辑双树混合前沿、多维聚合边、协议瘦身）+ `DsmView` v2（Lattix/AEAP/ALAP、Direct/Indirect 闭包、MFAS 标格、去内联样本）+ Bridge/WASM/MCP/`docs/protocol.md` 对齐 | Step 2, Step 3, Step 6 |
| **Batch 1D** | Step 8 | WASM `VizEngine` 迁入独立 `web/src/workers/graph.worker.ts` + 顶栏导航收束为 3 大工作台（`依赖全景` / `业务领域与治理` / `业务流程与状态`，使用 v1 统一 URL，不做历史映射） | Step 7 |
| **Batch 1D** | Step 9 | 图 1 复合拓扑 ELK 稳定性升级（评估 `elkjs` 升级与 `edgeCoords: 'ROOT'`，规避 `0.11.1` 嵌套 `considerModelOrder` 崩溃，活跃节点 ≤ 500 预算切换）+ DSM Canvas 蓝绿黑/Indirect/MFAS 角标 + **DSM ↔ 局部 ELK ↔ `RightInspector` 源码行**三视图闭环 | Step 7, Step 8 |
| **Batch 1D** | Step 10 | 六语言断链差分回归、Vitest 几何/心智地图断言、自举验证（`karta verify` / `karta arch check`）与 `docs/design.md` / `docs/protocol.md` 同步终验收 | Step 4, Step 5, Step 9 |

---

## 2. 依赖边界与架构红线（严守 `AGENTS.md` §3）

```text
                    karta-cli ──────────────────────────────────┐
                          │                                     ▼
                    karta-mcp ──► karta-core ◄── karta-artifacts
                          ▲         (graph / hierarchy /         (manifests + sql +
                          │          file_graph / cycles /        routes + clients +
                          │          view/{arch, dsm})            events + orm)
                          │               ▲
                          │               ├── karta-{rust,js,go,python,java,cpp}
                          │               │     (单文件 AST 抽取, 零磁盘 I/O)
                          │               ├── karta-viz-server (只读 Bridge)
                          └───────────────┴── karta-viz-web (default-features = false,
                                                             零 fs / toml / sqlparser / tree-sitter)
```

Phase 1 实施期间必须守住以下 **5 条硬红线**：

1. **`karta-core` 零重型三方库**：文件级双 CSR、欧拉序包含树、双层 Tarjan SCC 与 Demetrescu–Finocchi MFAS 全部用纯 Rust 标准库实现；**不引入** `petgraph`、`roaring`、`globset`、`regex`、`oxc_resolver` 或 `sqlparser`。`toml` 仅继续隔离在 `fs` feature 与 `karta-artifacts`/宿主中。
2. **清单解析只进 `karta-artifacts`**：`manifests.rs` 复用 workspace 内的 `toml` / `serde_json` 静态读取 `Cargo.toml`/`package.json`/`go.work`/`go.mod`/`pom.xml`/`pyproject.toml`/`compile_commands.json`；**严禁**执行任何构建命令（如 `cargo metadata`、`npm`、`go list`、`mvn`）。
3. **保持 `Extractor::extract(&SourceFile)` 单文件零 I/O 契约**：JS/TS 的 `tsconfig.json` `paths`/`references` 解析（`oxc_resolver`）和 C++ 的 `compile_commands.json` 目录解析**不得**在单文件 `extract()` 内直接读磁盘；一律作为**索引期上下文或链接前解析 Pass**在 [index.rs](../crates/karta-core/src/index.rs) / 宿主装配阶段完成（提供纯内存 `FileSystem` 适配器，保持测试与 WASM 友好）。
4. **六语言 crate 彼此零依赖**：各语言 `Cargo.toml` 只能依赖 `karta-core` 与 `karta-treesitter`（及各自的 `tree-sitter-*` grammar），互不可见；规范边字段（`scope`/`provenance`）经 [builder.rs](../crates/karta-core/src/extract/builder.rs) 统一写盘。
5. **`karta-viz-web` 编译洁净**：`cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features` 必须在每个 Batch 结束后保持零报错。

---

## 3. 批间并行依赖图

```mermaid
flowchart LR
  S1["Step 1: Schema v3 & EdgeScope/Provenance"] --> S2["Step 2: HierarchyModel & 文件级双 CSR"]
  S2 --> S3["Step 3: 清单解析 & index.rs 装配"]
  S2 --> S6["Step 6: 双层 Tarjan SCC & MFAS 拆环"]
  S3 --> S4["Step 4: Rust & JS/TS 静态断链补齐"]
  S3 --> S5["Step 5: Go/C++/Python/Java & 契约补齐"]
  S3 --> S7["Step 7: ArchView v2 & DsmView v2 & 协议瘦身"]
  S6 --> S7
  S7 --> S8["Step 8: Graph Web Worker & 三工作台导航"]
  S8 --> S9["Step 9: ELK 修复 & DSM 三视图闭环"]
  S4 --> S10["Step 10: 差分回归 & 终验收"]
  S5 --> S10
  S9 --> S10
```

> 说明：Step 2 完成后，**Batch 1B（Step 3/4/5）** 与 **Step 6（SCC/MFAS 纯图算法）** 可以两条线并行推进，最大化交付效率。

---

## 4. 逐 Step 详细技术规格

### Batch 1A：共享底座与数据契约

#### Step 1：图模型 Schema v3（`EdgeScope` + `Provenance` + `ManifestDep`）

- **涉及文件**：
  - [crates/karta-core/src/graph.rs](../crates/karta-core/src/graph.rs)
  - [crates/karta-core/src/store.rs](../crates/karta-core/src/store.rs)
  - [crates/karta-core/src/manifest.rs](../crates/karta-core/src/manifest.rs)
  - [crates/karta-core/src/extract.rs](../crates/karta-core/src/extract.rs)
  - [crates/karta-core/src/extract/builder.rs](../crates/karta-core/src/extract/builder.rs)
  - [crates/karta-core/src/link.rs](../crates/karta-core/src/link.rs)
  - [crates/karta-core/src/view/mod.rs](../crates/karta-core/src/view/mod.rs)

- **核心规格**：
  1. **新增枚举（`graph.rs`）**：
     ```rust
     #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
     #[serde(rename_all = "snake_case")]
     pub enum EdgeScope {
         #[default]
         Production,
         Test,
         TypeOnly,
         BuildDev,
         Generated,
     }

     #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
     #[serde(rename_all = "snake_case")]
     pub enum Provenance {
         ExactCompiler,
         ContractAnchored,
         StaticNormalized,
         #[default]
         HeuristicAst,
         Speculative,
     }
     ```
     - `Provenance::cap_score(self) -> f64` 映射：`ExactCompiler = 1.00`、`ContractAnchored = 0.95`、`StaticNormalized = 0.85`、`HeuristicAst = 0.60`、`Speculative = 0.30`。
  2. **扩展 `Edge` 与 `UnresolvedRef`**：
     - `Edge` 新增 `#[serde(default)] pub scope: EdgeScope` 与 `#[serde(default)] pub provenance: Provenance`；
     - `UnresolvedRef` 新增同名两字段，`UnresolvedRef::into_edge` 默认透传（`link.rs` 对单文件/作用域内精确唯一解析且有明确导入路径的边标 `StaticNormalized`，跨边界规范边标 `ContractAnchored` 或 `StaticNormalized`，纯名称启发式保留 `HeuristicAst`）；
     - `Relation` 新增 `ManifestDep`（`as_str() => "manifest_dep"`，`from_token` 支持 `"manifest_dep"`/`"manifest"`），并纳入 `FilterOptions::default().relations`。
  3. **版本门禁升级**：
     - `store.rs::SCHEMA_VERSION`: `2` → `3`（`GraphFile::to_graph` 对非 `3` 拒绝带病查询，`index.rs` 增量缓存遇旧版本触发全量重建）；
     - `manifest.rs::EXTRACTOR_VERSION`: `10` → `11`。
  4. **扩展 `FilterOptions`（`view/mod.rs`）**：
     - 增加 `pub include_type_only: bool`（默认 `false`，隔离编译期纯类型导入）、`pub include_build_dev: bool`（默认 `false`）、`pub min_provenance: Option<Provenance>`（默认 `None`，允许审计时按精确度过滤），同时保留 `hide_tests` 与 `extracted_only` 作为当前过滤维度；
     - `allows_edge` 当 `edge.scope == EdgeScope::Test && self.hide_tests` 或 `edge.scope == EdgeScope::TypeOnly && !self.include_type_only` 或 `edge.scope == EdgeScope::BuildDev && !self.include_build_dev` 时返回 `false`。

- **实码踩坑提醒**：
  - `store.rs::sort_edges()` 必须把 `(scope, provenance)` 纳入排序键末尾，确保相同图字节级输出稳定；
  - `graph.rs::Edge` 推导了 `Hash` 与 `Eq`（用于 `Graph::add_edge` 去重），两个新枚举必须同样 derive `Hash, Eq, PartialOrd, Ord`；
  - `FragmentBuilder`（[builder.rs](../crates/karta-core/src/extract/builder.rs)）需提供 `add_scoped_edge(...)` 与 `push_unresolved_scoped(...)` 便利方法，现有调用点默认保持 `Production` + `HeuristicAst` 不破编译。

- **验收标准**：
  - 全 workspace 现有单测全绿（修复构造 `Edge`/`UnresolvedRef` 字面量的测试辅助）；
  - 单测验证 `schema = 2` 图文件加载被明确拒绝、默认 `FilterOptions` 自动屏蔽 `Test`/`TypeOnly`/`BuildDev` 边。

---

#### Step 2：纯数据 `HierarchyModel` 与纯 Rust 文件级双 CSR（`file_graph.rs`）

- **涉及文件**：
  - `[新增]` `crates/karta-core/src/hierarchy.rs`
  - `[新增]` `crates/karta-core/src/view/file_graph.rs`
  - [crates/karta-core/src/store.rs](../crates/karta-core/src/store.rs)
  - [crates/karta-core/src/lib.rs](../crates/karta-core/src/lib.rs)

- **核心规格**：
  1. **`HierarchyModel`（`hierarchy.rs`，纯数据，可在 WASM 全量序列化与查询）**：
     ```rust
     #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
     #[serde(rename_all = "snake_case")]
     pub enum PhysicalUnitKind {
         Workspace,
         /// 预留给后续多仓库待办(ADR-4)；单仓场景默认不产此层级。
         Project,
         Package,
         Directory,
         File,
     }

     #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
     pub struct PhysicalUnit {
         pub id: String,              // 如 pkg:crates/karta-core 或 dir:crates/karta-core/src
         pub label: String,
         pub kind: PhysicalUnitKind,
         pub parent: Option<String>,
         pub root_path: String,
         #[serde(default, skip_serializing_if = "Option::is_none")]
         pub project_id: Option<String>,
         #[serde(default, skip_serializing_if = "Option::is_none")]
         pub language: Option<String>,
     }
     ```
     - 运行期 `ContainmentIndex::build(units)` 对树做 DFS 生成欧拉序区间 `(tin, tout)`，提供 `is_ancestor(anc, node) -> bool`（$O(1)$）与 `ancestor_at_frontier(file, visible_frontier) -> Option<UnitId>`；
     - `GraphFile` 新增 `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub hierarchy: Vec<PhysicalUnit>`（当为空时，`HierarchyModel::fallback_from_graph(graph)` 按现行 `group_of()` + 目录链自动构建确定性物理树，保证外部导入图和旧测试零成本可用）。
  2. **共享文件级双 CSR（`view/file_graph.rs`）**：
     ```rust
     pub type FileId = u32;
     pub type EdgeId = u32;

     pub struct FileEdgeBucket {
         pub dst: FileId,
         pub unique_relations: u32,
         pub raw_ref_count: u32,
         pub max_provenance: Provenance,
         pub edge_ids: Vec<EdgeId>, // 紧凑有序 EdgeId 切片，供无损下钻
     }
     ```
     - 按 `file:` 路径字典序分配 `FileId(0..N)`；
     - 将每条通过 `FilterOptions` 的图边（包括经 `ApiEndpoint`/`EventChannel`/`DbTable` 2-hop 中继折叠的跨端文件对，沿用 [arch.rs](../crates/karta-core/src/view/arch.rs) 既有 `dependency_links` 规则并保留原始 `EdgeId`）压缩进正向 `out_csr` 与反向 `in_csr`；
     - 保持零 `petgraph`、零 `roaring` 依赖。

- **验收标准**：
  - 单测验证欧拉序 `(tin, tout)` 在多层嵌套包+目录+文件下 $O(1)$ 祖先判定 100% 精确；
  - 单测验证 `FileGraph` 反向查询与 `EdgeId` 切片回溯能还原每条原始 `Edge` 的 `(src, dst, relation, file, line, scope, provenance)`。

---

### Batch 1B：包清单与六语言静态精准补齐

#### Step 3：包清单静态解析（`manifests.rs`）与 `index.rs` 装配

- **涉及文件**：
  - `[新增]` `crates/karta-artifacts/src/manifests.rs`
  - [crates/karta-artifacts/Cargo.toml](../crates/karta-artifacts/Cargo.toml)
  - [crates/karta-artifacts/src/lib.rs](../crates/karta-artifacts/src/lib.rs)
  - [crates/karta-core/src/index.rs](../crates/karta-core/src/index.rs)

- **核心规格**：
  1. **`karta-artifacts/Cargo.toml`**：引入 workspace 的 `toml = { workspace = true }`（仅用于解析 `Cargo.toml`/`pyproject.toml`，绝不进 `karta-core` 默认特性或 `karta-viz-web`）。
  2. **多生态静态清单抽取（`manifests.rs`）**：提供纯输入解析函数（输入相对路径 + 文本列表，不直接碰磁盘 IO，方便单测与索引装配）：
     - **Rust (`Cargo.toml`)**：解析 `[workspace].members`（支持简单尾通配如 `crates/*`）、`[package].name`、`[dependencies]`（`EdgeScope::Production`）、`[dev-dependencies]`/`[build-dependencies]`（`EdgeScope::BuildDev`），按包名或 `path = "../foo"` 链接站内 `Package`；
     - **JS/TS (`package.json`)**：解析 `workspaces`、`name`、`exports`、`dependencies`（`Production`）、`devDependencies`/`peerDependencies`（`BuildDev`）；
     - **Go (`go.work` / `go.mod`)**：解析 `go.work` 的 `use`/`replace` 与 `go.mod` 的 `module`/`require`/`replace`；
     - **Java (`pom.xml` / `settings.gradle`) & Python (`pyproject.toml`)**：轻量解析 `<modules>`/`include`/`[project].name` 与依赖声明；
     - **C/C++ (`compile_commands.json`)**：识别编译数据库根与每条 compilation unit 所属的 `-I`/`-isystem`/`-D` 映射，生成供 Step 5 使用的轻量编译选项表（注意：`extract.rs` 中 `ArtifactFileKind` 白名单绝不放开通用 `.json`，清单文件走专门的 `ManifestFileKind` 发现列表，避免误扫 `package-lock.json`）。
  3. **`index.rs` 装配**：
     - 索引扫描文件时同步收集受白名单控制的清单文件（`Cargo.toml` / `package.json` / `go.work` / `go.mod` / `pom.xml` / `settings.gradle` / `pyproject.toml` / `tsconfig.json` / `compile_commands.json`）；
     - 构造 `HierarchyModel` 写入 `GraphFile::hierarchy`，同时把每个包入口文件节点（如 `lib.rs` / `index.ts` / `go.mod` 所在包主文件）与目标包入口连出 `Relation::ManifestDep`（`Provenance::ExactCompiler`）。

- **验收标准**：
  - 用本仓库自跑 `karta index .`，输出 `hierarchy` 正确识别 13 个 Rust workspace crate + `web` JS package；
  - `karta-cli` 到 `karta-artifacts` 的清单依赖以 `ManifestDep` 真实出现，不再仅因全限定调用路径显示为 `Absent`。

---

#### Step 4：Rust 与 JS/TS 高频断链补齐

- **涉及文件**：
  - [crates/karta-rust/src/paths.rs](../crates/karta-rust/src/paths.rs) 与 [crates/karta-rust/src/walk.rs](../crates/karta-rust/src/walk.rs)
  - [crates/karta-js/Cargo.toml](../crates/karta-js/Cargo.toml)、[crates/karta-js/src/paths.rs](../crates/karta-js/src/paths.rs) 与 [crates/karta-js/src/walk.rs](../crates/karta-js/src/walk.rs)
  - [crates/karta-core/src/link.rs](../crates/karta-core/src/link.rs)

- **核心规格**：
  1. **Rust（`karta-rust` + `link.rs`）**：
     - **测试作用域精确标注**：在 `walk.rs` 追踪 `#[cfg(test)]` 属性作用域与 `mod tests`，凡处于测试属性模块内发出的引用均标为 `EdgeScope::Test`；
     - **三命名空间不动点解析（`link.rs` / `karta-rust`）**：
       - 在 `karta-rust` 区分导入语句所属命名空间线索（`Type` / `Value` / `Macro`），记录 `pub use ...` 重导出事实（避免构造虚假别名节点，只记录导出映射）；
       - 在 `link.rs` 增加基于工作列表的 `pub use` 与 `glob::*` 重导出不动点迭代（轮次上限 `modules.len() + 2`，显式绑定优先于 glob），打通 `crate::prelude::*`、`mod.rs` 重导出与跨 crate `pub use` 断链。
  2. **JS/TS（`karta-js` + 索引期上下文）**：
     - **纯类型与测试标注**：`walk.rs` 识别 `import type { ... }`、`import { type Foo }`、类型注解位置引用，标记 `EdgeScope::TypeOnly`；`*.test.*`/`*.spec.*`/`__tests__` 标记 `EdgeScope::Test`；
     - **Barrel 重导出坍缩**：`walk.rs` 抽取 `export { X } from './a'` 与 `export * from './b'`，在 `link.rs` 坍缩转发链直指实际定义文件；
     - **`oxc_resolver` 集成（MIT 协议纯 Rust）**：在 `Cargo.toml`（根）引入 `oxc_resolver`（仅启用纯内存解析特性），**严守单文件 `extract()` 零磁盘 I/O 约束**：`karta-js` 的 `extract()` 保留原始模块说明符，由索引装配阶段基于已扫描文件集合 + 读入的 `tsconfig.json`/`package.json` 构造内存 `FileSystem` 调用 `oxc_resolver`，支持 `tsconfig.paths` / `extends` / `references` / `package.json#exports` / `.js` 回溯 `.ts`。

- **验收标准**：
  - 新增 Rust `pub use` 循环 glob、多级 `mod.rs` 重导出、以及 `#[cfg(test)]` 隔离单测；
  - 新增 TS Monorepo 夹具（含 `tsconfig.json` `@app/*` 路径别名、`package.json#exports`、`index.ts` barrel 与 `import type`），验证调用/引用边准确落到目标源码且 `import type` 被标为 `EdgeScope::TypeOnly`。

---

#### Step 5：Go / C++ / Python / Java 断链补齐与跨端契约精度升级

- **涉及文件**：
  - [crates/karta-go/src/paths.rs](../crates/karta-go/src/paths.rs) & `walk.rs`
  - [crates/karta-cpp/src/paths.rs](../crates/karta-cpp/src/paths.rs) & `walk.rs`
  - [crates/karta-python/src/paths.rs](../crates/karta-python/src/paths.rs) & `walk.rs`
  - [crates/karta-java/src/paths.rs](../crates/karta-java/src/paths.rs) & `walk.rs`
  - [crates/karta-artifacts/src/routes.rs](../crates/karta-artifacts/src/routes.rs)、[clients.rs](../crates/karta-artifacts/src/clients.rs)、[sql.rs](../crates/karta-artifacts/src/sql.rs)、[events.rs](../crates/karta-artifacts/src/events.rs)

- **核心规格**：
  1. **Go**：利用 Step 3 解析的 `go.work` + `go.mod` `replace` 映射表，在 `link.rs` 跨子模块精确链接内部包；同包多文件共享符号作用域保持并增强接收者方法匹配；`*_test.go` 标 `EdgeScope::Test`。
  2. **C / C++**：基于 Step 3 读入的 `compile_commands.json` 编译数据库，为对应文件提供 `-iquote`/`-I`/`-isystem` 搜索路径表（通过内存索引上下文传递，不破单文件零 I/O），取代纯相对路径猜测。
  3. **Python**：补充 `__init__.py` 重导出传播与包内相对导入（`.`, `..`）；在 `walk.rs` 增设 **L1–L3 局部类型推导**（L1 类内 `self.method()` 精确绑定、L2 参数/变量类型注解解析、L3 局部构造器赋值 `svc = UserService()` 追踪），并附着候选注解消除同名误判。
  4. **Java**：支持 `import static` 与通配符 `pkg.*` 结合同源根目录消歧，测试目录 `src/test/**` 标 `EdgeScope::Test`。
  5. **跨端契约与共享表（`karta-artifacts`）**：
     - `routes.rs` / `clients.rs`：引入按 HTTP Method 分桶的**段前缀 Trie（Segment Trie）**，统一归一化 `:id`/`{id}`/`${id}`/`<int:id>`/`%s` 占位符，并做同文件常量折叠（`const BASE = "/api/v1"`）；成功静态匹配标 `Provenance::StaticNormalized`（OpenAPI/Proto 标 `ContractAnchored`），动态拼接保留未解析提示而不乱猜；
     - `sql.rs` / `orm.rs`：保留既有 `sqlparser 0.58.0` AST 引擎，在多模块共享表场景下由视图/链接层明确标定共享级别（只读共享 / 读写耦合 / 高危双写）。

- **验收标准**：
  - 六语言各增补对应断链回归用例，跨语言混算仓库（如 Go + TS + Python）无边密度明显偏斜，高置信与启发式边在 `Provenance` 上严格区分。

---

### Batch 1C：双层 SCC、MFAS 拆环与图 1 / DSM 核心投影

#### Step 6：双层 Tarjan SCC 归因与纯 Rust MFAS 拆环（`cycles.rs`）

- **涉及文件**：
  - `[新增]` `crates/karta-core/src/view/cycles.rs`
  - [crates/karta-core/src/view/topology.rs](../crates/karta-core/src/view/topology.rs)
  - [crates/karta-core/src/view/mod.rs](../crates/karta-core/src/view/mod.rs)

- **核心规格**：
  1. **双层 SCC 归因（`SccAttribution`）**：
     - 输入：当前前沿的容器聚合图 `ContainerGraph` + 底层 `FileGraph`；
     - 对每个含节点数 $\ge 2$（或自环）的容器级 SCC：抽取该 SCC 内部所有**跨容器**原子文件边构成诱导子图 $G_{\text{file}}$，再次运行 Tarjan SCC：
       - 若 $G_{\text{file}}$ 无任何环 → 归类为 `CycleCause::ContainerTangle { bridge_files }`（仅容器划分错位，无需改代码架构，调整少数边界文件即可消环）；
       - 若 $G_{\text{file}}$ 存在 SCC → 归类为 `CycleCause::TrueFileCycle { file_scc_count }`（真实代码环，需接口反转拆环）。
  2. **纯 Rust Demetrescu–Finocchi 局部比率 MFAS 拆环**：
     - 权重函数：对聚合边 $e = (u \to v)$，取 $w(e) = \text{unique\_file\_pairs}(e) \times \text{cost\_factor}(e)$（通道重构系数：`TypeOnly = 0.3`、`References = 1.0`、`Calls = 1.5`、`Implements/Inherits = 3.0`、`WritesTable = 4.0`）；
     - Phase 1（局部比率消环）：重复使用确定性 BFS 找当前有向图中的最短简单环 $C$（节点按字典序入队，保证结果 100% 确定），取 $\epsilon = \min_{e \in C} w_{\text{rem}}(e)$，对 $C$ 中每条边扣除 $\epsilon$ 并将归零边移入候选集 $F$；
     - Phase 2（极小化回填）：将 $F$ 按**原始权重降序 + 边 `(src, dst)` 字典序**逐一尝试放回无环图，若不引入新环则保留，最终留下的 $F'$ 即为**最低重构成本极小反馈弧集**。
  3. **系统耦合指标**：输出每组件 Martin 不稳定性 $I = C_e / (C_a + C_e)$ 与全图 Lakos `CCD` / `ACD` / `NCCD`。

- **验收标准**：
  - 单测验证：经典「`main/index.js → utl/helper.js → main/utl.js`」文件级无环但目录级成环用例，精确判为 `ContainerTangle` 而非 `TrueFileCycle`；
  - 单测验证：10+ 节点多环重叠场景，Demetrescu–Finocchi 算法输出确定性极小反馈弧集，且移除推荐边后剩余图 100% 为 DAG。

---

#### Step 7：`ArchView` v2、`DsmView` v2 与宿主/协议对齐

- **涉及文件**：
  - [crates/karta-core/src/view/arch.rs](../crates/karta-core/src/view/arch.rs)
  - [crates/karta-core/src/view/dsm.rs](../crates/karta-core/src/view/dsm.rs)
  - [crates/karta-core/src/view/mod.rs](../crates/karta-core/src/view/mod.rs)
  - [crates/karta-viz-server/src/api.rs](../crates/karta-viz-server/src/api.rs)
  - [crates/karta-viz-web/src/lib.rs](../crates/karta-viz-web/src/lib.rs)
  - [crates/karta-mcp/src/tools/views.rs](../crates/karta-mcp/src/tools/views.rs) & [crates/karta-mcp/src/tools.rs](../crates/karta-mcp/src/tools.rs)
  - [docs/protocol.md](../docs/protocol.md)

- **核心规格**：
  1. **`ArchView` v2（`view/arch.rs`）**：
     - `ArchOptions` 新增 `pub tree_mode: HierarchyTreeMode`（`Physical` 默认四级包/目录/文件树；`LogicalDomain` 使用聚类/域树，未配置时回落 `cluster_view` 确定性分区）；
     - `ArchNode` 新增 `unit_kind: PhysicalUnitKind`、`instability: f64`；
     - `ArchEdge` 升级为多维耦合载体：`unique_file_pairs`、`raw_ref_count`、`src_file_ratio`、`dst_file_ratio`、`channel_counts`（`code`/`type_only`/`manifest`/`http_rpc`/`event`/`shared_table`）、`max_provenance`、`mfas_break_recommended: bool`；
     - **协议瘦身**：当 `inline_samples == false`（大仓默认）时 `sample_callsites` 置空，点击边通过 `/api/view/contributing`（支持 `scope` + `tree_mode` + `EdgeId` 无损展开）按需下钻到树形证据 `Package → FilePair → CallSite`。
     - `ArchitectureView` 新增 `scc_attributions: Vec<SccAttribution>`、`mfas_edges: Vec<MfasBreakEdge>`、`metrics: { ccd, acd, nccd }`。
  2. **`DsmView` v2（`view/dsm.rs`）**：
     - `DsmGranularity` 对齐四级包树（`Package`/`Group`/`Directory`/`File`）；
     - `DsmOptions` 新增 `pub sequencing: DsmSequencing`（`ComponentPartition` 默认 Lattix / `AeapBanding` 底座沉底 / `AlapBanding`）与 `pub indirect: bool`（传递闭包视角）；
     - `DsmCell` 新增方向/互依字段：`uses_direction: DsmDirection`（`ColUsesRow` / `RowUsesCol` / `Mutual` / `IndirectReachable`）、`mfas_recommended: bool`、`unique_file_pairs`、`max_provenance`；
     - **后端瘦身**：默认不再向每个 `DsmCell` 塞入 `sample_callsites`（保持 `DsmOptions.limit = 0` 表示不截断、且放开大数据下序列化体积瓶颈），单元格详情按需走 `/api/view/contributing`。
  3. **宿主与 MCP 同步**：
     - `api.rs`（HTTP Bridge）、`viz-web/src/lib.rs`（WASM）、`mcp/src/tools/views.rs`（`architecture` 新增 `tree_mode` / `include_type_only` / `cycle_report` 参数）及 `docs/protocol.md` Schema 同步更新。

- **验收标准**：
  - 1,000+ 节点矩阵序列化 JSON 体积相比内联样本时大幅下降（无内联 `sample_callsites`）；
  - `Direct` / `Indirect` 模式下 SCC 块内多跳传递可达格全部正确标为 `Mutual` / `IndirectReachable`。

---

### Batch 1D：前端 Graph Worker、导航收束、三视图闭环与终验收

#### Step 8：Graph Web Worker 迁移与 3 大核心工作台导航收束

- **涉及文件**：
  - `[新增]` `web/src/workers/graph.worker.ts`
  - [web/src/api/client.ts](../web/src/api/client.ts) & `web/src/api/types.ts` & `web/src/api/params.ts`
  - [web/src/state/navCategories.ts](../web/src/state/navCategories.ts) & `web/src/state/recipe.ts` & `web/src/state/recipeUrl.ts`
  - [web/src/components/TopBar.tsx](../web/src/components/TopBar.tsx) & `web/src/App.tsx`

- **核心规格**：
  1. **Graph Web Worker（`web/src/workers/graph.worker.ts`）**：
     - 参照现有 [elk.worker.ts](../web/src/layout/elk.worker.ts) 的 `LatestRequest` 竞态隔离模式，把 `VizEngine` 的加载与投影调用全部移出主线程；
     - `DataClient` 的 WASM 分支改为异步消息请求 Worker，主线程仅保留轻量状态与渲染。
  2. **顶栏导航收束（ADR-2）**：
     - 顶栏主入口收束为 **3 大核心工作台**：
       - `dependencies`：**依赖全景**（图 1：多粒度复合拓扑 ↔ DSM ↔ 局部 Butterfly/Path 下钻 + 跨边界通道快捷过滤 `HTTP/RPC`、`数据表`、`事件`）；
       - `domains`：**业务领域与治理**（图 2：角色分区边界图 / Treemap / Alluvial + 规则反射）；
       - `flow`：**业务流程与状态**（图 3：全生命周期泳道流与状态变更）；
     - **v1 统一 URL**：`recipeUrl.ts` 与 `navCategories.ts` 只解析三大工作台及其当前子形态；工作台、子形态、作用域、展开状态与过滤器均显式序列化，不保留历史 `#v=...` 映射。

- **验收标准**：
  - `web/` 导航与 URL 路由单测覆盖三大工作台、全部当前子形态及参数往返，未知历史值明确回退到默认工作台；
  - 静态 WASM 包加载仓库级 `graph.json` 时主线程长任务阻塞归零。

---

#### Step 9：ELK 布局修复与「拓扑 ↔ DSM ↔ 源码」三视图闭环

- **涉及文件**：
  - [web/package.json](../web/package.json)
  - [web/src/layout/archGraph.ts](../web/src/layout/archGraph.ts)、[web/src/layout/routes.ts](../web/src/layout/routes.ts)、[web/src/layout/elk.worker.ts](../web/src/layout/elk.worker.ts)
  - [web/src/components/ElkOrthogonalEdge.tsx](../web/src/components/ElkOrthogonalEdge.tsx) & [web/src/components/RightInspector.tsx](../web/src/components/RightInspector.tsx)
  - [web/src/views/ArchView.tsx](../web/src/views/ArchView.tsx)、[web/src/views/DsmView.tsx](../web/src/views/DsmView.tsx)、[web/src/views/dsmCanvas.ts](../web/src/views/dsmCanvas.ts)、[web/src/views/dsmDrill.ts](../web/src/views/dsmDrill.ts)

- **核心规格**：
  1. **ELK 布局升级与已知坑防护**：
     - 升级并验证新版 `elkjs`（若仍存在 `INCLUDE_CHILDREN` 下 `considerModelOrder` 缺陷，则以 Vitest 复合图回归门禁为准——绝不盲目开启引发 Worker 崩溃的配置）；
     - 在复合图上验证 `org.eclipse.elk.json.edgeCoords: 'ROOT'` + `shapeCoords: 'PARENT'` + 固定输入顺序/半交互位置回填，确保跨层正交边与节点边框贴合误差 $< 1\text{ px}$；
     - 活跃节点超过 `500` 时在 `ArchView.tsx` 显式提示并一键切换至 `DSM`；
     - 边视觉编码升级：实线（高置信源码/契约）vs 虚线（跨端运行期/启发式），同对容器多通道边折叠为单边 + 通道微徽章，MFAS 推荐拆环边高亮橙色虚线剪刀标记。
  2. **DSM Canvas 升级（`DsmView.tsx` + `dsmCanvas.ts`）**：
     - 工具栏新增：`排序模式（Lattix 分区 / 底座沉底 AEAP / ALAP）`、`视图模式（Direct / Indirect 传递闭包）`；
     - 单元格色彩语义升级：蓝色（列依赖行）、绿色（行依赖列）、黑色（互依 / Indirect 传递闭环）、红色 SCC 外框、橙色角标（MFAS 推荐拆环格）；
     - **三视图闭环联动**：
       - 单击单元格 → 请求 `/api/view/contributing` 在 `RightInspector` 展示 `Package → FilePair → file:line` 无损证据树（点击直达源码面板）；
       - 点击单元格「查看局部拓扑」/ 双击 → 在侧边微画布仅渲染涉及该单元格文件对的极简 ELK 路径/循环子图，实现 **DSM 矩阵 ↔ 局部 ELK 拓扑 ↔ 源码行号** 闭环。

- **验收标准**：
  - 编写 Vitest 几何断言测试：复合图展开/折叠下节点重叠面积 $= 0$、标签重叠面积 $= 0$、跨层正交边端点对齐误差 $< 1\text{ px}$、未受影响兄弟节点相对序保持率达标。

---

#### Step 10：全仓差分回归、自举验证与文档同步终验收

- **涉及文件**：
  - 六语言回归夹具与 `crates/karta-*/tests/`
  - [docs/design.md](../docs/design.md) & [docs/protocol.md](../docs/protocol.md)
  - `web/src/views/*.test.*`

- **核心规格**：
  - 为六语言新增高频断链基准夹具，核验 `EdgeScope` 与 `Provenance` 准确性；
  - 对本仓执行 `karta index .`、`karta verify`、`karta arch check` 与 `karta export --sync docs/design.md --check`，确保自举架构图与精度审计 100% 干净；
  - 更新 [docs/design.md](../docs/design.md)（Schema v3、`HierarchyModel`、`ManifestDep`、图 1 新能力）与 [docs/protocol.md](../docs/protocol.md)（MCP 工具入参/出参更新）。

---

## 5. Phase 1 终验收清单（Definition of Done）

全部 Step 完成后，必须一次性跑通以下所有检查（零跳过、零放宽）：

```powershell
# 1. Rust 工作区四项硬门禁
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features

# 2. 前端与 WASM 门禁
pnpm --dir web run typecheck
pnpm --dir web test
pnpm --dir web run build:wasm
pnpm --dir web run build

# 3. 本仓自举闭环验证
cargo run -p karta-cli -- index . --full
cargo run -p karta-cli -- verify
cargo run -p karta-cli -- arch check
cargo run -p karta-cli -- export --sync docs/design.md --check
```

量化业务验收标准：
1. **单仓 4 级准确还原**：本仓与多语言 Monorepo 测试集能按 `Cargo.toml`/`package.json`/`go.work` 准确展现 `Crate/Package → Directory → File` 依赖并带 `ManifestDep` 通道；
2. **零假阳性环**：`Test` 与 TS `import type` 不再污染默认依赖图与 SCC 环检测；
3. **100% 无损下钻**：图 1 聚合边与 DSM 任意非空单元格均可无损回溯到具体跨界文件对与 `file:line`；
4. **双层 SCC + MFAS 可用**：能区分 `ContainerTangle` 与 `TrueFileCycle`，并给出可消除环的极小拆环边集合；
5. **三视图闭环与性能预算**：WASM 运行在独立 `graph.worker.ts` 零主线程卡顿；500 节点内复合图 ELK 零重叠零偏移，超限平滑切至 DSM；
6. **v1 协议唯一**：3 大工作台只使用当前 URL 与 API 协议，不包含历史链接、旧 Schema 或旧响应适配层。
