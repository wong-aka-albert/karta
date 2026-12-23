//! `karta-model`:宿主无关的代码图基础模型、纯数据契约与底层工具。
//!
//! 本 crate 位于依赖链最底层：只依赖 `serde`/`serde_json`/`thiserror`，不依赖
//! 索引落盘、查询分析或投影视图；`karta-index`、`karta-analysis`、`karta-view`
//! 依次构建在它之上。`fs` 特性只控制底层原子写与 Git 共变采集等可选能力，
//! 关闭后全部纯数据结构仍可在 WASM 中使用。

#![forbid(unsafe_code)]

pub mod cochange;
pub mod effects;
pub mod error;
pub mod filter;
pub mod graph;
pub mod hierarchy;
pub mod io_util;
pub mod language;
pub mod ordered;
pub mod pipeline;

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
pub use graph::{
    Confidence, Edge, EdgeScope, Graph, GraphStats, Node, NodeId, NodeKind, Provenance, Relation,
};
pub use hierarchy::{
    ContainmentIndex, HierarchyModel, ManifestDependency, ManifestModel, PackageDescriptor,
    PhysicalUnit, PhysicalUnitKind, UnitId,
};
pub use language::Language;
pub use pipeline::{
    CallModalityFact, ClientInterceptorFact, DataColumnFact, DataRelationFact, DataRelationKind,
    DiBinding, EffectKind, EntryKind, ExceptionMapping, FlowFileFacts, MayThrowFact,
    MiddlewareBinding, MiddlewareScope, PipelineSlot, PipelineStage, PipelineStep, RawEffect,
    RequestPipelineIr, StateScope, TxPropagation,
};
