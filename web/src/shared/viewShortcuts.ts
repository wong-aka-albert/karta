/**
 * 跨视图上下文快捷动作的纯 recipe 变换。
 *
 * 本文件包含:
 * - [`pathFromEntry`] —执行流已选入口 → 路径追踪，并携带 `from = entry`;
 * - [`flowFromHandler`] —接口契约选中的真实服务端 Handler → 执行流，并携带 `focus = handler id`;
 * - [`dataModelFromTable`] —接口契约的表资源 → 数据模型 ERD，并聚焦 `dataFocusTable`;
 * - [`eventsFromChannel`] —接口契约的事件资源 → 异步事件，并聚焦 `eventChannel`;
 * - [`isFlowEntryHandler`] 的再导出，供各视图工具栏判断上下文动作是否可用。
 *
 * 这里只做语义 recipe 变换，不读数据、不写 URL；导航历史仍由 `NavHistory` 负责。
 * 动作入口渲染在各自视图已有工具栏里（见 `components/base/viewActions.tsx`），不占全局布局行。
 */

import type { ContractPartyNode, EventPartyNode } from "../api/types";
import type { ViewRecipe } from "../state/recipe";
import { isFlowEntryHandler } from "./contractsShared";

/**
 * 执行流 → 路径追踪。
 *
 * 只设置起点，保留用户已有的终点（若有）；未选入口时返回 `null`，
 * 视图工具栏不显示该快捷动作，旧 Flow 默认交互不变。
 */
export function pathFromEntry(recipe: ViewRecipe, entry = recipe.focus): ViewRecipe | null {
  const from = entry?.trim();
  if (!from) return null;
  return { ...recipe, view: "butterfly", exploreMode: "path", from };
}

export type PathEndpointKey = "from" | "to";

/**
 * GUI 符号选择器只提交真实搜索结果的节点 ID；清空时写 null。
 * 单端变化也立即进入配方，画布只在两端齐全时查询，避免本地草稿与结果脱节。
 */
export function pathWithEndpoint(
  recipe: ViewRecipe,
  endpoint: PathEndpointKey,
  id: string | null,
): ViewRecipe {
  const value = id?.trim() || null;
  return {
    ...recipe,
    view: "butterfly",
    exploreMode: "path",
    ...(endpoint === "from" ? { from: value } : { to: value }),
  };
}

/** 对调是原子配方变换：允许只选了一个端点时交换，且不会留下另一份本地草稿。 */
export function pathWithSwappedEndpoints(recipe: ViewRecipe): ViewRecipe {
  return {
    ...recipe,
    view: "butterfly",
    exploreMode: "path",
    from: recipe.to,
    to: recipe.from,
  };
}

/**
 * 接口契约 → 执行流。
 *
 * 仅接受服务端函数/方法 Handler；客户端参与方、文件级 Handler 与空选择都返回 `null`。
 */
export function flowFromHandler(
  recipe: ViewRecipe,
  handler: ContractPartyNode | null,
): ViewRecipe | null {
  if (!handler || !isFlowEntryHandler(handler)) return null;
  return {
    ...recipe,
    view: "flow",
    flowLevel: "entry",
    flowGroup: null,
    flowTopic: null,
    focus: handler.id,
  };
}

/**
 * 事件流 → 执行流。
 *
 * 只接受**消费方**函数/方法:发布方展开执行流没有意义(消息出口在上游),
 * 通道本身也不是可执行入口。
 */
export function flowFromEventConsumer(
  recipe: ViewRecipe,
  party: EventPartyNode | null,
): ViewRecipe | null {
  if (!party || party.side !== "consumer") return null;
  if (party.kind !== "function" && party.kind !== "method") return null;
  return {
    ...recipe,
    view: "flow",
    flowLevel: "entry",
    flowGroup: null,
    flowTopic: null,
    focus: party.id,
  };
}

/**
 * 接口契约表资源 → 数据模型局部 ERD。
 * 表标识原样透传（支持 `table:orders` 或裸表名），只改写目标视图与焦点。
 */
export function dataModelFromTable(
  recipe: ViewRecipe,
  table: string | null | undefined,
): ViewRecipe | null {
  const dataFocusTable = table?.trim();
  if (!dataFocusTable) return null;
  return { ...recipe, view: "data_model", dataDisplay: "table", dataFocusTable };
}

/** 接口契约事件资源 → 统一 Flow 的异步事件拓扑，并聚焦对应通道。 */
export function eventsFromChannel(
  recipe: ViewRecipe,
  channel: string | null | undefined,
): ViewRecipe | null {
  const flowTopic = channel?.trim();
  if (!flowTopic) return null;
  return {
    ...recipe,
    view: "flow",
    flowLevel: "events",
    flowGroup: null,
    flowTopic,
    focus: null,
  };
}

export { isFlowEntryHandler };
