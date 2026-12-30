import type {
  ContractDisplay,
  ContractGroupBy,
  ContractProtocol,
  ContractSignalFilter,
  DataDisplay,
  DsmGranularity,
  DsmSequencing,
  Relation,
  TreemapMode,
  ViewFilters,
  ViewKind,
} from "../api/types";

/** 统一业务流程视图的层级：入口全景 / API 分组 / 异步事件拓扑 / 单入口全貌。 */
export type FlowLevel = "overview" | "group" | "events" | "entry";

/** 左栏互斥异常/风险芯片。 */
export type FlowSignal =
  | "dangling"
  | "overlap"
  | "read_write"
  | "unconsumed"
  | "orphan_consumer"
  | "consistency_risk";

export const FLOW_LEVELS: readonly FlowLevel[] = ["overview", "group", "events", "entry"];
export const FLOW_SIGNALS: readonly FlowSignal[] = [
  "dangling",
  "overlap",
  "read_write",
  "unconsumed",
  "orphan_consumer",
  "consistency_risk",
];

export function isFlowSignal(value: unknown): value is FlowSignal {
  return typeof value === "string" && (FLOW_SIGNALS as readonly string[]).includes(value);
}

/** Treemap 投影度量；与 `views/treemapLayout.ts` 的 `TreemapMetric` 保持同一组稳定取值。 */
export type TreemapMetricKey =
  | "loc"
  | "symbol_count"
  | "cross_coupling"
  | "unresolved_count"
  | "isolated_symbol_count"
  | "revision_count";

/** Treemap 色调；`auto` 随视角解析为物理域色或逻辑置信度。 */
export type TreemapTintKey =
  | "auto"
  | "domain"
  | "confidence"
  | "entropy"
  | "churn"
  | "leak"
  | "metric";

/** 物理→逻辑 Alluvial 的流带面积口径。 */
export type AlignmentWeightKey = "file_count" | "loc";

/** 符号关系视图的两种查询模式：单点双向邻域 / 两点最短路径。 */
export type ExploreMode = "neighborhood" | "path";

/** 语义视图配方：不保存任何屏幕坐标。 */
export interface ViewRecipe {
  view: ViewKind;
  focus: string | null;
  from: string | null;
  to: string | null;
  expanded: string[];
  /** 架构图目录作用域（null 表示全仓顶层分组）。 */
  archScope: string | null;
  /** 是否内联最多 10 条证据样本；大仓默认 false，靠 evidence_ids 按需下钻。 */
  archInlineSamples: boolean;
  /** DSM 聚合粒度。 */
  dsmGranularity: DsmGranularity;
  /** DSM 行列排序（Lattix 分区 / AEAP / ALAP）。 */
  dsmSequencing: DsmSequencing;
  /** 是否补充传递闭包可达格。 */
  dsmIndirect: boolean;
  /** DSM 目录作用域前缀（null 表示全仓）。 */
  dsmScope: string | null;
  /** DSM 行列上限；0 表示全部（受核心 DSM_MAX_LIMIT 保护）。 */
  dsmLimit: number;
  filters: ViewFilters;
  reduce: boolean;
  expandCross: boolean;
  typeOnly: boolean;
  audit: boolean;
  impact: boolean;
  /** 符号关系查询模式：单点邻域（默认）或两点路径。 */
  exploreMode: ExploreMode;
  hopsIn: number;
  hopsOut: number;
  pathDepth: number;
  /** 业务流程预算：ICFG 深度上限。 */
  flowDepth: number;
  /** 业务流程预算：ICFG 节点上限。 */
  flowNodes: number;
  flowHideTests: boolean;
  /** 入口为端点时，把前端发起函数（含拦截器）串到链路最前面。 */
  flowIncludeCallers: boolean;
  /** 是否保留被折叠的纯工具节点（默认折叠）。 */
  flowShowPure: boolean;
  /** 统一 Flow 当前层级；无模式切刀，由点击对象类型决定。 */
  flowLevel: FlowLevel;
  /** L2A 当前聚焦的接口分组 ID。 */
  flowGroup: string | null;
  /** L2B 当前聚焦的事件通道 ID（null 表示所有事件通道）。 */
  flowTopic: string | null;
  /** 对外接口目录聚合方式。 */
  flowGroupBy: ContractGroupBy;
  /** 左栏互斥异常/风险筛选。 */
  flowSignal: FlowSignal | null;
  /** 接口契约协议筛选；空数组表示全部。 */
  contractProtocols: ContractProtocol[];
  contractGroupBy: ContractGroupBy;
  contractSignal: ContractSignalFilter | null;
  /** 契约三层展示：L1 全景 overview / L2 分组 group（默认）/ L3 端点 endpoint。 */
  contractDisplay: ContractDisplay;
  contractSearch: string;
  contractEndpoint: string | null;
  /** 当前 L2 聚焦分组 ID（纯前端聚焦，不影响后端请求）；null 表示未聚焦分组。 */
  contractGroup: string | null;
  /** 诊断目录输出预算（10..=200），不控制单接口局部图。 */
  contractLimit: number;
  /** 契约视图独立隐藏测试开关；与 core `ContractOptions` 默认一致为 true。 */
  contractHideTests: boolean;
  /** 数据模型层级：L1 全景（overview）/ L3 单表解剖（table）；没有 ownership/erd 切刀。 */
  dataDisplay: DataDisplay;
  /** 当前焦点表（`table:orders` 或裸表名）；overview 时为 null。 */
  dataFocusTable: string | null;
  /** 表目录的纯前端模糊搜索（按表名/列名/读写函数过滤，不改变 core 请求）。 */
  dataSearch: string;
  /** 数据模型作用域前缀（匹配表定义位置或读/写方位置）。 */
  dataScope: string | null;
  /** 只保留被 2 个及以上顶层分组共写的表。 */
  dataSharedWritesOnly: boolean;
  /** 只显示无 DDL/ORM 定义的隐式表：纯前端目录/投影切片，UI 上与共写筛选互斥。 */
  dataImplicitOnly: boolean;
  /** 表节点预算（10..=200）。 */
  dataLimit: number;
  /** 数据模型独立隐藏测试开关；与 core `DataModelOptions` 默认一致为 true。 */
  dataHideTests: boolean;
  /** Treemap 视角：物理目录分布 / 逻辑域热点。 */
  treemapMode: TreemapMode;
  /** 事件通道目录的纯前端模糊搜索（不改变 core 请求）。 */
  eventsSearch: string;
  /** 当前聚焦的事件通道 ID（纯前端选中，不改变 core 请求）。 */
  eventChannel: string | null;
  /** 事件流协议家族筛选；空数组表示全部。 */
  eventsBrokers: Array<"kafka" | "amqp" | "nats" | "redis" | "bus">;
  /** 事件通道健康态筛选；空数组表示全部。 */
  eventsHealth: Array<"connected" | "unconsumed" | "orphan_consumer">;
  /** 事件流作用域（发布方/消费方/通道定义位置前缀）。 */
  eventsScope: string | null;
  /** 事件 topic 前缀。 */
  eventsTopicPrefix: string | null;
  /** 通道预算（10..=200）。 */
  eventsLimit: number;
  /** 事件流独立隐藏测试开关；与 core `EventsOptions` 默认一致为 true。 */
  eventsHideTests: boolean;
  /** 业务域边界：四态叠加、共享 Dock 与「只看违规」是构图投影，收进左栏并随配方持久化。 */
  domainShowRules: boolean;
  domainShowDock: boolean;
  /** 全景只保留违规越界的域间边（隐藏正常边、缺失虚线边与容器级缺失规则）。 */
  domainViolationsOnly: boolean;
  /** 物理→逻辑 Alluvial：面积口径、只看错放与当前流带选择。 */
  alignmentWeight: AlignmentWeightKey;
  alignmentOnlyMisplaced: boolean;
  alignmentSelected: string | null;
  /** Treemap 投影口径：面积、颜色与 `metric` 色调使用的度量。 */
  treemapArea: TreemapMetricKey;
  treemapTint: TreemapTintKey;
  treemapColorMetric: TreemapMetricKey;
  /** 路径追踪只沿 calls 边（关闭时包含 references/imports/implements/inherits）。 */
  pathCallsOnly: boolean;
}

/** 源码直连关系：导入/调用/引用等，来自 AST 抽取。 */
export const SOURCE_RELATIONS: Relation[] = [
  "calls",
  "references",
  "has_field",
  "imports",
  "implements",
  "inherits",
  "uses",
];

/** 清单声明依赖：`Cargo.toml`/`package.json` 等静态解析出的包级依赖。 */
export const MANIFEST_RELATIONS: Relation[] = ["manifest_dep"];

/**
 * 跨边界关系：客户端→端点（HTTP/RPC/MCP）、端点→Handler、读写表、外键与异步事件。
 *
 * 默认参与投影：web → karta-viz-server 的 HTTP 耦合、以及业务目录经共享表产生的
 * 耦合都是真实的架构依赖。默认关掉会让「分层架构」与「接口契约 / 数据模型」对同一个
 * 仓库给出互相矛盾的结论（web 无跨组连边 vs 16 条已联通 HTTP 边）。
 * 事件通道同理：发布方与消费方只靠 broker+topic 相连，屏蔽后「事件流」视图与
 * 「分层架构」也会互相矛盾。
 */
export const BOUNDARY_RELATIONS: Relation[] = [
  "calls_endpoint",
  "handled_by",
  "reads_table",
  "writes_table",
  "foreign_key",
  "publishes_event",
  "subscribes_event",
];

/** 全部可选关系，顺序即左栏按钮顺序（源码关系 → 清单依赖 → 跨边界关系）。 */
export const ALL_RELATIONS: Relation[] = [
  ...SOURCE_RELATIONS,
  ...MANIFEST_RELATIONS,
  ...BOUNDARY_RELATIONS,
];

export function defaultRecipe(): ViewRecipe {
  return {
    view: "architecture",
    focus: null,
    from: null,
    to: null,
    expanded: [],
    archScope: null,
    archInlineSamples: false,
    dsmGranularity: "group",
    dsmSequencing: "component_partition",
    dsmIndirect: false,
    dsmScope: null,
    dsmLimit: 0,
    filters: {
      hide_tests: true,
      extracted_only: false,
      relations: [...ALL_RELATIONS],
    },
    reduce: true,
    expandCross: false,
    typeOnly: false,
    audit: false,
    impact: false,
    exploreMode: "neighborhood",
    hopsIn: 1,
    hopsOut: 1,
    // 两点路径默认不限跳数；0 由 core trace_paths 统一解释，保留旧正整数 URL 的显式上限。
    pathDepth: 0,
    flowDepth: 6,
    flowNodes: 180,
    flowHideTests: true,
    flowIncludeCallers: true,
    flowShowPure: false,
    flowLevel: "overview",
    flowGroup: null,
    flowTopic: null,
    flowGroupBy: "route_file",
    flowSignal: null,
    contractProtocols: [],
    contractGroupBy: "route_file",
    contractSignal: null,
    contractDisplay: "group",
    contractSearch: "",
    contractEndpoint: null,
    contractGroup: null,
    contractLimit: 200,
    contractHideTests: true,
    dataDisplay: "overview",
    dataFocusTable: null,
    dataSearch: "",
    dataScope: null,
    dataSharedWritesOnly: false,
    dataImplicitOnly: false,
    dataLimit: 80,
    dataHideTests: true,
    treemapMode: "physical",
    eventsSearch: "",
    eventChannel: null,
    eventsBrokers: [],
    eventsHealth: [],
    eventsScope: null,
    eventsTopicPrefix: null,
    eventsLimit: 100,
    eventsHideTests: true,
    domainShowRules: true,
    domainShowDock: true,
    domainViolationsOnly: false,
    alignmentWeight: "file_count",
    alignmentOnlyMisplaced: false,
    alignmentSelected: null,
    treemapArea: "loc",
    treemapTint: "auto",
    treemapColorMetric: "cross_coupling",
    pathCallsOnly: true,
  };
}

function uniqueSorted<T extends string>(values: readonly T[]): T[] {
  return [...new Set(values)].sort();
}

/** DSM 矩阵硬上限，与核心 `DSM_MAX_LIMIT` 保持一致。 */
export const DSM_MAX_LIMIT = 20_000;

/** 目录作用域归一化：修剪空白、`\` 转 `/`、去首尾 `/`；空串与 `"."` 视为无作用域。 */
export function normalizeScopeToken(raw: string | null): string | null {
  if (raw === null) return null;
  const trimmed = raw.trim().replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
  if (trimmed === "" || trimmed === ".") return null;
  return trimmed;
}

/** DSM 行列上限：`0` 保持「全部不截断」，其余钳制在 1..=DSM_MAX_LIMIT。 */
export function normalizeDsmLimit(limit: number): number {
  if (!Number.isFinite(limit) || limit <= 0) return 0;
  return Math.max(1, Math.min(DSM_MAX_LIMIT, Math.round(limit)));
}

/** DSM 排序模式：非法值回落 Lattix 分区。 */
export function normalizeDsmSequencing(value: DsmSequencing): DsmSequencing {
  return value === "aeap_banding" || value === "alap_banding" ? value : "component_partition";
}

const TREEMAP_METRICS: readonly TreemapMetricKey[] = [
  "loc",
  "symbol_count",
  "cross_coupling",
  "unresolved_count",
  "isolated_symbol_count",
  "revision_count",
];

const TREEMAP_TINTS: readonly TreemapTintKey[] = [
  "auto",
  "domain",
  "confidence",
  "entropy",
  "churn",
  "leak",
  "metric",
];

function normalizeTreemapMetric(value: unknown, fallback: TreemapMetricKey): TreemapMetricKey {
  return typeof value === "string" && (TREEMAP_METRICS as readonly string[]).includes(value)
    ? value as TreemapMetricKey
    : fallback;
}

function normalizeTreemapTint(value: unknown): TreemapTintKey {
  return typeof value === "string" && (TREEMAP_TINTS as readonly string[]).includes(value)
    ? value as TreemapTintKey
    : "auto";
}

export function normalizeRecipe(recipe: ViewRecipe): ViewRecipe {
  const hopsIn = Math.max(0, Math.min(3, recipe.hopsIn));
  const hopsOut = Math.max(0, Math.min(3, recipe.hopsOut));
  const normalizedHops = hopsIn + hopsOut > 0
    ? { hopsIn, hopsOut }
    : { hopsIn: 0, hopsOut: 1 };
  return {
    ...recipe,
    expanded: [...new Set(recipe.expanded)].sort(),
    archScope: normalizeScopeToken(recipe.archScope),
    archInlineSamples: recipe.archInlineSamples === true,
    dsmSequencing: normalizeDsmSequencing(recipe.dsmSequencing),
    dsmIndirect: recipe.dsmIndirect === true,
    dsmScope: normalizeScopeToken(recipe.dsmScope),
    dsmLimit: normalizeDsmLimit(recipe.dsmLimit),
    filters: {
      ...recipe.filters,
      relations: [...new Set(recipe.filters.relations)],
    },
    exploreMode: recipe.exploreMode === "path" ? "path" : "neighborhood",
    hopsIn: normalizedHops.hopsIn,
    hopsOut: normalizedHops.hopsOut,
    // 旧 UI 的默认 / 最大值 4 迁移为不限深度；1..=3 是仍受支持的旧显式上限。
    pathDepth: Number.isFinite(recipe.pathDepth) && recipe.pathDepth > 0 && recipe.pathDepth < 4
      ? Math.max(1, Math.round(recipe.pathDepth))
      : 0,
    flowDepth: Math.max(1, Math.min(8, Math.round(recipe.flowDepth))),
    flowNodes: Math.max(10, Math.min(400, Math.round(recipe.flowNodes))),
    flowIncludeCallers: recipe.flowIncludeCallers === true,
    flowShowPure: recipe.flowShowPure === true,
    flowLevel: recipe.flowLevel === "group"
      || recipe.flowLevel === "events"
      || recipe.flowLevel === "entry"
      ? recipe.flowLevel
      : recipe.focus
        ? "entry"
        : "overview",
    flowGroup: recipe.flowGroup?.trim() || null,
    flowTopic: recipe.flowTopic?.trim() || null,
    flowGroupBy: (["domain", "route_file", "path", "table"] as const).includes(recipe.flowGroupBy)
      ? recipe.flowGroupBy
      : "route_file",
    flowSignal: isFlowSignal(recipe.flowSignal) ? recipe.flowSignal : null,
    contractProtocols: uniqueSorted(recipe.contractProtocols),
    contractGroupBy: (["domain", "route_file", "path", "table"] as const).includes(recipe.contractGroupBy)
      ? recipe.contractGroupBy
      : "route_file",
    contractSignal: (["dangling", "read_write", "overlap", "cross_domain", "unused", "deprecated"] as const)
      .includes(recipe.contractSignal as ContractSignalFilter)
      ? recipe.contractSignal
      : null,
    contractDisplay: recipe.contractDisplay === "overview"
      || recipe.contractDisplay === "group"
      || recipe.contractDisplay === "endpoint"
      ? recipe.contractDisplay
      : "group",
    contractSearch: recipe.contractSearch,
    contractEndpoint: recipe.contractEndpoint?.trim() || null,
    contractGroup: recipe.contractGroup?.trim() || null,
    contractLimit: Math.max(10, Math.min(200, Math.round(recipe.contractLimit))),
    dataDisplay: recipe.dataDisplay === "table" ? "table" : "overview",
    dataFocusTable: recipe.dataFocusTable?.trim() || null,
    dataSearch: typeof recipe.dataSearch === "string" ? recipe.dataSearch : "",
    dataScope: recipe.dataScope?.trim() || null,
    dataImplicitOnly: recipe.dataImplicitOnly === true,
    dataLimit: Math.max(10, Math.min(200, Math.round(recipe.dataLimit))),
    treemapMode: recipe.treemapMode === "logical" ? "logical" : "physical",
    eventsSearch: typeof recipe.eventsSearch === "string" ? recipe.eventsSearch : "",
    eventChannel: typeof recipe.eventChannel === "string" ? recipe.eventChannel.trim() || null : null,
    eventsBrokers: uniqueSorted(recipe.eventsBrokers),
    eventsHealth: uniqueSorted(recipe.eventsHealth),
    eventsScope: recipe.eventsScope?.trim() || null,
    eventsTopicPrefix: recipe.eventsTopicPrefix?.trim() || null,
    eventsLimit: Math.max(10, Math.min(200, Math.round(recipe.eventsLimit))),
    domainShowRules: recipe.domainShowRules !== false,
    domainShowDock: recipe.domainShowDock !== false,
    domainViolationsOnly: recipe.domainViolationsOnly === true,
    alignmentWeight: recipe.alignmentWeight === "loc" ? "loc" : "file_count",
    alignmentOnlyMisplaced: recipe.alignmentOnlyMisplaced === true,
    alignmentSelected: recipe.alignmentSelected?.trim() || null,
    treemapArea: normalizeTreemapMetric(recipe.treemapArea, "loc"),
    treemapTint: normalizeTreemapTint(recipe.treemapTint),
    treemapColorMetric: normalizeTreemapMetric(recipe.treemapColorMetric, "cross_coupling"),
    pathCallsOnly: recipe.pathCallsOnly !== false,
  };
}
