import type {
  AlignmentParams,
  ArchDiffPreview,
  ArchDraft,
  ArchParams,
  ArchSpecResponse,
  ApplyArchResult,
  ArchitectureView,
  AuditOverlay,
  BusinessFlowView,
  ButterflyParams,
  ButterflyView,
  ClientCapabilities,
  ClusterParams,
  ClusterView,
  ContractParams,
  ContractsView,
  ContributingOptions,
  ContributingView,
  DataClient,
  DataModelParams,
  DataModelView,
  ExportDocument,
  ExportParams,
  DomainAlignmentView,
  DomainGovernanceView,
  DomainModelView,
  DomainParams,
  DsmParams,
  DsmSequencing,
  DsmView,
  EventBroker,
  EventChannelHealth,
  EventsParams,
  EventsView,
  FlowParams,
  FlowSnapshotBundle,
  GitDiff,
  GitDiffQuery,
  HierarchyTreeMode,
  ImpactOverlay,
  IndexStatus,
  PathParams,
  PathSubgraph,
  ReflexionParams,
  ReflexionResponse,
  ReflexionView,
  Relation,
  SourceResponse,
  SymbolHit,
  TreemapParams,
  TreemapView,
  ViewFilters,
} from "./types";
import { RemoteSource, normalizeSourceTemplate, unavailableSource } from "./remoteSource";
import { GraphWorkerClient, type GraphWorkerRuntime } from "./graphWorkerClient";
import type { FlowSnapshotLoadStatus, GraphProjection } from "./graphProtocol";
import {
  defaultDiscovery,
  parseArchSpec,
  patchArchSpec,
  stringifyArchSpec,
  type ArchPatchPlan,
  type ArchSpecJson,
  type DomainAssignment,
} from "./archSpec";

type QueryValue = string | number | boolean | null | undefined | readonly string[];

function queryString(values: object): string {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries(values) as [string, QueryValue][]) {
    if (value === undefined || value === null || value === "") continue;
    // 空数组表示「全部/未设置」；写成 `key=` 只会让 URL 变脏，Bridge 语义完全相同。
    if (Array.isArray(value) && value.length === 0) continue;
    query.set(key, Array.isArray(value) ? value.join(",") : String(value));
  }
  return query.toString();
}

/**
 * `filters` 的 Bridge 扁平口径（Schema v3）。
 *
 * 三个 v3 过滤位（仅类型 / 构建开发 / 最低精度）是**可选输入**：只有显式给出时才写进
 * 查询串，避免把「没设置」伪装成 `false`。
 */
export function filterQuery(filters: ViewFilters | undefined): Record<string, QueryValue> {
  if (!filters) return {};
  const query: Record<string, QueryValue> = {
    hide_tests: filters.hide_tests,
    extracted_only: filters.extracted_only,
    relations: filters.relations,
  };
  if (filters.include_type_only !== undefined) query.include_type_only = filters.include_type_only;
  if (filters.include_build_dev !== undefined) query.include_build_dev = filters.include_build_dev;
  if (filters.min_provenance !== undefined) query.min_provenance = filters.min_provenance;
  return query;
}

/**
 * Bridge 查询串口径。
 *
 * 核心 `ContractOptions` 是 `{ filters, protocols, health, scope, path_prefix, limit }`；
 * HTTP Bridge 把 `filters` 摊平成顶层同名参数，因此这里显式列出全部字段，
 * 既不把空过滤值塞进 URL，也不漏掉 `false` 这类有效值。
 */
export function contractQuery(params: ContractParams): Record<string, QueryValue> {
  return {
    protocols: params.protocols,
    health: params.health,
    scope: params.scope,
    path_prefix: params.path_prefix,
    limit: params.limit,
    ...filterQuery(params),
  };
}

/** WASM 侧口径：组装完整的 core `ArchOptions` JSON（`scope` 为目录作用域）。 */
export function archOptions(params: ArchParams): {
  filters: ViewFilters;
  expanded_containers: string[];
  reduce: boolean;
  expand_cross_edges: boolean;
  scope: string | null;
  tree_mode: HierarchyTreeMode;
  inline_samples: boolean;
} {
  return {
    filters: filtersOf(params),
    expanded_containers: params.expanded,
    reduce: params.reduce,
    expand_cross_edges: params.expand_cross,
    scope: params.scope,
    // 大仓默认不内联样本：证据按 `evidence_ids` 通过 contributing 按需取。
    tree_mode: params.tree_mode ?? "physical",
    inline_samples: params.inline_samples ?? false,
  };
}

/**
 * WASM 侧口径：组装完整的 core `DsmOptions` JSON。
 *
 * `limit: 0` 必须原样进入 JSON——那是「全部（不截断）」的合法取值，
 * 不能被 `||` 之类的默认值兜底改写。
 */
export function dsmOptions(params: DsmParams): {
  filters: ViewFilters;
  granularity: DsmParams["granularity"];
  scope: string | null;
  limit: number;
  sequencing: DsmSequencing;
  indirect: boolean;
} {
  return {
    filters: filtersOf(params),
    granularity: params.granularity,
    scope: params.scope,
    limit: params.limit,
    sequencing: params.sequencing ?? "component_partition",
    indirect: params.indirect ?? false,
  };
}

/** WASM 侧口径：组装完整的 core `ContractOptions` JSON。 */
export function contractOptions(params: ContractParams): {
  filters: ViewFilters;
  protocols: ContractParams["protocols"];
  health: ContractParams["health"];
  scope: string | null;
  path_prefix: string | null;
  limit: number;
} {
  return {
    filters: { ...filtersOf(params), relations: [...params.relations] },
    protocols: [...params.protocols],
    health: [...params.health],
    scope: params.scope,
    path_prefix: params.path_prefix,
    limit: params.limit,
  };
}

/**
 * 数据模型视图查询参数（Bridge `GET /api/view/data`）。
 *
 * core `DataModelOptions` 是 `{ filters, mode, focus_table, scope, shared_writes_only,
 * erd_hops, limit }`；Bridge 把 `filters` 摊平成顶层同名参数，因此这里显式列出全部字段，
 * 不把空过滤值塞进 URL，也不漏掉 `false`/`0` 之外的有效值。
 */
export function dataModelQuery(params: DataModelParams): Record<string, QueryValue> {
  return {
    mode: params.mode,
    focus_table: params.focus_table,
    scope: params.scope,
    shared_writes_only: params.shared_writes_only,
    erd_hops: params.erd_hops,
    limit: params.limit,
    ...filterQuery(params),
  };
}

/** WASM 侧口径：组装完整的 core `DataModelOptions` JSON。 */
export function dataModelOptions(params: DataModelParams): {
  filters: ViewFilters;
  mode: DataModelParams["mode"];
  focus_table: string | null;
  scope: string | null;
  shared_writes_only: boolean;
  erd_hops: number;
  limit: number;
} {
  return {
    filters: { ...filtersOf(params), relations: [...params.relations] },
    mode: params.mode,
    focus_table: params.focus_table,
    scope: params.scope,
    shared_writes_only: params.shared_writes_only,
    erd_hops: params.erd_hops,
    limit: params.limit,
  };
}

/** 聚类参数（Bridge `GET /api/view/cluster`）：过滤器摊平，其余字段与 core 同名。 */
export function clusterQuery(params: ClusterParams): Record<string, QueryValue> {
  return {
    resolution: params.resolution,
    hide_isolated: params.hide_isolated,
    min_cluster_size: params.min_cluster_size,
    limit: params.limit,
    ...filterQuery(params),
  };
}

/** WASM 侧口径：组装完整的 core `ClusterOptions` JSON。 */
export function clusterOptions(params: ClusterParams): {
  filters: ViewFilters;
  resolution: number;
  hide_isolated: boolean;
  min_cluster_size: number;
  limit: number;
} {
  return {
    filters: filtersOf(params),
    resolution: params.resolution,
    hide_isolated: params.hide_isolated,
    min_cluster_size: params.min_cluster_size,
    limit: params.limit,
  };
}

/** 逻辑反射参数（Bridge `GET /api/view/reflexion`）。 */
export function reflexionQuery(params: ReflexionParams): Record<string, QueryValue> {
  return {
    scope: params.scope,
    violations_only: params.violations_only,
    limit: params.limit,
    ...filterQuery(params),
  };
}

/**
 * 业务流程参数（WASM 侧 `flow(entry, options_json)` 的 options）。
 *
 * 字段逐项对齐 core `FlowOptions` 里前端真正要传的部分：
 * `{ filters, max_depth, max_nodes, include_callers }`。
 * `show_pure` **不进网络**：Rust `FlowOptions` 没有这个字段，它是纯前端口径
 * （是否保留 `folded_pure` 节点），由 `visibleFlowSlice` 在画布层执行。
 */
export function flowOptions(params: FlowParams): {
  filters: ViewFilters;
  max_depth: number;
  max_nodes: number;
  include_callers: boolean;
} {
  return {
    filters: filtersOf(params),
    max_depth: params.max_depth,
    max_nodes: params.max_nodes,
    include_callers: params.include_callers,
  };
}

/** WASM 侧口径：`ArchSpec` 由宿主/前端提供，WASM 不带 TOML 解析。 */
export function reflexionOptions(params: ReflexionParams): {
  filters: ViewFilters;
  scope: string | null;
  violations_only: boolean;
  limit: number;
} {
  return {
    filters: filtersOf(params),
    scope: params.scope,
    violations_only: params.violations_only,
    limit: params.limit,
  };
}

/** 事件流参数（Bridge `GET /api/view/events`）：过滤器摊平，数组用逗号串。 */
export function eventsQuery(params: EventsParams): Record<string, QueryValue> {
  return {
    brokers: params.brokers,
    health: params.health,
    scope: params.scope,
    topic_prefix: params.topic_prefix,
    limit: params.limit,
    ...filterQuery(params),
  };
}

/** WASM 侧口径：组装完整的 core `EventsOptions` JSON。 */
export function eventsOptions(params: EventsParams): {
  filters: ViewFilters;
  brokers: EventBroker[];
  health: EventChannelHealth[];
  scope: string | null;
  topic_prefix: string | null;
  limit: number;
} {
  return {
    filters: filtersOf(params),
    brokers: params.brokers,
    health: params.health,
    scope: params.scope,
    topic_prefix: params.topic_prefix,
    limit: params.limit,
  };
}

/** 导出参数（Bridge `GET /api/export`）：只传非空字段，避免把「未设置」当筛选值。 */
export function exportQuery(params: ExportParams): Record<string, QueryValue> {
  return {
    view: params.view,
    format: params.format,
    focus: params.focus,
    to: params.to,
    scope: params.scope,
    mode: params.mode,
    reduce: params.reduce,
    expand: params.expand,
    topic_prefix: params.topic_prefix,
    depth: params.depth,
    hops_in: params.hops_in,
    hops_out: params.hops_out,
    max_nodes: params.max_nodes,
    max_edges: params.max_edges,
  };
}

export function strongEtag(value: string): string {
  const bare = value.trim().replace(/^W\//i, "").replace(/^"|"$/g, "");
  return `"${bare}"`;
}

/**
 * 两份 ArchSpec 是否描述同一份配置（用于拒绝「JSON 与 TOML 各说各话」）。
 *
 * 只比较配置语义字段，忽略域的顺序差异：域声明顺序会影响 glob 重叠仲裁，
 * 那是 core 的事，前端不该因为排序不同就报「不一致」。
 */
export function sameSpec(left: ArchSpecJson, right: ArchSpecJson): boolean {
  // 宿主可能只给了一份残缺 JSON（例如手写的 `{"version":2}`）：缺字段按空处理，
  // 让它落进「不一致」而不是抛 TypeError。
  const normalize = (spec: Partial<ArchSpecJson>) => JSON.stringify({
    version: spec.version ?? 2,
    mode: spec.mode ?? "allowlist",
    discovery: spec.discovery ?? defaultDiscovery(),
    forbid: Array.isArray(spec.forbid) ? spec.forbid : [],
    domains: (Array.isArray(spec.domains) ? spec.domains : [])
      .map((domain) => ({
        ...domain,
        include_globs: domain.include_globs ?? [],
        exclude_globs: domain.exclude_globs ?? [],
        pinned_files: domain.pinned_files ?? [],
        exported_api_globs: domain.exported_api_globs ?? [],
        allowed_dependencies: domain.allowed_dependencies ?? [],
        anchors: domain.anchors ?? { tables: [], route_prefixes: [], topics: [] },
      }))
      .sort((a, b) => a.id.localeCompare(b.id)),
  });
  return normalize(left) === normalize(right);
}

async function errorOf(response: Response): Promise<Error> {
  const text = await response.text();
  try {
    const value = JSON.parse(text) as { error?: { message?: string } };
    return new Error(value.error?.message ?? `HTTP ${response.status}`);
  } catch {
    return new Error(text || `HTTP ${response.status}`);
  }
}

export class HttpBridgeClient implements DataClient {
  readonly mode = "http" as const;
  readonly capabilities: ClientCapabilities = { source: true, gitDiff: true };

  constructor(private readonly baseUrl = "") {}

  private async request<T>(path: string, init?: RequestInit): Promise<T> {
    const response = await fetch(`${this.baseUrl}${path}`, init);
    if (!response.ok) throw await errorOf(response);
    return (await response.json()) as T;
  }

  status(): Promise<IndexStatus> {
    return this.request(`/api/status`);
  }

  search(query: string, kind?: string, limit = 20): Promise<{ hits: SymbolHit[] }> {
    return this.request(`/api/search?${queryString({ q: query, kind, limit })}`);
  }

  arch(params: ArchParams): Promise<ArchitectureView> {
    return this.request(
      `/api/view/arch?${queryString({
        expanded: params.expanded,
        reduce: params.reduce,
        expand_cross: params.expand_cross,
        scope: params.scope,
        tree_mode: params.tree_mode ?? "physical",
        inline_samples: params.inline_samples ?? false,
        ...filterQuery(params),
      })}`,
    );
  }

  flow(params: FlowParams): Promise<BusinessFlowView> {
    return this.request(`/api/view/flow?${queryString(params)}`);
  }

  /** 一次下载多个入口的 Native 预构 ICFG，供离线 WASM 直接装载。 */
  flowBatchSnapshots(entries: string[]): Promise<FlowSnapshotBundle> {
    return this.request(`/api/view/flow/batch-snapshots`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ entries }),
    });
  }

  domain(params: DomainParams): Promise<DomainModelView> {
    return this.request(`/api/view/domain?${queryString(params)}`);
  }

  contracts(params: ContractParams): Promise<ContractsView> {
    return this.request(`/api/view/contracts?${queryString(contractQuery(params))}`);
  }

  /**
   * 数据模型视图（所有权 / 局部 ERD）。
   *
   * 走 Bridge `GET /api/view/data`，返回 core `DataModelView` 原样投影：
   * 不做本地补边、不猜表名、不在前端重新排序。
   */
  dataModel(params: DataModelParams): Promise<DataModelView> {
    return this.request(`/api/view/data?${queryString(dataModelQuery(params))}`);
  }

  /**
   * 业务域聚类：Bridge 直接返回 core `ClusterView`，不做本地补节点/改名。
   */
  cluster(params: ClusterParams): Promise<ClusterView> {
    return this.request(`/api/view/cluster?${queryString(clusterQuery(params))}`);
  }

  /**
   * 四态逻辑反射：配置由 Bridge 在工作区根读取 `karta.arch.toml`。
   * 缺配置时返回 `configured: false`（不是 404/500），视图据此给诚实空态。
   */
  reflexion(params: ReflexionParams): Promise<ReflexionResponse> {
    return this.request(`/api/view/reflexion?${queryString(reflexionQuery(params))}`);
  }

  /**
   * 异步事件流：Bridge 直接返回 core `EventsView`，不做本地补边或改名。
   */
  events(params: EventsParams): Promise<EventsView> {
    return this.request(`/api/view/events?${queryString(eventsQuery(params))}`);
  }

  /** 导出：Bridge 返回纯文本 DSL，前端负责复制/下载，不写工作区。 */
  exportDiagram(params: ExportParams): Promise<ExportDocument> {
    return this.request(`/api/export?${queryString(exportQuery(params))}`);
  }

  /** `karta.arch.toml` 草案：只读，不写磁盘。 */
  archDraft(params: ClusterParams): Promise<ArchDraft> {
    return this.request(`/api/arch/draft?${queryString({
      resolution: params.resolution,
      min_cluster_size: params.min_cluster_size,
      hide_tests: params.hide_tests,
      relations: params.relations,
    })}`);
  }

  /**
   * 跨端点无损证据树（v1）。
   *
   * Bridge 的 `GET /api/view/contributing` 认 `src,dst,limit,scope,tree_mode,edge_ids`
   * 以及摊平的过滤位；返回 core `ContributingView`（`packages` 是证据树主体）。
   */
  contributing(
    src: string,
    dst: string,
    options: ContributingOptions = {},
  ): Promise<ContributingView> {
    return this.request(`/api/view/contributing?${queryString({
      src,
      dst,
      limit: options.limit ?? 100,
      scope: options.scope ?? null,
      tree_mode: options.tree_mode ?? "physical",
      edge_ids: options.edge_ids && options.edge_ids.length > 0
        ? options.edge_ids.join(",")
        : null,
      ...filterQuery(options.filters),
    })}`);
  }

  butterfly(params: ButterflyParams): Promise<ButterflyView> {
    return this.request(
      `/api/view/butterfly?${queryString({
        target: params.target,
        hops_in: params.hops_in,
        hops_out: params.hops_out,
        limit: params.limit,
        hide_tests: params.hide_tests,
        extracted_only: params.extracted_only,
        relations: params.relations,
        type_only: params.type_only,
      })}`,
    );
  }

  path(params: PathParams): Promise<PathSubgraph> {
    return this.request(`/api/view/path?${queryString(params)}`);
  }

  dsm(params: DsmParams): Promise<DsmView> {
    return this.request(`/api/view/dsm?${queryString({
      granularity: params.granularity,
      scope: params.scope,
      limit: params.limit,
      sequencing: params.sequencing ?? "component_partition",
      indirect: params.indirect ?? false,
      ...filterQuery(params),
    })}`);
  }

  treemap(params: TreemapParams): Promise<TreemapView> {
    return this.request(`/api/view/treemap?${queryString(params)}`);
  }

  domains(params: ViewFilters): Promise<DomainGovernanceView> {
    return this.request(`/api/view/domains?${queryString(filterQuery(params))}`);
  }

  alignment(params: AlignmentParams): Promise<DomainAlignmentView> {
    const { scope, ...filters } = params;
    return this.request(
      `/api/view/alignment?${queryString({ ...filterQuery(filters), scope: scope ?? undefined })}`,
    );
  }

  archSpec(): Promise<ArchSpecResponse> {
    return this.request("/api/arch/spec");
  }

  previewArchDiff(assignments: DomainAssignment[]): Promise<ArchDiffPreview> {
    return this.request("/api/arch/spec/preview-diff", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ assignments }),
    });
  }

  applyArchSpec(assignments: DomainAssignment[], ifMatch: string): Promise<ApplyArchResult> {
    return this.request("/api/arch/spec", {
      method: "PUT",
      headers: { "Content-Type": "application/json", "If-Match": strongEtag(ifMatch) },
      body: JSON.stringify({ assignments }),
    });
  }

  recomputeDomainIncremental(
    _assignments: DomainAssignment[],
    _params: ViewFilters,
  ): Promise<DomainGovernanceView> {
    return Promise.reject(new Error("ACL 局部 Push 仅在 WASM Graph Worker 提供；Bridge 请使用 preview-diff 全量预览。"));
  }

  audit(): Promise<AuditOverlay> {
    return this.request(`/api/overlay/audit`);
  }

  impact(targets: string[], depth: number, limit: number): Promise<ImpactOverlay> {
    return this.request(`/api/overlay/impact`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ targets, depth, limit }),
    });
  }

  gitDiff(options: GitDiffQuery = {}): Promise<GitDiff> {
    const baseline = options.baseline ?? "unstaged";
    if (baseline === "unstaged") return this.request(`/api/git-diff`);
    const query = queryString(baseline === "range"
      ? { baseline, base: options.base, head: options.head }
      : { baseline });
    return this.request(`/api/git-diff?${query}`);
  }

  async source(file: string, start: number, end: number): Promise<SourceResponse> {
    const result = await this.request<SourceResponse>(
      `/api/source?${queryString({ file, start, end })}`,
    );
    return { ...result, available: true };
  }
}

export interface WasmLoadOptions {
  graphUrl?: string | undefined;
  manifestUrl?: string | undefined;
  wasmJsUrl?: string | undefined;
  wasmUrl?: string | undefined;
  /** 宿主解析好的 `ArchSpec` JSON（离线反射用）；缺省表示没有规则文件。 */
  archSpec?: string | null;
  /** 可选原始 v2 TOML；提供后离线补丁可保留注释与键序。 */
  archToml?: string | null;
  /** 远端源码 URL 模板（含 `{path}`，如 raw.githubusercontent 的文件地址）；缺省表示不接源码。 */
  sourceUrl?: string | null;
  /**
   * 预构 ICFG 快照 URL（CLI `karta index --flow-snapshots` 产出）。
   *
   * 主线程只负责下载文本，随后通过 `load_flow_snapshot` 交给 worker 里的引擎；
   * 缺省时 `flow()` 走 `degraded_summary_only` 并在视图里显式标注。
   */
  flowSnapshotUrl?: string | null;
}

function parse<T>(text: string): T {
  return JSON.parse(text) as T;
}

/** 抓一份纯文本资源；失败时给出带口径与状态码的可读错误（不吞原因）。 */
async function fetchText(url: string, what: string): Promise<string> {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`读取${what}失败:${url} (HTTP ${response.status})`);
  return response.text();
}

/**
 * 离线 WASM 客户端：`VizEngine` 全部跑在 `web/src/workers/graph.worker.ts` 里。
 *
 * 主线程只保留三件事：
 * 1. 把 `ViewRecipe` 组装成 core options JSON（本文件上半部分的纯函数，单测逐字段锁定）；
 * 2. 通过 [`GraphWorkerClient`] 发一次投影、按 `requestId` 收一条 JSON；
 * 3. 维护源码模板与 `ArchSpec` 这类**非图数据**状态。
 *
 * 引擎初始化（抓 `graph.json`/`manifest.json` + wasm 实例化 + `VizEngine` 构造）也在 worker 里完成，
 * 因此仓库级大图不会再把主线程卡成长任务。
 */
export class WasmClient implements DataClient {
  readonly mode = "wasm" as const;
  readonly capabilities: ClientCapabilities;
  /** 配置了源站模板才具备源码能力：它是部署事实，不是模式标签。 */
  private readonly remoteSource: RemoteSource | null;

  private constructor(
    /** 与 Graph Worker 的消息通道；`dispose()` 就是 `terminate()`。 */
    private readonly graph: GraphWorkerClient,
    /** 宿主提供的 `ArchSpec` JSON；null 表示离线模式没有规则文件。 */
    private readonly archSpecJson: string | null = null,
    private readonly archToml: string | null = null,
    sourceUrl: string | null = null,
    /** 预构 ICFG 快照 URL；null 表示没有快照（`flow()` 走降级口径，视图横幅说明原因）。 */
    private readonly flowSnapshotUrl: string | null = null,
  ) {
    const template = normalizeSourceTemplate(sourceUrl);
    this.remoteSource = template === null ? null : new RemoteSource(template);
    this.capabilities = { source: this.remoteSource !== null, gitDiff: false };
  }

  /**
   * 拉起 Graph Worker 并完成 `init` 握手。
   *
   * `runtime` 只用于注入假 Worker（单测）；生产路径始终是 `new Worker(new URL(...))`。
   * 主机地址缺省值与旧实现逐字一致（`/graph.json`、`/manifest.json`、`/wasm/...`）。
   */
  static async load(
    options: WasmLoadOptions = {},
    runtime: GraphWorkerRuntime = {},
  ): Promise<WasmClient> {
    const graph = await GraphWorkerClient.load({
      graphUrl: options.graphUrl,
      manifestUrl: options.manifestUrl,
      wasmJsUrl: options.wasmJsUrl,
      wasmUrl: options.wasmUrl,
    }, runtime);
    // 只有 TOML 原文时由这里解析一次：补丁基线（文本）与反射用 spec（JSON）必须同源，
    // 否则「预览的 diff」和「实际反射的规则」会悄悄来自两份不同配置。
    const archSpecJson = options.archSpec
      ?? (options.archToml ? JSON.stringify(parseArchSpec(options.archToml)) : null);
    return new WasmClient(
      graph,
      archSpecJson,
      options.archToml ?? null,
      options.sourceUrl ?? null,
      options.flowSnapshotUrl ?? null,
    );
  }

  /** 发一次投影，解析 core 视图 JSON；worker 侧错误按原 `name`/`message` 冒泡。 */
  private async project<T>(projection: GraphProjection): Promise<T> {
    return parse<T>(await this.graph.request(projection));
  }

  /** 快照按需懒灌一次：`flow()` 首次调用时下载并交给 worker 里的引擎。 */
  private flowSnapshotLoad: Promise<void> | null = null;
  /** 装载失败不阻断摘要视图，但必须把真实原因带到降级横幅。 */
  private flowSnapshotWarning: string | null = null;

  /**
   * 装载预构 ICFG 快照（幂等）。
   *
   * 失败（下载失败 / 旧引擎没有 `load_flow_snapshot`）只吞掉这一次，**不阻断视图**：
   * `flow()` 会照常发投影，返回 `degraded_summary_only`，由横幅说明缺什么。
   */
  private ensureFlowSnapshot(): Promise<void> {
    const url = this.flowSnapshotUrl;
    if (url === null) return Promise.resolve();
    if (this.flowSnapshotLoad === null) {
      this.flowSnapshotLoad = (async () => {
        try {
          const snapshot = await fetchText(url, "ICFG 快照");
          const status = parse<FlowSnapshotLoadStatus>(
            await this.graph.request({ method: "load_flow_snapshot", snapshot }),
          );
          if (status.loaded) {
            this.flowSnapshotWarning = null;
          } else {
            this.flowSnapshotWarning = status.error ?? status.reason ?? "引擎未确认装载成功";
          }
        } catch (error) {
          // 引擎不支持 / 快照不可达：保留摘要视图，同时向用户暴露真实失败原因。
          this.flowSnapshotWarning = error instanceof Error ? error.message : String(error);
        }
      })();
    }
    return this.flowSnapshotLoad;
  }

  status(): Promise<IndexStatus> {
    return this.project({ method: "status" });
  }

  search(query: string, kind?: string, limit = 20): Promise<{ hits: SymbolHit[] }> {
    return this.project({ method: "search", query, kind: kind ?? null, limit });
  }

  arch(params: ArchParams): Promise<ArchitectureView> {
    return this.project({ method: "arch", options: JSON.stringify(archOptions(params)) });
  }

  async flow(params: FlowParams): Promise<BusinessFlowView> {
    await this.ensureFlowSnapshot();
    const view = await this.project<BusinessFlowView>({
      method: "flow",
      entry: params.entry,
      options: JSON.stringify(flowOptions(params)),
    });
    const warning = this.flowSnapshotWarning;
    if (warning === null || view.analysis_mode === "cached_snapshot") return view;
    const detail = `预构快照未装载：${warning}`;
    return {
      ...view,
      upgrade_hint: view.upgrade_hint === null ? detail : `${view.upgrade_hint}；${detail}`,
    };
  }

  domain(params: DomainParams): Promise<DomainModelView> {
    return this.project({
      method: "domain",
      options: JSON.stringify({
        filters: filtersOf(params),
        scope: params.scope,
        files: params.files ?? [],
        limit: params.limit,
        hide_isolated: params.hide_isolated,
        hide_scaffolding: params.hide_scaffolding,
        include_signature_refs: params.include_signature_refs,
      }),
    });
  }

  /**
   * 证据树（v1）：`contributing(src, dst, options_json)`。
   *
   * WASM 侧只有这一个方法：`options` 是 `ContributingOptions` JSON，
   * 旧的 `contributing(src, dst, limit)` 已从绑定里删除，这里不留别名。
   */
  contributing(
    src: string,
    dst: string,
    options: ContributingOptions = {},
  ): Promise<ContributingView> {
    return this.project({
      method: "contributing",
      src,
      dst,
      options: JSON.stringify(contributingOptions(options)),
    });
  }

  butterfly(params: ButterflyParams): Promise<ButterflyView> {
    return this.project({
      method: "butterfly",
      target: params.target,
      options: JSON.stringify({
        filters: filtersOf(params),
        hops_in: params.hops_in,
        hops_out: params.hops_out,
        limit: params.limit,
        type_model_only: params.type_only,
      }),
    });
  }

  path(params: PathParams): Promise<PathSubgraph> {
    return this.project({
      method: "path",
      from: params.from,
      to: params.to,
      depth: params.depth,
      limit: params.limit,
      relations: JSON.stringify(params.relations),
    });
  }

  dsm(params: DsmParams): Promise<DsmView> {
    return this.project({ method: "dsm", options: JSON.stringify(dsmOptions(params)) });
  }

  treemap(params: TreemapParams): Promise<TreemapView> {
    const { mode = "physical", ...filters } = params;
    const options = JSON.stringify({
      filters: filtersOf(filters),
      mode: mode === "logical" ? "logical_domain_hotspot" : "physical_distribution",
    });
    const spec = this.archSpecJson ?? "null";
    return this.project({ method: "treemap", options, spec });
  }

  domains(params: ViewFilters, specJson?: string): Promise<DomainGovernanceView> {
    return this.project({
      method: "domains",
      spec: specJson ?? this.archSpecJson ?? "null",
      options: JSON.stringify({ filters: filtersOf(params) }),
    });
  }

  alignment(params: AlignmentParams, specJson?: string): Promise<DomainAlignmentView> {
    const { scope, ...filters } = params;
    const normalizedScope = scope?.trim();
    return this.project({
      method: "alignment",
      spec: specJson ?? this.archSpecJson ?? "null",
      options: JSON.stringify(
        normalizedScope
          ? { filters: filtersOf(filters), scope: normalizedScope }
          : { filters: filtersOf(filters) },
      ),
    });
  }

  async archSpec(): Promise<ArchSpecResponse> {
    const spec = this.archSpecJson === null
      ? { version: 2, mode: "allowlist", discovery: defaultDiscovery(), domains: [], forbid: [] } as ArchSpecJson
      : JSON.parse(this.archSpecJson) as ArchSpecJson;
    const toml = this.archToml ?? stringifyArchSpec(spec);
    const fromToml = parseArchSpec(toml);
    if (this.archToml !== null && this.archSpecJson !== null && !sameSpec(spec, fromToml)) {
      // 两份输入不一致：宁可报错，也不要基于另一份配置生成补丁。
      throw new Error(
        "ArchSpec JSON 与 karta.arch.toml 原文不一致：请只提供其中一份（或用 ?archtoml= 让宿主解析同一份配置）",
      );
    }
    return { toml, spec: fromToml, sha256: "offline", writable: false };
  }

  async previewArchDiff(assignments: DomainAssignment[]): Promise<ArchDiffPreview> {
    const document = await this.archSpec();
    const patch = await this.project<ArchPatchPlan>({
      method: "preview_mdl_patch",
      spec: JSON.stringify(document.spec),
      assignments: JSON.stringify(assignments),
    });
    const preview = patchArchSpec(document.toml, patch);
    return { ...preview, sha256: document.sha256, patch };
  }

  applyArchSpec(_assignments: DomainAssignment[], _ifMatch: string): Promise<ApplyArchResult> {
    return Promise.reject(new Error("离线 WASM 不读取或写入工作区；请下载完整 karta.arch.toml，或以 karta viz --allow-write 启动 Bridge。"));
  }

  recomputeDomainIncremental(assignments: DomainAssignment[], params: ViewFilters): Promise<DomainGovernanceView> {
    return this.project({
      method: "recomputeDomainIncremental",
      spec: this.archSpecJson ?? "null",
      assignments: JSON.stringify(assignments),
      options: JSON.stringify({ filters: filtersOf(params) }),
    });
  }

  contracts(params: ContractParams): Promise<ContractsView> {
    return this.project({ method: "contracts", options: JSON.stringify(contractOptions(params)) });
  }

  dataModel(params: DataModelParams): Promise<DataModelView> {
    return this.project({ method: "data_model", options: JSON.stringify(dataModelOptions(params)) });
  }

  cluster(params: ClusterParams): Promise<ClusterView> {
    return this.project({ method: "cluster", options: JSON.stringify(clusterOptions(params)) });
  }

  /**
   * 离线 WASM 模式没有工作区文件访问，也没有 `toml` 依赖：
   * 这里返回明确状态而不是伪造/空视图，UI 据此提示改用 Bridge 模式。
   */
  async reflexion(params: ReflexionParams, specJson?: string): Promise<ReflexionResponse> {
    const spec = specJson ?? this.archSpecJson;
    if (spec === null) {
      return {
        configured: false,
        config_path: "karta.arch.toml",
        view: null,
        error: null,
        hints: [
          "离线模式没有工作区文件：把 ArchSpec 传进来（?archspec=<url> 或在上方粘贴 karta.arch.toml）后即可反射。",
        ],
      };
    }
    // 引擎抛错会经 worker 序列化后 reject，`useData` 才能落到错误分支而不是把渲染打崩。
    const view = await this.project<ReflexionView>({
      method: "reflexion",
      spec,
      options: JSON.stringify(reflexionOptions(params)),
    });
    return {
      configured: true,
      config_path: specJson === undefined ? "archspec.json" : "粘贴的 karta.arch.toml",
      view,
      error: null,
      hints: [],
    };
  }

  events(params: EventsParams): Promise<EventsView> {
    return this.project({ method: "events", options: JSON.stringify(eventsOptions(params)) });
  }

  /**
   * 离线导出：纯内存算完直接返回 DSL 文本，不需要 Bridge。
   * 唯一缺口是 `reflexion`——它要宿主解析好的 `karta.arch.toml`，WASM 里没有 TOML 解析。
   */
  exportDiagram(params: ExportParams): Promise<ExportDocument> {
    return this.project({ method: "export_diagram", request: JSON.stringify(params) });
  }

  archDraft(_params: ClusterParams): Promise<ArchDraft> {
    return Promise.reject(new Error("离线 WASM 模式不能生成 karta.arch.toml 草案：请用 `karta arch init` 或 Bridge 模式。"));
  }

  audit(): Promise<AuditOverlay> {
    return this.project({ method: "audit" });
  }

  impact(targets: string[], depth: number, limit: number): Promise<ImpactOverlay> {
    return this.project({ method: "impact", targets: JSON.stringify(targets), depth, limit });
  }

  gitDiff(_options?: GitDiffQuery): Promise<GitDiff> {
    return Promise.resolve({ files: [], available: false });
  }

  source(file: string, start: number, end: number): Promise<SourceResponse> {
    if (this.remoteSource) return this.remoteSource.source(file, start, end);
    return Promise.resolve(unavailableSource(file, start));
  }

  /** 终止 Graph Worker：引擎所在的 WASM 堆随之释放，在途请求以 `GraphWorkerClosedError` 结算。 */
  dispose(): void {
    this.graph.close();
  }
}

function filtersOf(params: ViewFilters): ViewFilters {
  const filters: ViewFilters = {
    hide_tests: params.hide_tests,
    extracted_only: params.extracted_only,
    relations: params.relations,
  };
  // 三个 v3 过滤位是可选输入：只有显式给出时才让它们出现在 options JSON 里。
  if (params.include_type_only !== undefined) filters.include_type_only = params.include_type_only;
  if (params.include_build_dev !== undefined) filters.include_build_dev = params.include_build_dev;
  if (params.min_provenance !== undefined) filters.min_provenance = params.min_provenance;
  return filters;
}

/** 未显式给过滤时的证据树默认口径，与 core `FilterOptions::default()` 对齐。 */
const DEFAULT_CONTRIBUTING_FILTERS: ViewFilters = {
  hide_tests: true,
  extracted_only: false,
  // 空数组 = 全部非归属关系，与 core 默认关系集等价。
  relations: [],
};

/**
 * 证据树 options JSON（core `ContributingOptions`）。
 *
 * 前端只产出这一种形状：`{ filters, scope, tree_mode, edge_ids, limit }`。
 * WASM 必须导出 `VizEngine::contributing(src, dst, options_json)`；
 * HTTP 走同名查询串。没有任何平铺 `limit` 的旧入口。
 */
export function contributingOptions(options: ContributingOptions = {}): {
  filters: ViewFilters;
  scope: string | null;
  tree_mode: HierarchyTreeMode;
  edge_ids: number[];
  limit: number;
} {
  return {
    filters: filtersOf(options.filters ?? DEFAULT_CONTRIBUTING_FILTERS),
    scope: options.scope ?? null,
    tree_mode: options.tree_mode ?? "physical",
    edge_ids: [...(options.edge_ids ?? [])],
    limit: options.limit ?? 100,
  };
}

export async function clientFromLocation(): Promise<DataClient> {
  const params = new URLSearchParams(window.location.search);
  const mode = params.get("mode");
  // 本机打开时默认走 `karta viz` 的 HTTP Bridge；静态托管到其他域名后没有 Bridge，
  // 未显式指定 mode 时默认走浏览器内 WASM。`?mode=wasm` / `?mode=http` 仍可强制覆盖。
  const loopback =
    window.location.hostname === "localhost" ||
    window.location.hostname === "127.0.0.1" ||
    window.location.hostname === "[::1]" ||
    window.location.hostname === "::1";
  if (mode === "http" || (mode !== "wasm" && loopback)) return new HttpBridgeClient();
  // `?archspec=<url>`:宿主用 `karta arch spec --out archspec.json` 导出的 ArchSpec JSON。
  const archSpecUrl = params.get("archspec");
  let archSpec: string | null = null;
  if (archSpecUrl) {
    const response = await fetch(archSpecUrl);
    if (!response.ok) throw new Error(`读取 ArchSpec 失败:${archSpecUrl} (${response.status})`);
    archSpec = await response.text();
  }
  const archTomlUrl = params.get("archtoml");
  let archToml: string | null = null;
  if (archTomlUrl) {
    const response = await fetch(archTomlUrl);
    if (!response.ok) throw new Error(`读取 karta.arch.toml 失败:${archTomlUrl} (${response.status})`);
    archToml = await response.text();
    archSpec = JSON.stringify(parseArchSpec(archToml));
  }
  return WasmClient.load({
    graphUrl: params.get("graph") ?? undefined,
    manifestUrl: params.get("manifest") ?? undefined,
    archSpec,
    archToml,
    // `?src=<含 {path} 的 URL 模板>`：离线 WASM 从源站读源码（需源站允许 CORS）。
    sourceUrl: params.get("src"),
    // `?flowsnap=<url>`：CLI 产出的预构 ICFG 快照；缺省时 flow 视图走降级口径。
    flowSnapshotUrl: params.get("flowsnap"),
  });
}

export const DEFAULT_RELATIONS: Relation[] = [
  "calls",
  "references",
  "has_field",
  "imports",
  "implements",
  "inherits",
  "uses",
];
