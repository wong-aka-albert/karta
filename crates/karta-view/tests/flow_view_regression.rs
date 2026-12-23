#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use karta_analysis::flow::FlowOptions;
use karta_analysis::{
    AnalysisMode, BusinessCfg, BusinessIcfg, CfgEdge, CfgEdgeKind, CfgExtractor,
    CfgExtractorRegistry, CfgNode, CfgNodeKind, EffectStatus, FlowEffect, FnCfgTarget,
    IcfgBuildOptions, IcfgEdge, IcfgEdgeKind, IcfgNode, IcfgNodeKind, LazyCfgCache, SourceReader,
    SourceSlice, build_business_icfg, reconcile_transactions,
};
use karta_index::SourceFile;
use karta_model::{
    ClientInterceptorFact, Confidence, Edge, EdgeScope, EffectKind, ExceptionMapping, FlowIndex,
    Graph, Language, Node, NodeKind, PipelineSlot, PipelineStep, Provenance, Relation,
    RequestPipelineIr, Result, TxPropagation,
};
use karta_view::{
    BusinessFlowView, DecisionTreeNode, FlowPhase, OutcomeProjection, business_flow_view_from_icfg,
    outcome_projection, simplify_dnf,
};

const ENTRY: &str = "endpoint:http:GET:/orders";

fn node(id: &str, kind: IcfgNodeKind) -> IcfgNode {
    IcfgNode {
        id: id.into(),
        label: id.into(),
        kind,
        file: "src/lib.rs".into(),
        http_status: (kind == IcfgNodeKind::NormalExit).then_some(200),
        ..IcfgNode::default()
    }
}

fn at(mut node: IcfgNode, line: u32) -> IcfgNode {
    node.line = line;
    node
}

fn edge(src: &str, dst: &str, kind: IcfgEdgeKind) -> IcfgEdge {
    IcfgEdge {
        src: src.into(),
        dst: dst.into(),
        kind,
        ..IcfgEdge::default()
    }
}

fn effect(kind: EffectKind, resource: &str) -> FlowEffect {
    FlowEffect {
        kind,
        resource: resource.into(),
        ..FlowEffect::default()
    }
}

fn graph_node(graph: &mut Graph, id: &str, kind: NodeKind) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.into(),
        label: id.into(),
        kind,
        file: "src/lib.rs".into(),
        line: 1,
        end_line: 20,
        signature: None,
        language: Some("rust".into()),
    });
}

fn project_with_max_nodes(
    icfg: BusinessIcfg,
    pipeline: RequestPipelineIr,
    max_nodes: usize,
) -> BusinessFlowView {
    let mut graph = Graph::new();
    graph_node(&mut graph, ENTRY, NodeKind::ApiEndpoint);
    for handler in &pipeline.handler_ids {
        graph_node(&mut graph, handler, NodeKind::Function);
    }
    graph.set_flow_index(Some(FlowIndex {
        pipelines: BTreeMap::from([(ENTRY.into(), pipeline)]),
        ..FlowIndex::default()
    }));
    business_flow_view_from_icfg(
        &graph,
        &ENTRY.into(),
        &FlowOptions {
            max_depth: 100,
            max_nodes,
            ..FlowOptions::default()
        },
        icfg,
        AnalysisMode::FullIcfg,
    )
}

fn project(icfg: BusinessIcfg, pipeline: RequestPipelineIr) -> BusinessFlowView {
    project_with_max_nodes(icfg, pipeline, 180)
}

fn step(id: &str, line: u32, abort_status: Option<u16>) -> PipelineStep {
    PipelineStep {
        id: id.into(),
        label: id.into(),
        order: 0,
        file: "src/lib.rs".into(),
        line,
        framework: "test".into(),
        continuation_line: None,
        abort_status,
        abort_requires_guard: false,
        skips_post_on_exception: false,
        after_response: false,
        matched_routes_only: false,
    }
}

fn view_node<'a>(view: &'a BusinessFlowView, id: &str) -> Option<&'a IcfgNode> {
    view.icfg_nodes.iter().find(|node| node.id == id)
}

fn frontend_icfg() -> BusinessIcfg {
    let mut ok = node("ok", IcfgNodeKind::NormalExit);
    ok.http_status = Some(200);
    let mut exception = node("exception", IcfgNodeKind::ExceptionExit);
    exception.label = "uncaught exception".into();
    exception.exception_type = Some("RuntimeException".into());
    BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            node(ENTRY, IcfgNodeKind::Entry),
            ok,
            exception,
            node("early", IcfgNodeKind::EarlyExit),
        ],
        edges: vec![
            edge(ENTRY, "ok", IcfgEdgeKind::Next),
            edge(ENTRY, "exception", IcfgEdgeKind::Next),
            edge(ENTRY, "early", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    }
}

fn frontend_pipeline() -> RequestPipelineIr {
    let mut pipeline = RequestPipelineIr::empty(ENTRY);
    pipeline.frontend_clients = vec![
        ClientInterceptorFact {
            client: "api".into(),
            endpoint_id: Some(ENTRY.into()),
            slot: PipelineSlot::PostTransform,
            interceptor: "decode".into(),
            file: "web/api.ts".into(),
            line: 20,
            order: 0,
            ..ClientInterceptorFact::default()
        },
        ClientInterceptorFact {
            client: "api".into(),
            endpoint_id: Some(ENTRY.into()),
            slot: PipelineSlot::PostTransform,
            interceptor: "report".into(),
            file: "web/api.ts".into(),
            // 与 decode 故意同行：生成 ID 必须用稳定序号消歧。
            line: 20,
            order: 1,
            ..ClientInterceptorFact::default()
        },
    ];
    pipeline
}

#[test]
fn frontend_interceptors_are_linear_bounded_and_preserve_terminal_status() {
    let view = project(frontend_icfg(), frontend_pipeline());
    let responses: Vec<_> = view
        .icfg_nodes
        .iter()
        .filter(|node| node.id.starts_with("client:response:"))
        .collect();
    assert_eq!(responses.len(), 3, "每个原始终态只应有一个最终响应");
    let mut statuses: Vec<u16> = responses
        .iter()
        .filter_map(|node| node.http_status)
        .collect();
    statuses.sort();
    assert_eq!(statuses, vec![200, 500, 500]);
    assert_eq!(
        view.icfg_nodes.len(),
        13,
        "三条终态各有两个拦截器和一个响应"
    );
    assert!(
        view.icfg_nodes.iter().all(|node| {
            !(node.id.starts_with("client:post:") && node.id.contains(":client:response:"))
        }),
        "响应节点不得再次被包装"
    );
    let post_ids: BTreeSet<&str> = view
        .icfg_nodes
        .iter()
        .filter(|node| node.id.starts_with("client:post:"))
        .map(|node| node.id.as_str())
        .collect();
    assert_eq!(post_ids.len(), 6, "同一行的拦截器也必须有不同 ID");
    assert!(
        view.icfg_edges.iter().all(|edge| edge.src != edge.dst),
        "拦截器 ID 碰撞不得形成自环"
    );
    for terminal in ["ok", "exception", "early"] {
        let mut current = terminal.to_string();
        for expected in ["decode", "report"] {
            let outgoing: Vec<_> = view
                .icfg_edges
                .iter()
                .filter(|edge| edge.src == current)
                .collect();
            assert_eq!(outgoing.len(), 1, "{terminal} 的响应链不能叉积");
            current = outgoing[0].dst.clone();
            assert_eq!(
                view_node(&view, &current).map(|node| node.label.as_str()),
                Some(expected)
            );
        }
        let outgoing: Vec<_> = view
            .icfg_edges
            .iter()
            .filter(|edge| edge.src == current)
            .collect();
        assert_eq!(outgoing.len(), 1);
        current = outgoing[0].dst.clone();
        assert!(current.starts_with("client:response:"));
        assert!(
            !view.icfg_edges.iter().any(|edge| edge.src == current),
            "最终响应不能还有拦截器出边"
        );
    }
    let statuses: BTreeSet<u16> = view.outcomes.iter().map(|row| row.http_status).collect();
    assert!(statuses.contains(&200));
    assert!(statuses.contains(&500));
    assert!(!statuses.contains(&418));
    let repeat = project(frontend_icfg(), frontend_pipeline());
    assert_eq!(view, repeat, "所有附加排序必须确定");
}

#[test]
fn frontend_attachment_never_exceeds_remaining_node_budget() {
    let view = project_with_max_nodes(frontend_icfg(), frontend_pipeline(), 10);
    assert!(view.icfg_nodes.len() <= 10, "附加后仍受 max_nodes 约束");
    assert!(view.truncated);
    assert_eq!(view.truncate_reason.as_deref(), Some("max_nodes"));
    let ids: BTreeSet<&str> = view
        .icfg_nodes
        .iter()
        .map(|node| node.id.as_str())
        .collect();
    assert!(
        view.icfg_edges
            .iter()
            .all(|edge| ids.contains(edge.src.as_str()) && ids.contains(edge.dst.as_str())),
        "预算截断不得留下指向未创建节点的半截链"
    );
    assert!(
        view.icfg_nodes
            .iter()
            .filter(|node| node.id.starts_with("client:response:"))
            .count()
            < 3,
        "预算不足时应保留未包装原始终态，而不是超限"
    );
}

#[test]
fn pipeline_runs_pre_all_handlers_post_then_teardown_without_bypass() {
    let h1 = at(node("handler-1#entry", IcfgNodeKind::Entry), 10);
    let h2 = at(node("handler-2#entry", IcfgNodeKind::Entry), 20);
    let mut h1_fn = h1.clone();
    h1_fn.fn_id = Some("handler-1".into());
    let mut h2_fn = h2.clone();
    h2_fn.fn_id = Some("handler-2".into());
    let icfg = BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            at(node(ENTRY, IcfgNodeKind::Entry), 1),
            h1_fn,
            h2_fn,
            at(node("z-action", IcfgNodeKind::ActionBlock), 11),
            at(node("a-action", IcfgNodeKind::ActionBlock), 21),
            at(node("exit-1", IcfgNodeKind::NormalExit), 12),
            at(node("exit-2", IcfgNodeKind::NormalExit), 22),
        ],
        edges: vec![
            edge(ENTRY, "handler-1#entry", IcfgEdgeKind::Next),
            edge(ENTRY, "handler-2#entry", IcfgEdgeKind::Next),
            edge("handler-1#entry", "z-action", IcfgEdgeKind::Next),
            edge("z-action", "exit-1", IcfgEdgeKind::Next),
            edge("handler-2#entry", "a-action", IcfgEdgeKind::Next),
            edge("a-action", "exit-2", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    };
    let mut pipeline = RequestPipelineIr::empty(ENTRY);
    pipeline.handler_ids = vec!["handler-1".into(), "handler-2".into()];
    pipeline.push(PipelineSlot::PreGuard, step("authenticate", 2, Some(401)));
    pipeline.push(PipelineSlot::PostTransform, step("post-handle", 30, None));
    pipeline.push(
        PipelineSlot::TeardownAndAsync,
        step("after-completion", 31, None),
    );
    let view = project(icfg, pipeline);
    assert!(
        !view.icfg_edges.iter().any(|edge| {
            edge.src == ENTRY && matches!(edge.dst.as_str(), "handler-1#entry" | "handler-2#entry")
        }),
        "原始 entry→handler 旁路必须删除"
    );
    let auth = view
        .icfg_nodes
        .iter()
        .find(|node| node.label == "authenticate")
        .unwrap_or_else(|| panic!("missing auth node"));
    let continued: BTreeSet<&str> = view
        .icfg_edges
        .iter()
        .filter(|edge| edge.src == auth.id && edge.kind == IcfgEdgeKind::Next)
        .map(|edge| edge.dst.as_str())
        .collect();
    assert_eq!(
        continued,
        BTreeSet::from(["handler-1#entry", "handler-2#entry"]),
        "所有 handler 都必须位于同一前置守卫之后"
    );
    assert!(
        view.icfg_edges
            .iter()
            .any(|edge| edge.src == auth.id && edge.kind == IcfgEdgeKind::False)
    );

    for terminal in ["exit-1", "exit-2"] {
        let post = view
            .icfg_edges
            .iter()
            .find(|edge| edge.src == terminal)
            .unwrap_or_else(|| panic!("missing post edge for {terminal}"));
        assert_eq!(
            view_node(&view, &post.dst).map(|node| node.label.as_str()),
            Some("post-handle")
        );
        let teardown = view
            .icfg_edges
            .iter()
            .find(|edge| edge.src == post.dst)
            .unwrap_or_else(|| panic!("missing teardown edge"));
        assert_eq!(
            view_node(&view, &teardown.dst).map(|node| node.label.as_str()),
            Some("after-completion")
        );
        let exit = view
            .icfg_edges
            .iter()
            .find(|edge| edge.src == teardown.dst)
            .unwrap_or_else(|| panic!("missing final exit"));
        assert!(exit.dst.starts_with("pipeline:exit:"));
    }
    let positions: BTreeMap<&str, usize> = view
        .sequence_events
        .iter()
        .map(|event| (event.dst.as_str(), event.index))
        .collect();
    for edge in view
        .icfg_edges
        .iter()
        .filter(|edge| !edge.is_back_edge && edge.kind != IcfgEdgeKind::BackEdge)
    {
        let src = positions.get(edge.src.as_str());
        let dst = positions.get(edge.dst.as_str());
        assert!(
            src.is_some() && dst.is_some() && src < dst,
            "时序必须服从真实拓扑: {} → {} ({src:?}, {dst:?})",
            edge.src,
            edge.dst
        );
    }
    assert!(
        view.sequence_events
            .iter()
            .filter(|event| event.label == "post-handle")
            .all(|event| event.phase == FlowPhase::Post)
    );
    assert!(
        view.sequence_events
            .iter()
            .filter(|event| event.label == "after-completion")
            .all(|event| event.phase == FlowPhase::Teardown)
    );
    for row in &view.outcomes {
        if row
            .path_node_ids
            .iter()
            .any(|id| matches!(id.as_str(), "handler-1#entry" | "handler-2#entry"))
        {
            assert!(row.path_node_ids.contains(&auth.id));
        }
    }
}

#[test]
fn exception_mapping_uses_type_and_scope_and_rejects_empty_type() {
    let mut local = node("local", IcfgNodeKind::ExceptionExit);
    local.label = "uncaught exception".into();
    local.fn_id = Some("handler".into());
    local.exception_type = Some("java.io.IOException".into());
    let mut other = node("other", IcfgNodeKind::ExceptionExit);
    other.fn_id = Some("other-handler".into());
    other.exception_type = Some("IOException".into());
    let mut misleading = node("misleading", IcfgNodeKind::ExceptionExit);
    misleading.label = "IOException in text only".into();
    misleading.fn_id = Some("handler".into());
    misleading.exception_type = Some("IllegalStateException".into());
    let icfg = BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            node(ENTRY, IcfgNodeKind::Entry),
            local,
            other,
            misleading,
            node("plain-early", IcfgNodeKind::EarlyExit),
        ],
        edges: vec![
            edge(ENTRY, "local", IcfgEdgeKind::Next),
            edge(ENTRY, "other", IcfgEdgeKind::Next),
            edge(ENTRY, "misleading", IcfgEdgeKind::Next),
            edge(ENTRY, "plain-early", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    };
    let mut pipeline = RequestPipelineIr::empty(ENTRY);
    pipeline.exceptions = vec![
        ExceptionMapping {
            handler_id: Some("handler".into()),
            error_type: "IOException".into(),
            http_status: 422,
            priority: 0,
            ..ExceptionMapping::default()
        },
        ExceptionMapping {
            global: true,
            error_type: "Exception".into(),
            http_status: 500,
            priority: 100,
            ..ExceptionMapping::default()
        },
        ExceptionMapping {
            global: true,
            error_type: String::new(),
            http_status: 418,
            priority: -100,
            ..ExceptionMapping::default()
        },
        ExceptionMapping {
            endpoint_id: Some("another-endpoint".into()),
            error_type: "Exception".into(),
            http_status: 499,
            priority: -200,
            ..ExceptionMapping::default()
        },
    ];
    let view = project(icfg, pipeline);
    assert_eq!(
        view_node(&view, "local").and_then(|node| node.http_status),
        Some(422)
    );
    assert_eq!(
        view_node(&view, "other").and_then(|node| node.http_status),
        Some(500)
    );
    assert_eq!(
        view_node(&view, "misleading").and_then(|node| node.http_status),
        Some(500),
        "标签文本不能替代结构化 exception_type"
    );
    assert_eq!(
        view_node(&view, "plain-early").and_then(|node| node.http_status),
        None
    );
    assert!(view.outcomes.iter().any(|row| row.http_status == 422));
    assert!(view.outcomes.iter().all(|row| row.http_status != 418));
    assert!(view.outcomes.iter().all(|row| row.http_status != 499));
    assert!(
        view.outcomes
            .iter()
            .find(|row| row.path_node_ids.contains(&"plain-early".into()))
            .is_some_and(|row| row.http_status == 500)
    );
}

fn auth_icfg_with_internal_entry() -> BusinessIcfg {
    let mut auth = node("auth", IcfgNodeKind::BranchHead);
    auth.predicate = Some("authorized".into());
    let mut write = node("write", IcfgNodeKind::EffectPrim);
    write.effects.push(effect(EffectKind::DbWrite, "orders"));
    let mut unauthorized = node("401", IcfgNodeKind::EarlyExit);
    unauthorized.http_status = Some(401);
    BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            node(ENTRY, IcfgNodeKind::Entry),
            auth,
            write,
            node("ok", IcfgNodeKind::NormalExit),
            unauthorized,
            node("helper#entry", IcfgNodeKind::Entry),
        ],
        edges: vec![
            edge(ENTRY, "auth", IcfgEdgeKind::Next),
            edge("auth", "write", IcfgEdgeKind::True),
            edge("auth", "401", IcfgEdgeKind::False),
            edge("write", "ok", IcfgEdgeKind::Next),
            // 内部片段的入口提供了空调用栈旁路，绝不能成为顶层枚举根。
            edge("helper#entry", "write", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    }
}

#[test]
fn internal_entry_cannot_absorb_auth_guard_or_add_decision_root() {
    let projection = outcome_projection(&auth_icfg_with_internal_entry());
    let ok = projection
        .outcomes
        .iter()
        .find(|row| row.http_status == 200)
        .unwrap_or_else(|| panic!("missing committed outcome"));
    assert!(!ok.guards.is_empty());
    assert!(
        ok.guards
            .iter()
            .flatten()
            .any(|guard| guard == "authorized")
    );
    assert_ne!(ok.guards, vec![Vec::<String>::new()]);
    assert!(ok.effects.iter().any(|effect| {
        effect.kind == EffectKind::DbWrite
            && effect.status == karta_analysis::EffectStatus::Committed
    }));
    let view = project(
        auth_icfg_with_internal_entry(),
        RequestPipelineIr::empty(ENTRY),
    );
    assert_eq!(view.decision_tree.len(), 1);
    assert_eq!(view.decision_tree[0].id, ENTRY);
}

#[test]
fn one_truncated_branch_does_not_hide_its_sibling_terminal() {
    let mut branch = node("branch", IcfgNodeKind::BranchHead);
    branch.predicate = Some("ready".into());
    let mut unauthorized = node("401", IcfgNodeKind::EarlyExit);
    unauthorized.http_status = Some(401);
    let projection = outcome_projection(&BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            node(ENTRY, IcfgNodeKind::Entry),
            branch,
            node("boundary", IcfgNodeKind::Truncated),
            unauthorized,
        ],
        edges: vec![
            edge(ENTRY, "branch", IcfgEdgeKind::Next),
            edge("branch", "boundary", IcfgEdgeKind::True),
            edge("branch", "401", IcfgEdgeKind::False),
        ],
        ..BusinessIcfg::default()
    });
    assert!(projection.truncated);
    assert_eq!(projection.outcomes.len(), 1);
    assert_eq!(projection.outcomes[0].http_status, 401);
    assert_eq!(
        projection.outcomes[0].guards,
        vec![vec!["!(ready)".to_string()]]
    );
}

#[test]
fn transitive_cdg_retains_outer_guards_for_nested_outcomes() {
    let mut outer = node("outer", IcfgNodeKind::BranchHead);
    outer.predicate = Some("outer_guard".into());
    let mut inner = node("inner", IcfgNodeKind::BranchHead);
    inner.predicate = Some("inner_guard".into());
    let mut write = node("write", IcfgNodeKind::EffectPrim);
    write.effects.push(effect(EffectKind::DbWrite, "orders"));
    let mut denied = node("403", IcfgNodeKind::EarlyExit);
    denied.http_status = Some(403);
    let mut missing = node("404", IcfgNodeKind::EarlyExit);
    missing.http_status = Some(404);
    let projection = outcome_projection(&BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            node(ENTRY, IcfgNodeKind::Entry),
            outer,
            inner,
            write,
            node("ok", IcfgNodeKind::NormalExit),
            denied,
            missing,
        ],
        edges: vec![
            edge(ENTRY, "outer", IcfgEdgeKind::Next),
            edge("outer", "inner", IcfgEdgeKind::True),
            edge("outer", "403", IcfgEdgeKind::False),
            edge("inner", "write", IcfgEdgeKind::True),
            edge("inner", "404", IcfgEdgeKind::False),
            edge("write", "ok", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    });
    for status in [200, 404] {
        let row = projection
            .outcomes
            .iter()
            .find(|row| row.http_status == status)
            .unwrap_or_else(|| panic!("missing nested outcome {status}"));
        let guards: BTreeSet<&str> = row.guards.iter().flatten().map(String::as_str).collect();
        assert!(guards.contains("outer_guard"), "外层守卫丢失: {row:?}");
        if status == 200 {
            assert!(guards.contains("inner_guard"));
        } else {
            assert!(guards.contains("!(inner_guard)"));
        }
    }
}

#[test]
fn dnf_handles_double_negation_without_mutilating_boolean_expressions() {
    assert!(simplify_dnf(vec![vec!["!ok".into(), "!(!ok)".into()]]).is_empty());
    assert_eq!(
        simplify_dnf(vec![
            vec!["A".into(), "!ok".into()],
            vec!["A".into(), "!(!ok)".into()],
        ]),
        vec![vec!["A".to_string()]]
    );
    assert_eq!(
        simplify_dnf(vec![vec!["!(a) && (b)".into()]]),
        vec![vec!["!(a) && (b)".to_string()]],
        "只有包住整个表达式的括号才能剥离"
    );
}

#[test]
fn consistency_risk_participates_in_outcome_equivalence() {
    let mut begin = node("begin", IcfgNodeKind::EffectPrim);
    begin.effects.push(effect(EffectKind::TxBegin, "tx"));
    let mut event = node("event", IcfgNodeKind::EffectPrim);
    event
        .effects
        .push(effect(EffectKind::EventEmit, "orders.created"));
    let mut commit = node("commit", IcfgNodeKind::EffectPrim);
    commit.effects.push(effect(EffectKind::TxCommit, "tx"));
    let mut branch = node("branch", IcfgNodeKind::BranchHead);
    branch.predicate = Some("commit_now".into());
    let projection = outcome_projection(&BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            node(ENTRY, IcfgNodeKind::Entry),
            begin,
            event,
            branch,
            commit,
            node("done", IcfgNodeKind::NormalExit),
        ],
        edges: vec![
            edge(ENTRY, "begin", IcfgEdgeKind::Next),
            edge("begin", "event", IcfgEdgeKind::Next),
            edge("event", "branch", IcfgEdgeKind::Next),
            edge("branch", "commit", IcfgEdgeKind::True),
            edge("branch", "done", IcfgEdgeKind::False),
            edge("commit", "done", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    });
    assert_eq!(projection.outcomes.len(), 2, "有风险与无风险不能合并");
    assert!(
        projection
            .outcomes
            .iter()
            .find(|row| row.effect_signature.contains("consistency_risk="))
            .is_some_and(|row| row.effects.iter().any(|effect| {
                effect.kind == EffectKind::EventEmit && effect.consistency_risk.is_some()
            }))
    );
}

fn flatten_decision<'a>(node: &'a DecisionTreeNode, output: &mut Vec<&'a DecisionTreeNode>) {
    output.push(node);
    for child in &node.children {
        flatten_decision(child, output);
    }
}

#[test]
fn decision_return_continues_caller_and_join_expansion_stays_linear() {
    let icfg = BusinessIcfg {
        entry_id: ENTRY.into(),
        nodes: vec![
            node(ENTRY, IcfgNodeKind::Entry),
            node("call", IcfgNodeKind::CallSite),
            node("callee#entry", IcfgNodeKind::Entry),
            node("callee#exit", IcfgNodeKind::NormalExit),
            node("after-call", IcfgNodeKind::ActionBlock),
            node("caller#exit", IcfgNodeKind::NormalExit),
        ],
        edges: vec![
            edge(ENTRY, "call", IcfgEdgeKind::Next),
            edge("call", "callee#entry", IcfgEdgeKind::Call),
            edge("callee#entry", "callee#exit", IcfgEdgeKind::Next),
            IcfgEdge {
                converges_to: Some("call".into()),
                ..edge("callee#exit", "after-call", IcfgEdgeKind::Return)
            },
            edge("after-call", "caller#exit", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    };
    let view = project(icfg, RequestPipelineIr::empty(ENTRY));
    assert_eq!(view.decision_tree.len(), 1);
    let mut nodes = Vec::new();
    flatten_decision(&view.decision_tree[0], &mut nodes);
    let after = nodes
        .iter()
        .find(|node| node.id == "after-call")
        .unwrap_or_else(|| panic!("Return 不得截断调用方后续: {nodes:#?}"));
    assert!(after.children.iter().any(|node| node.id == "caller#exit"));

    let depth = 10;
    let mut diamond_nodes = vec![node(ENTRY, IcfgNodeKind::Entry)];
    let mut diamond_edges = vec![edge(ENTRY, "branch-0", IcfgEdgeKind::Next)];
    for index in 0..depth {
        let branch = format!("branch-{index}");
        let left = format!("left-{index}");
        let right = format!("right-{index}");
        let join = format!("join-{index}");
        let mut branch_node = node(&branch, IcfgNodeKind::BranchHead);
        branch_node.predicate = Some(format!("p{index}"));
        diamond_nodes.extend([branch_node, node(&left, IcfgNodeKind::ActionBlock)]);
        diamond_nodes.extend([
            node(&right, IcfgNodeKind::ActionBlock),
            node(&join, IcfgNodeKind::ActionBlock),
        ]);
        diamond_edges.extend([
            edge(&branch, &left, IcfgEdgeKind::True),
            edge(&branch, &right, IcfgEdgeKind::False),
            edge(&left, &join, IcfgEdgeKind::Next),
            edge(&right, &join, IcfgEdgeKind::Next),
        ]);
        if index + 1 == depth {
            diamond_edges.push(edge(&join, "done", IcfgEdgeKind::Next));
        } else {
            diamond_edges.push(edge(
                &join,
                &format!("branch-{}", index + 1),
                IcfgEdgeKind::Next,
            ));
        }
    }
    diamond_nodes.push(node("done", IcfgNodeKind::NormalExit));
    let view = project(
        BusinessIcfg {
            entry_id: ENTRY.into(),
            nodes: diamond_nodes,
            edges: diamond_edges,
            ..BusinessIcfg::default()
        },
        RequestPipelineIr::empty(ENTRY),
    );
    let mut flattened = Vec::new();
    flatten_decision(&view.decision_tree[0], &mut flattened);
    assert!(
        flattened.len() <= depth * 5 + 10,
        "连续 if 汇合不得指数展开: {} nodes",
        flattened.len()
    );
    assert!(flattened.iter().any(|node| node.converges_to.is_some()));
}

// ---------------------------------------------------------------------------
// Outcome 与 r27 TxStack 共用逐路径重放：传播规则不能只在 ICFG 节点上正确。
// ---------------------------------------------------------------------------

fn declarative_tx(propagation: TxPropagation, resource: &str) -> FlowEffect {
    FlowEffect {
        kind: EffectKind::TxBegin,
        resource: resource.into(),
        propagation,
        checked_exception_commits: true,
        auto_commit_on_return: true,
        ..FlowEffect::default()
    }
}

fn tx_node(id: &str, fn_id: &str, kind: IcfgNodeKind, effects: Vec<FlowEffect>) -> IcfgNode {
    IcfgNode {
        fn_id: Some(fn_id.into()),
        effects,
        ..node(id, kind)
    }
}

fn interprocedural_tx_icfg(
    inner_propagation: Option<TxPropagation>,
    inner_exit_kind: IcfgNodeKind,
    outer_exit_kind: IcfgNodeKind,
) -> BusinessIcfg {
    let mut nodes = vec![
        tx_node("handler#entry", "handler", IcfgNodeKind::Entry, vec![]),
        tx_node(
            "handler#begin",
            "handler",
            IcfgNodeKind::EffectPrim,
            vec![declarative_tx(TxPropagation::Required, "spring:outer")],
        ),
        tx_node(
            "handler#db",
            "handler",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::DbWrite, "orders")],
        ),
        tx_node("handler#call", "handler", IcfgNodeKind::CallSite, vec![]),
        tx_node("helper#entry", "helper", IcfgNodeKind::Entry, vec![]),
    ];
    let mut helper_previous = "helper#entry";
    let mut edges = vec![
        edge("handler#entry", "handler#begin", IcfgEdgeKind::Next),
        edge("handler#begin", "handler#db", IcfgEdgeKind::Next),
        edge("handler#db", "handler#call", IcfgEdgeKind::Next),
        edge("handler#call", "helper#entry", IcfgEdgeKind::Call),
    ];
    if let Some(propagation) = inner_propagation {
        nodes.push(tx_node(
            "helper#begin",
            "helper",
            IcfgNodeKind::EffectPrim,
            vec![declarative_tx(propagation, "spring:inner")],
        ));
        edges.push(edge(helper_previous, "helper#begin", IcfgEdgeKind::Next));
        helper_previous = "helper#begin";
    }
    nodes.extend([
        tx_node(
            "helper#db",
            "helper",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::DbWrite, "audit_logs")],
        ),
        tx_node("helper#exit", "helper", inner_exit_kind, vec![]),
        tx_node("handler#exit", "handler", outer_exit_kind, vec![]),
    ]);
    edges.extend([
        edge(helper_previous, "helper#db", IcfgEdgeKind::Next),
        edge("helper#db", "helper#exit", IcfgEdgeKind::Next),
        IcfgEdge {
            converges_to: Some("handler#call".into()),
            ..edge("helper#exit", "handler#exit", IcfgEdgeKind::Return)
        },
    ]);
    for node in &mut nodes {
        if matches!(node.id.as_str(), "helper#exit" | "handler#exit")
            && node.kind == IcfgNodeKind::ExceptionExit
        {
            node.exception_type = Some("IllegalStateException".into());
        }
    }
    BusinessIcfg {
        entry_id: "handler#entry".into(),
        nodes,
        edges,
        ..BusinessIcfg::default()
    }
}

fn assert_transaction_outcome(
    mut icfg: BusinessIcfg,
    expectations: &[(&str, EffectStatus)],
) -> OutcomeProjection {
    reconcile_transactions(&mut icfg);
    let projection = outcome_projection(&icfg);
    assert_eq!(projection.outcomes.len(), 1, "测试图应只有一条终态路径");
    for (resource, expected) in expectations {
        let global = icfg
            .nodes
            .iter()
            .flat_map(|node| node.effects.iter())
            .find(|effect| effect.resource == *resource)
            .map(|effect| effect.status);
        assert_eq!(global, Some(*expected), "ICFG 结算错误: {resource}");
        let projected: BTreeSet<EffectStatus> = projection
            .outcomes
            .iter()
            .flat_map(|row| row.effects.iter())
            .filter(|effect| effect.resource == *resource)
            .map(|effect| effect.status)
            .collect();
        assert_eq!(
            projected,
            BTreeSet::from([*expected]),
            "Outcome 与 ICFG 结算不一致: {resource}"
        );
    }
    projection
}

#[test]
fn outcome_requires_new_commits_inner_before_outer_failure() {
    assert_transaction_outcome(
        interprocedural_tx_icfg(
            Some(TxPropagation::RequiresNew),
            IcfgNodeKind::NormalExit,
            IcfgNodeKind::ExceptionExit,
        ),
        &[
            ("orders", EffectStatus::RolledBack),
            ("audit_logs", EffectStatus::Committed),
        ],
    );
}

#[test]
fn outcome_not_supported_suspends_outer_transaction() {
    assert_transaction_outcome(
        interprocedural_tx_icfg(
            Some(TxPropagation::NotSupported),
            IcfgNodeKind::NormalExit,
            IcfgNodeKind::ExceptionExit,
        ),
        &[
            ("orders", EffectStatus::RolledBack),
            ("audit_logs", EffectStatus::Committed),
        ],
    );
}

#[test]
fn outcome_joined_required_rollback_also_rolls_back_outer() {
    assert_transaction_outcome(
        interprocedural_tx_icfg(
            Some(TxPropagation::Required),
            IcfgNodeKind::ExceptionExit,
            IcfgNodeKind::NormalExit,
        ),
        &[
            ("orders", EffectStatus::RolledBack),
            ("audit_logs", EffectStatus::RolledBack),
        ],
    );
}

#[test]
fn outcome_self_invocation_write_remains_in_outer_transaction() {
    // r27 已在构建期删除同类自调用的 inner TxBegin；None 模拟代理被绕过后的图。
    // 内层 NormalExit 不能误把 handler 的外层帧一起提交。
    assert_transaction_outcome(
        interprocedural_tx_icfg(None, IcfgNodeKind::NormalExit, IcfgNodeKind::ExceptionExit),
        &[
            ("orders", EffectStatus::RolledBack),
            ("audit_logs", EffectStatus::RolledBack),
        ],
    );
}

#[test]
fn outcome_never_violation_suppresses_inner_and_rolls_back_outer() {
    let icfg = BusinessIcfg {
        entry_id: "handler#entry".into(),
        nodes: vec![
            tx_node("handler#entry", "handler", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "handler#begin",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative_tx(TxPropagation::Required, "spring:outer")],
            ),
            tx_node(
                "handler#db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![effect(EffectKind::DbWrite, "orders")],
            ),
            tx_node(
                "handler#never",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative_tx(TxPropagation::Never, "spring:never")],
            ),
            tx_node(
                "handler#never-db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![effect(EffectKind::DbWrite, "audit_logs")],
            ),
            tx_node("handler#exit", "handler", IcfgNodeKind::NormalExit, vec![]),
        ],
        edges: vec![
            edge("handler#entry", "handler#begin", IcfgEdgeKind::Next),
            edge("handler#begin", "handler#db", IcfgEdgeKind::Next),
            edge("handler#db", "handler#never", IcfgEdgeKind::Next),
            edge("handler#never", "handler#never-db", IcfgEdgeKind::Next),
            edge("handler#never-db", "handler#exit", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    };
    assert_transaction_outcome(
        icfg,
        &[
            ("orders", EffectStatus::RolledBack),
            ("audit_logs", EffectStatus::Committed),
        ],
    );
}

#[test]
fn outcome_mandatory_without_outer_cannot_commit() {
    let icfg = BusinessIcfg {
        entry_id: "handler#entry".into(),
        nodes: vec![
            tx_node("handler#entry", "handler", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "handler#begin",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative_tx(TxPropagation::Mandatory, "spring:mandatory")],
            ),
            tx_node(
                "handler#db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![effect(EffectKind::DbWrite, "orders")],
            ),
            tx_node("handler#exit", "handler", IcfgNodeKind::NormalExit, vec![]),
        ],
        edges: vec![
            edge("handler#entry", "handler#begin", IcfgEdgeKind::Next),
            edge("handler#begin", "handler#db", IcfgEdgeKind::Next),
            edge("handler#db", "handler#exit", IcfgEdgeKind::Next),
        ],
        ..BusinessIcfg::default()
    };
    assert_transaction_outcome(icfg, &[("orders", EffectStatus::RolledBack)]);
}

// ---------------------------------------------------------------------------
// ICFG 总节点预算：首 fragment、后加 endpoint 与 caller 都不能绕过。
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct LinearCfgExtractor {
    actions: usize,
}

impl CfgExtractor for LinearCfgExtractor {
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
                let entry = format!("{}#entry", target.fn_id);
                let exit = format!("{}#exit:normal", target.fn_id);
                let mut nodes = vec![CfgNode {
                    id: entry.clone(),
                    kind: CfgNodeKind::Entry,
                    label: target.name.clone(),
                    line: target.start_line,
                    ..CfgNode::default()
                }];
                let mut edges = Vec::new();
                let mut previous = entry.clone();
                for index in 0..self.actions {
                    let id = format!("{}#action-{index}", target.fn_id);
                    nodes.push(CfgNode {
                        id: id.clone(),
                        kind: CfgNodeKind::ActionBlock,
                        label: format!("action-{index}"),
                        line: target.start_line + index as u32 + 1,
                        ..CfgNode::default()
                    });
                    edges.push(CfgEdge {
                        id: format!("{}#edge-{index}", target.fn_id),
                        src: previous,
                        dst: id.clone(),
                        kind: CfgEdgeKind::Sequential,
                        is_back_edge: false,
                    });
                    previous = id;
                }
                nodes.push(CfgNode {
                    id: exit.clone(),
                    kind: CfgNodeKind::NormalExit,
                    label: "200 OK".into(),
                    line: target.end_line,
                    ..CfgNode::default()
                });
                edges.push(CfgEdge {
                    id: format!("{}#edge-exit", target.fn_id),
                    src: previous,
                    dst: exit.clone(),
                    kind: CfgEdgeKind::Sequential,
                    is_back_edge: false,
                });
                BusinessCfg {
                    fn_id: target.fn_id.clone(),
                    file: file.path.into(),
                    language: Language::Rust,
                    entry,
                    nodes,
                    edges,
                    normal_exit: Some(exit),
                    ..BusinessCfg::empty(target.fn_id.clone(), file.path, Language::Rust)
                }
            })
            .collect())
    }
}

#[derive(Debug)]
struct LinearReader;

impl SourceReader for LinearReader {
    fn read_source(&self, rel_path: &str) -> Result<Option<SourceSlice>> {
        Ok(Some(SourceSlice {
            path: rel_path.into(),
            hash: "linear-budget-fixture".into(),
            language: Language::Rust,
            source: "fn placeholder() {}".into(),
        }))
    }
}

fn build_linear_icfg(
    graph: &Graph,
    entry: &str,
    actions: usize,
    max_nodes: usize,
    include_callers: bool,
) -> BusinessIcfg {
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(LinearCfgExtractor { actions }));
    build_business_icfg(
        graph,
        entry,
        &IcfgBuildOptions {
            flow: FlowOptions {
                max_nodes,
                include_callers,
                ..FlowOptions::default()
            },
            ..IcfgBuildOptions::default()
        },
        &registry,
        &LinearReader,
        &LazyCfgCache::default(),
    )
}

fn graph_relation(graph: &mut Graph, src: &str, dst: &str, relation: Relation) {
    graph.add_edge(Edge {
        src: src.into(),
        dst: dst.into(),
        relation,
        confidence: Confidence::Extracted,
        file: Some("src/lib.rs".into()),
        line: 1,
        scope: EdgeScope::Production,
        provenance: Provenance::HeuristicAst,
    });
}

#[test]
fn oversized_first_fragment_becomes_entry_and_truncated_summary() {
    let mut graph = Graph::new();
    graph_node(&mut graph, "huge", NodeKind::Function);
    let icfg = build_linear_icfg(&graph, "huge", 30, 10, false);
    assert!(icfg.truncated);
    assert_eq!(icfg.truncate_reason.as_deref(), Some("max_nodes"));
    assert_eq!(icfg.nodes.len(), 2, "首函数也绝不能豁免 max_nodes");
    assert!(
        icfg.nodes
            .iter()
            .any(|node| node.kind == IcfgNodeKind::Entry)
    );
    assert!(
        icfg.nodes
            .iter()
            .any(|node| node.kind == IcfgNodeKind::Truncated)
    );
    assert!(
        icfg.nodes
            .iter()
            .all(|node| node.kind != IcfgNodeKind::ActionBlock)
    );
    let projection = outcome_projection(&icfg);
    assert!(projection.truncated);
    assert!(projection.outcomes.is_empty(), "摘要边界不能伪造 200");
}

#[test]
fn endpoint_and_frontend_callers_share_the_same_node_budget() {
    let mut graph = Graph::new();
    graph_node(&mut graph, ENTRY, NodeKind::ApiEndpoint);
    graph_node(&mut graph, "handler", NodeKind::Function);
    graph_relation(&mut graph, ENTRY, "handler", Relation::HandledBy);
    for index in 0..12 {
        let caller = format!("caller-{index:02}");
        graph_node(&mut graph, &caller, NodeKind::Function);
        graph_relation(&mut graph, &caller, ENTRY, Relation::CallsEndpoint);
    }
    let icfg = build_linear_icfg(&graph, ENTRY, 0, 10, true);
    assert!(icfg.truncated);
    assert_eq!(icfg.truncate_reason.as_deref(), Some("max_nodes"));
    assert!(icfg.nodes.len() <= 10);
    assert_eq!(icfg.nodes.len(), 10, "endpoint 自身也计入总额度");
    let callers: Vec<&str> = icfg
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .filter(|id| id.starts_with("caller-"))
        .collect();
    assert_eq!(callers.len(), 7, "只装剩余额度允许的确定性 caller 前缀");
    assert!(callers.contains(&"caller-00"));
    assert!(callers.contains(&"caller-06"));
    assert!(!callers.contains(&"caller-07"));
    assert!(icfg.node(ENTRY).is_some());
    assert!(icfg.node("handler#exit:normal").is_some());
}
