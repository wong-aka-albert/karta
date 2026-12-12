/**
 * DSM 局部拓扑：把一格的证据树折叠成「文件对」级的最小 ELK 子图。
 *
 * DSM 单元格 → contributing 证据树 → 这里的文件对子图 → 点节点回到源码行，
 * 就是「矩阵 ↔ 局部 ELK ↔ 源码」三视图闭环的前两跳。纯函数，单测直接断言。
 */

import type { ElkNode } from "elkjs/lib/elk-api";
import type { ContributingView } from "../api/types";
import { ORTHOGONAL_ROUTING_OPTIONS } from "./routes";

export interface LocalTopologyNode {
  /** 文件路径（子图里天然唯一）。 */
  id: string;
  label: string;
  /** 该文件参与的调用点总数。 */
  callsites: number;
  /** 第一条可跳转的源码行。 */
  firstEvidence: { file: string; line: number } | null;
  /** 处在双向文件对里（局部循环）。 */
  reciprocal: boolean;
}

export interface LocalTopologyEdge {
  id: string;
  source: string;
  target: string;
  /** 该文件对选中的调用点数。 */
  count: number;
  /** 反向文件对也存在：局部循环。 */
  reciprocal: boolean;
  label: string;
}

export interface LocalTopology {
  nodes: LocalTopologyNode[];
  edges: LocalTopologyEdge[];
  /** 文件对超过预算时只保留调用点最多的部分。 */
  truncated: boolean;
}

/** 节点预算：局部拓扑只解释这一格，不需要把整仓铺开。 */
export const LOCAL_TOPOLOGY_MAX_NODES = 40;

interface PairAccumulator {
  src: string;
  dst: string;
  count: number;
}

/**
 * 证据树 → 文件对子图。
 *
 * - 节点 = 参与该格的文件对里的文件（去重）；
 * - 边 = 文件对（`callsites.length` 为权重）；双向文件对标记 `reciprocal`（局部循环）；
 * - 超过节点预算时按「调用点总数」降序保留，并置 `truncated`（不静默丢数据）。
 */
export function buildLocalTopology(
  view: ContributingView,
  maxNodes = LOCAL_TOPOLOGY_MAX_NODES,
): LocalTopology {
  const pairs = new Map<string, PairAccumulator>();
  const callsites = new Map<string, { total: number; first: { file: string; line: number } | null }>();
  for (const pkg of view.packages) {
    for (const pair of pkg.file_pairs) {
      const key = `${pair.src_file}\u0000${pair.dst_file}`;
      const existing = pairs.get(key);
      if (existing) {
        existing.count += pair.callsites.length;
      } else {
        pairs.set(key, { src: pair.src_file, dst: pair.dst_file, count: pair.callsites.length });
      }
      for (const file of [pair.src_file, pair.dst_file]) {
        const entry = callsites.get(file) ?? { total: 0, first: null };
        entry.total += pair.callsites.length;
        if (!entry.first) {
          const site = pair.callsites.find((item) => typeof item.file === "string" && item.file !== "");
          if (site?.file) entry.first = { file: site.file, line: site.line };
        }
        callsites.set(file, entry);
      }
    }
  }

  const orderedPairs = [...pairs.values()].sort(
    (left, right) =>
      right.count - left.count
      || left.src.localeCompare(right.src)
      || left.dst.localeCompare(right.dst),
  );
  const keep = new Set<string>();
  let truncated = false;
  for (const pair of orderedPairs) {
    const next = new Set(keep);
    next.add(pair.src);
    next.add(pair.dst);
    if (next.size > maxNodes) {
      truncated = true;
      continue;
    }
    keep.add(pair.src);
    keep.add(pair.dst);
  }

  const keptPairs = orderedPairs.filter((pair) => keep.has(pair.src) && keep.has(pair.dst));
  const reciprocalKeys = new Set(keptPairs.map((pair) => `${pair.src}\u0000${pair.dst}`));
  const isReciprocal = (pair: PairAccumulator) => reciprocalKeys.has(`${pair.dst}\u0000${pair.src}`);

  const nodes: LocalTopologyNode[] = [...keep]
    .sort((left, right) => (callsites.get(right)?.total ?? 0) - (callsites.get(left)?.total ?? 0)
      || left.localeCompare(right))
    .map((file) => {
      const entry = callsites.get(file);
      return {
        id: file,
        label: file,
        callsites: entry?.total ?? 0,
        firstEvidence: entry?.first ?? null,
        reciprocal: keptPairs.some((pair) => isReciprocal(pair) && (pair.src === file || pair.dst === file)),
      };
    });

  const edges: LocalTopologyEdge[] = keptPairs.map((pair, index) => ({
    id: `p${index}`,
    source: pair.src,
    target: pair.dst,
    count: pair.count,
    reciprocal: isReciprocal(pair),
    label: `×${pair.count}`,
  }));

  return { nodes, edges, truncated };
}

/** 局部拓扑的 ELK 输入：LR 分层 + 正交边，节点尺寸固定，避免文字抖动。 */
export function localTopologyGraph(topology: LocalTopology): ElkNode {
  return {
    id: "local-root",
    children: topology.nodes.map((node) => ({
      id: node.id,
      width: 196,
      height: 42,
    })),
    edges: topology.edges.map((edge) => ({
      id: edge.id,
      sources: [edge.source],
      targets: [edge.target],
    })),
    layoutOptions: LOCAL_TOPOLOGY_OPTIONS,
  };
}

export const LOCAL_TOPOLOGY_OPTIONS: Record<string, string> = {
  "elk.algorithm": "elk.layered",
  "elk.direction": "RIGHT",
  "elk.layered.cycleBreaking.strategy": "BFS",
  "elk.layered.crossingMinimization.strategy": "LAYER_SWEEP",
  "elk.layered.nodePlacement.strategy": "NETWORK_SIMPLEX",
  "elk.spacing.nodeNode": "18",
  "elk.layered.spacing.nodeNodeBetweenLayers": "46",
  "org.eclipse.elk.json.shapeCoords": "PARENT",
  "org.eclipse.elk.json.edgeCoords": "ROOT",
  ...ORTHOGONAL_ROUTING_OPTIONS,
};