import { Position } from "@xyflow/react";
import type { LayoutPoint } from "../../layout/types";

// 保留上一版箭头在 XYFlow viewBox 中的实际尺寸，但改为独立几何，禁止线身穿入箭头。
const MIN_MARKER_SIZE = 14;
const VISIBLE_CLEARANCE = 4;
const DEFAULT_TIP_CLEARANCE = 3;

export interface ArrowDimensions {
  length: number;
  halfWidth: number;
}

export interface ArrowHead extends ArrowDimensions {
  tip: LayoutPoint;
  base: LayoutPoint;
  left: LayoutPoint;
  right: LayoutPoint;
}

export interface SplitArrowEnd {
  shaft: LayoutPoint[];
  head: ArrowHead;
}

function withoutDuplicates(points: LayoutPoint[]): LayoutPoint[] {
  return points.filter((point, index) => index === 0 || point.x !== points[index - 1]!.x || point.y !== points[index - 1]!.y);
}

export function arrowDimensions(strokeWidth: number): ArrowDimensions {
  const safeWidth = Number.isFinite(strokeWidth) ? Math.max(0, strokeWidth) : 0;
  const requiredSize = (safeWidth + VISIBLE_CLEARANCE) * 2.5;
  const size = Math.max(MIN_MARKER_SIZE, Math.ceil(requiredSize * 10) / 10);
  // 原 XYFlow 符号在 20×20 viewBox 中长度为 5、宽度为 8。
  return { length: size / 4, halfWidth: size / 5 };
}

export function shrinkLastSegment(points: LayoutPoint[], amount = DEFAULT_TIP_CLEARANCE): LayoutPoint[] {
  const clean = withoutDuplicates(points);
  if (clean.length < 2) return clean;
  const output = clean.map((point) => ({ ...point }));
  const last = output.at(-1)!;
  const previous = output.at(-2)!;
  const length = Math.hypot(last.x - previous.x, last.y - previous.y);
  const shrink = Math.min(amount, length / 3);
  output[output.length - 1] = {
    x: last.x - (last.x - previous.x) / length * shrink,
    y: last.y - (last.y - previous.y) / length * shrink,
  };
  return output;
}

export function makeArrowHead(
  target: LayoutPoint,
  direction: LayoutPoint,
  strokeWidth: number,
  tipClearance = DEFAULT_TIP_CLEARANCE,
  maxLength = Number.POSITIVE_INFINITY,
): ArrowHead | null {
  const magnitude = Math.hypot(direction.x, direction.y);
  if (magnitude === 0 || !Number.isFinite(magnitude)) return null;
  const unit = { x: direction.x / magnitude, y: direction.y / magnitude };
  const tip = {
    x: target.x - unit.x * tipClearance,
    y: target.y - unit.y * tipClearance,
  };
  const dimensions = arrowDimensions(strokeWidth);
  const length = Math.min(dimensions.length, Math.max(0, maxLength));
  const base = { x: tip.x - unit.x * length, y: tip.y - unit.y * length };
  const normal = { x: -unit.y, y: unit.x };
  return {
    ...dimensions,
    length,
    tip,
    base,
    left: { x: base.x + normal.x * dimensions.halfWidth, y: base.y + normal.y * dimensions.halfWidth },
    right: { x: base.x - normal.x * dimensions.halfWidth, y: base.y - normal.y * dimensions.halfWidth },
  };
}

/** 箭头尖端不变，但线身终点退到箭头根部。 */
export function splitArrowEnd(
  points: LayoutPoint[],
  strokeWidth: number,
  tipClearance = DEFAULT_TIP_CLEARANCE,
): SplitArrowEnd | null {
  const shortened = shrinkLastSegment(points, tipClearance);
  if (shortened.length < 2) return null;
  const originalTip = points.at(-1)!;
  const previous = shortened.at(-2)!;
  const head = makeArrowHead(
    originalTip,
    { x: originalTip.x - previous.x, y: originalTip.y - previous.y },
    strokeWidth,
    tipClearance,
    Math.hypot(originalTip.x - previous.x, originalTip.y - previous.y) / 2,
  );
  if (!head) return null;
  const shaft = shortened.map((point) => ({ ...point }));
  shaft[shaft.length - 1] = head.base;
  return { shaft, head };
}

export function targetDirection(position: Position): LayoutPoint {
  switch (position) {
    case Position.Left: return { x: 1, y: 0 };
    case Position.Right: return { x: -1, y: 0 };
    case Position.Bottom: return { x: 0, y: -1 };
    case Position.Top: return { x: 0, y: 1 };
  }
}

export function arrowHeadPath(head: ArrowHead): string {
  return `M ${head.tip.x},${head.tip.y} L ${head.left.x},${head.left.y} L ${head.right.x},${head.right.y} Z`;
}

/** 菱形的远端顶点；线身必须止于这里，而不是穿到菱形中心。 */
export function diamondBack(head: ArrowHead): LayoutPoint {
  return {
    x: head.base.x * 2 - head.tip.x,
    y: head.base.y * 2 - head.tip.y,
  };
}

export function diamondHeadPath(head: ArrowHead): string {
  const back = diamondBack(head);
  return `M ${head.tip.x},${head.tip.y} L ${head.left.x},${head.left.y} L ${back.x},${back.y} L ${head.right.x},${head.right.y} Z`;
}
