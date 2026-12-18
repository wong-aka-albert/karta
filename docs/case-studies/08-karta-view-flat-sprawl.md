# 案例 08：`karta-view/src/view/` 内部平铺过胖与 `mod.rs` 往返连线

> 发现方式：在完成 `karta-core` 拆包（拆为 `karta-model` / `karta-index` / `karta-analysis` / `karta-view`）后，于 `karta viz` **物理分层架构（`ArchView`）** 展开 `crates/karta-view/src/view`，虽然整体为 **0 环**，但单目录下堆叠 40 节点、90 条边，呈典型蜘蛛网状。  
> 发现时间：2026-12-18

---

## 1. 现象与证据

1. **`karta-view/src/view/` 平铺过胖**：`karta-view/src/` 顶层只有 `export/` 与 `view/`，而 `view/` 内部直接平铺了 25 个 `.rs` 文件与 2 个子目录（`domain_engine/`、`data_model/`），展开后一次暴露 **40 节点 · 90 条边**，且 `view/mod.rs` 向下洒出二十余条 `mod` 声明线。
2. **`mod.rs` 既做门面又放公共原语**：
   - `domain_engine/mod.rs` 同时声明/导出 `anchors`、`engine`、`guardrail`、`incremental`、`leiden_cpm`、`lexical`、`mdl`、`metrics`、`ppr`、`roles`、`weights`，自身又定义了 `DomainBoundaryRole`、`DomainProvenanceTier`、`SparseMatrix`、`AffinityData` 等共享结构体，导致子模块反向 `use super::...` 回指 `mod.rs`，点选 `mod.rs` 时呈现成排的入边（青绿实线）与出边（橙色虚线）；
   - `export/mod.rs` 与 `d2.rs` / `likec4.rs` / `mermaid.rs` 同样存在 `mod.rs ↔ 子模块` 的互依赖。

![karta-view/src/view 平铺呈蜘蛛网截图](assets/karta-view-flat-sprawl.jpg)

---

## 2. 原因分析

1. 从原 `karta-core/src/projection/view/` 整体平移成独立 crate `karta-view` 后，只是把“大包”切了出来，尚未对其内部按**视图域（Subsystems）**做二级收拢；
2. 沿袭了把公共结构体/辅助函数直接写在 `mod.rs` 里的写法，使得“顶层门面/分派入口”与“底层公共类型库”混在同一个文件里。

---

## 3. 期望结果与拆分方案

### 3.1 将 `karta-view/src/view/` 拆为 5 个清晰子域（直接置于 `karta-view/src/` 下，与 `export/` 并列）
* **`arch/`（物理架构与拓扑度量）**：`arch.rs`、`cycles.rs`、`dsm.rs`、`treemap.rs`、`topology.rs`、`overlay.rs`、`file_graph.rs`、`graph_util.rs`
* **`governance/`（规则配置、反射校验与 CI 输出）**：`arch_spec.rs`、`arch_toml.rs`、`arch_baseline.rs`、`arch_sarif.rs`、`reflexion.rs`、`paths.rs`
* **`domain/`（业务域发现、领域模型与对齐）**：`domain_engine/`、`domain.rs`、`cluster.rs`、`alignment.rs`、`schema.rs`
* **`boundaries/`（跨边界三视图：契约、数据模型、事件）**：`contracts.rs`、`data_model.rs`、`data_model/`、`events.rs`
* **`flow/`（调用链、业务泳道与副作用）**：`business_flow.rs`、`outcome.rs`、`butterfly.rs`

拆完后 `karta-view/src/` 顶层收敛为 `arch/`、`governance/`、`domain/`、`boundaries/`、`flow/`、`export/` 6 个目录与 `lib.rs`（每个子目录仅 3–8 个文件）。

### 3.2 清理 `mod.rs` 公共类型混放
* 将 `domain_engine/mod.rs` 中的 `SparseMatrix`、`AffinityData`、`DomainBoundaryRole`、`DomainProvenanceTier` 等共享类型下沉到 `domain_engine/types.rs`（或 `model.rs`），`mod.rs` 只做 `mod` 声明与 `pub use`；
* 将 `export/mod.rs` 中的 `ExportDocument`、`ViewSnapshot` 等公共模型抽到 `export/model.rs`，消除 `export/mod.rs ↔ d2/likec4/mermaid` 互依赖。

---

## 4. 修复结果与回归验证

### 4.1 目录收敛与门面解环
* **`crates/karta-view/src/`** 已收拢为 `arch/`、`boundaries/`、`domain/`（含 `domain_engine/` 与 `shared/`）、`export/`、`flow/`、`governance/` 6 个子域目录及根门面 `lib.rs`；
* **`domain_engine/mod.rs`** 中的共享类型已下沉至 `domain_engine/types.rs`；
* **`export/mod.rs`** 中的公共模型与通用辅助已抽至 `export/model.rs` 与 `export/common.rs`。

### 4.2 工具链与架构图验证
* `cargo fmt --all -- --check`：通过；
* `cargo clippy --workspace --all-targets -- -D warnings`：通过（0 警告）；
* `cargo test --workspace`：全量通过；
* `cargo run -p karta-cli -- index .`：408 文件、8819 节点、30377 边；
* `cargo run -p karta-cli -- arch check --fail-on-unmapped`：`模块 18 · 文件 297 · 一致 59 · 违规 0 · 缺失 0 · 未归档 0`；
* `karta viz` `/api/view/arch` 实测（`hide_tests=true` 与 `hide_tests=false` 全部 **`in_cycle=0, feedback=0, mfas=0`**）：
  * `crates/karta-view/src`：**7 节点 · 15 边**（含测试 16 边），原 `view/` 40 节点 · 90 边彻底收敛；
  * `arch/`（7/8 节点 · 10/16 边）、`boundaries/`（4/5 节点 · 3/4 边）、`domain/`（7 节点 · 11 边）、`domain/domain_engine/`（13 节点 · 32/38 边）、`domain/shared/`（5 节点 · 6 边）、`export/`（6/7 节点 · 12/15 边）、`flow/`（4 节点 · 4 边）、`governance/`（5 节点 · 4 边）全部 **0 环 · 0 反馈边 · 0 MFAS 建议拆边**。

---

## 4. 修复与验收结果

- **状态**：已修复并验收通过（2026-12-18；提交 `e38dc6d`）

### 4.1 最终目录结构（顶层 6 个子域 + `lib.rs`）
* 删除 `crates/karta-view/src/view/`，`karta-view/src/` 顶层收敛为 **`arch/`、`governance/`、`domain/`、`boundaries/`、`flow/`、`export/` 六个目录与 `lib.rs`**；原 `view/tests.rs` 迁为 `arch/tests.rs`，`view/mod.rs` 里的 `schema_tests` 并入 `domain/schema.rs`。
* 各子域门面只做 `mod` 声明与 `pub use`，具体文件按职责落位：
  * **`arch/`**：`arch.rs`、`cycles.rs`、`dsm.rs`、`treemap.rs`、`topology.rs`、`overlay.rs`（8 个 `.rs` 含 `mod.rs`/`tests.rs`）；
  * **`governance/`**：`arch_toml.rs`、`arch_baseline.rs`、`arch_sarif.rs`、`reflexion.rs`（5 个 `.rs`）；
  * **`domain/`**：`domain_engine/`（含新增 `types.rs`）、`domain.rs`、`cluster.rs`、`alignment.rs`、`schema.rs`、`shared/`；
  * **`boundaries/`**：`contracts.rs`、`data_model.rs` + `data_model/tests.rs`、`events.rs`；
  * **`flow/`**：`business_flow.rs`、`outcome.rs`、`butterfly.rs`；
  * **`export/`**：在案例 07 拆分 `common.rs` 的基础上继续拆出 `model.rs`。
* **落地时的去环调整**：按纯功能分组初版落地后，顶层 `karta-view/src` 的 ArchView 出现 `arch ↔ domain`、`arch ↔ governance`、`domain ↔ governance` 三组目录级聚合环（7 节点 · 20 边，feedback 6 · mfas 3，均来自共享叶子原语被多个子域同时消费）。随后将真正共享、且不依赖任何视图实现的叶子原语下沉到 **`domain/shared/`**：`paths.rs`（路径作用域）、`graph_util.rs`（规范图/符号计数）、`file_graph.rs`（文件级依赖双 CSR）、`arch_spec.rs`（规则/反射纯数据模型与路径匹配），并将 `AuditSymbol` 从 `overlay.rs` 移入 `schema.rs`。依赖方向收敛为 `domain::shared` 为叶、`domain` / `arch` / `governance` / `boundaries` / `flow` 单向消费它，`export` 位于最上层。

### 4.2 `mod.rs` 公共类型混放清理
* **`domain_engine/mod.rs`**：`DomainBoundaryRole`、`DomainProvenanceTier`、`DomainSignalKind`、`DomainDockId`、`DomainEvidence`、`DomainFile`、`DomainGovernanceView`、`DomainEngineOptions`、`PprState` 等公开事实模型，以及 `SparseMatrix`、`AffinityData`、`AnchorGroup`、`CandidateAssignment` 等内部共享结构全部下沉到 `domain_engine/types.rs`；子模块改为直接 `use super::types::{...}`，`mod.rs` 只保留 `mod` 声明与 `pub use`。
* **`export/`**：公共稳定契约（`ExportFormat`、`ExportView`、`ExportRequest`、`ViewSnapshot`、`ExportDocument`、`ExportViewOptions`）与中间图模型（`Diagram*`、`NodeShape`、`DiagramMode` 等）抽到 `export/model.rs`；`export/common.rs` 只保留视图映射与 `IdMap`/标签清洗/文件头工具；`d2.rs`/`likec4.rs`/`mermaid.rs` 分别依赖 `super::model` 与 `super::common`，`export/mod.rs` 仅做模块声明、公共类型转出与格式分派。
* 下游导入同步更新，`karta_view::view::` 路径已全部清除；`lib.rs` 保持原根导出稳定（`export::*`、六个子域 `pub use`、`FilterOptions`、`group_of` 与 `karta_analysis::*`）。
* 迁到 `arch/tests.rs` 的视图测试改为 `use super::*` 并显式按子域导入（`domain::*` / `flow::*`、`FilterOptions`、`group_of`），不再 `use crate::*`；因此 `hide_tests=false` 时也不会再出现 `arch/tests.rs → lib.rs` 的测试反向边。`lib.rs → arch` 是根门面正常的 `pub mod arch;` 模块声明边，方向为门面到子域，并非子域反向依赖门面。

### 4.3 工具链与架构图验证
* `cargo fmt --all -- --check`：通过；
* `cargo clippy --workspace --all-targets -- -D warnings`：通过（0 警告）；
* `cargo test --workspace`：全量通过（含 `domain_eval`、`artifacts_self_bootstrap`、`view_self` 等集成测试）；
* `cargo check -p karta-view --no-default-features` 与 `cargo check -p karta-viz-web --target wasm32-unknown-unknown`：通过；
* `karta index .`：**408 文件 · 8819 节点 · 30377 边**；
* `karta arch check`：`模块 18 · 文件 297 · 一致 59 · 违规 0 · 缺失 0 · 未归档 0`；
* `karta verify --min-precision 0.99`：审计 **19873 条边**（extracted 11445 / imported 347 / qualified 1659 / unique_name 6422），位置精度 **100.0% (19873/19873)**、身份可解释 **100.0% (19873/19873)**；
* `karta export --sync docs/design.md --check`：通过（自举 Mermaid 已同步新的模块计数）；
* `karta viz` `/api/view/arch` 实测（`feedback` 为 `is_feedback_cycle` 边数，`mfas` 为 `mfas_break_recommended` 边数）：

| 作用域 | hide_tests=true | hide_tests=false |
| --- | --- | --- |
| `crates/karta-view/src`（顶层 6 子域 + lib.rs） | 7 节点 · 15 边 · 0 环 · feedback 0 · mfas 0 | 7 节点 · 16 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/arch` | 7 节点 · 10 边 · 0 环 · feedback 0 · mfas 0 | 8 节点 · 16 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/governance` | 5 节点 · 4 边 · 0 环 · feedback 0 · mfas 0 | 5 节点 · 4 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/domain` | 7 节点 · 11 边 · 0 环 · feedback 0 · mfas 0 | 7 节点 · 11 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/domain/shared` | 5 节点 · 6 边 · 0 环 · feedback 0 · mfas 0 | 5 节点 · 6 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/domain/domain_engine` | 13 节点 · 32 边 · 0 环 · feedback 0 · mfas 0 | 13 节点 · 38 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/boundaries` | 4 节点 · 3 边 · 0 环 · feedback 0 · mfas 0 | 5 节点 · 4 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/flow` | 4 节点 · 4 边 · 0 环 · feedback 0 · mfas 0 | 4 节点 · 4 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/export` | 6 节点 · 12 边 · 0 环 · feedback 0 · mfas 0 | 7 节点 · 15 边 · 0 环 · 0 · 0 |

所有子域在隐藏/显示测试下均 **0 环 · 0 feedback · 0 MFAS**；顶层 `karta-view/src` 的目录聚合图亦无环。
