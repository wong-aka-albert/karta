import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { EntryCandidate } from "../api/types";
import { defaultRecipe, FLOW_RENDER_MODES } from "../state/recipe";
import { FlowToolbar } from "./FlowToolbar";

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

describe("业务流程工具栏（不是全局第二行）", () => {
  it("入口详情工具栏在同一行渲染四种形态、两个开关与跨视图动作", () => {
    const html = markup({ ...defaultRecipe(), view: "flow", focus: entry().id });
    expect((html.match(/business-toolbar/g) ?? []).length).toBe(1);
    expect(html.startsWith('<div class="business-toolbar flow-toolbar mode-swimlane">')).toBe(true);
    expect(html.endsWith("</div>")).toBe(true);
    expect(html).toContain("← 入口候选");
    expect(html).toContain("HTTP 端点");
    expect(html).toContain("17 节点 · 21 边 · 6 终态");
    // 四形态一键切换，默认高亮横泳道。
    expect(html).toContain("横泳道");
    expect(html).toContain("时序");
    expect(html).toContain("决策树");
    expect(html).toContain("副作用切片");
    expect((html.match(/aria-pressed="true"/g) ?? []).length).toBe(1);
    // 两个开关都带上默认值。
    expect(html).toContain("串联前端触发端");
    expect(html).toContain("显示纯工具节点");
    expect(html).toContain("摘要降级");
    expect(html).toContain("已按节点上限截断");
    // 置信度与后端枚举都不外露。
    expect(html).not.toContain("EXTRACTED");
    expect(html).not.toContain("degraded_summary_only");
    expect(html).toContain('class="view-action"');
    expect(html).toContain("在路径追踪中查下游 →");
    expect(html).toContain("以 endpoint:http:GET:/api/users/{param} 为起点追踪下游");
  });

  it("四形态按 URL 选中态渲染，且旧形态不再出现", () => {
    for (const mode of FLOW_RENDER_MODES) {
      const html = markup({ ...defaultRecipe(), view: "flow", focus: entry().id, flowMode: mode });
      expect(html).toContain(`mode-${mode}`);
      expect((html.match(/aria-pressed="true"/g) ?? []).length).toBe(1);
    }
    const html = markup({ ...defaultRecipe(), view: "flow", focus: entry().id });
    expect(html).not.toContain("泳道时序");
    expect(html).not.toContain("垂直切片");
  });

  it("开关状态回显为 checked：include_callers=false / show_pure=true", () => {
    const html = markup({
      ...defaultRecipe(),
      view: "flow",
      focus: entry().id,
      flowIncludeCallers: false,
      flowShowPure: true,
    });
    expect(html).toContain('<input type="checkbox"');
    // 两个复选框里恰好一个被勾选（show_pure），另一个不勾（include_callers）。
    expect((html.match(/checked=""/g) ?? []).length).toBe(1);
  });

  it("未选入口（旧默认交互）时工具栏照旧，但没有跨视图动作", () => {
    const html = markup({ ...defaultRecipe(), view: "flow", focus: null });
    expect(html).not.toContain("view-action");
    expect(html).not.toContain("在路径追踪中查下游");
    expect(html).toContain("← 入口候选");
  });
});
