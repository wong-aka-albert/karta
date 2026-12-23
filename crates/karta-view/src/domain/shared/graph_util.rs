//! 视图共享的规范化图构造：节点/边稳定排序，供各视图独立复用。

use karta_model::filter::FilterOptions;
use karta_model::graph::{Graph, Node, NodeKind};
use karta_model::ordered::OrderedMap;

pub(crate) fn canonical_graph(graph: &Graph) -> Graph {
    let mut nodes: Vec<Node> = graph.nodes().cloned().collect();
    nodes.sort_by(|left, right| left.id.cmp(&right.id));
    let mut edges = graph.edges().to_vec();
    edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.confidence.cmp(&right.confidence))
            .then_with(|| left.scope.cmp(&right.scope))
            .then_with(|| left.provenance.cmp(&right.provenance))
    });
    let mut canonical = Graph::from_parts(nodes, edges);
    canonical.set_hierarchy(graph.hierarchy().to_vec());
    canonical.set_cochange(graph.cochange.clone());
    canonical.set_flow_index(graph.flow_index.clone());
    canonical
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
