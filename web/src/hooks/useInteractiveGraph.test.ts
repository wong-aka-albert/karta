import { describe, expect, it } from "vitest";
import type { Edge, Node } from "@xyflow/react";
import {
  decorateGraph,
  draggedWithDescendants,
  layoutSignature,
  pruneGraphFocus,
  resolveGraphFocus,
} from "./useInteractiveGraph";

type RoutedEdgeData = Record<string, unknown>;

const nodes: Node[] = [
  { id: "a", position: { x: 0, y: 0 }, data: {} },
  { id: "b", position: { x: 0, y: 0 }, data: {} },
  { id: "c", position: { x: 0, y: 0 }, data: {} },
  { id: "d", position: { x: 0, y: 0 }, data: {} },
];
const edges: Array<Edge<RoutedEdgeData>> = [
  { id: "ab", source: "a", target: "b", data: {}, style: { stroke: "var(--edge-default)", strokeWidth: 1.4 } },
  { id: "bc", source: "b", target: "c", data: {}, style: { stroke: "var(--edge-default)", strokeWidth: 1.4 } },
  { id: "cd", source: "c", target: "d", data: {}, style: { stroke: "var(--edge-default)", strokeWidth: 1.4 } },
];

describe("统一图聚焦", () => {
  it("遵循选中边 > 选中节点 > 悬停边 > 悬停节点", () => {
    expect(resolveGraphFocus({
      selectedNodeId: "n", selectedEdgeId: "e", hoveredNodeId: "hn", hoveredEdgeId: "he",
    })).toEqual({ kind: "edge", id: "e", mode: "selected" });
    expect(resolveGraphFocus({
      selectedNodeId: "n", selectedEdgeId: null, hoveredNodeId: null, hoveredEdgeId: "he",
    })).toEqual({ kind: "node", id: "n", mode: "selected" });
  });

  it("聚焦边时保留两端、淡化其余元素并标记源目标角色", () => {
    const result = decorateGraph(nodes, edges, { kind: "edge", id: "ab", mode: "selected" }, new Set());
    expect(result.nodes.map((node) => node.style?.opacity)).toEqual([1, 1, 0.25, 0.25]);
    expect(result.nodes[0]?.className).toContain("edge-source");
    expect(result.nodes[1]?.className).toContain("edge-target");
    expect(result.edges.map((edge) => edge.style?.opacity)).toEqual([1, 0.08, 0.08]);
    expect(result.edges[0]?.selected).toBe(true);
    expect(result.edges[0]?.className).toContain("is-flowing");
  });

  it("聚焦节点时入边 trait 语义色、出边 fn 语义色，邻居保持可见", () => {
    const result = decorateGraph(nodes, edges, { kind: "node", id: "b", mode: "hover" }, new Set());
    expect(result.nodes.map((node) => node.style?.opacity)).toEqual([1, 1, 1, 0.25]);
    expect(result.edges[0]?.style?.stroke).toBe("var(--sem-trait)");
    expect(result.edges[1]?.style?.stroke).toBe("var(--sem-fn)");
    expect(result.edges[2]?.style?.opacity).toBe(0.08);
  });

  it("默认/中性边用 --edge-default 或调用方原 stroke，cycle 与焦点色独立且中性边不染红", () => {
    const customEdges: Array<Edge<RoutedEdgeData>> = [
      { id: "plain", source: "a", target: "b", data: {}, style: { strokeWidth: 1.2 } },
      { id: "token", source: "b", target: "c", data: {}, style: { stroke: "var(--sem-struct)", strokeWidth: 1.6 } },
      { id: "hex", source: "c", target: "d", data: {}, style: { stroke: "#123456", strokeWidth: 1.6 } },
    ];
    const idle = decorateGraph(nodes, customEdges, null, new Set());
    expect(idle.edges.map((edge) => edge.style?.stroke)).toEqual(["var(--edge-default)", "var(--sem-struct)", "#123456"]);

    // 聚焦 c 时：入边 incoming、出边 outgoing 用语义 token，cycle 保持 --sem-risk；非关联调用方颜色不被染红。
    const focused = decorateGraph(nodes, customEdges, { kind: "node", id: "c", mode: "hover" }, new Set());
    expect(focused.edges[1]?.style?.stroke).toBe("var(--sem-trait)");
    expect(focused.edges[2]?.style?.stroke).toBe("var(--sem-fn)");
    expect(focused.edges[0]?.style?.opacity).toBe(0.08);
    expect(focused.edges[0]?.style?.stroke).not.toBe("var(--sem-risk)");

    const cycleEdge: Array<Edge<RoutedEdgeData>> = [{ id: "cyc", source: "a", target: "b", data: { is_feedback_cycle: true } }];
    expect(decorateGraph(nodes, cycleEdge, null, new Set()).edges[0]?.style?.stroke).toBe("var(--sem-risk)");
    expect(decorateGraph(nodes, edges, { kind: "edge", id: "ab", mode: "selected" }, new Set()).edges[0]?.style?.stroke)
      .toBe("var(--accent)");
  });

  it("拖动节点及后代会触发动态边路由", () => {
    const hierarchy: Node[] = [
      { id: "parent", position: { x: 0, y: 0 }, data: {} },
      { id: "child", parentId: "parent", position: { x: 0, y: 0 }, data: {} },
      { id: "grandchild", parentId: "child", position: { x: 0, y: 0 }, data: {} },
    ];
    const dragged = draggedWithDescendants(hierarchy, "parent");
    expect([...dragged].sort()).toEqual(["child", "grandchild", "parent"]);
    const routed: Array<Edge<RoutedEdgeData>> = [{ ...edges[0]!, data: { route: { points: [{ x: 0, y: 0 }, { x: 1, y: 1 }], labelPos: { x: 0, y: 0 } } } }];
    expect(decorateGraph(nodes, routed, null, new Set(["a"])).edges[0]?.data?.dynamic).toBe(true);
  });

  it("Overlay Popout 压暗无关节点，且仅几何不变时保留拖拽指纹", () => {
    const result = decorateGraph(
      nodes,
      edges,
      null,
      new Set(),
      { mode: "impact", highlightedNodeIds: new Set(["a", "b"]) },
    );
    expect(result.nodes.map((node) => node.style?.opacity)).toEqual([1, 1, 0.18, 0.18]);
    expect(result.edges[0]?.style?.opacity).toBe(0.95);
    expect(result.edges[1]?.style?.opacity).toBe(0.15);

    const cloned = nodes.map((node) => ({ ...node, data: { flag: true } }));
    expect(layoutSignature(cloned)).toBe(layoutSignature(nodes));
  });

  it("L3 软聚焦只描边选中节点与直接连边，其余契约卡保持全亮不雾化", () => {
    const result = decorateGraph(
      nodes,
      edges,
      { kind: "node", id: "b", mode: "selected" },
      new Set(),
      null,
      null,
      true,
    );
    expect(result.nodes.map((node) => node.style?.opacity)).toEqual([1, 1, 1, 1]);
    expect(result.nodes[1]?.className).toContain("focus-node");
    expect(result.nodes[0]?.className).toContain("focus-neighbor");
    expect(result.nodes[2]?.className).toContain("focus-neighbor");
    expect(result.nodes.every((node) => !node.className?.includes("dimmed-node"))).toBe(true);
    // 直接入/出边仍高亮语义色与宽度，无关边不抢注意力。
    expect(result.edges.map((edge) => edge.style?.opacity)).toEqual([1, 1, 0.08]);
    expect(result.edges[0]?.style?.stroke).toBe("var(--sem-trait)");
    expect(result.edges[1]?.style?.stroke).toBe("var(--sem-fn)");
    // 同样的焦点不传 soft 时仍保留既有强聚焦（其他视图不受影响）。
    const strong = decorateGraph(nodes, edges, { kind: "node", id: "b", mode: "selected" }, new Set());
    expect(strong.nodes.map((node) => node.style?.opacity)).toEqual([1, 1, 1, 0.25]);
  });

  it("选中节点后悬停第二节点时保留主焦点、仅标框目标并区分次级入出边颜色", () => {
    const result = decorateGraph(
      nodes,
      edges,
      { kind: "node", id: "a", mode: "selected" },
      new Set(),
      null,
      "c",
    );
    expect(result.nodes[0]?.className).toContain("focus-node");
    expect(result.nodes[2]?.className).toContain("secondary-compare");
    expect(result.nodes[2]?.style?.opacity).toBe(1);
    expect(result.nodes[3]?.className).not.toContain("secondary-compare");
    expect(result.nodes[3]?.className).toContain("secondary-neighbor");
    expect(result.nodes[3]?.style?.opacity).toBe(1);
    expect(result.edges[1]?.className).toContain("secondary-compare");
    expect(result.edges[1]?.className).toContain("incoming-edge");
    expect(result.edges[1]?.style?.stroke).toBe("var(--sem-trait)");
    expect(result.edges[2]?.className).toContain("secondary-compare");
    expect(result.edges[2]?.className).toContain("outgoing-edge");
    expect(result.edges[2]?.style?.stroke).toBe("var(--sem-fn)");
  });

  it("聚焦容器时保持内部子孙卡片和内部边清晰，并区分跨边界入出边", () => {
    const containerNodes: Node[] = [
      { id: "group", position: { x: 0, y: 0 }, data: {} },
      { id: "dir", parentId: "group", position: { x: 0, y: 0 }, data: {} },
      { id: "child1", parentId: "dir", position: { x: 0, y: 0 }, data: {} },
      { id: "child2", parentId: "dir", position: { x: 0, y: 0 }, data: {} },
      { id: "caller", position: { x: 0, y: 0 }, data: {} },
      { id: "callee", position: { x: 0, y: 0 }, data: {} },
      { id: "other", position: { x: 0, y: 0 }, data: {} },
    ];
    const containerEdges: Array<Edge<RoutedEdgeData>> = [
      { id: "in", source: "caller", target: "child1", data: {}, style: { stroke: "#78756E", strokeWidth: 1.4 } },
      { id: "inner", source: "child1", target: "child2", data: {}, style: { stroke: "#78756E", strokeWidth: 1.4 } },
      { id: "out", source: "child2", target: "callee", data: {}, style: { stroke: "#78756E", strokeWidth: 1.4 } },
    ];
    const result = decorateGraph(containerNodes, containerEdges, { kind: "node", id: "group", mode: "hover" }, new Set());
    expect(result.nodes.slice(0, 6).every((node) => node.style?.opacity === 1)).toBe(true);
    expect(result.nodes[6]?.style?.opacity).toBe(0.25);
    expect(result.edges[0]?.style?.stroke).toBe("var(--sem-trait)");
    expect(result.edges[0]?.className).toContain("incoming-edge");
    expect(result.edges[1]?.style?.opacity).toBeGreaterThanOrEqual(0.7);
    expect(result.edges[2]?.style?.stroke).toBe("var(--sem-fn)");
    expect(result.edges[2]?.className).toContain("outgoing-edge");
  });

  it("过滤后失效的选中与悬停 id 被清掉，未失效时保持同一对象", () => {
    const focus = {
      selectedNodeId: "gone",
      selectedEdgeId: "gone-edge",
      hoveredNodeId: "b",
      hoveredEdgeId: null,
    };
    const pruned = pruneGraphFocus(focus, new Set(["a", "b"]), new Set(["ab"]));
    expect(pruned).toEqual({
      selectedNodeId: null,
      selectedEdgeId: null,
      hoveredNodeId: "b",
      hoveredEdgeId: null,
    });
    // 没有失效项时必须是同一个对象：否则每次数据刷新都会多一轮 focus 更新。
    expect(pruneGraphFocus(pruned, new Set(["a", "b"]), new Set(["ab"]))).toBe(pruned);
  });
});
