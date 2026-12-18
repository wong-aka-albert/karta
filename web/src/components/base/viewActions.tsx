/**
 * 视图内部的跨视图上下文动作。
 *
 * 本文件包含:
 * - [`FlowToPathAction`] —执行流已选入口时，在画布头主动作槽显示「查下游路径 →」，
 *   设置 `path.from = focus`;
 * - [`ContractToFlowAction`] —接口契约选中服务端函数/方法 Handler 时，在契约画布头显示
 *   「展开执行流 →」，设置 `flow.focus = handler`。
 *
 * 约束:动作都渲染在 ViewShell 画布头右槽最多一个主动作的位置，不新增任何全局布局行;
 * recipe 变换全部来自 [`pathFromEntry`]/[`flowFromHandler`] 纯函数，条件不成立时返回 `null`。
 */

import type { ContractPartyNode, EventPartyNode } from "../../api/types";
import type { ViewRecipe } from "../../state/recipe";
import {
  flowFromEventConsumer,
  flowFromHandler,
  pathFromEntry,
} from "../../shared/viewShortcuts";

interface FlowToPathProps {
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}

export function FlowToPathAction({ recipe, onRecipe }: FlowToPathProps) {
  const next = pathFromEntry(recipe);
  if (!next) return null;
  return (
    <button
      type="button"
      className="view-action"
      title={`以 ${next.from} 为起点追踪下游`}
      onClick={() => onRecipe(next)}
    >查下游路径 →</button>
  );
}

interface ContractToFlowProps {
  recipe: ViewRecipe;
  handler: ContractPartyNode | null;
  onRecipe(recipe: ViewRecipe): void;
}

export function ContractToFlowAction({ recipe, handler, onRecipe }: ContractToFlowProps) {
  const next = flowFromHandler(recipe, handler);
  if (!next || !handler) return null;
  return (
    <button
      type="button"
      className="view-action"
      title={`以 ${handler.label} 为入口展开执行流`}
      onClick={() => onRecipe(next)}
    >展开执行流 →</button>
  );
}

interface EventToFlowProps {
  recipe: ViewRecipe;
  consumer: EventPartyNode | null;
  onRecipe(recipe: ViewRecipe): void;
}

/** 事件流选中消费方函数时,在画布头主动作槽显示「展开执行流 →」。 */
export function EventToFlowAction({ recipe, consumer, onRecipe }: EventToFlowProps) {
  const next = flowFromEventConsumer(recipe, consumer);
  if (!next || !consumer) return null;
  return (
    <button
      type="button"
      className="view-action"
      title={`以 ${consumer.label} 为入口展开执行流`}
      onClick={() => onRecipe(next)}
    >展开执行流 →</button>
  );
}