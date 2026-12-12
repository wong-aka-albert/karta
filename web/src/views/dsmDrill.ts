/**
 * DSM 的纯策略层：上限档位、行头下钻与跨视图定位。
 *
 * 视图组件只负责画布与事件，这些判断全放在这里，方便单测锁死口径。
 */

import type { DsmItem, DsmSequencing } from "../api/types";
import { normalizeDsmSequencing, normalizeRecipe, type ViewRecipe } from "../state/recipe";

/** 行列上限档位：`0` 是「全部（不截断）」，与核心 `DSM_MAX_LIMIT` 封顶配合。 */
export const DSM_LIMITS = [0, 50, 100, 200, 500, 1_000, 2_000, 5_000] as const;

export function dsmLimitLabel(limit: number): string {
  return limit === 0 ? "全部（不截断）" : String(limit);
}

/**
 * 行头能否下钻：只有聚合项（分组/目录）且真的还有文件才值得钻进内部矩阵。
 *
 * 排除 `(root)`（根文件直接成文件项，再钻没有意义）与当前作用域自身
 * （否则双击后矩阵不会变化，看起来像没反应）。
 */
/**
 * 「下一循环」按钮上的计数。
 *
 * 显示的是**当前正在看的那个环**，不是下一个：按一次就说 2/5、眼睛看到的是第 1 个，
 * 等于自报错位。还没跳过时只说总数，别假装已经定位到 #1。
 */
export function cycleLabel(focus: number | null, total: number): string {
  if (total <= 0) return "";
  if (focus === null) return `(共 ${total} 个)`;
  return `(${focus + 1}/${total})`;
}

export function canDrillItem(item: DsmItem | undefined, currentScope: string | null): boolean {
  return Boolean(
    item
    && item.kind !== "file"
    && item.file_count > 0
    && item.path !== "(root)"
    && item.path !== currentScope,
  );
}

/** 下钻到某一项的配方：分组先看目录聚合，目录直接摊成文件级。 */
export function drillRecipe(recipe: ViewRecipe, item: DsmItem): ViewRecipe {
  return {
    ...recipe,
    view: "dsm",
    dsmScope: item.path,
    dsmGranularity: item.kind === "group" ? "directory" : "file",
    dsmLimit: 0,
  };
}

/** 工具栏「上限」下拉的取值变换：`"0"` 必须原样成为「全部不截断」。 */
export function withDsmLimit(recipe: ViewRecipe, raw: string): ViewRecipe {
  return normalizeRecipe({ ...recipe, dsmLimit: Number(raw) });
}

/** 工具栏「粒度」下拉：非法值回落到分组。 */
export function withDsmGranularity(recipe: ViewRecipe, raw: string): ViewRecipe {
  const granularity =
    raw === "package" || raw === "directory" || raw === "file" ? raw : "group";
  return normalizeRecipe({ ...recipe, dsmGranularity: granularity });
}

/** 工具栏「排序」下拉：Lattix 分区 / AEAP / ALAP。 */
export function withDsmSequencing(recipe: ViewRecipe, raw: DsmSequencing): ViewRecipe {
  return normalizeRecipe({ ...recipe, dsmSequencing: normalizeDsmSequencing(raw) });
}

/** Direct / Indirect 传递闭包开关。 */
export function withDsmIndirect(recipe: ViewRecipe, indirect: boolean): ViewRecipe {
  return normalizeRecipe({ ...recipe, dsmIndirect: indirect });
}

/** 面包屑跳转到某一级作用域（`null` 即「全部」）。 */
export function withDsmScope(recipe: ViewRecipe, path: string | null): ViewRecipe {
  return normalizeRecipe({ ...recipe, dsmScope: path });
}

/** 作用域面包屑：`全部 / src / api`。 */
export function scopeTrail(scope: string | null): Array<{ label: string; path: string | null }> {
  const trail: Array<{ label: string; path: string | null }> = [{ label: "全部", path: null }];
  if (!scope) return trail;
  const parts = scope.split("/").filter(Boolean);
  for (let index = 0; index < parts.length; index += 1) {
    trail.push({ label: parts[index]!, path: parts.slice(0, index + 1).join("/") });
  }
  return trail;
}

/** 大矩阵首屏自适应格边长：几千行时先给整体热力与对角循环块。 */
export function autoCellForCount(count: number): number {
  return count > 2_000 ? 3 : count > 800 ? 6 : 12;
}

/** 多路径的最深共同目录；没有共同前缀时返回 null（回到全仓）。 */
export function commonDirectory(paths: readonly string[]): string | null {
  const directories = paths.map((path) => {
    const cut = path.lastIndexOf("/");
    return cut > 0 ? path.slice(0, cut) : "";
  });
  if (directories.length === 0) return null;
  let prefix = directories[0]!.split("/").filter(Boolean);
  for (const directory of directories.slice(1)) {
    const parts = directory.split("/").filter(Boolean);
    let length = 0;
    while (length < prefix.length && length < parts.length && prefix[length] === parts[length]) {
      length += 1;
    }
    prefix = prefix.slice(0, length);
  }
  return prefix.length > 0 ? prefix.join("/") : null;
}