//! 物理架构、依赖折叠、拓扑度量与诊断叠加层。
//!
//! 本门面只声明子模块并转出公共 API；子模块直接消费叶子模块，避免反向依赖门面。

#[path = "arch.rs"]
mod architecture;
pub mod cycles;
mod dsm;
mod overlay;
mod topology;
mod treemap;

#[cfg(test)]
mod tests;

pub use architecture::{
    ArchChannelCounts, ArchEdge, ArchMetrics, ArchNode, ArchNodeKind, ArchOptions,
    ArchitectureView, ContributingCallSite, ContributingFilePair, ContributingOptions,
    ContributingPackage, ContributingView, HierarchyTreeMode, architecture_view,
    architecture_view_with_spec, contributing_view, contributing_view_with_spec,
};
pub use cycles::{
    COST_SCALE, ComponentCoupling, ContainerGraph, CouplingMetrics, CycleCause, FileCycle,
    MfasBreakEdge, SccAttribution, WeightedEdge, attribute_sccs, cost_factor_milli,
    counts_as_code_dependency, coupling_metrics, dependency_cycles, has_cycle, instability,
    minimum_feedback_arc_set, relation_cost_factor_milli, weight_milli,
};
pub use dsm::{
    DsmCell, DsmCycleBlock, DsmDirection, DsmItem, DsmOptions, DsmSequencing, DsmView, dsm_view,
};
pub use overlay::{AuditOverlay, ImpactNode, ImpactOverlay, audit_overlay, impact_overlay};
pub use treemap::{
    TreemapMode, TreemapNode, TreemapNodeKind, TreemapOptions, TreemapView, treemap_view,
    treemap_view_with_domains, treemap_view_with_spec,
};
