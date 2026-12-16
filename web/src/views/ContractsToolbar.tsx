/**
 * 兼容旧导入的契约摘要条：只组合共享 `ViewHeader`，不保留独立工具栏外壳。
 * 主视图已直接渲染 `ViewShell`。
 */

import type {
  ContractPartyNode,
  ContractsView as ContractsViewModel,
} from "../api/types";
import type { ViewRecipe } from "../state/recipe";
import { flowFromHandler } from "../state/viewShortcuts";
import { MetricsPopover, ViewHeader } from "../components/ViewShell";
import { ContractToFlowAction } from "./viewActions";

export interface ContractsToolbarProps {
  recipe: ViewRecipe;
  data: ContractsViewModel;
  /** 当前选中的服务端 Handler；非空且为函数/方法时显示「展开执行流 →」。 */
  handler: ContractPartyNode | null;
  onRecipe(recipe: ViewRecipe): void;
  onResetLayout(): void;
  canResetLayout: boolean;
}

export function ContractsToolbar({ recipe, data, handler, onRecipe }: ContractsToolbarProps) {
  const canExpandFlow = flowFromHandler(recipe, handler) !== null;
  return (
    <ViewHeader
      summaryPill={(
        <MetricsPopover
          title="接口契约健康摘要"
          summary={`✓ ${data.summary.connected_count} · ⚠ ${data.summary.dangling_client_count} · ○ ${data.summary.orphan_server_count}`}
          metrics={[
            { label: "端点总数", value: data.summary.total_endpoints },
            { label: "✓ 已连通", value: data.summary.connected_count, tone: "good" },
            { label: "⚠ 悬空客户端", value: data.summary.dangling_client_count, tone: "warn" },
            { label: "○ 孤立服务端", value: data.summary.orphan_server_count, tone: "warn" },
          ]}
        />
      )}
      {...(canExpandFlow ? {
        primaryAction: <ContractToFlowAction recipe={recipe} handler={handler} onRecipe={onRecipe} />,
      } : {})}
      {...(data.truncated ? {
        banner: (
          <div className="view-banner warning" role="status">
            显示 {data.endpoints.length}/{data.total_count} 端点
          </div>
        ),
      } : {})}
    />
  );
}
