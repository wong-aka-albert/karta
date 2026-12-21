//! `karta-analysis`:图查询、精度审计、CFG/ICFG 与业务流程分析。
//!
//! 本 crate 单向依赖 [`karta_index`]，并直接从 [`karta_model`] 消费图模型类型；
//! 不依赖投影与导出；下游视图层只消费这里公开的纯数据查询与分析结果。

#![forbid(unsafe_code)]

pub mod audit;
pub mod cfg;
pub mod flow;
pub mod icfg;
pub mod query;

#[cfg(feature = "fs")]
pub use audit::audit;
pub use audit::{AuditCounts, AuditIssue, AuditOptions, AuditReport, EdgeEvidence};
pub use cfg::{
    BranchSemantic, BusinessCfg, CfgAlternate, CfgBranch, CfgBuilder, CfgCatch, CfgEdge,
    CfgEdgeKind, CfgEffect, CfgExit, CfgExtractor, CfgExtractorRegistry, CfgLoop, CfgNode,
    CfgNodeKind, CfgOutline, CfgStep, CfgTry, FnCfgTarget, OnionSplit, normalize_predicate,
    split_onion_cfg, truncate_label,
};
pub use icfg::{
    AnalysisMode, BusinessIcfg, DispatchProvenance, DispatchResolution, EffectStatus, FlowEffect,
    FlowLaneKind, IcfgBuildOptions, IcfgEdge, IcfgEdgeKind, IcfgFragment, IcfgNode, IcfgNodeKind,
    LazyCfgCache, SourceReader, SourceSlice, build_business_icfg, build_summary_icfg,
    reconcile_transactions, resolve_dispatch,
};
pub use query::{
    CallSite, CodeMap, CodeMapEntry, CodeMapGroup, ContextNode, ContextSide, CycleGroup,
    DEFAULT_IMPACT_RELATIONS, Impact, ImpactFile, PathEdge, PathSubgraph, QueryOptions,
    ResolveError, SymbolContext, SymbolHit, SymbolQuery, SymbolTreeEntry, SymbolTreeLevel, callees,
    callers, code_map, impact, impact_many, import_cycles, resolve_target, search, symbol_context,
    symbol_tree, trace_paths,
};
