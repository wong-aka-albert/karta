/**
 * 兼容旧导入的业务流摘要条：形态切换/串联前端/纯工具开关全部在 LeftSidebar，
 * 这里只组合共享 `ViewHeader` / `ViewContextPath`，不保留独立工具栏外壳。
 */

import type { EntryCandidate, FlowAnalysisMode } from "../api/types";
import type { ViewRecipe } from "../state/recipe";
import { FLOW_RENDER_MODE_LABELS } from "../state/recipe";
import { shortPath, truncateReasonLabel } from "../shared/ui";
import {
  MetricsPopover,
  ViewContextPath,
  ViewHeader,
} from "../components/ViewShell";
import { analysisModeLabel, entryKindLabel } from "../shared/flowShared";
import { FlowToPathAction } from "./viewActions";

export const FLOW_MODE_LABELS = FLOW_RENDER_MODE_LABELS;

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
    <ViewHeader
      contextPath={(
        <ViewContextPath
          items={[
            {
              label: "← 入口候选",
              title: "返回入口候选列表",
              onClick: () => onRecipe({ ...recipe, view: "flow", focus: null }),
            },
            { label: entry.label, current: true, title: entry.id },
          ]}
        />
      )}
      summaryPill={(
        <MetricsPopover
          title="业务流程摘要"
          summary={`${nodeCount} 节点 · ${edgeCount} 边 · ${outcomeCount} 终态`}
          metrics={[
            { label: "分析口径", value: analysisModeLabel(analysisMode) },
            { label: "入口种类", value: entryKindLabel(entry.entry_kind) },
            { label: "入口位置", value: `${shortPath(entry.file, 42)}:${entry.line}` },
            { label: "当前形态", value: FLOW_MODE_LABELS[recipe.flowMode] },
          ]}
        />
      )}
      primaryAction={<FlowToPathAction recipe={recipe} onRecipe={onRecipe} />}
      {...(truncated ? {
        banner: (
          <div className="view-banner warning" role="status">
            已按{truncateReasonLabel(truncateReason)}截断
          </div>
        ),
      } : {})}
    />
  );
}
