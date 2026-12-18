/**
 * 业务流程的泳道标签与副作用风险语义（布局与共享展示口径的唯一来源）。
 *
 * 为什么单独成叶子模块：`layout/flowSwimlaneLayout` 需要 `isIrreversibleEffect`
 * 计算卡片风险行高，`shared/flowShared` 需要它筛选不可逆副作用、`views/flow/FlowSwimlane`
 * 需要泳道标签。规则只写一份，双方都向下依赖本模块，layout 与 shared 之间不再互相引用。
 */

import type { FlowEffect, FlowLane } from "../api/types";

/** 四条固定水平泳道的中文标签（与 `layout/flowSwimlaneLayout.SWIMLANES` 顺序一一对应）。 */
export const SWIMLANE_LABELS: Record<FlowLane, string> = {
  client: "Client / 前端",
  middleware: "Middleware / 管道",
  domain: "Domain / Handler",
  data_cache: "Data & Cache / 外部",
};

/**
 * 「回滚路径上仍已提交」的一致性风险口径。
 *
 * `flowShared.irreversibleEffects` 与布局的卡片高度预算共用这一份规则，
 * 避免同一判定出现第二份实现。
 */
export function isIrreversibleEffect(
  effect: Pick<FlowEffect, "kind" | "status" | "modality" | "tx_escaped" | "transactional_outbox" | "consistency_risk">,
): boolean {
  return effect.consistency_risk !== null
    || (effect.tx_escaped && effect.kind === "db_write")
    || (
      effect.status === "committed"
      && effect.modality === "must"
      && effect.kind === "event_emit"
      && effect.transactional_outbox === false
    );
}
