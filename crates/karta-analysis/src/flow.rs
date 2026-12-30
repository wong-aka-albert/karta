//! 共享执行流遍历引擎：确定性入口发现与有界有序调用切片。
//!
//! 本模块只依赖图模型、过滤器与物理分组口径，位于 `icfg` 与视图投影之下：
//! ICFG 摘要降级与 `view/business_flow` 都单向消费这里的确定性调用切片，
//! 不反向依赖任何视图或落盘模块。

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use karta_model::filter::FilterOptions;
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeId, NodeKind, Relation};
use karta_model::hierarchy::{group_of, label_of_group};
use karta_model::ordered::{OrderedMap, OrderedSet};

pub use karta_model::pipeline::{EffectKind, EntryKind};

/// 入口候选条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryCandidate {
    pub id: NodeId,
    pub label: String,
    pub kind: NodeKind,
    pub entry_kind: EntryKind,
    pub file: String,
    pub line: u32,
    pub group: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 默认三跳内可触达的顶层分组数。
    pub reachable_groups: usize,
    /// 直接出向调用边数。
    pub out_degree: usize,
    /// 可达路径上是否存在确定性外部/持久化写入（显式排除纯内存 StateMut）。
    #[serde(default)]
    pub has_write_effect: bool,
    /// 一致性风险；分析层默认 false，由同代已结算快照在装配层回填。
    #[serde(default)]
    pub has_consistency_risk: bool,
}

/// 泳道聚合粒度。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowLaneGranularity {
    /// 按顶层分组划分泳道。
    #[default]
    Group,
    /// 按文件划分泳道。
    File,
}

/// 调用步骤的图论分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowEdgeKind {
    /// 正常前向调用。
    Call,
    /// 目标仍在当前递归栈中。
    BackEdge,
    /// 目标已在切片中展开过。
    Revisit,
}

/// 执行流投影选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowOptions {
    pub filters: FilterOptions,
    pub lane_granularity: FlowLaneGranularity,
    pub max_depth: usize,
    pub max_steps: usize,
    pub max_nodes: usize,
    pub max_visited: usize,
    pub collapse_same_lane: bool,
    pub collapse_fanout_over: usize,
    /// 端点入口默认串联 TS/JS 等前端 CallsEndpoint 调用方。
    pub include_callers: bool,
}

impl Default for FlowOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions {
                hide_tests: true,
                relations: vec![
                    Relation::Calls,
                    Relation::CallsEndpoint,
                    Relation::HandledBy,
                    Relation::SubscribesEvent,
                ],
                ..FilterOptions::default()
            },
            lane_granularity: FlowLaneGranularity::Group,
            max_depth: 6,
            max_steps: 120,
            max_nodes: 180,
            max_visited: 5_000,
            collapse_same_lane: false,
            collapse_fanout_over: 25,
            include_callers: true,
        }
    }
}

impl FlowOptions {
    fn clamped(&self) -> Self {
        let mut options = self.clone();
        options.max_depth = options.max_depth.clamp(1, 8);
        options.max_steps = options.max_steps.clamp(10, 400);
        options.max_nodes = options.max_nodes.clamp(10, 400);
        options.max_visited = options.max_visited.clamp(100, 20_000);
        options
    }
}

/// 一个执行流泳道。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowLane {
    pub id: String,
    pub label: String,
    pub path: String,
    pub file_count: usize,
    pub step_count: usize,
}

/// 执行流中的符号节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowNode {
    pub id: NodeId,
    pub label: String,
    pub kind: NodeKind,
    pub lane_id: String,
    pub file: String,
    pub line: u32,
    pub end_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    pub depth: usize,
    pub is_test: bool,
    pub is_utility: bool,
    pub expanded_children: bool,
}

/// 一个有序调用步骤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowStep {
    pub step_index: usize,
    pub call_order: String,
    pub depth: usize,
    pub src: NodeId,
    pub dst: NodeId,
    pub src_lane: String,
    pub dst_lane: String,
    pub cross_lane: bool,
    pub edge_kind: FlowEdgeKind,
    pub confidence: Confidence,
    pub file: String,
    pub line: u32,
}

/// 业务入口执行流完整投影。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryFlowView {
    pub entry: Option<EntryCandidate>,
    pub candidates: Vec<EntryCandidate>,
    pub lanes: Vec<FlowLane>,
    pub nodes: Vec<FlowNode>,
    pub steps: Vec<FlowStep>,
    pub truncated: bool,
    pub truncate_reason: Option<String>,
}

/// 按三级启发式发现业务入口，最多返回 15 个。
pub fn discover_entry_points(
    graph: &Graph,
    filters: &FilterOptions,
    limit: usize,
) -> Vec<EntryCandidate> {
    if limit == 0 {
        return Vec::new();
    }
    let adjacency = call_adjacency(graph, filters);
    let mut candidates = Vec::new();
    for node in graph.nodes() {
        if !matches!(
            node.kind,
            NodeKind::Function | NodeKind::Method | NodeKind::ApiEndpoint | NodeKind::EventChannel
        ) || (filters.hide_tests && node.is_test_heuristic())
        {
            continue;
        }
        let out_degree = adjacency.get(&node.id).map_or(0, Vec::len);
        let Some(entry_kind) = classify_entry(graph, node, out_degree) else {
            continue;
        };
        candidates.push(entry_candidate(graph, node, entry_kind, &adjacency));
    }
    candidates.sort_by(|left, right| {
        left.entry_kind
            .cmp(&right.entry_kind)
            .then_with(|| right.reachable_groups.cmp(&left.reachable_groups))
            .then_with(|| right.out_degree.cmp(&left.out_degree))
            .then_with(|| left.id.cmp(&right.id))
    });
    select_balanced(candidates, limit)
}

fn select_balanced(sorted: Vec<EntryCandidate>, limit: usize) -> Vec<EntryCandidate> {
    let cap = limit.min(15);
    if sorted.len() <= cap {
        return sorted;
    }
    let present_kinds: OrderedSet<EntryKind> = sorted
        .iter()
        .map(|candidate| candidate.entry_kind)
        .collect();
    let kind_floor = (cap / present_kinds.len().max(1)).max(3);
    let mut selected = vec![false; sorted.len()];
    let mut picked = 0usize;
    let mut by_kind: OrderedMap<EntryKind, usize> = OrderedMap::new();
    let mut by_kind_file: OrderedMap<(EntryKind, &str), usize> = OrderedMap::new();

    for (index, candidate) in sorted.iter().enumerate() {
        if picked >= cap {
            break;
        }
        let kind_count = by_kind.get(&candidate.entry_kind).copied().unwrap_or(0);
        let file_count = by_kind_file
            .get(&(candidate.entry_kind, candidate.file.as_str()))
            .copied()
            .unwrap_or(0);
        if kind_count < kind_floor && file_count < 2 {
            selected[index] = true;
            picked += 1;
            *by_kind.entry(candidate.entry_kind).or_default() += 1;
            *by_kind_file
                .entry((candidate.entry_kind, candidate.file.as_str()))
                .or_default() += 1;
        }
    }

    for (index, candidate) in sorted.iter().enumerate() {
        if picked >= cap {
            break;
        }
        if selected[index] {
            continue;
        }
        let file_count = by_kind_file
            .get(&(candidate.entry_kind, candidate.file.as_str()))
            .copied()
            .unwrap_or(0);
        if file_count < 3 {
            selected[index] = true;
            picked += 1;
            *by_kind_file
                .entry((candidate.entry_kind, candidate.file.as_str()))
                .or_default() += 1;
        }
    }

    for (index, flag) in selected.iter_mut().enumerate() {
        if picked >= cap {
            break;
        }
        if !*flag {
            *flag = true;
            picked += 1;
            let _ = index;
        }
    }

    sorted
        .into_iter()
        .enumerate()
        .filter_map(|(index, candidate)| selected[index].then_some(candidate))
        .collect()
}

/// 从指定入口计算有序执行流；无入口时只返回候选，不自动选择。
pub fn entry_flow_view(
    graph: &Graph,
    entry: Option<&NodeId>,
    options: &FlowOptions,
) -> EntryFlowView {
    let Some(entry) = entry else {
        return EntryFlowView {
            candidates: discover_entry_points(graph, &options.filters, 15),
            ..EntryFlowView::default()
        };
    };
    let Some(node) = graph.node(entry) else {
        return EntryFlowView::default();
    };
    if !matches!(
        node.kind,
        NodeKind::Function | NodeKind::Method | NodeKind::ApiEndpoint | NodeKind::EventChannel
    ) {
        return EntryFlowView::default();
    }

    let options = options.clamped();
    let adjacency = call_adjacency(graph, &options.filters);
    let out_degree = adjacency.get(&node.id).map_or(0, Vec::len);
    let entry_kind = classify_entry(graph, node, out_degree).unwrap_or(EntryKind::PublicApiRoot);
    let candidate = entry_candidate(graph, node, entry_kind, &adjacency);
    let indegrees = production_indegrees(graph);
    let cross_reachable = options
        .collapse_same_lane
        .then(|| cross_lane_sources(graph, &adjacency, options.lane_granularity));
    let mut traversal = FlowTraversal {
        graph,
        options: &options,
        adjacency: &adjacency,
        indegrees: &indegrees,
        cross_reachable,
        lanes: Vec::new(),
        lane_indices: HashMap::new(),
        nodes: Vec::new(),
        node_indices: HashMap::new(),
        steps: Vec::new(),
        active: HashSet::new(),
        expanded: HashSet::new(),
        visited: 0,
        truncated: false,
        truncate_reason: None,
    };
    traversal.ensure_node(node, 0, false);
    traversal.walk(&node.id, 0, "");
    if options.include_callers && node.kind == NodeKind::ApiEndpoint {
        let mut callers: Vec<Edge> = graph
            .in_edges(&node.id)
            .filter(|edge| {
                edge.relation == Relation::CallsEndpoint && options.filters.allows_edge(edge)
            })
            .cloned()
            .collect();
        callers.sort_by(|left, right| {
            left.src
                .cmp(&right.src)
                .then_with(|| left.line.cmp(&right.line))
        });
        let mut prefix = Vec::new();
        // 前置调用方步骤同样受 `max_steps` 预算约束,不能把预算撑破。
        let budget = options.max_steps.saturating_sub(traversal.steps.len());
        for edge in callers {
            let Some(caller) = graph
                .node(&edge.src)
                .filter(|node| options.filters.allows_node(node))
            else {
                continue;
            };
            if prefix.len() >= budget {
                traversal.truncate("max_steps");
                break;
            }
            if !traversal.ensure_node(caller, 0, false) {
                break;
            }
            let src_lane = lane_id(caller, options.lane_granularity);
            let dst_lane = lane_id(node, options.lane_granularity);
            traversal.count_step_lanes(&src_lane, &dst_lane);
            prefix.push(FlowStep {
                step_index: 0,
                call_order: format!("client.{}", prefix.len() + 1),
                depth: 0,
                src: caller.id.clone(),
                dst: node.id.clone(),
                src_lane: src_lane.clone(),
                dst_lane: dst_lane.clone(),
                cross_lane: src_lane != dst_lane,
                edge_kind: FlowEdgeKind::Call,
                confidence: edge.confidence,
                file: edge.file.clone().unwrap_or_else(|| caller.file.clone()),
                line: edge.line,
            });
        }
        prefix.append(&mut traversal.steps);
        traversal.steps = prefix;
        for (index, step) in traversal.steps.iter_mut().enumerate() {
            step.step_index = index + 1;
        }
    }
    traversal.finish(candidate)
}

fn call_adjacency(graph: &Graph, filters: &FilterOptions) -> OrderedMap<NodeId, Vec<Edge>> {
    let mut adjacency: OrderedMap<NodeId, Vec<Edge>> = OrderedMap::new();
    for edge in graph.edges() {
        if !matches!(
            edge.relation,
            Relation::Calls
                | Relation::CallsEndpoint
                | Relation::HandledBy
                | Relation::SubscribesEvent
        ) || !filters.allows_edge(edge)
        {
            continue;
        }
        let (Some(src), Some(dst)) = (graph.node(&edge.src), graph.node(&edge.dst)) else {
            continue;
        };
        if !filters.allows_node(src) || !filters.allows_node(dst) {
            continue;
        }
        adjacency
            .entry(edge.src.clone())
            .or_default()
            .push(edge.clone());
    }
    for edges in adjacency.values_mut() {
        edges.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                .then_with(|| left.dst.cmp(&right.dst))
                .then_with(|| left.confidence.cmp(&right.confidence))
                .then_with(|| left.file.cmp(&right.file))
        });
    }
    adjacency
}

fn production_indegrees(graph: &Graph) -> OrderedMap<NodeId, usize> {
    let mut indegrees = OrderedMap::new();
    for edge in graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Calls)
    {
        if graph
            .node(&edge.src)
            .is_some_and(|node| !node.is_test_heuristic())
        {
            *indegrees.entry(edge.dst.clone()).or_insert(0) += 1;
        }
    }
    indegrees
}

fn is_frontend_language(node: &Node) -> bool {
    matches!(
        node.language
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("javascript" | "typescript" | "js" | "ts" | "jsx" | "tsx")
    )
}

fn is_fixture_or_example_entry(node: &Node) -> bool {
    let file = node.file.replace('\\', "/").to_ascii_lowercase();
    let label = node.label.to_ascii_lowercase();
    let path_is_fixture = file.split('/').any(|component| {
        component.contains("fixture") || component.contains("mock") || component.contains("sample")
    });
    if path_is_fixture {
        return true;
    }
    let test_or_example_module = node.is_test_heuristic()
        || file.split('/').any(|component| {
            matches!(
                component,
                "test" | "tests" | "__tests__" | "example" | "examples" | "stories"
            ) || component.contains("scenario")
        });
    (label.starts_with("sample") || label.starts_with("scenario")) && test_or_example_module
}

fn classify_entry(graph: &Graph, node: &Node, out_degree: usize) -> Option<EntryKind> {
    if node.kind == NodeKind::ApiEndpoint {
        if node.id.starts_with("endpoint:http:") {
            return Some(EntryKind::HttpEndpoint);
        }
        if node.id.starts_with("endpoint:rpc:") {
            return Some(EntryKind::RpcEndpoint);
        }
        if node.id.starts_with("endpoint:mcp:") {
            return Some(EntryKind::McpEndpoint);
        }
    }
    if node.kind == NodeKind::EventChannel {
        return Some(EntryKind::EventChannel);
    }
    if is_fixture_or_example_entry(node) {
        return None;
    }
    if out_degree == 0 {
        return None;
    }
    let has_production_caller = graph.in_edges(&node.id).any(|edge| {
        edge.relation == Relation::Calls
            && graph
                .node(&edge.src)
                .is_some_and(|caller| !caller.is_test_heuristic())
    });
    let normalized_file = node.file.replace('\\', "/");
    let lower_file = normalized_file.to_ascii_lowercase();
    let file_name = normalized_file
        .rsplit('/')
        .next()
        .unwrap_or(normalized_file.as_str());
    let is_entry_file = matches!(
        file_name,
        "main.rs" | "main.go" | "main.py" | "__main__.py" | "index.ts" | "main.tsx"
    );
    if node.label == "main"
        || (node.kind == NodeKind::Function && is_entry_file && !has_production_caller)
    {
        return Some(EntryKind::BinaryMain);
    }

    // 通用字符串后缀会把 parser 里的 dispatch_handler / handled_by 误当路由；
    // handle_* / *_handler 只在约定 handler 模块内承认，全局只保留真正的入口命名模式。
    let handle_named = node.label == "handle" || node.label.starts_with("handle_");
    let handler_name = node.label.starts_with("serve")
        || node.label.ends_with("_tool")
        || node.label.starts_with("cmd_")
        || node.label.starts_with("run_")
        || node.label.starts_with("on_");
    let frontend_component_ext = lower_file.ends_with(".tsx") || lower_file.ends_with(".jsx");
    let frontend_language = is_frontend_language(node) || frontend_component_ext;
    let in_web_views =
        lower_file.starts_with("web/src/views/") || lower_file.contains("/web/src/views/");
    let in_web_api = lower_file.starts_with("web/src/api/") || lower_file.contains("/web/src/api/");
    let lower_language = node
        .language
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let extension = lower_file
        .rsplit_once('.')
        .map_or("", |(_, extension)| extension);
    let is_python = lower_language == "python" || extension == "py";
    let verb_handler = [
        "get_", "post_", "put_", "delete_", "patch_", "list_", "create_", "update_",
    ]
    .iter()
    .any(|prefix| node.label.starts_with(prefix));
    let has_endpoint_binding = graph
        .in_edges(&node.id)
        .any(|edge| edge.relation == Relation::HandledBy);
    let handler_component = |component: &str| match component {
        "routes" | "handlers" | "controllers" | "commands" => true,
        // 前端的 views/api 目录是组件与客户端封装，不是后端路由 handler。
        "views" => !frontend_language && !in_web_views,
        // 后端 API 模块里也有大量 helper；只有真正绑定到端点或 HTTP 动词命名的函数才算 handler。
        "api" => {
            !in_web_api
                && !frontend_component_ext
                && !in_web_views
                && (has_endpoint_binding || verb_handler)
        }
        _ => false,
    };
    let file_stem = file_name
        .rsplit_once('.')
        .map_or(file_name, |(stem, _)| stem);
    let python_handler_module = is_python
        && matches!(
            file_stem,
            "views" | "routes" | "handlers" | "controllers" | "commands"
        );
    let handler_file_stem = !frontend_language
        && (file_stem == "handlers"
            || (matches!(file_stem, "routes" | "controllers" | "commands")
                && (verb_handler || handle_named))
            || (file_stem == "api" && (verb_handler || handle_named) && has_endpoint_binding));
    let handler_path = normalized_file.split('/').any(handler_component)
        || python_handler_module
        || handler_file_stem;
    if handler_name || handler_path || has_endpoint_binding {
        return Some(EntryKind::HandlerPattern);
    }

    let public = node.visibility_heuristic() != "private"
        || (node.kind == NodeKind::Function
            && matches!(
                node.language.as_deref(),
                Some("javascript" | "typescript" | "python")
            ));
    if !has_production_caller && out_degree >= 2 && public {
        Some(EntryKind::PublicApiRoot)
    } else {
        None
    }
}

fn entry_candidate(
    graph: &Graph,
    node: &Node,
    entry_kind: EntryKind,
    adjacency: &OrderedMap<NodeId, Vec<Edge>>,
) -> EntryCandidate {
    EntryCandidate {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        entry_kind,
        file: node.file.clone(),
        line: node.line,
        group: group_of(&node.file),
        signature: node.signature.clone(),
        reachable_groups: reachable_groups(graph, node, adjacency),
        out_degree: adjacency.get(&node.id).map_or(0, Vec::len),
        has_write_effect: candidate_has_write_effect(graph, node, adjacency),
        has_consistency_risk: false,
    }
}

pub fn summary_has_write_effect(graph: &Graph, fn_id: &str) -> bool {
    let Some(summary) = graph
        .flow_index
        .as_ref()
        .and_then(|flow| flow.summary(fn_id))
    else {
        return false;
    };
    let mask = [
        EffectKind::DbWrite,
        EffectKind::CacheWrite,
        EffectKind::CacheInvalidate,
        EffectKind::EventEmit,
        EffectKind::ExternalWrite,
    ]
    .into_iter()
    .fold(0_u32, |acc, kind| acc | (1_u32 << kind.bit()));
    ((summary.must_bits | summary.may_bits) & mask) != 0
}

fn candidate_has_write_effect(
    graph: &Graph,
    node: &Node,
    adjacency: &OrderedMap<NodeId, Vec<Edge>>,
) -> bool {
    if summary_has_write_effect(graph, &node.id) {
        return true;
    }
    if !matches!(node.kind, NodeKind::ApiEndpoint | NodeKind::EventChannel) {
        return false;
    }
    let mut seen = HashSet::from([node.id.clone()]);
    let mut queue = VecDeque::from([node.id.clone()]);
    while let Some(current) = queue.pop_front() {
        for edge in adjacency.get(&current).into_iter().flatten() {
            if !seen.insert(edge.dst.clone()) {
                continue;
            }
            if summary_has_write_effect(graph, &edge.dst) {
                return true;
            }
            if seen.len() <= 1_024 {
                queue.push_back(edge.dst.clone());
            }
        }
    }
    false
}

/// 独立核心任务原始候选：现有真实 `EntryKind` 中非 HTTP/RPC/MCP/Event 的可执行函数。
///
/// 不共享 `discover_entry_points` 的 15 条均衡上限；调用方在装配层剔除已被
/// Contracts handler / Events 覆盖的符号后再按独立预算截断。
pub fn discover_task_candidates(graph: &Graph, filters: &FilterOptions) -> Vec<EntryCandidate> {
    let adjacency = call_adjacency(graph, filters);
    let mut candidates = Vec::new();
    for node in graph.nodes() {
        if !matches!(node.kind, NodeKind::Function | NodeKind::Method)
            || (filters.hide_tests && node.is_test_heuristic())
        {
            continue;
        }
        let out_degree = adjacency.get(&node.id).map_or(0, Vec::len);
        let Some(entry_kind) = classify_entry(graph, node, out_degree) else {
            continue;
        };
        if !matches!(
            entry_kind,
            EntryKind::HandlerPattern | EntryKind::BinaryMain | EntryKind::PublicApiRoot
        ) {
            continue;
        }
        candidates.push(entry_candidate(graph, node, entry_kind, &adjacency));
    }
    candidates.sort_by(|left, right| {
        left.entry_kind
            .cmp(&right.entry_kind)
            .then_with(|| right.reachable_groups.cmp(&left.reachable_groups))
            .then_with(|| right.out_degree.cmp(&left.out_degree))
            .then_with(|| left.id.cmp(&right.id))
    });
    candidates
}

fn reachable_groups(
    graph: &Graph,
    entry: &Node,
    adjacency: &OrderedMap<NodeId, Vec<Edge>>,
) -> usize {
    let mut groups = OrderedSet::new();
    let mut seen = HashSet::from([entry.id.clone()]);
    let mut queue = VecDeque::from([(entry.id.clone(), 0usize)]);
    while let Some((id, depth)) = queue.pop_front() {
        if depth >= 3 || seen.len() >= 1_024 {
            continue;
        }
        for edge in adjacency.get(&id).into_iter().flatten() {
            if let Some(node) = graph.node(&edge.dst) {
                groups.insert(group_of(&node.file));
                if seen.insert(node.id.clone()) {
                    queue.push_back((node.id.clone(), depth + 1));
                }
            }
        }
    }
    groups.len()
}

fn lane_id(node: &Node, granularity: FlowLaneGranularity) -> String {
    match granularity {
        FlowLaneGranularity::Group => format!("group:{}", group_of(&node.file)),
        FlowLaneGranularity::File => format!("file:{}", node.file),
    }
}

fn cross_lane_sources(
    graph: &Graph,
    adjacency: &OrderedMap<NodeId, Vec<Edge>>,
    granularity: FlowLaneGranularity,
) -> OrderedSet<NodeId> {
    let mut reverse: OrderedMap<NodeId, Vec<NodeId>> = OrderedMap::new();
    let mut queue = VecDeque::new();
    for edges in adjacency.values() {
        for edge in edges {
            reverse
                .entry(edge.dst.clone())
                .or_default()
                .push(edge.src.clone());
            let (Some(src), Some(dst)) = (graph.node(&edge.src), graph.node(&edge.dst)) else {
                continue;
            };
            if lane_id(src, granularity) != lane_id(dst, granularity) {
                queue.push_back(edge.src.clone());
            }
        }
    }
    let mut reachable = OrderedSet::new();
    while let Some(id) = queue.pop_front() {
        if !reachable.insert(id.clone()) {
            continue;
        }
        for parent in reverse.get(&id).into_iter().flatten() {
            queue.push_back(parent.clone());
        }
    }
    reachable
}

struct FlowTraversal<'a> {
    graph: &'a Graph,
    options: &'a FlowOptions,
    adjacency: &'a OrderedMap<NodeId, Vec<Edge>>,
    indegrees: &'a OrderedMap<NodeId, usize>,
    cross_reachable: Option<OrderedSet<NodeId>>,
    lanes: Vec<FlowLane>,
    lane_indices: HashMap<String, usize>,
    nodes: Vec<FlowNode>,
    node_indices: HashMap<NodeId, usize>,
    steps: Vec<FlowStep>,
    active: HashSet<NodeId>,
    expanded: HashSet<NodeId>,
    visited: usize,
    truncated: bool,
    truncate_reason: Option<String>,
}

impl FlowTraversal<'_> {
    fn truncate(&mut self, reason: &str) {
        self.truncated = true;
        if self.truncate_reason.is_none() {
            self.truncate_reason = Some(reason.to_string());
        }
    }

    fn ensure_lane(&mut self, node: &Node) -> String {
        let id = lane_id(node, self.options.lane_granularity);
        if self.lane_indices.contains_key(&id) {
            return id;
        }
        let path = match self.options.lane_granularity {
            FlowLaneGranularity::Group => group_of(&node.file),
            FlowLaneGranularity::File => node.file.clone(),
        };
        let label = match self.options.lane_granularity {
            FlowLaneGranularity::Group => label_of_group(&path),
            FlowLaneGranularity::File => node
                .file
                .rsplit('/')
                .next()
                .unwrap_or(node.file.as_str())
                .to_string(),
        };
        self.lane_indices.insert(id.clone(), self.lanes.len());
        self.lanes.push(FlowLane {
            id: id.clone(),
            label,
            path,
            file_count: 0,
            step_count: 0,
        });
        id
    }

    /// 记录一步对相关泳道的步数贡献(源泳道 + 跨泳道时的目标泳道)。
    fn count_step_lanes(&mut self, src_lane: &str, dst_lane: &str) {
        if let Some(index) = self.lane_indices.get(src_lane).copied()
            && let Some(lane) = self.lanes.get_mut(index)
        {
            lane.step_count += 1;
        }
        if src_lane != dst_lane
            && let Some(index) = self.lane_indices.get(dst_lane).copied()
            && let Some(lane) = self.lanes.get_mut(index)
        {
            lane.step_count += 1;
        }
    }

    fn ensure_node(&mut self, node: &Node, depth: usize, is_utility: bool) -> bool {
        if let Some(index) = self.node_indices.get(&node.id).copied() {
            if let Some(existing) = self.nodes.get_mut(index) {
                existing.is_utility |= is_utility;
            }
            return true;
        }
        if self.nodes.len() >= self.options.max_nodes {
            self.truncate("max_nodes");
            return false;
        }
        let lane_id = self.ensure_lane(node);
        self.node_indices.insert(node.id.clone(), self.nodes.len());
        self.nodes.push(FlowNode {
            id: node.id.clone(),
            label: node.label.clone(),
            kind: node.kind,
            lane_id,
            file: node.file.clone(),
            line: node.line,
            end_line: node.end_line,
            signature: node.signature.clone(),
            depth,
            is_test: node.is_test_heuristic(),
            is_utility,
            expanded_children: false,
        });
        true
    }

    fn walk(&mut self, id: &str, depth: usize, call_order: &str) {
        self.active.insert(id.to_string());
        self.expanded.insert(id.to_string());
        let children = self.adjacency.get(id).cloned().unwrap_or_default();
        if let Some(index) = self.node_indices.get(id).copied()
            && let Some(node) = self.nodes.get_mut(index)
        {
            node.expanded_children = !children.is_empty();
        }

        for (offset, edge) in children.iter().enumerate() {
            if self.steps.len() >= self.options.max_steps {
                self.truncate("max_steps");
                break;
            }
            if self.visited >= self.options.max_visited {
                self.truncate("max_visited");
                break;
            }
            self.visited += 1;
            let (Some(src), Some(dst)) = (self.graph.node(&edge.src), self.graph.node(&edge.dst))
            else {
                continue;
            };
            let src_lane = lane_id(src, self.options.lane_granularity);
            let dst_lane = lane_id(dst, self.options.lane_granularity);
            if let Some(reachable) = &self.cross_reachable
                && src_lane == dst_lane
                && !reachable.contains(&dst.id)
            {
                continue;
            }
            let is_utility = self.options.collapse_fanout_over > 0
                && self.indegrees.get(&dst.id).copied().unwrap_or(0)
                    >= self.options.collapse_fanout_over;
            if !self.ensure_node(dst, depth + 1, is_utility) {
                break;
            }
            let edge_kind = if self.active.contains(&dst.id) {
                FlowEdgeKind::BackEdge
            } else if self.expanded.contains(&dst.id) {
                FlowEdgeKind::Revisit
            } else {
                FlowEdgeKind::Call
            };
            let child_order = if call_order.is_empty() {
                (offset + 1).to_string()
            } else {
                format!("{call_order}.{}", offset + 1)
            };
            let next_depth = depth + 1;
            self.steps.push(FlowStep {
                step_index: self.steps.len() + 1,
                call_order: child_order.clone(),
                depth: next_depth,
                src: edge.src.clone(),
                dst: edge.dst.clone(),
                src_lane: src_lane.clone(),
                dst_lane: dst_lane.clone(),
                cross_lane: src_lane != dst_lane,
                edge_kind,
                confidence: edge.confidence,
                file: edge.file.clone().unwrap_or_else(|| src.file.clone()),
                line: edge.line,
            });
            self.count_step_lanes(&src_lane, &dst_lane);

            if edge_kind != FlowEdgeKind::Call || is_utility {
                continue;
            }
            if next_depth >= self.options.max_depth {
                if self
                    .adjacency
                    .get(&dst.id)
                    .is_some_and(|children| !children.is_empty())
                {
                    self.truncate("max_depth");
                }
                continue;
            }
            self.walk(&dst.id, next_depth, &child_order);
        }
        self.active.remove(id);
    }

    fn finish(mut self, entry: EntryCandidate) -> EntryFlowView {
        let mut lane_files: OrderedMap<String, OrderedSet<String>> = OrderedMap::new();
        for node in &self.nodes {
            lane_files
                .entry(node.lane_id.clone())
                .or_default()
                .insert(node.file.clone());
        }
        for lane in &mut self.lanes {
            lane.file_count = lane_files.get(&lane.id).map_or(0, OrderedSet::len);
        }
        EntryFlowView {
            entry: Some(entry),
            candidates: Vec::new(),
            lanes: self.lanes,
            nodes: self.nodes,
            steps: self.steps,
            truncated: self.truncated,
            truncate_reason: self.truncate_reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn function(graph: &mut Graph, file: &str, name: &str, public: bool, line: u32) -> NodeId {
        let id = format!("{file}::{name}");
        graph.add_node(Node {
            id: id.clone(),
            label: name.to_string(),
            kind: NodeKind::Function,
            file: file.to_string(),
            line,
            end_line: line + 5,
            signature: Some(format!("{}fn {name}()", if public { "pub " } else { "" })),
            language: Some("rust".into()),
            doc: None,
            deprecated: false,
        });
        id
    }

    fn call(graph: &mut Graph, src: &str, dst: &str, line: u32) {
        let file = graph
            .node(src)
            .map(|node| node.file.clone())
            .unwrap_or_default();
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.to_string(),
            dst: dst.to_string(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(file),
            line,
        });
    }

    #[test]
    fn candidate_write_effect_bfs_terminates_on_recursive_call_cycles() {
        let mut graph = Graph::new();
        let endpoint = "endpoint:http:GET:/recursive".to_string();
        graph.add_node(Node {
            id: endpoint.clone(),
            label: "GET /recursive".into(),
            kind: NodeKind::ApiEndpoint,
            file: "src/routes.rs".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: None,
            doc: None,
            deprecated: false,
        });
        let first = function(&mut graph, "src/service.rs", "first", false, 1);
        let second = function(&mut graph, "src/service.rs", "second", false, 1);
        call(&mut graph, &endpoint, &first, 2);
        call(&mut graph, &first, &second, 3);
        call(&mut graph, &second, &first, 4);
        call(&mut graph, &second, &second, 5);

        let adjacency = call_adjacency(&graph, &FlowOptions::default().filters);
        let node = graph.node(&endpoint).unwrap();
        assert!(!candidate_has_write_effect(&graph, node, &adjacency));
    }

    #[test]
    fn discovers_three_entry_tiers_in_stable_order() {
        let mut graph = Graph::new();
        let main = function(&mut graph, "src/main.rs", "main", true, 1);
        let handler = function(
            &mut graph,
            "crates/api/src/handlers.rs",
            "handle_request",
            true,
            1,
        );
        let public = function(&mut graph, "src/lib.rs", "publish_api", true, 1);
        let private = function(&mut graph, "src/lib.rs", "private_api", false, 10);
        let test = function(&mut graph, "tests/main.rs", "main", true, 1);
        let leaf_a = function(&mut graph, "src/a.rs", "a", true, 1);
        let leaf_b = function(&mut graph, "web/src/b.rs", "b", true, 1);
        for root in [&main, &handler, &public, &private, &test] {
            call(&mut graph, root, &leaf_a, 2);
            call(&mut graph, root, &leaf_b, 3);
        }
        let candidates = discover_entry_points(&graph, &FlowOptions::default().filters, 15);
        let kinds: Vec<EntryKind> = candidates.iter().map(|entry| entry.entry_kind).collect();
        assert_eq!(
            kinds,
            vec![
                EntryKind::HandlerPattern,
                EntryKind::BinaryMain,
                EntryKind::PublicApiRoot
            ]
        );
        assert!(candidates.iter().all(|entry| entry.id != test));
        assert!(candidates.iter().all(|entry| entry.id != private));
        let again = discover_entry_points(&graph, &FlowOptions::default().filters, 15);
        assert_eq!(candidates, again);
    }

    fn function_in_language(
        graph: &mut Graph,
        file: &str,
        name: &str,
        language: &str,
        line: u32,
    ) -> NodeId {
        let id = function(graph, file, name, true, line);
        graph.add_node(Node {
            id: id.clone(),
            label: name.to_string(),
            kind: NodeKind::Function,
            file: file.to_string(),
            line,
            end_line: line + 5,
            signature: Some(format!("export function {name}()")),
            language: Some(language.into()),
            doc: None,
            deprecated: false,
        });
        id
    }

    #[test]
    fn frontend_views_api_clients_and_fixtures_are_not_handler_patterns() {
        let mut graph = Graph::new();
        let leaf_a = function(&mut graph, "web/src/shared/a.ts", "a", true, 1);
        let leaf_b = function(&mut graph, "web/src/shared/b.ts", "b", true, 1);
        let tsx = function_in_language(
            &mut graph,
            "web/src/views/dsm/DsmView.tsx",
            "DsmView",
            "typescript",
            140,
        );
        let helper = function_in_language(
            &mut graph,
            "web/src/views/domains/TreemapView.tsx",
            "colorOf",
            "typescript",
            80,
        );
        let api_client = function_in_language(
            &mut graph,
            "web/src/api/client.ts",
            "fetchDraft",
            "typescript",
            20,
        );
        let fixture = function_in_language(
            &mut graph,
            "web/src/api/flowFixture.ts",
            "sampleBusinessFlowView",
            "typescript",
            860,
        );
        let scenario = function_in_language(
            &mut graph,
            "web/src/api/flowFixture.ts",
            "scenarioANodes",
            "typescript",
            900,
        );
        let app_root = function_in_language(
            &mut graph,
            "web/src/App.tsx",
            "Workbench",
            "typescript",
            100,
        );
        let route_parser_helper = function(
            &mut graph,
            "crates/karta-artifacts/src/contracts/routes.rs",
            "scan_rust",
            true,
            141,
        );
        let mcp_view_helper = function(
            &mut graph,
            "crates/karta-mcp/src/tools/views.rs",
            "query_contracts",
            true,
            547,
        );
        let api_helper = function(
            &mut graph,
            "crates/karta-viz-server/src/api/flow.rs",
            "flow_options",
            true,
            116,
        );
        let header_helper = function(
            &mut graph,
            "crates/karta-viz-server/src/api/mod.rs",
            "handle_with_headers",
            true,
            28,
        );
        let dispatch_helper = function(
            &mut graph,
            "crates/karta-artifacts/src/contracts/routes.rs",
            "dispatch_handler",
            true,
            200,
        );
        for node in [
            &tsx,
            &helper,
            &api_client,
            &fixture,
            &scenario,
            &app_root,
            &route_parser_helper,
            &mcp_view_helper,
            &api_helper,
            &header_helper,
            &dispatch_helper,
        ] {
            call(&mut graph, node, &leaf_a, 2);
            call(&mut graph, node, &leaf_b, 3);
        }
        // 真实后端入口仍应正常命中 HandlerPattern。
        let python_view =
            function_in_language(&mut graph, "app/views.py", "order_detail", "python", 10);
        let rust_route = function(&mut graph, "src/routes.rs", "get_order", true, 20);
        let rust_hook = function(
            &mut graph,
            "src/service.rs",
            "on_inventory_reserved",
            false,
            30,
        );
        for node in [&python_view, &rust_route, &rust_hook] {
            call(&mut graph, node, &leaf_a, 2);
            call(&mut graph, node, &leaf_b, 3);
        }
        let candidates = discover_entry_points(&graph, &FlowOptions::default().filters, 50);
        let kind_of = |id: &str| {
            candidates
                .iter()
                .find(|candidate| candidate.id == id)
                .map(|candidate| candidate.entry_kind)
        };
        for frontend in [
            &tsx,
            &helper,
            &api_client,
            &fixture,
            &scenario,
            &app_root,
            &route_parser_helper,
            &mcp_view_helper,
            &api_helper,
            &header_helper,
            &dispatch_helper,
        ] {
            assert_ne!(
                kind_of(frontend.as_str()),
                Some(EntryKind::HandlerPattern),
                "{frontend} 不应归类为路由/事件处理"
            );
        }
        assert_eq!(
            kind_of(python_view.as_str()),
            Some(EntryKind::HandlerPattern)
        );
        assert_eq!(
            kind_of(rust_route.as_str()),
            Some(EntryKind::HandlerPattern)
        );
        assert_eq!(kind_of(rust_hook.as_str()), Some(EntryKind::HandlerPattern));
    }

    #[test]
    fn http_entries_are_first_and_join_frontend_to_backend() {
        let mut graph = Graph::new();
        let client = function(&mut graph, "web/src/api.ts", "getUser", true, 1);
        let handler = function(&mut graph, "src/routes.rs", "get_user", true, 1);
        let leaf = function(&mut graph, "src/store.rs", "load_user", true, 1);
        let main = function(&mut graph, "src/main.rs", "main", true, 1);
        call(&mut graph, &main, &leaf, 2);
        call(&mut graph, &handler, &leaf, 2);
        let endpoint = "endpoint:http:GET:/api/users/{param}".to_string();
        graph.add_node(Node {
            id: endpoint.clone(),
            label: "GET /api/users/{param}".into(),
            kind: NodeKind::ApiEndpoint,
            file: "src/routes.rs".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: None,
            doc: None,
            deprecated: false,
        });
        for (src, dst, relation) in [
            (&client, &endpoint, Relation::CallsEndpoint),
            (&endpoint, &handler, Relation::HandledBy),
        ] {
            graph.add_edge(Edge {
                src: src.clone(),
                dst: dst.clone(),
                relation,
                confidence: Confidence::Extracted,
                file: Some("src/routes.rs".into()),
                line: 2,
                scope: Default::default(),
                provenance: Default::default(),
            });
        }
        let candidates = discover_entry_points(&graph, &FlowOptions::default().filters, 15);
        assert_eq!(
            candidates.first().map(|entry| entry.entry_kind),
            Some(EntryKind::HttpEndpoint)
        );
        let view = entry_flow_view(&graph, Some(&endpoint), &FlowOptions::default());
        assert_eq!(view.entry.map(|entry| entry.id), Some(endpoint));
        assert!(view.nodes.iter().any(|node| node.id == client));
        assert!(view.nodes.iter().any(|node| node.id == handler));
        assert!(view.steps.iter().any(|step| step.src == client));
        assert!(view.steps.iter().any(|step| step.dst == handler));
    }

    #[test]
    fn caller_prefix_respects_max_steps_and_updates_lane_step_counts() {
        let mut graph = Graph::new();
        let handler = function(&mut graph, "src/routes.rs", "get_user", true, 1);
        let endpoint = "endpoint:http:GET:/api/users".to_string();
        graph.add_node(Node {
            id: endpoint.clone(),
            label: "GET /api/users".into(),
            kind: NodeKind::ApiEndpoint,
            file: "src/routes.rs".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: None,
            doc: None,
            deprecated: false,
        });
        graph.add_edge(Edge {
            src: endpoint.clone(),
            dst: handler,
            relation: Relation::HandledBy,
            confidence: Confidence::Extracted,
            file: Some("src/routes.rs".into()),
            line: 1,
            scope: Default::default(),
            provenance: Default::default(),
        });
        for index in 0..12 {
            let file = format!("web/src/caller{index}.ts");
            let caller = function(&mut graph, &file, &format!("call{index}"), true, 1);
            graph.add_edge(Edge {
                src: caller,
                dst: endpoint.clone(),
                relation: Relation::CallsEndpoint,
                confidence: Confidence::Extracted,
                file: Some(file),
                line: 2,
                scope: Default::default(),
                provenance: Default::default(),
            });
        }
        // `max_steps` 会被夹到下限 10:前置调用方步骤不能把它撑破。
        let view = entry_flow_view(
            &graph,
            Some(&endpoint),
            &FlowOptions {
                max_steps: 4,
                ..FlowOptions::default()
            },
        );
        assert_eq!(view.steps.len(), 10, "调用方前置步骤必须遵守 max_steps");
        assert_eq!(view.truncate_reason.as_deref(), Some("max_steps"));
        assert!(view.truncated);
        for (index, step) in view.steps.iter().enumerate() {
            assert_eq!(step.step_index, index + 1);
            assert!(step.call_order.starts_with("client.") || step.call_order == "1");
        }
        // 泳道步数必须覆盖前置调用方步骤(此前只统计遍历内步骤)。
        let mut expected: OrderedMap<String, usize> = OrderedMap::new();
        for step in &view.steps {
            *expected.entry(step.src_lane.clone()).or_default() += 1;
            if step.cross_lane {
                *expected.entry(step.dst_lane.clone()).or_default() += 1;
            }
        }
        for lane in &view.lanes {
            assert_eq!(
                lane.step_count,
                expected.get(&lane.id).copied().unwrap_or(0),
                "泳道 {} 的 step_count 与步骤不一致",
                lane.id
            );
        }
    }

    #[test]
    fn orders_calls_and_stops_back_edges_and_revisits() {
        let mut graph = Graph::new();
        let root = function(&mut graph, "crates/app/src/main.rs", "main", true, 1);
        let a = function(&mut graph, "crates/app/src/a.rs", "a", true, 1);
        let b = function(&mut graph, "crates/core/src/b.rs", "b", true, 1);
        let shared = function(&mut graph, "crates/core/src/shared.rs", "shared", true, 1);
        call(&mut graph, &root, &b, 20);
        call(&mut graph, &root, &a, 10);
        call(&mut graph, &a, &shared, 11);
        call(&mut graph, &b, &shared, 12);
        call(&mut graph, &shared, &root, 13);
        let view = entry_flow_view(
            &graph,
            Some(&root),
            &FlowOptions {
                collapse_fanout_over: 0,
                ..FlowOptions::default()
            },
        );
        let targets: Vec<NodeId> = view.steps.iter().map(|step| step.dst.clone()).collect();
        assert_eq!(
            targets,
            vec![
                a.clone(),
                shared.clone(),
                root.clone(),
                b.clone(),
                shared.clone()
            ]
        );
        assert_eq!(view.steps[0].dst, a);
        assert_eq!(view.steps[1].dst, shared);
        assert_eq!(view.steps[1].call_order, "1.1");
        assert_eq!(view.steps[2].edge_kind, FlowEdgeKind::BackEdge);
        assert_eq!(view.steps[2].dst, root);
        assert_eq!(view.steps[3].dst, b);
        assert_eq!(view.steps[4].edge_kind, FlowEdgeKind::Revisit);
        assert_eq!(view.steps[4].dst, shared);
        assert_eq!(view.steps.len(), 5, "共享节点与环回均不重复展开");
        assert!(view.lanes.len() >= 2);
    }

    #[test]
    fn utility_threshold_stops_expansion() {
        let mut graph = Graph::new();
        let root = function(&mut graph, "src/main.rs", "main", true, 1);
        let utility = function(&mut graph, "src/util.rs", "format", true, 1);
        let hidden = function(&mut graph, "src/hidden.rs", "hidden", true, 1);
        call(&mut graph, &root, &utility, 2);
        call(&mut graph, &utility, &hidden, 2);
        let view = entry_flow_view(
            &graph,
            Some(&root),
            &FlowOptions {
                collapse_fanout_over: 1,
                ..FlowOptions::default()
            },
        );
        assert_eq!(view.steps.len(), 1);
        assert!(
            view.nodes
                .iter()
                .any(|node| node.id == utility && node.is_utility)
        );
        assert!(view.nodes.iter().all(|node| node.id != hidden));
    }

    #[test]
    fn budgets_have_deterministic_reasons() {
        let mut graph = Graph::new();
        let root = function(&mut graph, "src/main.rs", "main", true, 1);
        let child = function(&mut graph, "src/a.rs", "a", true, 1);
        let grandchild = function(&mut graph, "src/b.rs", "b", true, 1);
        call(&mut graph, &root, &child, 2);
        call(&mut graph, &child, &grandchild, 2);
        let depth = entry_flow_view(
            &graph,
            Some(&root),
            &FlowOptions {
                max_depth: 1,
                ..FlowOptions::default()
            },
        );
        assert_eq!(depth.steps.len(), 1);
        assert_eq!(depth.truncate_reason.as_deref(), Some("max_depth"));

        let mut graph = Graph::new();
        let root = function(&mut graph, "src/main.rs", "main", true, 1);
        for index in 0..12 {
            let leaf = function(&mut graph, "src/leaf.rs", &format!("leaf{index}"), true, 1);
            call(&mut graph, &root, &leaf, index + 2);
        }
        let steps = entry_flow_view(
            &graph,
            Some(&root),
            &FlowOptions {
                max_steps: 1,
                ..FlowOptions::default()
            },
        );
        assert_eq!(steps.steps.len(), 10);
        assert_eq!(steps.truncate_reason.as_deref(), Some("max_steps"));
        let nodes = entry_flow_view(
            &graph,
            Some(&root),
            &FlowOptions {
                max_nodes: 1,
                ..FlowOptions::default()
            },
        );
        assert_eq!(nodes.nodes.len(), 10);
        assert_eq!(nodes.truncate_reason.as_deref(), Some("max_nodes"));
    }

    #[test]
    fn same_lane_collapse_keeps_cross_lane_wrappers() {
        let mut graph = Graph::new();
        let root = function(&mut graph, "src/main.rs", "main", true, 1);
        let helper = function(&mut graph, "src/helper.rs", "helper", false, 1);
        let wrapper = function(&mut graph, "src/wrapper.rs", "wrapper", false, 1);
        let remote = function(&mut graph, "crates/core/src/lib.rs", "remote", true, 1);
        call(&mut graph, &root, &helper, 2);
        call(&mut graph, &root, &wrapper, 3);
        call(&mut graph, &wrapper, &remote, 2);
        let view = entry_flow_view(
            &graph,
            Some(&root),
            &FlowOptions {
                collapse_same_lane: true,
                ..FlowOptions::default()
            },
        );
        assert!(view.steps.iter().all(|step| step.dst != helper));
        assert!(view.steps.iter().any(|step| step.dst == wrapper));
        assert!(view.steps.iter().any(|step| step.dst == remote));
    }
}
