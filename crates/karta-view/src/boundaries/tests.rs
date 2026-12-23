//! P1-04 最小跨边界非空夹具。
//!
//! 不把当前仓库或 halo-rs 的空表/空事件页当成下线依据：同一张小型真实 `Graph`
//! 分别经过三个 core 投影，验证每种模式都有独立且不可互替的事实。

use karta_index::extract::canonical_node;
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeKind, Relation};

use super::{
    ContractOptions, DataModelOptions, EventsOptions, contracts_view, data_model_view, events_view,
};
use crate::domain::DataViewMode;

fn fixture() -> Graph {
    let mut graph = Graph::new();
    for (kind, id, file, line) in [
        (
            NodeKind::Function,
            "web/orders.ts::load",
            "web/orders.ts",
            3,
        ),
        (
            NodeKind::Function,
            "src/routes.rs::list",
            "src/routes.rs",
            5,
        ),
        (
            NodeKind::Function,
            "src/orders.rs::write",
            "src/orders.rs",
            9,
        ),
        (
            NodeKind::Function,
            "src/report.rs::read",
            "src/report.rs",
            4,
        ),
        (
            NodeKind::Function,
            "src/publish.rs::emit",
            "src/publish.rs",
            8,
        ),
        (
            NodeKind::Function,
            "src/consume.rs::handle",
            "src/consume.rs",
            6,
        ),
    ] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.to_string(),
            label: id.rsplit("::").next().unwrap_or(id).to_string(),
            kind,
            file: file.to_string(),
            line,
            end_line: line + 1,
            signature: None,
            language: None,
        });
    }
    for (kind, id, file, line) in [
        (
            NodeKind::ApiEndpoint,
            "endpoint:http:GET:/orders",
            "src/routes.rs",
            2,
        ),
        (NodeKind::DbTable, "table:orders", "db/schema.sql", 1),
        (NodeKind::DbTable, "table:users", "db/schema.sql", 5),
        (
            NodeKind::EventChannel,
            "event:kafka:order.created",
            "docs/asyncapi.json",
            3,
        ),
    ] {
        let node = canonical_node(kind, id, file, line, None);
        assert!(node.is_some(), "规范夹具节点 {id}");
        if let Some(node) = node {
            graph.add_node(node);
        }
    }
    for (src, dst, relation) in [
        (
            "web/orders.ts::load",
            "endpoint:http:GET:/orders",
            Relation::CallsEndpoint,
        ),
        (
            "endpoint:http:GET:/orders",
            "src/routes.rs::list",
            Relation::HandledBy,
        ),
        (
            "src/orders.rs::write",
            "table:orders",
            Relation::WritesTable,
        ),
        ("src/report.rs::read", "table:users", Relation::ReadsTable),
        ("table:orders", "table:users", Relation::ForeignKey),
        (
            "src/publish.rs::emit",
            "event:kafka:order.created",
            Relation::PublishesEvent,
        ),
        (
            "event:kafka:order.created",
            "src/consume.rs::handle",
            Relation::SubscribesEvent,
        ),
    ] {
        graph.add_edge(Edge {
            src: src.to_string(),
            dst: dst.to_string(),
            relation,
            confidence: Confidence::Extracted,
            file: None,
            line: 1,
            scope: Default::default(),
            provenance: Default::default(),
        });
    }
    graph
}

#[test]
fn all_three_boundary_modes_have_nonempty_distinct_projections() {
    let graph = fixture();
    let contracts = contracts_view(&graph, &ContractOptions::default());
    assert_eq!(contracts.summary.connected_count, 1);
    assert_eq!(contracts.edges.len(), 2);

    let ownership = data_model_view(&graph, &DataModelOptions::default());
    assert_eq!(ownership.tables.len(), 2);
    assert_eq!(ownership.parties.len(), 2);
    assert_eq!(ownership.summary.foreign_key_count, 1);
    let erd = data_model_view(
        &graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("orders".to_string()),
            ..DataModelOptions::default()
        },
    );
    assert_eq!(erd.tables.len(), 2);
    assert!(erd.parties.is_empty());
    assert!(
        erd.edges
            .iter()
            .all(|edge| edge.relation == Relation::ForeignKey)
    );

    let events = events_view(&graph, &EventsOptions::default());
    assert_eq!(events.summary.connected_count, 1);
    assert_eq!(events.summary.publisher_count, 1);
    assert_eq!(events.summary.consumer_count, 1);
    assert_eq!(events.edges.len(), 2);
}
