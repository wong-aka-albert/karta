import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import {
  Background,
  Handle,
  MiniMap,
  Position,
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
import {
  MIDDLE_MOUSE_BUTTON,
  PRIMARY_MOUSE_BUTTON,
  SPACE_PAN_CLASS,
  useSpacePan,
} from "../../hooks/canvasViewport";
import {
  graphHandlePositions,
  resolveGraphDirection,
  type GraphDirection,
  type GraphLayoutDirection,
} from "../../shared/graphDirection";

export type { GraphLayoutDirection } from "../../shared/graphDirection";

/**
 * 当前 `GraphStage` 的有效分层方向（`"RIGHT"` / `"DOWN"`）。
 *
 * 自定义节点不要通过 node.data 透传方向，直接用 `<DirectedHandles />`（或 `useContext` 读取本 context）：
 * - `layoutDirection` 为 `{ direction, onToggle }` 时，context 随 prop 同步更新并重渲染所有句柄；
 * - `layoutDirection="fixed"` 时没有方向切换，context 给出确定性默认 `"RIGHT"`
 *   （fixed 图若仍挂 `<DirectedHandles />`，target 默认在左、source 默认在右）。
 */
export const GraphDirectionContext = createContext<GraphDirection>("RIGHT");

export interface DirectedHandlesProps {
  /** 是否渲染入边 target 句柄（默认 true）；纯源节点（如发布方）传 `false`。 */
  target?: boolean;
  /** 是否渲染出边 source 句柄（默认 true）；纯汇节点（如消费方 / Dock）传 `false`。 */
  source?: boolean;
  /** 透传 React Flow 的 `isConnectable`；缺省时不显式传递，保持 React Flow 默认行为。 */
  isConnectable?: boolean;
}

/**
 * 方向感知的公共句柄组件：同时渲染 target + source 两个 `<Handle>`，
 * 真实方位由最近的 `GraphStage` 经 `GraphDirectionContext` 决定
 * （RIGHT: target Left / source Right；DOWN: target Top / source Bottom；fixed 默认 RIGHT）。
 *
 * 支持单侧节点：`<DirectedHandles target={false} />` 仅 source；`<DirectedHandles source={false} />` 仅 target。
 * 样式与 React Flow 行为完全沿用原生 `<Handle>`，节点组件不再手写 `Position.*` 或方向三元。
 */
export function DirectedHandles({
  target = true,
  source = true,
  isConnectable,
}: DirectedHandlesProps) {
  const direction = useContext(GraphDirectionContext);
  const positions = graphHandlePositions(direction);
  const connectable = isConnectable === undefined ? {} : { isConnectable };
  return (
    <>
      {target && <Handle type="target" position={positions.target} {...connectable} />}
      {source && <Handle type="source" position={positions.source} {...connectable} />}
    </>
  );
}

/** GraphStage 平台行级端口：只承载真实列绑定边的固定行句柄。 */
export interface RowPortHandle {
  id: string;
  type: "source" | "target";
  side: "left" | "right" | "top" | "bottom";
  /** left/right 为相对卡片顶部的 y；top/bottom 为相对卡片左侧的 x。 */
  offset: number;
}

/** 公共 `<RowPortHandles />`：行级端口统一由平台承载，业务节点不再手写 `<Handle>`。 */
export function RowPortHandles({ ports }: { ports: readonly RowPortHandle[] }) {
  const positions = {
    left: Position.Left,
    right: Position.Right,
    top: Position.Top,
    bottom: Position.Bottom,
  } as const;
  return (
    <>
      {ports.map((port) => {
        const style = port.side === "left" || port.side === "right"
          ? { top: port.offset }
          : { left: port.offset };
        return (
          <Handle
            key={port.id}
            id={port.id}
            type={port.type}
            position={positions[port.side]}
            className={`row-port-handle row-port-${port.side}`}
            style={style}
          />
        );
      })}
    </>
  );
}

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
  /** 双击节点（非空格平移态）追加回调；单击仍先按既有语义触发。 */
  onNodeDoubleClick?: ((node: N) => void) | undefined;
  onEdgeClick(edge: E): void;
  legendTitle: string;
  legendItems: readonly LegendItem[];
  legendDefaultOpen?: boolean;
  /** 布局身份签名；只有布局坐标变化才自动适配，hover/选中不改变它。 */
  fitIdentity: string | null;
  fitRequest?: number;
  /**
   * 分层方向策略（必填判别联合，不声明即 TS 编译错误）：
   * - `{ direction, onToggle }`：控制岛显示方向按钮并原样传给 `FlowCanvasControlIsland`，
   *   同时驱动 `GraphDirectionContext` 重渲染全部 `<DirectedHandles />`；
   * - `"fixed"`：固定坐标/非分层图，不显示方向按钮，context 恒为默认 `"RIGHT"`。
   */
  layoutDirection: GraphLayoutDirection;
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
  /** 清除公共选中态后追加视图自己的清理；不会替代公共清理。 */
  onPaneClick?: () => void;
  /** 覆盖控制岛的默认重置，供视图同步重置自己的视口/选择状态。 */
  onReset?: () => void;
  /** 固定坐标的只读局部图可隐藏「重置布局」；缩放/适配仍由公共控制岛提供。 */
  hideReset?: boolean;
  /** 是否允许拖动节点（默认 true）；只读证据子图传 false，仍保留画布平移/缩放。 */
  nodesDraggable?: boolean;
  /** 统一适配边距，默认 0.12。 */
  fitPadding?: number;
  /** 初始适配的可读缩放下限；不传则完整适配，手动 Fit 不受此值限制。 */
  fitMinZoom?: number;
  /** 自动适配触发 `fitMinZoom` 时的水平锚点；同时把画布内容顶对齐到可读视口。 */
  fitFocusNodeId?: string;
  /** React Flow 内的可选控制器插槽，例如自定义视口控制器。 */
  children?: ReactNode;
}

const WIDE_STAGE_MIN_WIDTH = 576;

/**
 * 公共画布舞台：ArchView / DomainGovernanceView 及其他图画布共用同一套 ReactFlow 外壳。
 *
 * 固定契约：
 * - 左下角控制岛为 `[- % +] | [⊡] | [方向切换（仅 layoutDirection 对象形态）] | [重置布局]`；
 *   `layoutDirection="fixed"` 明确不渲染方向按钮，且 `GraphDirectionContext` 给出确定性默认 `RIGHT`；
 * - 自定义节点统一用公共 `<DirectedHandles />`，方向随 `layoutDirection` 通过 `GraphDirectionContext` 同步；
 * - 适配视图默认 padding 0.12（可用 `fitPadding` 调整）；重置默认调用 `interaction.resetLayout`，
 *   需要同步视图状态时通过 `onReset` 覆盖；`canReset` 禁用语义不变；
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
  onNodeDoubleClick,
  onEdgeClick,
  legendTitle,
  legendItems,
  legendDefaultOpen = false,
  fitIdentity,
  fitRequest = 0,
  layoutDirection,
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
  onPaneClick,
  onReset,
  hideReset = false,
  nodesDraggable = true,
  fitPadding = 0.12,
  fitMinZoom,
  fitFocusNodeId,
  children,
}: GraphStageProps<N, E>) {
  const spacePan = useSpacePan();
  const stageRef = useRef<HTMLDivElement>(null);
  const [viewWidth, setViewWidth] = useState(960);
  // 缩略图默认折叠为右下角小按钮：不再默认覆盖底部节点，需要导航时可一键展开。
  const [miniMapOpen, setMiniMapOpen] = useState(false);
  // 方向策略是唯一来源：对象形态才传方向按钮；"fixed" 不传 onToggleDirection，控制岛不渲染按钮。
  const direction = resolveGraphDirection(layoutDirection);
  const onToggleDirection = layoutDirection === "fixed" ? undefined : layoutDirection.onToggle;

  useEffect(() => {
    const element = stageRef.current;
    if (!element) return;
    const update = () => setViewWidth(element.clientWidth);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  // 全局硬约束：小图不需要 MiniMap；各视图不能因漏传节点数条件而破坏统一舞台契约。
  const showMiniMap = miniMap && nodes.length > 6 && viewWidth >= WIDE_STAGE_MIN_WIDTH;
  const colorOf = miniMapNodeColor ?? (() => "var(--sem-struct)");

  return (
    <div ref={stageRef} className={`graph-stage${className ? ` ${className}` : ""}`}>
      <GraphDirectionContext.Provider value={direction}>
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
          // 全站统一画布交互：滚轮缩放；主键（空白处/空格态）与中键拖动平移。
          zoomOnScroll
          panOnScroll={false}
          panOnDrag={[PRIMARY_MOUSE_BUTTON, MIDDLE_MOUSE_BUTTON]}
          nodesDraggable={nodesDraggable && !spacePan}
          nodesConnectable={false}
          elementsSelectable
          onPaneClick={() => {
            interaction.clearSelection();
            onPaneClick?.();
          }}
          onNodeClick={(_, node) => {
            interaction.selectNode(node.id);
            onNodeClick(node);
          }}
          {...(onNodeDoubleClick ? {
            onNodeDoubleClick: (_event: unknown, node: N) => {
              if (!spacePan) onNodeDoubleClick(node);
            },
          } : {})}
          onNodeMouseEnter={(_, node) => interaction.hoverNode(node.id)}
          onNodeMouseLeave={() => interaction.hoverNode(null)}
          onEdgeMouseEnter={(_, edge) => interaction.hoverEdge(edge.id)}
          onEdgeMouseLeave={() => interaction.hoverEdge(null)}
          onEdgeClick={(_, edge) => {
            interaction.selectEdge(edge.id);
            onEdgeClick(edge);
          }}
        >
          <Background gap={18} size={2} color="var(--grid-dot)" />
          <CanvasLegend title={legendTitle} items={legendItems} defaultOpen={legendDefaultOpen} />
          <FlowCanvasControlIsland
            {...(onToggleDirection ? { direction, onToggleDirection } : {})}
            {...(hideReset ? {} : {
              onReset: onReset ?? interaction.resetLayout,
              canReset: interaction.canReset,
            })}
            fitPadding={fitPadding}
          />
          {showMiniMap && (
            <>
              {miniMapOpen && (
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
              <button
                type="button"
                className={`mini-map-toggle${miniMapOpen ? " open" : ""}`}
                aria-expanded={miniMapOpen}
                aria-label={miniMapOpen ? `折叠${miniMapLabel}` : `展开${miniMapLabel}`}
                title={miniMapOpen ? "折叠缩略图，避免遮挡画布节点" : "展开缩略图导航"}
                onClick={() => setMiniMapOpen((value) => !value)}
              >{miniMapOpen ? "收起缩略图" : "缩略图"}</button>
            </>
          )}
          <LayoutFitController
            identity={fitIdentity}
            nodeCount={nodes.length}
            request={fitRequest}
            fitPadding={fitPadding}
            {...(fitMinZoom === undefined ? {} : { minZoom: fitMinZoom })}
            {...(fitFocusNodeId === undefined ? {} : { focusNodeId: fitFocusNodeId })}
          />
          {children}
        </ReactFlow>
      </GraphDirectionContext.Provider>
    </div>
  );
}
