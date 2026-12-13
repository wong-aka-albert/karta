import type { ElkNode } from "elkjs/lib/elk-api";
import type { DomainModelView } from "../api/types";
import { ORTHOGONAL_ROUTING_OPTIONS } from "./routes";

export const BUSINESS_LAYOUT_OPTIONS: Record<string, string> = {
  "elk.algorithm": "elk.layered",
  "elk.direction": "RIGHT",
  "elk.hierarchyHandling": "INCLUDE_CHILDREN",
  "elk.layered.cycleBreaking.strategy": "BFS",
  "elk.layered.crossingMinimization.strategy": "LAYER_SWEEP",
  "elk.layered.nodePlacement.strategy": "NETWORK_SIMPLEX",
  "elk.spacing.nodeNode": "42",
  "elk.layered.spacing.nodeNodeBetweenLayers": "84",
  ...ORTHOGONAL_ROUTING_OPTIONS,
};

const CONTAINER_PADDING = "[top=64,left=20,bottom=20,right=20]";

function attachEdges(
  root: ElkNode,
  containers: Map<string, ElkNode>,
  nodeContainers: Map<string, string>,
  edges: Array<{ src: string; dst: string }>,
): void {
  edges.forEach((edge, index) => {
    const srcContainer = nodeContainers.get(edge.src);
    const dstContainer = nodeContainers.get(edge.dst);
    const container = srcContainer !== undefined && srcContainer === dstContainer
      ? containers.get(srcContainer)
      : undefined;
    const target = container ?? root;
    target.edges = [...(target.edges ?? []), {
      id: `e${index}`,
      sources: [edge.src],
      targets: [edge.dst],
    }];
  });
}

/** 全仓概览节点较多时折叠卡片内方法列表，保证 fitView 可读性。 */
export function isCompactDomainOverview(data: Pick<DomainModelView, "scope" | "nodes">): boolean {
  return !data.scope && data.nodes.length > 24;
}

/** 领域类型按分组或文件形成一层复合容器，边挂在最低共同祖先。 */
export function domainLayoutGraph(data: Pick<DomainModelView, "scope" | "containers" | "nodes" | "edges">): ElkNode {
  const compact = isCompactDomainOverview(data);
  const root: ElkNode = {
    id: "root",
    children: [],
    // 根图横纵比：模块容器默认会排成一根很高的竖列，首屏适配缩放被迫压得很小。
    layoutOptions: { "elk.aspectRatio": "1.6", "elk.spacing.nodeNode": "52" },
  };
  const containers = new Map<string, ElkNode>();
  const nodeContainers = new Map<string, string>();
  for (const container of data.containers) {
    const children = data.nodes
      .filter((node) => node.container_id === container.id)
      .map((node) => ({
        id: node.id,
        width: compact ? 256 : 292,
        height: compact ? 112 : 136 + Math.min(5, node.sample_methods.length) * 20,
      }));
    for (const child of children) nodeContainers.set(child.id, container.id);
    containers.set(container.id, {
      id: container.id,
      children,
      layoutOptions: {
        "elk.padding": CONTAINER_PADDING,
        "elk.spacing.nodeNode": "26",
        // 容器横纵比：没有它时多类型容器会被压成极窄单列，卡片只能纵向堆叠。
        "elk.aspectRatio": "1.6",
      },
    });
  }
  root.children = [...containers.values()];
  attachEdges(root, containers, nodeContainers, data.edges);
  return root;
}
