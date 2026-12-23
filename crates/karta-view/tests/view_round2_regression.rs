#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use karta_analysis::flow::FlowOptions;
use karta_analysis::{AnalysisMode, BusinessIcfg, IcfgEdge, IcfgEdgeKind, IcfgNode, IcfgNodeKind};
use karta_index::{
    Extractor, ExtractorRegistry, FileFragment, GraphFile, IndexCache, IndexOptions, SourceFile,
    build_index_cached, display_path, http_endpoint_id,
};
use karta_model::{
    ClientInterceptorFact, Confidence, Edge, EdgeScope, ExceptionMapping, FlowFileFacts, FlowIndex,
    Graph, Language, MiddlewareBinding, MiddlewareScope, Node, NodeKind, PipelineSlot, Provenance,
    Relation, RequestPipelineIr, Result,
};
use karta_view::{BusinessFlowView, DecisionTreeNode, business_flow_view_from_icfg, simplify_dnf};

fn node(id: &str, kind: IcfgNodeKind) -> IcfgNode {
    IcfgNode {
        id: id.into(),
        label: id.into(),
        kind,
        http_status: (kind == IcfgNodeKind::NormalExit).then_some(200),
        ..IcfgNode::default()
    }
}

fn edge(src: &str, dst: &str, kind: IcfgEdgeKind) -> IcfgEdge {
    IcfgEdge {
        src: src.into(),
        dst: dst.into(),
        kind,
        ..IcfgEdge::default()
    }
}

fn graph_node(graph: &mut Graph, id: &str, kind: NodeKind, file: &str) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.into(),
        label: id.into(),
        kind,
        file: file.into(),
        line: 1,
        end_line: 20,
        signature: None,
        language: Some("java".into()),
    });
}

fn project_with_pipeline(
    entry: &str,
    icfg: BusinessIcfg,
    pipeline: RequestPipelineIr,
) -> BusinessFlowView {
    let mut graph = Graph::new();
    graph_node(&mut graph, entry, NodeKind::ApiEndpoint, "src/Test.java");
    graph.set_flow_index(Some(FlowIndex {
        pipelines: BTreeMap::from([(entry.into(), pipeline)]),
        ..FlowIndex::default()
    }));
    business_flow_view_from_icfg(
        &graph,
        &entry.into(),
        &FlowOptions {
            max_depth: 256,
            max_nodes: 400,
            ..FlowOptions::default()
        },
        icfg,
        AnalysisMode::FullIcfg,
    )
}

fn flatten_decision<'a>(node: &'a DecisionTreeNode, output: &mut Vec<&'a DecisionTreeNode>) {
    output.push(node);
    for child in &node.children {
        flatten_decision(child, output);
    }
}

#[test]
fn decision_tree_expands_each_helper_call_and_keeps_both_caller_suffixes() {
    const ENTRY: &str = "endpoint:http:GET:/twice";
    let icfg = BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            node(ENTRY, IcfgNodeKind::Entry),
            node("call-first", IcfgNodeKind::CallSite),
            node("after-first", IcfgNodeKind::ActionBlock),
            node("call-second", IcfgNodeKind::CallSite),
            node("after-second", IcfgNodeKind::ActionBlock),
            node("caller#exit", IcfgNodeKind::NormalExit),
            node("helper#entry", IcfgNodeKind::Entry),
            node("helper#work", IcfgNodeKind::ActionBlock),
            node("helper#exit", IcfgNodeKind::NormalExit),
        ],
        edges: vec![
            edge(ENTRY, "call-first", IcfgEdgeKind::Next),
            edge("call-first", "helper#entry", IcfgEdgeKind::Call),
            edge("helper#entry", "helper#work", IcfgEdgeKind::Next),
            edge("helper#work", "helper#exit", IcfgEdgeKind::Next),
            IcfgEdge {
                converges_to: Some("call-first".into()),
                ..edge("helper#exit", "after-first", IcfgEdgeKind::Return)
            },
            edge("after-first", "call-second", IcfgEdgeKind::Next),
            edge("call-second", "helper#entry", IcfgEdgeKind::Call),
            IcfgEdge {
                converges_to: Some("call-second".into()),
                ..edge("helper#exit", "after-second", IcfgEdgeKind::Return)
            },
            edge("after-second", "caller#exit", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    };
    let view = project_with_pipeline(ENTRY, icfg, RequestPipelineIr::empty(ENTRY));
    let mut flattened = Vec::new();
    flatten_decision(&view.decision_tree[0], &mut flattened);

    let helper_entries: Vec<_> = flattened
        .iter()
        .filter(|node| node.id == "helper#entry")
        .collect();
    assert_eq!(
        helper_entries.len(),
        2,
        "两个调用上下文都必须展开同一 helper: {flattened:#?}"
    );
    assert!(
        helper_entries
            .iter()
            .all(|node| node.converges_to.is_none())
    );
    for (id, child) in [
        ("after-first", "call-second"),
        ("after-second", "caller#exit"),
    ] {
        let found: Vec<_> = flattened.iter().filter(|node| node.id == id).collect();
        assert_eq!(found.len(), 1, "缺少 {id}: {flattened:#?}");
        assert!(
            found[0].children.iter().any(|node| node.id == child),
            "{id} 的调用方后续步骤 {child} 不得被截断"
        );
    }
}

#[test]
fn decision_tree_still_deduplicates_sese_joins_in_one_call_context() {
    const ENTRY: &str = "endpoint:http:GET:/diamonds";
    const DEPTH: usize = 12;
    let mut nodes = vec![node(ENTRY, IcfgNodeKind::Entry)];
    let mut edges = vec![edge(ENTRY, "branch-0", IcfgEdgeKind::Next)];
    for index in 0..DEPTH {
        let branch = format!("branch-{index}");
        let left = format!("left-{index}");
        let right = format!("right-{index}");
        let join = format!("join-{index}");
        let mut branch_node = node(&branch, IcfgNodeKind::BranchHead);
        branch_node.predicate = Some(format!("p{index}"));
        nodes.extend([
            branch_node,
            node(&left, IcfgNodeKind::ActionBlock),
            node(&right, IcfgNodeKind::ActionBlock),
            node(&join, IcfgNodeKind::ActionBlock),
        ]);
        edges.extend([
            edge(&branch, &left, IcfgEdgeKind::True),
            edge(&branch, &right, IcfgEdgeKind::False),
            edge(&left, &join, IcfgEdgeKind::Next),
            edge(&right, &join, IcfgEdgeKind::Next),
        ]);
        if index + 1 == DEPTH {
            edges.push(edge(&join, "done", IcfgEdgeKind::Next));
        } else {
            edges.push(edge(
                &join,
                &format!("branch-{}", index + 1),
                IcfgEdgeKind::Next,
            ));
        }
    }
    nodes.push(node("done", IcfgNodeKind::NormalExit));
    let view = project_with_pipeline(
        ENTRY,
        BusinessIcfg {
            entry_id: ENTRY.into(),
            nodes,
            edges,
            ..BusinessIcfg::default()
        },
        RequestPipelineIr::empty(ENTRY),
    );
    let mut flattened = Vec::new();
    flatten_decision(&view.decision_tree[0], &mut flattened);
    assert!(
        flattened.len() <= DEPTH * 5 + 10,
        "同上下文的连续 if 仍须线性: {} nodes",
        flattened.len()
    );
    assert!(flattened.iter().any(|node| node.id == "done"));
    assert!(flattened.iter().any(|node| node.converges_to.is_some()));
}

#[test]
fn controller_exception_handler_covers_downstream_service_and_uses_simple_type_specificity() {
    const ENTRY: &str = "endpoint:http:GET:/orders";
    let mut service = node("service#throw", IcfgNodeKind::ExceptionExit);
    service.fn_id = Some("OrderService.load".into());
    service.exception_type = Some("java.io.IOException".into());
    let mut pipeline = RequestPipelineIr::empty(ENTRY);
    pipeline.handler_ids = vec!["OrderController.get".into()];
    pipeline.exceptions = vec![
        ExceptionMapping {
            handler_id: Some("OrderController.get".into()),
            error_type: "IOException".into(),
            http_status: 422,
            ..ExceptionMapping::default()
        },
        ExceptionMapping {
            global: true,
            // 全串比 IOException 长，但 simple name 只是通用 Exception。
            error_type: "com.example.very.long.package.Exception".into(),
            http_status: 500,
            ..ExceptionMapping::default()
        },
    ];
    let view = project_with_pipeline(
        ENTRY,
        BusinessIcfg {
            entry_id: ENTRY.into(),
            nodes: vec![node(ENTRY, IcfgNodeKind::Entry), service],
            edges: vec![edge(ENTRY, "service#throw", IcfgEdgeKind::Next)],
            ..BusinessIcfg::default()
        },
        pipeline,
    );
    assert_eq!(
        view.icfg_nodes
            .iter()
            .find(|node| node.id == "service#throw")
            .and_then(|node| node.http_status),
        Some(422),
        "控制器局部映射必须覆盖下游 service，且具体 IOException 优先于包名更长的 Exception"
    );
}

#[test]
fn unscoped_exception_mapping_does_not_match_anonymous_node() {
    const ENTRY: &str = "endpoint:http:GET:/anonymous";
    let mut exception = node("anonymous#throw", IcfgNodeKind::ExceptionExit);
    exception.exception_type = Some("IllegalStateException".into());
    let mut pipeline = RequestPipelineIr::empty(ENTRY);
    pipeline.exceptions = vec![ExceptionMapping {
        error_type: "IllegalStateException".into(),
        http_status: 418,
        ..ExceptionMapping::default()
    }];
    let view = project_with_pipeline(
        ENTRY,
        BusinessIcfg {
            entry_id: ENTRY.into(),
            nodes: vec![node(ENTRY, IcfgNodeKind::Entry), exception],
            edges: vec![edge(ENTRY, "anonymous#throw", IcfgEdgeKind::Next)],
            ..BusinessIcfg::default()
        },
        pipeline,
    );
    assert_eq!(
        view.icfg_nodes
            .iter()
            .find(|node| node.id == "anonymous#throw")
            .and_then(|node| node.http_status),
        None,
        "handler_id=None 与 fn_id=None 不构成作用域证据"
    );
}

fn single_service_exception(entry: &str, service_id: &str, fn_id: &str) -> BusinessIcfg {
    let mut service = node(service_id, IcfgNodeKind::ExceptionExit);
    service.fn_id = Some(fn_id.into());
    service.exception_type = Some("java.io.IOException".into());
    BusinessIcfg {
        entry_id: entry.into(),
        nodes: vec![node(entry, IcfgNodeKind::Entry), service],
        edges: vec![edge(entry, service_id, IcfgEdgeKind::Next)],
        ..BusinessIcfg::default()
    }
}

#[test]
fn controller_exception_handler_does_not_leak_to_another_endpoint() {
    const LEFT: &str = "endpoint:http:GET:/left";
    const RIGHT: &str = "endpoint:http:GET:/right";
    const LEFT_CONTROLLER: &str = "LeftController.get";
    const RIGHT_CONTROLLER: &str = "RightController.get";
    let mut graph = Graph::new();
    for (entry, controller) in [(LEFT, LEFT_CONTROLLER), (RIGHT, RIGHT_CONTROLLER)] {
        graph_node(&mut graph, entry, NodeKind::ApiEndpoint, "src/Routes.java");
        graph_node(
            &mut graph,
            controller,
            NodeKind::Method,
            "src/Controllers.java",
        );
        graph.add_edge(Edge {
            src: entry.into(),
            dst: controller.into(),
            relation: Relation::HandledBy,
            confidence: Confidence::Extracted,
            file: Some("src/Routes.java".into()),
            line: 1,
            scope: EdgeScope::Production,
            provenance: Provenance::HeuristicAst,
        });
    }
    let facts = FlowFileFacts {
        exception_mappings: vec![ExceptionMapping {
            handler_id: Some(LEFT_CONTROLLER.into()),
            error_type: "IOException".into(),
            http_status: 422,
            file: "src/Controllers.java".into(),
            ..ExceptionMapping::default()
        }],
        ..FlowFileFacts::default()
    };
    graph.set_flow_index(Some(FlowIndex::build(
        &graph,
        BTreeMap::from([("src/Controllers.java".into(), facts)]),
    )));
    let options = FlowOptions {
        max_depth: 100,
        max_nodes: 400,
        ..FlowOptions::default()
    };
    let left = business_flow_view_from_icfg(
        &graph,
        &LEFT.into(),
        &options,
        single_service_exception(LEFT, "left-service#throw", "LeftService.load"),
        AnalysisMode::FullIcfg,
    );
    let right = business_flow_view_from_icfg(
        &graph,
        &RIGHT.into(),
        &options,
        single_service_exception(RIGHT, "right-service#throw", "RightService.load"),
        AnalysisMode::FullIcfg,
    );
    let status = |view: &BusinessFlowView, id: &str| {
        view.icfg_nodes
            .iter()
            .find(|node| node.id == id)
            .and_then(|node| node.http_status)
    };
    assert_eq!(status(&left, "left-service#throw"), Some(422));
    assert_ne!(
        status(&right, "right-service#throw"),
        Some(422),
        "LeftController 的局部 @ExceptionHandler 不得泄漏到 RightController 端点"
    );
}

#[test]
fn endpoint_bound_interceptor_cannot_use_shared_owner_fn_to_reach_another_endpoint() {
    const LEFT: &str = "endpoint:http:GET:/a";
    const RIGHT: &str = "endpoint:http:GET:/b";
    const CALLER: &str = "web/src/api.ts::request";
    let mut graph = Graph::new();
    for entry in [LEFT, RIGHT] {
        graph_node(&mut graph, entry, NodeKind::ApiEndpoint, "web/src/api.ts");
    }
    graph_node(&mut graph, CALLER, NodeKind::Function, "web/src/api.ts");
    for entry in [LEFT, RIGHT] {
        graph.add_edge(Edge {
            src: CALLER.into(),
            dst: entry.into(),
            relation: Relation::CallsEndpoint,
            confidence: Confidence::Extracted,
            file: Some("web/src/api.ts".into()),
            line: 5,
            scope: EdgeScope::Production,
            provenance: Provenance::HeuristicAst,
        });
    }
    let facts = FlowFileFacts {
        frontend_clients: vec![
            ClientInterceptorFact {
                client: "axios".into(),
                owner_fn: Some(CALLER.into()),
                endpoint_id: Some(LEFT.into()),
                slot: PipelineSlot::PostTransform,
                interceptor: "bound to A".into(),
                file: "web/src/api.ts".into(),
                line: 6,
                ..ClientInterceptorFact::default()
            },
            ClientInterceptorFact {
                client: "axios".into(),
                owner_fn: Some(CALLER.into()),
                endpoint_id: None,
                slot: PipelineSlot::PostTransform,
                interceptor: "unbound owner fallback".into(),
                file: "web/src/api.ts".into(),
                line: 7,
                ..ClientInterceptorFact::default()
            },
        ],
        ..FlowFileFacts::default()
    };
    let index = FlowIndex::build(&graph, BTreeMap::from([("web/src/api.ts".into(), facts)]));
    let names = |entry: &str| -> BTreeSet<String> {
        index
            .pipeline(entry)
            .map(|pipeline| {
                pipeline
                    .frontend_clients
                    .iter()
                    .map(|fact| fact.interceptor.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    let left = names(LEFT);
    let right = names(RIGHT);
    assert!(left.contains("bound to A"));
    assert!(!right.contains("bound to A"));
    assert!(right.contains("unbound owner fallback"));
}

#[test]
fn dnf_keeps_partial_negation_progress_without_mutilating_boolean_expressions() {
    assert_eq!(
        simplify_dnf(vec![vec!["!(!a && b)".into()]]),
        vec![vec!["!(!a && b)".to_string()]]
    );
    assert_eq!(
        simplify_dnf(vec![vec!["!(a) && (b)".into()]]),
        vec![vec!["!(a) && (b)".to_string()]]
    );
    assert_eq!(
        simplify_dnf(vec![vec!["!(!(!a && b))".into()]]),
        vec![vec!["!a && b".to_string()]],
        "遇到不能继续拆的布尔表达式时，不得回退已经消除的双重否定"
    );
    assert_eq!(
        simplify_dnf(vec![vec!["!(!(!(a) && b))".into()]]),
        vec![vec!["!(a) && b".to_string()]],
        "不完整外层括号也不能让 atom 回退到原始字符串"
    );
}

/// 从标记行生成路由、挂载和中间件事实，用于走过真实的增量索引入口。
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
            end_line: 30,
            signature: None,
            language: Some("rust".into()),
        });
        for (index, line) in file.source.lines().enumerate() {
            let line_number = u32::try_from(index + 1).unwrap_or(1);
            let line = line.trim();
            if let Some(path) = line.strip_prefix("ENDPOINT ") {
                let id = http_endpoint_id("GET", path.trim())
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
                    id: format!("route-auth:{}", file.path),
                    label: "route auth".into(),
                    endpoint_id: Some(id),
                    scope: MiddlewareScope::Route,
                    slot: PipelineSlot::PreGuard,
                    framework: "test".into(),
                    file: file.path.into(),
                    line: line_number,
                    ..MiddlewareBinding::default()
                });
            } else if let Some(rest) = line.strip_prefix("MOUNT ") {
                let mut parts = rest.split_whitespace();
                let prefix = parts.next().unwrap_or_default();
                let target = parts.next().unwrap_or_default();
                fragment.mounts.push(karta_index::Mount {
                    prefix: Some(prefix.to_string()),
                    target: target.to_string(),
                    parent: None,
                    file: file.path.into(),
                    line: line_number,
                });
            } else if let Some(rest) = line.strip_prefix("BIND ") {
                let mut parts = rest.split_whitespace();
                let path = parts.next().unwrap_or_default();
                let binding_id = parts.next().unwrap_or_default();
                let endpoint =
                    http_endpoint_id("GET", path).unwrap_or_else(|| panic!("非法绑定端点: {line}"));
                fragment.flow_facts.middlewares.push(MiddlewareBinding {
                    id: binding_id.into(),
                    label: binding_id.into(),
                    endpoint_id: Some(endpoint),
                    scope: MiddlewareScope::Route,
                    slot: PipelineSlot::PreGuard,
                    framework: "test".into(),
                    file: file.path.into(),
                    line: line_number,
                    ..MiddlewareBinding::default()
                });
            }
        }
        Ok(fragment)
    }
}

fn marker_registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(MarkerExtractor));
    registry
}

fn write_file(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("创建测试目录");
    }
    std::fs::write(path, contents).expect("写入测试源码");
}

#[test]
fn mount_rewrites_only_touch_reused_files_flow_facts() {
    let dir = tempfile::tempdir().expect("临时目录");
    let root = dir.path().canonicalize().expect("canonicalize");
    write_file(
        &root,
        "crates/a/src/routes.rs",
        "// router\nENDPOINT /posts\n",
    );
    write_file(
        &root,
        "crates/a/src/lib.rs",
        "// mount\nMOUNT /api routes::router\n",
    );
    let options = IndexOptions::default();
    let first = build_index_cached(&root, &options, &marker_registry(), &IndexCache::default())
        .expect("首次索引");
    let old_endpoint = "endpoint:http:GET:/api/posts";
    assert!(first.graph.node(old_endpoint).is_some());
    let cache = IndexCache {
        graph: Some(GraphFile::from_parts(
            &first.graph,
            &display_path(&root),
            Vec::new(),
        )),
        manifest: Some(first.manifest.clone()),
        warnings: Vec::new(),
    };

    // routes.rs 复用并产生 /api/posts -> /api-v2/posts 映射；bindings.rs 当次
    // 新解析且已经过 apply_fragment，不能借用这张属于复用文件的映射表。
    write_file(
        &root,
        "crates/a/src/lib.rs",
        "// mount changed\nMOUNT /api-v2 routes::router\n",
    );
    write_file(
        &root,
        "crates/a/src/bindings.rs",
        "// fresh fragment\nENDPOINT /health\nBIND /api/posts literal-binding\n",
    );
    let second = build_index_cached(&root, &options, &marker_registry(), &cache).expect("增量索引");
    let new_endpoint = "endpoint:http:GET:/api-v2/posts";
    assert!(second.graph.node(new_endpoint).is_some());
    let reused_facts = second
        .manifest
        .flow_facts
        .get("crates/a/src/routes.rs")
        .expect("复用文件事实");
    assert!(
        reused_facts
            .middlewares
            .iter()
            .any(|binding| binding.endpoint_id.as_deref() == Some(new_endpoint)),
        "复用文件仍必须按 mount_rewrites 更新: {reused_facts:?}"
    );
    let fresh_facts = second
        .manifest
        .flow_facts
        .get("crates/a/src/bindings.rs")
        .expect("新解析文件事实");
    let literal = fresh_facts
        .middlewares
        .iter()
        .find(|binding| binding.id == "literal-binding")
        .expect("新解析的绑定");
    assert_eq!(literal.endpoint_id.as_deref(), Some(old_endpoint));
    assert!(
        !fresh_facts
            .middlewares
            .iter()
            .any(|binding| binding.id == "literal-binding"
                && binding.endpoint_id.as_deref() == Some(new_endpoint)),
        "新解析分片不得被复用文件的 mount_rewrites 二次改写: {fresh_facts:?}"
    );
}
