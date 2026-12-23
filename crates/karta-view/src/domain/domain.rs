//! 全局领域类型与关系图：纯计算、有界且可回到源码核验。

use karta_model::ordered::{OrderedMap, OrderedSet};

use serde::{Deserialize, Serialize};

use crate::domain::schema::AuditSymbol;
use crate::domain::shared::graph_util::canonical_graph;
use karta_analysis::query::PathEdge;
use karta_model::filter::FilterOptions;
use karta_model::graph::{Confidence, Graph, Node, NodeId, NodeKind, Relation};
use karta_model::hierarchy::{group_of, label_of_group};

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
    /// 函数/方法调用（仅用于展开文件内部符号级连线，不改变旧 DomainModelView 口径）。
    Calls,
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
    /// 业务域 ID；非空时仅保留该业务域归属文件集合内的类型（业务域 L3 类型模型）。
    #[serde(default)]
    pub domain_id: Option<String>,
    /// 精确文件列表；非空时仅投影这些文件内的类型、关键入口符号及彼此之间的结构边，
    /// 用于业务域文件卡片的原地容器展开，不补域外/文件外邻居。
    #[serde(default)]
    pub files: Vec<String>,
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
            domain_id: None,
            files: Vec::new(),
        }
    }
}

/// 单个文件内为原地展开准备的投影：类型/方法仍走 [`DomainTypeNode`]，
/// 这里补关键入口符号（顶层函数、常量、静态量、宏），公开符号优先。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainFileSymbol {
    pub id: NodeId,
    pub label: String,
    pub kind: NodeKind,
    pub file: String,
    pub line: u32,
    pub end_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 公开/导出符号或显式入口（如 main），带对外入口标记。
    pub is_entry: bool,
    /// 参与同一业务域内跨文件连线的函数/符号（即使私有也保留，用于定位调用发起/承接方）。
    #[serde(default)]
    pub is_cross_file: bool,
}

/// 一个文件的入口符号组；超预算时 `truncated=true` 并保留总数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainFileSymbolGroup {
    pub file: String,
    pub symbols: Vec<DomainFileSymbol>,
    pub total: usize,
    pub truncated: bool,
}

/// 每个文件最多返回的关键入口符号数；与类型卡片同属卡片级预算。
pub const DOMAIN_FILE_SYMBOL_LIMIT: usize = 12;
/// 每个文件原地展开时最多返回的类型卡片数；其余类型在卡片头部显示总数，不撑爆画布。
pub const DOMAIN_FILE_TYPE_LIMIT: usize = 24;

/// 业务域投影里随 `domains` 一起下发的单文件展开数据：类型（含 DDD 角色/指标）+
/// 关键入口符号，全部来自同一次治理投影，不要求前端另发 domain 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainFileSymbols {
    pub file: String,
    pub types: Vec<DomainTypeNode>,
    pub type_total: usize,
    pub types_truncated: bool,
    pub symbols: Vec<DomainFileSymbol>,
    /// 满足“入口或跨文件连线”的关键符号总数（预算截断前）。
    pub symbol_total: usize,
    pub symbols_truncated: bool,
    /// 未画成卡片的其余内部符号数（纯内部私有/辅助函数及超预算项），容器底部一行摘要。
    #[serde(default)]
    pub hidden_symbol_count: usize,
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
    /// 业务域 L3 过滤时回显的域 ID；全仓/目录作用域模式省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_id: Option<String>,
    pub containers: Vec<DomainContainer>,
    pub nodes: Vec<DomainTypeNode>,
    pub edges: Vec<DomainEdge>,
    /// 仅在 `options.files` 非空（文件卡片原地展开）时返回：每个文件的关键入口符号。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_symbols: Vec<DomainFileSymbolGroup>,
    pub isolated_types: Vec<AuditSymbol>,
    pub truncated: bool,
    pub total_type_count: usize,
    pub fallback_from_references: bool,
}

#[derive(Debug, Clone, Copy)]
struct TypedEdge<'a> {
    edge: &'a karta_model::graph::Edge,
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
    domain_model_view_with_spec(graph, None, options)
}

/// 带 v2 领域配置计算领域模型。
///
/// `options.domain_id` 非空时按 `compute_domains_with_spec` 的归属结果取该业务域文件集合
/// 精确过滤（业务域 L3 类型模型），此时忽略目录前缀 `scope`、按文件聚合容器，且不补域外
/// 邻居类型；域不存在时返回空集，绝不回退目录前缀猜测。其余情况与 [`domain_model_view`] 一致。
pub fn domain_model_view_with_spec(
    graph: &Graph,
    spec: Option<&crate::domain::shared::arch_spec::ArchSpec>,
    options: &DomainOptions,
) -> DomainModelView {
    let canonical = canonical_graph(graph);
    let graph = &canonical;
    let explicit_files: Option<OrderedSet<String>> = {
        let mut files: Vec<String> = options
            .files
            .iter()
            .map(|file| file.trim().replace('\\', "/"))
            .filter(|file| !file.is_empty())
            .collect();
        files.sort();
        files.dedup();
        (!files.is_empty()).then(|| files.into_iter().collect())
    };
    let domain_id = if explicit_files.is_some() {
        None
    } else {
        options
            .domain_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    };
    let domain_files: Option<OrderedSet<String>> = domain_id.as_deref().map(|id| {
        let output = super::domain_engine::compute_domains_with_spec(
            graph,
            spec,
            &super::domain_engine::DomainEngineOptions {
                include_tests: !options.filters.hide_tests,
                exact_only: options.filters.extracted_only,
                ..super::domain_engine::DomainEngineOptions::default()
            },
        );
        output
            .view
            .domains
            .iter()
            .find(|domain| domain.id == id)
            .map(|domain| domain.files.iter().map(|file| file.file.clone()).collect())
            .unwrap_or_default()
    });
    let scope = if domain_files.is_some() || explicit_files.is_some() {
        None
    } else {
        options
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|scope| !scope.is_empty())
            .map(normalize_scope)
    };
    let scoped = scope.is_some() || domain_files.is_some() || explicit_files.is_some();
    let belongs = |file: &str| {
        if let Some(files) = &explicit_files {
            files.contains(file)
        } else {
            match &domain_files {
                Some(files) => files.contains(file),
                None => scope.as_deref().is_none_or(|scope| in_scope(file, scope)),
            }
        }
    };
    let fallback = !graph
        .edges()
        .iter()
        .any(|edge| edge.relation == Relation::HasField);
    let type_nodes: OrderedMap<NodeId, &Node> = graph
        .nodes()
        .filter(|node| {
            is_domain_type(node.kind)
                && options.filters.allows_node(node)
                // 「全仓核心」默认降噪；用户显式给 scope/文件列表时按其目录如实展示。
                && (!options.hide_third_party
                    || scope.is_some()
                    || explicit_files.is_some()
                    || !is_third_party_path(&node.file))
                // 业务域/文件列表过滤在入口处裁剪类型全集，域外类型不会成为邻居或参与边投影；
                // 目录 scope 仍在候选阶段补齐外部直接邻居，保持原口径不变。
                && domain_files
                    .as_ref()
                    .is_none_or(|files| files.contains(&node.file))
                && explicit_files
                    .as_ref()
                    .is_none_or(|files| files.contains(&node.file))
        })
        .map(|node| (node.id.clone(), node))
        .collect();
    let total_type_count = type_nodes
        .values()
        .filter(|node| belongs(&node.file))
        .count();
    let raw_edges = collect_domain_edges(graph, &type_nodes, options, fallback);
    let (in_degrees, out_degrees) = degrees(&raw_edges);
    let methods = collect_methods(graph, &type_nodes);

    let mut isolated_types = Vec::new();
    let mut eligible = OrderedSet::new();
    for (id, node) in &type_nodes {
        let degree =
            in_degrees.get(id).copied().unwrap_or(0) + out_degrees.get(id).copied().unwrap_or(0);
        if options.hide_scaffolding && is_scaffolding(graph, node, degree) {
            continue;
        }
        if degree == 0 {
            let inside = belongs(&node.file);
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

    // 业务域过滤只保留域内类型，不补域外直接邻居；目录 scope 仍保留邻居补齐行为。
    let candidates = if domain_files.is_some() || explicit_files.is_some() {
        eligible.clone()
    } else {
        scoped_candidates(scope.as_deref(), &eligible, &raw_edges)
    };
    let selected = select_nodes(
        graph,
        &candidates,
        scope.as_deref(),
        scoped,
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
                scoped,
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
    let containers = containers_for(&nodes, scoped);
    isolated_types.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.id.cmp(&right.id))
    });

    let file_symbols = explicit_files
        .as_ref()
        .map(|files| collect_file_symbols(graph, files, options))
        .unwrap_or_default();

    DomainModelView {
        scope,
        domain_id,
        containers,
        nodes,
        edges,
        file_symbols,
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
            DomainEdgeKind::References | DomainEdgeKind::Calls => {}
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
    scoped: bool,
    edges: &[TypedEdge<'_>],
    methods: &OrderedMap<NodeId, OrderedMap<NodeId, &Node>>,
    limit: usize,
) -> OrderedSet<NodeId> {
    let mut ranked = ranked_nodes(candidates, edges, methods);
    if scoped {
        if let Some(scope) = scope {
            // 作用域内核心类型优先于高中心度的外部邻居。
            ranked.sort_by_key(|id| {
                graph
                    .node(id)
                    .is_some_and(|node| !in_scope(&node.file, scope))
            });
        }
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
    scoped: bool,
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
    let container_path = if scoped {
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

fn symbol_kind_rank(kind: NodeKind) -> u8 {
    match kind {
        NodeKind::Function => 0,
        NodeKind::Macro => 1,
        NodeKind::Const => 2,
        _ => 3,
    }
}

fn symbol_entry_mark(node: &Node) -> bool {
    visibility_rank(node) == 0 || node.is_entry_point_heuristic()
}

fn is_symbol_candidate(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Function | NodeKind::Const | NodeKind::Static | NodeKind::Macro
    )
}

/// 展开容器内部符号级边的关系映射：调用/引用/字段/实现/继承；其余边（Contains/Imports 等）不物化。
fn symbol_edge_kind(relation: Relation) -> Option<DomainEdgeKind> {
    match relation {
        Relation::Calls => Some(DomainEdgeKind::Calls),
        Relation::References | Relation::Uses => Some(DomainEdgeKind::References),
        Relation::HasField => Some(DomainEdgeKind::HasField),
        Relation::Implements => Some(DomainEdgeKind::Implements),
        Relation::Inherits => Some(DomainEdgeKind::Inherits),
        _ => None,
    }
}

/// 每个业务域一组文件；跨文件连线只在同域文件之间计算（L2 不会同时展开不同域）。
///
/// 一次扫描图、不做 canonical 全图克隆；每文件类型/符号都有固定预算并稳定排序。
/// 返回的 `file_symbols` 只包含“核心类型 + 入口/跨文件函数”；纯内部私有 helper 只给出
/// `hidden_symbol_count`，由容器底部一行摘要承载，不铺成卡片清单。
/// `symbol_edges` 包含类型结构边、同文件调用/引用边与跨文件符号边；只有前端把对应文件
/// 展开时才参与 ELK 复合子图布局。
pub(crate) fn build_domain_file_symbols(
    graph: &Graph,
    domain_groups: &[Vec<String>],
    include_tests: bool,
    exact_only: bool,
) -> (Vec<DomainFileSymbols>, Vec<DomainEdge>) {
    let mut files: Vec<String> = domain_groups.iter().flatten().cloned().collect();
    files.sort();
    files.dedup();
    let file_set: OrderedSet<String> = files.iter().cloned().collect();
    let mut domain_of: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for (index, group) in domain_groups.iter().enumerate() {
        for file in group {
            domain_of.entry(file.clone()).or_insert(index);
        }
    }
    let same_domain = |left: &str, right: &str| -> bool {
        left == right
            || matches!(
                (domain_of.get(left), domain_of.get(right)),
                (Some(a), Some(b)) if a == b
            )
    };
    let options = DomainOptions {
        filters: FilterOptions {
            hide_tests: !include_tests,
            extracted_only: exact_only,
            relations: vec![
                Relation::HasField,
                Relation::Implements,
                Relation::Inherits,
                Relation::References,
                Relation::Calls,
                Relation::Uses,
            ],
            include_type_only: true,
            ..FilterOptions::default()
        },
        hide_isolated: false,
        hide_scaffolding: false,
        include_signature_refs: true,
        hide_third_party: false,
        files: files.clone(),
        ..DomainOptions::default()
    };
    let type_nodes: OrderedMap<NodeId, &Node> = graph
        .nodes()
        .filter(|node| {
            is_domain_type(node.kind)
                && file_set.contains(&node.file)
                && options.filters.allows_node(node)
        })
        .map(|node| (node.id.clone(), node))
        .collect();
    let candidate_nodes: OrderedMap<NodeId, &Node> = graph
        .nodes()
        .filter(|node| {
            is_symbol_candidate(node.kind)
                && file_set.contains(&node.file)
                && options.filters.allows_node(node)
        })
        .map(|node| (node.id.clone(), node))
        .collect();
    // 先确定哪些非类型符号真正参与了同域跨文件连线：这些即使私有也必须保留，
    // 否则跨文件调用/泄露的发起/承接函数会从展开容器里消失。
    let mut cross_file_ids = OrderedSet::new();
    for edge in graph.edges() {
        if edge.src == edge.dst
            || !options.filters.allows_edge(edge)
            || symbol_edge_kind(edge.relation).is_none()
        {
            continue;
        }
        let (Some(src), Some(dst)) = (graph.node(&edge.src), graph.node(&edge.dst)) else {
            continue;
        };
        if src.file == dst.file || !same_domain(&src.file, &dst.file) {
            continue;
        }
        if candidate_nodes.contains_key(&src.id) {
            cross_file_ids.insert(src.id.clone());
        }
        if candidate_nodes.contains_key(&dst.id) {
            cross_file_ids.insert(dst.id.clone());
        }
    }
    let fallback = !graph
        .edges()
        .iter()
        .any(|edge| edge.relation == Relation::HasField);
    let raw_edges = collect_domain_edges(graph, &type_nodes, &options, fallback);
    let (in_degrees, out_degrees) = degrees(&raw_edges);
    let methods = collect_methods(graph, &type_nodes);
    let mut by_file: OrderedMap<String, OrderedSet<NodeId>> = OrderedMap::new();
    for (id, node) in &type_nodes {
        by_file
            .entry(node.file.clone())
            .or_default()
            .insert(id.clone());
    }
    let mut candidates_by_file: std::collections::BTreeMap<String, Vec<&Node>> =
        std::collections::BTreeMap::new();
    for node in candidate_nodes.values() {
        candidates_by_file
            .entry(node.file.clone())
            .or_default()
            .push(*node);
    }
    for list in candidates_by_file.values_mut() {
        list.sort_by(|left, right| {
            let left_entry = symbol_entry_mark(left);
            let right_entry = symbol_entry_mark(right);
            right_entry
                .cmp(&left_entry)
                .then_with(|| visibility_rank(left).cmp(&visibility_rank(right)))
                .then_with(|| symbol_kind_rank(left.kind).cmp(&symbol_kind_rank(right.kind)))
                .then_with(|| left.line.cmp(&right.line))
                .then_with(|| left.id.cmp(&right.id))
        });
    }
    let mut selected_node_ids = OrderedSet::new();
    let mut file_symbols = Vec::with_capacity(files.len());
    for file in &files {
        let candidates = by_file.get(file).cloned().unwrap_or_default();
        let type_total = candidates.len();
        let ranked = ranked_nodes(&candidates, &raw_edges, &methods);
        let selected_types: Vec<NodeId> = ranked.into_iter().take(DOMAIN_FILE_TYPE_LIMIT).collect();
        for id in &selected_types {
            selected_node_ids.insert(id.clone());
        }
        let types = selected_types
            .iter()
            .filter_map(|id| {
                let node = type_nodes.get(id).copied()?;
                Some(domain_node(
                    node,
                    None,
                    true,
                    &raw_edges,
                    &methods,
                    in_degrees.get(id).copied().unwrap_or(0),
                    out_degrees.get(id).copied().unwrap_or(0),
                ))
            })
            .collect();
        let all_candidates = candidates_by_file.remove(file).unwrap_or_default();
        let all_count = all_candidates.len();
        let visible_nodes: Vec<&Node> = all_candidates
            .into_iter()
            .filter(|node| symbol_entry_mark(node) || cross_file_ids.contains(&node.id))
            .collect();
        let visible_total = visible_nodes.len();
        let listed: Vec<&Node> = visible_nodes
            .into_iter()
            .take(DOMAIN_FILE_SYMBOL_LIMIT)
            .collect();
        let hidden_symbol_count = all_count.saturating_sub(listed.len());
        let symbols: Vec<DomainFileSymbol> = listed
            .into_iter()
            .map(|node| {
                selected_node_ids.insert(node.id.clone());
                DomainFileSymbol {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    kind: node.kind,
                    file: node.file.clone(),
                    line: node.line,
                    end_line: node.end_line,
                    signature: node.signature.clone(),
                    is_entry: symbol_entry_mark(node),
                    is_cross_file: cross_file_ids.contains(&node.id),
                }
            })
            .collect();
        file_symbols.push(DomainFileSymbols {
            file: file.clone(),
            types,
            type_total,
            types_truncated: type_total > DOMAIN_FILE_TYPE_LIMIT,
            symbols,
            symbol_total: visible_total,
            symbols_truncated: visible_total > DOMAIN_FILE_SYMBOL_LIMIT,
            hidden_symbol_count,
        });
    }
    let typed_edges: Vec<TypedEdge<'_>> = graph
        .edges()
        .iter()
        .filter(|edge| edge.src != edge.dst && options.filters.allows_edge(edge))
        .filter(|edge| {
            if !selected_node_ids.contains(&edge.src) || !selected_node_ids.contains(&edge.dst) {
                return false;
            }
            let (Some(src), Some(dst)) = (graph.node(&edge.src), graph.node(&edge.dst)) else {
                return false;
            };
            same_domain(&src.file, &dst.file)
        })
        .filter_map(|edge| symbol_edge_kind(edge.relation).map(|kind| TypedEdge { edge, kind }))
        .collect();
    let mut symbol_edges = aggregate_edges(&typed_edges, &selected_node_ids);
    symbol_edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.kind.cmp(&right.kind))
    });
    (file_symbols, symbol_edges)
}

/// 文件展开时的关键入口符号：只取顶层函数/常量/静态量/宏，不含方法与类型自身。
fn collect_file_symbols(
    graph: &Graph,
    files: &OrderedSet<String>,
    options: &DomainOptions,
) -> Vec<DomainFileSymbolGroup> {
    let mut ordered: Vec<&String> = files.iter().collect();
    ordered.sort();
    ordered
        .into_iter()
        .map(|file| {
            let mut nodes: Vec<&Node> = graph
                .nodes()
                .filter(|node| {
                    node.file == *file
                        && matches!(
                            node.kind,
                            NodeKind::Function
                                | NodeKind::Const
                                | NodeKind::Static
                                | NodeKind::Macro
                        )
                        && options.filters.allows_node(node)
                })
                .collect();
            nodes.sort_by(|left, right| {
                let left_entry = visibility_rank(left) == 0 || left.is_entry_point_heuristic();
                let right_entry = visibility_rank(right) == 0 || right.is_entry_point_heuristic();
                right_entry
                    .cmp(&left_entry)
                    .then_with(|| visibility_rank(left).cmp(&visibility_rank(right)))
                    .then_with(|| symbol_kind_rank(left.kind).cmp(&symbol_kind_rank(right.kind)))
                    .then_with(|| left.line.cmp(&right.line))
                    .then_with(|| left.id.cmp(&right.id))
            });
            let total = nodes.len();
            let symbols = nodes
                .into_iter()
                .take(DOMAIN_FILE_SYMBOL_LIMIT)
                .map(|node| DomainFileSymbol {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    kind: node.kind,
                    file: node.file.clone(),
                    line: node.line,
                    end_line: node.end_line,
                    signature: node.signature.clone(),
                    is_entry: visibility_rank(node) == 0 || node.is_entry_point_heuristic(),
                    is_cross_file: false,
                })
                .collect();
            DomainFileSymbolGroup {
                file: file.clone(),
                symbols,
                total,
                truncated: total > DOMAIN_FILE_SYMBOL_LIMIT,
            }
        })
        .collect()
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
    use karta_model::graph::Edge;

    fn ty(graph: &mut Graph, file: &str, name: &str, kind: NodeKind, line: u32) -> NodeId {
        let id = format!("{file}::{name}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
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
            doc: None,
            deprecated: false,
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
                doc: None,
                deprecated: false,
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

    #[test]
    fn domain_id_filters_types_by_computed_domain_files_across_directories() {
        use crate::domain::shared::arch_spec::{ArchDomain, ArchDomainKind, ArchSpec};

        let mut graph = Graph::new();
        for file in [
            "controllers/order.rs",
            "services/order.rs",
            "controllers/billing.rs",
            "services/billing.rs",
        ] {
            graph.add_node(Node::file_with_meta(file, 20, Some("rust")));
        }
        let order_controller = ty(
            &mut graph,
            "controllers/order.rs",
            "OrderController",
            NodeKind::Struct,
            1,
        );
        let order_service = ty(
            &mut graph,
            "services/order.rs",
            "OrderService",
            NodeKind::Struct,
            5,
        );
        let order_orphan = ty(
            &mut graph,
            "services/order.rs",
            "OrderOrphan",
            NodeKind::Struct,
            9,
        );
        let billing_controller = ty(
            &mut graph,
            "controllers/billing.rs",
            "BillingController",
            NodeKind::Struct,
            1,
        );
        let billing_service = ty(
            &mut graph,
            "services/billing.rs",
            "BillingService",
            NodeKind::Struct,
            5,
        );
        edge(
            &mut graph,
            &order_controller,
            &order_service,
            Relation::HasField,
            2,
        );
        edge(
            &mut graph,
            &billing_controller,
            &billing_service,
            Relation::HasField,
            2,
        );
        // 跨域依赖：域外邻居类型绝不能出现在 order 域的类型模型里。
        edge(
            &mut graph,
            &order_service,
            &billing_service,
            Relation::HasField,
            6,
        );
        let spec = ArchSpec {
            domains: vec![
                ArchDomain {
                    id: "order".into(),
                    label: "Order".into(),
                    kind: ArchDomainKind::Closed,
                    locked: true,
                    pinned_files: vec!["controllers/order.rs".into(), "services/order.rs".into()],
                    ..ArchDomain::default()
                },
                ArchDomain {
                    id: "billing".into(),
                    label: "Billing".into(),
                    kind: ArchDomainKind::Closed,
                    locked: true,
                    pinned_files: vec![
                        "controllers/billing.rs".into(),
                        "services/billing.rs".into(),
                    ],
                    ..ArchDomain::default()
                },
            ],
            ..ArchSpec::default()
        };
        let order = domain_model_view_with_spec(
            &graph,
            Some(&spec),
            &DomainOptions {
                domain_id: Some("order".into()),
                ..DomainOptions::default()
            },
        );
        assert_eq!(order.domain_id.as_deref(), Some("order"));
        assert_eq!(order.scope, None, "业务域模式不回显目录 scope");
        let ids: Vec<&str> = order.nodes.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids.len(), 2, "默认 hide_isolated 只留域内连边类型: {ids:?}");
        assert!(ids.contains(&order_controller.as_str()));
        assert!(ids.contains(&order_service.as_str()));
        assert!(!ids.contains(&order_orphan.as_str()));
        assert!(order.nodes.iter().all(|node| !node.id.contains("billing")));
        assert!(
            order
                .isolated_types
                .iter()
                .any(|symbol| symbol.id == order_orphan)
        );
        assert_eq!(
            order.total_type_count, 3,
            "isolated_types 仍计入域内类型总数"
        );
        assert_eq!(order.edges.len(), 1, "域外邻居类型不参与边投影");
        assert_eq!(order.edges[0].src, order_controller);
        assert_eq!(order.edges[0].dst, order_service);
        // 容器按文件聚合，支持跨目录 MVC 域。
        let mut containers: Vec<(&str, &str, usize)> = order
            .containers
            .iter()
            .map(|container| {
                (
                    container.path.as_str(),
                    container.label.as_str(),
                    container.type_count,
                )
            })
            .collect();
        containers.sort();
        assert_eq!(
            containers,
            vec![
                ("controllers/order.rs", "order.rs", 1),
                ("services/order.rs", "order.rs", 1),
            ]
        );

        // hide_isolated=false 时域内孤立类型恢复，仍不含域外类型。
        let full = domain_model_view_with_spec(
            &graph,
            Some(&spec),
            &DomainOptions {
                domain_id: Some("order".into()),
                hide_isolated: false,
                ..DomainOptions::default()
            },
        );
        assert_eq!(full.nodes.len(), 3);
        assert!(full.nodes.iter().any(|node| node.id == order_orphan));
        assert!(full.nodes.iter().all(|node| !node.id.contains("billing")));

        // 找不到域时是空集，禁止回退目录前缀猜测。
        let missing = domain_model_view_with_spec(
            &graph,
            Some(&spec),
            &DomainOptions {
                domain_id: Some("missing".into()),
                scope: Some("controllers".into()),
                ..DomainOptions::default()
            },
        );
        assert_eq!(missing.domain_id.as_deref(), Some("missing"));
        assert_eq!(missing.scope, None);
        assert!(missing.nodes.is_empty());
        assert!(missing.edges.is_empty());
        assert!(missing.containers.is_empty());
        assert_eq!(missing.total_type_count, 0);

        // 没有 domain_id 时保持原口径：wrapper 与显式 None 等价，按顶层目录分组。
        let legacy = domain_model_view(&graph, &DomainOptions::default());
        assert!(legacy.domain_id.is_none());
        assert!(legacy.scope.is_none());
        assert_eq!(legacy.nodes.len(), 4);
        let mut legacy_containers: Vec<&str> = legacy
            .containers
            .iter()
            .map(|container| container.path.as_str())
            .collect();
        legacy_containers.sort();
        assert_eq!(legacy_containers, vec!["controllers", "services"]);
        let via_spec = domain_model_view_with_spec(&graph, None, &DomainOptions::default());
        assert_eq!(via_spec, legacy);
    }

    #[test]
    fn files_filter_projects_only_requested_files_with_entry_symbols_and_exact_edges() {
        let mut graph = Graph::new();
        let left = ty(&mut graph, "src/a.rs", "Left", NodeKind::Struct, 10);
        let right = ty(&mut graph, "src/b.rs", "Right", NodeKind::Struct, 12);
        let outside = ty(&mut graph, "src/c.rs", "Outside", NodeKind::Struct, 14);
        edge(&mut graph, &left, &right, Relation::HasField, 11);
        edge(&mut graph, &right, &outside, Relation::HasField, 13);
        for (name, kind, line, signature) in [
            ("helper", NodeKind::Function, 2u32, "fn helper()"),
            ("run", NodeKind::Function, 1, "pub fn run()"),
            ("LIMIT", NodeKind::Const, 3, "pub const LIMIT: usize = 3"),
        ] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("src/a.rs::{name}"),
                label: name.into(),
                kind,
                file: "src/a.rs".into(),
                line,
                end_line: line + 2,
                signature: Some(signature.into()),
                language: Some("rust".into()),
            });
        }
        // 未请求的文件不返回符号组。
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "src/c.rs::ignored".into(),
            label: "ignored".into(),
            kind: NodeKind::Function,
            file: "src/c.rs".into(),
            line: 1,
            end_line: 1,
            signature: Some("pub fn ignored()".into()),
            language: Some("rust".into()),
        });
        let view = domain_model_view(
            &graph,
            &DomainOptions {
                files: vec!["src/a.rs".into(), "src/b.rs".into()],
                hide_isolated: false,
                hide_scaffolding: false,
                include_signature_refs: true,
                ..DomainOptions::default()
            },
        );
        // 显式 files 优先于 scope/domain 模式：只含 a.rs / b.rs 的类型及二者间的边。
        assert_eq!(view.scope, None);
        assert_eq!(view.domain_id, None);
        let mut ids: Vec<&str> = view.nodes.iter().map(|node| node.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec![left.as_str(), right.as_str()]);
        assert!(view.nodes.iter().all(|node| node.id != outside));
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].src, left);
        assert_eq!(view.edges[0].dst, right);

        let groups: Vec<&str> = view
            .file_symbols
            .iter()
            .map(|group| group.file.as_str())
            .collect();
        assert_eq!(groups, vec!["src/a.rs", "src/b.rs"]);
        let symbols = &view.file_symbols[0];
        assert_eq!(symbols.total, 3);
        assert!(!symbols.truncated);
        let labels: Vec<(&str, bool)> = symbols
            .symbols
            .iter()
            .map(|symbol| (symbol.label.as_str(), symbol.is_entry))
            .collect();
        // 公开发布的入口优先，private helper 排后；同为公开入口时函数排在常量前。
        assert_eq!(
            labels,
            vec![("run", true), ("LIMIT", true), ("helper", false)]
        );
        assert!(view.file_symbols[1].symbols.is_empty());
    }

    #[test]
    fn domains_projection_includes_file_symbols_and_internal_type_edges() {
        let mut graph = Graph::new();
        let left = ty(&mut graph, "src/a.rs", "Left", NodeKind::Struct, 10);
        let right = ty(&mut graph, "src/a.rs", "Right", NodeKind::Struct, 20);
        let other = ty(&mut graph, "src/b.rs", "Other", NodeKind::Struct, 5);
        edge(&mut graph, &left, &right, Relation::HasField, 12);
        edge(&mut graph, &right, &other, Relation::HasField, 8);
        // 文件内入口 main：私有但属于入口符号，应排最前并标记 is_entry。
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "src/a.rs::main".into(),
            label: "main".into(),
            kind: NodeKind::Function,
            file: "src/a.rs".into(),
            line: 1,
            end_line: 3,
            signature: Some("fn main()".into()),
            language: Some("rust".into()),
        });
        let files = vec![vec!["src/a.rs".to_string(), "src/b.rs".to_string()]];
        let (groups, symbol_edges) = build_domain_file_symbols(&graph, &files, true, false);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].file, "src/a.rs");
        assert_eq!(groups[1].file, "src/b.rs");
        assert_eq!(groups[0].type_total, 2);
        assert!(!groups[0].types_truncated);
        assert!(groups[0].types.iter().any(|node| node.id == left));
        assert!(groups[0].types.iter().any(|node| node.id == right));
        assert_eq!(groups[0].symbols[0].label, "main");
        assert!(groups[0].symbols[0].is_entry);
        assert_eq!(groups[0].symbol_total, 1);
        // 两个文件都返回类型后，跨文件结构边也在 symbol_edges 里；预算内保持确定性排序。
        assert_eq!(symbol_edges.len(), 2);
        assert!(
            symbol_edges
                .iter()
                .any(|edge| edge.src == left && edge.dst == right)
        );
        assert!(
            symbol_edges
                .iter()
                .any(|edge| edge.src == right && edge.dst == other)
        );
        assert_eq!(
            build_domain_file_symbols(&graph, &files, true, false),
            (groups, symbol_edges)
        );
    }

    #[test]
    fn domains_projection_hides_pure_internal_helpers_but_keeps_cross_file_functions() {
        let mut graph = Graph::new();
        let _left = ty(&mut graph, "src/a.rs", "Left", NodeKind::Struct, 1);
        let _right = ty(&mut graph, "src/b.rs", "Right", NodeKind::Struct, 1);
        let add_fn = |graph: &mut Graph, file: &str, name: &str, signature: &str, line: u32| {
            let id = format!("{file}::{name}");
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.clone(),
                label: name.into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line + 2,
                signature: Some(signature.into()),
                language: Some("rust".into()),
            });
            id
        };
        let api = add_fn(&mut graph, "src/a.rs", "api", "pub fn api()", 5);
        let helper = add_fn(&mut graph, "src/a.rs", "helper", "fn helper()", 10);
        let call_b = add_fn(&mut graph, "src/a.rs", "call_b", "fn call_b()", 15);
        let target = add_fn(&mut graph, "src/b.rs", "target", "fn target()", 5);
        // 同文件纯内部调用不构成跨文件连线：helper 仍折叠。
        edge(&mut graph, &helper, &api, Relation::Calls, 11);
        // 跨同域文件调用：调用方与被调方都保留，且形成函数级 Calls 边。
        edge(&mut graph, &call_b, &target, Relation::Calls, 16);
        let groups = [vec!["src/a.rs".to_string(), "src/b.rs".to_string()]];
        let (files, symbol_edges) = build_domain_file_symbols(&graph, &groups, true, false);
        let a = &files[0];
        let labels: Vec<(&str, bool, bool)> = a
            .symbols
            .iter()
            .map(|symbol| (symbol.label.as_str(), symbol.is_entry, symbol.is_cross_file))
            .collect();
        assert_eq!(labels, vec![("api", true, false), ("call_b", false, true)]);
        assert!(!a.symbols.iter().any(|symbol| symbol.label == "helper"));
        assert_eq!(a.symbol_total, 2);
        assert_eq!(a.hidden_symbol_count, 1);
        assert!(!a.symbols_truncated);
        let b = &files[1];
        assert_eq!(b.symbols.len(), 1);
        assert_eq!(b.symbols[0].label, "target");
        assert!(!b.symbols[0].is_entry);
        assert!(b.symbols[0].is_cross_file);
        assert_eq!(b.hidden_symbol_count, 0);
        let calls: Vec<&DomainEdge> = symbol_edges
            .iter()
            .filter(|edge| edge.kind == DomainEdgeKind::Calls)
            .collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].src, call_b);
        assert_eq!(calls[0].dst, target);
        // 跨域文件不在同一组 L2 画布：即使有调用也不应算作同域跨文件可见函数。
        let split = [vec!["src/a.rs".to_string()], vec!["src/b.rs".to_string()]];
        let (split_files, split_edges) = build_domain_file_symbols(&graph, &split, true, false);
        assert!(
            !split_files[0]
                .symbols
                .iter()
                .any(|symbol| symbol.label == "call_b")
        );
        assert_eq!(split_files[0].hidden_symbol_count, 2);
        assert!(
            split_edges
                .iter()
                .all(|edge| edge.kind != DomainEdgeKind::Calls)
        );
    }
}
