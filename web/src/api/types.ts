import type { ArchPatchPlan, ArchSpecJson, DomainAssignment } from "./archSpec";

export type Relation =
  | "contains"
  | "calls"
  | "references"
  | "has_field"
  | "imports"
  | "implements"
  | "inherits"
  | "uses"
  | "defines"
  | "manifest_dep"
  | "calls_endpoint"
  | "handled_by"
  | "reads_table"
  | "writes_table"
  | "foreign_key"
  | "publishes_event"
  | "subscribes_event";

/**
 * 边的作用域（Schema v3 `EdgeScope`）：生产 / 测试 / 仅类型 / 构建开发 / 生成代码。
 *
 * 默认过滤把 `type_only` 与 `build_dev` 挡在视图外，只有显式打开
 * [`ViewFilters.include_type_only`] / [`ViewFilters.include_build_dev`] 才纳入。
 */
export type EdgeScope = "production" | "test" | "type_only" | "build_dev" | "generated";

/**
 * 边的解析来源与静态可信度（Schema v3 `Provenance`），数值越高证据越精确。
 *
 * 视觉编码用它决定实线/虚线：`exact_compiler`/`contract_anchored`/`static_normalized`
 * 视为「高置信」；`heuristic_ast`/`speculative` 画虚线，避免把猜测当事实。
 */
export type Provenance =
  | "exact_compiler"
  | "contract_anchored"
  | "static_normalized"
  | "heuristic_ast"
  | "speculative";

/** 节点种类；契约视图的参与方节点使用与 Rust `NodeKind` 相同的序列化值。 */
export type NodeKind =
  | "file"
  | "module"
  | "function"
  | "method"
  | "struct"
  | "enum"
  | "trait"
  | "impl"
  | "type_alias"
  | "const"
  | "static"
  | "macro"
  | "api_endpoint"
  | "db_table"
  | "event_channel"
  | "unknown";

export type Confidence = "EXTRACTED" | "INFERRED";
/** 工作台当前可路由的 8 个一等视图。 */
export type ActiveViewKind =
  | "architecture"
  | "dsm"
  | "data_model"
  | "treemap"
  | "flow"
  | "butterfly"
  | "domain_governance"
  | "alignment";

/**
 * URL 中的扁平 `v=` 值：只接受八个活动视图。
 * 旧 `contracts` / `events` 深链由路由解析回落到统一 Flow。
 */
export type ViewKind = ActiveViewKind;
export type ContextSide = "inbound" | "focus" | "outbound";

export interface GraphNode {
  id: string;
  label: string;
  kind: string;
  file: string;
  line: number;
  end_line: number;
  signature?: string;
}

export interface SymbolHit extends GraphNode {
  score: number;
}

/** 路径端点目录树的按需层级；与 core `symbol_tree` 的 tagged enum 一致。 */
export type SymbolTreeEntry =
  | {
    entry_kind: "directory";
    id: string;
    label: string;
    path: string;
    file_count: number;
    symbol_count: number;
  }
  | {
    entry_kind: "file";
    id: string;
    label: string;
    path: string;
    symbol_count: number;
  }
  | (GraphNode & { entry_kind: "symbol" });

export interface SymbolTreeLevel {
  path: string | null;
  entries: SymbolTreeEntry[];
}

export interface PathEdge {
  src: string;
  dst: string;
  relation: Relation;
  confidence: Confidence;
  file?: string;
  line: number;
}

/** 邻域专用边：保留原始证据，同时唯一标识三栏中的两个卡片端点。 */
export interface ButterflyEdge extends PathEdge {
  src_side: ContextSide;
  dst_side: ContextSide;
}

export interface ViewFilters {
  hide_tests: boolean;
  extracted_only: boolean;
  relations: Relation[];
  /** 是否纳入只在类型检查期存在的边（`EdgeScope::TypeOnly`）；缺省 false。 */
  include_type_only?: boolean;
  /** 是否纳入构建脚本与开发依赖（`EdgeScope::BuildDev`）；缺省 false。 */
  include_build_dev?: boolean;
  /** 可选的最低来源精度（审计用）；缺省不限制。 */
  min_provenance?: Provenance;
}

/** 物理-逻辑 Alluvial 请求：过滤口径 + 可选目录作用域（`web` / `web/src`…）。 */
export interface AlignmentParams extends ViewFilters {
  scope?: string | null;
}

export interface ArchParams extends ViewFilters {
  expanded: string[];
  reduce: boolean;
  expand_cross: boolean;
  /** 目录作用域；null 表示全仓顶层分组。 */
  scope: string | null;
  /** 包含树口径：物理包/目录树或逻辑业务域树；缺省 physical。 */
  tree_mode?: HierarchyTreeMode;
  /** 是否内联最多 10 条证据样本；大仓缺省 false，靠 `evidence_ids` 按需下钻。 */
  inline_samples?: boolean;
}

/** 包含树口径；与 Rust `HierarchyTreeMode` 的 `snake_case` 序列化一致。 */
export type HierarchyTreeMode = "physical" | "logical_domain";

/**
 * 物理层级；与 Rust `PhysicalUnitKind` 的 `snake_case` 序列化一致。
 *
 * 老 bridge 的 `ArchNode` 不带该字段，因此视图里可选：缺省按 `kind` 推断。
 */
export type PhysicalUnitKind = "workspace" | "project" | "package" | "directory" | "file";

export interface ArchNode {
  id: string;
  label: string;
  path: string;
  kind: "group" | "directory" | "file";
  /** 物理树层级（Schema v3 `ArchNode.unit_kind`，总是存在）。 */
  unit_kind: PhysicalUnitKind;
  /** Martin 不稳定性 `I = Ce / (Ca + Ce)`；无度组件为 0（最稳定）。 */
  instability: number;
  parent?: string;
  expanded: boolean;
  file_count: number;
  directory_count: number;
  /** 展开该容器一层时新增的直接子节点数（直接子目录数 + 直属文件数）；文件节点为 0。 */
  direct_child_count: number;
  /**
   * 把该节点当作目录作用域时使用的**真实**目录前缀；文件节点为空串。
   *
   * `path` 是投影后的逻辑路径（顶层分组省略 `src/` 源码根，供 `expanded` 与 URL 使用），
   * `scope` 认的是磁盘上的真实目录，两者不能混用。
   */
  scope_path: string;
  symbol_count: number;
  loc: number;
  scc_id: number | null;
  topo_layer: number;
  has_cycle: boolean;
  in_degree: number;
  out_degree: number;
  is_test: boolean;
  file?: string;
}

export interface ArchEdge {
  src: string;
  dst: string;
  /** 显示用的引用条数（与 `raw_ref_count` 同口径，保留旧字段名）。 */
  ref_count: number;
  /** 不同有向文件对数。 */
  unique_file_pairs: number;
  /** 原始引用边数。 */
  raw_ref_count: number;
  /** 参与来源文件占来源容器文件数的比例。 */
  src_file_ratio: number;
  /** 参与目标文件占目标容器文件数的比例。 */
  dst_file_ratio: number;
  /** 代码/类型/清单/HTTP/事件/表通道计数（多通道折叠在同一条边里）。 */
  channel_counts: ArchChannelCounts;
  /** 最高来源精度。 */
  max_provenance: Provenance;
  /** 启发式推断（`INFERRED`）的引用边数；旧 Bridge 缺省视为 0。 */
  inferred_ref_count?: number;
  /** 测试 / 构建开发作用域的引用边数；旧 Bridge 缺省视为 0。 */
  test_ref_count?: number;
  /** MFAS 推荐优先拆除的低成本环边。 */
  mfas_break_recommended: boolean;
  /** 无损下钻使用的原始边 ID；后端在为空时省略。 */
  evidence_ids?: number[];
  relation_counts: Record<string, number>;
  sample_callsites: PathEdge[];
  is_feedback_cycle: boolean;
  is_transitive_redundant: boolean;
}

/** 跨边界通道计数；同一对容器的多通道依赖折叠在一条边中。 */
export interface ArchChannelCounts {
  code: number;
  type_only: number;
  manifest: number;
  http_rpc: number;
  event: number;
  shared_table: number;
}

/** 一条推荐的拆环边（`MfasBreakEdge`）。 */
export interface MfasBreakEdge {
  src: string;
  dst: string;
  /** 原始重构权重（milli 定点）。 */
  weight: number;
  /** 与 `weight` 等价的浮点成本。 */
  cost: number;
}

/** 容器级环的归因结论；`kind` 是判别字段。 */
export type CycleCause =
  | { kind: "container_tangle"; bridge_files: string[] }
  | { kind: "true_file_cycle"; file_scc_count: number };

/** 一个容器 SCC 的双层归因结果。 */
export interface SccAttribution {
  scc_id: number;
  containers: string[];
  cause: CycleCause;
}

/** 规范文件级依赖环（与 CLI/MCP cycles 共用后端判定）。 */
export interface FileCycle {
  node_ids: string[];
  files: string[];
}

/** Lakos 耦合指标（`ArchMetrics`）。 */
export interface ArchMetrics {
  ccd: number;
  acd: number;
  nccd: number;
}

export interface ArchitectureView {
  nodes: ArchNode[];
  edges: ArchEdge[];
  isolated_groups: ArchNode[];
  expanded_containers: string[];
  /** 回显归一化后的目录作用域；无作用域时省略。 */
  scope?: string | null;
  /** 全图 Lakos 耦合指标。 */
  metrics: ArchMetrics;
  /** 容器 SCC 的双层归因（`ContainerTangle` vs `TrueFileCycle`）。 */
  scc_attributions: SccAttribution[];
  /** 规范文件级依赖环；文件节点的 has_cycle 由它决定。 */
  file_cycles?: FileCycle[];
  /** 极小反馈弧集拆环建议。 */
  mfas_edges: MfasBreakEdge[];
}

export interface ContextNode {
  id: string;
  label: string;
  kind: string;
  file: string;
  line: number;
  end_line: number;
  signature?: string;
  parent_scope?: string;
  in_degree: number;
  out_degree: number;
  side: ContextSide;
  depth: number;
}

export interface CodeMapEntry {
  id: string;
  label: string;
  kind: string;
  file: string;
  line: number;
  degree: number;
}

export interface ButterflyParams extends ViewFilters {
  target: string | null;
  hops_in: number;
  hops_out: number;
  limit: number;
  type_only: boolean;
}

export interface ButterflyView {
  target: string | null;
  recommendations: CodeMapEntry[];
  nodes: ContextNode[];
  edges: ButterflyEdge[];
  truncated: boolean;
}

export interface PathParams {
  from: string;
  to: string;
  depth: number;
  limit: number;
  relations: Relation[];
}

export interface PathSubgraph {
  from: string;
  to: string;
  reachable: boolean;
  paths: string[][];
  nodes: GraphNode[];
  edges: PathEdge[];
  truncated: boolean;
}

/**
 * 业务流程与状态视图（`#v=flow`）的唯一统一载荷（Phase 3 / ADR-2）。
 *
 * 契约口径：字段一律 `snake_case`，与 Rust `BusinessFlowView` 的 serde 序列化逐字段一致；
 * 四种形态（横泳道 / 时序 / 决策树 / 副作用切片）**同源**读这一份载荷，
 * 不再有旧的 `EntryFlowView`（`lanes`/`steps`）平行通道。
 */
export type EntryKind =
  | "http_endpoint"
  | "rpc_endpoint"
  | "mcp_endpoint"
  | "event_channel"
  | "handler_pattern"
  | "binary_main"
  | "public_api_root";

/**
 * 分析口径：`full_icfg`（按需 CFG 全量）、`cached_snapshot`（预构 ICFG 快照）、
 * `degraded_summary_only`（无 CFG/快照，仅管道 + 副作用摘要）。降级绝不静默。
 */
export type FlowAnalysisMode = "full_icfg" | "cached_snapshot" | "degraded_summary_only";

/** 请求管道七槽位；顺序即真实执行序。 */
export type PipelineSlot =
  | "pre_routing"
  | "route_match"
  | "pre_guard"
  | "pre_transform"
  | "handler_core"
  | "post_transform"
  | "teardown_and_async";

/** 泳道：固定四条水平带（Client → Middleware → Domain → DataCache）。 */
export type FlowLane = "client" | "middleware" | "domain" | "data_cache";

/** 副作用模态：必经 / 可能。 */
export type EffectModality = "must" | "may";

/**
 * 副作用提交状态：待定 / 已提交 / 已回滚。
 *
 * `rolled_back` 只对同一物理事务内且未 `tx_escaped` 的写入成立；
 * 回滚路径上仍提交的缓存写/非 Outbox 事件用 `consistency_risk` 标红。
 */
export type EffectStatus = "pending" | "committed" | "rolled_back";

/** 多态/DI 消歧等级（Phase 4 的 `exact_compiler` 先占位）。 */
export type DispatchProvenance =
  | "exact_compiler"
  | "di_container_bound"
  | "local_type_inferred"
  | "rta_instantiated"
  | "unresolved_dynamic";

/** 一次状态变更（DB / 缓存 / MQ / 外部 HTTP / 内存上下文）。 */
export interface FlowEffect {
  /** 副作用类别（Rust `EffectKind`，snake_case）：`db_read` / `db_write` / `tx_begin` /
   *  `tx_commit` / `tx_rollback` / `tx_savepoint` / `cache_read` / `cache_write` /
   *  `cache_invalidate` / `event_emit` / `external_read` / `external_write` / `state_mut`。 */
  kind: string;
  /** 池化资源名（表名 / topic / 缓存键前缀 / 外部目标 / 上下文键）。 */
  resource: string;
  modality: EffectModality;
  status: EffectStatus;
  /** 写操作绑定的执行器逃逸事务（例如 `sqlx` 里对 `&pool` 而非 `&mut *tx` 写入）。 */
  tx_escaped: boolean;
  transactional_outbox: boolean;
  idempotent: boolean;
  /**
   * Spring 等声明式事务传播行为（Rust `TxPropagation`，snake_case）。
   *
   * 前端当前只做展示性透传（回滚抵消已由 core 结算进 `status`），因此可选：
   * 老快照没有该字段时按 `none` 理解。
   */
  propagation?: string;
  /** 回滚路径上仍已提交时的一致性预警文案；无风险为 null。 */
  consistency_risk: string | null;
  /** 声明式事务（Spring `@Transactional`）的 `rollbackFor` 规则（简单类名，可选）。 */
  rollback_for?: string[];
  /** 声明式事务的 `noRollbackFor` 规则（优先级高于 `rollback_for`，可选）。 */
  no_rollback_for?: string[];
  /** 受检异常默认提交（Spring 语义）；老快照缺省按 false 理解。 */
  checked_exception_commits?: boolean;
  /** 方法正常返回时由事务代理提交；老快照缺省按 false 理解。 */
  auto_commit_on_return?: boolean;
}

/** 管道中的一个中间件/处理器步骤。 */
export interface PipelineStep {
  id: string;
  label: string;
  /** 槽位内执行序（小的先执行）。 */
  order: number;
  file: string;
  line: number;
  /** 框架家族标签（`axum` / `gin` / `spring` / `fastapi` / `ts_client`）。 */
  framework: string;
  /** 中间件续体点行号（`next.run` / `c.Next` / `chain.doFilter` / `call_next` / `yield`）；无续体为 null。 */
  continuation_line: number | null;
  /** 该步骤短路时直接产生的 HTTP 状态码（`c.AbortWithStatus(401)` / `raise HTTPException`）。 */
  abort_status: number | null;
  /** 短路是否必须由上游守卫检查（Gin `c.Abort()` 不自动 return）。 */
  abort_requires_guard: boolean;
  /** 处理器抛异常时该步骤的后置段被完全跳过（Spring `postHandle`）。 */
  skips_post_on_exception: boolean;
  /** 后置段在响应发送之后执行（FastAPI `scope="request"` 的 `yield` 清理）。 */
  after_response: boolean;
  /** 只对命中已注册路由的请求生效（Axum `route_layer`，404 不经过）。 */
  matched_routes_only: boolean;
}

/** 一个槽位下的有序步骤。 */
export interface PipelineStage {
  slot: PipelineSlot;
  steps: PipelineStep[];
}

/**
 * 异常 → HTTP 状态码映射（Rust `ExceptionMapping`，字段逐字对齐 `pipeline.rs`）。
 */
export interface ExceptionMapping {
  /** 端点级映射的作用域；null 表示全局/未知。 */
  endpoint_id: string | null;
  handler_id: string | null;
  /** 异常类型（Java 全限定名 / Python 类名 / Rust 错误类型）。 */
  error_type: string;
  http_status: number;
  /** 映射到响应的处理方（`@RestControllerAdvice` 方法 / `IntoResponse` 实现）。 */
  handler: string;
  priority: number;
  /** 是否全局映射（框架级异常处理器）。 */
  global: boolean;
  file: string;
  line: number;
}

/**
 * 前端 HTTP 客户端拦截器事实（Rust `ClientInterceptorFact`）。
 */
export interface ClientInterceptorFact {
  /** 客户端实例名（`axios.create` 变量 / 封装 fetch 的函数名）。 */
  client: string;
  owner_fn: string | null;
  endpoint_id: string | null;
  slot: PipelineSlot;
  interceptor: string;
  /** 响应拦截器直接拒绝的状态码（如 401 刷新 Token）。 */
  rejected_status: number | null;
  file: string;
  line: number;
  order: number;
}

/** 七槽位请求管道 IR：入口 → 有序中间件/处理器 → 异常映射 → 前端拦截器。 */
export interface RequestPipelineIr {
  entry_id: string;
  handler_ids: string[];
  stages: PipelineStage[];
  exceptions: ExceptionMapping[];
  frontend_clients: ClientInterceptorFact[];
}

/** ICFG 节点（扁平，无泳道父容器：泳道只是 `lane` 标签）。 */
export interface BusinessFlowNode {
  id: string;
  label: string;
  kind: string;
  lane: FlowLane;
  /** 对应图内符号 ID；纯合成节点（早退胶囊/汇合点）为 null。 */
  fn_id: string | null;
  file: string;
  line: number;
  /** 分支谓词（`cache_hit?` / `user_found?`）；非分支节点为 null。 */
  predicate: string | null;
  /** 早退胶囊的状态码；非早退为 null。 */
  http_status: number | null;
  effects: FlowEffect[];
  is_back_edge: boolean;
  /** 纯工具/胶水函数折叠点（`EffectSummaryTable.is_pure_utility`）。 */
  folded_pure: boolean;
  dispatch_provenance: DispatchProvenance | null;
  /** 早退/异常出口抛出的异常类型（`IOException` 等）；老快照缺省按 null 理解。 */
  exception_type?: string | null;
  /** 可按需展开的被调函数稳定 ID；None 表示不可继续展开。 */
  expand_target?: string | null;
  /** 所有可达路径唯一归属的事务 `TxBegin` 节点 ID。 */
  tx_scope?: string | null;
  /** 语义压缩合并的原始节点位置列表。 */
  merged_spans?: FlowMergedSpan[];
}

export interface FlowMergedSpan {
  id: string;
  label: string;
  file: string;
  line: number;
}

/** ICFG 边。 */
export interface BusinessFlowEdge {
  src: string;
  dst: string;
  /** `call` / `return` / `branch` / `exception` / `loop_back` / `dispatch` / `pipeline`。 */
  kind: string;
  label: string | null;
  is_back_edge: boolean;
  /** 汇合点复用：非空时该分支在此节点收敛，不再复制后续子图。 */
  converges_to: string | null;
}

/** 决策树节点（折叠结构，汇合用 `converges_to` 引用而不是复制）。 */
export interface DecisionTreeNode {
  id: string;
  label: string;
  kind: string;
  guard: string | null;
  effects: FlowEffect[];
  children: DecisionTreeNode[];
  converges_to: string | null;
  http_status: number | null;
}

/** 时序事件（`PrePhase`/`PostPhase` 洋葱序 + 事务区间带派生）。 */
export interface SequenceEvent {
  index: number;
  src: string;
  dst: string;
  label: string;
  lane: FlowLane;
  phase: "pre" | "post" | "action" | "teardown";
  file: string;
  line: number;
  tx_begin: boolean;
  tx_end: boolean;
  effects: FlowEffect[];
}

/** 早退锚点：后支配链上最近且失败边唯一指向该错误的守卫。 */
export interface EarlyExitAnchor {
  node_id: string;
  hops: number;
  label: string;
}

/** Outcome Matrix 一行：一个可达终态及其守卫 DNF、副作用签名与跨终态差异。 */
export interface OutcomeRow {
  id: string;
  http_status: number;
  outcome_label: string;
  is_early_exit: boolean;
  /** DNF：外层是析取，内层是合取。 */
  guards: string[][];
  effect_signature: string;
  effects: FlowEffect[];
  early_exit_anchor: EarlyExitAnchor | null;
  path_node_ids: string[];
  reads: string[];
  writes: string[];
  differences: string[];
}

/** 统一业务流载荷（Rust `BusinessFlowView`）。 */
export interface BusinessFlowView {
  analysis_mode: FlowAnalysisMode;
  entry: EntryCandidate | null;
  candidates: EntryCandidate[];
  pipeline: RequestPipelineIr;
  icfg_nodes: BusinessFlowNode[];
  icfg_edges: BusinessFlowEdge[];
  sequence_events: SequenceEvent[];
  decision_tree: DecisionTreeNode[];
  side_effect_slice: { nodes: BusinessFlowNode[]; edges: BusinessFlowEdge[] };
  outcomes: OutcomeRow[];
  truncated: boolean;
  truncate_reason: string | null;
  upgrade_hint: string | null;
  source_stale_warning: string | null;
  /** 独立核心任务 Top 50（已剔除 Contracts handler / Events 参与方）。 */
  tasks?: EntryCandidate[];
  task_total?: number;
  task_truncated?: boolean;
  /** 规范入口 ID → 风险位；覆盖全部 Contracts endpoint 与核心任务。 */
  entry_risks?: Record<string, EntryRiskFlags>;
}

export interface EntryRiskFlags {
  has_write_effect: boolean;
  has_consistency_risk: boolean;
}

/** Native 预构的离线业务流快照包。 */
export interface FlowSnapshotBundle {
  schema: number;
  views: Record<string, BusinessFlowView>;
}

/**
 * 业务流查询参数（Bridge `GET /api/view/flow` / WASM `flow(entry, options)`）。
 *
 * `include_callers`：入口为 `ApiEndpoint` 时把前端 `calls_endpoint` 发起函数
 * （含请求/响应拦截器）串到链路最前面；`show_pure`：是否保留被折叠的纯工具节点。
 */
export interface FlowParams extends ViewFilters {
  entry: string | null;
  max_depth: number;
  max_nodes: number;
  include_callers: boolean;
  show_pure: boolean;
  /** 当前按需展开的被调函数稳定 ID（非 URL 持久状态）。 */
  expanded?: string[];
}

export interface EntryCandidate {
  id: string;
  label: string;
  kind: string;
  entry_kind: EntryKind;
  file: string;
  line: number;
  group: string;
  signature?: string;
  reachable_groups: number;
  out_degree: number;
  has_write_effect?: boolean;
  has_consistency_risk?: boolean;
}

export type DomainRole = "port" | "adapter" | "state_enum" | "alias" | "entity";
export type DomainEdgeKind = "has_field" | "implements" | "inherits" | "references" | "calls";

export interface DomainParams extends ViewFilters {
  scope: string | null;
  /** 业务域 L2 文件卡片原地展开：精确文件列表；仅返回这些文件的类型/入口符号/结构边。 */
  files?: string[];
  limit: number;
  hide_isolated: boolean;
  hide_scaffolding: boolean;
  include_signature_refs: boolean;
}

export interface DomainContainer {
  id: string;
  label: string;
  path: string;
  type_count: number;
}

export interface DomainTypeNode {
  id: string;
  label: string;
  kind: string;
  role: DomainRole;
  container_id: string;
  file: string;
  line: number;
  end_line: number;
  signature?: string;
  group: string;
  method_count: number;
  sample_methods: string[];
  field_out_count: number;
  impl_count: number;
  in_degree: number;
  out_degree: number;
  is_external_to_scope: boolean;
}

export interface DomainEdge {
  src: string;
  dst: string;
  kind: DomainEdgeKind;
  count: number;
  confidence: Confidence;
  sample_locations: PathEdge[];
}

export interface DomainFileSymbol {
  id: string;
  label: string;
  kind: NodeKind;
  file: string;
  line: number;
  end_line: number;
  signature?: string;
  is_entry: boolean;
  /** 参与同域跨文件连线（私有函数也可能带此标记并保留在展开容器里）。 */
  is_cross_file?: boolean;
}

export interface DomainFileSymbolGroup {
  file: string;
  symbols: DomainFileSymbol[];
  total: number;
  truncated: boolean;
}

/** `/api/view/domains` 随投影下发的单文件展开数据：类型卡片 + 入口/跨文件关键符号 + 折叠计数。 */
export interface DomainFileSymbols {
  file: string;
  types: DomainTypeNode[];
  type_total: number;
  types_truncated: boolean;
  symbols: DomainFileSymbol[];
  /** 满足入口/跨文件条件的可见符号总数（预算截断前）。 */
  symbol_total: number;
  symbols_truncated: boolean;
  /** 默认折叠的其余内部符号数（纯内部 helper + 超预算项），只画容器底部一行摘要。 */
  hidden_symbol_count?: number;
}

export interface DomainModelView {
  scope: string | null;
  /** L3 业务域类型模型：实际生效的业务域 ID；目录作用域或全仓核心时缺省。 */
  domain_id?: string | null;
  containers: DomainContainer[];
  nodes: DomainTypeNode[];
  edges: DomainEdge[];
  /** 仅 `files` 展开投影返回：每个文件的关键入口符号。 */
  file_symbols?: DomainFileSymbolGroup[];
  isolated_types: AuditSymbol[];
  truncated: boolean;
  total_type_count: number;
  fallback_from_references: boolean;
}

export type DsmGranularity = "package" | "group" | "directory" | "file";

/** 行列排序策略；与 Rust `DsmSequencing` 的 `snake_case` 序列化一致。 */
export type DsmSequencing = "component_partition" | "aeap_banding" | "alap_banding";

/** 单元格方向/可达性语义；与 Rust `DsmDirection` 一致。 */
export type DsmDirection = "col_uses_row" | "row_uses_col" | "mutual" | "indirect_reachable";

export interface DsmParams extends ViewFilters {
  granularity: DsmGranularity;
  /** 目录作用域；null 表示全仓。 */
  scope: string | null;
  limit: number;
  /** Lattix 分区 / AEAP / ALAP 排序；缺省 `component_partition`。 */
  sequencing?: DsmSequencing;
  /** 是否补充传递闭包可达格；缺省 false。 */
  indirect?: boolean;
}

export interface DsmItem {
  id: string;
  label: string;
  path: string;
  kind: "group" | "directory" | "file";
  file_count: number;
  symbol_count: number;
  loc: number;
  scc_id: number | null;
  topo_layer: number;
  is_cycle: boolean;
}

export interface DsmCell {
  row: number;
  column: number;
  count: number;
  is_cycle: boolean;
  in_upper_triangle: boolean;
  sample_callsites: PathEdge[];
  /** 方向/互依/间接可达语义（`uses_direction`，DSM 着色的唯一依据）。 */
  uses_direction: DsmDirection;
  /** 是否为 MFAS 推荐拆环格。 */
  mfas_recommended: boolean;
  /** 不同有向文件对数。 */
  unique_file_pairs: number;
  /** 直接证据的最高来源精度。 */
  max_provenance: Provenance;
  /** 无损下钻使用的原始边 ID；间接格为空，后端省略该字段。 */
  evidence_ids?: number[];
}

export interface DsmView {
  items: DsmItem[];
  cells: DsmCell[];
  cycle_blocks: { scc_id: number; start: number; end: number; items: string[] }[];
  truncated: boolean;
  /** 截断前的分组/文件总数；truncated 时工具栏据此写出「已显示 N / 总数」。 */
  total_items: number;
  /** 回显归一化后的目录作用域；无作用域时省略。 */
  scope?: string | null;
  /** 实际排序模式。 */
  sequencing: DsmSequencing;
  /** 是否包含传递闭包。 */
  indirect: boolean;
  /** 供单元格角标与局部拓扑共用的拆环建议。 */
  mfas_edges: MfasBreakEdge[];
}

/** 文件级业务域边界角色；与 `DomainBoundaryRole` 的 serde snake_case 对齐。 */
export type DomainBoundaryRole = "entrypoint" | "exported_api" | "data_access" | "internal";
export type DomainProvenanceTier =
  | "explicit_rule"
  | "anchor_direct"
  | "multi_signal_consensus"
  | "single_signal_propagated"
  | "unsupervised_cluster";
export type DomainSignalKind = "struct" | "anchor" | "lexical" | "cochange" | "p0";
export type DomainDockId = "shared_kernel" | "shared_contract" | "infra" | "unassigned";

export interface DomainEvidence {
  file: string;
  line: number;
  label?: string;
  target?: string;
  kind?: string;
}

export interface DomainSignalBreakdown {
  kind: DomainSignalKind;
  /** 行归一化后的贡献，0..=1。 */
  contribution: number;
  /** Top-3 表/路由/引用/词元/共变短哈希等可审计依据。 */
  evidence: string[];
}

export interface DomainFile {
  file: string;
  domain_id: string;
  domain_label?: string;
  boundary_role: DomainBoundaryRole;
  confidence: number;
  entropy: number;
  churn_score: number;
  revision_count: number;
  loc: number;
  margin: number;
  secondary_domain?: string | null;
  provenance_tier: DomainProvenanceTier;
  conflict: boolean;
  signals: DomainSignalBreakdown[];
  secondary_roles: string[];
  encapsulation_leak: boolean;
  leak_evidence: DomainEvidence[];
  mixed_direct_db_access: boolean;
  /** 标准同包纯入口门面：只声明/重导出同包实现，绑定所属物理包，不计入错放率。 */
  is_pure_facade?: boolean;
  line?: number;
}

/** audit_queue 直接携带完整文件归属，避免前端再发一次文件查询。 */
export interface DomainAuditItem extends DomainFile {
  reasons?: string[];
}

export interface DomainGovernanceDomain {
  id: string;
  label: string;
  kind: "closed" | "open";
  /** 可选父域 ID；缺省为顶层域。 */
  parent?: string | null;
  file_count: number;
  loc: number;
  files: DomainFile[];
  smells: string[];
  instability?: number;
}

export interface DomainDockGroup {
  id: DomainDockId;
  label: string;
  files: DomainFile[];
}

export interface DomainGovernanceMetrics {
  v_measure: number;
  homogeneity: number;
  completeness: number;
  mean_dos: number;
  mean_dof: number;
  directory_purity: number;
}

export interface DomainGovernanceEdge {
  src: string;
  dst: string;
  state: ReflexionState;
  ref_count: number;
  /** 不同的「来源文件 → 目标文件」组数（用于统一边悬停提示）。 */
  unique_file_pairs?: number;
  /** 原始引用按关系类型计数（calls / imports / references …）。 */
  relation_counts?: Record<string, number>;
  /** 启发式推断引用数（统一悬停定性提示用）。 */
  inferred_ref_count?: number;
  /** 测试 / 构建开发作用域引用数。 */
  test_ref_count?: number;
  sample_callsites: PathEdge[];
  reason?: string;
}

/**
 * 域内文件级耦合；后端从真实依赖聚合。
 *
 * `boundary_violation` 由 core 按四角色列顺序判定：逆向或跨列跳级（如 Entrypoint→DataAccess）
 * 为 true；`relations` 是关系类型分布，`inferred_ref_count` / `test_ref_count` 供悬停提示判事实。
 */
export interface DomainFileEdge {
  src: string;
  dst: string;
  ref_count: number;
  relations?: Record<string, number>;
  boundary_violation?: boolean;
  inferred_ref_count?: number;
  test_ref_count?: number;
  sample_callsites?: PathEdge[];
}

export interface DomainGovernanceView {
  domains: DomainGovernanceDomain[];
  dock: DomainDockGroup[];
  edges: DomainGovernanceEdge[];
  /** 域内文件级边；缺省表示后端尚未提供，UI 不据此补画箭头。 */
  file_edges?: DomainFileEdge[];
  /** 单文件原地展开数据：类型（含 DDD 角色）+ 关键入口符号，随 domains 一次下发。 */
  file_symbols?: DomainFileSymbols[];
  /** 已展开文件内部符号级边（字段/实现/继承/引用/调用），精准落在内部节点之间。 */
  symbol_edges?: DomainEdge[];
  audit_queue: DomainAuditItem[];
  metrics: DomainGovernanceMetrics;
  /** Bridge 可在同一次响应叠加当前规则的四态反射；旧快照允许缺省。 */
  reflexion?: ReflexionView | null;
  warnings: string[];
  truncated: boolean;
}

export interface DomainAlignmentNode {
  id: string;
  label: string;
  /** 全局为 package/top_dir；按 scope 下钻后为 directory/file；右列为逻辑域或 Dock。 */
  kind: "package" | "top_dir" | "directory" | "file" | "domain" | DomainDockId;
  file_count: number;
  loc: number;
}

export interface AlignmentRibbon {
  left_id: string;
  right_id: string;
  file_count: number;
  loc: number;
  /** 仅表示真错放：非门面、同包内聚弱且外部业务耦合集中在当前逻辑域。 */
  is_misplaced: boolean;
  /** 真错放文件数（k/n 的 k）；旧后端缺省时回退为 is_misplaced ? file_count : 0。 */
  misplaced_file_count?: number;
  /** 同包纯入口门面文件数：绑定所属物理包，不计入错放率。 */
  facade_file_count?: number;
  /** 非门面、外部入边覆盖 ≥3 个业务域的 shared_kernel 热点文件数；中性展示，不计入错放率。 */
  shared_hotspot_file_count?: number;
  /** 后端按真错放、共享热点、同包门面、正常文件的顺序给出最多 5 个样本。 */
  sample_files: string[];
}

export interface DomainAlignmentView {
  /** 当前目录作用域；null 表示全局顶层口径。旧后端缺省时按全局处理。 */
  scope?: string | null;
  left_nodes: DomainAlignmentNode[];
  right_nodes: DomainAlignmentNode[];
  ribbons: AlignmentRibbon[];
  /** 同包纯入口门面文件总数（不计入错放率）；旧后端缺省按 0。 */
  facade_file_count?: number;
  /** 共享内核热点文件总数（不计入错放率，单独展示为“共享 N 文件”）；旧后端缺省按 0。 */
  shared_hotspot_file_count?: number;
  v_measure: number;
  homogeneity: number;
  completeness: number;
  mean_dos: number;
  mean_dof: number;
  directory_purity: number;
}

export interface ArchSpecResponse {
  toml: string;
  spec: ArchSpecJson;
  sha256: string;
  writable: boolean;
}

export interface ArchDiffPreview {
  diff: string;
  next_toml: string;
  /** 当前原文 ETag，PUT 必须用它做 If-Match，而不是 next_toml 的哈希。 */
  sha256: string;
  /** Bridge 若先行 MDL 压缩可回显实际补丁，便于审计。 */
  patch?: ArchPatchPlan;
}

export interface ApplyArchResult {
  sha256: string;
  bytes: number;
  spec: ArchSpecJson;
}

export type TreemapMode = "physical" | "logical";
export interface TreemapParams extends ViewFilters {
  mode?: TreemapMode;
}

export interface TreemapNode {
  id: string;
  label: string;
  path: string;
  kind: "directory" | "file";
  children: TreemapNode[];
  loc: number;
  symbol_count: number;
  cross_coupling: number;
  unresolved_count: number;
  isolated_symbol_count: number;
  file?: string;
  /** Phase 2 双视角叶子元数据；旧 physical 快照可全部缺省。 */
  domain_id?: string | null;
  domain_label?: string | null;
  confidence?: number;
  entropy?: number;
  churn_score?: number;
  revision_count?: number;
  boundary_role?: DomainBoundaryRole;
  encapsulation_leak?: boolean;
}

export interface TreemapView {
  roots: TreemapNode[];
  total_files: number;
  total_loc: number;
  truncated: boolean;
  mode?: TreemapMode;
}

/** 契约协议；与 Rust `ContractProtocol` 的 `snake_case` 序列化一致。 */
export type ContractProtocol = "http" | "rpc" | "mcp";
export type ContractHealth = "connected" | "dangling_client" | "orphan_server";
export type ContractSide = "client" | "server";
export type ContractGroupBy = "domain" | "route_file" | "path" | "table";
export type ContractSignalFilter =
  | "dangling"
  | "read_write"
  | "overlap"
  | "cross_domain"
  | "unused"
  | "deprecated";
export type ContractDisplay = "overview" | "group" | "endpoint";

/** Bridge 查询串与 core `ContractOptions` 的扁平前端投影。 */
export interface ContractParams extends ViewFilters {
  protocols: ContractProtocol[];
  health: ContractHealth[];
  scope: string | null;
  path_prefix: string | null;
  group_by: ContractGroupBy;
  signal: ContractSignalFilter | null;
  group: string | null;
  limit: number;
}

export interface ContractSummary {
  total_endpoints: number;
  connected_count: number;
  dangling_client_count: number;
  orphan_server_count: number;
}

export interface ContractContainer {
  id: string;
  label: string;
  path: string;
  endpoint_count: number;
  party_count: number;
}

export interface ContractGroupSignalCounts {
  dangling: number;
  read_write: number;
  overlap: number;
  cross_domain: number;
  deprecated: number;
}

export interface ContractGroupCard {
  id: string;
  label: string;
  protocol: ContractProtocol | null;
  prefix: string;
  domain_id: string | null;
  route_files: string[];
  tables: string[];
  signal_counts: ContractGroupSignalCounts;
  summary: ContractSummary;
}

/** 调用方模块 → 分组 / 分组 → 处理方模块，两个方向分别计数。 */
export interface ContractGroupEdge {
  src_container_id: string | null;
  group_id: string;
  dst_container_id: string | null;
  call_count: number;
  handler_count: number;
  dangling_count: number;
}

/** 契约类型在 handler 签名中的静态位置语义；无法判定时保持 `reference`，不按名字猜测。 */
export type ContractTypeRole = "request" | "response" | "error" | "reference";

/** 结构化端口的传输/位置来源；由后端签名语法确定，前端不再拆解签名。 */
export type ContractPortSource =
  | "path"
  | "query"
  | "json"
  | "form"
  | "multipart"
  | "header"
  | "param"
  | "response"
  | "html"
  | "error";

/** 一个可直接渲染的输入/输出/错误端口。 */
export interface ContractPort {
  binding: string | null;
  source: ContractPortSource;
  /** 去掉显式传输外壳后的类型；无泛型裸类型保留原文（如 `&Query`）。 */
  type_text: string;
  /** 参数或返回位置上的原始类型文本。 */
  raw_type: string;
  /** 最终保留的真实 DTO 节点；内部类型、未知类型与多义未决引用为 `null`。 */
  dto_id: string | null;
}

/** 一个 handler 的完整契约端口；多处理方之间不混合参数顺序。 */
export interface ContractHandlerPorts {
  signature: string;
  handler_name: string;
  structured: boolean;
  inputs: ContractPort[];
  outputs: ContractPort[];
  errors: ContractPort[];
}

export interface ContractTypeRef {
  id: string;
  label: string;
  kind: NodeKind;
  file: string;
  line: number;
  role: ContractTypeRole;
  summary: string | null;
}

export interface ContractResourceEffect {
  resource: string;
  modality: EffectModality;
}

export interface ContractEffectProfile {
  reads_tables: ContractResourceEffect[];
  writes_tables: ContractResourceEffect[];
  emits_events: ContractResourceEffect[];
  external_calls: ContractResourceEffect[];
  is_pure_utility: boolean;
}

export interface ContractDomainDrift {
  source_domain: string;
  target_domain: string;
  resource: string;
  relation: Relation;
}

export interface ContractOverlap {
  endpoint_id: string;
  label: string;
  shared_tables: string[];
  shared_calls: string[];
  shared_types: string[];
  jaccard_bps: number;
}

export interface ContractSignals {
  dangling_client: boolean;
  zero_in_repo_callers: boolean;
  zero_test_refs: boolean;
  no_downstream_effects: boolean;
  read_method_has_write_effect: EffectModality | null;
  cross_domain_drift: ContractDomainDrift[];
  similar_endpoints: ContractOverlap[];
}

export type ContractFlowRole =
  | "caller"
  | "endpoint"
  | "handler"
  | "dto"
  | "service"
  | "table"
  | "event"
  | "external"
  | "resource";

export interface ContractFlowNode {
  id: string;
  label: string;
  kind: NodeKind;
  role: ContractFlowRole;
  file: string;
  line: number;
  signature?: string | null;
  /** 仅真实测试引用者（EdgeScope::Test 的调用来源）为 true；其余节点一律 false。 */
  is_test: boolean;
}

/** 一条真实边在源码中的触发位置；聚合边保留全部去重后的证据行。 */
export interface ContractFlowOccurrence {
  file: string | null;
  line: number;
}

export interface ContractFlowEdge {
  src: string;
  dst: string;
  relation: Relation;
  confidence: Confidence;
  file?: string;
  line: number;
  effect: FlowEffect["kind"] | null;
  modality: EffectModality | null;
  /** 聚合到本边的真实触发行数；无源码位置的合成 effect 边至少为 1。 */
  call_count: number;
  /** 全部真实触发行（按 file/line 稳定排序去重）。 */
  occurrences: ContractFlowOccurrence[];
  /** 仅 endpoint→DTO 语义边携带入参/返回/错误/引用角色，其余边为 null。 */
  contract_role: ContractTypeRole | null;
}

export interface ContractLocalFlow {
  nodes: ContractFlowNode[];
  edges: ContractFlowEdge[];
}

/** 单接口四维档案与局部流向所需的完整证据。 */
export interface ContractEndpointCard {
  id: string;
  protocol: ContractProtocol;
  method?: string;
  path: string;
  label: string;
  health: ContractHealth;
  file: string;
  line: number;
  signature?: string;
  caller_count: number;
  handler_count: number;
  domain_id: string | null;
  handler_signatures: string[];
  /**
   * 后端一次解析得到的结构化端口；主卡、DTO 链接与请求边 binding 共用这一事实源。
   *
   * 真实后端总会输出该字段；旧合成夹具缺省（或为空且仍有 raw 签名）时前端只诚实展示 raw 签名，
   * 绝不自行解析签名或猜测端口。
   */
  handler_ports?: ContractHandlerPorts[];
  referenced_types: ContractTypeRef[];
  test_caller_count: number;
  effects: ContractEffectProfile;
  signals: ContractSignals;
  deprecated: boolean;
  doc: string | null;
  group_ids?: string[];
  flow: ContractLocalFlow;
}

export interface ContractPartyNode {
  side: ContractSide;
  container_id: string;
  id: string;
  label: string;
  kind: NodeKind;
  file: string;
  line: number;
  signature?: string | null;
}

export interface ContractEdge {
  src: string;
  dst: string;
  relation: Relation;
  confidence: Confidence;
  file?: string;
  line: number;
}

export interface ContractsView {
  summary: ContractSummary;
  client_groups: ContractContainer[];
  server_groups: ContractContainer[];
  groups: ContractGroupCard[];
  group_edges: ContractGroupEdge[];
  endpoints: ContractEndpointCard[];
  parties: ContractPartyNode[];
  edges: ContractEdge[];
  truncated: boolean;
  total_count: number;
}

/** 兼容旧 Bridge 的内部投影模式；v2 前端状态不再暴露该切刀。 */
export type DataViewMode = "ownership" | "erd";

/** 数据模型层级：L1 全景 / L3 单表解剖图（无 L2）。 */
export type DataDisplay = "overview" | "table";
/** L1 全景色：资产网格 / 纯表骨架关系图。 */

/** 数据模型边类型：读写、显式关系与业务协同。 */
export type DataModelRelation =
  | "reads_table"
  | "writes_table"
  | "foreign_key"
  | "sql_join"
  | "co_transaction"
  | "co_access";

/** 结构化列（真实 schema 抽取）。 */
export interface DataColumn {
  name: string;
  ty: string;
  primary_key: boolean;
  foreign_key: boolean;
}

/** 业务协同边触发函数证据。 */
export interface DataEdgeEvidence {
  function: string;
  label?: string;
  file?: string;
  line: number;
}

/**
 * 一张表的所有权结论；与 Rust `TableOwnershipStatus` 一致。
 *
 * 优先级：`implicit_only` > `shared_write` > `single_owner` > `read_only`。
 * 隐式表同时被多域共写时状态是 `implicit_only`，但 `DataTableNode.is_shared_write`
 * 仍为真、`writer_groups` 仍完整 —— 两个风险必须同屏，不能因枚举优先级丢一个。
 */
export type TableOwnershipStatus =
  | "single_owner"
  | "read_only"
  | "shared_write"
  | "implicit_only";

/** 读/写方所在的一侧。 */
export type DataPartySide = "reader" | "writer";

/**
 * 数据模型查询参数。
 *
 * 扁平字段对应 Bridge 的 `GET /api/view/data` 查询串；WASM 侧把它们组装成
 * core `DataModelOptions` 的 `{ filters, mode, focus_table, scope, shared_writes_only,
 * erd_hops, limit }`。
 */
export interface DataModelParams extends ViewFilters {
  mode: DataViewMode;
  /** 焦点表（`table:orders` 或 `orders`）；Erd 未指定时由 core 确定性自动选。 */
  focus_table: string | null;
  /** 作用域前缀（匹配表定义位置或读/写方位置）。 */
  scope: string | null;
  /** 只保留被 2 个及以上顶层分组共写的表。 */
  shared_writes_only: boolean;
  /** Erd 外键展开跳数（core 收敛到 1..=2，默认 1）。 */
  erd_hops: number;
  /** 表节点预算（core 收敛到 10..=200，默认 80）。 */
  limit: number;
}

/** 数据模型汇总（过滤后、限量前口径）。 */
export interface DataModelSummary {
  total_tables: number;
  shared_write_count: number;
  implicit_count: number;
  single_owner_count: number;
  read_only_count: number;
  foreign_key_count: number;
  sql_join_count?: number;
  co_transaction_count?: number;
  co_access_count?: number;
}

/** 业务模块复合容器（由真实读/写参与方按顶层分组聚合）。 */
export interface DataContainer {
  id: string;
  label: string;
  path: string;
  table_count: number;
  read_table_count: number;
  write_table_count: number;
  shared_write_count: number;
  party_count: number;
}

/** 一张数据表卡片。 */
export interface DataTableNode {
  id: string;
  /** 规范化后的物理表名。 */
  label: string;
  ownership_status: TableOwnershipStatus;
  /** 表定义（隐式表为占位物化处）所在文件。 */
  file: string;
  line: number;
  /** 节点签名；隐式表保留 `implicit_table`。 */
  signature?: string;
  /** 列摘要；隐式表没有真实 DDL，因此缺省。 */
  columns_summary?: string;
  /** 结构化列；隐式表恒为空。 */
  columns?: DataColumn[];
  /** 真实已知列总数（结构化列可能只保留前 20 列）。 */
  column_count?: number;
  /** 代码里有读写但仓库无 DDL/ORM 定义。 */
  is_implicit: boolean;
  /** 是否被多个顶层分组共写（隐式表也保留这条风险）。 */
  is_shared_write: boolean;
  read_count: number;
  write_count: number;
  writer_groups: string[];
  reader_groups: string[];
  foreign_key_out_count: number;
  foreign_key_in_count: number;
  degree: number;
  /** 与 ERD 焦点的外键跳数；非 ERD 或焦点自身为 0。 */
  hop: number;
  container_id: string;
  group: string;
}

/** 参与连线的读/写方节点（跨表去重）。 */
export interface DataPartyNode {
  side: DataPartySide;
  container_id: string;
  id: string;
  label: string;
  kind: NodeKind;
  file: string;
  line: number;
  /** 读/写发生处的行号（边位置），与合作方定义行可能不同。 */
  site_line: number;
}

/** 一条表关系边；`file:line` 是读/写处或外键定义处的真实证据。 */
export interface DataModelEdge {
  src: string;
  dst: string;
  relation: DataModelRelation;
  confidence: Confidence;
  file?: string;
  line: number;
  /** FK / SQL JOIN 的源列与目标列。 */
  source_column?: string;
  target_column?: string;
  /** 业务协同的触发函数证据列表。 */
  evidence?: DataEdgeEvidence[];
  /** 同事务共写的事务入口函数 ID。 */
  transaction_entry?: string;
}

/** Rust `DataModelView` 的完整投影。 */
export interface DataModelView {
  mode: DataViewMode;
  scope?: string;
  focus_table?: string;
  erd_hops: number;
  summary: DataModelSummary;
  containers: DataContainer[];
  tables: DataTableNode[];
  parties: DataPartyNode[];
  edges: DataModelEdge[];
  truncated: boolean;
  total_count: number;
  hints: string[];
}

export type ReflexionState = "convergent" | "divergent" | "absent" | "unmapped";

export interface ReflexionModule {
  id: string;
  label: string;
  file_count: number;
  symbol_count: number;
  loc: number;
  files: string[];
  include: string[];
}

export interface ReflexionEdge {
  src: string;
  dst: string;
  state: "convergent" | "divergent";
  ref_count: number;
  relation_counts: Record<string, number>;
  sample_callsites: PathEdge[];
  reason?: string;
}

export interface AbsentRule {
  from: string;
  to: string;
  relations: string[];
  reason?: string;
}

export interface UnmappedFile {
  file: string;
  group: string;
  link_count: number;
}

export interface ReflexionSummary {
  module_count: number;
  file_count: number;
  mapped_files: number;
  unmapped_files: number;
  convergent_count: number;
  divergent_count: number;
  forbidden_count: number;
  absent_count: number;
  allow_rules: number;
  forbid_rules: number;
}

/** Rust `ReflexionView` 的完整投影。 */
export interface ReflexionView {
  modules: ReflexionModule[];
  edges: ReflexionEdge[];
  absent_rules: AbsentRule[];
  unmapped_files: UnmappedFile[];
  summary: ReflexionSummary;
  warnings: string[];
  truncated: boolean;
}

/** Bridge `/api/arch/draft`：当前图的 `karta.arch.toml` 草案。 */
export interface ArchDraft {
  content: string;
  modules: number;
  format: "toml";
}

/**
 * 草案生成参数（core `ArchInitOptions`）。
 *
 * 只传调用方显式给出的字段：缺省 `hide_tests` / `max_modules` / `max_rules`
 * 统一由后端 `ArchInitOptions::default()` 决定，前端不复刻默认值。
 */
export interface ArchDraftParams {
  hide_tests: boolean;
  max_modules?: number;
  max_rules?: number;
}

export type EventBroker = "kafka" | "amqp" | "nats" | "redis" | "bus";
export type EventChannelHealth = "connected" | "unconsumed" | "orphan_consumer";
export type EventSide = "publisher" | "consumer";

export interface EventsParams extends ViewFilters {
  brokers: EventBroker[];
  health: EventChannelHealth[];
  scope: string | null;
  topic_prefix: string | null;
  limit: number;
}

export interface EventSummary {
  total_channels: number;
  connected_count: number;
  unconsumed_count: number;
  orphan_consumer_count: number;
  publisher_count: number;
  consumer_count: number;
}

export interface EventChannelCard {
  id: string;
  broker: EventBroker;
  topic: string;
  label: string;
  health: EventChannelHealth;
  file: string;
  line: number;
  signature?: string;
  publisher_count: number;
  consumer_count: number;
}

export interface EventContainer {
  id: string;
  label: string;
  path: string;
  channel_count: number;
  party_count: number;
}

export interface EventPartyNode {
  side: EventSide;
  container_id: string;
  id: string;
  label: string;
  kind: string;
  file: string;
  line: number;
}

export interface EventEdge {
  src: string;
  dst: string;
  relation: "publishes_event" | "subscribes_event";
  confidence: Confidence;
  file?: string;
  line: number;
}

/** Rust `EventsView` 的完整投影（视图 11）。 */
export interface EventsView {
  summary: EventSummary;
  publisher_groups: EventContainer[];
  consumer_groups: EventContainer[];
  channels: EventChannelCard[];
  parties: EventPartyNode[];
  edges: EventEdge[];
  truncated: boolean;
  total_count: number;
  hints: string[];
}

export interface Coverage {
  files: number;
  extracted: number;
}

export interface IndexStatus {
  state: "ready" | "missing" | "failed";
  root: string;
  files: number;
  nodes: number;
  edges: number;
  coverage: Record<string, Coverage>;
  warnings: string[];
  stale?: { changed: number; removed: number; sample: string[] };
  hot_reload?: {
    enabled: boolean;
    generation: number;
    state: "ready" | "static" | "error";
    error?: string | null;
  };
}

export interface UnresolvedRef {
  src: string;
  relation: Relation;
  name: string;
  qualifier?: string;
  file: string;
  line: number;
}

export interface AuditSymbol {
  id: string;
  label: string;
  kind: string;
  file: string;
  line: number;
}

export interface AuditOverlay {
  coverage: Record<string, Coverage>;
  unresolved: UnresolvedRef[];
  isolated_symbols: AuditSymbol[];
  warnings: string[];
  source_available: boolean;
  audit: {
    checked: number;
    located: number;
    explained: number;
    issues: { src: string; dst: string; file: string; line: number; reason: string }[];
    unreadable: string[];
  };
}

export interface ImpactNode {
  id: string;
  label: string;
  kind: string;
  file: string;
  line: number;
  depth: number;
}

export interface ImpactOverlay {
  targets: string[];
  nodes: ImpactNode[];
  files: { file: string; sites: number }[];
  truncated: boolean;
}

export interface SourceLine {
  number: number;
  text: string;
}

export interface SourceResponse {
  available: boolean;
  file: string;
  start: number;
  end: number;
  total_lines: number;
  truncated: boolean;
  lines: SourceLine[];
  text: string;
}

export type GitDiffBaseline = "unstaged" | "head" | "range";

/** `GET /api/git-diff` 的基线口径：未暂存 / 相对 HEAD / commit 区间 base..head。 */
export interface GitDiffQuery {
  baseline?: GitDiffBaseline;
  base?: string;
  head?: string;
}

export interface GitDiff {
  files: string[];
  available: boolean;
}

export interface ClientCapabilities {
  source: boolean;
  gitDiff: boolean;
}

/** 导出 DSL：与 core `ExportFormat` 一一对应。 */
export type ExportFormat = "mermaid" | "d2" | "likec4";

/** 导出视图：与 core `ExportView` 一一对应（11 个）。 */
export type ExportViewKind =
  | "architecture"
  | "flow"
  | "domain"
  | "butterfly"
  | "path"
  | "dsm"
  | "treemap"
  | "contracts"
  | "data_model"
  | "reflexion"
  | "events";

export interface ExportParams {
  view: ExportViewKind;
  format: ExportFormat;
  /** 视图参数；只传当前视图真正会用到的字段。 */
  focus?: string | null;
  to?: string | null;
  scope?: string | null;
  mode?: string | null;
  reduce?: boolean;
  expand?: string[];
  topic_prefix?: string | null;
  depth?: number;
  hops_in?: number;
  hops_out?: number;
  max_nodes?: number;
  max_edges?: number;
}

/** `GET /api/export` 的响应：纯文本 DSL + 口径。 */
export interface ExportDocument {
  content: string;
  format: ExportFormat;
  view: ExportViewKind;
  truncated: boolean;
  node_count: number;
  edge_count: number;
  hints: string[];
}

/**
 * 证据查询选项；字段与 core `ContributingOptions` 逐项对齐。
 *
 * 这是唯一的证据查询口径：DSM 单元格下钻直接传 `edge_ids`，
 * 大仓证据不再内联到 Arch/DSM 响应里（`inline_samples` 仅在显式开启时带样本）。
 */
export interface ContributingOptions {
  /** 全局调用点预算，1..=500；缺省 100（与 core 默认一致）。 */
  limit?: number;
  /** 目录作用域前缀。 */
  scope?: string | null;
  /** 证据树口径；缺省 physical。 */
  tree_mode?: HierarchyTreeMode;
  /** 非空时只展开这些原始边（DSM 单元格的 `evidence_ids`）。 */
  edge_ids?: number[];
  /** 共享过滤；缺省使用 core 默认过滤。 */
  filters?: ViewFilters;
}

/** 一条可回到原图与源码行的调用点。 */
export interface ContributingCallSite {
  edge_id: number;
  src: string;
  dst: string;
  relation: Relation;
  confidence: Confidence;
  file?: string | null;
  line: number;
  scope: EdgeScope;
  provenance: Provenance;
}

/** 一对跨界文件及其全部已选调用点。 */
export interface ContributingFilePair {
  src_file: string;
  dst_file: string;
  callsites: ContributingCallSite[];
}

/** 包对 → 文件对 → 调用点的中间层。 */
export interface ContributingPackage {
  id: string;
  src_package: string;
  dst_package: string;
  file_pairs: ContributingFilePair[];
}

/**
 * 无损证据树。
 *
 * `packages` 是证据树主体（Package → FilePair → 调用点）；`links` 是同一批调用的
 * 扁平投影，供导出/序列化与 `PathEdge` 复用点使用，不构成第二条查询通道。
 */
export interface ContributingView {
  src: string;
  dst: string;
  total: number;
  truncated: boolean;
  links: PathEdge[];
  packages: ContributingPackage[];
}

export interface DataClient {
  readonly mode: "http" | "wasm";
  readonly capabilities: ClientCapabilities;
  /** HTTP Bridge 响应头带出的最新图代次；静态离线引擎没有代次。 */
  readonly generation?: number | undefined;
  status(): Promise<IndexStatus>;
  search(query: string, kind?: string, limit?: number): Promise<{ hits: SymbolHit[] }>;
  /** 路径端点物理目录树：null=仓库根，目录=直接子项，文件=文件内真实符号。 */
  symbolTree(path: string | null): Promise<SymbolTreeLevel>;
  arch(params: ArchParams): Promise<ArchitectureView>;
  flow(params: FlowParams): Promise<BusinessFlowView>;
  domain(params: DomainParams): Promise<DomainModelView>;
  /**
 * 跨端点无损证据树（Package → FilePair → file:line）。
 *
 * v2 唯一口径：返回 core `ContributingView` 原样投影，`packages` 是证据树主体；
 * `links` 只是同一批调用的扁平投影（导出/序列化用），UI 不再走「只有 links」的旧通道。
 */
  contributing(
    src: string,
    dst: string,
    options?: ContributingOptions,
  ): Promise<ContributingView>;
  butterfly(params: ButterflyParams): Promise<ButterflyView>;
  path(params: PathParams): Promise<PathSubgraph>;
  dsm(params: DsmParams): Promise<DsmView>;
  treemap(params: TreemapParams): Promise<TreemapView>;
  /** 文件级业务域治理；原 domain() 类型模型入口保持独立。 */
  domains(params: ViewFilters, specJson?: string): Promise<DomainGovernanceView>;
  alignment(params: AlignmentParams, specJson?: string): Promise<DomainAlignmentView>;
  archSpec(): Promise<ArchSpecResponse>;
  previewArchDiff(assignments: DomainAssignment[]): Promise<ArchDiffPreview>;
  applyArchSpec(assignments: DomainAssignment[], ifMatch: string): Promise<ApplyArchResult>;
  /** ACL 局部 Push 预览，不修改配置，也不伪造落盘。 */
  recomputeDomainIncremental(assignments: DomainAssignment[], params: ViewFilters): Promise<DomainGovernanceView>;
  /** 接口契约与跨端通信图；HTTP 与 WASM 都走同一份 `ContractOptions` 口径。 */
  contracts(params: ContractParams): Promise<ContractsView>;
  /** 数据表读写所有权与局部聚合 ERD；两种传输走同一份 `DataModelOptions` 口径。 */
  dataModel(params: DataModelParams): Promise<DataModelView>;
  /** `karta.arch.toml` 草案（只读，不写磁盘）；Bridge 与 WASM 返回同一形状。 */
  archDraft(params: ArchDraftParams): Promise<ArchDraft>;
  /** 异步事件流：发布方 → 通道 → 消费方三段投影；HTTP 与 WASM 同口径。 */
  events(params: EventsParams): Promise<EventsView>;
  /** 导出当前视图为 Mermaid / D2 / LikeC4；Bridge 只读返回文本，不写磁盘。 */
  exportDiagram(params: ExportParams): Promise<ExportDocument>;
  audit(): Promise<AuditOverlay>;
  impact(targets: string[], depth: number, limit: number): Promise<ImpactOverlay>;
  gitDiff(options?: GitDiffQuery): Promise<GitDiff>;
  source(file: string, start: number, end: number): Promise<SourceResponse>;
}
