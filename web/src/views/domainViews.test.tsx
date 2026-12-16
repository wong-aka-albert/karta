/**
 * 三个新增形态的静态渲染冒烟测试（`renderToStaticMarkup`，不跑 effect）。
 *
 * 覆盖:
 * - 加载中给进度提示而不是空白画布或假的 ReactFlow;
 * - 工具栏始终给出视角/四态叠加开关，用户能确认自己在哪个形态;
 * - 审计队列按优先级顺序渲染，并且在预览前**没有**任何写盘动作;
 * - 只读状态下写回按钮不出现（不是先渲染再禁用）。
 */

import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type {
  DataClient,
  DomainAuditItem,
  DomainGovernanceView as DomainGovernanceProjection,
  DomainFile,
} from "../api/types";
import { defaultRecipe } from "../state/recipe";
import { DomainAlignmentView } from "./DomainAlignmentView";
import { DomainGovernanceView, domainMiniMapNodeColor } from "./DomainGovernanceView";
import { DomainView } from "./DomainView";
import { TreemapView } from "./TreemapView";
import { DomainAuditQueue } from "../components/DomainAuditQueue";

const noop = () => {};

function file(overrides: Partial<DomainFile> = {}): DomainFile {
  return {
    file: "src/order/service.rs",
    domain_id: "order",
    domain_label: "订单",
    boundary_role: "internal",
    confidence: 0.62,
    entropy: 0.4,
    churn_score: 0.3,
    revision_count: 12,
    loc: 240,
    margin: 0.1,
    provenance_tier: "unsupervised_cluster",
    conflict: false,
    signals: [{ kind: "lexical", contribution: 0.4, evidence: ["orders", "route_hash:9f2a"] }],
    secondary_roles: [],
    encapsulation_leak: false,
    leak_evidence: [],
    mixed_direct_db_access: false,
    ...overrides,
  };
}

function queueItem(overrides: Partial<DomainAuditItem> = {}): DomainAuditItem {
  return { ...file(), ...overrides };
}

const PROJECTION: DomainGovernanceProjection = {
  domains: [
    {
      id: "order",
      label: "订单",
      kind: "closed",
      file_count: 1,
      loc: 240,
      files: [file()],
      smells: [],
    },
  ],
  dock: [{ id: "shared_kernel", label: "SharedKernel", files: [] }],
  edges: [],
  audit_queue: [
    queueItem({ file: "z/low.rs", confidence: 0.4 }),
    queueItem({ file: "b/conflict.rs", conflict: true, confidence: 0.9 }),
    queueItem({ file: "a/orphan.rs", domain_id: "unassigned", confidence: 0.3 }),
  ],
  metrics: {
    v_measure: 0.84,
    homogeneity: 0.8,
    completeness: 0.9,
    mean_dos: 1.2,
    mean_dof: 0.2,
    directory_purity: 0.75,
  },
  warnings: [],
  truncated: false,
};

/** 只提供渲染所需的三个异步方法：其余能力在加载期不会被调用。 */
function fakeClient(overrides: Partial<DataClient> = {}): DataClient {
  return {
    domains: async () => PROJECTION,
    alignment: async () => ({
      left_nodes: [],
      right_nodes: [],
      ribbons: [],
      v_measure: 0,
      homogeneity: 0,
      completeness: 0,
      mean_dos: 0,
      mean_dof: 0,
      directory_purity: 0,
    }),
    treemap: async () => ({ roots: [], total_files: 0, total_loc: 0, truncated: false }),
    domain: async () => ({
      scope: null,
      domain_id: "order",
      containers: [],
      nodes: [],
      edges: [],
      isolated_types: [],
      truncated: false,
      total_type_count: 0,
      fallback_from_references: false,
    }),
    ...overrides,
  } as unknown as DataClient;
}

describe("形态 1：四角色边界图渲染", () => {
  it("加载中仍在唯一 ViewShell 壳内：不提前渲染画布与旧工具栏", () => {
    const html = renderToStaticMarkup(
      <DomainGovernanceView
        client={fakeClient()}
        recipe={{ ...defaultRecipe(), view: "domain_governance" }}
        filters={defaultRecipe().filters}
        onRecipe={noop}
        onNode={noop}
        onEdge={noop}
        onBusinessEmpty={noop}
      />,
    );
    expect(html.startsWith('<section class="view-shell domain-governance-view"')).toBe(true);
    expect(html).toContain('aria-label="四角色业务域边界"');
    expect(html).toContain('class="view-header"');
    expect(html).toContain("正在投影文件级业务域");
    // 四态叠加 / 共享 Dock 是左栏投影开关，加载期不在画布头里重复。
    expect(html).not.toContain("四态叠加");
    expect(html).not.toContain("business-toolbar");
    expect(html).not.toContain("DOMAIN GOVERNANCE");
    // 布局与 ELK 都在 Worker 里：加载期不可能有 ReactFlow 画布。
    expect(html).not.toContain("react-flow");
    // L1 全景态始终显示根路径「全部域」（不可点，current），不是空白也不是手写箭头。
    expect(html).toContain('class="view-context-path"');
    expect(html).toContain("全部域");
    expect(html).not.toContain("← 全部域");
  });
});

describe("形态 1：业务域边界缩略图配色", () => {
  it("域容器淡灰打底、文件按四角色着色、Dock 用中性色、域卡用主视图蓝", () => {
    const color = (type: string, data: Record<string, unknown> = {}) => domainMiniMapNodeColor({
      id: `${type}-id`, type, position: { x: 0, y: 0 }, data,
    });
    expect(color("domainFrame")).toBe("rgba(120, 117, 110, 0.15)");
    expect(color("domainCard")).toBe("var(--sem-struct)");
    expect(color("dockCard")).toBe("var(--sem-external)");
    expect(color("domainFile", { file: file({ boundary_role: "entrypoint" }) })).toBe("var(--sem-fn)");
    expect(color("domainFile", { file: file({ boundary_role: "exported_api" }) })).toBe("var(--sem-trait)");
    expect(color("domainFile", { file: file({ boundary_role: "internal" }) })).toBe("var(--sem-struct)");
    expect(color("domainFile", { file: file({ boundary_role: "data_access" }) })).toBe("var(--sem-mod)");
  });
});

describe("旧版 DomainView 仅保留目录兜底（不再有业务域 L3 面包屑/平行切换）", () => {
  it("目录 scope 兜底只显示当前目录作用域，不出现 全部域 / 类型模型 三段式", () => {
    const recipe = { ...defaultRecipe(), view: "domain" as const, domainScope: "src/order" };
    const html = renderToStaticMarkup(
      <DomainView
        client={fakeClient()}
        recipe={recipe}
        onNode={noop}
        onEdge={noop}
      />,
    );
    expect(html.startsWith('<section class="view-shell domain-view"')).toBe(true);
    expect(html).toContain("view-context-path");
    expect(html).not.toContain("全部域");
    expect(html).not.toContain("类型模型");
    expect(html).not.toContain("domain-layer-switch");
    expect(html).not.toContain("onBackDomain");
  });
});

describe("形态 3：物理-逻辑对齐渲染", () => {
  it("加载中只给 ViewShell 头与壳内进度，指标口径收进摘要浮层", () => {
    const html = renderToStaticMarkup(
      <DomainAlignmentView
        client={fakeClient()}
        filters={defaultRecipe().filters}
        onNode={noop}
        onBusinessEmpty={noop}
      />,
    );
    expect(html.startsWith('<section class="view-shell domain-alignment-view"')).toBe(true);
    expect(html).toContain('aria-label="物理-逻辑对齐"');
    expect(html).toContain('class="view-shell-body"');
    expect(html).toContain("正在计算物理-逻辑对齐");
    expect(html).not.toContain("只看错放");
    expect(html).not.toContain("business-toolbar");
    expect(html).not.toContain("ALLUVIAL");
  });
});

describe("形态 2：双视角 Treemap", () => {
  it("视角切换归左栏；视图本身只保留 ViewShell 头与画布内图例入口", () => {
    const html = renderToStaticMarkup(
      <TreemapView
        client={fakeClient()}
        theme="light"
        filters={defaultRecipe().filters}
        mode="physical"
        onMode={noop}
        audit={null}
        impact={null}
        onNode={noop}
        onDrill={noop}
      />,
    );
    expect(html.startsWith('<section class="view-shell treemap-view"')).toBe(true);
    expect(html).toContain('aria-label="度量树图"');
    expect(html).toContain("正在计算文件指标");
    expect(html).toContain("? 图例");
    expect(html).not.toContain("treemap-toolbar");
    expect(html).not.toContain("视角 A · 物理目录");
    expect(html).not.toContain("视角 B · 逻辑域");
  });
});

describe("审计队列渲染", () => {
  it("按优先级排出冲突 → 低置信 → 未归属，并显示理由角标", () => {
    const html = renderToStaticMarkup(
      <DomainAuditQueue
        client={fakeClient()}
        view={PROJECTION}
        filters={defaultRecipe().filters}
        selectedFile={null}
        onSelectFile={noop}
        onSource={noop}
        onNode={noop}
        onApplied={noop}
      />,
    );
    expect(html).toContain("域审计队列");
    expect(html).toContain("3 条");
    const order = ["归属冲突", "低置信", "未归属"].map((label) => html.indexOf(label));
    expect(order[0]).toBeGreaterThan(-1);
    expect(order[0]).toBeLessThan(order[1]!);
    expect(order[1]).toBeLessThan(order[2]!);
    // 五行信号名必须齐全（缺项补 0 也要能看出来）。
    for (const label of ["结构", "锚点", "词法", "共变", "P0 规则"]) {
      expect(html).toContain(label);
    }
    // 未预览前不应出现写盘按钮。
    expect(html).not.toContain("写入 karta.arch.toml");
    // 有暂存时才应启用「预览并应用」。
    expect(html).toContain("先确认/改派至少一个文件");
  });
});