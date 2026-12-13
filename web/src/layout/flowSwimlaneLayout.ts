/**
 * 业务流程「横泳道」布局引擎（Phase 3 Step 9 / ADR-2）。
 *
 * 本文件包含:
 * - [`flowSwimlaneGraph`] —把 `BusinessFlowView` 的 ICFG 摊成**完全扁平**的 ELK 图
 *   （四条泳道只是节点的 `lane` 标签 + `crossingMinimizationId`，**绝不建泳道父容器**）；
 * - [`FLOW_SWIMLANE_OPTIONS`] —`layered` + `RIGHT` + `MODEL_ORDER` 破环 + `groupModelOrder`
 *   破平 + `FIXED_SIDE` 端口的固定配方；
 * - [`projectSwimlaneBands`] —ELK 坐标后的确定性垂向带投影：保证 `client < middleware <
 *   domain < data_cache` 四条 Y 带严格分离、同泳道内零重叠，并同步平移正交边折点；
 * - [`layoutFlowSwimlane`] —「构图 → 真实 ELK → 带投影」的一次性编排（Vitest 几何门禁与
 *   任何非 Worker 调用方共用；浏览器里仍由 `elk.worker.ts` 在独立线程跑同一份图）。
 *
 * 为什么必须是扁平图（硬约束）:
 * - 泳道父容器 + `INCLUDE_CHILDREN` 会让 `Domain → Data & Cache → Domain` 在 ELK 父图里
 *   形成二元环，整条边绕图两圈；`elkjs 0.11.x` 在嵌套容器下开 `considerModelOrder` 还会直接崩溃。
 *   因此泳道只作为**语义标签**参与 `groupModelOrder`，绝不出现在父子结构里；
 * - `elkjs 0.11.x` 的 JSON 适配器无法实例化 `cmEnforcedGroupOrders`（int 列表属性），
 *   传进去会抛 `IllegalStateException`。因此只传 `cmGroupOrderStrategy` + 每个节点的
 *   `crossingMinimizationId`；Y 带的严格有序由 [`projectSwimlaneBands`] 兜底保证。
 */

import type { ElkNode } from "elkjs/lib/elk-api";
import type { BusinessFlowEdge, BusinessFlowNode, FlowEffect, FlowLane } from "../api/types";
import { ORTHOGONAL_ROUTING_OPTIONS, routeLabelPosition } from "./routes";
import type { LayoutEdgeRoute, LayoutPoint, LayoutPosition } from "./types";

/** 四条固定水平泳道，自上而下；顺序即 Y 带顺序。 */
export const SWIMLANES: readonly FlowLane[] = ["client", "middleware", "domain", "data_cache"];

export const SWIMLANE_LABELS: Record<FlowLane, string> = {
  client: "Client / 前端",
  middleware: "Middleware / 管道",
  domain: "Domain / Handler",
  data_cache: "Data & Cache / 外部",
};

/** 泳道带之间的最小净空（Y 方向）：几何门禁要求严格分离，这里留出可读留白。 */
export const SWIMLANE_LANE_GAP = 72;
/** 同泳道内的节点最小间距（正常情况 ELK 已保证，投影只做兜底补正）。 */
export const SWIMLANE_NODE_GAP = 24;

export const SWIMLANE_NODE_WIDTH = 208;
/** 标准卡片的最小高度；有谓词/副作用/风险行时由 [`flowNodeSize`] 按行数加高。 */
export const SWIMLANE_NODE_HEIGHT = 64;
/** 早退胶囊：足够放下「404 Not Found」+ 状态码徽章的胶囊盒（不再是 40px 直角方框）。 */
export const SWIMLANE_EARLY_EXIT_WIDTH = 176;
export const SWIMLANE_EARLY_EXIT_HEIGHT = 44;
export const SWIMLANE_PURE_WIDTH = 176;
export const SWIMLANE_PURE_HEIGHT = 48;

/**
 * 卡片内部行高预算（与 `views-flow.css` 的 `.flow-node-card` 规则逐项对齐）。
 *
 * 卡片高度必须由**内容**算出来，而不是固定 64px 再 `overflow: hidden`：
 * `head + label + predicate + effects + risk` 五行真实占用约 89px，固定高度会把
 * 底部的副作用点与「⚠ 一致性风险」整行裁掉。这里的数字就是 CSS 的行高/间距，
 * 改 CSS 时必须同步改这里（`flowSwimlaneLayout.test.ts` 有门禁）。
 */
export const CARD_PADDING_Y = 12; // 6px 上下 padding
export const CARD_HEAD_HEIGHT = 13; // .flow-node-head（9.5px × 1.35）
export const CARD_LABEL_HEIGHT = 16; // .flow-node-label（11.5px × 1.35）
export const CARD_ROW_HEIGHT = 14; // predicate / effects / risk 单行
export const CARD_ROW_GAP = 2; // .flow-node-card 的 flex gap

/** 泳道标签条与节点带之间的留白（仅渲染用，不参与 ELK；留足顶部标题空隙）。 */
export const SWIMLANE_BAND_PADDING = 32;

export function laneIndex(lane: FlowLane): number {
  const index = SWIMLANES.indexOf(lane);
  return index < 0 ? SWIMLANES.length : index;
}

/** 早退胶囊（4xx/5xx 终态）用更小的盒子，紧贴触发它的菱形。 */
export function isEarlyExitNode(node: Pick<BusinessFlowNode, "http_status">): boolean {
  return node.http_status !== null && node.http_status >= 400;
}

/**
 * 「回滚路径上仍已提交」的一致性风险口径（与 `flowShared.irreversibleEffects` 同一份规则）。
 *
 * 放在 layout 里是因为卡片高度要按「有没有风险行」算；`flowShared` 反向复用本函数，
 * 避免同一规则出现第二份实现（layout 不 import 任何 view 代码，也不会成环）。
 */
export function isIrreversibleEffect(
  effect: Pick<FlowEffect, "kind" | "status" | "modality" | "tx_escaped" | "transactional_outbox" | "consistency_risk">,
): boolean {
  return effect.consistency_risk !== null
    || (effect.tx_escaped && effect.kind === "db_write")
    || (
      effect.status === "committed"
      && effect.modality === "must"
      && effect.kind === "event_emit"
      && effect.transactional_outbox === false
    );
}

/** 卡片里除 head/label 之外还有几行（谓词 / 副作用 / 风险），决定卡片高度。 */
export function flowCardRows(
  node: Pick<BusinessFlowNode, "predicate" | "effects">,
): { predicate: boolean; effects: boolean; risk: boolean; total: number } {
  const predicate = node.predicate !== null;
  const effects = node.effects.length > 0;
  const risk = node.effects.some(isIrreversibleEffect);
  const total = (predicate ? 1 : 0) + (effects ? 1 : 0) + (risk ? 1 : 0);
  return { predicate, effects, risk, total };
}

/**
 * 卡片尺寸 = 内容自适应。
 *
 * 高度按 [`flowCardRows`] 的行数累加（不再裁切谓词/副作用/风险），宽度按形态固定，
 * 保证 ELK 的输入完全确定：同一份 ICFG 两次得到同一组尺寸。
 */
export function flowNodeSize(
  node: Pick<BusinessFlowNode, "http_status" | "folded_pure" | "predicate" | "effects">,
): {
  width: number;
  height: number;
} {
  const content = CARD_PADDING_Y
    + CARD_HEAD_HEIGHT
    + CARD_LABEL_HEIGHT
    + flowCardRows(node).total * (CARD_ROW_HEIGHT + CARD_ROW_GAP);
  if (isEarlyExitNode(node)) {
    return {
      width: SWIMLANE_EARLY_EXIT_WIDTH,
      height: Math.max(SWIMLANE_EARLY_EXIT_HEIGHT, Math.round(content)),
    };
  }
  if (node.folded_pure) {
    return {
      width: SWIMLANE_PURE_WIDTH,
      height: Math.max(SWIMLANE_PURE_HEIGHT, Math.round(content)),
    };
  }
  return {
    width: SWIMLANE_NODE_WIDTH,
    height: Math.max(SWIMLANE_NODE_HEIGHT, Math.round(content)),
  };
}

/**
 * 扁平横泳道的 ELK 配方。
 *
 * 关键点逐项锁定（`docs/phase3-flow-plan.md` 硬约束 #5）:
 * - `layered` + `RIGHT`：时间轴向右，泳道在 Y 上分层；
 * - `cycleBreaking: MODEL_ORDER`：主干按拓扑主序输入，循环回边不会翻转主时间轴；
 * - `groupModelOrder.cmGroupOrderStrategy: ENFORCED` + 节点 `crossingMinimizationId`：
 *   跨泳道往返时优先保持同泳道相邻，减少无谓绕行；
 * - `portConstraints: FIXED_SIDE`：入边走 WEST、主干出边走 EAST、失败/早退走 SOUTH；
 * - **不传** `hierarchyHandling`（扁平图不需要 `INCLUDE_CHILDREN`），
 *   **不传** `cmEnforcedGroupOrders`（`elkjs 0.11.x` 会抛异常）。
 */
export const FLOW_SWIMLANE_OPTIONS: Record<string, string> = {
  "elk.algorithm": "layered",
  "elk.direction": "RIGHT",
  "elk.layered.cycleBreaking.strategy": "MODEL_ORDER",
  "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
  "elk.layered.considerModelOrder.components": "MODEL_ORDER",
  "elk.layered.considerModelOrder.groupModelOrder.cmGroupOrderStrategy": "ENFORCED",
  "elk.layered.crossingMinimization.strategy": "LAYER_SWEEP",
  "elk.layered.nodePlacement.strategy": "BRANDES_KOEPF",
  "elk.spacing.nodeNode": "36",
  "elk.layered.spacing.nodeNodeBetweenLayers": "96",
  "elk.aspectRatio": "2.4",
  ...ORTHOGONAL_ROUTING_OPTIONS,
};

/** 端口的三个可用侧；早退/失败分支走 SOUTH，其余走 EAST。 */
export type FlowPortSide = "west" | "east" | "south";

export function flowPortId(nodeId: string, side: FlowPortSide): string {
  return `${nodeId}::${side}`;
}

/** ICFG 边在扁平图里的稳定 id：`e0`、`e1`…（渲染层与几何投影共用同一约定）。 */
export function flowEdgeId(index: number): string {
  return `e${index}`;
}

export interface FlowSwimlaneInput {
  nodes: readonly BusinessFlowNode[];
  edges: readonly BusinessFlowEdge[];
}

/**
 * 主干模型序：从入口（无入边的节点）出发做确定性 DFS，其余节点按 `lane → id` 收尾。
 *
 * ELK 的 `MODEL_ORDER` 破环与 `considerModelOrder` 都读 `children` 的顺序，
 * 因此这个顺序必须完全确定（同一份 ICFG 两次得到同一布局）。
 */
export function modelOrder(input: FlowSwimlaneInput): string[] {
  const nodeById = new Map<string, BusinessFlowNode>();
  for (const node of input.nodes) {
    if (!nodeById.has(node.id)) nodeById.set(node.id, node);
  }
  const outgoing = new Map<string, string[]>();
  const incoming = new Map<string, number>();
  for (const id of nodeById.keys()) {
    outgoing.set(id, []);
    incoming.set(id, 0);
  }
  for (const edge of input.edges) {
    if (!nodeById.has(edge.src) || !nodeById.has(edge.dst)) continue;
    if (edge.src === edge.dst || edge.is_back_edge) continue;
    outgoing.get(edge.src)?.push(edge.dst);
    incoming.set(edge.dst, (incoming.get(edge.dst) ?? 0) + 1);
  }
  const rank = (id: string): [number, string] => [laneIndex(nodeById.get(id)?.lane ?? "domain"), id];
  const compare = (left: string, right: string): number => {
    const [leftLane, leftId] = rank(left);
    const [rightLane, rightId] = rank(right);
    return leftLane - rightLane || leftId.localeCompare(rightId);
  };
  for (const targets of outgoing.values()) targets.sort(compare);

  const roots = [...nodeById.keys()].filter((id) => (incoming.get(id) ?? 0) === 0).sort(compare);
  const ordered: string[] = [];
  const seen = new Set<string>();
  const visit = (id: string): void => {
    if (seen.has(id)) return;
    seen.add(id);
    ordered.push(id);
    for (const next of outgoing.get(id) ?? []) visit(next);
  };
  for (const root of roots) visit(root);
  for (const id of [...nodeById.keys()].sort(compare)) visit(id);
  return ordered;
}

/**
 * 该节点是否有一条「失败/早退」出边（决定要不要额外声明 SOUTH 端口）。
 *
 * 口径对齐 Rust `IcfgEdgeKind`：`exception` 出边，以及任何指向早退胶囊的边，
 * 都从菱形/步骤的南侧离开——早退分支因此不会跟主干抢 EAST 端口。
 */
function needsSouthPort(
  nodeId: string,
  edges: readonly BusinessFlowEdge[],
  nodeById: ReadonlyMap<string, BusinessFlowNode>,
): boolean {
  return edges.some((edge) => {
    if (edge.src !== nodeId) return false;
    if (edge.kind === "exception") return true;
    const target = nodeById.get(edge.dst);
    return target !== undefined && isEarlyExitNode(target);
  });
}

/**
 * 节点的全部端口侧：WEST 恒定作为入端口，EAST 恒定作为主干出端口，
 * 失败/早退时再加 SOUTH。**ELK 端口、ReactFlow `<Handle>` 与边端点共用这一份口径**。
 */
export function flowNodePorts(
  nodeId: string,
  edges: readonly BusinessFlowEdge[],
  nodeById: ReadonlyMap<string, BusinessFlowNode>,
): FlowPortSide[] {
  const sides: FlowPortSide[] = ["west", "east"];
  if (needsSouthPort(nodeId, edges, nodeById)) sides.push("south");
  return sides;
}

/** 边从源的哪一侧离开：失败/早退走 SOUTH，其余走 EAST（与 [`flowNodePorts`] 同一口径）。 */
export function flowEdgeSourceSide(
  edge: BusinessFlowEdge,
  nodeById: ReadonlyMap<string, BusinessFlowNode>,
): FlowPortSide {
  if (needsSouthPort(edge.src, [edge], nodeById)) return "south";
  const target = nodeById.get(edge.dst);
  return target !== undefined && isEarlyExitNode(target) ? "south" : "east";
}

/**
 * 构造 ELK 图：**完全扁平**的 `children`（无泳道父容器）。
 *
 * 节点尺寸、端口与顺序全部来自 ICFG 本身，不含任何屏幕状态：
 * 同一份 ICFG 两次构图逐字段相同。
 */
export function flowSwimlaneGraph(input: FlowSwimlaneInput): ElkNode {
  const nodeById = new Map<string, BusinessFlowNode>();
  for (const node of input.nodes) {
    if (!nodeById.has(node.id)) nodeById.set(node.id, node);
  }
  const ordered = modelOrder(input).filter((id) => nodeById.has(id));
  const children = ordered.map((id) => {
    const node = nodeById.get(id);
    if (!node) throw new Error(`横泳道布局引用了不存在的节点:${id}`);
    const size = flowNodeSize(node);
    const ports = flowNodePorts(id, input.edges, nodeById).map((side) => ({
      id: flowPortId(id, side),
      layoutOptions: { "elk.port.side": side.toUpperCase(), "elk.port.index": "0" },
    }));
    return {
      id,
      width: size.width,
      height: size.height,
      layoutOptions: {
        "elk.portConstraints": "FIXED_SIDE",
        "elk.layered.considerModelOrder.groupModelOrder.crossingMinimizationId": String(laneIndex(node.lane)),
      },
      ports,
    };
  });

  const edges: NonNullable<ElkNode["edges"]> = [];
  input.edges.forEach((edge, index) => {
    if (!nodeById.has(edge.src) || !nodeById.has(edge.dst)) return;
    edges.push({
      id: flowEdgeId(index),
      sources: [flowPortId(edge.src, flowEdgeSourceSide(edge, nodeById))],
      targets: [flowPortId(edge.dst, "west")],
    });
  });

  return { id: "root", children, edges };
}

export interface LaneBand {
  lane: FlowLane;
  /** 带内节点的最小 Y（含）。 */
  min: number;
  /** 带内节点的最大 Y + 高度（含）。 */
  max: number;
}

export interface SwimlaneGeometry {
  positions: Record<string, LayoutPosition>;
  edges: Record<string, LayoutEdgeRoute>;
  /** 非空泳道的最终 Y 带；空泳道为 null。 */
  bands: Record<FlowLane, LaneBand | null>;
  /** 内容包围盒（含边的折点），供 ReactFlow fitView 与泳道条渲染使用。 */
  bounds: { minX: number; minY: number; maxX: number; maxY: number };
}

export interface SwimlaneProjectionOptions {
  /** 泳道带之间的最小净空；缺省 [`SWIMLANE_LANE_GAP`]。 */
  laneGap?: number;
  /** 同泳道内节点最小间距；缺省 [`SWIMLANE_NODE_GAP`]。 */
  nodeGap?: number;
}

interface MutableRect {
  id: string;
  lane: FlowLane;
  x: number;
  y: number;
  width: number;
  height: number;
}

const EPSILON = 0.5;

function rectsOverlap(left: MutableRect, right: MutableRect): boolean {
  const overlapX = Math.min(left.x + left.width, right.x + right.width) - Math.max(left.x, right.x);
  const overlapY = Math.min(left.y + left.height, right.y + right.height) - Math.max(left.y, right.y);
  return overlapX > EPSILON && overlapY > EPSILON;
}

/**
 * 把 ELK 坐标投影成「严格分带」的横泳道几何。
 *
 * 算法是确定性的单遍线性带投影（顺序固定为 `client → middleware → domain → data_cache`）:
 * 1. 逐泳道取节点 Y 区间，累计平移量 `dy`：只要当前带的顶边高于上一条带的底边 + `laneGap`，
 *    就把这条带（及其后所有带）整体下移相同的量——**最小偏移**，不改 X；
 * 2. 同泳道内按 (y, x, id) 顺序做一次贪心补正：与已放置节点重叠就下移到其底边 + `nodeGap`。
 *    ELK 正常情况下不会重叠，这一步只为「零重叠」硬门禁兜底；
 * 3. 边的折点同步平移：首点跟随 `src` 节点、末点跟随 `dst` 节点（保证端点永远贴在端口上），
 *    中间折点按自身 Y 落到最近泳道的位移；随后逐段恢复正交
 *    （横段对齐 Y、竖段对齐 X，端点侧优先），折线因此保持正交且不脱离节点。
 */
export function projectSwimlaneBands(
  positions: Record<string, LayoutPosition>,
  edges: Record<string, LayoutEdgeRoute>,
  input: FlowSwimlaneInput,
  options: SwimlaneProjectionOptions = {},
): SwimlaneGeometry {
  const laneGap = options.laneGap ?? SWIMLANE_LANE_GAP;
  const nodeGap = options.nodeGap ?? SWIMLANE_NODE_GAP;
  const laneOfNode = new Map<string, FlowLane>();
  for (const node of input.nodes) {
    if (!laneOfNode.has(node.id)) laneOfNode.set(node.id, node.lane);
  }

  const rects: MutableRect[] = [];
  for (const [id, position] of Object.entries(positions)) {
    const lane = laneOfNode.get(id);
    if (lane === undefined) continue;
    rects.push({ id, lane, x: position.x, y: position.y, width: position.width, height: position.height });
  }

  const nodeDelta = new Map<string, number>();
  const laneDelta = new Map<FlowLane, number>();
  /** 每个泳道平移前的原始 Y 区间；中间折点按它找最近泳道。 */
  const originalBounds = new Map<FlowLane, { top: number; bottom: number }>();
  let running = 0;
  let placedBottom = Number.NEGATIVE_INFINITY;
  for (const lane of SWIMLANES) {
    const inLane = rects.filter((rect) => rect.lane === lane).sort((left, right) => (
      left.y - right.y || left.x - right.x || left.id.localeCompare(right.id)
    ));
    if (inLane.length === 0) {
      laneDelta.set(lane, running);
      continue;
    }
    const originalTop = Math.min(...inLane.map((rect) => rect.y));
    const originalBottom = Math.max(...inLane.map((rect) => rect.y + rect.height));
    originalBounds.set(lane, { top: originalTop, bottom: originalBottom });
    const top = originalTop + running;
    if (placedBottom !== Number.NEGATIVE_INFINITY && top < placedBottom + laneGap) {
      running += placedBottom + laneGap - top;
    }
    const placed: MutableRect[] = [];
    for (const rect of inLane) {
      let y = rect.y + running;
      let overlapping = true;
      while (overlapping) {
        overlapping = false;
        for (const other of placed) {
          if (!rectsOverlap({ ...rect, y }, other)) continue;
          y = Math.max(y, other.y + other.height + nodeGap);
          overlapping = true;
        }
      }
      nodeDelta.set(rect.id, y - rect.y);
      placed.push({ ...rect, y });
      rect.y = y;
    }
    laneDelta.set(lane, running);
    placedBottom = Math.max(...placed.map((rect) => rect.y + rect.height));
  }

  /** 中间折点按原 Y 落到最近泳道带的位移（同距离取更靠上的泳道，保证确定性）。 */
  const shiftForY = (y: number): number => {
    let bestDelta = 0;
    let bestDistance = Number.POSITIVE_INFINITY;
    for (const lane of SWIMLANES) {
      const bounds = originalBounds.get(lane);
      if (!bounds) continue;
      const distance = y < bounds.top ? bounds.top - y : y > bounds.bottom ? y - bounds.bottom : 0;
      // 严格小于才覆盖：SWIMLANES 是有序的，距离相同时也因此保留更靠上的泳道。
      if (distance < bestDistance) {
        bestDistance = distance;
        bestDelta = laneDelta.get(lane) ?? 0;
      }
    }
    return bestDelta;
  };

  const projectedPositions: Record<string, LayoutPosition> = {};
  let minX = Number.POSITIVE_INFINITY;
  let minY = Number.POSITIVE_INFINITY;
  let maxX = Number.NEGATIVE_INFINITY;
  let maxY = Number.NEGATIVE_INFINITY;
  for (const [id, position] of Object.entries(positions)) {
    const delta = nodeDelta.get(id);
    if (delta === undefined) {
      projectedPositions[id] = position;
      continue;
    }
    const next: LayoutPosition = { ...position, y: position.y + delta };
    projectedPositions[id] = next;
    minX = Math.min(minX, next.x);
    minY = Math.min(minY, next.y);
    maxX = Math.max(maxX, next.x + next.width);
    maxY = Math.max(maxY, next.y + next.height);
  }

  const edgeOfId = new Map<string, BusinessFlowEdge>();
  input.edges.forEach((edge, index) => {
    edgeOfId.set(flowEdgeId(index), edge);
  });
  const projectedEdges: Record<string, LayoutEdgeRoute> = {};
  for (const [id, route] of Object.entries(edges)) {
    const points = route.points;
    if (points.length === 0) {
      projectedEdges[id] = route;
      continue;
    }
    const edge = edgeOfId.get(id);
    const srcDelta = edge ? nodeDelta.get(edge.src) : undefined;
    const dstDelta = edge ? nodeDelta.get(edge.dst) : undefined;
    const shifted = points.map((point, index) => {
      const fixed = index === 0 ? srcDelta : index === points.length - 1 ? dstDelta : undefined;
      return { x: point.x, y: point.y + (fixed ?? shiftForY(point.y)) };
    });
    const orthogonal = restoreOrthogonality(points, shifted);
    for (const point of orthogonal) {
      minX = Math.min(minX, point.x);
      minY = Math.min(minY, point.y);
      maxX = Math.max(maxX, point.x);
      maxY = Math.max(maxY, point.y);
    }
    projectedEdges[id] = { points: orthogonal, labelPos: routeLabelPosition(orthogonal) };
  }

  const bands: Record<FlowLane, LaneBand | null> = {
    client: null,
    middleware: null,
    domain: null,
    data_cache: null,
  };
  for (const lane of SWIMLANES) {
    const inLane = rects.filter((rect) => rect.lane === lane);
    if (inLane.length === 0) continue;
    bands[lane] = {
      lane,
      min: Math.min(...inLane.map((rect) => rect.y)),
      max: Math.max(...inLane.map((rect) => rect.y + rect.height)),
    };
  }

  const bounds = Number.isFinite(minX)
    ? { minX, minY, maxX, maxY }
    : { minX: 0, minY: 0, maxX: 0, maxY: 0 };
  return { positions: projectedPositions, edges: projectedEdges, bands, bounds };
}

/**
 * 逐段恢复正交，并严格锁死首尾端口坐标不被扯离。
 *
 * 带投影会把原本同高（水平）的两端节点拉到不同 Y，形成斜线段；绝对不能反过来改
 * 首点或末点的 Y（那会把跨泳道边直接从源端口扯飞到目标泳道半空）。遇到斜线段时，
 * 保持 `prev` 与 `next` 原地不动，在中间插入一对 Z 形正交折点。
 */
function restoreOrthogonality(
  original: readonly LayoutPoint[],
  shifted: readonly LayoutPoint[],
): LayoutPoint[] {
  const first = shifted[0];
  if (!first) return [];
  const raw: LayoutPoint[] = [{ x: first.x, y: first.y }];
  for (let index = 0; index < shifted.length - 1; index += 1) {
    const prev = raw[raw.length - 1]!;
    const target = shifted[index + 1]!;
    const next = { x: target.x, y: target.y };
    const dx = Math.abs(prev.x - next.x);
    const dy = Math.abs(prev.y - next.y);
    if (dx <= EPSILON || dy <= EPSILON) {
      raw.push(next);
      continue;
    }
    const origSrc = original[index];
    const origDst = original[index + 1];
    const origHorizontal = origSrc && origDst && Math.abs(origSrc.y - origDst.y) <= EPSILON;
    if (origHorizontal || dx >= dy) {
      const midX = (prev.x + next.x) / 2;
      raw.push({ x: midX, y: prev.y }, { x: midX, y: next.y }, next);
    } else {
      const midY = (prev.y + next.y) / 2;
      raw.push({ x: prev.x, y: midY }, { x: next.x, y: midY }, next);
    }
  }
  const deduped: LayoutPoint[] = [];
  for (let index = 0; index < raw.length; index += 1) {
    const point = raw[index]!;
    const prev = deduped[deduped.length - 1];
    if (prev && Math.abs(prev.x - point.x) <= EPSILON && Math.abs(prev.y - point.y) <= EPSILON) {
      if (index === raw.length - 1 && deduped.length > 1) deduped[deduped.length - 1] = point;
      continue;
    }
    deduped.push(point);
  }
  const simplified: LayoutPoint[] = [];
  for (const point of deduped) {
    simplified.push(point);
    while (simplified.length >= 3) {
      const a = simplified[simplified.length - 3]!;
      const b = simplified[simplified.length - 2]!;
      const c = simplified[simplified.length - 1]!;
      const collinearX = Math.abs(a.x - b.x) <= EPSILON && Math.abs(b.x - c.x) <= EPSILON;
      const collinearY = Math.abs(a.y - b.y) <= EPSILON && Math.abs(b.y - c.y) <= EPSILON;
      if (!collinearX && !collinearY) break;
      simplified.splice(simplified.length - 2, 1);
    }
  }
  if (shifted.length >= 2 && simplified.length < 2) {
    const last = shifted[shifted.length - 1]!;
    return [{ x: first.x, y: first.y }, { x: last.x, y: last.y }];
  }
  return simplified;
}

/** 与 `elk.worker.ts` 相同形状的最小 ELK 能力（浏览器里由独立 Worker 实现）。 */
export interface ElkLayoutEngine {
  layout(graph: ElkNode, options?: { layoutOptions?: Record<string, string> }): Promise<ElkNode>;
}

function readFlatLayout(laidOut: ElkNode): {
  positions: Record<string, LayoutPosition>;
  edges: Record<string, LayoutEdgeRoute>;
} {
  const positions: Record<string, LayoutPosition> = {};
  for (const child of laidOut.children ?? []) {
    positions[child.id] = {
      x: child.x ?? 0,
      y: child.y ?? 0,
      width: child.width ?? 0,
      height: child.height ?? 0,
    };
  }
  const edges: Record<string, LayoutEdgeRoute> = {};
  for (const edge of laidOut.edges ?? []) {
    const section = edge.sections?.[0];
    if (!section) continue;
    const points: LayoutPoint[] = [
      { x: section.startPoint.x, y: section.startPoint.y },
      ...(section.bendPoints ?? []).map((point) => ({ x: point.x, y: point.y })),
      { x: section.endPoint.x, y: section.endPoint.y },
    ];
    if (points.length < 2) continue;
    edges[edge.id] = { points, labelPos: routeLabelPosition(points) };
  }
  return { positions, edges };
}

/**
 * 一次性编排：构图 → 真实 ELK → 带投影。
 *
 * 引擎由调用方注入（Vitest 直接传 `new ELK()`；浏览器里布局仍在 `elk.worker.ts` 里跑，
 * 视图通过 `useElkLayout` + [`projectSwimlaneBands`] 复用同一份投影逻辑）。
 */
export async function layoutFlowSwimlane(
  input: FlowSwimlaneInput,
  engine: ElkLayoutEngine,
  options: SwimlaneProjectionOptions = {},
): Promise<SwimlaneGeometry> {
  const graph = flowSwimlaneGraph(input);
  const laidOut = await engine.layout(graph, { layoutOptions: FLOW_SWIMLANE_OPTIONS });
  const flat = readFlatLayout(laidOut);
  return projectSwimlaneBands(flat.positions, flat.edges, input, options);
}
