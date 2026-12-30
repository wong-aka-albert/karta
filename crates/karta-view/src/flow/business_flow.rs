//! 统一业务流视图及四种同源投影。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::outcome::{OutcomeRow, SideEffectSlice, outcome_projection};
use karta_analysis::flow::{
    EntryCandidate, FlowOptions, discover_task_candidates, entry_flow_view,
    summary_has_write_effect,
};
use karta_analysis::icfg::{
    AnalysisMode, BusinessIcfg, FlowEffect, FlowLaneKind, IcfgEdge, IcfgEdgeKind, IcfgNode,
    IcfgNodeKind, MergedSpan, build_summary_icfg, reconcile_transactions, simple_exception_name,
};
use karta_model::filter::FilterOptions;
use karta_model::graph::{Graph, NodeId, NodeKind, Relation};
use karta_model::pipeline::{EffectKind, PipelineSlot, RequestPipelineIr};

/// 流程快照包的结构版本；旧版本缺少压缩、事务作用域与可展开目标，不得静默命中。
pub const FLOW_SNAPSHOT_SCHEMA: u32 = 2;
/// 核心任务独立预算。
pub const FLOW_TASK_LIMIT: usize = 50;

/// 统一入口风险位：覆盖全部 Contracts 接口与核心任务，而不只 Top 15 候选。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EntryRiskFlags {
    pub has_write_effect: bool,
    pub has_consistency_risk: bool,
}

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
    /// 独立核心任务（Top 50，已剔除 Contracts handler / Events 参与方）。
    pub tasks: Vec<EntryCandidate>,
    /// 过滤去重后的核心任务总数（截断前）。
    pub task_total: usize,
    /// 是否触达独立任务 Top 50 预算。
    pub task_truncated: bool,
    /// 规范入口 ID → 风险位；覆盖全部 Contracts endpoint 与核心任务。
    pub entry_risks: BTreeMap<NodeId, EntryRiskFlags>,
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
            tasks: Vec::new(),
            task_total: 0,
            task_truncated: false,
            entry_risks: BTreeMap::new(),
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
            schema: FLOW_SNAPSHOT_SCHEMA,
            views: BTreeMap::new(),
        }
    }
}

impl FlowSnapshotBundle {
    /// 是否为统一 Flow v2 可用版本；旧快照仅保证可反序列化，不具新功能。
    pub fn is_current_schema(&self) -> bool {
        self.schema >= FLOW_SNAPSHOT_SCHEMA
    }
}

/// 无源码/无 CFG 的纯内存降级入口，WASM 与嵌入式服务共用。
pub fn business_flow_view(
    graph: &Graph,
    entry: Option<&NodeId>,
    options: &FlowOptions,
) -> BusinessFlowView {
    let Some(entry) = entry else {
        let mut view = BusinessFlowView {
            candidates: entry_flow_view(graph, None, options).candidates,
            upgrade_hint: Some(
                "选择 HTTP/RPC/MCP/Event 入口；完整分支可运行 karta viz 或生成 flow snapshots"
                    .into(),
            ),
            ..BusinessFlowView::default()
        };
        enrich_flow_entry_facts(&mut view, graph, &options.filters, None);
        return view;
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
    // 函数/方法作为入口时，CFG 的通用 "entry" 标签对阅读与决策树文本都没有信息量：
    // 用图节点的真实函数名命名根入口（HTTP/事件入口本来就有自己的语义标签）。
    if let Some(entry_label) = legacy.entry.as_ref().map(|entry| entry.label.clone())
        && let Some(root) = icfg.nodes.iter_mut().find(|node| {
            node.id == icfg.entry_id && node.kind == IcfgNodeKind::Entry && node.label == "entry"
        })
    {
        root.label = entry_label;
    }
    let pipeline = graph
        .flow_index
        .as_ref()
        .and_then(|flow| flow.pipeline(entry).cloned())
        .unwrap_or_else(|| RequestPipelineIr::empty(entry.clone()));
    let max_nodes = options.max_nodes.clamp(10, 400);
    attach_pipeline(&mut icfg, &pipeline, max_nodes);
    attach_frontend_clients(&mut icfg, &pipeline, max_nodes);
    reconcile_transactions(&mut icfg);
    let mut projection = outcome_projection(&icfg);
    let sequence_events = sequence_events(&pipeline, &icfg);
    let decision_tree = decision_tree(&icfg, options.max_depth);
    let (compressed_nodes, compressed_edges, remap) = compress_icfg(&icfg.nodes, &icfg.edges);
    for row in &mut projection.outcomes {
        remap_outcome_row(row, &remap);
    }
    let upgrade_hint = (analysis_mode == AnalysisMode::DegradedSummaryOnly).then(|| {
        "当前为 RequestPipelineIr + EffectSummaryTable 降级模式；运行 Native `karta viz` 或装载 flow snapshots 查看完整 CFG/ICFG 分支".into()
    });
    let truncated = icfg.truncated || projection.truncated;
    let truncate_reason = icfg
        .truncate_reason
        .clone()
        .or_else(|| projection.truncated.then(|| "outcome_path_budget".into()));
    let mut view = BusinessFlowView {
        analysis_mode,
        entry: legacy.entry,
        candidates: Vec::new(),
        pipeline,
        icfg_nodes: compressed_nodes,
        icfg_edges: compressed_edges,
        sequence_events,
        decision_tree,
        side_effect_slice: projection.side_effect_slice,
        outcomes: projection.outcomes,
        truncated,
        truncate_reason,
        upgrade_hint,
        source_stale_warning: None,
        ..BusinessFlowView::default()
    };
    enrich_flow_entry_facts(&mut view, graph, &options.filters, None);
    view
}

/// 两节点是否可由语义压缩合并：同函数、同事务作用域、无副作用/分支/展开目标的普通线性步骤。
fn mergeable_step(node: &IcfgNode) -> bool {
    // 无仓内展开目标的纯外部/框架 CallSite（如 useState / useRef / useMemo）与普通步骤同样
    // 参与线性语义压缩；有副作用、分支、状态码、异常、展开目标或 folded 摘要的调用仍独立成卡。
    matches!(
        node.kind,
        IcfgNodeKind::ActionBlock | IcfgNodeKind::OpaqueStep | IcfgNodeKind::CallSite
    ) && node.effects.is_empty()
        && node.predicate.is_none()
        && node.http_status.is_none()
        && node.exception_type.is_none()
        && !node.folded_pure
        && node.expand_target.is_none()
}

fn merged_span(node: &IcfgNode) -> MergedSpan {
    MergedSpan {
        id: node.id.clone(),
        label: node.label.clone(),
        file: node.file.clone(),
        line: node.line,
    }
}

fn is_back_edge(edge: &IcfgEdge) -> bool {
    edge.is_back_edge || edge.kind == IcfgEdgeKind::BackEdge
}

/// 判断 LoopHeader 是否包裹纯顺序无分支循环体；是则返回 `(体首节点, 全部回边尾节点)`。
fn branchless_loop_shape(
    nodes: &[IcfgNode],
    edges: &[IcfgEdge],
    header_id: &str,
) -> Option<(String, Vec<String>)> {
    let by_id: BTreeMap<&str, &IcfgNode> =
        nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let header = by_id.get(header_id)?;
    if header.kind != IcfgNodeKind::LoopHeader {
        return None;
    }
    let tails: BTreeSet<String> = edges
        .iter()
        .filter(|edge| edge.dst == header_id && is_back_edge(edge))
        .map(|edge| edge.src.clone())
        .collect();
    if tails.is_empty() {
        return None;
    }
    let mut forward: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in edges.iter().filter(|edge| !is_back_edge(edge)) {
        if by_id.contains_key(edge.src.as_str()) && by_id.contains_key(edge.dst.as_str()) {
            forward
                .entry(edge.src.as_str())
                .or_default()
                .push(edge.dst.as_str());
        }
    }
    let reaches_tail = |target: &str| -> bool {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut pending = vec![target];
        while let Some(current) = pending.pop() {
            if current == header_id || !seen.insert(current) {
                continue;
            }
            if tails.contains(current) {
                return true;
            }
            for next in forward.get(current).into_iter().flatten() {
                if *next != header_id {
                    pending.push(*next);
                }
            }
        }
        false
    };
    let mut body_entries: Vec<String> = Vec::new();
    for edge in edges
        .iter()
        .filter(|edge| edge.src == header_id && !is_back_edge(edge))
    {
        if reaches_tail(edge.dst.as_str()) && !body_entries.contains(&edge.dst) {
            body_entries.push(edge.dst.clone());
        }
    }
    if body_entries.len() != 1 {
        return None;
    }
    let anchor = body_entries.first()?.clone();
    let mut region: BTreeSet<&str> = BTreeSet::new();
    let mut pending = vec![anchor.as_str()];
    while let Some(current) = pending.pop() {
        if current == header_id || !region.insert(current) {
            continue;
        }
        let node = by_id.get(current)?;
        if !matches!(
            node.kind,
            IcfgNodeKind::ActionBlock
                | IcfgNodeKind::CallSite
                | IcfgNodeKind::EffectPrim
                | IcfgNodeKind::OpaqueStep
        ) || node.predicate.is_some()
            || node.http_status.is_some()
            || node.exception_type.is_some()
        {
            return None;
        }
        for next in forward.get(current).into_iter().flatten() {
            if *next == header_id {
                return None;
            }
            pending.push(*next);
        }
    }
    if !tails.iter().all(|tail| region.contains(tail.as_str())) {
        return None;
    }
    // 回边源头必须是体尾：若体尾还有正向后继，说明存在 break/提前离开，不能按无分支折叠。
    if tails.iter().any(|tail| {
        forward
            .get(tail.as_str())
            .is_some_and(|targets| targets.iter().any(|target| region.contains(target)))
    }) {
        return None;
    }
    let mut sorted_tails: Vec<String> = tails.into_iter().collect();
    sorted_tails.sort();
    Some((anchor, sorted_tails))
}

/// 折叠无分支循环头：头卡消失，体首节点承接入口，体的全部回边尾节点承接循环出口。
fn fold_branchless_loop_headers(
    nodes: &mut Vec<IcfgNode>,
    edges: &mut Vec<IcfgEdge>,
    remap: &mut BTreeMap<String, String>,
) {
    let headers: Vec<String> = nodes
        .iter()
        .filter(|node| node.kind == IcfgNodeKind::LoopHeader)
        .map(|node| node.id.clone())
        .collect();
    for header_id in headers {
        let Some((anchor, tails)) = branchless_loop_shape(nodes, edges, &header_id) else {
            continue;
        };
        let Some(header_node) = nodes.iter().find(|node| node.id == header_id).cloned() else {
            continue;
        };
        let mut rewritten: Vec<IcfgEdge> = Vec::with_capacity(edges.len());
        let mut exits: Vec<IcfgEdge> = Vec::new();
        for mut edge in edges.drain(..) {
            if edge.src == header_id {
                if is_back_edge(&edge) || edge.dst == anchor {
                    continue;
                }
                // LoopExit：改由每个回边体尾挂到循环后继，保留真实出口。
                exits.push(edge);
                continue;
            }
            if edge.dst == header_id {
                if is_back_edge(&edge) {
                    if edge.src == anchor {
                        // 单节点循环体折叠成这一张卡：自回环不再画出独立环线。
                        continue;
                    }
                    edge.dst = anchor.clone();
                } else {
                    edge.dst = anchor.clone();
                }
                rewritten.push(edge);
                continue;
            }
            rewritten.push(edge);
        }
        for template in exits {
            for tail in &tails {
                let mut edge = template.clone();
                edge.src = tail.clone();
                edge.is_back_edge = false;
                if edge.kind == IcfgEdgeKind::BackEdge {
                    edge.kind = IcfgEdgeKind::Next;
                }
                rewritten.push(edge);
            }
        }
        *edges = rewritten;
        nodes.retain(|node| node.id != header_id);
        if let Some(target) = nodes.iter_mut().find(|node| node.id == anchor) {
            let mut spans = vec![merged_span(&header_node)];
            spans.append(&mut target.merged_spans);
            let mut seen: BTreeSet<String> = BTreeSet::new();
            target.merged_spans = spans
                .into_iter()
                .filter(|span| seen.insert(span.id.clone()))
                .collect();
        }
        remap.insert(header_id, anchor);
    }
}

fn absorbable_anchor(node: &IcfgNode) -> bool {
    matches!(node.kind, IcfgNodeKind::CallSite | IcfgNodeKind::EffectPrim)
}

/// 展示层语义压缩：严格单入单出、同函数、同事务作用域的普通步骤并入相邻业务卡；
/// 展开函数的重复入口与无分支循环头在压缩前收口。返回 `raw_id → display_id` 映射。
fn compress_icfg(
    raw_nodes: &[IcfgNode],
    raw_edges: &[IcfgEdge],
) -> (Vec<IcfgNode>, Vec<IcfgEdge>, BTreeMap<String, String>) {
    let mut nodes = raw_nodes.to_vec();
    let mut edges = raw_edges.to_vec();
    let mut remap: BTreeMap<String, String> = raw_nodes
        .iter()
        .map(|node| (node.id.clone(), node.id.clone()))
        .collect();
    // 展开函数的真实 Entry 节点保留为函数体分组头（折叠态对应 `fn#folded` 摘要卡）：
    // 调用点只负责表达调用，不能替被调函数入口承担身份/收起位置。
    fold_branchless_loop_headers(&mut nodes, &mut edges, &mut remap);

    let mut incoming: BTreeMap<&str, Vec<&IcfgEdge>> = BTreeMap::new();
    let mut outgoing: BTreeMap<&str, Vec<&IcfgEdge>> = BTreeMap::new();
    for edge in &edges {
        incoming.entry(edge.dst.as_str()).or_default().push(edge);
        outgoing.entry(edge.src.as_str()).or_default().push(edge);
    }
    let index_by_id: BTreeMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    let linear_next = |node: &IcfgNode| -> Option<usize> {
        if !mergeable_step(node) {
            return None;
        }
        let ins = incoming.get(node.id.as_str())?;
        let outs = outgoing.get(node.id.as_str())?;
        if ins.len() != 1 || outs.len() != 1 {
            return None;
        }
        let next_edge = outs[0];
        if ins[0].kind != IcfgEdgeKind::Next
            || next_edge.kind != IcfgEdgeKind::Next
            || next_edge.is_back_edge
            || ins[0].is_back_edge
        {
            return None;
        }
        let next = *index_by_id.get(next_edge.dst.as_str())?;
        Some(next)
    };
    let mut visited = vec![false; nodes.len()];
    let mut absorbed: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut output_nodes: Vec<IcfgNode> = Vec::with_capacity(nodes.len());
    let mut display_by_index: Vec<usize> = (0..nodes.len()).collect();
    for start in 0..nodes.len() {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut chain = vec![start];
        let mut current = start;
        if let Some(mut next) = linear_next(&nodes[current]) {
            while !visited[next]
                && nodes[current].fn_id.is_some()
                && nodes[next].fn_id == nodes[current].fn_id
                && nodes[next].tx_scope == nodes[current].tx_scope
                && mergeable_step(&nodes[next])
            {
                visited[next] = true;
                chain.push(next);
                current = next;
                match linear_next(&nodes[current]) {
                    Some(candidate)
                        if candidate != start
                            && nodes[start].fn_id.is_some()
                            && nodes[candidate].fn_id == nodes[start].fn_id
                            && nodes[candidate].tx_scope == nodes[start].tx_scope =>
                    {
                        next = candidate;
                    }
                    _ => break,
                }
            }
        }
        // 纯整理步骤（如赋值/局部 reduce）若紧跟业务调用或副作用节点，直接吸收为它的
        // 前导合并片段，不单独占一张卡；无后继业务节点的普通链仍合并成一张卡。
        let absorb_into = if mergeable_step(&nodes[start])
            && chain.iter().all(|&index| mergeable_step(&nodes[index]))
        {
            linear_next(&nodes[current]).filter(|&candidate| {
                candidate != start
                    && !visited[candidate]
                    && !mergeable_step(&nodes[candidate])
                    && absorbable_anchor(&nodes[candidate])
                    && nodes[start].fn_id.is_some()
                    && nodes[candidate].fn_id == nodes[start].fn_id
                    && nodes[candidate].tx_scope == nodes[start].tx_scope
            })
        } else {
            None
        };
        if let Some(anchor) = absorb_into {
            absorbed.entry(anchor).or_default().extend(chain);
            continue;
        }
        let absorbed_here = absorbed.remove(&start).unwrap_or_default();
        let display_index = output_nodes.len();
        for &raw_index in absorbed_here.iter().chain(chain.iter()) {
            display_by_index[raw_index] = display_index;
        }
        let mut merged = nodes[start].clone();
        let display_id = merged.id.clone();
        for &raw_index in chain.iter().skip(1) {
            remap.insert(nodes[raw_index].id.clone(), display_id.clone());
        }
        for &raw_index in &absorbed_here {
            remap.insert(nodes[raw_index].id.clone(), display_id.clone());
        }
        let has_merged = !absorbed_here.is_empty() || chain.len() > 1;
        if has_merged {
            let seeded = std::mem::take(&mut merged.merged_spans);
            let mut spans = Vec::new();
            for &index in &absorbed_here {
                spans.push(merged_span(&nodes[index]));
            }
            spans.extend(seeded);
            if chain.len() > 1 {
                for &index in &chain {
                    spans.push(merged_span(&nodes[index]));
                }
            } else {
                spans.push(merged_span(&nodes[start]));
            }
            let mut seen = BTreeSet::new();
            merged.merged_spans = spans
                .into_iter()
                .filter(|span| seen.insert(span.id.clone()))
                .collect();
        } else if !merged.merged_spans.is_empty() {
            // 只折叠了循环头：保留头片段并附上体首节点，确保合并说明可见。
            let own = merged_span(&nodes[start]);
            if merged.merged_spans.iter().all(|span| span.id != own.id) {
                merged.merged_spans.push(own);
            }
        }
        output_nodes.push(merged);
    }
    let mut output_edges: Vec<IcfgEdge> = Vec::with_capacity(edges.len());
    for edge in &edges {
        let (Some(&src_raw), Some(&dst_raw)) = (
            index_by_id.get(edge.src.as_str()),
            index_by_id.get(edge.dst.as_str()),
        ) else {
            continue;
        };
        let mut mapped = edge.clone();
        mapped.src = output_nodes[display_by_index[src_raw]].id.clone();
        mapped.dst = output_nodes[display_by_index[dst_raw]].id.clone();
        if mapped.src == mapped.dst && edge.src != edge.dst {
            continue;
        }
        output_edges.push(mapped);
    }
    output_edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.label.cmp(&right.label))
    });
    output_edges.dedup();
    (output_nodes, output_edges, remap)
}

fn remap_outcome_row(row: &mut OutcomeRow, remap: &BTreeMap<String, String>) {
    let mut seen = BTreeSet::new();
    row.path_node_ids = row
        .path_node_ids
        .iter()
        .filter_map(|id| remap.get(id).or(Some(id)).cloned())
        .filter(|id| seen.insert(id.clone()))
        .collect();
    if let Some(anchor) = &mut row.early_exit_anchor
        && let Some(mapped) = remap.get(&anchor.node_id)
    {
        anchor.node_id = mapped.clone();
    }
}

fn entry_view_has_risk(view: Option<&BusinessFlowView>) -> bool {
    view.is_some_and(|view| {
        view.icfg_nodes.iter().any(|node| {
            node.effects
                .iter()
                .any(|effect| effect.consistency_risk.is_some())
        })
    })
}

fn endpoint_write_effect(graph: &Graph, id: &str) -> bool {
    if summary_has_write_effect(graph, id) {
        return true;
    }
    graph
        .out_edges(id)
        .filter(|edge| edge.relation == Relation::HandledBy)
        .any(|edge| summary_has_write_effect(graph, &edge.dst))
}

fn entry_risk_flags(
    graph: &Graph,
    id: &str,
    snapshots: Option<&FlowSnapshotBundle>,
) -> EntryRiskFlags {
    let has_consistency_risk = snapshots.is_some_and(|bundle| {
        if entry_view_has_risk(bundle.views.get(id)) {
            return true;
        }
        graph.node(id).is_some_and(|node| {
            node.kind == NodeKind::ApiEndpoint
                && graph
                    .out_edges(id)
                    .filter(|edge| edge.relation == Relation::HandledBy)
                    .any(|edge| entry_view_has_risk(bundle.views.get(&edge.dst)))
        })
    });
    let has_write_effect = match graph.node(id).map(|node| node.kind) {
        Some(NodeKind::ApiEndpoint) => endpoint_write_effect(graph, id),
        _ => summary_has_write_effect(graph, id),
    };
    EntryRiskFlags {
        has_write_effect,
        has_consistency_risk,
    }
}

fn covered_non_task_symbols(graph: &Graph) -> BTreeSet<String> {
    let mut covered = BTreeSet::new();
    for edge in graph.edges() {
        match edge.relation {
            Relation::HandledBy => {
                covered.insert(edge.dst.clone());
            }
            Relation::PublishesEvent | Relation::SubscribesEvent => {
                let src_channel = graph
                    .node(&edge.src)
                    .is_some_and(|node| node.kind == NodeKind::EventChannel);
                let dst_channel = graph
                    .node(&edge.dst)
                    .is_some_and(|node| node.kind == NodeKind::EventChannel);
                if src_channel {
                    covered.insert(edge.dst.clone());
                } else if dst_channel {
                    covered.insert(edge.src.clone());
                }
            }
            _ => {}
        }
    }
    covered
}

/// 统一装配 helper：由同一代图与已结算快照生成核心任务与全部接口风险位。
///
/// 纯图/无快照调用安全降级：任务仍可发现，风险位保守为 `false`。
pub fn enrich_flow_entry_facts(
    view: &mut BusinessFlowView,
    graph: &Graph,
    filters: &FilterOptions,
    snapshots: Option<&FlowSnapshotBundle>,
) {
    let covered = covered_non_task_symbols(graph);
    let mut tasks: Vec<EntryCandidate> = discover_task_candidates(graph, filters)
        .into_iter()
        .filter(|candidate| !covered.contains(&candidate.id))
        .collect();
    view.task_total = tasks.len();
    view.task_truncated = tasks.len() > FLOW_TASK_LIMIT;
    let all_tasks = tasks.clone();
    tasks.truncate(FLOW_TASK_LIMIT);
    // 既有 candidates 与 entry 也回填同代风险，保持旧客户端字段可用。
    for candidate in view
        .candidates
        .iter_mut()
        .chain(view.entry.iter_mut())
        .chain(tasks.iter_mut())
    {
        let flags = entry_risk_flags(graph, &candidate.id, snapshots);
        candidate.has_consistency_risk = flags.has_consistency_risk;
        candidate.has_write_effect = flags.has_write_effect;
    }
    view.tasks = tasks;
    let mut risks: BTreeMap<NodeId, EntryRiskFlags> = BTreeMap::new();
    for node in graph.nodes() {
        if node.kind == NodeKind::ApiEndpoint {
            risks.insert(
                node.id.clone(),
                entry_risk_flags(graph, &node.id, snapshots),
            );
        }
    }
    for candidate in &all_tasks {
        let in_visible_tasks = view.tasks.iter().any(|task| task.id == candidate.id);
        let flags = if in_visible_tasks {
            EntryRiskFlags {
                has_write_effect: candidate.has_write_effect,
                has_consistency_risk: candidate.has_consistency_risk,
            }
        } else {
            entry_risk_flags(graph, &candidate.id, snapshots)
        };
        risks.insert(candidate.id.clone(), flags);
    }
    view.entry_risks = risks;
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
        ..IcfgNode::default()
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
    // `fetch` 响应守卫(`res.ok`/`res.status` 的逐行提示)只是前端包装函数的实现细节：
    // 触发端已经由 `include_callers` 的调用入口摘要卡表达，不再把每个分支灌进 L3 主图。
    // Axios 等真正的请求/响应拦截器继续按管线挂载。
    let mut pre: Vec<_> = pipeline
        .frontend_clients
        .iter()
        .filter(|fact| {
            fact.client != "fetch"
                && matches!(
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
        .filter(|fact| fact.client != "fetch" && fact.slot == PipelineSlot::PostTransform)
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
    #[test]
    fn semantic_compression_keeps_expanded_entry_as_group_header_and_folds_branchless_loop() {
        let n = |id: &str, kind: IcfgNodeKind, fn_id: &str, line: u32, label: &str| IcfgNode {
            id: id.into(),
            kind,
            fn_id: Some(fn_id.into()),
            label: label.into(),
            line,
            ..IcfgNode::default()
        };
        let e = |src: &str, dst: &str, kind: IcfgEdgeKind| IcfgEdge {
            src: src.into(),
            dst: dst.into(),
            kind,
            ..IcfgEdge::default()
        };
        let mut write = n(
            "callee#write",
            IcfgNodeKind::CallSite,
            "callee",
            13,
            "INSERT orders",
        );
        write.effects = vec![FlowEffect {
            kind: EffectKind::DbWrite,
            resource: "orders".into(),
            ..FlowEffect::default()
        }];
        let mut back = e("callee#write", "callee#loop", IcfgEdgeKind::BackEdge);
        back.is_back_edge = true;
        let mut caller_call = n(
            "caller#call",
            IcfgNodeKind::CallSite,
            "caller",
            3,
            "createOrder(input)",
        );
        caller_call.expand_target = Some("callee".into());
        let raw_nodes = vec![
            n("caller#entry", IcfgNodeKind::Entry, "caller", 1, "entry"),
            n(
                "caller#n1",
                IcfgNodeKind::ActionBlock,
                "caller",
                2,
                "const input = req.body",
            ),
            caller_call,
            n("callee#entry", IcfgNodeKind::Entry, "callee", 10, "entry"),
            n(
                "callee#n1",
                IcfgNodeKind::ActionBlock,
                "callee",
                11,
                "input.lines.reduce(...)",
            ),
            n(
                "callee#loop",
                IcfgNodeKind::LoopHeader,
                "callee",
                12,
                "for (const line of input.lines)",
            ),
            write,
            n(
                "callee#n2",
                IcfgNodeKind::CallSite,
                "callee",
                14,
                "producer.send(topic)",
            ),
            n(
                "callee#exit",
                IcfgNodeKind::NormalExit,
                "callee",
                15,
                "return",
            ),
        ];
        let raw_edges = vec![
            e("caller#entry", "caller#n1", IcfgEdgeKind::Next),
            e("caller#n1", "caller#call", IcfgEdgeKind::Next),
            e("caller#call", "callee#entry", IcfgEdgeKind::Call),
            e("callee#entry", "callee#n1", IcfgEdgeKind::Next),
            e("callee#n1", "callee#loop", IcfgEdgeKind::Next),
            e("callee#loop", "callee#write", IcfgEdgeKind::Next),
            e("callee#loop", "callee#n2", IcfgEdgeKind::Next),
            back,
            e("callee#n2", "callee#exit", IcfgEdgeKind::Next),
        ];
        let (nodes, edges, remap) = compress_icfg(&raw_nodes, &raw_edges);
        let ids: Vec<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
        assert!(ids.contains(&"caller#call"), "{ids:?}");
        assert!(
            ids.contains(&"callee#entry"),
            "展开函数入口必须保留为真实分组头:{ids:?}"
        );
        assert!(!ids.contains(&"callee#loop"), "无分支循环头被折叠:{ids:?}");
        assert!(!ids.contains(&"callee#n1"), "纯整理 reduce 被吸收:{ids:?}");
        assert_eq!(
            remap.get("callee#entry").map(String::as_str),
            Some("callee#entry")
        );
        assert!(
            edges
                .iter()
                .any(|edge| edge.src == "caller#call" && edge.dst == "callee#entry"),
            "调用点必须连到被调函数真实入口:{edges:?}"
        );
        assert!(
            edges
                .iter()
                .any(|edge| edge.src == "callee#entry" && edge.dst == "callee#write"),
            "分组头必须连到函数体首节点:{edges:?}"
        );
        let folded = nodes
            .iter()
            .find(|node| node.id == "callee#write")
            .expect("业务写节点保留");
        let labels: Vec<&str> = folded
            .merged_spans
            .iter()
            .map(|span| span.label.as_str())
            .collect();
        assert!(
            labels.iter().any(|label| label.contains("reduce")),
            "{labels:?}"
        );
        assert!(
            labels.iter().any(|label| label.contains("for (const line")),
            "{labels:?}"
        );
        assert!(
            edges
                .iter()
                .any(|edge| edge.src == "callee#write" && edge.dst == "callee#n2"),
            "折叠单节点循环体后仍连到循环后继:{edges:?}"
        );
        assert!(
            !edges
                .iter()
                .any(|edge| edge.src == "callee#write" && edge.dst == "callee#write"),
            "单节点体折叠后不保留自回环:{edges:?}"
        );
    }

    #[test]
    fn semantic_compression_merges_linear_external_callsites_and_keeps_spans() {
        let call = |index: usize| IcfgNode {
            id: format!("fn#call{index}"),
            kind: IcfgNodeKind::CallSite,
            fn_id: Some("fn".into()),
            label: format!("useHook{index}(value)"),
            line: 10 + index as u32,
            ..IcfgNode::default()
        };
        let edge = |src: String, dst: String| IcfgEdge {
            src,
            dst,
            kind: IcfgEdgeKind::Next,
            ..IcfgEdge::default()
        };
        let labels = [
            "useState(0)",
            "useRef(null)",
            "useMemo(() => load(), [])",
            "useCallback(() => save(), [])",
            "useEffect(() => subscribe(), [])",
            "useState(false)",
            "useRef<number | null>(null)",
            "useMemo(() => normalize(), [value])",
            "useCallback(() => reset(), [])",
            "useEffect(() => cleanup(), [])",
            "console.log(value)",
            "Object.keys(input).map(Number)",
        ];
        let mut raw_nodes = vec![IcfgNode {
            id: "fn#entry".into(),
            kind: IcfgNodeKind::Entry,
            fn_id: Some("fn".into()),
            label: "DsmView".into(),
            line: 1,
            ..IcfgNode::default()
        }];
        for (index, label) in labels.iter().enumerate() {
            let mut node = call(index);
            node.label = (*label).into();
            raw_nodes.push(node);
        }
        raw_nodes.push(IcfgNode {
            id: "fn#exit".into(),
            kind: IcfgNodeKind::NormalExit,
            fn_id: Some("fn".into()),
            label: "return".into(),
            line: 30,
            ..IcfgNode::default()
        });
        let mut raw_edges = vec![edge("fn#entry".into(), "fn#call0".into())];
        for index in 0..labels.len() - 1 {
            raw_edges.push(edge(
                format!("fn#call{index}"),
                format!("fn#call{}", index + 1),
            ));
        }
        raw_edges.push(edge(
            format!("fn#call{}", labels.len() - 1),
            "fn#exit".into(),
        ));

        let (nodes, edges, remap) = compress_icfg(&raw_nodes, &raw_edges);
        assert_eq!(
            nodes
                .iter()
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>(),
            vec!["fn#entry", "fn#call0", "fn#exit"]
        );
        let summary = nodes
            .iter()
            .find(|node| node.id == "fn#call0")
            .expect("线性外部调用合并摘要卡");
        assert_eq!(summary.kind, IcfgNodeKind::CallSite);
        assert_eq!(summary.merged_spans.len(), labels.len());
        for label in labels {
            assert!(
                summary.merged_spans.iter().any(|span| span.label == label),
                "merged_spans 丢失 {label}"
            );
        }
        for index in 1..labels.len() {
            let raw_id = format!("fn#call{index}");
            assert_eq!(remap.get(&raw_id).map(String::as_str), Some("fn#call0"));
        }
        assert_eq!(edges.len(), 2);
        assert!(
            edges
                .iter()
                .any(|item| item.src == "fn#entry" && item.dst == "fn#call0")
        );
        assert!(
            edges
                .iter()
                .any(|item| item.src == "fn#call0" && item.dst == "fn#exit")
        );
    }

    #[test]
    fn semantic_compression_keeps_branching_loop_header() {
        let loop_header = IcfgNode {
            id: "fn#loop".into(),
            kind: IcfgNodeKind::LoopHeader,
            fn_id: Some("fn".into()),
            label: "while (!done)".into(),
            line: 2,
            ..IcfgNode::default()
        };
        let branch = IcfgNode {
            id: "fn#branch".into(),
            kind: IcfgNodeKind::BranchHead,
            fn_id: Some("fn".into()),
            predicate: Some("done".into()),
            line: 3,
            ..IcfgNode::default()
        };
        let nodes = vec![
            IcfgNode {
                id: "fn#entry".into(),
                kind: IcfgNodeKind::Entry,
                fn_id: Some("fn".into()),
                ..IcfgNode::default()
            },
            loop_header,
            branch,
            IcfgNode {
                id: "fn#exit".into(),
                kind: IcfgNodeKind::NormalExit,
                fn_id: Some("fn".into()),
                ..IcfgNode::default()
            },
        ];
        let edges = vec![
            IcfgEdge {
                src: "fn#entry".into(),
                dst: "fn#loop".into(),
                kind: IcfgEdgeKind::Next,
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "fn#loop".into(),
                dst: "fn#branch".into(),
                kind: IcfgEdgeKind::Next,
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "fn#branch".into(),
                dst: "fn#loop".into(),
                kind: IcfgEdgeKind::Next,
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "fn#branch".into(),
                dst: "fn#exit".into(),
                kind: IcfgEdgeKind::Next,
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "fn#loop".into(),
                dst: "fn#exit".into(),
                kind: IcfgEdgeKind::Next,
                ..IcfgEdge::default()
            },
        ];
        let (compressed, _, _) = compress_icfg(&nodes, &edges);
        assert!(
            compressed.iter().any(|node| node.id == "fn#loop"),
            "有分支循环保留循环头"
        );
    }

    #[test]
    fn fetch_response_guards_are_not_attached_as_l3_interceptor_nodes() {
        let handler = "src/api.rs::handler";
        let mut icfg = BusinessIcfg {
            entry_id: "endpoint:http:POST:/api/orders".into(),
            nodes: vec![
                IcfgNode {
                    id: "endpoint:http:POST:/api/orders".into(),
                    kind: IcfgNodeKind::Entry,
                    ..IcfgNode::default()
                },
                IcfgNode {
                    id: "src/api.rs::handler#entry".into(),
                    kind: IcfgNodeKind::Entry,
                    fn_id: Some(handler.into()),
                    ..IcfgNode::default()
                },
                IcfgNode {
                    id: "src/api.rs::handler#exit".into(),
                    kind: IcfgNodeKind::NormalExit,
                    fn_id: Some(handler.into()),
                    http_status: Some(202),
                    ..IcfgNode::default()
                },
            ],
            edges: vec![
                IcfgEdge {
                    src: "endpoint:http:POST:/api/orders".into(),
                    dst: "src/api.rs::handler#entry".into(),
                    kind: IcfgEdgeKind::Next,
                    ..IcfgEdge::default()
                },
                IcfgEdge {
                    src: "src/api.rs::handler#entry".into(),
                    dst: "src/api.rs::handler#exit".into(),
                    kind: IcfgEdgeKind::Next,
                    ..IcfgEdge::default()
                },
            ],
            ..BusinessIcfg::default()
        };
        let mut pipeline = RequestPipelineIr::empty("endpoint:http:POST:/api/orders");
        for (index, label) in ["res.ok guard", "res.status guard"].iter().enumerate() {
            pipeline
                .frontend_clients
                .push(karta_model::ClientInterceptorFact {
                    client: "fetch".into(),
                    owner_fn: Some("web/src/api/client.ts::request".into()),
                    endpoint_id: Some("endpoint:http:POST:/api/orders".into()),
                    slot: PipelineSlot::PostTransform,
                    interceptor: (*label).into(),
                    rejected_status: (index == 1).then_some(401),
                    file: "web/src/api/client.ts".into(),
                    line: 100 + index as u32,
                    order: index as i32,
                });
        }
        pipeline
            .frontend_clients
            .push(karta_model::ClientInterceptorFact {
                client: "api".into(),
                owner_fn: Some("web/src/api/client.ts::request".into()),
                endpoint_id: Some("endpoint:http:POST:/api/orders".into()),
                slot: PipelineSlot::PostTransform,
                interceptor: "decode".into(),
                file: "web/src/api/client.ts".into(),
                line: 120,
                order: 1,
                ..karta_model::ClientInterceptorFact::default()
            });
        attach_frontend_clients(&mut icfg, &pipeline, 100);
        assert!(
            !icfg
                .nodes
                .iter()
                .any(|node| node.label.contains("res.ok guard")),
            "fetch 守卫不灌入主图"
        );
        assert!(
            !icfg
                .nodes
                .iter()
                .any(|node| node.label.contains("res.status guard"))
        );
        assert!(
            icfg.nodes
                .iter()
                .any(|node| node.id.starts_with("client:post:") && node.label == "decode"),
            "真实响应拦截器仍保留"
        );
        assert_eq!(
            icfg.nodes
                .iter()
                .filter(|node| node.id.starts_with("client:response:"))
                .count(),
            1
        );
    }
}
