/**
 * 首屏「单根自动展开」判据（纯函数）。
 *
 * 背景：整个仓库往往只有一个顶层分组（如 `src`），首屏折叠成一块时画布几乎空白，
 * 用户必须先手动点 `+` 才看得到结构。这里只挑**唯一主导**分组自动展开：
 * - 用户已经手动展开/收起过（`currentExpanded` 非空或曾写过 `expanded=`）就永不触发；
 * - 占比不足 80% 说明仓库本来就有多个对等分组，展开任一个都是偏见；
 * - 估算节点数超过护栏时宁可不展开，也不把布局预算打爆。
 */

import type { ArchitectureView } from "../../api/types";

/** 主导分组的文件数占比下限。 */
export const AUTO_EXPAND_SHARE = 0.8;

/** 估算节点数护栏：超过它就不再自动展开，避免首屏布局卡顿。 */
export const AUTO_EXPAND_GUARD = 250;

export function pickAutoExpandGroup(
  data: ArchitectureView,
  currentExpanded: readonly string[],
  guardLimit = AUTO_EXPAND_GUARD,
): string | null {
  if (currentExpanded.length > 0) return null;

  const totalFiles = data.nodes
    .filter((node) => node.kind === "group")
    .reduce((sum, node) => sum + node.file_count, 0)
    + data.isolated_groups.reduce((sum, node) => sum + node.file_count, 0);
  if (totalFiles <= 0) return null;

  let dominant: ArchitectureView["nodes"][number] | null = null;
  for (const node of data.nodes) {
    if (node.kind !== "group" || node.expanded) continue;
    if (node.file_count / totalFiles < AUTO_EXPAND_SHARE) continue;
    // 多个分组都过线时取文件数最大的那个（同级竞争说明这个仓库没有唯一根）。
    if (!dominant || node.file_count > dominant.file_count) dominant = node;
  }
  if (!dominant) return null;

  const estimated = data.nodes.length + dominant.direct_child_count;
  if (estimated > guardLimit) return null;
  return dominant.path;
}