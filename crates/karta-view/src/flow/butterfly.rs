//! 焦点蝴蝶流:无焦点枢纽推荐与三栏双向符号上下文。

use std::collections::{HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use karta_analysis::query::{CodeMapEntry, ContextNode, ContextSide, code_map, context_node};
use karta_model::filter::FilterOptions;
use karta_model::graph::{Confidence, Edge, Graph, NodeId, NodeKind, Relation};

/// 蝴蝶流投影选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ButterflyOptions {
    /// 降噪与关系过滤；默认只走 `calls`。
    pub filters: FilterOptions,
    /// 入向/出向深度（视图限制为 0–3）。
    pub hops_in: usize,
    /// 出向深度。
    pub hops_out: usize,
    /// 两侧合计的最大邻居节点数；双侧启用时各有独立配额。
    pub limit: usize,
    /// 两侧合计的最大访问状态数（按栏和节点计）。
    pub max_visited: usize,
    /// 只保留类型模型节点与 implements/inherits/references 边。
    pub type_model_only: bool,
}

impl Default for ButterflyOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions {
                relations: vec![Relation::Calls],
                ..FilterOptions::default()
            },
            hops_in: 1,
            hops_out: 1,
            limit: 50,
            max_visited: 5_000,
            type_model_only: false,
        }
    }
}

/// 三栏蝴蝶流的一条边：原始证据之外，显式携带两个画布端点的侧别。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButterflyEdge {
    /// 原始起点节点 ID。
    pub src: NodeId,
    /// 原始终点节点 ID。
    pub dst: NodeId,
    /// 关系。
    pub relation: Relation,
    /// 置信度。
    pub confidence: Confidence,
    /// 引用所在文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 引用所在行（0 = 未知）。
    pub line: u32,
    /// 起点卡片所在栏。
    pub src_side: ContextSide,
    /// 终点卡片所在栏。
    pub dst_side: ContextSide,
}

impl ButterflyEdge {
    fn from_edge(edge: &Edge, src_side: ContextSide, dst_side: ContextSide) -> Self {
        Self {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            relation: edge.relation,
            confidence: edge.confidence,
            file: edge.file.clone(),
            line: edge.line,
            src_side,
            dst_side,
        }
    }
}

/// 三栏蝴蝶流视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButterflyView {
    /// 当前焦点；无焦点时为 `None`。
    pub target: Option<NodeId>,
    /// 无焦点时最多 10 个枢纽推荐。
    pub recommendations: Vec<CodeMapEntry>,
    /// 富上下文节点。
    pub nodes: Vec<ContextNode>,
    /// 带位置、置信度与确定画布侧别的有向边。
    pub edges: Vec<ButterflyEdge>,
    /// 是否达到节点或访问预算。
    pub truncated: bool,
}

#[derive(Debug, Default)]
struct SideWalk {
    nodes: Vec<ContextNode>,
    truncated: bool,
}

#[derive(Debug, Clone, Copy)]
struct SideBudget {
    nodes: usize,
    visited: usize,
}

/// 计算焦点蝴蝶流；绝不因无焦点而返回全量符号。
pub fn butterfly_view(
    graph: &Graph,
    target: Option<&NodeId>,
    options: &ButterflyOptions,
) -> ButterflyView {
    let Some(target) = target else {
        return ButterflyView {
            target: None,
            recommendations: recommendations(graph, options),
            nodes: Vec::new(),
            edges: Vec::new(),
            truncated: false,
        };
    };
    let mut result = ButterflyView {
        target: Some(target.clone()),
        recommendations: Vec::new(),
        nodes: Vec::new(),
        edges: Vec::new(),
        truncated: false,
    };
    let Some(focus) = graph.node(target) else {
        return result;
    };
    if options.type_model_only && !is_type_model(focus.kind) {
        return result;
    }
    result
        .nodes
        .push(context_node(graph, focus, ContextSide::Focus, 0));

    let mut filters = options.filters.clone();
    if options.type_model_only {
        filters.relations = vec![
            Relation::Implements,
            Relation::Inherits,
            Relation::References,
            Relation::HasField,
        ];
    }
    let limit = options.limit.clamp(1, 500);
    let max_visited = options.max_visited.clamp(100, 50_000);
    let max_in = options.hops_in.min(3);
    let max_out = options.hops_out.min(3);
    let (in_nodes, out_nodes) = split_budget(limit, max_in > 0, max_out > 0);
    let (in_visited, out_visited) = split_budget(max_visited, max_in > 0, max_out > 0);

    let inbound = walk_side(
        graph,
        target,
        options,
        &filters,
        ContextSide::Inbound,
        SideBudget {
            nodes: in_nodes,
            visited: in_visited,
        },
    );
    let outbound = walk_side(
        graph,
        target,
        options,
        &filters,
        ContextSide::Outbound,
        SideBudget {
            nodes: out_nodes,
            visited: out_visited,
        },
    );
    result.truncated = inbound.truncated || outbound.truncated;
    result.nodes.extend(inbound.nodes);
    result.nodes.extend(outbound.nodes);
    result.nodes.sort_by(|left, right| {
        left.side
            .cmp(&right.side)
            .then_with(|| left.depth.cmp(&right.depth))
            .then_with(|| left.id.cmp(&right.id))
    });

    let inbound_ids: HashSet<&str> = result
        .nodes
        .iter()
        .filter(|node| node.side == ContextSide::Inbound)
        .map(|node| node.id.as_str())
        .collect();
    let outbound_ids: HashSet<&str> = result
        .nodes
        .iter()
        .filter(|node| node.side == ContextSide::Outbound)
        .map(|node| node.id.as_str())
        .collect();

    // 不再按裸 ID 构造跨三栏的混合诱导子图。每条视觉边都必须能唯一还原到
    // `(side, id)` 卡片；跨两侧但无法确定画布端点的边有意剪掉。
    for edge in graph
        .edges()
        .iter()
        .filter(|edge| filters.allows_edge(edge))
    {
        let src = edge.src.as_str();
        let dst = edge.dst.as_str();
        let target_id = target.as_str();
        if src == target_id && dst == target_id {
            result.edges.push(ButterflyEdge::from_edge(
                edge,
                ContextSide::Focus,
                ContextSide::Focus,
            ));
            continue;
        }
        if dst == target_id {
            if inbound_ids.contains(src) {
                result.edges.push(ButterflyEdge::from_edge(
                    edge,
                    ContextSide::Inbound,
                    ContextSide::Focus,
                ));
            }
        } else if inbound_ids.contains(src) && inbound_ids.contains(dst) {
            result.edges.push(ButterflyEdge::from_edge(
                edge,
                ContextSide::Inbound,
                ContextSide::Inbound,
            ));
        }
        if src == target_id {
            if outbound_ids.contains(dst) {
                result.edges.push(ButterflyEdge::from_edge(
                    edge,
                    ContextSide::Focus,
                    ContextSide::Outbound,
                ));
            }
        } else if outbound_ids.contains(src) && outbound_ids.contains(dst) {
            result.edges.push(ButterflyEdge::from_edge(
                edge,
                ContextSide::Outbound,
                ContextSide::Outbound,
            ));
        }
    }
    result.edges.sort_by(compare_butterfly_edges);
    result.edges.dedup();
    result
}

fn split_budget(total: usize, inbound: bool, outbound: bool) -> (usize, usize) {
    match (inbound, outbound) {
        (true, true) => (total / 2 + total % 2, total / 2),
        (true, false) => (total, 0),
        (false, true) => (0, total),
        (false, false) => (0, 0),
    }
}

fn walk_side(
    graph: &Graph,
    target: &NodeId,
    options: &ButterflyOptions,
    filters: &FilterOptions,
    side: ContextSide,
    budget: SideBudget,
) -> SideWalk {
    let max_depth = match side {
        ContextSide::Inbound => options.hops_in.min(3),
        ContextSide::Outbound => options.hops_out.min(3),
        ContextSide::Focus => 0,
    };
    if max_depth == 0 {
        return SideWalk::default();
    }

    let mut result = SideWalk::default();
    let mut queue = VecDeque::from([(target.clone(), 0usize)]);
    let mut seen = HashSet::from([target.clone()]);
    let mut visited_states = 0usize;
    'walk: while let Some((id, depth)) = queue.pop_front() {
        if visited_states >= budget.visited {
            result.truncated = true;
            break;
        }
        visited_states += 1;
        if depth >= max_depth {
            continue;
        }
        let mut edges: Vec<&Edge> = match side {
            ContextSide::Inbound => graph.in_edges(&id).collect(),
            ContextSide::Focus | ContextSide::Outbound => graph.out_edges(&id).collect(),
        };
        edges.retain(|edge| filters.allows_edge(edge));
        edges.sort_by(|left, right| compare_candidate_edges(graph, side, left, right));
        for edge in edges {
            let other = match side {
                ContextSide::Inbound => &edge.src,
                ContextSide::Focus | ContextSide::Outbound => &edge.dst,
            };
            if seen.contains(other) {
                continue;
            }
            let Some(node) = graph.node(other) else {
                continue;
            };
            if !filters.allows_node(node) || (options.type_model_only && !is_type_model(node.kind))
            {
                continue;
            }
            if result.nodes.len() >= budget.nodes {
                result.truncated = true;
                break 'walk;
            }
            seen.insert(other.clone());
            result
                .nodes
                .push(context_node(graph, node, side, depth + 1));
            queue.push_back((other.clone(), depth + 1));
        }
    }
    result
}

fn recommendations(graph: &Graph, options: &ButterflyOptions) -> Vec<CodeMapEntry> {
    let mut entries: Vec<CodeMapEntry> = code_map(graph, 8_000)
        .groups
        .into_iter()
        .flat_map(|group| group.top)
        .filter(|entry| {
            graph.node(&entry.id).is_some_and(|node| {
                options.filters.allows_node(node)
                    && (!options.type_model_only || is_type_model(node.kind))
            })
        })
        .collect();
    entries.sort_by(|left, right| {
        right
            .degree
            .cmp(&left.degree)
            .then_with(|| left.label.cmp(&right.label))
            .then_with(|| left.id.cmp(&right.id))
    });
    entries.truncate(10);
    entries
}

fn is_type_model(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Struct | NodeKind::Enum | NodeKind::Trait | NodeKind::Impl | NodeKind::TypeAlias
    )
}

fn compare_candidate_edges(
    graph: &Graph,
    side: ContextSide,
    left: &Edge,
    right: &Edge,
) -> std::cmp::Ordering {
    let left_other = edge_other(left, side);
    let right_other = edge_other(right, side);
    left.confidence
        .cmp(&right.confidence)
        .then_with(|| total_degree(graph, right_other).cmp(&total_degree(graph, left_other)))
        .then_with(|| compare_raw_edges(left, right))
}

fn edge_other(edge: &Edge, side: ContextSide) -> &str {
    match side {
        ContextSide::Inbound => edge.src.as_str(),
        ContextSide::Focus | ContextSide::Outbound => edge.dst.as_str(),
    }
}

fn total_degree(graph: &Graph, id: &str) -> usize {
    graph.in_edges(id).count() + graph.out_edges(id).count()
}

fn compare_raw_edges(left: &Edge, right: &Edge) -> std::cmp::Ordering {
    left.src
        .cmp(&right.src)
        .then_with(|| left.dst.cmp(&right.dst))
        .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
        .then_with(|| left.file.cmp(&right.file))
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.confidence.cmp(&right.confidence))
}

fn compare_butterfly_edges(left: &ButterflyEdge, right: &ButterflyEdge) -> std::cmp::Ordering {
    left.src_side
        .cmp(&right.src_side)
        .then_with(|| left.dst_side.cmp(&right.dst_side))
        .then_with(|| left.src.cmp(&right.src))
        .then_with(|| left.dst.cmp(&right.dst))
        .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
        .then_with(|| left.file.cmp(&right.file))
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.confidence.cmp(&right.confidence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::Node;

    fn symbol(id: &str, kind: NodeKind) -> Node {
        Node {
            doc: None,
            deprecated: false,
            id: id.to_string(),
            label: id.to_string(),
            kind,
            file: "src/lib.rs".to_string(),
            line: 1,
            end_line: 1,
            signature: None,
            language: Some("rust".to_string()),
        }
    }

    fn link(src: &str, dst: &str, confidence: Confidence) -> Edge {
        Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.to_string(),
            dst: dst.to_string(),
            relation: Relation::Calls,
            confidence,
            file: Some("src/lib.rs".to_string()),
            line: 1,
        }
    }

    fn add_symbol(graph: &mut Graph, id: &str, kind: NodeKind) {
        graph.add_node(symbol(id, kind));
    }

    #[test]
    fn dual_side_nodes_have_unambiguous_edge_endpoints() {
        let mut graph = Graph::new();
        for id in ["focus", "shared"] {
            add_symbol(&mut graph, id, NodeKind::Function);
        }
        for edge in [
            link("shared", "focus", Confidence::Extracted),
            link("focus", "shared", Confidence::Extracted),
            link("shared", "shared", Confidence::Extracted),
        ] {
            graph.add_edge(edge);
        }

        let view = butterfly_view(
            &graph,
            Some(&"focus".to_string()),
            &ButterflyOptions::default(),
        );
        let node_keys: HashSet<(ContextSide, &str)> = view
            .nodes
            .iter()
            .map(|node| (node.side, node.id.as_str()))
            .collect();
        assert_eq!(node_keys.len(), 3);
        assert!(node_keys.contains(&(ContextSide::Focus, "focus")));
        assert!(node_keys.contains(&(ContextSide::Inbound, "shared")));
        assert!(node_keys.contains(&(ContextSide::Outbound, "shared")));
        assert!(view.edges.iter().all(|edge| {
            node_keys.contains(&(edge.src_side, edge.src.as_str()))
                && node_keys.contains(&(edge.dst_side, edge.dst.as_str()))
        }));
        assert!(view.edges.iter().any(|edge| {
            edge.src == "shared"
                && edge.dst == "focus"
                && edge.src_side == ContextSide::Inbound
                && edge.dst_side == ContextSide::Focus
        }));
        assert!(view.edges.iter().any(|edge| {
            edge.src == "focus"
                && edge.dst == "shared"
                && edge.src_side == ContextSide::Focus
                && edge.dst_side == ContextSide::Outbound
        }));
        assert_eq!(
            view.edges
                .iter()
                .filter(|edge| edge.src == "shared" && edge.dst == "shared")
                .count(),
            2,
            "同一裸自环在入向和出向各有一份确定视觉身份"
        );
    }

    #[test]
    fn independent_budget_preserves_outbound_and_ranks_candidates() {
        let mut graph = Graph::new();
        for id in [
            "focus",
            "a_inferred",
            "b_exact_low",
            "z_exact_high",
            "outbound",
        ] {
            add_symbol(&mut graph, id, NodeKind::Function);
        }
        for edge in [
            link("a_inferred", "focus", Confidence::Inferred),
            link("b_exact_low", "focus", Confidence::Extracted),
            link("z_exact_high", "focus", Confidence::Extracted),
            link("focus", "outbound", Confidence::Extracted),
        ] {
            graph.add_edge(edge);
        }
        for (prefix, count) in [("a_inferred", 6usize), ("z_exact_high", 3usize)] {
            for index in 0..count {
                let sink = format!("{prefix}_sink_{index}");
                add_symbol(&mut graph, &sink, NodeKind::Function);
                graph.add_edge(link(prefix, &sink, Confidence::Extracted));
            }
        }

        let view = butterfly_view(
            &graph,
            Some(&"focus".to_string()),
            &ButterflyOptions {
                limit: 4,
                ..ButterflyOptions::default()
            },
        );
        let inbound: HashSet<&str> = view
            .nodes
            .iter()
            .filter(|node| node.side == ContextSide::Inbound)
            .map(|node| node.id.as_str())
            .collect();
        assert_eq!(inbound, HashSet::from(["b_exact_low", "z_exact_high"]));
        assert!(
            view.nodes
                .iter()
                .any(|node| node.side == ContextSide::Outbound && node.id == "outbound")
        );
        assert_eq!(view.nodes.len() - 1, 3);
        assert!(view.truncated);
    }

    #[test]
    fn zero_hops_disables_only_the_requested_side() {
        let mut graph = Graph::new();
        for id in ["focus", "caller", "callee"] {
            add_symbol(&mut graph, id, NodeKind::Function);
        }
        graph.add_edge(link("caller", "focus", Confidence::Extracted));
        graph.add_edge(link("focus", "callee", Confidence::Extracted));

        let outbound_only = butterfly_view(
            &graph,
            Some(&"focus".to_string()),
            &ButterflyOptions {
                hops_in: 0,
                hops_out: 1,
                ..ButterflyOptions::default()
            },
        );
        assert!(
            outbound_only
                .nodes
                .iter()
                .all(|node| node.side != ContextSide::Inbound)
        );
        assert!(
            outbound_only
                .nodes
                .iter()
                .any(|node| node.side == ContextSide::Outbound && node.id == "callee")
        );

        let inbound_only = butterfly_view(
            &graph,
            Some(&"focus".to_string()),
            &ButterflyOptions {
                hops_in: 1,
                hops_out: 0,
                ..ButterflyOptions::default()
            },
        );
        assert!(
            inbound_only
                .nodes
                .iter()
                .all(|node| node.side != ContextSide::Outbound)
        );
        assert!(
            inbound_only
                .nodes
                .iter()
                .any(|node| node.side == ContextSide::Inbound && node.id == "caller")
        );

        let focus_only = butterfly_view(
            &graph,
            Some(&"focus".to_string()),
            &ButterflyOptions {
                hops_in: 0,
                hops_out: 0,
                ..ButterflyOptions::default()
            },
        );
        assert_eq!(focus_only.nodes.len(), 1);
        assert!(focus_only.edges.is_empty());
    }

    #[test]
    fn type_alias_is_supported_and_function_focus_returns_an_empty_typed_view() {
        let mut graph = Graph::new();
        add_symbol(&mut graph, "alias", NodeKind::TypeAlias);
        add_symbol(&mut graph, "function", NodeKind::Function);
        let options = ButterflyOptions {
            type_model_only: true,
            ..ButterflyOptions::default()
        };

        let alias = butterfly_view(&graph, Some(&"alias".to_string()), &options);
        assert_eq!(alias.nodes.len(), 1);
        assert_eq!(alias.nodes[0].kind, NodeKind::TypeAlias);

        let function = butterfly_view(&graph, Some(&"function".to_string()), &options);
        assert!(function.nodes.is_empty());
        assert!(function.edges.is_empty());
        assert!(!function.truncated);
    }
}
