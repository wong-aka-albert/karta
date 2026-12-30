/**
 * 数据模型视图的「测量感知」视口适配（小型控制器 + 纯函数）。
 *
 * 为什么需要它:ReactFlow 的 `fitView` prop 在**部分**节点量完尺寸时就结算
 * （`resolveFitView` 由 `updateNodeInternals` 触发），而 `getFitViewNodes`
 * 只收进「已经量出宽高」的节点 → 边界比真实布局小 → zoom 被 `maxZoom` 夹到 1。
 * ownership 首次进入就是这个口径:users 卡 right≈1524.5 而画布 right=1440，
 * 手动点 Fit View（此时节点已全部量完）才会得到 0.952…。所以初始适配必须
 * **等测量完成**，不能相信布局宽高或半布局坐标。
 *
 * 口径:
 * - 只有「布局身份」（模式 + 焦点表 + 跳数 + ELK 坐标签名）+ 全部节点完成测量
 *   + 画布容器量出非零尺寸 + 受控 `nodes` 已追上布局时才 fit 一次;
 * - hover / 选中 / Inspector / 图健康与影响面高亮 / 拖拽 / 仅面板尺寸变化都不改
 *   布局身份，因此不会重置用户的缩放与平移;
 * - 手动 Fit View（共享 CanvasControlIsland 控制岛）不受影响；「重置布局」用 `request` 序号显式
 *   请求一次全图适配（reset 的既有语义是回到布局坐标，回到全图是它的明确延伸）。
 */

import { useEffect, useRef } from "react";
import {
  useNodesInitialized,
  useReactFlow,
  useStore,
  type FitViewOptions,
  type Node,
} from "@xyflow/react";
import { layoutSignature } from "../../hooks/useInteractiveGraph";
import type { GraphDirection } from "../../shared/graphDirection";

/**
 * 与 ReactFlow 的 `fitViewOptions` 同一口径。
 * `duration: 0` 不播动画：适配必须是一次原子的视口设置，不能和用户的平移/缩放抢。
 */
export const DATA_MODEL_FIT_OPTIONS: FitViewOptions = {
  padding: 0.1,
  minZoom: 0.05,
  maxZoom: 1,
  duration: 0,
};

/**
 * 一次 fit 的「布局身份」:同一身份只有坐标/尺寸签名完全相同的布局才算同一次适配。
 *
 * 只吃 ELK 产出的坐标与宽高（`layoutSignature`），所以 ReactFlow 加在节点上的
 * `className`/`style.opacity`/`selected`（hover、选中、overlay 高亮）以及用户拖拽
 * 产生的坐标（只存在 `useInteractiveGraph` 的受控副本里）都不会改变身份。
 *
 * 返回 `null` 表示布局还没就位（没有节点），此时绝不 fit。
 */
export function dataModelFitIdentity(input: {
  mode: string;
  focusTable: string | null;
  hops: number;
  nodes: ReadonlyArray<Node>;
  direction?: GraphDirection;
}): string | null {
  if (input.nodes.length === 0) return null;
  return [
    input.mode,
    input.direction ?? "RIGHT",
    input.focusTable ?? "-",
    `h${input.hops}`,
    layoutSignature(input.nodes),
  ].join("::");
}

export interface DataModelFitGate {
  /** 当前布局身份;null = 布局尚未就位。 */
  identity: string | null;
  /** 该身份应有的节点数（布局给出的完整集合）。 */
  nodeCount: number;
  /** ReactFlow store 里当前的节点数：受控 `nodes` 落后于布局时用它拒绝 fit。 */
  storeNodeCount: number;
  /** `useNodesInitialized()`：全部节点已量出宽高。 */
  nodesInitialized: boolean;
  /** 画布容器已量出非零尺寸（width/height 来自 ResizeObserver）。 */
  containerReady: boolean;
  /** 手动适配序号（「重置布局」）。 */
  request: number;
  /** 上一次真正执行过 fit 的身份 + 请求序号。 */
  fitted: { identity: string; request: number } | null;
}

/** 是否在此刻按当前身份执行一次 `fitView`（纯函数，便于单测）。 */
export function shouldFitDataModel(gate: DataModelFitGate): boolean {
  if (!gate.identity) return false;
  // 测量未完成、容器未量出、受控 nodes 还没追上布局：一律等下一次渲染再判断。
  if (!gate.nodesInitialized || !gate.containerReady) return false;
  if (gate.nodeCount > 0 && gate.storeNodeCount !== gate.nodeCount) return false;
  if (gate.fitted && gate.fitted.identity === gate.identity && gate.fitted.request === gate.request) {
    return false;
  }
  return true;
}

interface ControllerProps {
  /** 由 [`dataModelFitIdentity`] 算出；布局未就位时为 null。 */
  identity: string | null;
  /** 布局给出的节点数（含容器卡）。 */
  nodeCount: number;
  /** 手动适配序号：变化即在同一身份下强制再适配一次。 */
  request?: number;
  /** 适配留白；缺省沿用共享口径 0.1，GraphStage 默认传 0.12。 */
  fitPadding?: number;
  /** 可选的初始适配可读缩放下限；手动 Fit 仍可看全图。 */
  minZoom?: number;
  /**
   * 当自动适配被 `minZoom` 夹住（长链/大图）时，以该节点为水平锚点并把画布内容
   * 顶对齐到可读视口；未触发下限时保持常规居中适配。
   */
  focusNodeId?: string;
}

const TOP_ALIGN_MARGIN_PX = 28;

/**
 * 必须渲染在 `<ReactFlow>` 内部（它要用 flow 的 store/hook）。
 * 只做一件事：测量完成后按当前布局身份适配一次；同一身份只适配一次。
 *
 * 数据模型、事件流、逻辑反射共用同一套口径：身份来自布局坐标签名，
 * hover/选中/overlay/拖拽都不改身份，因此不会重置用户的缩放与平移。
 */
export function LayoutFitController({
  identity,
  nodeCount,
  request = 0,
  fitPadding,
  minZoom,
  focusNodeId,
}: ControllerProps) {
  const flow = useReactFlow();
  const nodesInitialized = useNodesInitialized();
  const containerReady = useStore((state) => state.width > 0 && state.height > 0);
  const containerWidth = useStore((state) => state.width);
  const storeNodeCount = useStore((state) => state.nodes.length);
  const fitted = useRef<{ identity: string; request: number } | null>(null);

  useEffect(() => {
    const gate: DataModelFitGate = {
      identity,
      nodeCount,
      storeNodeCount,
      nodesInitialized,
      containerReady,
      request,
      fitted: fitted.current,
    };
    if (identity === null || !shouldFitDataModel(gate)) return;
    // 先记账再适配：fitView 是异步（rAF）结算的，重复触发不能排队。
    fitted.current = { identity, request };
    const fit = flow.fitView({
      ...DATA_MODEL_FIT_OPTIONS,
      ...(fitPadding === undefined ? {} : { padding: fitPadding }),
      ...(minZoom === undefined ? {} : { minZoom }),
    });
    if (focusNodeId === undefined || minZoom === undefined) {
      void fit;
      return;
    }
    void fit.then((done) => {
      if (!done) return;
      const viewport = flow.getViewport();
      // 只有缩放下限真实生效（图高于/宽于视口）才改为顶对齐入口，常规小图保持居中。
      if (Math.abs(viewport.zoom - minZoom) > 0.002) return;
      const focus = flow.getInternalNode(focusNodeId);
      const position = focus?.internals.positionAbsolute;
      if (!focus || !position) return;
      const bounds = flow.getNodesBounds(flow.getNodes());
      const width = focus.measured?.width ?? focus.width ?? 0;
      const x = containerWidth > 0
        ? containerWidth / 2 - (position.x + width / 2) * viewport.zoom
        : viewport.x;
      const y = TOP_ALIGN_MARGIN_PX - bounds.y * viewport.zoom;
      void flow.setViewport({ x, y, zoom: viewport.zoom });
    });
  }, [containerReady, containerWidth, fitPadding, flow, focusNodeId, identity, minZoom, nodeCount, nodesInitialized, request, storeNodeCount]);

  return null;
}