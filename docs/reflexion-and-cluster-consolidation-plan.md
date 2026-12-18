# 业务域主线收敛与 `cluster_view` / `ReflexionView` 清理方案

> 本文档定义 **karta** 清理旧版平行聚类引擎 `cluster_view` 与冗余页面 `ReflexionView` 的**零兼容层实施方案**：
> - **前端**：保留默认主视图 `DomainGovernanceView` 现有的自动归类与治理能力不动，仅把 `ReflexionView` 仅剩的 3 项实用能力（`Absent` 缺失规则虚线边、「只看违规」开关、「生成 `karta.arch.toml` 草案」弹窗）迁入主视图，随后直接删除「域聚类与反射」视图组件、状态字段与废弃 URL 参数；
> - **后端**：
>   1. 彻底删除 1,250 行的旧版聚类引擎 `crates/karta-view/src/domain/cluster.rs`、死参数与冗余 Bridge/WASM 路由；
>   2. 在规则内核中将**无损全量求值层**与**展示预算投影层**彻底分离，修复“截断后判态导致真实违规被误标为 `Unmapped` / CI 漏报”的系统性缺陷，同时修复过滤参数透传与 MCP 双算问题；
>   3. 净化 `ArchInitOptions` 作为 CLI / Bridge / WASM 三端草案生成的单一默认源；
> - **纪律**：遵循本仓一贯口径（与移除 ArchSpec v1、下线旧 `DomainView` 一致），**不保留任何隐藏兼容层、旧 URL 重定向、废弃 CLI 选项或旧 MCP 模式别名**。
>
> 相关文档：[domain-view-unification-spec.md](domain-view-unification-spec.md)、[domain-hierarchy-and-alignment-spec.md](domain-hierarchy-and-alignment-spec.md)、[workbench-layout-spec.md](workbench-layout-spec.md)。

---

## 一、现状与清理范围

### 1.1 `cluster_view` 已是历史死枝

1. **所有主路径早已迁至五信号领域引擎（`domain_engine`）**：
   - `arch_init_draft()`（`crates/karta-view/src/governance/reflexion.rs:71`）已完全改调 `compute_domains()` + MDL 压缩；其入参 `ArchInitOptions.cluster: ClusterOptions` 中的 `resolution`、`min_cluster_size`、`hide_isolated`、`limit` 全部未生效，仅读取了 `hide_tests`。
   - `DomainGovernanceView`、`TreemapView`、`ArchitectureView`（逻辑域）、`DomainModelView` 与 MCP `query_domain_files` 均使用 `compute_domains_with_spec()`。
2. **仅剩的两处残留调用制造了双套分域**：
   - Web `ReflexionView`（`/api/view/cluster` + WASM `VizEngine::cluster`）和 MCP `query_architecture_check(mode="cluster")` 仍在调 `cluster.rs`。
   - MCP 侧无配置发现业务域已有专职工具 `query_domain_files`，`query_architecture_check` 再挂旧版 `mode="cluster"` 只会让同一仓库出现两套矛盾分域。

### 1.2 `ReflexionView` 与 `DomainGovernanceView` 差异盘点

后端 `/api/view/domains` 已在 `engine.rs:356` 内嵌了 `reflexion: Option<ReflexionView>`。两个页面的实际差异与处置明确如下：

| 能力 | `DomainGovernanceView` 现状 | `ReflexionView` 现状 | 处置 |
|---|---|---|---|
| 自动归类 / 分域 | 已有（五信号 + PPR + Leiden CPM + 护栏） | 旧版纯依赖 Leiden + 手调 `γ` | **保留主视图现有自动归类不动**，删除旧聚类与 `γ` 滑块 |
| 域间连线 + 规则着色 | 已有（`四态叠加`开关，支持 `Convergent` / `Divergent`） | 已有 | 保留于 `DomainGovernanceView` |
| `Absent` 缺失规则虚线边 | 后端已下发 `view.reflexion.absent_rules`，前端未画 | 有渲染 | **迁入 `DomainGovernanceView`** |
| 「只看违规」过滤 | 缺开关 | 有 `violations_only` | **迁入 `LeftSidebar` + `DomainGovernanceView`** |
| 生成 `karta.arch.toml` 草案 | 缺入口 | 有按钮 + `DraftDialog` | **迁入 `DomainGovernanceView`**（WASM 同步补齐） |
| 独立「未归档」卡片 | 无（主视图自带自动归类，所有文件均进入业务域或共享 Dock） | 有 `UnmappedCard` | **不迁入主视图**；配置规则漏覆盖审计继续由 CLI `karta arch check --fail-on-unmapped` 与 MCP `query_architecture_check` 专职负责 |

### 1.3 必须一并修复的三处后端缺陷

1. **全量规则求值与展示预算截断混为一谈（高危审计失真）**：
   - `crates/karta-view/src/domain/shared/arch_spec.rs:24` 定义 `DEFAULT_REFLEXION_LIMIT = 200`，`:1347` 按 `(src, dst)` 字典序排序，`:1502-1504` 执行 `edges.truncate(limit)`。
   - 这导致四处消费方同时受损：
     - **主视图 `engine.rs:1101-1111`**：`build_domain_edges()` 直接在截断后的 `view.edges` 中查找规则状态，查不到就落回 `ReflexionState::Unmapped`——第 201 条之后的真实 `Convergent` / `Divergent` 边会被误标为 `Unmapped`，真实违规在开启「只看违规」后甚至直接消失；
     - **CLI `arch_cmd.rs:256`**：`karta arch check` 直接调 `reflexion_view(..., &ReflexionOptions::default())`，跨域边超 200 条时，CI 门禁、基线对比与 SARIF 输出会静默漏掉第 201 条之后的真实违规；
     - **成环判定 `governance/reflexion.rs:306-318`**：`module_adjacency()` 为绕开 200 限制被迫硬编码 `limit: 2_000`，超过 2,000 条仍会静默漏边；
     - **展示预算截断排序**：按 `(src, dst)` 字典序截断会优先保留字母靠前的 `Convergent` 正常边，反倒把排在后面的 `Divergent` 违规边裁掉。
   - **修复**：在 `arch_spec.rs` 将**无损全量求值层**（`evaluate_reflexion`）与**展示预算投影层**（`into_view` / `reflexion_view`）彻底拆开，按消费方语义分别取用（详见 §3.1）。
2. **过滤口径透传缺失（`crates/karta-view/src/domain/domain_engine/engine.rs:356`）**：
   - 现状写死了 `ReflexionOptions::default()`，没有把 `DomainEngineOptions` 的 `include_tests` 与 `exact_only` 传给规则求值，导致网页切换「隐藏测试 / 仅精确解析」时，画布与 `reflexion.summary` 使用了不同输入。
   - **修复**：将 `hide_tests: !options.include_tests` 与 `extracted_only: options.exact_only` 透传给规则求值，并在 CLI `karta arch check` 补齐可选的 `--include-tests` / `--extracted-only` 开关（默认值保持现有 CI 行为不变）。
3. **MCP `query_architecture_check` 双算（`crates/karta-mcp/src/tools/views.rs:1371-1387`）**：
   - 现状 `mode="reflexion"` 先调 `reflexion_view()`，紧接着又调重型的 `compute_domains_with_spec()`（内部再跑一遍 `reflexion_view()`），只为顺带返回与 `query_domain_files` 重复的 `encapsulation_leaks` / `low_confidence` / `domain_metrics`。
   - **修复**：彻底移除 `query_architecture_check` 对 `compute_domains_with_spec()` 的调用，`mode="reflexion"` 只走一次轻量规则求值。

### 1.4 保留内核规则引擎，删除独立工作台端点

- **保留**：Rust 内核 `evaluate_reflexion()`、`reflexion_view()`、`check_proposed_dependency()`、`arch_init_draft()`、`arch_baseline.rs`、`arch_sarif.rs` 与导出通道 `ExportView::Reflexion`（服务 CI / Git Hook / SARIF / MCP 轻量规则检查 / 图导出）。
- **删除**：面向工作台的独立 HTTP 路由 `/api/view/cluster`、`/api/view/reflexion`、WASM 方法 `VizEngine::cluster()`、`VizEngine::reflexion()` 以及前端旧视图组件 `views/domains/ReflexionView.tsx`。

---

## 二、组件与接口去留矩阵

| 层级 | 组件 / 接口 | 处置 | 说明 |
|---|---|---|---|
| **Core 内核** | `crates/karta-view/src/domain/cluster.rs` 及全部 `Cluster*` / `MisplacedFile` / `*RESOLUTION*` 导出 | **彻底删除** | 删除旧版平行聚类引擎（约 1,250 行） |
| **Core 内核** | `crates/karta-view/src/domain/schema.rs` 中的 `ReflexionMode`、`ViewKind::Reflexion` 及 `ViewRecipe` 的 `reflexion_mode` / `cluster_*` 字段 | **彻底删除** | 保持 `ViewRecipe` 与工作台视图 1:1 |
| **Core 内核** | `crates/karta-view/src/domain/shared/arch_spec.rs` | **分层重构** | 拆分无损全量求值 `evaluate_reflexion()` 与预算投影 `into_view()`；展示截断前改为 `Divergent` 优先排序 |
| **Core 内核** | `crates/karta-view/src/domain/domain_engine/engine.rs` | **保持归类逻辑不动，修判态与过滤** | 透传 `!options.include_tests` / `options.exact_only`；`build_domain_edges()` 消费无损全量状态映射，不再查截断后的 `view.edges` |
| **Core 内核** | `crates/karta-view/src/governance/reflexion.rs` | **净化并去硬编码** | `ArchInitOptions` 移除 `cluster: ClusterOptions` 并作为三端单一默认源；`module_adjacency()` 改用全量求值，删除 `limit: 2_000` |
| **MCP** | `query_architecture_check` | **瘦身去双算** | 删除 `mode="cluster"` 与 `resolution` / `min_cluster_size` / `hide_isolated`；仅保留 `mode="reflexion"`（默认）与 `"proposed"`；`mode="reflexion"` 只走一次轻量规则求值 |
| **CLI** | `karta arch check` / `karta arch init` / `karta arch spec` | **对齐并修复漏报** | `arch check` 改用无损全量求值，补齐 `--include-tests` / `--extracted-only`；`arch init` 删除失效的 `--resolution` / `--min-cluster-size` |
| **HTTP Bridge** | `GET /api/view/cluster`、`GET /api/view/reflexion` | **彻底删除** | 工作台全部由 `GET /api/view/domains` 单次下发 |
| **HTTP Bridge** | `GET /api/arch/draft` | **保留并简化** | 去掉无效的 `resolution` / `min_cluster_size`，直接从 `ArchInitOptions::default()` 解析参数 |
| **WASM** | `VizEngine::cluster()`、`VizEngine::reflexion()` | **彻底删除** | 工作台全部走 `VizEngine::domains()` |
| **WASM** | `VizEngine::arch_draft()` | **新增** | 纯内存字符串生成、零 `toml` 依赖，共用 `ArchInitOptions::default()` |
| **Web 协议类型** | `web/src/api/types.ts` 中的 `ReflexionView` / `ReflexionModule` / `ReflexionEdge` / `ReflexionSummary` | **保留** | Rust `ReflexionView` 的 1:1 线协议镜像，由 `DomainGovernanceView.reflexion` 消费 |
| **Web 协议类型** | `web/src/api/types.ts` 中的 `Cluster*` / `ReflexionParams` / `ReflexionResponse` | **彻底删除** | 仅服务已删除的旧端点 |
| **Web 工作台** | `views/domains/ReflexionView.tsx`、`reflexionLayout.ts`、`reflexionShared.ts`、专用图例与 CSS、菜单项「域聚类与反射」、全部 `reflexion_*` / `cluster_*` 状态与 URL 参数 | **彻底删除** | 「业务领域与治理」收敛为 3 个形态：`业务域边界` / `Treemap` / `物理-逻辑 Alluvial`；不保留旧 URL 重定向 |
| **Web 工作台** | `DomainGovernanceView.tsx` + `LeftSidebar.tsx` + `ArchDraftDialog.tsx` | **迁入 3 项能力 + 独立截断提示** | 补齐 `Absent` 虚线边、「只看违规」开关、「生成 arch 草案」按钮与弹窗、横幅独立展示 `view.reflexion?.truncated` |

---

## 三、详细设计

### 3.1 无损全量规则求值与展示预算分离（核心修复）

在 `crates/karta-view/src/domain/shared/arch_spec.rs` 将现有 `reflexion_view()` 拆成清晰的两层：

1. **无损全量求值层（`pub fn evaluate_reflexion(graph: &Graph, spec: &ArchSpec, filters: &FilterOptions) -> ReflexionEvaluation`）**：
   - 计算完整的 `modules`、**全量** `edges`（不做 `scope`、`violations_only` 与 `limit` 截断）、完整 `absent_rules`、全量 `unmapped_files`、`summary`、`warnings`；
   - 提供确定性规则状态查询方法（如 `edge_states(&self) -> BTreeMap<(String, String), (ReflexionState, Option<String>)>`）与转为无损 `ReflexionView` 的方法（`into_unbounded_view(self, max_files, max_unmapped)`，供 CLI 门禁/基线/SARIF 消费全量边，不因 200 预算漏报违规）。
2. **展示预算投影层（`ReflexionEvaluation::into_view(self, options: &ReflexionOptions) -> ReflexionView`）**：
   - 仅在此层执行 `scope` 过滤、`violations_only` 过滤以及 `limit` / `max_files` / `max_unmapped` 预算截断；
   - 截断前对 `edges` 按 **`Divergent` 优先于 `Convergent`，再按 `(src, dst)` 字典序** 排序，确保展示预算吃紧时优先保住违规边，不因字母序先裁掉违规；
   - 保留现有公开入口 `pub fn reflexion_view(graph, spec, options)` 作为 `evaluate_reflexion(graph, spec, &options.filters).into_view(options)` 的便捷封装，保持既有调用签名兼容。
3. **四类消费方各归其位**：
   - **`engine.rs`（`DomainGovernanceView` 投影）**：
     - 使用 `FilterOptions { hide_tests: !options.include_tests, extracted_only: options.exact_only, ..FilterOptions::default() }` 调一次 `evaluate_reflexion(graph, spec, &filters)`；
     - `build_domain_edges()` 消费**无损全量状态映射**（`edge_states`），彻底杜绝第 201 条之后的真实边被误标为 `ReflexionState::Unmapped`；
     - 随响应下发的 `view.reflexion` 仍由 `evaluation.into_view(&reflexion_options)` 生成（受预算保护），与领域投影自身的 `view.truncated` 各自独立表达，互不混淆；
     - 引擎本身的自动归类逻辑（五信号、PPR、孤儿接纳、Leiden、护栏、测试继承）**保持不变**。
   - **CLI `karta arch check`（`crates/karta-cli/src/arch_cmd.rs`）**：
     - `ArchCommand::Check` 与 `CheckOptions` 新增可选参数 `--include-tests`（默认 `false`，保持既有 CI 默认 `hide_tests = true`）与 `--extracted-only`（默认 `false`）；
     - `evaluate()` 改为调用 `evaluate_reflexion(&graph, &spec, &filters)` 并消费**无损全量边**执行违规判定、基线收缩/对比与 SARIF 生成，彻底消除超过 200 条边时的 CI 漏报；
     - 校验口径按职责拆分（不把预算化的 Web 响应与全量 CLI 集合混为一谈）：
       - **Web ↔ CLI 对账**：同一 `Graph`、同一 `ArchSpec`、同一 `(hide_tests, extracted_only)` 下，`/api/view/domains` 返回的 `reflexion.summary` 与 `karta arch check --format json` 的 `summary` 逐字段全等，且 Web 实际返回的每条边与 CLI 的规则状态一致；
       - **全量违规完整性**：由 `evaluate_reflexion()` 与 CLI `karta arch check` 单独验证全量违规边无遗漏、退出码与 SARIF 完整；
       - **Web 主画布**：验证 `view.edges` 通过无损状态映射将截断点之后的真实违规边正确标为 `divergent` 并在「只看违规」下正常显示，不要求预算化的 `view.reflexion.edges` 携带全量集合。
   - **成环判定 `module_adjacency()`（`crates/karta-view/src/governance/reflexion.rs`）**：
     - 改为直接消费 `evaluate_reflexion(graph, spec, &filters)` 的全量边，删除 `limit: 2_000` 硬编码。
   - **MCP `query_architecture_check` 与 `ExportView::Reflexion`**：
     - 走预算投影层（`Divergent` 优先保留 + 透出 `truncated` 标记）。

### 3.2 `ArchInitOptions` 净化与三端单一默认源

在 `crates/karta-view/src/governance/reflexion.rs` 移除失效的 `cluster: ClusterOptions`，直接派生 serde 作为 CLI / Bridge / WASM 三端草案生成的唯一默认源（此项改造在 **Step 1** 完成，使 Step 1 新增的 WASM 草案入口直接复用最终类型，不写任何临时解析器）：

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchInitOptions {
    /// 是否隐藏测试文件（缺省 `true`，与 CLI / Bridge 草案生成的既有默认口径一致）。
    pub hide_tests: bool,
    /// 最多生成多少个业务域。
    pub max_modules: usize,
    /// 最多生成多少条 allowed_dependencies。
    pub max_rules: usize,
}

impl Default for ArchInitOptions {
    fn default() -> Self {
        Self {
            hide_tests: true,
            max_modules: 40,
            max_rules: 400,
        }
    }
}
```

- `arch_init_draft()` 直接将 `include_tests: !options.hide_tests` 传给 `compute_domains()`。
- **CLI `karta arch init`**（`crates/karta-cli/src/arch_cmd.rs`）：删除 `--resolution` 与 `--min-cluster-size`，默认参数直接来自 `ArchInitOptions::default()`。
- **HTTP Bridge `GET /api/arch/draft`**（`crates/karta-viz-server/src/api.rs`）：仅接收 `hide_tests` / `max_modules` / `max_rules`，缺省值直接来自 `ArchInitOptions::default()`。
- **WASM `VizEngine::arch_draft(&self, options_json: &str)`**（`crates/karta-viz-web/src/lib.rs`）：通过 `parse_or_default::<ArchInitOptions>(options_json)` 解析，与 CLI / Bridge 共用同一套默认值，返回与 Bridge 一致的 `{ content, modules, format: "toml" }` JSON。

### 3.3 MCP `query_architecture_check` 瘦身（`crates/karta-mcp/src/tools.rs` & `views.rs`）

1. **Schema 清理**：
   - `mode` 枚举收紧为 `["reflexion", "proposed"]`，默认值改为 `"reflexion"`；
   - 删除 `resolution`、`min_cluster_size`、`hide_isolated` 三个废弃参数；
   - 缺 `karta.arch.toml` 时的提示改为引导运行 `karta arch init` 或调用 `query_domain_files`。
2. **`mode = "reflexion"` 单次轻量计算**：
   - 删除 `views.rs:1387` 对 `compute_domains_with_spec()` 的调用，只调一次 `reflexion_view()`；
   - 返回 `summary`、`modules`、`divergences`、`absent`、`unmapped`、`truncated`、`hints`；移除与 `query_domain_files` 重复的 `encapsulation_leaks`、`low_confidence`、`domain_metrics`。
3. **`mode = "proposed"`**：保持不变，继续调用 `check_proposed_dependency()`。

### 3.4 `DomainGovernanceView` 迁入 3 项能力与独立截断提示

所有规则数据均已在现有 `/api/view/domains` 的 `view.reflexion` 中，不增加额外请求：

1. **`Absent` 缺失规则虚线边（明确计数语义）**：
   - 在 `DomainGovernanceView.tsx` 全景模式（`!focused && showRules`）中，将 `view.reflexion?.absent_rules ?? []` 按两端是否均在 `displayableDomains()` 中拆分为两类：
     - **可见缺失边**：`from` 与 `to` 均在当前 `displayableDomains()` 中，在画布渲染为灰虚线边（复用 `REFLEXION_STYLE.absent`），点击在右侧检视器展示规则原文与清理提示；
     - **容器级缺失规则**：任一端点指向被 `displayableDomains()` 隐藏的纯分组容器（如 `core` / `parsers`），不在画布上画悬空边。
   - **明确计数口径**：
     - **全局可见缺失边数** = 画布实际渲染的缺失虚线边条数；
     - **单域卡片 `○ N`** = 与该域关联的可见缺失边条数（`rule.from === domain.id || rule.to === domain.id`）；单条 `A → B` 边关联两端，因此不要求各卡片数字之和等于全局边数；
     - 容器级缺失规则若非空，不混入画布边数或单域卡片 `○ N`，而是在顶栏指标浮层单列「容器级缺失规则（M 条）」并列出具体规则（如 `mcp → core`）。
2. **「只看违规」过滤开关**：
   - `ViewRecipe` 新增 `domainViolationsOnly: boolean`（默认 `false`，URL 参数 `domain_violations_only`）；
   - `LeftSidebar.tsx` 的 `domain_governance` 投影区新增「只看违规」复选框；
   - 开启后，全景画布仅渲染 `state === "divergent"` 的域间边（隐藏正常边与画布缺失虚线边），同时隐藏顶栏指标浮层中的容器级缺失规则列表。
3. **「生成 `karta.arch.toml` 草案」按钮与弹窗**：
   - 将原 `ReflexionView.tsx` 的 `DraftDialog` 抽成 `web/src/views/domains/ArchDraftDialog.tsx`（预览 / 复制 / 下载 `karta.arch.toml`）；
   - 在 `DomainGovernanceView` 顶栏 `primaryAction` 挂接「生成 arch 草案」按钮，点击调用 `client.archDraft({ hide_tests: filters.hide_tests })`（Bridge 与 WASM 均可用）。
4. **两种截断提示严格分离**：
   - `DomainGovernanceView.tsx` 顶部横幅触发条件为 `view.warnings.length > 0 || view.truncated || Boolean(view.reflexion?.truncated)`，内部**分别渲染两段独立提示，绝不共用同一条文案**：
     - `view.truncated`（来自后端 `state.edges_truncated || audit_truncated`）：继续沿用既有的领域投影 / 审计队列截断提示；
     - `view.reflexion?.truncated`：单独展示「架构规则详情列表已按预算截断（画布域间边规则状态仍基于全量求值）」，明确区分两者事实。

### 3.5 导出与状态清理

- `web/src/state/exportParams.ts` 中 `coreExportView("domain_governance")` 继续返回 `"reflexion"`（对应后端 `ExportView::Reflexion`），移除对已删字段 `recipe.reflexionScope` 的读取（改传 `scope: recipe.focus` 或 `null`）。
- `web/src/state/recipe.ts` 与 `web/src/state/recipeUrl.ts` 直接删除全部 `reflexionMode` / `reflexionScope` / `reflexionViolationsOnly` / `cluster*` 字段与 URL 读写分支，不留旧参数解析。

---

## 四、分步实施计划

严格按「**先完成内核分层、草案类型净化与主视图能力迁入 → 再撤全部上层调用方 → 最后删底层死实现与同步文档**」顺序执行，确保每一步内部无前置依赖缺口，均可独立编译并通过全量测试（Step 2 与 Step 3 可合并提交）：

### Step 1：无损规则求值分层 + `ArchInitOptions` 净化 + `DomainGovernanceView` 迁入 3 项能力
1. **后端规则求值分层与口径对齐**：
   - `crates/karta-view/src/domain/shared/arch_spec.rs` 拆分 `evaluate_reflexion()`（无损全量求值）与 `into_view()`（`Divergent` 优先排序 + 预算截断），保持 `reflexion_view()` 签名兼容；
   - `crates/karta-view/src/domain/domain_engine/engine.rs` 透传 `!options.include_tests` / `options.exact_only` 给 `evaluate_reflexion()`，且 `build_domain_edges()` 改为消费全量状态映射；
   - `crates/karta-view/src/governance/reflexion.rs` 让 `module_adjacency()` 消费 `evaluate_reflexion()` 全量边，删除 `limit: 2_000`；
   - `crates/karta-cli/src/arch_cmd.rs` 让 `arch check` 消费全量求值结果并补齐 `--include-tests` / `--extracted-only`；
2. **`ArchInitOptions` 净化与三端草案默认源统一**（提前至 Step 1，使 WASM 直接使用最终类型，同时旧 `cluster.rs` 暂留供 Step 2 拆除）：
   - `crates/karta-view/src/governance/reflexion.rs` 移除 `ArchInitOptions.cluster`，派生 `Serialize / Deserialize` + `#[serde(default)]`；
   - `crates/karta-cli/src/arch_cmd.rs` 删除 `arch init` 的 `--resolution` / `--min-cluster-size`，默认参数来自 `ArchInitOptions::default()`；
   - `crates/karta-viz-server/src/api.rs` 简化 `GET /api/arch/draft`，仅接受 `hide_tests` / `max_modules` / `max_rules` 并从 `ArchInitOptions::default()` 取默认值；
   - `crates/karta-viz-web/src/lib.rs` 新增 `VizEngine::arch_draft()`，通过 `parse_or_default::<ArchInitOptions>()` 解析；
3. **补齐 Step 1 后端回归测试**：
   - 超过 200 条规则边且真实违规落在截断点之后的测试（验证 `evaluate_reflexion()` 与 CLI `arch check` 检出全量违规与非零退出码、主视图 `view.edges` 仍标为 `divergent`、`reflexion_view()` 预算截断优先保留违规）；
   - Web ↔ CLI 同输入对账测试（验证 `summary` 逐字段全等，及 Web 实际返回边的状态与 CLI 一致）；
   - CLI / Bridge / WASM 三端草案 `hide_tests` 默认值一致性测试。
4. **前端主视图迁入 3 项能力与独立截断提示**：
   - `web/src/api/client.ts` 让 `WasmClient::archDraft()` 接入 WASM `arch_draft()`；
   - 新增 `web/src/views/domains/ArchDraftDialog.tsx`，在 `DomainGovernanceView` 顶栏挂接「生成 arch 草案」按钮；
   - 在 `DomainGovernanceView.tsx` 接入可见 `Absent` 虚线边、顶栏浮层单列的容器级缺失规则，以及横幅中与 `view.truncated` 严格分离的 `view.reflexion?.truncated` 独立提示；
   - 在 `recipe.ts` / `recipeUrl.ts` / `LeftSidebar.tsx` / `DomainGovernanceView.tsx` 增加 `domainViolationsOnly`（「只看违规」开关，联动隐藏画布缺失边与容器级缺失规则列表）；
   - 补齐对应前端单测（含超 200 条边截断后违规仍可见、「只看违规」可见性、以及两种截断提示独立渲染测试）。

### Step 2：拆除全部上层调用方（前端旧视图 + Bridge / WASM / MCP / CLI）
1. **拆除前端旧视图与状态**：
   - 删除 6 个文件：
     - `web/src/views/domains/ReflexionView.tsx`
     - `web/src/views/domains/reflexionView.test.tsx`
     - `web/src/layout/reflexionLayout.ts`
     - `web/src/layout/reflexionLayout.test.ts`
     - `web/src/shared/reflexionShared.ts`
     - `web/src/shared/reflexionShared.test.ts`
   - 清理 `web/src/App.tsx`、`web/src/state/{navCategories,recipe,recipeUrl,params,exportParams}.ts`、`web/src/api/{types,client,graphProtocol}.ts`（保留 `interface ReflexionView` 等线协议镜像，删除 `Cluster*` / `ReflexionParams` / `ReflexionResponse`）、`web/src/workers/wasmProjection.ts`、`web/src/components/shell/LeftSidebar.tsx`、`web/src/components/base/legendItems.ts`、`web/src/styles/views-business.css`；
   - 同步清理架构守卫与契约测试：`web/src/architectureLayering.test.ts`、`web/src/workbenchLayoutContract.test.ts`、`web/src/state/{navCategories,recipeUrl,physicalDomainBoundary,exportParams}.test.ts`、`web/src/workers/wasmProjection.test.ts`、`web/src/api/{client,graphWorkerClient}.test.ts`、`web/src/components/shell/{CategoryMenu,TopBar}.test.tsx`。
2. **拆除 Bridge / WASM / MCP / CLI 旧调用**：
   - `crates/karta-viz-server/src/api.rs`：删除 `GET /api/view/cluster`、`GET /api/view/reflexion` 及其测试；
   - `crates/karta-viz-web/src/lib.rs`：删除 `VizEngine::cluster()`、`VizEngine::reflexion()` 及其测试；
   - `crates/karta-mcp/src/tools.rs`、`views.rs`、`tests.rs`：删除 `mode="cluster"` 与 3 个聚类参数，`mode="reflexion"` 设为默认且只调一次 `reflexion_view()`；
   - `crates/karta-cli/tests/artifacts_self_bootstrap.rs`：移除对 `/api/view/cluster`、`/api/view/reflexion` 端点的断言。

### Step 3：删除底层死实现并同步文档（可与 Step 2 合并提交）
1. 删除 `crates/karta-view/src/domain/cluster.rs`，清理 `crates/karta-view/src/domain/mod.rs`、`crates/karta-view/src/lib.rs` 中全部 `cluster` 导出；
2. 清理 `crates/karta-view/src/domain/schema.rs` 中的 `ReflexionMode`、`ViewKind::Reflexion` 及 `ViewRecipe` 的 `reflexion_mode` / `cluster_*` 字段；
3. **同步文档**：
   - `docs/protocol.md`：删除 `/api/view/cluster`、`/api/view/reflexion`、WASM `cluster()` / `reflexion()`、MCP `mode="cluster"` 及 `query_architecture_check` 移出字段说明，更新 `GET /api/arch/draft`、WASM `arch_draft()`、CLI 过滤参数与三形态工作台说明；
   - `docs/user-guide.md`、`docs/design.md`、`docs/workbench-layout-spec.md`：同步三形态导航清单，移除「域聚类与反射」独立入口描述。

---

## 五、全量影响文件清单

| 类别 | 文件路径 | 操作 |
|---|---|---|
| **后端删除** | `crates/karta-view/src/domain/cluster.rs` | 删除 |
| **后端修改（内核）** | `crates/karta-view/src/domain/shared/arch_spec.rs`、`crates/karta-view/src/domain/domain_engine/engine.rs`、`crates/karta-view/src/domain/{mod,schema}.rs`、`crates/karta-view/src/governance/reflexion.rs` | 拆分 `evaluate_reflexion()` 与 `into_view()`（`Divergent` 优先）；`engine.rs` 透传过滤并消费全量状态映射；`module_adjacency()` 消费全量求值；Step 1 净化 `ArchInitOptions`；Step 3 删除 `cluster` / `ReflexionMode` / `ViewKind::Reflexion` 导出 |
| **后端修改（CLI）** | `crates/karta-cli/src/arch_cmd.rs`、`crates/karta-cli/tests/artifacts_self_bootstrap.rs` | `arch check` 改用无损全量求值、补齐 `--include-tests` / `--extracted-only` 并补对账与超 200 边测试；`arch init` 删除失效聚类参数；更新自举端点清单 |
| **后端修改（MCP）** | `crates/karta-mcp/src/tools.rs`、`crates/karta-mcp/src/tools/views.rs`、`crates/karta-mcp/src/tools/tests.rs` | 删除 `mode="cluster"` 与聚类参数，`mode="reflexion"` 设为默认且只调一次 `reflexion_view()` |
| **后端修改（Bridge/WASM）** | `crates/karta-viz-server/src/api.rs`、`crates/karta-viz-web/src/lib.rs` | Step 1 简化 `/api/arch/draft` 并新增 WASM `arch_draft()`（与 CLI 共用 `ArchInitOptions::default()`）；Step 2 删除 `/api/view/cluster`、`/api/view/reflexion`、WASM `cluster`/`reflexion` |
| **前端删除** | `web/src/views/domains/ReflexionView.tsx`、`reflexionView.test.tsx`<br>`web/src/layout/reflexionLayout.ts`、`reflexionLayout.test.ts`<br>`web/src/shared/reflexionShared.ts`、`reflexionShared.test.ts` | 删除（6 个文件） |
| **前端新增** | `web/src/views/domains/ArchDraftDialog.tsx` | 抽离草案预览/复制/下载弹窗 |
| **前端修改** | `web/src/views/domains/DomainGovernanceView.tsx`、`web/src/components/shell/LeftSidebar.tsx` | 迁入可见 `Absent` 虚线边与容器级缺失规则浮层项、「只看违规」开关、「生成草案」按钮、横幅独立展示 `view.reflexion?.truncated` |
| **前端修改** | `web/src/App.tsx`、`web/src/state/{navCategories,recipe,recipeUrl,params,exportParams}.ts`、`web/src/api/{types,client,graphProtocol}.ts`、`web/src/workers/wasmProjection.ts`、`web/src/components/base/legendItems.ts`、`web/src/styles/views-business.css` | 彻底移除旧 `ReflexionView` 组件分支、全部 `reflexion_*` / `cluster_*` 状态与 URL 字段、`Cluster*` / `ReflexionParams` / `ReflexionResponse` 类型、旧图例与 CSS（保留 `types.ts` 的 `ReflexionView` 数据接口） |
| **前端测试** | `web/src/{architectureLayering,workbenchLayoutContract}.test.ts`、`web/src/state/*.test.ts`、`web/src/api/*.test.ts`、`web/src/workers/wasmProjection.test.ts`、`web/src/components/shell/{CategoryMenu,TopBar}.test.tsx`、`web/src/views/domains/domainViews.test.tsx` | 同步三形态断言，补充 `Absent`（可见/容器级分离）、`domainViolationsOnly` 与双截断提示独立渲染单测 |
| **文档同步** | `docs/protocol.md`、`docs/user-guide.md`、`docs/design.md`、`docs/workbench-layout-spec.md` | 删除旧入口、旧端点与旧 MCP 模式说明，补充 CLI 过滤参数与 WASM `arch_draft()` |

---

## 六、验收标准

### 6.1 精确源码清零检查（限定 `crates/` 与 `web/src/`，排除 `docs/`）

- 在 `crates/` 与 `web/src/` 中以下标识符/路由命中数为 **`0`**：
  - `cluster_view`、`ClusterOptions`、`ReflexionMode`、`/api/view/cluster`、`/api/view/reflexion`
- 在 `web/src/` 中以下旧前端页面、模块与状态字段命中数为 **`0`**：
  - 文件 `web/src/views/domains/ReflexionView.tsx` 不存在，且对 `views/domains/ReflexionView` 的导入与 `App.tsx` 中的懒加载/渲染分支为 `0`
  - `ReflexionResponse`、`ReflexionParams`、`reflexionLayout`、`reflexionShared`、`reflexion_mode`、`cluster_resolution`
- **明确保留项（不参与清零）**：
  - Rust 底层规则内核 `ReflexionView` / `reflexion_view()` / `evaluate_reflexion()` 与导出枚举 `ExportView::Reflexion`；
  - `web/src/api/types.ts` 中与 Rust 线协议对应的 `interface ReflexionView`（供 `DomainGovernanceView.reflexion` 消费）。

### 6.2 功能与口径验收

1. **无损规则判态与超预算回归（分层验证）**：
   - 构造超过 200 条跨域规则边且真实违规落在按字典序排列的第 200 条之后的图：
     - **CLI / `evaluate_reflexion()`**：全量违规边无遗漏，`karta arch check` 检出全部违规并返回非零退出码，SARIF 输出完整；
     - **Web 主画布**：`DomainGovernanceView` 通过无损状态映射仍将该边标为 `divergent`，开启「只看违规」后画布正常显示该违规边（不要求预算化的 `view.reflexion.edges` 携带全量集合）；
     - **预算投影与双截断提示**：`reflexion_view()` 截断时优先保留 `Divergent` 边并置 `truncated == true`；前端横幅对 `view.truncated`（领域投影 / 审计队列截断）与 `view.reflexion?.truncated`（规则详情列表截断）分别渲染独立文案，互不混淆。
2. **Web ↔ CLI 同输入对账**：同一图、同一 `karta.arch.toml`、同一 `(hide_tests, extracted_only)` 组合下（覆盖默认与非默认两组），`/api/view/domains` 返回的 `reflexion.summary` 与 `karta arch check --format json` 的 `summary` 逐字段全等，且 Web 实际返回边的规则状态与 CLI 一致。
3. **三端草案默认值一致**：CLI `karta arch init`、Bridge `GET /api/arch/draft`、WASM `VizEngine::arch_draft()` 缺省 `hide_tests` 均为 `true`（同源来自 `ArchInitOptions::default()`），并有自动化测试锁死。
4. **主视图 3 项迁入能力完整且计数一致**：
   - 全局可见缺失边数 == 画布实际渲染的缺失虚线边条数；
   - 单域卡片 `○ N` == 与该域关联的可见缺失边条数（不要求各卡片之和等于全局边数）；
   - 容器级缺失规则在顶栏指标浮层单列展示，不画悬空边；
   - 开启「只看违规」后，画布仅保留 `divergent` 边，且画布缺失边与浮层中的容器级缺失规则列表同步隐藏；
   - 「生成 arch 草案」按钮在 Bridge 与 WASM 离线模式均能正常预览、复制与下载 `karta.arch.toml`。
5. **主视图自动归类行为无回退**：现有 `domain_eval.rs`（L1–L6）与 `incremental.rs` 单测全部保持通过，未引入额外归属模式开关。
6. **MCP 与导航收敛**：
   - `query_architecture_check` 仅接受 `reflexion`（默认）与 `proposed`，且 `mode="reflexion"` 仅执行一次轻量规则求值；
   - 「业务领域与治理」工作台下仅有 `业务域边界`、`Treemap`、`物理-逻辑 Alluvial` 三个形态。

### 6.3 全量工程门禁

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check -p karta-viz-web --target wasm32-unknown-unknown --no-default-features
cargo test --workspace
cargo run -p karta-cli -- arch check --fail-on-unmapped
pnpm --dir web typecheck && pnpm --dir web test && pnpm --dir web build
```
