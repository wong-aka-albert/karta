import { useEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  Controls,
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
  HierarchyTreeMode,
  ImpactOverlay,
} from "../api/types";
import { archEdgeVisual, archLayoutOptions, architectureLayoutGraph } from "../layout/archGraph";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../components/ElkOrthogonalEdge";
import { useInteractiveGraph } from "../hooks/useInteractiveGraph";
import { auditCount, buildOverlaySpotlight, impactClass, impactDepth, impactLabel } from "./overlayStyle";
import { useElkLayout } from "../layout/useElkLayout";
import { kindIcon, nodeKindLabel, semanticCategory, shortPath, type InspectorNode } from "../components/ui";
import { CanvasLegend } from "../components/CanvasLegend";
import { ARCH_LEGEND_ITEMS } from "../components/legendItems";
import { ArchBreadcrumb, ArchGuardrailBanner, ARCH_ACTIVE_NODE_BUDGET, overActiveNodeBudget, type PendingExpansion } from "./archChrome";
import { SPACE_PAN_CLASS, useSpacePan } from "./canvasViewport";
import type { ViewRecipe } from "../state/recipe";
import { normalizeRecipe } from "../state/recipe";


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
  /** 配方承载 `tree_mode` / `inline_samples`，工具栏直接改它。 */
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

const TREE_MODE_LABELS: Record<HierarchyTreeMode, string> = {
  physical: "物理包含树",
  logical_domain: "业务域包含树",
};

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
          <span>{kindIcon(node.kind)} {nodeKindLabel(node.kind)}</span>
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
      <div className="card-metrics tabular">
        <span>{node.file_count} 文件</span>
        <span>{node.symbol_count} 符号</span>
        <span>{node.loc} LOC</span>
        <span title="Martin 不稳定性 I = Ce / (Ca + Ce)">I {node.instability.toFixed(2)}</span>
        <span className="unit-kind">{unitKindLabel(node.unit_kind)}</span>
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
  };
}

export function ArchView({
  data,
  loading,
  error,
  recipe,
  onRecipe,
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
        data: { ...edge, ...(route ? { route } : {}), labelClass: visual.labelClass },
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

  if (error) return <div className="view-message error">架构投影失败：{error}</div>;
  if (!data || loading || layout.loading) return <div className="view-message"><span className="spinner" />正在计算分层架构…</div>;
  if (layout.error) return <div className="view-message error">ELK 布局失败：{layout.error}</div>;
  const activeNodes = data.nodes.length;
  const overBudget = overActiveNodeBudget(activeNodes);
  const hasDirectories = data.nodes.some((node) => node.kind === "directory");
  return (
    <div className="flow-view" ref={wrapRef} data-lod={lod}>
      <div className="view-status">
        <span className="tabular">{activeNodes} 活跃节点</span>
        <span className="tabular">{data.edges.length} 聚合边</span>
        <span className="arch-metrics tabular" title="Lakos 耦合指标：CCD 累计组件依赖 / ACD 平均组件依赖 / NCCD 归一化">
          CCD {data.metrics.ccd} · ACD {data.metrics.acd.toFixed(2)} · NCCD {data.metrics.nccd.toFixed(3)}
        </span>
        <span className="tabular" title="容器级 SCC 归因与 MFAS 拆环建议">
          {data.scc_attributions.length} 环 · {data.mfas_edges.length} 拆环建议
        </span>
        <label className="arch-tree-mode" title="包含树口径：物理包/目录树，或逻辑业务域树">
          包含树
          <select
            value={recipe.archTreeMode}
            onChange={(event) => {
              const treeMode: HierarchyTreeMode = event.target.value === "logical_domain"
                ? "logical_domain"
                : "physical";
              // 换树后旧的展开路径不存在：清空 expanded，避免展开到空白容器。
              onRecipe(normalizeRecipe({ ...recipe, archTreeMode: treeMode, expanded: [] }));
            }}
          >
            <option value="physical">{TREE_MODE_LABELS.physical}</option>
            <option value="logical_domain">{TREE_MODE_LABELS.logical_domain}</option>
          </select>
        </label>
        <button
          className={`inline-samples-toggle${recipe.archInlineSamples ? " active" : ""}`}
          title="是否内联最多 10 条证据样本；关掉后点边按 evidence_ids 按需取证据树"
          aria-pressed={recipe.archInlineSamples}
          onClick={() => onRecipe(normalizeRecipe({ ...recipe, archInlineSamples: !recipe.archInlineSamples }))}
        >{recipe.archInlineSamples ? "样本: 内联" : "样本: 按需"}</button>
        <button
          className="direction-toggle"
          title="切换架构分层流向"
          onClick={() => setDirection((prev) => (prev === "DOWN" ? "RIGHT" : "DOWN"))}
        >{direction === "DOWN" ? "方向: TB ↓" : "方向: LR →"}</button>
        <button className="layout-reset" disabled={!interaction.canReset} onClick={interaction.resetLayout}>重置布局</button>
      </div>
      {overBudget && (
        <div className="arch-budget-banner" role="status">
          <strong>活跃节点 {activeNodes} 超过 {ARCH_ACTIVE_NODE_BUDGET}</strong>
          <span>复合拓扑在这个规模下既慢又看不清；DSM 矩阵能一屏看到耦合密度、SCC 块与拆环建议。</span>
          <button type="button" onClick={() => onOpenInDsm(scope, hasDirectories)}>一键切换到 DSM</button>
        </div>
      )}
      <ArchBreadcrumb scope={scope} onEnterScope={onEnterScope} onOpenInDsm={onOpenInDsm} />
      {pendingExpansion && (
        <ArchGuardrailBanner
          pending={pendingExpansion}
          onOpenInDsm={onOpenInDsm}
          onEnterScope={onEnterScope}
          onForceExpand={onForceExpand}
          onDismiss={onDismissExpansion}
        />
      )}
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
        <Controls showInteractive={false} />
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
    </div>
  );
}