/**
 * 视图内部的跨视图上下文动作。
 *
 * 本文件包含:
 * - [`FlowToPathAction`] —执行流已选入口时，在画布头主动作槽显示「查下游路径 →」，
 *   设置 `path.from = focus`。
 *
 * 约束:动作都渲染在 ViewShell 画布头右槽最多一个主动作的位置，不新增任何全局布局行;
 * recipe 变换全部来自 [`pathFromEntry`] 纯函数，条件不成立时返回 `null`。
 */

import type { ViewRecipe } from "../../state/recipe";
import { pathFromEntry } from "../../shared/viewShortcuts";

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
