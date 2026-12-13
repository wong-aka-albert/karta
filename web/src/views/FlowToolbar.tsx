/**
 * 业务流程工作台的工具栏（单行，允许自身换行/滚动，不占全局布局行）。
 *
 * 本文件包含:
 * - [`FlowToolbar`] —入口回溯、入口种类徽章、四种形态一键切换、`串联前端触发端` /
 *   `显示纯工具节点` 开关、预算截断提示，以及「在路径追踪中查下游 →」上下文动作；
 * - [`FLOW_MODE_LABELS`] —四形态的中文口径（URL 里仍是稳定的英文枚举）。
 *
 * 约束:
 * - 形态切换只改 `recipe.flowMode`（URL 的 `flow_mode`），不触发任何额外查询；
 * - 两个开关分别是 `include_callers`（后端参与构图）与 `show_pure`（前端过滤折叠节点）,
 *   都进 URL，刷新/分享后行为一致；
 * - 工具栏仍复用既有 `business-toolbar` 单行容器，不新增全局布局行。
 */

import type { EntryCandidate, FlowAnalysisMode } from "../api/types";
import type { FlowRenderMode, ViewRecipe } from "../state/recipe";
import { FLOW_RENDER_MODES } from "../state/recipe";
import { shortPath, truncateReasonLabel } from "../components/ui";
import { analysisModeLabel, entryKindLabel } from "./flowShared";
import { FlowToPathAction } from "./viewActions";

export const FLOW_MODE_LABELS: Record<FlowRenderMode, string> = {
  swimlane: "横泳道",
  sequence: "时序",
  decision_tree: "决策树",
  side_effects: "副作用切片",
};

interface Props {
  entry: EntryCandidate;
  analysisMode: FlowAnalysisMode;
  nodeCount: number;
  edgeCount: number;
  outcomeCount: number;
  truncated: boolean;
  truncateReason: string | null;
  recipe: ViewRecipe;
  onRecipe(recipe: ViewRecipe): void;
}

export function FlowToolbar({
  entry,
  analysisMode,
  nodeCount,
  edgeCount,
  outcomeCount,
  truncated,
  truncateReason,
  recipe,
  onRecipe,
}: Props) {
  return (
    <div className={`business-toolbar flow-toolbar mode-${recipe.flowMode}`}>
      <button className="butterfly-back" onClick={() => onRecipe({ ...recipe, view: "flow", focus: null })}>← 入口候选</button>
      <div className="business-focus" title={entry.id}>
        <span>{entryKindLabel(entry.entry_kind)}</span>
        <strong>{entry.label}</strong>
        <small>{shortPath(entry.file, 42)}:{entry.line}</small>
      </div>
      <FlowToPathAction recipe={recipe} onRecipe={onRecipe} />
      <span className="flow-mode-badge" title="当前分析口径">{analysisModeLabel(analysisMode)}</span>
      <span className="tabular">{nodeCount} 节点 · {edgeCount} 边 · {outcomeCount} 终态</span>
      <div className="segmented-control" aria-label="业务流程形态">
        {FLOW_RENDER_MODES.map((mode) => (
          <button
            key={mode}
            className={recipe.flowMode === mode ? "active" : ""}
            aria-pressed={recipe.flowMode === mode}
            onClick={() => onRecipe({ ...recipe, flowMode: mode })}
          >{FLOW_MODE_LABELS[mode]}</button>
        ))}
      </div>
      <label className="toggle-row flow-toggle" title="把前端发起函数与请求/响应拦截器串到链路最前面（仅端点入口有效）">
        <input
          type="checkbox"
          checked={recipe.flowIncludeCallers}
          onChange={(event) => onRecipe({ ...recipe, flowIncludeCallers: event.target.checked })}
        />串联前端触发端
      </label>
      <label className="toggle-row flow-toggle" title="显示被折叠的纯工具/胶水函数节点">
        <input
          type="checkbox"
          checked={recipe.flowShowPure}
          onChange={(event) => onRecipe({ ...recipe, flowShowPure: event.target.checked })}
        />显示纯工具节点
      </label>
      {truncated && <span className="warning">已按{truncateReasonLabel(truncateReason)}截断</span>}
    </div>
  );
}
