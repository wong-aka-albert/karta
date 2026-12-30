import { createElement as h, type ComponentType } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { Edge, Node } from "@xyflow/react";
import { describe, expect, it } from "vitest";
import type { DomainFile, DomainGovernanceView } from "../../api/types";
import { parseRecipe, serializeRecipe } from "../../state/recipeUrl";
import { VIEW_CATEGORIES, isViewKind, viewsOfCategory } from "../../state/navCategories";
import { GraphStage, type GraphStageInteraction, type GraphStageProps } from "../../components/shell/GraphStage";
import {
  SidebarTreeOutline,
  type SidebarTreeGroup,
  type SidebarTreeItem,
  type SidebarTreeOutlineProps,
} from "../../components/shell/SidebarTreeOutline";
import { DomainOutline, type DomainOutlineProps } from "./DomainOutline";

/**
 * 跨文件交互契约只用真实渲染与纯函数行为验证（不读取/正则匹配组件源码）。
 * 细粒度纯函数单测在各自模块；这里钉住公共舞台、公共树、旧 L3 入口清理。
 */
const noop = () => {};

function file(overrides: Partial<DomainFile> = {}): DomainFile {
  return {
    file: "src/order/service.rs",
    domain_id: "order",
    domain_label: "订单",
    boundary_role: "internal",
    confidence: 0.88,
    entropy: 0.2,
    churn_score: 0.2,
    revision_count: 4,
    loc: 240,
    margin: 0.5,
    provenance_tier: "anchor_direct",
    conflict: false,
    signals: [],
    secondary_roles: [],
    encapsulation_leak: false,
    leak_evidence: [],
    mixed_direct_db_access: false,
    ...overrides,
  };
}

const DOMAIN_VIEW: DomainGovernanceView = {
  domains: [{
    id: "order",
    label: "订单",
    kind: "closed",
    file_count: 2,
    loc: 340,
    files: [
      file({ file: "src/order/controller.rs", boundary_role: "entrypoint", confidence: 0.92, loc: 100 }),
      file({ file: "src/order/service.rs", boundary_role: "internal", confidence: 0.55, encapsulation_leak: true }),
    ],
    smells: [],
  }],
  dock: [{
    id: "shared_kernel",
    label: "SharedKernel",
    files: [file({ file: "src/shared/money.rs", domain_id: "shared_kernel", domain_label: "SharedKernel", boundary_role: "exported_api", loc: 90 })],
  }],
  edges: [],
  audit_queue: [],
  metrics: { v_measure: 1, homogeneity: 1, completeness: 1, mean_dos: 1, mean_dof: 0, directory_purity: 1 },
  warnings: [],
  truncated: false,
};

function interaction(canReset: boolean): GraphStageInteraction<Node> {
  return {
    onNodesChange: noop,
    resetLayout: noop,
    canReset,
    selectNode: noop,
    selectEdge: noop,
    hoverNode: noop,
    hoverEdge: noop,
    clearSelection: noop,
  };
}

const Stage = GraphStage as ComponentType<GraphStageProps<Node, Edge>>;

function stageHtml(options: { canReset?: boolean; miniMap?: boolean; nodeCount?: number } = {}): string {
  const nodeCount = options.nodeCount ?? 0;
  const nodes: Node[] = Array.from({ length: nodeCount }, (_, index) => ({
    id: `stage-node-${index}`,
    position: { x: index * 120, y: 0 },
    data: {},
  }));
  return renderToStaticMarkup(h(Stage, {
    nodes,
    edges: [],
    nodeTypes: {},
    interaction: interaction(options.canReset ?? true),
    onNodeClick: noop,
    onEdgeClick: noop,
    legendTitle: "四角色边界图例",
    legendItems: [{ swatch: "solid", label: "Entrypoint", color: "var(--sem-fn)" }],
    fitIdentity: null,
    layoutDirection: { direction: "DOWN", onToggle: noop },
    miniMap: options.miniMap ?? false,
    miniMapLabel: "业务域边界缩略图",
  }));
}

describe("Step 1：公共画布舞台 GraphStage", () => {
  it("固定渲染统一控制岛：缩小/放大、⊡ 适配视图、方向切换、重置布局，且不再有自定义适配视图标签", () => {
    const html = stageHtml({ canReset: true });
    expect(html).toContain('class="graph-stage"');
    expect(html).toContain('class="react-flow');
    expect(html).toContain('class="canvas-control-island"');
    expect(html).toContain('aria-label="缩小"');
    expect(html).toContain('aria-label="放大"');
    expect(html).toContain('aria-label="适配视图 (Fit)"');
    expect(html).toContain(">⊡</button>");
    expect(html).toContain(">TB ↓</button>");
    expect(html).toContain('class="canvas-control-reset">重置布局</button>');
    expect(html).not.toContain(">适配视图</button>");
    // 图例/背景归舞台统一渲染。
    expect(html).toContain("? 图例");
    expect(html).toContain("react-flow__background");
  });

  it("canReset 透传为重置按钮禁用态；宽画布缩略图默认折叠为可展开标签按钮", () => {
    const disabled = stageHtml({ canReset: false });
    expect(disabled).toMatch(/class="canvas-control-reset" disabled="">重置布局<\/button>/);
    // 公共门槛：宽画布（SSR 初始 960px）且节点数 > 6 才提供缩略图入口；
    // 默认折叠成右下角小按钮，避免遮挡底部节点。
    const withMap = stageHtml({ miniMap: true, nodeCount: 7 });
    expect(withMap).toContain('aria-label="展开业务域边界缩略图"');
    expect(withMap).toContain('aria-expanded="false"');
    expect(withMap).not.toContain("react-flow__minimap");
    // 反向：6 个及以下节点即使 miniMap:true 也不提供缩略图入口。
    const smallMap = stageHtml({ miniMap: true, nodeCount: 6 });
    expect(smallMap).not.toContain("react-flow__minimap");
    expect(smallMap).not.toContain("业务域边界缩略图");
    // 图例默认收起，不与右下角缩略图入口互压。
    expect(withMap).toContain("? 图例");
  });
});

const Sidebar = SidebarTreeOutline as ComponentType<SidebarTreeOutlineProps>;

describe("Step 2：公共树 SidebarTreeOutline 与 DomainOutline adapter", () => {
  const tree: SidebarTreeItem[] = [{
    id: "order",
    label: "订单",
    count: 2,
    selected: true,
    expanded: false,
    onSelect: noop,
    onToggleFold: noop,
    onToggleExpand: noop,
    expandIcon: "↗",
    expandTitle: "展开/聚焦该域的四角色文件边界",
    expandAriaLabel: "展开/聚焦该域的四角色文件边界：订单",
    expandPressed: true,
    badge: { text: "泄露 1", tone: "risk", title: "封装泄露" },
    children: [{ id: "file", label: "src/order/service.rs", count: 240, onSelect: noop }],
  }];
  const groups = (open: boolean): SidebarTreeGroup[] => [{
    id: "shared_kernel",
    label: "SharedKernel",
    count: 1,
    open,
    onToggle: noop,
    items: [{ id: "dock-file", label: "src/shared/money.rs", count: 90, onSelect: noop }],
  }];

  it("统一节点字段驱动选中、告警、右侧动作与折叠展开", () => {
    const collapsed = renderToStaticMarkup(h(Sidebar, {
      ariaLabel: "业务域大纲",
      heading: { label: "业务域", count: 1 },
      items: tree,
      groupsHeading: { label: "共享 Dock", count: 1 },
      groups: groups(false),
    }));
    expect(collapsed).toContain("outline-tree sidebar-tree-outline");
    expect(collapsed).toContain('class="outline-row selected"');
    expect(collapsed).toContain("订单");
    expect(collapsed).toContain("泄露 1");
    expect(collapsed).toContain('aria-label="展开条目"');
    expect(collapsed).not.toContain("src/order/service.rs");
    expect(collapsed).toContain("共享 Dock");
    expect(collapsed).toContain("SharedKernel");
    expect(collapsed).not.toContain("src/shared/money.rs");
    expect(collapsed).toMatch(/aria-label="展开\/聚焦该域的四角色文件边界：订单"[^>]*aria-pressed="true"[^>]*title="展开\/聚焦该域的四角色文件边界">↗<\/button>/);

    const expanded = renderToStaticMarkup(h(Sidebar, {
      ariaLabel: "业务域大纲",
      items: [{ ...tree[0]!, expanded: true }],
      groups: groups(true),
    }));
    expect(expanded).toContain("src/order/service.rs");
    expect(expanded).toContain("src/shared/money.rs");
    expect(expanded).toContain('aria-expanded="true"');
  });

  it("DomainOutline 仅做 adapter：L2 文件行 +/− 与画布展开集合一致，L1 默认折叠域文件", () => {
    const Outline = DomainOutline as ComponentType<DomainOutlineProps>;
    const l2 = renderToStaticMarkup(h(Outline, {
      view: DOMAIN_VIEW,
      focus: "order",
      expandedFiles: ["src/order/controller.rs"],
      onToggleFile: noop,
      onSelectDomain: noop,
      onFocusDomain: noop,
      onSelectFile: noop,
    }));
    expect(l2).toContain("sidebar-tree-outline");
    expect(l2).not.toContain("domain-outline");
    expect(l2).toContain("Entrypoint");
    expect(l2).toContain("Internal");
    expect(l2).toContain("src/order/controller.rs");
    expect(l2).toContain("src/order/service.rs");
    expect(l2).toContain('aria-label="收起 src/order/controller.rs 的类型与关键入口符号"');
    expect(l2).toContain('aria-label="展开 src/order/service.rs 的类型与关键入口符号"');
    expect(l2).toContain("共享 Dock");

    const l1 = renderToStaticMarkup(h(Outline, {
      view: DOMAIN_VIEW,
      focus: null,
      expandedFiles: [],
      onToggleFile: noop,
      onSelectDomain: noop,
      onFocusDomain: noop,
      onSelectFile: noop,
    }));
    expect(l1).not.toContain("src/order/service.rs");
    expect(l1).not.toContain("src/shared/money.rs");
  });
});

describe("Step 3：旧 DomainView 已彻底下线", () => {
  it("navCategories 不再暴露已下线的 domain 形态", () => {
    const categories = VIEW_CATEGORIES.map((category) => category.id);
    expect(categories).toEqual(["dependencies", "flow", "domains"]);
    const domainViews = viewsOfCategory("domains");
    expect(domainViews).toContain("domain_governance");
    expect(domainViews).not.toContain("domain");
    const labels = VIEW_CATEGORIES.flatMap((category) => [...category.views]);
    expect(labels).not.toContain("domain");
    expect(isViewKind("domain")).toBe(false);
  });

  it("旧 v=domain 深链回退物理架构，且不再携带 domain_id/domain_scope", () => {
    const legacy = parseRecipe("v=domain&domain_id=order&domain_scope=src/order");
    expect(legacy.view).toBe("architecture");
    expect("domainId" in legacy).toBe(false);
    expect("domainScope" in legacy).toBe(false);
    const encoded = serializeRecipe(legacy);
    expect(encoded).toContain("v=architecture");
    expect(encoded).not.toContain("domain_id");
    expect(encoded).not.toContain("domain_scope");
  });
});

describe("Step 4：旧「域聚类与反射」视图已彻底下线，三项实用能力并入业务域边界", () => {
  it("业务领域与治理只有三视图，全部工作台合计八个活动视图", () => {
    expect(viewsOfCategory("domains")).toEqual(["domain_governance", "treemap", "alignment"]);
    expect(VIEW_CATEGORIES.map((category) => category.views.length)).toEqual([3, 2, 3]);
    expect(isViewKind("reflexion")).toBe(false);
    expect(VIEW_CATEGORIES.flatMap((category) => [...category.views])).not.toContain("reflexion");
  });

  it("旧子形态深链不做重定向：回退默认物理架构，旧配方字段不再存在于 state/URL", () => {
    const legacy = parseRecipe("v=reflexion&focus=order&domain_violations_only=1");
    expect(legacy.view).toBe("architecture");
    expect(legacy.focus).toBe("order");
    expect(Object.keys(legacy).filter((key) => /^(cluster|reflexion)/.test(key))).toEqual([]);
    const encoded = serializeRecipe(legacy);
    expect(encoded).toContain("v=architecture");
    expect(encoded).not.toMatch(/reflex|cluster/);
  });

  it("只在业务域边界投影区持久化「只看违规」：domain_violations_only 默认 false 且往返保真", () => {
    const defaults = parseRecipe("#v=domain_governance");
    expect(defaults.domainViolationsOnly).toBe(false);
    expect(defaults.domainShowRules).toBe(true);
    expect(defaults.domainShowDock).toBe(true);
    const encoded = serializeRecipe({ ...defaults, domainViolationsOnly: true });
    const params = new URLSearchParams(encoded);
    expect(params.get("domain_violations_only")).toBe("1");
    expect(params.get("domain_show_rules")).toBe("1");
    expect(params.get("domain_show_dock")).toBe("1");
    expect(parseRecipe(`#${encoded}`).domainViolationsOnly).toBe(true);
    // 关闭状态也显式写 0，保证往返不改写语义。
    expect(new URLSearchParams(serializeRecipe(defaults)).get("domain_violations_only")).toBe("0");
  });
});
