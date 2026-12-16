# 逻辑业务域视图与物理分层架构对齐规格（10 项统一方案）

> 本文档定义**「业务域边界（`DomainGovernanceView`）」与「分层架构（`ArchView`）」对齐后的目标形态规格与分阶段实现路径**，一次性覆盖已识别的 10 项交互、视觉、数据链路与视图层级收敛问题。
> 相关总纲见 [workbench-layout-spec.md](file:///e:/Projects/rust/codegraph/docs/workbench-layout-spec.md)。

---

## 一、设计总原则：骨架统一，语义各自表达

* **物理主视图（分层架构 `ArchView`）**：按 `工作区 / 包 / 目录 / 文件` 组织，回答「代码在磁盘与依赖树里怎么分层」。
* **逻辑主视图（业务域边界 `DomainGovernanceView`）**：按 `业务域（Domain） / 四角色文件边界 / 域内类型模型` 组织，回答「代码按业务职责怎么划分边界、是否越界或泄露」。
* **统一约定**：两个视图承担同等级别的“主视图”职责，因此在**面包屑导航、左栏结构、卡片操作职责分离、精简度量符号、悬停 Tips、边交互与右侧三层证据树**上必须遵循同一套操作契约；仅在卡片颜色/标签、四角色分区、四态规则叠加与「域审计」Tab 上保留各自的业务语义。

---

## 二、10 项问题与目标形态规格

### 1 & 7. 上下文面包屑导航统一（含全景根项与格式）

* **现状问题**：全景态下面包屑整栏消失；进入聚焦态后出现 `← 全部域`，与 `ArchView` 的 `全部 / crates` 样式不一致。
* **目标规格**：
  * 统一使用 `ViewShell` 的 `ViewContextPath`，**禁止**手写 `←` 返回箭头。
  * **L1（全景态）**：始终显示当前根路径 `全部域`（不可点击，标记 `current: true`）。
  * **L2（单域四角色文件边界态）**：显示 `全部域 / <域名称>`（`全部域` 可点击退回 L1）。在 L2 内对文件卡片执行 `+ / −` 原地展开属于同画布下钻，不额外改变顶栏面包屑。

### 2. 卡片点击与下钻按钮职责分离

* **现状问题**：`DomainCard` 点击标题直接触发 `onFocus()` 下钻，想在右侧看域详情还要另找卡片空白处点击；卡片右上角缺少明确的下钻按钮。
* **目标规格**：
  * **点击卡片主体或标题**：统一为**选中节点**，在右侧 `RightInspector` 展示该域（或文件/Dock）的详情，**不触发页面跳转**。
  * **卡片右上角操作按钮**：提供独立的下钻按钮（与 `ArchNodeCard` 右上角 `+ / −` 同位同风格，可用 `+` 或 `↗` 图标，带 `title="展开/聚焦该域的四角色文件边界"`，双击卡片也可作为快捷聚焦）。

### 3. 主视图展开模型定位

* **现状问题**：`ArchView` 是同画布内嵌容器展开（保留跨层连线），`DomainGovernanceView` 是两层切换画布（聚焦后清空全景，只画单域四列）。
* **目标规格（两步走）**：
  * **近期目标（保持两层切换画布但统一入口）**：保留 L1 全景 ↔ L2 聚焦单域四列分区（避免多个四列容器同时在主画布展开造成 ELK 拥挤），但通过第 2 条的**统一右上角下钻按钮 + 三段面包屑**消除操作割裂感。
  * **可选增强**：支持在 L1 主画布上“原地单域展开”（仅将当前激活域替换为四列容器、其余域保留折叠卡片并维持域间连线）；仅当域数与文件数在预算内开启。

### 4. 精简度量符号与紧凑数字

* **现状问题**：`DomainCard` 和 `DomainFrame` 手写 `{count} 文件`、`{loc} LOC`，大数字未压缩（如 `65963 LOC`），与 `ArchView` 的极简图标风格不一致。
* **目标规格**：
  * 抽出共享组件（如 `<NodeMetricChips>`），供 `ArchView`、`DomainGovernanceView`、`DomainView` 共用：
    * 文件数：`[极简文件 SVG 图标] + 数字`；
    * 代码行数：`[极简代码行 SVG 图标] + formatCompactCount(loc)`（如 `66.0k`）；
  * 全部使用 `tabular` 等宽数字对齐。

### 5. 完整悬停 Tips 提示体系

* **现状问题**：卡片徽章与指标缺少通俗解释，悬停域间边缺少富内容提示卡片。
* **目标规格**：
  * **卡片指标与徽章 Tips**：
    * `开放底座 / 闭合域`：说明两者的依赖允许原则；
    * `文件图标 / 代码行图标`：悬停显示精确数值（如 `25 个文件`、`27,509 行代码`）；
    * `泄露 N`：悬停说明「外部域直接引用了该域的 `Internal` 实现文件，绕过了 `ExportedApi` 门面」；
    * `置信度条 / 熵 / 胖 N`：用通俗白话解释含义与阈值；
    * `DOCK`：解释「高扇入公共底座（SharedKernel / SharedContract / Infra），允许被业务域直接依赖」。
  * **边悬停 Tooltip（遵循 [workbench-layout-spec.md §5](file:///e:/Projects/rust/codegraph/docs/workbench-layout-spec.md)）**：
    * 展示 `源域 → 目标域`、规则态（`✓ 一致` / `⚠ 越界` / `○ 缺失` / `？未覆盖`）、是否成环（`↺ 域间循环 #k`）、`涉及 N 组文件 · 共 M 处引用`、关系类型分布（`导入`/`调用`/`引用` 等）及一句话定性结论。

### 6. 右侧边证据链路完全统一

* **现状问题**：`ArchView` 点击边调用 `contributing` 拉取完整三层证据树；`DomainGovernanceView` 只把采样 `sample_callsites` 传给 `chooseEdge`，缺少文件对分组、类型分布芯片、全量引用列表。
* **目标规格**：
  * 域间边（`L1`）与域内文件边（`L2`）点击后，**统一走 `contributing` 证据树链路**，在 `RightInspector` 中渲染相同的三层树（`域/模块对 → 文件对 → 具体引用点`）、关系类型筛选芯片、置信度标识（`精确` / `启发式`）、定性提示和下方源码预览。
  * 业务域独有的**「域审计（`DomainAuditQueue`）」保留为右侧栏第二个 Tab**，与「检视（节点/边/源码）」Tab 并列而不互相干扰。

### 8. 废止平行跳转的「领域类型下钻」，改为 L2 文件卡片原地 `+ / −` 展开内部类型

* **现状问题**：此前把旧 `DomainView`（整域类型关系图）挂在 L2 右上角作为跳转入口，本质上是两张平行视图互跳——点进去后 L2 的四角色列与文件卡片瞬间消失，丢失了「业务域 → 文件 → 文件内部类型」的父子细拆关系，造成强烈割裂感。
* **目标规格（与物理 `ArchView` 100% 同构的逐级展开模型）**：
  * **树状粒度统一**：
    * 物理视图（`ArchView`）：`工作区/包` → `目录` → `文件`（同画布 `+ / −` 容器展开）；
    * 逻辑视图（`DomainGovernanceView`）：`全部域（L1）` → `单域四角色文件边界（L2）` → `文件内类型/关键符号（L3）`。
  * **L2 取消右上角整域跳转按钮**：`DomainGovernanceView` L2 右上角不再放「查看类型模型 →」或「文件边界 | 类型模型」切换条。
  * **L2 文件卡片 `+ / −` 原地容器展开**：
    * 每张 `DomainFileCard` 右上角提供与 `ArchNodeCard` 一致的 `+ / −` 按钮（支持双击文件卡片快捷切换）；
    * **收起态（默认）**：紧凑文件卡片（角色徽章、来源徽章、路径、置信度条、熵/泄露标记）；
    * **展开态（点 `+` 后）**：该文件卡片**原地变为父容器框**，保留其在四角色列中的位置，内部列出该文件定义的类型（`struct / enum / trait / class` 及 DDD 角色徽章）与关键入口符号，**周边未展开的文件卡片及跨文件连线全部保留**；若两个已展开文件的内部符号之间存在直接引用/字段/实现边，则在容器内部节点之间精准连线。
    * **展开容器内部布局与降噪规范（硬性）**：
      * **禁止前端硬编码单列纵向堆叠坐标与中心上下直连**（避免超长竖条与 `字段 ×N` 标签压住卡片文字）；
      * **必须走 ELK 复合子图（Compound Node）自动布局**：将展开后的文件节点作为 ELK 复合父容器，容器内部的类型/符号子节点及同文件内部边一并交由 ELK 计算二维/分层坐标与正交走线通道（容器尺寸由 ELK 布局结果自适应撑开）；
      * **画布降噪折叠与函数过滤口径**：
        * **必须展开**：① 核心类型定义（`struct / enum / trait / interface / class`）；② 确实**参与跨文件连线**或带**对外入口标记（`Entrypoint`）**的函数（用于非 OOP 模块兜底、精确锚定跨文件调用/泄露是由哪个函数发起或承接，以及识别职责过载的胖文件）；
        * **默认折叠（不画成卡片）**：既不是类型、又没有任何跨文件连线的**纯内部私有/辅助函数**（如内部 helper），一律收起为容器底部一行摘要（如 `其余 N 个内部符号`），避免把结构图变成代码大纲清单；完整符号列表由左栏大纲与右栏源码面板承担。
  * **旧 `DomainView` 的定位**：从「业务领域与治理」主菜单移除，不再作为业务域下钻层级；仅在无 `karta.arch.toml` 的仓库中，作为物理 `ArchView` 选中目录时的补充查看入口。

### 9. 左侧边栏与导航统一（公共树形大纲 + 投影与降噪，禁止复制两套）

* **现状问题**：
  1. `LeftSidebar.tsx` 将 `DomainGovernanceView` 归为非结构视图，强行拆出「当前筛选 / 目录大纲」两个 Tab；
  2. 物理目录树（`LeftSidebar.tsx` `renderNode`）与业务域大纲（`DomainOutline.tsx`）分别实现了一套列表/树代码，存在“再加一个导航就又复制一份”的隐患。
* **目标规格**：
  * **抽离公共树形导航组件 `<SidebarTreeOutline>`**：物理「目录大纲」与逻辑「业务域大纲」**必须共用同一套树形大纲组件**（同一套缩进、折叠箭头 `▸/▾`、选中态、计数数字、右侧 `+ / −` 展开/聚焦按钮、底部独立分组折叠区），**严禁**为领域视图另起炉灶复制样式与交互逻辑。
  * **业务域大纲层级（与画布 1:1 联动）**：
    * **L1（域）**：每个域节点支持 `▸/▾` 展开查看域内文件，单击名称在右侧检视该域，点击右侧 `+` / `↗` 聚焦进入 L2；
    * **L2（单域聚焦）**：当前聚焦域在左侧大纲自动展开其下属文件列表（可按四角色分组），点击文件在画布高亮并定位右侧源码/五信号证据，文件行右侧同步支持 `+ / −` 联动文件卡片原地展开内部类型；
    * 共享 Dock 作为独立折叠分组挂在大纲底部（与物理大纲的「无跨组连边」同位同样式）。
  * **下半区：投影与降噪** — 统一放置 `四态叠加`、`共享 Dock`、`隐藏测试`、`仅精确解析` 等开关，保持单一收口。

### 10. 子域视图（L2）补齐文件级连线 `file_edges`

* **现状问题**：[DomainGovernanceView.tsx:L499-L514](file:///e:/Projects/rust/codegraph/web/src/views/DomainGovernanceView.tsx#L499-L514) 已写好文件级连线渲染，但 Rust 后端与 WASM Worker 尚未输出 `file_edges`，导致 L2 四列卡片没有任何连线。
* **目标规格**：
  * 后端 `compute_domains_with_spec` 在投影产物中真实填充 `file_edges`（当前聚焦域或全仓域内文件对之间的聚合依赖：`src`、`dst`、`ref_count`、`relations` 及跨角色越界标记，如 `Entrypoint → DataAccess` 直连或反向依赖）。
  * 前端 L2 画布移除“待后端提供 `file_edges`”占位警告，按真实边绘制四列间的横向/跨层正交路由连线：
    * 正常逐层向右依赖：中性/主色调实线；
    * 逆向或跳层直连（如 `Entrypoint` 直连 `DataAccess`）：高亮提示并支持悬停/点击进右侧三层证据树核查源码。
  * **预算控制**：单域文件过多时按 `max_edges` 预算截断并在顶栏 Banner 明确提示（遵循 `AGENTS.md` 硬约束 #5）。

### 11. 公共画布舞台与左下角控制岛统一（禁止各视图私自实现舞台）

* **现状问题**：`ArchView` 与 `DomainGovernanceView` 各自拼装 `<ReactFlow>` 舞台和 `FlowCanvasControlIsland` 传参，导致左下角工具条出现差异（`ArchView` 是 `[- % +] | [⊡] | [TB/LR] | [重置布局]`；`DomainGovernanceView` 传了 `showFit={false}` 并把右侧按钮改名成 `适配视图`，拖乱节点后没有「重置布局」）。
* **目标规格**：
  * **抽离公共画布舞台组件 `<GraphStage>`**（封装 `<ReactFlow>`、`Background`、`CanvasLegend`、宽画布 `MiniMap`、`useSpacePan`、`LayoutFitController` 与 `FlowCanvasControlIsland`）：
    * `ArchView`、`DomainGovernanceView` 及其他图画布视图**必须复用 `<GraphStage>`**，不得在视图文件内各写一套 `<ReactFlow>` 与控制岛传参。
  * **左下角控制岛契约固定**：所有图画布视图左下角统一为 **`[- 百分比 +] | [⊡ 适配视图] | [方向切换] | [重置布局]`**（`onReset={interaction.resetLayout}`、`canReset={interaction.canReset}`），**禁止**视图私自隐藏 `⊡` 或把「重置布局」改名成「适配视图」。

---

## 三、分步执行清单（严格按序落地，禁止自由发挥）

> **执行纪律**：
> 1. 严格按 **Step 1 → Step 2 → Step 3 → Step 4** 顺序执行，每完成一步必须先跑通对应验收命令并汇报结果，未通过前不准进入下一步；
> 2. **工程复用硬约束**：严禁为单一视图复制粘贴舞台、导航树或度量卡片；所有通用 UI 必须先下沉到 `web/src/components/` 公共组件，再由 `ArchView` 与 `DomainGovernanceView` 共同消费；
> 3. 注：`NodeMetricChips`、域内 `file_edges`、域边 `contributing` 证据树等已落地的能力须保持不动，不得回退。

### Step 1：抽离并统一公共画布舞台 `<GraphStage>`
1. **新建** `web/src/components/GraphStage.tsx`：
   * 封装 `<ReactFlow>` 通用配置（`Background`、`CanvasLegend`、宽画布 `MiniMap`、`useSpacePan`、`LayoutFitController`、`FlowCanvasControlIsland`）。
   * 强制统一左下角控制岛 `FlowCanvasControlIsland`：
     * **默认且固定**展示：`[- 百分比 +] | [⊡ 适配视图] | [方向切换（有传 direction 时）] | [重置布局]`；
     * **强制接收** `onReset={interaction.resetLayout}`、`canReset={interaction.canReset}`、`fitPadding={0.12}`。
2. **改造消费方**：
   * `web/src/views/ArchView.tsx` 改用 `<GraphStage>`；
   * `web/src/views/DomainGovernanceView.tsx` 改用 `<GraphStage>`，**删除** `showFit={false}` 与 `resetLabel="适配视图"`，改为和其他视图一致的 `onReset={interaction.resetLayout}` 与 `canReset={interaction.canReset}`。
3. **禁止事项**：
   * 禁止在 `ArchView.tsx` 或 `DomainGovernanceView.tsx` 各自手写 `<ReactFlow>`、`<Background>`、`MiniMap` 或 `FlowCanvasControlIsland`；
   * 禁止新增 `showFit={false}` 或自定义 `resetLabel`。
4. **Step 1 验收**：`pnpm --dir web build` 与 `pnpm --dir web test` 全部通过。

### Step 2：抽离并统一左侧公共树形导航 `<SidebarTreeOutline>`
1. **新建** `web/src/components/SidebarTreeOutline.tsx`：
   * 定义统一树节点结构（`id`、`label`、`count`、`selected`、`expanded`、`children`、`badge/alert`、`onSelect`、`onToggleFold`、`onToggleExpand`、`expandTitle`）及可选底部独立分组折叠区（物理「无跨组连边」与逻辑「共享 Dock」）。
   * 复用 `.outline-row` / `.tree-toggle` / `.outline-label` / `.outline-expand` 统一样式与缩进规则。
2. **改造消费方**：
   * `web/src/components/LeftSidebar.tsx` 的物理「目录大纲」改用 `<SidebarTreeOutline>`；
   * **移除**各自独立的树实现（清理 `web/src/components/DomainOutline.tsx` 重复样式与 DOM 结构，改为把 `DomainGovernanceView` 转成 `<SidebarTreeOutline>` 树节点的纯 adapter）：
     * L1（域）：支持 `▸/▾` 展开查看域内文件，单击名称在右栏查看域详情，右侧 `+ / ↗` 进入该域 L2；
     * L2（聚焦单域）：自动展开显示下属文件，点击文件在画布高亮并定位右栏源码/五信号证据；
     * 共享 Dock 放到底部独立折叠区。
3. **禁止事项**：
   * 禁止保留两套不同的 `.outline-*` 和 `.domain-outline-*` CSS 布局样式；
   * 禁止在 `domainUnificationContract.test.ts` 里写死组件源码字符串正则（如 `toContain("<DomainOutline")`），改用 `renderToStaticMarkup` 验证真实渲染与交互。
4. **Step 2 验收**：`pnpm --dir web build` 与 `pnpm --dir web test` 全部通过。

### Step 3：废除平行跳转的旧 `DomainView` L3，补齐后端「文件内类型/符号」投影
1. **后端新增按文件展开的符号与跨文件连线数据（`crates/karta-core` + `crates/karta-viz-server` + `crates/karta-viz-web`）**：
   * 在 `crates/karta-core/src/view/domain_engine/mod.rs` 为 `DomainFile`（或 `DomainGovernanceView` 新增 `file_symbols` / `symbol_edges`）提供单文件内部关键类型节点（`struct / enum / trait / class` 及其 DDD 角色）与关联边，保持确定性排序与预算上限；
   * 在 `karta-viz-server` 的 `/api/view/domains` 和 `karta-viz-web` 的 `domains()` 同步输出（遵循 `AGENTS.md` §3 依赖边界）。
2. **废除 L2 平行跳转入口**：
   * **移除** `DomainGovernanceView.tsx` L2 右上角的「查看类型模型 →」或「文件边界 | 类型模型」切换条；
   * **移除**顶栏 `navCategories.ts`「业务领域与治理」菜单中独立的「领域类型下钻」入口（仅保留物理 `ArchView` 目录选中时无 `karta.arch.toml` 兜底入口）。
3. **禁止事项**：
   * 禁止在 L2 面包屑外再加第三段 `/ 类型模型` 跳到 `DomainView`；
   * 禁止破坏 `karta-core` / `karta-viz-web` 的 `#![forbid(unsafe_code)]` 与零盘 I/O 约束。
4. **Step 3 验收**：
   * `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test --workspace` 通过；
   * 重编 `cargo build -p karta-cli` 并重启 `5173` 服务。

### Step 4：实现 L2 文件卡片 `+ / −` 原地容器展开（ELK 复合子图布局 + 默认降噪）
1. **前端布局与容器渲染（`web/src/layout/domainPartitionLayout.ts` + `web/src/views/DomainGovernanceView.tsx`）**：
   * 在 `DomainGovernanceView` 维护 `expandedFiles: Set<string>`（并与左栏 `<SidebarTreeOutline>` 文件行 `+ / −` 双向联动）；
   * 每张 `DomainFileCard` 右上角加上 `+ / −` 按钮（支持双击文件卡片切换）；
   * **ELK 复合子图布局（严禁前端硬写单列纵向堆叠坐标）**：
     * 展开态下，该文件在 ELK 输入图里作为**复合父容器节点**（保留在所属四角色列内），内部放入降噪后的子卡片（类型定义 + 参与跨文件连线/入口的函数）以及同文件内部边，由 ELK 自动计算容器内节点二维/分层坐标、正交走线通道与容器宽高，彻底避免拉成超长竖条和 `字段 ×N` 压字；
     * 无跨文件连线的孤立辅助函数默认收成容器底部一行折叠提示（可按需展开全部）；
     * 未展开文件保持紧凑卡片，跨文件连线完整保留（若两端文件都已展开，连线直接落到内部对应类型/符号节点）。
2. **Step 4 端到端验收**：
   * `pnpm --dir web build` 与 `pnpm --dir web test` 通过；
   * 在 `http://127.0.0.1:5173`（及 `demo-shop`）实测并截图验证：
     1. 物理「分层架构」与逻辑「业务域边界」的左栏树大纲、左下角工具条完全一致；
     2. 在 L2 聚焦「命令行入口」，点击 `main.rs` 的 `+`，文件卡片通过 ELK 复合子图自然横向/分层展开（非超长单列竖条，内部 `字段 ×N` 连线不压字），周边文件卡片与跨文件连线均保留；
     3. 浏览器控制台 0 报错。
