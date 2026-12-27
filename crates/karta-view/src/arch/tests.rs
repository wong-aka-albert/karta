use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

use serde_json::{Value, json};

use super::*;
use crate::domain::*;
use crate::flow::*;
use karta_analysis::flow::{
    FlowLaneGranularity, FlowOptions, discover_entry_points, entry_flow_view,
};
use karta_analysis::query::{ContextSide, QueryOptions, trace_paths};
use karta_index::extract::{Language, UnresolvedRef};
use karta_index::manifest::{IndexManifest, LanguageCoverage};
use karta_index::store::GraphFile;
use karta_model::filter::FilterOptions;
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeKind, Relation};
use karta_model::hierarchy::group_of;

fn evidence(graph: &Graph, src: &str, dst: &str, limit: usize) -> Vec<ContributingCallSite> {
    contributing_view(
        graph,
        src,
        dst,
        &ContributingOptions {
            limit,
            ..ContributingOptions::default()
        },
    )
    .packages
    .into_iter()
    .flat_map(|package| package.file_pairs)
    .flat_map(|pair| pair.callsites)
    .collect()
}

fn add_file(graph: &mut Graph, path: &str, lines: u32) {
    let language = Language::from_path(path)
        .map(|language| language.as_str())
        .or_else(|| Language::code_tag(path));
    graph.add_node(Node::file_with_meta(path, lines, language));
}

fn add_symbol(graph: &mut Graph, file: &str, scope: &str, kind: NodeKind, line: u32) -> String {
    let id = format!("{file}::{scope}");
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.clone(),
        label: scope.rsplit("::").next().unwrap_or(scope).to_string(),
        kind,
        file: file.to_string(),
        line,
        end_line: line + 1,
        signature: None,
        language: Language::from_path(file).map(|language| language.as_str().to_string()),
    });
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: format!("file:{file}"),
        dst: id.clone(),
        relation: Relation::Contains,
        confidence: Confidence::Extracted,
        file: Some(file.to_string()),
        line,
    });
    id
}

fn add_edge(graph: &mut Graph, src: &str, dst: &str, relation: Relation, file: &str, line: u32) {
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: src.to_string(),
        dst: dst.to_string(),
        relation,
        confidence: Confidence::Extracted,
        file: Some(file.to_string()),
        line,
    });
}

fn fixture() -> (Graph, GraphFile, IndexManifest) {
    let mut graph = Graph::new();
    let files = [
        "crates/cycle_a/src/lib.rs",
        "crates/cycle_b/src/lib.rs",
        "crates/dag_a/src/lib.rs",
        "crates/dag_b/src/lib.rs",
        "crates/dag_c/src/lib.rs",
        "plugins/go_main/main.go",
        "plugins/go_lib/lib.go",
        "web/src/deep/index.ts",
        "deploy/deploy.sh",
        "crates/dag_a/tests/a_test.rs",
    ];
    for (index, file) in files.iter().enumerate() {
        add_file(&mut graph, file, 10 + index as u32);
    }
    let cycle_a = add_symbol(
        &mut graph,
        "crates/cycle_a/src/lib.rs",
        "run",
        NodeKind::Function,
        2,
    );
    let cycle_b = add_symbol(
        &mut graph,
        "crates/cycle_b/src/lib.rs",
        "run",
        NodeKind::Function,
        2,
    );
    let dag_a = add_symbol(
        &mut graph,
        "crates/dag_a/src/lib.rs",
        "run",
        NodeKind::Function,
        2,
    );
    let dag_b = add_symbol(
        &mut graph,
        "crates/dag_b/src/lib.rs",
        "run",
        NodeKind::Function,
        2,
    );
    let dag_c = add_symbol(
        &mut graph,
        "crates/dag_c/src/lib.rs",
        "run",
        NodeKind::Function,
        2,
    );
    add_symbol(
        &mut graph,
        "plugins/go_main/main.go",
        "main",
        NodeKind::Function,
        2,
    );
    add_symbol(
        &mut graph,
        "plugins/go_lib/lib.go",
        "helper",
        NodeKind::Function,
        2,
    );
    add_symbol(
        &mut graph,
        "web/src/deep/index.ts",
        "unused",
        NodeKind::Function,
        3,
    );
    add_symbol(
        &mut graph,
        "crates/dag_a/tests/a_test.rs",
        "works",
        NodeKind::Function,
        1,
    );
    let agent = add_symbol(
        &mut graph,
        "crates/dag_a/src/lib.rs",
        "Agent",
        NodeKind::Struct,
        4,
    );
    let agent_new = add_symbol(
        &mut graph,
        "crates/dag_a/src/lib.rs",
        "Agent::new",
        NodeKind::Method,
        5,
    );
    add_edge(
        &mut graph,
        &agent,
        &agent_new,
        Relation::Contains,
        "crates/dag_a/src/lib.rs",
        5,
    );
    let store = add_symbol(
        &mut graph,
        "crates/dag_b/src/lib.rs",
        "Store",
        NodeKind::Struct,
        4,
    );
    let store_new = add_symbol(
        &mut graph,
        "crates/dag_b/src/lib.rs",
        "Store::new",
        NodeKind::Method,
        5,
    );
    add_edge(
        &mut graph,
        &store,
        &store_new,
        Relation::Contains,
        "crates/dag_b/src/lib.rs",
        5,
    );
    let trait_id = add_symbol(
        &mut graph,
        "crates/dag_a/src/lib.rs",
        "Measurable",
        NodeKind::Trait,
        7,
    );
    add_edge(
        &mut graph,
        &agent,
        &trait_id,
        Relation::Implements,
        "crates/dag_a/src/lib.rs",
        8,
    );

    add_edge(
        &mut graph,
        &cycle_a,
        &cycle_b,
        Relation::Calls,
        "crates/cycle_a/src/lib.rs",
        3,
    );
    add_edge(
        &mut graph,
        &cycle_b,
        &cycle_a,
        Relation::Calls,
        "crates/cycle_b/src/lib.rs",
        3,
    );
    add_edge(
        &mut graph,
        &dag_a,
        &dag_b,
        Relation::Calls,
        "crates/dag_a/src/lib.rs",
        10,
    );
    add_edge(
        &mut graph,
        &dag_b,
        &dag_c,
        Relation::Calls,
        "crates/dag_b/src/lib.rs",
        11,
    );
    add_edge(
        &mut graph,
        &dag_a,
        &dag_c,
        Relation::Calls,
        "crates/dag_a/src/lib.rs",
        12,
    );

    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "dir:plugins/go_lib".into(),
        label: "go_lib".into(),
        kind: NodeKind::Module,
        file: "plugins/go_lib/".into(),
        line: 0,
        end_line: 0,
        signature: None,
        language: Some("go".into()),
    });
    add_edge(
        &mut graph,
        "dir:plugins/go_lib",
        "file:plugins/go_lib/lib.go",
        Relation::Contains,
        "plugins/go_lib/lib.go",
        0,
    );
    add_edge(
        &mut graph,
        "file:plugins/go_main/main.go",
        "dir:plugins/go_lib",
        Relation::Imports,
        "plugins/go_main/main.go",
        1,
    );

    let unresolved = UnresolvedRef {
        scope: Default::default(),
        provenance: Default::default(),
        src: dag_a,
        relation: Relation::Calls,
        name: "missing".into(),
        qualifier: String::new(),
        method_owner: None,
        file: "crates/dag_a/src/lib.rs".into(),
        line: 13,
    };
    let graph_file =
        GraphFile::from_parts(&graph, "", vec![unresolved.clone()]).with_dropped(vec![unresolved]);
    let mut manifest = IndexManifest::new(std::path::Path::new(""), "fixture");
    manifest.coverage.insert(
        "ruby".into(),
        LanguageCoverage {
            files: 2,
            extracted: 0,
        },
    );
    manifest.coverage.insert(
        "rust".into(),
        LanguageCoverage {
            files: 6,
            extracted: 6,
        },
    );
    (graph, graph_file, manifest)
}

fn edge<'a>(view: &'a ArchitectureView, src: &str, dst: &str) -> &'a ArchEdge {
    view.edges
        .iter()
        .find(|edge| edge.src == src && edge.dst == dst)
        .unwrap_or_else(|| panic!("缺少边 {src} → {dst}: {:?}", view.edges))
}

fn closure(view: &ArchitectureView, reduce: bool) -> BTreeSet<(String, String)> {
    let nodes: BTreeSet<String> = view
        .nodes
        .iter()
        .filter(|node| node.kind == ArchNodeKind::Group)
        .map(|node| node.id.clone())
        .collect();
    let mut adjacency: BTreeMap<String, Vec<String>> = nodes
        .iter()
        .map(|node| (node.clone(), Vec::new()))
        .collect();
    for edge in &view.edges {
        if reduce && edge.is_transitive_redundant {
            continue;
        }
        adjacency
            .entry(edge.src.clone())
            .or_default()
            .push(edge.dst.clone());
    }
    let mut result = BTreeSet::new();
    for start in nodes {
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([start.clone()]);
        while let Some(current) = queue.pop_front() {
            for next in adjacency.get(&current).into_iter().flatten() {
                if seen.insert(next.clone()) {
                    result.insert((start.clone(), next.clone()));
                    queue.push_back(next.clone());
                }
            }
        }
    }
    result
}

#[test]
fn architecture_marks_cycles_reduction_packages_and_isolated_groups() {
    let (graph, _, _) = fixture();
    let view = architecture_view(
        &graph,
        &ArchOptions {
            filters: FilterOptions {
                hide_tests: false,
                ..FilterOptions::default()
            },
            ..ArchOptions::default()
        },
    );
    assert!(edge(&view, "group:crates/cycle_a", "group:crates/cycle_b").is_feedback_cycle);
    assert!(edge(&view, "group:crates/cycle_b", "group:crates/cycle_a").is_feedback_cycle);
    assert!(edge(&view, "group:crates/dag_a", "group:crates/dag_c").is_transitive_redundant);
    assert!(!edge(&view, "group:crates/dag_a", "group:crates/dag_b").is_transitive_redundant);
    assert!(!edge(&view, "group:crates/dag_b", "group:crates/dag_c").is_transitive_redundant);
    assert_eq!(closure(&view, false), closure(&view, true));
    let isolated: Vec<&str> = view
        .isolated_groups
        .iter()
        .map(|node| node.path.as_str())
        .collect();
    assert_eq!(isolated, vec!["deploy", "web"]);
    assert!(view.nodes.iter().all(|node| node.path != "web"));

    let package = edge(&view, "group:plugins/go_main", "group:plugins/go_lib");
    assert_eq!(package.raw_ref_count, 1);
    assert_eq!(package.sample_callsites[0].line, 1);
    assert_eq!(
        package.sample_callsites[0].file.as_deref(),
        Some("plugins/go_main/main.go")
    );
    let dag_group = view
        .nodes
        .iter()
        .find(|node| node.path == "crates/dag_a")
        .expect("DAG 分组");
    assert_eq!(
        dag_group.directory_count, 1,
        "省略 src 源码根，仅保留 tests 目录"
    );
    let contributing = evidence(&graph, "group:crates/dag_a", "group:crates/dag_c", 10);
    assert_eq!(contributing.len(), 1);
    assert_eq!(contributing[0].line, 12);

    let reduced = architecture_view(
        &graph,
        &ArchOptions {
            reduce: true,
            ..ArchOptions::default()
        },
    );
    assert!(
        reduced
            .edges
            .iter()
            .all(|edge| !edge.is_transitive_redundant)
    );

    let expanded = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["crates/dag_a".into()],
            ..ArchOptions::default()
        },
    );
    assert!(expanded.nodes.iter().any(|node| {
        node.id == "file:crates/dag_a/src/lib.rs"
            && node.parent.as_deref() == Some("group:crates/dag_a")
    }));
    assert!(
        !expanded
            .nodes
            .iter()
            .any(|node| node.id == "dir:crates/dag_a/src")
    );
    assert!(
        expanded
            .edges
            .iter()
            .any(|edge| { edge.src == "group:crates/dag_a" && edge.dst == "group:crates/dag_b" })
    );
    assert!(!expanded.edges.iter().any(|edge| {
        edge.src == "file:crates/dag_a/src/lib.rs" && edge.dst == "group:crates/dag_b"
    }));

    let cross = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["crates/dag_a".into()],
            expand_cross_edges: true,
            ..ArchOptions::default()
        },
    );
    assert!(cross.edges.iter().any(|edge| {
        edge.src == "file:crates/dag_a/src/lib.rs" && edge.dst == "group:crates/dag_b"
    }));

    let compressed = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["crates/dag_b".into()],
            ..ArchOptions::default()
        },
    );
    assert!(compressed.nodes.iter().any(|node| {
        node.id == "file:crates/dag_b/src/lib.rs"
            && node.parent.as_deref() == Some("group:crates/dag_b")
    }));
    assert!(
        !compressed
            .nodes
            .iter()
            .any(|node| node.id == "dir:crates/dag_b/src")
    );

    let precise = evidence(
        &graph,
        "file:crates/dag_a/src/lib.rs",
        "file:crates/dag_c/src/lib.rs",
        10,
    );
    assert_eq!(precise.len(), 1);
    assert!(
        evidence(
            &graph,
            "file:crates/dag_a/tests/a_test.rs",
            "file:crates/dag_c/src/lib.rs",
            10,
        )
        .is_empty()
    );
}

#[test]
fn rust_module_declarations_do_not_create_false_file_cycles() {
    let mut graph = Graph::new();
    for file in [
        "crates/module_demo/src/lib.rs",
        "crates/module_demo/src/child.rs",
        "crates/other/src/lib.rs",
    ] {
        add_file(&mut graph, file, 20);
    }
    let parent = add_symbol(
        &mut graph,
        "crates/module_demo/src/lib.rs",
        "parent",
        NodeKind::Function,
        3,
    );
    let child = add_symbol(
        &mut graph,
        "crates/module_demo/src/child.rs",
        "child",
        NodeKind::Function,
        3,
    );
    let other = add_symbol(
        &mut graph,
        "crates/other/src/lib.rs",
        "other",
        NodeKind::Function,
        3,
    );
    add_edge(
        &mut graph,
        "file:crates/module_demo/src/lib.rs",
        "file:crates/module_demo/src/child.rs",
        Relation::Imports,
        "crates/module_demo/src/lib.rs",
        1,
    );
    add_edge(
        &mut graph,
        "file:crates/module_demo/src/child.rs",
        "file:crates/module_demo/src/lib.rs",
        Relation::Imports,
        "crates/module_demo/src/child.rs",
        1,
    );
    add_edge(
        &mut graph,
        &child,
        &other,
        Relation::Calls,
        "crates/module_demo/src/child.rs",
        4,
    );
    let options = ArchOptions {
        expanded_containers: vec!["crates/module_demo".into()],
        ..ArchOptions::default()
    };
    let view = architecture_view(&graph, &options);
    assert!(dependency_cycles(&graph, &FilterOptions::default(), None).is_empty());
    assert!(view.file_cycles.is_empty());
    assert!(
        !edge(
            &view,
            "file:crates/module_demo/src/lib.rs",
            "file:crates/module_demo/src/child.rs",
        )
        .is_feedback_cycle
    );
    assert!(
        !edge(
            &view,
            "file:crates/module_demo/src/child.rs",
            "file:crates/module_demo/src/lib.rs",
        )
        .is_feedback_cycle
    );
    assert!(
        view.nodes
            .iter()
            .filter(|node| node.kind == ArchNodeKind::File)
            .all(|node| !node.has_cycle)
    );

    // 一旦父模块也真实调用子模块，双向关系仍然是有效循环，不能被过滤。
    add_edge(
        &mut graph,
        &parent,
        &child,
        Relation::Calls,
        "crates/module_demo/src/lib.rs",
        5,
    );
    let cyclic = architecture_view(&graph, &options);
    let canonical = dependency_cycles(&graph, &FilterOptions::default(), None);
    assert_eq!(canonical.len(), 1);
    assert_eq!(
        canonical[0].files,
        vec![
            "crates/module_demo/src/child.rs",
            "crates/module_demo/src/lib.rs",
        ]
    );
    assert_eq!(
        cyclic.file_cycles, canonical,
        "CLI/MCP 与架构视图必须共用同一 SCC"
    );
    assert!(
        cyclic
            .nodes
            .iter()
            .filter(|node| node.kind == ArchNodeKind::File)
            .all(|node| node.has_cycle)
    );
    assert!(
        edge(
            &cyclic,
            "file:crates/module_demo/src/lib.rs",
            "file:crates/module_demo/src/child.rs",
        )
        .is_feedback_cycle
    );
    assert!(
        edge(
            &cyclic,
            "file:crates/module_demo/src/child.rs",
            "file:crates/module_demo/src/lib.rs",
        )
        .is_feedback_cycle
    );
}

#[test]
fn shared_table_edges_remain_visible_but_do_not_form_code_cycles() {
    let mut graph = Graph::new();
    let commit_file = "crates/fin-warehouse/src/commit.rs";
    let analytics_file = "crates/fin-warehouse/src/analytics.rs";
    let query_file = "crates/fin-warehouse/src/query.rs";
    for file in [commit_file, analytics_file, query_file] {
        add_file(&mut graph, file, 60);
    }
    let writer = add_symbol(
        &mut graph,
        commit_file,
        "write_valuation",
        NodeKind::Function,
        10,
    );
    let analytics_reader = add_symbol(
        &mut graph,
        analytics_file,
        "percentile",
        NodeKind::Function,
        20,
    );
    let query_reader = add_symbol(
        &mut graph,
        query_file,
        "valuation_series",
        NodeKind::Function,
        30,
    );
    // 与真实复现一致：analytics 导入 commit 的日期格式化 helper，同时 commit 写 valuation、
    // analytics/query 读 valuation。跨通道 SCC 存在，但不是编译期代码模块环。
    add_edge(
        &mut graph,
        &analytics_reader,
        &writer,
        Relation::Imports,
        analytics_file,
        3,
    );
    add_edge(
        &mut graph,
        &query_reader,
        &writer,
        Relation::Imports,
        query_file,
        3,
    );

    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "table:valuation".into(),
        label: "valuation".into(),
        kind: NodeKind::DbTable,
        file: analytics_file.into(),
        line: 50,
        end_line: 50,
        signature: Some(karta_index::IMPLICIT_TABLE_SIGNATURE.into()),
        language: None,
    });
    add_edge(
        &mut graph,
        &writer,
        "table:valuation",
        Relation::WritesTable,
        commit_file,
        25,
    );
    add_edge(
        &mut graph,
        &analytics_reader,
        "table:valuation",
        Relation::ReadsTable,
        analytics_file,
        50,
    );
    add_edge(
        &mut graph,
        &query_reader,
        "table:valuation",
        Relation::ReadsTable,
        query_file,
        70,
    );

    // 原始数据模型事实一条不能少，原有架构投影也保持不变。
    assert_eq!(
        graph
            .edges()
            .iter()
            .filter(|edge| matches!(edge.relation, Relation::ReadsTable | Relation::WritesTable))
            .count(),
        3
    );
    let options = ArchOptions {
        expanded_containers: vec!["crates/fin-warehouse".into()],
        ..ArchOptions::default()
    };
    let view = architecture_view(&graph, &options);
    let canonical = dependency_cycles(&graph, &FilterOptions::default(), None);
    assert!(
        canonical.is_empty(),
        "代码通道只有 analytics→commit 单向 import；SQL 反向边不能构成代码模块环"
    );
    assert_eq!(
        view.file_cycles, canonical,
        "CLI/MCP 与架构视图共用同一代码 SCC"
    );
    assert!(view.scc_attributions.is_empty());
    assert!(view.mfas_edges.is_empty());
    assert!(view.nodes.iter().all(|node| !node.has_cycle));
    let commit_node = format!("file:{commit_file}");
    let analytics_node = format!("file:{analytics_file}");
    let query_node = format!("file:{query_file}");
    // 边一条不删：SQL 耦合仍在图上可见，只是不冒充代码环。
    let write_edge = edge(&view, &commit_node, &analytics_node);
    assert_eq!(write_edge.channel_counts.shared_table, 1);
    assert_eq!(write_edge.relation_counts.get("writes_table"), Some(&1));
    assert!(!write_edge.is_feedback_cycle);
    let query_read = edge(&view, &query_node, &analytics_node);
    assert_eq!(query_read.channel_counts.shared_table, 1);
    assert!(!query_read.is_feedback_cycle);

    // 有真实 DDL 定义文件的共享表边同样保留，也不会凭空成为代码环。
    add_file(&mut graph, "db/schema.sql", 20);
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "table:orders".into(),
        label: "orders".into(),
        kind: NodeKind::DbTable,
        file: "db/schema.sql".into(),
        line: 1,
        end_line: 1,
        signature: Some("CREATE TABLE orders (id INTEGER PRIMARY KEY)".into()),
        language: Some("sql".into()),
    });
    add_edge(
        &mut graph,
        &writer,
        "table:orders",
        Relation::WritesTable,
        commit_file,
        28,
    );
    let explicit = architecture_view(&graph, &options);
    assert!(
        explicit
            .edges
            .iter()
            .any(|edge| edge.channel_counts.shared_table > 0),
        "显式建表文件的共享表依赖不能被一并丢弃"
    );
    assert_eq!(
        dependency_cycles(&graph, &FilterOptions::default(), None),
        canonical
    );
}

#[test]
fn butterfly_dsm_treemap_and_overlays_are_complete() {
    let (graph, graph_file, manifest) = fixture();
    let recommendations = butterfly_view(&graph, None, &ButterflyOptions::default());
    assert!(!recommendations.recommendations.is_empty());
    assert!(recommendations.recommendations.len() <= 10);
    assert!(recommendations.nodes.is_empty());
    let focused = butterfly_view(
        &graph,
        Some(&"crates/dag_a/src/lib.rs::run".to_string()),
        &ButterflyOptions {
            hops_in: 1,
            hops_out: 2,
            ..ButterflyOptions::default()
        },
    );
    assert!(
        focused
            .nodes
            .iter()
            .any(|node| node.side == ContextSide::Focus)
    );
    assert!(
        focused
            .nodes
            .iter()
            .any(|node| node.side == ContextSide::Outbound)
    );
    assert!(focused.edges.iter().all(|edge| edge.file.is_some()));
    let typed = butterfly_view(
        &graph,
        Some(&"crates/dag_a/src/lib.rs::Agent".to_string()),
        &ButterflyOptions {
            type_model_only: true,
            ..ButterflyOptions::default()
        },
    );
    assert!(typed.nodes.iter().all(|node| {
        matches!(
            node.kind,
            NodeKind::Struct
                | NodeKind::Enum
                | NodeKind::Trait
                | NodeKind::Impl
                | NodeKind::TypeAlias
        )
    }));
    assert!(typed.edges.iter().all(|edge| {
        matches!(
            edge.relation,
            Relation::Implements | Relation::Inherits | Relation::References | Relation::HasField
        )
    }));

    let dsm = dsm_view(&graph, &DsmOptions::default());
    assert!(!dsm.items.is_empty());
    assert!(!dsm.cells.is_empty());
    assert!(dsm.cycle_blocks.iter().any(|block| {
        block.items.contains(&"group:crates/cycle_a".to_string())
            && block.items.contains(&"group:crates/cycle_b".to_string())
    }));
    assert!(
        dsm.cells
            .iter()
            .filter(|cell| !cell.is_cycle)
            .all(|cell| !cell.in_upper_triangle)
    );
    let file_dsm = dsm_view(
        &graph,
        &DsmOptions {
            filters: FilterOptions {
                hide_tests: false,
                ..FilterOptions::default()
            },
            granularity: DsmGranularity::File,
            ..DsmOptions::default()
        },
    );
    assert!(file_dsm.items.len() >= 10);

    let treemap = treemap_view(&graph, &graph_file, &TreemapOptions::default());
    fn find_file<'a>(nodes: &'a [TreemapNode], path: &str) -> Option<&'a TreemapNode> {
        for node in nodes {
            if node.path == path && node.kind == TreemapNodeKind::File {
                return Some(node);
            }
            if let Some(found) = find_file(&node.children, path) {
                return Some(found);
            }
        }
        None
    }
    let dag_file = find_file(&treemap.roots, "crates/dag_a/src/lib.rs").expect("文件叶子");
    assert_eq!(dag_file.loc, 12);
    assert!(dag_file.symbol_count >= 4);
    assert_eq!(dag_file.unresolved_count, 1);
    assert!(dag_file.cross_coupling >= 2);
    let web_file = find_file(&treemap.roots, "web/src/deep/index.ts").expect("Web 文件");
    assert_eq!(web_file.isolated_symbol_count, 1);
    assert!(treemap.roots.iter().any(|node| node.label.contains('/')));

    let audit = audit_overlay(&graph, &graph_file, &manifest);
    assert_eq!(audit.coverage["ruby"].extracted, 0);
    assert_eq!(audit.unresolved.len(), 1);
    assert!(audit.isolated_symbols.iter().any(|node| {
        node.id == "web/src/deep/index.ts::unused"
            && node.file == "web/src/deep/index.ts"
            && node.line == 3
    }));
    assert!(!audit.source_available);

    let impact = impact_overlay(&graph, &[dag_target()], 3, 50);
    assert!(impact.nodes.iter().any(|node| node.depth == 0));
    assert!(
        impact
            .nodes
            .iter()
            .any(|node| { node.id == "crates/dag_a/src/lib.rs::run" && node.depth == 1 })
    );
    assert!(!impact.files.is_empty());
}

fn dag_target() -> String {
    "crates/dag_c/src/lib.rs::run".to_string()
}

#[test]
fn shuffled_inputs_produce_byte_identical_view_json() {
    let (graph, graph_file, manifest) = fixture();
    let mut shuffled_file = graph_file.clone();
    shuffled_file.nodes.reverse();
    shuffled_file.edges.reverse();
    shuffled_file.unresolved.reverse();
    let shuffled = Graph::from_parts(shuffled_file.nodes.clone(), shuffled_file.edges.clone());

    fn all_views(graph: &Graph, file: &GraphFile, manifest: &IndexManifest) -> Value {
        json!({
            "arch": architecture_view(graph, &ArchOptions {
                expanded_containers: vec!["crates/dag_a".into()],
                ..ArchOptions::default()
            }),
            "butterfly": butterfly_view(graph, Some(&"crates/dag_a/src/lib.rs::run".to_string()), &ButterflyOptions {
                hops_in: 2,
                hops_out: 2,
                ..ButterflyOptions::default()
            }),
            "path": trace_paths(graph, &"crates/dag_a/src/lib.rs::run".to_string(), &dag_target(), &[Relation::Calls], &QueryOptions { depth: 4, limit: 20, ..QueryOptions::default() }),
            "flow": entry_flow_view(graph, Some(&"crates/dag_a/src/lib.rs::run".to_string()), &FlowOptions::default()),
            "domain": domain_model_view(graph, &DomainOptions::default()),
            "dsm": dsm_view(graph, &DsmOptions::default()),
            "treemap": treemap_view(graph, file, &TreemapOptions::default()),
            "audit": audit_overlay(graph, file, manifest),
            "impact": impact_overlay(graph, &[dag_target()], 3, 50),
        })
    }
    let first = serde_json::to_string(&all_views(&graph, &graph_file, &manifest)).unwrap();
    let second = serde_json::to_string(&all_views(&shuffled, &shuffled_file, &manifest)).unwrap();
    assert_eq!(first, second);
}

#[test]
fn grouping_and_recipe_are_stable() {
    assert_eq!(group_of("crates/foo/src/lib.rs"), "crates/foo");
    assert_eq!(group_of("plugins/demo/index.ts"), "plugins/demo");
    assert_eq!(group_of("web/app.ts"), "web");
    assert_eq!(group_of("build.rs"), "(root)");
    let mut recipe = ViewRecipe {
        expanded_containers: vec!["z".into(), "a".into(), "z".into()],
        ..ViewRecipe::default()
    };
    recipe.normalize();
    assert_eq!(recipe.expanded_containers, vec!["a", "z"]);
    assert_eq!(recipe.flow_depth, 5);
    assert!(recipe.hide_scaffolding);
    assert!(recipe.filters.relations.contains(&Relation::HasField));
    assert_eq!(ViewRecipe::default().dsm_limit, 0);
    assert_eq!(ViewRecipe::default().dsm_granularity, DsmGranularity::Group);
    let mut scoped = ViewRecipe {
        arch_scope: Some("/src/api/".into()),
        dsm_scope: Some(" . ".into()),
        dsm_limit: 50_000,
        ..ViewRecipe::default()
    };
    scoped.normalize();
    assert_eq!(scoped.arch_scope.as_deref(), Some("src/api"));
    assert_eq!(scoped.dsm_scope, None, "`.` 归一化为无作用域");
    assert_eq!(scoped.dsm_limit, DSM_MAX_LIMIT);

    let legacy: ViewRecipe = serde_json::from_str("{\"view\":\"domain\"}").expect("旧配方兼容");
    assert_eq!(legacy.view, ViewKind::Domain);
    assert_eq!(legacy.flow_granularity, FlowLaneGranularity::Group);
    assert_eq!(legacy.flow_depth, 5);
    assert!(legacy.hide_scaffolding);
    // 视图 8/9 的新字段必须对旧配方全部取默认值。
    assert!(legacy.contract_protocols.is_empty());
    assert!(legacy.contract_health.is_empty());
    assert_eq!(legacy.contract_scope, None);
    assert_eq!(legacy.contract_path_prefix, None);
    assert_eq!(legacy.data_mode, DataViewMode::Ownership);
    assert_eq!(legacy.data_focus_table, None);
    assert_eq!(legacy.data_scope, None);
    assert!(!legacy.shared_writes_only);
    assert_eq!(legacy.erd_hops, 1);
    // DSM/架构作用域的新字段对旧配方全部取默认值。
    assert_eq!(legacy.arch_scope, None);
    assert_eq!(legacy.dsm_scope, None);
    assert_eq!(legacy.dsm_granularity, DsmGranularity::Group);
    assert_eq!(legacy.dsm_limit, 0);
}

#[test]
fn boundary_recipes_roundtrip_and_retire_parallel_view_states() {
    assert_eq!(
        serde_json::to_string(&ViewKind::Boundaries).unwrap(),
        "\"boundaries\""
    );
    for retired in ["contracts", "data_model", "events"] {
        assert!(
            serde_json::from_str::<ViewKind>(&format!("\"{retired}\"")).is_err(),
            "旧平行视图值 {retired} 不得继续作为 Recipe 状态"
        );
    }
    for (mode, token) in [
        (BoundaryMode::Contracts, "\"contracts\""),
        (BoundaryMode::DataModel, "\"data_model\""),
        (BoundaryMode::Events, "\"events\""),
    ] {
        assert_eq!(serde_json::to_string(&mode).unwrap(), token);
    }

    let mut recipe: ViewRecipe = serde_json::from_str(
        r#"{"view":"boundaries","boundary_mode":"data_model",
            "contract_protocols":["mcp","http","http"],
            "contract_health":["dangling_client","connected","connected"],
            "contract_path_prefix":"/api/","data_mode":"erd",
            "data_focus_table":"table:orders","shared_writes_only":true,"erd_hops":2}"#,
    )
    .expect("跨边界单入口与模式可反序列化");
    assert_eq!(recipe.view, ViewKind::Boundaries);
    assert_eq!(recipe.boundary_mode, BoundaryMode::DataModel);
    assert_eq!(recipe.data_mode, DataViewMode::Erd);
    assert_eq!(recipe.erd_hops, 2);
    assert!(recipe.shared_writes_only);
    recipe.normalize();
    assert_eq!(
        recipe.contract_protocols,
        vec![ContractProtocol::Http, ContractProtocol::Mcp]
    );
    assert_eq!(
        recipe.contract_health,
        vec![ContractHealth::Connected, ContractHealth::DanglingClient]
    );
    // 归一化后可稳定往返。
    let text = serde_json::to_string(&recipe).unwrap();
    let mut again: ViewRecipe = serde_json::from_str(&text).unwrap();
    again.normalize();
    assert_eq!(text, serde_json::to_string(&again).unwrap());

    // 跨边界关系默认参与视图过滤。
    for relation in [
        Relation::CallsEndpoint,
        Relation::HandledBy,
        Relation::ReadsTable,
        Relation::WritesTable,
        Relation::ForeignKey,
    ] {
        assert!(
            ViewRecipe::default().filters.relations.contains(&relation),
            "默认过滤器必须包含 {}",
            relation.as_str()
        );
    }
}

#[test]
fn entry_discovery_balances_across_kinds_without_main_helpers_crowding() {
    let mut graph = Graph::new();
    let add_fn = |graph: &mut Graph, file: &str, name: &str, sig: &str, line: u32| {
        let id = format!("{file}::{name}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.clone(),
            label: name.to_string(),
            kind: NodeKind::Function,
            file: file.to_string(),
            line,
            end_line: line + 5,
            signature: Some(sig.to_string()),
            language: Some("rust".to_string()),
        });
        id
    };
    let leaf_a = add_fn(
        &mut graph,
        "crates/core/src/a.rs",
        "leaf_a",
        "pub fn leaf_a()",
        1,
    );
    let leaf_b = add_fn(
        &mut graph,
        "crates/util/src/b.rs",
        "leaf_b",
        "pub fn leaf_b()",
        1,
    );
    let main_fn = add_fn(&mut graph, "crates/cli/src/main.rs", "main", "fn main()", 1);
    for index in 0..16 {
        let helper = add_fn(
            &mut graph,
            "crates/cli/src/main.rs",
            &format!("helper_{index}"),
            "fn helper()",
            10 + index,
        );
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: main_fn.clone(),
            dst: helper.clone(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("crates/cli/src/main.rs".into()),
            line: 2,
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: helper,
            dst: leaf_a.clone(),
            relation: Relation::Calls,
            confidence: Confidence::Inferred,
            file: Some("crates/cli/src/main.rs".into()),
            line: 12 + index,
        });
    }
    let handler = add_fn(
        &mut graph,
        "crates/api/src/handlers.rs",
        "handle_event",
        "pub fn handle_event()",
        1,
    );
    let api = add_fn(
        &mut graph,
        "crates/core/src/lib.rs",
        "public_entry",
        "pub fn public_entry()",
        1,
    );
    for root in [&handler, &api] {
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: root.clone(),
            dst: leaf_a.clone(),
            relation: Relation::Calls,
            confidence: Confidence::Inferred,
            file: Some("src/x.rs".into()),
            line: 2,
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: root.clone(),
            dst: leaf_b.clone(),
            relation: Relation::Calls,
            confidence: Confidence::Inferred,
            file: Some("src/x.rs".into()),
            line: 3,
        });
    }

    let candidates = discover_entry_points(&graph, &FlowOptions::default().filters, 15);
    assert!(candidates.iter().any(|item| item.id == main_fn));
    assert!(candidates.iter().any(|item| item.id == handler));
    assert!(candidates.iter().any(|item| item.id == api));
    assert!(
        candidates
            .iter()
            .filter(|item| item.file == "crates/cli/src/main.rs" && item.label != "main")
            .count()
            == 0,
        "main.rs 内部有生产调用方的私有子函数不应冒充入口"
    );
}

/// DSM 截断必须按耦合强度选行/列，并如实报出截断前的总数。
///
/// 夹具里最耦合的文件是字典序最后的 `zeta.rs`（4 条出入边）：按路径截断会把它丢掉，
/// 只留下两个叶子文件。这个测试锁住"按度排序 + 总数透明"的口径。
#[test]
fn dsm_truncation_keeps_most_coupled_items_and_reports_total() {
    let mut graph = Graph::new();
    for path in ["src/alpha.rs", "src/beta.rs", "src/gamma.rs", "src/zeta.rs"] {
        add_file(&mut graph, path, 20);
    }
    let alpha = add_symbol(&mut graph, "src/alpha.rs", "alpha", NodeKind::Function, 2);
    let beta = add_symbol(&mut graph, "src/beta.rs", "beta", NodeKind::Function, 2);
    let gamma = add_symbol(&mut graph, "src/gamma.rs", "gamma", NodeKind::Function, 2);
    let zeta = add_symbol(&mut graph, "src/zeta.rs", "zeta", NodeKind::Function, 2);
    // 中心是字典序最后的 zeta：出边连 alpha/beta/gamma，并被 alpha 反向引用
    // （环，避免被缩点三角化排到边角）。
    add_edge(&mut graph, &zeta, &alpha, Relation::Calls, "src/zeta.rs", 3);
    add_edge(&mut graph, &zeta, &beta, Relation::Calls, "src/zeta.rs", 4);
    add_edge(&mut graph, &zeta, &gamma, Relation::Calls, "src/zeta.rs", 5);
    add_edge(
        &mut graph,
        &alpha,
        &zeta,
        Relation::Calls,
        "src/alpha.rs",
        3,
    );

    let view = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::File,
            limit: 2,
            ..DsmOptions::default()
        },
    );
    assert!(view.truncated);
    assert_eq!(view.total_items, 4);
    assert_eq!(view.items.len(), 2);
    // 行/列最终按 SCC + 拓扑序重排，所以这里只锁"选中了谁"这个集合：
    // 字典序会选 alpha/beta；按度排序必须是 zeta（度 4）+ alpha（度 2）。
    let mut paths: Vec<&str> = view.items.iter().map(|item| item.path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(paths, vec!["src/alpha.rs", "src/zeta.rs"]);
    // 两行都真的在结果里，且排序位置与 cells 的 row/column 对应。
    assert!(
        view.cells
            .iter()
            .all(|cell| cell.row < 2 && cell.column < 2)
    );
}

/// 逐级展开夹具：`src` 下三个子目录（各含一个多层嵌套文件）+ 一个直属入口文件。
fn drill_fixture() -> Graph {
    let mut graph = Graph::new();
    for path in [
        "src/a/one.rs",
        "src/a/nested/two.rs",
        "src/b/one.rs",
        "src/b/nested/two.rs",
        "src/c/one.rs",
        "src/c/nested/two.rs",
        "src/root_entry.rs",
        "deploy/run.sh",
    ] {
        add_file(&mut graph, path, 12);
    }
    let a_one = add_symbol(&mut graph, "src/a/one.rs", "a_one", NodeKind::Function, 2);
    let a_two = add_symbol(
        &mut graph,
        "src/a/nested/two.rs",
        "a_two",
        NodeKind::Function,
        2,
    );
    let b_one = add_symbol(&mut graph, "src/b/one.rs", "b_one", NodeKind::Function, 2);
    let root = add_symbol(
        &mut graph,
        "src/root_entry.rs",
        "main",
        NodeKind::Function,
        2,
    );
    let deploy = add_symbol(&mut graph, "deploy/run.sh", "run", NodeKind::Function, 1);
    add_edge(
        &mut graph,
        &a_one,
        &b_one,
        Relation::Calls,
        "src/a/one.rs",
        3,
    );
    add_edge(
        &mut graph,
        &a_two,
        &b_one,
        Relation::Calls,
        "src/a/nested/two.rs",
        3,
    );
    add_edge(
        &mut graph,
        &root,
        &deploy,
        Relation::Calls,
        "src/root_entry.rs",
        3,
    );
    graph
}

#[test]
fn arch_expands_one_level_and_drills_progressively() {
    let graph = drill_fixture();
    let collapsed = architecture_view(&graph, &ArchOptions::default());
    let group = collapsed
        .nodes
        .iter()
        .find(|node| node.id == "group:src")
        .expect("src 分组");
    assert_eq!(group.direct_child_count, 4, "3 个直接子目录 + 1 个直属文件");
    assert_eq!(group.file_count, 7);
    assert!(!group.expanded);

    let first = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["src".into()],
            ..ArchOptions::default()
        },
    );
    assert_eq!(first.expanded_containers, vec!["src".to_string()]);
    let ids: Vec<&str> = first.nodes.iter().map(|node| node.id.as_str()).collect();
    for expected in [
        "group:src",
        "dir:src/a",
        "dir:src/b",
        "dir:src/c",
        "file:src/root_entry.rs",
        "group:deploy",
    ] {
        assert!(ids.contains(&expected), "缺少 {expected}: {ids:?}");
    }
    assert!(!ids.contains(&"file:src/a/one.rs"), "折叠目录不吐深层文件");
    assert!(!ids.contains(&"file:src/a/nested/two.rs"));
    let dir_a = first
        .nodes
        .iter()
        .find(|node| node.id == "dir:src/a")
        .expect("dir:src/a");
    assert_eq!(dir_a.parent.as_deref(), Some("group:src"));
    assert!(!dir_a.expanded);
    assert_eq!(dir_a.direct_child_count, 2, "one.rs + nested/");
    assert_eq!(dir_a.file_count, 2);
    assert_eq!(dir_a.directory_count, 1);
    let entry = first
        .nodes
        .iter()
        .find(|node| node.id == "file:src/root_entry.rs")
        .expect("直属文件");
    assert_eq!(entry.parent.as_deref(), Some("group:src"));
    assert_eq!(entry.direct_child_count, 0);

    let second = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["src".into(), "src/a".into()],
            ..ArchOptions::default()
        },
    );
    let ids: Vec<&str> = second.nodes.iter().map(|node| node.id.as_str()).collect();
    assert!(ids.contains(&"file:src/a/one.rs"));
    assert!(
        !ids.contains(&"file:src/a/nested/two.rs"),
        "nested 仍未展开"
    );
    assert!(
        second
            .nodes
            .iter()
            .find(|node| node.id == "dir:src/a")
            .is_some_and(|node| node.expanded)
    );
    assert!(
        !second
            .nodes
            .iter()
            .find(|node| node.id == "dir:src/b")
            .is_some_and(|node| node.expanded)
    );
    assert!(
        second
            .edges
            .iter()
            .any(|edge| edge.src == "file:src/a/one.rs" && edge.dst == "dir:src/b"),
        "a 展开后跨目录边收敛到未展开的 dir:src/b: {:?}",
        second.edges
    );
    let callsites = evidence(&graph, "dir:src/a", "dir:src/b", 50);
    assert_eq!(callsites.len(), 2);
    assert!(callsites.iter().all(|edge| {
        edge.file
            .as_deref()
            .is_some_and(|file| file.starts_with("src/a/"))
    }));
    assert!(
        evidence(&graph, "dir:src/a", "dir:src/c", 50).is_empty(),
        "dir 端点不能跨目录串味"
    );
}

#[test]
fn arch_scope_focuses_into_subdirectory_as_root() {
    let graph = drill_fixture();
    let scoped = architecture_view(
        &graph,
        &ArchOptions {
            scope: Some(" src/ ".into()),
            ..ArchOptions::default()
        },
    );
    assert_eq!(scoped.scope.as_deref(), Some("src"));
    let mut groups: Vec<&str> = scoped
        .nodes
        .iter()
        .filter(|node| node.kind == ArchNodeKind::Group)
        .map(|node| node.id.as_str())
        .collect();
    groups.sort_unstable();
    assert_eq!(groups, vec!["group:src/a", "group:src/b"]);
    let isolated: Vec<&str> = scoped
        .isolated_groups
        .iter()
        .map(|node| node.path.as_str())
        .collect();
    assert_eq!(isolated, vec!["src/c"]);
    let entry = scoped
        .nodes
        .iter()
        .find(|node| node.id == "file:src/root_entry.rs")
        .expect("作用域直属文件仍是顶层节点");
    assert!(entry.parent.is_none());
    assert!(
        scoped
            .nodes
            .iter()
            .chain(scoped.isolated_groups.iter())
            .all(|node| !node.path.starts_with("deploy")),
        "作用域外目录不得出现"
    );
    assert_eq!(scoped.edges.len(), 1);
    assert_eq!(scoped.edges[0].src, "group:src/a");
    assert_eq!(scoped.edges[0].dst, "group:src/b");
    // 反斜杠写法同样归一化为同一作用域。
    let windows = architecture_view(
        &graph,
        &ArchOptions {
            scope: Some(r"src\a".into()),
            ..ArchOptions::default()
        },
    );
    assert_eq!(windows.scope.as_deref(), Some("src/a"));
    assert!(
        windows.nodes.is_empty()
            || windows
                .nodes
                .iter()
                .all(|node| node.path.starts_with("src/a"))
    );
}

/// 默认 `limit = 0` 必须是「全部不截断」,而不是退回某个历史默认值。
#[test]
fn dsm_limit_zero_returns_all_items_beyond_2000() {
    let mut graph = Graph::new();
    for index in 0..2_100 {
        add_file(&mut graph, &format!("pkg{}/mod_{index}.rs", index % 7), 10);
    }
    let alpha = add_symbol(&mut graph, "pkg0/mod_0.rs", "alpha", NodeKind::Function, 2);
    let beta = add_symbol(&mut graph, "pkg1/mod_1.rs", "beta", NodeKind::Function, 2);
    add_edge(
        &mut graph,
        &alpha,
        &beta,
        Relation::Calls,
        "pkg0/mod_0.rs",
        3,
    );

    let full = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::File,
            ..DsmOptions::default()
        },
    );
    assert_eq!(DsmOptions::default().limit, 0);
    assert_eq!(full.items.len(), 2_100);
    assert!(!full.truncated);
    assert_eq!(full.total_items, 2_100);

    let capped = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::File,
            limit: 500,
            ..DsmOptions::default()
        },
    );
    assert_eq!(capped.items.len(), 500);
    assert!(capped.truncated);
    assert_eq!(capped.total_items, 2_100);
}

/// 目录粒度 + 作用域下钻:作用域内按直接子目录分桶,钻到只有直属文件的目录时自动摊平成文件项。
#[test]
fn dsm_directory_granularity_and_scope_drilldown() {
    let mut graph = Graph::new();
    for path in [
        "src/api/routes.rs",
        "src/api/auth.rs",
        "src/db/repo.rs",
        "src/main.rs",
        "deploy/job.sh",
    ] {
        add_file(&mut graph, path, 10);
    }
    let main = add_symbol(&mut graph, "src/main.rs", "main", NodeKind::Function, 2);
    let routes = add_symbol(
        &mut graph,
        "src/api/routes.rs",
        "routes",
        NodeKind::Function,
        2,
    );
    let repo = add_symbol(&mut graph, "src/db/repo.rs", "repo", NodeKind::Function, 2);
    add_edge(
        &mut graph,
        &main,
        &routes,
        Relation::Calls,
        "src/main.rs",
        3,
    );
    add_edge(
        &mut graph,
        &routes,
        &repo,
        Relation::Calls,
        "src/api/routes.rs",
        3,
    );

    let ids = |view: &DsmView| {
        let mut ids: Vec<String> = view.items.iter().map(|item| item.id.clone()).collect();
        ids.sort();
        ids
    };
    let has_cell = |view: &DsmView, src: &str, dst: &str| {
        let row = view
            .items
            .iter()
            .position(|item| item.id == src)
            .unwrap_or_else(|| panic!("缺少行 {src}"));
        let column = view
            .items
            .iter()
            .position(|item| item.id == dst)
            .unwrap_or_else(|| panic!("缺少列 {dst}"));
        view.cells
            .iter()
            .any(|cell| cell.row == row && cell.column == column)
    };

    let scoped = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::Directory,
            scope: Some("src".into()),
            ..DsmOptions::default()
        },
    );
    assert_eq!(scoped.scope.as_deref(), Some("src"));
    assert_eq!(
        ids(&scoped),
        vec!["dir:src/api", "dir:src/db", "file:src/main.rs"]
    );
    assert!(has_cell(&scoped, "file:src/main.rs", "dir:src/api"));
    assert!(has_cell(&scoped, "dir:src/api", "dir:src/db"));

    let drilled = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::Directory,
            scope: Some("src/api".into()),
            ..DsmOptions::default()
        },
    );
    assert_eq!(
        ids(&drilled),
        vec!["file:src/api/auth.rs", "file:src/api/routes.rs"],
        "目录下只有直属文件时必须摊平成文件项,不能退化成 1×1 黑盒"
    );

    let unscoped = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::Directory,
            ..DsmOptions::default()
        },
    );
    assert_eq!(
        ids(&unscoped),
        vec!["dir:deploy", "dir:src", "dir:src/api", "dir:src/db"]
    );

    let scoped_files = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::File,
            scope: Some("src".into()),
            ..DsmOptions::default()
        },
    );
    assert_eq!(
        ids(&scoped_files),
        vec![
            "file:src/api/auth.rs",
            "file:src/api/routes.rs",
            "file:src/db/repo.rs",
            "file:src/main.rs",
        ],
        "带作用域切到 File 粒度必须展平作用域内全部文件,不能仍按子目录聚合"
    );
    assert!(has_cell(
        &scoped_files,
        "file:src/main.rs",
        "file:src/api/routes.rs"
    ));
    assert!(has_cell(
        &scoped_files,
        "file:src/api/routes.rs",
        "file:src/db/repo.rs"
    ));
}

/// 单 crate 仓库：全部代码都在 `src/` 下、没有任何跨组边，分组仍必须出现在画布里。
///
/// 旧口径把「零外部连边」的分组统统丢进 `isolated_groups`，这种仓库首屏就是一块空白，
/// 逐级展开也无从谈起。
#[test]
fn single_root_repository_is_not_isolated() {
    let mut graph = Graph::new();
    for path in ["src/main.rs", "src/lib.rs", "src/api/routes.rs"] {
        add_file(&mut graph, path, 10);
    }
    let main_fn = add_symbol(&mut graph, "src/main.rs", "main", NodeKind::Function, 2);
    let routes = add_symbol(
        &mut graph,
        "src/api/routes.rs",
        "routes",
        NodeKind::Function,
        2,
    );
    add_edge(
        &mut graph,
        &main_fn,
        &routes,
        Relation::Calls,
        "src/main.rs",
        3,
    );

    let view = architecture_view(&graph, &ArchOptions::default());
    assert!(view.isolated_groups.is_empty());
    let group = view
        .nodes
        .iter()
        .find(|node| node.id == "group:src")
        .expect("单根分组必须可见");
    assert_eq!(group.direct_child_count, 3, "main.rs + lib.rs + api/");
    assert_eq!(group.file_count, 3);

    let expanded = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["src".into()],
            ..ArchOptions::default()
        },
    );
    let ids: Vec<&str> = expanded.nodes.iter().map(|node| node.id.as_str()).collect();
    assert!(ids.contains(&"dir:src/api"));
    assert!(ids.contains(&"file:src/lib.rs"));
    assert!(!ids.contains(&"file:src/api/routes.rs"), "目录未展开");
}

/// 只有一个源文件、依赖全在文件内部符号之间的容器同样不是孤岛。
///
/// 同文件符号调用不会产生文件对（`src_file == dst_file` 被丢弃），旧口径据此判成
/// 「零连边」，整根 `src/` 分组落入 `isolated_groups`，画布一片空白。
#[test]
fn single_file_container_with_intra_file_calls_is_not_isolated() {
    let mut graph = Graph::new();
    add_file(&mut graph, "src/lib.rs", 20);
    let parse = add_symbol(&mut graph, "src/lib.rs", "parse", NodeKind::Function, 2);
    let helper = add_symbol(&mut graph, "src/lib.rs", "helper", NodeKind::Function, 8);
    add_edge(
        &mut graph,
        &parse,
        &helper,
        Relation::Calls,
        "src/lib.rs",
        3,
    );

    let view = architecture_view(&graph, &ArchOptions::default());
    assert!(
        view.isolated_groups.is_empty(),
        "只和自己内部有依赖的容器不应被收纳: {:?}",
        view.isolated_groups
    );
    let group = view
        .nodes
        .iter()
        .find(|node| node.id == "group:src")
        .expect("单文件根分组必须可见");
    assert_eq!(group.file_count, 1);

    let expanded = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["src".into()],
            ..ArchOptions::default()
        },
    );
    let ids: Vec<&str> = expanded.nodes.iter().map(|node| node.id.as_str()).collect();
    assert!(ids.contains(&"file:src/lib.rs"), "{ids:?}");
}

/// 作用域里的子目录只有一个源文件时，跨作用域边会被 scope 滤掉、同文件符号调用又不成对，
/// 但该目录并非死代码：仍须留在主画布，而不是只剩作用域直属的 `Cargo.toml`。
#[test]
fn scoped_single_file_subdirectory_stays_visible() {
    let mut graph = Graph::new();
    add_file(&mut graph, "crates/thin/Cargo.toml", 1);
    add_file(&mut graph, "crates/thin/src/lib.rs", 20);
    add_file(&mut graph, "crates/user/src/lib.rs", 10);
    let parse = add_symbol(
        &mut graph,
        "crates/thin/src/lib.rs",
        "parse",
        NodeKind::Function,
        2,
    );
    let entry = add_symbol(
        &mut graph,
        "crates/user/src/lib.rs",
        "entry",
        NodeKind::Function,
        2,
    );
    // thin 的唯一源文件只被作用域外的 user 调用，自身没有任何文件内/文件间连边。
    add_edge(
        &mut graph,
        &entry,
        &parse,
        Relation::Calls,
        "crates/user/src/lib.rs",
        3,
    );

    let options = |expanded: Vec<String>| ArchOptions {
        scope: Some("crates/thin".into()),
        expanded_containers: expanded,
        ..ArchOptions::default()
    };
    let view = architecture_view(&graph, &options(Vec::new()));
    assert!(
        view.isolated_groups.is_empty(),
        "子目录不应被收进 isolated_groups: {:?}",
        view.isolated_groups
    );
    let ids: Vec<&str> = view.nodes.iter().map(|node| node.id.as_str()).collect();
    assert!(ids.contains(&"file:crates/thin/Cargo.toml"), "{ids:?}");
    let group = view
        .nodes
        .iter()
        .find(|node| node.id == "group:crates/thin/src")
        .unwrap_or_else(|| panic!("作用域内的 src 子目录必须可见: {ids:?}"));
    assert_eq!(group.label, "src");
    assert_eq!(group.file_count, 1);
    assert_eq!(group.scope_path, "crates/thin/src");
    assert!(view.edges.is_empty(), "作用域内没有跨容器边");

    let expanded = architecture_view(&graph, &options(vec!["crates/thin/src".into()]));
    let ids: Vec<&str> = expanded.nodes.iter().map(|node| node.id.as_str()).collect();
    assert!(ids.contains(&"file:crates/thin/src/lib.rs"), "{ids:?}");
}

#[test]
fn arch_keeps_cycle_flag_on_expanded_groups_and_omits_orphan_expanded_echo() {
    let (graph, _, _) = fixture();
    let cycle_view = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["crates/cycle_a".into(), "crates/cycle_b".into()],
            ..ArchOptions::default()
        },
    );
    for group_id in ["group:crates/cycle_a", "group:crates/cycle_b"] {
        let group = cycle_view
            .nodes
            .iter()
            .find(|node| node.id == group_id)
            .unwrap_or_else(|| panic!("缺少 {group_id}"));
        assert!(group.expanded);
        assert!(
            group.has_cycle,
            "{group_id} 展开后外层容器卡片仍应保留循环标记"
        );
    }

    let drill = drill_fixture();
    let orphan = architecture_view(
        &drill,
        &ArchOptions {
            expanded_containers: vec!["src/a".into()],
            ..ArchOptions::default()
        },
    );
    assert!(
        orphan.expanded_containers.is_empty(),
        "父容器 src 未展开时不应误回显未渲染的 src/a: {:?}",
        orphan.expanded_containers
    );
}

/// 逻辑路径（顶层分组省略 `src/` 源码根）与真实目录前缀必须分开回传。
///
/// `↘` 进入作用域用的是磁盘上的真实目录；若把展开用的逻辑路径当 scope 传下去，
/// 单 crate / 带 `src/` 的仓库会得到一个空视图。
#[test]
fn arch_dir_nodes_expose_real_scope_path() {
    let mut graph = Graph::new();
    for path in [
        "crates/demo/src/lib.rs",
        "crates/demo/src/view/arch.rs",
        "crates/other/src/lib.rs",
    ] {
        add_file(&mut graph, path, 10);
    }
    let run = add_symbol(
        &mut graph,
        "crates/demo/src/lib.rs",
        "run",
        NodeKind::Function,
        2,
    );
    let arch = add_symbol(
        &mut graph,
        "crates/demo/src/view/arch.rs",
        "arch",
        NodeKind::Function,
        2,
    );
    let other = add_symbol(
        &mut graph,
        "crates/other/src/lib.rs",
        "other",
        NodeKind::Function,
        2,
    );
    add_edge(
        &mut graph,
        &run,
        &arch,
        Relation::Calls,
        "crates/demo/src/lib.rs",
        3,
    );
    add_edge(
        &mut graph,
        &arch,
        &other,
        Relation::Calls,
        "crates/demo/src/view/arch.rs",
        3,
    );

    let collapsed = architecture_view(&graph, &ArchOptions::default());
    let group = collapsed
        .nodes
        .iter()
        .find(|node| node.id == "group:crates/demo")
        .expect("分组");
    assert_eq!(group.scope_path, "crates/demo");
    assert_eq!(group.direct_child_count, 2, "lib.rs 直属 + view/");

    let expanded = architecture_view(
        &graph,
        &ArchOptions {
            expanded_containers: vec!["crates/demo".into()],
            ..ArchOptions::default()
        },
    );
    let directory = expanded
        .nodes
        .iter()
        .find(|node| node.id == "dir:crates/demo/view")
        .expect("目录");
    assert_eq!(directory.path, "crates/demo/view", "展开在逻辑路径上");
    assert_eq!(
        directory.scope_path, "crates/demo/src/view",
        "进入作用域必须用真实前缀"
    );
    assert!(
        expanded
            .nodes
            .iter()
            .any(|node| node.id == "file:crates/demo/src/lib.rs" && node.scope_path.is_empty())
    );

    let focused = architecture_view(
        &graph,
        &ArchOptions {
            scope: Some(directory.scope_path.clone()),
            ..ArchOptions::default()
        },
    );
    assert_eq!(focused.scope.as_deref(), Some("crates/demo/src/view"));
    assert!(
        focused
            .nodes
            .iter()
            .any(|node| node.path == "crates/demo/src/view/arch.rs")
    );

    let wrong = architecture_view(
        &graph,
        &ArchOptions {
            scope: Some(directory.path.clone()),
            ..ArchOptions::default()
        },
    );
    assert!(
        wrong.nodes.is_empty() && wrong.isolated_groups.is_empty(),
        "逻辑路径不是磁盘目录，必须为空而不是给出错误视图"
    );
}

/// 纯模块声明边不许造出假环。
///
/// `mod.rs` 里一句 `mod child;` + `child.rs` 反过来调用 `mod.rs` 里的函数，
/// 在拓扑上会连成一个 SCC；但这不是循环依赖，只是 Rust 的模块树。
/// 矩阵格子照常显示这条边，环判定要把它排除。
#[test]
fn dsm_ignores_pure_module_declaration_edges_when_detecting_cycles() {
    let mut graph = Graph::new();
    for path in ["src/a/mod.rs", "src/a/child.rs"] {
        add_file(&mut graph, path, 10);
    }
    let run = add_symbol(&mut graph, "src/a/mod.rs", "run", NodeKind::Function, 2);
    let child = add_symbol(&mut graph, "src/a/child.rs", "child", NodeKind::Function, 2);
    add_edge(
        &mut graph,
        &child,
        &run,
        Relation::Calls,
        "src/a/child.rs",
        3,
    );
    // mod.rs 声明直接子文件：纯模块声明边。
    add_edge(
        &mut graph,
        &run,
        &child,
        Relation::Imports,
        "src/a/mod.rs",
        1,
    );

    let view = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::File,
            ..DsmOptions::default()
        },
    );
    assert_eq!(view.items.len(), 2);
    assert!(
        view.cycle_blocks.is_empty(),
        "纯 mod 声明不该造出环: {:?}",
        view.cycle_blocks
    );
    assert!(!view.items.iter().any(|item| item.is_cycle));
    // 边本身不能从矩阵里消失，只是不参与环判定。
    let total: usize = view.cells.iter().map(|cell| cell.count).sum();
    assert_eq!(total, 2, "两条边都该在矩阵里");
}

/// 模块树判定要覆盖 Rust 2018+ 的 `<stem>.rs → <stem>/<child>.rs` 与根目录入口文件。
#[test]
fn arch_module_declaration_covers_rust_2018_and_root_entries() {
    use crate::arch::architecture::is_pure_module_declaration;
    use crate::domain::shared::file_graph::DependencyLink;
    use karta_analysis::query::PathEdge;

    fn link(src: &str, dst: &str) -> DependencyLink {
        DependencyLink {
            src_file: src.to_string(),
            dst_file: dst.to_string(),
            edge_id: 0,
            evidence: PathEdge {
                src: format!("{src}::a"),
                dst: format!("{dst}::b"),
                relation: Relation::Imports,
                confidence: Confidence::Extracted,
                file: Some(src.to_string()),
                line: 1,
            },
        }
    }
    fn calls(src: &str, dst: &str) -> DependencyLink {
        let mut value = link(src, dst);
        value.evidence.relation = Relation::Calls;
        value
    }

    // Rust 2018+：src/tools.rs 里的 `mod views;` → src/tools/views.rs
    assert!(is_pure_module_declaration(&link(
        "crates/a/src/tools.rs",
        "crates/a/src/tools/views.rs"
    )));
    assert!(is_pure_module_declaration(&link(
        "crates/a/src/tools.rs",
        "crates/a/src/tools/query/mod.rs"
    )));
    // 目录入口仍是同目录
    assert!(is_pure_module_declaration(&link(
        "crates/a/src/view/mod.rs",
        "crates/a/src/view/arch.rs"
    )));
    // 根目录入口文件（路径里没有 `/`）
    assert!(is_pure_module_declaration(&link("lib.rs", "store.rs")));
    assert!(is_pure_module_declaration(&link("main.rs", "cli/mod.rs")));

    // 更深一层、跨目录、非 Imports 都不算声明
    assert!(!is_pure_module_declaration(&link(
        "crates/a/src/tools.rs",
        "crates/a/src/other/views.rs"
    )));
    assert!(!is_pure_module_declaration(&link(
        "crates/a/src/tools.rs",
        "crates/a/src/tools/deep/views.rs"
    )));
    assert!(!is_pure_module_declaration(&calls(
        "crates/a/src/tools.rs",
        "crates/a/src/tools/views.rs"
    )));
    assert!(!is_pure_module_declaration(&link("not-rust.txt", "x.rs")));
}

/// 真实调用不能被"模块声明"顶掉：父文件里既有 `mod x;` 又有对子模块的调用，
/// 这仍然是拓扑边，双向依赖必须照旧被判成环。
#[test]
fn dsm_keeps_cycle_when_module_parent_really_uses_child() {
    let mut graph = Graph::new();
    for path in ["src/a/mod.rs", "src/a/child.rs"] {
        add_file(&mut graph, path, 10);
    }
    let run = add_symbol(&mut graph, "src/a/mod.rs", "run", NodeKind::Function, 2);
    let child = add_symbol(&mut graph, "src/a/child.rs", "child", NodeKind::Function, 2);
    // 子 → 父：调用
    add_edge(
        &mut graph,
        &child,
        &run,
        Relation::Calls,
        "src/a/child.rs",
        3,
    );
    // 父 → 子：既有 `mod child;`，也有真实调用（后者不是纯声明）
    add_edge(
        &mut graph,
        &run,
        &child,
        Relation::Imports,
        "src/a/mod.rs",
        1,
    );
    add_edge(&mut graph, &run, &child, Relation::Calls, "src/a/mod.rs", 5);

    let view = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::File,
            ..DsmOptions::default()
        },
    );
    assert_eq!(view.cycle_blocks.len(), 1, "真实调用必须保住这个环");
    assert!(view.items.iter().all(|item| item.is_cycle));
}

/// 依赖矩阵与分层架构/CLI 共用代码环判定：SQL 反向耦合保留为可见格，但不报红、不进环块/MFAS。
#[test]
fn dsm_shared_table_coupling_stays_visible_without_code_cycle_marks() {
    let mut graph = Graph::new();
    let analytics_file = "crates/fin-warehouse/src/analytics.rs";
    let commit_file = "crates/fin-warehouse/src/commit.rs";
    for path in [analytics_file, commit_file] {
        add_file(&mut graph, path, 10);
    }
    let analytics = add_symbol(
        &mut graph,
        analytics_file,
        "percentile",
        NodeKind::Function,
        44,
    );
    let writer = add_symbol(
        &mut graph,
        commit_file,
        "upsert_valuations",
        NodeKind::Function,
        258,
    );
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "table:valuation".into(),
        label: "valuation".into(),
        kind: NodeKind::DbTable,
        file: analytics_file.into(),
        line: 50,
        end_line: 50,
        signature: None,
        language: Some("sql".into()),
    });
    add_edge(
        &mut graph,
        &analytics,
        &writer,
        Relation::Imports,
        analytics_file,
        9,
    );
    add_edge(
        &mut graph,
        &writer,
        "table:valuation",
        Relation::WritesTable,
        commit_file,
        258,
    );

    let view = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::File,
            ..DsmOptions::default()
        },
    );
    assert_eq!(view.items.len(), 2);
    let total: usize = view.cells.iter().map(|cell| cell.count).sum();
    assert_eq!(total, 2, "代码 import 与 SQL 写表两条边都保留在矩阵");
    assert!(view.cycle_blocks.is_empty(), "{:?}", view.cycle_blocks);
    assert!(view.mfas_edges.is_empty(), "{:?}", view.mfas_edges);
    assert!(view.items.iter().all(|item| !item.is_cycle));
    assert!(view.cells.iter().all(|cell| !cell.is_cycle));
    assert!(
        view.cells.iter().all(|cell| !cell.in_upper_triangle),
        "代码 DAG 顺序下唯一反向边是 SQL 耦合，不能标成代码层违例"
    );
    let row = |id: &str| {
        view.items
            .iter()
            .position(|item| item.id == id)
            .expect("矩阵项")
    };
    let (analytics_item, commit_item) = (
        row(&format!("file:{analytics_file}")),
        row(&format!("file:{commit_file}")),
    );
    let sql_reverse = view
        .cells
        .iter()
        .find(|cell| cell.row == commit_item && cell.column == analytics_item)
        .expect("SQL commit→analytics 格仍在矩阵中");
    assert_eq!(sql_reverse.count, 1);
    assert_eq!(sql_reverse.uses_direction, DsmDirection::Mutual);
    assert!(!sql_reverse.is_cycle && !sql_reverse.in_upper_triangle);
    assert!(!sql_reverse.mfas_recommended);
}

/// 纯模块声明边留在矩阵里，但不能被当成"上三角违例"报红。
#[test]
fn dsm_pure_declaration_edges_are_not_flagged_as_upper_triangle() {
    let mut graph = Graph::new();
    for path in ["src/a/mod.rs", "src/a/child.rs"] {
        add_file(&mut graph, path, 10);
    }
    let run = add_symbol(&mut graph, "src/a/mod.rs", "run", NodeKind::Function, 2);
    let child = add_symbol(&mut graph, "src/a/child.rs", "child", NodeKind::Function, 2);
    add_edge(
        &mut graph,
        &child,
        &run,
        Relation::Calls,
        "src/a/child.rs",
        3,
    );
    add_edge(
        &mut graph,
        &run,
        &child,
        Relation::Imports,
        "src/a/mod.rs",
        1,
    );

    let view = dsm_view(
        &graph,
        &DsmOptions {
            granularity: DsmGranularity::File,
            ..DsmOptions::default()
        },
    );
    let declared = view
        .cells
        .iter()
        .find(|cell| {
            view.items[cell.row].path == "src/a/mod.rs"
                && view.items[cell.column].path == "src/a/child.rs"
        })
        .expect("模块声明格");
    assert_eq!(declared.count, 1, "声明边仍要在矩阵里可见");
    assert!(
        !declared.in_upper_triangle,
        "纯模块声明不参与拓扑，行列先后没有语义，不能报上三角违例"
    );
}
