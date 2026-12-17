//! `karta-core`:宿主无关的代码图引擎。
//!
//! 本文件包含:
//! - 模块导出与公共类型重导出;
//! - 引擎版本常量与错误约定;
//! - 依赖方向声明:本 crate 不依赖 MCP、CLI、异步运行时或任何宿主产品。
//!
//! 边界:
//! - 图模型与查询是纯数据操作,不做终端输出;
//! - 文件发现、索引落盘只在 [`index`]/[`store`] 内发生;
//! - 解析器通过 [`extract::Extractor`] 注入,核心不绑定具体语言实现;
//! - 跨文件名字解析只在 [`link`] 里发生(唯一才落边,多义丢弃);
//! - HTTP 路由段匹配只在 [`route`] 里发生(纯数据段 Trie:制品侧同文件匹配与链接阶段
//!   全仓跨文件汇合共用同一套语义)。

#![forbid(unsafe_code)]

pub mod audit;
pub mod cfg;
pub mod cochange;
pub mod effects;
pub mod error;
pub mod export;
pub mod extract;
mod filter;
mod flow;
pub mod graph;
pub mod hierarchy;
pub mod icfg;
#[cfg(feature = "fs")]
pub mod index;
mod io_util;
pub mod link;
pub mod manifest;
pub mod mount;
mod ordered;
pub mod pipeline;
pub mod query;
pub mod route;
#[cfg(feature = "fs")]
pub mod session;
pub mod store;
pub mod view;

#[cfg(feature = "fs")]
pub use audit::audit;
pub use audit::{AuditCounts, AuditIssue, AuditOptions, AuditReport, EdgeEvidence};
pub use cfg::{
    BranchSemantic, BusinessCfg, CfgAlternate, CfgBranch, CfgBuilder, CfgCatch, CfgEdge,
    CfgEdgeKind, CfgEffect, CfgExit, CfgExtractor, CfgExtractorRegistry, CfgLoop, CfgNode,
    CfgNodeKind, CfgOutline, CfgStep, CfgTry, FnCfgTarget, OnionSplit, normalize_predicate,
    split_onion_cfg, truncate_label,
};
#[cfg(feature = "fs")]
pub use cochange::collect_cochange;
pub use cochange::{
    CochangePair, CochangeSnapshot, DEFAULT_COCHANGE_HALF_LIFE_DAYS, DEFAULT_COCHANGE_WINDOW_DAYS,
    MAX_COCHANGE_WINDOW_DAYS,
};
pub use effects::{
    CompactEffectSummary, EffectModality, EffectSummaryTable, FlowIndex, SummarizedEffect,
    build_effect_summary,
};
pub use error::{KartaError, Result};
pub use export::{
    ExportDocument, ExportFormat, ExportRequest, ExportView, ExportViewOptions, ViewSnapshot,
    export, export_view,
};
pub use extract::{
    ArtifactExtractor, ArtifactFileKind, ArtifactRegistry, ENDPOINT_ID_PREFIX, EVENT_BROKERS,
    EVENT_ID_PREFIX, Extractor, ExtractorRegistry, FileFragment, IMPLICIT_TABLE_SIGNATURE,
    Language, ManifestFileKind, ModuleResolution, Mount, SourceFile, TABLE_ID_PREFIX,
    UNRESOLVED_ENDPOINT_SIGNATURE, UNRESOLVED_EVENT_SIGNATURE, UnresolvedRef,
    canonical_event_broker, canonical_event_topic, canonical_http_path, canonical_label,
    canonical_node, canonical_placeholder_signature, canonical_ref_kind, canonical_table_name,
    endpoint_label_from_id, event_channel_id, event_label_from_id, event_topic_from_id,
    http_endpoint_id, http_endpoint_parts, mcp_endpoint_id, merge_fragment, normalize_http_method,
    rpc_endpoint_id, table_id, table_label_from_id,
};
pub use extract::{
    DeclaredItem, FragmentBuilder, LocalBindings, QualifierPolicy, dir_of, make_symbol_id,
    strip_quotes,
};
pub use graph::{
    Confidence, Edge, EdgeScope, Graph, GraphStats, Node, NodeId, NodeKind, Provenance, Relation,
};
pub use hierarchy::{
    ContainmentIndex, HierarchyModel, ManifestDependency, ManifestModel, PackageDescriptor,
    PhysicalUnit, PhysicalUnitKind, UnitId,
};
pub use icfg::{
    AnalysisMode, BusinessIcfg, DispatchProvenance, DispatchResolution, EffectStatus, FlowEffect,
    FlowLaneKind, IcfgBuildOptions, IcfgEdge, IcfgEdgeKind, IcfgFragment, IcfgNode, IcfgNodeKind,
    LazyCfgCache, SourceReader, SourceSlice, build_business_icfg, build_summary_icfg,
    reconcile_transactions, resolve_dispatch,
};
#[cfg(feature = "fs")]
pub use index::{
    CancelToken, ConsistentSource, IndexCache, IndexOptions, IndexResult, ManifestProvider,
    ScanOutcome, build_index, build_index_cached, build_index_cached_with_artifacts,
    build_index_cached_with_artifacts_and_manifests, build_index_with_artifacts, content_hash,
    detect_stale, read_source_consistent, scan_files,
};
pub use link::{
    FileLinkReport, LinkByFile, LinkOutcome, LinkStats, Linker, canonical_reference_kind,
    link_detailed_by_file, link_into, link_into_detailed, link_with, link_with_prelinked,
    linker_build_count, prelink_event_channels,
};
pub use manifest::{
    EXTRACTOR_VERSION, FileStamp, IndexManifest, IndexState, IndexStats, IndexStatus,
    LanguageCoverage, LinkSummary, RACY_WINDOW_MS, StaleReport,
};
pub use pipeline::{
    CallModalityFact, ClientInterceptorFact, DiBinding, EffectKind, EntryKind, ExceptionMapping,
    FlowFileFacts, MayThrowFact, MiddlewareBinding, MiddlewareScope, PipelineSlot, PipelineStage,
    PipelineStep, RawEffect, RequestPipelineIr, StateScope, TxPropagation,
};
pub use query::{
    CallSite, CodeMap, CodeMapEntry, CodeMapGroup, ContextNode, ContextSide, CycleGroup,
    DEFAULT_IMPACT_RELATIONS, Impact, ImpactFile, PathEdge, PathSubgraph, QueryOptions,
    ResolveError, SymbolContext, SymbolHit, SymbolQuery, callees, callers, code_map, impact,
    impact_many, import_cycles, resolve_target, search, symbol_context, trace_paths,
};
pub use route::{RouteMatch, RouteTrie, Segments};
#[cfg(feature = "fs")]
pub use session::{
    CachedFragment, CochangeInputs, CochangeRefresh, IncrementalSession, SessionFallback,
    SessionSync, collect_cochange_inputs,
};
pub use store::{GraphFile, SCHEMA_VERSION, display_path};
pub use view::{
    ALLOWLIST_VIOLATION_REASON, ARCH_BASELINE_FILE, ARCH_BASELINE_SCHEMA, ARCH_SPEC_FILE,
    ARCH_SPEC_VERSION, AbsentRule, AlignmentRibbon, AllowedDepSpec, ArchBaseline,
    ArchChannelCounts, ArchDomain, ArchDomainKind, ArchDomainPatch, ArchEdge, ArchInitOptions,
    ArchMetrics, ArchMode, ArchModule, ArchNode, ArchNodeKind, ArchOptions, ArchPatchMode,
    ArchPatchPlan, ArchRule, ArchSpec, ArchitectureView, AuditOverlay, AuditSymbol, BaselineDiff,
    BaselineEntry, BusinessFlowView, ButterflyOptions, ButterflyView, ClusterEdge, ClusterFile,
    ClusterGroupShare, ClusterNode, ClusterOptions, ClusterSummary, ClusterView, ComponentCoupling,
    ContainerGraph, ContractContainer, ContractEdge, ContractEndpointCard, ContractHealth,
    ContractOptions, ContractPartyNode, ContractProtocol, ContractSide, ContractSummary,
    ContractsView, ContributingCallSite, ContributingFilePair, ContributingOptions,
    ContributingPackage, ContributingView, CouplingMetrics, CycleCause, DEFAULT_CLUSTER_LIMIT,
    DEFAULT_CONTRACT_LIMIT, DEFAULT_DATA_LIMIT, DEFAULT_ERD_HOPS, DEFAULT_EVENT_LIMIT,
    DEFAULT_MAX_FILES, DEFAULT_MODULE_FILES, DEFAULT_REFLEXION_LIMIT, DEFAULT_RESOLUTION,
    DEFAULT_UNMAPPED_LIMIT, DSM_MAX_LIMIT, DataContainer, DataModelEdge, DataModelOptions,
    DataModelSummary, DataModelView, DataPartyNode, DataPartySide, DataTableNode, DataViewMode,
    DecisionTreeNode, DiscoveryConfig, DomainAlignmentNode, DomainAlignmentNodeKind,
    DomainAlignmentView, DomainAnchors, DomainAssignment, DomainAuditItem, DomainBoundaryRole,
    DomainContainer, DomainDockGroup, DomainDockId, DomainEdge, DomainEdgeKind,
    DomainEngineOptions, DomainEngineOutput, DomainEvidence, DomainFile, DomainFileEdge,
    DomainFileSymbol, DomainFileSymbolGroup, DomainFileSymbols, DomainGovernanceDomain,
    DomainGovernanceEdge, DomainGovernanceMetrics, DomainGovernanceView, DomainModelView,
    DomainOptions, DomainProvenanceTier, DomainRole, DomainSignalBreakdown, DomainSignalKind,
    DomainTypeNode, DsmCell, DsmCycleBlock, DsmDirection, DsmGranularity, DsmItem, DsmOptions,
    DsmSequencing, DsmView, EarlyExitAnchor, EntryCandidate, EntryFlowView, EventBroker,
    EventChannelCard, EventChannelHealth, EventContainer, EventEdge, EventPartyNode, EventSide,
    EventSummary, EventsOptions, EventsView, FileEdgeBucket, FileGraph, FileId, FilterOptions,
    FlowEdgeKind, FlowLane, FlowLaneGranularity, FlowNode, FlowOptions, FlowPhase,
    FlowSnapshotBundle, FlowStep, HierarchyTreeMode, ImpactNode, ImpactOverlay,
    IncrementalDomainCache, IncrementalStats, MAX_CONTRACT_EDGES, MAX_CONTRACT_LIMIT,
    MAX_DATA_EDGES, MAX_DATA_LIMIT, MAX_ERD_HOPS, MAX_EVENT_EDGES, MAX_EVENT_LIMIT, MAX_RESOLUTION,
    MIN_CONTRACT_LIMIT, MIN_DATA_LIMIT, MIN_ERD_HOPS, MIN_EVENT_LIMIT, MIN_RESOLUTION,
    MfasBreakEdge, MisplacedFile, OutcomeProjection, OutcomeRow, PprState, ProposedCheckRequest,
    ProposedCheckResult, ProposedVerdict, RULE_ALLOWLIST, RULE_BASELINE, RULE_FORBID,
    RecomputeMode, ReflexionEdge, ReflexionMode, ReflexionModule, ReflexionOptions, ReflexionState,
    ReflexionSummary, ReflexionView, SccAttribution, SequenceEvent, SideEffectSlice,
    TableOwnershipStatus, TreemapMode, TreemapNode, TreemapNodeKind, TreemapOptions, TreemapView,
    UnmappedFile, ViewKind, ViewRecipe, WeightedEdge, arch_init_draft, architecture_view,
    architecture_view_with_spec, audit_overlay, business_flow_view, business_flow_view_from_icfg,
    butterfly_view, check_proposed_dependency, cluster_view, compare_baseline,
    compress_full_assignments, compute_domains, compute_domains_with_spec, contracts_view,
    contributing_view, contributing_view_with_spec, data_model_view, decision_tree_text,
    discover_entry_points, domain_alignment_view, domain_governance_view, domain_model_view,
    domain_model_view_with_spec, dsm_view, entry_flow_view, events_view, glob_match, group_of,
    human_patch, impact_overlay, incremental_recompute_around, is_business_entry_kind,
    outcome_projection, reflexion_to_sarif, reflexion_view, relation_token, simplify_dnf,
    stable_fingerprint, treemap_view, treemap_view_with_domains, treemap_view_with_spec,
    v_measure_from_contingency,
};

#[cfg(feature = "fs")]
pub use view::arch_toml::{
    ApplyArchResult, ArchDiffPreview, apply_arch_patch_atomic, find_arch_spec, load_arch_spec,
    parse_arch_spec, preview_arch_patch, sha256_hex,
};
#[cfg(feature = "fs")]
pub use view::{load_arch_baseline, save_arch_baseline_atomic};
