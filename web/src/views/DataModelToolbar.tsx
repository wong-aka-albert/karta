/**
 * 兼容旧导入的数据模型摘要条：模式切换与筛选已迁移到 LeftSidebar，
 * 这里只组合共享 `ViewHeader`，不保留独立工具栏外壳。
 */

import type { DataModelView, DataTableNode } from "../api/types";
import type { ViewRecipe } from "../state/recipe";
import { MetricsPopover, ViewHeader } from "../components/ViewShell";

export { DATA_DEFAULTS } from "../shared/dataModelShared";

export interface DataModelToolbarProps {
  recipe: ViewRecipe;
  data: DataModelView;
  /** 当前选中的表（卡片点击后由视图上抛）；只有选中表才提供「影响面」。 */
  table: DataTableNode | null;
  onRecipe(recipe: ViewRecipe): void;
  onResetLayout(): void;
  canResetLayout: boolean;
  /** 选中表的一键影响面：设置真实 impact target。 */
  onImpact(tableId: string): void;
}

export function DataModelToolbar({ data, table, onImpact }: DataModelToolbarProps) {
  return (
    <ViewHeader
      summaryPill={(
        <MetricsPopover
          title="数据模型摘要"
          summary={`${data.tables.length}/${data.total_count} 表 · ${data.edges.length} 关系`}
          metrics={[
            { label: "表总数", value: data.summary.total_tables },
            { label: "⚠ 多域共写", value: data.summary.shared_write_count, tone: "warn" },
            { label: "隐式表", value: data.summary.implicit_count },
            { label: "外键关系", value: data.summary.foreign_key_count },
          ]}
        />
      )}
      primaryAction={table ? (
        <button
          type="button"
          className="view-action"
          title={`以 ${table.id} 为震源运行真实影响面查询`}
          onClick={() => onImpact(table.id)}
        >影响面</button>
      ) : undefined}
    />
  );
}
