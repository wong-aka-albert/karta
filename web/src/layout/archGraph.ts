import type { ElkNode } from "elkjs/lib/elk-api";
import type {
  ArchChannelCounts,
  ArchEdge,
  ArchNode,
  ArchitectureView,
  Provenance,
} from "../api/types";
import { ORTHOGONAL_ROUTING_OPTIONS } from "./routes";

/**
 * 架构复合图的 ELK 选项。
 *
 * **已知坑（elkjs 0.11.1，实测复现）**：在 `elk.hierarchyHandling = INCLUDE_CHILDREN`
 * 的嵌套复合图上开启 `elk.layered.considerModelOrder.strategy`（或
 * `forceNodeModelOrder`）会抛 `TypeError: Cannot read properties of undefined
 * (reading 'a')`，布局 Worker 整体失败。因此这里**永不开启**这两个选项：
 * 确定性的输入顺序由 [`architectureLayoutGraph`] 的稳定排序保证，
 * `archGraph.test.ts` 里留了「复合图能真实布局 + 选项里不含 considerModelOrder」的门禁。
 *
 * `edgeCoords: ROOT` + `shapeCoords: PARENT`：节点保持父相对坐标（React Flow 的
 * `parentId` 语义），边统一导出为画布绝对坐标；`extractElkLayout` 只在
 * `edge.container` 存在时叠加容器原点，ROOT 模式下 ELK 不再输出该字段，
 * 因此不会二次偏移（`routes.test.ts` 有对应断言）。
 */
export function archLayoutOptions(direction: "DOWN" | "RIGHT"): Record<string, string> {
  return {
    "elk.algorithm": "elk.layered",
    "elk.direction": direction,
    "elk.hierarchyHandling": "INCLUDE_CHILDREN",
    "elk.layered.cycleBreaking.strategy": "BFS",
    "elk.layered.crossingMinimization.strategy": "LAYER_SWEEP",
    "elk.layered.nodePlacement.strategy": "NETWORK_SIMPLEX",
    "elk.spacing.nodeNode": "52",
    "elk.layered.spacing.nodeNodeBetweenLayers": "72",
    "org.eclipse.elk.json.shapeCoords": "PARENT",
    "org.eclipse.elk.json.edgeCoords": "ROOT",
    ...ORTHOGONAL_ROUTING_OPTIONS,
  };
}

export const ARCH_LAYOUT_OPTIONS: Record<string, string> = archLayoutOptions("DOWN");

export function architectureLayoutGraph(
  data: Pick<ArchitectureView, "nodes" | "edges">,
): ElkNode {
  const byParent = new Map<string | undefined, ArchNode[]>();
  const byId = new Map(data.nodes.map((node) => [node.id, node]));
  const containers = new Map<string, ElkNode>();
  for (const node of data.nodes) {
    const siblings = byParent.get(node.parent) ?? [];
    siblings.push(node);
    byParent.set(node.parent, siblings);
  }
  const build = (node: ArchNode): ElkNode => {
    const children = (byParent.get(node.id) ?? []).map(build);
    const nested = children.length > 0;
    const elkNode: ElkNode = {
      id: node.id,
      ...(nested ? {} : { width: node.kind === "file" ? 238 : 250, height: 112 }),
      children,
      ...(nested ? {
        layoutOptions: {
          "elk.padding": "[top=94,left=20,bottom=20,right=20]",
          "elk.spacing.nodeNode": "28",
        },
      } : {}),
    };
    containers.set(node.id, elkNode);
    return elkNode;
  };
  const root: ElkNode = {
    id: "root",
    children: (byParent.get(undefined) ?? []).map(build),
  };
  containers.set(root.id, root);

  const commonContainer = (source: string, target: string): string => {
    const ancestors = new Set<string>();
    let current: string | undefined = source;
    while (current) {
      ancestors.add(current);
      current = byId.get(current)?.parent;
    }
    current = target;
    while (current && !ancestors.has(current)) current = byId.get(current)?.parent;
    return current ?? "root";
  };

  data.edges.forEach((edge, index) => {
    const container = containers.get(commonContainer(edge.src, edge.dst)) ?? root;
    const elkEdge = {
      id: `e${index}`,
      sources: [edge.src],
      targets: [edge.dst],
    };
    container.edges = [...(container.edges ?? []), elkEdge];
  });
  return root;
}

/** 运行时跨端通道：只要出现就一定是虚线（不是源码直连）。 */
const RUNTIME_CHANNEL_KEYS = ["http_rpc", "event", "shared_table"] as const;

export type ArchChannelKey = keyof ArchChannelCounts;

export interface ArchChannelBadge {
  key: ArchChannelKey;
  /** 通道短名（微徽章文案）。 */
  label: string;
  count: number;
}

const CHANNEL_LABELS: Record<ArchChannelKey, string> = {
  code: "代码",
  type_only: "类型",
  manifest: "清单",
  http_rpc: "HTTP",
  event: "事件",
  shared_table: "表",
};

/** 通道微徽章的固定顺序（与 core `ArchChannelCounts::add` 的归类一致）。 */
const CHANNEL_ORDER: ArchChannelKey[] = [
  "code",
  "type_only",
  "manifest",
  "http_rpc",
  "event",
  "shared_table",
];

/** 只列非零通道；顺序固定，便于断言与图例说明。 */
export function channelBadges(counts: ArchChannelCounts): ArchChannelBadge[] {
  return CHANNEL_ORDER
    .filter((key) => counts[key] > 0)
    .map((key) => ({ key, label: CHANNEL_LABELS[key], count: counts[key] }));
}

/** 多通道折叠时的微徽章文案；只有一条通道时返回空串（单通道边保持干净）。 */
export function multiChannelBadge(counts: ArchChannelCounts): string {
  const badges = channelBadges(counts);
  return badges.length >= 2 ? badges.map((badge) => badge.label).join("·") : "";
}

const PROVENANCE_RANK: Record<Provenance, number> = {
  exact_compiler: 5,
  contract_anchored: 4,
  static_normalized: 3,
  heuristic_ast: 2,
  speculative: 1,
};

/** 高置信 = `static_normalized` 及以上（编译数据库 / 契约锚定 / 静态规范化）。 */
export function isHighConfidence(provenance: Provenance): boolean {
  return PROVENANCE_RANK[provenance] >= PROVENANCE_RANK.static_normalized;
}

export interface ArchEdgeVisual {
  /** 边标签文本：`✂ ×12 代码·HTTP`（MFAS 剪刀、折叠文件对数与多通道微徽章）。 */
  label: string;
  stroke: string;
  strokeDasharray?: string;
  className: string;
  /** 标签自身的语义 class：标签渲染在独立层，祖先选择器匹配不到它。 */
  labelClass: string;
  /** 实线 = 高置信源码/契约；虚线 = 跨端运行期 / 启发式 / 拆环建议。 */
  solid: boolean;
  /** MFAS 推荐拆环边（橙色虚线 + 剪刀）。 */
  mfas: boolean;
  /** 多通道微徽章（≥2 条通道时非空）。 */
  badge: string;
  channelBadges: ArchChannelBadge[];
}

/**
 * 架构边的视觉口径（v1 字段）。
 *
 * 优先级：MFAS 拆环建议（橙虚线 + ✂）> 循环回边（红虚线 ↺）> 运行时跨端通道或启发式精度
 * （虚线）> 高置信源码/契约（实线）。颜色沿用契约/数据/清单的语义色；
 * 同对容器的多通道折叠成一条边，并在标签里挂通道微徽章。
 */
export function archEdgeVisual(edge: Pick<
  ArchEdge,
  "is_feedback_cycle" | "unique_file_pairs" | "channel_counts" | "max_provenance" | "mfas_break_recommended"
>): ArchEdgeVisual {
  const channels = edge.channel_counts;
  const badges = channelBadges(channels);
  const badge = multiChannelBadge(channels);
  const runtime = RUNTIME_CHANNEL_KEYS.some((key) => channels[key] > 0);
  const highConfidence = isHighConfidence(edge.max_provenance);
  const mfas = edge.mfas_break_recommended;
  const prefix = mfas ? "✂ " : edge.is_feedback_cycle ? "↺ " : "";
  const label = `${prefix}×${edge.unique_file_pairs}${badge ? ` ${badge}` : ""}`;

  if (mfas) {
    return {
      label,
      stroke: "var(--mfas-break)",
      strokeDasharray: "8 4",
      className: "mfas-edge dashed-edge",
      labelClass: "edge-mfas",
      solid: false,
      mfas: true,
      badge,
      channelBadges: badges,
    };
  }
  if (edge.is_feedback_cycle) {
    return {
      label,
      stroke: "var(--sem-risk)",
      strokeDasharray: "7 5",
      className: "feedback-edge dashed-edge",
      labelClass: "edge-cycle",
      solid: false,
      mfas: false,
      badge,
      channelBadges: badges,
    };
  }
  if (runtime) {
    const tableOnly = channels.http_rpc === 0 && channels.event === 0 && channels.shared_table > 0;
    return {
      label,
      stroke: tableOnly ? "var(--data-fk)" : "var(--accent)",
      strokeDasharray: "6 4",
      className: "boundary-edge dashed-edge",
      labelClass: tableOnly ? "edge-table" : "edge-http",
      solid: false,
      mfas: false,
      badge,
      channelBadges: badges,
    };
  }
  if (!highConfidence) {
    return {
      label,
      stroke: "var(--edge-default)",
      strokeDasharray: "6 4",
      className: "heuristic-edge dashed-edge",
      labelClass: "edge-heuristic",
      solid: false,
      mfas: false,
      badge,
      channelBadges: badges,
    };
  }
  return {
    label,
    stroke: channels.manifest > 0 ? "var(--sem-manifest)" : "var(--edge-default)",
    className: channels.manifest > 0 ? "manifest-edge" : "",
    labelClass: channels.manifest > 0 ? "edge-manifest" : "",
    solid: true,
    mfas: false,
    badge,
    channelBadges: badges,
  };
}