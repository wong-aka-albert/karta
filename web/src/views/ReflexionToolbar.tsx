/**
 * 兼容旧导入的反射摘要条：模式切换/参数/重置筛选都在 LeftSidebar，
 * 这里只组合共享 `ViewHeader`，不保留独立工具栏外壳。
 */

import type { ClusterView, ReflexionResponse } from "../api/types";
import type { ViewRecipe } from "../state/recipe";
import { MetricsPopover, ViewHeader } from "../components/ViewShell";
import { clusterSummaryLine } from "../shared/reflexionShared";

export interface ReflexionToolbarProps {
  recipe: ViewRecipe;
  cluster: ClusterView | null;
  reflexion: ReflexionResponse | null;
  draftBusy: boolean;
  onRecipe(recipe: ViewRecipe): void;
  onDraft(): void;
  onResetFilters(): void;
  onResetLayout(): void;
  canResetLayout: boolean;
  /** 画布上真实渲染的节点/边数（不是 core 投影总数）。 */
  active: { nodes: number; edges: number };
}

export function ReflexionToolbar({
  recipe,
  cluster,
  reflexion,
  draftBusy,
  onDraft,
  active,
}: ReflexionToolbarProps) {
  const mode = recipe.reflexionMode;
  const projection = reflexion?.view ?? null;
  const summaryPill = mode === "cluster" && cluster ? (
    <MetricsPopover
      title="业务域聚类摘要"
      summary={`${cluster.summary.cluster_count} 域 · ${cluster.summary.file_count} 文件`}
      metrics={[
        { label: "核心口径", value: clusterSummaryLine(cluster.summary) },
        { label: "孤立文件", value: cluster.summary.isolated_count },
        { label: "未展示域", value: cluster.summary.omitted_cluster_count },
        { label: "活跃节点 / 边", value: `${active.nodes} / ${active.edges}` },
      ]}
    />
  ) : mode === "reflect" && projection ? (
    <MetricsPopover
      title="逻辑反射摘要"
      summary={`✓ ${projection.summary.convergent_count} · ⚠ ${projection.summary.divergent_count} · ○ ${projection.summary.absent_count}`}
      metrics={[
        { label: "模块 / 文件", value: `${projection.summary.module_count} / ${projection.summary.file_count}` },
        { label: "未归档文件", value: projection.summary.unmapped_files },
        { label: "活跃节点 / 边", value: `${active.nodes} / ${active.edges}` },
      ]}
    />
  ) : undefined;
  return (
    <ViewHeader
      {...(summaryPill ? { summaryPill } : {})}
      primaryAction={(
        <button
          type="button"
          className="view-action"
          disabled={mode !== "cluster" || draftBusy}
          onClick={onDraft}
        >{draftBusy ? "生成中…" : "生成 arch 草案"}</button>
      )}
      {...(projection?.truncated ? {
        banner: (
          <div className="view-banner warning" role="status">
            显示 {projection.edges.length} 条边（已截断）
          </div>
        ),
      } : {})}
    />
  );
}
