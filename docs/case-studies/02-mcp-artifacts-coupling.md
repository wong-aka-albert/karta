# 案例 02：`karta-mcp` 不必要地直接依赖 `karta-artifacts`

- **复现 Commit**：`c3b807b74424d5bf9ac04cb85c78929a7374eec9`（`c3b807b`，`2026-12-15 18:46:51 +0800`，`feat(web): 支持独立 WASM 部署到 Cloudflare Workers`）
- **发现视图**：`依赖全景 · 分层架构`（`#v=architecture`），开启 **「隐藏测试」** 后直接观察到 `karta-mcp → karta-artifacts` 依赖边，并结合项目业务边界判断其合理性
- **问题类型**：职责越界 / 组装层依赖泄漏
- **修复状态**：已修复（提交 `8b42e6b`；详见 §6）

---

## 1. 现象与截图

开启「隐藏测试」后，生产代码的依赖拓扑非常干净，唯独有一条很显眼的线：**`karta-mcp` 直接指向了 `karta-artifacts`**（而六门语言解析器同样只服务于索引阶段，却没有被 `karta-mcp` 依赖）。

![分层架构（隐藏测试）：karta-mcp 直接依赖 karta-artifacts](assets/arch-hide-tests.png)

> **这个问题的特殊之处**：`karta` 工具本身并不会标红这条边——因为它没有形成环，也没有违反静态语法约束。它是**工具把真实生产依赖无噪声地呈现出来后，开发者结合「`karta-mcp` 只负责协议与查询，不应该关心索引解析器」这一业务理解发现的**。

---

## 2. 原因与图谱证据

直接查询 `.karta/graph.json`，`karta-mcp → karta-artifacts` 仅有 3 条边，全部来自同一个 21 行的薄转发文件 `crates/karta-mcp/src/artifacts.rs`：

| 关系 / 置信度 | 证据位置 |
| --- | --- |
| `manifest_dep` (`EXTRACTED`) | `crates/karta-mcp/src/lib.rs:1` |
| `imports` (`EXTRACTED`) | `crates/karta-mcp/src/artifacts.rs:16`（`pub use karta_artifacts::{ContractExtractor, DataExtractor};`） |
| `calls` (`INFERRED`) | `crates/karta-mcp/src/artifacts.rs:20`（`pub fn registry() -> ArtifactRegistry { karta_artifacts::registry() }`） |

该文件顶部注释说明了当时的设计动机：

> `karta-mcp` 本身不构建索引（`GraphService` 只加载图文件），但宿主在 `--auto-index` / 嵌入式场景下重建索引时必须走同一份注册，否则增量缓存里的 `extractor` 口径会分叉（清单里是 `artifact:contracts,artifact:data`）。

---

## 3. 分析

1. **职责不对称**：
   - `karta-mcp` 的核心职责是 **MCP JSON-RPC 协议适配 + 只读图查询服务**；
   - 它并不依赖六门语言解析 crate（`karta-rust` / `karta-js` / `karta-python` / `karta-go` / `karta-java` / `karta-cpp`），因为这些都由最外层的组装层 `karta-cli` 统一装配；
   - 但却仅仅为了转发一个 21 行的 `registry()`，把整个 **`karta-artifacts`（含 `sqlparser` 0.58.0 传递依赖）** 拖进了 `karta-mcp` 的依赖树。
2. **依赖倒置更自然**：
   - `karta-core` 已经定义了宿主无关的 `ArtifactRegistry` 抽象；
   - `karta-mcp` 完全只需要接收外部注入的 `ArtifactRegistry`，没必要知道它的具体实现是谁。

---

## 4. 期望结果

- 默认构建下，**`karta-mcp` 只向下依赖 `karta-core`**，依赖树中不再出现 `karta-artifacts` 与 `sqlparser`；
- `karta-cli` 作为组装层，同时依赖 `karta-mcp`、`karta-artifacts` 与六门语言 crate，把语言注册表和制品注册表统一注入进去，语言与制品的装配口径完全对称。

---

## 5. 修正建议

1. **主方案（推荐）**：移除 `crates/karta-mcp/Cargo.toml` 对 `karta-artifacts` 的默认依赖与 `crates/karta-mcp/src/artifacts.rs` 薄转发；需要 `ArtifactRegistry` 的入口改为由 `karta-cli`（或宿主）注入。
2. **兼容方案（如确需开箱即用的嵌入式库形态）**：将 `karta-artifacts` 改为 `karta-mcp` 的**可选 Cargo feature**（默认关闭），仅在嵌入式宿主显式开启时引入，确保默认依赖树与 `karta-core` 保持极简边界。

---

## 6. 修复结果

- **状态**：已修复（提交 `8b42e6b`）
- **修复前现场**：开启「隐藏测试」后 `karta-mcp → karta-artifacts` 有 3 条边（1 条 `manifest_dep` + 1 条 `imports` + 1 条 `calls`），全部来自 21 行的薄转发文件 `crates/karta-mcp/src/artifacts.rs`；`cargo tree -p karta-mcp -e normal` 中可见 `karta-artifacts`、`sqlparser`、`oxc_resolver` 等传递依赖。上方截图保留为修复前证据。

### 6.1 落地改动

1. **移除依赖与薄转发**：
   - 从 `crates/karta-mcp/Cargo.toml` 删除 `karta-artifacts` 正常依赖，`Cargo.lock` 同步收敛；
   - 删除 `crates/karta-mcp/src/artifacts.rs`，并从 `crates/karta-mcp/src/lib.rs` 移除 `pub mod artifacts`；
   - `karta-cli` 的索引与实时同步链路本来就直接调用 `karta_artifacts::registry()`，继续由组装层统一装配，`karta-mcp` 只消费装配后的图，无需转发一份注册表。
2. **集成测试归位**：
   - `crates/karta-mcp/tests/contracts_registration.rs` 迁至组装层 `crates/karta-cli/tests/mcp_contracts_registration.rs`，3 个测试全部保留，改为直接使用 `karta_artifacts::registry()` / `ContractExtractor` 验证“注册表 → 建图 → `GraphService` 可见性 → MCP 工具契约”。
3. **清理单测残留的跨 crate dev 边**：
   - `karta-mcp` 单测 `entry_flow_builds_full_icfg_when_cfg_registry_is_injected` 不再使用真实的 `karta-rust` 解析器，改为本地 `HandleCallsLoadCfg` 测试替身（返回最小 `BusinessCfg`），验证注入 CFG 降级器后仍走完整 ICFG；
   - 删除 `karta-mcp` 对 `karta-rust` 的 dev-dependency，只剩外部工具 `tempfile`。
4. **同步架构口径与门禁**：
   - `karta.arch.toml`：`domains.mcp.allowed_dependencies` 由 `["core", "artifacts"]` 改为 `["core"]`；
   - `AGENTS.md`、`docs/design.md`、`crates/karta-artifacts/src/lib.rs`、`crates/karta-cli/src/main.rs` 注释更新为“`karta-cli` 是唯一组装层，`karta-mcp` 不依赖 `karta-artifacts`、只消费装配后的图”；`docs/design.md` 的自举 Mermaid 图由 `karta export --sync` 重新生成；
   - `crates/karta-core/src/view/arch_toml.rs` 的 `bootstrap_v2_spec_preserves_all_allowances` 授权计数断言由 `29` 改为 `28`，并新增 `mcp → artifacts` 必须不再被允许的回归断言；
   - `.github/workflows/ci.yml` 新增「依赖隔离（MCP 侧）」：`cargo tree -p karta-mcp -e normal,build,dev` 不得出现 `karta-artifacts`、`sqlparser`、`oxc_resolver`、`tree-sitter` 或其它语言/宿主 crate。

### 6.2 修复后验证

- `cargo tree -p karta-mcp -e normal,build,dev --depth 1`：运行依赖仅 `karta-core` + `serde` / `serde_json`，dev 仅 `tempfile`；依赖树不再出现 `karta-artifacts`、`sqlparser`、`oxc_resolver`、`tree-sitter`。
- 隐藏测试的分层架构实测：`karta-mcp` 只保留两条边——入边 `karta-cli → karta-mcp`、出边 `karta-mcp → karta-core`；`karta-mcp → karta-artifacts` 已消失，全局为 **14 节点 · 21 边 · 0 环**。`karta-artifacts` 现在只与 `karta-cli`（装配方）和 `karta-core` 相连。
- `cargo test --workspace`（含 `karta-core` 全部单测、迁移后的 MCP 契约测试与各 crate 集成测试 / doc-tests）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`、`karta arch check`（0 违规 / 0 未归档）、`karta export --sync docs/design.md --check` 均通过；`5173` 已加载新索引图并验证。
