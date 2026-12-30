#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use karta_analysis::flow::FlowOptions;
use karta_analysis::{
    AnalysisMode, BusinessCfg, BusinessIcfg, CfgEdge, CfgEdgeKind, CfgExtractor,
    CfgExtractorRegistry, CfgNode, CfgNodeKind, EffectStatus, FlowEffect, FnCfgTarget,
    IcfgBuildOptions, IcfgEdge, IcfgEdgeKind, IcfgFragment, IcfgNode, IcfgNodeKind, LazyCfgCache,
    SourceReader, SourceSlice, build_business_icfg, reconcile_transactions,
};
use karta_index::SourceFile;
use karta_model::{
    Confidence, Edge, EdgeScope, EffectKind, EffectModality, FlowFileFacts, FlowIndex, Graph,
    Language, Node, NodeKind, Provenance, RawEffect, Relation, Result, SummarizedEffect,
    TxPropagation,
};
use karta_view::{BusinessFlowView, business_flow_view, outcome_projection};

fn function(graph: &mut Graph, name: &str, line: u32) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: name.into(),
        label: name.into(),
        kind: NodeKind::Function,
        file: "src/lib.rs".into(),
        line,
        end_line: line + 4,
        signature: Some(format!("fn {name}()")),
        language: Some("rust".into()),
    });
}

fn call(graph: &mut Graph, src: &str, dst: &str, line: u32) {
    graph.add_edge(Edge {
        src: src.into(),
        dst: dst.into(),
        relation: Relation::Calls,
        confidence: Confidence::Extracted,
        file: Some("src/lib.rs".into()),
        line,
        scope: EdgeScope::Production,
        provenance: Provenance::HeuristicAst,
    });
}

fn node(id: &str, kind: IcfgNodeKind, effects: Vec<FlowEffect>) -> IcfgNode {
    IcfgNode {
        id: id.into(),
        label: id.into(),
        kind,
        effects,
        ..IcfgNode::default()
    }
}

fn effect(kind: EffectKind, resource: &str) -> FlowEffect {
    FlowEffect {
        kind,
        resource: resource.into(),
        modality: EffectModality::Must,
        ..FlowEffect::default()
    }
}

#[test]
fn rollback_cancels_db_but_preserves_irreversible_event() {
    let mut icfg = BusinessIcfg {
        entry_id: "entry".into(),
        nodes: vec![
            node("entry", IcfgNodeKind::Entry, vec![]),
            node(
                "begin",
                IcfgNodeKind::EffectPrim,
                vec![effect(EffectKind::TxBegin, "tx")],
            ),
            node(
                "db",
                IcfgNodeKind::EffectPrim,
                vec![effect(EffectKind::DbWrite, "orders")],
            ),
            node(
                "event",
                IcfgNodeKind::EffectPrim,
                vec![effect(EffectKind::EventEmit, "orders.created")],
            ),
            node("early", IcfgNodeKind::EarlyExit, vec![]),
        ],
        edges: ["entry>begin", "begin>db", "db>event", "event>early"]
            .into_iter()
            .map(|pair| {
                let (src, dst) = pair.split_once('>').unwrap_or(("entry", "early"));
                IcfgEdge {
                    src: src.into(),
                    dst: dst.into(),
                    kind: IcfgEdgeKind::Next,
                    ..IcfgEdge::default()
                }
            })
            .collect(),
        ..BusinessIcfg::default()
    };
    reconcile_transactions(&mut icfg);
    let db = icfg.node("db").and_then(|node| node.effects.first());
    let event = icfg.node("event").and_then(|node| node.effects.first());
    assert_eq!(
        db.map(|effect| effect.status),
        Some(EffectStatus::RolledBack)
    );
    assert_eq!(
        event.map(|effect| effect.status),
        Some(EffectStatus::Committed)
    );
    assert!(event.is_some_and(|effect| effect.consistency_risk.is_some()));
    assert!(
        icfg.warnings
            .iter()
            .any(|warning| warning.contains("IrreversibleConsistencyRisk"))
    );
}

#[test]
fn return_edges_stay_in_their_own_call_context() {
    let mut exit_a = node("exit_a", IcfgNodeKind::NormalExit, vec![]);
    exit_a.http_status = Some(201);
    let mut exit_b = node("exit_b", IcfgNodeKind::NormalExit, vec![]);
    exit_b.http_status = Some(202);
    let mut shared_exit = node("shared_exit", IcfgNodeKind::NormalExit, vec![]);
    shared_exit.http_status = Some(200);
    let icfg = BusinessIcfg {
        entry_id: "entry".into(),
        nodes: vec![
            node("entry", IcfgNodeKind::Entry, vec![]),
            node("a_entry", IcfgNodeKind::Entry, vec![]),
            node("a_call", IcfgNodeKind::CallSite, vec![]),
            node("b_entry", IcfgNodeKind::Entry, vec![]),
            node("b_call", IcfgNodeKind::CallSite, vec![]),
            node("shared_entry", IcfgNodeKind::Entry, vec![]),
            shared_exit,
            exit_a,
            exit_b,
        ],
        edges: vec![
            IcfgEdge {
                src: "entry".into(),
                dst: "a_entry".into(),
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "entry".into(),
                dst: "b_entry".into(),
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "a_entry".into(),
                dst: "a_call".into(),
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "a_call".into(),
                dst: "shared_entry".into(),
                kind: IcfgEdgeKind::Call,
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "b_entry".into(),
                dst: "b_call".into(),
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "b_call".into(),
                dst: "shared_entry".into(),
                kind: IcfgEdgeKind::Call,
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "shared_entry".into(),
                dst: "shared_exit".into(),
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "shared_exit".into(),
                dst: "exit_a".into(),
                kind: IcfgEdgeKind::Return,
                converges_to: Some("a_call".into()),
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "shared_exit".into(),
                dst: "exit_b".into(),
                kind: IcfgEdgeKind::Return,
                converges_to: Some("b_call".into()),
                ..IcfgEdge::default()
            },
        ],
        ..BusinessIcfg::default()
    };
    let projection = outcome_projection(&icfg);
    let statuses: Vec<u16> = projection
        .outcomes
        .iter()
        .map(|row| row.http_status)
        .collect();
    assert_eq!(statuses, vec![201, 202]);
}

#[test]
fn cfg_cache_is_bounded_and_hash_keyed() {
    let cache = LazyCfgCache::new(2);
    cache.insert("a", "f", IcfgFragment::default());
    cache.insert("a", "g", IcfgFragment::default());
    assert!(cache.get("a", "f").is_some());
    cache.insert("b", "h", IcfgFragment::default());
    assert_eq!(cache.len(), 2);
    assert!(cache.get("a", "g").is_none());
    assert!(cache.get("different-hash", "f").is_none());
}

#[derive(Debug)]
struct Reader;

impl SourceReader for Reader {
    fn read_source(&self, rel_path: &str) -> Result<Option<SourceSlice>> {
        Ok(Some(SourceSlice {
            path: rel_path.into(),
            hash: "source-v1".into(),
            language: Language::Rust,
            source: "fn placeholder() {}".into(),
        }))
    }
}

#[derive(Debug)]
struct Extractor;

impl CfgExtractor for Extractor {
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
                let call = format!("{}#call", target.fn_id);
                let exit = format!("{}#exit:normal", target.fn_id);
                BusinessCfg {
                    fn_id: target.fn_id.clone(),
                    file: file.path.into(),
                    language: Language::Rust,
                    entry: entry.clone(),
                    nodes: vec![
                        CfgNode {
                            id: entry.clone(),
                            kind: CfgNodeKind::Entry,
                            label: target.name.clone(),
                            line: target.start_line,
                            ..CfgNode::default()
                        },
                        CfgNode {
                            id: call.clone(),
                            kind: CfgNodeKind::CallSite,
                            label: target.name.clone(),
                            line: target.start_line + 1,
                            ..CfgNode::default()
                        },
                        CfgNode {
                            id: exit.clone(),
                            kind: CfgNodeKind::NormalExit,
                            label: "200 OK".into(),
                            line: target.end_line,
                            ..CfgNode::default()
                        },
                    ],
                    edges: vec![
                        CfgEdge {
                            id: format!("{}#e0", target.fn_id),
                            src: entry,
                            dst: call.clone(),
                            kind: CfgEdgeKind::Sequential,
                            is_back_edge: false,
                        },
                        CfgEdge {
                            id: format!("{}#e1", target.fn_id),
                            src: call,
                            dst: exit.clone(),
                            kind: CfgEdgeKind::Sequential,
                            is_back_edge: false,
                        },
                    ],
                    normal_exit: Some(exit),
                    ..BusinessCfg::empty(target.fn_id.clone(), file.path, Language::Rust)
                }
            })
            .collect())
    }
}

fn deep_graph() -> Graph {
    let mut graph = Graph::new();
    for (index, name) in ["f0", "f1", "f2", "f3"].into_iter().enumerate() {
        function(&mut graph, name, index as u32 * 10 + 1);
    }
    call(&mut graph, "f0", "f1", 2);
    call(&mut graph, "f1", "f2", 12);
    call(&mut graph, "f2", "f3", 22);
    let facts = FlowFileFacts {
        raw_effects: vec![RawEffect {
            fn_id: "f3".into(),
            kind: EffectKind::DbWrite,
            resource: "audit_logs".into(),
            file: "src/lib.rs".into(),
            line: 32,
            ..RawEffect::default()
        }],
        ..FlowFileFacts::default()
    };
    let flow = FlowIndex::build(&graph, BTreeMap::from([("src/lib.rs".into(), facts)]));
    graph.set_flow_index(Some(flow));
    graph
}

#[test]
fn depth_truncation_pastes_deep_effect_summary() {
    let graph = deep_graph();
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(Extractor));
    let options = IcfgBuildOptions {
        flow: FlowOptions {
            max_depth: 2,
            ..FlowOptions::default()
        },
        expanded_fn_ids: std::collections::BTreeSet::from(["f1".to_string(), "f2".to_string()]),
    };
    let icfg = build_business_icfg(
        &graph,
        "f0",
        &options,
        &registry,
        &Reader,
        &LazyCfgCache::default(),
    );
    assert!(icfg.truncated);
    let boundary = icfg
        .nodes
        .iter()
        .find(|node| node.fn_id.as_deref() == Some("f2") && node.kind == IcfgNodeKind::Truncated);
    assert!(
        boundary.is_some_and(|node| {
            node.effects
                .iter()
                .any(|effect| effect.kind == EffectKind::DbWrite && effect.resource == "audit_logs")
        }),
        "第 2 层边界必须携带第 4 层写表摘要"
    );
}

#[test]
fn degraded_view_keeps_summary_effects_and_upgrade_hint() {
    let graph = deep_graph();
    let view: BusinessFlowView =
        business_flow_view(&graph, Some(&"f0".into()), &FlowOptions::default());
    assert_eq!(view.analysis_mode, AnalysisMode::DegradedSummaryOnly);
    assert!(view.upgrade_hint.is_some());
    assert!(view.icfg_nodes.iter().any(|node| {
        node.fn_id.as_deref() == Some("f0")
            && node
                .effects
                .iter()
                .any(|effect| effect.resource == "audit_logs")
    }));
}

#[test]
fn summarized_effect_conversion_is_lossless() {
    let summary = SummarizedEffect {
        kind: EffectKind::CacheWrite,
        resource: "user:42".into(),
        modality: EffectModality::May,
        scope: karta_model::StateScope::Unknown,
    };
    let effect = FlowEffect::from_summary(&summary);
    assert_eq!(effect.kind, summary.kind);
    assert_eq!(effect.resource, summary.resource);
    assert_eq!(effect.modality, summary.modality);
}

// ---------------------------------------------------------------------------
// Spring 声明式事务:受检异常默认提交、rollbackFor/noRollbackFor 覆盖、正常返回提交
// ---------------------------------------------------------------------------

/// 声明式事务(TxBegin)的默认策略:正常返回由代理提交,受检异常不回滚。
fn declarative_tx(rollback_for: &[&str], no_rollback_for: &[&str]) -> FlowEffect {
    FlowEffect {
        kind: EffectKind::TxBegin,
        resource: "spring:tx".into(),
        modality: EffectModality::Must,
        propagation: TxPropagation::Required,
        rollback_for: rollback_for
            .iter()
            .map(|value| (*value).to_string())
            .collect(),
        no_rollback_for: no_rollback_for
            .iter()
            .map(|value| (*value).to_string())
            .collect(),
        checked_exception_commits: true,
        auto_commit_on_return: true,
        ..FlowEffect::default()
    }
}

/// entry → begin → db → exit 的最小事务路径。
fn tx_icfg(begin: FlowEffect, exit_kind: IcfgNodeKind, exception: Option<&str>) -> BusinessIcfg {
    let mut exit = node("exit", exit_kind, vec![]);
    exit.exception_type = exception.map(str::to_string);
    BusinessIcfg {
        entry_id: "entry".into(),
        nodes: vec![
            node("entry", IcfgNodeKind::Entry, vec![]),
            node("begin", IcfgNodeKind::EffectPrim, vec![begin]),
            node(
                "db",
                IcfgNodeKind::EffectPrim,
                vec![effect(EffectKind::DbWrite, "orders")],
            ),
            exit,
        ],
        edges: ["entry>begin", "begin>db", "db>exit"]
            .into_iter()
            .map(|pair| {
                let (src, dst) = pair.split_once('>').unwrap_or(("entry", "exit"));
                IcfgEdge {
                    src: src.into(),
                    dst: dst.into(),
                    kind: IcfgEdgeKind::Next,
                    ..IcfgEdge::default()
                }
            })
            .collect(),
        ..BusinessIcfg::default()
    }
}

/// 全局结算后的 (状态, 一致性预警)。
fn settled_db(icfg: &BusinessIcfg) -> Option<(EffectStatus, Option<String>)> {
    icfg.node("db")
        .and_then(|node| node.effects.first())
        .map(|effect| (effect.status, effect.consistency_risk.clone()))
}

/// 单路径重放后的 (状态, 一致性预警)。
fn projected_db(icfg: &BusinessIcfg) -> Option<(EffectStatus, Option<String>)> {
    outcome_projection(icfg)
        .outcomes
        .iter()
        .flat_map(|row| row.effects.iter())
        .find(|effect| effect.kind == EffectKind::DbWrite)
        .map(|effect| (effect.status, effect.consistency_risk.clone()))
}

#[test]
fn spring_declarative_transaction_commits_on_normal_return() {
    let mut icfg = tx_icfg(declarative_tx(&[], &[]), IcfgNodeKind::NormalExit, None);
    reconcile_transactions(&mut icfg);
    assert_eq!(settled_db(&icfg), Some((EffectStatus::Committed, None)));
    assert_eq!(projected_db(&icfg), Some((EffectStatus::Committed, None)));
    assert!(
        !icfg
            .warnings
            .iter()
            .any(|warning| warning.contains("IrreversibleConsistencyRisk")),
        "正常提交不应有风险告警: {:?}",
        icfg.warnings
    );
}

#[test]
fn spring_checked_exception_commits_with_consistency_risk() {
    for (exit_kind, error) in [
        (IcfgNodeKind::ExceptionExit, "IOException"),
        (IcfgNodeKind::ExceptionExit, "Exception"),
        (IcfgNodeKind::EarlyExit, "java.io.IOException"),
    ] {
        let mut icfg = tx_icfg(declarative_tx(&[], &[]), exit_kind, Some(error));
        reconcile_transactions(&mut icfg);
        let (status, risk) = settled_db(&icfg).unwrap_or_else(|| panic!("missing db effect"));
        assert_eq!(status, EffectStatus::Committed, "{exit_kind:?} {error}");
        let risk = risk.unwrap_or_else(|| panic!("{error} 缺少一致性预警"));
        assert!(
            risk.contains("SpringCheckedException"),
            "风险文案应点名 Spring 语义: {risk}"
        );
        assert!(
            icfg.warnings
                .iter()
                .any(|warning| warning.contains("SpringCheckedException")),
            "{error} 应有全局告警: {:?}",
            icfg.warnings
        );
        assert_eq!(
            projected_db(&icfg),
            Some((EffectStatus::Committed, Some(risk))),
            "{exit_kind:?} {error} 路径重放应与全局结算一致"
        );
    }
}

#[test]
fn spring_rollback_for_overrides_checked_exception_default() {
    for rule in [
        "IOException",
        "Exception",
        "Throwable",
        "java.io.IOException",
    ] {
        let mut icfg = tx_icfg(
            declarative_tx(&[rule], &[]),
            IcfgNodeKind::ExceptionExit,
            Some("IOException"),
        );
        reconcile_transactions(&mut icfg);
        assert_eq!(
            settled_db(&icfg).map(|(status, _)| status),
            Some(EffectStatus::RolledBack),
            "rollbackFor={rule} 应回滚"
        );
        assert_eq!(
            projected_db(&icfg).map(|(status, _)| status),
            Some(EffectStatus::RolledBack),
            "rollbackFor={rule} 路径重放应回滚"
        );
    }
}

#[test]
fn spring_no_rollback_for_commits_without_risk() {
    let mut icfg = tx_icfg(
        declarative_tx(&[], &["IOException"]),
        IcfgNodeKind::ExceptionExit,
        Some("IOException"),
    );
    reconcile_transactions(&mut icfg);
    assert_eq!(settled_db(&icfg), Some((EffectStatus::Committed, None)));
    assert_eq!(projected_db(&icfg), Some((EffectStatus::Committed, None)));
}

#[test]
fn spring_unchecked_exception_still_rolls_back() {
    for error in [
        "IllegalStateException",
        "NullPointerException",
        "OutOfMemoryError",
        "panic",
    ] {
        let mut icfg = tx_icfg(
            declarative_tx(&[], &[]),
            IcfgNodeKind::ExceptionExit,
            Some(error),
        );
        reconcile_transactions(&mut icfg);
        assert_eq!(
            settled_db(&icfg).map(|(status, _)| status),
            Some(EffectStatus::RolledBack),
            "{error} 应回滚"
        );
        assert_eq!(
            projected_db(&icfg).map(|(status, _)| status),
            Some(EffectStatus::RolledBack),
            "{error} 路径重放应回滚"
        );
    }
    // 未识别类型的异常出口同样保守回滚。
    let mut icfg = tx_icfg(declarative_tx(&[], &[]), IcfgNodeKind::ExceptionExit, None);
    reconcile_transactions(&mut icfg);
    assert_eq!(
        settled_db(&icfg).map(|(status, _)| status),
        Some(EffectStatus::RolledBack)
    );
}

#[test]
fn explicit_transaction_without_commit_still_rolls_back() {
    let mut icfg = tx_icfg(
        effect(EffectKind::TxBegin, "pool"),
        IcfgNodeKind::NormalExit,
        None,
    );
    reconcile_transactions(&mut icfg);
    assert_eq!(
        settled_db(&icfg),
        Some((EffectStatus::RolledBack, None)),
        "显式事务(sqlx/Gin/SQLAlchemy)未提交仍按作用域回滚"
    );
    assert_eq!(
        projected_db(&icfg).map(|(status, _)| status),
        Some(EffectStatus::RolledBack)
    );
}

#[test]
fn successful_early_return_is_not_a_failure_outcome() {
    let mut ok = node("ok", IcfgNodeKind::EarlyExit, vec![]);
    ok.http_status = Some(200);
    let mut unauthorized = node("401", IcfgNodeKind::EarlyExit, vec![]);
    unauthorized.http_status = Some(401);
    let icfg = BusinessIcfg {
        entry_id: "entry".into(),
        nodes: vec![
            node("entry", IcfgNodeKind::Entry, vec![]),
            node("auth", IcfgNodeKind::BranchHead, vec![]),
            ok,
            unauthorized,
        ],
        edges: vec![
            IcfgEdge {
                src: "entry".into(),
                dst: "auth".into(),
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "auth".into(),
                dst: "ok".into(),
                kind: IcfgEdgeKind::True,
                label: Some("authorized".into()),
                ..IcfgEdge::default()
            },
            IcfgEdge {
                src: "auth".into(),
                dst: "401".into(),
                kind: IcfgEdgeKind::False,
                label: Some("!authorized".into()),
                ..IcfgEdge::default()
            },
        ],
        ..BusinessIcfg::default()
    };
    let projection = outcome_projection(&icfg);
    let ok = projection
        .outcomes
        .iter()
        .find(|row| row.http_status == 200)
        .unwrap_or_else(|| panic!("missing 200 outcome"));
    assert!(!ok.is_early_exit, "2xx 提前返回是正常终态");
    assert!(ok.early_exit_anchor.is_none(), "正常终态不挂红色早退锚点");
    let unauthorized = projection
        .outcomes
        .iter()
        .find(|row| row.http_status == 401)
        .unwrap_or_else(|| panic!("missing 401 outcome"));
    assert!(unauthorized.is_early_exit, "4xx 早退仍是失败终态");
}

// ---------------------------------------------------------------------------
// Go 风格 `c.JSON(409, …)` + 裸 `return`:终态状态码从响应调用继承
// ---------------------------------------------------------------------------

/// Go 风格 CFG:响应调用(带状态码)后接裸 `return`。
#[derive(Debug)]
struct ResponseReturnExtractor;

impl CfgExtractor for ResponseReturnExtractor {
    fn language(&self) -> Language {
        Language::Go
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
                let json = format!("{}#json", target.fn_id);
                let ret = format!("{}#ret", target.fn_id);
                BusinessCfg {
                    fn_id: target.fn_id.clone(),
                    file: file.path.into(),
                    language: Language::Go,
                    entry: entry.clone(),
                    nodes: vec![
                        CfgNode {
                            id: entry.clone(),
                            kind: CfgNodeKind::Entry,
                            label: target.name.clone(),
                            line: target.start_line,
                            ..CfgNode::default()
                        },
                        CfgNode {
                            id: json.clone(),
                            kind: CfgNodeKind::CallSite,
                            label: "c.JSON(409, gin.H{})".into(),
                            line: target.start_line + 1,
                            ..CfgNode::default()
                        },
                        CfgNode {
                            id: ret.clone(),
                            kind: CfgNodeKind::EarlyExit,
                            label: "return".into(),
                            line: target.start_line + 2,
                            ..CfgNode::default()
                        },
                    ],
                    edges: vec![
                        CfgEdge {
                            id: format!("{}#e0", target.fn_id),
                            src: entry,
                            dst: json.clone(),
                            kind: CfgEdgeKind::Sequential,
                            is_back_edge: false,
                        },
                        CfgEdge {
                            id: format!("{}#e1", target.fn_id),
                            src: json,
                            dst: ret.clone(),
                            kind: CfgEdgeKind::Sequential,
                            is_back_edge: false,
                        },
                    ],
                    normal_exit: None,
                    ..BusinessCfg::empty(target.fn_id.clone(), file.path, Language::Go)
                }
            })
            .collect())
    }
}

struct GoReader;

impl SourceReader for GoReader {
    fn read_source(&self, rel_path: &str) -> Result<Option<SourceSlice>> {
        Ok(Some(SourceSlice {
            path: rel_path.into(),
            hash: "go-source-v1".into(),
            language: Language::Go,
            source: "func handler() {}".into(),
        }))
    }
}

#[test]
fn bare_return_after_response_call_inherits_status() {
    let mut graph = Graph::new();
    function(&mut graph, "handler", 1);
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(ResponseReturnExtractor));
    let icfg = build_business_icfg(
        &graph,
        "handler",
        &IcfgBuildOptions::default(),
        &registry,
        &GoReader,
        &LazyCfgCache::default(),
    );
    let ret = icfg
        .nodes
        .iter()
        .find(|node| node.kind == IcfgNodeKind::EarlyExit)
        .unwrap_or_else(|| panic!("missing early exit: {:#?}", icfg.nodes));
    assert_eq!(
        ret.http_status,
        Some(409),
        "裸 return 应继承前驱 c.JSON(409) 的状态"
    );
    let projection = outcome_projection(&icfg);
    let row = projection
        .outcomes
        .iter()
        .find(|row| row.http_status == 409)
        .unwrap_or_else(|| panic!("missing 409 outcome: {:#?}", projection.outcomes));
    assert!(row.is_early_exit, "409 终态应标记为失败早退");
}

/// 按顺序把节点串成单链 ICFG。
fn chain_icfg(nodes: Vec<IcfgNode>) -> BusinessIcfg {
    let edges = nodes
        .windows(2)
        .map(|pair| IcfgEdge {
            src: pair[0].id.clone(),
            dst: pair[1].id.clone(),
            ..IcfgEdge::default()
        })
        .collect();
    BusinessIcfg {
        entry_id: nodes
            .first()
            .map(|node| node.id.clone())
            .unwrap_or_default(),
        nodes,
        edges,
        ..BusinessIcfg::default()
    }
}

fn status_of(icfg: &BusinessIcfg, id: &str) -> Option<EffectStatus> {
    icfg.node(id)
        .and_then(|node| node.effects.first())
        .map(|effect| effect.status)
}

#[test]
fn savepoint_rollback_keeps_outer_writes_then_commits() {
    let mut icfg = chain_icfg(vec![
        node("entry", IcfgNodeKind::Entry, vec![]),
        node(
            "begin",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::TxBegin, "pool")],
        ),
        node(
            "outer_db",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::DbWrite, "orders")],
        ),
        node(
            "savepoint",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::TxSavepoint, "sp")],
        ),
        node(
            "inner_db",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::DbWrite, "audit_logs")],
        ),
        node(
            "rollback",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::TxRollback, "sp")],
        ),
        node(
            "commit",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::TxCommit, "pool")],
        ),
        node("exit", IcfgNodeKind::NormalExit, vec![]),
    ]);
    reconcile_transactions(&mut icfg);
    assert_eq!(
        status_of(&icfg, "inner_db"),
        Some(EffectStatus::RolledBack),
        "保存点回滚抵消内层写"
    );
    assert_eq!(
        status_of(&icfg, "outer_db"),
        Some(EffectStatus::Committed),
        "外层提交保留保存点之前的写"
    );
    // 路径重放同样:外层写提交、保存点内写回滚(`row.effects` 已排序,按资源名定位)。
    let projection = outcome_projection(&icfg);
    let projected = |resource: &str| {
        projection
            .outcomes
            .iter()
            .flat_map(|row| row.effects.iter())
            .find(|effect| effect.kind == EffectKind::DbWrite && effect.resource == resource)
            .map(|effect| effect.status)
    };
    assert_eq!(projected("orders"), Some(EffectStatus::Committed));
    assert_eq!(projected("audit_logs"), Some(EffectStatus::RolledBack));
}

#[test]
fn nested_required_transaction_joins_outer_commit() {
    // 内层 REQUIRED 加入外层声明式事务:两条写都随外层正常返回提交。
    let mut icfg = chain_icfg(vec![
        node("entry", IcfgNodeKind::Entry, vec![]),
        node(
            "outer",
            IcfgNodeKind::EffectPrim,
            vec![declarative_tx(&[], &[])],
        ),
        node(
            "outer_db",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::DbWrite, "orders")],
        ),
        node(
            "inner",
            IcfgNodeKind::EffectPrim,
            vec![declarative_tx(&[], &[])],
        ),
        node(
            "inner_db",
            IcfgNodeKind::EffectPrim,
            vec![effect(EffectKind::DbWrite, "audit_logs")],
        ),
        node("exit", IcfgNodeKind::NormalExit, vec![]),
    ]);
    reconcile_transactions(&mut icfg);
    assert_eq!(status_of(&icfg, "outer_db"), Some(EffectStatus::Committed));
    assert_eq!(status_of(&icfg, "inner_db"), Some(EffectStatus::Committed));
}

// ---------------------------------------------------------------------------
// 端到端:artifacts 产出的 RawEffect 策略 → FlowEffect → ICFG 路径结算
// ---------------------------------------------------------------------------

/// 线性 CFG:entry(1) → a(2) → b(3) → normal exit(5)。
#[derive(Debug)]
struct LinearExtractor;

impl CfgExtractor for LinearExtractor {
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
                let id = |suffix: &str| format!("{}#{suffix}", target.fn_id);
                let exit = id("exit:normal");
                BusinessCfg {
                    fn_id: target.fn_id.clone(),
                    file: file.path.into(),
                    language: Language::Java,
                    entry: id("entry"),
                    nodes: vec![
                        CfgNode {
                            id: id("entry"),
                            kind: CfgNodeKind::Entry,
                            label: target.name.clone(),
                            line: 1,
                            ..CfgNode::default()
                        },
                        CfgNode {
                            id: id("a"),
                            kind: CfgNodeKind::ActionBlock,
                            label: "begin".into(),
                            line: 2,
                            ..CfgNode::default()
                        },
                        CfgNode {
                            id: id("b"),
                            kind: CfgNodeKind::ActionBlock,
                            label: "flush".into(),
                            line: 3,
                            ..CfgNode::default()
                        },
                        CfgNode {
                            id: exit.clone(),
                            kind: CfgNodeKind::NormalExit,
                            label: "200 OK".into(),
                            line: 5,
                            ..CfgNode::default()
                        },
                    ],
                    edges: vec![
                        CfgEdge {
                            id: id("e0"),
                            src: id("entry"),
                            dst: id("a"),
                            kind: CfgEdgeKind::Sequential,
                            is_back_edge: false,
                        },
                        CfgEdge {
                            id: id("e1"),
                            src: id("a"),
                            dst: id("b"),
                            kind: CfgEdgeKind::Sequential,
                            is_back_edge: false,
                        },
                        CfgEdge {
                            id: id("e2"),
                            src: id("b"),
                            dst: exit.clone(),
                            kind: CfgEdgeKind::Sequential,
                            is_back_edge: false,
                        },
                    ],
                    normal_exit: Some(exit),
                    ..BusinessCfg::empty(target.fn_id.clone(), file.path, Language::Java)
                }
            })
            .collect())
    }
}

struct JavaReader;

impl SourceReader for JavaReader {
    fn read_source(&self, rel_path: &str) -> Result<Option<SourceSlice>> {
        Ok(Some(SourceSlice {
            path: rel_path.into(),
            hash: "java-source-v1".into(),
            language: Language::Java,
            source: "class OrderService { void create() {} }".into(),
        }))
    }
}

#[test]
fn declarative_policy_flows_from_raw_effect_into_outcomes() {
    let mut graph = Graph::new();
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: "OrderService::create".into(),
        label: "create".into(),
        kind: NodeKind::Method,
        file: "src/OrderService.java".into(),
        line: 1,
        end_line: 5,
        signature: Some(
            "@Transactional(rollbackFor = IOException.class) void create() throws IOException"
                .into(),
        ),
        language: Some("java".into()),
    });
    let facts = FlowFileFacts {
        raw_effects: vec![
            RawEffect {
                fn_id: "OrderService::create".into(),
                kind: EffectKind::TxBegin,
                resource: "spring:@Transactional".into(),
                file: "src/OrderService.java".into(),
                line: 2,
                propagation: TxPropagation::Required,
                checked_exception_commits: true,
                auto_commit_on_return: true,
                ..RawEffect::default()
            },
            RawEffect {
                fn_id: "OrderService::create".into(),
                kind: EffectKind::DbWrite,
                resource: "orders".into(),
                file: "src/OrderService.java".into(),
                line: 3,
                ..RawEffect::default()
            },
        ],
        ..FlowFileFacts::default()
    };
    let flow = FlowIndex::build(
        &graph,
        BTreeMap::from([("src/OrderService.java".into(), facts)]),
    );
    graph.set_flow_index(Some(flow));
    let mut registry = CfgExtractorRegistry::new();
    registry.register(Box::new(LinearExtractor));
    let icfg = build_business_icfg(
        &graph,
        "OrderService::create",
        &IcfgBuildOptions::default(),
        &registry,
        &JavaReader,
        &LazyCfgCache::default(),
    );
    // 策略随 FlowEffect::from_raw 一起进入 ICFG 节点。
    let begin = icfg
        .nodes
        .iter()
        .flat_map(|node| node.effects.iter())
        .find(|effect| effect.kind == EffectKind::TxBegin)
        .unwrap_or_else(|| panic!("missing tx begin: {:#?}", icfg.nodes));
    assert!(begin.checked_exception_commits);
    assert!(begin.auto_commit_on_return);
    assert_eq!(begin.propagation, TxPropagation::Required);
    // 正常返回:声明式事务由代理提交,DB 写不能停在 Pending/RolledBack。
    let projection = outcome_projection(&icfg);
    let write = projection
        .outcomes
        .iter()
        .flat_map(|row| row.effects.iter())
        .find(|effect| effect.kind == EffectKind::DbWrite)
        .unwrap_or_else(|| panic!("missing db write: {:#?}", projection.outcomes));
    assert_eq!(write.status, EffectStatus::Committed);
}
