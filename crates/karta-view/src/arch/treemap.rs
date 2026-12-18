//! 双视角代码库 Treemap：物理 Distribution Map 与逻辑域热点树。
//!
//! 两种模式共用文件指标与 `DomainFile` 事实。物理模式按目录嵌套并携带逻辑域颜色
//! 元数据；逻辑模式按业务域/Dock 嵌套。布局仍在 TypeScript 中完成，本模块只保证
//! 文件、LOC 与指标守恒。

use std::collections::{BTreeMap, HashSet};

use karta_model::ordered::OrderedMap;
use serde::{Deserialize, Serialize};

use crate::domain::domain_engine::{
    DomainBoundaryRole, DomainEngineOptions, DomainFile, DomainGovernanceView,
    compute_domains_with_spec,
};
use crate::domain::shared::arch_spec::ArchSpec;
use crate::domain::shared::file_graph::dependency_links;
use crate::domain::shared::graph_util::symbol_counts;
use karta_analysis::query::PathEdge;
use karta_index::store::GraphFile;
use karta_model::filter::FilterOptions;
use karta_model::graph::{Graph, NodeKind};
use karta_model::hierarchy::group_of;

/// Treemap 视角。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TreemapMode {
    /// 物理目录嵌套、逻辑域着色。
    #[default]
    PhysicalDistribution,
    /// 逻辑域/Dock 嵌套的热点图。
    LogicalDomainHotspot,
}

/// Treemap 节点种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TreemapNodeKind {
    /// 目录或逻辑域容器。
    Directory,
    /// 文件叶子。
    File,
}

/// Treemap 树节点；目录指标为所有后代的和。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreemapNode {
    /// 稳定视图 ID。
    pub id: String,
    /// 展示标签。
    pub label: String,
    /// 物理路径或逻辑域下的语义路径。
    pub path: String,
    /// 目录或文件。
    pub kind: TreemapNodeKind,
    /// 子节点，按路径排序。
    pub children: Vec<TreemapNode>,
    /// 真实 LOC。
    pub loc: u64,
    /// 符号数。
    pub symbol_count: usize,
    /// 跨顶层分组的引用耦合数。
    pub cross_coupling: usize,
    /// 未解析引用数。
    pub unresolved_count: usize,
    /// 没有非归属边的符号数。
    pub isolated_symbol_count: usize,
    /// 文件叶子的真实源码路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 主逻辑域或 Dock ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_id: Option<String>,
    /// 领域展示名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_label: Option<String>,
    /// 归属置信度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// 归属熵。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entropy: Option<f64>,
    /// Git 变更热点。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub churn_score: Option<f64>,
    /// 衰减加权修订数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_count: Option<f64>,
    /// 文件边界角色。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary_role: Option<DomainBoundaryRole>,
    /// 封装泄露标记。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encapsulation_leak: Option<bool>,
}

impl Default for TreemapNode {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            path: String::new(),
            kind: TreemapNodeKind::Directory,
            children: Vec::new(),
            loc: 0,
            symbol_count: 0,
            cross_coupling: 0,
            unresolved_count: 0,
            isolated_symbol_count: 0,
            file: None,
            domain_id: None,
            domain_label: None,
            confidence: None,
            entropy: None,
            churn_score: None,
            revision_count: None,
            boundary_role: None,
            encapsulation_leak: None,
        }
    }
}

/// Treemap 投影选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TreemapOptions {
    /// 文件、符号与边过滤器。
    pub filters: FilterOptions,
    /// 最大文件叶子数。
    pub max_files: usize,
    /// 物理或逻辑视角。
    pub mode: TreemapMode,
}

impl Default for TreemapOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions::default(),
            max_files: 20_000,
            mode: TreemapMode::PhysicalDistribution,
        }
    }
}

/// Canvas Treemap 的输入森林。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreemapView {
    /// 顶层节点。
    pub roots: Vec<TreemapNode>,
    /// 本次包含的文件数。
    pub total_files: usize,
    /// 总 LOC。
    pub total_loc: u64,
    /// 是否达到文件预算。
    pub truncated: bool,
    /// 实际视角。
    pub mode: TreemapMode,
}

#[derive(Default, Clone)]
struct FileMetrics {
    source: String,
    loc: u64,
    symbols: usize,
    coupling: usize,
    unresolved: usize,
    isolated: usize,
    domain: Option<DomainFile>,
}

struct MutableNode {
    label: String,
    path: String,
    file: Option<FileMetrics>,
    children: OrderedMap<String, MutableNode>,
}

impl MutableNode {
    fn new(label: String, path: String) -> Self {
        Self {
            label,
            path,
            file: None,
            children: OrderedMap::new(),
        }
    }
}

/// 既有物理 Treemap 入口；逻辑模式在无配置时自动发现领域。
pub fn treemap_view(
    graph: &Graph,
    graph_file: &GraphFile,
    options: &TreemapOptions,
) -> TreemapView {
    if options.mode == TreemapMode::LogicalDomainHotspot {
        return treemap_view_with_spec(graph, graph_file, None, options);
    }
    treemap_view_with_domains(graph, graph_file, options, None)
}

/// 宿主传入 v2 配置时，与图 2 共用同一归属结果。
pub fn treemap_view_with_spec(
    graph: &Graph,
    graph_file: &GraphFile,
    spec: Option<&ArchSpec>,
    options: &TreemapOptions,
) -> TreemapView {
    let governance = compute_domains_with_spec(
        graph,
        spec,
        &DomainEngineOptions {
            include_tests: !options.filters.hide_tests,
            ..DomainEngineOptions::default()
        },
    )
    .view;
    treemap_view_with_domains(graph, graph_file, options, Some(&governance))
}

/// 使用已计算的统一治理事实源构建双视角树。
pub fn treemap_view_with_domains(
    graph: &Graph,
    graph_file: &GraphFile,
    options: &TreemapOptions,
    governance: Option<&DomainGovernanceView>,
) -> TreemapView {
    let mut files: Vec<_> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File && options.filters.allows_node(node))
        .collect();
    files.sort_by(|left, right| left.file.cmp(&right.file));
    let limit = options.max_files.clamp(1, 20_000);
    let truncated = files.len() > limit;
    files.truncate(limit);
    let selected: HashSet<&str> = files.iter().map(|node| node.file.as_str()).collect();
    let symbols = symbol_counts(graph, &options.filters);
    let coupling = cross_coupling(graph, options);
    let mut unresolved = OrderedMap::new();
    for reference in &graph_file.dropped {
        if selected.contains(reference.file.as_str()) {
            *unresolved.entry(reference.file.clone()).or_insert(0) += 1;
        }
    }
    let isolated = isolated_symbols(graph, options, &selected);
    let domain_files = governance.map(domain_file_map).unwrap_or_default();

    let mut root = MutableNode::new(String::new(), String::new());
    for file in &files {
        let domain = domain_files.get(file.file.as_str()).cloned();
        let metrics = FileMetrics {
            source: file.file.clone(),
            loc: u64::from(file.end_line),
            symbols: symbols.get(&file.file).copied().unwrap_or(0),
            coupling: coupling.get(&file.file).copied().unwrap_or(0),
            unresolved: unresolved.get(&file.file).copied().unwrap_or(0),
            isolated: isolated.get(&file.file).copied().unwrap_or(0),
            domain,
        };
        let mut segments = Vec::<(String, String)>::new();
        if options.mode == TreemapMode::LogicalDomainHotspot {
            let (id, label) = metrics
                .domain
                .as_ref()
                .map(|domain| {
                    (
                        domain.domain_id.clone(),
                        domain
                            .domain_label
                            .clone()
                            .unwrap_or_else(|| domain.domain_id.clone()),
                    )
                })
                .unwrap_or_else(|| ("unassigned".into(), "Unassigned".into()));
            segments.push((id, label));
        }
        for part in file.file.split('/').filter(|part| !part.is_empty()) {
            segments.push((part.to_string(), part.to_string()));
        }
        let mut current = &mut root;
        let mut path = String::new();
        for (segment, label) in segments {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(&segment);
            current = current
                .children
                .entry(segment)
                .or_insert_with(|| MutableNode::new(label, path.clone()));
        }
        current.file = Some(metrics);
    }
    let mut roots: Vec<TreemapNode> = root.children.into_values().map(freeze_node).collect();
    roots.sort_by(|left, right| left.path.cmp(&right.path));
    TreemapView {
        roots,
        total_files: files.len(),
        total_loc: files.iter().map(|file| u64::from(file.end_line)).sum(),
        truncated,
        mode: options.mode,
    }
}

fn domain_file_map(governance: &DomainGovernanceView) -> BTreeMap<&str, DomainFile> {
    governance
        .domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .chain(governance.dock.iter().flat_map(|dock| dock.files.iter()))
        .map(|file| (file.file.as_str(), file.clone()))
        .collect()
}

fn cross_coupling(graph: &Graph, options: &TreemapOptions) -> OrderedMap<String, usize> {
    let mut counts = OrderedMap::new();
    let mut seen: HashSet<(String, String, PathEdge)> = HashSet::new();
    for link in dependency_links(graph, &options.filters) {
        if group_of(&link.src_file) == group_of(&link.dst_file)
            || !seen.insert((
                link.src_file.clone(),
                link.dst_file.clone(),
                link.evidence.clone(),
            ))
        {
            continue;
        }
        *counts.entry(link.src_file).or_insert(0) += 1;
        *counts.entry(link.dst_file).or_insert(0) += 1;
    }
    counts
}

fn isolated_symbols(
    graph: &Graph,
    options: &TreemapOptions,
    selected: &HashSet<&str>,
) -> OrderedMap<String, usize> {
    let linked: HashSet<&str> = graph
        .edges()
        .iter()
        .filter(|edge| options.filters.allows_edge(edge))
        .flat_map(|edge| [edge.src.as_str(), edge.dst.as_str()])
        .collect();
    let mut counts = OrderedMap::new();
    for node in graph.nodes().filter(|node| {
        node.kind != NodeKind::File
            && selected.contains(node.file.as_str())
            && options.filters.allows_node(node)
            && !linked.contains(node.id.as_str())
    }) {
        *counts.entry(node.file.clone()).or_insert(0) += 1;
    }
    counts
}

fn freeze_node(mut node: MutableNode) -> TreemapNode {
    while node.file.is_none() && node.children.len() == 1 {
        let Some((_, child)) = node.children.pop_first() else {
            break;
        };
        if child.file.is_some() {
            node.children.insert(child.label.clone(), child);
            break;
        }
        node.label = if node.label.is_empty() {
            child.label
        } else {
            format!("{}/{}", node.label, child.label)
        };
        node.path = child.path;
        node.children = child.children;
    }
    let own = node.file.clone().unwrap_or_default();
    let mut children: Vec<TreemapNode> = node.children.into_values().map(freeze_node).collect();
    children.sort_by(|left, right| left.path.cmp(&right.path));
    let (kind, file, id) = if node.file.is_some() {
        (
            TreemapNodeKind::File,
            Some(own.source.clone()),
            format!("file:{}", own.source),
        )
    } else {
        (
            TreemapNodeKind::Directory,
            None,
            format!("dir:{}", node.path),
        )
    };
    let domain = own.domain.as_ref();
    let mut result = TreemapNode {
        id,
        label: node.label,
        path: node.path,
        kind,
        children,
        loc: own.loc,
        symbol_count: own.symbols,
        cross_coupling: own.coupling,
        unresolved_count: own.unresolved,
        isolated_symbol_count: own.isolated,
        file,
        domain_id: domain.map(|domain| domain.domain_id.clone()),
        domain_label: domain.and_then(|domain| domain.domain_label.clone()),
        confidence: domain.map(|domain| domain.confidence),
        entropy: domain.map(|domain| domain.entropy),
        churn_score: domain.map(|domain| domain.churn_score),
        revision_count: domain.map(|domain| domain.revision_count),
        boundary_role: domain.map(|domain| domain.boundary_role),
        encapsulation_leak: domain.map(|domain| domain.encapsulation_leak),
    };
    for child in &result.children {
        result.loc += child.loc;
        result.symbol_count += child.symbol_count;
        result.cross_coupling += child.cross_coupling;
        result.unresolved_count += child.unresolved_count;
        result.isolated_symbol_count += child.isolated_symbol_count;
    }
    result
}
