import { useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { createPortal } from "react-dom";
import {
  BaseEdge,
  EdgeLabelRenderer,
  getBezierPath,
  getSmoothStepPath,
  type Edge,
  type EdgeProps,
} from "@xyflow/react";
import type { LayoutEdgeRoute, LayoutPoint } from "../../layout/types";
import { DependencyEdgeTooltip } from "./DependencyEdgeTooltip";
import type { DependencyEdgeTooltipData, TooltipRect } from "./dependencyInsight";
import {
  arrowHeadPath,
  diamondBack,
  diamondHeadPath,
  makeArrowHead,
  shrinkLastSegment,
  splitArrowEnd,
  targetDirection,
} from "./arrowGeometry";

export interface RoutedEdgeData extends Record<string, unknown> {
  route?: LayoutEdgeRoute;
  /** 节点拖动期间使用动态路由，而非旧 ELK 走廊。 */
  dynamic?: boolean;
  /** 焦点蝴蝶流等横向路径视图采用三次贝塞尔曲线。 */
  curved?: boolean;
  /** 领域语义端点；默认仍是普通实心三角。 */
  arrow?: "filled" | "hollow" | "diamond";
  /**
   * 边标签的语义 class。
   *
   * 标签通过 EdgeLabelRenderer 渲染在独立的 label 层，不在 edge 元素内部——
   * 所以 `.data-edge-writes_table .elk-edge-label` 这类祖先选择器永远匹配不到；
   * 语义色必须由标签自己携带。
   */
  labelClass?: string;
  /** 依赖边的悬停提示数据；仅架构聚合依赖边等拥有完整事实的调用方传入。 */
  tooltip?: DependencyEdgeTooltipData;
}

const TOOLTIP_DELAY_MS = 120;

function withoutDuplicates(points: LayoutPoint[]): LayoutPoint[] {
  return points.filter((point, index) => index === 0 || point.x !== points[index - 1]!.x || point.y !== points[index - 1]!.y);
}

export function roundedOrthogonalPath(input: LayoutPoint[], radius = 8): string {
  const points = withoutDuplicates(input);
  const first = points[0];
  const last = points.at(-1);
  if (!first || !last) return "";
  let path = `M ${first.x},${first.y}`;
  for (let index = 1; index < points.length - 1; index += 1) {
    const previous = points[index - 1]!;
    const corner = points[index]!;
    const next = points[index + 1]!;
    const incoming = Math.hypot(previous.x - corner.x, previous.y - corner.y);
    const outgoing = Math.hypot(next.x - corner.x, next.y - corner.y);
    if (incoming === 0 || outgoing === 0) continue;
    const offset = Math.min(radius, incoming / 2, outgoing / 2);
    const before = {
      x: corner.x + (previous.x - corner.x) / incoming * offset,
      y: corner.y + (previous.y - corner.y) / incoming * offset,
    };
    const after = {
      x: corner.x + (next.x - corner.x) / outgoing * offset,
      y: corner.y + (next.y - corner.y) / outgoing * offset,
    };
    path += ` L ${before.x},${before.y} Q ${corner.x},${corner.y} ${after.x},${after.y}`;
  }
  return `${path} L ${last.x},${last.y}`;
}

/**
 * 拖动节点后旧 ELK 走廊失效，退回动态正交路由时给端点加确定性的端口偏移。
 *
 * 只用 ReactFlow 回调坐标做 getSmoothStepPath 会让同一源/目标节点的多条入边
 * 走成一根完全重合的线；这里用边 ID 的稳定哈希分配扇出槽位，使拖动期间与松手后
 * 多条边仍可区分，且同一份图永远得到同一组偏移（不依赖渲染顺序或随机数）。
 */
export function dynamicPortSlot(edgeId: string, slots = 9): number {
  let hash = 2166136261;
  for (let index = 0; index < edgeId.length; index += 1) {
    hash ^= edgeId.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  const half = (slots - 1) / 2;
  return ((hash >>> 0) % slots) - half;
}

export function dynamicPortOffsets(edgeId: string): { source: number; target: number } {
  const normalize = (value: number) => (value === 0 ? 0 : value);
  return {
    source: normalize(dynamicPortSlot(`${edgeId}:source`) * 4),
    target: normalize(dynamicPortSlot(`${edgeId}:target`) * 4),
  };
}

/**
 * 悬停边自己的屏幕占位：整条折线 + 两端节点。
 *
 * Tooltip 不能盖住正在看的边和它的源/目标卡片，否则「悬停看线索」反而把线索挡没了；
 * 具体避让由 `placeDependencyTooltip` 与画布固定浮件一起求解。
 */
export function edgeTooltipObstacles(
  hoverElement: SVGGElement | null,
  source: string,
  target: string,
): TooltipRect[] {
  if (typeof document === "undefined") return [];
  const rects: TooltipRect[] = [];
  const push = (element: Element | null | undefined) => {
    if (!element) return;
    const rect = element.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      rects.push({ left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom });
    }
  };
  push(hoverElement);
  const escape = (value: string) => (
    typeof CSS !== "undefined" && typeof CSS.escape === "function"
      ? CSS.escape(value)
      : value.replace(/["\\]/g, "\\$&")
  );
  for (const id of [source, target]) {
    push(document.querySelector(`.react-flow__node[data-id="${escape(id)}"]`));
  }
  return rects;
}

export function ElkOrthogonalEdge(props: EdgeProps<Edge<RoutedEdgeData>>) {
  const { data, style, label, selected } = props;
  const [tooltipAt, setTooltipAt] = useState<{ x: number; y: number } | null>(null);
  const tooltipTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const tooltipPointerRef = useRef<{ x: number; y: number } | null>(null);
  const hoverGroupRef = useRef<SVGGElement | null>(null);
  useEffect(() => () => {
    if (tooltipTimerRef.current !== null) clearTimeout(tooltipTimerRef.current);
  }, []);
  const tooltipEnter = (event: ReactMouseEvent) => {
    if (!data?.tooltip) return;
    const point = { x: event.clientX, y: event.clientY };
    tooltipPointerRef.current = point;
    if (tooltipTimerRef.current !== null || tooltipAt !== null) return;
    tooltipTimerRef.current = setTimeout(() => {
      tooltipTimerRef.current = null;
      if (tooltipPointerRef.current) setTooltipAt(tooltipPointerRef.current);
    }, TOOLTIP_DELAY_MS);
  };
  const tooltipMove = (event: ReactMouseEvent) => {
    if (!data?.tooltip) return;
    const point = { x: event.clientX, y: event.clientY };
    tooltipPointerRef.current = point;
    if (tooltipAt !== null) setTooltipAt(point);
  };
  const tooltipLeave = () => {
    if (tooltipTimerRef.current !== null) {
      clearTimeout(tooltipTimerRef.current);
      tooltipTimerRef.current = null;
    }
    tooltipPointerRef.current = null;
    setTooltipAt(null);
  };
  const curved = data?.curved === true;
  const arrow = data?.arrow ?? "filled";
  const route = !curved && data?.route && !data.dynamic ? data.route : undefined;
  const strokeWidth = typeof style?.strokeWidth === "number" ? style.strokeWidth : 1.4;
  const opacity = typeof style?.opacity === "number" ? style.opacity : 1;
  const color = typeof style?.stroke === "string" ? style.stroke : "var(--edge-default)";
  const routedArrow = route ? splitArrowEnd(route.points, strokeWidth) : null;
  if (routedArrow && arrow === "diamond") {
    routedArrow.shaft[routedArrow.shaft.length - 1] = diamondBack(routedArrow.head);
  }
  const verticalPorts = props.sourcePosition === "left"
    || props.sourcePosition === "right"
    || props.targetPosition === "left"
    || props.targetPosition === "right";
  const portOffsets = !route && !curved ? dynamicPortOffsets(props.id) : { source: 0, target: 0 };
  const sourceX = props.sourceX + (verticalPorts ? 0 : portOffsets.source);
  const sourceY = props.sourceY + (verticalPorts ? portOffsets.source : 0);
  const targetX = props.targetX + (verticalPorts ? 0 : portOffsets.target);
  const targetY = props.targetY + (verticalPorts ? portOffsets.target : 0);
  const dynamicArrow = route ? null : makeArrowHead(
    { x: targetX, y: targetY },
    targetDirection(props.targetPosition),
    strokeWidth,
  );
  const dynamicEnd = dynamicArrow
    ? arrow === "diamond" ? diamondBack(dynamicArrow) : dynamicArrow.base
    : null;
  const head = routedArrow?.head ?? dynamicArrow;
  const fallback = route
    ? null
    : curved
      ? getBezierPath({
        sourceX: props.sourceX,
        sourceY: props.sourceY,
        sourcePosition: props.sourcePosition,
        targetX: dynamicEnd?.x ?? props.targetX,
        targetY: dynamicEnd?.y ?? props.targetY,
        targetPosition: props.targetPosition,
      })
      : getSmoothStepPath({
        sourceX,
        sourceY,
        sourcePosition: props.sourcePosition,
        targetX: dynamicEnd?.x ?? targetX,
        targetY: dynamicEnd?.y ?? targetY,
        targetPosition: props.targetPosition,
        borderRadius: 8,
      });
  const path = route
    ? roundedOrthogonalPath(routedArrow?.shaft ?? shrinkLastSegment(route.points))
    : fallback?.[0] ?? "";
  const labelPos = route?.labelPos ?? { x: fallback?.[1] ?? 0, y: fallback?.[2] ?? 0 };
  const showCasing = opacity >= 0.35 && path.length > 0;
  return (
    <>
      <g
        ref={hoverGroupRef}
        className="elk-edge-hover-target"
        onMouseEnter={tooltipEnter}
        onMouseMove={tooltipMove}
        onMouseLeave={tooltipLeave}
      >
        {showCasing && (
          <path
            className="elk-edge-casing"
            d={path}
            fill="none"
            stroke="var(--bg-canvas)"
            strokeWidth={strokeWidth + 6}
            strokeLinecap="round"
            strokeLinejoin="round"
            opacity={Math.min(1, opacity + 0.15)}
            pointerEvents="none"
          />
        )}
        <BaseEdge
          id={props.id}
          path={path}
          interactionWidth={14}
          style={{ ...style, strokeLinecap: "butt" }}
          className={`elk-orthogonal-path ${selected ? "selected" : ""}`}
        />
        {head && (
          <path
            className={`elk-arrow-head arrow-${arrow}`}
            d={arrow === "diamond" ? diamondHeadPath(head) : arrowHeadPath(head)}
            fill={arrow === "hollow" ? "var(--bg-card)" : color}
            stroke={arrow === "hollow" ? color : "none"}
            strokeWidth={arrow === "hollow" ? 1.4 : 0}
            opacity={style?.opacity}
            pointerEvents="all"
          />
        )}
      </g>
      {label !== undefined && label !== "" && (
        <EdgeLabelRenderer>
          <div
            className={`elk-edge-label ${selected ? "selected" : ""} ${data?.labelClass ?? ""}`}
            style={{
              position: "absolute",
              transform: `translate(-50%, -50%) translate(${labelPos.x}px,${labelPos.y}px)`,
              pointerEvents: "all",
            }}
            onMouseEnter={tooltipEnter}
            onMouseMove={tooltipMove}
            onMouseLeave={tooltipLeave}
          >{label}</div>
        </EdgeLabelRenderer>
      )}
      {tooltipAt && data?.tooltip && typeof document !== "undefined" && createPortal(
        <DependencyEdgeTooltip
          data={data.tooltip}
          pointerX={tooltipAt.x}
          pointerY={tooltipAt.y}
          avoid={edgeTooltipObstacles(hoverGroupRef.current, props.source, props.target)}
        />,
        document.body,
      )}
    </>
  );
}