//! 统一业务流视图及四种同源投影。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::outcome::{OutcomeRow, SideEffectSlice, outcome_projection};
use karta_analysis::flow::{EntryCandidate, FlowOptions, entry_flow_view};
use karta_analysis::icfg::{
    AnalysisMode, BusinessIcfg, FlowEffect, FlowLaneKind, IcfgEdge, IcfgEdgeKind, IcfgNode,
    IcfgNodeKind, build_summary_icfg, reconcile_transactions, simple_exception_name,
};
use karta_model::graph::{Graph, NodeId, NodeKind};
use karta_model::pipeline::{EffectKind, PipelineSlot, RequestPipelineIr};

/// 时序事件的执行阶段。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowPhase {
    Pre,
    Post,
    #[default]
    Action,
    Teardown,
}

/// 纵向时序图的唯一事件来源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SequenceEvent {
    pub index: usize,
    pub src: String,
    pub dst: String,
    pub label: String,
    pub lane: FlowLaneKind,
    pub phase: FlowPhase,
    pub file: String,
    pub line: u32,
    pub tx_begin: bool,
    pub tx_end: bool,
    pub effects: Vec<FlowEffect>,
}

impl Default for SequenceEvent {
    fn default() -> Self {
        Self {
            index: 0,
            src: String::new(),
            dst: String::new(),
            label: String::new(),
            lane: FlowLaneKind::Domain,
            phase: FlowPhase::Action,
            file: String::new(),
            line: 0,
            tx_begin: false,
            tx_end: false,
            effects: Vec::new(),
        }
    }
}

/// 折叠决策树节点；`converges_to` 指向已有节点，不递归复制汇合子图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DecisionTreeNode {
    pub id: String,
    pub label: String,
    pub kind: IcfgNodeKind,
    pub guard: Option<String>,
    pub effects: Vec<FlowEffect>,
    pub children: Vec<DecisionTreeNode>,
    pub converges_to: Option<String>,
    pub http_status: Option<u16>,
}

impl Default for DecisionTreeNode {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            kind: IcfgNodeKind::OpaqueStep,
            guard: None,
            effects: Vec::new(),
            children: Vec::new(),
            converges_to: None,
            http_status: None,
        }
    }
}

/// Phase 3 唯一业务流响应格式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BusinessFlowView {
    pub analysis_mode: AnalysisMode,
    pub entry: Option<EntryCandidate>,
    pub candidates: Vec<EntryCandidate>,
    pub pipeline: RequestPipelineIr,
    pub icfg_nodes: Vec<IcfgNode>,
    pub icfg_edges: Vec<IcfgEdge>,
    pub sequence_events: Vec<SequenceEvent>,
    pub decision_tree: Vec<DecisionTreeNode>,
    pub side_effect_slice: SideEffectSlice,
    pub outcomes: Vec<OutcomeRow>,
    pub truncated: bool,
    pub truncate_reason: Option<String>,
    pub upgrade_hint: Option<String>,
    pub source_stale_warning: Option<String>,
}

impl Default for BusinessFlowView {
    fn default() -> Self {
        Self {
            analysis_mode: AnalysisMode::DegradedSummaryOnly,
            entry: None,
            candidates: Vec::new(),
            pipeline: RequestPipelineIr::default(),
            icfg_nodes: Vec::new(),
            icfg_edges: Vec::new(),
            sequence_events: Vec::new(),
            decision_tree: Vec::new(),
            side_effect_slice: SideEffectSlice::default(),
            outcomes: Vec::new(),
            truncated: false,
            truncate_reason: None,
            upgrade_hint: None,
            source_stale_warning: None,
        }
    }
}

/// 可离线装载的快照包；键为规范入口 ID。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowSnapshotBundle {
    pub schema: u32,
    pub views: BTreeMap<String, BusinessFlowView>,
}

impl Default for FlowSnapshotBundle {
    fn default() -> Self {
        Self {
            schema: 1,
            views: BTreeMap::new(),
        }
    }
}

/// 无源码/无 CFG 的纯内存降级入口，WASM 与嵌入式服务共用。
pub fn business_flow_view(
    graph: &Graph,
    entry: Option<&NodeId>,
    options: &FlowOptions,
) -> BusinessFlowView {
    let Some(entry) = entry else {
        return BusinessFlowView {
            candidates: entry_flow_view(graph, None, options).candidates,
            upgrade_hint: Some(
                "选择 HTTP/RPC/MCP/Event 入口；完整分支可运行 karta viz 或生成 flow snapshots"
                    .into(),
            ),
            ..BusinessFlowView::default()
        };
    };
    let icfg = build_summary_icfg(graph, entry, options);
    business_flow_view_from_icfg(
        graph,
        entry,
        options,
        icfg,
        AnalysisMode::DegradedSummaryOnly,
    )
}

/// 将完整或缓存 ICFG 与图内管道/摘要合并成四形态统一响应。
pub fn business_flow_view_from_icfg(
    graph: &Graph,
    entry: &NodeId,
    options: &FlowOptions,
    mut icfg: BusinessIcfg,
    analysis_mode: AnalysisMode,
) -> BusinessFlowView {
    let legacy = entry_flow_view(graph, Some(entry), options);
    let pipeline = graph
        .flow_index
        .as_ref()
        .and_then(|flow| flow.pipeline(entry).cloned())
        .unwrap_or_else(|| RequestPipelineIr::empty(entry.clone()));
    let max_nodes = options.max_nodes.clamp(10, 400);
    attach_pipeline(&mut icfg, &pipeline, max_nodes);
    attach_frontend_clients(&mut icfg, &pipeline, max_nodes);
    reconcile_transactions(&mut icfg);
    let projection = outcome_projection(&icfg);
    let sequence_events = sequence_events(&pipeline, &icfg);
    let decision_tree = decision_tree(&icfg, options.max_depth);
    let upgrade_hint = (analysis_mode == AnalysisMode::DegradedSummaryOnly).then(|| {
        "当前为 RequestPipelineIr + EffectSummaryTable 降级模式；运行 Native `karta viz` 或装载 flow snapshots 查看完整 CFG/ICFG 分支".into()
    });
    BusinessFlowView {
        analysis_mode,
        entry: legacy.entry,
        candidates: Vec::new(),
        pipeline,
        icfg_nodes: icfg.nodes,
        icfg_edges: icfg.edges,
        sequence_events,
        decision_tree,
        side_effect_slice: projection.side_effect_slice,
        outcomes: projection.outcomes,
        truncated: icfg.truncated || projection.truncated,
        truncate_reason: icfg
            .truncate_reason
            .or_else(|| projection.truncated.then(|| "outcome_path_budget".into())),
        upgrade_hint,
        source_stale_warning: None,
    }
}

#[derive(Debug)]
struct PlannedPipelineStep {
    node: IcfgNode,
    abort: Option<IcfgNode>,
}

fn note_attachment_truncated(icfg: &mut BusinessIcfg) {
    icfg.truncated = true;
    if icfg.truncate_reason.is_none() {
        icfg.truncate_reason = Some("max_nodes".into());
    }
}

fn planned_nodes_fit(
    icfg: &BusinessIcfg,
    existing: &BTreeSet<String>,
    planned: &BTreeSet<String>,
    max_nodes: usize,
) -> bool {
    let additional = planned.difference(existing).count();
    icfg.nodes.len().saturating_add(additional) <= max_nodes
}

fn push_planned_node(icfg: &mut BusinessIcfg, existing: &mut BTreeSet<String>, node: IcfgNode) {
    if existing.insert(node.id.clone()) {
        icfg.nodes.push(node);
    }
}

fn planned_pipeline_step(
    id: String,
    step: &karta_model::pipeline::PipelineStep,
) -> PlannedPipelineStep {
    let node = IcfgNode {
        id: id.clone(),
        label: step.label.clone(),
        kind: if step.continuation_line.is_some() {
            IcfgNodeKind::Continuation
        } else if step.abort_status.is_some() {
            IcfgNodeKind::BranchHead
        } else {
            IcfgNodeKind::ActionBlock
        },
        lane: FlowLaneKind::Middleware,
        fn_id: None,
        file: step.file.clone(),
        line: step.line,
        predicate: step.abort_status.map(|status| format!("abort → {status}")),
        http_status: None,
        effects: Vec::new(),
        is_back_edge: false,
        folded_pure: false,
        dispatch_provenance: None,
        exception_type: None,
    };
    let abort = step.abort_status.map(|status| IcfgNode {
        id: format!("{id}::abort_{status}"),
        label: format!("{status} Early Exit"),
        kind: IcfgNodeKind::EarlyExit,
        lane: FlowLaneKind::Middleware,
        http_status: Some(status),
        file: step.file.clone(),
        line: step.continuation_line.unwrap_or(step.line),
        ..IcfgNode::default()
    });
    PlannedPipelineStep { node, abort }
}

fn planned_step_ids(plans: &[PlannedPipelineStep]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for plan in plans {
        ids.insert(plan.node.id.clone());
        if let Some(abort) = &plan.abort {
            ids.insert(abort.id.clone());
        }
    }
    ids
}

fn append_planned_steps(
    icfg: &mut BusinessIcfg,
    existing: &mut BTreeSet<String>,
    source: &str,
    plans: &[PlannedPipelineStep],
) -> String {
    let mut previous = source.to_string();
    for plan in plans {
        let id = plan.node.id.clone();
        push_planned_node(icfg, existing, plan.node.clone());
        if previous != id {
            icfg.edges.push(IcfgEdge {
                src: previous,
                dst: id.clone(),
                kind: IcfgEdgeKind::Next,
                ..IcfgEdge::default()
            });
        }
        if let Some(abort) = &plan.abort {
            let abort_id = abort.id.clone();
            let status = abort.http_status;
            push_planned_node(icfg, existing, abort.clone());
            icfg.edges.push(IcfgEdge {
                src: id.clone(),
                dst: abort_id,
                kind: IcfgEdgeKind::False,
                label: status.map(|code| format!("abort → {code}")),
                ..IcfgEdge::default()
            });
        }
        previous = id;
    }
    previous
}

fn terminal_sinks(icfg: &BusinessIcfg) -> Vec<IcfgNode> {
    let mut terminals: Vec<IcfgNode> = icfg
        .nodes
        .iter()
        .filter(|node| {
            matches!(
                node.kind,
                IcfgNodeKind::NormalExit | IcfgNodeKind::EarlyExit | IcfgNodeKind::ExceptionExit
            ) && !node.id.starts_with("client:response:")
                && !icfg.edges.iter().any(|edge| edge.src == node.id)
        })
        .cloned()
        .collect();
    terminals.sort_by(|left, right| left.id.cmp(&right.id));
    terminals
}

fn ordered_pipeline_steps<'a>(
    pipeline: &'a RequestPipelineIr,
    slots: &[PipelineSlot],
) -> Vec<(PipelineSlot, &'a karta_model::pipeline::PipelineStep)> {
    let mut output = Vec::new();
    for slot in PipelineSlot::ALL
        .into_iter()
        .filter(|slot| slots.contains(slot))
    {
        let mut steps: Vec<_> = pipeline
            .stages
            .iter()
            .filter(|stage| stage.slot == slot)
            .flat_map(|stage| stage.steps.iter())
            .collect();
        steps.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.file.cmp(&right.file))
                .then_with(|| left.line.cmp(&right.line))
                .then_with(|| left.id.cmp(&right.id))
        });
        steps.dedup();
        output.extend(steps.into_iter().map(|step| (slot, step)));
    }
    output
}

fn attach_pipeline(icfg: &mut BusinessIcfg, pipeline: &RequestPipelineIr, max_nodes: usize) {
    let mut existing: BTreeSet<String> = icfg.nodes.iter().map(|node| node.id.clone()).collect();
    // 后置阶段只能包围原始业务终态；不能把后面新建的响应终态再次当输入。
    let original_terminals = terminal_sinks(icfg);
    let handler_targets: BTreeSet<String> = icfg
        .nodes
        .iter()
        .filter(|node| {
            pipeline.handler_ids.iter().any(|handler| {
                node.id == *handler
                    || (node.fn_id.as_deref() == Some(handler.as_str())
                        && node.kind == IcfgNodeKind::Entry)
            })
        })
        .map(|node| node.id.clone())
        .collect();

    let pre_steps = ordered_pipeline_steps(
        pipeline,
        &[
            PipelineSlot::PreRouting,
            PipelineSlot::RouteMatch,
            PipelineSlot::PreGuard,
            PipelineSlot::PreTransform,
        ],
    );
    let pre_plans: Vec<PlannedPipelineStep> = pre_steps
        .into_iter()
        .map(|(slot, step)| {
            let id = if existing.contains(&step.id) {
                step.id.clone()
            } else {
                format!("pipeline:{}:{:?}:{}", pipeline.entry_id, slot, step.id)
            };
            planned_pipeline_step(id, step)
        })
        .collect();
    if !pre_plans.is_empty() && !handler_targets.is_empty() {
        let planned = planned_step_ids(&pre_plans);
        if planned_nodes_fit(icfg, &existing, &planned, max_nodes) {
            // 完整管道接入后才移除 entry→handler 的无守卫旁路。
            icfg.edges.retain(|edge| {
                !(edge.src == pipeline.entry_id && handler_targets.contains(&edge.dst))
            });
            let previous =
                append_planned_steps(icfg, &mut existing, &pipeline.entry_id, &pre_plans);
            for target in &handler_targets {
                if previous != *target {
                    icfg.edges.push(IcfgEdge {
                        src: previous.clone(),
                        dst: target.clone(),
                        kind: IcfgEdgeKind::Next,
                        ..IcfgEdge::default()
                    });
                }
            }
        } else {
            note_attachment_truncated(icfg);
            // 预算不足时不能只删掉入口边：用一个明确的管道边界保留主链路。
            // 若连一个边界也放不下，则保留原边并以 truncated 标记降级，不能产出空 Outcome。
            if icfg.nodes.len() < max_nodes {
                let boundary_id = format!("pipeline:{}:pre_handler:truncated", pipeline.entry_id);
                let first = &pre_plans[0].node;
                icfg.edges.retain(|edge| {
                    !(edge.src == pipeline.entry_id && handler_targets.contains(&edge.dst))
                });
                push_planned_node(
                    icfg,
                    &mut existing,
                    IcfgNode {
                        id: boundary_id.clone(),
                        label: "pre-handler pipeline · summarized boundary".into(),
                        kind: IcfgNodeKind::Truncated,
                        lane: FlowLaneKind::Middleware,
                        file: first.file.clone(),
                        line: first.line,
                        ..IcfgNode::default()
                    },
                );
                icfg.edges.push(IcfgEdge {
                    src: pipeline.entry_id.clone(),
                    dst: boundary_id.clone(),
                    kind: IcfgEdgeKind::Next,
                    ..IcfgEdge::default()
                });
                for target in &handler_targets {
                    icfg.edges.push(IcfgEdge {
                        src: boundary_id.clone(),
                        dst: target.clone(),
                        kind: IcfgEdgeKind::Next,
                        ..IcfgEdge::default()
                    });
                }
            }
        }
    }

    let post_steps = ordered_pipeline_steps(
        pipeline,
        &[PipelineSlot::PostTransform, PipelineSlot::TeardownAndAsync],
    );
    if !post_steps.is_empty() {
        for terminal in original_terminals {
            let plans: Vec<PlannedPipelineStep> = post_steps
                .iter()
                .map(|(slot, step)| {
                    planned_pipeline_step(
                        format!(
                            "pipeline:{}:{:?}:{}:{}",
                            pipeline.entry_id, slot, terminal.id, step.id
                        ),
                        step,
                    )
                })
                .collect();
            let exit_id = format!("pipeline:exit:{}:{}", pipeline.entry_id, terminal.id);
            let mut planned = planned_step_ids(&plans);
            planned.insert(exit_id.clone());
            if !planned_nodes_fit(icfg, &existing, &planned, max_nodes) {
                note_attachment_truncated(icfg);
                break;
            }
            let previous = append_planned_steps(icfg, &mut existing, &terminal.id, &plans);
            push_planned_node(
                icfg,
                &mut existing,
                IcfgNode {
                    id: exit_id.clone(),
                    effects: Vec::new(),
                    ..terminal.clone()
                },
            );
            icfg.edges.push(IcfgEdge {
                src: previous,
                dst: exit_id,
                kind: IcfgEdgeKind::Next,
                ..IcfgEdge::default()
            });
        }
    }

    // 异常表只解释图中真实存在的异常/早退终态，不能从每个调用点任意
    // 扇出：后者会把缓存命中路径错接到 404/422/500，制造幽灵 Outcome。
    for node in &mut icfg.nodes {
        if !matches!(
            node.kind,
            IcfgNodeKind::EarlyExit | IcfgNodeKind::ExceptionExit
        ) {
            continue;
        }
        let mut mappings: Vec<_> = pipeline
            .exceptions
            .iter()
            .filter(|mapping| {
                mapping.global
                    || mapping.endpoint_id.as_deref() == Some(pipeline.entry_id.as_str())
                    || mapping.handler_id.as_ref().is_some_and(|handler| {
                        // pipeline 已按入口装配 handler_ids：控制器的局部
                        // @ExceptionHandler 也处理该入口下游 service 抛出的异常。
                        // 直接匹配仍保留给手工构造的轻量管道；None 不是作用域证据。
                        node.fn_id.as_deref() == Some(handler.as_str())
                            || pipeline.handler_ids.contains(handler)
                    })
            })
            .filter(|mapping| {
                let expected = simple_exception_name(&mapping.error_type);
                if expected.is_empty() {
                    return false;
                }
                let Some(actual) = node.exception_type.as_deref() else {
                    return false;
                };
                let actual = simple_exception_name(actual);
                !actual.is_empty()
                    && (expected.eq_ignore_ascii_case(actual)
                        || ((expected.eq_ignore_ascii_case("Exception")
                            || expected.eq_ignore_ascii_case("Throwable"))
                            && node.exception_type.is_some()))
            })
            .collect();
        mappings.sort_by(|left, right| {
            // 包名长度不代表继承特化度；这里可比较的只有规范化后的简单异常名。
            simple_exception_name(&right.error_type)
                .len()
                .cmp(&simple_exception_name(&left.error_type).len())
                .then_with(|| left.priority.cmp(&right.priority))
                .then_with(|| left.error_type.cmp(&right.error_type))
                .then_with(|| left.handler.cmp(&right.handler))
                .then_with(|| left.file.cmp(&right.file))
                .then_with(|| left.line.cmp(&right.line))
        });
        if let Some(mapping) = mappings.first() {
            node.http_status = Some(mapping.http_status);
        }
    }
    icfg.normalize();
}

fn attach_frontend_clients(
    icfg: &mut BusinessIcfg,
    pipeline: &RequestPipelineIr,
    max_nodes: usize,
) {
    let mut existing: BTreeSet<String> = icfg.nodes.iter().map(|node| node.id.clone()).collect();
    let mut pre: Vec<_> = pipeline
        .frontend_clients
        .iter()
        .filter(|fact| {
            matches!(
                fact.slot,
                PipelineSlot::PreGuard | PipelineSlot::PreTransform
            )
        })
        .collect();
    pre.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.client.cmp(&right.client))
            .then_with(|| left.interceptor.cmp(&right.interceptor))
            .then_with(|| left.file.cmp(&right.file))
    });
    pre.dedup();
    let pre_nodes: Vec<IcfgNode> = pre
        .iter()
        .enumerate()
        .map(|(index, fact)| IcfgNode {
            id: format!(
                "client:pre:{}:{}:{}:{}",
                pipeline.entry_id, fact.client, fact.line, index
            ),
            label: fact.interceptor.clone(),
            kind: IcfgNodeKind::ActionBlock,
            lane: FlowLaneKind::Client,
            fn_id: fact.owner_fn.clone(),
            file: fact.file.clone(),
            line: fact.line,
            ..IcfgNode::default()
        })
        .collect();
    let pre_ids: BTreeSet<String> = pre_nodes.iter().map(|node| node.id.clone()).collect();
    if !pre_nodes.is_empty() && !planned_nodes_fit(icfg, &existing, &pre_ids, max_nodes) {
        note_attachment_truncated(icfg);
    } else if !pre_nodes.is_empty() {
        let first = pre_nodes.first().map(|node| node.id.clone());
        let mut previous = None;
        for node in pre_nodes {
            let id = node.id.clone();
            push_planned_node(icfg, &mut existing, node);
            if let Some(src) = previous {
                icfg.edges.push(IcfgEdge {
                    src,
                    dst: id.clone(),
                    ..IcfgEdge::default()
                });
            }
            previous = Some(id);
        }
        if let Some(first) = first {
            let caller_edges: Vec<usize> = icfg
                .edges
                .iter()
                .enumerate()
                .filter(|(_, edge)| {
                    edge.dst == pipeline.entry_id
                        && icfg
                            .node(&edge.src)
                            .is_some_and(|node| node.lane == FlowLaneKind::Client)
                })
                .map(|(index, _)| index)
                .collect();
            for index in caller_edges {
                icfg.edges[index].dst = first.clone();
            }
            if let Some(last) = previous {
                icfg.edges.push(IcfgEdge {
                    src: last,
                    dst: pipeline.entry_id.clone(),
                    ..IcfgEdge::default()
                });
            }
        }
    }

    let mut post: Vec<_> = pipeline
        .frontend_clients
        .iter()
        .filter(|fact| fact.slot == PipelineSlot::PostTransform)
        .collect();
    post.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.client.cmp(&right.client))
            .then_with(|| left.interceptor.cmp(&right.interceptor))
            .then_with(|| left.file.cmp(&right.file))
    });
    post.dedup();
    if post.is_empty() {
        icfg.normalize();
        return;
    }
    // 所有响应拦截器共享同一份原始终态快照。每条终态上的拦截器顺序执行，
    // 最后只生成一个响应节点，后续 fact 永远不会再扫描并包装响应节点。
    let terminals = terminal_sinks(icfg);
    for terminal in terminals {
        let interceptors: Vec<IcfgNode> = post
            .iter()
            .enumerate()
            .map(|(index, fact)| IcfgNode {
                id: format!(
                    "client:post:{}:{}:{}:{}:{}",
                    pipeline.entry_id, fact.client, terminal.id, fact.line, index
                ),
                label: fact.interceptor.clone(),
                kind: IcfgNodeKind::ActionBlock,
                lane: FlowLaneKind::Client,
                fn_id: fact.owner_fn.clone(),
                file: fact.file.clone(),
                line: fact.line,
                ..IcfgNode::default()
            })
            .collect();
        let Some(last_fact) = post.last() else {
            continue;
        };
        let response_id = format!(
            "client:response:{}:{}:{}",
            pipeline.entry_id, terminal.id, last_fact.line
        );
        let status = terminal.http_status.unwrap_or(match terminal.kind {
            IcfgNodeKind::ExceptionExit | IcfgNodeKind::EarlyExit => 500,
            _ => 200,
        });
        let response = IcfgNode {
            id: response_id.clone(),
            label: format!("{status} Response"),
            kind: terminal.kind,
            lane: FlowLaneKind::Client,
            fn_id: last_fact.owner_fn.clone(),
            http_status: Some(status),
            file: last_fact.file.clone(),
            line: last_fact.line,
            exception_type: terminal.exception_type.clone(),
            ..IcfgNode::default()
        };
        let mut planned: BTreeSet<String> =
            interceptors.iter().map(|node| node.id.clone()).collect();
        planned.insert(response_id.clone());
        if !planned_nodes_fit(icfg, &existing, &planned, max_nodes) {
            note_attachment_truncated(icfg);
            break;
        }
        let mut previous = terminal.id.clone();
        for interceptor in interceptors {
            let id = interceptor.id.clone();
            push_planned_node(icfg, &mut existing, interceptor);
            icfg.edges.push(IcfgEdge {
                src: previous,
                dst: id.clone(),
                kind: IcfgEdgeKind::Return,
                ..IcfgEdge::default()
            });
            previous = id;
        }
        push_planned_node(icfg, &mut existing, response);
        icfg.edges.push(IcfgEdge {
            src: previous,
            dst: response_id,
            kind: IcfgEdgeKind::Return,
            ..IcfgEdge::default()
        });
    }
    icfg.normalize();
}

fn sequence_events(pipeline: &RequestPipelineIr, icfg: &BusinessIcfg) -> Vec<SequenceEvent> {
    if icfg.node(&icfg.entry_id).is_none() {
        return Vec::new();
    }
    let mut successors: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut neighbours: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &icfg.edges {
        if icfg.node(&edge.src).is_none() || icfg.node(&edge.dst).is_none() {
            continue;
        }
        neighbours.entry(&edge.src).or_default().push(&edge.dst);
        neighbours.entry(&edge.dst).or_default().push(&edge.src);
        if !edge.is_back_edge && edge.kind != IcfgEdgeKind::BackEdge {
            successors.entry(&edge.src).or_default().push(&edge.dst);
        }
    }
    for targets in neighbours.values_mut() {
        targets.sort();
        targets.dedup();
    }
    for targets in successors.values_mut() {
        targets.sort();
        targets.dedup();
    }

    // 只投影入口所在的双向连通分量：既保留上游前端调用方，也不把预算
    // 截断留下的孤立函数片段拼进时序。
    let mut component = BTreeSet::new();
    let mut pending = vec![icfg.entry_id.as_str()];
    while let Some(id) = pending.pop() {
        if !component.insert(id) {
            continue;
        }
        for neighbour in neighbours.get(id).into_iter().flatten() {
            pending.push(neighbour);
        }
    }
    let mut indegree: BTreeMap<&str, usize> = component.iter().map(|id| (*id, 0)).collect();
    for src in &component {
        for dst in successors.get(src).into_iter().flatten() {
            if component.contains(dst) {
                indegree.entry(dst).and_modify(|degree| *degree += 1);
            }
        }
    }
    let order_key = |id: &str| {
        icfg.node(id).map_or_else(
            || (0, String::new(), id.to_string()),
            |node| (node.line, node.file.clone(), node.id.clone()),
        )
    };
    let mut ready: BTreeSet<(u32, String, String)> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| order_key(id))
        .collect();
    let mut emitted = BTreeSet::new();
    let mut events = Vec::new();
    let mut previous = pipeline.entry_id.clone();
    while emitted.len() < component.len() {
        if ready.is_empty() {
            // 未标记的回环不能让时序为空；确定性地选一个断环点，正常回边
            // 仍由上面的 BackEdge 过滤处理。
            if let Some(id) = component.iter().find(|id| !emitted.contains(**id)) {
                ready.insert(order_key(id));
            }
        }
        let Some(key) = ready.iter().next().cloned() else {
            break;
        };
        ready.remove(&key);
        if emitted.contains(key.2.as_str()) {
            continue;
        }
        let Some(node) = icfg.node(&key.2) else {
            continue;
        };
        let id = node.id.as_str();
        emitted.insert(id);
        for dst in successors.get(id).into_iter().flatten() {
            if let Some(degree) = indegree.get_mut(dst) {
                *degree = degree.saturating_sub(1);
                if *degree == 0 && !emitted.contains(dst) {
                    ready.insert(order_key(dst));
                }
            }
        }
        let direct_phase = pipeline.stages.iter().find_map(|stage| {
            stage
                .steps
                .iter()
                .any(|step| step.id == id)
                .then_some(match stage.slot {
                    PipelineSlot::PreRouting
                    | PipelineSlot::RouteMatch
                    | PipelineSlot::PreGuard
                    | PipelineSlot::PreTransform => FlowPhase::Pre,
                    PipelineSlot::HandlerCore => FlowPhase::Action,
                    PipelineSlot::PostTransform => FlowPhase::Post,
                    PipelineSlot::TeardownAndAsync => FlowPhase::Teardown,
                })
        });
        let generated_phase = PipelineSlot::ALL.into_iter().find_map(|slot| {
            let marker = format!("pipeline:{}:{:?}:", pipeline.entry_id, slot);
            id.starts_with(&marker).then_some(match slot {
                PipelineSlot::PostTransform => FlowPhase::Post,
                PipelineSlot::TeardownAndAsync => FlowPhase::Teardown,
                PipelineSlot::HandlerCore => FlowPhase::Action,
                _ => FlowPhase::Pre,
            })
        });
        let phase = direct_phase.or(generated_phase).unwrap_or_else(|| {
            if id.starts_with("client:pre:") {
                FlowPhase::Pre
            } else if id.starts_with("client:post:") || id.starts_with("client:response:") {
                FlowPhase::Post
            } else {
                FlowPhase::Action
            }
        });
        let tx_begin = node
            .effects
            .iter()
            .any(|effect| effect.kind == EffectKind::TxBegin);
        let tx_end = node
            .effects
            .iter()
            .any(|effect| matches!(effect.kind, EffectKind::TxCommit | EffectKind::TxRollback));
        events.push(SequenceEvent {
            index: events.len() + 1,
            src: previous.clone(),
            dst: node.id.clone(),
            label: node.label.clone(),
            lane: node.lane,
            phase,
            file: node.file.clone(),
            line: node.line,
            tx_begin,
            tx_end,
            effects: node.effects.clone(),
        });
        previous = node.id.clone();
    }
    events
}

fn decision_tree(icfg: &BusinessIcfg, max_depth: usize) -> Vec<DecisionTreeNode> {
    if icfg.node(&icfg.entry_id).is_none() {
        return Vec::new();
    }
    let mut expanded = BTreeSet::new();
    let mut calls = Vec::new();
    vec![decision_node(
        icfg,
        &icfg.entry_id,
        None,
        0,
        max_depth,
        &mut expanded,
        &mut calls,
    )]
}

fn decision_node(
    icfg: &BusinessIcfg,
    id: &str,
    guard: Option<String>,
    depth: usize,
    max_depth: usize,
    expanded: &mut BTreeSet<(String, Vec<String>)>,
    calls: &mut Vec<String>,
) -> DecisionTreeNode {
    let Some(node) = icfg.node(id) else {
        return DecisionTreeNode {
            id: id.into(),
            label: id.into(),
            guard,
            ..DecisionTreeNode::default()
        };
    };
    // 同一个函数可由多个调用点复用；只有完整调用栈也相同，才是需要折叠的
    // 同上下文 SESE 汇合。这样两次 helper 调用各自展开，连续 if 仍保持线性。
    let expansion_key = (id.to_string(), calls.clone());
    if expanded.contains(&expansion_key) || depth >= max_depth {
        return DecisionTreeNode {
            id: id.into(),
            label: node.label.clone(),
            kind: node.kind,
            guard,
            effects: node.effects.clone(),
            converges_to: Some(id.into()),
            http_status: node.http_status,
            ..DecisionTreeNode::default()
        };
    }
    expanded.insert(expansion_key);
    let mut edges: Vec<&IcfgEdge> = icfg
        .edges
        .iter()
        .filter(|edge| {
            edge.src == id
                && (edge.kind != IcfgEdgeKind::Return
                    || edge.converges_to.is_none()
                    || edge.converges_to.as_ref() == calls.last())
        })
        .collect();
    edges.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.label.cmp(&right.label))
            .then_with(|| left.converges_to.cmp(&right.converges_to))
    });
    let mut children = Vec::new();
    for edge in edges {
        let guard = edge.label.clone().or_else(|| match edge.kind {
            IcfgEdgeKind::True => node.predicate.clone(),
            IcfgEdgeKind::False => node.predicate.as_ref().map(|value| format!("!({value})")),
            _ => None,
        });
        if edge.is_back_edge || edge.kind == IcfgEdgeKind::BackEdge {
            let target = icfg.node(&edge.dst);
            children.push(DecisionTreeNode {
                id: edge.dst.clone(),
                label: target.map_or_else(|| edge.dst.clone(), |node| node.label.clone()),
                kind: target.map_or(IcfgNodeKind::OpaqueStep, |node| node.kind),
                guard,
                effects: target.map_or_else(Vec::new, |node| node.effects.clone()),
                converges_to: Some(
                    edge.converges_to
                        .clone()
                        .unwrap_or_else(|| edge.dst.clone()),
                ),
                http_status: target.and_then(|node| node.http_status),
                ..DecisionTreeNode::default()
            });
            continue;
        }
        if edge.kind == IcfgEdgeKind::Call {
            calls.push(edge.src.clone());
        }
        let returned = (edge.kind == IcfgEdgeKind::Return && edge.converges_to.is_some())
            .then(|| calls.pop())
            .flatten();
        children.push(decision_node(
            icfg,
            &edge.dst,
            guard,
            depth + 1,
            max_depth,
            expanded,
            calls,
        ));
        if edge.kind == IcfgEdgeKind::Call {
            calls.pop();
        }
        if let Some(returned) = returned {
            calls.push(returned);
        }
    }
    DecisionTreeNode {
        id: id.into(),
        label: node.label.clone(),
        kind: node.kind,
        guard,
        effects: node.effects.clone(),
        children,
        converges_to: None,
        http_status: node.http_status,
    }
}

/// MCP 低 Token 缩进树；不包含坐标与完整节点 JSON。
pub fn decision_tree_text(view: &BusinessFlowView) -> String {
    fn append(output: &mut String, node: &DecisionTreeNode, depth: usize) {
        output.push_str(&"  ".repeat(depth));
        output.push_str(&node.label);
        if let Some(guard) = &node.guard {
            output.push_str(&format!(" [{guard}]"));
        }
        if let Some(status) = node.http_status {
            output.push_str(&format!(" → {status}"));
        }
        if let Some(target) = &node.converges_to {
            output.push_str(&format!(" ↩ {target}"));
        }
        output.push('\n');
        for child in &node.children {
            append(output, child, depth + 1);
        }
    }
    let mut output = String::new();
    for root in &view.decision_tree {
        append(&mut output, root, 0);
    }
    output
}

/// 入口节点是否属于 Phase 3 可执行入口。
pub fn is_business_entry_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Function | NodeKind::Method | NodeKind::ApiEndpoint | NodeKind::EventChannel
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::pipeline::{PipelineStage, PipelineStep};
    use std::collections::VecDeque;

    #[test]
    fn pre_pipeline_budget_fallback_never_disconnects_the_handler() {
        const ENTRY: &str = "endpoint:http:GET:/api/export";
        const HANDLER: &str = "src/api.rs::get_export";
        for (max_nodes, expect_boundary) in [(4, true), (3, false)] {
            let handler_entry = format!("{HANDLER}#entry");
            let handler_exit = format!("{HANDLER}#exit");
            let mut icfg = BusinessIcfg {
                entry_id: ENTRY.into(),
                nodes: vec![
                    IcfgNode {
                        id: ENTRY.into(),
                        kind: IcfgNodeKind::Entry,
                        ..IcfgNode::default()
                    },
                    IcfgNode {
                        id: handler_entry.clone(),
                        kind: IcfgNodeKind::Entry,
                        fn_id: Some(HANDLER.into()),
                        ..IcfgNode::default()
                    },
                    IcfgNode {
                        id: handler_exit.clone(),
                        kind: IcfgNodeKind::NormalExit,
                        fn_id: Some(HANDLER.into()),
                        http_status: Some(200),
                        ..IcfgNode::default()
                    },
                ],
                edges: vec![
                    IcfgEdge {
                        src: ENTRY.into(),
                        dst: handler_entry.clone(),
                        kind: IcfgEdgeKind::Next,
                        ..IcfgEdge::default()
                    },
                    IcfgEdge {
                        src: handler_entry.clone(),
                        dst: handler_exit.clone(),
                        kind: IcfgEdgeKind::Next,
                        ..IcfgEdge::default()
                    },
                ],
                ..BusinessIcfg::default()
            };
            let mut pipeline = RequestPipelineIr::empty(ENTRY);
            pipeline.handler_ids.push(HANDLER.into());
            pipeline.stages.push(PipelineStage {
                slot: PipelineSlot::PreGuard,
                steps: (0..2)
                    .map(|index| PipelineStep {
                        id: format!("guard:{index}"),
                        label: format!("guard {index}"),
                        order: index,
                        file: "src/api.rs".into(),
                        line: index as u32 + 1,
                        framework: "test".into(),
                        continuation_line: None,
                        abort_status: None,
                        abort_requires_guard: false,
                        skips_post_on_exception: false,
                        after_response: false,
                        matched_routes_only: false,
                    })
                    .collect(),
            });

            attach_pipeline(&mut icfg, &pipeline, max_nodes);
            assert!(icfg.truncated);
            assert!(icfg.nodes.len() <= max_nodes);
            assert_eq!(
                icfg.nodes
                    .iter()
                    .any(|node| node.kind == IcfgNodeKind::Truncated),
                expect_boundary
            );
            let mut reached = BTreeSet::new();
            let mut queue = VecDeque::from([ENTRY]);
            while let Some(id) = queue.pop_front() {
                if !reached.insert(id) {
                    continue;
                }
                queue.extend(
                    icfg.edges
                        .iter()
                        .filter(|edge| edge.src == id)
                        .map(|edge| edge.dst.as_str()),
                );
            }
            assert!(
                reached.contains(handler_exit.as_str()),
                "max_nodes={max_nodes} 时入口不得成为孤立根: {:?}",
                icfg.edges
            );
        }
    }
}
