import { describe, expect, it } from "vitest";
import type { ElkNode } from "elkjs/lib/elk-api";
import { extractElkLayout, routeLabelPosition } from "./routes";

describe("ELK 路由提取", () => {
  it("保留父相对节点坐标，并把嵌套边转换为画布绝对坐标", () => {
    const layout: ElkNode = {
      id: "root",
      edges: [{
        id: "outer",
        container: "root",
        sources: ["a"],
        targets: ["b"],
        sections: [{ id: "s", startPoint: { x: 1, y: 2 }, endPoint: { x: 11, y: 2 } }],
      }],
      children: [{
        id: "group",
        x: 100,
        y: 50,
        width: 300,
        height: 200,
        children: [{ id: "leaf", x: 10, y: 20, width: 30, height: 40 }],
        edges: [{
          id: "inner",
          container: "group",
          sources: ["leaf"],
          targets: ["leaf"],
          sections: [{
            id: "s",
            startPoint: { x: 0, y: 0 },
            bendPoints: [{ x: 10, y: 0 }],
            endPoint: { x: 10, y: 20 },
          }],
        }],
      }],
    };
    const result = extractElkLayout(layout);
    expect(result.positions.group).toMatchObject({ x: 100, y: 50 });
    expect(result.positions.leaf).toMatchObject({ x: 10, y: 20, parent: "group" });
    expect(result.edges.outer?.points).toEqual([{ x: 1, y: 2 }, { x: 11, y: 2 }]);
    expect(result.edges.inner?.points).toEqual([
      { x: 100, y: 50 },
      { x: 110, y: 50 },
      { x: 110, y: 70 },
    ]);
    expect(result.edges.inner?.labelPos).toEqual({ x: 110, y: 55 });
  });

  it("root.edges 中标记为子容器 container 的边也按已收集的容器原点偏移（含标签）", () => {
    const layout: ElkNode = {
      id: "business-root",
      edges: [{
        id: "fk-inside-column",
        container: "inner-box",
        sources: ["a"],
        targets: ["b"],
        labels: [{ id: "lbl", text: "FK", x: 15, y: 4, width: 20, height: 10 }],
        sections: [{
          id: "s",
          startPoint: { x: 30, y: 25 },
          bendPoints: [{ x: 40, y: 25 }, { x: 40, y: 45 }],
          endPoint: { x: 50, y: 45 },
        }],
      }],
      children: [{
        id: "outer-box",
        x: 100,
        y: 40,
        width: 500,
        height: 300,
        children: [{
          id: "inner-box",
          x: 20,
          y: 30,
          width: 300,
          height: 200,
          children: [
            { id: "a", x: 10, y: 10, width: 20, height: 30 },
            { id: "b", x: 50, y: 30, width: 20, height: 30 },
          ],
        }],
      }],
    };
    const result = extractElkLayout(layout);
    // inner-box 画布原点 = 100 + 20 = 120，y = 40 + 30 = 70。
    expect(result.edges["fk-inside-column"]?.points).toEqual([
      { x: 150, y: 95 },
      { x: 160, y: 95 },
      { x: 160, y: 115 },
      { x: 170, y: 115 },
    ]);
    expect(result.edges["fk-inside-column"]?.labelPos).toEqual({ x: 145, y: 79 });
  });

  it("标签位置按弧长而不是按拐点个数的 50%", () => {
    expect(routeLabelPosition([
      { x: 0, y: 0 },
      { x: 30, y: 0 },
      { x: 30, y: 10 },
    ])).toEqual({ x: 20, y: 0 });
    expect(routeLabelPosition([{ x: 4, y: 6 }, { x: 4, y: 6 }])).toEqual({ x: 4, y: 6 });
  });
});
