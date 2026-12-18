//! 使用本仓真实 `.karta` 产物的视图集成与 release 性能验收。

#![cfg(feature = "fs")]

use std::path::Path;
use std::time::{Duration, Instant};

use karta_analysis::flow::{FlowOptions, entry_flow_view};
use karta_analysis::{QueryOptions, trace_paths};
use karta_index::{GraphFile, IndexManifest};
use karta_model::{EdgeScope, NodeKind, Relation};
use karta_view::{
    ArchOptions, ButterflyOptions, DomainOptions, DsmOptions, TreemapOptions, architecture_view,
    audit_overlay, butterfly_view, domain_model_view, dsm_view, impact_overlay, treemap_view,
};

fn check_time(name: &str, started: Instant) {
    let elapsed = started.elapsed();
    // 本地产物不入库；干净 CI 没有它时只跳过这个集成用例。release 下严格执行预算。
    if !cfg!(debug_assertions) {
        assert!(
            elapsed < Duration::from_millis(100),
            "{name} 耗时 {elapsed:?}"
        );
    }
}

#[test]
fn self_repository_views_are_non_empty_and_bounded() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let graph_path = root.join(".karta/graph.json");
    if !graph_path.is_file() {
        return;
    }
    let file = GraphFile::load(&graph_path).expect("加载真实图");
    let manifest = IndexManifest::load(&root.join(".karta/manifest.json")).expect("加载清单");
    let graph = file.to_graph().expect("真实图有效");
    let call = graph
        .edges()
        .iter()
        .find(|edge| {
            edge.relation == Relation::Calls
                && edge.scope == EdgeScope::Production
                && graph.node(&edge.src).is_some_and(|node| {
                    matches!(node.kind, NodeKind::Function | NodeKind::Method)
                        && !node.is_test_heuristic()
                })
                && graph.node(&edge.dst).is_some_and(|node| {
                    matches!(node.kind, NodeKind::Function | NodeKind::Method)
                        && !node.is_test_heuristic()
                })
        })
        .expect("真实图有生产调用边");

    let started = Instant::now();
    let view = architecture_view(&graph, &ArchOptions::default());
    check_time("architecture", started);
    assert!(!view.nodes.is_empty() && !view.edges.is_empty());

    let started = Instant::now();
    let view = butterfly_view(&graph, Some(&call.src), &ButterflyOptions::default());
    check_time("butterfly", started);
    assert!(!view.nodes.is_empty());

    let started = Instant::now();
    let view = entry_flow_view(&graph, Some(&call.src), &FlowOptions::default());
    check_time("entry_flow", started);
    assert!(!view.nodes.is_empty() && !view.steps.is_empty());

    let started = Instant::now();
    let view = domain_model_view(&graph, &DomainOptions::default());
    check_time("domain_model", started);
    assert!(!view.nodes.is_empty() && !view.edges.is_empty());

    let started = Instant::now();
    let view = trace_paths(
        &graph,
        &call.src,
        &call.dst,
        &[Relation::Calls],
        &QueryOptions {
            depth: 4,
            limit: 20,
            ..QueryOptions::default()
        },
    );
    check_time("path", started);
    assert!(view.reachable && !view.edges.is_empty());

    let started = Instant::now();
    let view = dsm_view(&graph, &DsmOptions::default());
    check_time("dsm", started);
    assert!(!view.items.is_empty() && !view.cells.is_empty());

    let started = Instant::now();
    let view = treemap_view(&graph, &file, &TreemapOptions::default());
    check_time("treemap", started);
    assert!(!view.roots.is_empty() && view.total_files > 0);

    let started = Instant::now();
    let view = audit_overlay(&graph, &file, &manifest);
    check_time("audit", started);
    assert!(!view.coverage.is_empty());
    assert!(!view.unresolved.is_empty() || !view.isolated_symbols.is_empty());

    let started = Instant::now();
    let view = impact_overlay(&graph, std::slice::from_ref(&call.dst), 3, 50);
    check_time("impact", started);
    assert!(!view.nodes.is_empty() && !view.files.is_empty());
}
