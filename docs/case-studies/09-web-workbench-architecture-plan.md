# 案例 09（综合规划）：React 工作台目录重构与前端分域治理

> 状态：**已修复（提交 `89538e4`，见 §4）**  
> 发现方式：结合 `karta` 物理分层架构（`web/src` 展开）、Alluvial 物理-逻辑对齐（`web` vs `React 工作台 / 构建与脚本`）与 `karta.arch.toml` 规则审查发现的综合性结构治理课题。  
> 记录时间：2026-12-17  
> 修复时间：2026-12-18

---

## 1. 当前痛点

虽然在案例 03 后 `web/src` 的顶层目录已经实现 **0 环**，但展开具体目录时仍存在明显的平铺过胖与边界模糊问题：

1. **`views/` 平铺 34 个生产文件**：13 个视图、4 种 Flow 子形态、DSM 局部图/虚拟滚动、各种局部 `*Toolbar.tsx` 与辅助函数全部平铺在同一级目录下，展开后呈蜘蛛网状；
2. **`components/` 平铺 26 个生产文件**：同样混杂了三类职责不同的代码：
   * **通用工作台外壳与基础图元**：`ViewShell.tsx`、`GraphStage.tsx`、`SidebarTreeOutline.tsx`、`TopBar.tsx`、`LeftSidebar.tsx`、`RightInspector.tsx`、`ElkOrthogonalEdge.tsx`、`NodeMetricChips.tsx`、`DependencyEdgeTooltip.tsx`、`Button.tsx`、`FilterFields.tsx` 等；
   * **全局侧栏专题面板**：`BlastPanel.tsx`、`GraphHealth.tsx`、`AuditPanel.tsx`；
   * **仅服务单一业务域的专属组件**：`DomainAuditQueue.tsx`、`DomainOutline.tsx`、`OutcomeMatrixPanel.tsx`；
3. **`karta.arch.toml` 前端规则过粗**：[karta.arch.toml:L112-L114](file:///e:/Projects/rust/codegraph/karta.arch.toml#L112-L114) 用 `web/src/**` + `locked = true` 将前端 100+ 文件整包锁进同一个巨型单域 `React 工作台`，无法在业务域视图和 Alluvial 中体现前端内部子域归属，也无法自动抓出跨视图/错放位置的文件。

---

## 2. 目标架构规划

### 2.1 纵向分层（0 环单向 DAG）

```text
main.tsx / App.tsx          ← 装配壳层（三栏骨架协调与视图路由，不写图算法）
       │
       ▼
views/<feature>/            ← 业务视图域（按工作台能力分目录，禁止跨视图目录互引）
       │
       ▼
components/  &  layout/     ← 仅保留真正跨视图共用的外壳/控件/ELK构图器
       │
       ▼
hooks/  &  shared/          ← 通用交互 Hook 与纯计算工具（zero React UI）
       │
       ▼
state/  ──►  api/           ← 配方状态/URL 序列化 ──► 纯类型契约与 HTTP/WASM 客户端
             ▲
             │
          workers/          ← ELK 与 WASM 图投影 Worker
```

### 2.2 `views/` 与 `components/` 清理与重组

1. **`views/` 按业务特性拆二级目录**（每个子目录仅通过主 `*View.tsx` 暴露给 `App.tsx`）：
   * `views/arch/`（分层架构及专属辅助）
   * `views/dsm/`（DSM 矩阵、局部图与虚拟列表）
   * `views/contracts/`（接口契约与异步事件）
   * `views/data-model/`（数据模型）
   * `views/explore/`（蝴蝶流与路径追踪）
   * `views/domains/`（业务域边界、Alluvial、域聚类与反射、Treemap，并**收拢**原 `components/DomainAuditQueue.tsx`、`DomainOutline.tsx`）
   * `views/flow/`（业务流程四形态，并**收拢**原 `components/OutcomeMatrixPanel.tsx`）
2. **`components/` 瘦身与分层**：
   * 单视图/单域专属面板迁入对应 `views/<feature>/`；
   * 全局基础控件（`Button`、`FilterFields`、`NodeMetricChips` 等）、工作台骨架（`TopBar`、`LeftSidebar`、`RightInspector`、`ViewShell`、`GraphStage`、`SidebarTreeOutline`）与侧栏专题面板（`BlastPanel`、`GraphHealth`）清晰归组，避免 26 个文件平铺一坨；
   * 清理布局统一后已淘汰的旧 `*Toolbar.tsx` 等无引用文件。

### 2.3 配套 `karta.arch.toml` 细分规则

* 拆分过粗的 `domains.web_domain`：
  * 将 `api/`、`state/`、`shared/`、`hooks/`、`components/`、`layout/`、`workers/` 划为前端公共底座（已按 T6 及后续细化拆为 `web_api`、`web_workers`、`web_state`、`web_layout`、`web_shell` 五个单向域，避免单一 `web_base` 容纳 75 文件 / 20k+ LOC 过胖，见 [cleanup-and-refactor-tasks.md](../cleanup-and-refactor-tasks.md) T6）；
  * 将 `views/` 下的核心工作台域拆成独立逻辑域（允许依赖前端底座与 `viz_server`，禁止视图域之间横向互相引用）；
  * 保持 `web/scripts/**` 与 `web/*.ts` 留在 `domains.tooling`（构建与脚本）；
* 结合 `architectureLayering.test.ts` 与 `karta arch check` 守护前端长期不退化。

---

## 3. 执行时机与前置条件

* **前置**：先完成当前阶段全部视图（含「物理-逻辑 Alluvial」等）的走查与问题清单收口；
* **执行**：按本规划一次性调整 `web/src/{views,components}` 目录结构、`import` 路径、`karta.arch.toml` 规则及 `architectureLayering.test.ts` 断言，完成后跑通 `pnpm --dir web build`、`pnpm --dir web test`、`karta index .` 与 `karta arch check`。

---

## 4. 修复结果与回归验证

### 4.1 `views/` 七个业务域归位

`web/src/views/` 顶层不再平铺文件，27 个生产文件收敛为七个二级目录；每个目录只通过主 `*View.tsx` 门面给 `App.tsx` 消费：

| 目录 | 主视图门面 | 域内生产文件 |
| --- | --- | --- |
| `views/arch/` | `ArchView.tsx` | `archAutoExpand.ts`、`archChrome.tsx` |
| `views/dsm/` | `DsmView.tsx` | `DsmLocalGraph.tsx`、`dsmCanvas.ts`、`dsmVirtual.ts` |
| `views/contracts/` | `ContractsView.tsx`、`EventsView.tsx` | `contractsFocus.ts` |
| `views/data-model/` | `DataModelView.tsx` | — |
| `views/explore/` | `ButterflyView.tsx`、`PathView.tsx` | — |
| `views/domains/` | `DomainGovernanceView.tsx`、`DomainAlignmentView.tsx`、`ReflexionView.tsx`、`TreemapView.tsx` | `DomainAuditQueue.tsx`、`DomainOutline.tsx`、`domainCycles.ts`、`treemapLayout.ts` |
| `views/flow/` | `FlowView.tsx` | `FlowSwimlane.tsx`、`FlowSequence.tsx`、`FlowDecisionTree.tsx`、`FlowSideEffectSlice.tsx`、`OutcomeMatrixPanel.tsx` |

* **专属面板收拢**：`DomainAuditQueue.tsx`、`DomainOutline.tsx` 从 `components/` 迁入 `views/domains/`；`OutcomeMatrixPanel.tsx` 迁入 `views/flow/`。
* **跨视图共享下沉**：`overlayStyle.ts` 与 `viewShortcuts.ts` 移入 `shared/`（`OverlaySpotlight` 类型同步从 `hooks/useInteractiveGraph.ts` 下沉到 `shared/overlayStyle.ts`）；`viewActions.tsx`、`BudgetConfirm.tsx` 移入 `components/base/`。视图域之间不再有任何相对 import，`views` 内只单向依赖 `web_api` / `web_workers` / `web_state` / `web_layout` / `web_shell` 五个底座域。
* **门面与装配解耦**：`ArchView.tsx` 转出 `pickAutoExpandGroup`；`DomainGovernanceView.tsx` 转出 `DomainAuditQueue`/`DomainOutline`，`App.tsx` 通过同一动态门面懒加载 `views/domains` 的视图、大纲与审计队列。`LeftSidebar.tsx` 改用 `domainOutline?: ReactNode` 槽位，由装配层注入业务域大纲，公共底座不再反向依赖 `views/domains/`。

### 4.2 `components/` 三组归位与废弃文件清理

`web/src/components/` 顶层不再平铺文件，24 个生产文件按职责归入三组，组间只允许 `shell → panels → base` 单向依赖：

* **`components/base/`（13）**：`BudgetConfirm.tsx`、`Button.tsx`、`CanvasLegend.tsx`、`dataModelFit.tsx`、`DependencyEdgeTooltip.tsx`、`dependencyInsight.ts`、`ElkOrthogonalEdge.tsx`、`FilterFields.tsx`、`inspectorContext.ts`、`legendItems.ts`、`NodeMetricChips.tsx`、`viewActions.tsx`、`arrowGeometry.ts`；
* **`components/panels/`（2）**：全局侧栏专题面板 `BlastPanel.tsx`、`GraphHealth.tsx`；
* **`components/shell/`（9）**：工作台骨架 `CategoryMenu.tsx`、`ExportMenu.tsx`、`GraphStage.tsx`、`LeftSidebar.tsx`、`RightInspector.tsx`、`SearchPalette.tsx`、`SidebarTreeOutline.tsx`、`TopBar.tsx`、`ViewShell.tsx`。
* **删除生产代码零引用的旧局部文件（共 9 个）**：`views/ContractsToolbar.tsx`、`DataModelToolbar.tsx`、`EventsToolbar.tsx`、`FlowToolbar.tsx`、`ReflexionToolbar.tsx` 及只测这些废弃组件的 `contractsToolbar.test.tsx`、`dataModelToolbar.test.tsx`、`flowToolbar.test.tsx`；`components/AuditPanel.tsx` 已由 `GraphHealthPanel` 取代，一并移除。原混在 `BlastPanel.test.tsx` 里的导出下拉测试拆为 `components/shell/ExportMenu.test.tsx`，测试随源文件同组归位。

### 4.3 `karta.arch.toml` 前端分域规则（含 T6 底座细拆）

原 `[domains.web]` 巨型单域先拆出七视图域与底座，T6 再将 75 文件 / 20,172 LOC 的 `web_base` 按单向分层细拆，并把 Worker 运行时从 API 契约中独立成域：最终为 **5 个底座域 + 7 个视图域 + 装配壳**（全仓模块数 18 → 26 → 29 → **30**；全部保持 `kind = "closed"` + `locked = true`，沿用仓库严格 allowlist 口径）。

**五个底座域（合计仍为 75 个生产文件 · 20,172 LOC）：**

| 域 ID | include_globs | 文件 · LOC | allowed_dependencies（图中真实边） |
| --- | --- | --- | --- |
| `web_api` | `web/src/api/**`（`exported_api_globs = ["web/src/api/**"]` 标记为对外 API 门面） | 7 · 5,362 | `viz_server` |
| `web_workers` | `web/src/workers/**` | 4 · 469 | `web_api` |
| `web_state` | `web/src/state/**`、`web/src/shared/**`、`web/src/hooks/**` | 24 · 4,905 | —（运行时零跨域出边；仅类型依赖 `web_api`） |
| `web_layout` | `web/src/layout/**` | 16 · 2,910 | `web_state`、`web_workers`（对 `web_api` 仅类型依赖） |
| `web_shell` | `web/src/components/**` | 24 · 6,526 | `web_state`（仅类型依赖 `web_api`、`web_layout`） |

**七个视图域与装配壳：**

| 域 ID | include_globs | allowed_dependencies（按真实静态边） |
| --- | --- | --- |
| `web_arch` | `web/src/views/arch/**` | `web_state`、`web_layout`、`web_shell` |
| `web_dsm` | `web/src/views/dsm/**` | `web_state`、`web_layout`、`web_shell` |
| `web_contracts` | `web/src/views/contracts/**` | `web_state`、`web_layout`、`web_shell` |
| `web_data_model` | `web/src/views/data-model/**` | `web_state`、`web_layout`、`web_shell` |
| `web_explore` | `web/src/views/explore/**` | `web_state`、`web_layout`、`web_shell` |
| `web_domains` | `web/src/views/domains/**` | `web_api`、`web_state`、`web_layout`、`web_shell` |
| `web_flow` | `web/src/views/flow/**` | `web_state`、`web_layout`、`web_shell` |
| `web`（装配壳） | `App.tsx`、`main.tsx`、`styles*`、`mcp/**`、`web/package.json`、`web/tsconfig.json` | `web_api`、`web_state`、`web_shell`、`web_arch`、`web_dsm`、`web_explore`、`web_domains` |

* **拆分归位**：`web_api` 只收 `api/**` 并声明 `exported_api_globs = ["web/src/api/**"]` 作为对外公共契约门面，Worker 运行时独立为 `web_workers`（`workers/**`）且只依赖 `web_api`；`web_state` 收拢 `state/**` + `shared/**` + `hooks/**`，`web_layout` 独立为布局引擎域，`web_shell` 收拢 `components/**`（内部仍为 `base / panels / shell` 三组）。`web_layout → web_workers` 的唯一运行时依赖是 `LatestRequest`：把 `race.ts` 与 `race.test.ts` 从 `layout/` 归位到 `workers/`（`layout` 17 → 16 文件，`workers` 3 → 4 文件），`graphHandler` 改为同域 `./race`，`useElkLayout` 与 `elk.worker` 消费下层的 `../workers/race`，从而消除原先 `workers → layout/race` 的倒挂。
* **按真实边精确授权**：`karta` 默认不把仅类型 import 计入跨域规则边。`web_state → web_api`、`web_layout → web_api`、`web_shell → web_api`、`web_shell → web_layout` 以及六个视图域 `→ web_api` 的依赖全部是纯类型引用，图中没有运行时跨域边；若写入 `allowed_dependencies` 会产生 10 条假 `Absent`。因此 TOML 只声明上表真实边（`arch check` 缺失 0），这些类型边界由 `architectureLayering.test.ts` 按含 `import type` 的源码口径约束；业务域治理投影里对应的 10 条中性灰 `unmapped` 边只是“规则未覆盖的类型边”，不是违规。
* **其他实际边**：`web_domains → web_api` 来自 `ReflexionView.tsx` 运行时导入 `api/archSpec.ts` 的 `parseArchSpec`（离线 TOML 解析），其余六个视图域对 `web_api` 仅在类型层依赖；`web_workers → web_api` 的 2 条 imports 来自 `graphHandler.ts` 消费 `laneOf` / `serializeError`；`web_layout → web_state` 的 11 条为布局层消费共享纯函数；`web_api → viz_server` 的 28 条 `calls_endpoint` 全部来自 `api/client.ts`，因此只授权给最底层挂 `viz_server`。
* **零横向授权**：七个视图域的允许列表互不包含，任何跨视图 import 都会在 allowlist 模式下立即判为 `Divergent`。
* **装配壳动态边**：`web` 中 `web_contracts` / `web_data_model` / `web_flow` 的主视图经 `React.lazy` 动态 import，`karta-js` 只抽取静态 `import`/`export` 语句，图中没有这三条边；配置仅声明静态可见授权并注释，因此没有虚假的“缺失规则”。
* `web/scripts/**` 与 `web/*.ts` 仍归 `domains.tooling`；原有 68 条 `[[forbid]]` 保持有效（`viz_web/treesitter → web` 仍指向装配壳 `web`，其他前端域因全 closed 且未在 Rust 域 allowlist 中同样不可越界）。

### 4.4 静态守卫更新

* `web/src/architectureLayering.test.ts` 升级为“顶层目录 + 二级单元 + 五个底座域”口径：新增 `views/<feature>` 与 `components/<group>` 单元，在 T6 中锁定 `web_api(api)`、`web_workers(workers)`、`web_state(state/shared/hooks)`、`web_layout(layout)`、`web_shell(base→panels→shell)` 与 `views/<feature>` 的单向关系：`workers` 只允许消费 `api` 与自身，`hooks` 不再允许依赖 `layout`，`layout` 可消费 `api/workers/state/shared/hooks`。断言 `views/` 只允许七个二级目录且无跨视图边、`components/` 只允许 `base/panels/shell` 且组间只能 `shell → panels → base`、`App.tsx` 只能从各视图域主 `*View.tsx` 门面导入（至少 12 个门面）。
* `workbenchLayoutContract.test.ts` 递归扫描 `views/**` 并更新 12 个视图、`TopBar`、`ViewShell`、`BlastPanel`、`Panel` 断言路径；`workers/boundary.test.ts`、`components/base/dependencySpec.test.ts`、`state/physicalDomainBoundary.test.ts` 与 Flow/CanvasLegend 测试的源码/CSS 路径同步到新目录。`race.test.ts` 随实现迁至 `workers/race.test.ts`。

### 4.5 工具链与架构图验证

* `pnpm --dir web typecheck`：通过；
* `pnpm --dir web test`：**80 文件 · 653 passed · 2 skipped**（删除 3 个废弃 Toolbar 测试、新增 `ExportMenu.test.tsx`，`race.test.ts` 随 `LatestRequest` 迁入 `workers/`）；
* `pnpm --dir web build`：通过（主工作台与单文件离线微视图均构建成功）；
* `karta index .`：**399 文件 · 8744 节点 · 30295 边**（T6 重解析 6 · 复用 393 · 删除 2 · 失败 0；链接 8480 条 INFERRED 边）；
* `karta arch check --fail-on-unmapped`：**模块 30 · 文件 291 · 一致 92 · 违规 0 · 缺失 0 · 未归档 0**（exit 0；JSON `allow_rules=92, forbid_rules=68, absent_count=0, divergent_count=0, unmapped_files=0, warnings=[]`）。前端运行时边全部 `convergent`：`web_api → viz_server`（28 `calls_endpoint`）、`web_workers → web_api`（2 imports）、`web_layout → web_workers`（5：4 imports + 1 references）/`→ web_state`（11）、`web_shell → web_state`（68）；六个视图域各 `→ web_state/web_layout/web_shell`，`web_domains` 另含 `→ web_api`（2 imports）；装配壳 `web → web_api/web_state/web_shell/web_arch/web_dsm/web_explore/web_domains`；无任何跨视图边；
* `karta viz` 物理分层视图 `/api/view/arch?scope=web/src`：10 节点 · 20 边 · `scc_attributions=[]` · `mfas_edges=[]`；逐目录检查 `api`(7 节点) / `workers`(4) / `state`(6) / `shared`(15) / `hooks`(3) / `layout`(16) / `components`(3 组) 均 **0 SCC · 0 MFAS**，`views`(27 文件 · 7 目录) 与 `components`(24 文件 · 3 组) 均无环；
* `karta viz` 业务域视图 `/api/view/domains?hide_tests=true`：30 个域中底座五域体积从单域 75 文件 / 20,172 LOC 拆为 7/4/24/16/24 文件、5,362/469/4,905/2,910/6,526 LOC（合计守恒）；`reflexion.summary` 与 `arch check` 一致（92 一致 · 0 违规 · 0 缺失 · 0 未归档 · `warnings=[]`），运行时跨域边均单向向下；另有 10 条纯类型跨域边呈中性灰 `unmapped`（见 §4.3 口径说明），不是告警或违规；
* `karta viz` Alluvial `/api/view/alignment?hide_tests=true`：右列 30 个逻辑域中前端呈现 **13 个逻辑域**（`web_shell` 24 文件 / `web_state` 24 / `web_layout` 16 / `web_api` 7 / `web_workers` 4 / `web_domains` 8 / `web_flow` 6 / `web` 5 / `web_dsm` 4 / `web_contracts` 3 / `web_arch` 3 / `web_explore` 2 / `web_data_model` 1，生产口径汇总；`viz_web` 2 文件是独立 WASM 绑定域，另计），V-measure `0.8274`、homogeneity `0.7099`、completeness `0.9916`、mean DoS `0.0061`、mean DoF `0.7452`、directory purity `0.7010`；左列物理组仍按 `group_of` 的顶层目录口径聚合为 `top_dir:web`，拆分后的子域归属通过 Ribbon 与 `sample_files` 体现（`is_misplaced` 为顶层物理口径下的相对主域提示，不代表文件放错目录）。
