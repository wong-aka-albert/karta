# 代码清淤与结构重构任务拆解清单

> 基于 2026-12-18 代码现状盘点整理；本清单只列**已核实存在**的清理项与重构任务，作为后续执行与验收依据。

---

## 阶段一：代码清淤与拆包收尾（先清冗余，再动目录）

### T1. 移除 Rust 拆包残留的通配符“迁移桥”
* **现状位置**：
  * `crates/karta-analysis/src/lib.rs:14`：`pub use karta_index::*;`
  * `crates/karta-view/src/lib.rs:16`：`pub use karta_analysis::*;`
* **执行动作**：
  1. 去掉上述两条 `pub use ...::*;` 通配符重导出；
  2. 排查 `crates/karta-cli`、`crates/karta-mcp`、`crates/karta-viz-server`、`crates/karta-viz-web` 及集成测试中的 `use karta_view::...` / `use karta_analysis::...` 借道导入，改为直接从真实所属 crate（`karta_index` / `karta_analysis` / `karta_model`）导入；
  3. 同步检查 `crates/karta-view/src/lib.rs`、`crates/karta-analysis/src/lib.rs`、`crates/karta-index/src/lib.rs`、`crates/karta-model/src/lib.rs` 是否只需按需暴露公开 API。
* **验收**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全绿。

### T2. 同步设计文档与协议中的过期 `karta-core` 引用
* **现状位置**：
  * `docs/design.md`（架构总览、crate 依赖表、§6.2.2、§9.8/§9.9、测试路径等约 20 处）
  * `docs/protocol.md`（部分工具返回示例路径，如第 600–643 行、第 1134 行）
* **执行动作**：
  1. 将 `docs/design.md` 中的 `karta-core` 按实际四包结构（`karta-model` / `karta-index` / `karta-analysis` / `karta-view`）更新，补充各自边界与无 `fs` 约束；
  2. 更新 `docs/protocol.md` 中已不存在的 `crates/karta-core/...` 示例路径，并运行 `karta export --sync docs/design.md --check` 确认自举导出一致。
* **验收**：`rg -n "karta[-_]core" docs/design.md docs/protocol.md` 不再出现过期说明；`karta export --sync docs/design.md --check` 通过。

### T3. 收口旧 `DomainView` 兜底依赖与左侧大纲细节
* **现状位置**：
  * `web/src/App.tsx:760-769`：`recipe.view === "domain"` 仍保留 `<DomainView>`（仅用于无 `karta.arch.toml` 时物理 `ArchView` 目录选中后的兜底）；
  * `web/src/views/DomainGovernanceView.tsx:70`：跨视图导入 `import { domainRoleLabel } from "./DomainView"`；
  * `web/src/components/DomainOutline.tsx:185`：聚焦域行图标为 `active ? "↗" : "+"`。
* **执行动作**：
  1. 确认产品决策：**保留物理兜底**（仅把 `domainRoleLabel` 下沉到 `web/src/shared/`，切断 `DomainGovernanceView → DomainView` 跨视图依赖）或 **彻底下线 `DomainView.tsx`**（连带物理目录类型模型改走其他路径并移除 `App.tsx` 分支与旧单测）；
  2. 若需要与物理树交互一致，将 `DomainOutline.tsx:185` 聚焦行右侧按钮改为 `"−"`。
* **验收**：`pnpm --dir web typecheck`、`pnpm --dir web test`、`pnpm --dir web build` 全绿。

---

## 阶段二：执行 Case 09（React 工作台目录重构与前端分域治理）

> 详细背景与目标架构见 [docs/case-studies/09-web-workbench-architecture-plan.md](case-studies/09-web-workbench-architecture-plan.md)。

### T4. 清理 `web/src/components/` 与 `web/src/views/` 平铺过胖
* **执行动作**：
  1. 将单域专属面板从 `components/` 迁入对应 `views/` 子域（`DomainAuditQueue.tsx`、`DomainOutline.tsx` → `views/domains/`；`OutcomeMatrixPanel.tsx` → `views/flow/`）；
  2. 按业务特性将 `views/` 拆为 `arch/`、`dsm/`、`contracts/`、`data-model/`、`explore/`、`domains/`、`flow/` 二级目录，每个子目录只通过主 `*View.tsx` 暴露给 `App.tsx`，禁止 `views/<feature>` 之间横向互引；
  3. 清理 `components/` 内基础控件、工作台骨架与全局专题面板的分组，删除布局统一后已无引用的旧局部文件（如废弃 `*Toolbar.tsx`）。
* **验收**：`pnpm --dir web typecheck`、`pnpm --dir web test`、`pnpm --dir web build` 通过。

### T5. 细拆 `karta.arch.toml` 前端分域规则与静态守卫
* **现状位置**：
  * `karta.arch.toml:109-114`：`[domains.web]` 粗粒度覆盖 `web/src/**`；
  * `web/src/architectureLayering.test.ts`：前端分层单测。
* **执行动作**：
  1. 在 `karta.arch.toml` 中拆分 `[domains.web]`：将 `api/`、`state/`、`shared/`、`hooks/`、`components/`、`layout/`、`workers/` 划为前端公共底座（或按层细分），将 `views/<feature>/` 划为独立业务域并配置 `allowed_dependencies`（禁止视图域之间互引）；
  2. 同步更新 `web/src/architectureLayering.test.ts` 的路径与分层断言；
  3. 重新索引并在 `karta viz` 中检查 Alluvial 与物理分层视图的 `web/src` 收敛效果。
* **验收**：
  * `cargo run -p karta-cli -- index .`
  * `cargo run -p karta-cli -- arch check --fail-on-unmapped`（违规 0、未归档 0）
  * `pnpm --dir web test`、`pnpm --dir web build` 全绿，更新 [09-web-workbench-architecture-plan.md](case-studies/09-web-workbench-architecture-plan.md) 与 [docs/case-studies/README.md](case-studies/README.md) 状态。

### T6. 细拆 `[domains.web_base]` 前端公共底座（避免 75 文件大单域）
* **现状位置**：
  * `karta.arch.toml:137-150`：`[domains.web_base]` 将 `api/**`、`state/**`、`shared/**`、`hooks/**`、`components/**`、`layout/**`、`workers/**` 全部打包进同一域；
  * 实测体量：单域 **75 文件 · 20,172 LOC · 148 条内部边**（真实循环 0，但因体量过大且含内部 `boundary_violation` 告警边，在业务域视图中显得过于臃肿）。
* **执行动作**：
  1. 将 `[domains.web_base]` 按单向分层拆分为 4 个独立域（并配套 `allowed_dependencies`）：
     * `web_api`（`web/src/api/**`、`web/src/workers/**`，允许依赖 `viz_server`）
     * `web_state`（`web/src/state/**`、`web/src/shared/**`、`web/src/hooks/**`，允许依赖 `web_api`）
     * `web_layout`（`web/src/layout/**`，允许依赖 `web_api`、`web_state`）
     * `web_shell`（`web/src/components/**`，允许依赖 `web_api`、`web_state`、`web_layout`）
  2. 更新各视图域（`web_arch` / `web_dsm` / `web_contracts` / `web_data_model` / `web_explore` / `web_domains` / `web_flow`）与装配壳 `web` 的 `allowed_dependencies`（按实际静态引用精确授权，避免 `arch check` 报假 `Absent`）；
  3. 重新索引并检查 `karta arch check --fail-on-unmapped` 与业务域视图。
* **验收**：`karta arch check --fail-on-unmapped` 0 违规 / 0 缺失 / 0 未归档；业务域视图中底座呈现清晰单向分层。

---

## 阶段三：工作台视图体验与对齐优化

### T7. 支持「物理-逻辑 Alluvial」按 `scope` 逐级下钻
* **现状位置**：
  * `crates/karta-view/src/domain/alignment.rs:120`：左侧物理分组写死 `group_of(&file.file)`（永远只聚合到顶层包/一级目录，如 `web`）；
  * `web/src/views/domains/DomainAlignmentView.tsx`：无物理包下钻与面包屑状态。
* **问题**：当单个物理包内部包含多个精细业务域（例如 `web` 已拆出 12 个前端子域）时，左侧仍缩成单个 `web`（111 文件），算法只把连线最粗的 1 个域标蓝，把其余 11 个完全合规的子域全盘染红误报为“分裂/错位”。
* **执行动作**：
  1. **后端投影（`alignment.rs`）**：支持可选 `scope` 参数（缺省为全局顶层 `group_of`）；传入 `scope`（如 `"web"`、`"web/src"`）时，过滤出该作用域下的文件，左侧按 `scope` 下一级直接子目录/文件分组，右侧保留关联的逻辑域，并在当前 `scope` 内重算 NMI / Purity 与错放文件；
  2. **接口与 WASM 适配**：在 `karta-viz-server`、WASM（`karta-viz-web`）与 `web/src/api/` 透传 `scope`；
  3. **前端交互（`DomainAlignmentView.tsx`）**：点击左侧可下钻的物理目录进入下一级 `scope`，顶部增加面包屑（如 `全局 / web / src`）支持逐级返回。
* **验收**：
  * `cargo test -p karta-view -p karta-viz-server -p karta-viz-web` 通过；
  * `pnpm --dir web typecheck`、`pnpm --dir web test`、`pnpm --dir web build` 通过；
  * 在 `karta viz` 中点进 `web/src` 后，左侧子目录与右侧前端子域呈蓝带对齐，无全局假分裂红带。
