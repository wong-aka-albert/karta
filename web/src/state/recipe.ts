import type {
  ContractHealth,
  ContractProtocol,
  DataViewMode,
  DsmGranularity,
  DsmSequencing,
  ReflexionMode,
  Relation,
  TreemapMode,
  ViewFilters,
  ViewKind,
} from "../api/types";

/**
 * 业务流程与状态工作台的四种互补形态（ADR-2）。
 *
 * 默认 `swimlane`：横泳道分支流 + Outcome Matrix。旧 `timeline`/`topology`
 * 是 `EntryFlowView` 时代的平行通道，已删除，不再作为合法值存在。
 */
export type FlowRenderMode = "swimlane" | "sequence" | "decision_tree" | "side_effects";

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

export const FLOW_RENDER_MODES: readonly FlowRenderMode[] = [
  "swimlane",
  "sequence",
  "decision_tree",
  "side_effects",
];

export const FLOW_RENDER_MODE_LABELS: Record<FlowRenderMode, string> = {
  swimlane: "横泳道",
  sequence: "时序",
  decision_tree: "决策树",
  side_effects: "副作用切片",
};

export function isFlowRenderMode(value: string | null | undefined): value is FlowRenderMode {
  return value !== null && value !== undefined && (FLOW_RENDER_MODES as readonly string[]).includes(value);
}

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
  /** 业务流程四形态；默认 `swimlane`。 */
  flowMode: FlowRenderMode;
  /** 旧版类型模型仅作无 karta.arch.toml 仓库的目录兜底，按目录前缀过滤；不再有业务域 L3 绑定。 */
  domainScope: string | null;
  domainLimit: number;
  domainHideTests: boolean;
  hideIsolated: boolean;
  hideScaffolding: boolean;
  includeSignatureRefs: boolean;
  /** 接口契约协议筛选；空数组表示全部。 */
  contractProtocols: ContractProtocol[];
  /** 契约健康态筛选；空数组表示全部。 */
  contractHealth: ContractHealth[];
  /** 作用域前缀（匹配调用方/处理方或端点定义文件）。 */
  contractScope: string | null;
  /** 端点路径/名称前缀。 */
  contractPathPrefix: string | null;
  /** 端点数预算（10..=200）。 */
  contractLimit: number;
  /** 契约视图独立隐藏测试开关；与 core `ContractOptions` 默认一致为 true。 */
  contractHideTests: boolean;
  /** 数据模型模式：表读写所有权 / 局部聚合 ERD。 */
  dataMode: DataViewMode;
  /** ERD 焦点表（`table:orders` 或裸表名）；为 null 时由 core 确定性自动选。 */
  dataFocusTable: string | null;
  /** 数据模型作用域前缀（匹配表定义位置或读/写方位置）。 */
  dataScope: string | null;
  /** 只保留被 2 个及以上顶层分组共写的表。 */
  dataSharedWritesOnly: boolean;
  /** ERD 外键展开跳数（1..=2）。 */
  dataErdHops: number;
  /** 表节点预算（10..=200）。 */
  dataLimit: number;
  /** 数据模型独立隐藏测试开关；与 core `DataModelOptions` 默认一致为 true。 */
  dataHideTests: boolean;
  /** 视图 10 模式：业务域聚类 / 逻辑反射。 */
  reflexionMode: ReflexionMode;
  /** 聚类分辨率 γ（0.4..=2.5）；越大越倾向细粒度子域。 */
  clusterResolution: number;
  /** 聚类是否隐藏零连边的孤立文件。 */
  clusterHideIsolated: boolean;
  /** 聚类最小域文件数。 */
  clusterMinSize: number;
  /** 逻辑反射只返回违规边。 */
  reflexionViolationsOnly: boolean;
  /** 逻辑反射作用域（模块 ID 或文件路径前缀）。 */
  reflexionScope: string | null;
  /** Treemap 视角：物理目录分布 / 逻辑域热点。 */
  treemapMode: TreemapMode;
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
  /** 业务域边界：四态叠加与共享 Dock 是构图投影，收进左栏并随配方持久化。 */
  domainShowRules: boolean;
  domainShowDock: boolean;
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
    hopsIn: 1,
    hopsOut: 1,
    pathDepth: 4,
    flowDepth: 6,
    flowNodes: 180,
    flowHideTests: true,
    flowIncludeCallers: true,
    flowShowPure: false,
    flowMode: "swimlane",
    domainScope: null,
    domainLimit: 36,
    domainHideTests: true,
    hideIsolated: true,
    hideScaffolding: true,
    includeSignatureRefs: false,
    contractProtocols: [],
    contractHealth: [],
    contractScope: null,
    contractPathPrefix: null,
    contractLimit: 100,
    contractHideTests: true,
    dataMode: "ownership",
    dataFocusTable: null,
    dataScope: null,
    dataSharedWritesOnly: false,
    dataErdHops: 1,
    dataLimit: 80,
    dataHideTests: true,
    reflexionMode: "cluster",
    clusterResolution: 1,
    clusterHideIsolated: true,
    clusterMinSize: 2,
    reflexionViolationsOnly: false,
    reflexionScope: null,
    treemapMode: "physical",
    eventsBrokers: [],
    eventsHealth: [],
    eventsScope: null,
    eventsTopicPrefix: null,
    eventsLimit: 100,
    eventsHideTests: true,
    domainShowRules: true,
    domainShowDock: true,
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
    hopsIn: Math.max(1, Math.min(3, recipe.hopsIn)),
    hopsOut: Math.max(1, Math.min(3, recipe.hopsOut)),
    pathDepth: Math.max(1, Math.min(4, recipe.pathDepth)),
    flowDepth: Math.max(1, Math.min(8, Math.round(recipe.flowDepth))),
    flowNodes: Math.max(10, Math.min(400, Math.round(recipe.flowNodes))),
    flowIncludeCallers: recipe.flowIncludeCallers === true,
    flowShowPure: recipe.flowShowPure === true,
    flowMode: isFlowRenderMode(recipe.flowMode) ? recipe.flowMode : "swimlane",
    domainLimit: Math.max(10, Math.min(200, Math.round(recipe.domainLimit))),
    contractProtocols: uniqueSorted(recipe.contractProtocols),
    contractHealth: uniqueSorted(recipe.contractHealth),
    contractScope: recipe.contractScope?.trim() || null,
    contractPathPrefix: recipe.contractPathPrefix?.trim() || null,
    contractLimit: Math.max(10, Math.min(200, Math.round(recipe.contractLimit))),
    dataFocusTable: recipe.dataFocusTable?.trim() || null,
    dataScope: recipe.dataScope?.trim() || null,
    dataErdHops: Math.max(1, Math.min(2, Math.round(recipe.dataErdHops))),
    dataLimit: Math.max(10, Math.min(200, Math.round(recipe.dataLimit))),
    clusterResolution: Math.max(0.4, Math.min(2.5, Number.isFinite(recipe.clusterResolution) ? recipe.clusterResolution : 1)),
    clusterMinSize: Math.max(1, Math.min(1000, Math.round(recipe.clusterMinSize))),
    reflexionScope: recipe.reflexionScope?.trim() || null,
    treemapMode: recipe.treemapMode === "logical" ? "logical" : "physical",
    eventsBrokers: uniqueSorted(recipe.eventsBrokers),
    eventsHealth: uniqueSorted(recipe.eventsHealth),
    eventsScope: recipe.eventsScope?.trim() || null,
    eventsTopicPrefix: recipe.eventsTopicPrefix?.trim() || null,
    eventsLimit: Math.max(10, Math.min(200, Math.round(recipe.eventsLimit))),
    domainShowRules: recipe.domainShowRules !== false,
    domainShowDock: recipe.domainShowDock !== false,
    alignmentWeight: recipe.alignmentWeight === "loc" ? "loc" : "file_count",
    alignmentOnlyMisplaced: recipe.alignmentOnlyMisplaced === true,
    alignmentSelected: recipe.alignmentSelected?.trim() || null,
    treemapArea: normalizeTreemapMetric(recipe.treemapArea, "loc"),
    treemapTint: normalizeTreemapTint(recipe.treemapTint),
    treemapColorMetric: normalizeTreemapMetric(recipe.treemapColorMetric, "cross_coupling"),
    pathCallsOnly: recipe.pathCallsOnly !== false,
  };
}
