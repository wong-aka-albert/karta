import { renderToStaticMarkup } from "react-dom/server";
import { ReactFlowProvider } from "@xyflow/react";
import { describe, expect, it } from "vitest";
import { RowPortHandles } from "../../components/shell/GraphStage";
import { buildL3LayoutPlan } from "../../layout/dataModelGraph";
import { relatedDataSlice } from "../../shared/dataModelShared";
import { richDataModelFixture } from "../../state/dataModelFixture";

describe("数据模型 L3 方向契约与公共行级端口", () => {
  it("公共 <RowPortHandles /> 按 side 输出 left/right/top/bottom 方位与 offset", () => {
    const html = renderToStaticMarkup(
      <ReactFlowProvider>
        <RowPortHandles ports={[
          { id: "t::source::customer_id", type: "source", side: "right", offset: 94 },
          { id: "t::target::id", type: "target", side: "left", offset: 70 },
          { id: "t::target::code", type: "target", side: "top", offset: 120 },
          { id: "t::source::status", type: "source", side: "bottom", offset: 150 },
        ]} />
      </ReactFlowProvider>,
    );
    expect(html).toContain('data-handleid="t::source::customer_id"');
    expect(html).toContain("row-port-handle row-port-right");
    expect(html).toContain("row-port-handle row-port-left");
    expect(html).toContain("row-port-handle row-port-top");
    expect(html).toContain("row-port-handle row-port-bottom");
    expect(html).toMatch(/top:\s*94px/);
    expect(html).toMatch(/left:\s*120px/);
    expect(html).toMatch(/left:\s*150px/);
  });

  it("LR → 时 FK/JOIN 行端口落在左右侧；TB ↓ 回退到上下侧且保留列绑定与读写方", () => {
    const slice = relatedDataSlice(richDataModelFixture, "table:orders", 1);
    const lr = buildL3LayoutPlan(richDataModelFixture, slice, "RIGHT");
    const tb = buildL3LayoutPlan(richDataModelFixture, slice, "DOWN");
    const lrPorts = [...lr.portsByTable.values()].flat();
    const tbPorts = [...tb.portsByTable.values()].flat();
    expect(lrPorts.length).toBeGreaterThan(0);
    expect(tbPorts.length).toBeGreaterThan(0);
    expect(lrPorts.every((port) => port.side === "left" || port.side === "right")).toBe(true);
    expect(tbPorts.every((port) => port.side === "top" || port.side === "bottom")).toBe(true);
    // 方向切换只改变端口方位与布局方向，不丢左侧读写方，也不伪造隐式表端口。
    expect(tb.domains.map((domain) => domain.id)).toEqual(lr.domains.map((domain) => domain.id));
    expect(tb.links.filter((link) => link.readWrite).length).toBe(lr.links.filter((link) => link.readWrite).length);
    expect(tb.graph.layoutOptions?.["elk.direction"]).toBe("DOWN");
    expect(lr.graph.layoutOptions?.["elk.direction"]).toBe("RIGHT");
  });
});
