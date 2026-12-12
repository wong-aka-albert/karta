import type {
  ArchDraft,
  ArchParams,
  ArchitectureView,
  AuditOverlay,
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
  DomainModelView,
  DomainParams,
  DsmParams,
  DsmSequencing,
  DsmView,
  EntryFlowView,
  EventBroker,
  EventChannelHealth,
  EventsParams,
  EventsView,
  FlowParams,
  GitDiff,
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
  TreemapView,
  ViewFilters,
} from "./types";
import { RemoteSource, normalizeSourceTemplate, unavailableSource } from "./remoteSource";
import { GraphWorkerClient, type GraphWorkerRuntime } from "./graphWorkerClient";
import type { GraphProjection } from "./graphProtocol";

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

  flow(params: FlowParams): Promise<EntryFlowView> {
    return this.request(`/api/view/flow?${queryString(params)}`);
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

  treemap(params: ViewFilters): Promise<TreemapView> {
    return this.request(`/api/view/treemap?${queryString(params)}`);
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

  gitDiff(): Promise<GitDiff> {
    return this.request(`/api/git-diff`);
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
  /** 远端源码 URL 模板（含 `{path}`，如 raw.githubusercontent 的文件地址）；缺省表示不接源码。 */
  sourceUrl?: string | null;
}

function parse<T>(text: string): T {
  return JSON.parse(text) as T;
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
    private readonly archSpec: string | null = null,
    sourceUrl: string | null = null,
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
    return new WasmClient(graph, options.archSpec ?? null, options.sourceUrl ?? null);
  }

  /** 发一次投影，解析 core 视图 JSON；worker 侧错误按原 `name`/`message` 冒泡。 */
  private async project<T>(projection: GraphProjection): Promise<T> {
    return parse<T>(await this.graph.request(projection));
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

  flow(params: FlowParams): Promise<EntryFlowView> {
    return this.project({
      method: "flow",
      entry: params.entry,
      options: JSON.stringify({
        filters: filtersOf(params),
        lane_granularity: params.granularity,
        max_depth: params.max_depth,
        max_steps: params.max_steps,
        max_nodes: params.max_nodes,
        max_visited: params.max_visited,
        collapse_same_lane: params.collapse_same_lane,
        collapse_fanout_over: params.collapse_fanout_over,
      }),
    });
  }

  domain(params: DomainParams): Promise<DomainModelView> {
    return this.project({
      method: "domain",
      options: JSON.stringify({
        filters: filtersOf(params),
        scope: params.scope,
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

  treemap(params: ViewFilters): Promise<TreemapView> {
    return this.project({ method: "treemap", options: JSON.stringify({ filters: params }) });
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
    const spec = specJson ?? this.archSpec;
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

  gitDiff(): Promise<GitDiff> {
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
  if (params.get("mode") !== "wasm") return new HttpBridgeClient();
  // `?archspec=<url>`:宿主用 `karta arch spec --out archspec.json` 导出的 ArchSpec JSON。
  const archSpecUrl = params.get("archspec");
  let archSpec: string | null = null;
  if (archSpecUrl) {
    const response = await fetch(archSpecUrl);
    if (!response.ok) throw new Error(`读取 ArchSpec 失败:${archSpecUrl} (${response.status})`);
    archSpec = await response.text();
  }
  return WasmClient.load({
    graphUrl: params.get("graph") ?? undefined,
    manifestUrl: params.get("manifest") ?? undefined,
    archSpec,
    // `?src=<含 {path} 的 URL 模板>`：离线 WASM 从源站读源码（需源站允许 CORS）。
    sourceUrl: params.get("src"),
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
