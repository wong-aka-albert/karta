/**
 * 形态 1：横泳道分支流（业务流程与状态的默认形态）。
 *
 * 本文件包含:
 * - [`FlowSwimlane`] —四条固定水平泳道（Client / Middleware / Domain / Data&Cache）上的
 *   扁平 ICFG：分支菱形、红色早退胶囊、副作用颜色徽章、虚线纯胶水折叠与回环；
 * - [`FlowSwimlaneCard`]/[`SwimlaneStrip`] —节点卡片与泳道标签条;
 * - 矩阵行联动：`highlight` 由 `OutcomeMatrixPanel` 的行选择给出，命中路径之外的
 *   节点/边整体弱化（复用 `useInteractiveGraph` 的 impact 叠加语义，不改坐标）。
 *
 * 硬约束:
 * - ELK 只在 Worker 里跑（`useElkLayout`）；本文件只做「构图 → 投影 → 渲染」；
 * - 泳道**不是** ELK 父容器：`flowSwimlaneGraph` 产出完全扁平的 children，
 *   泳道条只是画布背景节点（`selectable:false`、`draggable:false`、`focusable:false`）；
 * - **每个卡片必须真的挂载 ReactFlow `<Handle>`**：`@xyflow/react` v12 只会为
 *   「handle id 能在节点上解析到」的边建边，缺 handle 时整批边被静默丢弃
 *   （`Couldn't create edge for source handle id`）。handle id 与 ELK 端口 id 同源
 *   （[`flowNodePorts`] + [`flowPortId`]），因此布局端口与画布端点永远一致；
 * - 泳道背景条永不参与交互淡化：选中节点/矩阵行时它保持原样，只淡化内容卡片。
 */

import { useMemo } from "react";
import {
  Background,
  Controls,
  Handle,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import type { BusinessFlowEdge, BusinessFlowNode, BusinessFlowView, FlowLane, PathEdge } from "../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../components/ElkOrthogonalEdge";
import type { InspectorNode } from "../components/ui";
import { useInteractiveGraph } from "../hooks/useInteractiveGraph";
import {
  FLOW_SWIMLANE_OPTIONS,
  flowEdgeId,
  flowEdgeSourceSide,
  flowNodePorts,
  flowNodeSize,
  flowPortId,
  flowSwimlaneGraph,
  isEarlyExitNode,
  projectSwimlaneBands,
  SWIMLANE_BAND_PADDING,
  SWIMLANE_LABELS,
  SWIMLANES,
  type FlowPortSide,
  type SwimlaneGeometry,
} from "../layout/flowSwimlaneLayout";
import type { LayoutEdgeRoute, LayoutPosition } from "../layout/types";
import { useElkLayout } from "../layout/useElkLayout";
import { SPACE_PAN_CLASS, useSpacePan } from "./canvasViewport";
import {
  effectsSummary,
  effectTone,
  flowEdgeKey,
  flowEdgeLink,
  httpStatusClass,
  inspectorFromFlowNode,
  irreversibleEffects,
  laneLabel,
} from "./flowShared";

type LaneStripData = { lane: FlowLane; count: number; width: number } & Record<string, unknown>;

/**
 * 卡片上真实挂载的 handle。
 *
 * `id` 必填（与 ELK 端口 id 相同）；`x`/`y` 是 handle 在**节点内**的相对锚点，
 * 只在「没有 ELK 路由」的动态连线（拖拽/SSR）里用来算端点，浏览器里以 DOM 实测为准。
 */
export interface SwimlaneHandle {
  id: string;
  type: "source" | "target";
  position: Position;
  x: number;
  y: number;
}

type NodeCardData = { node: BusinessFlowNode; handles: SwimlaneHandle[] } & Record<string, unknown>;

type LaneStripNode = Node<LaneStripData, "flowLaneStrip">;
export type FlowNodeCard = Node<NodeCardData, "flowSwimlaneNode">;
export type GraphNode = Node<Record<string, unknown>>;
export type FlowEdge = Edge<RoutedEdgeData>;

/** 泳道背景节点的 id 前缀；它不是业务节点，任何交互语义都要跳过。 */
export const LANE_NODE_PREFIX = "lane:";

export function laneStripId(lane: FlowLane): string {
  return `${LANE_NODE_PREFIX}${lane}`;
}

function SwimlaneStrip({ data }: NodeProps<LaneStripNode>) {
  return (
    <div className="flow-lane-strip" style={{ width: data.width }}>
      <span className="flow-lane-label">{SWIMLANE_LABELS[data.lane]}</span>
      <span className="flow-lane-count tabular">{data.count} 节点</span>
    </div>
  );
}

/** 端口侧 → ReactFlow handle 的方位（西=入，东=主干出，南=失败/早退出）。 */
const HANDLE_POSITION: Record<FlowPortSide, Position> = {
  west: Position.Left,
  east: Position.Right,
  south: Position.Bottom,
};

/**
 * 卡片需要挂载的全部 handle（与 ELK 端口一一对应）。
 *
 * 单端口约定：每个节点最多一个 WEST（target）、一个 EAST（source）、一个 SOUTH（source），
 * 因此 handle id 用 `flowPortId` 即可唯一定位，边不必再猜方位。
 */
export function swimlaneCardHandles(
  node: BusinessFlowNode,
  edges: readonly BusinessFlowEdge[],
  nodeById: ReadonlyMap<string, BusinessFlowNode>,
): SwimlaneHandle[] {
  // 与 ELK 构图用同一份尺寸，handle 锚点因此落在真实节点盒子的边上。
  const { width, height } = flowNodeSize(node);
  return flowNodePorts(node.id, edges, nodeById).map((side) => {
    const anchor = side === "west"
      ? { x: 0, y: height / 2 }
      : side === "east"
        ? { x: width - 1, y: height / 2 }
        : { x: width / 2, y: height - 1 };
    return {
      id: flowPortId(node.id, side),
      type: side === "west" ? "target" : "source",
      position: HANDLE_POSITION[side],
      ...anchor,
    };
  });
}

function FlowSwimlaneCard({ data, selected }: NodeProps<FlowNodeCard>) {
  const node = data.node;
  const earlyExit = isEarlyExitNode(node);
  const effects = node.effects;
  /*
   * 风险红字必须与 `flowNodeSize` 算高度时用的是**同一份口径**（[`isIrreversibleEffect`]）：
   * - 普通 `rolled_back` 只是「已回滚」，不构成「回滚后仍已提交」的一致性风险，
   *   卡片只留红色副作用点（回滚色），不出现 `⚠ 一致性风险`；
   * - 真正的不可逆副作用（一致性风险 / 逃逸事务的写 / 非 Outbox 必经事件）才出行，
   *   而 `flowCardRows` 已为这一行预留高度，卡片不会被 `overflow: hidden` 裁掉。
   * 用 `effectTone(effect) === "risk"` 会把所有回滚都算成风险：既误报红字，
   * 又让卡片比布局高度少算一行（R2-M9）。
   */
  const risky = irreversibleEffects(effects);
  const classes = [
    "flow-node-card",
    `lane-${node.lane}`,
    earlyExit ? "early-exit" : "",
    node.predicate !== null ? "branch" : "",
    node.folded_pure ? "folded-pure" : "",
    node.is_back_edge ? "back-edge" : "",
    selected ? "selected" : "",
  ].filter(Boolean).join(" ");
  return (
    <div className={classes} title={`${node.file}:${node.line}`}>
      {/* 边的端点必须能解析到 handle：缺了它 ReactFlow 会整批丢边（P0-1）。 */}
      {data.handles.map((handle) => (
        <Handle
          key={handle.id}
          id={handle.id}
          type={handle.type}
          position={handle.position}
          isConnectable={false}
          className="flow-node-handle"
        />
      ))}
      <div className="flow-node-head">
        <span className="flow-node-kind">{node.kind}</span>
        {node.http_status !== null && (
          <span className={`flow-node-status ${httpStatusClass(node.http_status)}`}>{node.http_status}</span>
        )}
        {node.folded_pure && <span className="flow-node-pure">纯胶水</span>}
      </div>
      <strong className="flow-node-label">{node.label}</strong>
      {node.predicate !== null && <div className="flow-node-predicate" title={`◇ ${node.predicate}`}>◇ {node.predicate}</div>}
      {effects.length > 0 && (
        <div className="flow-node-effects">
          {effects.slice(0, 3).map((effect, index) => (
            <span
              key={`${effect.kind}:${effect.resource}:${index}`}
              className={`flow-effect-dot tone-${effectTone(effect)}`}
              title={`${effect.resource} · ${effect.modality} · ${effect.status}`}
            />
          ))}
          <span className="flow-node-effect-text">{effectsSummary(effects, 1)}</span>
        </div>
      )}
      {risky.length > 0 && <span className="flow-node-risk">⚠ 一致性风险</span>}
    </div>
  );
}

export const flowSwimlaneNodeTypes = { flowLaneStrip: SwimlaneStrip, flowSwimlaneNode: FlowSwimlaneCard };
export const flowSwimlaneEdgeTypes = { elk: ElkOrthogonalEdge };

export interface FlowHighlight {
  /** 命中路径上的节点 id（[`outcomeHighlightNodes`] 的结果）。 */
  nodes: ReadonlySet<string>;
  /** 命中路径上的边身份（[`flowEdgeKey`]，**不是**下标）。 */
  edges: ReadonlySet<string>;
}

interface Props {
  view: BusinessFlowView;
  /** 是否保留被折叠的纯工具节点（`show_pure`）。 */
  showPure: boolean;
  /** Outcome Matrix 行联动高亮；null 表示不高亮。 */
  highlight: FlowHighlight | null;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
}

/**
 * 选出真正参与布局的节点/边（`show_pure` 的前端口径）。
 *
 * 折叠纯工具节点时必须**穿透**它，而不是把边一起删掉：
 * `A → pure → B` 收缩成 `A → B`（沿用最后一跳的语义，标签回退到被折叠那一跳），
 * 否则主干会在胶水函数处断成两截，看起来像「调用链丢了」。
 */
export function visibleFlowSlice(
  nodes: readonly BusinessFlowNode[],
  edges: readonly BusinessFlowEdge[],
  showPure: boolean,
): { nodes: BusinessFlowNode[]; edges: BusinessFlowEdge[]; hidden: number } {
  if (showPure) return { nodes: [...nodes], edges: [...edges], hidden: 0 };
  const hiddenIds = new Set(nodes.filter((node) => node.folded_pure).map((node) => node.id));
  const visible = nodes.filter((node) => !node.folded_pure);
  const visibleIds = new Set(visible.map((node) => node.id));
  const outgoing = new Map<string, BusinessFlowEdge[]>();
  for (const edge of edges) {
    const bucket = outgoing.get(edge.src);
    if (bucket) bucket.push(edge);
    else outgoing.set(edge.src, [edge]);
  }

  /** 从一个可见节点出发，穿过被折叠的节点，收集真正可达的可见目标。 */
  const resolveTargets = (edge: BusinessFlowEdge): BusinessFlowEdge[] => {
    if (!hiddenIds.has(edge.dst)) return [edge];
    const resolved: BusinessFlowEdge[] = [];
    const queue: BusinessFlowEdge[] = [...(outgoing.get(edge.dst) ?? [])];
    const seen = new Set<string>([edge.dst]);
    while (queue.length > 0) {
      const hop = queue.shift();
      if (!hop) break;
      if (!hiddenIds.has(hop.dst)) {
        // 起点换成原始可见节点：`A → pure → B` 收缩成 `A → B`。
        resolved.push({
          ...hop,
          src: edge.src,
          is_back_edge: hop.is_back_edge || edge.is_back_edge,
          label: hop.label ?? edge.label,
        });
        continue;
      }
      if (seen.has(hop.dst)) continue;
      seen.add(hop.dst);
      queue.push(...(outgoing.get(hop.dst) ?? []));
    }
    return resolved;
  };

  const kept: BusinessFlowEdge[] = [];
  const seenPairs = new Set<string>();
  const push = (edge: BusinessFlowEdge): void => {
    if (!visibleIds.has(edge.src) || !visibleIds.has(edge.dst)) return;
    // 同一对端点只保留一条边（先到者是原始直连，避免收缩边与直连重复画两条）。
    const key = flowEdgeKey(edge);
    if (seenPairs.has(key)) return;
    seenPairs.add(key);
    kept.push(edge);
  };
  for (const edge of edges) {
    if (hiddenIds.has(edge.src)) continue;
    for (const resolved of resolveTargets(edge)) push(resolved);
  }
  return { nodes: visible, edges: kept, hidden: nodes.length - visible.length };
}

function edgeClassName(edge: BusinessFlowEdge): string {
  if (edge.is_back_edge || edge.kind === "back_edge") return "flow-back-edge";
  if (edge.kind === "exception") return "flow-exception-edge";
  if (edge.kind === "true" || edge.kind === "false") return "flow-branch-edge";
  if (edge.kind === "return") return "flow-return-edge";
  return "";
}

/**
 * 边标签的语义 class。
 *
 * 标签由 `EdgeLabelRenderer` 渲染在**独立的绝对定位图层**里，不在 edge 元素内部，
 * 所以 `.flow-back-edge .elk-edge-label` 这类祖先选择器永远匹配不到——语义色必须
 * 由标签自己携带（写进 `edge.data.labelClass`）。
 */
export function edgeLabelClass(edge: BusinessFlowEdge): string {
  const semantic = edgeClassName(edge);
  return semantic === "" ? "flow-edge-label" : `flow-edge-label ${semantic}`;
}

/** 边语义色（Rust `IcfgEdgeKind` 口径）：回边/异常红、分支紫、返回青、调用蓝。 */
function edgeStyle(edge: BusinessFlowEdge): { stroke: string; strokeWidth: number; strokeDasharray?: string } {
  if (edge.is_back_edge || edge.kind === "back_edge") {
    return { stroke: "var(--sem-risk)", strokeWidth: 1.6, strokeDasharray: "7 5" };
  }
  if (edge.kind === "exception") return { stroke: "var(--sem-risk)", strokeWidth: 1.5, strokeDasharray: "4 4" };
  if (edge.kind === "true" || edge.kind === "false") return { stroke: "var(--sem-mod)", strokeWidth: 1.4 };
  if (edge.kind === "return") return { stroke: "var(--sem-trait)", strokeWidth: 1.2, strokeDasharray: "5 4" };
  if (edge.kind === "next") return { stroke: "var(--sem-trait)", strokeWidth: 1.2 };
  return { stroke: "var(--accent)", strokeWidth: 1.4 };
}

/** 单个业务节点 → ReactFlow 卡片节点（`handles` 同时喂给组件与 SSR/测试期的边解析）。 */
export function swimlaneCardNode(
  node: BusinessFlowNode,
  position: LayoutPosition,
  edges: readonly BusinessFlowEdge[],
  nodeById: ReadonlyMap<string, BusinessFlowNode>,
): FlowNodeCard {
  const handles = swimlaneCardHandles(node, edges, nodeById);
  return {
    id: node.id,
    type: "flowSwimlaneNode",
    position: { x: position.x, y: position.y },
    width: position.width,
    height: position.height,
    zIndex: 10,
    data: { node, handles },
    // `Node.handles` 是 ReactFlow 的静态 handle 描述：浏览器里仍以 DOM 实测为准，
    // 但它让 SSR/组件测试能在没有布局测量的情况下也解析出边端点（与 DOM 侧同源）。
    handles,
  };
}

/**
 * 业务边 → ReactFlow 边（`source/targetHandle` 必须与卡片挂载的 handle id 完全一致）。
 *
 * 高亮判定只认稳定身份：`highlight.edges` 是端点身份（[`flowEdgeKey`]），另外对
 * 「两端节点都在高亮集合里」的边兜底——隐藏纯工具节点后画布上会出现收缩边
 * （`A → pure → B` 收成 `A → B`），它不在原始 `icfg_edges` 里，只有节点身份能认出来。
 * 用 `icfg_edges` 下标会立刻指错边。
 */
export function swimlaneEdges(
  edges: readonly BusinessFlowEdge[],
  routes: Record<string, LayoutEdgeRoute>,
  positions: Record<string, LayoutPosition>,
  nodeById: ReadonlyMap<string, BusinessFlowNode>,
  highlight: FlowHighlight | null,
): FlowEdge[] {
  return edges
    .map((edge, index) => ({ edge, index }))
    .filter(({ edge }) => nodeById.has(edge.src) && nodeById.has(edge.dst) && positions[edge.src])
    .map(({ edge, index }) => {
      const id = flowEdgeId(index);
      const route = routes[id];
      const onPath = highlight === null || (
        highlight.edges.has(flowEdgeKey(edge))
        || (highlight.nodes.has(edge.src) && highlight.nodes.has(edge.dst))
      );
      const labelClass = edgeLabelClass(edge);
      return {
        id,
        type: "elk",
        source: edge.src,
        target: edge.dst,
        sourceHandle: flowPortId(edge.src, flowEdgeSourceSide(edge, nodeById)),
        targetHandle: flowPortId(edge.dst, "west"),
        label: edge.label ?? undefined,
        className: edgeClassName(edge),
        style: { ...edgeStyle(edge), opacity: onPath ? 0.95 : 0.12 },
        // 严格层叠：泳道背景条(-1) < 默认边(5) < 节点卡片(10) < 高亮边(1000)，
        // 避免 ReactFlow 节点层在边层之后渲染时把默认边整批盖在泳道条下面。
        zIndex: 5,
        data: { ...(route ? { route } : {}), labelClass },
      } satisfies FlowEdge;
    });
}

/**
 * 泳道背景条保持原样：选中节点/矩阵行只淡化内容卡片。
 *
 * `useInteractiveGraph` 是按「焦点/影响集合」统一算透明度的，背景条既不在焦点里
 * 也不在影响集合里，会被一起压到 0.18–0.25（看起来像整条泳道被删掉了）。
 * 这里只对 `lane:*` 做减法：透明度回到 1，并摘掉 `dimmed-node`（深色主题下它是 `!important`）。
 */
export function stabilizeBackgroundNodes(nodes: readonly GraphNode[]): GraphNode[] {
  return nodes.map((node) => {
    if (!String(node.id).startsWith(LANE_NODE_PREFIX)) return node;
    const className = String(node.className ?? "")
      .split(" ")
      .filter((token) => token !== "" && token !== "dimmed-node")
      .join(" ");
    const opacity = typeof node.style?.opacity === "number" ? node.style.opacity : 1;
    if (opacity === 1 && className === String(node.className ?? "")) return node;
    return { ...node, className, style: { ...node.style, opacity: 1 } };
  });
}

export function FlowSwimlane({ view, showPure, highlight, onNode, onEdge }: Props) {
  const spacePan = useSpacePan();
  const slice = useMemo(
    () => visibleFlowSlice(view.icfg_nodes, view.icfg_edges, showPure),
    [view.icfg_nodes, view.icfg_edges, showPure],
  );
  const graph = useMemo(
    () => (slice.nodes.length > 0 ? flowSwimlaneGraph({ nodes: slice.nodes, edges: slice.edges }) : null),
    [slice],
  );
  const layout = useElkLayout(graph, FLOW_SWIMLANE_OPTIONS);
  const geometry: SwimlaneGeometry = useMemo(
    () => projectSwimlaneBands(layout.positions, layout.edges, { nodes: slice.nodes, edges: slice.edges }),
    [layout.positions, layout.edges, slice],
  );
  const nodeById = useMemo(() => new Map(slice.nodes.map((node) => [node.id, node])), [slice.nodes]);

  const baseNodes = useMemo<GraphNode[]>(() => {
    const result: GraphNode[] = [];
    const width = Math.max(320, geometry.bounds.maxX - geometry.bounds.minX + SWIMLANE_BAND_PADDING * 2);
    for (const lane of SWIMLANES) {
      const band = geometry.bands[lane];
      if (!band) continue;
      const count = slice.nodes.filter((node) => node.lane === lane).length;
      result.push({
        id: laneStripId(lane),
        type: "flowLaneStrip",
        position: { x: geometry.bounds.minX - SWIMLANE_BAND_PADDING, y: band.min - SWIMLANE_BAND_PADDING },
        width,
        height: band.max - band.min + SWIMLANE_BAND_PADDING * 2,
        draggable: false,
        selectable: false,
        focusable: false,
        connectable: false,
        zIndex: -1,
        data: { lane, count, width },
      });
    }
    for (const node of slice.nodes) {
      const position = geometry.positions[node.id];
      if (!position) continue;
      result.push(swimlaneCardNode(node, position, slice.edges, nodeById));
    }
    return result;
  }, [geometry, nodeById, slice.edges, slice.nodes]);

  const baseEdges = useMemo<FlowEdge[]>(
    () => swimlaneEdges(slice.edges, geometry.edges, geometry.positions, nodeById, highlight),
    [geometry.edges, geometry.positions, highlight, nodeById, slice.edges],
  );

  const overlay = useMemo(
    () => (highlight === null ? null : { mode: "impact" as const, highlightedNodeIds: highlight.nodes }),
    [highlight],
  );
  const interaction = useInteractiveGraph(baseNodes, baseEdges, overlay);
  const nodes = useMemo(() => stabilizeBackgroundNodes(interaction.nodes), [interaction.nodes]);

  if (slice.nodes.length === 0) {
    return <div className="view-message">当前入口没有可绘制的 ICFG 节点（可能全部被预算或纯工具折叠隐藏）。</div>;
  }
  if (layout.loading && Object.keys(layout.positions).length === 0) {
    return <div className="view-message"><span className="spinner" />正在计算横泳道布局…</div>;
  }
  if (layout.error) return <div className="view-message error">ELK 布局失败：{layout.error}</div>;

  return (
    <div className="flow-swimlane">
      <div className="view-status">
        <span>{slice.nodes.length} 节点 · {slice.edges.length} 边 · {SWIMLANES.length} 泳道</span>
        {slice.hidden > 0 && <span>已折叠 {slice.hidden} 个纯工具节点</span>}
        <button className="layout-reset" disabled={!interaction.canReset} onClick={interaction.resetLayout}>重置布局</button>
      </div>
      <ReactFlow
        className={spacePan ? SPACE_PAN_CLASS : undefined}
        nodes={nodes}
        edges={interaction.edges}
        nodeTypes={flowSwimlaneNodeTypes}
        edgeTypes={flowSwimlaneEdgeTypes}
        onNodesChange={interaction.onNodesChange}
        elevateNodesOnSelect={false}
        fitView
        fitViewOptions={{ padding: 0.1, minZoom: 0.08, maxZoom: 1 }}
        minZoom={0.06}
        maxZoom={1.8}
        nodesDraggable={!spacePan}
        nodesConnectable={false}
        elementsSelectable
        onPaneClick={interaction.clearSelection}
        onNodeClick={(_, node) => {
          const payload = node.data as { node?: BusinessFlowNode };
          if (!payload.node) return;
          interaction.selectNode(node.id);
          onNode(inspectorFromFlowNode(payload.node));
        }}
        onNodeMouseEnter={(_, node) => {
          if (node.id.startsWith(LANE_NODE_PREFIX)) return;
          interaction.hoverNode(node.id);
        }}
        onNodeMouseLeave={() => interaction.hoverNode(null)}
        onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
        onEdgeMouseLeave={() => interaction.hoverEdge(null)}
        onEdgeClick={(_, edge) => {
          interaction.selectEdge(edge.id);
          const index = Number(edge.id.replace(/^e/, ""));
          const target = slice.edges[index];
          if (!target) return;
          onEdge(
            `调用 · ${target.src} → ${target.dst}`,
            [flowEdgeLink(target, slice.nodes)],
          );
        }}
      >
        <Background gap={24} size={1} color="var(--grid-dot)" />
        <Controls showInteractive={false} />
      </ReactFlow>
      {/* 底部只放「空间」图例（四条泳道的颜色）：语义图例（边型/风险/读写）在右上角
          的 CanvasLegend 折叠角标里，两处不再重复同一批条目。 */}
      <div className="flow-swimlane-legend">
        {SWIMLANES.map((lane) => (
          <span key={lane} className={`lane-chip lane-${lane}`}>{laneLabel(lane)}</span>
        ))}
        <span className="flow-swimlane-legend-hint">右上角「? 图例」= 边型与副作用语义</span>
      </div>
    </div>
  );
}
