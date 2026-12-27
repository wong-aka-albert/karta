/**
 * DSM 局部拓扑微画布：矩阵单元格 ↔ 局部 ELK 文件对子图 ↔ 源码行。
 *
 * 只渲染该格证据树里的文件对（`packages[].file_pairs`），节点点击直接跳到第一条
 * `file:line`；双向文件对（局部循环）用红色虚线强调。布局仍走同一个 ELK Worker，
 * 因此不会阻塞主线程，也不会与主画布的坐标口径分叉。
 */

import { useMemo } from "react";
import type { Edge, Node, NodeProps } from "@xyflow/react";
import type { ContributingView } from "../../api/types";
import {
  LOCAL_TOPOLOGY_OPTIONS,
  buildLocalTopology,
  localTopologyGraph,
  type LocalTopology,
  type LocalTopologyNode,
} from "../../layout/dsmLocalGraph";
import { useElkLayout } from "../../layout/useElkLayout";
import { IconButton } from "../../components/base/Button";
import { ElkOrthogonalEdge, type RoutedEdgeData } from "../../components/base/ElkOrthogonalEdge";
import { LOCAL_TOPOLOGY_LEGEND_ITEMS } from "../../components/base/legendItems";
import {
  DirectedHandles,
  GraphStage,
  type GraphStageInteraction,
} from "../../components/shell/GraphStage";
import { layoutSignature } from "../../hooks/useInteractiveGraph";
import { shortPath } from "../../shared/ui";

interface Props {
  title: string;
  view: ContributingView;
  onSource(file: string, line: number): void;
  onClose(): void;
}

type LocalNodeData = {
  node: LocalTopologyNode;
  onSource(file: string, line: number): void;
} & Record<string, unknown>;

type LocalNode = Node<LocalNodeData, "localFile">;
type LocalEdge = Edge<RoutedEdgeData>;

function LocalFileCard({ data }: NodeProps<LocalNode>) {
  const node = data.node;
  const evidence = node.firstEvidence;
  return (
    <div className={`local-file-card${node.reciprocal ? " reciprocal" : ""}`}>
      <DirectedHandles />
      <button
        type="button"
        className="local-file-open"
        disabled={!evidence}
        title={evidence ? `跳到 ${evidence.file}:${evidence.line}` : "该文件没有可定位的引用"}
        onClick={() => {
          if (evidence) data.onSource(evidence.file, evidence.line);
        }}
      >
        <span className="local-file-label">{shortPath(node.label, 32)}</span>
        <span className="local-file-meta tabular">{node.callsites} 处引用</span>
      </button>
    </div>
  );
}

const nodeTypes = { localFile: LocalFileCard };
const edgeTypes = { elk: ElkOrthogonalEdge };
const noop = () => {};

/** 固定坐标证据子图只读：不改节点、不重置布局；视口交互全部由公共 GraphStage 提供。 */
const LOCAL_INTERACTION: GraphStageInteraction<LocalNode> = {
  onNodesChange: noop,
  resetLayout: noop,
  canReset: false,
  selectNode: noop,
  selectEdge: noop,
  hoverNode: noop,
  hoverEdge: noop,
  clearSelection: noop,
};

/** 供单测断言的最小纯派生（不依赖 React）。 */
export function localTopologyOf(view: ContributingView): LocalTopology {
  return buildLocalTopology(view);
}

/** 供单测断言：局部拓扑的 ELK 选项（LR + 正交 + ROOT 边坐标）。 */
export const LOCAL_GRAPH_OPTIONS = LOCAL_TOPOLOGY_OPTIONS;

export function DsmLocalGraph({ title, view, onSource, onClose }: Props) {
  const topology = useMemo(() => buildLocalTopology(view), [view]);
  const graph = useMemo(() => localTopologyGraph(topology), [topology]);
  const options = useMemo(() => LOCAL_TOPOLOGY_OPTIONS, []);
  const layout = useElkLayout(graph, options);

  const nodes = useMemo<LocalNode[]>(() => topology.nodes.flatMap((node) => {
    const position = layout.positions[node.id];
    if (!position) return [];
    return [{
      id: node.id,
      type: "localFile" as const,
      position: { x: position.x, y: position.y },
      width: position.width,
      height: position.height,
      data: { node, onSource },
    }];
  }), [layout.positions, onSource, topology.nodes]);

  const edges = useMemo<LocalEdge[]>(() => topology.edges.flatMap((edge) => {
    const route = layout.edges[edge.id];
    return [{
      id: edge.id,
      type: "elk",
      source: edge.source,
      target: edge.target,
      label: edge.label,
      className: edge.reciprocal ? "local-cycle" : "",
      data: { ...(route ? { route } : {}), labelClass: edge.reciprocal ? "edge-cycle" : "" },
      style: {
        stroke: edge.reciprocal ? "var(--sem-risk)" : "var(--edge-default)",
        strokeWidth: Math.min(3.4, 1 + Math.log1p(edge.count) * 0.8),
        ...(edge.reciprocal ? { strokeDasharray: "6 4" } : {}),
      },
    }];
  }), [layout.edges, topology.edges]);

  const fitIdentity = useMemo(
    () => (nodes.length > 0 ? `dsm-local:${title}:${layoutSignature(nodes)}` : null),
    [nodes, title],
  );

  return (
    <section className="dsm-local-graph" aria-label={`局部拓扑：${title}`}>
      <header className="dsm-local-head">
        <div>
          <strong>局部拓扑</strong>
          <span className="dsm-local-title" title={title}>{title}</span>
        </div>
        <div className="dsm-local-meta tabular">
          <span>{topology.nodes.length} 文件</span>
          <span>涉及 {topology.edges.length} 组文件</span>
          <span>共 {view.total} 处引用</span>
          {(topology.truncated || view.truncated) && <span className="dsm-truncated">已截断</span>}
          <IconButton className="panel-close" label="关闭局部拓扑" onClick={onClose} />
        </div>
      </header>
      {topology.nodes.length === 0 ? (
        <div className="empty-state">这一格没有文件级证据（可能是间接可达格或纯声明模块）。</div>
      ) : layout.error ? (
        <div className="view-message error">局部 ELK 布局失败：{layout.error}</div>
      ) : layout.loading ? (
        <div className="view-message"><span className="spinner" />正在布局局部拓扑…</div>
      ) : nodes.length === 0 ? (
        <div className="empty-state">局部布局没有返回坐标；请关闭后重试。</div>
      ) : (
        <GraphStage<LocalNode, LocalEdge>
          nodes={nodes}
          edges={edges}
          nodeTypes={nodeTypes}
          edgeTypes={edgeTypes}
          interaction={LOCAL_INTERACTION}
          onNodeClick={noop}
          onEdgeClick={noop}
          legendTitle="局部拓扑图例"
          legendItems={LOCAL_TOPOLOGY_LEGEND_ITEMS}
          fitIdentity={fitIdentity}
          fitPadding={0.16}
          fitMinZoom={0.2}
          fitView
          fitViewOptions={{ padding: 0.16, minZoom: 0.2, maxZoom: 1.2 }}
          minZoom={0.2}
          maxZoom={2}
          nodesDraggable={false}
          hideReset
          layoutDirection="fixed"
        />
      )}
    </section>
  );
}