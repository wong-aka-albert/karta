import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { EntryCandidate } from "../api/types";
import { defaultRecipe, FLOW_RENDER_MODE_LABELS, FLOW_RENDER_MODES } from "../state/recipe";
import { FLOW_MODE_LABELS, FlowToolbar } from "./FlowToolbar";

const noop = () => {};

function entry(overrides: Partial<EntryCandidate> = {}): EntryCandidate {
  return {
    id: "endpoint:http:GET:/api/users/{param}",
    label: "GET /api/users/{id}",
    kind: "api_endpoint",
    entry_kind: "http_endpoint",
    file: "backend/src/routes.rs",
    line: 21,
    group: "backend",
    reachable_groups: 3,
    out_degree: 14,
    ...overrides,
  };
}

function markup(
  recipe: ReturnType<typeof defaultRecipe>,
  entryValue = entry(),
  overrides: Partial<Parameters<typeof FlowToolbar>[0]> = {},
): string {
  return renderToStaticMarkup(
    <FlowToolbar
      entry={entryValue}
      analysisMode="degraded_summary_only"
      nodeCount={17}
      edgeCount={21}
      outcomeCount={6}
      truncated
      truncateReason="max_nodes"
      recipe={recipe}
      onRecipe={noop}
      {...overrides}
    />,
  );
}

describe("业务流程兼容摘要条：只组合共享 ViewHeader / ViewContextPath", () => {
  it("入口详情只渲染上下文路径、摘要胶囊与唯一主动作，形态切换归左栏", () => {
    const html = markup({ ...defaultRecipe(), view: "flow", focus: entry().id });
    expect(html.startsWith('<header class="view-header">')).toBe(true);
    expect(html).not.toContain("business-toolbar");
    expect(html).not.toContain("flow-toolbar");
    expect(html).not.toContain("串联前端触发端");
    expect(html).not.toContain("显示纯工具节点");
    expect(html).toContain("← 入口候选");
    expect(html).toContain("GET /api/users/{id}");
    expect(html).toContain("17 节点 · 21 边 · 6 终态");
    expect(html).toContain('class="view-banner warning"');
    expect(html).toContain("已按节点上限截断");
    // 置信度与后端枚举都不外露。
    expect(html).not.toContain("EXTRACTED");
    expect(html).not.toContain("degraded_summary_only");
    expect(html).toContain('class="view-action"');
    expect(html).toContain("查下游路径 →");
    expect(html).toContain("以 endpoint:http:GET:/api/users/{param} 为起点追踪下游");
  });

  it("四种形态的切换与开关不再出现在摘要条里（由 LeftSidebar 承载）", () => {
    for (const mode of FLOW_RENDER_MODES) {
      const html = markup({ ...defaultRecipe(), view: "flow", focus: entry().id, flowMode: mode });
      expect(html).not.toContain(`mode-${mode}`);
      expect(html).not.toContain('aria-pressed="true"');
      expect(html).not.toContain('<input type="checkbox"');
    }
    expect(FLOW_MODE_LABELS).toBe(FLOW_RENDER_MODE_LABELS);
    expect(Object.keys(FLOW_MODE_LABELS)).toHaveLength(FLOW_RENDER_MODES.length);
  });

  it("未选入口时仍给出返回入口候选的路径条，但没有跨视图动作", () => {
    const html = markup({ ...defaultRecipe(), view: "flow", focus: null });
    expect(html).not.toContain("view-action");
    expect(html).not.toContain("查下游路径");
    expect(html).toContain("← 入口候选");
    expect(html).toContain("17 节点 · 21 边 · 6 终态");
  });

  it("未截断时不渲染 banner 槽，画布头保持 42px 单行", () => {
    const html = markup(
      { ...defaultRecipe(), view: "flow", focus: entry().id },
      entry(),
      { truncated: false, truncateReason: null },
    );
    expect(html).not.toContain("view-banner");
    expect(html).not.toContain("view-banner-slot");
    expect((html.match(/class="view-header-row"/g) ?? []).length).toBe(1);
  });
});
