//! 文件级依赖双 CSR：稳定文件字典、正反向邻接与原始边回溯。
//!
//! [`FileGraph`] 复用架构视图的依赖展开规则，将源码、HTTP/RPC、事件和表读写
//! 统一压缩为文件对。每个桶保留有序 [`EdgeId`]，因此任何聚合计数都可无损下钻。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use karta_analysis::query::PathEdge;
use karta_model::filter::FilterOptions;
use karta_model::graph::{Edge, Graph, Node, NodeKind, Provenance, Relation};
use karta_model::ordered::{OrderedMap, OrderedSet};

/// 文件字典下标。
pub type FileId = u32;
/// 原始 `Graph::edges()` 下标。
pub type EdgeId = u32;

/// 一对文件之间的紧凑聚合桶；正反向 CSR 使用相同的 src/dst 语义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEdgeBucket {
    /// 来源文件。
    pub src: FileId,
    /// 目标文件。
    pub dst: FileId,
    /// 不同关系种类数。
    pub unique_relations: u32,
    /// 去重后的原始引用边数。
    pub raw_ref_count: u32,
    /// 本桶中最高来源精度。
    pub max_provenance: Provenance,
    /// 紧凑有序的原始边下标，供无损下钻。
    pub edge_ids: Vec<EdgeId>,
}

/// 文件级正向/反向 CSR 共享索引。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileGraph {
    files: Vec<String>,
    out_offsets: Vec<u32>,
    out_csr: Vec<FileEdgeBucket>,
    in_offsets: Vec<u32>,
    in_csr: Vec<FileEdgeBucket>,
}

#[derive(Default)]
struct BucketAccumulator {
    relations: BTreeSet<Relation>,
    edge_ids: BTreeSet<EdgeId>,
    max_provenance: Option<Provenance>,
}

impl BucketAccumulator {
    fn finish(self, src: FileId, dst: FileId) -> FileEdgeBucket {
        let edge_ids: Vec<EdgeId> = self.edge_ids.into_iter().collect();
        FileEdgeBucket {
            src,
            dst,
            unique_relations: u32::try_from(self.relations.len()).unwrap_or(u32::MAX),
            raw_ref_count: u32::try_from(edge_ids.len()).unwrap_or(u32::MAX),
            max_provenance: self.max_provenance.unwrap_or_default(),
            edge_ids,
        }
    }
}

impl FileGraph {
    /// 按文件路径字典序建字典，并把通过过滤器的依赖压入双 CSR。
    pub fn build(graph: &Graph, filters: &FilterOptions) -> Self {
        Self::build_filtered(graph, filters, |_| true)
    }

    /// 与 [`Self::build`] 相同，但只收 `include` 认可的依赖对。
    ///
    /// 架构环分析用它把「代码模块依赖」与 HTTP/事件/共享表等运行期耦合分开，
    /// 同时保留原始 [`Self::build`] 供展示和耦合度计算使用全部通道。
    pub(crate) fn build_filtered<F>(graph: &Graph, filters: &FilterOptions, include: F) -> Self
    where
        F: Fn(&DependencyLink) -> bool,
    {
        let mut files: Vec<String> = graph
            .nodes()
            .filter(|node| node.kind == NodeKind::File && filters.allows_node(node))
            .map(|node| node.file.clone())
            .collect();
        files.sort();
        files.dedup();
        let file_ids: BTreeMap<&str, FileId> = files
            .iter()
            .enumerate()
            .map(|(index, file)| (file.as_str(), index as FileId))
            .collect();
        let mut buckets: BTreeMap<(FileId, FileId), BucketAccumulator> = BTreeMap::new();
        for link in dependency_links(graph, filters) {
            if !include(&link) {
                continue;
            }
            let (Some(&src), Some(&dst)) = (
                file_ids.get(link.src_file.as_str()),
                file_ids.get(link.dst_file.as_str()),
            ) else {
                continue;
            };
            if src == dst {
                continue;
            }
            let bucket = buckets.entry((src, dst)).or_default();
            bucket.relations.insert(link.evidence.relation);
            if bucket.edge_ids.insert(link.edge_id)
                && let Some(edge) = graph.edges().get(link.edge_id as usize)
            {
                bucket.max_provenance = Some(match bucket.max_provenance {
                    Some(current) if current.cap_score() >= edge.provenance.cap_score() => current,
                    _ => edge.provenance,
                });
            }
        }

        let outgoing: Vec<FileEdgeBucket> = buckets
            .into_iter()
            .map(|((src, dst), bucket)| bucket.finish(src, dst))
            .collect();
        let incoming = outgoing.clone();
        let (out_offsets, out_csr) = csr(files.len(), &outgoing, true);
        let (in_offsets, in_csr) = csr(files.len(), &incoming, false);
        Self {
            files,
            out_offsets,
            out_csr,
            in_offsets,
            in_csr,
        }
    }

    /// 字典序文件路径。
    pub fn files(&self) -> &[String] {
        &self.files
    }

    /// 文件路径对应的稳定下标。
    pub fn file_id(&self, path: &str) -> Option<FileId> {
        self.files
            .binary_search_by(|candidate| candidate.as_str().cmp(path))
            .ok()
            .map(|index| index as FileId)
    }

    /// 文件下标对应的路径。
    pub fn file_path(&self, id: FileId) -> Option<&str> {
        self.files.get(id as usize).map(String::as_str)
    }

    /// 来源文件的出边桶。
    pub fn outgoing(&self, src: FileId) -> &[FileEdgeBucket] {
        slice(&self.out_offsets, &self.out_csr, src)
    }

    /// 目标文件的入边桶。
    pub fn incoming(&self, dst: FileId) -> &[FileEdgeBucket] {
        slice(&self.in_offsets, &self.in_csr, dst)
    }

    /// 精确取一对文件的聚合桶。
    pub fn bucket(&self, src: FileId, dst: FileId) -> Option<&FileEdgeBucket> {
        self.outgoing(src).iter().find(|bucket| bucket.dst == dst)
    }

    /// 通过原始 ID 回溯源图边，保留 `(src,dst,relation,file,line,scope,provenance)`。
    pub fn original_edge<'a>(&self, graph: &'a Graph, id: EdgeId) -> Option<&'a Edge> {
        graph.edges().get(id as usize)
    }
}

fn csr(
    file_count: usize,
    buckets: &[FileEdgeBucket],
    outgoing: bool,
) -> (Vec<u32>, Vec<FileEdgeBucket>) {
    let mut grouped: BTreeMap<FileId, Vec<FileEdgeBucket>> = BTreeMap::new();
    for bucket in buckets {
        let key = if outgoing { bucket.src } else { bucket.dst };
        grouped.entry(key).or_default().push(bucket.clone());
    }
    for values in grouped.values_mut() {
        values.sort_by_key(|bucket| if outgoing { bucket.dst } else { bucket.src });
    }
    let mut offsets = Vec::with_capacity(file_count + 1);
    let mut flat = Vec::with_capacity(buckets.len());
    offsets.push(0u32);
    for id in 0..file_count {
        if let Some(values) = grouped.get(&(id as FileId)) {
            flat.extend(values.iter().cloned());
        }
        offsets.push(flat.len() as u32);
    }
    (offsets, flat)
}

fn slice<'a>(offsets: &[u32], values: &'a [FileEdgeBucket], id: FileId) -> &'a [FileEdgeBucket] {
    let index = id as usize;
    let Some(&start) = offsets.get(index) else {
        return &[];
    };
    let Some(&end) = offsets.get(index + 1) else {
        return &[];
    };
    values.get(start as usize..end as usize).unwrap_or(&[])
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

/// 一次依赖扫描的结果。
pub(crate) struct DependencyScan {
    /// 跨文件依赖对（`src_file != dst_file`）。
    pub(crate) links: Vec<DependencyLink>,
    /// 存在文件内依赖（`src_file == dst_file`）的文件。
    ///
    /// 这些自环不进入 `links`（文件对视图里没有意义），但架构视图判断一个容器是否
    /// 「只和自己内部有依赖」时必须算上，否则只含一个源文件的子目录会被误判成孤岛。
    pub(crate) internal_files: OrderedSet<String>,
}

/// 展开 `dir:<path>` 包节点为目录内文件，其它符号映射到其定义文件。
pub(crate) fn dependency_links(graph: &Graph, filters: &FilterOptions) -> Vec<DependencyLink> {
    dependency_scan(graph, filters).links
}

pub(crate) fn dependency_scan(graph: &Graph, filters: &FilterOptions) -> DependencyScan {
    let files: OrderedMap<String, &Node> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File && filters.allows_node(node))
        .map(|node| (node.id.clone(), node))
        .collect();
    let mut package_files: OrderedMap<String, Vec<String>> = OrderedMap::new();
    for edge in graph.edges().iter().filter(|edge| {
        edge.relation == karta_model::graph::Relation::Contains && edge.src.starts_with("dir:")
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
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, EdgeScope, Node};

    #[test]
    fn reverse_csr_and_edge_ids_restore_original_evidence() {
        let nodes = vec![
            Node::file("a.rs"),
            Node::file("b.rs"),
            Node {
                doc: None,
                deprecated: false,
                id: "a.rs::call".into(),
                label: "call".into(),
                kind: NodeKind::Function,
                file: "a.rs".into(),
                line: 1,
                end_line: 4,
                signature: None,
                language: Some("rust".into()),
            },
            Node {
                doc: None,
                deprecated: false,
                id: "b.rs::target".into(),
                label: "target".into(),
                kind: NodeKind::Function,
                file: "b.rs".into(),
                line: 2,
                end_line: 5,
                signature: None,
                language: Some("rust".into()),
            },
        ];
        let edge = Edge {
            src: "a.rs::call".into(),
            dst: "b.rs::target".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("a.rs".into()),
            line: 3,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        };
        let graph = Graph::from_parts(nodes, vec![edge]);
        let index = FileGraph::build(&graph, &FilterOptions::default());
        let a = index.file_id("a.rs").expect("来源文件");
        let b = index.file_id("b.rs").expect("目标文件");
        assert_eq!(index.outgoing(a).len(), 1);
        assert_eq!(index.incoming(b).len(), 1);
        assert_eq!(index.incoming(a).len(), 0);
        let bucket = index.bucket(a, b).expect("文件对桶");
        assert_eq!(bucket.unique_relations, 1);
        assert_eq!(bucket.raw_ref_count, 1);
        assert_eq!(bucket.max_provenance, Provenance::StaticNormalized);
        let original = index
            .original_edge(&graph, bucket.edge_ids[0])
            .expect("原始边");
        assert_eq!(original.src, "a.rs::call");
        assert_eq!(original.dst, "b.rs::target");
        assert_eq!(original.relation, Relation::Calls);
        assert_eq!(original.file.as_deref(), Some("a.rs"));
        assert_eq!(original.line, 3);
        assert_eq!(original.scope, EdgeScope::Production);
        assert_eq!(original.provenance, Provenance::StaticNormalized);
    }
}
