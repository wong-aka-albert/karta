import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { CanvasLegend, type LegendItem } from "./CanvasLegend";

const items: LegendItem[] = [
  { swatch: "solid", label: "实线 = 源码直连" },
  { swatch: "dashed", label: "虚线 = 跨边界" },
  { swatch: "cycle", color: "var(--danger)", label: "红色 = 循环依赖" },
];

describe("画布只读图例", () => {
  it("默认收起：只渲染一个可展开的切换按钮", () => {
    const html = renderToStaticMarkup(<CanvasLegend items={items} title="架构图例" />);
    expect(html).toContain("? 图例");
    expect(html).toContain('aria-expanded="false"');
    expect(html).not.toContain("canvas-legend-list");
    expect(html).not.toContain("实线 = 源码直连");
  });

  it("展开后是可读的 ul/li 列表，内部没有额外动作按钮", () => {
    const html = renderToStaticMarkup(<CanvasLegend items={items} defaultOpen title="架构图例" />);
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain('role="note"');
    expect((html.match(/<li>/g) ?? []).length).toBe(items.length);
    // 只有顶部那一个切换按钮；图例条目不是假按钮。
    expect((html.match(/<button/g) ?? []).length).toBe(1);
    expect(html).toContain("实线 = 源码直连");
    expect(html).toContain("红色 = 循环依赖");
    expect(html).toContain("↺");
  });

  it("泳道/粘性表头场景可以用 below-header 下移角标", () => {
    const html = renderToStaticMarkup(
      <CanvasLegend items={items} title="调用图例" placement="below-header" />,
    );
    expect(html).toContain('class="canvas-legend below-header"');
  });

  it("图例固定在画布右上角，右下角让给缩略图导航，不再压叠", () => {
    const graphCss = readFileSync(fileURLToPath(new URL("../../styles/graph.css", import.meta.url)), "utf8");
    const workbenchCss = readFileSync(fileURLToPath(new URL("../../styles/workbench-layout.css", import.meta.url)), "utf8");
    expect(graphCss).toMatch(/\.canvas-legend\s*\{[^}]*right:\s*12px[^}]*top:\s*12px/s);
    expect(workbenchCss).toMatch(/\.canvas-legend\s*\{[^}]*right:\s*12px[^}]*top:\s*12px[^}]*bottom:\s*auto/s);
    expect(workbenchCss).not.toMatch(/\.canvas-legend\s*\{[^}]*bottom:\s*12px/s);
    // 缩略图不再为底部图例让位，按自身默认右下角停靠。
    expect(workbenchCss).not.toContain(".react-flow__minimap { margin-bottom: 44px; }");
  });
});