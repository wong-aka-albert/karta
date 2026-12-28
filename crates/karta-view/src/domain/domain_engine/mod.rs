//! 文件级业务领域发现、共享底座治理与可审计投影。
//!
//! 本模块与 `crate::domain::domain_model` 的符号级领域类型模型不同：这里回答“每个文件属于
//! 哪个业务域、是否为共享底座、位于哪种边界”。结构、词法和 Git 共变矩阵仅用于
//! 归属计算，绝不物化为代码图依赖边。所有字典和输出都采用稳定排序，同一图在
//! Native、WASM 与不同输入插入顺序下得到相同结果。

pub(crate) mod anchors;
mod engine;
pub(crate) mod facade;
pub(crate) mod guardrail;
mod incremental;
pub(crate) mod leiden_cpm;
pub(crate) mod lexical;
pub mod mdl;
pub(crate) mod metrics;
pub mod ppr;
pub(crate) mod roles;
mod types;
pub(crate) mod weights;

pub use engine::{
    DomainEngineOutput, compute_domains, compute_domains_with_spec, domain_governance_view,
};
pub use incremental::{IncrementalDomainCache, IncrementalStats, RecomputeMode};
pub use mdl::{
    ArchDomainPatch, ArchPatchMode, ArchPatchPlan, DomainAssignment, compress_full_assignments,
    human_patch,
};
pub use metrics::v_measure_from_contingency;
pub use types::{
    DomainAuditItem, DomainBoundaryRole, DomainDockGroup, DomainDockId, DomainEngineOptions,
    DomainEvidence, DomainFile, DomainFileEdge, DomainGovernanceDomain, DomainGovernanceEdge,
    DomainGovernanceMetrics, DomainGovernanceView, DomainProvenanceTier, DomainSignalBreakdown,
    DomainSignalKind, PprState,
};
