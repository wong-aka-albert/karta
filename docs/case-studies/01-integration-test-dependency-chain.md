# 案例 01：集成测试依赖链失衡（`go/cpp → artifacts → rust/js/python`）

- **复现 Commit**：`c3b807b74424d5bf9ac04cb85c78929a7374eec9`（`c3b807b`，`2026-12-15 18:46:51 +0800`，`feat(web): 支持独立 WASM 部署到 Cloudflare Workers`）
- **发现视图**：`依赖全景 · 分层架构`（`#v=architecture`），通过对比 **「隐藏测试」关 vs 开** 两张图直接发现
- **问题类型**：测试依赖拓扑失衡 / 隐式测试环风险
- **修复状态**：已修复（提交 `8b42e6b`；详见 §6）

---

## 1. 现象与对比截图

正常预期下，开关「隐藏测试」后，仓库的模块分层结构应该基本一致；尤其是六门语言 crate（`rust` / `cpp` / `go` / `java` / `js` / `python`）应当始终平级、彼此独立，并与 `karta-artifacts` 无关。

但实际对比发现两张图完全不同：

### 关闭「隐藏测试」（默认含测试，L0–L5 共 6 层）

`karta-go`、`karta-cpp`、`karta-java` 位于 **L1**，`karta-artifacts` 位于 **L2**，`karta-rust`、`karta-js`、`karta-python` 被压到了 **L3**。

![分层架构（含测试）：L0-L5 六层，karta-artifacts 被插在六门语言中间](assets/arch-with-tests.png)

### 开启「隐藏测试」（仅生产代码，L0–L3 共 4 层）

六门语言 crate 整整齐齐回到同一层 **L1**，彼此零连边，且完全不沾 `karta-artifacts`。

![分层架构（隐藏测试）：L0-L3 四层，六门语言完全平级](assets/arch-hide-tests.png)

---

## 2. 原因与图谱证据

直接查询 `.karta/graph.json` 中的跨 crate 边，确认**不是误报或解析错误**，而是集成测试的真实 `[dev-dependencies]` 与 `tests/*.rs` 调用形成了非对称依赖链：

```text
karta-go / karta-cpp  --(dev-dep)-->  karta-artifacts  --(dev-dep)-->  karta-rust / karta-js / karta-python
```

### 上游：`karta-go` / `karta-cpp` 测试依赖 `karta-artifacts`

| 来源 | 目标 | 关系 / 置信度 | 证据位置 |
| --- | --- | --- | --- |
| `karta-go` | `karta-artifacts` | `manifest_dep` (`EXTRACTED`) | `crates/karta-go/src/lib.rs:1` |
| `karta-go` | `karta-artifacts` | `imports` (`EXTRACTED`) | `crates/karta-go/tests/root_package.rs:12` |
| `karta-go` | `karta-artifacts` | `calls` (`INFERRED`) | `crates/karta-go/tests/root_package.rs:33`（调用 `build_index`） |
| `karta-cpp` | `karta-artifacts` | `manifest_dep` (`EXTRACTED`) | `crates/karta-cpp/src/lib.rs:1` |
| `karta-cpp` | `karta-artifacts` | `imports` (`EXTRACTED`) | `crates/karta-cpp/tests/compile_db.rs:15` |
| `karta-cpp` | `karta-artifacts` | `calls` (`INFERRED`) | `crates/karta-cpp/tests/compile_db.rs:37`（`build_index`）、`:172`（`build_index_cached`） |

### 下游：`karta-artifacts` 测试依赖 `karta-rust` / `karta-js` / `karta-python`

| 来源 | 目标 | 关系 / 置信度 | 证据位置 |
| --- | --- | --- | --- |
| `karta-artifacts` | `karta-rust` | `manifest_dep` (`EXTRACTED`) | `crates/karta-artifacts/src/lib.rs:1` |
| `karta-artifacts` | `karta-rust` | `calls` (`INFERRED`) | `crates/karta-artifacts/tests/data_e2e.rs:22`、`self_bootstrap.rs:33`（`RustExtractor::new`） |
| `karta-artifacts` | `karta-js` | `manifest_dep` (`EXTRACTED`) | `crates/karta-artifacts/src/lib.rs:1` |
| `karta-artifacts` | `karta-js` | `calls` (`INFERRED`) | `crates/karta-artifacts/tests/data_e2e.rs:23`、`self_bootstrap.rs:34`（`karta_js::extractors`） |
| `karta-artifacts` | `karta-python` | `manifest_dep` (`EXTRACTED`) | `crates/karta-artifacts/src/lib.rs:1` |
| `karta-artifacts` | `karta-python` | `calls` (`INFERRED`) | `crates/karta-artifacts/tests/data_e2e.rs:26`（`PythonExtractor::new`） |

### 为什么 `karta-java` 在 L1？

`karta-java` 既没有在 `tests/` 中调用 `karta-artifacts`，也没有被 `karta-artifacts` 的测试调用，仅被 `karta-cli` 直接依赖，因此留在 L1。

---

## 3. 分析与风险

1. **生产边界干净，但测试边界失衡**：生产代码里六门语言 crate 彼此零依赖，也都不依赖 `karta-artifacts`；真正破局的是 `[dev-dependencies]`。
2. **踩在「测试环」边缘**：只要未来 `karta-rust`、`karta-js` 或 `karta-python` 也照搬 `karta-go`/`karta-cpp` 的写法在 `tests/` 中调用 `karta_artifacts::build_index`，就会立刻形成 `language_crate ↔ karta-artifacts` 的循环依赖。
3. **工具默认口径可优化**：分层架构默认若不隐藏测试，会把测试夹具依赖混入生产分层，容易误导新读者。

---

## 4. 期望结果

无论是否勾选「隐藏测试」，都应满足：

- 六门语言 crate（`rust` / `cpp` / `go` / `java` / `js` / `python`）始终处于同一层级、彼此零依赖；
- `karta-artifacts` 与六门语言 crate 之间不存在任何正向或反向的测试依赖边；
- 跨 crate 联调的端到端测试统一位于顶层组装方（L0）之上。

---

## 5. 修正建议

1. **收拢跨 crate 端到端测试**：将 `crates/karta-go/tests/root_package.rs`、`crates/karta-cpp/tests/compile_db.rs`、`crates/karta-artifacts/tests/data_e2e.rs`、`crates/karta-artifacts/tests/self_bootstrap.rs` 统一移至顶层 **`karta-cli/tests/`**（或独立的 workspace 集成测试 crate），移除对应 crate `Cargo.toml` 中越界的 `[dev-dependencies]`。
2. **各语言 crate 只测自身**：语言 crate 的 `tests/` 仅允许依赖 `karta-core`、`karta-treesitter` 和自身。
3. **（可选）默认投影优化**：在分层架构视图中默认开启 `隐藏测试`（同时保留手动取消查看测试耦合的能力）。

---

## 6. 修复结果

- **状态**：已修复（提交 `8b42e6b`）
- **修复前现场**：隐藏测试为 L0–L3 四层；显示测试为 L0–L5 六层，`karta-artifacts` 被插到 L2，`karta-rust` / `karta-js` / `karta-python` 被压到 L3。上方两张截图与本节之前的分析保留为修复前证据。

### 6.1 落地改动

1. **跨 crate 集成测试统一迁至组装层 `crates/karta-cli/tests/`**：
   - `crates/karta-go/tests/root_package.rs` → `crates/karta-cli/tests/go_root_package.rs`
   - `crates/karta-cpp/tests/compile_db.rs` → `crates/karta-cli/tests/cpp_compile_db.rs`
   - `crates/karta-artifacts/tests/data_e2e.rs` → `crates/karta-cli/tests/artifacts_data_e2e.rs`（夹具自举断言改为索引组装层 `tests/` 目录，仍校验夹具中的 SQL/Diesel/Prisma 文本不会在自举扫描中造表）
   - `crates/karta-artifacts/tests/self_bootstrap.rs` → `crates/karta-cli/tests/artifacts_self_bootstrap.rs`
2. **清理越界 `[dev-dependencies]`**：
   - `karta-go`、`karta-cpp` 移除 `karta-artifacts`（保留解析器自身单测所需的 `tempfile`）；
   - `karta-artifacts` 移除 `karta-rust`、`karta-js`、`karta-python`（仅保留内部单测需要的 `tempfile`）；
   - `karta-mcp` 单测 `entry_flow_builds_full_icfg_when_cfg_registry_is_injected` 改用本地 `HandleCallsLoadCfg` 测试替身，移除 `karta-rust` dev 依赖；最终 `karta-mcp` 的 dev 边只剩 `tempfile`。
3. **固化依赖边界门禁**：`.github/workflows/ci.yml` 对六门语言 provider、`karta-artifacts`、`karta-mcp` 的依赖隔离检查改为 `-e normal,build,dev` 全边检查，dev 边不再豁免。
4. **同步文档/注释**：更新 `docs/design.md`、`crates/karta-core/tests/domain_eval.rs` 中指向旧测试路径的引用。

### 6.2 修复后验证

- `cargo tree -p karta-artifacts -e normal,build,dev --depth 1`：只向下依赖 `karta-core` 与外部解析/文件库，不再出现任何语言 crate 或宿主；六门语言与 `karta-go` / `karta-cpp` 的 dev 边仅剩 `tempfile`（`karta-rust` 另有外部 `serde_json`）；`karta-mcp` 的 dev 边仅 `tempfile`。
- `karta index .` 后实测 `GET /api/view/arch?reduce=1`：`hide_tests=1` 与 `hide_tests=0` 均为 **14 节点 · 21 边 · 0 环**，节点 `topo_layer` 与边集合逐项一致：

  | 拓扑层 | 隐藏测试 = 1 | 隐藏测试 = 0（显示测试） |
  | --- | --- | --- |
  | L0 | `karta-cli`、`karta-viz-web`、`web` | 同左 |
  | L1 | `karta-artifacts`、`karta-cpp`、`karta-go`、`karta-java`、`karta-js`、`karta-mcp`、`karta-python`、`karta-rust`、`karta-viz-server` | 同左 |
  | L2 | `karta-treesitter` | 同左 |
  | L3 | `karta-core` | 同左 |

- 唯一剩余差异是同一条边上的 `raw_ref_count` / `test_ref_count` 统计（显示测试时包含测试引用数量，例如 `karta-artifacts → karta-core` 的引用数从 311 变为 388），不再改变节点层级、边集合或布局；在浏览器中切换「隐藏测试」前后页面统计均为 `14 节点 · 21 边 · 0 环`。
- `cargo test --workspace`（含迁移后的全部测试与 doc-tests）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`、`karta arch check`（0 违规 / 0 未归档）、`karta verify --min-precision 0.99`（位置精度 / 身份可解释率 100%）、`karta export --sync docs/design.md --check` 全部通过。
- **未改动**：分层架构的 UI 默认值保持不变；上方 `assets/` 截图保留为修复前对比现场。
