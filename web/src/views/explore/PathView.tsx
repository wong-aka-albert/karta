import { useEffect, useMemo, useState } from "react";
import { Background, Handle, Position, ReactFlow, type Edge, type Node, type NodeProps } from "@xyflow/react";
import type { ElkNode } from "elkjs/lib/elk-api";
import type { AuditOverlay, DataClient, GraphNode, ImpactOverlay, PathEdge, Relation } from "../../api/types";
import { auditFlag, buildOverlaySpotlight, impactClass, impactDepth, impactLabel } from "../../shared/overlayStyle";
import type { ViewRecipe } from "../../state/recipe";
import { useData } from "../../hooks/useData";
import { useElkLayout } from "../../layout/useElkLayout";
import { kindIcon, semanticCategory, shortPath, type InspectorNode } from "../../shared/ui";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { ORTHOGONAL_ROUTING_OPTIONS } from "../../layout/routes";
import { useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import { SPACE_PAN_CLASS, useSpacePan } from "../../hooks/canvasViewport";
import { CanvasLegend } from "../../components/base/CanvasLegend";
import { PATH_LEGEND_ITEMS } from "../../components/base/legendItems";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewShell,
} from "../../components/shell/ViewShell";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  audit: AuditOverlay | null;
  impact: ImpactOverlay | null;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
}

type PathNode = Node<{
  graphNode: GraphNode;
  role: "in" | "out" | "mid";
  active: boolean;
  impactDepth: number | null;
  auditFlag: boolean;
} & Record<string, unknown>, "pathCard">;

function PathCard({ data, selected }: NodeProps<PathNode>) {
  const node = data.graphNode;
  const category = semanticCategory(node.kind);
  const impactTag = impactLabel(data.impactDepth);
  return (
    <div className={`symbol-card path-card sem-${category} ${data.active ? "path-active" : ""} ${selected ? "selected" : ""} ${impactClass(data.impactDepth)} ${data.auditFlag ? "audit-flag" : ""}`}>
      <Handle type="target" position={Position.Left} />
      <div className="card-kicker">
        <span>
          {data.role === "in" && <b className="role-pill role-in">起点 IN</b>}
          {data.role === "out" && <b className="role-pill role-out">终点 OUT</b>}
          {data.role === "mid" && node.kind}
        </span>
        {impactTag && <span className={`impact-pill ${impactClass(data.impactDepth)}`}>{impactTag}</span>}
      </div>
      <div className="symbol-title">
        <span className="kind-icon">{kindIcon(node.kind)}</span>
        <strong title={node.label}>{node.label}</strong>
      </div>
      <div className="card-path tabular" title={`${node.file}:${node.line}`}>{shortPath(node.file, 26)}:{node.line}</div>
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

const nodeTypes = { pathCard: PathCard };

const edgeTypes = { elk: ElkOrthogonalEdge };
type PathFlowEdge = Edge<RoutedEdgeData>;
const ALL_PATH_RELATIONS: Relation[] = ["calls", "references", "imports", "implements", "inherits"];

export function PathView({ client, recipe, audit, impact, onNode, onEdge }: Props) {
  const spacePan = useSpacePan();
  const [selectedPath, setSelectedPath] = useState(0);
  const params = useMemo(() => recipe.from && recipe.to ? {
    from: recipe.from,
    to: recipe.to,
    depth: recipe.pathDepth,
    limit: 50,
    relations: recipe.pathCallsOnly ? (["calls"] as Relation[]) : ALL_PATH_RELATIONS,
  } : null, [recipe.from, recipe.to, recipe.pathDepth, recipe.pathCallsOnly]);
  const query = useData(
    () => params ? client.path(params) : Promise.resolve(null),
    [client, params],
  );
  const data = query.data;
  useEffect(() => setSelectedPath(0), [data]);

  const graph = useMemo<ElkNode | null>(() => {
    if (!data?.reachable) return null;
    return {
      id: "root",
      children: data.nodes.map((node) => ({ id: node.id, width: 240, height: 92 })),
      edges: data.edges.map((edge, index) => ({ id: `e${index}`, sources: [edge.src], targets: [edge.dst] })),
    };
  }, [data]);
  const options = useMemo(() => ({
    "elk.algorithm": "elk.layered",
    "elk.direction": "RIGHT",
    "elk.spacing.nodeNode": "30",
    "elk.layered.spacing.nodeNodeBetweenLayers": "78",
    ...ORTHOGONAL_ROUTING_OPTIONS,
  }), []);
  const layout = useElkLayout(graph, options);
  const activePath = data?.paths[selectedPath] ?? [];
  const activeNodes = new Set(activePath);
  const activeStepMap = new Map<string, number>();
  activePath.slice(0, -1).forEach((id, index) => {
    activeStepMap.set(`${id}->${activePath[index + 1]}`, index + 1);
  });

  const baseNodes = useMemo<PathNode[]>(() => {
    if (!data) return [];
    return data.nodes.flatMap((node) => {
      const position = layout.positions[node.id];
      if (!position) return [];
      const depth = impactDepth(impact, node.id, node.file, node.file);
      const flagged = auditFlag(audit, node.id, node.file, node.file);
      const role = node.id === data.from ? "in" : node.id === data.to ? "out" : "mid";
      return [{
        id: node.id,
        type: "pathCard" as const,
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        data: {
          graphNode: node,
          role,
          active: activeNodes.has(node.id),
          impactDepth: depth,
          auditFlag: flagged,
        },
      }];
    });
  }, [data, layout.positions, selectedPath, audit, impact]);

  const baseEdges = useMemo<PathFlowEdge[]>(() => {
    if (!data) return [];
    return data.edges.map((edge, index) => {
      const id = `e${index}`;
      const route = layout.edges[id];
      const step = activeStepMap.get(`${edge.src}->${edge.dst}`);
      const active = step !== undefined;
      const strokeWidth = active ? 2.6 : 1.4;
      const color = active ? "var(--sem-struct)" : "var(--edge-default)";
      const label = step !== undefined
        ? `[${step}] :${edge.line}`
        : `${edge.relation} :${edge.line}`;
      return {
        id,
        type: "elk",
        source: edge.src,
        target: edge.dst,
        data: { ...edge, ...(route ? { route } : {}), curved: true },
        label,
        className: active ? "is-flowing" : "",
        style: { stroke: color, strokeWidth },
      };
    });
  }, [data, selectedPath, layout.edges]);

  const spotlight = useMemo(() => {
    if (!data) return null;
    return buildOverlaySpotlight(
      audit,
      impact,
      data.nodes.map((node) => ({
        nodeId: node.id,
        matchId: node.id,
        file: node.file,
        path: node.file,
      })),
    );
  }, [data, audit, impact]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges, spotlight);

  const inspectNode = (node: GraphNode) => onNode({
    ...node,
    file: node.file,
    ...(node.signature ? { signature: node.signature } : {}),
  });

  const contextPath = recipe.from && recipe.to ? (
    <span className="path-context" title={`${recipe.from} → ${recipe.to}`}>
      <code>{recipe.from}</code>
      <span className="view-context-sep" aria-hidden="true">→</span>
      <code>{recipe.to}</code>
    </span>
  ) : undefined;
  const activeHops = Math.max(0, activePath.length - 1);
  const summaryPill = data ? (
    <MetricsPopover
      title="路径追踪结果"
      summary={`${data.paths.length} 条路径 · ${activeHops} 跳`}
      metrics={[
        { label: "找到路径数", value: data.paths.length, hint: "最短优先，最多 50 条", tone: data.paths.length === 0 && !data.reachable ? "warn" : "default" },
        { label: "当前选中路径跳数", value: activeHops, hint: `深度预算 ${recipe.pathDepth} 跳` },
        { label: "子图节点 / 边", value: `${data.nodes.length} / ${data.edges.length}`, hint: "当前可达子图" },
        { label: "关系范围", value: recipe.pathCallsOnly ? "仅 calls" : "calls + references/imports/implements/inherits", hint: "在左栏「投影与分组」切换" },
        { label: "是否可达", value: data.reachable ? "可达" : "不可达", tone: data.reachable ? "good" : "warn", hint: data.reachable ? "存在简单路径" : "不是查询错误" },
        { label: "预算截断", value: data.truncated ? "已截断" : "未截断", tone: data.truncated ? "warn" : "default", hint: "深度/条数预算" },
      ]}
    >
      {data.truncated && (
        <div className="metrics-note">
          路径结果已按 {recipe.pathDepth} 跳深度与条数预算截断；可缩短深度或切到仅 calls。
        </div>
      )}
    </MetricsPopover>
  ) : undefined;
  const banner = data?.truncated ? (
    <div className="view-banner warning" role="status">
      <strong>路径结果已按预算截断</strong>
      <span>当前只显示深度 {recipe.pathDepth} 跳内的前 50 条简单路径；可调整左栏深度或关系范围。</span>
    </div>
  ) : undefined;

  return (
    <ViewShell
      className="path-view"
      ariaLabel="路径追踪"
      {...(contextPath ? { contextPath } : {})}
      {...(summaryPill ? { summaryPill } : {})}
      {...(banner ? { banner } : {})}
    >
      {query.error && (
        <div className="path-error">{query.error}。请在左栏从对应输入框的候选中选择完整节点 ID。</div>
      )}
      {!params && (
        <div className="view-message">在左栏「当前筛选」选择起点与终点；候选列表会区分同名符号的文件和行号。</div>
      )}
      {params && query.loading && (
        <div className="view-message"><span className="spinner" />正在执行有界 BFS…</div>
      )}
      {data && !data.reachable && (
        <div className="unreachable">
          <strong>终点不可达</strong>
          <span>当前关系与 {recipe.pathDepth} 跳预算内没有 A → B 的简单路径；这不是查询错误。</span>
        </div>
      )}
      {data?.reachable && (
        <div className="path-canvas-wrap">
          <div className="path-selector path-selector-overlay" role="group" aria-label="路径选择">
            {data.paths.map((path, index) => (
              <button
                key={`${index}-${path.join(">")}`}
                type="button"
                className={index === selectedPath ? "selected" : ""}
                aria-pressed={index === selectedPath}
                onClick={() => setSelectedPath(index)}
              >
                {index + 1}. {path.map((id) => id.split("::").pop()).join(" → ")}
                <small className="tabular">{path.length - 1} 跳</small>
              </button>
            ))}
          </div>
          {layout.loading ? (
            <div className="view-message"><span className="spinner" />正在布局路径…</div>
          ) : layout.error ? (
            <div className="view-message error">{layout.error}</div>
          ) : (
            <ReactFlow
              className={spacePan ? SPACE_PAN_CLASS : undefined}
              nodes={interaction.nodes}
              edges={interaction.edges}
              nodeTypes={nodeTypes}
              edgeTypes={edgeTypes}
              onNodesChange={interaction.onNodesChange}
              elevateEdgesOnSelect
              fitView
              fitViewOptions={{ padding: 0.14, minZoom: 0.15, maxZoom: 1 }}
              minZoom={0.1}
              maxZoom={1.8}
              nodesDraggable={!spacePan}
              nodesConnectable={false}
              onPaneClick={interaction.clearSelection}
              onNodeClick={(_, node) => {
                interaction.selectNode(node.id);
                inspectNode(node.data.graphNode);
              }}
              onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
              onNodeMouseLeave={() => interaction.hoverNode(null)}
              onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
              onEdgeMouseLeave={() => interaction.hoverEdge(null)}
              onEdgeClick={(_, edge) => {
                interaction.selectEdge(edge.id);
                const link = edge.data as PathEdge | undefined;
                if (link) onEdge(`路径边 · ${link.src} → ${link.dst}`, [link]);
              }}
            >
              <Background gap={24} size={1} color="var(--grid-dot)" />
              <CanvasLegend title="路径图例" items={PATH_LEGEND_ITEMS} />
              <FlowCanvasControlIsland
                showZoom={false}
                fitLabel="⊡"
                fitTitle="适配视图 (Fit)"
                fitPadding={0.14}
              />
            </ReactFlow>
          )}
        </div>
      )}
    </ViewShell>
  );
}
