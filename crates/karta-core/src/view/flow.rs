//! 业务入口执行流：确定性入口发现与有界有序调用切片。

use std::collections::{HashMap, HashSet, VecDeque};

use crate::ordered::{OrderedMap, OrderedSet};

use serde::{Deserialize, Serialize};

use super::{FilterOptions, group_of, label_of_group};
use crate::graph::{Confidence, Edge, Graph, Node, NodeId, NodeKind, Relation};

/// 自动发现的业务入口类别（确定性启发式分级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    /// 进程或应用显式入口。
    BinaryMain,
    /// 请求、命令、工具或 UI 路由处理器。
    HandlerPattern,
    /// 无生产调用方的公共 API 根。
    PublicApiRoot,
}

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
}

impl Default for FlowOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions {
                hide_tests: true,
                relations: vec![Relation::Calls],
                ..FilterOptions::default()
            },
            lane_granularity: FlowLaneGranularity::Group,
            max_depth: 5,
            max_steps: 120,
            max_nodes: 80,
            max_visited: 5_000,
            collapse_same_lane: false,
            collapse_fanout_over: 25,
        }
    }
}

impl FlowOptions {
    fn clamped(&self) -> Self {
        let mut options = self.clone();
        options.max_depth = options.max_depth.clamp(1, 8);
        options.max_steps = options.max_steps.clamp(10, 400);
        options.max_nodes = options.max_nodes.clamp(10, 200);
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
        if !matches!(node.kind, NodeKind::Function | NodeKind::Method)
            || (filters.hide_tests && node.is_test_heuristic())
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
    if !matches!(node.kind, NodeKind::Function | NodeKind::Method) {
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
    traversal.finish(candidate)
}

fn call_adjacency(graph: &Graph, filters: &FilterOptions) -> OrderedMap<NodeId, Vec<Edge>> {
    let mut adjacency: OrderedMap<NodeId, Vec<Edge>> = OrderedMap::new();
    for edge in graph.edges() {
        if edge.relation != Relation::Calls || !filters.allows_edge(edge) {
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

fn classify_entry(graph: &Graph, node: &Node, out_degree: usize) -> Option<EntryKind> {
    if out_degree == 0 {
        return None;
    }
    let has_production_caller = graph.in_edges(&node.id).any(|edge| {
        edge.relation == Relation::Calls
            && graph
                .node(&edge.src)
                .is_some_and(|caller| !caller.is_test_heuristic())
    });
    let file_name = node.file.rsplit('/').next().unwrap_or(node.file.as_str());
    let is_entry_file = matches!(
        file_name,
        "main.rs" | "main.go" | "main.py" | "__main__.py" | "index.ts" | "main.tsx"
    );
    if node.label == "main"
        || (node.kind == NodeKind::Function && is_entry_file && !has_production_caller)
    {
        return Some(EntryKind::BinaryMain);
    }

    let handler_name = node.label.starts_with("handle")
        || node.label.ends_with("_handler")
        || node.label.starts_with("serve")
        || node.label.ends_with("_tool")
        || node.label.starts_with("cmd_")
        || node.label.starts_with("run_")
        || node.label.starts_with("on_");
    let handler_path = node.file.split('/').any(|component| {
        matches!(
            component,
            "routes" | "handlers" | "controllers" | "commands" | "api" | "views"
        )
    }) || file_name == "App.tsx";
    if handler_name || handler_path {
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
    }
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
            if let Some(index) = self.lane_indices.get(&src_lane).copied()
                && let Some(lane) = self.lanes.get_mut(index)
            {
                lane.step_count += 1;
            }
            if src_lane != dst_lane
                && let Some(index) = self.lane_indices.get(&dst_lane).copied()
                && let Some(lane) = self.lanes.get_mut(index)
            {
                lane.step_count += 1;
            }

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
                EntryKind::BinaryMain,
                EntryKind::HandlerPattern,
                EntryKind::PublicApiRoot
            ]
        );
        assert!(candidates.iter().all(|entry| entry.id != test));
        assert!(candidates.iter().all(|entry| entry.id != private));
        let again = discover_entry_points(&graph, &FlowOptions::default().filters, 15);
        assert_eq!(candidates, again);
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
