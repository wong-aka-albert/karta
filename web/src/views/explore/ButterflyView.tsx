import { useEffect, useMemo, useState } from "react";
import {
  Background,
  Handle,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeProps,
  type Viewport,
} from "@xyflow/react";
import type { ElkNode } from "elkjs/lib/elk-api";
import { butterflyParams } from "../../state/params";
import type { AuditOverlay, DataClient, ImpactOverlay, PathEdge } from "../../api/types";
import { auditFlag, buildOverlaySpotlight, impactClass, impactDepth, impactLabel } from "../../shared/overlayStyle";
import type { ViewRecipe } from "../../state/recipe";
import { useData } from "../../hooks/useData";
import { useElkLayout } from "../../layout/useElkLayout";
import { kindIcon, semanticCategory, shortPath, visibilityOf, type InspectorNode } from "../../shared/ui";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { ORTHOGONAL_ROUTING_OPTIONS } from "../../layout/routes";
import { useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import { SPACE_PAN_CLASS, useSpacePan } from "../../hooks/canvasViewport";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { BUTTERFLY_LEGEND_ITEMS } from "../../components/base/legendItems";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewContextPath,
  ViewShell,
} from "../../components/shell/ViewShell";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  audit: AuditOverlay | null;
  impact: ImpactOverlay | null;
  canBack: boolean;
  onBack(): void;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
}

type CardNode = Node<{
  context: import("../../api/types").ContextNode;
  pinned: boolean;
  impactDepth: number | null;
  auditFlag: boolean;
  onPin(): void;
  onExpand(): void;
} & Record<string, unknown>, "butterflyCard">;

function ButterflyCard({ data, selected }: NodeProps<CardNode>) {
  const node = data.context;
  const category = semanticCategory(node.kind);
  const visibility = visibilityOf(node.signature);
  const impactTag = impactLabel(data.impactDepth);
  return (
    <div className={`symbol-card sem-${category} side-${node.side} ${selected ? "selected" : ""} ${impactClass(data.impactDepth)} ${data.auditFlag ? "audit-flag" : ""}`}>
      <Handle type="target" position={Position.Left} />
      <div className="card-kicker">
        <span>{node.side === "focus" ? "当前焦点" : node.side === "inbound" ? "调用方" : "被调方"} · d{node.depth}</span>
        <span>{node.kind}</span>
      </div>
      <div className="symbol-title">
        <span className="kind-icon">{kindIcon(node.kind)}</span>
        <strong title={node.label}>{node.label}</strong>
        <span className={`vis-dot vis-${visibility}`} title={`可见性: ${visibility}`} />
        {impactTag && <span className={`impact-pill ${impactClass(data.impactDepth)}`}>{impactTag}</span>}
      </div>
      <div className="parent-scope">{node.parent_scope ?? "file scope"}</div>
      <div className="card-path" title={`${node.file}:${node.line}`}>{shortPath(node.file, 26)}:{node.line}</div>
      <div className="card-metrics tabular"><span>↓{node.in_degree}</span><span>↑{node.out_degree}</span></div>
      <div className="card-actions">
        <button onClick={(event) => { event.stopPropagation(); data.onPin(); }}>{data.pinned ? "已 Pin" : "Pin"}</button>
        {node.side !== "focus" && <button onClick={(event) => { event.stopPropagation(); data.onExpand(); }}>展开</button>}
      </div>
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

const nodeTypes = { butterflyCard: ButterflyCard };
const edgeTypes = { elk: ElkOrthogonalEdge };
type ButterflyFlowEdge = Edge<RoutedEdgeData>;

export function inspectorFromContext(node: import("../../api/types").ContextNode): InspectorNode {
  return {
    id: node.id,
    label: node.label,
    kind: node.kind,
    file: node.file,
    line: node.line,
    end_line: node.end_line,
    ...(node.signature ? { signature: node.signature } : {}),
    ...(node.parent_scope ? { parent_scope: node.parent_scope } : {}),
    in_degree: node.in_degree,
    out_degree: node.out_degree,
  };
}

export function ButterflyView({ client, recipe, audit, impact, canBack, onBack, onRecipe, onNode, onEdge }: Props) {
  const spacePan = useSpacePan();
  const [pinned, setPinned] = useState(false);
  const [lod, setLod] = useState<"macro" | "mid" | "micro">("mid");
  const params = useMemo(() => butterflyParams(recipe), [recipe]);
  const query = useData(() => client.butterfly(params), [client, params]);
  const data = query.data;
  useEffect(() => setPinned(false), [recipe.focus]);

  const graph = useMemo<ElkNode | null>(() => {
    if (!data || !data.target) return null;
    return {
      id: "root",
      children: data.nodes.map((node) => ({ id: `${node.side}:${node.id}`, width: 260, height: 142 })),
      edges: data.edges.map((edge, index) => {
        const source = data.nodes.find((node) => node.id === edge.src);
        const target = data.nodes.find((node) => node.id === edge.dst);
        return {
          id: `e${index}`,
          sources: [`${source?.side ?? "outbound"}:${edge.src}`],
          targets: [`${target?.side ?? "inbound"}:${edge.dst}`],
        };
      }),
    };
  }, [data]);
  const options = useMemo(() => ({
    "elk.algorithm": "elk.layered",
    "elk.direction": "RIGHT",
    "elk.spacing.nodeNode": "32",
    "elk.layered.spacing.nodeNodeBetweenLayers": "72",
    "elk.layered.crossingMinimization.strategy": "LAYER_SWEEP",
    ...ORTHOGONAL_ROUTING_OPTIONS,
  }), []);
  const layout = useElkLayout(graph, options);

  const baseNodes = useMemo<CardNode[]>(() => {
    if (!data) return [];
    return data.nodes.flatMap((context) => {
      const key = `${context.side}:${context.id}`;
      const position = layout.positions[key];
      if (!position) return [];
      return [{
        id: key,
        type: "butterflyCard" as const,
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: {
          context,
          pinned,
          impactDepth: impactDepth(impact, context.id, context.file, context.file),
          auditFlag: auditFlag(audit, context.id, context.file, context.file),
          onPin: () => setPinned((value) => !value),
          onExpand: () => {
            if (!pinned) onRecipe({ ...recipe, view: "butterfly", focus: context.id });
          },
        },
      }];
    });
  }, [data, layout.positions, pinned, onRecipe, recipe, audit, impact]);

  const recommendations = useMemo(() => {
    const typeKinds = new Set(["class", "interface", "type", "trait", "struct", "enum"]);
    return (data?.recommendations ?? []).filter((entry) => !recipe.typeOnly || typeKinds.has(entry.kind));
  }, [data, recipe.typeOnly]);

  const baseEdges = useMemo<ButterflyFlowEdge[]>(() => {
    if (!data) return [];
    return data.edges.flatMap((edge, index) => {
      const source = data.nodes.find((node) => node.id === edge.src);
      const target = data.nodes.find((node) => node.id === edge.dst);
      if (!source || !target) return [];
      const id = `e${index}`;
      const isImpl = edge.relation === "implements" || edge.relation === "inherits";
      const isRef = edge.relation === "imports" || edge.relation === "references" || edge.relation === "uses";
      const stroke = isImpl
        ? "var(--sem-trait)"
        : isRef
          ? "var(--edge-ref)"
          : "var(--edge-default)";
      const strokeDasharray = isImpl ? "6 4" : isRef ? "2 3" : undefined;
      return [{
        id,
        type: "elk",
        source: `${source.side}:${source.id}`,
        target: `${target.side}:${target.id}`,
        data: { ...edge, curved: true },
        ...(edge.relation !== "calls" ? { label: edge.relation } : {}),
        style: {
          stroke,
          strokeWidth: edge.confidence === "EXTRACTED" ? 1.6 : 1.3,
          strokeDasharray,
        },
      }];
    });
  }, [data]);

  const spotlight = useMemo(() => {
    if (!data) return null;
    return buildOverlaySpotlight(
      audit,
      impact,
      data.nodes.map((node) => ({
        nodeId: `${node.side}:${node.id}`,
        matchId: node.id,
        file: node.file,
        path: node.file,
      })),
    );
  }, [data, audit, impact]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges, spotlight);

  if (!recipe.focus) {
    const hubSummary = (
      <MetricsPopover
        title="枢纽候选"
        summary={`${recommendations.length || 10} 枢纽候选`}
        metrics={[
          { label: "候选范围", value: "code_map Top 10", hint: "不渲染全量符号" },
          { label: "当前镜头", value: recipe.typeOnly ? "Type / Trait" : "全部符号", hint: "在左栏「投影与分组」切换" },
          { label: "当前过滤", value: `${recipe.hopsIn} 入跳 / ${recipe.hopsOut} 出跳`, hint: "选中枢纽后展开双向上下文" },
        ]}
      />
    );
    return (
      <ViewShell className="hub-picker" ariaLabel="蝴蝶流枢纽选择" summaryPill={hubSummary}>
        <div className="hub-intro">
          <span className="eyebrow">选择枢纽符号</span>
          <h2>选择一个枢纽符号</h2>
          <p>仅显示 code_map Top 10，不渲染全量符号。</p>
        </div>
        {query.loading && <div className="view-message"><span className="spinner" />正在挑选枢纽…</div>}
        {query.error && <div className="view-message error">{query.error}</div>}
        <div className="hub-grid">
          {recommendations.map((entry, index) => (
            <button key={entry.id} className={`sem-${semanticCategory(entry.kind)}`} onClick={() => onRecipe({ ...recipe, focus: entry.id })}>
              <span className="hub-rank tabular">{String(index + 1).padStart(2, "0")}</span>
              <span className="kind-icon">{kindIcon(entry.kind)}</span>
              <strong>{entry.label}</strong><small>{shortPath(entry.file, 26)}:{entry.line}</small>
              <span className="degree-pill tabular">deg {entry.degree}</span>
            </button>
          ))}
        </div>
      </ViewShell>
    );
  }

  const inboundCount = data?.nodes.filter((node) => node.side === "inbound").length ?? 0;
  const outboundCount = data?.nodes.filter((node) => node.side === "outbound").length ?? 0;
  const contextPath = (
    <ViewContextPath
      items={[
        {
          label: "← 返回",
          title: canBack ? "返回上一个焦点或视图" : "没有浏览历史，返回 Top 10 枢纽列表",
          onClick: onBack,
        },
        { label: recipe.focus, current: true, title: recipe.focus },
      ]}
    />
  );
  const summaryPill = data ? (
    <MetricsPopover
      title="蝴蝶流上下文"
      summary={`← ${inboundCount} 上游 · ${outboundCount} 下游`}
      metrics={[
        { label: "焦点", value: recipe.focus, hint: "当前枢纽符号" },
        { label: "上游调用方", value: inboundCount, hint: `${recipe.hopsIn} 跳以内` },
        { label: "下游被调方", value: outboundCount, hint: `${recipe.hopsOut} 跳以内` },
        { label: "节点 / 边", value: `${data.nodes.length} / ${data.edges.length}`, hint: "当前入图的上下文规模" },
        { label: "镜头", value: recipe.typeOnly ? "Type / Trait" : "全部符号", hint: "Type / Trait 镜头在左栏切换" },
        { label: "预算截断", value: data.truncated ? "已截断" : "未截断", tone: data.truncated ? "warn" : "default", hint: "双向深度与枢纽预算" },
        { label: "Pin 状态", value: pinned ? "已 Pin（后续点数不自动切换焦点）" : "未 Pin", hint: "卡片内 Pin 按钮勾选" },
      ]}
    >
      {data.truncated && (
        <div className="metrics-note">
          当前结果已按预算截断：可缩小入/出深度或减少上游/下游范围；焦点与上下游仍来自真实符号索引。
        </div>
      )}
    </MetricsPopover>
  ) : undefined;
  const banner = data?.truncated ? (
    <div className="view-banner warning" role="status">
      <strong>蝴蝶流预算已截断</strong>
      <span>当前只展示预算内的上游/下游节点；可在左栏调整入向/出向深度。</span>
    </div>
  ) : undefined;

  if (query.error) {
    return (
      <ViewShell className="flow-view" ariaLabel="蝴蝶流" contextPath={contextPath}>
        <div className="view-message error">蝴蝶流查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!data || query.loading || layout.loading) {
    return (
      <ViewShell className="flow-view" ariaLabel="蝴蝶流" contextPath={contextPath} dataLod={lod}>
        <div className="view-message"><span className="spinner" />正在展开双向上下文…</div>
      </ViewShell>
    );
  }
  if (layout.error) {
    return (
      <ViewShell className="flow-view" ariaLabel="蝴蝶流" contextPath={contextPath}>
        <div className="view-message error">{layout.error}</div>
      </ViewShell>
    );
  }
  return (
    <ViewShell
      className="flow-view"
      ariaLabel="蝴蝶流"
      dataLod={lod}
      contextPath={contextPath}
      {...(summaryPill ? { summaryPill } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="view-canvas-wrap">
        <ReactFlow
          className={spacePan ? SPACE_PAN_CLASS : undefined}
          nodes={interaction.nodes}
          edges={interaction.edges}
          nodeTypes={nodeTypes}
          edgeTypes={edgeTypes}
          onNodesChange={interaction.onNodesChange}
          onMove={(_: unknown, viewport: Viewport) => {
            setLod(viewport.zoom < 0.52 ? "macro" : viewport.zoom >= 1.32 ? "micro" : "mid");
          }}
          elevateEdgesOnSelect
          fitView
          fitViewOptions={{ padding: 0.1, minZoom: 0.15, maxZoom: 1 }}
          minZoom={0.15}
          maxZoom={1.8}
          nodesDraggable={!spacePan}
          nodesConnectable={false}
          onPaneClick={interaction.clearSelection}
          onNodeClick={(_, node) => {
            interaction.selectNode(node.id);
            onNode(inspectorFromContext(node.data.context));
          }}
          onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
          onNodeMouseLeave={() => interaction.hoverNode(null)}
          onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
          onEdgeMouseLeave={() => interaction.hoverEdge(null)}
          onEdgeClick={(_, edge) => {
            interaction.selectEdge(edge.id);
            const link = edge.data as PathEdge | undefined;
            if (link) onEdge(`${link.src} → ${link.dst}`, [link]);
          }}
        >
          <Background gap={24} size={1} color="var(--grid-dot)" />
          <CanvasLegend title="蝴蝶流图例" items={BUTTERFLY_LEGEND_ITEMS} />
          <FlowCanvasControlIsland
            onReset={interaction.resetLayout}
            canReset={interaction.canReset}
            fitPadding={0.1}
          />
        </ReactFlow>
      </div>
    </ViewShell>
  );
}
