# 案例 07：`karta-core` 与 `karta-artifacts` 顶层模块平铺过胖（无环但呈蜘蛛网）

> 发现方式：在案例 06 解环后，于 `karta viz` **物理分层架构（`ArchView`）** 展开 `karta-core/src` 与 `karta-artifacts/src`，虽已实现 **0 环**，但因 20+ 文件全平铺在顶层，展开后仍呈蜘蛛网状。  
> 发现时间：2026-12-17

---

## 1. 现象与截图

* **`karta-core/src`**：除 `view/`、`export/`、`extract/` 建有子目录外，其余 23 个生产文件全部平铺在 `src/` 一级目录下（展开共 29 节点、60+ 条连线，涵盖 `L0–L5` 六层），且 `lib.rs` 向下洒出大量 `mod` 声明虚线与跨层长线；
* **`karta-artifacts/src`**：除 `pipeline/` 子目录外，其余 22 个 `.rs` 文件全部平铺在 `src/` 一级目录下。

![karta-core 无环但平铺呈蜘蛛网截图](assets/core-flat-sprawl.jpg)

---

## 2. 原因分析

与案例 99（`web/src/{views,components}` 平铺过胖）同源：
1. 项目早期文件较少时，直接放在 `src/` 顶层最顺手；
2. 随着功能演进到 20+ 模块，没有及时按**子领域（Subsystems）** 建二级目录并用门面隔离，导致不同职责的文件混在同一级命名空间下，展开即暴露全部内部连线。

---

## 3. 期望结果与拆分子领域建议

### 3.1 `crates/karta-core/src/` 收拢为 4 个子系统目录
每个子系统只通过 `mod.rs` 向 `lib.rs` 与同级子系统暴露门面接口：
* **`model/`（基础内核）**：`graph.rs`、`error.rs`、`ordered.rs`、`filter.rs`、`io_util.rs`
* **`indexing/`（索引与持久化）**：`session.rs`、`index.rs`、`mount.rs`、`manifest.rs`、`store.rs`、`cochange.rs`、`pipeline.rs`、`extract/`、`link.rs`、`hierarchy.rs`
* **`analysis/`（分析与查询）**：`query.rs`、`audit.rs`、`icfg.rs`、`flow.rs`、`cfg.rs`、`effects.rs`、`route.rs`
* **`projection/`（投影与导出）**：`view/`、`export/`

### 3.2 `crates/karta-artifacts/src/` 收拢为 5 个子领域目录
* **`contracts/`（契约与路由）**：`routes.rs`、`route_trie.rs`、`clients.rs`、`openapi.rs`、`proto.rs`、`mcp.rs`、`prefix.rs`
* **`data/`（数据与缓存）**：`data.rs`、`sql.rs`、`orm.rs`、`cache.rs`、`embedded.rs`、`state_effects.rs`
* **`events/`（异步事件）**：`events.rs`
* **`manifests/`（清单与模块解析）**：`manifests.rs`、`module_resolver.rs`
* **`support/`（公共辅助原语）**：`builder.rs`、`mask.rs`、`methods.rs`、`text.rs`

*(最终按此方向直接落地为四个独立 Workspace crate：`karta-model` / `karta-index` / `karta-analysis` / `karta-view`，见 §4。)*

---

## 4. 修复结果与回归验证

- **状态**：已修复并验收通过（2026-12-18；提交 `50f6143`）

> 最终采用**物理拆包方案**（不再保留 `karta-core`）：把原 `karta-core` 拆为四个独立 Workspace crate，同时清掉 §4.3 记录的门面环与路径兜圈，并把 `karta-artifacts` 的子领域收敛保留下来。依赖方向由 Cargo 编译器硬约束为单向分层。

### 4.1 物理拆包结果（编译器级硬边界）
* **删除 `crates/karta-core/`**（无空壳）；新增四个独立 crate，依赖链严格单向：
  * **`karta-model`**：图模型 `graph`/`error`/`ordered`/`filter`/`io_util`，并下沉全层共享的纯数据契约——`language`（从 `extract` 抽出的 `Language`）、`pipeline`、`hierarchy`、`cochange`、`effects`。`Graph` 的 `hierarchy`/`cochange`/`flow_index` 字段类型与 `Graph` 同 crate，彻底消除跨 crate 类型循环；只依赖 `serde`/`serde_json`/`thiserror`。
  * **`karta-index`**：`extract`（含 `builder`）、`index`、`link`、`manifest`、`mount`、`route`、`session`、`store`；单向依赖 `karta-model` 并重导出其公共类型。`fs` 特性独占 `ignore`、文件发现、增量会话与落盘模块。
  * **`karta-analysis`**：`audit`/`cfg`/`flow`/`icfg`/`query`；单向依赖 `karta-index`（及 `karta-model`），不依赖任何视图或导出。
  * **`karta-view`**：`view/` 与 `export/`；单向依赖 `karta-analysis`/`karta-index`/`karta-model`。`toml`/`toml_edit` 只存在于 `karta-view` 的可选 `fs` 特性中；`--no-default-features` 下四个 crate 均纯内存、无磁盘 I/O，可直接进 WASM。
* **下游依赖同步**：`karta-treesitter → karta-model`；六个语言 provider（Rust/JS/Python/Go/Java/C++）只直接依赖 `karta-analysis`（内嵌复用其下层重导出）；`karta-artifacts → karta-index`；`karta-mcp`/`karta-viz-server`/`karta-viz-web`/`karta-cli` 直接依赖 `karta-view`。原 `karta-core/tests` 的集成测试整体迁到 `crates/karta-view/tests/`。
* **架构规则同步**：`karta.arch.toml` 扩为 **18 个领域**（新增 `model`/`index`/`analysis`/`view` 四层），共 **59 条一致授权**；显式禁止反向依赖：`model → *`、`index → analysis/view`、`analysis → view`，并更新各宿主/解析器域的允许依赖集合。CI 的 WASM/核心层隔离门禁改为检查 `karta-view --no-default-features` 依赖树。

### 4.2 子领域收敛与遗留环清理
* **`karta-artifacts/src/`** 保留 `contracts`、`data`、`events`、`manifests`、`pipeline`、`support` 六个子领域与根门面 `lib.rs`；`pipeline` 把共享原语抽到 `pipeline/common.rs`，`mod.rs` 只做分派；`data/` 内改为同域兄弟相对导入（`use super::...`），不再绕 `data/mod.rs`。
* **`karta-view/src/export/`**：把共享契约/中间图/清洗原语移到 `export/common.rs`，`export/mod.rs` 只负责声明子模块、转出公共 API 与格式分派；`d2`/`likec4`/`mermaid` 只依赖 `common`，消除门面双向环。
* **`karta-view/src/view/`**：
  * 共享视图契约抽到叶子模块 `schema.rs`（`ViewRecipe`/`ViewKind`/`DsmGranularity`/`EventBroker` 等），`paths.rs` 承载路径作用域原语，`graph_util.rs` 承载 `canonical_graph`/`symbol_counts`；
  * `file_graph.rs` 接管 `DependencyLink`、`dependency_links`、`dependency_scan`、`compare_evidence`，切断 `arch ↔ file_graph` 互引；`arch.rs` 单向消费它；
  * `arch_spec.rs` 下沉 `ArchSpec`/`ArchDomain` 规则模型、四态反射类型与 `reflexion_view`，`domain_engine/` 直接依赖 `arch_spec` 而不再依赖 `reflexion.rs`，切断 `reflexion ↔ domain_engine` 互引；`reflexion.rs` 只保留 `arch_init_draft`/`check_proposed_dependency` 等上层能力，单向消费 `domain_engine`；
  * 所有子模块改为直接消费叶子模块/`karta_model`/`karta_analysis`，不再经 `view/mod.rs` 领取共享符号；`mod.rs` 仅做模块声明、重导出与配方门面；
  * 同时修正 MFAS 计算口径：`is_pure_module_declaration` 的纯 `mod x;` 声明边只做画布显示，不再进入加权拓扑与 MFAS（与 `Topology` 的环判定保持一致），避免门面声明产生伪 MFAS。

### 4.3 工具链与架构图验证
* `cargo fmt --all -- --check`：通过；
* `cargo clippy --workspace --all-targets -- -D warnings`：通过（0 警告）；
* `cargo test --workspace`：全量通过（含迁移后的 12 个集成测试文件）；
* `cargo check -p karta-view --no-default-features` 与 `cargo check -p karta-viz-web`：通过；
* `karta index .`：**401 文件、8812 节点、30366 边**；
* `karta arch check`：`模块 18 · 文件 290 · 一致 59 · 违规 0 · 缺失 0 · 未归档 0`；
* `karta verify --min-precision 0.99`：审计 **19891 条边**，位置精度 **100.0% (19891/19891)**、身份可解释 **100.0% (19891/19891)**；
* `karta export --sync docs/design.md --check`：通过（自举 Mermaid 已体现四个新 crate 的 `view → analysis → index → model` 单向链）；
* `karta viz` `/api/view/arch` 实测（`feedback` 为 `is_feedback_cycle` 边数，`mfas` 为 `mfas_break_recommended` 边数）：

| 作用域 | hide_tests=true | hide_tests=false |
| --- | --- | --- |
| `crates/karta-model/src` | 11 节点 · 18 边 · 0 环 · feedback 0 · mfas 0 | 11 节点 · 18 边 · 0 环 · 0 · 0 |
| `crates/karta-index/src` | 10 节点 · 24 边 · 0 环 · feedback 0 · mfas 0 | 10 节点 · 24 边 · 0 环 · 0 · 0 |
| `crates/karta-analysis/src` | 6 节点 · 7 边 · 0 环 · feedback 0 · mfas 0 | 6 节点 · 7 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src` | 3 节点 · 3 边 · 0 环 · feedback 0 · mfas 0 | 3 节点 · 3 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/view`（原 feedback 28 / mfas 19） | 26 节点 · 68 边 · 0 环 · feedback 0 · mfas 0 | 28 节点 · 80 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/view/domain_engine` | 12 节点 · 31 边 · 0 环 · feedback 0 · mfas 0 | 12 节点 · 35 边 · 0 环 · 0 · 0 |
| `crates/karta-view/src/export`（原 feedback 6 / mfas 3） | 5 节点 · 7 边 · 0 环 · feedback 0 · mfas 0 | 6 节点 · 10 边 · 0 环 · 0 · 0 |
| `crates/karta-artifacts/src` | 7 节点 · 11 边 · 0 环 · feedback 0 · mfas 0 | 8 节点 · 15 边 · 0 环 · 0 · 0 |
| `crates/karta-artifacts/src/pipeline`（原 6 节点环） | 7 节点 · 11 边 · 0 环 · feedback 0 · mfas 0 | 8 节点 · 14 边 · 0 环 · 0 · 0 |
| `crates/karta-artifacts/src/data` | 7 节点 · 11 边 · 0 环 · feedback 0 · mfas 0 | 7 节点 · 11 边 · 0 环 · 0 · 0 |
