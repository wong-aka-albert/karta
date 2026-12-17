//! 分层架构视图与跨分组 Contributing Links。

use std::collections::{BTreeMap, BTreeSet};

use crate::ordered::{OrderedMap, OrderedSet};

use serde::{Deserialize, Serialize};

use super::topology::Topology;
use super::{FilterOptions, canonical_graph, group_of, label_of_group};
use crate::graph::{Confidence, EdgeScope, Graph, Node, NodeKind, Provenance, Relation};
use crate::hierarchy::PhysicalUnitKind;
use crate::query::PathEdge;
use crate::view::cycles::{
    ContainerGraph, MfasBreakEdge, SccAttribution, WeightedEdge, cost_factor_milli,
};
use crate::view::file_graph::{EdgeId, FileGraph};

/// 架构图节点种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchNodeKind {
    /// 顶层分组/复合容器。
    Group,
    /// 展开容器中的目录。
    Directory,
    /// 展开容器中的文件。
    File,
}

/// 架构图富节点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchNode {
    /// 视图节点 ID（`group:`/`dir:`/`file:`）。
    pub id: String,
    /// 短展示名。
    pub label: String,
    /// 分组、目录或文件的语义路径。
    pub path: String,
    /// 节点种类。
    pub kind: ArchNodeKind,
    /// 物理树中的包/目录/文件语义。
    pub unit_kind: PhysicalUnitKind,
    /// Martin 不稳定性 `I = Ce / (Ca + Ce)`。
    pub instability: f64,
    /// ELK 复合节点父 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// 容器是否展开。
    pub expanded: bool,
    /// 包含的文件数（文件节点为 1）。
    pub file_count: usize,
    /// 分组内唯一目录数，用于展开前精确计算活跃节点预算。
    pub directory_count: usize,
    /// 展开该容器一层时新增的直接子节点数（直接子目录数 + 直属文件数）；文件节点为 0。
    pub direct_child_count: usize,
    /// 把该节点当作目录作用域时使用的**真实**目录前缀；文件节点为空串。
    ///
    /// `path` 是投影后的逻辑路径（顶层分组会省略 `src/` 源码根，以便 `expanded_containers`
    /// 与 URL 保持稳定），而 `ArchOptions::scope` / `DsmOptions::scope` 认的是磁盘上的真实
    /// 目录前缀。两者必须分开回传，否则点「进入此目录」会得到一个空视图。
    pub scope_path: String,
    /// 包含的符号数。
    pub symbol_count: usize,
    /// 包含的真实 LOC 汇总。
    pub loc: u64,
    /// 所在 SCC 的稳定编号。
    pub scc_id: Option<usize>,
    /// 缩点 DAG 的拓扑层。
    pub topo_layer: usize,
    /// 是否属于循环分量。
    pub has_cycle: bool,
    /// 唯一入/出聚合边数。
    pub in_degree: usize,
    /// 唯一出聚合边数。
    pub out_degree: usize,
    /// 测试路径启发式标志。
    pub is_test: bool,
    /// 文件节点的源码路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// 跨边界通道计数；同一对容器的多通道依赖折叠在一条边中。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchChannelCounts {
    pub code: usize,
    pub type_only: usize,
    pub manifest: usize,
    pub http_rpc: usize,
    pub event: usize,
    pub shared_table: usize,
}

impl ArchChannelCounts {
    fn add(&mut self, relation: Relation, scope: EdgeScope) {
        let channel = match (relation, scope) {
            (_, EdgeScope::TypeOnly) => &mut self.type_only,
            (Relation::ManifestDep, _) => &mut self.manifest,
            (Relation::CallsEndpoint | Relation::HandledBy, _) => &mut self.http_rpc,
            (Relation::PublishesEvent | Relation::SubscribesEvent, _) => &mut self.event,
            (Relation::ReadsTable | Relation::WritesTable | Relation::ForeignKey, _) => {
                &mut self.shared_table
            }
            _ => &mut self.code,
        };
        *channel += 1;
    }
}

/// 聚合架构边。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchEdge {
    /// 显示起点。
    pub src: String,
    /// 显示终点。
    pub dst: String,
    /// 不同有向文件对数。
    pub unique_file_pairs: usize,
    /// 原始引用边数。
    pub raw_ref_count: usize,
    /// 参与来源文件占来源容器文件数的比例。
    pub src_file_ratio: f64,
    /// 参与目标文件占目标容器文件数的比例。
    pub dst_file_ratio: f64,
    /// 代码/类型/清单/HTTP/事件/表通道计数。
    pub channel_counts: ArchChannelCounts,
    /// 最高来源精度。
    pub max_provenance: Provenance,
    /// 启发式推断（`Confidence::Inferred`）的原始引用边数，供定性提示使用。
    #[serde(default)]
    pub inferred_ref_count: usize,
    /// 测试 / 构建开发作用域（`Test` / `BuildDev`）的原始引用边数，供定性提示使用。
    #[serde(default)]
    pub test_ref_count: usize,
    /// MFAS 推荐优先拆除的低成本环边。
    pub mfas_break_recommended: bool,
    /// 无损下钻使用的原始边 ID。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_ids: Vec<EdgeId>,
    /// 按关系分类的计数。
    pub relation_counts: BTreeMap<String, usize>,
    /// 最多 10 条可定位的原始证据。
    pub sample_callsites: Vec<PathEdge>,
    /// 是否属于 SCC 内的环边。
    pub is_feedback_cycle: bool,
    /// 缩点 DAG 上是否可由更长路径替代。
    pub is_transitive_redundant: bool,
}

/// 架构图的包含树模式。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HierarchyTreeMode {
    /// 包 → 目录 → 文件的物理树。
    #[default]
    Physical,
    /// 聚类/业务域树；无配置时使用确定性聚类分区。
    LogicalDomain,
}

/// 架构投影选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchOptions {
    /// 共用过滤器。
    pub filters: FilterOptions,
    /// 按需展开的容器路径（分组或目录）。
    pub expanded_containers: Vec<String>,
    /// 是否直接移除传递冗余边。
    pub reduce: bool,
    /// 是否把跨容器关系展开到具体文件；默认收敛到容器边界。
    pub expand_cross_edges: bool,
    /// 可选作用域目录前缀（如 `"src"` 或 `"src/api"`）；给出时只投影该目录内部并以其下一级子目录为顶层节点。
    pub scope: Option<String>,
    /// 物理或逻辑包含树。
    pub tree_mode: HierarchyTreeMode,
    /// 是否内联最多 10 条样本；大仓关闭后仍保留 `evidence_ids` 按需下钻。
    pub inline_samples: bool,
}

impl Default for ArchOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions::default(),
            expanded_containers: Vec::new(),
            reduce: false,
            expand_cross_edges: false,
            scope: None,
            tree_mode: HierarchyTreeMode::Physical,
            inline_samples: true,
        }
    }
}

/// Lakos 全图耦合指标。
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ArchMetrics {
    pub ccd: usize,
    pub acd: f64,
    pub nccd: f64,
}

/// 分层架构视图。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchitectureView {
    /// 主图节点；不含孤立外围目录。
    pub nodes: Vec<ArchNode>,
    /// 聚合边。
    pub edges: Vec<ArchEdge>,
    /// 既无跨组边也无内部依赖边的目录，独立停靠展示。
    pub isolated_groups: Vec<ArchNode>,
    /// 实际展开的容器（忽略图中不存在的路径）。
    pub expanded_containers: Vec<String>,
    /// 回显归一化后的作用域前缀（无作用域时省略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// 全图 Lakos 耦合指标。
    pub metrics: ArchMetrics,
    /// 容器 SCC 的双层归因。
    pub scc_attributions: Vec<SccAttribution>,
    /// 极小反馈弧集拆环建议。
    pub mfas_edges: Vec<MfasBreakEdge>,
}

/// 文件级依赖及原始证据；包导入展开后仍保留最初那条 import。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DependencyLink {
    pub(crate) src_file: String,
    pub(crate) dst_file: String,
    /// 原始图边下标，供 CSR 与按需证据查询无损回溯。
    pub(crate) edge_id: u32,
    pub(crate) evidence: PathEdge,
}

/// 文件在视图中的落位：顶层容器与目录链。
struct Placement {
    /// 顶层容器路径；`None` 表示作用域直属文件。
    container: Option<String>,
    /// 从容器根到直属父目录的目录链（`dir:` 节点的完整路径）。
    chain: Vec<String>,
}

/// 单个目录容器的汇总统计与直接子项。
#[derive(Default)]
struct DirEntry {
    /// 父级：容器路径或上级目录路径（逻辑路径）。
    parent: String,
    /// 该目录的真实磁盘前缀（逻辑路径可能省略了 `src/` 源码根）。
    real_path: String,
    /// 目录链上的层数（容器直属目录为 1）。
    depth: usize,
    /// 直接子目录路径。
    child_dirs: OrderedSet<String>,
    /// 直属文件路径。
    files: OrderedSet<String>,
    file_count: usize,
    symbol_count: usize,
    loc: u64,
    is_test: bool,
}

/// 一个顶层容器的目录模型。
#[derive(Default)]
struct TreeModel {
    dirs: OrderedMap<String, DirEntry>,
    /// 容器直属子目录。
    root_dirs: OrderedSet<String>,
    /// 容器直属文件路径。
    root_files: OrderedSet<String>,
}

#[derive(Default)]
struct EdgeAccumulator {
    seen: BTreeSet<EdgeId>,
    file_pairs: BTreeSet<(String, String)>,
    pair_costs: BTreeMap<(String, String), u64>,
    src_files: BTreeSet<String>,
    dst_files: BTreeSet<String>,
    relation_counts: OrderedMap<String, usize>,
    channel_counts: ArchChannelCounts,
    max_provenance: Option<Provenance>,
    inferred_ref_count: usize,
    test_ref_count: usize,
    samples: Vec<PathEdge>,
}

impl EdgeAccumulator {
    fn add(&mut self, link: &DependencyLink, graph: &Graph) {
        if !self.seen.insert(link.edge_id) {
            return;
        }
        let pair = (link.src_file.clone(), link.dst_file.clone());
        self.file_pairs.insert(pair.clone());
        let scope = graph
            .edges()
            .get(link.edge_id as usize)
            .map_or(EdgeScope::Production, |edge| edge.scope);
        let cost = cost_factor_milli(scope, link.evidence.relation);
        self.pair_costs
            .entry(pair)
            .and_modify(|current| *current = (*current).max(cost))
            .or_insert(cost);
        self.src_files.insert(link.src_file.clone());
        self.dst_files.insert(link.dst_file.clone());
        *self
            .relation_counts
            .entry(link.evidence.relation.as_str().to_string())
            .or_default() += 1;
        let edge = graph.edges().get(link.edge_id as usize);
        self.channel_counts.add(
            link.evidence.relation,
            edge.map_or(EdgeScope::Production, |edge| edge.scope),
        );
        if let Some(edge) = edge {
            self.max_provenance = Some(match self.max_provenance {
                Some(current) if current.cap_score() >= edge.provenance.cap_score() => current,
                _ => edge.provenance,
            });
            if edge.confidence == Confidence::Inferred {
                self.inferred_ref_count += 1;
            }
            if matches!(edge.scope, EdgeScope::Test | EdgeScope::BuildDev) {
                self.test_ref_count += 1;
            }
        }
        self.samples.push(link.evidence.clone());
    }
}

/// 归一化目录作用域：修剪空白、`\\` 转 `/`、去掉首尾 `/`；空串或 `"."` 视为无作用域。
pub(crate) fn normalize_scope(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim().replace('\\', "/");
    let trimmed = raw.trim_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 文件是否落在指定目录作用域内；`scope == None` 时全部命中。
pub(crate) fn file_in_scope(file: &str, scope: Option<&str>) -> bool {
    match scope {
        None => true,
        Some(prefix) => {
            file == prefix
                || file
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        }
    }
}

/// 文件所属的顶层容器；`None` 表示作用域直属文件（直接产出顶层文件节点）。
fn container_for_file(
    file: &str,
    scope: Option<&str>,
    logical_container: Option<&str>,
) -> Option<String> {
    let Some(scope) = scope else {
        return Some(
            logical_container
                .map(str::to_string)
                .unwrap_or_else(|| group_of(file)),
        );
    };
    let relative = relative_in_group(scope, file);
    relative
        .split_once('/')
        .map(|(segment, _)| format!("{scope}/{segment}"))
}

/// 逻辑树与图 2 共用 `domain_engine` 输出，不再维护第二套聚类归属。
fn logical_domains(
    graph: &Graph,
    spec: Option<&super::ArchSpec>,
    options: &ArchOptions,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    if options.tree_mode != HierarchyTreeMode::LogicalDomain {
        return (BTreeMap::new(), BTreeMap::new());
    }
    let output = super::domain_engine::compute_domains_with_spec(
        graph,
        spec,
        &super::DomainEngineOptions {
            include_tests: !options.filters.hide_tests,
            ..super::DomainEngineOptions::default()
        },
    );
    let mut files = BTreeMap::new();
    let mut labels = BTreeMap::new();
    for domain in &output.view.domains {
        let container = format!("domain:{}", domain.id);
        labels.insert(container.clone(), domain.label.clone());
        for file in &domain.files {
            files.insert(file.file.clone(), container.clone());
        }
    }
    for dock in &output.view.dock {
        let container = format!("dock:{}", dock.id.as_str());
        labels.insert(container.clone(), dock.label.clone());
        for file in &dock.files {
            files.insert(file.file.clone(), container.clone());
        }
    }
    (files, labels)
}

/// 投影分层架构图：统一逐级一层展开，支持目录作用域与 `dir:` 端点证据。
pub fn architecture_view(graph: &Graph, options: &ArchOptions) -> ArchitectureView {
    architecture_view_with_spec(graph, None, options)
}

/// 宿主提供 v2 配置时，逻辑树与图 2 共用同一份领域事实。
pub fn architecture_view_with_spec(
    graph: &Graph,
    spec: Option<&super::ArchSpec>,
    options: &ArchOptions,
) -> ArchitectureView {
    let canonical = canonical_graph(graph);
    let graph = &canonical;
    let scope = normalize_scope(options.scope.as_deref());
    let scope_ref = scope.as_deref();
    let (logical_files, logical_labels) = logical_domains(graph, spec, options);
    let scan = dependency_scan(graph, &options.filters);
    let all_links = scan.links;
    let internal_files = scan.internal_files;
    let links: Vec<DependencyLink> = all_links
        .iter()
        .filter(|link| {
            file_in_scope(&link.src_file, scope_ref) && file_in_scope(&link.dst_file, scope_ref)
        })
        .cloned()
        .collect();
    let symbol_counts = symbol_counts(graph, &options.filters);

    let mut files_by_container: OrderedMap<String, Vec<Node>> = OrderedMap::new();
    let mut direct_files: Vec<Node> = Vec::new();
    for node in graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File && options.filters.allows_node(node))
    {
        if !file_in_scope(&node.file, scope_ref) {
            continue;
        }
        match container_for_file(
            &node.file,
            scope_ref,
            logical_files.get(&node.file).map(String::as_str),
        ) {
            Some(container) => files_by_container
                .entry(container)
                .or_default()
                .push(node.clone()),
            None => direct_files.push(node.clone()),
        }
    }
    for files in files_by_container.values_mut() {
        files.sort_by(|left, right| left.id.cmp(&right.id));
    }
    direct_files.sort_by(|left, right| left.id.cmp(&right.id));

    let mut trees: OrderedMap<String, TreeModel> = OrderedMap::new();
    let mut placements: OrderedMap<String, Placement> = OrderedMap::new();
    for (container, files) in &files_by_container {
        let (model, chains) = build_tree(container, files, &symbol_counts, scope.is_some());
        for (file, chain) in chains {
            placements.insert(
                file,
                Placement {
                    container: Some(container.clone()),
                    chain,
                },
            );
        }
        trees.insert(container.clone(), model);
    }
    for file in &direct_files {
        placements.insert(
            file.file.clone(),
            Placement {
                container: None,
                chain: Vec::new(),
            },
        );
    }

    let mut root_adjacency: OrderedMap<String, OrderedSet<String>> = files_by_container
        .keys()
        .map(|container| (format!("group:{container}"), OrderedSet::new()))
        .chain(
            direct_files
                .iter()
                .map(|file| (file.id.clone(), OrderedSet::new())),
        )
        .collect();
    // 只和自己内部有依赖的容器也算联网：单 crate 仓库（全部代码都在 `src/` 下）
    // 若按「零外部连边」判定就会整仓进 isolated_groups，首屏只剩一块空白。
    let mut internal: OrderedSet<String> = OrderedSet::new();
    for link in &links {
        let (Some(src), Some(dst)) = (
            placements.get(&link.src_file),
            placements.get(&link.dst_file),
        ) else {
            continue;
        };
        let src_root = root_endpoint(&link.src_file, src);
        let dst_root = root_endpoint(&link.dst_file, dst);
        if src_root == dst_root {
            internal.insert(src_root);
        } else {
            root_adjacency.entry(src_root).or_default().insert(dst_root);
        }
    }
    // 「孤立」按完整依赖图判定，而不是只看作用域内剩下的边：作用域投影会滤掉跨作用域的
    // 边，但子目录里的代码只要在整图里参与过依赖（哪怕指向作用域外），就不是死目录。
    for link in &all_links {
        for file in [&link.src_file, &link.dst_file] {
            if let Some(placement) = placements.get(file) {
                internal.insert(root_endpoint(file, placement));
            }
        }
    }
    // 同文件内部的符号依赖（如只含一个源文件的子目录里 `a()` 调 `b()`）不产生文件对，
    // 但同样算「和自己内部有依赖」；漏掉它，单文件子目录会整块被收进 isolated_groups。
    for file in &internal_files {
        if let Some(placement) = placements.get(file) {
            internal.insert(root_endpoint(file, placement));
        }
    }
    let root_topology = Topology::build(&root_adjacency);
    let mut connected: OrderedSet<String> = root_adjacency
        .iter()
        .filter(|(_, targets)| !targets.is_empty())
        .map(|(root, _)| root.clone())
        .collect();
    for targets in root_adjacency.values() {
        connected.extend(targets.iter().cloned());
    }
    connected.extend(internal);

    let expanded_set: OrderedSet<String> = options
        .expanded_containers
        .iter()
        .filter_map(|raw| normalize_scope(Some(raw)))
        .collect();

    let mut nodes: Vec<ArchNode> = Vec::new();
    let mut isolated_groups: Vec<ArchNode> = Vec::new();
    let mut actually_expanded: Vec<String> = Vec::new();
    for (container, files) in &files_by_container {
        let Some(model) = trees.get(container) else {
            continue;
        };
        let root = format!("group:{container}");
        let mut node = container_node(
            container,
            files,
            &symbol_counts,
            model,
            logical_labels.get(container).map(String::as_str),
        );
        if !connected.contains(&root) {
            node.expanded = false;
            isolated_groups.push(node);
            continue;
        }
        node.expanded = expanded_set.contains(container);
        let is_expanded = node.expanded;
        nodes.push(node);
        if is_expanded {
            actually_expanded.push(container.clone());
            emit_children(
                &mut nodes,
                &mut actually_expanded,
                container,
                &root,
                model,
                files,
                &expanded_set,
                &symbol_counts,
            );
        }
    }
    actually_expanded.sort();
    actually_expanded.dedup();
    for file in &direct_files {
        nodes.push(file_node(file, None, &symbol_counts));
    }

    let mut topology_adjacency: OrderedMap<String, OrderedSet<String>> = nodes
        .iter()
        .chain(isolated_groups.iter())
        .map(|node| (node.id.clone(), OrderedSet::new()))
        .collect();
    let mut projected: OrderedMap<(String, String), EdgeAccumulator> = OrderedMap::new();
    for link in &links {
        let (Some(src), Some(dst)) = (
            placements.get(&link.src_file),
            placements.get(&link.dst_file),
        ) else {
            continue;
        };
        let src_root = root_endpoint(&link.src_file, src);
        let dst_root = root_endpoint(&link.dst_file, dst);
        let file_level = src_root == dst_root
            || options.expand_cross_edges
            || (container_expanded(src, &expanded_set) && container_expanded(dst, &expanded_set));
        let (src_endpoint, dst_endpoint) = if file_level {
            (
                visible_endpoint(&link.src_file, src, &expanded_set),
                visible_endpoint(&link.dst_file, dst, &expanded_set),
            )
        } else {
            (src_root, dst_root)
        };
        if src_endpoint == dst_endpoint {
            continue;
        }
        // 纯 `mod x;` 声明不参与拓扑，否则 Rust 模块树会自己成环。
        if !is_pure_module_declaration(link) {
            topology_adjacency
                .entry(src_endpoint.clone())
                .or_default()
                .insert(dst_endpoint.clone());
        }
        projected
            .entry((src_endpoint, dst_endpoint))
            .or_default()
            .add(link, graph);
    }

    let topology = Topology::build(&topology_adjacency);
    let file_counts: BTreeMap<String, usize> = nodes
        .iter()
        .chain(isolated_groups.iter())
        .map(|node| (node.id.clone(), node.file_count))
        .collect();
    let mut edges = Vec::new();
    let mut weighted_edges = Vec::new();
    for ((src, dst), mut accumulator) in projected {
        let cycle = topology.is_feedback_cycle(&src, &dst);
        let redundant = topology.is_transitive_redundant(&src, &dst);
        if options.reduce && redundant {
            continue;
        }
        accumulator.samples.sort_by(compare_evidence);
        accumulator.samples.dedup();
        accumulator.samples.truncate(10);
        let raw_ref_count = accumulator.seen.len();
        let unique_file_pairs = accumulator.file_pairs.len();
        let src_file_ratio = ratio(
            accumulator.src_files.len(),
            file_counts.get(&src).copied().unwrap_or(0),
        );
        let dst_file_ratio = ratio(
            accumulator.dst_files.len(),
            file_counts.get(&dst).copied().unwrap_or(0),
        );
        let weight = accumulator
            .pair_costs
            .values()
            .fold(0u64, |total, cost| total.saturating_add(*cost));
        weighted_edges.push(WeightedEdge::new(
            src.clone(),
            dst.clone(),
            u32::try_from(unique_file_pairs).unwrap_or(u32::MAX),
            weight,
        ));
        edges.push(ArchEdge {
            src,
            dst,
            unique_file_pairs,
            raw_ref_count,
            src_file_ratio,
            dst_file_ratio,
            channel_counts: accumulator.channel_counts,
            max_provenance: accumulator.max_provenance.unwrap_or_default(),
            inferred_ref_count: accumulator.inferred_ref_count,
            test_ref_count: accumulator.test_ref_count,
            mfas_break_recommended: false,
            evidence_ids: accumulator.seen.into_iter().collect(),
            relation_counts: accumulator.relation_counts.into_iter().collect(),
            sample_callsites: if options.inline_samples {
                accumulator.samples
            } else {
                Vec::new()
            },
            is_feedback_cycle: cycle,
            is_transitive_redundant: redundant,
        });
    }

    let container_graph = ContainerGraph::new(file_counts.keys().cloned(), weighted_edges);
    let mfas_edges = container_graph.minimum_feedback_arc_set();
    for edge in &mut edges {
        edge.mfas_break_recommended = mfas_edges
            .binary_search_by(|candidate| {
                (candidate.src.as_str(), candidate.dst.as_str())
                    .cmp(&(edge.src.as_str(), edge.dst.as_str()))
            })
            .is_ok();
    }
    let component_of = container_graph.component_of();
    for node in nodes.iter_mut().chain(isolated_groups.iter_mut()) {
        if let Some(component) = component_of.get(&node.id) {
            node.scc_id = Some(*component);
        }
    }
    let file_graph = FileGraph::build(graph, &options.filters);
    let container_of: BTreeMap<String, String> = file_graph
        .files()
        .iter()
        .filter_map(|file| {
            placements.get(file).map(|placement| {
                let endpoint = if options.expand_cross_edges {
                    format!("file:{file}")
                } else {
                    visible_endpoint(file, placement, &expanded_set)
                };
                (file.clone(), endpoint)
            })
        })
        .collect();
    let scc_attributions = container_graph.attributions(&file_graph, &container_of);
    let coupling = container_graph.coupling_metrics();
    let metrics = ArchMetrics {
        ccd: usize::try_from(coupling.ccd).unwrap_or(usize::MAX),
        acd: coupling.acd,
        nccd: coupling.nccd,
    };

    for node in nodes.iter_mut().chain(isolated_groups.iter_mut()) {
        let has_topology_edge = topology_adjacency
            .get(&node.id)
            .is_some_and(|targets| !targets.is_empty())
            || topology_adjacency
                .values()
                .any(|targets| targets.contains(&node.id));
        let source = if node.kind == ArchNodeKind::Group && node.expanded && !has_topology_edge {
            &root_topology
        } else {
            &topology
        };
        if node.scc_id.is_none() {
            node.scc_id = source.component(&node.id);
        }
        node.topo_layer = source.layer(&node.id);
        node.has_cycle = source.has_cycle(&node.id);
    }

    let mut indegree: OrderedMap<&str, usize> = OrderedMap::new();
    let mut outdegree: OrderedMap<&str, usize> = OrderedMap::new();
    for edge in &edges {
        *outdegree.entry(edge.src.as_str()).or_default() += 1;
        *indegree.entry(edge.dst.as_str()).or_default() += 1;
    }
    for node in nodes.iter_mut().chain(isolated_groups.iter_mut()) {
        node.in_degree = indegree.get(node.id.as_str()).copied().unwrap_or(0);
        node.out_degree = outdegree.get(node.id.as_str()).copied().unwrap_or(0);
        let total = node.in_degree + node.out_degree;
        node.instability = if total == 0 {
            0.0
        } else {
            node.out_degree as f64 / total as f64
        };
    }

    nodes.sort_by(|left, right| {
        left.topo_layer
            .cmp(&right.topo_layer)
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.id.cmp(&right.id))
    });
    isolated_groups.sort_by(|left, right| left.path.cmp(&right.path));

    ArchitectureView {
        nodes,
        edges,
        isolated_groups,
        expanded_containers: actually_expanded,
        scope,
        metrics,
        scc_attributions,
        mfas_edges,
    }
}

fn ratio(part: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 / total as f64
    }
}

/// 构建一个容器的目录模型与文件目录链。
fn build_tree(
    container: &str,
    files: &[Node],
    symbol_counts: &OrderedMap<String, usize>,
    scoped: bool,
) -> (TreeModel, OrderedMap<String, Vec<String>>) {
    let mut model = TreeModel::default();
    let mut chains: OrderedMap<String, Vec<String>> = OrderedMap::new();
    for file in files {
        let real_relative = relative_in_group(container, &file.file);
        let logical_relative = if scoped {
            real_relative
        } else {
            projected_relative(container, &file.file)
        };
        let base = if container == "(root)" { "" } else { container };
        let chain = directory_chain(base, logical_relative);
        let real_chain = directory_chain(base, real_relative);
        accumulate_dirs(
            &mut model,
            container,
            file,
            &chain,
            &real_chain,
            symbol_counts,
        );
        chains.insert(file.file.clone(), chain);
    }
    (model, chains)
}

/// 目录段列表 → 逐级累计的路径（`src/a/b.rs` → `["…/src", "…/src/a"]`）。
fn directory_chain(base: &str, relative: &str) -> Vec<String> {
    let parts: Vec<&str> = relative
        .rsplit_once('/')
        .map(|(directory, _)| {
            directory
                .split('/')
                .filter(|part| !part.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut current = base.to_string();
    let mut chain: Vec<String> = Vec::with_capacity(parts.len());
    for part in parts {
        current = if current.is_empty() {
            part.to_string()
        } else {
            format!("{current}/{part}")
        };
        chain.push(current.clone());
    }
    chain
}

/// 累计目录统计与直接子项关系。
///
/// `chain` 是逻辑路径（用于 `dir:` ID 与 `expanded_containers`），`real_chain` 是磁盘上的
/// 真实路径（用于 `scope`）。二者只差前导的 `src/` 源码根，因此从最深端一一对应。
fn accumulate_dirs(
    model: &mut TreeModel,
    container: &str,
    file: &Node,
    chain: &[String],
    real_chain: &[String],
    symbol_counts: &OrderedMap<String, usize>,
) {
    let symbols = symbol_counts.get(&file.file).copied().unwrap_or(0);
    let loc = u64::from(file.end_line);
    let mut parent = container.to_string();
    let offset = real_chain.len().saturating_sub(chain.len());
    for (index, path) in chain.iter().enumerate() {
        let real_path = real_chain.get(offset + index).unwrap_or(path).clone();
        let entry = model.dirs.entry(path.clone()).or_insert_with(|| DirEntry {
            parent: parent.clone(),
            real_path,
            depth: index + 1,
            ..DirEntry::default()
        });
        entry.file_count += 1;
        entry.symbol_count += symbols;
        entry.loc += loc;
        entry.is_test |= file.is_test_heuristic();
        if index + 1 == chain.len() {
            entry.files.insert(file.file.clone());
        }
        parent = path.clone();
    }
    match chain.split_first() {
        Some((first, _)) => {
            model.root_dirs.insert(first.clone());
            for pair in chain.windows(2) {
                if let Some(entry) = model.dirs.get_mut(&pair[0]) {
                    entry.child_dirs.insert(pair[1].clone());
                }
            }
        }
        None => {
            model.root_files.insert(file.file.clone());
        }
    }
}

/// 产出容器一层子项：直属文件与一级子目录，只有已展开的子目录才继续下钻。
#[allow(clippy::too_many_arguments)]
fn emit_children(
    nodes: &mut Vec<ArchNode>,
    actually_expanded: &mut Vec<String>,
    container: &str,
    parent_id: &str,
    model: &TreeModel,
    files: &[Node],
    expanded_set: &OrderedSet<String>,
    symbol_counts: &OrderedMap<String, usize>,
) {
    let by_path: OrderedMap<&str, &Node> = files
        .iter()
        .map(|file| (file.file.as_str(), file))
        .collect();
    for path in &model.root_files {
        if let Some(file) = by_path.get(path.as_str()) {
            nodes.push(file_node(file, Some(parent_id.to_string()), symbol_counts));
        }
    }
    let mut ordered: Vec<(&String, &DirEntry)> = model.dirs.iter().collect();
    ordered.sort_by(|(left, left_dir), (right, right_dir)| {
        left_dir
            .depth
            .cmp(&right_dir.depth)
            .then_with(|| left.cmp(right))
    });
    let mut visible: OrderedSet<String> = OrderedSet::new();
    for (path, entry) in ordered {
        let parent_ready = if entry.parent == container {
            true
        } else {
            visible.contains(&entry.parent) && expanded_set.contains(&entry.parent)
        };
        if !parent_ready {
            continue;
        }
        let expanded = expanded_set.contains(path);
        let parent = if entry.parent == container {
            parent_id.to_string()
        } else {
            format!("dir:{}", entry.parent)
        };
        nodes.push(directory_node(path, entry, parent, expanded, model));
        visible.insert(path.clone());
        if expanded {
            actually_expanded.push(path.clone());
            for file_path in &entry.files {
                if let Some(file) = by_path.get(file_path.as_str()) {
                    nodes.push(file_node(file, Some(format!("dir:{path}")), symbol_counts));
                }
            }
        }
    }
}

/// 容器（分组）节点。
fn container_node(
    container: &str,
    files: &[Node],
    symbol_counts: &OrderedMap<String, usize>,
    model: &TreeModel,
    logical_label: Option<&str>,
) -> ArchNode {
    ArchNode {
        id: format!("group:{container}"),
        label: logical_label
            .map(str::to_string)
            .unwrap_or_else(|| label_of_group(container)),
        path: container.to_string(),
        kind: ArchNodeKind::Group,
        unit_kind: PhysicalUnitKind::Package,
        instability: 0.0,
        parent: None,
        expanded: false,
        file_count: files.len(),
        directory_count: model.dirs.len(),
        direct_child_count: model.root_dirs.len() + model.root_files.len(),
        scope_path: if container == "(root)" || logical_label.is_some() {
            String::new()
        } else {
            container.to_string()
        },
        symbol_count: files
            .iter()
            .map(|file| symbol_counts.get(&file.file).copied().unwrap_or(0))
            .sum(),
        loc: files.iter().map(|file| u64::from(file.end_line)).sum(),
        scc_id: None,
        topo_layer: 0,
        has_cycle: false,
        in_degree: 0,
        out_degree: 0,
        is_test: !files.is_empty() && files.iter().all(|file| file.is_test_heuristic()),
        file: None,
    }
}

/// 目录节点。
fn directory_node(
    path: &str,
    entry: &DirEntry,
    parent: String,
    expanded: bool,
    model: &TreeModel,
) -> ArchNode {
    ArchNode {
        id: format!("dir:{path}"),
        label: path
            .rsplit('/')
            .next()
            .filter(|label| !label.is_empty())
            .unwrap_or(path)
            .to_string(),
        path: path.to_string(),
        kind: ArchNodeKind::Directory,
        unit_kind: PhysicalUnitKind::Directory,
        instability: 0.0,
        parent: Some(parent),
        expanded,
        file_count: entry.file_count,
        directory_count: descendant_dir_count(model, path),
        direct_child_count: entry.child_dirs.len() + entry.files.len(),
        scope_path: entry.real_path.clone(),
        symbol_count: entry.symbol_count,
        loc: entry.loc,
        scc_id: None,
        topo_layer: 0,
        has_cycle: false,
        in_degree: 0,
        out_degree: 0,
        is_test: entry.is_test,
        file: None,
    }
}

/// 文件节点。
fn file_node(
    file: &Node,
    parent: Option<String>,
    symbol_counts: &OrderedMap<String, usize>,
) -> ArchNode {
    ArchNode {
        id: file.id.clone(),
        label: file.label.clone(),
        path: file.file.clone(),
        kind: ArchNodeKind::File,
        unit_kind: PhysicalUnitKind::File,
        instability: 0.0,
        parent,
        expanded: false,
        file_count: 1,
        directory_count: 0,
        direct_child_count: 0,
        scope_path: String::new(),
        symbol_count: symbol_counts.get(&file.file).copied().unwrap_or(0),
        loc: u64::from(file.end_line),
        scc_id: None,
        topo_layer: 0,
        has_cycle: false,
        in_degree: 0,
        out_degree: 0,
        is_test: file.is_test_heuristic(),
        file: Some(file.file.clone()),
    }
}

/// 目录下的后代目录总数（不含自己）。
fn descendant_dir_count(model: &TreeModel, path: &str) -> usize {
    let prefix = format!("{path}/");
    model
        .dirs
        .keys()
        .filter(|candidate| candidate.starts_with(&prefix))
        .count()
}

/// 文件的顶层根端点：分组停 `group:`，作用域直属文件保留 `file:`。
fn root_endpoint(file: &str, placement: &Placement) -> String {
    match &placement.container {
        Some(container) => format!("group:{container}"),
        None => format!("file:{file}"),
    }
}

/// 容器是否已展开（作用域直属文件没有展开概念）。
fn container_expanded(placement: &Placement, expanded: &OrderedSet<String>) -> bool {
    placement
        .container
        .as_ref()
        .is_some_and(|container| expanded.contains(container))
}

/// 文件到当前可见显示端点的映射：沿目录链找第一个未展开的祖先。
fn visible_endpoint(file: &str, placement: &Placement, expanded: &OrderedSet<String>) -> String {
    let Some(container) = &placement.container else {
        return format!("file:{file}");
    };
    if !expanded.contains(container) {
        return format!("group:{container}");
    }
    for directory in &placement.chain {
        if !expanded.contains(directory) {
            return format!("dir:{directory}");
        }
    }
    format!("file:{file}")
}

/// 证据查询端点。
#[derive(Clone, Copy)]
enum EndpointTarget<'a> {
    Group(&'a str),
    Dir(&'a str),
    File(&'a str),
}

fn parse_endpoint(endpoint: &str) -> EndpointTarget<'_> {
    if let Some(package) = endpoint.strip_prefix("pkg:") {
        EndpointTarget::Group(package)
    } else if let Some(group) = endpoint.strip_prefix("group:") {
        EndpointTarget::Group(group)
    } else if let Some(dir) = endpoint.strip_prefix("dir:") {
        EndpointTarget::Dir(dir)
    } else if let Some(file) = endpoint.strip_prefix("file:") {
        EndpointTarget::File(file)
    } else {
        EndpointTarget::Group(endpoint)
    }
}

fn matches_endpoint(file_path: &str, target: EndpointTarget<'_>) -> bool {
    match target {
        EndpointTarget::Group(group) => {
            group_of(file_path) == group || file_in_scope(file_path, Some(group))
        }
        EndpointTarget::Dir(directory) => {
            if file_in_scope(file_path, Some(directory)) {
                return true;
            }
            let group = group_of(file_path);
            let projected = format!("{group}/{}", projected_relative(&group, file_path));
            file_in_scope(&projected, Some(directory))
        }
        EndpointTarget::File(file) => file_path == file,
    }
}

/// 按需证据查询选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContributingOptions {
    pub filters: FilterOptions,
    pub scope: Option<String>,
    pub tree_mode: HierarchyTreeMode,
    /// 非空时只展开这些原始边；仍要求端点匹配。
    pub edge_ids: Vec<EdgeId>,
    /// 全局调用点预算，1..=500。
    pub limit: usize,
}

impl Default for ContributingOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions::default(),
            scope: None,
            tree_mode: HierarchyTreeMode::Physical,
            edge_ids: Vec::new(),
            limit: 100,
        }
    }
}

/// 一条可回到原图与源码行的调用点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributingCallSite {
    pub edge_id: EdgeId,
    pub src: String,
    pub dst: String,
    pub relation: Relation,
    pub confidence: Confidence,
    pub file: Option<String>,
    pub line: u32,
    pub scope: EdgeScope,
    pub provenance: Provenance,
}

/// 一对跨界文件及其全部已选调用点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributingFilePair {
    pub src_file: String,
    pub dst_file: String,
    pub callsites: Vec<ContributingCallSite>,
}

/// 包对 → 文件对 → 调用点的中间层。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributingPackage {
    pub id: String,
    pub src_package: String,
    pub dst_package: String,
    pub file_pairs: Vec<ContributingFilePair>,
}

/// Package → FilePair → CallSite 无损证据树。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributingView {
    pub src: String,
    pub dst: String,
    pub total: usize,
    pub truncated: bool,
    pub packages: Vec<ContributingPackage>,
}

/// 按端点、过滤器与原始边 ID 展开 Package → FilePair → CallSite 证据树。
pub fn contributing_view(
    graph: &Graph,
    src: &str,
    dst: &str,
    options: &ContributingOptions,
) -> ContributingView {
    contributing_view_with_spec(graph, None, src, dst, options)
}

/// 带 v2 领域配置的无损证据下钻。
pub fn contributing_view_with_spec(
    graph: &Graph,
    spec: Option<&super::ArchSpec>,
    src: &str,
    dst: &str,
    options: &ContributingOptions,
) -> ContributingView {
    let canonical = canonical_graph(graph);
    let graph = &canonical;
    let scope = normalize_scope(options.scope.as_deref());
    let scope_ref = scope.as_deref();
    let src_target = parse_endpoint(src);
    let dst_target = parse_endpoint(dst);
    let selected: BTreeSet<EdgeId> = options.edge_ids.iter().copied().collect();
    let arch_options = ArchOptions {
        filters: options.filters.clone(),
        tree_mode: options.tree_mode,
        inline_samples: false,
        ..ArchOptions::default()
    };
    let (logical, logical_labels) = logical_domains(graph, spec, &arch_options);
    // 逻辑域模式下展示配置的域显示名（如 `Order`），物理模式保持原分组/目录名。
    let package_of = |file: &str| {
        logical
            .get(file)
            .map(|container| {
                logical_labels
                    .get(container)
                    .cloned()
                    .unwrap_or_else(|| container.clone())
            })
            .unwrap_or_else(|| group_of(file))
    };
    let mut records: Vec<(String, String, String, ContributingCallSite)> = Vec::new();
    let mut seen = BTreeSet::new();
    for link in dependency_links(graph, &options.filters) {
        if !selected.is_empty() && !selected.contains(&link.edge_id) {
            continue;
        }
        if !file_in_scope(&link.src_file, scope_ref)
            || !file_in_scope(&link.dst_file, scope_ref)
            || !matches_tree_endpoint(&link.src_file, src_target, &logical)
            || !matches_tree_endpoint(&link.dst_file, dst_target, &logical)
        {
            continue;
        }
        if !seen.insert((link.edge_id, link.src_file.clone(), link.dst_file.clone())) {
            continue;
        }
        let Some(edge) = graph.edges().get(link.edge_id as usize) else {
            continue;
        };
        let src_package = package_of(&link.src_file);
        let dst_package = package_of(&link.dst_file);
        let package = format!("{src_package} → {dst_package}");
        let file_pair = format!("{} → {}", link.src_file, link.dst_file);
        records.push((
            package,
            file_pair,
            format!("{}:{}", link.src_file, link.dst_file),
            ContributingCallSite {
                edge_id: link.edge_id,
                src: edge.src.clone(),
                dst: edge.dst.clone(),
                relation: edge.relation,
                confidence: edge.confidence,
                file: edge.file.clone(),
                line: edge.line,
                scope: edge.scope,
                provenance: edge.provenance,
            },
        ));
    }
    records.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.3.edge_id.cmp(&right.3.edge_id))
    });
    let total = records.len();
    let limit = options.limit.clamp(1, 500);
    let truncated = total > limit;
    records.truncate(limit);
    let mut packages: BTreeMap<String, BTreeMap<String, Vec<ContributingCallSite>>> =
        BTreeMap::new();
    for (package, _, pair, callsite) in records {
        packages
            .entry(package)
            .or_default()
            .entry(pair)
            .or_default()
            .push(callsite);
    }
    let packages = packages
        .into_iter()
        .map(|(id, pairs)| {
            let (src_package, dst_package) = id.split_once(" → ").unwrap_or((id.as_str(), ""));
            ContributingPackage {
                id: id.clone(),
                src_package: src_package.to_string(),
                dst_package: dst_package.to_string(),
                file_pairs: pairs
                    .into_iter()
                    .map(|(pair, callsites)| {
                        let (src_file, dst_file) =
                            pair.split_once(':').unwrap_or((pair.as_str(), ""));
                        ContributingFilePair {
                            src_file: src_file.to_string(),
                            dst_file: dst_file.to_string(),
                            callsites,
                        }
                    })
                    .collect(),
            }
        })
        .collect();
    ContributingView {
        src: src.to_string(),
        dst: dst.to_string(),
        total,
        truncated,
        packages,
    }
}

fn matches_tree_endpoint(
    file: &str,
    target: EndpointTarget<'_>,
    logical: &BTreeMap<String, String>,
) -> bool {
    match target {
        EndpointTarget::Group(group) if group.starts_with("domain:") => {
            logical.get(file).is_some_and(|domain| domain == group)
        }
        _ => matches_endpoint(file, target),
    }
}

/// 纯模块声明边：父模块声明它的直接子模块或子文件（`mod x;`）。
///
/// 这种边只是把文件「挂进」模块树，不是设计上的依赖方向。它不进拓扑（否则每个目录
/// 都会因为 `mod x;` + `use crate::x` 连成一个假环），只在画布上按显示边处理。
///
/// 覆盖三种模块树形态：
/// - 目录入口 `mod.rs` / `lib.rs` / `main.rs` → 子项解析到**同目录**；
/// - Rust 2018+ 同级入口 `<stem>.rs` → 子项解析到 `<stem>/`（本仓 `src/tools.rs` → `src/tools/views.rs`）；
/// - 仓库根目录下的入口文件（路径里没有 `/`）→ 子项解析到根目录。
///
/// 只对 `Imports` 生效：父文件里真实使用子文件（`Calls`/`References`/`HasField`…）时
/// 仍然算拓扑边，真环不会被漏掉。
pub(crate) fn is_pure_module_declaration(link: &DependencyLink) -> bool {
    if link.evidence.relation != Relation::Imports {
        return false;
    }
    let Some((dir, entry)) = split_dir_entry(&link.src_file) else {
        return false;
    };
    let prefix = match entry {
        "mod.rs" | "lib.rs" | "main.rs" => dir.to_string(),
        _ => match entry.strip_suffix(".rs") {
            Some(stem) if !stem.is_empty() => {
                if dir.is_empty() {
                    stem.to_string()
                } else {
                    format!("{dir}/{stem}")
                }
            }
            _ => return false,
        },
    };
    let relative = if prefix.is_empty() {
        link.dst_file.as_str()
    } else {
        let Some(rest) = link.dst_file.strip_prefix(&prefix) else {
            return false;
        };
        let Some(rest) = rest.strip_prefix('/') else {
            return false;
        };
        rest
    };
    if relative.is_empty() {
        return false;
    }
    let direct_file = !relative.contains('/') && relative.ends_with(".rs");
    let direct_module = relative
        .strip_suffix("/mod.rs")
        .is_some_and(|child| !child.is_empty() && !child.contains('/'));
    direct_file || direct_module
}

/// `a/b/c.rs` → (`a/b`, `c.rs`)；根目录文件 → (``, `c.rs`)。
fn split_dir_entry(path: &str) -> Option<(&str, &str)> {
    if path.is_empty() {
        return None;
    }
    match path.rsplit_once('/') {
        Some((dir, entry)) if !entry.is_empty() => Some((dir, entry)),
        Some(_) => None,
        None => Some(("", path)),
    }
}

/// 文件相对于所属容器的逻辑路径(不含容器前缀)。
pub(crate) fn relative_in_group<'a>(group: &str, file: &'a str) -> &'a str {
    file.strip_prefix(group)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(file)
}

fn projected_relative<'a>(group: &str, file: &'a str) -> &'a str {
    let relative = relative_in_group(group, file);
    relative.strip_prefix("src/").unwrap_or(relative)
}

pub(crate) fn symbol_counts(graph: &Graph, filters: &FilterOptions) -> OrderedMap<String, usize> {
    let mut counts = OrderedMap::new();
    for node in graph.nodes().filter(|node| {
        node.kind != NodeKind::File && !node.file.is_empty() && filters.allows_node(node)
    }) {
        *counts.entry(node.file.clone()).or_insert(0) += 1;
    }
    counts
}

/// 一次依赖扫描的结果。
struct DependencyScan {
    /// 跨文件依赖对（`src_file != dst_file`）。
    links: Vec<DependencyLink>,
    /// 存在文件内依赖（`src_file == dst_file`）的文件。
    ///
    /// 这些自环不进入 `links`（文件对视图里没有意义），但架构视图判断一个容器是否
    /// 「只和自己内部有依赖」时必须算上，否则只含一个源文件的子目录会被误判成孤岛。
    internal_files: OrderedSet<String>,
}

/// 展开 `dir:<path>` 包节点为目录内文件，其它符号映射到其定义文件。
pub(crate) fn dependency_links(graph: &Graph, filters: &FilterOptions) -> Vec<DependencyLink> {
    dependency_scan(graph, filters).links
}

fn dependency_scan(graph: &Graph, filters: &FilterOptions) -> DependencyScan {
    let files: OrderedMap<String, &Node> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File && filters.allows_node(node))
        .map(|node| (node.id.clone(), node))
        .collect();
    let mut package_files: OrderedMap<String, Vec<String>> = OrderedMap::new();
    for edge in graph.edges().iter().filter(|edge| {
        edge.relation == crate::graph::Relation::Contains && edge.src.starts_with("dir:")
    }) {
        if files.contains_key(&edge.dst) {
            package_files
                .entry(edge.src.clone())
                .or_default()
                .push(edge.dst.clone());
        }
    }
    for contained in package_files.values_mut() {
        contained.sort();
        contained.dedup();
    }

    let mut links = Vec::new();
    let mut internal_files: OrderedSet<String> = OrderedSet::new();
    for (edge_index, edge) in graph
        .edges()
        .iter()
        .enumerate()
        .filter(|(_, edge)| filters.allows_edge(edge))
    {
        let (Some(src_node), Some(dst_node)) = (graph.node(&edge.src), graph.node(&edge.dst))
        else {
            continue;
        };
        if !filters.allows_node(src_node) || !filters.allows_node(dst_node) {
            continue;
        }
        let sources = owner_files(src_node, &files, &package_files);
        let targets = owner_files(dst_node, &files, &package_files);
        for src_file in &sources {
            for dst_file in &targets {
                if src_file == dst_file {
                    internal_files.insert(src_file.clone());
                    continue;
                }
                links.push(DependencyLink {
                    src_file: src_file.clone(),
                    dst_file: dst_file.clone(),
                    edge_id: u32::try_from(edge_index).unwrap_or(u32::MAX),
                    evidence: PathEdge::from_edge(edge),
                });
            }
        }
    }
    links.sort_by(|left, right| {
        left.src_file
            .cmp(&right.src_file)
            .then_with(|| left.dst_file.cmp(&right.dst_file))
            .then_with(|| compare_evidence(&left.evidence, &right.evidence))
    });
    DependencyScan {
        links,
        internal_files,
    }
}

fn owner_files(
    node: &Node,
    files: &OrderedMap<String, &Node>,
    package_files: &OrderedMap<String, Vec<String>>,
) -> Vec<String> {
    if node.id.starts_with("dir:") {
        return package_files
            .get(&node.id)
            .into_iter()
            .flatten()
            .filter_map(|id| files.get(id).map(|file| file.file.clone()))
            .collect();
    }
    if let Some(file) = files.get(&node.id) {
        return vec![file.file.clone()];
    }
    let id = format!("file:{}", node.file);
    files
        .get(&id)
        .map(|file| vec![file.file.clone()])
        .unwrap_or_default()
}

pub(crate) fn compare_evidence(left: &PathEdge, right: &PathEdge) -> std::cmp::Ordering {
    left.src
        .cmp(&right.src)
        .then_with(|| left.dst.cmp(&right.dst))
        .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
        .then_with(|| left.file.cmp(&right.file))
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.confidence.cmp(&right.confidence))
}

#[cfg(test)]
mod contributing_tests {
    use super::*;
    use crate::graph::Edge;

    #[test]
    fn slim_arch_edge_drills_down_to_lossless_file_pair_tree() {
        let source = "crates/a/src/lib.rs";
        let target = "crates/b/src/lib.rs";
        let graph = Graph::from_parts(
            vec![Node::file(source), Node::file(target)],
            vec![Edge {
                src: format!("file:{source}"),
                dst: format!("file:{target}"),
                relation: Relation::ManifestDep,
                confidence: Confidence::Extracted,
                file: Some(source.into()),
                line: 7,
                scope: EdgeScope::Production,
                provenance: Provenance::ExactCompiler,
            }],
        );
        let arch = architecture_view(
            &graph,
            &ArchOptions {
                inline_samples: false,
                ..ArchOptions::default()
            },
        );
        let edge = arch.edges.first().expect("聚合边");
        assert!(edge.sample_callsites.is_empty());
        assert_eq!(edge.unique_file_pairs, 1);
        assert_eq!(edge.channel_counts.manifest, 1);
        assert_eq!(edge.max_provenance, Provenance::ExactCompiler);
        assert_eq!(edge.inferred_ref_count, 0);
        assert_eq!(edge.test_ref_count, 0);
        let evidence = contributing_view(
            &graph,
            &edge.src,
            &edge.dst,
            &ContributingOptions {
                edge_ids: edge.evidence_ids.clone(),
                ..ContributingOptions::default()
            },
        );
        assert_eq!(evidence.total, 1);
        assert_eq!(evidence.packages.len(), 1);
        let pair = evidence.packages[0].file_pairs.first().expect("文件对");
        assert_eq!(pair.src_file, source);
        assert_eq!(pair.dst_file, target);
        let call = pair.callsites.first().expect("调用点");
        assert_eq!(call.file.as_deref(), Some(source));
        assert_eq!(call.line, 7);
        assert_eq!(call.scope, EdgeScope::Production);
        assert_eq!(call.provenance, Provenance::ExactCompiler);
        assert_eq!(call.relation, Relation::ManifestDep);
    }

    #[test]
    fn arch_edge_counts_inferred_and_test_refs_for_qualitative_hints() {
        let source = "crates/a/src/lib.rs";
        let target = "crates/b/src/lib.rs";
        let make = |confidence: Confidence, scope: EdgeScope, line: u32| Edge {
            src: format!("file:{source}"),
            dst: format!("file:{target}"),
            relation: Relation::Calls,
            confidence,
            file: Some(source.into()),
            line,
            scope,
            provenance: if confidence == Confidence::Inferred {
                Provenance::HeuristicAst
            } else {
                Provenance::StaticNormalized
            },
        };
        let graph = Graph::from_parts(
            vec![Node::file(source), Node::file(target)],
            vec![
                make(Confidence::Extracted, EdgeScope::Production, 3),
                make(Confidence::Inferred, EdgeScope::Test, 9),
                make(Confidence::Inferred, EdgeScope::BuildDev, 12),
            ],
        );
        let arch = architecture_view(
            &graph,
            &ArchOptions {
                filters: FilterOptions {
                    hide_tests: false,
                    include_build_dev: true,
                    ..FilterOptions::default()
                },
                ..ArchOptions::default()
            },
        );
        let edge = arch.edges.first().expect("聚合边");
        assert_eq!(edge.raw_ref_count, 3);
        assert_eq!(edge.inferred_ref_count, 2);
        assert_eq!(edge.test_ref_count, 2);
    }

    #[test]
    fn arch_view_distinguishes_container_tangle_from_true_file_cycle() {
        let files = ["main/index.js", "utl/helper.js", "main/utl.js"];
        let edge = |src: &str, dst: &str| Edge {
            src: format!("file:{src}"),
            dst: format!("file:{dst}"),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 1,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        };
        let graph = Graph::from_parts(
            files.iter().map(|file| Node::file(file)).collect(),
            vec![
                edge("main/index.js", "utl/helper.js"),
                edge("utl/helper.js", "main/utl.js"),
            ],
        );
        let view = architecture_view(&graph, &ArchOptions::default());
        assert_eq!(view.scc_attributions.len(), 1);
        assert!(matches!(
            view.scc_attributions[0].cause,
            crate::view::cycles::CycleCause::ContainerTangle { .. }
        ));
        assert_eq!(view.mfas_edges.len(), 1);
        assert!(view.edges.iter().any(|edge| edge.mfas_break_recommended));

        let graph = Graph::from_parts(
            files.iter().map(|file| Node::file(file)).collect(),
            vec![
                edge("main/index.js", "utl/helper.js"),
                edge("utl/helper.js", "main/utl.js"),
                edge("utl/helper.js", "main/index.js"),
            ],
        );
        let view = architecture_view(&graph, &ArchOptions::default());
        assert!(matches!(
            view.scc_attributions[0].cause,
            crate::view::cycles::CycleCause::TrueFileCycle { .. }
        ));
    }

    #[test]
    fn contributing_domain_edges_use_display_labels_and_real_file_pairs() {
        use crate::view::{ArchDomain, ArchDomainKind, ArchSpec};

        let files = [
            "order/main.rs",
            "order/internal/svc.rs",
            "billing/service.rs",
        ];
        let mut nodes = Vec::new();
        for file in files {
            nodes.push(Node::file(file));
            nodes.push(Node {
                id: format!("{file}::run"),
                label: "run".into(),
                kind: NodeKind::Function,
                file: file.into(),
                line: 1,
                end_line: 1,
                signature: None,
                language: Some("rust".into()),
            });
        }
        let edge = |src: &str, dst: &str, scope: EdgeScope, line: u32| Edge {
            src: format!("{src}::run"),
            dst: format!("{dst}::run"),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line,
            scope,
            provenance: Provenance::StaticNormalized,
        };
        let graph = Graph::from_parts(
            nodes,
            vec![
                edge(
                    "order/main.rs",
                    "billing/service.rs",
                    EdgeScope::Production,
                    4,
                ),
                edge(
                    "order/internal/svc.rs",
                    "billing/service.rs",
                    EdgeScope::Production,
                    6,
                ),
                edge("order/main.rs", "billing/service.rs", EdgeScope::Test, 9),
            ],
        );
        let spec = ArchSpec {
            domains: vec![
                ArchDomain {
                    id: "order".into(),
                    label: "Order".into(),
                    kind: ArchDomainKind::Closed,
                    locked: true,
                    include_globs: vec!["order/**".into()],
                    ..ArchDomain::default()
                },
                ArchDomain {
                    id: "billing".into(),
                    label: "Billing".into(),
                    kind: ArchDomainKind::Closed,
                    locked: true,
                    include_globs: vec!["billing/**".into()],
                    ..ArchDomain::default()
                },
            ],
            ..ArchSpec::default()
        };
        let logical = |hide_tests: bool| ContributingOptions {
            filters: FilterOptions {
                hide_tests,
                ..FilterOptions::default()
            },
            tree_mode: HierarchyTreeMode::LogicalDomain,
            ..ContributingOptions::default()
        };
        let view = contributing_view_with_spec(
            &graph,
            Some(&spec),
            "domain:order",
            "domain:billing",
            &logical(false),
        );
        assert_eq!(view.src, "domain:order");
        assert_eq!(view.dst, "domain:billing");
        assert_eq!(view.total, 3);
        assert!(!view.truncated);
        assert_eq!(view.packages.len(), 1);
        let package = &view.packages[0];
        assert_eq!(package.id, "Order → Billing");
        assert_eq!(package.src_package, "Order");
        assert_eq!(package.dst_package, "Billing");
        assert_eq!(package.file_pairs.len(), 2);
        let main_pair = package
            .file_pairs
            .iter()
            .find(|pair| pair.src_file == "order/main.rs")
            .expect("main.rs 文件对");
        assert_eq!(main_pair.dst_file, "billing/service.rs");
        assert_eq!(main_pair.callsites.len(), 2);
        assert!(
            main_pair
                .callsites
                .iter()
                .any(|site| site.scope == EdgeScope::Test && site.line == 9)
        );
        let svc_pair = package
            .file_pairs
            .iter()
            .find(|pair| pair.src_file == "order/internal/svc.rs")
            .expect("svc.rs 文件对");
        assert_eq!(svc_pair.dst_file, "billing/service.rs");
        assert_eq!(svc_pair.callsites.len(), 1);

        // hide_tests 过滤口径生效。
        let filtered = contributing_view_with_spec(
            &graph,
            Some(&spec),
            "domain:order",
            "domain:billing",
            &logical(true),
        );
        assert_eq!(filtered.total, 2);
        let filtered_main = filtered.packages[0]
            .file_pairs
            .iter()
            .find(|pair| pair.src_file == "order/main.rs")
            .expect("隐藏测试后的 main.rs 文件对");
        assert_eq!(filtered_main.callsites.len(), 1);
        assert_eq!(filtered_main.callsites[0].line, 4);

        // 域内文件边端点走同一棵证据树，文件对始终是真实路径。
        let file_view = contributing_view_with_spec(
            &graph,
            Some(&spec),
            "file:order/main.rs",
            "file:billing/service.rs",
            &logical(false),
        );
        assert_eq!(file_view.total, 2);
        assert_eq!(file_view.packages.len(), 1);
        assert_eq!(file_view.packages[0].src_package, "Order");
        assert_eq!(file_view.packages[0].dst_package, "Billing");
        assert_eq!(file_view.packages[0].file_pairs.len(), 1);
        assert_eq!(
            file_view.packages[0].file_pairs[0].src_file,
            "order/main.rs"
        );
        assert_eq!(
            file_view.packages[0].file_pairs[0].dst_file,
            "billing/service.rs"
        );

        // physical 模式保持原 group 名，不被逻辑域显示名污染。
        let physical = contributing_view_with_spec(
            &graph,
            Some(&spec),
            "order",
            "billing",
            &ContributingOptions::default(),
        );
        assert_eq!(physical.total, 2);
        assert_eq!(physical.packages.len(), 1);
        assert_eq!(physical.packages[0].id, "order → billing");
        assert_eq!(physical.packages[0].src_package, "order");
        assert_eq!(physical.packages[0].dst_package, "billing");
    }
}
