# 案例 06：`karta-core` 生产代码 6 模块循环依赖（`view/ ↔ icfg / hierarchy / store / cochange / manifest`）

> 发现方式：在 `karta viz` **物理分层架构（`ArchView`）** 中展开 `crates/karta-core/src`，对比开关 **「隐藏测试」** 后确认同一批 6 个生产节点持续标红 `循环`。  
> 复现版本：`51c0c35380290b30398e4dde10c2a96c62bc7cee`（`51c0c35`）  
> 发现时间：2026-12-17

---

## 1. 现象

无论是开启还是关闭「隐藏测试」，`crates/karta-core/src` 内部都有完全相同的 **6 个生产模块/文件** 位于 **L2** 并持续标红 **`循环`**：

* `crates/karta-core/src/view/`
* `crates/karta-core/src/cochange.rs`
* `crates/karta-core/src/hierarchy.rs`
* `crates/karta-core/src/icfg.rs`
* `crates/karta-core/src/manifest.rs`
* `crates/karta-core/src/store.rs`

这与案例 05（`karta-viz-server`）同属**纯生产代码强连通环（SCC）**，即使去掉全部测试代码也依然存在。

---

## 2. 原因与代码证据

这 6 个核心模块之所以形成闭环，是因为**通用数据结构/路径工具没有下沉**，且 **`view/` 投影层与底层基础设施（`hierarchy` / `icfg` / `store`）存在反向调用**：

1. **`view/` ↔ `hierarchy.rs`**：
   * `view/arch.rs`（[L12](file:///e:/Projects/rust/codegraph/crates/karta-core/src/view/arch.rs#L12)）向下引用 `crate::hierarchy::PhysicalUnit`；
   * `hierarchy.rs`（[L12](file:///e:/Projects/rust/codegraph/crates/karta-core/src/hierarchy.rs#L12)）却反向引用 `crate::view::group_of`。
2. **`view/` ↔ `icfg.rs`**：
   * `view/business_flow.rs`（[L10](file:///e:/Projects/rust/codegraph/crates/karta-core/src/view/business_flow.rs#L10)）与 `view/outcome.rs`（[L10](file:///e:/Projects/rust/codegraph/crates/karta-core/src/view/outcome.rs#L10)）引用 `crate::icfg`；
   * `icfg.rs`（[L20](file:///e:/Projects/rust/codegraph/crates/karta-core/src/icfg.rs#L20)、[L542-L551](file:///e:/Projects/rust/codegraph/crates/karta-core/src/icfg.rs#L542-L551)）却反向引用 `crate::view::{FlowOptions, entry_flow_view, FlowEdgeKind}`。
3. **`store.rs` ↔ `cochange.rs` & `store.rs → hierarchy.rs` & `manifest.rs → store.rs`**：
   * `store.rs`（[L32](file:///e:/Projects/rust/codegraph/crates/karta-core/src/store.rs#L32)、[L36](file:///e:/Projects/rust/codegraph/crates/karta-core/src/store.rs#L36)）分别引用 `cochange::CochangeSnapshot` 与 `hierarchy::PhysicalUnit`；
   * `cochange.rs`（[L26](file:///e:/Projects/rust/codegraph/crates/karta-core/src/cochange.rs#L26)、[L1117](file:///e:/Projects/rust/codegraph/crates/karta-core/src/cochange.rs#L1117)）反向引用 `store::display_path`、`store::GraphFile`；
   * `manifest.rs`（[L13](file:///e:/Projects/rust/codegraph/crates/karta-core/src/manifest.rs#L13)、[L252](file:///e:/Projects/rust/codegraph/crates/karta-core/src/manifest.rs#L252)）引用 `store::{display_path, now_ms, write_json_atomic}`；
   * `view/overlay.rs`（[L15](file:///e:/Projects/rust/codegraph/crates/karta-core/src/view/overlay.rs#L15)、[L54](file:///e:/Projects/rust/codegraph/crates/karta-core/src/view/overlay.rs#L54)）引用 `manifest` 与 `store::GraphFile`。

由此形成跨 6 个核心模块的大环：`view/ → store / manifest / hierarchy / icfg → cochange / hierarchy / view/`。

---

## 3. 期望结果

`karta-core/src` 应形成清晰的单向分层拓扑（0 环）：

```text
view/（投影与视图计算）
  ├──► icfg.rs / hierarchy.rs / cochange.rs / manifest.rs
  │         │
  └─────────┴──► store.rs（持久化与图文件模型）──► fs_utils / path_utils（原子写/时间/路径工具）
```

* 底层基础设施（`hierarchy`、`icfg`、`manifest`、`cochange`、`store`）**不得反向引用顶层 `view/`**；
* `store.rs` 中的纯工具函数与共享快照模型下沉，切断 `store ↔ cochange` 与 `manifest → store` 互锁。

---

## 4. 修正建议

1. **下沉通用路径/原子写工具**：将 `display_path`、`now_ms`、`write_json_atomic` 从 `store.rs` 抽到最底层的独立工具模块（如 `io_util.rs` 或 `path_util.rs`），切断 `cochange.rs / manifest.rs → store.rs` 反向边。
2. **切断 `hierarchy.rs → view` 反向边**：将 `group_of` 从 `view/` 下沉到 `hierarchy.rs`（分组本就是物理层级能力）或共享基础模块。
3. **切断 `icfg.rs → view` 反向边**：`icfg.rs` 只负责过程间控制流构建与底层类型定义，将用到的 `FlowOptions` / `FlowEdgeKind` / `entry_flow_view` 契约剥离，由 `view/business_flow.rs` 单向调用 `icfg.rs`。
4. **验证**：重构后跑通 `cargo test -p karta-core` 与 `karta index .`，确认 `karta-core/src` 在 `ArchView` 下 **0 环**。

---

## 5. 修复与验收状态

- **状态**：已修复并验收通过（2026-12-17；提交 `aabac9d`）
- **落地改动**：
  - 拆出底层模块 `crates/karta-core/src/io_util.rs`（原子写/路径/时间戳）、`filter.rs`、`flow.rs`（原 `view/flow.rs` 下沉），并新增 `tests/cochange_graph_roundtrip.rs`；
  - 切断 `hierarchy.rs → view/`、`icfg.rs → view/`、`cochange.rs / manifest.rs → store.rs` 全部反向依赖。
- **验收结果**：
  - `cargo clippy --workspace --all-targets -- -D warnings` 零警告通过；`cargo test -p karta-core` 全部通过（497 unittests + 全部集成测试）；
  - `karta index .` 重建索引后，实测 `crates/karta-core/src` 在 `hide_tests=true` 与 `hide_tests=false` 下均为 **`26 节点 · 0 环`**（`cycle_nodes = 0, cycle_edges = 0`），拓扑严格拉成 **L0 → L5** 单向分层（`L0 lib.rs/session/export/extract → L1 view/index/mount → L2 store/manifest/icfg/link/query/audit → L3 flow/cochange/cfg/effects/route → L4 io_util/hierarchy/filter/extract/ordered/pipeline → L5 graph/error`）。
