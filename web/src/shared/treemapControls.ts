/**
 * Treemap 投影口径的纯数据与映射：左栏控件与画布共用同一份，避免选项/回落规则漂移。
 *
 * 本文件包含:
 * - [`TREEMAP_METRIC_LABELS`] / [`TREEMAP_TINT_LABELS`] / [`TREEMAP_MODE_LABELS`]；
 * - [`treemapAreaOptions`] / [`treemapTintOptions`] —按物理/逻辑视角给出合法选项；
 * - [`effectiveTreemapArea`] / [`effectiveTreemapTint`] —把配方里的显式值/`auto` 解析为当前视角实际口径。
 */

import type { TreemapMode } from "../api/types";
import type { TreemapMetricKey, TreemapTintKey } from "../state/recipe";

export const TREEMAP_METRIC_LABELS: Record<TreemapMetricKey, string> = {
  loc: "LOC",
  symbol_count: "符号数",
  cross_coupling: "跨组耦合",
  unresolved_count: "未解析",
  isolated_symbol_count: "孤立符号",
  revision_count: "修订数",
};

export const TREEMAP_TINT_LABELS: Record<Exclude<TreemapTintKey, "auto">, string> = {
  domain: "逻辑域",
  confidence: "置信度",
  entropy: "归属熵",
  churn: "Git 热点",
  leak: "封装泄露",
  metric: "依赖度量",
};

export const TREEMAP_MODE_LABELS: Record<TreemapMode, string> = {
  physical: "视角 A · 物理目录分布",
  logical: "视角 B · 逻辑域热点",
};

export const TREEMAP_MODE_OPTIONS: ReadonlyArray<{ value: TreemapMode; label: string }> = [
  { value: "physical", label: "视角 A · 物理目录" },
  { value: "logical", label: "视角 B · 逻辑域" },
];

export function treemapAreaOptions(mode: TreemapMode): TreemapMetricKey[] {
  return mode === "physical"
    ? ["loc", "symbol_count", "cross_coupling", "unresolved_count", "isolated_symbol_count"]
    : ["loc", "revision_count"];
}

export function treemapTintOptions(mode: TreemapMode): Array<Exclude<TreemapTintKey, "auto">> {
  return mode === "physical"
    ? ["domain", "metric"]
    : ["confidence", "entropy", "churn", "leak"];
}

/** 物理视角只接受目录面积可解释的度量；逻辑视角只接受 LOC / 修订数。 */
export function effectiveTreemapArea(mode: TreemapMode, area: TreemapMetricKey): TreemapMetricKey {
  const allowed = treemapAreaOptions(mode);
  return allowed.includes(area) ? area : "loc";
}

/** 显式色调不属于当前视角时回落到该视角默认口径，而不是留下一个无效下拉值。 */
export function effectiveTreemapTint(
  mode: TreemapMode,
  tint: TreemapTintKey,
): Exclude<TreemapTintKey, "auto"> {
  if (tint !== "auto" && treemapTintOptions(mode).includes(tint)) return tint;
  return mode === "physical" ? "domain" : "confidence";
}
