//! 导出器测试:11 个视图 × 3 种 DSL 的确定性、转义、预算与模式选择。

use super::*;
use crate::arch::{
    ArchNodeKind, ArchOptions, DsmOptions, TreemapNode, TreemapNodeKind, TreemapView,
    architecture_view, dsm_view,
};
use crate::boundaries::{
    ContractOptions, DataModelOptions, EventsOptions, EventsView, contracts_view, data_model_view,
    events_view,
};
use crate::domain::{DomainOptions, domain_model_view};
use crate::flow::{ButterflyOptions, butterfly_view};
use crate::governance::{ArchModule, ArchSpec, ReflexionOptions, reflexion_view};
use karta_analysis::flow::{FlowOptions, entry_flow_view};
use karta_analysis::query::QueryOptions;
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeKind, Relation};

fn node(id: &str, label: &str, kind: NodeKind, file: &str, line: u32) -> Node {
    Node {
        doc: None,
        deprecated: false,
        id: id.into(),
        label: label.into(),
        kind,
        file: file.into(),
        line,
        end_line: line,
        signature: None,
        language: Some("rust".into()),
    }
}

fn edge(src: &str, dst: &str, relation: Relation, file: &str, line: u32) -> Edge {
    Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: src.into(),
        dst: dst.into(),
        relation,
        confidence: Confidence::Extracted,
        file: Some(file.into()),
        line,
    }
}

fn fixture() -> Graph {
    let mut graph = Graph::new();
    for file in ["src/a.rs", "src/b.rs", "web/app.ts"] {
        graph.add_node(Node::file(file));
    }
    graph.add_node(node(
        "src/a.rs::run",
        "run",
        NodeKind::Function,
        "src/a.rs",
        10,
    ));
    graph.add_node(node(
        "src/b.rs::step",
        "step",
        NodeKind::Function,
        "src/b.rs",
        20,
    ));
    graph.add_node(node(
        "web/app.ts::main",
        "main",
        NodeKind::Function,
        "web/app.ts",
        5,
    ));
    graph.add_node(node(
        "src/a.rs::Order",
        "Order",
        NodeKind::Struct,
        "src/a.rs",
        1,
    ));
    graph.add_node(node(
        "src/b.rs::Sink",
        "Sink",
        NodeKind::Trait,
        "src/b.rs",
        1,
    ));
    graph.add_edge(edge(
        "src/a.rs::run",
        "src/b.rs::step",
        Relation::Calls,
        "src/a.rs",
        12,
    ));
    graph.add_edge(edge(
        "src/a.rs::Order",
        "src/b.rs::Sink",
        Relation::Implements,
        "src/a.rs",
        2,
    ));
    // 契约:客户端 → 端点 → 处理方。
    graph.add_node(node(
        "api_endpoint:GET:/api/orders",
        "GET /api/orders",
        NodeKind::ApiEndpoint,
        "src/b.rs",
        30,
    ));
    graph.add_edge(edge(
        "web/app.ts::main",
        "api_endpoint:GET:/api/orders",
        Relation::CallsEndpoint,
        "web/app.ts",
        6,
    ));
    graph.add_edge(edge(
        "api_endpoint:GET:/api/orders",
        "src/a.rs::run",
        Relation::HandledBy,
        "src/b.rs",
        31,
    ));
    // 数据表:读写所有权。
    graph.add_node(node(
        "table:orders",
        "orders",
        NodeKind::DbTable,
        "db/schema.sql",
        1,
    ));
    graph.add_edge(edge(
        "src/a.rs::run",
        "table:orders",
        Relation::WritesTable,
        "src/a.rs",
        14,
    ));
    graph.add_edge(edge(
        "src/b.rs::step",
        "table:orders",
        Relation::ReadsTable,
        "src/b.rs",
        22,
    ));
    // 事件:发布方 → 通道 → 消费方。
    graph.add_node(node(
        "event:kafka:order.created",
        "kafka:order.created",
        NodeKind::EventChannel,
        "docs/asyncapi.json",
        4,
    ));
    graph.add_edge(edge(
        "src/a.rs::run",
        "event:kafka:order.created",
        Relation::PublishesEvent,
        "src/a.rs",
        16,
    ));
    graph.add_edge(edge(
        "event:kafka:order.created",
        "src/b.rs::step",
        Relation::SubscribesEvent,
        "src/b.rs",
        24,
    ));
    graph
}

fn arch_spec() -> ArchSpec {
    ArchSpec {
        domains: vec![
            ArchModule {
                id: "a".into(),
                label: "A".into(),
                include_globs: vec!["src/a.rs".into()],
                exclude_globs: Vec::new(),
                ..ArchModule::default()
            },
            ArchModule {
                id: "b".into(),
                label: "B".into(),
                include_globs: vec!["src/b.rs".into()],
                exclude_globs: Vec::new(),
                ..ArchModule::default()
            },
        ],
        ..ArchSpec::default()
    }
}

fn treemap() -> TreemapView {
    TreemapView {
        roots: vec![TreemapNode {
            id: "group:src".into(),
            label: "src".into(),
            path: "src".into(),
            kind: TreemapNodeKind::Directory,
            children: vec![TreemapNode {
                id: "file:src/a.rs".into(),
                label: "a.rs".into(),
                path: "src/a.rs".into(),
                kind: TreemapNodeKind::File,
                children: Vec::new(),
                loc: 120,
                symbol_count: 4,
                cross_coupling: 1,
                unresolved_count: 0,
                isolated_symbol_count: 0,
                file: Some("src/a.rs".into()),
                ..TreemapNode::default()
            }],
            loc: 120,
            symbol_count: 4,
            cross_coupling: 1,
            unresolved_count: 0,
            isolated_symbol_count: 0,
            file: None,
            ..TreemapNode::default()
        }],
        total_files: 1,
        total_loc: 120,
        truncated: false,
        mode: Default::default(),
    }
}

fn with_snapshots<R>(
    graph: &Graph,
    visit: impl FnOnce(&[(&'static str, ViewSnapshot<'_>)]) -> R,
) -> R {
    let architecture = architecture_view(graph, &ArchOptions::default());
    let flow = entry_flow_view(
        graph,
        Some(&"src/a.rs::run".to_string()),
        &FlowOptions::default(),
    );
    let domain = domain_model_view(graph, &DomainOptions::default());
    let butterfly = butterfly_view(
        graph,
        Some(&"src/a.rs::run".to_string()),
        &ButterflyOptions::default(),
    );
    let path = karta_analysis::query::trace_paths(
        graph,
        &"src/a.rs::run".to_string(),
        &"src/b.rs::step".to_string(),
        &[Relation::Calls],
        &QueryOptions::default(),
    );
    let dsm = dsm_view(graph, &DsmOptions::default());
    let treemap = treemap();
    let contracts = contracts_view(graph, &ContractOptions::default());
    let data = data_model_view(graph, &DataModelOptions::default());
    let spec = arch_spec();
    let reflexion = reflexion_view(graph, &spec, &ReflexionOptions::default());
    let events = events_view(graph, &EventsOptions::default());
    let snapshots = vec![
        ("architecture", ViewSnapshot::Architecture(&architecture)),
        ("flow", ViewSnapshot::Flow(&flow)),
        ("domain", ViewSnapshot::Domain(&domain)),
        ("butterfly", ViewSnapshot::Butterfly(&butterfly)),
        ("path", ViewSnapshot::Path(&path)),
        ("dsm", ViewSnapshot::Dsm(&dsm)),
        ("treemap", ViewSnapshot::Treemap(&treemap)),
        ("contracts", ViewSnapshot::Contracts(&contracts)),
        ("data_model", ViewSnapshot::DataModel(&data)),
        ("reflexion", ViewSnapshot::Reflexion(&reflexion)),
        ("events", ViewSnapshot::Events(&events)),
    ];
    visit(&snapshots)
}

fn formats() -> [ExportFormat; 3] {
    [
        ExportFormat::Mermaid,
        ExportFormat::D2,
        ExportFormat::Likec4,
    ]
}

#[test]
fn every_view_renders_in_every_format_deterministically() {
    let graph = fixture();
    with_snapshots(&graph, |snapshots| {
        for (name, snapshot) in snapshots {
            for format in formats() {
                let request = ExportRequest {
                    format,
                    ..ExportRequest::default()
                };
                let first = export(*snapshot, &request);
                let second = export(*snapshot, &request);
                assert_eq!(first.content, second.content, "{name}/{format:?} 不确定");
                let prefix = format.comment_prefix();
                assert!(
                    first.content.starts_with(&format!("{prefix} karta export")),
                    "{name}/{format:?} 注释头不合 {prefix:?}:\n{}",
                    first.content
                );
                assert!(
                    first.content.contains(&format!("view={name}")),
                    "{name}/{format:?} 缺视图标记:\n{}",
                    first.content
                );
                let body_lines = first
                    .content
                    .lines()
                    .filter(|line| !line.trim_start().starts_with(prefix))
                    .count();
                assert!(
                    body_lines >= 2,
                    "{name}/{format:?} 只有头部({body_lines} 行正文):\n{}",
                    first.content
                );
                assert_eq!(first.format, format);
                assert_eq!(first.view, snapshot.view());
            }
        }
    });
}

#[test]
fn butterfly_export_preserves_dual_side_node_identities() {
    let mut graph = Graph::new();
    for id in ["focus", "shared"] {
        graph.add_node(node(id, id, NodeKind::Function, "src/lib.rs", 1));
    }
    graph.add_edge(edge("shared", "focus", Relation::Calls, "src/lib.rs", 2));
    graph.add_edge(edge("focus", "shared", Relation::Calls, "src/lib.rs", 3));
    let view = butterfly_view(
        &graph,
        Some(&"focus".to_string()),
        &ButterflyOptions::default(),
    );

    let diagram = super::common::from_butterfly(&view);
    let ids: std::collections::BTreeSet<&str> = diagram
        .nodes
        .iter()
        .map(|node| node.raw_id.as_str())
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(ids.contains("focus:focus"));
    assert!(ids.contains("inbound:shared"));
    assert!(ids.contains("outbound:shared"));
    assert!(
        diagram
            .edges
            .iter()
            .all(|edge| { ids.contains(edge.src.as_str()) && ids.contains(edge.dst.as_str()) })
    );

    for format in formats() {
        let request = ExportRequest {
            format,
            ..ExportRequest::default()
        };
        let first = export(ViewSnapshot::Butterfly(&view), &request);
        let second = export(ViewSnapshot::Butterfly(&view), &request);
        assert_eq!(first.content, second.content, "{format:?} 双侧导出不确定");
    }
}

#[test]
fn mermaid_uses_the_matching_diagram_kind() {
    let graph = fixture();
    with_snapshots(&graph, |snapshots| {
        let find = |name: &str| {
            snapshots
                .iter()
                .find(|(candidate, _)| *candidate == name)
                .map(|(_, snapshot)| *snapshot)
                .expect("snapshot")
        };
        let mermaid = |snapshot| {
            export(
                snapshot,
                &ExportRequest {
                    format: ExportFormat::Mermaid,
                    ..ExportRequest::default()
                },
            )
            .content
        };
        let architecture = mermaid(find("architecture"));
        assert!(architecture.contains("flowchart TB"), "{architecture}");
        // 未展开时模块是节点(分组之间的边不会因为空 subgraph 消失)。
        assert!(architecture.contains("[\"src\"]"), "{architecture}");
        let expanded_view = architecture_view(
            &graph,
            &ArchOptions {
                expanded_containers: vec!["src".to_string()],
                ..ArchOptions::default()
            },
        );
        let expanded = mermaid(ViewSnapshot::Architecture(&expanded_view));
        assert!(expanded.contains("subgraph"), "{expanded}");
        assert!(expanded.contains("  end"), "{expanded}");
        assert!(mermaid(find("flow")).contains("sequenceDiagram"));
        assert!(mermaid(find("domain")).contains("classDiagram"));
        assert!(mermaid(find("data_model")).contains("erDiagram"));
        let events = mermaid(find("events"));
        assert!(events.contains("flowchart LR"), "{events}");
        assert!(events.contains("发布"), "{events}");
    });
}

#[test]
fn d2_uses_shapes_and_warning_styles() {
    let graph = fixture();
    with_snapshots(&graph, |snapshots| {
        let d2 = |name: &str| {
            let (_, snapshot) = snapshots
                .iter()
                .find(|(candidate, _)| *candidate == name)
                .expect("snapshot");
            export(
                *snapshot,
                &ExportRequest {
                    format: ExportFormat::D2,
                    ..ExportRequest::default()
                },
            )
            .content
        };
        let data = d2("data_model");
        assert!(data.contains("shape: sql_table"), "{data}");
        let events = d2("events");
        assert!(events.contains("shape: hexagon"), "{events}");
        assert!(events.contains("style.stroke-dash"), "{events}");
        assert!(d2("flow").contains("shape: sequence_diagram"));
        assert!(d2("domain").contains("shape: class"));
    });
}

#[test]
fn likec4_emits_valid_specification_model_and_views() {
    let graph = fixture();
    with_snapshots(&graph, |snapshots| {
        for (name, snapshot) in snapshots {
            let document = export(
                *snapshot,
                &ExportRequest {
                    format: ExportFormat::Likec4,
                    ..ExportRequest::default()
                },
            );
            assert!(document.content.contains("specification {"), "{name}");
            assert!(document.content.contains("model {"), "{name}");
            assert!(document.content.contains("views {"), "{name}");
            // 关系种类只能声明成 `relationship <kind>`;`relationship -> a, b` 不是合法语法。
            assert!(!document.content.contains("relationship ->"), "{name}");
            assert!(
                document.content.contains(&format!("view {name} {{")),
                "{name}"
            );
        }
    });
}

#[test]
fn each_format_uses_its_own_comment_prefix() {
    let graph = fixture();
    with_snapshots(&graph, |snapshots| {
        let (_, snapshot) = snapshots.first().expect("snapshot");
        for (format, prefix) in [
            (ExportFormat::Mermaid, "%%"),
            (ExportFormat::D2, "#"),
            (ExportFormat::Likec4, "//"),
        ] {
            let document = export(
                *snapshot,
                &ExportRequest {
                    format,
                    ..ExportRequest::default()
                },
            );
            assert!(
                document.content.starts_with(&format!("{prefix} ")),
                "{format:?} 首行不是 {prefix:?} 注释:\n{}",
                document.content
            );
            // 别的格式的注释符不能出现在首行(否则外部渲染器第一行就报错)。
            for other in ["//", "%%", "#"] {
                if other == prefix {
                    continue;
                }
                assert!(
                    !document.content.starts_with(&format!("{other} ")),
                    "{format:?} 首行混进了 {other:?}"
                );
            }
        }
    });
}

#[test]
fn labels_are_escaped_and_never_break_dsl_structure() {
    // 架构视图的节点是分组/目录/文件:把刁钻字符放在**文件名**上,展开容器后即进图。
    let weird = "lib/Weird \"quoted\" <Vec<T>> {x}; #tag.rs";
    let mut graph = Graph::new();
    graph.add_node(Node::file("src/run.rs"));
    graph.add_node(Node::file(weird));
    graph.add_node(node(
        "src/run.rs::run",
        "run",
        NodeKind::Function,
        "src/run.rs",
        10,
    ));
    graph.add_node(node(
        &format!("{weird}::helper"),
        "helper",
        NodeKind::Function,
        weird,
        3,
    ));
    graph.add_edge(edge(
        "src/run.rs::run",
        &format!("{weird}::helper"),
        Relation::Calls,
        "src/run.rs",
        12,
    ));
    let architecture = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["src".to_string(), "lib".to_string()],
            ..ArchOptions::default()
        },
    );
    assert!(
        architecture
            .nodes
            .iter()
            .any(|node| node.kind == ArchNodeKind::File),
        "{:?}",
        architecture.nodes
    );
    for format in formats() {
        let document = export(
            ViewSnapshot::Architecture(&architecture),
            &ExportRequest {
                format,
                ..ExportRequest::default()
            },
        );
        assert!(!document.content.contains("\"quoted\""), "{format:?}");
        assert!(!document.content.contains("<Vec<T>>"), "{format:?}");
        assert!(!document.content.contains("; #tag"), "{format:?}");
        assert!(
            document.content.contains("quoted"),
            "{format:?}
{}",
            document.content
        );
    }
}

#[test]
fn budget_truncates_nodes_and_edges_with_a_header_note() {
    let mut graph = Graph::new();
    for index in 0..10 {
        let file = format!("m{index}/a.rs");
        graph.add_node(Node::file(&file));
        graph.add_node(node(
            &format!("{file}::run"),
            "run",
            NodeKind::Function,
            &file,
            1,
        ));
    }
    for index in 0..9 {
        graph.add_edge(edge(
            &format!("m{index}/a.rs::run"),
            &format!("m{}/a.rs::run", index + 1),
            Relation::Calls,
            "m0/a.rs",
            2,
        ));
    }
    let architecture = architecture_view(&graph, &ArchOptions::default());
    let document = export(
        ViewSnapshot::Architecture(&architecture),
        &ExportRequest {
            format: ExportFormat::Mermaid,
            max_nodes: 3,
            max_edges: 2,
            ..ExportRequest::default()
        },
    );
    assert!(document.truncated);
    assert_eq!(document.node_count, 3);
    assert!(
        document.content.contains("TRUNCATED"),
        "{}",
        document.content
    );
    assert!(document.hints.iter().any(|hint| hint.contains("TRUNCATED")));
}

#[test]
fn empty_views_still_render_with_honest_hints() {
    let empty = TreemapView {
        roots: Vec::new(),
        total_files: 0,
        total_loc: 0,
        truncated: false,
        mode: Default::default(),
    };
    let document = export(ViewSnapshot::Treemap(&empty), &ExportRequest::default());
    assert_eq!(document.node_count, 0);
    assert!(document.content.contains("flowchart TB"));
    let events = EventsView::default();
    let document = export(ViewSnapshot::Events(&events), &ExportRequest::default());
    assert!(
        document.content.contains("%% note: 没有事件通道"),
        "{}",
        document.content
    );
}

#[test]
fn dual_role_party_is_rendered_once_per_side() {
    // 同一个函数既发布又订阅:两侧各是一个节点,不能出现「同一个 ID 声明两次」。
    let mut graph = Graph::new();
    graph.add_node(Node::file("src/a.rs"));
    graph.add_node(node(
        "src/a.rs::run",
        "run",
        NodeKind::Function,
        "src/a.rs",
        10,
    ));
    graph.add_node(node(
        "event:bus:order.created",
        "bus:order.created",
        NodeKind::EventChannel,
        "src/a.rs",
        1,
    ));
    graph.add_edge(edge(
        "src/a.rs::run",
        "event:bus:order.created",
        Relation::PublishesEvent,
        "src/a.rs",
        12,
    ));
    graph.add_edge(edge(
        "event:bus:order.created",
        "src/a.rs::run",
        Relation::SubscribesEvent,
        "src/a.rs",
        14,
    ));
    let view = events_view(&graph, &EventsOptions::default());
    assert_eq!(view.parties.len(), 2, "{:?}", view.parties);
    let document = export(
        ViewSnapshot::Events(&view),
        &ExportRequest {
            format: ExportFormat::Mermaid,
            ..ExportRequest::default()
        },
    );
    let declared: Vec<&str> = document
        .content
        .lines()
        .filter(|line| line.contains("(\"run\")"))
        .map(|line| line.trim_start().split('(').next().unwrap_or(""))
        .collect();
    assert_eq!(declared.len(), 2, "{}", document.content);
    assert_ne!(declared[0], declared[1], "{}", document.content);
}

#[test]
fn d2_edges_carry_their_container_path() {
    let graph = fixture();
    let view = events_view(&graph, &EventsOptions::default());
    let document = export(
        ViewSnapshot::Events(&view),
        &ExportRequest {
            format: ExportFormat::D2,
            ..ExportRequest::default()
        },
    );
    // 容器里的节点:边必须写成 `g<组>.nX`,否则 D2 会在容器外新建孤立节点。
    let edges: Vec<&str> = document
        .content
        .lines()
        .filter(|line| line.contains(" -> "))
        .collect();
    assert!(!edges.is_empty(), "{}", document.content);
    assert!(
        edges.iter().all(|line| {
            line.starts_with("g0.") || line.starts_with("g1.") || line.starts_with("g2.")
        }),
        "{}",
        document.content
    );
    assert!(
        edges.iter().any(|line| line.contains(" -> g1.")),
        "缺发布方→通道边:\n{}",
        document.content
    );
    assert!(
        edges.iter().any(|line| line.contains(" -> g2.")),
        "缺通道→消费方边:\n{}",
        document.content
    );
}

#[test]
fn data_model_ownership_keeps_party_nodes_and_edges() {
    let graph = fixture();
    let view = data_model_view(&graph, &DataModelOptions::default());
    assert!(!view.parties.is_empty(), "{:?}", view.parties);
    let document = export(ViewSnapshot::DataModel(&view), &ExportRequest::default());
    // 表 1 + 读写方 2:读写方不进节点列表,`reads_table`/`writes_table` 会被预算整段丢掉。
    assert!(
        document.node_count >= view.parties.len() + view.tables.len(),
        "{}",
        document.content
    );
    assert!(
        document.edge_count >= 2,
        "读写边被丢光了:\n{}",
        document.content
    );
    assert!(
        document.content.contains("reads_table"),
        "{}",
        document.content
    );
    assert!(
        document.content.contains("writes_table"),
        "{}",
        document.content
    );
}

#[test]
fn tokens_round_trip_for_every_view_and_format() {
    for view in [
        ExportView::Architecture,
        ExportView::Flow,
        ExportView::Domain,
        ExportView::Butterfly,
        ExportView::Path,
        ExportView::Dsm,
        ExportView::Treemap,
        ExportView::Contracts,
        ExportView::DataModel,
        ExportView::Reflexion,
        ExportView::Events,
    ] {
        assert_eq!(ExportView::from_token(view.as_str()), Some(view));
    }
    assert_eq!(ExportFormat::from_token("mmd"), Some(ExportFormat::Mermaid));
    assert_eq!(ExportFormat::from_token("c4"), Some(ExportFormat::Likec4));
    assert_eq!(ExportFormat::from_token("svg"), None);
    assert_eq!(ExportView::from_token("nope"), None);
}

#[test]
fn budgets_are_clamped_to_hard_limits() {
    let request = ExportRequest {
        max_nodes: 0,
        max_edges: 10_000,
        ..ExportRequest::default()
    };
    assert_eq!(request.clamped_nodes(), DEFAULT_MAX_NODES);
    assert_eq!(request.clamped_edges(), MAX_EXPORT_EDGES);
    let request = ExportRequest {
        max_nodes: 10_000,
        max_edges: 0,
        ..ExportRequest::default()
    };
    assert_eq!(request.clamped_nodes(), MAX_EXPORT_NODES);
    assert_eq!(request.clamped_edges(), DEFAULT_MAX_EDGES);
}
