import { createElement as h, type ComponentType } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { Edge, Node } from "@xyflow/react";
import { describe, expect, it } from "vitest";
import type { DomainFile, DomainGovernanceView } from "../api/types";
import { domainParams } from "../state/params";
import { defaultRecipe } from "../state/recipe";
import { parseRecipe, serializeRecipe } from "../state/recipeUrl";
import { VIEW_CATEGORIES, subviewDescription, viewsOfCategory } from "../state/navCategories";
import { GraphStage, type GraphStageInteraction, type GraphStageProps } from "../components/GraphStage";
import {
  SidebarTreeOutline,
  type SidebarTreeGroup,
  type SidebarTreeItem,
  type SidebarTreeOutlineProps,
} from "../components/SidebarTreeOutline";
import { DomainOutline, type DomainOutlineProps } from "../components/DomainOutline";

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

function stageHtml(options: { canReset?: boolean; miniMap?: boolean } = {}): string {
  return renderToStaticMarkup(h(Stage, {
    nodes: [],
    edges: [],
    nodeTypes: {},
    interaction: interaction(options.canReset ?? true),
    onNodeClick: noop,
    onEdgeClick: noop,
    legendTitle: "四角色边界图例",
    legendItems: [{ swatch: "solid", label: "Entrypoint", color: "var(--sem-fn)" }],
    fitIdentity: null,
    direction: "DOWN",
    onToggleDirection: noop,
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

  it("canReset 透传为重置按钮禁用态；宽画布缩略图按传入标签渲染", () => {
    const disabled = stageHtml({ canReset: false });
    expect(disabled).toMatch(/class="canvas-control-reset" disabled="">重置布局<\/button>/);
    const withMap = stageHtml({ miniMap: true });
    expect(withMap).toContain("业务域边界缩略图");
    expect(withMap).toContain("react-flow__minimap");
    // 图例默认收起，不与右下角缩略图互压。
    expect(withMap).toContain('aria-expanded="false"');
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

describe("Step 3：旧 DomainView L3 平行入口清理", () => {
  it("navCategories 的「业务领域与治理」不再有领域类型下钻入口；domain 仅标记为目录兜底", () => {
    const categories = VIEW_CATEGORIES.map((category) => category.id);
    expect(categories).toEqual(["dependencies", "domains", "flow"]);
    const domainViews = viewsOfCategory("domains");
    expect(domainViews).toContain("domain_governance");
    expect(domainViews).not.toContain("domain");
    expect(domainViews).not.toContain("domain_view");
    const labels = VIEW_CATEGORIES.flatMap((category) => [...category.views]);
    expect(labels).not.toContain("domain");
    expect(subviewDescription("domain")).toContain("目录");
    expect(subviewDescription("domain")).toContain("兜底");
    expect(subviewDescription("domain")).not.toContain("L2");
  });

  it("recipe / URL / 请求参数不再携带业务域 L3 domainId / domain_id", () => {
    const legacy = parseRecipe("v=domain&domain_id=order&domain_scope=src/order");
    expect("domainId" in legacy).toBe(false);
    expect(legacy.domainScope).toBe("src/order");
    const encoded = serializeRecipe(legacy);
    expect(encoded).toContain("v=domain");
    expect(encoded).toContain("domain_scope=src%2Forder");
    expect(encoded).not.toContain("domain_id");
    const params = domainParams({ ...defaultRecipe(), view: "domain", domainScope: "src/order" });
    expect("domain_id" in params).toBe(false);
    expect(params.scope).toBe("src/order");
  });
});
