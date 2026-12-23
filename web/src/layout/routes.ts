import type { ElkNode, ElkPoint } from "elkjs/lib/elk-api";
import type { LayoutEdgeRoute, LayoutPoint, LayoutPosition } from "./types";

export const ORTHOGONAL_ROUTING_OPTIONS: Record<string, string> = {
  "elk.edgeRouting": "ORTHOGONAL",
  "elk.layered.mergeEdges": "false",
  "elk.spacing.edgeNode": "24",
  "elk.spacing.edgeEdge": "14",
  "elk.layered.spacing.edgeNodeBetweenLayers": "24",
  "elk.layered.spacing.edgeEdgeBetweenLayers": "14",
};

function distance(left: LayoutPoint, right: LayoutPoint): number {
  return Math.hypot(right.x - left.x, right.y - left.y);
}

export function routeLabelPosition(points: LayoutPoint[]): LayoutPoint {
  const first = points[0] ?? { x: 0, y: 0 };
  const total = points.slice(1).reduce((sum, point, index) => (
    sum + distance(points[index]!, point)
  ), 0);
  if (total === 0) return first;
  let remaining = total / 2;
  for (let index = 1; index < points.length; index += 1) {
    const start = points[index - 1]!;
    const end = points[index]!;
    const length = distance(start, end);
    if (remaining <= length && length > 0) {
      const ratio = remaining / length;
      return {
        x: start.x + (end.x - start.x) * ratio,
        y: start.y + (end.y - start.y) * ratio,
      };
    }
    remaining -= length;
  }
  return points.at(-1) ?? first;
}

function addPoints(points: ElkPoint[], offset: LayoutPoint): LayoutPoint[] {
  return points.map((point) => ({ x: point.x + offset.x, y: point.y + offset.y }));
}

/** 保留节点父相对坐标，同时把每条 ELK section 转为画布绝对坐标。 */
export function extractElkLayout(layout: ElkNode): {
  positions: Record<string, LayoutPosition>;
  edges: Record<string, LayoutEdgeRoute>;
} {
  const positions: Record<string, LayoutPosition> = {};
  const edges: Record<string, LayoutEdgeRoute> = {};
  const origins = new Map<string, LayoutPoint>([[layout.id, { x: 0, y: 0 }]]);

  // 第一遍先收集全部容器的绝对原点：ELK 可能把 LCA 为子容器的边放在 root.edges，
  // 同时标上 edge.container = 子容器 ID；若边收集早于子容器遍历就会漏加子容器偏移。
  const visitOrigins = (node: ElkNode, parent: string | undefined, parentOrigin: LayoutPoint): void => {
    const origin = { x: parentOrigin.x + (node.x ?? 0), y: parentOrigin.y + (node.y ?? 0) };
    origins.set(node.id, origin);
    positions[node.id] = {
      x: node.x ?? 0,
      y: node.y ?? 0,
      width: node.width ?? 0,
      height: node.height ?? 0,
      ...(parent ? { parent } : {}),
    };
    for (const child of node.children ?? []) visitOrigins(child, node.id, origin);
  };
  for (const child of layout.children ?? []) visitOrigins(child, undefined, { x: 0, y: 0 });

  const collectEdges = (node: ElkNode): void => {
    for (const edge of node.edges ?? []) {
      const container = edge.container ?? layout.id;
      const offset = origins.get(container)
        ?? (container === "root" ? origins.get(layout.id) : undefined)
        ?? { x: 0, y: 0 };
      for (const section of edge.sections ?? []) {
        const points = addPoints([
          section.startPoint,
          ...(section.bendPoints ?? []),
          section.endPoint,
        ], offset);
        if (points.length >= 2) {
          // ELK 已按标签占位排好标签坐标（相对 edge.container）：优先使用，避免 React Flow
          // 仍按折线弧长中点摆放，造成 `字段 ×N` 压在卡片文字或别的标签上。
          const placed = edge.labels?.[0];
          const labelPos = placed
            && typeof placed.x === "number"
            && typeof placed.y === "number"
            && typeof placed.width === "number"
            && typeof placed.height === "number"
            ? {
              x: offset.x + placed.x + placed.width / 2,
              y: offset.y + placed.y + placed.height / 2,
            }
            : routeLabelPosition(points);
          edges[edge.id] = { points, labelPos };
        }
      }
    }
    for (const child of node.children ?? []) collectEdges(child);
  };

  collectEdges(layout);
  return { positions, edges };
}
