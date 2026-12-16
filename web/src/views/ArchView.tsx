import { useEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  Handle,
  MiniMap,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeProps,
  type ReactFlowInstance,
  type Viewport,
} from "@xyflow/react";
import type {
  ArchEdge,
  ArchNode,
  ArchitectureView,
  AuditOverlay,
  ImpactOverlay,
} from "../api/types";
import { archEdgeVisual, archLayoutOptions, architectureLayoutGraph } from "../layout/archGraph";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../components/ElkOrthogonalEdge";
import { buildDependencyTooltip } from "../components/dependencyInsight";
import { useInteractiveGraph } from "../hooks/useInteractiveGraph";
import { auditCount, buildOverlaySpotlight, impactClass, impactDepth, impactLabel } from "./overlayStyle";
import { useElkLayout } from "../layout/useElkLayout";
import { formatCompactCount, kindIcon, semanticCategory, shortPath, type InspectorNode } from "../components/ui";
import { CanvasLegend } from "../components/CanvasLegend";
import { ARCH_LEGEND_ITEMS } from "../components/legendItems";
import {
  ArchGuardrailBanner,
  ARCH_ACTIVE_NODE_BUDGET,
  overActiveNodeBudget,
  scopeSegments,
  type PendingExpansion,
} from "./archChrome";
import { SPACE_PAN_CLASS, useSpacePan } from "./canvasViewport";
import type { ViewRecipe } from "../state/recipe";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewContextPath,
  ViewShell,
  type ContextPathItem,
} from "../components/ViewShell";


type LodLevel = "macro" | "mid" | "micro";

function nextLod(current: LodLevel, zoom: number): LodLevel {
  if (current === "macro") {
    if (zoom >= 1.38) return "micro";
    if (zoom >= 0.61) return "mid";
    return "macro";
  }
  if (current === "mid") {
    if (zoom < 0.50) return "macro";
    if (zoom >= 1.38) return "micro";
    return "mid";
  }
  if (zoom < 0.50) return "macro";
  if (zoom < 1.13) return "mid";
  return "micro";
}

interface Props {
  data: ArchitectureView | null;
  loading: boolean;
  error: string | null;
  /** 配方承载 `inline_samples` 与物理架构过滤，工具栏直接改它。 */
  recipe: ViewRecipe;
  onRecipe(next: ViewRecipe): void;
  scope: string | null;
  pendingExpansion: PendingExpansion | null;
  audit: AuditOverlay | null;
  impact: ImpactOverlay | null;
  onNode(node: InspectorNode): void;
  onToggleExpand(group: ArchNode): void;
  onEnterScope(path: string | null): void;
  onForceExpand(node: ArchNode): void;
  onDismissExpansion(): void;
  onOpenInDsm(path: string | null, hasSubdirs: boolean): void;
  /** 聚合边点击：带上无损证据 ID，由上层按需拉 contributing 证据树。 */
  onEdge(edge: ArchEdge): void;
}

const UNIT_KIND_LABELS: Record<string, string> = {
  workspace: "工作区",
  project: "项目",
  package: "包",
  directory: "目录",
  file: "文件",
};

/** 物理层级短名（`unit_kind` 直接来自后端）。 */
export function unitKindLabel(unit: string): string {
  return UNIT_KIND_LABELS[unit] ?? unit;
}

type CardNode = Node<{
  arch: ArchNode;
  direction: "DOWN" | "RIGHT";
  audit: AuditOverlay | null;
  impact: ImpactOverlay | null;
  onToggle(): void;
  onEnterScope(): void;
} & Record<string, unknown>, "archCard">;

/** 线稿图标：卡片底部指标统一「图标 + 数字」，不折行、不带单位长文案。 */
function CardFileIcon() {
  return (
    <svg className="arch-metric-icon" width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
      <path d="M2.75 1.5h4.1l2.4 2.4v6.6h-6.5z" stroke="currentColor" strokeWidth="1" strokeLinejoin="round" />
      <path d="M6.85 1.5v2.4h2.4" stroke="currentColor" strokeWidth="1" strokeLinejoin="round" />
    </svg>
  );
}

function CardLinesIcon() {
  return (
    <svg className="arch-metric-icon" width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
      <path d="M2 2.75h1.6M5.2 2.75H10M2 6h1.6M5.2 6H10M2 9.25h1.6M5.2 9.25H10" stroke="currentColor" strokeWidth="1" strokeLinecap="round" />
    </svg>
  );
}

function ArchCard({ data, selected }: NodeProps<CardNode>) {
  const node = data.arch;
  const container = node.kind === "directory" || node.expanded;
  // 分组与「真的还有文件」的目录都能逐级点开/收起。
  const drillable = node.kind === "group" || (node.kind === "directory" && node.file_count > 0);
  const depth = impactDepth(data.impact, node.id, node.file ?? null, node.path);
  const impactTag = impactLabel(depth);
  const diagnostics = auditCount(data.audit, node.id, node.file ?? null, node.path);
  const flagged = diagnostics > 0;
  const category = node.has_cycle ? "risk" : semanticCategory(node.kind);
  const targetPos = data.direction === "DOWN" ? Position.Top : Position.Left;
  const sourcePos = data.direction === "DOWN" ? Position.Bottom : Position.Right;
  return (
    <div
      className={`arch-card sem-${category} ${node.has_cycle ? "has-cycle" : ""} ${container ? "is-container" : ""} ${selected ? "selected" : ""} ${impactClass(depth)} ${flagged ? "audit-flag" : ""}`}
      onDoubleClick={(event) => {
        if (drillable) {
          event.stopPropagation();
          data.onToggle();
        }
      }}
    >
      <Handle type="target" position={targetPos} />
      <div className="container-header">
        <div className="card-kicker">
          {/* 只保留更具体的物理单元标签（包/目录/文件），不再同时写「▦ 分组」与「包」。 */}
          <span className="arch-unit-kind" title={`物理单元：${unitKindLabel(node.unit_kind)}`}>
            {node.unit_kind === "file" ? kindIcon("file") : kindIcon("group")} {unitKindLabel(node.unit_kind)}
          </span>
          <span className="tabular">L{node.topo_layer}</span>
        </div>
        <div className="arch-card-title">
          <strong title={node.label}>{node.label}</strong>
          {node.has_cycle && <span className="cycle-badge">循环</span>}
          {impactTag && <span className={`impact-pill ${impactClass(depth)}`}>{impactTag}</span>}
          {flagged && <span className="audit-badge tabular">? {diagnostics}</span>}
        </div>
      </div>
      {node.path && node.path !== node.label && shortPath(node.path, 30) !== node.label && (
        <div className="card-path" title={node.path}>{shortPath(node.path, 30)}</div>
      )}
      <div className="card-metrics tabular" title={`入度 ${node.in_degree} · 出度 ${node.out_degree} · 精确 LOC ${node.loc}`}>
        <span className="metric-item" title={`${node.file_count} 个文件（含子目录内文件）`}>
          <CardFileIcon />
          {node.file_count}
        </span>
        <span className="metric-separator" aria-hidden="true">·</span>
        <span className="metric-item" title={`代码行数（精确）：${node.loc} 行；符号数 ${node.symbol_count}（详见右栏检视器）`}>
          <CardLinesIcon />
          {formatCompactCount(node.loc)}
        </span>
        <span
          className="metric-instability"
          title={`Martin 不稳定性 I = 出度 / (入度 + 出度) = ${node.out_degree} / (${node.in_degree} + ${node.out_degree}) = ${node.instability.toFixed(2)}`}
        >I {node.instability.toFixed(2)}</span>
      </div>
      {drillable && (
        <div className="arch-card-actions">
          <button
            className="expand-button"
            title={node.expanded ? "收起一层（也可双击卡片）" : `展开一层（新增 ${node.direct_child_count} 个直接子项）`}
            aria-label={node.expanded ? `收起 ${node.label}` : `展开 ${node.label}`}
            onClick={(event) => { event.stopPropagation(); data.onToggle(); }}
          >{node.expanded ? "−" : "+"}</button>
          <button
            className="enter-scope-button"
            title="仅看此目录内部架构"
            aria-label={`进入 ${node.label} 目录`}
            onClick={(event) => { event.stopPropagation(); data.onEnterScope(); }}
          >↘</button>
        </div>
      )}
      <Handle type="source" position={sourcePos} />
    </div>
  );
}

export type { PendingExpansion } from "./archChrome";

const nodeTypes = { archCard: ArchCard };
const edgeTypes = { elk: ElkOrthogonalEdge };
type ArchFlowEdge = Edge<RoutedEdgeData>;

export function inspectorFromArch(node: ArchNode): InspectorNode {
  return {
    id: node.id,
    label: node.label,
    kind: node.kind,
    file: node.file ?? null,
    line: node.kind === "file" ? 1 : 0,
    end_line: node.loc,
    in_degree: node.in_degree,
    out_degree: node.out_degree,
    file_count: node.file_count,
    symbol_count: node.symbol_count,
    loc: node.loc,
  };
}

export function ArchView({
  data,
  loading,
  error,
  scope,
  pendingExpansion,
  audit,
  impact,
  onNode,
  onToggleExpand,
  onEnterScope,
  onForceExpand,
  onDismissExpansion,
  onOpenInDsm,
  onEdge,
}: Props) {
  const spacePan = useSpacePan();
  const [direction, setDirection] = useState<"DOWN" | "RIGHT">("DOWN");
  const [lod, setLod] = useState<LodLevel>("mid");
  const [viewWidth, setViewWidth] = useState(960);
  const wrapRef = useRef<HTMLDivElement>(null);
  const graph = useMemo(() => data ? architectureLayoutGraph(data) : null, [data]);
  const options = useMemo(() => archLayoutOptions(direction), [direction]);
  const layout = useElkLayout(graph, options);
  const flowRef = useRef<ReactFlowInstance<CardNode, ArchFlowEdge> | null>(null);

  useEffect(() => {
    const element = wrapRef.current;
    if (!element) return;
    const update = () => setViewWidth(element.clientWidth);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (!layout.loading && Object.keys(layout.positions).length > 0) {
      void flowRef.current?.fitView({ padding: 0.12, minZoom: 0.15, maxZoom: 1 });
    }
  }, [layout.loading, layout.positions]);

  const baseNodes = useMemo<CardNode[]>(() => {
    if (!data) return [];
    const byId = new Map(data.nodes.map((node) => [node.id, node]));
    const depth = (node: ArchNode): number => {
      let result = 0;
      let parent = node.parent;
      const seen = new Set<string>();
      while (parent && !seen.has(parent)) {
        seen.add(parent);
        result += 1;
        parent = byId.get(parent)?.parent;
      }
      return result;
    };
    return [...data.nodes]
      .sort((left, right) => depth(left) - depth(right) || left.id.localeCompare(right.id))
      .flatMap((arch) => {
        const position = layout.positions[arch.id];
        if (!position) return [];
        const parentId = position.parent ?? arch.parent;
        return [{
          id: arch.id,
          type: "archCard" as const,
          position: { x: position.x, y: position.y },
          width: position.width,
          height: position.height,
          ...(parentId ? { parentId, extent: "parent" as const } : {}),
          zIndex: depth(arch),
          data: {
            arch,
            direction,
            audit,
            impact,
            onToggle: () => onToggleExpand(arch),
            // 作用域认磁盘上的真实目录（逻辑路径省略了 `src/` 源码根）。
            onEnterScope: () => onEnterScope(arch.scope_path || null),
          },
        }];
      });
  }, [data, layout.positions, direction, onToggleExpand, onEnterScope, audit, impact]);

  const baseEdges = useMemo<ArchFlowEdge[]>(() => {
    if (!data) return [];
    return data.edges.map((edge, index) => {
      const id = `e${index}`;
      const route = layout.edges[id];
      // 粗细按「不同文件对数」而不是原始引用数：100 次调用集中在 2 个文件，不该画成跨仓大动脉。
      const strokeWidth = Math.min(4.5, 1.2 + Math.log1p(edge.unique_file_pairs) * 0.9);
      const visual = archEdgeVisual(edge);
      return {
        id,
        type: "elk",
        source: edge.src,
        target: edge.dst,
        data: {
          ...edge,
          ...(route ? { route } : {}),
          labelClass: visual.labelClass,
          tooltip: buildDependencyTooltip(edge),
        },
        label: visual.label,
        className: visual.className,
        style: {
          strokeWidth,
          stroke: visual.stroke,
          strokeDasharray: visual.strokeDasharray,
        },
      };
    });
  }, [data, layout.edges]);

  const spotlight = useMemo(() => {
    if (!data) return null;
    return buildOverlaySpotlight(
      audit,
      impact,
      data.nodes.map((node) => ({
        nodeId: node.id,
        matchId: node.id,
        file: node.file ?? null,
        path: node.path,
        hasCycle: node.has_cycle,
      })),
    );
  }, [data, audit, impact]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges, spotlight);
  const showMiniMap = Boolean(
    data && viewWidth >= 576 && (data.nodes.length > 6 || data.expanded_containers.length > 0),
  );

  const onViewportChange = (_: unknown, viewport: Viewport) => {
    setLod((current) => nextLod(current, viewport.zoom));
  };

  const activeNodes = data?.nodes.length ?? 0;
  const overBudget = data !== null && overActiveNodeBudget(activeNodes);
  const hasDirectories = Boolean(data?.nodes.some((node) => node.kind === "directory"));
  const contextItems: ContextPathItem[] = scope
    ? [
      { label: "全局", title: "回到全局视图", onClick: () => onEnterScope(null) },
      ...scopeSegments(scope).map((segment, index, segments) => {
        const current = index === segments.length - 1;
        const prefix = scopeSegments(scope).slice(0, index + 1).join("/");
        return current
          ? { label: segment, current: true, title: scope }
          : { label: segment, title: `进入 ${prefix}`, onClick: () => onEnterScope(prefix) };
      }),
    ]
    : [];
  const summaryPill = data ? (
    <MetricsPopover
      title="分层架构指标"
      summary={`${activeNodes} 节点 · ${data.edges.length} 边 · ${data.scc_attributions.length} 环`}
      metrics={[
        { label: "活跃节点", value: activeNodes, hint: `软上限 ${ARCH_ACTIVE_NODE_BUDGET}` },
        { label: "聚合边", value: data.edges.length, hint: "展开/收敛后的容器级连线" },
        { label: "CCD 累计组件依赖", value: data.metrics.ccd, hint: "Lakos 累计组件依赖" },
        { label: "ACD 平均组件依赖", value: data.metrics.acd.toFixed(2), hint: "Average Component Dependency" },
        { label: "NCCD 归一化耦合", value: data.metrics.nccd.toFixed(3), hint: "Normalized CCD" },
        { label: "容器级 SCC 归因", value: data.scc_attributions.length, hint: "强连通分量", tone: data.scc_attributions.length > 0 ? "warn" : "default" },
        { label: "MFAS 拆环建议", value: data.mfas_edges.length, hint: "反馈边集合建议", tone: data.mfas_edges.length > 0 ? "warn" : "default" },
      ]}
    />
  ) : undefined;
  const primaryAction = scope ? (
    <button
      type="button"
      className="view-action"
      title={`在依赖结构矩阵里查看 ${scope} 的耦合密度`}
      onClick={() => onOpenInDsm(scope, hasDirectories)}
    >在 DSM 查看此目录</button>
  ) : undefined;
  const banner = (overBudget || pendingExpansion) ? (
    <>
      {overBudget && (
        <div className="arch-budget-banner" role="status">
          <strong>活跃节点 {activeNodes} 超过 {ARCH_ACTIVE_NODE_BUDGET}</strong>
          <span>复合拓扑在这个规模下既慢又看不清；DSM 矩阵能一屏看到耦合密度、SCC 块与拆环建议。</span>
          <button type="button" onClick={() => onOpenInDsm(scope, hasDirectories)}>一键切换到 DSM</button>
        </div>
      )}
      {pendingExpansion && (
        <ArchGuardrailBanner
          pending={pendingExpansion}
          onOpenInDsm={onOpenInDsm}
          onEnterScope={onEnterScope}
          onForceExpand={onForceExpand}
          onDismiss={onDismissExpansion}
        />
      )}
    </>
  ) : undefined;

  let body;
  if (error) {
    body = <div className="view-message error">架构投影失败：{error}</div>;
  } else if (!data || loading || layout.loading) {
    body = <div className="view-message"><span className="spinner" />正在计算分层架构…</div>;
  } else if (layout.error) {
    body = <div className="view-message error">ELK 布局失败：{layout.error}</div>;
  } else {
    body = (
      <ReactFlow
        className={spacePan ? SPACE_PAN_CLASS : undefined}
        nodes={interaction.nodes}
        edges={interaction.edges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        onNodesChange={interaction.onNodesChange}
        onInit={(instance) => {
          flowRef.current = instance;
          setLod((current) => nextLod(current, instance.getViewport().zoom));
        }}
        onMove={onViewportChange}
        elevateNodesOnSelect={false}
        elevateEdgesOnSelect
        fitView
        fitViewOptions={{ padding: 0.12, minZoom: 0.15, maxZoom: 1 }}
        minZoom={0.15}
        maxZoom={1.8}
        nodesDraggable={!spacePan}
        nodesConnectable={false}
        elementsSelectable
        onPaneClick={interaction.clearSelection}
        onNodeClick={(_, node) => {
          interaction.selectNode(node.id);
          onNode(inspectorFromArch(node.data.arch));
        }}
        onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
        onNodeMouseLeave={() => interaction.hoverNode(null)}
        onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
        onEdgeMouseLeave={() => interaction.hoverEdge(null)}
        onEdgeClick={(_, edge) => {
          interaction.selectEdge(edge.id);
          const archEdge = edge.data as ArchEdge | undefined;
          if (archEdge) onEdge(archEdge);
        }}
      >
        <Background gap={24} size={1} color="var(--grid-dot)" />
        <CanvasLegend title="架构图例" items={ARCH_LEGEND_ITEMS} />
        <FlowCanvasControlIsland
          direction={direction}
          onToggleDirection={() => setDirection((prev) => (prev === "DOWN" ? "RIGHT" : "DOWN"))}
          onReset={interaction.resetLayout}
          canReset={interaction.canReset}
          fitPadding={0.12}
        />
        {showMiniMap && (
          <MiniMap
            pannable
            zoomable
            nodeColor={(node) => {
              const arch = (node.data as { arch?: ArchNode }).arch;
              return arch && (arch.expanded || arch.kind === "directory")
                ? "rgba(120, 117, 110, 0.15)"
                : "var(--sem-struct)";
            }}
            nodeStrokeColor="var(--border-hi)"
            maskColor="var(--minimap-mask)"
          />
        )}
      </ReactFlow>
    );
  }

  return (
    <ViewShell
      className="flow-view"
      ariaLabel="分层架构"
      dataLod={lod}
      {...(contextItems.length > 0 ? { contextPath: <ViewContextPath items={contextItems} /> } : {})}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="arch-canvas-wrap" ref={wrapRef}>
        {body}
      </div>
    </ViewShell>
  );
}
