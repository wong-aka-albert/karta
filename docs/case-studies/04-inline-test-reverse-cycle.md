# 案例 04：底层模块内联单测反向调用门面引发测试回环（`karta-python` / `karta-artifacts`）

> 发现方式：在 `karta viz` **物理分层架构（`ArchView`）** 关闭「隐藏测试」并展开 `karta-python`，直接观察到 `lib.rs` 与 `cfg.rs` 同时标红为 `循环`。  
> 复现版本：`51c0c35380290b30398e4dde10c2a96c62bc7cee`（`51c0c35`）  
> 发现时间：2026-12-17

---

## 1. 现象与对比

在 **依赖全景 → 分层架构** 关闭「隐藏测试」并展开语言 crate 内部文件时，呈现两种截然不同的现象：

1. **`lib.rs ↔ tests.rs`（非循环）**：由于 Rust 要求父模块写 `#[cfg(test)] mod tests;`，测试文件又需 `use crate::...` 导入被测类型，`karta` 内核会自动识别并剔除纯 `mod` 声明产生的假环，不会标红 `循环`。
2. **`karta-python` 的 `lib.rs ↔ cfg.rs`（标红 `循环`）**：同样是展开后的内部文件，其它五门语言 crate（`rust` / `js` / `go` / `java` / `cpp`）的 `cfg.rs` 与 `lib.rs` 均保持单向依赖；**唯独 `karta-python`** 的 `lib.rs` 与 `cfg.rs` 双双被标红为 **`循环`**。

![karta-python 内部 lib.rs 与 cfg.rs 双向成环截图](assets/python-cfg-cycle.png)

---

## 2. 原因与代码证据

该环由“生产正向调用 + 内联 `#[cfg(test)]` 反向调用”共同构成：

1. **生产正向调用（`lib.rs → cfg.rs`）**：
   * `crates/karta-python/src/lib.rs`（[L72](file:///e:/Projects/rust/codegraph/crates/karta-python/src/lib.rs#L72)）在 `impl CfgExtractor for PythonExtractor` 中调用 `cfg::lower(file, targets)`。
2. **内联单测反向调用（`cfg.rs → lib.rs`）**：
   * `crates/karta-python/src/cfg.rs` 底部的 `#[cfg(test)] mod tests` 中，测试函数 `extracted_functions_are_lowerable_by_their_symbol_ranges`（[L1312-L1370](file:///e:/Projects/rust/codegraph/crates/karta-python/src/cfg.rs#L1312-L1370)）在第 [L1348](file:///e:/Projects/rust/codegraph/crates/karta-python/src/cfg.rs#L1348) 行直接调用了 `crate::PythonExtractor::new().extract(&file)`，先走门面跑了一遍完整 AST 符号抽取，再喂给 `cfg::lower`；
   * 对比全仓其他语言 crate 的 `cfg.rs`（如 `karta-cpp/src/cfg.rs`），均只通过 `use super::*;` 或直接构造 `FnCfgTarget` 进行纯单元测试，没有反向引用 `crate::*Extractor`。

当关闭「隐藏测试」时，`cfg.rs:1348` 的测试调用边与 `lib.rs:72` 的生产调用边合并，直接形成 `lib.rs ↔ cfg.rs` 的双向强连通环。

### 2.1 同类复发：`karta-artifacts`（14 节点在关闭「隐藏测试」时全红）

在 `crates/karta-artifacts/src` 中存在完全相同模式的测试回环：
* **开启「隐藏测试」**：`crates/karta-artifacts/src` **0 环**，生产依赖拓扑完全干净；
* **关闭「隐藏测试」**：`pipeline/`、`builder.rs`、`clients.rs`、`data.rs`、`embedded.rs`、`events.rs`、`lib.rs`、`mcp.rs`、`openapi.rs`、`orm.rs`、`prefix.rs`、`proto.rs`、`route_trie.rs`、`routes.rs` 共 **14 个节点全部标红 `循环`**；
* **代码证据**：底层提取/路由辅助模块在内联 `#[cfg(test)]` 中反向调用顶层门面提取器（如 `crates/karta-artifacts/src/route_trie.rs` [L484](file:///e:/Projects/rust/codegraph/crates/karta-artifacts/src/route_trie.rs#L484)、[L505](file:///e:/Projects/rust/codegraph/crates/karta-artifacts/src/route_trie.rs#L505) 在单测中直接调用 `crate::DataExtractor`），将底层工具与 `lib.rs` / `pipeline` 锁成测试环。

---

## 3. 分析与启示

1. **单元测试越位成跨模块集成测试**：`cfg.rs` 作为底层子模块，职责是将 `(SourceFile, &[FnCfgTarget])` 降级为 CFG，不应在自己的内联 `#[cfg(test)]` 里反向依赖上层门面 `PythonExtractor`。
2. **为什么勾选「隐藏测试」能掩盖它**：开启「隐藏测试」会过滤掉 `#[cfg(test)]` 作用域里的边，使 `lib.rs → cfg.rs` 看起来是单向的；但从文件内聚与测试分层规范来看，**跨模块协作测试本身就应该放在顶层测试模块（`tests.rs`）**，而不是塞在底层文件内部。

---

## 4. 期望结果

* 无论是否勾选「隐藏测试」，`karta-python` 内部的依赖拓扑都应与其他五门语言 crate 一致：
  * `lib.rs ──► cfg.rs` 保持严格单向，零 `循环` 红框；
  * `cfg.rs` 内联单测零反向引用 `crate::PythonExtractor`。

---

## 5. 修正建议

1. 将 `crates/karta-python/src/cfg.rs` 中的 `extracted_functions_are_lowerable_by_their_symbol_ranges` 迁移至 [crates/karta-python/src/tests.rs](file:///e:/Projects/rust/codegraph/crates/karta-python/src/tests.rs)（该文件专职测试 `PythonExtractor` 与各子模块的端到端协作，且通过 `crate::cfg::lower` 或 `PythonExtractor::lower_business_cfg` 单向向下调用）；
2. `cfg.rs` 的内联 `#[cfg(test)]` 只保留对 `lower` 的纯单元测试（直接构造 `FnCfgTarget` 输入），彻底消除反向依赖边；
3. 同步排查并迁移 `crates/karta-artifacts/src/`（如 `route_trie.rs:484,505` 等）内联单测中反向调用 `crate::DataExtractor` / `ContractExtractor` 的跨模块测试到 `tests.rs` 或顶层集成测试，使 `karta-artifacts/src` 在关闭「隐藏测试」时也保持 0 环。

---

## 6. 修复与验收状态

- **状态**：已修复并验收通过（2026-12-17；提交 `ba68494`）
- **落地改动**：
  - `crates/karta-python/src/cfg.rs` 与 `tests.rs`：将跨模块测试迁移至 `tests.rs`，消除 `cfg.rs` 内联单测对 `crate::PythonExtractor` 的反向调用；
  - `crates/karta-artifacts/src/route_trie.rs`、`pipeline/tests.rs`、`tests.rs` 与 `crates/karta-artifacts/tests/route_trie_regression.rs`：剥离内联单测对 `crate::DataExtractor` 等顶层门面的反向调用。
- **验收结果**：
  - `cargo clippy --workspace --all-targets -- -D warnings` 零警告通过；`cargo test --workspace` 全量通过；
  - `karta index .` 重建索引后，实测 `hide_tests=false`（含测试）下 `crates/karta-python/src` 与 `crates/karta-artifacts/src` 均已清零为 **`0 环`**（`cycle_nodes=0, cycle_edges=0`）。
