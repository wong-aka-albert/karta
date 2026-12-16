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

  const collectEdges = (node: ElkNode): void => {
    for (const edge of node.edges ?? []) {
      const offset = origins.get(edge.container ?? "root") ?? { x: 0, y: 0 };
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
  };

  const visit = (node: ElkNode, parent: string | undefined, parentOrigin: LayoutPoint): void => {
    const origin = { x: parentOrigin.x + (node.x ?? 0), y: parentOrigin.y + (node.y ?? 0) };
    origins.set(node.id, origin);
    positions[node.id] = {
      x: node.x ?? 0,
      y: node.y ?? 0,
      width: node.width ?? 0,
      height: node.height ?? 0,
      ...(parent ? { parent } : {}),
    };
    collectEdges(node);
    for (const child of node.children ?? []) visit(child, node.id, origin);
  };

  collectEdges(layout);
  for (const child of layout.children ?? []) visit(child, undefined, { x: 0, y: 0 });
  return { positions, edges };
}
