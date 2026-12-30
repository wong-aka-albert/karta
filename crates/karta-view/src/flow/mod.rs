//! 调用链、业务泳道、结果矩阵与焦点蝴蝶流。
//!
//! 流程投影共享分析层的 ICGF/CFG 摘要类型；子模块直接消费叶子依赖，不反向依赖门面。

mod business_flow;
mod butterfly;
mod outcome;

pub use business_flow::{
    BusinessFlowView, DecisionTreeNode, EntryRiskFlags, FLOW_SNAPSHOT_SCHEMA, FLOW_TASK_LIMIT,
    FlowPhase, FlowSnapshotBundle, SequenceEvent, business_flow_view, business_flow_view_from_icfg,
    decision_tree_text, enrich_flow_entry_facts, is_business_entry_kind,
};
pub use butterfly::{ButterflyEdge, ButterflyOptions, ButterflyView, butterfly_view};
pub use outcome::{
    EarlyExitAnchor, OutcomeProjection, OutcomeRow, SideEffectSlice, outcome_projection,
    simplify_dnf,
};
