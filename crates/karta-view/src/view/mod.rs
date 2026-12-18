//! 纯计算视图投影:架构、蝴蝶流、DSM、Treemap 与诊断叠加层。
//!
//! 本文件重导出底层共享的 [`FilterOptions`]、[`group_of`]、[`FlowOptions`] 与
//! [`ViewRecipe`]，路径视图直接复用 [`karta_analysis::query::trace_paths`]。所有输出 Vec 都
//! 显式稳定排序,不让 `HashMap`/`HashSet` 的迭代顺序泄露到 JSON。

pub use karta_model::filter::FilterOptions;
pub use karta_model::hierarchy::group_of;

mod alignment;
mod arch;
mod arch_baseline;
mod arch_sarif;
mod arch_spec;
#[cfg(feature = "fs")]
pub(crate) mod arch_toml;
mod business_flow;
mod butterfly;
mod cluster;
mod contracts;
pub mod cycles;
mod data_model;
mod domain;
pub mod domain_engine;
mod dsm;
mod events;
pub mod file_graph;
mod graph_util;
pub mod outcome;
mod overlay;
mod paths;
mod reflexion;
mod schema;
mod topology;
mod treemap;

pub use alignment::{
    AlignmentRibbon, DomainAlignmentNode, DomainAlignmentNodeKind, DomainAlignmentView,
    domain_alignment_view,
};
pub use arch::{
    ArchChannelCounts, ArchEdge, ArchMetrics, ArchNode, ArchNodeKind, ArchOptions,
    ArchitectureView, ContributingCallSite, ContributingFilePair, ContributingOptions,
    ContributingPackage, ContributingView, HierarchyTreeMode, architecture_view,
    architecture_view_with_spec, contributing_view, contributing_view_with_spec,
};
pub use arch_baseline::{
    ARCH_BASELINE_FILE, ARCH_BASELINE_SCHEMA, ArchBaseline, BaselineDiff, BaselineEntry,
    compare_baseline,
};
#[cfg(feature = "fs")]
pub use arch_baseline::{load_arch_baseline, save_arch_baseline_atomic};
pub use arch_sarif::{
    RULE_ALLOWLIST, RULE_BASELINE, RULE_FORBID, reflexion_to_sarif, stable_fingerprint,
};
pub use arch_spec::{
    ALLOWLIST_VIOLATION_REASON, ARCH_SPEC_FILE, ARCH_SPEC_VERSION, AbsentRule, AllowedDepSpec,
    ArchDomain, ArchDomainKind, ArchMode, ArchModule, ArchRule, ArchSpec, DEFAULT_MODULE_FILES,
    DEFAULT_REFLEXION_LIMIT, DEFAULT_UNMAPPED_LIMIT, DiscoveryConfig, DomainAnchors, ReflexionEdge,
    ReflexionModule, ReflexionOptions, ReflexionState, ReflexionSummary, ReflexionView,
    UnmappedFile, glob_match, reflexion_view, relation_token,
};
pub use business_flow::{
    BusinessFlowView, DecisionTreeNode, FlowPhase, FlowSnapshotBundle, SequenceEvent,
    business_flow_view, business_flow_view_from_icfg, decision_tree_text, is_business_entry_kind,
};
pub use butterfly::{ButterflyOptions, ButterflyView, butterfly_view};
pub use cluster::{
    ClusterEdge, ClusterFile, ClusterGroupShare, ClusterNode, ClusterOptions, ClusterSummary,
    ClusterView, DEFAULT_CLUSTER_LIMIT, DEFAULT_MAX_FILES, DEFAULT_RESOLUTION, MAX_RESOLUTION,
    MIN_RESOLUTION, MisplacedFile, cluster_view,
};
pub use contracts::{
    ContractContainer, ContractEdge, ContractEndpointCard, ContractOptions, ContractPartyNode,
    ContractSide, ContractSummary, ContractsView, DEFAULT_CONTRACT_LIMIT, MAX_CONTRACT_EDGES,
    MAX_CONTRACT_LIMIT, MIN_CONTRACT_LIMIT, contracts_view,
};
pub use cycles::{
    COST_SCALE, ComponentCoupling, ContainerGraph, CouplingMetrics, CycleCause, MfasBreakEdge,
    SccAttribution, WeightedEdge, attribute_sccs, cost_factor_milli, coupling_metrics, has_cycle,
    instability, minimum_feedback_arc_set, relation_cost_factor_milli, weight_milli,
};
pub use data_model::{
    DEFAULT_DATA_LIMIT, DEFAULT_ERD_HOPS, DataContainer, DataModelEdge, DataModelOptions,
    DataModelSummary, DataModelView, DataPartyNode, DataPartySide, DataTableNode, MAX_DATA_EDGES,
    MAX_DATA_LIMIT, MAX_ERD_HOPS, MIN_DATA_LIMIT, MIN_ERD_HOPS, TableOwnershipStatus,
    data_model_view,
};
pub use domain::{
    DOMAIN_FILE_SYMBOL_LIMIT, DOMAIN_FILE_TYPE_LIMIT, DomainContainer, DomainEdge, DomainEdgeKind,
    DomainFileSymbol, DomainFileSymbolGroup, DomainFileSymbols, DomainModelView, DomainOptions,
    DomainRole, DomainTypeNode, domain_model_view, domain_model_view_with_spec,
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
pub use dsm::{
    DsmCell, DsmCycleBlock, DsmDirection, DsmItem, DsmOptions, DsmSequencing, DsmView, dsm_view,
};
pub use events::{
    EventChannelCard, EventContainer, EventEdge, EventPartyNode, EventSide, EventSummary,
    EventsOptions, EventsView, events_view,
};
pub use file_graph::{EdgeId, FileEdgeBucket, FileGraph, FileId};
pub use karta_analysis::flow::{
    EntryCandidate, EntryFlowView, FlowEdgeKind, FlowLane, FlowLaneGranularity, FlowNode,
    FlowOptions, FlowStep, discover_entry_points, entry_flow_view,
};
pub use outcome::{
    EarlyExitAnchor, OutcomeProjection, OutcomeRow, SideEffectSlice, outcome_projection,
    simplify_dnf,
};
pub use overlay::{
    AuditOverlay, AuditSymbol, ImpactNode, ImpactOverlay, audit_overlay, impact_overlay,
};
pub use reflexion::{
    ArchInitOptions, ProposedCheckRequest, ProposedCheckResult, ProposedVerdict, arch_init_draft,
    check_proposed_dependency,
};
pub use schema::{
    ContractHealth, ContractProtocol, DEFAULT_EVENT_LIMIT, DSM_MAX_LIMIT, DataViewMode,
    DsmGranularity, EventBroker, EventChannelHealth, MAX_EVENT_EDGES, MAX_EVENT_LIMIT,
    MIN_EVENT_LIMIT, ReflexionMode, ViewKind, ViewRecipe,
};
pub use treemap::{
    TreemapMode, TreemapNode, TreemapNodeKind, TreemapOptions, TreemapView, treemap_view,
    treemap_view_with_domains, treemap_view_with_spec,
};

#[cfg(test)]
mod schema_tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, EdgeScope, Provenance, Relation};

    fn scoped_edge(scope: EdgeScope, provenance: Provenance) -> Edge {
        Edge {
            src: "file:a.rs".into(),
            dst: "file:b.rs".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("a.rs".into()),
            line: 1,
            scope,
            provenance,
        }
    }

    #[test]
    fn default_filters_isolate_non_production_scopes() {
        let filters = FilterOptions::default();
        assert!(filters.hide_tests);
        assert!(filters.allows_edge(&scoped_edge(
            EdgeScope::Production,
            Provenance::HeuristicAst
        )));
        for scope in [EdgeScope::Test, EdgeScope::TypeOnly, EdgeScope::BuildDev] {
            assert!(!filters.allows_edge(&scoped_edge(scope, Provenance::HeuristicAst)));
        }
        let audit = FilterOptions {
            hide_tests: false,
            include_type_only: true,
            include_build_dev: true,
            ..FilterOptions::default()
        };
        assert!(audit.allows_edge(&scoped_edge(EdgeScope::Test, Provenance::HeuristicAst)));
        assert!(audit.allows_edge(&scoped_edge(EdgeScope::TypeOnly, Provenance::HeuristicAst)));
        assert!(audit.allows_edge(&scoped_edge(EdgeScope::BuildDev, Provenance::HeuristicAst)));
    }

    #[test]
    fn provenance_threshold_uses_precision_scores() {
        let filters = FilterOptions {
            min_provenance: Some(Provenance::StaticNormalized),
            ..FilterOptions::default()
        };
        assert!(!filters.allows_edge(&scoped_edge(
            EdgeScope::Production,
            Provenance::HeuristicAst
        )));
        assert!(filters.allows_edge(&scoped_edge(
            EdgeScope::Production,
            Provenance::StaticNormalized
        )));
        assert!(filters.allows_edge(&scoped_edge(
            EdgeScope::Production,
            Provenance::ExactCompiler
        )));
    }
}

#[cfg(test)]
mod tests;
