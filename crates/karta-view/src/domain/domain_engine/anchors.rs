//! 表写入、HTTP/RPC/MCP 契约与事件发布锚点提取。
//!
//! 锚点只读取规范节点及真实边，不做源码读盘。同一业务根、共享文件、直接调用链
//! 或显式配置锚点会通过确定性的并查集合并；`SubscribesEvent` 永远不会成为种子。

use std::collections::{BTreeMap, BTreeSet};

use karta_model::graph::{EdgeScope, Graph, NodeKind, Relation};

use super::types::{AffinityData, AnchorGroup};
use crate::domain::shared::arch_spec::ArchSpec;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum AnchorKind {
    Table,
    Http,
    Rpc,
    Mcp,
    Event,
}

impl AnchorKind {
    fn label(&self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Http => "http",
            Self::Rpc => "rpc",
            Self::Mcp => "mcp",
            Self::Event => "event",
        }
    }
}

#[derive(Debug, Clone)]
struct RawAnchor {
    root: String,
    kind: AnchorKind,
    resource: String,
    files: BTreeSet<usize>,
    explicit_domain: Option<String>,
}

type GroupedAnchor = (String, BTreeSet<usize>, BTreeSet<String>, Option<String>);

/// 提取并合并互斥锚点群。
pub(crate) fn extract_anchor_groups(
    graph: &Graph,
    data: &AffinityData,
    spec: Option<&ArchSpec>,
) -> Vec<AnchorGroup> {
    let file_ids: BTreeMap<&str, usize> = data
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| (file.as_str(), index))
        .collect();
    let mut raw = Vec::new();
    for node in graph.nodes().filter(|node| node.kind.is_canonical()) {
        match node.kind {
            NodeKind::DbTable => {
                let files =
                    incoming_files(graph, &node.id, Relation::WritesTable, false, &file_ids);
                if !files.is_empty() {
                    let table = node.id.strip_prefix("table:").unwrap_or(&node.id);
                    raw.push(raw_anchor(
                        AnchorKind::Table,
                        table,
                        table_root(table),
                        files,
                    ));
                }
            }
            NodeKind::ApiEndpoint => {
                let files = incoming_files(graph, &node.id, Relation::HandledBy, true, &file_ids);
                if files.is_empty() {
                    continue;
                }
                if let Some(path) = node.id.strip_prefix("endpoint:http:") {
                    let path = path.split_once(':').map(|(_, path)| path).unwrap_or(path);
                    if let Some(root) = route_root(path) {
                        raw.push(raw_anchor(AnchorKind::Http, path, root, files));
                    }
                } else if let Some(target) = node.id.strip_prefix("endpoint:rpc:") {
                    let service = target.split('/').next().unwrap_or(target);
                    if let Some(root) = service_root(service) {
                        raw.push(raw_anchor(AnchorKind::Rpc, service, root, files));
                    }
                } else if let Some(tool) = node.id.strip_prefix("endpoint:mcp:")
                    && let Some(root) = prefixed_root(tool)
                {
                    raw.push(raw_anchor(AnchorKind::Mcp, tool, root, files));
                }
            }
            NodeKind::EventChannel => {
                let files =
                    incoming_files(graph, &node.id, Relation::PublishesEvent, false, &file_ids);
                if files.is_empty() {
                    continue;
                }
                let topic = node
                    .id
                    .strip_prefix("event:")
                    .and_then(|id| id.split_once(':').map(|(_, topic)| topic))
                    .unwrap_or(&node.id);
                if let Some(root) = prefixed_root(topic) {
                    raw.push(raw_anchor(AnchorKind::Event, topic, root, files));
                }
            }
            _ => {}
        }
    }
    if let Some(spec) = spec {
        for anchor in &mut raw {
            anchor.explicit_domain = explicit_domain(anchor, spec);
        }
    }
    merge_anchors(graph, raw, &file_ids)
}

fn raw_anchor(kind: AnchorKind, resource: &str, root: String, files: BTreeSet<usize>) -> RawAnchor {
    RawAnchor {
        root,
        kind,
        resource: resource.to_string(),
        files,
        explicit_domain: None,
    }
}

/// `source=false` 取边起点文件（写表/发布），`source=true` 取处理方目标文件。
fn incoming_files(
    graph: &Graph,
    target: &str,
    relation: Relation,
    target_file: bool,
    file_ids: &BTreeMap<&str, usize>,
) -> BTreeSet<usize> {
    let mut files = BTreeSet::new();
    for edge in graph.edges().iter().filter(|edge| {
        let endpoint_matches = if target_file {
            edge.src == target
        } else {
            edge.dst == target
        };
        endpoint_matches && edge.relation == relation && edge.scope == EdgeScope::Production
    }) {
        let endpoint = if target_file { &edge.dst } else { &edge.src };
        // HandledBy 的起点才是规范端点，目标文件从边目标节点取；其它关系取源节点。
        let file = if target_file {
            graph.node(endpoint).map(|node| node.file.as_str())
        } else {
            graph
                .node(endpoint)
                .map(|node| node.file.as_str())
                .or(edge.file.as_deref())
        };
        if let Some(id) = file.and_then(|file| file_ids.get(file)).copied() {
            files.insert(id);
        }
    }
    files
}

fn explicit_domain(anchor: &RawAnchor, spec: &ArchSpec) -> Option<String> {
    for domain in &spec.domains {
        let matched = match anchor.kind {
            AnchorKind::Table => domain.anchors.tables.iter().any(|table| {
                let table = table.trim().trim_start_matches("table:");
                table == anchor.resource || table_root(table) == anchor.root
            }),
            AnchorKind::Http => domain
                .anchors
                .route_prefixes
                .iter()
                .any(|prefix| path_prefix_matches(prefix, &anchor.resource)),
            AnchorKind::Event => domain
                .anchors
                .topics
                .iter()
                .any(|topic| anchor.resource.starts_with(topic.trim())),
            AnchorKind::Rpc | AnchorKind::Mcp => domain.id == anchor.root,
        };
        if matched {
            return Some(domain.id.clone());
        }
    }
    None
}

fn path_prefix_matches(prefix: &str, path: &str) -> bool {
    let prefix = format!("/{}", prefix.trim().trim_matches('/'));
    let path = format!("/{}", path.trim().trim_matches('/'));
    path == prefix
        || path
            .strip_prefix(&prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn merge_anchors(
    graph: &Graph,
    raw: Vec<RawAnchor>,
    file_ids: &BTreeMap<&str, usize>,
) -> Vec<AnchorGroup> {
    let mut parent: Vec<usize> = (0..raw.len()).collect();
    for left in 0..raw.len() {
        for right in left + 1..raw.len() {
            let overlaps = raw[left]
                .files
                .iter()
                .any(|file| raw[right].files.contains(file));
            let same_explicit = raw[left].explicit_domain.is_some()
                && raw[left].explicit_domain == raw[right].explicit_domain;
            if raw[left].root == raw[right].root || overlaps || same_explicit {
                union(&mut parent, left, right);
            }
        }
    }
    // 直接 Calls 链合并不同资产群；订阅边和其它弱关系不参与。
    let mut owners: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for (index, anchor) in raw.iter().enumerate() {
        for file in &anchor.files {
            owners.entry(*file).or_default().insert(index);
        }
    }
    for edge in graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Calls && edge.scope == EdgeScope::Production)
    {
        let src = graph
            .node(&edge.src)
            .and_then(|node| file_ids.get(node.file.as_str()))
            .copied();
        let dst = graph
            .node(&edge.dst)
            .and_then(|node| file_ids.get(node.file.as_str()))
            .copied();
        if let (Some(src), Some(dst)) = (src, dst)
            && let (Some(left), Some(right)) = (owners.get(&src), owners.get(&dst))
        {
            for left in left {
                for right in right {
                    union(&mut parent, *left, *right);
                }
            }
        }
    }

    let mut grouped: BTreeMap<usize, GroupedAnchor> = BTreeMap::new();
    for (index, anchor) in raw.into_iter().enumerate() {
        let root = find(&mut parent, index);
        let entry = grouped.entry(root).or_insert_with(|| {
            (
                anchor.root.clone(),
                BTreeSet::new(),
                BTreeSet::new(),
                anchor.explicit_domain.clone(),
            )
        });
        if anchor.root < entry.0 {
            entry.0 = anchor.root.clone();
        }
        entry.1.extend(anchor.files);
        entry
            .2
            .insert(format!("{}:{}", anchor.kind.label(), anchor.resource));
        if entry.3.is_none() {
            entry.3 = anchor.explicit_domain;
        }
    }
    let mut result: Vec<AnchorGroup> = grouped
        .into_values()
        .filter(|(_, files, _, _)| !files.is_empty())
        .map(|(root, files, evidence, explicit_domain)| AnchorGroup {
            id: explicit_domain.clone().unwrap_or_else(|| root.clone()),
            label: root,
            files,
            evidence,
            explicit_domain,
        })
        .collect();
    result.sort_by(|left, right| left.id.cmp(&right.id));
    result
}

fn find(parent: &mut [usize], value: usize) -> usize {
    let mut root = value;
    while parent.get(root).copied().unwrap_or(root) != root {
        root = parent[root];
    }
    let mut current = value;
    while current != root {
        let next = parent[current];
        parent[current] = root;
        current = next;
    }
    root
}

fn union(parent: &mut [usize], left: usize, right: usize) {
    let left = find(parent, left);
    let right = find(parent, right);
    if left != right {
        let (low, high) = if left < right {
            (left, right)
        } else {
            (right, left)
        };
        parent[high] = low;
    }
}

fn table_root(table: &str) -> String {
    let first = table
        .trim()
        .trim_start_matches("table:")
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .next()
        .unwrap_or(table)
        .split('_')
        .next()
        .unwrap_or(table);
    singularize(first)
}

fn route_root(path: &str) -> Option<String> {
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        let lower = segment.to_ascii_lowercase();
        if matches!(lower.as_str(), "api" | "internal" | "rest")
            || (lower.starts_with('v') && lower[1..].chars().all(|c| c.is_ascii_digit()))
            || segment.starts_with('{')
            || segment.starts_with(':')
        {
            continue;
        }
        return Some(singularize(segment));
    }
    None
}

fn service_root(service: &str) -> Option<String> {
    let service = service.rsplit('.').next().unwrap_or(service);
    let service = service
        .strip_suffix("Service")
        .or_else(|| service.strip_suffix("service"))
        .unwrap_or(service);
    prefixed_root(service)
}

fn prefixed_root(raw: &str) -> Option<String> {
    let prefix = raw
        .split(['.', '/', ':', '_', '-', ' ', '{'])
        .next()
        .unwrap_or(raw)
        .trim();
    if prefix.is_empty() {
        None
    } else {
        Some(singularize(prefix))
    }
}

fn singularize(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.ends_with("ies") && lower.len() > 3 {
        format!("{}y", &lower[..lower.len() - 3])
    } else if lower.ends_with('s') && !lower.ends_with("ss") && lower.len() > 1 {
        lower[..lower.len() - 1].to_string()
    } else {
        lower
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::domain_engine::weights::build_structural_affinity;
    use karta_model::graph::{Confidence, Edge, Node, Provenance};

    fn canonical(id: &str, kind: NodeKind) -> Node {
        Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: id.into(),
            kind,
            file: String::new(),
            line: 0,
            end_line: 0,
            signature: None,
            language: None,
        }
    }

    fn asset_edge(src: &str, dst: &str, relation: Relation, file: &str) -> Edge {
        Edge {
            src: src.into(),
            dst: dst.into(),
            relation,
            confidence: Confidence::Extracted,
            file: Some(file.into()),
            line: 3,
            scope: EdgeScope::Production,
            provenance: Provenance::ContractAnchored,
        }
    }

    #[test]
    fn write_route_and_event_publish_bind_but_subscribe_does_not() {
        let mut graph = Graph::new();
        for file in ["order.rs", "handler.rs", "publisher.rs", "subscriber.rs"] {
            graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("{file}::run"),
                label: "run".into(),
                kind: NodeKind::Function,
                file: file.into(),
                line: 1,
                end_line: 2,
                signature: None,
                language: Some("rust".into()),
            });
        }
        graph.add_node(canonical("table:order_items", NodeKind::DbTable));
        graph.add_node(canonical(
            "endpoint:http:GET:/api/v1/orders/{id}",
            NodeKind::ApiEndpoint,
        ));
        graph.add_node(canonical(
            "event:kafka:order.created",
            NodeKind::EventChannel,
        ));
        graph.add_edge(asset_edge(
            "order.rs::run",
            "table:order_items",
            Relation::WritesTable,
            "order.rs",
        ));
        graph.add_edge(asset_edge(
            "endpoint:http:GET:/api/v1/orders/{id}",
            "handler.rs::run",
            Relation::HandledBy,
            "handler.rs",
        ));
        graph.add_edge(asset_edge(
            "publisher.rs::run",
            "event:kafka:order.created",
            Relation::PublishesEvent,
            "publisher.rs",
        ));
        graph.add_edge(asset_edge(
            "event:kafka:order.created",
            "subscriber.rs::run",
            Relation::SubscribesEvent,
            "subscriber.rs",
        ));
        let data = build_structural_affinity(&graph, 1.0);
        let groups = extract_anchor_groups(&graph, &data, None);
        assert_eq!(groups.len(), 1, "{groups:?}");
        let files: BTreeSet<&str> = groups[0]
            .files
            .iter()
            .map(|index| data.files[*index].as_str())
            .collect();
        assert!(files.contains("order.rs"));
        assert!(files.contains("handler.rs"));
        assert!(files.contains("publisher.rs"));
        assert!(!files.contains("subscriber.rs"));
    }
}
