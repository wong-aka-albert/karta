//! 全局领域类型与关系图：纯计算、有界且可回到源码核验。

use crate::ordered::{OrderedMap, OrderedSet};

use serde::{Deserialize, Serialize};

use super::{AuditSymbol, FilterOptions, canonical_graph, group_of, label_of_group};
use crate::graph::{Confidence, Graph, Node, NodeId, NodeKind, Relation};
use crate::query::PathEdge;

/// 领域角色分类（确定性启发式，不写入持久化图）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainRole {
    Port,
    Adapter,
    StateEnum,
    Alias,
    Entity,
}

/// 领域模型边关系子集。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainEdgeKind {
    HasField,
    Implements,
    Inherits,
    References,
}

/// 领域模型投影选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DomainOptions {
    pub filters: FilterOptions,
    pub scope: Option<String>,
    pub limit: usize,
    pub hide_isolated: bool,
    pub hide_scaffolding: bool,
    pub include_signature_refs: bool,
    /// 全仓核心默认滤掉 `vendor`/`third_party`/`node_modules` 等第三方类型，
    /// 避免外部 crate 的 `struct` 抢掉「核心类型」的名额与画布；显式给 `scope` 时不生效。
    pub hide_third_party: bool,
}

impl Default for DomainOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions {
                hide_tests: true,
                ..FilterOptions::default()
            },
            scope: None,
            limit: 80,
            hide_isolated: true,
            hide_scaffolding: true,
            include_signature_refs: false,
            hide_third_party: true,
        }
    }
}

/// 第三方目录段名（小写比较）：出现在任意一层都算第三方代码。
const THIRD_PARTY_SEGMENTS: &[&str] = &[
    "vendor",
    "third_party",
    "node_modules",
    "extern",
    "external",
];

/// 路径是否落在第三方目录里。
fn is_third_party_path(path: &str) -> bool {
    path.split(['/', '\\']).any(|segment| {
        THIRD_PARTY_SEGMENTS
            .iter()
            .any(|name| segment.eq_ignore_ascii_case(name))
    })
}

/// 领域类型复合容器。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainContainer {
    pub id: String,
    pub label: String,
    pub path: String,
    pub type_count: usize,
}

/// 一张领域类型卡片。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainTypeNode {
    pub id: NodeId,
    pub label: String,
    pub kind: NodeKind,
    pub role: DomainRole,
    pub container_id: String,
    pub file: String,
    pub line: u32,
    pub end_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    pub group: String,
    pub method_count: usize,
    pub sample_methods: Vec<String>,
    pub field_out_count: usize,
    pub impl_count: usize,
    pub in_degree: usize,
    pub out_degree: usize,
    pub is_external_to_scope: bool,
}

/// 聚合后的领域关系。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainEdge {
    pub src: NodeId,
    pub dst: NodeId,
    pub kind: DomainEdgeKind,
    pub count: usize,
    pub confidence: Confidence,
    pub sample_locations: Vec<PathEdge>,
}

/// 领域模型完整投影。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainModelView {
    pub scope: Option<String>,
    pub containers: Vec<DomainContainer>,
    pub nodes: Vec<DomainTypeNode>,
    pub edges: Vec<DomainEdge>,
    pub isolated_types: Vec<AuditSymbol>,
    pub truncated: bool,
    pub total_type_count: usize,
    pub fallback_from_references: bool,
}

#[derive(Debug, Clone, Copy)]
struct TypedEdge<'a> {
    edge: &'a crate::graph::Edge,
    kind: DomainEdgeKind,
}

struct EdgeAccumulator {
    count: usize,
    confidence: Confidence,
    samples: Vec<PathEdge>,
}

impl Default for EdgeAccumulator {
    fn default() -> Self {
        Self {
            count: 0,
            confidence: Confidence::Inferred,
            samples: Vec::new(),
        }
    }
}

/// 计算全仓或指定作用域的领域模型。
pub fn domain_model_view(graph: &Graph, options: &DomainOptions) -> DomainModelView {
    let graph = canonical_graph(graph);
    let scope = options
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .map(normalize_scope);
    let fallback = !graph
        .edges()
        .iter()
        .any(|edge| edge.relation == Relation::HasField);
    let type_nodes: OrderedMap<NodeId, &Node> = graph
        .nodes()
        .filter(|node| {
            is_domain_type(node.kind)
                && options.filters.allows_node(node)
                // 「全仓核心」默认降噪；用户显式给 scope 时按其目录如实展示。
                && (!options.hide_third_party || scope.is_some() || !is_third_party_path(&node.file))
        })
        .map(|node| (node.id.clone(), node))
        .collect();
    let total_type_count = type_nodes
        .values()
        .filter(|node| {
            scope
                .as_deref()
                .is_none_or(|scope| in_scope(&node.file, scope))
        })
        .count();
    let raw_edges = collect_domain_edges(&graph, &type_nodes, options, fallback);
    let (in_degrees, out_degrees) = degrees(&raw_edges);
    let methods = collect_methods(&graph, &type_nodes);

    let mut isolated_types = Vec::new();
    let mut eligible = OrderedSet::new();
    for (id, node) in &type_nodes {
        let degree =
            in_degrees.get(id).copied().unwrap_or(0) + out_degrees.get(id).copied().unwrap_or(0);
        if options.hide_scaffolding && is_scaffolding(&graph, node, degree) {
            continue;
        }
        if degree == 0 {
            let inside = scope
                .as_deref()
                .is_none_or(|scope| in_scope(&node.file, scope));
            if inside && options.hide_isolated {
                isolated_types.push(AuditSymbol {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    kind: node.kind,
                    file: node.file.clone(),
                    line: node.line,
                });
                continue;
            }
        }
        eligible.insert(id.clone());
    }

    let candidates = scoped_candidates(scope.as_deref(), &eligible, &raw_edges);
    let selected = select_nodes(
        &graph,
        &candidates,
        scope.as_deref(),
        &raw_edges,
        &methods,
        options.limit.clamp(10, 200),
    );
    let truncated = candidates.len() > selected.len();

    let mut edges = aggregate_edges(&raw_edges, &selected);
    edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.kind.cmp(&right.kind))
    });

    let mut nodes: Vec<DomainTypeNode> = selected
        .iter()
        .filter_map(|id| {
            let node = type_nodes.get(id).copied()?;
            Some(domain_node(
                node,
                scope.as_deref(),
                &raw_edges,
                &methods,
                in_degrees.get(id).copied().unwrap_or(0),
                out_degrees.get(id).copied().unwrap_or(0),
            ))
        })
        .collect();
    nodes.sort_by(|left, right| {
        left.container_id
            .cmp(&right.container_id)
            .then_with(|| left.id.cmp(&right.id))
    });
    let containers = containers_for(&nodes, scope.is_some());
    isolated_types.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.id.cmp(&right.id))
    });

    DomainModelView {
        scope,
        containers,
        nodes,
        edges,
        isolated_types,
        truncated,
        total_type_count,
        fallback_from_references: fallback,
    }
}

fn is_domain_type(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Struct | NodeKind::Enum | NodeKind::Trait | NodeKind::TypeAlias
    )
}

fn normalize_scope(scope: &str) -> String {
    scope
        .trim()
        .trim_start_matches("container:")
        .trim_start_matches("group:")
        .trim_start_matches("file:")
        .trim_matches('/')
        .to_string()
}

fn in_scope(file: &str, scope: &str) -> bool {
    file == scope
        || file
            .strip_prefix(scope)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn domain_edge_kind(
    relation: Relation,
    fallback: bool,
    include_signature_refs: bool,
) -> Option<DomainEdgeKind> {
    match relation {
        Relation::HasField => Some(DomainEdgeKind::HasField),
        Relation::Implements => Some(DomainEdgeKind::Implements),
        Relation::Inherits => Some(DomainEdgeKind::Inherits),
        Relation::References if fallback || include_signature_refs => {
            Some(DomainEdgeKind::References)
        }
        _ => None,
    }
}

fn collect_domain_edges<'a>(
    graph: &'a Graph,
    types: &OrderedMap<NodeId, &Node>,
    options: &DomainOptions,
    fallback: bool,
) -> Vec<TypedEdge<'a>> {
    graph
        .edges()
        .iter()
        .filter(|edge| edge.src != edge.dst)
        .filter(|edge| {
            types.contains_key(&edge.src)
                && types.contains_key(&edge.dst)
                && options.filters.allows_edge(edge)
        })
        .filter_map(|edge| {
            domain_edge_kind(edge.relation, fallback, options.include_signature_refs)
                .map(|kind| TypedEdge { edge, kind })
        })
        .collect()
}

fn degrees(edges: &[TypedEdge<'_>]) -> (OrderedMap<NodeId, usize>, OrderedMap<NodeId, usize>) {
    let mut incoming = OrderedMap::new();
    let mut outgoing = OrderedMap::new();
    for edge in edges {
        *outgoing.entry(edge.edge.src.clone()).or_insert(0) += 1;
        *incoming.entry(edge.edge.dst.clone()).or_insert(0) += 1;
    }
    (incoming, outgoing)
}

fn is_scaffolding(graph: &Graph, node: &Node, degree: usize) -> bool {
    const SUFFIXES: &[&str] = &[
        "Error", "Options", "Params", "Props", "Args", "Builder", "Config", "Response", "Request",
    ];
    if degree > 1 || !SUFFIXES.iter().any(|suffix| node.label.ends_with(suffix)) {
        return false;
    }
    let has_contract = graph
        .out_edges(&node.id)
        .chain(graph.in_edges(&node.id))
        .any(|edge| matches!(edge.relation, Relation::Implements | Relation::Inherits));
    !has_contract
}

fn scoped_candidates(
    scope: Option<&str>,
    eligible: &OrderedSet<NodeId>,
    edges: &[TypedEdge<'_>],
) -> OrderedSet<NodeId> {
    let Some(scope) = scope else {
        return eligible.clone();
    };
    // 调用方先按 node.file 过滤核心集合；这里通过边的端点补齐外部直接邻居。
    let mut core = OrderedSet::new();
    for edge in edges {
        for id in [&edge.edge.src, &edge.edge.dst] {
            if eligible.contains(id) {
                // 文件前缀已编码进稳定 ID，且 ID 一定以 `<file>::` 开头。
                if id
                    .split_once("::")
                    .is_some_and(|(file, _)| in_scope(file, scope))
                {
                    core.insert(id.clone());
                }
            }
        }
    }
    for id in eligible {
        if id
            .split_once("::")
            .is_some_and(|(file, _)| in_scope(file, scope))
        {
            core.insert(id.clone());
        }
    }
    let mut candidates = core.clone();
    for edge in edges {
        if core.contains(&edge.edge.src) && eligible.contains(&edge.edge.dst) {
            candidates.insert(edge.edge.dst.clone());
        }
        if core.contains(&edge.edge.dst) && eligible.contains(&edge.edge.src) {
            candidates.insert(edge.edge.src.clone());
        }
    }
    candidates
}

fn centrality(
    id: &str,
    edges: &[TypedEdge<'_>],
    methods: &OrderedMap<NodeId, OrderedMap<NodeId, &Node>>,
) -> usize {
    let mut contracts = 0usize;
    let mut fields = 0usize;
    let mut degree = 0usize;
    for edge in edges {
        if edge.edge.src != id && edge.edge.dst != id {
            continue;
        }
        degree += 1;
        match edge.kind {
            DomainEdgeKind::Implements | DomainEdgeKind::Inherits => contracts += 1,
            DomainEdgeKind::HasField => fields += 1,
            DomainEdgeKind::References => {}
        }
    }
    contracts * 4 + fields * 2 + methods.get(id).map_or(0, OrderedMap::len) + degree
}

fn ranked_nodes(
    ids: &OrderedSet<NodeId>,
    edges: &[TypedEdge<'_>],
    methods: &OrderedMap<NodeId, OrderedMap<NodeId, &Node>>,
) -> Vec<NodeId> {
    let mut ranked: Vec<NodeId> = ids.iter().cloned().collect();
    ranked.sort_by(|left, right| {
        centrality(right, edges, methods)
            .cmp(&centrality(left, edges, methods))
            .then_with(|| left.cmp(right))
    });
    ranked
}

fn select_nodes(
    graph: &Graph,
    candidates: &OrderedSet<NodeId>,
    scope: Option<&str>,
    edges: &[TypedEdge<'_>],
    methods: &OrderedMap<NodeId, OrderedMap<NodeId, &Node>>,
    limit: usize,
) -> OrderedSet<NodeId> {
    let mut ranked = ranked_nodes(candidates, edges, methods);
    if let Some(scope) = scope {
        // 作用域内核心类型优先于高中心度的外部邻居。
        ranked.sort_by_key(|id| {
            graph
                .node(id)
                .is_some_and(|node| !in_scope(&node.file, scope))
        });
        return ranked.into_iter().take(limit).collect();
    }

    // 全仓模式先给每个顶层分组一个代表，再按中心度填满剩余预算。
    let mut represented = OrderedSet::new();
    let mut selected = OrderedSet::new();
    for id in &ranked {
        let Some(node) = graph.node(id) else {
            continue;
        };
        if represented.insert(group_of(&node.file)) && selected.len() < limit {
            selected.insert(id.clone());
        }
    }
    for id in ranked {
        if selected.len() >= limit {
            break;
        }
        selected.insert(id);
    }
    selected
}

fn collect_methods<'a>(
    graph: &'a Graph,
    types: &OrderedMap<NodeId, &Node>,
) -> OrderedMap<NodeId, OrderedMap<NodeId, &'a Node>> {
    let mut methods: OrderedMap<NodeId, OrderedMap<NodeId, &Node>> = OrderedMap::new();
    for method in graph.nodes().filter(|node| node.kind == NodeKind::Method) {
        if let Some((parent, _)) = method.id.rsplit_once("::")
            && let Some(owner) = types.get(parent)
            && owner.file == method.file
        {
            methods
                .entry(parent.to_string())
                .or_default()
                .insert(method.id.clone(), method);
        }
    }
    for edge in graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Contains && types.contains_key(&edge.src))
    {
        if let Some(method) = graph
            .node(&edge.dst)
            .filter(|node| node.kind == NodeKind::Method)
            && types.get(&edge.src).is_some_and(|owner| {
                // 跨文件 impl 不按同名类型猜测合并。
                owner.file == method.file
            })
        {
            methods
                .entry(edge.src.clone())
                .or_default()
                .insert(method.id.clone(), method);
        }
    }
    methods
}

fn domain_node(
    node: &Node,
    scope: Option<&str>,
    edges: &[TypedEdge<'_>],
    methods: &OrderedMap<NodeId, OrderedMap<NodeId, &Node>>,
    in_degree: usize,
    out_degree: usize,
) -> DomainTypeNode {
    let outgoing: Vec<TypedEdge<'_>> = edges
        .iter()
        .filter(|edge| edge.edge.src == node.id)
        .copied()
        .collect();
    let role = match node.kind {
        NodeKind::Trait => DomainRole::Port,
        NodeKind::Enum => DomainRole::StateEnum,
        NodeKind::TypeAlias => DomainRole::Alias,
        NodeKind::Struct
            if outgoing.iter().any(|edge| {
                matches!(
                    edge.kind,
                    DomainEdgeKind::Implements | DomainEdgeKind::Inherits
                )
            }) =>
        {
            DomainRole::Adapter
        }
        _ => DomainRole::Entity,
    };
    let mut method_list: Vec<&Node> = methods
        .get(&node.id)
        .map(|methods| methods.values().copied().collect())
        .unwrap_or_default();
    method_list.sort_by(|left, right| {
        visibility_rank(left)
            .cmp(&visibility_rank(right))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.id.cmp(&right.id))
    });
    let sample_methods = method_list
        .iter()
        .take(5)
        .map(|method| {
            method
                .signature
                .clone()
                .unwrap_or_else(|| method.label.clone())
        })
        .collect();
    let field_out_count = outgoing
        .iter()
        .filter(|edge| edge.kind == DomainEdgeKind::HasField)
        .map(|edge| edge.edge.dst.clone())
        .collect::<OrderedSet<_>>()
        .len();
    let impl_count = outgoing
        .iter()
        .filter(|edge| edge.kind == DomainEdgeKind::Implements)
        .map(|edge| edge.edge.dst.clone())
        .collect::<OrderedSet<_>>()
        .len();
    let container_path = if scope.is_some() {
        node.file.clone()
    } else {
        group_of(&node.file)
    };
    DomainTypeNode {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        role,
        container_id: format!("container:{container_path}"),
        file: node.file.clone(),
        line: node.line,
        end_line: node.end_line,
        signature: node.signature.clone(),
        group: group_of(&node.file),
        method_count: method_list.len(),
        sample_methods,
        field_out_count,
        impl_count,
        in_degree,
        out_degree,
        is_external_to_scope: scope.is_some_and(|scope| !in_scope(&node.file, scope)),
    }
}

fn visibility_rank(node: &Node) -> u8 {
    match node.visibility_heuristic() {
        "public" => 0,
        "restricted" => 1,
        _ => 2,
    }
}

fn containers_for(nodes: &[DomainTypeNode], scoped: bool) -> Vec<DomainContainer> {
    let mut containers: OrderedMap<String, usize> = OrderedMap::new();
    for node in nodes {
        let path = if scoped {
            node.file.clone()
        } else {
            node.group.clone()
        };
        *containers.entry(path).or_insert(0) += 1;
    }
    containers
        .into_iter()
        .map(|(path, type_count)| DomainContainer {
            id: format!("container:{path}"),
            label: if scoped {
                path.rsplit('/').next().unwrap_or(path.as_str()).to_string()
            } else {
                label_of_group(&path)
            },
            path,
            type_count,
        })
        .collect()
}

fn aggregate_edges(edges: &[TypedEdge<'_>], selected: &OrderedSet<NodeId>) -> Vec<DomainEdge> {
    let mut aggregated: OrderedMap<(NodeId, NodeId, DomainEdgeKind), EdgeAccumulator> =
        OrderedMap::new();
    for typed in edges {
        if !selected.contains(&typed.edge.src) || !selected.contains(&typed.edge.dst) {
            continue;
        }
        let accumulator = aggregated
            .entry((typed.edge.src.clone(), typed.edge.dst.clone(), typed.kind))
            .or_default();
        accumulator.count += 1;
        if typed.edge.confidence == Confidence::Extracted {
            accumulator.confidence = Confidence::Extracted;
        }
        accumulator.samples.push(PathEdge::from_edge(typed.edge));
    }
    aggregated
        .into_iter()
        .map(|((src, dst, kind), mut accumulator)| {
            accumulator.samples.sort_by(|left, right| {
                left.file
                    .cmp(&right.file)
                    .then_with(|| left.line.cmp(&right.line))
                    .then_with(|| left.src.cmp(&right.src))
                    .then_with(|| left.dst.cmp(&right.dst))
                    .then_with(|| left.confidence.cmp(&right.confidence))
            });
            accumulator.samples.dedup();
            accumulator.samples.truncate(5);
            DomainEdge {
                src,
                dst,
                kind,
                count: accumulator.count,
                confidence: accumulator.confidence,
                sample_locations: accumulator.samples,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Edge;

    fn ty(graph: &mut Graph, file: &str, name: &str, kind: NodeKind, line: u32) -> NodeId {
        let id = format!("{file}::{name}");
        graph.add_node(Node {
            id: id.clone(),
            label: name.to_string(),
            kind,
            file: file.to_string(),
            line,
            end_line: line + 3,
            signature: Some(format!("struct {name}")),
            language: Some("rust".into()),
        });
        id
    }

    fn edge(graph: &mut Graph, src: &str, dst: &str, relation: Relation, line: u32) {
        let file = graph
            .node(src)
            .map(|node| node.file.clone())
            .unwrap_or_default();
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.to_string(),
            dst: dst.to_string(),
            relation,
            confidence: Confidence::Extracted,
            file: Some(file),
            line,
        });
    }

    #[test]
    fn aggregates_fields_contracts_roles_and_methods() {
        let mut graph = Graph::new();
        let order = ty(&mut graph, "src/model.rs", "Order", NodeKind::Struct, 1);
        let item = ty(&mut graph, "src/model.rs", "Item", NodeKind::Struct, 5);
        let user = ty(&mut graph, "src/model.rs", "User", NodeKind::Struct, 9);
        let port = ty(
            &mut graph,
            "src/model.rs",
            "Repository",
            NodeKind::Trait,
            13,
        );
        let adapter = ty(
            &mut graph,
            "src/model.rs",
            "SqlRepository",
            NodeKind::Struct,
            17,
        );
        let state = ty(&mut graph, "src/model.rs", "Status", NodeKind::Enum, 21);
        let base = ty(
            &mut graph,
            "src/model.rs",
            "BaseRepository",
            NodeKind::Trait,
            25,
        );
        edge(&mut graph, &order, &item, Relation::HasField, 2);
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: order.clone(),
            dst: item.clone(),
            relation: Relation::HasField,
            confidence: Confidence::Inferred,
            file: Some("src/model.rs".into()),
            line: 3,
        });
        edge(&mut graph, &order, &user, Relation::HasField, 4);
        edge(&mut graph, &adapter, &port, Relation::Implements, 18);
        edge(&mut graph, &port, &base, Relation::Inherits, 14);
        graph.add_node(Node {
            id: "src/model.rs::Order::new".into(),
            label: "new".into(),
            kind: NodeKind::Method,
            file: "src/model.rs".into(),
            line: 30,
            end_line: 32,
            signature: Some("pub fn new() -> Self".into()),
            language: Some("rust".into()),
        });
        edge(
            &mut graph,
            &order,
            "src/model.rs::Order::new",
            Relation::Contains,
            30,
        );
        let view = domain_model_view(
            &graph,
            &DomainOptions {
                hide_isolated: false,
                ..DomainOptions::default()
            },
        );
        let aggregated = view
            .edges
            .iter()
            .find(|edge| edge.src == order && edge.dst == item)
            .expect("聚合字段边");
        assert_eq!(aggregated.count, 2);
        assert_eq!(aggregated.confidence, Confidence::Extracted);
        assert_eq!(aggregated.sample_locations.len(), 2);
        let order_node = view
            .nodes
            .iter()
            .find(|node| node.id == order)
            .expect("Order");
        assert_eq!(order_node.role, DomainRole::Entity);
        assert_eq!(order_node.field_out_count, 2);
        assert_eq!(order_node.method_count, 1);
        assert_eq!(order_node.sample_methods, ["pub fn new() -> Self"]);
        assert_eq!(
            view.nodes
                .iter()
                .find(|node| node.id == adapter)
                .map(|node| node.role),
            Some(DomainRole::Adapter)
        );
        assert_eq!(
            view.nodes
                .iter()
                .find(|node| node.id == port)
                .map(|node| node.role),
            Some(DomainRole::Port)
        );
        assert_eq!(
            view.nodes
                .iter()
                .find(|node| node.id == state)
                .map(|node| node.role),
            Some(DomainRole::StateEnum)
        );
        assert!(view.edges.iter().any(|edge| {
            edge.src == port && edge.dst == base && edge.kind == DomainEdgeKind::Inherits
        }));
        assert!(!view.fallback_from_references);
    }

    #[test]
    fn scaffolding_and_isolated_types_can_be_restored() {
        let mut graph = Graph::new();
        let order = ty(&mut graph, "src/model.rs", "Order", NodeKind::Struct, 1);
        let options = ty(
            &mut graph,
            "src/model.rs",
            "OrderOptions",
            NodeKind::Struct,
            5,
        );
        let isolated = ty(&mut graph, "src/model.rs", "Isolated", NodeKind::Struct, 9);
        edge(&mut graph, &order, &options, Relation::HasField, 2);
        let hidden = domain_model_view(&graph, &DomainOptions::default());
        assert!(hidden.nodes.iter().all(|node| node.id != options));
        assert_eq!(hidden.isolated_types[0].id, isolated);
        let restored = domain_model_view(
            &graph,
            &DomainOptions {
                hide_scaffolding: false,
                hide_isolated: false,
                ..DomainOptions::default()
            },
        );
        assert!(restored.nodes.iter().any(|node| node.id == options));
        assert!(restored.nodes.iter().any(|node| node.id == isolated));
        assert!(restored.isolated_types.is_empty());
    }

    #[test]
    fn full_repo_domain_hides_vendor_by_default_but_keeps_when_scoped() {
        let mut graph = Graph::new();
        let order = ty(&mut graph, "src/model.rs", "Order", NodeKind::Struct, 1);
        let item = ty(&mut graph, "src/model.rs", "Item", NodeKind::Struct, 5);
        let vendor = ty(
            &mut graph,
            "vendor/acme/src/lib.rs",
            "VendorDoc",
            NodeKind::Struct,
            1,
        );
        // 核心内部先有一条 has_field，保证 Order 不是「孤立类型」而被降噪收走。
        edge(&mut graph, &item, &order, Relation::HasField, 2);
        edge(&mut graph, &order, &vendor, Relation::HasField, 6);

        // 全仓核心：第三方类型不参与名额竞争。
        let full = domain_model_view(&graph, &DomainOptions::default());
        assert!(full.nodes.iter().any(|node| node.id == order));
        assert!(full.nodes.iter().all(|node| node.id != vendor));

        // 显式关掉降噪时如实展示。
        let kept = domain_model_view(
            &graph,
            &DomainOptions {
                hide_third_party: false,
                ..DomainOptions::default()
            },
        );
        assert!(kept.nodes.iter().any(|node| node.id == vendor));

        // 用户把 scope 指到第三方目录时按目录如实展示。
        let scoped = domain_model_view(
            &graph,
            &DomainOptions {
                scope: Some("vendor/acme".into()),
                ..DomainOptions::default()
            },
        );
        assert!(scoped.nodes.iter().any(|node| node.id == vendor));
    }

    #[test]
    fn scope_keeps_direct_external_contract_and_never_merges_cross_file_impl() {
        let mut graph = Graph::new();
        let document = ty(
            &mut graph,
            "crates/core/src/a.rs",
            "Document",
            NodeKind::Struct,
            1,
        );
        let port = ty(
            &mut graph,
            "crates/api/src/lib.rs",
            "Extractor",
            NodeKind::Trait,
            1,
        );
        edge(&mut graph, &document, &port, Relation::Implements, 2);
        for (file, line) in [("crates/core/src/a.rs", 10), ("crates/core/src/b.rs", 20)] {
            let method = format!("{file}::Document::new");
            graph.add_node(Node {
                id: method.clone(),
                label: "new".into(),
                kind: NodeKind::Method,
                file: file.into(),
                line,
                end_line: line + 1,
                signature: None,
                language: Some("rust".into()),
            });
            edge(
                &mut graph,
                &format!("file:{file}"),
                &method,
                Relation::Contains,
                line,
            );
        }
        edge(
            &mut graph,
            &document,
            "crates/core/src/a.rs::Document::new",
            Relation::Contains,
            10,
        );
        let view = domain_model_view(
            &graph,
            &DomainOptions {
                scope: Some("crates/core".into()),
                ..DomainOptions::default()
            },
        );
        let document_node = view
            .nodes
            .iter()
            .find(|node| node.id == document)
            .expect("Document");
        assert_eq!(document_node.method_count, 1);
        let external = view
            .nodes
            .iter()
            .find(|node| node.id == port)
            .expect("外部 Port");
        assert!(external.is_external_to_scope);
        assert_eq!(view.containers.len(), 2, "指定 scope 时按文件聚容器");
    }

    #[test]
    fn old_graph_falls_back_to_type_references() {
        let mut graph = Graph::new();
        let order = ty(&mut graph, "src/model.rs", "Order", NodeKind::Struct, 1);
        let item = ty(&mut graph, "src/model.rs", "Item", NodeKind::Struct, 5);
        edge(&mut graph, &order, &item, Relation::References, 2);
        let view = domain_model_view(&graph, &DomainOptions::default());
        assert!(view.fallback_from_references);
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].kind, DomainEdgeKind::References);
    }
}
