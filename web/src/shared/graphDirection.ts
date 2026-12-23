/**
 * 通用分层画布的方向模型。
 *
 * 本文件包含:
 * - [`GraphDirection`] —ELK / 控制岛共用的分层方向（LR `RIGHT` / TB `DOWN`）;
 * - [`GraphLayoutDirection`] —`GraphStage` 必填的方向策略判别联合（可切换对象 / `"fixed"`）;
 * - [`graphHandlePositions`] —方向对应的 React Flow target/source Handle 方位;
 * - [`toggleGraphDirection`] —RIGHT ⇄ DOWN 纯切换。
 */

import { Position } from "@xyflow/react";

export type GraphDirection = "RIGHT" | "DOWN";

/**
 * `GraphStage` 的方向策略（必填判别联合，不声明即 TS 编译错误）：
 * - `{ direction, onToggle }`：ELK 分层图，控制岛显示方向按钮，`GraphDirectionContext` 跟随 `direction`；
 * - `"fixed"`：固定坐标/力导图，不显示方向按钮，`GraphDirectionContext` 恒为默认 `"RIGHT"`；
 *   若 fixed 图仍挂 `<DirectedHandles />`，target 默认在左、source 默认在右。
 */
export type GraphLayoutDirection =
  | { direction: GraphDirection; onToggle(): void }
  | "fixed";

/** 解析方向策略为当前有效方向：`"fixed"` 的确定性默认是 `"RIGHT"`。 */
export function resolveGraphDirection(layoutDirection: GraphLayoutDirection): GraphDirection {
  return layoutDirection === "fixed" ? "RIGHT" : layoutDirection.direction;
}

export interface GraphHandlePositions {
  target: Position;
  source: Position;
}

export function graphHandlePositions(direction: GraphDirection): GraphHandlePositions {
  return direction === "DOWN"
    ? { target: Position.Top, source: Position.Bottom }
    : { target: Position.Left, source: Position.Right };
}

export function toggleGraphDirection(direction: GraphDirection): GraphDirection {
  return direction === "RIGHT" ? "DOWN" : "RIGHT";
}
