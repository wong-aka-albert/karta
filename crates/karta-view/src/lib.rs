//! `karta-view`:只读图投影、物理架构反射与图导出。
//!
//! 本 crate 单向依赖 [`karta_analysis`]（并沿用其重导出的 [`karta_index`]/
//! [`karta_model`] 公开类型），位于依赖链最顶层。关闭默认 `fs` 特性时完全不引入
//! TOML/文件系统依赖，可在 WASM 中运行纯内存投影。

#![forbid(unsafe_code)]

pub mod export;
pub mod view;

pub use karta_analysis::*;

pub use export::{
    ExportDocument, ExportFormat, ExportRequest, ExportView, ExportViewOptions, ViewSnapshot,
    export, export_view,
};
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
