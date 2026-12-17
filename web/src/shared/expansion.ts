import type { ArchNode } from "../api/types";

/** 推荐软护栏：单屏 ELK 画布活跃节点数舒适上限。 */
export const SOFT_NODE_BUDGET = 250;
/** 硬护栏：一次性喂入过多节点会拖垮布局 Worker 甚至标签页。 */
export const HARD_NODE_BUDGET = 1_200;

export type ExpansionStatus = "allow" | "warn" | "block";

export interface ExpansionAssessment {
  status: ExpansionStatus;
  projected: number;
}

/** 估算点击展开一层后，画布活跃节点总数。 */
export function projectedExpandedCount(current: number, node: ArchNode): number {
  return current + node.direct_child_count;
}

/** 展开前预算评估：allow 直接展开；warn 给柔性提示但允许强制展开；block 建议聚焦目录或转 DSM。 */
export function assessExpansion(current: number, node: ArchNode): ExpansionAssessment {
  const projected = Math.max(current, projectedExpandedCount(current, node));
  if (projected < SOFT_NODE_BUDGET) return { status: "allow", projected };
  if (projected < HARD_NODE_BUDGET) return { status: "warn", projected };
  return { status: "block", projected };
}

/** 收起某个容器时，同步从 expanded 列表中剔除它以及所有后代子目录，防止孤立路径残留在 URL 里。 */
export function collapseWithDescendants(expanded: readonly string[], targetPath: string): string[] {
  const prefix = `${targetPath}/`;
  return expanded.filter((path) => path !== targetPath && !path.startsWith(prefix));
}