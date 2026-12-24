#![forbid(unsafe_code)]

//! 真实本仓业务流自举门禁：只读源码，不写工作区 `.karta`，也不启动服务。

use std::path::PathBuf;

use karta_analysis::{
    AnalysisMode, CfgExtractorRegistry, IcfgBuildOptions, LazyCfgCache, build_business_icfg,
};
use karta_index::{ExtractorRegistry, IndexOptions};
use karta_view::business_flow_view_from_icfg;
use karta_viz_server::WorkspaceSourceReader;

fn languages() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    for extractor in karta_js::extractors() {
        registry.register(extractor);
    }
    registry.register(Box::new(karta_python::PythonExtractor::new()));
    registry.register(Box::new(karta_go::GoExtractor::new()));
    registry.register(Box::new(karta_java::JavaExtractor::new()));
    registry.register(Box::new(karta_cpp::CppExtractor::new()));
    registry
}

fn cfg_languages() -> CfgExtractorRegistry {
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    for extractor in karta_js::cfg_extractors() {
        registry.register(extractor);
    }
    registry.register(Box::new(karta_python::PythonExtractor::new()));
    registry.register(Box::new(karta_go::GoExtractor::new()));
    registry.register(Box::new(karta_java::JavaExtractor::new()));
    registry.register(Box::new(karta_cpp::CppExtractor::new()));
    registry
}

#[test]
fn real_export_flow_is_bounded_single_root_and_free_of_recursive_clients() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("定位真实仓库根");
    let (graph, _) = karta_artifacts::build_index(
        &root,
        &IndexOptions {
            threads: 1,
            ..IndexOptions::default()
        },
        &languages(),
    )
    .expect("索引真实仓库");
    let entry = "endpoint:http:GET:/api/export";
    assert!(graph.node(entry).is_some(), "真实仓库必须发现 {entry}");
    let arch_spec_effect = graph
        .flow_index
        .as_ref()
        .expect("真实索引必须带流程摘要")
        .effect_summary
        .effects_for("crates/karta-viz-server/src/api/export.rs::Bridge::get_export")
        .into_iter()
        .find(|effect| {
            effect.kind == karta_model::EffectKind::StateMut && effect.resource == "arch_spec"
        })
        .expect("Reflexion 分支必须保留配置缓存写摘要");
    assert_eq!(
        arch_spec_effect.modality,
        karta_model::EffectModality::May,
        "if view == ExportView::Reflexion 内的 current_spec 调用不得冒泡成 Must"
    );

    let options = IcfgBuildOptions::default();
    let hard_node_cap = options.flow.max_nodes.clamp(10, 400);
    let reader = WorkspaceSourceReader::with_defaults(&root);
    let icfg = build_business_icfg(
        &graph,
        entry,
        &options,
        &cfg_languages(),
        &reader,
        &LazyCfgCache::default(),
    );
    let view = business_flow_view_from_icfg(
        &graph,
        &entry.to_string(),
        &options.flow,
        icfg,
        AnalysisMode::FullIcfg,
    );

    assert!(
        !view.icfg_nodes.iter().any(|node| {
            node.id == "crates/karta-viz-server/src/api/export.rs::Bridge::get_export#truncated"
        }),
        "GET /api/export 的具名 handler 不得整体退化为 summarized boundary"
    );
    assert!(
        view.icfg_nodes.len() > 20,
        "get_export 必须真实展开参数校验与导出分支: actual={}",
        view.icfg_nodes.len()
    );
    assert!(
        view.icfg_nodes
            .iter()
            .any(|node| node.label.contains("ExportView::from_token")),
        "GET /api/export 聚焦分支必须保留参数解析与 ExportView::from_token 校验"
    );
    assert!(
        view.outcomes.iter().any(|row| row.http_status == 400),
        "GET /api/export 聚焦分支应导出 400 参数校验早退终态: outcomes={:?}",
        view.outcomes
            .iter()
            .map(|row| (row.http_status, row.outcome_label.as_str()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        view.decision_tree.len(),
        1,
        "被调函数 Entry 不得成为额外顶层根: roots={:?}",
        view.decision_tree
            .iter()
            .map(|node| node.id.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(view.decision_tree[0].id, entry);
    assert!(
        !view.outcomes.is_empty(),
        "真实 export 主链路至少要保留一个可达终态; truncated={} reason={:?} nodes={}",
        view.truncated,
        view.truncate_reason,
        view.icfg_nodes.len()
    );
    assert!(
        view.icfg_nodes.len() <= hard_node_cap,
        "默认预算不得膨胀成审查中的上千节点: budget={hard_node_cap} actual={}",
        view.icfg_nodes.len()
    );
    assert!(
        view.icfg_nodes.iter().all(|node| {
            !(node.id.starts_with("client:post:") && node.id.contains(":client:response:"))
        }),
        "响应拦截器不得再次包装 client:response 终态"
    );
    let labels: Vec<&str> = view
        .pipeline
        .stages
        .iter()
        .flat_map(|stage| stage.steps.iter().map(|step| step.label.as_str()))
        .collect();
    for false_positive in ["&node.id", "&item.id", "&self"] {
        assert!(
            !labels.contains(&false_positive),
            "非 Axum 普通 layer 不得污染 export 管道: {false_positive}"
        );
    }
    assert!(
        view.outcomes.iter().all(|row| {
            !(row.http_status == 200
                && (row.outcome_label.contains("summarized")
                    || row.outcome_label.contains("truncated")))
        }),
        "摘要或截断边界不得伪造成 200 Outcome"
    );

    // 再覆盖一个含多层静态调用、循环与动态分派的真实函数入口，防止只把
    // HTTP 巨型分发器压成摘要后“假绿”。第二轮实测这里应有多终态且仍受预算约束。
    let run_entry = "crates/karta-cli/src/flow_cmd.rs::run";
    assert!(
        graph.node(run_entry).is_some(),
        "真实仓库必须发现 {run_entry}"
    );
    let run_options = IcfgBuildOptions::default();
    let run_icfg = build_business_icfg(
        &graph,
        run_entry,
        &run_options,
        &cfg_languages(),
        &reader,
        &LazyCfgCache::default(),
    );
    let run_view = business_flow_view_from_icfg(
        &graph,
        &run_entry.to_string(),
        &run_options.flow,
        run_icfg,
        AnalysisMode::FullIcfg,
    );
    assert_eq!(run_view.decision_tree.len(), 1, "run 只能有一个顶层根");
    assert!(
        run_view
            .icfg_nodes
            .iter()
            .any(|node| node.id == run_view.decision_tree[0].id),
        "决策根必须真实存在于 ICFG 节点集合"
    );
    assert!(
        run_view.outcomes.len() > 1,
        "真实 run 调用锥应保留多个终态，而不是被多态返回栈静默清空: {:#?}",
        run_view.outcomes
    );
    assert!(
        run_view.icfg_nodes.len() <= hard_node_cap,
        "run 也不得超过默认节点预算: {}",
        run_view.icfg_nodes.len()
    );
    assert!(!run_view.sequence_events.is_empty(), "run 时序不得为空");

    // 另一个端点必须进入自己的具名 handler，不携带 export 的兄弟分支。
    let status_entry = "endpoint:http:GET:/api/status";
    assert!(
        graph.node(status_entry).is_some(),
        "真实仓库必须发现 {status_entry}"
    );
    let status_icfg = build_business_icfg(
        &graph,
        status_entry,
        &options,
        &cfg_languages(),
        &reader,
        &LazyCfgCache::default(),
    );
    let status_view = business_flow_view_from_icfg(
        &graph,
        &status_entry.to_string(),
        &options.flow,
        status_icfg,
        AnalysisMode::FullIcfg,
    );
    assert_eq!(status_view.decision_tree.len(), 1);
    assert!(
        !status_view.icfg_nodes.iter().any(|node| {
            node.id == "crates/karta-viz-server/src/api/system.rs::Bridge::get_status#truncated"
                || node.label.contains("ExportView::from_token")
        }),
        "GET /api/status 必须聚焦自身分支，不得退化或被兄弟路由污染"
    );
    assert!(
        status_view
            .outcomes
            .iter()
            .any(|row| row.http_status == 200 && !row.is_early_exit),
        "GET /api/status 聚焦后应导出 200 Outcome: outcomes={:?}",
        status_view
            .outcomes
            .iter()
            .map(|row| (
                row.http_status,
                row.outcome_label.as_str(),
                row.is_early_exit
            ))
            .collect::<Vec<_>>()
    );
}
