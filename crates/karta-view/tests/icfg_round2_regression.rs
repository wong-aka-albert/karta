#![forbid(unsafe_code)]

//! 第二轮 ICFG 回归：多态嵌套返回、finally 返回边界、入口预算碰撞、
//! Spring 传播栈，以及只含实现方法候选时的接口/DI 消歧证据。

use std::collections::{BTreeMap, BTreeSet};

use karta_analysis::flow::FlowOptions;
use karta_analysis::{
    AnalysisMode, BusinessCfg, BusinessIcfg, CfgEdge, CfgEdgeKind, CfgExtractor,
    CfgExtractorRegistry, CfgNode, CfgNodeKind, DispatchProvenance, EffectStatus, FlowEffect,
    FnCfgTarget, IcfgBuildOptions, IcfgEdge, IcfgEdgeKind, IcfgNode, IcfgNodeKind, LazyCfgCache,
    SourceReader, SourceSlice, build_business_icfg, reconcile_transactions,
};
use karta_index::SourceFile;
use karta_model::{
    Confidence, DiBinding, Edge, EdgeScope, EffectKind, EffectModality, FlowFileFacts, FlowIndex,
    Graph, Language, Node, NodeKind, Provenance, RawEffect, Relation, Result, TxPropagation,
};
use karta_view::{business_flow_view_from_icfg, outcome_projection};

const FILE: &str = "src/Orders.java";
const ENDPOINT: &str = "endpoint:http:POST:/orders";

// ---------------------------------------------------------------------------
// 可编程 CFG 夹具
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
struct Program {
    cfgs: BTreeMap<String, BusinessCfg>,
}

impl Program {
    fn add_linear(
        &mut self,
        fn_id: &str,
        entry_line: u32,
        body: Vec<(CfgNodeKind, u32, &str)>,
        normal_exit: bool,
    ) {
        let entry = format!("{fn_id}#entry");
        let mut nodes = vec![CfgNode {
            id: entry.clone(),
            kind: CfgNodeKind::Entry,
            label: short_name(fn_id).into(),
            line: entry_line,
            ..CfgNode::default()
        }];
        let mut edges = Vec::new();
        let mut previous = entry.clone();
        let mut last_line = entry_line;
        for (index, (kind, line, label)) in body.into_iter().enumerate() {
            let id = format!("{fn_id}#n{index}");
            nodes.push(CfgNode {
                id: id.clone(),
                kind,
                label: label.into(),
                line,
                ..CfgNode::default()
            });
            edges.push(CfgEdge {
                id: format!("{fn_id}#e{index}"),
                src: previous,
                dst: id.clone(),
                kind: CfgEdgeKind::Sequential,
                is_back_edge: false,
            });
            previous = id;
            last_line = line;
            if kind.is_terminal() {
                break;
            }
        }
        let mut normal_exit_id = None;
        if normal_exit {
            let exit = format!("{fn_id}#exit:normal");
            nodes.push(CfgNode {
                id: exit.clone(),
                kind: CfgNodeKind::NormalExit,
                label: "200 OK".into(),
                line: last_line + 1,
                ..CfgNode::default()
            });
            edges.push(CfgEdge {
                id: format!("{fn_id}#exit-edge"),
                src: previous,
                dst: exit.clone(),
                kind: CfgEdgeKind::Sequential,
                is_back_edge: false,
            });
            normal_exit_id = Some(exit);
        }
        self.cfgs.insert(
            fn_id.into(),
            BusinessCfg {
                fn_id: fn_id.into(),
                file: FILE.into(),
                language: Language::Java,
                entry,
                nodes,
                edges,
                normal_exit: normal_exit_id,
                ..BusinessCfg::empty(fn_id, FILE, Language::Java)
            },
        );
    }

    fn add_early_exit_through_finally(&mut self, fn_id: &str) {
        let entry = format!("{fn_id}#entry");
        let early = format!("{fn_id}#early-before-finally");
        let cleanup = format!("{fn_id}#cleanup");
        let terminal = format!("{fn_id}#early-after-finally");
        let node = |id: String, kind, label: &str, line| CfgNode {
            id,
            kind,
            label: label.into(),
            line,
            ..CfgNode::default()
        };
        let edge = |index: usize, src: String, dst: String| CfgEdge {
            id: format!("{fn_id}#finally-e{index}"),
            src,
            dst,
            kind: CfgEdgeKind::Sequential,
            is_back_edge: false,
        };
        self.cfgs.insert(
            fn_id.into(),
            BusinessCfg {
                fn_id: fn_id.into(),
                file: FILE.into(),
                language: Language::Java,
                entry: entry.clone(),
                nodes: vec![
                    node(entry.clone(), CfgNodeKind::Entry, short_name(fn_id), 20),
                    node(early.clone(), CfgNodeKind::EarlyExit, "return value", 21),
                    node(cleanup.clone(), CfgNodeKind::ActionBlock, "cleanup()", 22),
                    node(terminal.clone(), CfgNodeKind::EarlyExit, "return value", 23),
                ],
                edges: vec![
                    edge(0, entry, early.clone()),
                    edge(1, early, cleanup.clone()),
                    edge(2, cleanup, terminal),
                ],
                normal_exit: None,
                ..BusinessCfg::empty(fn_id, FILE, Language::Java)
            },
        );
    }
}

#[derive(Debug)]
struct ProgramExtractor {
    program: Program,
}

impl CfgExtractor for ProgramExtractor {
    fn language(&self) -> Language {
        Language::Java
    }

    fn lower_business_cfg(
        &self,
        file: &SourceFile<'_>,
        targets: &[FnCfgTarget],
    ) -> Result<Vec<BusinessCfg>> {
        Ok(targets
            .iter()
            .map(|target| match self.program.cfgs.get(&target.fn_id) {
                Some(cfg) => cfg.clone(),
                None => BusinessCfg::opaque(
                    target.fn_id.clone(),
                    file.path,
                    Language::Java,
                    target.start_line,
                    "fixture_missing",
                ),
            })
            .collect())
    }
}

#[derive(Debug)]
struct Reader;

impl SourceReader for Reader {
    fn read_source(&self, rel_path: &str) -> Result<Option<SourceSlice>> {
        Ok(Some(SourceSlice {
            path: rel_path.into(),
            hash: "round2-fixture-v1".into(),
            language: Language::Java,
            source: "class Orders {}".into(),
        }))
    }
}

fn short_name(id: &str) -> &str {
    id.rsplit("::").next().unwrap_or(id)
}

fn function(graph: &mut Graph, id: &str, line: u32) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.into(),
        label: short_name(id).into(),
        kind: NodeKind::Method,
        file: FILE.into(),
        line,
        end_line: line + 10,
        signature: Some(format!("void {}()", short_name(id))),
        language: Some("java".into()),
    });
}

fn ty(graph: &mut Graph, id: &str, kind: NodeKind) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.into(),
        label: short_name(id).into(),
        kind,
        file: FILE.into(),
        line: 1,
        end_line: 20,
        signature: None,
        language: Some("java".into()),
    });
}

fn endpoint(graph: &mut Graph) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: ENDPOINT.into(),
        label: "POST /orders".into(),
        kind: NodeKind::ApiEndpoint,
        file: FILE.into(),
        line: 1,
        end_line: 1,
        signature: None,
        language: None,
    });
}

fn relation(graph: &mut Graph, src: &str, dst: &str, relation: Relation, line: u32) {
    graph.add_edge(Edge {
        src: src.into(),
        dst: dst.into(),
        relation,
        confidence: Confidence::Extracted,
        file: Some(FILE.into()),
        line,
        scope: EdgeScope::Production,
        provenance: Provenance::HeuristicAst,
    });
}

fn call(graph: &mut Graph, src: &str, dst: &str, line: u32) {
    relation(graph, src, dst, Relation::Calls, line);
}

fn set_facts(graph: &mut Graph, facts: FlowFileFacts) {
    let flow = FlowIndex::build(graph, BTreeMap::from([(FILE.into(), facts)]));
    graph.set_flow_index(Some(flow));
}

fn build(graph: &Graph, program: &Program, entry: &str, max_nodes: usize) -> BusinessIcfg {
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(ProgramExtractor {
        program: program.clone(),
    }));
    let options = IcfgBuildOptions {
        flow: FlowOptions {
            max_nodes,
            include_callers: false,
            ..FlowOptions::default()
        },
        // 分派测试关注接线而非纯函数摘要折叠；显式展开所有夹具函数。
        expanded_fn_ids: graph
            .nodes()
            .filter(|node| matches!(node.kind, NodeKind::Function | NodeKind::Method))
            .map(|node| node.id.clone())
            .collect(),
    };
    build_business_icfg(
        graph,
        entry,
        &options,
        &registry,
        &Reader,
        &LazyCfgCache::default(),
    )
}

fn has_edge(icfg: &BusinessIcfg, src: &str, dst: &str, kind: IcfgEdgeKind) -> bool {
    icfg.edges
        .iter()
        .any(|edge| edge.src == src && edge.dst == dst && edge.kind == kind)
}

fn fn_ids(icfg: &BusinessIcfg) -> BTreeSet<String> {
    icfg.nodes
        .iter()
        .filter_map(|node| node.fn_id.clone())
        .collect()
}

fn raw(fn_id: &str, kind: EffectKind, resource: &str, line: u32) -> RawEffect {
    RawEffect {
        fn_id: fn_id.into(),
        kind,
        resource: resource.into(),
        file: FILE.into(),
        line,
        ..RawEffect::default()
    }
}

fn binding(interface: &str, implementation: &str, primary: bool) -> DiBinding {
    DiBinding {
        interface: interface.into(),
        implementation: implementation.into(),
        qualifier: None,
        framework: "spring".into(),
        file: FILE.into(),
        line: 1,
        primary,
        self_invocation: false,
    }
}

// ---------------------------------------------------------------------------
// R2-H1：网关不额外压栈，嵌套调用的 Outcome 与事务提交都保留
// ---------------------------------------------------------------------------

#[test]
fn nested_polymorphic_return_reaches_outer_outcome_and_commit() {
    let mut graph = Graph::new();
    for (id, line) in [
        ("Handler::handle", 1),
        ("Service::create", 10),
        ("ARepo::save", 20),
        ("ZRepo::save", 30),
    ] {
        function(&mut graph, id, line);
    }
    call(&mut graph, "Handler::handle", "Service::create", 3);
    call(&mut graph, "Service::create", "ARepo::save", 12);
    call(&mut graph, "Service::create", "ZRepo::save", 12);

    let mut program = Program::default();
    program.add_linear(
        "Handler::handle",
        1,
        vec![
            (CfgNodeKind::EffectPrim, 2, "tx.begin"),
            (CfgNodeKind::CallSite, 3, "service.create(order)"),
            (CfgNodeKind::EffectPrim, 4, "jdbc.update"),
            (CfgNodeKind::EffectPrim, 5, "tx.commit"),
        ],
        true,
    );
    program.add_linear(
        "Service::create",
        10,
        vec![(CfgNodeKind::CallSite, 12, "repo.save(order)")],
        true,
    );
    program.add_linear(
        "ARepo::save",
        20,
        vec![(CfgNodeKind::EffectPrim, 21, "jdbc.insert")],
        true,
    );
    program.add_linear(
        "ZRepo::save",
        30,
        vec![(CfgNodeKind::EffectPrim, 31, "jdbc.insert")],
        true,
    );
    set_facts(
        &mut graph,
        FlowFileFacts {
            raw_effects: vec![
                raw("Handler::handle", EffectKind::TxBegin, "tx:handler", 2),
                raw("Handler::handle", EffectKind::DbWrite, "orders", 4),
                raw("Handler::handle", EffectKind::TxCommit, "tx:handler", 5),
                raw("ARepo::save", EffectKind::DbWrite, "orders_a", 21),
                raw("ZRepo::save", EffectKind::DbWrite, "orders_z", 31),
            ],
            ..FlowFileFacts::default()
        },
    );

    let icfg = build(&graph, &program, "Handler::handle", 180);
    let gateway = "Service::create#n0#dispatch";
    assert!(
        has_edge(&icfg, "Service::create#n0", gateway, IcfgEdgeKind::Next),
        "callsite -> gateway 必须是过程内 Next: {:#?}",
        icfg.edges
    );
    assert!(!has_edge(
        &icfg,
        "Service::create#n0",
        gateway,
        IcfgEdgeKind::Call
    ));
    assert!(has_edge(
        &icfg,
        gateway,
        "ARepo::save#entry",
        IcfgEdgeKind::Call
    ));

    let projection = outcome_projection(&icfg);
    assert!(
        projection.outcomes.iter().any(|row| {
            row.http_status == 200 && row.path_node_ids.contains(&"Handler::handle#n3".into())
        }),
        "service 返回后必须执行外层 tx.commit 并产生 200: {:#?}",
        projection.outcomes
    );
    for row in &projection.outcomes {
        assert!(
            row.effects
                .iter()
                .filter(|effect| effect.kind == EffectKind::DbWrite)
                .all(|effect| effect.status == EffectStatus::Committed)
        );
    }

    let mut settled = icfg.clone();
    reconcile_transactions(&mut settled);
    for (node, resource) in [
        ("Handler::handle#n2", "orders"),
        ("ARepo::save#n0", "orders_a"),
        ("ZRepo::save#n0", "orders_z"),
    ] {
        assert_eq!(
            effect_status(&settled, node, resource),
            Some(EffectStatus::Committed)
        );
    }
}

// ---------------------------------------------------------------------------
// R2-H2：finally 前的 EarlyExit 不是返回点，事务也不能提前结算
// ---------------------------------------------------------------------------

#[test]
fn callee_early_exit_before_finally_is_not_wired_to_caller() {
    let mut graph = Graph::new();
    function(&mut graph, "Handler::handle", 1);
    function(&mut graph, "Helper::load", 20);
    call(&mut graph, "Handler::handle", "Helper::load", 3);
    let mut program = Program::default();
    program.add_linear(
        "Handler::handle",
        1,
        vec![
            (CfgNodeKind::CallSite, 3, "helper.load()"),
            (CfgNodeKind::ActionBlock, 4, "after()"),
        ],
        true,
    );
    program.add_early_exit_through_finally("Helper::load");

    let icfg = build(&graph, &program, "Handler::handle", 180);
    assert!(!has_edge(
        &icfg,
        "Helper::load#early-before-finally",
        "Handler::handle#n1",
        IcfgEdgeKind::Return
    ));
    assert!(has_edge(
        &icfg,
        "Helper::load#early-after-finally",
        "Handler::handle#n1",
        IcfgEdgeKind::Return
    ));
    let projection = outcome_projection(&icfg);
    assert!(!projection.outcomes.is_empty());
    assert!(projection.outcomes.iter().all(|row| {
        row.path_node_ids
            .contains(&"Helper::load#cleanup".to_string())
    }));
}

#[test]
fn same_function_finally_hop_does_not_roll_back_early() {
    let mut icfg = BusinessIcfg {
        entry_id: "worker#entry".into(),
        nodes: vec![
            tx_node("worker#entry", "worker", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "worker#begin",
                "worker",
                IcfgNodeKind::EffectPrim,
                vec![explicit_tx(TxPropagation::Required, "tx:worker")],
            ),
            tx_node(
                "worker#before",
                "worker",
                IcfgNodeKind::EffectPrim,
                vec![db("before")],
            ),
            tx_node("worker#early", "worker", IcfgNodeKind::EarlyExit, vec![]),
            tx_node(
                "worker#finally",
                "worker",
                IcfgNodeKind::EffectPrim,
                vec![db("finally")],
            ),
            tx_node("worker#terminal", "worker", IcfgNodeKind::EarlyExit, vec![]),
        ],
        edges: vec![
            next("worker#entry", "worker#begin"),
            next("worker#begin", "worker#before"),
            next("worker#before", "worker#early"),
            next("worker#early", "worker#finally"),
            next("worker#finally", "worker#terminal"),
        ],
        ..BusinessIcfg::default()
    };
    if let Some(node) = icfg
        .nodes
        .iter_mut()
        .find(|node| node.id == "worker#terminal")
    {
        node.http_status = Some(200);
    }
    let projection = outcome_projection(&icfg);
    let row = projection
        .outcomes
        .iter()
        .find(|row| row.http_status == 200)
        .unwrap_or_else(|| panic!("missing finally outcome: {:#?}", projection.outcomes));
    for resource in ["before", "finally"] {
        assert_eq!(
            row.effects
                .iter()
                .find(|effect| effect.resource == resource)
                .map(|effect| effect.status),
            Some(EffectStatus::RolledBack),
            "finally 内写入必须仍在原事务作用域: {resource}"
        );
    }
}

// ---------------------------------------------------------------------------
// R2-H3：片段 + 一个网关 + 端点恰好 max_nodes，入口和投影不能消失
// ---------------------------------------------------------------------------

#[test]
fn exact_gateway_budget_collision_keeps_entry_and_all_projections() {
    let mut graph = Graph::new();
    endpoint(&mut graph);
    for (id, line) in [
        ("Handler::handle", 1),
        ("ARepo::save", 20),
        ("ZRepo::save", 30),
    ] {
        function(&mut graph, id, line);
    }
    relation(
        &mut graph,
        ENDPOINT,
        "Handler::handle",
        Relation::HandledBy,
        1,
    );
    call(&mut graph, "Handler::handle", "ARepo::save", 3);
    call(&mut graph, "Handler::handle", "ZRepo::save", 3);
    let mut program = Program::default();
    program.add_linear(
        "Handler::handle",
        1,
        vec![(CfgNodeKind::CallSite, 3, "repo.save(order)")],
        true,
    );
    program.add_linear(
        "ARepo::save",
        20,
        vec![(CfgNodeKind::ActionBlock, 21, "write a")],
        true,
    );
    program.add_linear(
        "ZRepo::save",
        30,
        vec![(CfgNodeKind::ActionBlock, 31, "write z")],
        true,
    );

    let options = IcfgBuildOptions {
        flow: FlowOptions {
            max_nodes: 10,
            include_callers: false,
            ..FlowOptions::default()
        },
        ..IcfgBuildOptions::default()
    };
    let icfg = build(&graph, &program, ENDPOINT, 10);
    assert_eq!(icfg.nodes.len(), 10, "精确碰撞必须仍受硬预算约束");
    assert!(icfg.node(&icfg.entry_id).is_some(), "entry_id 不得悬空");
    assert_eq!(icfg.entry_id, ENDPOINT);
    assert!(
        icfg.nodes
            .iter()
            .any(|node| node.kind == IcfgNodeKind::DynamicGateway)
    );

    let view = business_flow_view_from_icfg(
        &graph,
        &ENDPOINT.into(),
        &options.flow,
        icfg,
        AnalysisMode::FullIcfg,
    );
    assert!(view.icfg_nodes.len() <= 10);
    assert!(!view.outcomes.is_empty(), "Outcome Matrix 不得为空");
    assert!(!view.decision_tree.is_empty(), "决策树不得为空");
    assert!(!view.sequence_events.is_empty(), "时序事件不得为空");
}

// ---------------------------------------------------------------------------
// 手工 ICFG / 事务夹具
// ---------------------------------------------------------------------------

fn tx_node(id: &str, fn_id: &str, kind: IcfgNodeKind, effects: Vec<FlowEffect>) -> IcfgNode {
    IcfgNode {
        id: id.into(),
        label: id.into(),
        kind,
        fn_id: Some(fn_id.into()),
        effects,
        ..IcfgNode::default()
    }
}

fn spring_tx(propagation: TxPropagation, resource: &str) -> FlowEffect {
    FlowEffect {
        kind: EffectKind::TxBegin,
        resource: resource.into(),
        modality: EffectModality::Must,
        propagation,
        checked_exception_commits: true,
        auto_commit_on_return: true,
        ..FlowEffect::default()
    }
}

fn explicit_tx(propagation: TxPropagation, resource: &str) -> FlowEffect {
    FlowEffect {
        kind: EffectKind::TxBegin,
        resource: resource.into(),
        modality: EffectModality::Must,
        propagation,
        ..FlowEffect::default()
    }
}

fn db(resource: &str) -> FlowEffect {
    FlowEffect {
        kind: EffectKind::DbWrite,
        resource: resource.into(),
        modality: EffectModality::Must,
        ..FlowEffect::default()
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

fn next(src: &str, dst: &str) -> IcfgEdge {
    edge(src, dst, IcfgEdgeKind::Next)
}

fn call_edge(src: &str, dst: &str) -> IcfgEdge {
    edge(src, dst, IcfgEdgeKind::Call)
}

fn return_to(src: &str, dst: &str, converges_to: &str) -> IcfgEdge {
    IcfgEdge {
        converges_to: Some(converges_to.into()),
        ..edge(src, dst, IcfgEdgeKind::Return)
    }
}

fn effect_status(icfg: &BusinessIcfg, node: &str, resource: &str) -> Option<EffectStatus> {
    icfg.node(node)?
        .effects
        .iter()
        .find(|effect| effect.resource == resource)
        .map(|effect| effect.status)
}

// ---------------------------------------------------------------------------
// R2-H4：挂起帧遮蔽活动事务、SUPPORTS 非事务运行、NESTED 保存点
// ---------------------------------------------------------------------------

fn required_suspended_inner(inner: TxPropagation) -> BusinessIcfg {
    BusinessIcfg {
        entry_id: "outer#entry".into(),
        nodes: vec![
            tx_node("outer#entry", "outer", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "outer#begin",
                "outer",
                IcfgNodeKind::EffectPrim,
                vec![spring_tx(TxPropagation::Required, "tx:outer")],
            ),
            tx_node("outer#call", "outer", IcfgNodeKind::CallSite, vec![]),
            tx_node("middle#entry", "middle", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "middle#begin",
                "middle",
                IcfgNodeKind::EffectPrim,
                vec![spring_tx(TxPropagation::NotSupported, "tx:suspended")],
            ),
            tx_node("middle#call", "middle", IcfgNodeKind::CallSite, vec![]),
            tx_node("inner#entry", "inner", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "inner#begin",
                "inner",
                IcfgNodeKind::EffectPrim,
                vec![spring_tx(inner, "tx:inner")],
            ),
            tx_node(
                "inner#db",
                "inner",
                IcfgNodeKind::EffectPrim,
                vec![db("inner_write")],
            ),
            tx_node("inner#exit", "inner", IcfgNodeKind::NormalExit, vec![]),
            tx_node("middle#exit", "middle", IcfgNodeKind::NormalExit, vec![]),
            tx_node("outer#exit", "outer", IcfgNodeKind::NormalExit, vec![]),
        ],
        edges: vec![
            next("outer#entry", "outer#begin"),
            next("outer#begin", "outer#call"),
            call_edge("outer#call", "middle#entry"),
            next("middle#entry", "middle#begin"),
            next("middle#begin", "middle#call"),
            call_edge("middle#call", "inner#entry"),
            next("inner#entry", "inner#begin"),
            next("inner#begin", "inner#db"),
            next("inner#db", "inner#exit"),
            return_to("inner#exit", "middle#exit", "middle#call"),
            return_to("middle#exit", "outer#exit", "outer#call"),
        ],
        ..BusinessIcfg::default()
    }
}

#[test]
fn suspended_scope_hides_outer_transaction_from_never_and_mandatory() {
    let mut never = required_suspended_inner(TxPropagation::Never);
    reconcile_transactions(&mut never);
    assert!(
        !never
            .warnings
            .iter()
            .any(|warning| warning.contains("NEVER") && warning.contains("Violation")),
        "挂起后 NEVER 不应看到更外层事务: {:?}",
        never.warnings
    );
    assert_eq!(
        effect_status(&never, "inner#db", "inner_write"),
        Some(EffectStatus::Committed)
    );

    let mut mandatory = required_suspended_inner(TxPropagation::Mandatory);
    reconcile_transactions(&mut mandatory);
    assert!(
        mandatory
            .warnings
            .iter()
            .any(|warning| warning.contains("MANDATORY") && warning.contains("Violation")),
        "挂起后 MANDATORY 必须报告没有当前事务: {:?}",
        mandatory.warnings
    );
    assert_eq!(
        effect_status(&mandatory, "inner#db", "inner_write"),
        Some(EffectStatus::RolledBack),
        "违例帧不能加入已挂起事务，也不能把写永久留在 Pending"
    );
}

#[test]
fn supports_without_outer_transaction_commits_non_transactionally() {
    let mut icfg = BusinessIcfg {
        entry_id: "supports#entry".into(),
        nodes: vec![
            tx_node("supports#entry", "supports", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "supports#begin",
                "supports",
                IcfgNodeKind::EffectPrim,
                vec![spring_tx(TxPropagation::Supports, "tx:supports")],
            ),
            tx_node(
                "supports#db",
                "supports",
                IcfgNodeKind::EffectPrim,
                vec![db("audit_logs")],
            ),
            tx_node(
                "supports#throw",
                "supports",
                IcfgNodeKind::ExceptionExit,
                vec![],
            ),
        ],
        edges: vec![
            next("supports#entry", "supports#begin"),
            next("supports#begin", "supports#db"),
            next("supports#db", "supports#throw"),
        ],
        ..BusinessIcfg::default()
    };
    if let Some(node) = icfg
        .nodes
        .iter_mut()
        .find(|node| node.id == "supports#throw")
    {
        node.exception_type = Some("IllegalStateException".into());
    }
    reconcile_transactions(&mut icfg);
    assert_eq!(
        effect_status(&icfg, "supports#db", "audit_logs"),
        Some(EffectStatus::Committed),
        "SUPPORTS 无活动事务时不能新建事务并随异常回滚"
    );
}

#[test]
fn nested_rollback_uses_savepoint_and_preserves_outer_write() {
    let mut icfg = BusinessIcfg {
        entry_id: "outer#entry".into(),
        nodes: vec![
            tx_node("outer#entry", "outer", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "outer#begin",
                "outer",
                IcfgNodeKind::EffectPrim,
                vec![spring_tx(TxPropagation::Required, "tx:outer")],
            ),
            tx_node(
                "outer#db",
                "outer",
                IcfgNodeKind::EffectPrim,
                vec![db("orders")],
            ),
            tx_node("outer#call", "outer", IcfgNodeKind::CallSite, vec![]),
            tx_node("inner#entry", "inner", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "inner#begin",
                "inner",
                IcfgNodeKind::EffectPrim,
                vec![spring_tx(TxPropagation::Nested, "tx:nested")],
            ),
            tx_node(
                "inner#db",
                "inner",
                IcfgNodeKind::EffectPrim,
                vec![db("audit_logs")],
            ),
            tx_node("inner#throw", "inner", IcfgNodeKind::ExceptionExit, vec![]),
            tx_node("outer#exit", "outer", IcfgNodeKind::NormalExit, vec![]),
        ],
        edges: vec![
            next("outer#entry", "outer#begin"),
            next("outer#begin", "outer#db"),
            next("outer#db", "outer#call"),
            call_edge("outer#call", "inner#entry"),
            next("inner#entry", "inner#begin"),
            next("inner#begin", "inner#db"),
            next("inner#db", "inner#throw"),
            return_to("inner#throw", "outer#exit", "outer#call"),
        ],
        ..BusinessIcfg::default()
    };
    if let Some(node) = icfg.nodes.iter_mut().find(|node| node.id == "inner#throw") {
        node.exception_type = Some("IllegalStateException".into());
    }
    reconcile_transactions(&mut icfg);
    assert_eq!(
        effect_status(&icfg, "inner#db", "audit_logs"),
        Some(EffectStatus::RolledBack)
    );
    assert_eq!(
        effect_status(&icfg, "outer#db", "orders"),
        Some(EffectStatus::Committed),
        "NESTED 回滚只到保存点，不得污染外层 rollback_only"
    );
}

// ---------------------------------------------------------------------------
// R2-M1：具体实现候选反向补接口证据；冲突证据不猜
// ---------------------------------------------------------------------------

fn add_repo_program(program: &mut Program) {
    program.add_linear(
        "Handler::handle",
        1,
        vec![(CfgNodeKind::CallSite, 3, "repo.save(order)")],
        true,
    );
    program.add_linear(
        "src/A.java::A::save",
        20,
        vec![(CfgNodeKind::ActionBlock, 21, "write a")],
        true,
    );
    program.add_linear(
        "src/Z.java::Z::save",
        30,
        vec![(CfgNodeKind::ActionBlock, 31, "write z")],
        true,
    );
}

fn repo_graph() -> (Graph, Program) {
    let mut graph = Graph::new();
    function(&mut graph, "Handler::handle", 1);
    function(&mut graph, "src/A.java::A::save", 20);
    function(&mut graph, "src/Z.java::Z::save", 30);
    ty(&mut graph, "src/Repo.java::Repo", NodeKind::Trait);
    ty(&mut graph, "src/A.java::A", NodeKind::Struct);
    ty(&mut graph, "src/Z.java::Z", NodeKind::Struct);
    call(&mut graph, "Handler::handle", "src/A.java::A::save", 3);
    call(&mut graph, "Handler::handle", "src/Z.java::Z::save", 3);
    let mut program = Program::default();
    add_repo_program(&mut program);
    (graph, program)
}

#[test]
fn primary_binding_applies_when_candidates_contain_only_implementation_methods() {
    let (mut graph, program) = repo_graph();
    relation(
        &mut graph,
        "src/A.java::A",
        "src/Repo.java::Repo",
        Relation::Implements,
        2,
    );
    relation(
        &mut graph,
        "src/Z.java::Z",
        "src/Repo.java::Repo",
        Relation::Implements,
        2,
    );
    set_facts(
        &mut graph,
        FlowFileFacts {
            di_bindings: vec![binding("Repo", "A", false), binding("Repo", "Z", true)],
            ..FlowFileFacts::default()
        },
    );
    let icfg = build(&graph, &program, "Handler::handle", 180);
    assert_eq!(
        icfg.node("Handler::handle#n0")
            .and_then(|node| node.dispatch_provenance),
        Some(DispatchProvenance::DiContainerBound)
    );
    let functions = fn_ids(&icfg);
    assert!(functions.contains("src/Z.java::Z::save"));
    assert!(!functions.contains("src/A.java::A::save"));
    assert!(
        !icfg
            .nodes
            .iter()
            .any(|node| node.kind == IcfgNodeKind::DynamicGateway)
    );
    let repeat = build(&graph, &program, "Handler::handle", 180);
    assert_eq!(icfg, repeat, "DI 证据收集与选择必须确定");
}

#[test]
fn di_binding_itself_supplies_interface_evidence_without_implements_edge() {
    let (mut graph, program) = repo_graph();
    set_facts(
        &mut graph,
        FlowFileFacts {
            di_bindings: vec![binding("Repo", "A", false)],
            ..FlowFileFacts::default()
        },
    );
    let icfg = build(&graph, &program, "Handler::handle", 180);
    assert_eq!(
        icfg.node("Handler::handle#n0")
            .and_then(|node| node.dispatch_provenance),
        Some(DispatchProvenance::DiContainerBound)
    );
    let functions = fn_ids(&icfg);
    assert!(functions.contains("src/A.java::A::save"));
    assert!(!functions.contains("src/Z.java::Z::save"));
}

#[test]
fn conflicting_interface_bindings_keep_all_candidates_instead_of_guessing() {
    let (mut graph, program) = repo_graph();
    ty(&mut graph, "src/RepoA.java::RepoA", NodeKind::Trait);
    ty(&mut graph, "src/RepoZ.java::RepoZ", NodeKind::Trait);
    relation(
        &mut graph,
        "src/A.java::A",
        "src/RepoA.java::RepoA",
        Relation::Implements,
        2,
    );
    relation(
        &mut graph,
        "src/Z.java::Z",
        "src/RepoZ.java::RepoZ",
        Relation::Implements,
        2,
    );
    set_facts(
        &mut graph,
        FlowFileFacts {
            di_bindings: vec![binding("RepoA", "A", true), binding("RepoZ", "Z", true)],
            ..FlowFileFacts::default()
        },
    );
    let icfg = build(&graph, &program, "Handler::handle", 180);
    assert_ne!(
        icfg.node("Handler::handle#n0")
            .and_then(|node| node.dispatch_provenance),
        Some(DispatchProvenance::DiContainerBound),
        "接口证据指向不同实现时不能按字典序猜一个"
    );
    let functions = fn_ids(&icfg);
    assert!(functions.contains("src/A.java::A::save"));
    assert!(functions.contains("src/Z.java::Z::save"));
    assert!(
        icfg.nodes
            .iter()
            .any(|node| node.kind == IcfgNodeKind::DynamicGateway)
    );
}

#[test]
fn focused_dispatch_arms_do_not_cross_contaminate_cache_or_callees() {
    use std::sync::Mutex;

    #[derive(Debug)]
    struct DispatchExtractor {
        calls: Mutex<Vec<(String, Option<u32>)>>,
    }

    impl CfgExtractor for DispatchExtractor {
        fn language(&self) -> Language {
            Language::Java
        }

        fn lower_business_cfg(
            &self,
            file: &SourceFile<'_>,
            targets: &[FnCfgTarget],
        ) -> Result<Vec<BusinessCfg>> {
            let mut out = Vec::new();
            for target in targets {
                if let Ok(mut recorded) = self.calls.lock() {
                    recorded.push((target.fn_id.clone(), target.focus_line));
                }
                let mut program = Program::default();
                match (target.fn_id.as_str(), target.focus_line) {
                    ("src/api.rs::dispatch", Some(12)) => {
                        program.add_linear(
                            &target.fn_id,
                            10,
                            vec![(CfgNodeKind::CallSite, 12, "handle_a()")],
                            true,
                        );
                        let mut cfg = program.cfgs.remove(&target.fn_id).unwrap_or_else(|| {
                            BusinessCfg::empty(&target.fn_id, file.path, Language::Java)
                        });
                        cfg.focused_spans = vec![(10, 12)];
                        out.push(cfg);
                    }
                    ("src/api.rs::dispatch", Some(15)) => {
                        program.add_linear(
                            &target.fn_id,
                            10,
                            vec![(CfgNodeKind::CallSite, 15, "handle_b()")],
                            true,
                        );
                        let mut cfg = program.cfgs.remove(&target.fn_id).unwrap_or_else(|| {
                            BusinessCfg::empty(&target.fn_id, file.path, Language::Java)
                        });
                        cfg.focused_spans = vec![(10, 10), (15, 16)];
                        out.push(cfg);
                    }
                    ("src/api.rs::handle_a", _) => {
                        program.add_linear(
                            &target.fn_id,
                            30,
                            vec![(CfgNodeKind::ActionBlock, 31, "only_a")],
                            true,
                        );
                        out.push(program.cfgs.remove(&target.fn_id).unwrap_or_else(|| {
                            BusinessCfg::empty(&target.fn_id, file.path, Language::Java)
                        }));
                    }
                    ("src/api.rs::handle_b", _) => {
                        program.add_linear(
                            &target.fn_id,
                            40,
                            vec![(CfgNodeKind::ActionBlock, 41, "only_b")],
                            true,
                        );
                        out.push(program.cfgs.remove(&target.fn_id).unwrap_or_else(|| {
                            BusinessCfg::empty(&target.fn_id, file.path, Language::Java)
                        }));
                    }
                    _ => out.push(BusinessCfg::opaque(
                        target.fn_id.clone(),
                        file.path,
                        Language::Java,
                        target.start_line,
                        "unexpected_target",
                    )),
                }
            }
            Ok(out)
        }
    }

    let mut graph = Graph::new();
    for (id, label, line) in [
        ("endpoint:http:GET:/a", "GET /a", 12),
        ("endpoint:http:GET:/b", "GET /b", 15),
    ] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: label.into(),
            kind: NodeKind::ApiEndpoint,
            file: "src/api.rs".into(),
            line,
            end_line: line,
            signature: None,
            language: None,
        });
    }
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "src/api.rs::dispatch".into(),
        label: "dispatch".into(),
        kind: NodeKind::Function,
        file: "src/api.rs".into(),
        line: 10,
        end_line: 20,
        signature: None,
        language: Some("rust".into()),
    });
    for (id, label, line) in [
        ("src/api.rs::handle_a", "handle_a", 30),
        ("src/api.rs::handle_b", "handle_b", 40),
    ] {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.into(),
            label: label.into(),
            kind: NodeKind::Function,
            file: "src/api.rs".into(),
            line,
            end_line: line + 5,
            signature: None,
            language: Some("rust".into()),
        });
    }
    for (src, dst, rel, line) in [
        (
            "endpoint:http:GET:/a",
            "src/api.rs::dispatch",
            Relation::HandledBy,
            12,
        ),
        (
            "endpoint:http:GET:/b",
            "src/api.rs::dispatch",
            Relation::HandledBy,
            15,
        ),
        (
            "src/api.rs::dispatch",
            "src/api.rs::handle_a",
            Relation::Calls,
            12,
        ),
        (
            "src/api.rs::dispatch",
            "src/api.rs::handle_b",
            Relation::Calls,
            15,
        ),
    ] {
        graph.add_edge(Edge {
            src: src.into(),
            dst: dst.into(),
            relation: rel,
            confidence: Confidence::Extracted,
            file: Some("src/api.rs".into()),
            line,
            scope: EdgeScope::Production,
            provenance: Provenance::HeuristicAst,
        });
    }

    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(DispatchExtractor {
        calls: Mutex::new(Vec::new()),
    }));
    let options = IcfgBuildOptions {
        flow: FlowOptions {
            max_nodes: 80,
            include_callers: false,
            ..FlowOptions::default()
        },
        expanded_fn_ids: BTreeSet::from([
            "src/api.rs::dispatch".into(),
            "src/api.rs::handle_a".into(),
            "src/api.rs::handle_b".into(),
        ]),
    };
    let shared_cache = LazyCfgCache::default();

    let icfg_a = build_business_icfg(
        &graph,
        "endpoint:http:GET:/a",
        &options,
        &registry,
        &Reader,
        &shared_cache,
    );
    let funcs_a = fn_ids(&icfg_a);
    assert!(funcs_a.contains("src/api.rs::handle_a"), "{funcs_a:?}");
    assert!(!funcs_a.contains("src/api.rs::handle_b"), "{funcs_a:?}");
    assert!(icfg_a.nodes.iter().any(|n| n.label == "only_a"));
    assert!(!icfg_a.nodes.iter().any(|n| n.label == "only_b"));

    // 共用同一个 LazyCfgCache 查 GET /b，绝不能误命中 /a 的缓存或带进 handle_a。
    let icfg_b = build_business_icfg(
        &graph,
        "endpoint:http:GET:/b",
        &options,
        &registry,
        &Reader,
        &shared_cache,
    );
    let funcs_b = fn_ids(&icfg_b);
    assert!(funcs_b.contains("src/api.rs::handle_b"), "{funcs_b:?}");
    assert!(!funcs_b.contains("src/api.rs::handle_a"), "{funcs_b:?}");
    assert!(icfg_b.nodes.iter().any(|n| n.label == "only_b"));
    assert!(!icfg_b.nodes.iter().any(|n| n.label == "only_a"));

    // 第二次查 GET /b 走缓存命中时仍必须遵守 focused_line_spans 过滤 handle_a。
    let icfg_b_cached = build_business_icfg(
        &graph,
        "endpoint:http:GET:/b",
        &options,
        &registry,
        &Reader,
        &shared_cache,
    );
    assert_eq!(icfg_b_cached, icfg_b);
}
