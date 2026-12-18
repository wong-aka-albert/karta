import { useEffect, useRef, useState } from "react";
import {
  Background,
  MiniMap,
  ReactFlow,
  type Edge,
  type EdgeTypes,
  type Node,
  type NodeTypes,
  type OnNodesChange,
  type ReactFlowInstance,
  type Viewport,
} from "@xyflow/react";
import { CanvasLegend, type LegendItem } from "../base/CanvasLegend";
import { FlowCanvasControlIsland } from "./ViewShell";
import { LayoutFitController } from "../base/dataModelFit";
import { SPACE_PAN_CLASS, useSpacePan } from "../../hooks/canvasViewport";

/** GraphStage 需要的最小交互句柄：直接传 `useInteractiveGraph(...)` 的返回值即可。 */
export interface GraphStageInteraction<N extends Node> {
  onNodesChange: OnNodesChange<N>;
  resetLayout(): void;
  canReset: boolean;
  selectNode(id: string): void;
  selectEdge(id: string): void;
  hoverNode(id: string | null): void;
  hoverEdge(id: string | null): void;
  clearSelection(): void;
}

export interface GraphStageProps<N extends Node, E extends Edge> {
  nodes: N[];
  edges: E[];
  nodeTypes: NodeTypes;
  edgeTypes?: EdgeTypes;
  interaction: GraphStageInteraction<N>;
  onNodeClick(node: N): void;
  onEdgeClick(edge: E): void;
  legendTitle: string;
  legendItems: readonly LegendItem[];
  legendDefaultOpen?: boolean;
  /** 布局身份签名；只有布局坐标变化才自动适配，hover/选中不改变它。 */
  fitIdentity: string | null;
  fitRequest?: number;
  /** 左下角方向切换（有传才显示）。 */
  direction?: "DOWN" | "RIGHT";
  onToggleDirection?: () => void;
  /** 是否有缩略图导航；GraphStage 统一按画布宽度 >=576 决定是否真正显示。 */
  miniMap?: boolean;
  miniMapLabel?: string;
  miniMapNodeColor?: (node: N) => string;
  className?: string;
  minZoom?: number;
  maxZoom?: number;
  elevateEdgesOnSelect?: boolean;
  fitView?: boolean;
  fitViewOptions?: { padding: number; minZoom?: number; maxZoom?: number };
  onInit?: (instance: ReactFlowInstance<N, E>) => void;
  onMove?: (event: unknown, viewport: Viewport) => void;
}

const WIDE_STAGE_MIN_WIDTH = 576;

/**
 * 公共画布舞台：ArchView / DomainGovernanceView 及其他图画布共用同一套 ReactFlow 外壳。
 *
 * 固定契约：
 * - 左下角控制岛永远是 `[- % +] | [⊡] | [方向切换（有传时）] | [重置布局]`；
 * - 适配视图统一 padding 0.12；重置布局直接调用 `interaction.resetLayout` 且用 `canReset` 禁用；
 * - 右下角缩略图只在宽画布（>=576px）出现，图例在右上角；两者不重叠；
 * - 空格平移、布局适配控制器、默认背景与图例全部在这里接好，视图不再各拼一套。
 */
export function GraphStage<N extends Node, E extends Edge>({
  nodes,
  edges,
  nodeTypes,
  edgeTypes,
  interaction,
  onNodeClick,
  onEdgeClick,
  legendTitle,
  legendItems,
  legendDefaultOpen = false,
  fitIdentity,
  fitRequest = 0,
  direction,
  onToggleDirection,
  miniMap = false,
  miniMapLabel = "画布缩略图",
  miniMapNodeColor,
  className,
  minZoom = 0.08,
  maxZoom = 1.8,
  elevateEdgesOnSelect = false,
  fitView = false,
  fitViewOptions,
  onInit,
  onMove,
}: GraphStageProps<N, E>) {
  const spacePan = useSpacePan();
  const stageRef = useRef<HTMLDivElement>(null);
  const [viewWidth, setViewWidth] = useState(960);

  useEffect(() => {
    const element = stageRef.current;
    if (!element) return;
    const update = () => setViewWidth(element.clientWidth);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const showMiniMap = miniMap && viewWidth >= WIDE_STAGE_MIN_WIDTH;
  const colorOf = miniMapNodeColor ?? (() => "var(--sem-struct)");

  return (
    <div ref={stageRef} className={`graph-stage${className ? ` ${className}` : ""}`}>
      <ReactFlow<N, E>
        className={spacePan ? SPACE_PAN_CLASS : undefined}
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        {...(edgeTypes ? { edgeTypes } : {})}
        onNodesChange={interaction.onNodesChange}
        {...(onInit ? { onInit } : {})}
        {...(onMove ? { onMove } : {})}
        elevateNodesOnSelect={false}
        {...(elevateEdgesOnSelect ? { elevateEdgesOnSelect: true } : {})}
        {...(fitView ? {
          fitView: true,
          ...(fitViewOptions ? { fitViewOptions } : {}),
        } : {})}
        minZoom={minZoom}
        maxZoom={maxZoom}
        nodesDraggable={!spacePan}
        nodesConnectable={false}
        elementsSelectable
        onPaneClick={interaction.clearSelection}
        onNodeClick={(_, node) => {
          interaction.selectNode(node.id);
          onNodeClick(node);
        }}
        onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
        onNodeMouseLeave={() => interaction.hoverNode(null)}
        onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
        onEdgeMouseLeave={() => interaction.hoverEdge(null)}
        onEdgeClick={(_, edge) => {
          interaction.selectEdge(edge.id);
          onEdgeClick(edge);
        }}
      >
        <Background gap={24} size={1} color="var(--grid-dot)" />
        <CanvasLegend title={legendTitle} items={legendItems} defaultOpen={legendDefaultOpen} />
        <FlowCanvasControlIsland
          {...(direction !== undefined ? { direction } : {})}
          {...(onToggleDirection ? { onToggleDirection } : {})}
          onReset={interaction.resetLayout}
          canReset={interaction.canReset}
          fitPadding={0.12}
        />
        {showMiniMap && (
          <MiniMap
            pannable
            zoomable
            ariaLabel={miniMapLabel}
            position="bottom-right"
            nodeColor={(node) => colorOf(node as N)}
            nodeStrokeColor="var(--border-hi)"
            maskColor="var(--minimap-mask)"
          />
        )}
        <LayoutFitController
          identity={fitIdentity}
          nodeCount={nodes.length}
          request={fitRequest}
          fitPadding={0.12}
        />
      </ReactFlow>
    </div>
  );
}
