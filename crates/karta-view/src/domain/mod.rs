//! 业务域发现、领域模型、聚类、对齐与共享视图契约。
//!
//! `schema` / `paths` 等叶子契约为跨子域共享；子模块不反向依赖本门面。

mod alignment;
pub(crate) mod cluster;
pub mod domain_engine;
#[path = "domain.rs"]
pub(crate) mod domain_model;
pub(crate) mod schema;
pub(crate) mod shared;

pub use alignment::{
    AlignmentRibbon, DomainAlignmentNode, DomainAlignmentNodeKind, DomainAlignmentView,
    domain_alignment_view, domain_alignment_view_scoped,
};
pub use cluster::{
    ClusterEdge, ClusterFile, ClusterGroupShare, ClusterNode, ClusterOptions, ClusterSummary,
    ClusterView, DEFAULT_CLUSTER_LIMIT, DEFAULT_MAX_FILES, DEFAULT_RESOLUTION, MAX_RESOLUTION,
    MIN_RESOLUTION, MisplacedFile, cluster_view,
};
pub use domain_engine::{
    ArchDomainPatch, ArchPatchMode, ArchPatchPlan, DomainAssignment, DomainAuditItem,
    DomainBoundaryRole, DomainDockGroup, DomainDockId, DomainEngineOptions, DomainEngineOutput,
    DomainEvidence, DomainFile, DomainFileEdge, DomainGovernanceDomain, DomainGovernanceEdge,
    DomainGovernanceMetrics, DomainGovernanceView, DomainProvenanceTier, DomainSignalBreakdown,
    DomainSignalKind, IncrementalDomainCache, IncrementalStats, PprState, RecomputeMode,
    compress_full_assignments, compute_domains, compute_domains_with_spec, domain_governance_view,
    human_patch, ppr::incremental_recompute_around, v_measure_from_contingency,
};
pub use domain_model::{
    DOMAIN_FILE_SYMBOL_LIMIT, DOMAIN_FILE_TYPE_LIMIT, DomainContainer, DomainEdge, DomainEdgeKind,
    DomainFileSymbol, DomainFileSymbolGroup, DomainFileSymbols, DomainModelView, DomainOptions,
    DomainRole, DomainTypeNode, domain_model_view, domain_model_view_with_spec,
};
pub use schema::{
    AuditSymbol, ContractHealth, ContractProtocol, DEFAULT_EVENT_LIMIT, DSM_MAX_LIMIT,
    DataViewMode, DsmGranularity, EventBroker, EventChannelHealth, MAX_EVENT_EDGES,
    MAX_EVENT_LIMIT, MIN_EVENT_LIMIT, ReflexionMode, ViewKind, ViewRecipe,
};
pub use shared::file_graph::{EdgeId, FileEdgeBucket, FileGraph, FileId};
