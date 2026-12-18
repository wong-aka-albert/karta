//! 焦点蝴蝶流:无焦点枢纽推荐与三栏双向符号上下文。

use std::collections::{HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::domain::shared::file_graph::compare_evidence;
use karta_analysis::query::{
    CodeMapEntry, ContextNode, ContextSide, PathEdge, code_map, context_node,
};
use karta_model::filter::FilterOptions;
use karta_model::graph::{Edge, Graph, NodeId, NodeKind, Relation};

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
    /// 两侧合计的最大邻居节点数。
    pub limit: usize,
    /// 最大访问状态数（按栏和节点计）。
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

/// 三栏蝴蝶流视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButterflyView {
    /// 当前焦点；无焦点时为 `None`。
    pub target: Option<NodeId>,
    /// 无焦点时最多 10 个枢纽推荐。
    pub recommendations: Vec<CodeMapEntry>,
    /// 富上下文节点。
    pub nodes: Vec<ContextNode>,
    /// 带位置与置信度的有向边。
    pub edges: Vec<PathEdge>,
    /// 是否达到节点或访问预算。
    pub truncated: bool,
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
    let mut queue = VecDeque::new();
    let mut seen = HashSet::new();
    if max_in > 0 {
        queue.push_back((target.clone(), 0usize, ContextSide::Inbound));
        seen.insert((ContextSide::Inbound, target.clone()));
    }
    if max_out > 0 {
        queue.push_back((target.clone(), 0usize, ContextSide::Outbound));
        seen.insert((ContextSide::Outbound, target.clone()));
    }
    let mut visited_states = 0usize;
    'walk: while let Some((id, depth, side)) = queue.pop_front() {
        if visited_states >= max_visited {
            result.truncated = true;
            break;
        }
        visited_states += 1;
        let max_depth = match side {
            ContextSide::Inbound => max_in,
            ContextSide::Outbound => max_out,
            ContextSide::Focus => 0,
        };
        if depth >= max_depth {
            continue;
        }
        let mut edges: Vec<&Edge> = match side {
            ContextSide::Inbound => graph.in_edges(&id).collect(),
            ContextSide::Focus | ContextSide::Outbound => graph.out_edges(&id).collect(),
        };
        edges.retain(|edge| filters.allows_edge(edge));
        edges.sort_by(|left, right| compare_raw_edges(left, right));
        for edge in edges {
            let other = match side {
                ContextSide::Inbound => &edge.src,
                ContextSide::Focus | ContextSide::Outbound => &edge.dst,
            };
            if seen.contains(&(side, other.clone())) {
                continue;
            }
            let Some(node) = graph.node(other) else {
                continue;
            };
            if !filters.allows_node(node) || (options.type_model_only && !is_type_model(node.kind))
            {
                continue;
            }
            if result.nodes.len().saturating_sub(1) >= limit {
                result.truncated = true;
                break 'walk;
            }
            seen.insert((side, other.clone()));
            result
                .nodes
                .push(context_node(graph, node, side, depth + 1));
            queue.push_back((other.clone(), depth + 1, side));
        }
    }

    result.nodes.sort_by(|left, right| {
        left.side
            .cmp(&right.side)
            .then_with(|| left.depth.cmp(&right.depth))
            .then_with(|| left.id.cmp(&right.id))
    });
    let selected: HashSet<&str> = result.nodes.iter().map(|node| node.id.as_str()).collect();
    result.edges = graph
        .edges()
        .iter()
        .filter(|edge| {
            filters.allows_edge(edge)
                && selected.contains(edge.src.as_str())
                && selected.contains(edge.dst.as_str())
        })
        .map(PathEdge::from_edge)
        .collect();
    result.edges.sort_by(compare_evidence);
    result.edges.dedup();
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
        NodeKind::Struct | NodeKind::Enum | NodeKind::Trait | NodeKind::Impl
    )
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
