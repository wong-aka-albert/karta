# karta 真实案例集

> 本目录沉淀使用 `karta` 自身能力（`karta viz` / 图谱查询 / 对比视图）发现的真实架构与工程问题。
> 每个案例都记录：**复现 commit、发现方式、对比截图、原因与证据、期望结果、修正建议**，以及已修复案例的**修复结果与回归验证**。修复前的截图保留作为问题现场，修复结果见各案例文末。

## 案例索引

| 编号 | 案例标题 | 发现方式 | 问题性质 | 复现 Commit | 修复状态 |
| --- | --- | --- | --- | --- | --- |
| 01 | [集成测试依赖链失衡（go/cpp → artifacts → rust/js/python）](01-integration-test-dependency-chain.md) | 对比开关 **「隐藏测试」** 前后的两张分层架构视图差异 | 结构对称性缺陷 / 隐式测试环风险 | `c3b807b` | 已修复（`8b42e6b`，见 §6） |
| 02 | [`karta-mcp` 不必要地直接依赖 `karta-artifacts`](02-mcp-artifacts-coupling.md) | 在 **「隐藏测试」** 视图中结合项目业务边界人工判断 | 职责越界 / 组装层依赖泄漏 | `c3b807b` | 已修复（`8b42e6b`，见 §6） |

## 修复进展

- **案例 01（已修复）**：跨 crate 联调测试统一收口到组装层 `karta-cli/tests/`，清理 `karta-go` / `karta-cpp` / `karta-artifacts` / `karta-mcp` 的越界 dev-dependencies，并把 CI 依赖隔离检查扩展到 `dev` 边。修复后隐藏/显示测试两张分层架构图均为 **14 节点 · 21 边 · 0 环**，层级与边集合完全一致（仅引用计数统计不同）。
- **案例 02（已修复）**：移除 `karta-mcp` 对 `karta-artifacts` 的直接依赖与薄转发模块，契约集成测试迁至 `karta-cli/tests/`；`karta-mcp` 的 normal/build/dev 依赖树只剩 `karta-core`（+ 外部 `serde`/`serde_json`）与单测用的 `tempfile`；`karta.arch.toml`、架构文档、自举 Mermaid 图与 CI 门禁已同步。
- 上述 01/02 的修复由提交 `8b42e6b` 落地；已通过 `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`、`karta arch check`、`karta verify --min-precision 0.99` 与设计文档围栏检查，GitHub Actions CI（run `49827460121`）已全绿。

## 两类典型发现模式

1. **工具对比直接暴露问题（案例 01）**：开关某个投影条件（如 `隐藏测试`）后，期望两张视图的层级结构保持一致；一旦出现显著位移或非对称连边，就能直接锁定被隐藏的耦合来源。
2. **工具呈现事实 + 业务判断识别问题（案例 02）**：工具本身无法判定某条依赖在业务上是否「合理」，但它能把真实依赖关系与环簇（SCC）无遗漏地摊在眼前，让开发者结合分层职责迅速定位具体反向引用文件。
