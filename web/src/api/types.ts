import type { ArchPatchPlan, ArchSpecJson, DomainAssignment } from "../state/archSpec";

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
/** URL 中的扁平 `v=` 值；大类导航只做 UI 分组，不改这里的语义。 */
export type ViewKind =
  | "architecture"
  | "dsm"
  | "treemap"
  | "flow"
  | "butterfly"
  | "path"
  | "domain"
  | "domain_governance"
  | "alignment"
  | "contracts"
  | "data_model"
  | "reflexion"
  | "events";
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

export interface PathEdge {
  src: string;
  dst: string;
  relation: Relation;
  confidence: Confidence;
  file?: string;
  line: number;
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
  edges: PathEdge[];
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

export type FlowLaneGranularity = "group" | "file";
export type FlowEdgeKind = "call" | "back_edge" | "revisit";
export type EntryKind = "binary_main" | "handler_pattern" | "public_api_root";

export interface FlowParams extends ViewFilters {
  entry: string | null;
  granularity: FlowLaneGranularity;
  max_depth: number;
  max_steps: number;
  max_nodes: number;
  max_visited: number;
  collapse_same_lane: boolean;
  collapse_fanout_over: number;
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
}

export interface FlowLane {
  id: string;
  label: string;
  path: string;
  file_count: number;
  step_count: number;
}

export interface FlowNode {
  id: string;
  label: string;
  kind: string;
  lane_id: string;
  file: string;
  line: number;
  end_line: number;
  signature?: string;
  depth: number;
  is_test: boolean;
  is_utility: boolean;
  expanded_children: boolean;
}

export interface FlowStep {
  step_index: number;
  call_order: string;
  depth: number;
  src: string;
  dst: string;
  src_lane: string;
  dst_lane: string;
  cross_lane: boolean;
  edge_kind: FlowEdgeKind;
  confidence: Confidence;
  file: string;
  line: number;
}

export interface EntryFlowView {
  entry: EntryCandidate | null;
  candidates: EntryCandidate[];
  lanes: FlowLane[];
  nodes: FlowNode[];
  steps: FlowStep[];
  truncated: boolean;
  truncate_reason: string | null;
}

export type DomainRole = "port" | "adapter" | "state_enum" | "alias" | "entity";
export type DomainEdgeKind = "has_field" | "implements" | "inherits" | "references";

export interface DomainParams extends ViewFilters {
  scope: string | null;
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

export interface DomainModelView {
  scope: string | null;
  containers: DomainContainer[];
  nodes: DomainTypeNode[];
  edges: DomainEdge[];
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
  sample_callsites: PathEdge[];
  reason?: string;
}

/** 域内文件级耦合；后端提供后形态 1 才画文件间箭头（缺省时只排版不画线）。 */
export interface DomainFileEdge {
  src: string;
  dst: string;
  ref_count: number;
  sample_callsites?: PathEdge[];
}

export interface DomainGovernanceView {
  domains: DomainGovernanceDomain[];
  dock: DomainDockGroup[];
  edges: DomainGovernanceEdge[];
  /** 域内文件级边；缺省表示后端尚未提供，UI 不据此补画箭头。 */
  file_edges?: DomainFileEdge[];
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
  kind: "package" | "top_dir" | "domain" | DomainDockId;
  file_count: number;
  loc: number;
}

export interface AlignmentRibbon {
  left_id: string;
  right_id: string;
  file_count: number;
  loc: number;
  is_misplaced: boolean;
  sample_files: string[];
}

export interface DomainAlignmentView {
  left_nodes: DomainAlignmentNode[];
  right_nodes: DomainAlignmentNode[];
  ribbons: AlignmentRibbon[];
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

/** 契约健康态；与 Rust `ContractHealth` 的 `snake_case` 序列化一致。 */
export type ContractHealth = "connected" | "dangling_client" | "orphan_server";

/** 连线的两侧：发起调用还是处理请求。 */
export type ContractSide = "client" | "server";

/**
 * 契约视图查询参数。
 *
 * 扁平字段对应 Bridge 的 `GET /api/view/contracts` 查询串；WASM 侧会把它们组装成
 * core `ContractOptions` 的 `{ filters, protocols, health, scope, path_prefix, limit }`。
 */
export interface ContractParams extends ViewFilters {
  protocols: ContractProtocol[];
  health: ContractHealth[];
  scope: string | null;
  path_prefix: string | null;
  limit: number;
}

/** 契约健康度汇总（过滤后、限量前口径）。 */
export interface ContractSummary {
  total_endpoints: number;
  connected_count: number;
  dangling_client_count: number;
  orphan_server_count: number;
}

/** 调用方/处理方模块复合容器。 */
export interface ContractContainer {
  id: string;
  label: string;
  path: string;
  endpoint_count: number;
  party_count: number;
}

/** 一张契约端点卡片。 */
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
}

/** 参与连线的调用方/处理方符号节点（跨端点去重）。 */
export interface ContractPartyNode {
  side: ContractSide;
  container_id: string;
  id: string;
  label: string;
  kind: NodeKind;
  file: string;
  line: number;
}

/** 一条契约边；`file:line` 是调用处或路由绑定处的真实证据。 */
export interface ContractEdge {
  src: string;
  dst: string;
  relation: Relation;
  confidence: Confidence;
  file?: string;
  line: number;
}

/** Rust `ContractsView` 的完整投影。 */
export interface ContractsView {
  summary: ContractSummary;
  client_groups: ContractContainer[];
  server_groups: ContractContainer[];
  endpoints: ContractEndpointCard[];
  parties: ContractPartyNode[];
  edges: ContractEdge[];
  truncated: boolean;
  total_count: number;
}

/** 数据模型视图模式；与 Rust `DataViewMode` 的 `snake_case` 序列化一致。 */
export type DataViewMode = "ownership" | "erd";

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
  relation: Relation;
  confidence: Confidence;
  file?: string;
  line: number;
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

/** 视图 10 模式：确定性业务域聚类 / 基于 karta.arch.toml 的四态逻辑反射。 */
export type ReflexionMode = "cluster" | "reflect";

/** 聚类参数（Bridge `GET /api/view/cluster` / core `ClusterOptions` 的扁平口径）。 */
export interface ClusterParams extends ViewFilters {
  resolution: number;
  hide_isolated: boolean;
  min_cluster_size: number;
  limit: number;
}

/** 域内一个文件。 */
export interface ClusterFile {
  file: string;
  group: string;
  weight: number;
  loc: number;
}

export interface ClusterGroupShare {
  group: string;
  file_count: number;
}

/** 「物理目录错位」候选：耦合强于自身分组，附带真实 file:line 证据。 */
export interface MisplacedFile {
  file: string;
  group: string;
  dominant_group: string;
  to_cluster_weight: number;
  to_group_weight: number;
  evidence: PathEdge[];
}

/** 一个业务域。 */
export interface ClusterNode {
  id: string;
  label: string;
  file_count: number;
  files_shown: number;
  files: ClusterFile[];
  groups: ClusterGroupShare[];
  cohesion: number;
  coupling: number;
  dominant_group: string;
  dominant_ratio: number;
  /** 跨物理分组的复合域（占优分组不足 60%），不做错位诊断。 */
  heterogeneous: boolean;
  misplaced_count: number;
  misplaced_files: MisplacedFile[];
  top_file: string;
  loc: number;
  symbol_count: number;
}

export interface ClusterEdge {
  src: string;
  dst: string;
  ref_count: number;
  relation_counts: Record<string, number>;
  sample_callsites: PathEdge[];
}

export interface ClusterSummary {
  file_count: number;
  edge_count: number;
  cluster_count: number;
  modularity: number;
  isolated_count: number;
  omitted_cluster_count: number;
  omitted_file_count: number;
  resolution: number;
  iterations: number;
}

/** Rust `ClusterView` 的完整投影。 */
export interface ClusterView {
  clusters: ClusterNode[];
  edges: ClusterEdge[];
  isolated_files: string[];
  omitted_files: string[];
  summary: ClusterSummary;
  hints: string[];
}

export type ReflexionState = "convergent" | "divergent" | "absent" | "unmapped";

/** 逻辑反射参数（Bridge `GET /api/view/reflexion`）。 */
export interface ReflexionParams extends ViewFilters {
  scope: string | null;
  violations_only: boolean;
  limit: number;
}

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

/** Bridge `/api/view/reflexion` 的响应：缺配置是正常状态，不是 500。 */
export interface ReflexionResponse {
  configured: boolean;
  config_path: string;
  view: ReflexionView | null;
  error: string | null;
  hints: string[];
}

/** Bridge `/api/arch/draft`：当前图的 `karta.arch.toml` 草案。 */
export interface ArchDraft {
  content: string;
  modules: number;
  format: "toml";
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
  status(): Promise<IndexStatus>;
  search(query: string, kind?: string, limit?: number): Promise<{ hits: SymbolHit[] }>;
  arch(params: ArchParams): Promise<ArchitectureView>;
  flow(params: FlowParams): Promise<EntryFlowView>;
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
  alignment(params: ViewFilters, specJson?: string): Promise<DomainAlignmentView>;
  archSpec(): Promise<ArchSpecResponse>;
  previewArchDiff(assignments: DomainAssignment[]): Promise<ArchDiffPreview>;
  applyArchSpec(assignments: DomainAssignment[], ifMatch: string): Promise<ApplyArchResult>;
  /** ACL 局部 Push 预览，不修改配置，也不伪造落盘。 */
  recomputeDomainIncremental(assignments: DomainAssignment[], params: ViewFilters): Promise<DomainGovernanceView>;
  /** 接口契约与跨端通信图；HTTP 与 WASM 都走同一份 `ContractOptions` 口径。 */
  contracts(params: ContractParams): Promise<ContractsView>;
  /** 数据表读写所有权与局部聚合 ERD；两种传输走同一份 `DataModelOptions` 口径。 */
  dataModel(params: DataModelParams): Promise<DataModelView>;
  /** 业务域聚类（确定性 Leiden）；HTTP 与 WASM 同口径。 */
  cluster(params: ClusterParams): Promise<ClusterView>;
  /**
   * 四态逻辑反射。Bridge 读工作区根的 `karta.arch.toml`；离线 WASM 没有文件系统，
   * 由宿主/页面把 `ArchSpec` JSON（`specJson`）传进来，缺省才返回 `configured: false`。
   */
  reflexion(params: ReflexionParams, specJson?: string): Promise<ReflexionResponse>;
  /** `karta.arch.toml` 草案（只读，不写磁盘）。 */
  archDraft(params: ClusterParams): Promise<ArchDraft>;
  /** 异步事件流：发布方 → 通道 → 消费方三段投影；HTTP 与 WASM 同口径。 */
  events(params: EventsParams): Promise<EventsView>;
  /** 导出当前视图为 Mermaid / D2 / LikeC4；Bridge 只读返回文本，不写磁盘。 */
  exportDiagram(params: ExportParams): Promise<ExportDocument>;
  audit(): Promise<AuditOverlay>;
  impact(targets: string[], depth: number, limit: number): Promise<ImpactOverlay>;
  gitDiff(): Promise<GitDiff>;
  source(file: string, start: number, end: number): Promise<SourceResponse>;
}
