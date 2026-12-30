#![forbid(unsafe_code)]

//! R2-H2 的 CFG 回归：异常、普通早退与正常流进入 `finally` 时必须保持
//! 各自的边型；另用公开 ICFG API 验证正常调用返回不会落入异常 `finally`。

use karta_analysis::{
    BranchSemantic, BusinessCfg, CfgBuilder, CfgEdgeKind, CfgExtractor, CfgExtractorRegistry,
    CfgNode, CfgOutline, CfgTry, FnCfgTarget, IcfgBuildOptions, IcfgEdgeKind, LazyCfgCache,
    SourceReader, SourceSlice, build_business_icfg,
};
use karta_index::SourceFile;
use karta_model::{
    Confidence, Edge, EdgeScope, Graph, Language, Node, NodeKind, Provenance, Relation, Result,
};
use karta_view::outcome_projection;

const FILE: &str = "src/Handler.java";
const HANDLER: &str = "handler";
const HELPER: &str = "helper";

fn build_cfg(fn_id: &str, outline: &CfgOutline) -> BusinessCfg {
    CfgBuilder::new(fn_id, FILE, Language::Java, (1, 20)).build(outline)
}

fn labeled<'a>(cfg: &'a BusinessCfg, label: &str) -> &'a CfgNode {
    cfg.nodes
        .iter()
        .find(|node| node.label == label)
        .unwrap_or_else(|| panic!("missing node labeled {label}: {:#?}", cfg.nodes))
}

#[test]
fn normal_flow_and_uncaught_exception_use_distinct_finally_copies() {
    let outline = CfgOutline::try_region(
        CfgTry::new(2, "", CfgOutline::call(3, "helper()", Some(HELPER.into())))
            .with_finally(CfgOutline::call(4, "cleanup()", Some("cleanup".into()))),
    );
    let cfg = build_cfg(HANDLER, &outline);
    let helper = labeled(&cfg, "helper()");
    let cleanups: Vec<&CfgNode> = cfg
        .nodes
        .iter()
        .filter(|node| node.label == "cleanup()")
        .collect();
    assert_eq!(
        cleanups.len(),
        2,
        "normal and exceptional flows need separate finally copies"
    );

    let normal_edge = cfg
        .outgoing(&helper.id)
        .find(|edge| edge.kind == CfgEdgeKind::Sequential)
        .expect("normal helper completion must have a Sequential edge");
    let exception_edge = cfg
        .outgoing(&helper.id)
        .find(|edge| edge.kind == CfgEdgeKind::Exception)
        .expect("uncaught helper failure must have an Exception edge");
    assert_ne!(
        normal_edge.dst, exception_edge.dst,
        "normal completion must not reuse the exceptional finally"
    );

    let normal_finally = cfg.node(&normal_edge.dst).expect("missing normal finally");
    let exception_finally = cfg
        .node(&exception_edge.dst)
        .expect("missing exceptional finally");
    assert_eq!(normal_finally.label, "cleanup()");
    assert_eq!(exception_finally.label, "cleanup()");

    let normal_exit = cfg.normal_exit.as_deref().expect("missing normal exit");
    assert!(
        cfg.outgoing(&normal_finally.id)
            .any(|edge| { edge.dst == normal_exit && edge.kind == CfgEdgeKind::Sequential })
    );
    let exception_exit = cfg
        .exception_exit
        .as_deref()
        .expect("missing exception exit");
    assert!(
        cfg.outgoing(&exception_finally.id)
            .any(|edge| { edge.dst == exception_exit && edge.kind == CfgEdgeKind::Exception })
    );
    assert!(
        cfg.outgoing(&normal_finally.id)
            .all(|edge| edge.dst != exception_exit),
        "the normal finally must not manufacture a 500 exit"
    );
    assert_eq!(
        cfg.outgoing(&helper.id)
            .filter(|edge| edge.kind == CfgEdgeKind::Sequential)
            .count(),
        1,
        "wire_calls must see exactly one normal return target"
    );
}

#[test]
fn early_exit_runs_finally_sequentially_and_only_post_finally_exit_is_terminal() {
    let outline = CfgOutline::try_region(
        CfgTry::new(
            2,
            "",
            CfgOutline::branch(
                BranchSemantic::Guard,
                3,
                "!ok",
                CfgOutline::early_exit(3, "return 401", false),
            ),
        )
        .with_finally(CfgOutline::call(4, "cleanup()", Some("cleanup".into()))),
    );
    let cfg = build_cfg(HANDLER, &outline);
    let exits: Vec<&CfgNode> = cfg
        .nodes
        .iter()
        .filter(|node| node.label == "return 401")
        .collect();
    assert_eq!(exits.len(), 2, "finally must reify the original return");

    let pre_finally = exits
        .iter()
        .find(|node| cfg.outgoing(&node.id).next().is_some())
        .expect("missing pre-finally return");
    let post_finally = exits
        .iter()
        .find(|node| cfg.outgoing(&node.id).next().is_none())
        .expect("missing post-finally return terminal");
    let to_finally: Vec<_> = cfg.outgoing(&pre_finally.id).collect();
    assert_eq!(to_finally.len(), 1);
    assert_eq!(to_finally[0].kind, CfgEdgeKind::Sequential);
    let early_finally = cfg
        .node(&to_finally[0].dst)
        .expect("missing early-exit finally");
    assert_eq!(early_finally.label, "cleanup()");
    assert!(
        cfg.outgoing(&early_finally.id)
            .any(|edge| { edge.dst == post_finally.id && edge.kind == CfgEdgeKind::Sequential })
    );
    assert!(
        !cfg.terminals().iter().any(|node| node.id == pre_finally.id),
        "a pre-finally return is not a procedure terminal and must not return to a caller"
    );
    assert!(
        cfg.terminals()
            .iter()
            .any(|node| node.id == post_finally.id),
        "only the reified return after cleanup may terminate the procedure"
    );

    let normal_finally = cfg
        .nodes
        .iter()
        .find(|node| node.label == "cleanup()" && node.id != early_finally.id)
        .expect("missing normal finally");
    let branch = labeled(&cfg, "!ok");
    assert!(
        cfg.edges.iter().any(|edge| {
            edge.src == branch.id
                && edge.dst == normal_finally.id
                && edge.kind == CfgEdgeKind::BranchFalse
        }),
        "the normal !ok=false path must retain BranchFalse when entering finally"
    );
    let normal_exit = cfg.normal_exit.as_deref().expect("missing normal exit");
    assert!(
        cfg.outgoing(&normal_finally.id)
            .any(|edge| { edge.dst == normal_exit && edge.kind == CfgEdgeKind::Sequential })
    );
}

#[test]
fn explicit_uncaught_exception_uses_exception_edges_through_finally() {
    let outline = CfgOutline::try_region(
        CfgTry::new(
            2,
            "",
            CfgOutline::early_exit(3, "throw IllegalStateException", true),
        )
        .with_finally(CfgOutline::call(4, "cleanup()", Some("cleanup".into()))),
    );
    let cfg = build_cfg(HANDLER, &outline);
    let thrower = labeled(&cfg, "throw IllegalStateException");
    let cleanup = labeled(&cfg, "cleanup()");
    let exception_exit = cfg
        .exception_exit
        .as_deref()
        .expect("missing exception exit");

    assert!(
        cfg.outgoing(&thrower.id)
            .any(|edge| { edge.dst == cleanup.id && edge.kind == CfgEdgeKind::Exception })
    );
    assert!(
        cfg.outgoing(&cleanup.id)
            .any(|edge| { edge.dst == exception_exit && edge.kind == CfgEdgeKind::Exception })
    );
    assert!(
        cfg.outgoing(&thrower.id)
            .all(|edge| edge.kind != CfgEdgeKind::Sequential),
        "an exception must never look like normal completion to wire_calls"
    );
    assert!(cfg.normal_exit.is_none());
}

// ---------------------------------------------------------------------------
// 公开 ICFG API：正常 callee return 不得被接到异常 finally，从而捏造 500。
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct TryFinallyExtractor;

impl CfgExtractor for TryFinallyExtractor {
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
            .map(|target| {
                let outline = if target.fn_id == HANDLER {
                    CfgOutline::try_region(
                        CfgTry::new(2, "", CfgOutline::call(3, "helper()", Some(HELPER.into())))
                            .with_finally(CfgOutline::call(4, "cleanup()", Some("cleanup".into()))),
                    )
                } else {
                    CfgOutline::action(target.start_line, "helper work")
                };
                CfgBuilder::new(
                    target.fn_id.clone(),
                    file.path,
                    Language::Java,
                    (target.start_line, target.end_line),
                )
                .build(&outline)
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
            hash: "cfg-round2-v1".into(),
            language: Language::Java,
            source: "class Handler {}".into(),
        }))
    }
}

fn function(graph: &mut Graph, id: &str, line: u32, end_line: u32) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.into(),
        label: id.into(),
        kind: NodeKind::Function,
        file: FILE.into(),
        line,
        end_line,
        signature: None,
        language: Some("java".into()),
    });
}

#[test]
fn normal_callee_return_never_reaches_exception_finally_or_fake_500() {
    let mut graph = Graph::new();
    function(&mut graph, HANDLER, 1, 6);
    function(&mut graph, HELPER, 10, 12);
    graph.add_edge(Edge {
        src: HANDLER.into(),
        dst: HELPER.into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some(FILE.into()),
        line: 3,
        scope: EdgeScope::Production,
        provenance: Provenance::HeuristicAst,
    });
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(TryFinallyExtractor));
    let icfg = build_business_icfg(
        &graph,
        HANDLER,
        &IcfgBuildOptions {
            expanded_fn_ids: std::collections::BTreeSet::from([HELPER.to_string()]),
            ..IcfgBuildOptions::default()
        },
        &registry,
        &Reader,
        &LazyCfgCache::default(),
    );

    let cleanups: Vec<_> = icfg
        .nodes
        .iter()
        .filter(|node| node.fn_id.as_deref() == Some(HANDLER) && node.label == "cleanup()")
        .collect();
    assert_eq!(cleanups.len(), 2);
    let normal_finally = cleanups
        .iter()
        .find(|node| {
            icfg.edges.iter().any(|edge| {
                edge.src == node.id
                    && edge.dst == format!("{HANDLER}#exit:normal")
                    && edge.kind == IcfgEdgeKind::Next
            })
        })
        .expect("missing normal finally in ICFG");
    let exception_finally = cleanups
        .iter()
        .find(|node| {
            icfg.edges.iter().any(|edge| {
                edge.src == node.id
                    && edge.dst == format!("{HANDLER}#exit:exception")
                    && edge.kind == IcfgEdgeKind::Exception
            })
        })
        .expect("missing exceptional finally in ICFG");

    let helper_exit = format!("{HELPER}#exit:normal");
    let return_targets: Vec<&str> = icfg
        .edges
        .iter()
        .filter(|edge| edge.src == helper_exit && edge.kind == IcfgEdgeKind::Return)
        .map(|edge| edge.dst.as_str())
        .collect();
    assert_eq!(
        return_targets,
        vec![normal_finally.id.as_str()],
        "a normal callee return must have only the normal finally as its target"
    );
    assert!(!return_targets.contains(&exception_finally.id.as_str()));

    let projection = outcome_projection(&icfg);
    let failures: Vec<_> = projection
        .outcomes
        .iter()
        .filter(|row| row.http_status == 500)
        .collect();
    assert!(
        !failures.is_empty(),
        "the genuine uncaught-exception path should remain visible"
    );
    for failure in failures {
        assert!(
            !failure.path_node_ids.contains(&helper_exit),
            "a 500 reached after helper's normal return is spurious: {failure:#?}"
        );
        assert!(failure.path_node_ids.contains(&exception_finally.id));
        assert!(!failure.path_node_ids.contains(&normal_finally.id));
    }
}
