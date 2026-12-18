//! Audit Lens 与 Blast Radius 的只读诊断叠加层。

use std::collections::{BTreeMap, HashSet};
#[cfg(feature = "fs")]
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::graph_util::canonical_graph;
use karta_analysis::audit::AuditReport;
#[cfg(feature = "fs")]
use karta_analysis::audit::{AuditOptions, audit};
use karta_analysis::query::{DEFAULT_IMPACT_RELATIONS, ImpactFile, QueryOptions, impact_many};
use karta_index::extract::UnresolvedRef;
use karta_index::manifest::{IndexManifest, LanguageCoverage};
use karta_model::graph::{Graph, NodeId, NodeKind, Relation};
use karta_model::ordered::{OrderedMap, OrderedSet};

/// 可点击的孤立符号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditSymbol {
    /// 节点 ID。
    pub id: NodeId,
    /// 展示名。
    pub label: String,
    /// 节点种类。
    pub kind: NodeKind,
    /// 定义文件。
    pub file: String,
    /// 定义行。
    pub line: u32,
}

/// Audit Lens 的完整数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditOverlay {
    /// 全语言覆盖度，包含 `extracted == 0` 的条目。
    pub coverage: BTreeMap<String, LanguageCoverage>,
    /// **没连上**的引用完整清单(图文件 `dropped`;已解析的不在其中)。
    pub unresolved: Vec<UnresolvedRef>,
    /// 可定位的孤立符号。
    pub isolated_symbols: Vec<AuditSymbol>,
    /// 图与清单警告。
    pub warnings: Vec<String>,
    /// 边精度审计。
    pub audit: AuditReport,
    /// 是否有可审计的源码根。
    pub source_available: bool,
}

/// 完整输出覆盖率、未解析引用与孤立符号，并对现有边执行精度审计。
pub fn audit_overlay(
    graph: &Graph,
    graph_file: &karta_index::store::GraphFile,
    manifest: &IndexManifest,
) -> AuditOverlay {
    let graph = canonical_graph(graph);
    let linked: HashSet<&str> = graph
        .edges()
        .iter()
        .filter(|edge| !matches!(edge.relation, Relation::Contains | Relation::Defines))
        .flat_map(|edge| [edge.src.as_str(), edge.dst.as_str()])
        .collect();
    let mut isolated_symbols: Vec<AuditSymbol> = graph
        .nodes()
        .filter(|node| node.kind != NodeKind::File && !linked.contains(node.id.as_str()))
        .map(|node| AuditSymbol {
            id: node.id.clone(),
            label: node.label.clone(),
            kind: node.kind,
            file: node.file.clone(),
            line: node.line,
        })
        .collect();
    isolated_symbols.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.id.cmp(&right.id))
    });
    // 盲区口径:只报**没能连上**的引用(`dropped`),已解析的不进来。
    let mut unresolved = graph_file.dropped.clone();
    unresolved.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.src.cmp(&right.src))
            .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.qualifier.cmp(&right.qualifier))
    });
    let mut warnings: Vec<String> = graph_file
        .warnings
        .iter()
        .chain(manifest.warnings.iter())
        .cloned()
        .collect();
    warnings.sort();
    warnings.dedup();
    let source_available = cfg!(feature = "fs") && !graph_file.root.is_empty();
    #[cfg(feature = "fs")]
    let mut audit = if source_available {
        audit(
            &graph,
            Path::new(&graph_file.root),
            &AuditOptions::default(),
        )
    } else {
        AuditReport::default()
    };
    #[cfg(not(feature = "fs"))]
    let mut audit = AuditReport::default();
    audit.issues.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.src.cmp(&right.src))
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
            .then_with(|| left.reason.cmp(&right.reason))
    });
    audit.unreadable.sort();
    audit.unreadable.dedup();
    AuditOverlay {
        coverage: manifest.coverage.clone(),
        unresolved,
        isolated_symbols,
        warnings,
        audit,
        source_available,
    }
}

/// 一个按距离分级的波及节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactNode {
    /// 节点 ID。
    pub id: NodeId,
    /// 展示名。
    pub label: String,
    /// 节点种类。
    pub kind: NodeKind,
    /// 定义文件。
    pub file: String,
    /// 定义行。
    pub line: u32,
    /// 0 = 震源，1/2/3 = 直接/间接/传递波及。
    pub depth: usize,
}

/// Blast Radius 叠加层。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactOverlay {
    /// 规范化后的震源。
    pub targets: Vec<NodeId>,
    /// 分级波及节点（按 depth、ID 排序）。
    pub nodes: Vec<ImpactNode>,
    /// 受影响文件汇总。
    pub files: Vec<ImpactFile>,
    /// 是否达到查询预算。
    pub truncated: bool,
}

/// 复用多源影响查询，输出用于跨视图着色的最小节点集合。
pub fn impact_overlay(
    graph: &Graph,
    targets: &[NodeId],
    depth: usize,
    limit: usize,
) -> ImpactOverlay {
    let graph = canonical_graph(graph);
    let mut targets: Vec<NodeId> = targets
        .iter()
        .filter(|target| graph.node(target).is_some())
        .cloned()
        .collect::<OrderedSet<_>>()
        .into_iter()
        .collect();
    targets.sort();
    let impact = impact_many(
        &graph,
        &targets,
        DEFAULT_IMPACT_RELATIONS,
        &QueryOptions {
            depth: depth.clamp(1, 3),
            limit: limit.clamp(1, 500),
            ..QueryOptions::default()
        },
    );
    let mut nodes: OrderedMap<NodeId, ImpactNode> = OrderedMap::new();
    for target in &targets {
        if let Some(node) = graph.node(target) {
            nodes.insert(
                target.clone(),
                ImpactNode {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    kind: node.kind,
                    file: node.file.clone(),
                    line: node.line,
                    depth: 0,
                },
            );
        }
    }
    for site in &impact.sites {
        nodes
            .entry(site.id.clone())
            .and_modify(|node| node.depth = node.depth.min(site.depth))
            .or_insert_with(|| ImpactNode {
                id: site.id.clone(),
                label: site.label.clone(),
                kind: site.kind,
                file: site.node_file.clone(),
                line: site.node_line,
                depth: site.depth,
            });
    }
    let mut nodes: Vec<ImpactNode> = nodes.into_values().collect();
    nodes.sort_by(|left, right| {
        left.depth
            .cmp(&right.depth)
            .then_with(|| left.id.cmp(&right.id))
    });
    let mut files = impact.files;
    files.sort_by(|left, right| {
        right
            .sites
            .cmp(&left.sites)
            .then_with(|| left.file.cmp(&right.file))
    });
    ImpactOverlay {
        targets,
        nodes,
        files,
        truncated: impact.truncated,
    }
}
