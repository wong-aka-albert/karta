//! 调用链、业务泳道、结果矩阵与焦点蝴蝶流。
//!
//! 流程投影共享分析层的 ICGF/CFG 摘要类型；子模块直接消费叶子依赖，不反向依赖门面。

mod business_flow;
mod butterfly;
mod outcome;

pub use business_flow::{
    BusinessFlowView, DecisionTreeNode, FlowPhase, FlowSnapshotBundle, SequenceEvent,
    business_flow_view, business_flow_view_from_icfg, decision_tree_text, is_business_entry_kind,
};
pub use butterfly::{ButterflyOptions, ButterflyView, butterfly_view};
pub use karta_analysis::flow::{
    EntryCandidate, EntryFlowView, FlowEdgeKind, FlowLane, FlowLaneGranularity, FlowNode,
    FlowOptions, FlowStep, discover_entry_points, entry_flow_view,
};
pub use outcome::{
    EarlyExitAnchor, OutcomeProjection, OutcomeRow, SideEffectSlice, outcome_projection,
    simplify_dnf,
};
