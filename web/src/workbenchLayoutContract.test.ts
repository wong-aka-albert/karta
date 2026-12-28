import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const src = (path: string) => fileURLToPath(new URL(`./${path}`, import.meta.url));
const read = (path: string) => readFileSync(src(path), "utf8");
const stripComments = (source: string) => source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");

const VIEW_FILES = [
  "arch/ArchView.tsx",
  "dsm/DsmView.tsx",
  "contracts/ContractsView.tsx",
  "data-model/DataModelView.tsx",
  "events/EventsView.tsx",
  "explore/ButterflyView.tsx",
  "domains/DomainGovernanceView.tsx",
  "domains/TreemapView.tsx",
  "domains/DomainAlignmentView.tsx",
  "flow/FlowView.tsx",
] as const;

/** 取每个视图 summaryPill 的定义/传参片段，用于守卫画布头右槽只承载公共指标胶囊。 */
function summaryPillRegions(source: string): string[] {
  const regions: string[] = [];
  for (const match of source.matchAll(/(?:const\s+summaryPill\s*=\s*|summaryPill=\{)/g)) {
    const start = (match.index ?? 0) + match[0].length;
    if (match[0].includes("const")) {
      let depth = 0;
      let end = source.length;
      for (let index = start; index < source.length; index += 1) {
        const ch = source[index];
        if (ch === "(") depth += 1;
        else if (ch === ")") depth -= 1;
        else if (ch === ";" && depth <= 1) { end = index; break; }
      }
      regions.push(source.slice(start, end));
      continue;
    }
    let depth = 1;
    let end = start;
    for (; end < source.length; end += 1) {
      if (source[end] === "{") depth += 1;
      else if (source[end] === "}") {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    regions.push(source.slice(start, end));
  }
  // 也解析 `{ summaryPill: summaryPopover }` 这类通过局部变量传入的别名定义。
  const names = new Set<string>();
  for (const match of source.matchAll(/summaryPill\s*[:=]\s*\{?\s*([A-Za-z_$][\w$]*)/g)) names.add(match[1]!);
  for (const name of names) {
    if (name === "summaryPill") continue;
    const declaration = new RegExp(`const\\s+${name}\\s*=\\s*`).exec(source);
    if (!declaration) continue;
    const start = declaration.index + declaration[0].length;
    const end = source.indexOf(";\n", start);
    regions.push(source.slice(start, end === -1 ? source.length : end));
  }
  return regions;
}

function productionSources(directory: string, prefix = ""): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const relative = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) files.push(...productionSources(`${directory}/${entry.name}`, relative));
    else if (/\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) files.push(relative);
  }
  return files;
}

describe("工作台重建后的布局契约", () => {
  it("十个平级主视图都使用唯一 ViewShell", () => {
    for (const file of VIEW_FILES) {
      const source = stripComments(read(`views/${file}`));
      expect(source, file).toContain("<ViewShell");
      expect(source, file).toContain("components/shell/ViewShell");
    }
  });

  it("App 只按 ViewKind 消费 { left, canvas, right }，不含旧三合一入口或私有视图分支", () => {
    const app = read("App.tsx");
    expect(app).toContain("VIEW_MODULES[recipe.view]");
    expect(app).toContain("explorer={slots.left}");
    expect(app).toContain("{slots.canvas}");
    expect(app).toContain("detail={slots.right}");
    for (const retired of ["LeftSidebar", "RightInspector", "BoundaryView", "boundaryMode", '"boundaries"']) {
      expect(app).not.toContain(retired);
    }
    expect(app).toContain("<LeftShell");
    expect(app).toContain("<RightShell");
  });

  it("LeftShell 与 RightShell 不读取 Recipe，也不按视图拼私有表单", () => {
    for (const file of ["components/shell/LeftShell.tsx", "components/shell/RightShell.tsx"]) {
      const source = stripComments(read(file));
      expect(source).not.toContain("ViewRecipe");
      expect(source).not.toMatch(/switch\s*\(/);
      expect(source).not.toContain("boundaryMode");
    }
    const evidence = read("components/panels/SourceEvidencePanel.tsx");
    for (const old of ["auditPanel", "auditLabel", "defaultMainTab", "auditFocusToken"]) {
      expect(evidence).not.toContain(old);
    }
  });

  it("registry 覆盖十个视图，专用档案由视图自己提供", () => {
    const registry = read("views/registry/index.tsx");
    for (const key of [
      "architecture", "dsm", "contracts", "data_model", "events", "butterfly",
      "domain_governance", "treemap", "alignment", "flow",
    ]) expect(registry).toMatch(new RegExp(`\\b${key}[,:]`));
    for (const label of ["全景摘要", "分组档案", "接口档案", "表档案", "通道档案", "规则审计", "错放明细"]) {
      expect(registry).toContain(`label: "${label}"`);
    }
    expect(registry).toContain("label: detailLabel");
    expect(registry).toContain("pinnedEndpointInContractGroup");
    expect(registry).toContain("label: \"分组档案\"");
    expect(registry).not.toContain("BoundaryView");
  });

  it("所有视图不再手写第二套工具栏、ReactFlow Controls 或旧跨边界调度", () => {
    const files = productionSources(src("views"));
    for (const file of files) {
      const source = stripComments(read(`views/${file}`));
      for (const token of [
        "business-toolbar", "dsm-toolbar", "treemap-toolbar", "arch-breadcrumb",
        "domain-alignment-toolbar", "domain-toolbar", "treemap-crumb-bar", "BoundaryView",
      ]) expect(source, `${file}: ${token}`).not.toContain(token);
      expect(source, file).not.toMatch(/<Controls\b/);
      expect(source, file).not.toMatch(/<button[^>]*className="[^"]*(?:panel-close|bar-close)/);
    }
  });

  it("自治控件使用规格文案，不暴露机器参数和研发黑话", () => {
    const files = [
      ...productionSources(src("views/controls")).map((file) => `views/controls/${file}`),
      "views/contracts/ContractsControls.tsx",
      "views/data-model/DataModelControls.tsx",
      "views/events/EventsControls.tsx",
    ];
    for (const file of files) {
      const source = stripComments(read(file));
      for (const forbidden of [
        "Direct / Indirect", "Type / Trait", "仅 calls", "ICFG", "四态叠加", "共享 Dock",
        "样本策略", "端点上限", "表上限", "通道上限", 'label="作用域"', 'label="焦点表"', 'label="主题前缀"',
      ]) expect(source, `${file}: ${forbidden}`).not.toContain(forbidden);
    }
    expect(read("views/controls/DsmControls.tsx")).toContain("包含间接依赖");
    expect(read("views/controls/ButterflyControls.tsx")).toContain("仅类型与继承关系");
    expect(read("views/controls/FlowControls.tsx")).toContain("调用展开深度");
    expect(read("views/controls/DomainControls.tsx")).toContain("显示公共基础层");
  });

  it("契约、数据、事件都有非空目录和专属档案，而不是中栏四栏布局", () => {
    for (const [controls, dossier] of [
      ["data-model/DataModelControls.tsx", "data-model/TableDossierPanel.tsx"],
      ["events/EventsControls.tsx", "events/ChannelDossierPanel.tsx"],
    ] as const) {
      const left = read(`views/${controls}`);
      const right = read(`views/${dossier}`);
      expect(left).toContain("解析选项");
      expect(left).toContain('type="text"');
      expect(right.length).toBeGreaterThan(1000);
    }

    // contractsDiagnostic 是带 index barrel 的内聚目录；契约断言直接读真实职责模块，不读只有 re-export 的 index。
    const diagnosticDir = "views/contracts/contractsDiagnostic";
    const moduleNames = [
      "catalog.ts", "navigation.ts", "flow.ts", "Outline.tsx",
      "EndpointDossier.tsx", "OverviewDossier.tsx", "GroupDossier.tsx", "DossierPanel.tsx", "index.ts",
    ] as const;
    const moduleSources = moduleNames.map((name) => read(`${diagnosticDir}/${name}`));
    expect(moduleSources.every((source) => source.length > 100)).toBe(true);

    const controlsSource = read("views/contracts/ContractsControls.tsx");
    const outlineSource = stripComments(read(`${diagnosticDir}/Outline.tsx`));
    const endpointDossier = read(`${diagnosticDir}/EndpointDossier.tsx`);
    const groupDossier = read(`${diagnosticDir}/GroupDossier.tsx`);
    const overviewDossier = read(`${diagnosticDir}/OverviewDossier.tsx`);
    const panelSource = stripComments(read(`${diagnosticDir}/DossierPanel.tsx`));
    expect(controlsSource + outlineSource).toContain("解析选项");
    expect(outlineSource).toContain('type="text"');
    expect(outlineSource).toContain("contracts-outline-tree");
    expect(outlineSource).not.toContain("当前仅看单组");
    expect(endpointDossier.length).toBeGreaterThan(1000);
    expect(groupDossier).toContain('aria-label="分组档案"');
    expect(overviewDossier).toContain('aria-label="全景摘要"');
    // L1 右栏只留 2×2 健康摘要 + 异常与待核查，不再复读中栏/左栏的模块耦合与分组清单。
    expect(overviewDossier).not.toContain("模块耦合");
    expect(overviewDossier).not.toContain("全景分组清单");
    expect(overviewDossier).not.toContain("contract-overview-coupling");
    expect(overviewDossier).not.toContain("contract-overview-group-list");
    expect(overviewDossier.indexOf("全仓健康摘要")).toBeLessThan(overviewDossier.indexOf("异常与待核查"));
    expect(panelSource).toContain('recipe.contractDisplay === "overview"');
    expect(panelSource).toContain('recipe.contractDisplay === "group"');

    for (const file of ["contracts/ContractsView.tsx", "data-model/DataModelView.tsx", "events/EventsView.tsx"]) {
      const canvas = read(`views/${file}`);
      expect(canvas).not.toContain("ContractsOutline");
      expect(canvas).not.toContain("DossierPanel");
    }
  });

  it("顶栏固定四组工具，空资产只有真实零才标灰", () => {
    const topbar = stripComments(read("components/shell/TopBar.tsx"));
    for (const token of ["<ExportMenu", "theme-toggle", 'className="command-button"', "panel-toggles", "assetCounts"]) {
      expect(topbar).toContain(token);
    }
    for (const old of ["GraphHealthPanel", "more-toggle", "onGitDiffImpact", "onCopyRecipe", "onImportRecipe"]) {
      expect(topbar).not.toContain(old);
    }
    const menu = read("components/shell/CategoryMenu.tsx");
    expect(menu).toContain("assetCounts[view] === 0");
    expect(menu).toContain('empty ? " (0)"');
    expect(menu).not.toContain("disabled={empty}");
  });

  it("契约 L1 卡片网格与 L2/L3 共享 GraphStage，三层面包屑与 BFS 职责分离", () => {
    const contracts = stripComments(read("views/contracts/ContractsView.tsx"));
    const localStart = contracts.indexOf("function ContractLocalFlowPanel");
    const localEnd = contracts.indexOf("function ContractOverviewStage");
    const groupStart = contracts.indexOf("function ContractGroupStage");
    const groupEnd = contracts.indexOf("export interface ContractsViewProps");
    expect(localStart).toBeGreaterThan(-1);
    expect(localEnd).toBeGreaterThan(localStart);
    expect(groupStart).toBeGreaterThan(localEnd);
    expect(groupEnd).toBeGreaterThan(groupStart);
    const local = contracts.slice(localStart, localEnd);
    const group = contracts.slice(groupStart, groupEnd);
    // L3 初始 fit 下限单独收口：对称四段分区后真实 Halo posts（13 节点含独立处理方）完整适配约 0.295，
    // 0.3 下限下 0.3×2206≈662px ≤ 776px 中栏宽仍全图可见，minZoom 仍为 0.3；L2 保持 0.8。
    const l3FitMinZoom = Number(contracts.match(/export const CONTRACT_DEFINITION_FIT_MIN_ZOOM = ([0-9.]+);/)?.[1]);
    expect(l3FitMinZoom).toBe(0.3);
    expect(l3FitMinZoom).toBeGreaterThan(0);
    expect(l3FitMinZoom).toBeLessThan(0.4);
    expect(local).toContain("fitMinZoom={CONTRACT_DEFINITION_FIT_MIN_ZOOM}");
    expect(local).not.toContain("fitMinZoom={0.8}");
    expect(local).toContain("fitPadding={0.08}");
    expect(local).toContain("minZoom={0.3}");
    expect(local).toContain("fitIdentity={fitIdentity}");
    expect(group).toContain("fitMinZoom={0.8}");
    expect(group).not.toContain("CONTRACT_DEFINITION_FIT_MIN_ZOOM");
    expect(local).toContain("buildContractDefinitionModel(endpoint)");
    expect(local).toContain("contractFlowLayoutGraph(model.flow, endpoint)");
    expect(local).toContain("contractFlowEdgeLinks(flowEdge)");
    // 彻底移除 mergedHandler 特例：画布直接消费 display 的全部真实节点与真实边（仅入参 DTO 边反向）。
    expect(local).toContain("const display = model.display");
    expect(local).toContain("contractDefinitionEdgePresentation(flowEdge, endpoint, display.nodes)");
    expect(local).toContain("contractFlowEvidenceTitle(flowEdge, display.nodes, presentation.label)");
    expect(local).toContain("display.nodes.flatMap((flowNode) =>");
    expect(local).toContain("display.edges.flatMap((flowEdge, index) =>");
    expect(local).not.toContain("mergedHandler");
    expect(contracts).not.toContain("mergedHandler");
    expect(contracts).not.toContain("mergedHandlerId");
    expect(contracts).not.toContain("contract-handler-location");
    expect(contracts).not.toContain("contract-handler-head");
    expect(contracts).not.toContain("contract-handler-name");
    expect(contracts).not.toContain("contract-merged-handler");
    expect(contracts).not.toContain("block.handlerName");
    expect(local).toContain("miniMap={display.nodes.length > 12}");
    expect(local).not.toContain("miniMap={nodes.length");
    expect(local).not.toContain("contractDefinitionEdgePresentation(flowEdge, endpoint, model.nodes)");
    expect(local).toContain("presentation.label");
    expect(local).not.toContain("endpoint.flow.nodes");
    expect(local).not.toContain("endpoint.flow.edges");
    expect(local).toContain("CONTRACT_DEFINITION_LEGEND_ITEMS");

    // L3 主卡视觉减法：无框架注入 UI/英文叠词/DTO 英文角色代码/表英文眉标；
    // 主卡无不可点击的 handler 头部/位置，raw fallback 只带简洁「签名」标题。
    expect(contracts).not.toContain("injectedPorts");
    expect(contracts).not.toContain("is-injected");
    expect(contracts).not.toContain("INJECT");
    expect(contracts).not.toContain("HTTP CONTRACT");
    expect(contracts).not.toContain("CLIENT INPUT");
    expect(contracts).not.toContain("RAW SIGNATURE");
    expect(contracts).not.toContain("服务端注入");
    expect(contracts).not.toContain("DATA TABLE");
    expect(contracts).not.toContain("contract-dto-role-code");
    expect(contracts).not.toContain("contractDtoRoleCode");
    expect(contracts).toContain("数据表");
    expect(contracts).toContain("contract-handler-raw");
    expect(contracts).toContain('<span className="contract-io-label">签名</span>');
    expect(contracts).toContain("contract-raw-signature");
    expect(contracts).toContain("port.sourceLabel");
    expect(contracts).not.toContain("port.extractorCode");

    // 展示模型纯函数：保留全部真实节点与边（含每个独立 handler 与 handled_by），不造 handler 合并字段；
    // 仅入参 references+request 边反转，其余真实边保持 src/dst。
    const definitionSource = stripComments(read("views/contracts/contractsDiagnostic/contractDefinition.ts"));
    expect(definitionSource).toContain("export function buildContractDefinitionDisplay(");
    expect(definitionSource).toContain("export interface ContractDefinitionDisplayModel");
    expect(definitionSource).toContain("display: ContractDefinitionDisplayModel");
    expect(definitionSource).toContain('edge.relation === "references"');
    expect(definitionSource).toContain('edge.contract_role === "request"');
    expect(definitionSource).toContain("{ ...edge, src: edge.dst, dst: edge.src }");
    expect(definitionSource).toContain('const handlers = normalized.nodes.filter((node) => node.role === "handler")');
    expect(definitionSource).toContain("const displayNodes = normalized.nodes.map((node) => ({ ...node }));");
    expect(definitionSource).toContain("handlerIds,");
    expect(definitionSource).toContain("handlerCount: handlers.length");
    for (const forbidden of [
      "mergedHandler", "mergedHandlerId", "merged_handler", "contract-merged-handler",
      "handlerCount === 1", 'edge.relation === "handled_by"', '.filter((node) => node.role !== "handler")',
    ]) {
      expect(definitionSource, `contractDefinition 不应包含旧约简逻辑 ${forbidden}`).not.toContain(forbidden);
    }
    const flowSource = stripComments(read("views/contracts/contractsDiagnostic/flow.ts"));
    for (const token of [
      '"elk.partitioning.activate": "true"',
      '"elk.separateConnectedComponents": "false"',
      '"elk.layered.considerModelOrder.strategy": "PREFER_NODES"',
      '"elk.layered.considerModelOrder.components": "MODEL_ORDER"',
      '"elk.layered.crossingMinimization.forceNodeModelOrder": "true"',
      '"elk.layered.spacing.nodeNodeBetweenLayers": "84"',
      '"elk.partitioning.partition": String(rankByZone.get(placement.zone) ?? 0)',
      'if (node.role === "handler") return { ...base, zone: "right1" as const, band: "lower" as const };',
      "buildContractDefinitionDisplay(normalized, endpoint?.id)",
    ]) {
      expect(flowSource).toContain(token);
    }
    expect(flowSource).not.toContain('"elk.layered.layering.layerConstraint": "LAST"');
    expect(flowSource).not.toContain("layerConstraint");
    expect(flowSource).not.toContain("mergedHandler");
    expect(local).not.toContain("pathEdgeFromFlowEdge(flowEdge)");
    expect(contracts).toContain("contractEndpointDefinition(node, endpoint)");
    expect(contracts).toContain("contractFlowDigestView(node)");
    expect(contracts).toContain("contractFlowNodeRoleLabel(node)");
    expect(contracts).toContain("contractFlowNodeLocationText(endpoint, node)");
    expect(contracts).toContain("contractFlowCallerCallSite(endpoint, flowNode)");
    expect((contracts.match(/<DirectedHandles \/>/g) ?? []).length).toBeGreaterThanOrEqual(2);
    expect(contracts).not.toMatch(/<Handle\b/);
    expect(contracts).not.toMatch(/Position\.(?:Left|Right|Top|Bottom)/);
    expect(local).toContain("<GraphStage");
    expect(local).toContain("layoutDirection={{ direction, onToggle: toggleDirection }}");
    expect(local).not.toContain("onToggleDirection=");
    expect(group).toContain("<GraphStage");
    expect(group).toContain("layoutDirection={{ direction, onToggle: toggleDirection }}");
    expect(group).not.toContain("onToggleDirection=");
    expect(group).toContain("contractGroupConnectedIds(model, activeFocusId)");
    expect(group).toContain("contractGroupActiveFocusId(model, hoverNodeId, pinnedNodeId)");
    expect(contracts).toContain("hoverNodeId ?? pinnedNodeId");
    expect(group).not.toContain("contract-group-column-heads");
    expect(contracts).not.toContain("contract-group-column-heads");
    expect(contracts).not.toContain("同组接口");
    expect(group).toContain("onNodeDoubleClick");
    expect(group).toContain("onClearPinnedNode");
    expect(group).toContain("onInspectNode");
    expect(contracts).toContain("buildContractOverview(data, visibleEndpoints)");
    expect(contracts).toContain("buildContractGroupGraph(mergedGroupEndpoints)");
    expect(contracts).toContain("recipeForContractOverview(recipe)");
    expect(contracts).toContain("recipeForContractGroup(recipe, endpointGroup.group.id)");
    expect(contracts).not.toContain("buildContractTopology");
    expect(contracts).not.toContain("recipeAfterTopologyGroupClick");
    expect(contracts.match(/<GraphStage</g)).toHaveLength(2);

    const overviewModel = read("views/contracts/contractsTopology.ts");
    expect(overviewModel).toContain("export function buildContractOverview(");
    expect(overviewModel).not.toContain("ElkNode");
    expect(overviewModel).not.toContain("buildContractTopology");
  });

  it("数据与事件画布使用公共 GraphStage 和真实同代投影", () => {
    for (const file of ["data-model/DataModelView.tsx", "events/EventsView.tsx"]) {
      const source = stripComments(read(`views/${file}`));
      expect(source).toContain("<GraphStage");
      expect(source).not.toMatch(/<ReactFlow\b/);
      expect(source).not.toContain("useSpacePan");
      expect(source).toContain("fitIdentity");
      expect(source).toContain("layoutDirection={{ direction, onToggle: toggleDirection }}");
      expect(source).not.toContain("onToggleDirection=");
      expect(source).toContain("miniMap");
    }
    expect(read("views/data-model/DataModelView.tsx")).toContain("onDataData");
    expect(read("views/events/EventsView.tsx")).toContain("onEventsData");
  });

  it("GraphStage 保留公共清理、reset、fit 与控制器插槽", () => {
    const source = stripComments(read("components/shell/GraphStage.tsx"));
    const pane = source.slice(source.indexOf("onPaneClick={() =>"));
    expect(pane.indexOf("interaction.clearSelection()")).toBeLessThan(pane.indexOf("onPaneClick?.()"));
    expect(source).toContain("onReset: onReset ?? interaction.resetLayout");
    expect(source).toContain("hideReset ? {} :");
    expect(source).toContain("panOnDrag={[PRIMARY_MOUSE_BUTTON, MIDDLE_MOUSE_BUTTON]}");
    expect(source).toContain("zoomOnScroll");
    expect(source.match(/fitPadding={fitPadding}/g)).toHaveLength(2);
    expect(source).toContain("{ minZoom: fitMinZoom }");
    expect(source).toContain("{children}");
    expect(source).toContain("onNodeDoubleClick");
    expect(source).toContain("onNodeDoubleClick(node)");
    expect(source).toContain("GraphDirectionContext");
    expect(source).toContain("export function DirectedHandles(");
  });

  it("三栏标题均为 40px，右栏长内容不横向溢出", () => {
    const css = read("styles/workbench-layout.css");
    expect(css).toMatch(/\.view-header-row\s*\{[^}]*height:\s*40px/s);
    expect(css).toMatch(/\.left-sidebar \.panel-heading\s*\{[^}]*height:\s*40px/s);
    expect(css).toMatch(/\.right-inspector > \.panel-heading\s*\{[^}]*height:\s*40px/s);
    expect(css).toContain(".right-shell");
    expect(css).toMatch(/\.right-shell[^}]*min-width:\s*0[^}]*overflow-x:\s*hidden/s);
    const businessCss = read("styles/views-business.css");
    expect(businessCss).toContain(".contract-dossier {");
    expect(businessCss).not.toContain(".contracts-dossier {");
    for (const file of ["components/shell/ViewShell.tsx", "components/shell/LeftShell.tsx", "components/shell/RightShell.tsx"]) {
      expect(read(file)).toContain("<IconButton");
    }
  });

  it("契约三层样式具备 195px 自适应网格、语义 Token 卡片、链路联动与无旧 topo 死样式", () => {
    const businessCss = read("styles/views-business.css");
    const contractCss = read("views/contracts/contractsView.css");
    const combined = `${businessCss}\n${contractCss}`;

    expect(read("views/contracts/contractsDiagnostic/index.ts")).toContain('"../contractsView.css"');
    expect(contractCss).toMatch(
      /\.contract-overview-grid\s*\{[^}]*grid-template-columns:\s*repeat\(auto-fill,\s*minmax\(195px,\s*1fr\)\)/s,
    );
    for (const cls of [".contract-coupling-strip", ".contract-coupling-segment.is-current", ".contract-overview-clusters", ".contract-group-card.has-dangling"]) {
      expect(contractCss).toContain(cls);
    }
    expect(contractCss).toMatch(/\.contract-group-card\s*\{[^}]*min-width:\s*0/s);

    // L2 共享节点、BFS 全链路类与依赖方旧伪标签隔离；L3 角色卡与舞台零最小尺寸。
    for (const cls of [".contract-group-node.is-shared", ".contract-shared-label", ".is-in-chain", ".is-outside-chain", ".is-chain-focus", ".is-pinned-node", ".contract-endpoint-card-top", ".contract-endpoint-alert-badge", ".contract-locked-actions", ".contract-group-endpoint-open", ".contract-flow-node"]) {
      expect(contractCss).toContain(cls);
    }
    // L3 契约定义卡：主卡端口面板、DTO 角色徽标 / Schema 表 / 枚举胶囊、表列、测试 caller 中性标签与右栏角色分组。
    for (const cls of [
      ".contracts-local-graph .contract-flow-node.role-endpoint",
      ".contracts-local-graph .contract-io-port",
      ".contracts-local-graph .contract-port-extractor",
      ".contracts-local-graph .contract-output-port",
      ".contracts-local-graph .contract-schema-table",
      ".contracts-local-graph .contract-enum-variant",
      ".contracts-local-graph .contract-dto-role-badge",
      ".contracts-local-graph .contract-kind-badge.kind-struct",
      ".contracts-local-graph .contract-kind-badge.kind-enum",
      ".contracts-local-graph .contract-node-role-label.is-test",
      ".contracts-local-graph .contract-flow-node.role-caller.is-test-caller",
      ".contract-type-group.role-error .contract-type-group-label",
      ".contract-caller-group.is-test-group .contract-caller-group-title",
      ".contract-caller.is-test-caller .contract-test-tag",
    ]) {
      expect(contractCss).toContain(cls);
    }
    expect(contractCss).toMatch(/\.contracts-local-graph \.contract-schema-head,\s*\n\.contracts-local-graph \.contract-schema-row\s*\{[^}]*grid-template-columns:\s*minmax\(0, 42fr\) minmax\(0, 58fr\)/s);
    expect(contractCss).toMatch(/\.contracts-local-graph \.contract-io-port\s*\{[^}]*display:\s*flex/s);
    expect(contractCss).not.toContain(".contracts-local-graph .contract-flow-kv");
    expect(contractCss).not.toContain(".contracts-local-graph .contract-flow-field");
    expect(contractCss).toMatch(/\.contracts-local-graph \.contract-flow-node \.contract-flow-title\s*\{[^}]*white-space:\s*normal/s);
    expect(contractCss).toMatch(/\.contracts-local-graph \.contract-flow-node \.contract-flow-title\s*\{[^}]*overflow-wrap:\s*anywhere/s);
    expect(contractCss).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
    expect(contractCss).not.toContain("contract-group-column-heads");
    expect(contractCss).toMatch(/\.contract-group-endpoint-open\s*\{[^}]*flex:\s*0 0 26px/s);
    expect(contractCss).toMatch(/\.is-outside-chain\s*\{[^}]*opacity:\s*0\.22/s);
    expect(contractCss).toContain(".contracts-canvas .react-flow__node.edge-source::after");
    expect(contractCss).toContain("content: none !important");
    // 评审 CT-V3-M1/M3：中间分组段先限宽省略；L3 使用软节点聚焦避免雾化契约卡与 DTO。
    expect(contractCss).toContain(".contracts-view .view-context-path .view-context-item.contract-context-group");
    expect(contractCss).toContain("max-width: clamp(60px, 9vw, 132px)");
    expect(contractCss).toContain(".contracts-view .contract-context-group .view-context-link");
    expect(contractCss).toContain("text-overflow: ellipsis");
    expect(contractCss).not.toContain("contract-overview-coupling");
    expect(contractCss).not.toContain("contract-overview-group-list");
    const contractsSource = read("views/contracts/ContractsView.tsx");
    expect(contractsSource).toContain("useInteractiveGraph<FlowGraphNode, FlowGraphEdge>(baseNodes, baseEdges, null, { softNodeFocus: true })");
    expect(contractsSource).toContain("contractGroupContextLabel(endpointGroup.group.label, contractRoutePrefix)");
    expect(contractsSource).toContain('className: "contract-context-group"');
    expect(contractCss).toMatch(/\.contract-group-stage-canvas\s*\{[^}]*min-width:\s*0[^}]*min-height:\s*0/s);

    // 左栏双按钮、新 is-selected 精确选中与解析选项白底卡片（不污染 data-model/events 通用类）。
    for (const cls of [".contract-dir-fold", ".contract-tree-group-link", ".contract-tree-row.is-selected", ".contract-tree-head.is-active-group", ".contracts-group-by"]) {
      expect(contractCss).toContain(cls);
    }
    expect(contractCss).toMatch(/\.contracts-parse-options\s*\{[^}]*border:\s*1px\s+solid\s+var\(--border-subtle\)[^}]*background:\s*var\(--bg-card\)/s);
    expect(businessCss).toContain(".contract-tree-rows");
    expect(businessCss).toContain(".contract-signal-chip");
    expect(businessCss).toContain(".contract-field");

    // 右栏容器裁切与折行；语义 Token 替换全部规格点名的 rgba 与紫色。
    expect(businessCss).toMatch(/\.contract-dossier\s*\{[^}]*min-width:\s*0[^}]*overflow-x:\s*hidden/s);
    expect(contractCss).toContain(".contract-dossier-section");
    // L3 右栏不复读中栏 DTO；仅 L2 锁定态保留类型清单；锁定按钮文案为「单接口契约图 →」。
    const endpointDossierSource = stripComments(read("views/contracts/contractsDiagnostic/EndpointDossier.tsx"));
    expect(endpointDossierSource).toContain("const showTypeReferences = lockedInGroup === true;");
    expect(endpointDossierSource).toContain("lockedInGroup && typeGroups.length > 0");
    expect(endpointDossierSource).toContain("单接口契约图 →");
    expect(endpointDossierSource).not.toContain("单接口流向");
    expect(endpointDossierSource).toContain("hasSignatureSection");
    // 360px 右栏防裁切硬约束：动作容器可换行、按钮与状态标签不收缩、单行文案不截断。
    expect(contractCss).toMatch(/\.contract-dossier \.contract-dossier-actions\s*\{[^}]*flex-wrap:\s*wrap/s);
    expect(contractCss).toMatch(/\.contract-dossier \.contract-dossier-actions > \.contract-health-tag\s*\{[^}]*flex:\s*0 0 auto[^}]*flex-shrink:\s*0/s);
    expect(contractCss).toMatch(/\.contract-dossier \.contract-expand-flow\s*\{[^}]*flex:\s*0 0 auto[^}]*flex-shrink:\s*0[^}]*white-space:\s*nowrap/s);
    expect(contractCss).toMatch(/\.contract-locked-actions button\s*\{[^}]*flex:\s*0 0 auto[^}]*flex-shrink:\s*0[^}]*white-space:\s*nowrap/s);
    expect(contractCss).toMatch(/\.contract-locked-actions \.contract-locked-back\s*\{[^}]*flex:\s*0 0 auto/s);
    expect(contractCss).toMatch(/\.contract-locked-actions \.contract-locked-flow\s*\{[^}]*flex:\s*0 0 auto/s);
    // 旧单处理方约简的 handler 位置/头部类已从样式清除；raw fallback 签名块样式保留。
    for (const retired of [
      ".contract-handler-location", ".contract-merged-handler", ".contract-handler-head", ".contract-handler-name",
    ]) {
      expect(contractCss, `contractsView.css 不应保留旧类 ${retired}`).not.toContain(retired);
    }
    expect(contractCss).toContain(".contracts-local-graph .contract-handler-raw");
    expect(contractCss).toContain(".contracts-local-graph .contract-raw-signature");
    expect(contractCss).toContain("overflow-wrap: anywhere");
    for (const token of [
      "--accent-bg", "--accent-border",
      "--sem-trait-bg", "--sem-trait-border",
      "--sem-fn-bg", "--sem-fn-border",
      "--sem-risk-bg", "--sem-risk-border",
    ]) {
      expect(combined).toContain(`var(${token})`);
    }
    expect(combined).not.toMatch(/rgba\((?:200,\s*50,\s*38|15,\s*118,\s*110|180,\s*83,\s*9|124,\s*58,\s*237)/);
    expect(combined).not.toContain("#7c3aed");
    expect(contractCss).not.toContain("rgba(");

    // 旧拓扑节点/边死样式已清除（真实 TS/TSX 也已无引用）。
    expect(combined).not.toContain(".contract-topo-");
    expect(combined).not.toContain(".contract-topology");
    expect(combined).not.toContain(".contracts-topology");
  });

  it("新布局样式最后导入", () => {
    const imports = Array.from(read("styles.css").matchAll(/@import\s+"([^"]+)"/g)).map((match) => match[1]);
    expect(imports.at(-1)).toBe("./styles/workbench-layout.css");
  });

  it("契约 L3 生产源码与样式不再包含单处理方约简字段或旧 handler 头部/位置类", () => {
    const productionFiles = [
      ...productionSources(src("views/contracts")).map((file) => `views/contracts/${file}`),
      "views/contracts/contractsView.css",
      "styles/views-business.css",
    ];
    const forbidden = [
      "mergedHandler", "mergedHandlerId", "merged_handler",
      "contract-merged-handler", "contract-handler-location", "contract-handler-head", "contract-handler-name",
    ];
    for (const file of productionFiles) {
      const source = read(file);
      for (const token of forbidden) {
        expect(source, `${file} 不应包含废弃的 handler 约简/旧头部标记 ${token}`).not.toContain(token);
      }
    }
    // 生产展示模型仍保留事实字段 handlerIds / handlerCount，而非任何 merged* 字段。
    const definitionSource = stripComments(read("views/contracts/contractsDiagnostic/contractDefinition.ts"));
    expect(definitionSource).toContain("handlerIds: string[];");
    expect(definitionSource).toContain("handlerCount: number;");
    expect(definitionSource).not.toMatch(/\bmerged(?:Handler|HandlerId)\b/);
    const flowSource = stripComments(read("views/contracts/contractsDiagnostic/flow.ts"));
    expect(flowSource).not.toMatch(/\bmerged(?:Handler|HandlerId)\b/);
  });

  it("画布头左槽统一 ViewContextPath：禁止筛选芯片、手写路径和箭头面包屑", () => {
    const headerSources = [...VIEW_FILES, "explore/PathQueryPane.tsx"] as const;
    for (const file of headerSources) {
      const source = stripComments(read(`views/${file}`));
      expect(source, `${file} 的画布头左槽必须使用公共 ViewContextPath`).toContain("<ViewContextPath");
      expect(source, `${file} 不得用 ViewContextChip 替代上下文路径`).not.toContain("ViewContextChip");
      expect(source, `${file} 不得残留手写 .path-context`).not.toContain("path-context");
      expect(source, `${file} 的面包屑文案不得使用 ←`).not.toMatch(/label:\s*["'`]←/);
    }

    const events = stripComments(read("views/events/EventsView.tsx"));
    expect(events).not.toMatch(/[✓⚠○]/);
    expect(events.match(/<ViewShell\b/g)?.length ?? 0).toBeGreaterThan(0);
    expect(events.match(/contextPath=\{contextPath\}/g)?.length ?? 0)
      .toBe(events.match(/<ViewShell\b/g)?.length ?? 0);

    const butterfly = stripComments(read("views/explore/ButterflyView.tsx"));
    expect(butterfly).not.toMatch(/summary=\{`[^`]*←/);

    const dataModel = stripComments(read("views/data-model/DataModelView.tsx"));
    expect(dataModel.match(/<ViewShell\b/g)?.length ?? 0).toBeGreaterThan(0);
    expect(dataModel.match(/contextPath=\{contextPath\}/g)?.length ?? 0)
      .toBe(dataModel.match(/<ViewShell\b/g)?.length ?? 0);
  });

  it("画布头右槽只允许公共 MetricsPopover：禁止任何视图往 summaryPill 塞 segmented-control 或多按钮工具条", () => {
    for (const file of VIEW_FILES) {
      const source = stripComments(read(`views/${file}`));
      if (!source.includes("summaryPill")) continue;
      expect(source, `${file} 使用 summaryPill 时必须消费公共 MetricsPopover`).toContain("MetricsPopover");
      const regions = summaryPillRegions(source);
      expect(regions.length, `${file} 应能定位 summaryPill 片段`).toBeGreaterThan(0);
      for (const region of regions) {
        expect(region, `${file} 的 summaryPill 不得塞入分段开关`).not.toContain("segmented-control");
        expect(region, `${file} 的 summaryPill 不得塞入工具条容器`).not.toMatch(/className="[^"]*(?:toolbar|head-tools|header-tools|tools)[^"]*"/);
        expect(region, `${file} 的 summaryPill 不得塞入多按钮工具条`).not.toMatch(/<button/);
        expect(region, `${file} 的 summaryPill 不得用裸 span/div 替代公共 MetricsPopover`).not.toMatch(/<(?:span|div)/);
      }
    }
    const dataModel = stripComments(read("views/data-model/DataModelView.tsx"));
    for (const forbidden of [
      "data-v2-head-tools", "data-overview-modes", "data-coop-toggle", "data-hops-toggle",
      'summary-pill data-v2-metrics', '<span className="summary-pill',
    ]) expect(dataModel, `DataModelView 画布头不应残留 ${forbidden}`).not.toContain(forbidden);
  });

  it("DataModelView 使用公共 <MetricsPopover>，L1 唯一纯表骨架图、L3 固定 1 跳且无旧资产网格/叠加/跳数废案", () => {
    const source = stripComments(read("views/data-model/DataModelView.tsx"));
    expect(source).toContain("MetricsPopover");
    expect(source).toContain("<MetricsPopover");
    expect(source).toContain("summaryPopover");
    expect(source).toContain("relatedDataSlice(relationsSource, focus.id, 1)");
    expect(source).toContain("overviewRelationsLayoutGraph(filteredView, direction, recipe.filters.extracted_only)");
    for (const retired of [
      "L1AssetGrid",
      "dataOverviewMode",
      "dataShowCoop",
      "dataHops",
      "data-overview-mode",
      "data-v2-head-tools",
      "segmented-control",
      "data-overview-modes",
      "data-coop-toggle",
      "data-hops-toggle",
      "已选表",
    ]) {
      expect(source, `DataModelView 不应保留旧废案 ${retired}`).not.toContain(retired);
    }
  });
});
