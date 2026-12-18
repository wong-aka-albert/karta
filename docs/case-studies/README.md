# karta 真实案例集

> 本目录沉淀使用 `karta` 自身能力（`karta viz` / 图谱查询 / 对比视图）发现的真实架构与工程问题。
> 每个案例都记录：**复现 commit、发现方式、对比截图、原因与证据、期望结果、修正建议**，以及已修复案例的**修复结果与回归验证**。修复前的截图保留作为问题现场，修复结果见各案例文末。

## 案例索引

| 编号 | 案例标题 | 发现方式 | 问题性质 | 复现 Commit | 修复状态 |
| --- | --- | --- | --- | --- | --- |
| 01 | [集成测试依赖链失衡（go/cpp → artifacts → rust/js/python）](01-integration-test-dependency-chain.md) | 对比开关 **「隐藏测试」** 前后的两张分层架构视图差异 | 结构对称性缺陷 / 隐式测试环风险 | `c3b807b` | 已修复（`8b42e6b`，见 §6） |
| 02 | [`karta-mcp` 不必要地直接依赖 `karta-artifacts`](02-mcp-artifacts-coupling.md) | 在 **「隐藏测试」** 视图中结合项目业务边界人工判断 | 职责越界 / 组装层依赖泄漏 | `c3b807b` | 已修复（`8b42e6b`，见 §6） |
| 03 | [`web/src` 五大目录循环依赖（分层倒挂与 `api ↔ state` 互绕）](03-web-src-layered-cycle.md) | 在 **「分层架构」** 中展开 `web / src`，直接看到目录红框 **「循环」** 与红色虚线跨目录边 | 前端分层倒挂 / 强连通分量（SCC） | `1782172` | 已修复（`4882897`，见 §6） |
| 04 | [底层模块内联单测反向调用门面引发测试回环（`karta-python` / `karta-artifacts`）](04-inline-test-reverse-cycle.md) | 关闭 **「隐藏测试」** 后展开 `karta-python` 与 `karta-artifacts/src` 对比发现 | 内联测试越位 / 跨模块测试放错位置 | `51c0c35` | 已修复（`ba68494`，见 §6） |
| 05 | [`karta-viz-server` 生产代码三角真环（`lib.rs ↔ api.rs ↔ server.rs`）](05-viz-server-production-cycle.md) | 开启 **「隐藏测试」** 后展开 `karta-viz-server` 直接看到三个生产文件全部标红 `循环` | 根门面持有核心结构体 + `impl` 拆子模块互引 | `51c0c35` | 已修复（`7c0adc7`，见 §6） |
| 06 | [`karta-core` 生产代码 6 模块循环依赖（`view/ ↔ icfg / hierarchy / store / cochange / manifest`）](06-karta-core-production-cycle.md) | 开关 **「隐藏测试」** 对比展开 `karta-core/src`，6 个生产节点持续标红 `循环` | 通用工具未下沉 / 底层模块反向依赖 `view/` | `51c0c35` | 已修复（`aabac9d`，见 §5） |
| 07 | [`karta-core` 与 `karta-artifacts` 顶层模块平铺过胖（无环但呈蜘蛛网）](07-rust-crates-flat-module-sprawl.md) | 解环后展开 `karta-core/src` 与 `karta-artifacts/src`，20+ 文件平铺暴露全部内部连线 | 缺少二级子领域收敛与门面隔离 | `aabac9d` | 已修复（`50f6143`，见 §4） |

## 修复进展

- **案例 01（已修复）**：跨 crate 联调测试统一收口到组装层 `karta-cli/tests/`，清理 `karta-go` / `karta-cpp` / `karta-artifacts` / `karta-mcp` 的越界 dev-dependencies，并把 CI 依赖隔离检查扩展到 `dev` 边。修复后隐藏/显示测试两张分层架构图均为 **14 节点 · 21 边 · 0 环**，层级与边集合完全一致（仅引用计数统计不同）。
- **案例 02（已修复）**：移除 `karta-mcp` 对 `karta-artifacts` 的直接依赖与薄转发模块，契约集成测试迁至 `karta-cli/tests/`；`karta-mcp` 的 normal/build/dev 依赖树只剩 `karta-core`（+ 外部 `serde`/`serde_json`）与单测用的 `tempfile`；`karta.arch.toml`、架构文档、自举 Mermaid 图与 CI 门禁已同步。
- 上述 01/02 的修复由提交 `8b42e6b` 落地；已通过 `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`、`karta arch check`、`karta verify --min-precision 0.99` 与设计文档围栏检查，GitHub Actions CI（run `49827460121`）已全绿。
- **案例 03（已修复，提交 `4882897`）**：把 `views/` 中的非视图共享模块（六个 `*Shared`、预算/交互纯函数与 UI 纯展示模块）下沉到新叶层 `web/src/shared/`，画布交互工具归位到 `hooks/` 与 `components/`，TOML 解析器迁入 `api/`、查询参数构造迁入 `state/`、视图快捷动作迁入 `views/`；新增共享语义叶 `shared/flowSemantics.ts` 与静态分层守卫 `architectureLayering.test.ts`。修复后 `web/src` 顶层目录依赖图 **0 环**，拓扑层逐层拉开为 `L2 views → L3 components → L4 hooks/layout → L5 shared → L6 state → L7 api`（`hooks` 为纯交互叶，被 `views`/`components` 引用），隐藏/显示测试与含仅类型依赖口径下全部 SCC 独立（`web/src` 子图 11 节点 · 13–18 边）；`pnpm typecheck` / `pnpm test`（83 文件 · 666 passed · 2 skipped）/ `pnpm build` 与 `karta arch check` 全绿。
- **案例 04（已修复，提交 `ba68494`）**：将 `karta-python` 的 `cfg.rs` 中反向调用 `PythonExtractor` 的测试迁至 crate 级 `tests.rs`；将 `karta-artifacts` 的 `route_trie.rs` 内联端到端测试迁至集成测试 `tests/route_trie_regression.rs`，并把 `pipeline/tests.rs` 中调用 `ContractExtractor` 的跨层测试收回根 `tests.rs`。修复后 `hide_tests=false`（含测试）下两个 crate 的 `src` 顶层投影均为 **0 环**，与隐藏测试口径一致；`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`、`karta arch check` 与 `karta verify --min-precision 0.99` 均通过。
- **案例 05（已修复，提交 `7c0adc7`）**：将 `Bridge`、`BridgeError`、`VizSnapshot`、`CachedArchSpec`、seqlock 热重载、源码安全读取与 `ApiResponse` 从 `lib.rs`/`api.rs` 下沉到新叶模块 `bridge.rs`；`lib.rs` 瘦身为只做 `mod` 声明与 `pub use` 的门面，`Bridge::serve`/`spawn` 移入 `server.rs`。修复后 `karta-viz-server/src` 在隐藏/显示测试及含仅类型依赖口径下均为 **0 环**（4 节点 · 5 边），依赖方向为 `lib.rs → server.rs / api.rs / bridge.rs`、`api.rs → bridge.rs`、`server.rs → bridge.rs`；`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`、`karta arch check` 与 `karta verify --min-precision 0.99` 均通过。
- **案例 06（已修复，提交 `aabac9d`）**：将 `now_ms` / `display_path` / `write_json_atomic` / `is_transient_io` 下沉到 `io_util.rs`，将 `group_of` / `label_of_group` 下沉到 `hierarchy.rs`，将 `FilterOptions` 抽到 `filter.rs`，并把执行流引擎从 `view/flow.rs` 下沉为顶层 `flow.rs`；`manifest` / `cochange` 直接依赖 `io_util`，`icfg` 单向依赖 `flow`，共变图文件往返端到端测试迁至 `tests/cochange_graph_roundtrip.rs`。修复后 `karta-core/src` 在隐藏/显示测试与仅类型依赖口径下均为 **26 节点 · 0 环**（`hide_tests=true` 108 边、`hide_tests=false` 109 边），拓扑拉成 `view → icfg → flow → hierarchy/filter`、`manifest/cochange/hierarchy → io_util` 的单向分层；`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`、`cargo clippy -p karta-core --no-default-features --lib -- -D warnings`、`karta arch check` 与 `karta verify --min-precision 0.99` 均通过。
- **案例 07（已修复，提交 `50f6143`）**：按最终方案删除 `karta-core` 空壳并物理拆为 `karta-model` / `karta-index` / `karta-analysis` / `karta-view` 四个独立 Workspace crate（编译器层单向依赖 `model → index → analysis → view`）；`karta.arch.toml` 同步为 18 个领域 / 59 条一致授权；同时将 `karta-artifacts/src` 收敛为 `contracts` / `data` / `events` / `manifests` / `pipeline` / `support` 6 个子目录，并清掉 `pipeline` / `export` / `view`（含 `arch ↔ file_graph`、`reflexion ↔ domain_engine`）门面环与 `data/` 路径兜圈、修正纯 `mod` 声明边的 MFAS 口径。验证：`karta index .` 401 文件 · 8812 节点 · 30366 边，`karta arch check` 模块 18 · 文件 290 · 一致 59 · 违规 0，`karta verify` 19891 边位置/身份均 100%，四个新 crate 及 `view`/`export`/`domain_engine`/`pipeline`/`data` 的 ArchView 在隐藏/显示测试下均 0 环 0 feedback 0 MFAS；`cargo fmt`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `karta export --sync docs/design.md --check` 全通过。

## 三类典型发现模式

1. **工具对比直接暴露问题（案例 01）**：开关某个投影条件（如 `隐藏测试`）后，期望两张视图的层级结构保持一致；一旦出现显著位移或非对称连边，就能直接锁定被隐藏的耦合来源。
2. **工具呈现事实 + 业务判断识别问题（案例 02）**：工具本身无法判定某条依赖在业务上是否「合理」，但它能把真实依赖关系与环簇（SCC）无遗漏地摊在眼前，让开发者结合分层职责迅速定位具体反向引用文件。
3. **目录级 SCC 直接标记结构环（案例 03）**：物理分层架构把目录级强连通分量直接标红为「循环」并用红色虚线边标出跨目录回边；沿 `views/*Shared` 的共享常量与 `api ↔ state` 的互引逐条溯源，就能把「看起来像共享、实际属于下层」的模块一次性归位。
