//! 依赖结构矩阵(DSM)：SCC 分块、Lattix/AEAP/ALAP 排序与 Direct/Indirect 稀疏单元格。
//!
//! 默认不内联源码样本；每格保留原始 `EdgeId` 与文件对计数，详情统一走
//! `contributing_view`，避免大矩阵的序列化体积随证据样本膨胀。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::architecture::{ArchNodeKind, is_pure_module_declaration};
use super::cycles::{
    ContainerGraph, MfasBreakEdge, WeightedEdge, cost_factor_milli, counts_as_code_dependency,
};
use super::topology::Topology;
use crate::domain::schema::{DSM_MAX_LIMIT, DsmGranularity};
use crate::domain::shared::file_graph::EdgeId;
use crate::domain::shared::file_graph::{DependencyLink, dependency_links};
use crate::domain::shared::graph_util::canonical_graph;
use crate::domain::shared::graph_util::symbol_counts;
use crate::domain::shared::paths::{file_in_scope, normalize_scope, relative_in_group};
use karta_model::filter::FilterOptions;
use karta_model::graph::{EdgeScope, Graph, Node, NodeKind, Provenance};
use karta_model::hierarchy::{group_of, label_of_group};
use karta_model::ordered::{OrderedMap, OrderedSet};

/// 行列排序策略。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DsmSequencing {
    /// Lattix 风格 SCC 分区 + 缩点拓扑排序。
    #[default]
    ComponentPartition,
    /// AEAP：被依赖的底座尽量沉底。
    AeapBanding,
    /// ALAP：被依赖的底座尽量靠前。
    AlapBanding,
}

/// 单元格方向与可达性语义。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DsmDirection {
    /// 列项直接使用行项。
    ColUsesRow,
    /// 行项直接使用列项。
    #[default]
    RowUsesCol,
    /// 两个方向直接或经传递闭包互相可达。
    Mutual,
    /// 仅经多跳传递闭包可达，没有伪造直接引用。
    IndirectReachable,
}

/// DSM 投影选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DsmOptions {
    /// 降噪与关系过滤。
    pub filters: FilterOptions,
    /// 包、分组、目录或文件矩阵。
    pub granularity: DsmGranularity,
    /// 最大行列数;`0` 表示全部(受 [`DSM_MAX_LIMIT`] 封顶)。
    pub limit: usize,
    /// 可选作用域目录前缀。
    pub scope: Option<String>,
    /// Lattix/AEAP/ALAP 行列排序。
    pub sequencing: DsmSequencing,
    /// 是否补充传递闭包可达格。
    pub indirect: bool,
}

impl Default for DsmOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions::default(),
            granularity: DsmGranularity::Group,
            limit: 0,
            scope: None,
            sequencing: DsmSequencing::ComponentPartition,
            indirect: false,
        }
    }
}

/// 矩阵行/列共享的有序项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DsmItem {
    pub id: String,
    pub label: String,
    pub path: String,
    pub kind: ArchNodeKind,
    pub file_count: usize,
    pub symbol_count: usize,
    pub loc: u64,
    pub scc_id: Option<usize>,
    pub topo_layer: usize,
    pub is_cycle: bool,
}

/// 稀疏矩阵单元格。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DsmCell {
    /// 起点项下标(行)。
    pub row: usize,
    /// 终点项下标(列)。
    pub column: usize,
    /// 去重后的直接引用数；间接格为 0。
    pub count: usize,
    /// 是否位于循环 SCC 内。
    pub is_cycle: bool,
    /// 是否落在右上三角;纯模块声明与间接格不算违例。
    pub in_upper_triangle: bool,
    /// 方向/互依/间接可达语义。
    pub uses_direction: DsmDirection,
    /// 是否为 MFAS 推荐拆环格。
    pub mfas_recommended: bool,
    /// 不同有向文件对数。
    pub unique_file_pairs: usize,
    /// 直接证据的最高来源精度。
    pub max_provenance: Provenance,
    /// 无损下钻使用的原始边 ID；间接格为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_ids: Vec<EdgeId>,
}

/// 主对角线上的循环块,`end` 为开区间。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DsmCycleBlock {
    pub scc_id: usize,
    pub start: usize,
    pub end: usize,
    pub items: Vec<String>,
}

/// 虚拟化 DSM 所需的全部稀疏数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DsmView {
    pub items: Vec<DsmItem>,
    pub cells: Vec<DsmCell>,
    pub cycle_blocks: Vec<DsmCycleBlock>,
    pub truncated: bool,
    #[serde(default)]
    pub total_items: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// 实际排序模式。
    pub sequencing: DsmSequencing,
    /// 是否包含传递闭包。
    pub indirect: bool,
    /// 供单元格角标与局部拓扑共用的拆环建议。
    pub mfas_edges: Vec<MfasBreakEdge>,
}

#[derive(Default)]
struct CellAccumulator {
    seen: BTreeSet<EdgeId>,
    file_pairs: BTreeSet<(String, String)>,
    code_file_pairs: BTreeSet<(String, String)>,
    pair_costs: BTreeMap<(String, String), u64>,
    max_provenance: Option<Provenance>,
    /// 是否含参与环判定的编译期代码依赖。
    has_code_edge: bool,
}

impl CellAccumulator {
    fn add(&mut self, link: &DependencyLink, graph: &Graph, pure_declaration: bool) {
        if !self.seen.insert(link.edge_id) {
            return;
        }
        let pair = (link.src_file.clone(), link.dst_file.clone());
        self.file_pairs.insert(pair.clone());
        let edge = graph.edges().get(link.edge_id as usize);
        let scope = edge.map_or(EdgeScope::Production, |edge| edge.scope);
        if !pure_declaration && counts_as_code_dependency(link.evidence.relation, scope) {
            self.has_code_edge = true;
            self.code_file_pairs.insert(pair.clone());
            let cost = cost_factor_milli(scope, link.evidence.relation);
            self.pair_costs
                .entry(pair)
                .and_modify(|current| *current = (*current).max(cost))
                .or_insert(cost);
        }
        if let Some(edge) = edge {
            self.max_provenance = Some(match self.max_provenance {
                Some(current) if current.cap_score() >= edge.provenance.cap_score() => current,
                _ => edge.provenance,
            });
        }
    }

    fn weight(&self) -> u64 {
        self.pair_costs
            .values()
            .fold(0u64, |total, cost| total.saturating_add(*cost))
    }
}

/// 一行/一列的分桶累计,`file_to_item` 与它是唯一真值来源。
struct Bucket {
    id: String,
    label: String,
    path: String,
    kind: ArchNodeKind,
    file_count: usize,
    symbol_count: usize,
    loc: u64,
    degree: usize,
}

/// 计算 DSM；缩点拓扑反转后，默认无环 src→dst 全落在左下三角。
pub fn dsm_view(graph: &Graph, options: &DsmOptions) -> DsmView {
    let canonical = canonical_graph(graph);
    let graph = &canonical;
    let filters = &options.filters;
    let scope = normalize_scope(options.scope.as_deref());
    let scope_ref = scope.as_deref();
    let links: Vec<DependencyLink> = dependency_links(graph, filters)
        .into_iter()
        .filter(|link| {
            file_in_scope(&link.src_file, scope_ref) && file_in_scope(&link.dst_file, scope_ref)
        })
        .collect();
    let symbol_counts = symbol_counts(graph, filters);
    let files: Vec<Node> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File && filters.allows_node(node))
        .filter(|node| file_in_scope(&node.file, scope_ref))
        .cloned()
        .collect();
    let limit = if options.limit == 0 {
        DSM_MAX_LIMIT
    } else {
        options.limit.clamp(1, DSM_MAX_LIMIT)
    };
    let degree = link_degree(&links);
    let (mut buckets, file_to_item) = buckets(
        &files,
        &symbol_counts,
        &degree,
        options.granularity,
        scope_ref,
    );
    let total_items = buckets.len();
    let truncated = total_items > limit;
    buckets.sort_by(|left, right| {
        right
            .degree
            .cmp(&left.degree)
            .then_with(|| left.path.cmp(&right.path))
    });
    buckets.truncate(limit);
    let mut items: Vec<DsmItem> = buckets
        .into_iter()
        .map(|bucket| DsmItem {
            id: bucket.id,
            label: bucket.label,
            path: bucket.path,
            kind: bucket.kind,
            file_count: bucket.file_count,
            symbol_count: bucket.symbol_count,
            loc: bucket.loc,
            scc_id: None,
            topo_layer: 0,
            is_cycle: false,
        })
        .collect();
    let selected_items: OrderedSet<String> = items.iter().map(|item| item.id.clone()).collect();
    let mut adjacency: OrderedMap<String, OrderedSet<String>> = items
        .iter()
        .map(|item| (item.id.clone(), OrderedSet::new()))
        .collect();
    // 展示/传递闭包含全部非纯依赖；SCC 环块、红格、MFAS 与分层排序只用编译期代码通道。
    let mut code_adjacency = adjacency.clone();
    let mut cells: OrderedMap<(String, String), CellAccumulator> = OrderedMap::new();
    for link in links {
        let (Some(src), Some(dst)) = (
            file_to_item.get(&link.src_file),
            file_to_item.get(&link.dst_file),
        ) else {
            continue;
        };
        if src == dst || !selected_items.contains(src) || !selected_items.contains(dst) {
            continue;
        }
        let pure_declaration = is_pure_module_declaration(&link);
        if !pure_declaration {
            adjacency
                .entry(src.clone())
                .or_default()
                .insert(dst.clone());
            if graph
                .edges()
                .get(link.edge_id as usize)
                .is_some_and(|edge| counts_as_code_dependency(link.evidence.relation, edge.scope))
            {
                code_adjacency
                    .entry(src.clone())
                    .or_default()
                    .insert(dst.clone());
            }
        }
        cells
            .entry((src.clone(), dst.clone()))
            .or_default()
            .add(&link, graph, pure_declaration);
    }

    let topology = Topology::build(&code_adjacency);
    let component_of = topology.component_of.clone();
    let component_order: Vec<usize> = match options.sequencing {
        DsmSequencing::AeapBanding => topology.order.clone(),
        DsmSequencing::ComponentPartition | DsmSequencing::AlapBanding => {
            topology.order.iter().rev().copied().collect()
        }
    };
    let mut ordered_ids = Vec::with_capacity(items.len());
    let mut cycle_blocks = Vec::new();
    for component_index in component_order {
        let Some(members) = topology.components.get(component_index) else {
            continue;
        };
        let start = ordered_ids.len();
        ordered_ids.extend(members.iter().cloned());
        if members.first().is_some_and(|id| topology.has_cycle(id)) {
            cycle_blocks.push(DsmCycleBlock {
                scc_id: component_index,
                start,
                end: ordered_ids.len(),
                items: members.clone(),
            });
        }
    }
    let present: OrderedSet<String> = ordered_ids.iter().cloned().collect();
    ordered_ids.extend(
        items
            .iter()
            .map(|item| item.id.clone())
            .filter(|id| !present.contains(id)),
    );
    let positions: OrderedMap<String, usize> = ordered_ids
        .iter()
        .enumerate()
        .map(|(index, id)| (id.clone(), index))
        .collect();
    for item in &mut items {
        item.scc_id = component_of.get(&item.id).copied();
        item.topo_layer = topology.layer(&item.id);
        item.is_cycle = topology.has_cycle(&item.id);
    }
    items.sort_by_key(|item| positions.get(&item.id).copied().unwrap_or(usize::MAX));

    let weighted_edges: Vec<WeightedEdge> = cells
        .iter()
        .filter(|(_, accumulator)| accumulator.has_code_edge)
        .map(|((src, dst), accumulator)| {
            WeightedEdge::new(
                src.clone(),
                dst.clone(),
                u32::try_from(accumulator.code_file_pairs.len()).unwrap_or(u32::MAX),
                accumulator.weight(),
            )
        })
        .collect();
    let container_graph = ContainerGraph::new(ordered_ids.iter().cloned(), weighted_edges);
    let mfas_edges = container_graph.minimum_feedback_arc_set();

    let mut sparse_cells: Vec<DsmCell> = cells
        .into_iter()
        .filter_map(|((src, dst), accumulator)| {
            let row = positions.get(&src).copied()?;
            let column = positions.get(&dst).copied()?;
            let count = accumulator.seen.len();
            let mfas_recommended = mfas_edges
                .binary_search_by(|candidate| {
                    (candidate.src.as_str(), candidate.dst.as_str())
                        .cmp(&(src.as_str(), dst.as_str()))
                })
                .is_ok();
            Some(DsmCell {
                row,
                column,
                count,
                is_cycle: topology.is_feedback_cycle(&src, &dst),
                in_upper_triangle: row < column && accumulator.has_code_edge,
                uses_direction: DsmDirection::RowUsesCol,
                mfas_recommended,
                unique_file_pairs: accumulator.file_pairs.len(),
                max_provenance: accumulator.max_provenance.unwrap_or_default(),
                evidence_ids: accumulator.seen.into_iter().collect(),
            })
        })
        .collect();

    let reachable = if options.indirect {
        transitive_reachability(&ordered_ids, &adjacency)
    } else {
        BTreeMap::new()
    };
    if options.indirect {
        let direct: BTreeSet<(usize, usize)> = sparse_cells
            .iter()
            .map(|cell| (cell.row, cell.column))
            .collect();
        for src in &ordered_ids {
            for dst in &ordered_ids {
                if src == dst || !reachable.get(src).is_some_and(|seen| seen.contains(dst)) {
                    continue;
                }
                let (Some(&row), Some(&column)) = (positions.get(src), positions.get(dst)) else {
                    continue;
                };
                if direct.contains(&(row, column)) {
                    continue;
                }
                let same_component = component_of.get(src) == component_of.get(dst);
                sparse_cells.push(DsmCell {
                    row,
                    column,
                    count: 0,
                    is_cycle: same_component && topology.has_cycle(src),
                    in_upper_triangle: false,
                    uses_direction: DsmDirection::IndirectReachable,
                    mfas_recommended: false,
                    unique_file_pairs: 0,
                    max_provenance: Provenance::StaticNormalized,
                    evidence_ids: Vec::new(),
                });
            }
        }
        let positions_to_id: BTreeMap<usize, &String> = positions
            .iter()
            .map(|(id, position)| (*position, id))
            .collect();
        for cell in &mut sparse_cells {
            let (Some(src), Some(dst)) = (
                positions_to_id.get(&cell.row),
                positions_to_id.get(&cell.column),
            ) else {
                continue;
            };
            if reachable.get(*src).is_some_and(|seen| seen.contains(*dst))
                && reachable.get(*dst).is_some_and(|seen| seen.contains(*src))
            {
                cell.uses_direction = DsmDirection::Mutual;
            }
        }
    }
    // Direct 模式下互依也明确标出，保持与 Indirect 模式一致的方向语义。
    let direct_positions: BTreeSet<(usize, usize)> = sparse_cells
        .iter()
        .filter(|cell| cell.uses_direction != DsmDirection::IndirectReachable)
        .map(|cell| (cell.row, cell.column))
        .collect();
    for cell in &mut sparse_cells {
        if cell.uses_direction != DsmDirection::IndirectReachable
            && direct_positions.contains(&(cell.column, cell.row))
        {
            cell.uses_direction = DsmDirection::Mutual;
        }
    }
    sparse_cells.sort_by(|left, right| {
        left.row
            .cmp(&right.row)
            .then_with(|| left.column.cmp(&right.column))
    });
    DsmView {
        items,
        cells: sparse_cells,
        cycle_blocks,
        truncated,
        total_items,
        scope,
        sequencing: options.sequencing,
        indirect: options.indirect,
        mfas_edges,
    }
}

fn transitive_reachability(
    ids: &[String],
    adjacency: &OrderedMap<String, OrderedSet<String>>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut result = BTreeMap::new();
    for id in ids {
        let mut seen = BTreeSet::new();
        let mut queue = VecDeque::from([id.clone()]);
        while let Some(current) = queue.pop_front() {
            for next in adjacency.get(&current).into_iter().flatten() {
                if seen.insert(next.clone()) {
                    queue.push_back(next.clone());
                }
            }
        }
        result.insert(id.clone(), seen);
    }
    result
}

fn link_degree(links: &[DependencyLink]) -> OrderedMap<String, usize> {
    let mut degree: OrderedMap<String, usize> = OrderedMap::new();
    for link in links {
        *degree.entry(link.src_file.clone()).or_default() += 1;
        *degree.entry(link.dst_file.clone()).or_default() += 1;
    }
    degree
}

fn buckets(
    files: &[Node],
    symbol_counts: &OrderedMap<String, usize>,
    degree: &OrderedMap<String, usize>,
    granularity: DsmGranularity,
    scope: Option<&str>,
) -> (Vec<Bucket>, OrderedMap<String, String>) {
    let mut by_id: OrderedMap<String, Bucket> = OrderedMap::new();
    let mut file_to_item: OrderedMap<String, String> = OrderedMap::new();
    for file in files {
        let (id, kind, path, label) = bucket_of(file, granularity, scope);
        let bucket = by_id.entry(id.clone()).or_insert_with(|| Bucket {
            id: id.clone(),
            label,
            path,
            kind,
            file_count: 0,
            symbol_count: 0,
            loc: 0,
            degree: 0,
        });
        bucket.file_count += 1;
        bucket.symbol_count += symbol_counts.get(&file.file).copied().unwrap_or(0);
        bucket.loc += u64::from(file.end_line);
        bucket.degree += degree.get(&file.file).copied().unwrap_or(0);
        file_to_item.insert(file.file.clone(), id);
    }
    (by_id.into_values().collect(), file_to_item)
}

fn bucket_of(
    file: &Node,
    granularity: DsmGranularity,
    scope: Option<&str>,
) -> (String, ArchNodeKind, String, String) {
    let path = file.file.as_str();
    if granularity == DsmGranularity::File {
        return (
            file.id.clone(),
            ArchNodeKind::File,
            path.to_string(),
            file.label.clone(),
        );
    }
    if granularity == DsmGranularity::Package && scope.is_none() {
        let group = group_of(path);
        return (
            format!("pkg:{group}"),
            ArchNodeKind::Group,
            group.clone(),
            label_of_group(&group),
        );
    }
    if let Some(scope) = scope {
        let relative = relative_in_group(scope, path);
        return match relative.split_once('/') {
            Some((segment, _)) => {
                let directory = format!("{scope}/{segment}");
                (
                    format!("dir:{directory}"),
                    ArchNodeKind::Directory,
                    directory,
                    segment.to_string(),
                )
            }
            None => (
                file.id.clone(),
                ArchNodeKind::File,
                path.to_string(),
                file.label.clone(),
            ),
        };
    }
    match granularity {
        DsmGranularity::Package | DsmGranularity::Group => {
            let group = group_of(path);
            (
                format!("group:{group}"),
                ArchNodeKind::Group,
                group.clone(),
                label_of_group(&group),
            )
        }
        DsmGranularity::Directory => match path.rsplit_once('/') {
            Some((parent, _)) => (
                format!("dir:{parent}"),
                ArchNodeKind::Directory,
                parent.to_string(),
                last_segment(parent),
            ),
            None => (
                file.id.clone(),
                ArchNodeKind::File,
                path.to_string(),
                file.label.clone(),
            ),
        },
        DsmGranularity::File => unreachable!(),
    }
}

fn last_segment(path: &str) -> String {
    path.rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .unwrap_or(path)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, Node, Relation};

    fn graph_with_cycle() -> Graph {
        let nodes = vec![Node::file("a.ts"), Node::file("b.ts"), Node::file("c.ts")];
        let edges = [("a.ts", "b.ts"), ("b.ts", "c.ts"), ("c.ts", "a.ts")]
            .into_iter()
            .map(|(src, dst)| Edge {
                src: format!("file:{src}"),
                dst: format!("file:{dst}"),
                relation: Relation::Imports,
                confidence: Confidence::Extracted,
                file: Some(src.into()),
                line: 1,
                scope: EdgeScope::Production,
                provenance: Provenance::StaticNormalized,
            })
            .collect();
        Graph::from_parts(nodes, edges)
    }

    #[test]
    fn indirect_cells_mark_mutual_without_fake_evidence() {
        let view = dsm_view(
            &graph_with_cycle(),
            &DsmOptions {
                granularity: DsmGranularity::File,
                indirect: true,
                ..DsmOptions::default()
            },
        );
        assert!(view.cells.len() >= 6);
        assert!(
            view.cells
                .iter()
                .all(|cell| cell.uses_direction == DsmDirection::Mutual)
        );
        assert!(
            view.cells
                .iter()
                .filter(|cell| cell.count == 0)
                .all(|cell| cell.evidence_ids.is_empty())
        );
    }

    #[test]
    fn direct_cells_expose_edge_ids_and_mfas() {
        let view = dsm_view(
            &graph_with_cycle(),
            &DsmOptions {
                granularity: DsmGranularity::File,
                ..DsmOptions::default()
            },
        );
        assert!(view.cells.iter().all(|cell| !cell.evidence_ids.is_empty()));
        assert!(view.cells.iter().any(|cell| cell.mfas_recommended));
    }

    #[test]
    fn aeap_sinks_dependencies_to_bottom_and_alap_to_front() {
        let graph = Graph::from_parts(
            vec![Node::file("a.ts"), Node::file("b.ts")],
            vec![Edge {
                src: "file:a.ts".into(),
                dst: "file:b.ts".into(),
                relation: Relation::Imports,
                confidence: Confidence::Extracted,
                file: Some("a.ts".into()),
                line: 1,
                scope: EdgeScope::Production,
                provenance: Provenance::StaticNormalized,
            }],
        );
        for (sequencing, sink_after_source) in [
            (DsmSequencing::AeapBanding, true),
            (DsmSequencing::AlapBanding, false),
        ] {
            let view = dsm_view(
                &graph,
                &DsmOptions {
                    granularity: DsmGranularity::File,
                    sequencing,
                    ..DsmOptions::default()
                },
            );
            let position = |id: &str| {
                view.items
                    .iter()
                    .position(|item| item.id == id)
                    .expect("矩阵项")
            };
            assert_eq!(
                position("file:b.ts") > position("file:a.ts"),
                sink_after_source
            );
        }
    }
}
