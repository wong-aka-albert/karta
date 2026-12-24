//! Phase 3 核心修复的回归测试:
//!
//! - `P1-CORE-2`:副作用摘要 Must/May 模态不误升,`may_throw` 跨 callee 传播;
//! - `P1-CORE-3`:`try`/`finally` 的早退不贯穿成 200、异常经过 `finally`、全早退不接正常出口;
//! - `P1-CORE-8`:路由挂载重写端点 ID 时同步改写流程事实,全量重建不读旧挂载表;
//! - `P2-5`:旧入口摘要的 `include_callers` 前置步骤遵守 `max_steps` 且步数正确。
//!
//! 测试只走公开 API,便于后续重构内部实现时不失效。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashSet};

use karta_analysis::flow::{FlowOptions, entry_flow_view};
use karta_analysis::{
    BranchSemantic, BusinessCfg, CfgBuilder, CfgExtractor, CfgExtractorRegistry, CfgOutline,
    CfgTry, FnCfgTarget, IcfgBuildOptions, IcfgNodeKind, LazyCfgCache, SourceReader, SourceSlice,
    build_business_icfg,
};
use karta_index::mount::{MountTable, apply_fragment, collect};
use karta_index::{
    Extractor, ExtractorRegistry, FileFragment, GraphFile, IndexCache, IndexManifest, IndexOptions,
    Mount, SCHEMA_VERSION, SourceFile, build_index_cached, display_path,
};
use karta_model::{
    ClientInterceptorFact, Confidence, Edge, EdgeScope, EffectKind, EffectModality,
    EffectSummaryTable, ExceptionMapping, FlowFileFacts, FlowIndex, Graph, Language, MayThrowFact,
    MiddlewareBinding, MiddlewareScope, Node, NodeKind, PipelineSlot, Provenance, RawEffect,
    Relation, Result, build_effect_summary,
};
use karta_view::outcome_projection;

// ---------------------------------------------------------------------------
// P1-CORE-2 摘要模态与 may_throw 传播
// ---------------------------------------------------------------------------

fn call_edge(src: &str, dst: &str, line: u32) -> Edge {
    Edge {
        src: src.into(),
        dst: dst.into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some("src/lib.rs".into()),
        line,
        scope: EdgeScope::Production,
        provenance: Provenance::HeuristicAst,
    }
}

fn function_node(id: &str) -> Node {
    Node {
        doc: None,
        deprecated: false,
        id: id.into(),
        label: id.rsplit("::").next().unwrap_or(id).to_string(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line: 1,
        end_line: 9,
        signature: None,
        language: Some("rust".into()),
    }
}

#[test]
fn effect_summary_keeps_may_modality_next_to_must_of_the_same_kind() {
    let mut graph = Graph::new();
    graph.add_node(function_node("f"));
    let facts = FlowFileFacts {
        raw_effects: vec![
            RawEffect {
                fn_id: "f".into(),
                kind: EffectKind::DbWrite,
                resource: "orders".into(),
                file: "src/lib.rs".into(),
                line: 2,
                ..RawEffect::default()
            },
            RawEffect {
                fn_id: "f".into(),
                kind: EffectKind::DbWrite,
                resource: "audit_logs".into(),
                file: "src/lib.rs".into(),
                line: 3,
                conditional: true,
                ..RawEffect::default()
            },
        ],
        ..FlowFileFacts::default()
    };
    let table = build_effect_summary(&graph, &BTreeMap::from([("src/lib.rs".into(), facts)]));
    let effects = table.effects_for("f");
    let modality = |resource: &str| {
        effects
            .iter()
            .find(|effect| effect.resource == resource)
            .map(|effect| effect.modality)
    };
    assert_eq!(modality("orders"), Some(EffectModality::Must));
    assert_eq!(
        modality("audit_logs"),
        Some(EffectModality::May),
        "同 EffectKind 的条件写不能被 Must 位掩码误升: {effects:?}"
    );
    assert_eq!(
        table.resource_modalities.len(),
        table.resource_pool.len(),
        "逐资源模态必须与资源池一一对应"
    );
}

#[test]
fn may_throw_propagates_across_callees_before_pure_folding() {
    let mut graph = Graph::new();
    for id in ["handler", "validate", "check_auth", "format_only"] {
        graph.add_node(function_node(id));
    }
    graph.add_edge(call_edge("handler", "validate", 2));
    graph.add_edge(call_edge("validate", "check_auth", 3));
    let facts = FlowFileFacts {
        may_throw: vec![MayThrowFact {
            fn_id: "check_auth".into(),
            error_type: "Unauthorized".into(),
            http_status: Some(401),
            file: "src/lib.rs".into(),
            line: 4,
            conditional: true,
        }],
        ..FlowFileFacts::default()
    };
    let table = build_effect_summary(&graph, &BTreeMap::from([("src/lib.rs".into(), facts)]));
    for id in ["check_auth", "validate", "handler"] {
        let summary = table.get(id).unwrap_or_else(|| panic!("缺少 {id} 摘要"));
        assert!(
            !summary.is_pure_utility,
            "{id} 会(直接或间接)抛错,不能折叠成纯工具"
        );
    }
    let pure = table.get("format_only").expect("缺少纯工具摘要");
    assert!(pure.is_pure_utility);
}

#[test]
fn summary_table_round_trips_through_json_with_modalities() {
    let table = EffectSummaryTable {
        summaries: BTreeMap::new(),
        resource_pool: vec!["db_write:orders".into(), "db_write:audit".into()],
        resource_modalities: vec![EffectModality::Must, EffectModality::May],
        resource_scopes: Vec::new(),
    };
    let json = serde_json::to_string(&table).expect("序列化失败");
    let restored: EffectSummaryTable = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored, table);
    // 旧表(没有 resource_modalities 字段)仍能读回。
    let legacy: EffectSummaryTable =
        serde_json::from_str(r#"{"summaries":{},"resource_pool":["db_write:orders"]}"#)
            .expect("旧表必须可反序列化");
    assert!(legacy.resource_modalities.is_empty());
}

// ---------------------------------------------------------------------------
// P1-CORE-3 try/finally 控制流
// ---------------------------------------------------------------------------

/// 测试用源码读取器:任何文件都返回同一份占位源码。
#[derive(Debug)]
struct FixedReader;

impl SourceReader for FixedReader {
    fn read_source(&self, rel_path: &str) -> Result<Option<SourceSlice>> {
        Ok(Some(SourceSlice {
            path: rel_path.into(),
            hash: "source-v1".into(),
            language: Language::Rust,
            source: "fn placeholder() {}".into(),
        }))
    }
}

/// 按目标函数名返回手工拼装的 `try/finally` CFG。
#[derive(Debug)]
struct TryFinallyExtractor;

impl CfgExtractor for TryFinallyExtractor {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        Ok(targets
            .iter()
            .map(|target| {
                let outline = match target.name.as_str() {
                    "guarded" => CfgOutline::seq(vec![
                        CfgOutline::try_region(
                            CfgTry::new(
                                2,
                                "",
                                CfgOutline::seq(vec![
                                    CfgOutline::branch(
                                        BranchSemantic::Guard,
                                        3,
                                        "!ok",
                                        CfgOutline::early_exit(3, "return 401", false),
                                    ),
                                    CfgOutline::call(4, "write_db()", Some("write_db".into())),
                                ]),
                            )
                            .with_finally(CfgOutline::call(
                                5,
                                "unlock()",
                                Some("unlock".into()),
                            )),
                        ),
                        CfgOutline::call(6, "after()", Some("after".into())),
                    ]),
                    "all_exit" => CfgOutline::try_region(
                        CfgTry::new(2, "", CfgOutline::early_exit(3, "throw NotFound", true))
                            .with_finally(CfgOutline::call(4, "unlock()", Some("unlock".into()))),
                    ),
                    _ => CfgOutline::action(target.start_line, "noop"),
                };
                CfgBuilder::new(
                    target.fn_id.clone(),
                    file.path,
                    Language::Rust,
                    (target.start_line, target.end_line),
                )
                .build(&outline)
            })
            .collect())
    }
}

fn flow_graph() -> Graph {
    let mut graph = Graph::new();
    for (id, line) in [("guarded", 1), ("all_exit", 20)] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: id.into(),
            kind: NodeKind::Function,
            file: "src/handler.rs".into(),
            line,
            end_line: line + 8,
            signature: None,
            language: Some("rust".into()),
        });
    }
    graph
}

fn build_icfg(entry: &str) -> karta_analysis::BusinessIcfg {
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(TryFinallyExtractor));
    build_business_icfg(
        &flow_graph(),
        entry,
        &IcfgBuildOptions::default(),
        &registry,
        &FixedReader,
        &LazyCfgCache::default(),
    )
}

#[test]
fn early_exit_through_finally_never_becomes_the_success_path() {
    let icfg = build_icfg("guarded");
    let projection = outcome_projection(&icfg);
    let labels_of = |ids: &[String]| -> Vec<String> {
        ids.iter()
            .filter_map(|id| icfg.node(id).map(|node| node.label.clone()))
            .collect()
    };
    let unauthorized = projection
        .outcomes
        .iter()
        .find(|row| row.http_status == 401)
        .unwrap_or_else(|| panic!("缺少 401 终态: {:#?}", projection.outcomes));
    assert!(unauthorized.is_early_exit);
    assert!(
        unauthorized.guards.iter().any(|term| !term.is_empty()),
        "早退终态应保留分支守卫(否则会把无条件 200 和条件 401 混为一谈): {:?}",
        unauthorized.guards
    );
    let early_path = labels_of(&unauthorized.path_node_ids);
    assert!(
        early_path.iter().any(|label| label == "unlock()"),
        "早退路径必须经过 finally: {early_path:?}"
    );
    assert!(
        !early_path.iter().any(|label| label == "write_db()"),
        "早退路径不能贯穿 finally 继续写库: {early_path:?}"
    );
    assert!(
        !early_path.iter().any(|label| label == "after()"),
        "早退路径不能继续到后续语句: {early_path:?}"
    );
    let ok = projection
        .outcomes
        .iter()
        .find(|row| row.http_status == 200)
        .unwrap_or_else(|| panic!("缺少 200 终态: {:#?}", projection.outcomes));
    let ok_path = labels_of(&ok.path_node_ids);
    assert!(ok_path.iter().any(|label| label == "write_db()"));
    assert!(ok_path.iter().any(|label| label == "unlock()"));
    assert!(ok_path.iter().any(|label| label == "after()"));
}

#[test]
fn all_early_exit_try_finally_has_no_normal_exit() {
    let icfg = build_icfg("all_exit");
    assert!(
        !icfg
            .nodes
            .iter()
            .any(|node| node.kind == IcfgNodeKind::NormalExit),
        "全部路径提前退出时不得出现正常出口"
    );
    let projection = outcome_projection(&icfg);
    assert!(
        projection.outcomes.iter().all(|row| row.http_status != 200),
        "全早退不得输出 200: {:#?}",
        projection.outcomes
    );
    let failure = projection
        .outcomes
        .iter()
        .find(|row| row.http_status == 500)
        .unwrap_or_else(|| panic!("缺少 500 终态: {:#?}", projection.outcomes));
    let labels: Vec<String> = failure
        .path_node_ids
        .iter()
        .filter_map(|id| icfg.node(id).map(|node| node.label.clone()))
        .collect();
    assert!(
        labels.iter().any(|label| label == "unlock()"),
        "未捕获异常必须先经过 finally: {labels:?}"
    );
}

// ---------------------------------------------------------------------------
// P1-CORE-8 路由挂载重写流程事实
// ---------------------------------------------------------------------------

fn mount_table(prefix: &str) -> MountTable {
    let file = "crates/a/src/lib.rs".to_string();
    let files = BTreeSet::from([file.clone()]);
    let mounts = vec![Mount {
        prefix: Some(prefix.into()),
        target: "router".into(),
        parent: None,
        file: file.clone(),
        line: 3,
    }];
    let (_, table, warnings) = collect(&mounts, &BTreeMap::new(), &HashSet::new(), &files);
    assert!(warnings.is_empty(), "挂载事实应当可解析: {warnings:?}");
    table
}

#[test]
fn mount_rewrite_updates_flow_fact_endpoint_ids() {
    let file = "crates/a/src/lib.rs".to_string();
    let local = "endpoint:http:GET:/posts".to_string();
    let mut fragment = FileFragment {
        nodes: vec![
            Node {
                doc: None,
                deprecated: false,
                id: format!("{file}::router"),
                label: "router".into(),
                kind: NodeKind::Function,
                file: file.clone(),
                line: 1,
                end_line: 10,
                signature: None,
                language: Some("rust".into()),
            },
            Node {
                doc: None,
                deprecated: false,
                id: local.clone(),
                label: "GET /posts".into(),
                kind: NodeKind::ApiEndpoint,
                file: file.clone(),
                line: 5,
                end_line: 5,
                signature: None,
                language: None,
            },
        ],
        flow_facts: FlowFileFacts {
            middlewares: vec![MiddlewareBinding {
                id: "auth".into(),
                label: "auth".into(),
                endpoint_id: Some(local.clone()),
                scope: MiddlewareScope::Route,
                slot: PipelineSlot::PreGuard,
                framework: "axum".into(),
                file: file.clone(),
                line: 1,
                ..MiddlewareBinding::default()
            }],
            exception_mappings: vec![ExceptionMapping {
                endpoint_id: Some(local.clone()),
                error_type: "NotFound".into(),
                http_status: 404,
                file: file.clone(),
                line: 2,
                ..ExceptionMapping::default()
            }],
            frontend_clients: vec![ClientInterceptorFact {
                client: "fetch".into(),
                endpoint_id: Some(local.clone()),
                interceptor: "res.ok guard".into(),
                slot: PipelineSlot::PostTransform,
                file: file.clone(),
                line: 3,
                ..ClientInterceptorFact::default()
            }],
            ..FlowFileFacts::default()
        },
        ..FileFragment::default()
    };
    let stats = apply_fragment(&mut fragment, &MountTable::default(), &mount_table("/api"));
    assert_eq!(stats.rewritten, 1);
    let rewritten = "endpoint:http:GET:/api/posts".to_string();
    assert!(
        fragment.nodes.iter().any(|node| node.id == rewritten),
        "端点应带上挂载前缀"
    );
    assert_eq!(
        fragment.flow_facts.middlewares[0].endpoint_id.as_deref(),
        Some(rewritten.as_str()),
        "中间件绑定必须跟着端点改 ID"
    );
    assert_eq!(
        fragment.flow_facts.exception_mappings[0]
            .endpoint_id
            .as_deref(),
        Some(rewritten.as_str())
    );
    assert_eq!(
        fragment.flow_facts.frontend_clients[0]
            .endpoint_id
            .as_deref(),
        Some(rewritten.as_str())
    );
}

/// 桩解析器:从 `ENDPOINT <path>` / `MOUNT <prefix> <target>` 标记行产出测试分片。
#[derive(Debug)]
struct MarkerExtractor;

impl Extractor for MarkerExtractor {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
        let mut fragment = FileFragment::default();
        let function = format!("{}::router", file.path);
        fragment.nodes.push(Node {
            doc: None,
            deprecated: false,
            id: function.clone(),
            label: "router".into(),
            kind: NodeKind::Function,
            file: file.path.into(),
            line: 1,
            end_line: 20,
            signature: None,
            language: Some("rust".into()),
        });
        for (index, line) in file.source.lines().enumerate() {
            let line_number = u32::try_from(index + 1).unwrap_or(1);
            if let Some(path) = line.trim().strip_prefix("ENDPOINT ") {
                let id = karta_index::http_endpoint_id("GET", path.trim())
                    .unwrap_or_else(|| panic!("非法端点标记: {line}"));
                fragment.nodes.push(Node {
                    doc: None,
                    deprecated: false,
                    id: id.clone(),
                    label: "GET route".into(),
                    kind: NodeKind::ApiEndpoint,
                    file: file.path.into(),
                    line: line_number,
                    end_line: line_number,
                    signature: None,
                    language: None,
                });
                fragment.edges.push(Edge {
                    src: id.clone(),
                    dst: function.clone(),
                    relation: Relation::HandledBy,
                    confidence: Confidence::Extracted,
                    file: Some(file.path.into()),
                    line: line_number,
                    scope: EdgeScope::Production,
                    provenance: Provenance::HeuristicAst,
                });
                fragment.flow_facts.middlewares.push(MiddlewareBinding {
                    id: format!("auth:{}", file.path),
                    label: "auth".into(),
                    endpoint_id: Some(id),
                    scope: MiddlewareScope::Route,
                    slot: PipelineSlot::PreGuard,
                    framework: "axum".into(),
                    file: file.path.into(),
                    line: line_number,
                    ..MiddlewareBinding::default()
                });
            }
            if let Some(rest) = line.trim().strip_prefix("MOUNT ") {
                let mut parts = rest.split_whitespace();
                let prefix = parts.next().unwrap_or_default();
                let target = parts.next().unwrap_or_default();
                fragment.mounts.push(Mount {
                    prefix: Some(prefix.to_string()),
                    target: target.to_string(),
                    parent: None,
                    file: file.path.into(),
                    line: line_number,
                });
            }
        }
        Ok(fragment)
    }
}

fn write_file(root: &std::path::Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("创建目录失败");
    }
    std::fs::write(path, contents).expect("写文件失败");
}

fn registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(MarkerExtractor));
    registry
}

#[test]
fn full_rebuild_does_not_strip_literal_prefix_with_stale_mounts() {
    let dir = tempfile::tempdir().expect("临时目录");
    write_file(
        &dir.path().canonicalize().expect("canonicalize"),
        "crates/a/src/lib.rs",
        "// router\n// literal route\nENDPOINT /api/posts\n",
    );
    let root = dir.path().canonicalize().expect("canonicalize");
    // 旧清单声称该函数挂在 `/api` 下(上一轮的事实),但本轮是全量重建:
    // 字面路由 `/api/posts` 不能被当成"旧前缀"剥成 `/posts`。
    let mut stale = IndexManifest::new(&root, "stale-extractor");
    stale.mounts.insert(
        "crates/a/src/lib.rs".into(),
        vec![Mount {
            prefix: Some("/api".into()),
            target: "router".into(),
            parent: None,
            file: "crates/a/src/lib.rs".into(),
            line: 2,
        }],
    );
    let cache = IndexCache {
        graph: None,
        manifest: Some(stale),
        warnings: Vec::new(),
    };
    let result =
        build_index_cached(&root, &IndexOptions::default(), &registry(), &cache).expect("索引失败");
    assert!(
        result.graph.node("endpoint:http:GET:/api/posts").is_some(),
        "字面路由前缀必须保留: {:?}",
        result
            .graph
            .nodes()
            .filter(|node| node.kind == NodeKind::ApiEndpoint)
            .map(|node| node.id.clone())
            .collect::<Vec<_>>()
    );
    assert!(result.graph.node("endpoint:http:GET:/posts").is_none());
}

#[test]
fn incremental_mount_change_rewrites_reused_endpoint_facts() {
    let dir = tempfile::tempdir().expect("临时目录");
    let root = dir.path().canonicalize().expect("canonicalize");
    write_file(
        &root,
        "crates/a/src/routes.rs",
        "// router\n// register\nENDPOINT /posts\n",
    );
    write_file(
        &root,
        "crates/a/src/lib.rs",
        "// mount\nMOUNT /api routes::router\n",
    );
    let options = IndexOptions::default();
    let first = build_index_cached(&root, &options, &registry(), &IndexCache::default())
        .expect("首次索引失败");
    let mounted = "endpoint:http:GET:/api/posts".to_string();
    assert!(first.graph.node(&mounted).is_some());
    let pipeline = first
        .graph
        .flow_index
        .as_ref()
        .and_then(|flow| flow.pipeline(&mounted))
        .unwrap_or_else(|| panic!("缺少 {mounted} 的管道"));
    assert!(
        pipeline
            .stages
            .iter()
            .flat_map(|stage| stage.steps.iter())
            .any(|step| step.label == "auth" && step.file == "crates/a/src/routes.rs"),
        "挂载后中间件应仍绑定在带前缀的端点上: {pipeline:?}"
    );

    let root_text = display_path(&root);
    let cache = IndexCache {
        graph: Some(GraphFile::from_parts(&first.graph, &root_text, Vec::new())),
        manifest: Some(first.manifest.clone()),
        warnings: Vec::new(),
    };
    assert_eq!(
        cache.graph.as_ref().map(|graph| graph.schema),
        Some(SCHEMA_VERSION)
    );
    // 只改挂载文件:routes.rs 的端点/事实走复用,lib.rs 重新解析出 `/v2`。
    write_file(
        &root,
        "crates/a/src/lib.rs",
        "// mount\nMOUNT /v2 routes::router\n",
    );
    let second = build_index_cached(&root, &options, &registry(), &cache).expect("增量索引失败");
    let remounted = "endpoint:http:GET:/v2/posts".to_string();
    assert!(
        second.graph.node(&remounted).is_some(),
        "复用端点必须按新挂载重写: {:?}",
        second
            .graph
            .nodes()
            .filter(|node| node.kind == NodeKind::ApiEndpoint)
            .map(|node| node.id.clone())
            .collect::<Vec<_>>()
    );
    let pipeline = second
        .graph
        .flow_index
        .as_ref()
        .and_then(|flow| flow.pipeline(&remounted))
        .unwrap_or_else(|| panic!("缺少 {remounted} 的管道"));
    assert!(
        pipeline
            .stages
            .iter()
            .flat_map(|stage| stage.steps.iter())
            .any(|step| step.label == "auth"),
        "端点 ID 重写后,复用的中间件事实必须跟着改 ID: {pipeline:?}"
    );
}

#[test]
fn frontend_interceptor_bound_to_a_does_not_leak_to_b() {
    let mut graph = Graph::new();
    let left = "endpoint:http:GET:/a";
    let right = "endpoint:http:GET:/b";
    for id in [left, right] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: id.into(),
            kind: NodeKind::ApiEndpoint,
            file: "web/src/api.ts".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: None,
        });
    }
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "web/src/api.ts::caller".into(),
        label: "caller".into(),
        kind: NodeKind::Function,
        file: "web/src/api.ts".into(),
        line: 5,
        end_line: 6,
        signature: None,
        language: Some("typescript".into()),
    });
    for dst in [left, right] {
        graph.add_edge(Edge {
            src: "web/src/api.ts::caller".into(),
            dst: dst.into(),
            relation: Relation::CallsEndpoint,
            confidence: Confidence::Extracted,
            file: Some("web/src/api.ts".into()),
            line: 5,
            scope: EdgeScope::Production,
            provenance: Provenance::HeuristicAst,
        });
    }
    let facts = FlowFileFacts {
        frontend_clients: vec![ClientInterceptorFact {
            client: "axios".into(),
            endpoint_id: Some(left.into()),
            interceptor: "401 -> login".into(),
            slot: PipelineSlot::PostTransform,
            file: "web/src/api.ts".into(),
            line: 6,
            ..ClientInterceptorFact::default()
        }],
        ..FlowFileFacts::default()
    };
    let index = FlowIndex::build(&graph, BTreeMap::from([("web/src/api.ts".into(), facts)]));
    let right_pipeline = index.pipeline(right).expect("缺少端点 B 的管道");
    assert!(
        !right_pipeline
            .frontend_clients
            .iter()
            .any(|fact| fact.interceptor == "401 -> login"),
        "绑定在端点 A 的拦截器不能泄漏到同文件调用的端点 B"
    );
}

// ---------------------------------------------------------------------------
// P2-5 旧入口摘要的 include_callers 预算
// ---------------------------------------------------------------------------

#[test]
fn include_callers_prefix_obeys_max_steps_and_updates_lane_counts() {
    let mut graph = Graph::new();
    let handler = "src/routes.rs::get_user".to_string();
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: handler.clone(),
        label: "get_user".into(),
        kind: NodeKind::Function,
        file: "src/routes.rs".into(),
        line: 1,
        end_line: 3,
        signature: None,
        language: Some("rust".into()),
    });
    let endpoint = "endpoint:http:GET:/api/users".to_string();
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: endpoint.clone(),
        label: "GET /api/users".into(),
        kind: NodeKind::ApiEndpoint,
        file: "src/routes.rs".into(),
        line: 1,
        end_line: 1,
        signature: None,
        language: None,
    });
    graph.add_edge(Edge {
        src: endpoint.clone(),
        dst: handler,
        relation: Relation::HandledBy,
        confidence: Confidence::Extracted,
        file: Some("src/routes.rs".into()),
        line: 1,
        scope: EdgeScope::Production,
        provenance: Provenance::HeuristicAst,
    });
    for index in 0..12 {
        let file = format!("web/src/caller{index}.ts");
        let caller = format!("{file}::call{index}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: caller.clone(),
            label: format!("call{index}"),
            kind: NodeKind::Function,
            file: file.clone(),
            line: 1,
            end_line: 2,
            signature: None,
            language: Some("typescript".into()),
        });
        graph.add_edge(Edge {
            src: caller,
            dst: endpoint.clone(),
            relation: Relation::CallsEndpoint,
            confidence: Confidence::Extracted,
            file: Some(file),
            line: 2,
            scope: EdgeScope::Production,
            provenance: Provenance::HeuristicAst,
        });
    }
    let view = entry_flow_view(
        &graph,
        Some(&endpoint),
        &FlowOptions {
            max_steps: 4,
            ..FlowOptions::default()
        },
    );
    assert_eq!(
        view.steps.len(),
        10,
        "前置调用方步骤必须遵守 max_steps(夹到下限 10)"
    );
    assert_eq!(view.truncate_reason.as_deref(), Some("max_steps"));
    for (index, step) in view.steps.iter().enumerate() {
        assert_eq!(step.step_index, index + 1);
    }
    let mut expected: BTreeMap<String, usize> = BTreeMap::new();
    for step in &view.steps {
        *expected.entry(step.src_lane.clone()).or_default() += 1;
        if step.cross_lane {
            *expected.entry(step.dst_lane.clone()).or_default() += 1;
        }
    }
    for lane in &view.lanes {
        assert_eq!(
            lane.step_count,
            expected.get(&lane.id).copied().unwrap_or(0),
            "泳道 {} 的 step_count 必须包含前置调用方步骤",
            lane.id
        );
    }
}
