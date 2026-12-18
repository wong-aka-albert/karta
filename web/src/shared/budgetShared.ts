/**
 * 业务图视图共用的预算评估口径。
 *
 * 数据模型 / 契约两个业务图视图原先各用一道单档硬护栏直接拒绝布局；
 * 现在与架构画布（`SOFT_NODE_BUDGET` / `HARD_NODE_BUDGET`，见 ./expansion.ts）同款分两档：
 * 软护栏只拦下首次渲染并给「仍然渲染」的柔性确认，只有硬护栏才拒绝出图。
 *
 * 本文件包含:
 * - [`BudgetStatus`]/[`BudgetAssessment`] —三档结论（allow / warn / block）与评估结果;
 * - [`budgetStatusOf`] —单一维度的档位判定（软、硬两道边界）;
 * - [`budgetGate`] —视图渲染闸门：block 拒绝、warn 未确认给确认条、其余进入布局;
 * - [`warnMessage`] —warn 档文案：多个超软护栏维度合并成一句，收窄建议只出现一次。
 *
 * 边是例外：core 侧已在 `MAX_DATA_EDGES` / `MAX_CONTRACT_EDGES`（均 4,000）封顶，
 * 视图侧的 2,000 只做柔性提示，不设硬档——边的档位只会是 allow / warn。
 */


/** 评估结论：allow 直接渲染；warn 柔性确认后可强制渲染；block 拒绝布局。 */
export type BudgetStatus = "allow" | "warn" | "block";

export interface BudgetAssessment {
  status: BudgetStatus;
  /** warn/block 时的原因说明；allow 恒为 null。 */
  message: string | null;
}

/** 单一维度的档位判定：软护栏以上 warn，硬护栏以上 block（边界语义沿用旧硬护栏的 `>`）。 */
export function budgetStatusOf(count: number, soft: number, hard: number): BudgetStatus {
  if (count > hard) return "block";
  if (count > soft) return "warn";
  return "allow";
}

/** 视图渲染闸门：block 直接拒绝；warn 且本份数据尚未确认时先给确认条；其余进入布局。 */
export function budgetGate(
  assessment: BudgetAssessment | null,
  forced: boolean,
): "block" | "confirm" | "render" {
  if (assessment?.status === "block") return "block";
  if (assessment?.status === "warn" && !forced) return "confirm";
  return "render";
}

/** warn 档文案：把各维度详情用「；」连起来，收窄建议只出现一次。 */
export function warnMessage(details: readonly string[], hint: string): string {
  return `节点较多：${details.join("；")}；${hint}`;
}

