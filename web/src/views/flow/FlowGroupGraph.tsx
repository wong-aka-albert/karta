import { useMemo, useState } from "react";
import { type Edge, type Node, type NodeProps } from "@xyflow/react";
import type { ElkNode } from "elkjs/lib/elk-api";
import type { ContractEndpointCard, PathEdge } from "../../api/types";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import type { LegendItem } from "../../components/base/CanvasLegend";
import { DirectedHandles, GraphStage } from "../../components/shell/GraphStage";
import { useGraphDirection } from "../../hooks/useGraphDirection";
import { useInteractiveGraph, layoutSignature } from "../../hooks/useInteractiveGraph";
import { BUSINESS_LAYOUT_OPTIONS } from "../../layout/businessGraph";
import { useElkLayout } from "../../layout/useElkLayout";
import {
  contractHealthText,
  contractMethodToken,
  contractRelationLabel,
  shortSymbolLabel,
} from "../../shared/flowContractUi";
import {
  buildContractGroupGraph,
  contractGroupConnectedIds,
  type ContractGroupGraphModel,
  type ContractGroupGraphNode,
} from "../../shared/contractsGroupGraph";
import { shortPath, type InspectorNode } from "../../shared/ui";

export interface FlowGroupGraphProps {
  groupId: string;
  groupLabel: string;
  endpoints: readonly ContractEndpointCard[];
  onInspect(node: InspectorNode): void;
  onEvidence(title: string, links: PathEdge[]): void;
  onOpenEndpoint(endpointId: string): void;
}

interface GroupNodeData extends Record<string, unknown> {
  node: ContractGroupGraphNode;
  highlighted: boolean;
  dimmed: boolean;
}

type FlowGroupNode = Node<GroupNodeData, "flowGroupNode">;

const NODE_WIDTH = 216;
const NODE_HEIGHT = 84;
const LEGEND: readonly LegendItem[] = [
  { swatch: "solid", color: "var(--sem-trait)", label: "左列接口 → 共享处理方 / 服务 / 表与事件" },
  { swatch: "text", symbol: "×N", label: "N/M 个接口共享同一真实下游" },
  { swatch: "text", symbol: "双击", label: "双击接口进入单入口执行全貌" },
];

function FlowGroupCard({ data, selected }: NodeProps<FlowGroupNode>) {
  const node = data.node;
  const token = node.endpoint ? contractMethodToken(node.endpoint.protocol, node.endpoint.method) : null;
  return (
    <div
      className={`flow-group-card role-${node.role}${node.isShared ? " is-shared" : ""}${selected || data.highlighted ? " selected" : ""}`}
      style={{ width: NODE_WIDTH, height: NODE_HEIGHT }}
    >
      <DirectedHandles />
      <div className="flow-group-card-top">
        {token && <span className={`contract-method-tag ${token.className}`}>{token.label}</span>}
        <span className="flow-card-kind">
          {node.endpoint ? contractHealthText(node.endpoint.health) : node.role === "handler" ? "处理函数" : node.role === "service" ? "服务" : node.role === "table" ? "数据表" : node.role === "event" ? "事件通道" : "下游资源"}
        </span>
        {node.sharedLabel && <span className="flow-shared-badge tabular">{node.sharedLabel}</span>}
      </div>
      <strong title={node.label}>{node.endpoint ? node.endpoint.path : node.label}</strong>
      <small title={`${node.file}:${node.line}`}>
        {node.file ? `${shortPath(node.file, 28)}:${node.line}` : node.isShared ? "多接口共享下游" : shortSymbolLabel(node.label)}
      </small>
    </div>
  );
}

const NODE_TYPES = { flowGroupNode: FlowGroupCard };
const EDGE_TYPES = { elk: ElkOrthogonalEdge };

function groupLayoutOptions(direction: "RIGHT" | "DOWN"): Record<string, string> {
  return {
    ...BUSINESS_LAYOUT_OPTIONS,
    "elk.direction": direction,
    "elk.layered.spacing.nodeNodeBetweenLayers": "112",
    "elk.spacing.nodeNode": "36",
    "elk.partitioning.activate": "true",
    "elk.separateConnectedComponents": "false",
    "elk.padding": "[top=28,left=28,bottom=28,right=28]",
  };
}

/** L2A API 分组共享下游去重图：ELK Worker 分层正交布线，单入口全貌由双击进入。 */
export function FlowGroupGraph({
  groupId,
  groupLabel,
  endpoints,
  onInspect,
  onOpenEndpoint,
}: FlowGroupGraphProps) {
  const { direction, toggleDirection } = useGraphDirection("RIGHT");
  const model = useMemo<ContractGroupGraphModel>(() => {
    if (endpoints.length === 0) {
      return {
        endpointCount: 0,
        nodeCount: 0,
        columns: [],
        nodes: [],
        edges: [],
        deviations: [],
        sharedResources: [],
        sharedResourceCount: 0,
        groupEndpoints: [],
      };
    }
    return buildGroup(endpoints);
  }, [endpoints]);
  const [lockedId, setLockedId] = useState<string | null>(null);
  const [hoverId, setHoverId] = useState<string | null>(null);
  const activeId = hoverId ?? lockedId;
  const connected = useMemo(
    () => (activeId ? contractGroupConnectedIds(model, activeId) : null),
    [activeId, model],
  );

  const elkGraph = useMemo<ElkNode | null>(() => {
    if (model.nodes.length === 0) return null;
    const partitionByNode = new Map<string, number>();
    model.columns.forEach((column, index) => {
      for (const node of column.nodes) partitionByNode.set(node.id, index);
    });
    return {
      id: `flow-group:${groupId}`,
      children: model.nodes.map((node) => ({
        id: node.id,
        width: NODE_WIDTH,
        height: NODE_HEIGHT,
        layoutOptions: {
          "elk.partitioning.partition": String(partitionByNode.get(node.id) ?? 0),
        },
      })),
      edges: model.edges.map((edge) => ({
        id: edge.id,
        sources: [edge.source],
        targets: [edge.target],
      })),
    };
  }, [groupId, model]);
  const options = useMemo(() => groupLayoutOptions(direction), [direction]);
  const layout = useElkLayout(elkGraph, options);

  const positionedNodes = useMemo<FlowGroupNode[]>(() => {
    if (layout.loading || layout.error) return [];
    return model.nodes.flatMap((node) => {
      const position = layout.positions[node.id];
      if (!position) return [];
      return [{
        id: node.id,
        type: "flowGroupNode" as const,
        position: { x: position.x, y: position.y },
        width: position.width || NODE_WIDTH,
        height: position.height || NODE_HEIGHT,
        data: {
          node,
          highlighted: activeId === node.id,
          dimmed: connected !== null && !connected.nodes.has(node.id),
        },
      }];
    });
  }, [activeId, connected, layout.error, layout.loading, layout.positions, model.nodes]);
  const routedEdges = useMemo<Edge<RoutedEdgeData>[]>(() => {
    if (layout.loading || layout.error) return [];
    return model.edges.map((edge) => {
      const route = layout.edges[edge.id];
      const dimmed = connected !== null && !connected.edges.has(edge.id);
      return {
        id: edge.id,
        type: "elk" as const,
        source: edge.source,
        target: edge.target,
        label: contractRelationLabel(edge.flowEdge.relation),
        data: { ...(route ? { route } : {}) },
        ...(dimmed ? { className: "flow-edge-dimmed", style: { opacity: 0.16 } } : {}),
      };
    });
  }, [connected, layout.edges, layout.error, layout.loading, model.edges]);
  const interaction = useInteractiveGraph<FlowGroupNode, Edge<RoutedEdgeData>>(positionedNodes, routedEdges);
  const fitIdentity = useMemo(
    () => `flow-group:${groupId}:${direction}:${layoutSignature(positionedNodes)}`,
    [direction, groupId, positionedNodes],
  );

  if (model.nodes.length === 0) {
    return <div className="view-message">当前分组没有可绘制的接口或下游节点。</div>;
  }
  if (layout.error) {
    return <div className="view-message error">分组图布局失败：{layout.error}</div>;
  }

  return (
    <div className="flow-group-graph" aria-label="API 分组共享下游去重图">
      {layout.loading ? (
        <div className="view-message"><span className="spinner" />正在布局分组共享下游…</div>
      ) : (
        <GraphStage<FlowGroupNode, Edge<RoutedEdgeData>>
          nodes={interaction.nodes}
          edges={interaction.edges}
          nodeTypes={NODE_TYPES}
          edgeTypes={EDGE_TYPES}
          interaction={{
            ...interaction,
            hoverNode: (id) => setHoverId(id),
            clearSelection: () => {
              interaction.clearSelection();
              setHoverId(null);
            },
          }}
          onNodeClick={(graphNode) => {
            const node = graphNode.data.node;
            setLockedId(node.id);
            if (node.endpoint) {
              onInspect({
                id: node.endpoint.id,
                label: node.endpoint.label,
                kind: "api_endpoint",
                file: node.endpoint.file,
                line: node.endpoint.line,
                end_line: node.endpoint.line,
                ...(node.endpoint.signature ? { signature: node.endpoint.signature } : {}),
              });
            } else {
              onInspect({
                id: node.id,
                label: node.label,
                kind: node.kind,
                file: node.file || null,
                line: node.line,
                end_line: node.line,
              });
            }
          }}
          onNodeDoubleClick={(graphNode) => {
            const endpoint = graphNode.data.node.endpoint;
            if (endpoint) onOpenEndpoint(endpoint.id);
          }}
          onEdgeClick={() => undefined}
          onPaneClick={() => {
            setLockedId(null);
            setHoverId(null);
          }}
          legendTitle={`${groupLabel} · 共享下游图例`}
          legendItems={LEGEND}
          layoutDirection={{ direction, onToggle: toggleDirection }}
          fitIdentity={fitIdentity}
          fitPadding={0.08}
          fitMinZoom={0.4}
          miniMap={model.nodes.length > 6}
          miniMapLabel="API 分组共享下游缩略图"
          minZoom={0.2}
          maxZoom={1.8}
        />
      )}
    </div>
  );
}

function buildGroup(endpoints: readonly ContractEndpointCard[]): ContractGroupGraphModel {
  return buildContractGroupGraph(endpoints);
}
