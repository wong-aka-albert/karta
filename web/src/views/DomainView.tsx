import { useMemo, useState } from "react";
import { Background, Handle, Position, ReactFlow, type Edge, type Node, type NodeProps } from "@xyflow/react";
import { domainParams } from "../api/params";
import type {
  DataClient,
  DomainContainer,
  DomainEdge,
  DomainEdgeKind,
  DomainModelView,
  DomainRole,
  DomainTypeNode,
  PathEdge,
} from "../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../components/ElkOrthogonalEdge";
import type { InspectorNode } from "../components/ui";
import { kindIcon, nodeKindLabel, shortPath } from "../components/ui";
import { NodeMetricChips } from "../components/NodeMetricChips";
import { CanvasLegend } from "../components/CanvasLegend";
import { DOMAIN_LEGEND_ITEMS } from "../components/legendItems";
import {
  FlowCanvasControlIsland,
  MetricsPopover,
  ViewContextPath,
  ViewShell,
} from "../components/ViewShell";
import { LayoutFitController } from "./dataModelFit";
import { useInteractiveGraph, layoutSignature } from "../hooks/useInteractiveGraph";
import { useData } from "../hooks/useData";
import { BUSINESS_LAYOUT_OPTIONS, domainLayoutGraph, isCompactDomainOverview } from "../layout/businessGraph";
import { useElkLayout } from "../layout/useElkLayout";
import type { ViewRecipe } from "../state/recipe";
import { BudgetConfirm } from "./BudgetConfirm";
import { budgetGate, budgetStatusOf, warnMessage, type BudgetAssessment } from "./budgetShared";
import { HARD_NODE_BUDGET } from "./expansion";
import { SPACE_PAN_CLASS, useSpacePan } from "./canvasViewport";

/** 活跃节点软护栏：超软护栏给「仍然渲染」确认，硬护栏复用 [`HARD_NODE_BUDGET`]（架构画布同款）。 */
export const DOMAIN_NODE_BUDGET = 250;

type ContainerNode = Node<{ container: DomainContainer } & Record<string, unknown>, "domainContainer">;
type TypeCardNode = Node<{ domain: DomainTypeNode; compact?: boolean } & Record<string, unknown>, "domainType">;
type GraphNode = Node<Record<string, unknown>>;
type DomainFlowEdge = Edge<RoutedEdgeData>;

/** 结构关系的中文短名：图例与边标签都不裸露 `has_field` 这类枚举。 */
export function domainEdgeLabel(kind: DomainEdgeKind): string {
  switch (kind) {
    case "has_field": return "字段";
    case "implements": return "实现";
    case "inherits": return "继承";
    case "references": return "引用";
    case "calls": return "调用";
  }
}

export function domainRoleLabel(role: DomainRole): string {
  switch (role) {
    case "port": return "PORT";
    case "adapter": return "ADAPTER";
    case "state_enum": return "STATE ENUM";
    case "alias": return "ALIAS";
    case "entity": return "ENTITY";
  }
}

export function domainActiveNodeCount(data: Pick<DomainModelView, "nodes" | "containers">): number {
  return data.nodes.length + data.containers.length;
}

/** 柔性预算评估：与数据模型/契约同款，软 250 给确认、硬 1,200 节点（架构画布同款）才拒绝布局。 */
export function domainBudgetAssessment(
  data: Pick<DomainModelView, "nodes" | "containers">,
): BudgetAssessment {
  const nodes = domainActiveNodeCount(data);
  const status = budgetStatusOf(nodes, DOMAIN_NODE_BUDGET, HARD_NODE_BUDGET);
  if (status === "block") {
    return {
      status,
      message: `活跃节点 ${nodes} 超过硬护栏 ${HARD_NODE_BUDGET}；请缩小 scope 或保持降噪，这里不渲染这张图。`,
    };
  }
  if (status === "warn") {
    return {
      status,
      message: warnMessage(
        [`活跃节点 ${nodes}（建议上限 ${DOMAIN_NODE_BUDGET}）`],
        "可仍以当前规模渲染，或缩小 scope / 保持降噪。",
      ),
    };
  }
  return { status: "allow", message: null };
}

function ContainerCard({ data }: NodeProps<ContainerNode>) {
  return (
    <div className="business-container domain-container-card">
      <strong>{data.container.label}</strong>
      <span>{data.container.type_count} 类型</span>
      <small title={data.container.path}>{shortPath(data.container.path, 38)}</small>
    </div>
  );
}

function TypeCard({ data, selected }: NodeProps<TypeCardNode>) {
  const node = data.domain;
  return (
    <div className={`symbol-card domain-type-card role-${node.role} ${node.is_external_to_scope ? "external-scope" : ""} ${selected ? "selected" : ""}`}>
      <Handle type="target" position={Position.Left} />
      <div className="card-kicker"><span>{kindIcon(node.kind)} {nodeKindLabel(node.kind)}</span><span className={`domain-role role-${node.role}`}>{domainRoleLabel(node.role)}</span></div>
      <div className="symbol-title"><strong title={node.label}>{node.label}</strong>{node.is_external_to_scope && <span className="kind-badge">外部</span>}</div>
      <div className="card-path" title={`${node.file}:${node.line}`}>{shortPath(node.file, 38)}:{node.line}</div>
      <NodeMetricChips
        className="card-metrics domain-type-metrics"
        trailing={<span className="metric-instability">↓{node.in_degree} ↑{node.out_degree}</span>}
      >
        <span className="metric-item" title="结构体/类里包含的字段（来自其他类型的字段组合）">字段 {node.field_out_count}</span>
        <span className="metric-item" title="实现或继承的 Trait / 接口数量">实现 {node.impl_count}</span>
        <span className="metric-item" title="该类型定义的方法数（最多展示 5 个代表方法）">方法 {node.method_count}</span>
      </NodeMetricChips>
      {!data.compact && node.sample_methods.length > 0 && (
        <ul className="domain-methods">
          {node.sample_methods.map((method, index) => <li key={`${index}-${method}`} title={method}>{method}</li>)}
        </ul>
      )}
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

const nodeTypes = { domainContainer: ContainerCard, domainType: TypeCard };
const edgeTypes = { elk: ElkOrthogonalEdge };

function edgeVisual(kind: DomainEdgeKind): {
  stroke: string;
  strokeDasharray?: string;
  arrow: "filled" | "hollow" | "diamond";
} {
  switch (kind) {
    case "has_field": return { stroke: "#2563eb", arrow: "diamond" };
    case "implements": return { stroke: "#7c3aed", strokeDasharray: "7 5", arrow: "hollow" };
    case "inherits": return { stroke: "#4f46e5", arrow: "hollow" };
    case "references": return { stroke: "#94a3b8", strokeDasharray: "2 5", arrow: "filled" };
    case "calls": return { stroke: "#0d9488", arrow: "filled" };
  }
}

function inspectorFromDomain(node: DomainTypeNode): InspectorNode {
  return {
    id: node.id,
    label: node.label,
    kind: node.kind,
    file: node.file,
    line: node.line,
    end_line: node.end_line,
    ...(node.signature ? { signature: node.signature } : {}),
    in_degree: node.in_degree,
    out_degree: node.out_degree,
  };
}

interface Props {
  client: DataClient;
  recipe: ViewRecipe;
  onNode(node: InspectorNode): void;
  onEdge(title: string, links: PathEdge[]): void;
}

/**
 * 旧版领域类型模型：只保留为「无 karta.arch.toml 仓库」从 ArchView 目录节点进入的兜底，
 * 业务域边界 L2 不再跳转到这里，也不再读取业务域 L3 绑定。
 */
export function DomainView({ client, recipe, onNode, onEdge }: Props) {
  const spacePan = useSpacePan();
  const params = useMemo(() => domainParams(recipe), [recipe]);
  const query = useData(() => client.domain(params), [client, params]);
  const data = query.data;
  const assessment = useMemo(() => (data ? domainBudgetAssessment(data) : null), [data]);
  // 确认状态绑定到具体响应：换口径、换 client 或重新拉数后，新 data 引用当帧就回到未确认。
  // 不用 effect 重置——它会漏掉同参数的新数据，还会在切换当帧按旧确认放行布局。
  const [forcedData, setForcedData] = useState<DomainModelView | null>(null);
  const gate = budgetGate(assessment, forcedData !== null && forcedData === data);
  const budgetHolds = gate !== "render";
  const graph = useMemo(
    () => data && !budgetHolds && data.nodes.length > 0 ? domainLayoutGraph(data) : null,
    [data, budgetHolds],
  );
  const layout = useElkLayout(graph, BUSINESS_LAYOUT_OPTIONS);

  const compact = data ? isCompactDomainOverview(data) : false;
  const baseNodes = useMemo<GraphNode[]>(() => {
    if (!data || budgetHolds) return [];
    const result: GraphNode[] = [];
    for (const container of data.containers) {
      const position = layout.positions[container.id];
      if (!position) continue;
      result.push({
        id: container.id,
        type: "domainContainer",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        zIndex: 0,
        data: { container },
      });
    }
    for (const domain of data.nodes) {
      const position = layout.positions[domain.id];
      if (!position) continue;
      result.push({
        id: domain.id,
        type: "domainType",
        position: { x: position.x, y: position.y },
        width: position.width,
        height: position.height,
        parentId: domain.container_id,
        extent: "parent",
        zIndex: 1,
        data: { domain, compact },
      });
    }
    return result;
  }, [compact, data, layout.positions, budgetHolds]);
  const baseEdges = useMemo<DomainFlowEdge[]>(() => {
    if (!data || budgetHolds) return [];
    return data.edges.map((domain, index) => {
      const id = `e${index}`;
      const route = layout.edges[id];
      const { arrow, ...visual } = edgeVisual(domain.kind);
      return {
        id,
        type: "elk",
        source: domain.src,
        target: domain.dst,
        data: { ...domain, ...(route ? { route } : {}), arrow },
        label: `${domainEdgeLabel(domain.kind)} ×${domain.count}`,
        className: `domain-edge domain-${domain.kind}`,
        style: {
          ...visual,
          strokeWidth: domain.kind === "references" ? 1 : Math.min(3.6, 1.4 + domain.count * 0.2),
          opacity: domain.confidence === "INFERRED" ? 0.72 : 1,
        },
      };
    });
  }, [data, layout.edges, budgetHolds]);
  const interaction = useInteractiveGraph(baseNodes, baseEdges);
  /**
   * 视口适配：身份只吃 ELK 坐标签名，hover/选中/拖拽都不改身份；
   * 「重置」时把 `request` 加一，在同一身份下强制再适配一次。
   */
  const [fitRequest, setFitRequest] = useState(0);
  const fitIdentity = useMemo(
    () => (baseNodes.length > 0
      ? `domain:${recipe.domainScope ?? "all"}:${layoutSignature(baseNodes)}`
      : null),
    [baseNodes, recipe.domainScope],
  );

  const contextPath = (
    <ViewContextPath items={[{ label: data?.scope ?? "全仓核心", current: true, title: data?.scope ?? "全仓核心" }]} />
  );
  const primaryAction = undefined;
  const summaryPill = data ? (
    <MetricsPopover
      title="领域模型摘要"
      summary={`${data.nodes.length}/${data.total_type_count} 类型 · ${data.edges.length} 关系`}
      metrics={[
        { label: "当前类型 / 总类型", value: `${data.nodes.length}/${data.total_type_count}`, hint: data.truncated ? "按核心度截断" : "未截断", tone: data.truncated ? "warn" : "default" },
        { label: "结构关系", value: data.edges.length, hint: "字段组合 / 实现 / 继承 / 签名引用" },
        { label: "模块容器", value: data.containers.length, hint: "按归属文件聚合的模块容器" },
        { label: "孤立类型", value: data.isolated_types.length, hint: "当前被隐藏或未入图", tone: data.isolated_types.length > 0 ? "warn" : "default" },
        { label: "类型上限", value: recipe.domainLimit, hint: "可在左栏高级参数调整" },
      ]}
    >
      {data.truncated && (
        <div className="metrics-note">
          已按核心度截取前 {recipe.domainLimit} 项（显示 {data.nodes.length}/{data.total_type_count} 类型）；可提高类型上限或缩小作用域查看其余类型。
        </div>
      )}
    </MetricsPopover>
  ) : undefined;
  const banner = data && (data.fallback_from_references || data.truncated) ? (
    <>
      {data.fallback_from_references && (
        <div className="view-banner warning domain-fallback" role="status">
          当前索引未包含字段组合关系，正在以类型间引用降级展示。请重新索引以区分字段组合与签名引用。
        </div>
      )}
      {data.truncated && (
        <div className="view-banner warning" role="status">
          类型已按核心度截取：显示 {data.nodes.length}/{data.total_type_count}（上限 {recipe.domainLimit}）。可调整左栏「高级参数 › 类型上限」或缩小作用域。
        </div>
      )}
    </>
  ) : undefined;

  if (query.error) {
    return (
      <ViewShell className="domain-view" ariaLabel="领域模型" {...(contextPath ? { contextPath } : {})}>
        <div className="view-message error">领域模型查询失败：{query.error}</div>
      </ViewShell>
    );
  }
  if (!data || query.loading) {
    return (
      <ViewShell
        className="domain-view"
        ariaLabel="领域模型"
        contextPath={contextPath}
        {...(primaryAction ? { primaryAction } : {})}
      >
        <div className="view-message"><span className="spinner" />正在聚合领域类型与结构关系…</div>
      </ViewShell>
    );
  }

  const resetLayout = () => {
    interaction.resetLayout();
    setFitRequest((previous) => previous + 1);
  };

  return (
    <ViewShell
      className="domain-view"
      ariaLabel="领域模型"
      contextPath={contextPath}
      {...(summaryPill ? { summaryPill } : {})}
      {...(primaryAction ? { primaryAction } : {})}
      {...(banner ? { banner } : {})}
    >
      <div className="domain-canvas">
        <CanvasLegend
          title="领域关系"
          items={DOMAIN_LEGEND_ITEMS}
        />
        {gate === "block" ? (
          <div className="view-message error">{assessment?.message}</div>
        ) : gate === "confirm" ? (
          <BudgetConfirm message={assessment?.message ?? ""} onForce={() => setForcedData(data)} />
        ) : data.nodes.length === 0 ? (
          <div className="view-message">当前作用域与过滤条件下没有领域类型；可在左侧恢复孤立类型或关闭脚手架过滤。</div>
        ) : layout.loading ? (
          <div className="view-message"><span className="spinner" />正在布局领域复合容器…</div>
        ) : layout.error ? (
          <div className="view-message error">ELK 布局失败：{layout.error}</div>
        ) : (
          <ReactFlow
            className={spacePan ? SPACE_PAN_CLASS : undefined}
            nodes={interaction.nodes}
            edges={interaction.edges}
            nodeTypes={nodeTypes}
            edgeTypes={edgeTypes}
            onNodesChange={interaction.onNodesChange}
            elevateNodesOnSelect={false}
            minZoom={0.08}
            maxZoom={1.8}
            nodesDraggable={!spacePan}
            nodesConnectable={false}
            onPaneClick={interaction.clearSelection}
            onNodeClick={(_, node) => {
              interaction.selectNode(node.id);
              const domain = (node.data as { domain?: DomainTypeNode }).domain;
              if (domain) onNode(inspectorFromDomain(domain));
            }}
            onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
            onNodeMouseLeave={() => interaction.hoverNode(null)}
            onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
            onEdgeMouseLeave={() => interaction.hoverEdge(null)}
            onEdgeClick={(_, edge) => {
              interaction.selectEdge(edge.id);
              const domain = edge.data as (DomainEdge & RoutedEdgeData) | undefined;
              if (domain) onEdge(`领域关系 · ${domainEdgeLabel(domain.kind)} · ${domain.src} → ${domain.dst}`, domain.sample_locations);
            }}
          >
            <Background gap={24} size={1} color="var(--grid-dot)" />
            <LayoutFitController identity={fitIdentity} nodeCount={baseNodes.length} request={fitRequest} />
            <FlowCanvasControlIsland
              onReset={resetLayout}
              canReset={interaction.canReset}
              fitPadding={0.08}
            />
          </ReactFlow>
        )}
      </div>
    </ViewShell>
  );
}
