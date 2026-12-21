import { useEffect, useMemo, useState } from "react";
import {
  Handle,
  Position,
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
import { layoutSignature, useInteractiveGraph } from "../../hooks/useInteractiveGraph";
import { butterflyLegendItems } from "../../components/base/legendItems";
import { MetricsPopover, ViewContextPath, ViewShell } from "../../components/shell/ViewShell";
import { GraphStage } from "../../components/shell/GraphStage";
import { PathQueryPane } from "./PathQueryPane";
import { butterflyEdgeEndpoints, butterflyEdgeVisual, butterflyNodeKey } from "./butterflyShared";

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  audit: AuditOverlay | null;
  impact: ImpactOverlay | null;
  onRecipe(recipe: ViewRecipe): void;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
}

type CardNode = Node<{
  context: import("../../api/types").ContextNode;
  direction: "DOWN" | "RIGHT";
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
  const targetPos = data.direction === "DOWN" ? Position.Top : Position.Left;
  const sourcePos = data.direction === "DOWN" ? Position.Bottom : Position.Right;
  return (
    <div className={`symbol-card sem-${category} side-${node.side} ${selected ? "selected" : ""} ${impactClass(data.impactDepth)} ${data.auditFlag ? "audit-flag" : ""}`}>
      <Handle type="target" position={targetPos} />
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
        {node.side === "focus" ? (
          <button onClick={(event) => { event.stopPropagation(); data.onPin(); }}>{data.pinned ? "取消 Pin" : "Pin 焦点"}</button>
        ) : (
          <button
            disabled={data.pinned}
            title={data.pinned ? "取消固定焦点后可切换焦点" : "将此符号设为下一个焦点"}
            onClick={(event) => { event.stopPropagation(); data.onExpand(); }}
          >展开</button>
        )}
      </div>
      <Handle type="source" position={sourcePos} />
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

/**
 * 符号关系主视图（原蝴蝶流与路径追踪收敛后的唯一入口）。
 *
 * 保留蝴蝶流的画布骨架与冷启动 Top 10 枢纽交互，通过 `recipe.exploreMode`
 * 在「邻域」（单点双向扇面）与「路径」（两点最短可达链）两种查询间切换。
 */
export function ButterflyView(props: Props) {
  if (props.recipe.exploreMode === "path") {
    return (
      <PathQueryPane
        client={props.client}
        recipe={props.recipe}
        audit={props.audit}
        impact={props.impact}
        onNode={props.onNode}
        onEdge={props.onEdge}
      />
    );
  }
  return <NeighborhoodPane {...props} />;
}

function NeighborhoodPane({ client, recipe, audit, impact, onRecipe, onNode, onEdge }: Props) {
  const [pinned, setPinned] = useState(false);
  const [direction, setDirection] = useState<"DOWN" | "RIGHT">("RIGHT");
  const [lod, setLod] = useState<"macro" | "mid" | "micro">("mid");
  const params = useMemo(() => butterflyParams(recipe), [recipe]);
  const query = useData(() => client.butterfly(params), [client, params]);
  const data = query.data;
  useEffect(() => setPinned(false), [recipe.focus]);

  const graph = useMemo<ElkNode | null>(() => {
    if (!data || !data.target || data.nodes.length === 0) return null;
    return {
      id: "root",
      children: data.nodes.map((node) => ({ id: butterflyNodeKey(node.side, node.id), width: 260, height: 142 })),
      edges: data.edges.map((edge, index) => {
        const endpoints = butterflyEdgeEndpoints(edge);
        return {
          id: `e${index}`,
          sources: [endpoints.source],
          targets: [endpoints.target],
        };
      }),
    };
  }, [data]);
  const options = useMemo(() => ({
    "elk.algorithm": "elk.layered",
    "elk.direction": direction,
    "elk.spacing.nodeNode": "32",
    "elk.layered.spacing.nodeNodeBetweenLayers": "72",
    "elk.layered.crossingMinimization.strategy": "LAYER_SWEEP",
    ...ORTHOGONAL_ROUTING_OPTIONS,
  }), [direction]);
  const layout = useElkLayout(graph, options);

  const baseNodes = useMemo<CardNode[]>(() => {
    if (!data) return [];
    return data.nodes.flatMap((context) => {
      const key = butterflyNodeKey(context.side, context.id);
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
          direction,
          pinned,
          impactDepth: impactDepth(impact, context.id, context.file, context.file),
          auditFlag: auditFlag(audit, context.id, context.file, context.file),
          onPin: () => setPinned((value) => !value),
          onExpand: () => {
            if (!pinned) onRecipe({ ...recipe, view: "butterfly", exploreMode: "neighborhood", focus: context.id });
          },
        },
      }];
    });
  }, [data, layout.positions, direction, pinned, onRecipe, recipe, audit, impact]);

  // 推荐与焦点投影共用后端类型集合；前端不再维护第二套 kind 白名单。
  const recommendations = data?.recommendations ?? [];

  const baseEdges = useMemo<ButterflyFlowEdge[]>(() => {
    if (!data) return [];
    return data.edges.map((edge, index) => {
      const endpoints = butterflyEdgeEndpoints(edge);
      const route = layout.edges[`e${index}`];
      return {
        id: `e${index}`,
        type: "elk",
        ...endpoints,
        data: { ...edge, ...(route ? { route } : {}), curved: true },
        ...(edge.relation !== "calls" ? { label: edge.relation } : {}),
        style: {
          ...butterflyEdgeVisual(edge.relation),
          strokeWidth: edge.confidence === "EXTRACTED" ? 1.6 : 1.3,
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
        nodeId: butterflyNodeKey(node.side, node.id),
        matchId: node.id,
        file: node.file,
        path: node.file,
      })),
    );
  }, [data, audit, impact]);

  const interaction = useInteractiveGraph(baseNodes, baseEdges, spotlight);
  const fitIdentity = useMemo(
    () => (data && !layout.loading && baseNodes.length > 0
      ? `butterfly:${data.target ?? ""}:${direction}:${layoutSignature(baseNodes)}`
      : null),
    [baseNodes, data, direction, layout.loading],
  );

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
      <ViewShell
        className="hub-picker"
        ariaLabel="蝴蝶流枢纽选择"
        contextPath={<ViewContextPath items={[{ label: "枢纽候选", current: true, title: "当前视图根：Top 10 枢纽候选" }]} />}
        summaryPill={hubSummary}
      >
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
          label: "枢纽候选",
          title: "清除当前焦点，回到本视图的 Top 10 枢纽候选",
          onClick: () => onRecipe({
            ...recipe,
            view: "butterfly",
            exploreMode: "neighborhood",
            focus: null,
          }),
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
        { label: "Pin 状态", value: pinned ? "已 Pin（展开不会切换焦点）" : "未 Pin", hint: "仅焦点卡片提供 Pin / 取消 Pin" },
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
  if (data.nodes.length === 0) {
    return (
      <ViewShell className="flow-view" ariaLabel="蝴蝶流" contextPath={contextPath} summaryPill={summaryPill}>
        <div className="view-message">
          {recipe.typeOnly
            ? "当前焦点不是 Type / Trait 镜头可展示的类型符号；请关闭镜头，或改选 struct / enum / trait / impl / type_alias。"
            : "当前焦点在所用过滤与跳数下没有可展示的符号上下文。"}
        </div>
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
        <GraphStage<CardNode, ButterflyFlowEdge>
          nodes={interaction.nodes}
          edges={interaction.edges}
          nodeTypes={nodeTypes}
          edgeTypes={edgeTypes}
          interaction={interaction}
          onNodeClick={(node) => onNode(inspectorFromContext(node.data.context))}
          onEdgeClick={(edge) => {
            const link = edge.data as PathEdge | undefined;
            if (link) onEdge(`${link.src} → ${link.dst}`, [link]);
          }}
          legendTitle="蝴蝶流图例"
          legendItems={butterflyLegendItems(direction)}
          fitIdentity={fitIdentity}
          direction={direction}
          onToggleDirection={() => setDirection((previous) => previous === "DOWN" ? "RIGHT" : "DOWN")}
          miniMap={baseNodes.length > 6}
          miniMapLabel="符号关系邻域缩略图"
          minZoom={0.15}
          maxZoom={1.8}
          elevateEdgesOnSelect
          fitView
          fitViewOptions={{ padding: 0.12, minZoom: 0.15, maxZoom: 1 }}
          onInit={(instance) => {
            const zoom = instance.getViewport().zoom;
            setLod(zoom < 0.52 ? "macro" : zoom >= 1.32 ? "micro" : "mid");
          }}
          onMove={(_: unknown, viewport: Viewport) => {
            setLod(viewport.zoom < 0.52 ? "macro" : viewport.zoom >= 1.32 ? "micro" : "mid");
          }}
        />
      </div>
    </ViewShell>
  );
}
