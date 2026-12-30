import type {
  ArchParams,
  ButterflyParams,
  ContractParams,
  DataModelParams,
  DsmParams,
  EventsParams,
  FlowParams,
  Relation,
} from "../api/types";
import { ALL_RELATIONS, type ViewRecipe } from "./recipe";

/** 契约图只消费两条跨端边;显式传入可避免共享过滤口径漂移。 */
export const CONTRACT_RELATIONS: Relation[] = ["calls_endpoint", "handled_by"];

/** 数据模型图只消费表关系的三条边;同理显式传入。 */
export const DATA_MODEL_RELATIONS: Relation[] = ["reads_table", "writes_table", "foreign_key"];

/** 事件流只消费两条事件边;`publishes_event` 与 `subscribes_event` 必须成对。 */
export const EVENT_RELATIONS: Relation[] = ["publishes_event", "subscribes_event"];

export function archParams(recipe: ViewRecipe): ArchParams {
  return {
    ...recipe.filters,
    relations: [...recipe.filters.relations],
    expanded: [...recipe.expanded],
    reduce: recipe.reduce,
    expand_cross: recipe.expandCross,
    scope: recipe.archScope,
    // §1.6：分层架构只看物理工程结构，不接受逻辑业务域包含树。
    tree_mode: "physical",
    inline_samples: recipe.archInlineSamples,
  };
}

/**
 * DSM 参数。
 *
 * `limit: 0` 是「全部（不截断）」的合法取值：`queryString` 只跳过
 * `undefined/null/""`，数字 `0` 会如实写成 `limit=0`，不会被静默丢弃。
 */
export function dsmParams(recipe: ViewRecipe): DsmParams {
  return {
    ...recipe.filters,
    relations: [...recipe.filters.relations],
    granularity: recipe.dsmGranularity,
    scope: recipe.dsmScope,
    limit: recipe.dsmLimit,
    sequencing: recipe.dsmSequencing,
    indirect: recipe.dsmIndirect,
  };
}

export function butterflyParams(recipe: ViewRecipe): ButterflyParams {
  const isDefaultRelationSet = recipe.filters.relations.length === ALL_RELATIONS.length
    && ALL_RELATIONS.every((relation) => recipe.filters.relations.includes(relation));
  return {
    ...recipe.filters,
    // 邻域默认使用当前完整关系集合；仅看 calls 会与按全关系度排出的枢纽候选脱节，
    // 导致点击 Graph / NodeId 等枢纽后邻域为空。类型镜头仍收窄为类型/字段关系。
    relations: recipe.typeOnly
      ? ["implements", "inherits", "references", "has_field"]
      : isDefaultRelationSet
        ? [...ALL_RELATIONS]
        : [...recipe.filters.relations],
    target: recipe.focus,
    hops_in: recipe.hopsIn,
    hops_out: recipe.hopsOut,
    limit: 50,
    type_only: recipe.typeOnly,
  };
}

/**
 * 业务流程参数。
 *
 * 统一口径：`entry` 可为 HTTP/RPC/MCP 端点、事件通道、Handler 或普通函数；
 * `include_callers` 把前端发起函数（含拦截器）串到链路最前面，
 * `show_pure` 决定是否保留被折叠的纯工具节点。
 */
export function flowParams(recipe: ViewRecipe, expandedFns: readonly string[] = []): FlowParams {
  return {
    hide_tests: recipe.flowHideTests,
    extracted_only: recipe.filters.extracted_only,
    relations: ["calls"],
    entry: recipe.flowLevel === "entry" ? recipe.focus : null,
    max_depth: recipe.flowDepth,
    max_nodes: recipe.flowNodes,
    include_callers: recipe.flowIncludeCallers,
    show_pure: recipe.flowShowPure,
    ...(expandedFns.length > 0 ? { expanded: [...expandedFns].sort() } : {}),
  };
}

/** 异步事件流参数:协议家族/健康态空数组表示「全部」,与 core `EventsOptions` 相同。 */
export function eventsParams(recipe: ViewRecipe): EventsParams {
  return {
    hide_tests: recipe.eventsHideTests,
    extracted_only: recipe.filters.extracted_only,
    relations: [...EVENT_RELATIONS],
    brokers: [...recipe.eventsBrokers] as EventsParams["brokers"],
    health: [...recipe.eventsHealth] as EventsParams["health"],
    scope: recipe.eventsScope,
    topic_prefix: recipe.eventsTopicPrefix,
    limit: recipe.eventsLimit,
  };
}

/**
 * 契约诊断参数:扁平过滤器与 Bridge 查询串一致;
 * `protocols` 空数组表示「全部」,与 core `ContractOptions` 相同。
 * 旧健康/作用域/路径前缀筛选与 L2 分组聚焦均不下发后端,保证目录请求始终完整。
 */
export function contractParams(recipe: ViewRecipe): ContractParams {
  return {
    hide_tests: recipe.contractHideTests,
    extracted_only: recipe.filters.extracted_only,
    relations: [...CONTRACT_RELATIONS],
    protocols: [...recipe.contractProtocols],
    health: [],
    scope: null,
    path_prefix: null,
    group_by: recipe.contractGroupBy,
    signal: recipe.contractSignal,
    group: null,
    limit: recipe.contractLimit,
  };
}

/**
 * 数据模型参数:扁平过滤器与 Bridge 查询串一致。
 *
 * `hide_tests` 用数据模型自己的开关（core `DataModelOptions` 默认 true），
 * `relations` 固定为表关系的三条边，不会被别的视图改过的共享过滤口径带偏。
 */
export function dataModelParams(recipe: ViewRecipe): DataModelParams {
  return {
    hide_tests: recipe.dataHideTests,
    extracted_only: recipe.filters.extracted_only,
    relations: [...DATA_MODEL_RELATIONS],
    // v2 主批次固定请求完整表目录：焦点只用于前端 L3 切片，不把上游收敛成单表。
    mode: "ownership",
    focus_table: null,
    scope: recipe.dataScope,
    shared_writes_only: recipe.dataSharedWritesOnly,
    erd_hops: 1,
    limit: recipe.dataLimit,
  };
}
