import type { ButterflyEdge, ContextSide, Relation } from "../../api/types";

/** React Flow / ELK 共用的卡片身份；原始符号 ID 只保留在证据字段里。 */
export function butterflyNodeKey(side: ContextSide, id: string): string {
  return `${side}:${id}`;
}

/** 后端已经确定侧别，前端不得再按裸 ID 猜测端点。 */
export function butterflyEdgeEndpoints(edge: ButterflyEdge): { source: string; target: string } {
  return {
    source: butterflyNodeKey(edge.src_side, edge.src),
    target: butterflyNodeKey(edge.dst_side, edge.dst),
  };
}

export interface ButterflyEdgeVisual {
  stroke: string;
  strokeDasharray?: string;
}

/** 与 BUTTERFLY_LEGEND_ITEMS 一一对应；只消费真实 Relation 枚举。 */
export function butterflyEdgeVisual(relation: Relation): ButterflyEdgeVisual {
  if (relation === "implements" || relation === "inherits") {
    return { stroke: "var(--sem-trait)", strokeDasharray: "6 4" };
  }
  if (relation === "has_field") {
    return { stroke: "var(--sem-struct)", strokeDasharray: "2 3" };
  }
  if (relation === "imports" || relation === "references" || relation === "uses") {
    return { stroke: "var(--edge-ref)", strokeDasharray: "2 3" };
  }
  return { stroke: "var(--edge-default)" };
}
