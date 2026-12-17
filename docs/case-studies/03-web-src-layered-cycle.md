# 案例 03：`web/src` 五大目录循环依赖（分层倒挂与 `api ↔ state` 互绕）

> 发现方式：在 `karta viz` **物理分层架构（`ArchView`）** 中展开 `全局 / web / src`，直接通过红框 `循环` 标记与红色虚线边发现。  
> 复现版本：`1782172908421d60e05a6d19f20dee9663915cef`（含工作区未提交前端改造）  
> 发现时间：2026-12-16
>
> **修复状态**：已修复（提交 `4882897`；详见 §6）

---

## 1. 现象与截图

在 `karta viz` 中进入 **依赖全景 → 分层架构**，展开 `web` → `web/src`，可以看到 `src` 内部的 **`views`、`api`、`layout`、`components`、`state`** 五个核心目录全部被标红为 **`循环`**（见图），彼此之间布满红色虚线跨目录循环边（如 `views → components`、`views → layout`、`views → state`、`api → state` 等），只有 `main.tsx`、`App.tsx`、`mcp`、`workers`、`hooks` 处于环外。

![web/src 五大目录循环依赖截图](assets/web-src-cycle.jpg)

---

## 2. 原因与代码证据

正常的前端分层方向应为 **单向 DAG**：

`views（页面视图） → components（公共组件）/ layout（布局算法） → state（状态与纯工具） → api（接口与数据契约）`

`karta` 的物理目录依赖分析之所以把这 5 个目录判定为同一个强连通分量（SCC），是因为代码中存在**两处典型的结构倒挂**：

### 2.1 下层目录反向依赖 `views/`（`components / layout / state → views`）

大量与 React 视图渲染无关的**公共常量、纯格式化函数、筛选口径、画布交互 Hook** 被直接放在了 `web/src/views/` 目录下，导致下层目录被迫反向 `import "../views/..."`：

* **`components/` 反向依赖 `views/`**：
  * `LeftSidebar.tsx`（[L62-L89](file:///e:/Projects/rust/codegraph/web/src/components/LeftSidebar.tsx#L62-L89)）引用 `../views/contractsShared`、`../views/eventsShared`、`../views/dataModelShared`、`../views/reflexionShared`、`../views/dsmDrill`、`../views/treemapControls`；
  * `DomainAuditQueue.tsx`（[L50](file:///e:/Projects/rust/codegraph/web/src/components/DomainAuditQueue.tsx#L50)）与 `DomainOutline.tsx`（[L22](file:///e:/Projects/rust/codegraph/web/src/components/DomainOutline.tsx#L22)）引用 `../views/domainGovernanceShared`；
  * `OutcomeMatrixPanel.tsx`（[L26](file:///e:/Projects/rust/codegraph/web/src/components/OutcomeMatrixPanel.tsx#L26)）引用 `../views/flowShared`；
  * `RightInspector.tsx`（[L3](file:///e:/Projects/rust/codegraph/web/src/components/RightInspector.tsx#L3)）引用 `../views/contractsShared`（`httpStatusClass`）；
  * `GraphStage.tsx`（[L16-L17](file:///e:/Projects/rust/codegraph/web/src/components/GraphStage.tsx#L16-L17)）引用 `../views/dataModelFit`（`LayoutFitController`）与 `../views/canvasViewport`（`useSpacePan`、`SPACE_PAN_CLASS`）。
* **`layout/` 反向依赖 `views/`**：
  * `contractsGraph.ts`（[L21](file:///e:/Projects/rust/codegraph/web/src/layout/contractsGraph.ts#L21)）引用 `../views/contractsShared`；
  * `dataModelGraph.ts`（[L27](file:///e:/Projects/rust/codegraph/web/src/layout/dataModelGraph.ts#L27)）引用 `../views/dataModelShared`；
  * `eventsLayout.ts`（[L20](file:///e:/Projects/rust/codegraph/web/src/layout/eventsLayout.ts#L20)）引用 `../views/eventsShared`；
  * `reflexionLayout.ts`（[L22](file:///e:/Projects/rust/codegraph/web/src/layout/reflexionLayout.ts#L22)）引用 `../views/reflexionShared`。
* **`state/` 反向依赖 `views/`**：
  * `viewShortcuts.ts`（[L15](file:///e:/Projects/rust/codegraph/web/src/state/viewShortcuts.ts#L15)）引用 `../views/flowShared`。

由此直接形成 **`views → components / layout / state → views`** 的大循环。

### 2.2 `api/` 与 `state/` 双向互绕（`api ↔ state`）

* **`api → state`**：
  * `api/client.ts`（[L65](file:///e:/Projects/rust/codegraph/web/src/api/client.ts#L65)）引用 `../state/archSpec`；
  * `api/params.ts`（[L14](file:///e:/Projects/rust/codegraph/web/src/api/params.ts#L14)）引用 `../state/recipe`；
  * `api/types.ts`（[L1](file:///e:/Projects/rust/codegraph/web/src/api/types.ts#L1)）引用 `../state/archSpec`。
* **`state → api`**：
  * `state/recipe.ts`（[L12](file:///e:/Projects/rust/codegraph/web/src/state/recipe.ts#L12)）、`state/recipeUrl.ts`（[L8](file:///e:/Projects/rust/codegraph/web/src/state/recipeUrl.ts#L8)）、`state/navCategories.ts`（[L19](file:///e:/Projects/rust/codegraph/web/src/state/navCategories.ts#L19)）、`state/exportParams.ts`（[L13](file:///e:/Projects/rust/codegraph/web/src/state/exportParams.ts#L13)）、`state/viewShortcuts.ts`（[L13](file:///e:/Projects/rust/codegraph/web/src/state/viewShortcuts.ts#L13)）反向引用 `../api/types`。

由此形成 **`api ↔ state`** 互锁，把 `api` 也拖入整个大环。

---

## 3. 期望结果

解环后，`web/src` 内应呈现出清晰的**无环（0 环）单向分层拓扑**：

```text
main.tsx ─► App.tsx ─► views/ ─► components/ ─┬─► state/ ─► api/
                                 └─► layout/  ─┘
```

* 任何下层目录（`components/`、`layout/`、`state/`、`api/`）均**不得反向导入 `views/`**；
* `api/` 与 `state/` 之间只保留单向依赖，彻底消除双向互引。

---

## 4. 修正建议

只需按职责做目录归位与类型下沉，无需改动业务逻辑：

1. **下沉 `views/` 中的非视图共享模块**：
   * 将 `*Shared.ts`（`contractsShared`、`dataModelShared`、`domainGovernanceShared`、`eventsShared`、`flowShared`、`reflexionShared`）、`dsmDrill.ts`、`treemapControls.ts` 移入 `web/src/shared/`（或 `state/`）；
   * 将通用画布交互工具 `canvasViewport.ts`（`useSpacePan`）与 `dataModelFit.tsx`（`LayoutFitController`）移入 `web/src/components/` 或 `web/src/hooks/`。
2. **打断 `api ↔ state` 互绕**：
   * 让 `api/types.ts` 成为零上游依赖的纯数据契约叶子（把被 `api/types.ts` 引用的 `ArchPatchPlan` 等纯类型从 `state/archSpec.ts` 移入 `api/types.ts`）；
   * 将构造查询参数的 `api/params.ts` 移入 `state/`（或只让 `state → api/types`、`api/client → api/types`）。
3. **验证方式**：
   * 调整完成后重新 `karta index .`，在 `karta viz` 中再次展开 `web / src`，确认这 5 个目录的红框 **`循环` 全部消失**，分层层级 `L0 → Ln` 自然拉开。

---

## 5. 修复与验收状态

- **状态**：已修复并验收通过（2026-12-16；提交 `4882897`）
- **落地改动**：
  - 将共享纯模块与画布交互工具从 `views/` 下沉至 `web/src/shared/`、`web/src/components/`、`web/src/hooks/`，消除 `components / layout / state → views` 全部反向依赖；
  - 将 `params.ts` 移入 `state/`、纯类型收口至 `api/types.ts`，消除 `api → state` 反向边；
  - 新增架构守护单测 `web/src/architectureLayering.test.ts` 防止后续回归。
- **验收结果**：
  - `pnpm --dir web build`（含 `tsc --noEmit`）通过；`pnpm --dir web test` **83 / 83 文件，666 / 668 通过（2 skipped）**；
  - 重新 `karta index .` 后，在 `http://127.0.0.1:5173` 下钻 `全局 / web / src` 实测：**`10 节点 · 11 边 · 0 环`**，呈现严格单向分层 `main.tsx (L0) → App.tsx (L1) → views (L2) → api/layout/components (L3) → shared/hooks (L4) → state (L5)`，浏览器控制台 0 报错。

![修复后 web/src 严格单向分层（0 环）](assets/web-src-fixed.png)

---

## 6. 修复结果

- **状态**：已修复（提交 `4882897`）
- **修复前现场**：`web/src` 顶层目录依赖图中 `api / components / hooks / layout / state / views` 六个目录同属一个强连通分量（SCC），红框「循环」与红色虚线跨目录边遍布 `views ↔ components/layout/state` 与 `api ↔ state`；上方截图与 §2 分析保留为修复前证据。
- **修复原则**：不改业务逻辑，只做模块归位与公共口径下沉；任何下层目录不再反向导入 `views/`，`api` 成为零内部上游的契约叶子，`state` 只依赖 `api`。

### 6.1 落地改动

1. **下沉 `views/` 中非视图共享模块到新叶层 `web/src/shared/`**（11 个源文件 + 9 个随行测试）：
   - 六个 `*Shared.ts`：`contractsShared`、`dataModelShared`、`domainGovernanceShared`、`eventsShared`、`flowShared`、`reflexionShared`；
   - 纯函数/预算/交互口径：`budgetShared`、`expansion`、`dsmDrill`、`treemapControls`；
   - `components/ui.ts`（纯展示与检视器类型，不依赖 React）下沉为 `shared/ui.ts`；`components/NodeMetricChips.tsx` 的 `formatExactCount` 也移入 `shared/ui.ts`，`shared/domainGovernanceShared` 不再反向引用 component；
   - `views/DomainView.tsx` 中的 `DOMAIN_NODE_BUDGET` / `domainActiveNodeCount` / `domainBudgetAssessment` 移入 `shared/budgetShared.ts`，消除 `shared/flowShared.test.ts → views/DomainView` 的测试层反向依赖。
2. **拆分 `layout ↔ shared` 的语义共用**：
   - 新增 `web/src/shared/flowSemantics.ts`，承载 `SWIMLANE_LABELS` 与 `isIrreversibleEffect` 的唯一实现；
   - `layout/flowSwimlaneLayout.ts` 与 `shared/flowShared.ts` 都只向下引用它，`views/FlowSwimlane.tsx` 的泳道标签改由 `shared/flowSemantics` 提供，layout 与 shared 不再互相引用。
3. **通用画布工具归位，打断 `components ↔ hooks`**：
   - `views/canvasViewport.ts`（+ 测试）→ `hooks/canvasViewport.ts`（space-pan 通用交互 hook）；
   - `views/dataModelFit.tsx`（+ 测试）→ `components/dataModelFit.tsx`（测量感知视口适配组件）；
   - `hooks/useInteractiveGraph.ts` 不再从 `components/ElkOrthogonalEdge` 引入 `RoutedEdgeData`，改为泛型 `E extends Edge` 直接约束边数据；hooks 层只依赖 `react` / `@xyflow/react`，单测使用本地结构类型，不再形成 `hooks → components` 反向边。
4. **打破 `api ↔ state` 互绕**：
   - `state/archSpec.ts`（+ 测试）→ `api/archSpec.ts`：TOML v2 解析/补丁/Unified Diff 是纯契约侧逻辑，`api/types.ts` 与 `api/client.ts` 改为同目录 `./archSpec`，api 不再依赖 state；
   - `api/params.ts`（+ 测试）→ `state/params.ts`：查询参数构造只从 `recipe` 投影，并只依赖 `../api/types` 与 `./recipe`，state 不再反向依赖 api 以外的层；
   - `state/viewShortcuts.ts`（+ 测试）→ `views/viewShortcuts.ts`：跨视图 recipe 快捷动作属于视图组合层，state 目录不再引用 `views/`。
5. **同步引用与回归门禁**：
   - 70 个 TS/TSX 文件的相对导入按新位置重算并同步（含测试、动态 `import()`、`import type`）；`workers/boundary.test.ts` 的静态扫描清单、`docs/design.md` 与 Rust 注释中的旧路径同步更新；
   - 新增 `web/src/architectureLayering.test.ts`（3 个用例）：扫描全部相对 import（含 `import type`、`export … from`、动态 `import()`），断言顶层目录依赖图无环、每条跨目录边只指向允许的更低层、无任何下层目录反向导入 `views/`，以及 `api` 无跨目录出边、`state` 只依赖 `api`；该测试随现有 CI 的 `pnpm test` 自动执行。
   - 最终 `web/src` 顶层目录只允许向下依赖（含自身）：

     | 目录 | 允许依赖的目录 |
     | --- | --- |
     | `api` | `api` |
     | `state` | `api`、`state` |
     | `shared` | `api`、`state`、`shared` |
     | `layout` | `api`、`shared`、`layout` |
     | `hooks` | `api`、`state`、`shared`、`layout`、`hooks` |
     | `components` | `api`、`state`、`shared`、`layout`、`hooks`、`components` |
     | `views` | 以上全部目录 + `views` |

### 6.2 修复后验证

- `karta index . --full`：成功索引 **381 文件 · 8,782 节点 · 30,295 边**。
- 在 `karta viz` 同一 API 上展开 `web,web/src` 实测（`GET /api/view/arch?expanded=web,web/src&...`）：

  | 口径 | 全图 | `web/src` 子图 | 循环节点 | SCC | feedback / MFAS 边 |
  | --- | --- | --- | --- | --- | --- |
  | 默认（`hide_tests=1`） | 30 节点 · 48 边 | 11 节点 · 13 边 | **0** | 11/11 独立 | 0 / 0 |
  | 默认（`hide_tests=0`，显示测试） | 32 节点 · 52 边 | 11 节点 · 17 边 | **0** | 11/11 独立 | 0 / 0 |
  | 含仅类型依赖（`include_type_only=1`，隐藏/显示测试一致） | 30 / 32 节点 · 53 边 | 11 节点 · 18 边 | **0** | 11/11 独立 | 0 / 0 |

- 纳入仅类型依赖后，隐藏测试与显示测试的层级完全一致，`web/src` 各目录逐层拉开为：

  | 拓扑层 | 目录 |
  | --- | --- |
  | L2 | `views` |
  | L3 | `components` |
  | L4 | `hooks`、`layout` |
  | L5 | `shared` |
  | L6 | `state` |
  | L7 | `api` |

  默认隐藏/显示测试口径下同样是 **0 环**：`views → components/hooks/layout/shared/state/api`、`components → hooks/shared/state`、`layout → shared`、`shared → state`、`workers → api/layout`；原先的 `components/layout/state → views`、`api ↔ state`、`hooks ↔ components` 反向边全部消失。
- `pnpm typecheck`、`pnpm test`（**83 个测试文件 · 666 passed · 2 skipped**，含新增 3 个分层守卫用例）、`pnpm build`（主工作台与 MCP 构建均成功）全部通过。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`karta arch check`（模块 15 · 文件 269 · 一致 28 · 违规 0 · 缺失 0 · 未归档 0）、`karta verify --min-precision 0.99`（19,911 条边位置精度 / 身份可解释率均 100%）、`karta export --sync docs/design.md --check` 全部通过。
- **未改动**：业务逻辑、UI 布局/样式与既有交互均保持不变；上方 `assets/web-src-cycle.jpg` 保留为修复前截图。
