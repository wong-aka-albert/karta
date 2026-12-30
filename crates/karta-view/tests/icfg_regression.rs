#![forbid(unsafe_code)]

//! ICFG 回归：`wire_calls` 的返回边与多目标、预算上界与孤立子图、
//! 互递归回边、Spring 事务传播/自调用、调用点保守匹配与多态消歧。

use std::collections::{BTreeMap, BTreeSet};

use karta_analysis::{
    BusinessCfg, BusinessIcfg, CfgEdge, CfgEdgeKind, CfgExtractor, CfgExtractorRegistry, CfgNode,
    CfgNodeKind, DispatchProvenance, EffectStatus, FlowEffect, FnCfgTarget, IcfgBuildOptions,
    IcfgEdge, IcfgEdgeKind, IcfgNode, IcfgNodeKind, LazyCfgCache, SourceReader, SourceSlice,
    build_business_icfg, reconcile_transactions, resolve_dispatch,
};
use karta_index::SourceFile;
use karta_model::{
    CompactEffectSummary, Confidence, DiBinding, Edge, EdgeScope, EffectKind, EffectModality,
    EffectSummaryTable, FlowFileFacts, FlowIndex, Graph, Language, Node, NodeKind, Provenance,
    Relation, Result, TxPropagation,
};
use karta_view::outcome_projection;

const FILE: &str = "src/OrderService.java";

// ---------------------------------------------------------------------------
// 测试用 CFG 程序：每个函数一条线性主干，末端可选正常出口。
// ---------------------------------------------------------------------------

/// 单函数骨架：入口行 + 主干节点 + 是否补 `NormalExit`。
#[derive(Debug, Default, Clone)]
struct FunctionSpec {
    entry_line: u32,
    /// `(节点种类, 行号, 标签)`，按顺序串成主干；遇到终态即停止串联。
    body: Vec<(CfgNodeKind, u32, String)>,
    normal_exit: bool,
}

/// 手写程序：`fn_id → 骨架`。
#[derive(Debug, Default, Clone)]
struct Program {
    functions: BTreeMap<String, FunctionSpec>,
}

impl Program {
    fn add(&mut self, fn_id: &str, entry_line: u32, body: Vec<(CfgNodeKind, u32, &str)>) {
        self.functions.insert(
            fn_id.to_string(),
            FunctionSpec {
                entry_line,
                body: body
                    .into_iter()
                    .map(|(kind, line, label)| (kind, line, label.to_string()))
                    .collect(),
                normal_exit: false,
            },
        );
    }

    fn normal_exit(mut self, fn_id: &str) -> Self {
        if let Some(spec) = self.functions.get_mut(fn_id) {
            spec.normal_exit = true;
        }
        self
    }
}

fn build_cfg(fn_id: &str, file: &str, spec: &FunctionSpec) -> BusinessCfg {
    let entry = format!("{fn_id}#entry");
    let mut nodes = vec![CfgNode {
        id: entry.clone(),
        kind: CfgNodeKind::Entry,
        label: short_name(fn_id).to_string(),
        line: spec.entry_line,
        ..CfgNode::default()
    }];
    let mut edges: Vec<CfgEdge> = Vec::new();
    let mut previous = entry.clone();
    let mut last_line = spec.entry_line;
    for (index, (kind, line, label)) in spec.body.iter().enumerate() {
        let id = format!("{fn_id}#n{index}");
        nodes.push(CfgNode {
            id: id.clone(),
            kind: *kind,
            label: label.clone(),
            line: *line,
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
        last_line = *line;
        if kind.is_terminal() {
            break;
        }
    }
    let mut normal_exit = None;
    if spec.normal_exit {
        let exit = format!("{fn_id}#exit:normal");
        nodes.push(CfgNode {
            id: exit.clone(),
            kind: CfgNodeKind::NormalExit,
            label: "200 OK".into(),
            line: last_line + 1,
            ..CfgNode::default()
        });
        edges.push(CfgEdge {
            id: format!("{fn_id}#exit"),
            src: previous,
            dst: exit.clone(),
            kind: CfgEdgeKind::Sequential,
            is_back_edge: false,
        });
        normal_exit = Some(exit);
    }
    BusinessCfg {
        fn_id: fn_id.to_string(),
        file: file.to_string(),
        language: Language::Java,
        entry,
        nodes,
        edges,
        normal_exit,
        ..BusinessCfg::empty(fn_id, file, Language::Java)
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
            .map(|target| match self.program.functions.get(&target.fn_id) {
                Some(spec) => build_cfg(&target.fn_id, file.path, spec),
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
            hash: "fixture-v1".into(),
            language: Language::Java,
            source: "class OrderService {}".into(),
        }))
    }
}

fn short_name(id: &str) -> &str {
    id.rsplit("::").next().unwrap_or(id)
}

fn function(graph: &mut Graph, id: &str, line: u32, end_line: u32) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.into(),
        label: short_name(id).into(),
        kind: NodeKind::Function,
        file: FILE.into(),
        line,
        end_line,
        signature: Some(format!("void {}()", short_name(id))),
        language: Some("java".into()),
    });
}

fn call_edge(graph: &mut Graph, src: &str, dst: &str, line: u32) {
    graph.add_edge(Edge {
        src: src.into(),
        dst: dst.into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some(FILE.into()),
        line,
        scope: EdgeScope::Production,
        provenance: Provenance::HeuristicAst,
    });
}

fn set_facts(graph: &mut Graph, facts: FlowFileFacts) {
    let flow = FlowIndex::build(graph, BTreeMap::from([(FILE.to_string(), facts)]));
    graph.set_flow_index(Some(flow));
}

fn build(graph: &Graph, program: Program, entry: &str, max_nodes: usize) -> BusinessIcfg {
    build_expanded(graph, program, entry, max_nodes, &[])
}

fn build_expanded(
    graph: &Graph,
    program: Program,
    entry: &str,
    max_nodes: usize,
    expanded: &[&str],
) -> BusinessIcfg {
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(ProgramExtractor { program }));
    let options = IcfgBuildOptions {
        flow: karta_analysis::flow::FlowOptions {
            max_nodes,
            include_callers: false,
            ..karta_analysis::flow::FlowOptions::default()
        },
        expanded_fn_ids: expanded.iter().map(|id| (*id).to_string()).collect(),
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

/// 从入口沿所有出边可达的节点集合。
fn reachable(icfg: &BusinessIcfg) -> BTreeSet<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut stack = vec![icfg.entry_id.clone()];
    while let Some(current) = stack.pop() {
        if !seen.insert(current.clone()) {
            continue;
        }
        for edge in icfg.edges.iter().filter(|edge| edge.src == current) {
            if !seen.contains(&edge.dst) {
                stack.push(edge.dst.clone());
            }
        }
    }
    seen
}

fn edge_between<'a>(icfg: &'a BusinessIcfg, src: &str, dst: &str) -> Option<&'a IcfgEdge> {
    icfg.edges
        .iter()
        .find(|edge| edge.src == src && edge.dst == dst)
}

// ---------------------------------------------------------------------------
// P0-3：普通 `return` 之后调用方继续
// ---------------------------------------------------------------------------

#[test]
fn plain_return_callee_returns_to_caller() {
    let mut graph = Graph::new();
    function(&mut graph, "handler", 1, 20);
    function(&mut graph, "helper", 10, 18);
    call_edge(&mut graph, "handler", "helper", 3);
    let mut program = Program::default();
    program.add("handler", 1, vec![(CfgNodeKind::CallSite, 3, "helper(x)")]);
    program = program.normal_exit("handler");
    program.add(
        "helper",
        10,
        vec![
            (CfgNodeKind::ActionBlock, 11, "load"),
            (CfgNodeKind::EarlyExit, 12, "return value"),
        ],
    );
    let icfg = build_expanded(&graph, program, "handler", 180, &["helper"]);

    // 辅助函数的 `return value;` 是函数返回点，必须接回调用方后续节点。
    assert!(
        has_edge(
            &icfg,
            "helper#n1",
            "handler#exit:normal",
            IcfgEdgeKind::Return
        ),
        "缺少 helper → 调用方后续节点的返回边: {:#?}",
        icfg.edges
    );
    let return_edge = edge_between(&icfg, "helper#n1", "handler#exit:normal")
        .unwrap_or_else(|| panic!("missing return edge"));
    assert_eq!(return_edge.converges_to.as_deref(), Some("handler#n0"));
    // 调用点不再直连后续节点（由 Call/Return 取代）。
    assert!(!has_edge(
        &icfg,
        "handler#n0",
        "handler#exit:normal",
        IcfgEdgeKind::Next
    ));
    assert!(has_edge(
        &icfg,
        "handler#n0",
        "helper#entry",
        IcfgEdgeKind::Call
    ));

    let reachable = reachable(&icfg);
    assert!(
        reachable.contains("handler#exit:normal"),
        "调用方后续节点不可达: {reachable:?}"
    );

    let projection = outcome_projection(&icfg);
    assert!(
        projection
            .outcomes
            .iter()
            .any(|row| row.http_status == 200 && !row.is_early_exit),
        "调用方必须仍有一个 200 正常终态: {:#?}",
        projection.outcomes
    );
    // 普通 `return` 已经接回调用方，不再是一个悬空的“假 500 早退”。
    let dangling: Vec<&str> = icfg
        .nodes
        .iter()
        .filter(|node| {
            node.kind == IcfgNodeKind::EarlyExit
                && node.exception_type.is_none()
                && !icfg.edges.iter().any(|edge| edge.src == node.id)
        })
        .map(|node| node.id.as_str())
        .collect();
    assert!(dangling.is_empty(), "普通 return 不应悬空: {dangling:?}");
}

#[test]
fn successful_bare_return_is_not_a_fake_500() {
    // Go: `c.JSON(200, cached); return` —— 裸 return 必须继承唯一的 200 前驱，
    // 否则整条成功路径会被渲染成虚假的 500 早退。
    let mut graph = Graph::new();
    function(&mut graph, "handler", 1, 20);
    function(&mut graph, "helper", 30, 40);
    call_edge(&mut graph, "handler", "helper", 5);
    let mut program = Program::default();
    program.add(
        "handler",
        1,
        vec![
            (CfgNodeKind::CallSite, 5, "helper(x)"),
            (CfgNodeKind::CallSite, 14, "c.JSON(200, cached)"),
            (CfgNodeKind::EarlyExit, 14, "return"),
        ],
    );
    program.add(
        "helper",
        30,
        vec![
            (CfgNodeKind::ActionBlock, 31, "load"),
            (CfgNodeKind::EarlyExit, 32, "return value"),
        ],
    );
    let icfg = build_expanded(&graph, program, "handler", 180, &["helper"]);

    let ret = icfg
        .node("handler#n2")
        .unwrap_or_else(|| panic!("missing early exit: {:#?}", icfg.nodes));
    assert_eq!(
        ret.http_status,
        Some(200),
        "唯一 200 前驱之后的裸 return 是成功返回"
    );
    // 辅助函数的返回边落在 `c.JSON(200, …)` 上：调用方继续执行。
    assert!(has_edge(
        &icfg,
        "helper#n1",
        "handler#n1",
        IcfgEdgeKind::Return
    ));
    let projection = outcome_projection(&icfg);
    assert!(
        !projection.outcomes.iter().any(|row| row.http_status == 500),
        "成功路径不能出现 500: {:#?}",
        projection.outcomes
    );
}

// ---------------------------------------------------------------------------
// P0-3：一个调用点多个 callee 时共享返回目标
// ---------------------------------------------------------------------------

#[test]
fn multiple_callees_share_return_targets() {
    let mut graph = Graph::new();
    function(&mut graph, "handler", 1, 20);
    function(&mut graph, "impl_a::save", 10, 18);
    function(&mut graph, "impl_b::save", 30, 38);
    call_edge(&mut graph, "handler", "impl_a::save", 5);
    call_edge(&mut graph, "handler", "impl_b::save", 5);
    let mut program = Program::default();
    program.add(
        "handler",
        1,
        vec![(CfgNodeKind::CallSite, 5, "repo.save(order)")],
    );
    program = program.normal_exit("handler");
    program.add(
        "impl_a::save",
        10,
        vec![
            (CfgNodeKind::ActionBlock, 11, "write a"),
            (CfgNodeKind::EarlyExit, 12, "return a"),
        ],
    );
    program.add(
        "impl_b::save",
        30,
        vec![
            (CfgNodeKind::ActionBlock, 31, "write b"),
            (CfgNodeKind::EarlyExit, 32, "return b"),
        ],
    );
    let icfg = build_expanded(
        &graph,
        program,
        "handler",
        180,
        &["impl_a::save", "impl_b::save"],
    );

    let returns: Vec<&IcfgEdge> = icfg
        .edges
        .iter()
        .filter(|edge| edge.kind == IcfgEdgeKind::Return && edge.dst == "handler#exit:normal")
        .collect();
    assert_eq!(
        returns.len(),
        2,
        "两个 callee 都必须接回调用方后续节点: {:#?}",
        icfg.edges
    );
    let sources: BTreeSet<&str> = returns.iter().map(|edge| edge.src.as_str()).collect();
    assert!(sources.contains("impl_a::save#n1"));
    assert!(sources.contains("impl_b::save#n1"));
    // 两个候选（<= 3）走聚合网关，返回边汇聚到同一个网关调用点。
    let gateway = icfg
        .nodes
        .iter()
        .find(|node| node.kind == IcfgNodeKind::DynamicGateway)
        .unwrap_or_else(|| panic!("missing dynamic gateway: {:#?}", icfg.nodes));
    assert!(
        returns
            .iter()
            .all(|edge| edge.converges_to.as_deref() == Some(gateway.id.as_str())),
        "返回边必须汇聚到网关: {returns:#?}"
    );
}

#[test]
fn polymorphic_callsite_collapses_through_dynamic_gateway() {
    let mut graph = Graph::new();
    function(&mut graph, "handler", 1, 20);
    for (index, name) in ["impl_a", "impl_b", "impl_c", "impl_d"].iter().enumerate() {
        function(
            &mut graph,
            &format!("{name}::save"),
            (index as u32 + 1) * 10,
            (index as u32 + 1) * 10 + 8,
        );
        call_edge(&mut graph, "handler", &format!("{name}::save"), 5);
    }
    let mut program = Program::default();
    program.add(
        "handler",
        1,
        vec![(CfgNodeKind::CallSite, 5, "repo.save(order)")],
    );
    program = program.normal_exit("handler");
    for (index, name) in ["impl_a", "impl_b", "impl_c", "impl_d"].iter().enumerate() {
        let line = (index as u32 + 1) * 10 + 1;
        program.add(
            &format!("{name}::save"),
            line,
            vec![(CfgNodeKind::ActionBlock, line + 1, "write")],
        );
        program = program.normal_exit(&format!("{name}::save"));
    }
    let icfg = build(&graph, program, "handler", 180);

    let callsite = icfg
        .node("handler#n0")
        .unwrap_or_else(|| panic!("missing callsite: {:#?}", icfg.nodes));
    assert_eq!(
        callsite.dispatch_provenance,
        Some(DispatchProvenance::UnresolvedDynamic),
        "4 个候选必须降级为未解析动态分派"
    );
    assert!(
        icfg.warnings
            .iter()
            .any(|warning| warning.contains("polymorphic candidates collapsed")),
        "多候选折叠必须留痕: {:?}",
        icfg.warnings
    );
    let gateway = icfg
        .nodes
        .iter()
        .find(|node| node.kind == IcfgNodeKind::DynamicSink)
        .unwrap_or_else(|| panic!("missing dynamic sink: {:#?}", icfg.nodes));
    let fanout = icfg
        .edges
        .iter()
        .filter(|edge| edge.src == gateway.id && edge.kind == IcfgEdgeKind::Call)
        .count();
    assert_eq!(fanout, 4, "网关应展开全部候选: {:#?}", icfg.edges);
    assert!(has_edge(
        &icfg,
        "handler#n0",
        &gateway.id,
        IcfgEdgeKind::Next
    ));
}

// ---------------------------------------------------------------------------
// P0-7：预算上界与孤立子图
// ---------------------------------------------------------------------------

#[test]
fn node_budget_is_a_real_upper_bound() {
    let mut graph = Graph::new();
    let names: Vec<String> = (0..12).map(|index| format!("f{index}")).collect();
    for (index, name) in names.iter().enumerate() {
        function(
            &mut graph,
            name,
            index as u32 * 10 + 1,
            index as u32 * 10 + 9,
        );
    }
    let mut program = Program::default();
    let mut body = Vec::new();
    for (index, name) in names.iter().skip(1).enumerate() {
        call_edge(&mut graph, "f0", name, index as u32 + 2);
        body.push((CfgNodeKind::CallSite, index as u32 + 2, name.as_str()));
    }
    // 分支闭包借用上面的字符串，先转成自持字符串。
    let body: Vec<(CfgNodeKind, u32, String)> = body
        .into_iter()
        .map(|(kind, line, label)| (kind, line, label.to_string()))
        .collect();
    program.functions.insert(
        "f0".into(),
        FunctionSpec {
            entry_line: 1,
            body,
            normal_exit: true,
        },
    );
    for (index, name) in names.iter().skip(1).enumerate() {
        program.add(
            name,
            index as u32 * 10 + 1,
            vec![(CfgNodeKind::ActionBlock, index as u32 * 10 + 2, "work")],
        );
        program = program.normal_exit(name);
    }
    let expanded: Vec<&str> = names.iter().skip(1).map(String::as_str).collect();
    let icfg = build_expanded(&graph, program, "f0", 18, &expanded);

    assert!(icfg.truncated, "预算命中必须标截断");
    assert_eq!(icfg.truncate_reason.as_deref(), Some("max_nodes"));
    assert!(
        icfg.nodes.len() <= 18,
        "节点数必须落在预算内，实际 {}",
        icfg.nodes.len()
    );
    assert!(
        icfg.nodes
            .iter()
            .any(|node| node.kind == IcfgNodeKind::Truncated),
        "预算边界应留下摘要边界节点"
    );
    let visible = reachable(&icfg);
    let missing: Vec<&str> = icfg
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .filter(|id| !visible.contains(*id))
        .collect();
    assert!(missing.is_empty(), "不应留下不可达节点: {missing:?}");
    assert!(
        !fn_ids(&icfg).contains("f11"),
        "预算外的函数不应被加载: {:?}",
        fn_ids(&icfg)
    );
}

#[test]
fn pure_utility_folding_stops_expansion() {
    let mut graph = Graph::new();
    function(&mut graph, "handler", 1, 20);
    function(&mut graph, "pure", 10, 14);
    function(&mut graph, "deep", 30, 38);
    call_edge(&mut graph, "handler", "pure", 3);
    call_edge(&mut graph, "pure", "deep", 12);
    // `pure` 是纯工具函数（无副作用、不抛错），默认折叠且不再展开子函数。
    let summary = CompactEffectSummary {
        symbol_id: 0,
        must_bits: 0,
        may_bits: 0,
        mutated_params: 0,
        tx_flags: 0,
        scc_id: 0,
        is_pure_utility: true,
        resource_range: (0, 0),
    };
    graph.set_flow_index(Some(FlowIndex {
        files: BTreeMap::new(),
        pipelines: BTreeMap::new(),
        effect_summary: EffectSummaryTable {
            summaries: BTreeMap::from([("pure".to_string(), summary)]),
            resource_pool: Vec::new(),
            resource_modalities: Vec::new(),
            resource_scopes: Vec::new(),
        },
    }));
    let mut program = Program::default();
    program.add("handler", 1, vec![(CfgNodeKind::CallSite, 3, "pure(x)")]);
    program = program.normal_exit("handler");
    program.add("pure", 10, vec![(CfgNodeKind::ActionBlock, 11, "glue")]);
    program = program.normal_exit("pure");
    program.add(
        "deep",
        30,
        vec![(CfgNodeKind::ActionBlock, 31, "expensive")],
    );
    program = program.normal_exit("deep");
    let icfg = build(&graph, program, "handler", 180);

    assert!(
        !fn_ids(&icfg).contains("deep"),
        "折叠纯工具后不应继续展开子函数：{:?}",
        fn_ids(&icfg)
    );
    let folded = icfg
        .nodes
        .iter()
        .filter(|node| node.fn_id.as_deref() == Some("pure"))
        .collect::<Vec<_>>();
    assert!(
        folded.iter().all(|node| node.folded_pure),
        "折叠片段必须整体标记 folded_pure: {folded:#?}"
    );
}

// ---------------------------------------------------------------------------
// P1-CORE-1：互递归只有回边，不能双向跳过
// ---------------------------------------------------------------------------

#[test]
fn mutual_recursion_marks_only_the_closing_edge_as_back_edge() {
    let mut graph = Graph::new();
    function(&mut graph, "a", 1, 8);
    function(&mut graph, "b", 10, 20);
    call_edge(&mut graph, "a", "b", 3);
    call_edge(&mut graph, "b", "a", 12);
    let mut program = Program::default();
    program.add("a", 1, vec![(CfgNodeKind::CallSite, 3, "b()")]);
    program = program.normal_exit("a");
    program.add(
        "b",
        10,
        vec![
            (CfgNodeKind::ActionBlock, 11, "b work"),
            (CfgNodeKind::CallSite, 12, "a()"),
        ],
    );
    program = program.normal_exit("b");
    let icfg = build_expanded(&graph, program, "a", 180, &["b"]);

    let back: Vec<&IcfgEdge> = icfg
        .edges
        .iter()
        .filter(|edge| edge.kind == IcfgEdgeKind::BackEdge)
        .collect();
    assert_eq!(back.len(), 1, "互递归只应有一条回边: {:#?}", icfg.edges);
    assert_eq!(back[0].src, "b#n1");
    assert_eq!(back[0].dst, "a#entry");
    assert!(
        has_edge(&icfg, "a#n0", "b#entry", IcfgEdgeKind::Call),
        "a → b 必须是正常调用边，才能进入 b: {:#?}",
        icfg.edges
    );
    let visible = reachable(&icfg);
    assert!(visible.contains("b#n1"), "b 的函数体必须可达: {visible:?}");
}

// ---------------------------------------------------------------------------
// P1-CORE-9：调用点保守匹配
// ---------------------------------------------------------------------------

#[test]
fn unrelated_callsite_is_never_stolen() {
    let mut graph = Graph::new();
    function(&mut graph, "handler", 1, 60);
    function(&mut graph, "helper", 50, 58);
    // 真实调用被降级成副作用原语，图上仍保留调用边。
    call_edge(&mut graph, "handler", "helper", 40);
    let mut program = Program::default();
    program.add(
        "handler",
        1,
        vec![
            (CfgNodeKind::CallSite, 10, "other.call()"),
            (CfgNodeKind::ActionBlock, 11, "after"),
            (CfgNodeKind::EffectPrim, 40, "helper(x)"),
        ],
    );
    program = program.normal_exit("handler");
    program.add("helper", 50, vec![(CfgNodeKind::ActionBlock, 51, "work")]);
    program = program.normal_exit("helper");
    let icfg = build(&graph, program, "handler", 180);

    assert!(
        has_edge(&icfg, "handler#n0", "handler#n1", IcfgEdgeKind::Next),
        "无关 CallSite 的后续边不能被删: {:#?}",
        icfg.edges
    );
    assert!(
        !icfg
            .edges
            .iter()
            .any(|edge| edge.src == "handler#n0" && edge.kind == IcfgEdgeKind::Call),
        "无关 CallSite 不能被接到别的 callee: {:#?}",
        icfg.edges
    );
    assert!(
        !fn_ids(&icfg).contains("helper"),
        "未接线的 callee 不应留下孤立子图: {:?}",
        fn_ids(&icfg)
    );
}

// ---------------------------------------------------------------------------
// P1-CORE-4：DI 消歧
// ---------------------------------------------------------------------------

#[test]
fn resolve_dispatch_honours_primary_and_scope_boundaries() {
    let mut graph = Graph::new();
    function(&mut graph, "src/Repo.java::Repo", 1, 5);
    function(&mut graph, "src/Pg.java::Pg::save", 10, 20);
    function(&mut graph, "src/Audit.java::Audit::save", 30, 40);
    function(
        &mut graph,
        "src/PgServiceImpl.java::PgServiceImpl::save",
        50,
        60,
    );
    let facts = FlowFileFacts {
        di_bindings: vec![
            DiBinding {
                interface: "Repo".into(),
                implementation: "Pg".into(),
                qualifier: None,
                framework: "spring".into(),
                file: FILE.into(),
                line: 12,
                primary: true,
                self_invocation: false,
            },
            DiBinding {
                interface: "Repo".into(),
                implementation: "Pg".into(),
                qualifier: None,
                framework: "spring".into(),
                file: FILE.into(),
                line: 13,
                primary: false,
                self_invocation: false,
            },
        ],
        ..FlowFileFacts::default()
    };
    set_facts(&mut graph, facts);
    let resolution = resolve_dispatch(
        &graph,
        "src/Repo.java::Repo",
        "save",
        &[
            "src/PgServiceImpl.java::PgServiceImpl::save".to_string(),
            "src/Audit.java::Audit::save".to_string(),
        ],
    );
    // `Pg` 只是 `PgServiceImpl` 的前缀，不能按子串错配。
    assert!(
        !resolution
            .candidates
            .iter()
            .any(|id| id.contains("PgServiceImpl")),
        "@Primary 绑定不能前缀误配: {resolution:#?}"
    );
    // `Pg::save` 不在候选集里，说明 DI 只按 `::` 边界匹配真实符号。
    assert!(resolution.provenance != DispatchProvenance::ExactCompiler);
}

#[test]
fn di_primary_collapses_to_single_candidate() {
    let mut graph = Graph::new();
    function(&mut graph, "src/Repo.java::Repo", 1, 5);
    function(&mut graph, "src/Pg.java::Pg::save", 10, 20);
    function(&mut graph, "src/Audit.java::Audit::save", 30, 40);
    let facts = FlowFileFacts {
        di_bindings: vec![
            DiBinding {
                interface: "Repo".into(),
                implementation: "Pg".into(),
                qualifier: None,
                framework: "spring".into(),
                file: FILE.into(),
                line: 12,
                primary: false,
                self_invocation: false,
            },
            DiBinding {
                interface: "Repo".into(),
                implementation: "Audit".into(),
                qualifier: None,
                framework: "spring".into(),
                file: FILE.into(),
                line: 32,
                primary: true,
                self_invocation: false,
            },
        ],
        ..FlowFileFacts::default()
    };
    set_facts(&mut graph, facts);
    let resolution = resolve_dispatch(
        &graph,
        "src/Repo.java::Repo",
        "save",
        &[
            "src/Pg.java::Pg::save".to_string(),
            "src/Audit.java::Audit::save".to_string(),
        ],
    );
    assert_eq!(resolution.provenance, DispatchProvenance::DiContainerBound);
    assert_eq!(
        resolution.candidates,
        vec!["src/Audit.java::Audit::save".to_string()],
        "@Primary 实现优先"
    );
}

// ---------------------------------------------------------------------------
// P1-CORE-4：Spring 事务传播与自调用
// ---------------------------------------------------------------------------

fn declarative(propagation: TxPropagation, resource: &str) -> FlowEffect {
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

fn write(kind: EffectKind, resource: &str) -> FlowEffect {
    FlowEffect {
        kind,
        resource: resource.into(),
        modality: EffectModality::Must,
        ..FlowEffect::default()
    }
}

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

fn next(src: &str, dst: &str) -> IcfgEdge {
    IcfgEdge {
        src: src.into(),
        dst: dst.into(),
        kind: IcfgEdgeKind::Next,
        ..IcfgEdge::default()
    }
}

fn call_from(src: &str, dst: &str) -> IcfgEdge {
    IcfgEdge {
        src: src.into(),
        dst: dst.into(),
        kind: IcfgEdgeKind::Call,
        ..IcfgEdge::default()
    }
}

fn return_to(src: &str, dst: &str, converges_to: &str) -> IcfgEdge {
    IcfgEdge {
        src: src.into(),
        dst: dst.into(),
        kind: IcfgEdgeKind::Return,
        converges_to: Some(converges_to.into()),
        ..IcfgEdge::default()
    }
}

fn status_of(icfg: &BusinessIcfg, id: &str, resource: &str) -> Option<EffectStatus> {
    icfg.node(id)?
        .effects
        .iter()
        .find(|effect| effect.resource == resource)
        .map(|effect| effect.status)
}

#[test]
fn requires_new_inner_transaction_commits_before_outer_failure() {
    let mut icfg = BusinessIcfg {
        entry_id: "handler#entry".into(),
        nodes: vec![
            tx_node("handler#entry", "handler", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "handler#begin",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::Required, "spring:outer")],
            ),
            tx_node(
                "handler#db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "orders")],
            ),
            tx_node("handler#call", "handler", IcfgNodeKind::CallSite, vec![]),
            tx_node("helper#entry", "helper", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "helper#begin",
                "helper",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::RequiresNew, "spring:inner")],
            ),
            tx_node(
                "helper#db",
                "helper",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "audit_logs")],
            ),
            tx_node("helper#exit", "helper", IcfgNodeKind::NormalExit, vec![]),
            tx_node(
                "handler#fail",
                "handler",
                IcfgNodeKind::ExceptionExit,
                vec![],
            ),
        ],
        edges: vec![
            next("handler#entry", "handler#begin"),
            next("handler#begin", "handler#db"),
            next("handler#db", "handler#call"),
            call_from("handler#call", "helper#entry"),
            next("helper#entry", "helper#begin"),
            next("helper#begin", "helper#db"),
            next("helper#db", "helper#exit"),
            return_to("helper#exit", "handler#fail", "handler#call"),
        ],
        ..BusinessIcfg::default()
    };
    if let Some(node) = icfg.nodes.iter_mut().find(|node| node.id == "handler#fail") {
        node.exception_type = Some("IllegalStateException".into());
    }
    reconcile_transactions(&mut icfg);

    assert_eq!(
        status_of(&icfg, "helper#db", "audit_logs"),
        Some(EffectStatus::Committed),
        "REQUIRES_NEW 必须在内层方法返回时独立提交: {:?}",
        icfg.warnings
    );
    assert_eq!(
        status_of(&icfg, "handler#db", "orders"),
        Some(EffectStatus::RolledBack),
        "外层异常仍要回滚外层物理事务"
    );
}

#[test]
fn joined_required_inner_rollback_marks_outer_rollback_only() {
    let mut icfg = BusinessIcfg {
        entry_id: "handler#entry".into(),
        nodes: vec![
            tx_node("handler#entry", "handler", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "handler#begin",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::Required, "spring:outer")],
            ),
            tx_node(
                "handler#db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "orders")],
            ),
            tx_node("handler#call", "handler", IcfgNodeKind::CallSite, vec![]),
            tx_node("helper#entry", "helper", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "helper#begin",
                "helper",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::Required, "spring:inner")],
            ),
            tx_node(
                "helper#db",
                "helper",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "audit_logs")],
            ),
            tx_node(
                "helper#throw",
                "helper",
                IcfgNodeKind::ExceptionExit,
                vec![],
            ),
            tx_node("handler#done", "handler", IcfgNodeKind::ActionBlock, vec![]),
            tx_node("handler#exit", "handler", IcfgNodeKind::NormalExit, vec![]),
        ],
        edges: vec![
            next("handler#entry", "handler#begin"),
            next("handler#begin", "handler#db"),
            next("handler#db", "handler#call"),
            call_from("handler#call", "helper#entry"),
            next("helper#entry", "helper#begin"),
            next("helper#begin", "helper#db"),
            next("helper#db", "helper#throw"),
            // 调用方捕获内层异常后继续正常返回。
            return_to("helper#throw", "handler#done", "handler#call"),
            next("handler#done", "handler#exit"),
        ],
        ..BusinessIcfg::default()
    };
    if let Some(node) = icfg.nodes.iter_mut().find(|node| node.id == "helper#throw") {
        node.exception_type = Some("IllegalStateException".into());
    }
    reconcile_transactions(&mut icfg);

    assert_eq!(
        status_of(&icfg, "helper#db", "audit_logs"),
        Some(EffectStatus::RolledBack),
        "加入式内层回滚必须抵消内层写"
    );
    assert_eq!(
        status_of(&icfg, "handler#db", "orders"),
        Some(EffectStatus::RolledBack),
        "内层回滚必须联动回滚外层同一物理事务"
    );
    assert!(
        icfg.warnings
            .iter()
            .any(|warning| warning.contains("TransactionRollbackOnly")),
        "回滚联动必须留痕: {:?}",
        icfg.warnings
    );
}

#[test]
fn not_supported_suspends_outer_transaction() {
    let mut icfg = BusinessIcfg {
        entry_id: "handler#entry".into(),
        nodes: vec![
            tx_node("handler#entry", "handler", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "handler#begin",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::Required, "spring:outer")],
            ),
            tx_node(
                "handler#db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "orders")],
            ),
            tx_node("handler#call", "handler", IcfgNodeKind::CallSite, vec![]),
            tx_node("helper#entry", "helper", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "helper#begin",
                "helper",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::NotSupported, "spring:inner")],
            ),
            tx_node(
                "helper#db",
                "helper",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "audit_logs")],
            ),
            tx_node("helper#exit", "helper", IcfgNodeKind::NormalExit, vec![]),
            tx_node(
                "handler#fail",
                "handler",
                IcfgNodeKind::ExceptionExit,
                vec![],
            ),
        ],
        edges: vec![
            next("handler#entry", "handler#begin"),
            next("handler#begin", "handler#db"),
            next("handler#db", "handler#call"),
            call_from("handler#call", "helper#entry"),
            next("helper#entry", "helper#begin"),
            next("helper#begin", "helper#db"),
            next("helper#db", "helper#exit"),
            return_to("helper#exit", "handler#fail", "handler#call"),
        ],
        ..BusinessIcfg::default()
    };
    if let Some(node) = icfg.nodes.iter_mut().find(|node| node.id == "handler#fail") {
        node.exception_type = Some("IllegalStateException".into());
    }
    reconcile_transactions(&mut icfg);

    assert_eq!(
        status_of(&icfg, "helper#db", "audit_logs"),
        Some(EffectStatus::Committed),
        "NOT_SUPPORTED 挂起外层事务，写操作立即提交: {:?}",
        icfg.warnings
    );
    assert_eq!(
        status_of(&icfg, "handler#db", "orders"),
        Some(EffectStatus::RolledBack)
    );
}

#[test]
fn never_and_mandatory_violations_are_reported() {
    let mut icfg = BusinessIcfg {
        entry_id: "handler#entry".into(),
        nodes: vec![
            tx_node("handler#entry", "handler", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "handler#begin",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::Required, "spring:outer")],
            ),
            tx_node(
                "handler#never",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::Never, "spring:never")],
            ),
            tx_node("handler#exit", "handler", IcfgNodeKind::NormalExit, vec![]),
        ],
        edges: vec![
            next("handler#entry", "handler#begin"),
            next("handler#begin", "handler#never"),
            next("handler#never", "handler#exit"),
        ],
        ..BusinessIcfg::default()
    };
    reconcile_transactions(&mut icfg);
    assert!(
        icfg.warnings
            .iter()
            .any(|warning| warning.contains("NEVER") && warning.contains("Violation")),
        "NEVER 在有外层事务时必须报违例: {:?}",
        icfg.warnings
    );

    let mut mandatory = BusinessIcfg {
        entry_id: "handler#entry".into(),
        nodes: vec![
            tx_node("handler#entry", "handler", IcfgNodeKind::Entry, vec![]),
            tx_node(
                "handler#begin",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::Mandatory, "spring:mandatory")],
            ),
            tx_node(
                "handler#db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "orders")],
            ),
            tx_node("handler#exit", "handler", IcfgNodeKind::NormalExit, vec![]),
        ],
        edges: vec![
            next("handler#entry", "handler#begin"),
            next("handler#begin", "handler#db"),
            next("handler#db", "handler#exit"),
        ],
        ..BusinessIcfg::default()
    };
    reconcile_transactions(&mut mandatory);
    assert!(
        mandatory
            .warnings
            .iter()
            .any(|warning| warning.contains("MANDATORY") && warning.contains("Violation")),
        "MANDATORY 缺少外层事务时必须报违例: {:?}",
        mandatory.warnings
    );
    assert_eq!(
        status_of(&mandatory, "handler#db", "orders"),
        Some(EffectStatus::RolledBack),
        "违例的 MANDATORY 作用域不能把写当成已提交"
    );
}

#[test]
fn sibling_branches_do_not_share_one_transaction_stack() {
    let mut icfg = BusinessIcfg {
        entry_id: "entry".into(),
        nodes: vec![
            tx_node("entry", "handler", IcfgNodeKind::Entry, vec![]),
            tx_node("branch", "handler", IcfgNodeKind::BranchHead, vec![]),
            tx_node(
                "left_begin",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![declarative(TxPropagation::Required, "tx:left")],
            ),
            tx_node(
                "left_db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "orders")],
            ),
            tx_node(
                "right_db",
                "handler",
                IcfgNodeKind::EffectPrim,
                vec![write(EffectKind::DbWrite, "audit_logs")],
            ),
            tx_node("left_exit", "handler", IcfgNodeKind::EarlyExit, vec![]),
            tx_node("right_exit", "handler", IcfgNodeKind::NormalExit, vec![]),
        ],
        edges: vec![
            next("entry", "branch"),
            IcfgEdge {
                src: "branch".into(),
                dst: "left_begin".into(),
                kind: IcfgEdgeKind::True,
                ..IcfgEdge::default()
            },
            next("left_begin", "left_db"),
            next("left_db", "left_exit"),
            IcfgEdge {
                src: "branch".into(),
                dst: "right_db".into(),
                kind: IcfgEdgeKind::False,
                ..IcfgEdge::default()
            },
            next("right_db", "right_exit"),
        ],
        ..BusinessIcfg::default()
    };
    if let Some(node) = icfg.nodes.iter_mut().find(|node| node.id == "left_exit") {
        node.http_status = Some(500);
        node.exception_type = Some("IllegalStateException".into());
    }
    reconcile_transactions(&mut icfg);

    assert_eq!(
        status_of(&icfg, "left_db", "orders"),
        Some(EffectStatus::RolledBack),
        "左分支异常必须回滚自己的写"
    );
    assert_eq!(
        status_of(&icfg, "right_db", "audit_logs"),
        Some(EffectStatus::Committed),
        "右分支无事务的写不能被兄弟分支回滚污染"
    );
}

#[test]
fn self_invocation_bypasses_transaction_proxy() {
    let mut graph = Graph::new();
    function(&mut graph, "OrderService::outer", 1, 30);
    function(&mut graph, "OrderService::inner", 10, 20);
    call_edge(&mut graph, "OrderService::outer", "OrderService::inner", 5);
    let facts = FlowFileFacts {
        raw_effects: vec![
            karta_model::RawEffect {
                fn_id: "OrderService::outer".into(),
                kind: EffectKind::TxBegin,
                resource: "spring:outer".into(),
                file: FILE.into(),
                line: 2,
                propagation: TxPropagation::Required,
                checked_exception_commits: true,
                auto_commit_on_return: true,
                ..karta_model::RawEffect::default()
            },
            karta_model::RawEffect {
                fn_id: "OrderService::inner".into(),
                kind: EffectKind::TxBegin,
                resource: "spring:inner".into(),
                file: FILE.into(),
                line: 12,
                propagation: TxPropagation::RequiresNew,
                checked_exception_commits: true,
                auto_commit_on_return: true,
                ..karta_model::RawEffect::default()
            },
            karta_model::RawEffect {
                fn_id: "OrderService::inner".into(),
                kind: EffectKind::DbWrite,
                resource: "audit_logs".into(),
                file: FILE.into(),
                line: 13,
                ..karta_model::RawEffect::default()
            },
        ],
        di_bindings: vec![DiBinding {
            interface: "OrderService".into(),
            implementation: "OrderService::inner".into(),
            qualifier: Some("self-invocation".into()),
            framework: "spring".into(),
            file: FILE.into(),
            line: 5,
            primary: false,
            self_invocation: true,
        }],
        ..FlowFileFacts::default()
    };
    set_facts(&mut graph, facts);
    let mut program = Program::default();
    program.add(
        "OrderService::outer",
        1,
        vec![
            (CfgNodeKind::EffectPrim, 2, "tx.begin"),
            (CfgNodeKind::CallSite, 5, "this.inner()"),
        ],
    );
    program = program.normal_exit("OrderService::outer");
    program.add(
        "OrderService::inner",
        10,
        vec![
            (CfgNodeKind::EffectPrim, 12, "tx.begin"),
            (CfgNodeKind::EffectPrim, 13, "jdbc.update"),
        ],
    );
    program = program.normal_exit("OrderService::inner");
    let mut icfg = build_expanded(
        &graph,
        program,
        "OrderService::outer",
        180,
        &["OrderService::inner"],
    );

    assert!(
        !icfg
            .nodes
            .iter()
            .flat_map(|node| node.effects.iter())
            .any(|effect| effect.resource == "spring:inner"),
        "同类自调用不能新开事务: {:#?}",
        icfg.nodes
    );
    assert!(
        icfg.warnings
            .iter()
            .any(|warning| warning.contains("self-invocation")),
        "自调用绕过代理必须留痕: {:?}",
        icfg.warnings
    );
    reconcile_transactions(&mut icfg);
    assert_eq!(
        status_of(&icfg, "OrderService::inner#n1", "audit_logs"),
        Some(EffectStatus::Committed),
        "自调用的写随外层事务正常返回提交"
    );
}

#[test]
fn proxied_call_keeps_declarative_transaction() {
    let mut graph = Graph::new();
    function(&mut graph, "OtherService::call", 1, 30);
    function(&mut graph, "OrderService::inner", 10, 20);
    call_edge(&mut graph, "OtherService::call", "OrderService::inner", 5);
    let facts = FlowFileFacts {
        raw_effects: vec![karta_model::RawEffect {
            fn_id: "OrderService::inner".into(),
            kind: EffectKind::TxBegin,
            resource: "spring:inner".into(),
            file: FILE.into(),
            line: 12,
            propagation: TxPropagation::RequiresNew,
            checked_exception_commits: true,
            auto_commit_on_return: true,
            ..karta_model::RawEffect::default()
        }],
        di_bindings: vec![DiBinding {
            interface: "OrderService".into(),
            implementation: "OrderService::inner".into(),
            qualifier: Some("self-invocation".into()),
            framework: "spring".into(),
            file: FILE.into(),
            line: 5,
            primary: false,
            self_invocation: true,
        }],
        ..FlowFileFacts::default()
    };
    set_facts(&mut graph, facts);
    let mut program = Program::default();
    program.add(
        "OtherService::call",
        1,
        vec![(CfgNodeKind::CallSite, 5, "orderService.inner()")],
    );
    program = program.normal_exit("OtherService::call");
    program.add(
        "OrderService::inner",
        10,
        vec![
            (CfgNodeKind::EffectPrim, 12, "tx.begin"),
            (CfgNodeKind::EffectPrim, 13, "jdbc.update"),
        ],
    );
    program = program.normal_exit("OrderService::inner");
    let icfg = build(&graph, program, "OtherService::call", 180);

    assert!(
        icfg.nodes
            .iter()
            .flat_map(|node| node.effects.iter())
            .any(|effect| effect.resource == "spring:inner"),
        "经代理调用的方法必须保留声明式事务"
    );
    assert!(
        !icfg
            .warnings
            .iter()
            .any(|warning| warning.contains("self-invocation")),
        "没有自调用证据时不应误删事务: {:?}",
        icfg.warnings
    );
}

#[test]
fn folded_utility_keeps_caller_continuation_reachable() {
    // 折叠纯工具不应让调用方后续节点变成孤立子图。
    let mut graph = Graph::new();
    function(&mut graph, "handler", 1, 20);
    function(&mut graph, "pure", 10, 14);
    call_edge(&mut graph, "handler", "pure", 3);
    let summary = CompactEffectSummary {
        symbol_id: 0,
        must_bits: 0,
        may_bits: 0,
        mutated_params: 0,
        tx_flags: 0,
        scc_id: 0,
        is_pure_utility: true,
        resource_range: (0, 0),
    };
    graph.set_flow_index(Some(FlowIndex {
        files: BTreeMap::new(),
        pipelines: BTreeMap::new(),
        effect_summary: EffectSummaryTable {
            summaries: BTreeMap::from([("pure".to_string(), summary)]),
            resource_pool: Vec::new(),
            resource_modalities: Vec::new(),
            resource_scopes: Vec::new(),
        },
    }));
    let mut program = Program::default();
    program.add(
        "handler",
        1,
        vec![
            (CfgNodeKind::CallSite, 3, "pure(x)"),
            (CfgNodeKind::ActionBlock, 4, "after"),
        ],
    );
    program = program.normal_exit("handler");
    program.add("pure", 10, vec![(CfgNodeKind::ActionBlock, 11, "glue")]);
    program = program.normal_exit("pure");
    let icfg = build(&graph, program, "handler", 180);

    assert!(
        icfg.edges
            .iter()
            .any(|edge| edge.src == "pure#folded" && edge.dst == "handler#n1"),
        "折叠摘要卡必须把控制权交回调用方后续节点: {:#?}",
        icfg.edges
    );
    let visible = reachable(&icfg);
    assert!(
        visible.contains("handler#n1") && visible.contains("handler#exit:normal"),
        "调用方后续节点必须可达: {visible:?}"
    );
}

#[test]
fn options_keep_defaults_compatible() {
    // 构建选项默认值不因回归修复而变化（WASM 与 Native 共用同一预算）。
    let options = IcfgBuildOptions::default();
    assert!(options.expanded_fn_ids.is_empty());
    assert_eq!(karta_analysis::flow::FlowOptions::default().max_nodes, 180);
}
