import { describe, expect, it } from "vitest";
import type { ButterflyEdge, ContextSide, Relation } from "../../api/types";
import { butterflyEdgeEndpoints, butterflyEdgeVisual, butterflyNodeKey } from "./butterflyShared";

function edge(srcSide: ContextSide, dstSide: ContextSide, src = "shared", dst = "focus"): ButterflyEdge {
  return {
    src,
    dst,
    relation: "calls",
    confidence: "EXTRACTED",
    file: "src/lib.rs",
    line: 7,
    src_side: srcSide,
    dst_side: dstSide,
  };
}

describe("蝴蝶流侧别端点", () => {
  it("同一裸 ID 双侧出现时，所有边仍指向存在的 (side,id) 卡片", () => {
    const nodes = [
      { side: "focus" as const, id: "focus" },
      { side: "inbound" as const, id: "shared" },
      { side: "outbound" as const, id: "shared" },
    ];
    const nodeKeys = new Set(nodes.map((node) => butterflyNodeKey(node.side, node.id)));
    const edges = [
      edge("inbound", "focus"),
      edge("focus", "outbound", "focus", "shared"),
      edge("inbound", "inbound", "shared", "shared"),
      edge("outbound", "outbound", "shared", "shared"),
    ];

    for (const item of edges) {
      const endpoints = butterflyEdgeEndpoints(item);
      expect(nodeKeys).toContain(endpoints.source);
      expect(nodeKeys).toContain(endpoints.target);
    }
    expect(butterflyEdgeEndpoints(edges[0]!)).toEqual({
      source: "inbound:shared",
      target: "focus:focus",
    });
    expect(butterflyEdgeEndpoints(edges[1]!)).toEqual({
      source: "focus:focus",
      target: "outbound:shared",
    });
  });
});

describe("蝴蝶流真实关系线型", () => {
  it.each([
    ["calls", "var(--edge-default)", undefined],
    ["implements", "var(--sem-trait)", "6 4"],
    ["inherits", "var(--sem-trait)", "6 4"],
    ["imports", "var(--edge-ref)", "2 3"],
    ["references", "var(--edge-ref)", "2 3"],
    ["uses", "var(--edge-ref)", "2 3"],
    ["has_field", "var(--sem-struct)", "2 3"],
  ] as const)("%s 使用协议规定的视觉", (relation: Relation, stroke: string, strokeDasharray?: string) => {
    expect(butterflyEdgeVisual(relation)).toEqual({
      stroke,
      ...(strokeDasharray ? { strokeDasharray } : {}),
    });
  });
});
