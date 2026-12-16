/**
 * 兼容旧导入的事件摘要条：只组合共享 `ViewHeader`，不保留独立工具栏外壳。
 * 主视图已直接渲染 `ViewShell`。
 */

import type { EventPartyNode, EventsView } from "../api/types";
import type { ViewRecipe } from "../state/recipe";
import { EventToFlowAction } from "./viewActions";
import { MetricsPopover, ViewHeader } from "../components/ViewShell";

export interface EventsToolbarProps {
  recipe: ViewRecipe;
  data: EventsView;
  /** 当前选中的消费方;非空且是函数/方法时显示「展开执行流 →」。 */
  consumer: EventPartyNode | null;
  onRecipe(recipe: ViewRecipe): void;
  onResetLayout(): void;
  canResetLayout: boolean;
}

export function EventsToolbar({ recipe, data, consumer, onRecipe }: EventsToolbarProps) {
  return (
    <ViewHeader
      summaryPill={(
        <MetricsPopover
          title="事件流健康摘要"
          summary={`✓ ${data.summary.connected_count} · ⚠ ${data.summary.unconsumed_count} · ○ ${data.summary.orphan_consumer_count} 通道`}
          metrics={[
            { label: "通道总数", value: data.summary.total_channels },
            { label: "✓ 已连通", value: data.summary.connected_count, tone: "good" },
            { label: "⚠ 无人消费", value: data.summary.unconsumed_count, tone: "warn" },
            { label: "○ 孤立消费", value: data.summary.orphan_consumer_count, tone: "warn" },
          ]}
        />
      )}
      primaryAction={<EventToFlowAction recipe={recipe} consumer={consumer} onRecipe={onRecipe} />}
      {...(data.truncated ? {
        banner: (
          <div className="view-banner warning" role="status">
            显示 {data.channels.length}/{data.total_count} 通道
          </div>
        ),
      } : {})}
    />
  );
}
