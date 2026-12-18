//! 业务域聚类:确定性加权 Leiden、内聚/耦合度量与「物理目录错位」诊断。
//!
//! 本文件包含:
//! - [`ClusterOptions`] —分辨率、孤立/小域显隐与输出预算;
//! - [`ClusterFile`]/[`ClusterGroupShare`]/[`MisplacedFile`]/[`ClusterNode`] —聚类输出;
//! - [`ClusterEdge`]/[`ClusterSummary`]/[`ClusterView`] —跨域聚合边与汇总;
//! - [`cluster_view`] —纯计算投影;
//! - [`WeightedGraph`]/[`local_moving`]/[`refine`]/[`aggregate`] —确定性 Leiden
//!   (局部移动 → 连通性细分 → 折叠聚合,迭代至收敛或预算上限)。
//!
//! 纪律:
//! - 节点顺序固定为 `file:` 路径字典序,邻接表按目标下标升序;
//! - 模块度平局(`|ΔQ| <= 1e-12`)按目标社区的最小成员下标裁决,不依赖 `HashMap`;
//! - 细分阶段只做连通分量拆分,保证每个聚类在依赖图上连通(消除 Louvain 的
//!   「不连通伪社区」);
//! - 标签完全由路径频次与度中心性派生,不用任何随机/外部模型编造名字。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use karta_analysis::query::PathEdge;
use karta_model::filter::FilterOptions;
use karta_model::graph::Graph;
use karta_model::hierarchy::group_of;

/// 分辨率下界。
pub const MIN_RESOLUTION: f64 = 0.4;
/// 分辨率上界。
pub const MAX_RESOLUTION: f64 = 2.5;
/// 默认分辨率。
pub const DEFAULT_RESOLUTION: f64 = 1.0;
/// 默认迭代上限(局部移动 + 聚合的总层数)。
pub const DEFAULT_MAX_ITERATIONS: usize = 20;
/// 默认每域最多列出的文件数。
pub const DEFAULT_MAX_FILES: usize = 40;
/// 默认最多返回的业务域数量。
pub const DEFAULT_CLUSTER_LIMIT: usize = 60;
/// 聚合边的证据样本上限(与架构视图一致)。
const SAMPLE_LIMIT: usize = 10;
/// 每个域的错位候选上限。
const MISPLACED_LIMIT: usize = 20;
/// 每个错位候选附带的源码证据上限。
const MISPLACED_EVIDENCE_LIMIT: usize = 5;
/// 模块度比较的浮点容差。
const EPSILON: f64 = 1e-12;
/// 局部移动的最大扫描轮数(单层)。
const MAX_PASSES: usize = 32;

/// 聚类投影选项。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ClusterOptions {
    /// 降噪与边过滤(默认含跨边界关系)。
    pub filters: FilterOptions,
    /// 分辨率 γ(0.4..=2.5);越大越倾向细粒度子域。
    pub resolution: f64,
    /// 是否把零连边的孤立文件隐藏为独立候选集。
    pub hide_isolated: bool,
    /// 最小域文件数;小于它的域不进入输出。
    pub min_cluster_size: usize,
    /// 每个域最多列出的文件数(不改变 `file_count`)。
    pub max_files: usize,
    /// 最多返回的域数量。
    pub limit: usize,
    /// 迭代上限。
    pub max_iterations: usize,
}

impl Default for ClusterOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions::default(),
            resolution: DEFAULT_RESOLUTION,
            hide_isolated: true,
            min_cluster_size: 2,
            max_files: DEFAULT_MAX_FILES,
            limit: DEFAULT_CLUSTER_LIMIT,
            max_iterations: DEFAULT_MAX_ITERATIONS,
        }
    }
}

impl ClusterOptions {
    /// 确定性收敛:非法/越界参数夹到合法区间。
    fn resolution(&self) -> f64 {
        if self.resolution.is_finite() {
            self.resolution.clamp(MIN_RESOLUTION, MAX_RESOLUTION)
        } else {
            DEFAULT_RESOLUTION
        }
    }

    fn max_iterations(&self) -> usize {
        if self.max_iterations == 0 {
            DEFAULT_MAX_ITERATIONS
        } else {
            self.max_iterations.clamp(1, 50)
        }
    }
}

/// 域内一个文件。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClusterFile {
    /// 工作区相对路径。
    pub file: String,
    /// 物理分组(`crates/foo`、`web` 等)。
    pub group: String,
    /// 连向本域其它文件的权重。
    pub weight: f64,
    /// 真实 LOC(文件节点的结束行)。
    pub loc: u64,
}

/// 域内物理分组占比。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClusterGroupShare {
    /// 物理分组路径。
    pub group: String,
    /// 该分组在域内的文件数。
    pub file_count: usize,
}

/// 「物理目录错位」候选:耦合强于自身物理分组、但被放在了别的分组里。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MisplacedFile {
    /// 工作区相对路径。
    pub file: String,
    /// 当前物理分组。
    pub group: String,
    /// 所在域的占优分组。
    pub dominant_group: String,
    /// 连向本域的权重。
    pub to_cluster_weight: f64,
    /// 连向自身物理分组其它文件的权重。
    pub to_group_weight: f64,
    /// 可定位的源码证据(最多 5 条)。
    pub evidence: Vec<PathEdge>,
}

/// 一个业务域。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClusterNode {
    /// 稳定视图 ID(`cluster:<序号>`),序号按「文件数降序 + 最小路径升序」分配。
    pub id: String,
    /// 自动标签(最高频业务目录段 · 度中心性最高文件短名)。
    pub label: String,
    /// 域内文件总数。
    pub file_count: usize,
    /// 列出的文件数(等于 `files.len()`,受 `max_files` 限制)。
    pub files_shown: usize,
    /// 域内文件(按域内权重降序、路径升序)。
    pub files: Vec<ClusterFile>,
    /// 物理分组占比(文件数降序、分组名升序)。
    pub groups: Vec<ClusterGroupShare>,
    /// 内部权重占比(0..=1)。
    pub cohesion: f64,
    /// 跨域依赖边数。
    pub coupling: usize,
    /// 占优物理分组。
    pub dominant_group: String,
    /// 占优分组文件占比(0..=1)。
    pub dominant_ratio: f64,
    /// 是否是跨物理分组的复合域(占优分组不足 60%)。
    ///
    /// 复合域没有「唯一物理归属」,因此不做错位诊断:把 20 个少数派文件全标成
    /// 「放错目录」只会制造噪声,不如诚实地说这是一个跨 crate 的业务域。
    pub heterogeneous: bool,
    /// 错位文件总数(可能大于 `misplaced_files.len()`)。
    pub misplaced_count: usize,
    /// 错位候选(最多 20 条)。
    pub misplaced_files: Vec<MisplacedFile>,
    /// 度中心性最高的文件。
    pub top_file: String,
    /// 域内真实 LOC 汇总。
    pub loc: u64,
    /// 域内符号数汇总。
    pub symbol_count: usize,
}

/// 跨域聚合边。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClusterEdge {
    /// 起点域 ID。
    pub src: String,
    /// 终点域 ID。
    pub dst: String,
    /// 去重后的原始引用数。
    pub ref_count: usize,
    /// 按关系分类的计数。
    pub relation_counts: BTreeMap<String, usize>,
    /// 最多 10 条可定位证据。
    pub sample_callsites: Vec<PathEdge>,
}

/// 聚类汇总。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClusterSummary {
    /// 参与聚类的文件总数。
    pub file_count: usize,
    /// 参与聚类的文件级依赖边数(去重后的无序对)。
    pub edge_count: usize,
    /// 输出的域数量。
    pub cluster_count: usize,
    /// 模块度 Q(按原始图、最终划分计算)。
    pub modularity: f64,
    /// 孤立文件数(零连边)。
    pub isolated_count: usize,
    /// 因 `min_cluster_size` 或预算未输出的域数。
    pub omitted_cluster_count: usize,
    /// 因 `min_cluster_size` 或预算未输出的文件数。
    pub omitted_file_count: usize,
    /// 实际使用的分辨率。
    pub resolution: f64,
    /// 迭代层数。
    pub iterations: usize,
}

/// 业务域聚类视图。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClusterView {
    /// 业务域(文件数降序、最小路径升序)。
    pub clusters: Vec<ClusterNode>,
    /// 跨域聚合边。
    pub edges: Vec<ClusterEdge>,
    /// 孤立文件(最多 500 条,按路径升序)。
    pub isolated_files: Vec<String>,
    /// 因最小域文件数或预算未输出的文件(最多 500 条,按路径升序)。
    pub omitted_files: Vec<String>,
    /// 汇总。
    pub summary: ClusterSummary,
    /// 说明性提示。
    pub hints: Vec<String>,
}

/// 无向加权图(邻接表按目标升序,自环单独记录)。
#[derive(Debug, Clone)]
struct WeightedGraph {
    adjacency: Vec<Vec<(usize, f64)>>,
    degree: Vec<f64>,
    self_weight: Vec<f64>,
    total_weight: f64,
}

impl WeightedGraph {
    fn from_undirected(nodes: usize, edges: &BTreeMap<(usize, usize), f64>) -> Self {
        let mut adjacency = vec![Vec::new(); nodes];
        let mut degree = vec![0.0; nodes];
        let mut total_weight = 0.0;
        for ((u, v), weight) in edges {
            if u == v || *weight <= 0.0 {
                continue;
            }
            adjacency[*u].push((*v, *weight));
            adjacency[*v].push((*u, *weight));
            degree[*u] += *weight;
            degree[*v] += *weight;
            total_weight += *weight;
        }
        for neighbors in &mut adjacency {
            neighbors.sort_by_key(|(neighbor, _)| *neighbor);
            neighbors.dedup_by_key(|(neighbor, _)| *neighbor);
        }
        Self {
            adjacency,
            degree,
            self_weight: vec![0.0; nodes],
            total_weight,
        }
    }

    fn len(&self) -> usize {
        self.degree.len()
    }
}

/// 局部移动:按节点下标升序扫描,模块度增益平局按目标社区最小成员下标裁决。
fn local_moving(graph: &WeightedGraph, resolution: f64) -> Vec<usize> {
    let n = graph.len();
    let mut community: Vec<usize> = (0..n).collect();
    if n == 0 || graph.total_weight <= 0.0 {
        return community;
    }
    let denominator = 2.0 * graph.total_weight;
    let mut totals: Vec<f64> = graph.degree.clone();
    for _ in 0..MAX_PASSES {
        let mut moved = false;
        for node in 0..n {
            let current = community[node];
            totals[current] -= graph.degree[node];
            let mut weights: BTreeMap<usize, f64> = BTreeMap::new();
            for (neighbor, weight) in &graph.adjacency[node] {
                if *neighbor == node {
                    continue;
                }
                *weights.entry(community[*neighbor]).or_insert(0.0) += *weight;
            }
            let mut best = current;
            let mut best_gain = weights.get(&current).copied().unwrap_or(0.0)
                - resolution * graph.degree[node] * totals[current] / denominator;
            for (candidate, weight) in &weights {
                if *candidate == current {
                    continue;
                }
                let gain =
                    *weight - resolution * graph.degree[node] * totals[*candidate] / denominator;
                let better = gain > best_gain + EPSILON
                    || ((gain - best_gain).abs() <= EPSILON && *candidate < best);
                if better {
                    best = *candidate;
                    best_gain = gain;
                }
            }
            if best != current {
                community[node] = best;
                moved = true;
            }
            totals[best] += graph.degree[node];
        }
        if !moved {
            break;
        }
        community = canonicalize(&community);
        totals = vec![0.0; n];
        for (node, label) in community.iter().enumerate() {
            totals[*label] += graph.degree[node];
        }
    }
    community
}

/// 把社区 ID 规范化为「按最小成员下标排序」的紧凑编号。
fn canonicalize(community: &[usize]) -> Vec<usize> {
    let mut minimums: BTreeMap<usize, usize> = BTreeMap::new();
    for (node, label) in community.iter().enumerate() {
        match minimums.get_mut(label) {
            Some(minimum) => *minimum = (*minimum).min(node),
            None => {
                minimums.insert(*label, node);
            }
        }
    }
    let mut order: Vec<(usize, usize)> = minimums.into_iter().collect();
    order.sort_by_key(|(_, minimum)| *minimum);
    let mut mapping: BTreeMap<usize, usize> = BTreeMap::new();
    for (rank, (label, _)) in order.iter().enumerate() {
        mapping.insert(*label, rank);
    }
    community
        .iter()
        .map(|label| mapping.get(label).copied().unwrap_or(0))
        .collect()
}

/// Leiden 的连通性细分:同一粗社区内按依赖边拆成连通分量。
fn refine(graph: &WeightedGraph, community: &[usize]) -> Vec<usize> {
    let n = graph.len();
    let mut refined = vec![usize::MAX; n];
    let mut next = 0usize;
    for start in 0..n {
        if refined[start] != usize::MAX {
            continue;
        }
        let coarse = community[start];
        refined[start] = next;
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            for (neighbor, _) in &graph.adjacency[node] {
                if *neighbor != node
                    && community[*neighbor] == coarse
                    && refined[*neighbor] == usize::MAX
                {
                    refined[*neighbor] = next;
                    stack.push(*neighbor);
                }
            }
        }
        next += 1;
    }
    refined
}

/// 把细分社区折叠成超节点图。
fn aggregate(graph: &WeightedGraph, partition: &[usize], count: usize) -> WeightedGraph {
    let mut edges: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    let mut self_weight = vec![0.0; count];
    let mut degree = vec![0.0; count];
    let mut total_weight = 0.0;
    for node in 0..graph.len() {
        let self_loop = graph.self_weight[node];
        if self_loop > 0.0 {
            self_weight[partition[node]] += self_loop;
            total_weight += self_loop;
        }
        for (neighbor, weight) in &graph.adjacency[node] {
            if *neighbor <= node {
                continue;
            }
            let left = partition[node];
            let right = partition[*neighbor];
            if left == right {
                // 同社区内部边只累计到 `self_weight`;它的度(2×)与总权(1×)在下面统一汇总,
                // 这里再算一遍就会把内部权重翻倍计进模块度。
                self_weight[left] += *weight;
            } else {
                let key = if left < right {
                    (left, right)
                } else {
                    (right, left)
                };
                *edges.entry(key).or_insert(0.0) += *weight;
            }
            total_weight += *weight;
        }
    }
    let mut adjacency: Vec<Vec<(usize, f64)>> = vec![Vec::new(); count];
    for ((left, right), weight) in &edges {
        if *weight <= 0.0 {
            continue;
        }
        adjacency[*left].push((*right, *weight));
        adjacency[*right].push((*left, *weight));
        degree[*left] += *weight;
        degree[*right] += *weight;
    }
    for neighbors in &mut adjacency {
        neighbors.sort_by_key(|(neighbor, _)| *neighbor);
    }
    for (index, weight) in self_weight.iter().enumerate() {
        degree[index] += 2.0 * *weight;
    }
    WeightedGraph {
        adjacency,
        degree,
        self_weight,
        total_weight,
    }
}

/// Leiden 主循环;返回每个原始节点的社区下标(紧凑、按最小成员排序)。
fn leiden(base: &WeightedGraph, resolution: f64, max_iterations: usize) -> (Vec<usize>, usize) {
    let n = base.len();
    let mut membership: Vec<usize> = (0..n).collect();
    let mut current = base.clone();
    let mut iterations = 0usize;
    for _ in 0..max_iterations {
        iterations += 1;
        let moved = local_moving(&current, resolution);
        let refined = refine(&current, &moved);
        let count = refined
            .iter()
            .copied()
            .max()
            .map(|maximum| maximum + 1)
            .unwrap_or(0);
        if count == 0 || count >= current.len() {
            break;
        }
        for node in &mut membership {
            *node = refined.get(*node).copied().unwrap_or(0);
        }
        current = aggregate(&current, &refined, count);
        if count == 1 {
            break;
        }
    }
    (membership, iterations)
}

/// 按原始图与最终划分计算模块度 Q。
fn modularity(
    adjacency: &[Vec<(usize, f64)>],
    degree: &[f64],
    partition: &[usize],
    resolution: f64,
    total_weight: f64,
) -> f64 {
    if total_weight <= 0.0 {
        return 0.0;
    }
    let mut internal: BTreeMap<usize, f64> = BTreeMap::new();
    let mut totals: BTreeMap<usize, f64> = BTreeMap::new();
    for (node, label) in partition.iter().enumerate() {
        *totals.entry(*label).or_insert(0.0) += degree[node];
        for (neighbor, weight) in &adjacency[node] {
            if *neighbor > node && partition[*neighbor] == *label {
                *internal.entry(*label).or_insert(0.0) += *weight;
            }
        }
    }
    let denominator = 2.0 * total_weight;
    totals
        .iter()
        .map(|(label, total)| {
            let inside = internal.get(label).copied().unwrap_or(0.0);
            inside / total_weight - resolution * (total / denominator).powi(2)
        })
        .sum()
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// 标签里跳过的泛化路径段(只影响展示名,不影响归属)。
const GENERIC_SEGMENTS: &[&str] = &[
    "src", "lib", "crates", "tests", "test", "bin", "pkg", "packages", "internal",
];

fn business_segments(file: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = file.split('/').filter(|part| !part.is_empty()).collect();
    parts.pop();
    parts
        .into_iter()
        .filter(|part| !GENERIC_SEGMENTS.contains(part))
        .collect()
}

fn short_name(file: &str) -> String {
    file.rsplit('/').next().unwrap_or(file).to_string()
}

/// 自动标签:最高频业务目录段 + 度中心性最高文件短名,完全可预测。
///
/// 频次相同的目录段按「更深(更贴近文件)优先、名字字典序更小优先」裁决,
/// 因此 `crates/core/src/payments/…` 会落到 `payments` 而不是外层 `core`。
fn auto_label(files: &[(String, f64)]) -> String {
    let mut segment_counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (file, _) in files {
        for (depth, segment) in business_segments(file).into_iter().enumerate() {
            let entry = segment_counts.entry(segment).or_insert((0, 0));
            entry.0 += 1;
            entry.1 = entry.1.max(depth);
        }
    }
    let segment = segment_counts
        .iter()
        .max_by(|left, right| {
            left.1
                .0
                .cmp(&right.1.0)
                .then_with(|| left.1.1.cmp(&right.1.1))
                .then_with(|| right.0.cmp(left.0))
        })
        .map(|(segment, _)| *segment);
    let top = files
        .iter()
        .max_by(|left, right| {
            left.1
                .partial_cmp(&right.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| right.0.cmp(&left.0))
        })
        .map(|(file, _)| short_name(file))
        .unwrap_or_else(|| "(empty)".to_string());
    match segment {
        Some(segment) if !segment.is_empty() => format!("{segment} · {top}"),
        _ => top,
    }
}

/// 计算业务域聚类投影。
pub fn cluster_view(graph: &Graph, options: &ClusterOptions) -> ClusterView {
    let resolution = options.resolution();
    let links = crate::domain::shared::file_graph::dependency_links(graph, &options.filters);

    // 文件全集:通过过滤的文件节点 ∪ 依赖边端点。
    let mut files: Vec<String> = graph
        .nodes()
        .filter(|node| {
            node.kind == karta_model::graph::NodeKind::File && options.filters.allows_node(node)
        })
        .map(|node| node.file.clone())
        .collect();
    for link in &links {
        files.push(link.src_file.clone());
        files.push(link.dst_file.clone());
    }
    files.sort();
    files.dedup();
    let index: BTreeMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(position, file)| (file.as_str(), position))
        .collect();

    // 有向聚合:保留每条方向上的引用数(用于防偏权重)与证据。
    let mut ordered: BTreeMap<(usize, usize), Vec<PathEdge>> = BTreeMap::new();
    for link in &links {
        let (Some(src), Some(dst)) = (
            index.get(link.src_file.as_str()).copied(),
            index.get(link.dst_file.as_str()).copied(),
        ) else {
            continue;
        };
        if src == dst {
            continue;
        }
        ordered
            .entry((src, dst))
            .or_default()
            .push(link.evidence.clone());
    }

    let mut undirected: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    for ((src, dst), evidence) in &ordered {
        let weight = 1.0 + ((evidence.len() as f64) + 1.0).ln();
        let key = if src < dst {
            (*src, *dst)
        } else {
            (*dst, *src)
        };
        *undirected.entry(key).or_insert(0.0) += weight;
    }

    let node_count = files.len();
    let base = WeightedGraph::from_undirected(node_count, &undirected);
    let (partition, iterations) = leiden(&base, resolution, options.max_iterations());
    let quality = modularity(
        &base.adjacency,
        &base.degree,
        &partition,
        resolution,
        base.total_weight,
    );

    // 每个文件的域内权重(连向同域其它文件)与关联权重。
    let mut internal_weight = vec![0.0f64; node_count];
    let mut incident_weight = vec![0.0f64; node_count];
    for ((left, right), weight) in &undirected {
        incident_weight[*left] += *weight;
        incident_weight[*right] += *weight;
        if partition[*left] == partition[*right] {
            internal_weight[*left] += *weight;
            internal_weight[*right] += *weight;
        }
    }

    let symbol_counts = crate::domain::shared::graph_util::symbol_counts(graph, &options.filters);
    let loc_of: BTreeMap<&str, u64> = graph
        .nodes()
        .filter(|node| node.kind == karta_model::graph::NodeKind::File)
        .map(|node| (node.file.as_str(), u64::from(node.end_line)))
        .collect();

    // 域 → 文件下标。
    let mut members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (file, label) in partition.iter().enumerate() {
        members.entry(*label).or_default().push(file);
    }

    let isolated: Vec<String> = (0..node_count)
        .filter(|file| incident_weight[*file] <= 0.0)
        .map(|file| files[file].clone())
        .collect();

    // 域顺序:文件数降序、最小路径升序;孤立域(单文件零连边)在 hide_isolated 时剔除。
    let mut ordered_clusters: Vec<(usize, Vec<usize>)> = members.into_iter().collect();
    ordered_clusters.retain(|(_, files_in_cluster)| {
        !(options.hide_isolated
            && files_in_cluster.len() == 1
            && incident_weight[files_in_cluster[0]] <= 0.0)
    });
    ordered_clusters.sort_by(|left, right| {
        right
            .1
            .len()
            .cmp(&left.1.len())
            .then_with(|| left.1[0].cmp(&right.1[0]))
    });

    let mut omitted_files: Vec<String> = Vec::new();
    let mut omitted_clusters = 0usize;
    let mut kept: Vec<(usize, Vec<usize>)> = Vec::new();
    let min_size = options.min_cluster_size.max(1);
    for (label, cluster_files) in ordered_clusters {
        if cluster_files.len() < min_size {
            omitted_clusters += 1;
            omitted_files.extend(cluster_files.iter().map(|file| files[*file].clone()));
            continue;
        }
        kept.push((label, cluster_files));
    }
    let limit = if options.limit == 0 {
        DEFAULT_CLUSTER_LIMIT
    } else {
        options.limit
    };
    let total_clusters = kept.len();
    if kept.len() > limit {
        for (_, cluster_files) in kept.drain(limit..) {
            omitted_clusters += 1;
            omitted_files.extend(cluster_files.iter().map(|file| files[*file].clone()));
        }
    }
    omitted_files.sort();
    omitted_files.dedup();

    // 域 ID 与域内下标。
    let mut cluster_of: BTreeMap<usize, String> = BTreeMap::new();
    for (ordinal, (label, _)) in kept.iter().enumerate() {
        cluster_of.insert(*label, format!("cluster:{ordinal}"));
    }

    let files_per_cluster = options.max_files.max(1);
    let mut clusters: Vec<ClusterNode> = Vec::with_capacity(kept.len());
    for (label, cluster_files) in &kept {
        let id = cluster_of.get(label).cloned().unwrap_or_default();
        let mut group_counts: BTreeMap<String, usize> = BTreeMap::new();
        for file in cluster_files {
            *group_counts.entry(group_of(&files[*file])).or_insert(0) += 1;
        }
        let dominant_group = group_counts
            .iter()
            .max_by(|left, right| left.1.cmp(right.1).then_with(|| right.0.cmp(left.0)))
            .map(|(group, _)| group.clone())
            .unwrap_or_else(|| "(root)".to_string());
        let dominant_count = group_counts.get(&dominant_group).copied().unwrap_or(0);
        let mut groups: Vec<ClusterGroupShare> = group_counts
            .into_iter()
            .map(|(group, file_count)| ClusterGroupShare { group, file_count })
            .collect();
        groups.sort_by(|left, right| {
            right
                .file_count
                .cmp(&left.file_count)
                .then_with(|| left.group.cmp(&right.group))
        });

        let mut weighted: Vec<(String, f64)> = cluster_files
            .iter()
            .map(|file| (files[*file].clone(), internal_weight[*file]))
            .collect();
        weighted.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.0.cmp(&right.0))
        });
        let label_text = auto_label(&weighted);

        // 跨域耦合与错位候选。
        let mut coupling = 0usize;
        let mut internal = 0.0f64;
        let mut external = 0.0f64;
        for ((left, right), weight) in &undirected {
            let left_inside = partition[*left] == *label;
            let right_inside = partition[*right] == *label;
            match (left_inside, right_inside) {
                (true, true) => internal += *weight,
                (true, false) | (false, true) => {
                    external += *weight;
                    coupling += 1;
                }
                (false, false) => {}
            }
        }
        let cohesion = if internal + external > 0.0 {
            round4(internal / (internal + external))
        } else {
            0.0
        };
        // 占优分组不足 60% = 跨物理分组的复合域:不做错位诊断。
        let heterogeneous = dominant_count * 5 < cluster_files.len() * 3;

        let member_set: BTreeMap<usize, ()> =
            cluster_files.iter().map(|file| (*file, ())).collect();
        let mut misplaced_files: Vec<MisplacedFile> = Vec::new();
        let mut misplaced_count = 0usize;
        for file in cluster_files.iter().filter(|_| !heterogeneous) {
            let file_group = group_of(&files[*file]);
            if file_group == dominant_group {
                continue;
            }
            let mut to_cluster = 0.0f64;
            let mut to_group = 0.0f64;
            let mut evidence: Vec<PathEdge> = Vec::new();
            for ((src, dst), samples) in &ordered {
                let involves = *src == *file || *dst == *file;
                if !involves {
                    continue;
                }
                let other = if *src == *file { *dst } else { *src };
                if member_set.contains_key(&other) {
                    let key = if src < dst {
                        (*src, *dst)
                    } else {
                        (*dst, *src)
                    };
                    to_cluster += *undirected.get(&key).unwrap_or(&0.0);
                    evidence.extend(samples.iter().cloned());
                } else if group_of(&files[other]) == file_group {
                    let key = if src < dst {
                        (*src, *dst)
                    } else {
                        (*dst, *src)
                    };
                    to_group += *undirected.get(&key).unwrap_or(&0.0);
                }
            }
            if to_cluster <= to_group {
                continue;
            }
            misplaced_count += 1;
            if misplaced_files.len() >= MISPLACED_LIMIT {
                continue;
            }
            evidence.sort_by(crate::domain::shared::file_graph::compare_evidence);
            evidence.dedup();
            evidence.truncate(MISPLACED_EVIDENCE_LIMIT);
            misplaced_files.push(MisplacedFile {
                file: files[*file].clone(),
                group: file_group,
                dominant_group: dominant_group.clone(),
                to_cluster_weight: round4(to_cluster),
                to_group_weight: round4(to_group),
                evidence,
            });
        }
        misplaced_files.sort_by(|left, right| left.file.cmp(&right.file));

        let shown: Vec<ClusterFile> = weighted
            .iter()
            .take(files_per_cluster)
            .map(|(file, weight)| ClusterFile {
                file: file.clone(),
                group: group_of(file),
                weight: round4(*weight),
                loc: loc_of.get(file.as_str()).copied().unwrap_or(0),
            })
            .collect();
        let loc = cluster_files
            .iter()
            .map(|file| loc_of.get(files[*file].as_str()).copied().unwrap_or(0))
            .sum();
        let symbol_count = cluster_files
            .iter()
            .map(|file| symbol_counts.get(&files[*file]).copied().unwrap_or(0))
            .sum();
        clusters.push(ClusterNode {
            id,
            label: label_text,
            file_count: cluster_files.len(),
            files_shown: shown.len(),
            files: shown,
            groups,
            cohesion,
            coupling,
            dominant_group: dominant_group.clone(),
            dominant_ratio: round4(dominant_count as f64 / cluster_files.len() as f64),
            heterogeneous,
            misplaced_count,
            misplaced_files,
            top_file: weighted
                .first()
                .map(|(file, _)| file.clone())
                .unwrap_or_default(),
            loc,
            symbol_count,
        });
    }

    // 跨域聚合边。
    type ClusterProjection = (Vec<PathEdge>, BTreeMap<String, usize>);
    let mut projected: BTreeMap<(String, String), ClusterProjection> = BTreeMap::new();
    for ((src, dst), samples) in &ordered {
        let src_label = partition[*src];
        let dst_label = partition[*dst];
        if src_label == dst_label {
            continue;
        }
        let (Some(src_id), Some(dst_id)) = (cluster_of.get(&src_label), cluster_of.get(&dst_label))
        else {
            continue;
        };
        let entry = projected
            .entry((src_id.clone(), dst_id.clone()))
            .or_default();
        entry.0.extend(samples.iter().cloned());
        for sample in samples {
            *entry
                .1
                .entry(sample.relation.as_str().to_string())
                .or_insert(0) += 1;
        }
    }
    let mut edges: Vec<ClusterEdge> = Vec::new();
    for ((src, dst), (mut samples, relation_counts)) in projected {
        samples.sort_by(crate::domain::shared::file_graph::compare_evidence);
        samples.dedup();
        let ref_count = relation_counts.values().sum();
        samples.truncate(SAMPLE_LIMIT);
        edges.push(ClusterEdge {
            src,
            dst,
            ref_count,
            relation_counts,
            sample_callsites: samples,
        });
    }
    edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
    });

    let isolated_count = (0..node_count)
        .filter(|file| incident_weight[*file] <= 0.0)
        .count();
    let hidden_misplaced: usize = clusters.iter().map(|cluster| cluster.misplaced_count).sum();

    let mut hints: Vec<String> = Vec::new();
    if files.is_empty() {
        hints.push("当前过滤口径下没有文件,无法聚类".to_string());
    }
    if isolated_count > 0 {
        hints.push(format!(
            "{isolated_count} 个文件没有任何依赖连边,已单独列出"
        ));
    }
    if omitted_clusters > 0 {
        hints.push(format!(
            "{omitted_clusters} 个域因文件数或预算未展示(涉及 {} 个文件)",
            omitted_files.len()
        ));
    }
    if hidden_misplaced > 0 {
        hints.push(format!(
            "{hidden_misplaced} 个文件与自身物理目录耦合更弱,已标记为错位候选"
        ));
    }

    let edge_count = undirected.len();
    let omitted_file_count = omitted_files.len();
    ClusterView {
        clusters,
        edges,
        isolated_files: isolated.into_iter().take(500).collect(),
        omitted_files: omitted_files.into_iter().take(500).collect(),
        summary: ClusterSummary {
            file_count: node_count,
            edge_count,
            cluster_count: total_clusters.min(limit),
            modularity: round4(quality),
            isolated_count,
            omitted_cluster_count: omitted_clusters,
            omitted_file_count,
            resolution,
            iterations,
        },
        hints,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, Node, Relation};

    fn file(path: &str) -> Node {
        Node::file(path)
    }

    fn edge(src: &str, dst: &str) -> Edge {
        Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: format!("file:{src}"),
            dst: format!("file:{dst}"),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some(src.to_string()),
            line: 1,
        }
    }

    /// 两个团,团内全连、团间一条细边。
    fn two_cliques() -> Graph {
        let mut graph = Graph::new();
        let left = [
            "crates/a/src/orders/mod.rs",
            "crates/a/src/orders/repo.rs",
            "crates/a/src/orders/api.rs",
        ];
        let right = [
            "crates/b/src/billing/mod.rs",
            "crates/b/src/billing/repo.rs",
            "crates/b/src/billing/api.rs",
        ];
        for path in left.iter().chain(right.iter()) {
            graph.add_node(file(path));
        }
        for group in [&left[..], &right[..]] {
            for (index, src) in group.iter().enumerate() {
                for dst in &group[index + 1..] {
                    graph.add_edge(edge(src, dst));
                    graph.add_edge(edge(dst, src));
                }
            }
        }
        graph.add_edge(edge(left[0], right[0]));
        graph
    }

    #[test]
    fn separates_two_cliques_and_reports_metrics() {
        let graph = two_cliques();
        let view = cluster_view(&graph, &ClusterOptions::default());
        assert_eq!(view.clusters.len(), 2, "{view:#?}");
        assert_eq!(view.summary.cluster_count, 2);
        assert_eq!(view.summary.file_count, 6);
        assert!(view.summary.modularity > 0.3, "{}", view.summary.modularity);
        let orders = view
            .clusters
            .iter()
            .find(|cluster| {
                cluster
                    .files
                    .iter()
                    .any(|file| file.file.contains("orders"))
            })
            .expect("orders 域");
        assert_eq!(orders.file_count, 3);
        assert_eq!(orders.dominant_group, "crates/a");
        assert!(orders.label.contains("orders"), "{}", orders.label);
        assert!(orders.cohesion > 0.8, "{}", orders.cohesion);
        assert_eq!(orders.coupling, 1);
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].ref_count, 1);
    }

    #[test]
    fn aggregation_preserves_total_weight_and_degree_sums() {
        // 4 节点 4 条边:前两个与后两个各成一组,再看两层折叠后的守恒量。
        let mut edges: BTreeMap<(usize, usize), f64> = BTreeMap::new();
        edges.insert((0, 1), 2.0);
        edges.insert((1, 2), 3.0);
        edges.insert((0, 2), 1.5);
        edges.insert((2, 3), 0.5);
        let base = WeightedGraph::from_undirected(4, &edges);
        assert!((base.total_weight - 7.0).abs() < 1e-9);

        let first = aggregate(&base, &[0, 0, 1, 1], 2);
        assert!(
            (first.total_weight - base.total_weight).abs() < 1e-9,
            "第一层总权翻了:{} vs {}",
            first.total_weight,
            base.total_weight
        );
        let degree_sum: f64 = first.degree.iter().sum();
        assert!(
            (degree_sum - 2.0 * first.total_weight).abs() < 1e-9,
            "第一层度不守恒:{degree_sum} vs {}",
            2.0 * first.total_weight
        );
        assert!((first.self_weight[0] - 2.0).abs() < 1e-9);
        assert!((first.self_weight[1] - 0.5).abs() < 1e-9);

        // 第二层:整体合成一个超节点,所有边都变成自权重,总权仍必须是 7.0。
        let second = aggregate(&first, &[0, 0], 1);
        assert!(
            (second.total_weight - base.total_weight).abs() < 1e-9,
            "第二层总权翻了:{} vs {}",
            second.total_weight,
            base.total_weight
        );
        assert!((second.self_weight[0] - base.total_weight).abs() < 1e-9);
        assert!((second.degree[0] - 2.0 * base.total_weight).abs() < 1e-9);
    }

    #[test]
    fn clustering_is_byte_stable_across_runs() {
        let graph = two_cliques();
        let options = ClusterOptions::default();
        let first = serde_json::to_string(&cluster_view(&graph, &options)).expect("序列化");
        let second = serde_json::to_string(&cluster_view(&graph, &options)).expect("序列化");
        assert_eq!(first, second);
    }

    #[test]
    fn resolution_is_clamped_and_recorded() {
        let graph = two_cliques();
        let low = cluster_view(
            &graph,
            &ClusterOptions {
                resolution: 0.01,
                ..ClusterOptions::default()
            },
        );
        let high = cluster_view(
            &graph,
            &ClusterOptions {
                resolution: 99.0,
                ..ClusterOptions::default()
            },
        );
        assert_eq!(low.summary.resolution, MIN_RESOLUTION);
        assert_eq!(high.summary.resolution, MAX_RESOLUTION);
        // 分辨率越高,域不会变少(同一图上的划分单调细化)。
        assert!(high.clusters.len() >= low.clusters.len());
    }

    #[test]
    fn isolated_files_respect_hide_flag() {
        let mut graph = two_cliques();
        graph.add_node(file("crates/c/src/orphan.rs"));
        let hidden = cluster_view(&graph, &ClusterOptions::default());
        assert_eq!(hidden.summary.isolated_count, 1);
        assert!(
            hidden
                .isolated_files
                .contains(&"crates/c/src/orphan.rs".to_string())
        );
        assert!(hidden.clusters.iter().all(|cluster| cluster.file_count > 1));

        let shown = cluster_view(
            &graph,
            &ClusterOptions {
                hide_isolated: false,
                min_cluster_size: 1,
                ..ClusterOptions::default()
            },
        );
        assert!(shown.clusters.iter().any(|cluster| cluster.file_count == 1));
    }

    #[test]
    fn misplaced_file_needs_stronger_coupling_than_own_group() {
        let mut graph = Graph::new();
        // 业务域在 crates/a,但混进了 crates/b 的一个文件;它只与 a 的文件相连。
        let members = [
            "crates/a/src/orders/mod.rs",
            "crates/a/src/orders/repo.rs",
            "crates/a/src/orders/api.rs",
            "crates/b/src/orders/legacy.rs",
        ];
        for path in members {
            graph.add_node(file(path));
        }
        for index in 0..members.len() {
            for other in index + 1..members.len() {
                graph.add_edge(edge(members[index], members[other]));
                graph.add_edge(edge(members[other], members[index]));
            }
        }
        let view = cluster_view(
            &graph,
            &ClusterOptions {
                min_cluster_size: 2,
                ..ClusterOptions::default()
            },
        );
        let cluster = view.clusters.first().expect("一个域");
        assert_eq!(cluster.dominant_group, "crates/a");
        assert_eq!(cluster.misplaced_count, 1);
        assert_eq!(
            cluster.misplaced_files[0].file,
            "crates/b/src/orders/legacy.rs"
        );
        assert!(
            cluster.misplaced_files[0].to_cluster_weight
                > cluster.misplaced_files[0].to_group_weight
        );
        assert!(!cluster.misplaced_files[0].evidence.is_empty());
    }

    #[test]
    fn heterogeneous_domains_skip_misplacement_diagnosis() {
        // 4 个文件分属 3 个 crate:这是跨 crate 的复合域,不是 4 个放错目录的文件。
        let mut graph = Graph::new();
        let members = [
            "crates/a/src/orders/api.rs",
            "crates/b/src/orders/repo.rs",
            "crates/c/src/orders/model.rs",
            "crates/c/src/orders/mod.rs",
        ];
        for path in members {
            graph.add_node(file(path));
        }
        for index in 0..members.len() {
            for other in index + 1..members.len() {
                graph.add_edge(edge(members[index], members[other]));
                graph.add_edge(edge(members[other], members[index]));
            }
        }
        let view = cluster_view(
            &graph,
            &ClusterOptions {
                min_cluster_size: 1,
                ..ClusterOptions::default()
            },
        );
        let cluster = view.clusters.first().expect("一个复合域");
        assert_eq!(cluster.file_count, 4);
        assert!(cluster.heterogeneous, "{cluster:#?}");
        assert_eq!(cluster.misplaced_count, 0, "复合域不做错位诊断");
    }

    #[test]
    fn file_budget_keeps_counts_and_caps_listing() {
        let mut graph = Graph::new();
        let mut paths = Vec::new();
        for index in 0..30 {
            paths.push(format!("crates/a/src/d{}/f{index}.rs", index % 3));
        }
        for path in &paths {
            graph.add_node(file(path));
        }
        for index in 0..paths.len() {
            for other in index + 1..paths.len() {
                graph.add_edge(edge(&paths[index], &paths[other]));
            }
        }
        let view = cluster_view(
            &graph,
            &ClusterOptions {
                max_files: 5,
                min_cluster_size: 1,
                ..ClusterOptions::default()
            },
        );
        let cluster = view.clusters.first().expect("域");
        assert_eq!(cluster.files_shown, 5);
        assert_eq!(cluster.files.len(), 5);
        assert_eq!(cluster.file_count, 30);
    }

    #[test]
    fn auto_label_skips_generic_segments() {
        let files = vec![
            ("crates/core/src/payments/mod.rs".to_string(), 3.0),
            ("crates/core/src/payments/repo.rs".to_string(), 2.0),
        ];
        let label = auto_label(&files);
        assert!(label.starts_with("payments · "), "{label}");
        assert!(!label.starts_with("crates"), "{label}");
    }

    #[test]
    fn empty_graph_returns_honest_empty_state() {
        let view = cluster_view(&Graph::new(), &ClusterOptions::default());
        assert!(view.clusters.is_empty());
        assert!(view.edges.is_empty());
        assert_eq!(view.summary.file_count, 0);
        assert!(!view.hints.is_empty());
        assert_eq!(view.summary.modularity, 0.0);
    }
}
