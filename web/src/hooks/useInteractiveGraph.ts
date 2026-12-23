import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  applyNodeChanges,
  type Edge,
  type Node,
  type OnNodesChange,
} from "@xyflow/react";
import type { OverlaySpotlight } from "../shared/overlayStyle";

export interface FocusRequest {
  selectedNodeId: string | null;
  selectedEdgeId: string | null;
  hoveredNodeId: string | null;
  hoveredEdgeId: string | null;
}

export type ResolvedFocus =
  | { kind: "edge" | "node"; id: string; mode: "selected" | "hover" }
  | null;

export function resolveGraphFocus(request: FocusRequest): ResolvedFocus {
  if (request.selectedEdgeId) return { kind: "edge", id: request.selectedEdgeId, mode: "selected" };
  if (request.selectedNodeId) return { kind: "node", id: request.selectedNodeId, mode: "selected" };
  if (request.hoveredEdgeId) return { kind: "edge", id: request.hoveredEdgeId, mode: "hover" };
  if (request.hoveredNodeId) return { kind: "node", id: request.hoveredNodeId, mode: "hover" };
  return null;
}

function classes(...values: Array<string | false | undefined>): string {
  return values.filter(Boolean).join(" ");
}

/**
 * 丢掉已经不在当前图里的选中/悬停 id。
 *
 * 过滤、重投影或预算截断之后，上一轮的选中节点会被移出结果集；如果不清理，
 * `decorateGraph` 会继续按一个不存在的焦点淡化整张新图——表现为"切换筛选后
 * 所有节点都变灰"。这里只做减法，未失效时返回原对象，避免多一轮渲染。
 */
export function pruneGraphFocus(
  focus: FocusRequest,
  nodeIds: ReadonlySet<string>,
  edgeIds: ReadonlySet<string>,
): FocusRequest {
  const keep = (id: string | null, ids: ReadonlySet<string>) => (
    id !== null && ids.has(id) ? id : null
  );
  const next: FocusRequest = {
    selectedNodeId: keep(focus.selectedNodeId, nodeIds),
    selectedEdgeId: keep(focus.selectedEdgeId, edgeIds),
    hoveredNodeId: keep(focus.hoveredNodeId, nodeIds),
    hoveredEdgeId: keep(focus.hoveredEdgeId, edgeIds),
  };
  const unchanged = next.selectedNodeId === focus.selectedNodeId
    && next.selectedEdgeId === focus.selectedEdgeId
    && next.hoveredNodeId === focus.hoveredNodeId
    && next.hoveredEdgeId === focus.hoveredEdgeId;
  return unchanged ? focus : next;
}

export function layoutSignature(nodes: ReadonlyArray<Node>): string {
  return nodes
    .map((node) => `${node.id}@${Math.round(node.position.x)},${Math.round(node.position.y)},${node.width ?? 0}x${node.height ?? 0}`)
    .join("|");
}

export function decorateGraph<N extends Node, E extends Edge>(
  inputNodes: N[],
  inputEdges: E[],
  focus: ResolvedFocus,
  draggedIds: ReadonlySet<string>,
  overlay?: OverlaySpotlight | null,
  secondaryHoverNodeId?: string | null,
  softNodeFocus = false,
): { nodes: N[]; edges: E[] } {
  const focusedEdge = focus?.kind === "edge"
    ? inputEdges.find((edge) => edge.id === focus.id)
    : undefined;
  const focusMembers = focus?.kind === "node"
    ? draggedWithDescendants(inputNodes, focus.id)
    : new Set<string>();
  const focusInternalEdges = new Set<string>();
  const focusIncomingEdges = new Set<string>();
  const focusOutgoingEdges = new Set<string>();
  if (focus?.kind === "node") {
    for (const edge of inputEdges) {
      const srcIn = focusMembers.has(edge.source);
      const dstIn = focusMembers.has(edge.target);
      if (srcIn && dstIn) {
        focusInternalEdges.add(edge.id);
      } else if (!srcIn && dstIn) {
        focusIncomingEdges.add(edge.id);
      } else if (srcIn && !dstIn) {
        focusOutgoingEdges.add(edge.id);
      }
    }
  }
  const visibleNodes = new Set<string>();
  if (focusedEdge) {
    visibleNodes.add(focusedEdge.source);
    visibleNodes.add(focusedEdge.target);
  } else if (focus?.kind === "node") {
    for (const member of focusMembers) visibleNodes.add(member);
    for (const edge of inputEdges) {
      if (!focusIncomingEdges.has(edge.id) && !focusOutgoingEdges.has(edge.id)) continue;
      visibleNodes.add(edge.source);
      visibleNodes.add(edge.target);
    }
  }

  // 次级对比高亮：主节点锁定后悬停另一个节点（容器同时包含其所有后代）
  const compareTarget = focus?.kind === "node" && focus.mode === "selected" && secondaryHoverNodeId && secondaryHoverNodeId !== focus.id
    ? secondaryHoverNodeId
    : null;
  const compareMembers = compareTarget
    ? draggedWithDescendants(inputNodes, compareTarget)
    : new Set<string>();
  const compareInternalEdges = new Set<string>();
  const compareIncomingEdges = new Set<string>();
  const compareOutgoingEdges = new Set<string>();
  const compareNodes = new Set<string>();
  if (compareTarget) {
    for (const member of compareMembers) compareNodes.add(member);
    for (const edge of inputEdges) {
      const srcIn = compareMembers.has(edge.source);
      const dstIn = compareMembers.has(edge.target);
      if (srcIn && dstIn) {
        compareInternalEdges.add(edge.id);
      } else if (!srcIn && dstIn) {
        compareIncomingEdges.add(edge.id);
        compareNodes.add(edge.source);
        compareNodes.add(edge.target);
      } else if (srcIn && !dstIn) {
        compareOutgoingEdges.add(edge.id);
        compareNodes.add(edge.source);
        compareNodes.add(edge.target);
      }
    }
  }

  const nodes = inputNodes.map((node) => {
    const isFocus = focus?.kind === "node" && node.id === focus.id;
    const isSource = focusedEdge?.source === node.id;
    const isTarget = focusedEdge?.target === node.id;
    const isCompareTarget = compareTarget === node.id;
    const isCompareVisible = compareNodes.has(node.id);
    let opacity = 1;
    if (focus) {
      opacity = softNodeFocus || visibleNodes.has(node.id) || isCompareVisible ? 1 : 0.25;
    } else if (overlay) {
      opacity = overlay.highlightedNodeIds.has(node.id)
        ? 1
        : overlay.mode === "audit"
          ? 0.3
          : 0.18;
    }
    return {
      ...node,
      className: classes(
        node.className,
        isFocus && "focus-node",
        !isFocus && visibleNodes.has(node.id) && "focus-neighbor",
        isCompareTarget && "secondary-compare",
        !isCompareTarget && isCompareVisible && "secondary-neighbor",
        isSource && "edge-source",
        isTarget && "edge-target",
        opacity < 1 && "dimmed-node",
      ),
      style: { ...node.style, opacity },
    } as N;
  });

  const edges = inputEdges.map((edge) => {
    const edgeFocused = focusedEdge?.id === edge.id;
    const incoming = focusIncomingEdges.has(edge.id);
    const outgoing = focusOutgoingEdges.has(edge.id);
    const focusInternal = focusInternalEdges.has(edge.id);
    const nodeRelated = incoming || outgoing;
    const compareIncoming = compareIncomingEdges.has(edge.id);
    const compareOutgoing = compareOutgoingEdges.has(edge.id);
    const compareInternal = compareInternalEdges.has(edge.id);
    const compareRelated = compareIncoming || compareOutgoing;
    const cycle = edge.data?.is_feedback_cycle === true;
    const impactActive = overlay?.mode === "impact"
      && overlay.highlightedNodeIds.has(edge.source)
      && overlay.highlightedNodeIds.has(edge.target);
    const auditActive = overlay?.mode === "audit" && cycle;

    let opacity = 0.48;
    if (focus) {
      opacity = edgeFocused || nodeRelated
        ? 1
        : compareRelated
          ? 0.85
          : focusInternal || compareInternal
            ? 0.72
            : 0.08;
    } else if (overlay) {
      opacity = impactActive || auditActive ? 0.95 : 0.15;
    }

    const originalColor = typeof edge.style?.stroke === "string" ? edge.style.stroke : "var(--edge-default)";
    const color = cycle
      ? "var(--sem-risk)"
      : edgeFocused
        ? "var(--accent)"
        : incoming
          ? "var(--sem-trait)"
          : outgoing
            ? "var(--sem-fn)"
            : compareIncoming
              ? "var(--sem-trait)"
              : compareOutgoing
                ? "var(--sem-fn)"
                : originalColor;
    const originalWidth = typeof edge.style?.strokeWidth === "number" ? edge.style.strokeWidth : 1.4;
    const strokeWidth = edgeFocused || nodeRelated
      ? Math.max(originalWidth, 2.4)
      : compareRelated
        ? Math.max(originalWidth, 2.0)
        : originalWidth;
    const dynamic = draggedIds.has(edge.source) || draggedIds.has(edge.target);
    return {
      ...edge,
      selected: edgeFocused && focus?.mode === "selected",
      zIndex: edgeFocused || nodeRelated || compareRelated || focusInternal || compareInternal || impactActive || auditActive ? 1000 : (edge.zIndex ?? 0),
      className: classes(
        edge.className,
        edgeFocused && "focused-edge is-flowing",
        nodeRelated && "focused-edge",
        compareRelated && "secondary-compare",
        impactActive && "is-flowing",
        (incoming || compareIncoming) && "incoming-edge",
        (outgoing || compareOutgoing) && "outgoing-edge",
        opacity <= 0.15 && "dimmed-edge",
      ),
      data: { ...edge.data, dynamic },
      style: {
        ...edge.style,
        stroke: color,
        strokeWidth,
        opacity,
      },
    } as E;
  });
  return { nodes, edges };
}

export function draggedWithDescendants(nodes: Node[], id: string): Set<string> {
  const result = new Set([id]);
  let changed = true;
  while (changed) {
    changed = false;
    for (const node of nodes) {
      if (node.parentId && result.has(node.parentId) && !result.has(node.id)) {
        result.add(node.id);
        changed = true;
      }
    }
  }
  return result;
}

export interface InteractiveGraphOptions {
  /** 节点聚焦时只描边焦点与邻居、不雾化其余节点（用于小规模定义图对照）；默认 false 保持强聚焦。 */
  softNodeFocus?: boolean;
}

export function useInteractiveGraph<N extends Node, E extends Edge>(
  baseNodes: N[],
  baseEdges: E[],
  overlay?: OverlaySpotlight | null,
  options?: InteractiveGraphOptions,
) {
  const softNodeFocus = options?.softNodeFocus === true;
  const [nodes, setNodes] = useState<N[]>(baseNodes);
  const nodesRef = useRef<N[]>(baseNodes);
  const signatureRef = useRef<string>(layoutSignature(baseNodes));
  const [draggedIds, setDraggedIds] = useState<Set<string>>(new Set());
  const [focus, setFocus] = useState<FocusRequest>({
    selectedNodeId: null,
    selectedEdgeId: null,
    hoveredNodeId: null,
    hoveredEdgeId: null,
  });
  const hoverTimerRef = useRef<number | null>(null);
  const lastHoverOutRef = useRef<number>(0);

  useEffect(() => {
    const nextSig = layoutSignature(baseNodes);
    if (nextSig !== signatureRef.current) {
      signatureRef.current = nextSig;
      nodesRef.current = baseNodes;
      setNodes(baseNodes);
      setDraggedIds(new Set());
      return;
    }
    // 仅 data/className 变化（如切换 Audit/Blast Overlay）时保留用户拖拽坐标
    const incoming = new Map(baseNodes.map((node) => [node.id, node]));
    setNodes((previous) => {
      const merged = previous.map((node) => {
        const fresh = incoming.get(node.id);
        if (!fresh) return node;
        return {
          ...fresh,
          position: node.position,
          width: node.width,
          height: node.height,
        } as N;
      });
      nodesRef.current = merged;
      return merged;
    });
  }, [baseNodes]);

  useEffect(() => () => {
    if (hoverTimerRef.current !== null) window.clearTimeout(hoverTimerRef.current);
  }, []);

  // 图数据换了一批之后，把指向已消失节点的焦点清掉（见 pruneGraphFocus）。
  const nodeIds = useMemo(() => new Set(baseNodes.map((node) => node.id)), [baseNodes]);
  const edgeIds = useMemo(() => new Set(baseEdges.map((edge) => edge.id)), [baseEdges]);
  useEffect(() => {
    setFocus((previous) => pruneGraphFocus(previous, nodeIds, edgeIds));
  }, [nodeIds, edgeIds]);

  const onNodesChange: OnNodesChange<N> = useCallback((changes) => {
    const dragging = changes.filter((change) => change.type === "position" && change.dragging);
    if (dragging.length > 0) {
      setDraggedIds((previous) => {
        const next = new Set(previous);
        for (const change of dragging) {
          if (change.type !== "position") continue;
          for (const id of draggedWithDescendants(nodesRef.current, change.id)) next.add(id);
        }
        return next;
      });
    }
    setNodes((previous) => {
      const next = applyNodeChanges(changes, previous);
      nodesRef.current = next;
      return next;
    });
  }, []);

  const resetLayout = useCallback(() => {
    nodesRef.current = baseNodes;
    setNodes(baseNodes);
    setDraggedIds(new Set());
  }, [baseNodes]);
  const selectNode = useCallback((id: string) => {
    setFocus((previous) => ({ ...previous, selectedNodeId: id, selectedEdgeId: null }));
  }, []);
  const selectEdge = useCallback((id: string) => {
    setFocus((previous) => ({ ...previous, selectedEdgeId: id, selectedNodeId: null }));
  }, []);
  const scheduleHover = useCallback((kind: "node" | "edge", id: string | null) => {
    if (hoverTimerRef.current !== null) {
      window.clearTimeout(hoverTimerRef.current);
      hoverTimerRef.current = null;
    }
    if (id === null) {
      lastHoverOutRef.current = Date.now();
      setFocus((previous) => ({ ...previous, hoveredNodeId: null, hoveredEdgeId: null }));
      return;
    }
    const warm = Date.now() - lastHoverOutRef.current < 300;
    const apply = () => {
      setFocus((previous) => (
        kind === "node"
          ? { ...previous, hoveredNodeId: id, hoveredEdgeId: null }
          : { ...previous, hoveredEdgeId: id, hoveredNodeId: null }
      ));
    };
    if (warm) {
      apply();
    } else {
      hoverTimerRef.current = window.setTimeout(apply, 100);
    }
  }, []);
  const hoverNode = useCallback((id: string | null) => scheduleHover("node", id), [scheduleHover]);
  const hoverEdge = useCallback((id: string | null) => scheduleHover("edge", id), [scheduleHover]);
  const clearSelection = useCallback(() => {
    setFocus({ selectedNodeId: null, selectedEdgeId: null, hoveredNodeId: null, hoveredEdgeId: null });
  }, []);
  const resolvedFocus = resolveGraphFocus(focus);
  const decorated = useMemo(
    () => decorateGraph(nodes, baseEdges, resolvedFocus, draggedIds, overlay, focus.hoveredNodeId, softNodeFocus),
    [nodes, baseEdges, resolvedFocus, draggedIds, overlay, focus.hoveredNodeId, softNodeFocus],
  );

  return {
    ...decorated,
    onNodesChange,
    resetLayout,
    canReset: draggedIds.size > 0,
    selectNode,
    selectEdge,
    hoverNode,
    hoverEdge,
    clearSelection,
    focus: resolvedFocus,
  };
}