//! Phase 2 离线领域归属评测：L0→L6、MoJoFM、c2c、ARI 与误剥离率。
//!
//! 所有夹具均为确定性的内存图，不访问外网、不执行仓库脚本。共享底座指标同时
//! 提供含 Dock 与剔除 Dock 两种口径，缺失预测按 `missing` 计入误差。
//!
//! 夹具覆盖计划 Step 10 的三类基准：技术分层单体黄金对照（`layered_fixture`）、
//! 多语言混合 + 封装泄露（`multilang_leak_fixture`）与本仓 v2 自举声明域参照
//! （真实图门禁在 `karta-cli/tests/artifacts_self_bootstrap.rs`，这里只校验配置合约）。
//! 断言只看归属/角色/证据与指标单调性，不使用任何墙钟耗时阈值。

use std::collections::{BTreeMap, BTreeSet};

use karta_index::GraphFile;
use karta_model::{
    CochangePair, CochangeSnapshot, Confidence, Edge, EdgeScope, Graph, Node, NodeKind, Relation,
};
use karta_view::{
    ArchOptions, DomainAssignment, DomainBoundaryRole, DomainEngineOptions, DomainFile,
    DomainGovernanceView, DomainSignalKind, HierarchyTreeMode, TreemapMode, TreemapOptions,
    architecture_view, compress_full_assignments, compute_domains, compute_domains_with_spec,
    domain_alignment_view, human_patch, parse_arch_spec, preview_arch_patch,
    treemap_view_with_domains, v_measure_from_contingency,
};

#[derive(Debug, Clone)]
struct EvalMetrics {
    mojofm: f64,
    mojofm_without_shared: f64,
    c2c_33: f64,
    c2c_50: f64,
    c2c_66: f64,
    ari: f64,
}

#[derive(Debug)]
struct Fixture {
    graph: Graph,
    gold: BTreeMap<String, String>,
    high_fanin_core: BTreeSet<String>,
}

fn add_symbol(graph: &mut Graph, path: &str, label: &str, kind: NodeKind) -> String {
    if graph.node(&format!("file:{path}")).is_none() {
        let language = if path.ends_with(".ts") {
            "typescript"
        } else if path.ends_with(".go") {
            "go"
        } else {
            "rust"
        };
        graph.add_node(Node::file_with_meta(path, 100, Some(language)));
    }
    let id = format!("{path}::{label}");
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.clone(),
        label: label.into(),
        kind,
        file: path.into(),
        line: 10,
        end_line: 20,
        signature: Some(format!("{kind:?} {label}")),
        language: Some("rust".into()),
    });
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: format!("file:{path}"),
        dst: id.clone(),
        relation: Relation::Contains,
        confidence: Confidence::Extracted,
        file: Some(path.into()),
        line: 10,
    });
    id
}

fn add_edge(graph: &mut Graph, src: &str, dst: &str, relation: Relation, file: &str) {
    add_edge_scope(graph, src, dst, relation, file, EdgeScope::Production);
}

fn add_edge_scope(
    graph: &mut Graph,
    src: &str,
    dst: &str,
    relation: Relation,
    file: &str,
    scope: EdgeScope,
) {
    graph.add_edge(Edge {
        scope,
        provenance: Default::default(),
        src: src.into(),
        dst: dst.into(),
        relation,
        confidence: Confidence::Extracted,
        file: Some(file.into()),
        line: 15,
    });
}

fn layered_fixture(extended: bool) -> Fixture {
    let mut graph = Graph::new();
    let mut gold = BTreeMap::new();
    let mut ids = BTreeMap::new();
    for business in ["order", "inventory", "payment"] {
        for layer in ["controllers", "services", "repositories", "models"] {
            let path = format!("src/{layer}/{business}.rs");
            let kind = if layer == "models" {
                NodeKind::Struct
            } else {
                NodeKind::Function
            };
            let label = format!("{business}_{layer}");
            let id = add_symbol(&mut graph, &path, &label, kind);
            ids.insert((business, layer), id);
            gold.insert(path, business.into());
        }
        let controller_path = format!("src/controllers/{business}.rs");
        let endpoint = format!("endpoint:http:POST:/api/{business}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: endpoint.clone(),
            label: format!("POST /api/{business}"),
            kind: NodeKind::ApiEndpoint,
            file: controller_path.clone(),
            line: 3,
            end_line: 3,
            signature: None,
            language: Some("rust".into()),
        });
        add_edge(
            &mut graph,
            &endpoint,
            ids[&(business, "controllers")].as_str(),
            Relation::HandledBy,
            &controller_path,
        );
        let table = format!("table:{business}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: table.clone(),
            label: business.into(),
            kind: NodeKind::DbTable,
            file: "db/schema.sql".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: Some("sql".into()),
        });
        add_edge(
            &mut graph,
            ids[&(business, "repositories")].as_str(),
            &table,
            Relation::WritesTable,
            &format!("src/repositories/{business}.rs"),
        );
        for (src_layer, dst_layer, relation) in [
            ("controllers", "services", Relation::Calls),
            ("services", "repositories", Relation::Calls),
            ("controllers", "models", Relation::References),
            ("services", "models", Relation::References),
            ("repositories", "models", Relation::References),
        ] {
            add_edge(
                &mut graph,
                ids[&(business, src_layer)].as_str(),
                ids[&(business, dst_layer)].as_str(),
                relation,
                &format!("src/{src_layer}/{business}.rs"),
            );
        }
    }

    let logger = add_symbol(&mut graph, "src/logger.rs", "Logger", NodeKind::Function);
    gold.insert("src/logger.rs".into(), "infra".into());
    for business in ["order", "inventory", "payment"] {
        for layer in ["controllers", "services", "repositories"] {
            add_edge(
                &mut graph,
                ids[&(business, layer)].as_str(),
                &logger,
                Relation::Calls,
                &format!("src/{layer}/{business}.rs"),
            );
        }
    }
    let dto_path = "src/models/order_dto.rs";
    let dto = add_symbol(&mut graph, dto_path, "OrderDto", NodeKind::Struct);
    gold.insert(dto_path.into(), "shared_contract".into());
    for business in ["order", "inventory", "payment"] {
        add_edge_scope(
            &mut graph,
            ids[&(business, "controllers")].as_str(),
            &dto,
            Relation::References,
            &format!("src/controllers/{business}.rs"),
            EdgeScope::TypeOnly,
        );
    }
    // 高扇入不等于公共底座：Order 实体被 payment 跨界引用仍必须留在 order。
    add_edge(
        &mut graph,
        ids[&("payment", "services")].as_str(),
        ids[&("order", "models")].as_str(),
        Relation::References,
        "src/services/payment.rs",
    );
    let high_fanin_core = BTreeSet::from(["src/models/order.rs".to_string()]);

    if extended {
        let catalog_a = add_symbol(
            &mut graph,
            "libs/catalog/a.rs",
            "CatalogA",
            NodeKind::Function,
        );
        let catalog_b = add_symbol(
            &mut graph,
            "libs/catalog/b.rs",
            "CatalogB",
            NodeKind::Function,
        );
        add_edge(
            &mut graph,
            &catalog_a,
            &catalog_b,
            Relation::Calls,
            "libs/catalog/a.rs",
        );
        gold.insert("libs/catalog/a.rs".into(), "catalog".into());
        gold.insert("libs/catalog/b.rs".into(), "catalog".into());
        add_symbol(
            &mut graph,
            "src/workflows/order_workflow.ts",
            "OrderWorkflow",
            NodeKind::Function,
        );
        gold.insert("src/workflows/order_workflow.ts".into(), "order".into());
        add_symbol(
            &mut graph,
            "src/jobs/settlement.go",
            "Settlement",
            NodeKind::Function,
        );
        gold.insert("src/jobs/settlement.go".into(), "order".into());
    }
    Fixture {
        graph,
        gold,
        high_fanin_core,
    }
}

fn predicted(view: &DomainGovernanceView) -> BTreeMap<String, String> {
    view.domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .chain(view.dock.iter().flat_map(|dock| dock.files.iter()))
        .map(|file| (file.file.clone(), file.domain_id.clone()))
        .collect()
}

fn filtered_pairs<'a>(
    gold: &'a BTreeMap<String, String>,
    pred: &'a BTreeMap<String, String>,
    include_shared: bool,
) -> Vec<(&'a str, &'a str, &'a str)> {
    gold.iter()
        .filter(|(_, gold_domain)| {
            include_shared
                || !matches!(
                    gold_domain.as_str(),
                    "infra" | "shared_contract" | "shared_kernel"
                )
        })
        .map(|(file, gold_domain)| {
            (
                file.as_str(),
                gold_domain.as_str(),
                pred.get(file).map(String::as_str).unwrap_or("missing"),
            )
        })
        .collect()
}

fn mojofm_pairs(pairs: &[(&str, &str, &str)]) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    let gold_groups = pairs
        .iter()
        .map(|(_, gold, _)| *gold)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let pred_groups = pairs
        .iter()
        .map(|(_, _, pred)| *pred)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let matrix = gold_groups
        .iter()
        .map(|gold| {
            pred_groups
                .iter()
                .map(|pred| {
                    pairs
                        .iter()
                        .filter(|(_, g, p)| g == gold && p == pred)
                        .count()
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    // 标准 MoJo 需要一对一最大匹配，不能对每个金标准簇独立取 max 后重复利用预测簇。
    let matching = if pred_groups.len() <= 20 {
        let mut memo = BTreeMap::new();
        max_matching(0, 0, &matrix, &mut memo)
    } else {
        // 超宽临时视图采用确定性贪心；本仓门禁夹具均走上面的精确 DP。
        let mut used = BTreeSet::new();
        let mut total = 0;
        for row in &matrix {
            let best = row
                .iter()
                .enumerate()
                .filter(|(index, _)| !used.contains(index))
                .max_by_key(|(index, weight)| (**weight, std::cmp::Reverse(*index)));
            if let Some((index, weight)) = best {
                used.insert(index);
                total += *weight;
            }
        }
        total
    };
    1.0 - (pairs.len() - matching) as f64 / pairs.len() as f64
}

fn max_matching(
    row: usize,
    used: u64,
    matrix: &[Vec<usize>],
    memo: &mut BTreeMap<(usize, u64), usize>,
) -> usize {
    if row == matrix.len() {
        return 0;
    }
    if let Some(value) = memo.get(&(row, used)) {
        return *value;
    }
    let mut best = max_matching(row + 1, used, matrix, memo);
    for (column, weight) in matrix[row].iter().enumerate() {
        let bit = 1u64 << column;
        if used & bit == 0 {
            best = best.max(weight + max_matching(row + 1, used | bit, matrix, memo));
        }
    }
    memo.insert((row, used), best);
    best
}

fn comb2(value: f64) -> f64 {
    value * (value - 1.0) / 2.0
}

fn ari_pairs(pairs: &[(&str, &str, &str)]) -> f64 {
    if pairs.len() < 2 {
        return 1.0;
    }
    let mut contingency = BTreeMap::<(&str, &str), usize>::new();
    let mut gold_counts = BTreeMap::<&str, usize>::new();
    let mut pred_counts = BTreeMap::<&str, usize>::new();
    for (_, gold, pred) in pairs {
        *contingency.entry((gold, pred)).or_default() += 1;
        *gold_counts.entry(gold).or_default() += 1;
        *pred_counts.entry(pred).or_default() += 1;
    }
    let sum_cells = contingency
        .values()
        .map(|count| comb2(*count as f64))
        .sum::<f64>();
    let sum_gold = gold_counts
        .values()
        .map(|count| comb2(*count as f64))
        .sum::<f64>();
    let sum_pred = pred_counts
        .values()
        .map(|count| comb2(*count as f64))
        .sum::<f64>();
    let total = comb2(pairs.len() as f64);
    let expected = sum_gold * sum_pred / total;
    let maximum = (sum_gold + sum_pred) / 2.0;
    if (maximum - expected).abs() < 1e-12 {
        1.0
    } else {
        (sum_cells - expected) / (maximum - expected)
    }
}

fn c2c_pairs(pairs: &[(&str, &str, &str)], threshold: f64) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    let mut clusters = BTreeMap::<&str, BTreeMap<&str, usize>>::new();
    for (_, gold, pred) in pairs {
        *clusters.entry(pred).or_default().entry(gold).or_default() += 1;
    }
    let covered = clusters
        .values()
        .filter_map(|counts| {
            let size = counts.values().sum::<usize>();
            let purity = counts.values().max().copied().unwrap_or(0) as f64 / size as f64;
            (purity + 1e-12 >= threshold).then_some(size)
        })
        .sum::<usize>();
    covered as f64 / pairs.len() as f64
}

fn evaluate(gold: &BTreeMap<String, String>, pred: &BTreeMap<String, String>) -> EvalMetrics {
    let all = filtered_pairs(gold, pred, true);
    let without_shared = filtered_pairs(gold, pred, false);
    EvalMetrics {
        mojofm: mojofm_pairs(&all),
        mojofm_without_shared: mojofm_pairs(&without_shared),
        c2c_33: c2c_pairs(&without_shared, 0.33),
        c2c_50: c2c_pairs(&without_shared, 0.50),
        c2c_66: c2c_pairs(&without_shared, 0.66),
        ari: ari_pairs(&without_shared),
    }
}

fn false_strip_rate(fixture: &Fixture, pred: &BTreeMap<String, String>) -> f64 {
    let stripped = fixture
        .high_fanin_core
        .iter()
        .filter(|file| {
            pred.get(*file).is_none_or(|domain| {
                matches!(
                    domain.as_str(),
                    "infra" | "shared_contract" | "shared_kernel" | "unassigned"
                )
            })
        })
        .count();
    stripped as f64 / fixture.high_fanin_core.len() as f64
}

fn options(level: u8) -> DomainEngineOptions {
    DomainEngineOptions {
        anchors: level >= 2,
        ppr: level >= 2,
        leiden: level >= 3,
        lexical: level >= 4,
        cochange: level >= 5,
        guardrails: level >= 1,
        ..DomainEngineOptions::default()
    }
}

/// L1 消融档位的领域种子。
///
/// L1 的定义只有「生产作用域过滤 + SArF Dedication + 三条件/三护栏」；锚点(PPR)与
/// 无锚点聚类都属于更上层的 L2/L3 信号。若不给任何显式域，全部文件都没有域可归属，
/// 护栏只会整库落进 `Unassigned`，既测不到护栏也不是消融档位的语义。这里用 v2 的
/// `[domains.<id>].include_globs`（纯配置输入，不是聚类信号）提供业务域种子，
/// 让 `logger` 的扇入/供给形态与 DTO 的纯类型供边在**不启用 Leiden**时也能被认定。
fn l1_seed_spec() -> karta_view::ArchSpec {
    parse_arch_spec(
        r#"
version = 2
mode = "allowlist"

[domains.order]
label = "订单"
include_globs = ["src/*/order.rs"]

[domains.inventory]
label = "库存"
include_globs = ["src/*/inventory.rs"]

[domains.payment]
label = "支付"
include_globs = ["src/*/payment.rs"]
"#,
    )
    .expect("L1 领域种子配置")
}

#[test]
fn metric_functions_match_hand_computed_examples() {
    let gold = BTreeMap::from([
        ("a1".into(), "a".into()),
        ("a2".into(), "a".into()),
        ("b1".into(), "b".into()),
        ("b2".into(), "b".into()),
    ]);
    let perfect = BTreeMap::from([
        ("a1".into(), "x".into()),
        ("a2".into(), "x".into()),
        ("b1".into(), "y".into()),
        ("b2".into(), "y".into()),
    ]);
    let metrics = evaluate(&gold, &perfect);
    assert!((metrics.mojofm - 1.0).abs() < 1e-12);
    assert!((metrics.ari - 1.0).abs() < 1e-12);
    assert_eq!(metrics.c2c_33, 1.0);
    assert_eq!(metrics.c2c_66, 1.0);
    let collapsed = gold.keys().map(|file| (file.clone(), "x".into())).collect();
    let metrics = evaluate(&gold, &collapsed);
    assert!((metrics.mojofm - 0.5).abs() < 1e-12);
    assert!(metrics.ari.abs() < 1e-12);
    assert_eq!(metrics.c2c_50, 1.0);
    assert_eq!(metrics.c2c_66, 0.0);
}

#[test]
fn l0_l1_l2_recover_business_domains_without_stripping_core_entities() {
    let fixture = layered_fixture(false);
    let l0 = fixture
        .gold
        .keys()
        .map(|file| {
            let parts = file.split('/').collect::<Vec<_>>();
            let group = if parts.len() >= 3 {
                format!("{}/{}", parts[0], parts[1])
            } else {
                parts[0].into()
            };
            (file.clone(), group)
        })
        .collect::<BTreeMap<_, _>>();
    let baseline = evaluate(&fixture.gold, &l0);

    let l1_options = options(1);
    assert!(
        l1_options.guardrails
            && !l1_options.anchors
            && !l1_options.ppr
            && !l1_options.leiden
            && !l1_options.lexical
            && !l1_options.cochange,
        "L1 消融档位只能多出护栏层: {l1_options:?}"
    );
    let l1_view =
        compute_domains_with_spec(&fixture.graph, Some(&l1_seed_spec()), &l1_options).view;
    let l1 = predicted(&l1_view);
    assert_eq!(l1.get("src/logger.rs").map(String::as_str), Some("infra"));
    assert_eq!(
        l1.get("src/models/order_dto.rs").map(String::as_str),
        Some("shared_contract")
    );
    assert_eq!(
        l1.get("src/models/order.rs").map(String::as_str),
        Some("order"),
        "高扇入 Order 实体不得被底座护栏剥离: {l1:#?}"
    );
    assert_eq!(false_strip_rate(&fixture, &l1), 0.0);

    let l2_view = compute_domains(&fixture.graph, &options(2)).view;
    let l2 = predicted(&l2_view);
    let metrics = evaluate(&fixture.gold, &l2);
    assert_eq!(
        false_strip_rate(&fixture, &l2),
        0.0,
        "高扇入 Order 实体不得误剥离: {l2:#?}"
    );
    assert!(
        metrics.mojofm_without_shared >= 0.85,
        "L2 MoJoFM={metrics:?}; L0={baseline:?}"
    );
    assert!(metrics.ari >= 0.85, "L2 ARI={metrics:?}; L0={baseline:?}");
    assert!(metrics.mojofm_without_shared > baseline.mojofm_without_shared);
    assert!(metrics.ari > baseline.ari);
}

#[test]
fn l3_l4_l5_add_connected_lexical_and_cochange_recall_monotonically() {
    let fixture = layered_fixture(true);
    let l2 = predicted(&compute_domains(&fixture.graph, &options(2)).view);
    let l3 = predicted(&compute_domains(&fixture.graph, &options(3)).view);
    let l4 = predicted(&compute_domains(&fixture.graph, &options(4)).view);
    let mut with_git = fixture.graph.clone();
    let files = vec![
        "src/repositories/order.rs".to_string(),
        "src/jobs/settlement.go".to_string(),
    ];
    with_git.set_cochange(Some(CochangeSnapshot {
        valid_commits: 60,
        file_revs: vec![10.0, 10.0],
        churn_score: vec![1.0, 1.0],
        files,
        pairs: vec![CochangePair {
            a: 0,
            b: 1,
            support: 5.0,
            weight: 0.8,
            shared_commits: 6,
            sample_commit: "abc1234".into(),
        }],
        ..CochangeSnapshot::default()
    }));
    let l5 = predicted(&compute_domains(&with_git, &options(5)).view);
    let m2 = evaluate(&fixture.gold, &l2);
    let m3 = evaluate(&fixture.gold, &l3);
    let m4 = evaluate(&fixture.gold, &l4);
    let m5 = evaluate(&fixture.gold, &l5);
    assert!(
        l3.get("libs/catalog/a.rs")
            .is_some_and(|domain| domain != "unassigned"),
        "L3 应聚拢无锚点 catalog: {l3:#?}"
    );
    assert_eq!(
        l4.get("src/workflows/order_workflow.ts")
            .map(String::as_str),
        Some("order")
    );
    assert_eq!(
        l5.get("src/jobs/settlement.go").map(String::as_str),
        Some("order")
    );
    for (previous, next, name) in [(&m2, &m3, "L3"), (&m3, &m4, "L4"), (&m4, &m5, "L5")] {
        assert!(
            next.mojofm_without_shared + 1e-9 >= previous.mojofm_without_shared,
            "{name} MoJoFM 回退: {previous:?} -> {next:?}"
        );
        assert!(
            next.c2c_66 + 1e-9 >= previous.c2c_66,
            "{name} c2c 回退: {previous:?} -> {next:?}"
        );
    }
    assert!(
        m3.c2c_66 > m2.c2c_66 || m3.ari > m2.ari,
        "L3 应提升 c2c/ARI：L2={m2:?} L3={m3:?}"
    );
    assert!(m4.mojofm_without_shared > m3.mojofm_without_shared);
    assert!(
        m5.mojofm_without_shared > m4.mojofm_without_shared || m5.c2c_66 > m4.c2c_66,
        "L5 共变应提升 MoJoFM/c2c：L4={m4:?} L5={m5:?}\nL4={l4:#?}\nL5={l5:#?}"
    );
    assert_eq!(false_strip_rate(&fixture, &l5), 0.0);
}

#[test]
fn l6_human_patch_improves_selected_margins_without_changing_file_ownership() {
    let fixture = layered_fixture(true);
    let initial = compute_domains(&fixture.graph, &options(4)).view;
    let before = predicted(&initial);
    let assignments = before
        .iter()
        .map(|(file, target)| DomainAssignment {
            file: file.clone(),
            target: target.clone(),
            locked: Some(false),
        })
        .collect::<Vec<_>>();
    let compressed = compress_full_assignments(&assignments);
    let draft = preview_arch_patch(None, &compressed).expect("完整分配草案");
    let selected = initial
        .domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .filter(|file| file.confidence < 0.90)
        .take((before.len() / 10).max(1))
        .map(|file| DomainAssignment {
            file: file.file.clone(),
            target: file.domain_id.clone(),
            locked: Some(true),
        })
        .collect::<Vec<_>>();
    let locked = human_patch(&selected);
    let preview = preview_arch_patch(Some(&draft.next_toml), &locked).expect("人工 pin 预览");
    let spec = parse_arch_spec(&preview.next_toml).expect("L6 配置");
    let after_view = compute_domains_with_spec(&fixture.graph, Some(&spec), &options(4)).view;
    let after = predicted(&after_view);
    assert_eq!(before, after, "纯 pin 不应改变文件所有权");
    for assignment in &selected {
        let old = initial
            .domains
            .iter()
            .flat_map(|domain| domain.files.iter())
            .find(|file| file.file == assignment.file);
        let new = after_view
            .domains
            .iter()
            .flat_map(|domain| domain.files.iter())
            .find(|file| file.file == assignment.file);
        if let (Some(old), Some(new)) = (old, new) {
            assert!(
                new.margin + 1e-9 >= old.margin,
                "{} margin 回退",
                assignment.file
            );
            assert_eq!(
                new.provenance_tier,
                karta_view::DomainProvenanceTier::ExplicitRule
            );
        }
    }
}

#[test]
fn views_are_deterministic_and_conserve_every_file() {
    let fixture = layered_fixture(true);
    let first = compute_domains(&fixture.graph, &DomainEngineOptions::default()).view;
    let second = compute_domains(&fixture.graph, &DomainEngineOptions::default()).view;
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
    let expected = fixture.gold.keys().cloned().collect::<BTreeSet<_>>();
    let actual = predicted(&first).keys().cloned().collect::<BTreeSet<_>>();
    assert_eq!(actual, expected);
    let alignment = domain_alignment_view(&first);
    assert_eq!(
        alignment
            .left_nodes
            .iter()
            .map(|node| node.file_count)
            .sum::<usize>(),
        expected.len()
    );
    assert_eq!(
        alignment
            .right_nodes
            .iter()
            .map(|node| node.file_count)
            .sum::<usize>(),
        expected.len()
    );
    assert_eq!(
        alignment
            .ribbons
            .iter()
            .map(|ribbon| ribbon.file_count)
            .sum::<usize>(),
        expected.len()
    );
    let graph_file = GraphFile::from_graph(&fixture.graph, "");
    for mode in [
        TreemapMode::PhysicalDistribution,
        TreemapMode::LogicalDomainHotspot,
    ] {
        let treemap = treemap_view_with_domains(
            &fixture.graph,
            &graph_file,
            &TreemapOptions {
                mode,
                ..TreemapOptions::default()
            },
            Some(&first),
        );
        assert_eq!(treemap.total_files, expected.len());
        assert_eq!(
            treemap.roots.iter().map(count_files).sum::<usize>(),
            expected.len()
        );
    }
    let arch = architecture_view(
        &fixture.graph,
        &ArchOptions {
            tree_mode: HierarchyTreeMode::LogicalDomain,
            ..ArchOptions::default()
        },
    );
    assert!(arch.nodes.iter().any(|node| node.id.contains("domain:")));
}

fn count_files(node: &karta_view::TreemapNode) -> usize {
    usize::from(node.kind == karta_view::TreemapNodeKind::File)
        + node.children.iter().map(count_files).sum::<usize>()
}

#[test]
fn bootstrap_v2_reference_has_declared_domains_and_valid_metrics_contract() {
    let text = include_str!("../../../karta.arch.toml");
    let spec = parse_arch_spec(text).expect("本仓 v2 自举配置");
    assert_eq!(spec.version, 2);
    assert_eq!(
        spec.domains.len(),
        31,
        "根配置应为 18 个仓级领域 + core/parsers 两个纯容器 + 11 个前端分域领域（契约与事件并入统一 flow）"
    );

    // 声明域参照的配置合约：ID 唯一、叶域都有归属规则、纯容器必须有子域、关键真实路径能落到声明域。
    // **真实本仓图**的声明域对照由 `karta-cli/tests/artifacts_self_bootstrap.rs`
    // 在进程内重建图后严格校验。
    let ids = spec
        .domains
        .iter()
        .map(|domain| domain.id.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(ids.len(), spec.domains.len(), "领域 ID 必须唯一: {ids:?}");
    for domain in &spec.domains {
        assert!(!domain.id.trim().is_empty());
        let has_own_globs = !domain.include_globs.is_empty() || !domain.pinned_files.is_empty();
        let has_children = spec
            .domains
            .iter()
            .any(|child| child.parent.as_deref() == Some(domain.id.as_str()));
        assert!(
            has_own_globs || has_children,
            "领域 {} 既没有归属规则也没有子域",
            domain.id
        );
    }
    assert_eq!(
        spec.domains
            .iter()
            .filter(|domain| domain.parent.as_deref() == Some("core"))
            .map(|domain| domain.id.as_str())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["model", "index", "analysis", "view"])
    );
    assert_eq!(
        spec.domains
            .iter()
            .filter(|domain| domain.parent.as_deref() == Some("parsers"))
            .map(|domain| domain.id.as_str())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["rust", "js", "python", "go", "java", "cpp"])
    );
    assert!(
        spec.domains
            .iter()
            .filter(|domain| domain.id.starts_with("web_"))
            .all(|domain| domain.parent.as_deref() == Some("web")),
        "全部 web_* 子域应挂到 web 父容器"
    );
    for (file, domain) in [
        ("crates/karta-model/src/graph.rs", "model"),
        ("crates/karta-index/src/link.rs", "index"),
        ("crates/karta-analysis/src/query.rs", "analysis"),
        ("crates/karta-view/src/governance/reflexion.rs", "view"),
        ("crates/karta-viz-server/src/api/mod.rs", "viz_server"),
        ("crates/karta-cli/src/main.rs", "cli"),
        ("web/src/App.tsx", "web"),
        ("web/src/api/client.ts", "web_api"),
        ("web/src/workers/graphHandler.ts", "web_workers"),
        ("web/src/state/navCategories.ts", "web_state"),
        ("web/src/layout/alluvialLayout.ts", "web_layout"),
        ("web/src/components/shell/GraphStage.tsx", "web_shell"),
        (
            "web/src/views/data-model/DataModelView.tsx",
            "web_data_model",
        ),
        ("web/src/views/flow/FlowExecutionCanvas.tsx", "web_flow"),
        ("web/src/views/flow/FlowEventsGraph.tsx", "web_flow"),
        (
            "web/src/views/domains/DomainGovernanceView.tsx",
            "web_domains",
        ),
        ("web/src/views/flow/FlowView.tsx", "web_flow"),
        ("web/vite.config.ts", "tooling"),
        ("Cargo.toml", "tooling"),
    ] {
        assert_eq!(
            spec.domain_of(file).map(|domain| domain.id.as_str()),
            Some(domain),
            "本仓关键路径 {file} 的归属不符"
        );
    }

    let counts = BTreeMap::from([
        (("order".into(), "controllers".into()), 1),
        (("order".into(), "services".into()), 1),
        (("inventory".into(), "controllers".into()), 1),
        (("inventory".into(), "services".into()), 1),
    ]);
    let metrics = v_measure_from_contingency(&counts);
    assert!((0.0..=1.0).contains(&metrics.v_measure));
    assert!((0.0..=1.0).contains(&metrics.mean_dos));
    assert!((0.0..=1.0).contains(&metrics.mean_dof));
}

// ---------------------------------------------------------------------------
// Step 10 夹具 2：多语言混合 + 封装泄露
// ---------------------------------------------------------------------------

/// 带显式语言标签的文件 + 文件内符号（`add_symbol` 只覆盖 Rust/TS/Go 三语）。
fn add_language_symbol(
    graph: &mut Graph,
    path: &str,
    label: &str,
    kind: NodeKind,
    language: &str,
) -> String {
    if graph.node(&format!("file:{path}")).is_none() {
        graph.add_node(Node::file_with_meta(path, 100, Some(language)));
    }
    let id = format!("{path}::{label}");
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.clone(),
        label: label.into(),
        kind,
        file: path.into(),
        line: 10,
        end_line: 20,
        signature: Some(format!("{kind:?} {label}")),
        language: Some(language.into()),
    });
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: format!("file:{path}"),
        dst: id.clone(),
        relation: Relation::Contains,
        confidence: Confidence::Extracted,
        file: Some(path.into()),
        line: 10,
    });
    id
}

fn add_table(graph: &mut Graph, table: &str) {
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: format!("table:{table}"),
        label: table.into(),
        kind: NodeKind::DbTable,
        file: "db/schema.sql".into(),
        line: 1,
        end_line: 1,
        signature: None,
        language: Some("sql".into()),
    });
}

/// 多语言混合夹具的期望事实。
struct MultilangFixture {
    graph: Graph,
    spec: karta_view::ArchSpec,
    /// 文件 → 期望归属（业务域 ID 或 Dock ID）。
    gold: BTreeMap<String, String>,
    /// 没有静态边、只能靠去噪共变快照挂到订单域的文件。
    cochange_orphan: &'static str,
}

/// Go `internal/` 泄露 + TS `index.ts` barrel / `import type` + Rust `pub use` +
/// Python/Java ORM + 构造好的去噪共变快照。
fn multilang_leak_fixture() -> MultilangFixture {
    let mut graph = Graph::new();
    let mut gold = BTreeMap::new();

    // ---- 订单域（五种语言）----
    let go_handler = add_language_symbol(
        &mut graph,
        "services/orders/handler.go",
        "OrdersHandler",
        NodeKind::Function,
        "go",
    );
    let go_store = add_language_symbol(
        &mut graph,
        "services/orders/internal/store.go",
        "OrdersStore",
        NodeKind::Function,
        "go",
    );
    let rust_lib = add_language_symbol(
        &mut graph,
        "crates/orders/src/lib.rs",
        "orders_api",
        NodeKind::Function,
        "rust",
    );
    let rust_repo = add_language_symbol(
        &mut graph,
        "crates/orders/src/repo.rs",
        "OrdersRepository",
        NodeKind::Struct,
        "rust",
    );
    let ts_barrel = add_language_symbol(
        &mut graph,
        "web/src/orders/index.ts",
        "ordersApi",
        NodeKind::Function,
        "typescript",
    );
    let py_models = add_language_symbol(
        &mut graph,
        "py/app/orders/models.py",
        "OrderModel",
        NodeKind::Struct,
        "python",
    );
    let java_invoice = add_language_symbol(
        &mut graph,
        "java/com/acme/orders/Invoice.java",
        "Invoice",
        NodeKind::Struct,
        "java",
    );

    // ---- 支付域（Go / TS / Java）----
    let go_billing = add_language_symbol(
        &mut graph,
        "services/billing/service.go",
        "BillingService",
        NodeKind::Function,
        "go",
    );
    let ts_billing = add_language_symbol(
        &mut graph,
        "web/src/billing/charge.ts",
        "chargeCard",
        NodeKind::Function,
        "typescript",
    );
    let java_billing = add_language_symbol(
        &mut graph,
        "java/com/acme/billing/Billing.java",
        "Billing",
        NodeKind::Struct,
        "java",
    );

    // ---- 商品域（Go / Python）----
    let go_catalog = add_language_symbol(
        &mut graph,
        "services/catalog/service.go",
        "CatalogService",
        NodeKind::Function,
        "go",
    );
    let py_catalog = add_language_symbol(
        &mut graph,
        "py/app/catalog/api.py",
        "CatalogApi",
        NodeKind::Function,
        "python",
    );

    // ---- 共享契约与公共日志：应被护栏停靠到 Dock ----
    let contract = add_language_symbol(
        &mut graph,
        "contracts/shared/api_types.ts",
        "OrderContract",
        NodeKind::Struct,
        "typescript",
    );
    let logger = add_language_symbol(
        &mut graph,
        "shared/logger.ts",
        "log",
        NodeKind::Function,
        "typescript",
    );

    // ---- 只有共变快照、没有静态边的孤儿文件 ----
    let _orphan = add_language_symbol(
        &mut graph,
        "services/reporting/nightly_report.py",
        "NightlyReport",
        NodeKind::Function,
        "python",
    );

    add_table(&mut graph, "orders");
    add_table(&mut graph, "catalog");

    let endpoint = "endpoint:http:POST:/api/orders".to_string();
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: endpoint.clone(),
        label: "POST /api/orders".into(),
        kind: NodeKind::ApiEndpoint,
        file: "services/orders/handler.go".into(),
        line: 3,
        end_line: 3,
        signature: None,
        language: Some("go".into()),
    });
    add_edge(
        &mut graph,
        &endpoint,
        &go_handler,
        Relation::HandledBy,
        "services/orders/handler.go",
    );

    // 订单域内部结构：Go handler → Go store，Rust `pub use` 再导出。
    add_edge(
        &mut graph,
        &go_handler,
        &go_store,
        Relation::Calls,
        "services/orders/handler.go",
    );
    add_edge(
        &mut graph,
        &rust_lib,
        &rust_repo,
        Relation::Imports,
        "crates/orders/src/lib.rs",
    );

    // ORM：Python/Java 实体直接读写订单表，Go 私有存储写单表。
    add_edge(
        &mut graph,
        &py_models,
        "table:orders",
        Relation::WritesTable,
        "py/app/orders/models.py",
    );
    add_edge(
        &mut graph,
        &go_store,
        "table:orders",
        Relation::WritesTable,
        "services/orders/internal/store.go",
    );
    add_edge(
        &mut graph,
        &java_invoice,
        "table:orders",
        Relation::ReadsTable,
        "java/com/acme/orders/Invoice.java",
    );
    add_edge(
        &mut graph,
        &py_catalog,
        "table:catalog",
        Relation::WritesTable,
        "py/app/catalog/api.py",
    );

    // 封装泄露：支付域的生产调用直接穿过 Go `internal/` 私有目录。
    add_edge_scope(
        &mut graph,
        &go_billing,
        &go_store,
        Relation::Calls,
        "services/billing/service.go",
        EdgeScope::Production,
    );
    // TS `import type`：类型依赖不算封装泄露（只计入 ExportedApi 供边）。
    add_edge_scope(
        &mut graph,
        &ts_billing,
        &ts_barrel,
        Relation::Imports,
        "web/src/billing/charge.ts",
        EdgeScope::TypeOnly,
    );
    // Java / Go 通过公开门面跨域（lib.rs 正是 Rust 的公开导出面）。
    add_edge(
        &mut graph,
        &java_billing,
        &rust_lib,
        Relation::References,
        "java/com/acme/billing/Billing.java",
    );
    add_edge(
        &mut graph,
        &go_catalog,
        &rust_lib,
        Relation::Calls,
        "services/catalog/service.go",
    );

    // 三个域都只 import type 共享契约：纯类型供边应归入 SharedContract。
    for (source, file) in [
        (&go_handler, "services/orders/handler.go"),
        (&go_billing, "services/billing/service.go"),
        (&py_catalog, "py/app/catalog/api.py"),
    ] {
        add_edge_scope(
            &mut graph,
            source,
            &contract,
            Relation::References,
            file,
            EdgeScope::TypeOnly,
        );
    }

    // 三个域的生产文件都调用公共日志（高扇入 + 跨域高熵 + 无出边的供给形态）。
    for (source, file) in [
        (&go_handler, "services/orders/handler.go"),
        (&go_store, "services/orders/internal/store.go"),
        (&rust_lib, "crates/orders/src/lib.rs"),
        (&ts_barrel, "web/src/orders/index.ts"),
        (&py_models, "py/app/orders/models.py"),
        (&java_invoice, "java/com/acme/orders/Invoice.java"),
        (&go_billing, "services/billing/service.go"),
        (&ts_billing, "web/src/billing/charge.ts"),
        (&java_billing, "java/com/acme/billing/Billing.java"),
        (&go_catalog, "services/catalog/service.go"),
        (&py_catalog, "py/app/catalog/api.py"),
    ] {
        add_edge(&mut graph, source, &logger, Relation::Calls, file);
    }

    for (file, domain) in [
        ("services/orders/handler.go", "orders"),
        ("services/orders/internal/store.go", "orders"),
        ("crates/orders/src/lib.rs", "orders"),
        ("crates/orders/src/repo.rs", "orders"),
        ("web/src/orders/index.ts", "orders"),
        ("py/app/orders/models.py", "orders"),
        ("java/com/acme/orders/Invoice.java", "orders"),
        ("services/billing/service.go", "billing"),
        ("web/src/billing/charge.ts", "billing"),
        ("java/com/acme/billing/Billing.java", "billing"),
        ("services/catalog/service.go", "catalog"),
        ("py/app/catalog/api.py", "catalog"),
        ("contracts/shared/api_types.ts", "shared_contract"),
        ("shared/logger.ts", "infra"),
        ("services/reporting/nightly_report.py", "orders"),
    ] {
        gold.insert(file.into(), domain.into());
    }

    // 去噪后的共变快照：孤儿文件只与订单私有存储同窗共变。
    graph.set_cochange(Some(CochangeSnapshot {
        valid_commits: 48,
        file_revs: vec![6.0, 9.0],
        churn_score: vec![0.4, 0.7],
        files: vec![
            "services/reporting/nightly_report.py".into(),
            "services/orders/internal/store.go".into(),
        ],
        pairs: vec![CochangePair {
            a: 0,
            b: 1,
            support: 5.0,
            weight: 0.9,
            shared_commits: 6,
            sample_commit: "9f2a1b3".into(),
        }],
        ..CochangeSnapshot::default()
    }));

    let spec = parse_arch_spec(
        r#"
version = 2
mode = "allowlist"

[domains.orders]
label = "订单"
include_globs = ["services/orders/**", "crates/orders/**", "web/src/orders/**", "py/app/orders/**", "java/com/acme/orders/**"]
exported_api_globs = ["services/orders/handler.go", "crates/orders/src/lib.rs", "web/src/orders/index.ts", "py/app/orders/__init__.py", "java/com/acme/orders/Api.java"]
allowed_dependencies = ["billing"]

[domains.orders.anchors]
tables = ["orders"]
route_prefixes = ["/api/orders"]

[domains.billing]
label = "支付"
include_globs = ["services/billing/**", "web/src/billing/**", "java/com/acme/billing/**"]
allowed_dependencies = ["orders"]

[domains.catalog]
label = "商品"
include_globs = ["services/catalog/**", "py/app/catalog/**"]
allowed_dependencies = ["orders"]

[domains.catalog.anchors]
tables = ["catalog"]
"#,
    )
    .expect("多语言夹具 v2 配置");

    MultilangFixture {
        graph,
        spec,
        gold,
        cochange_orphan: "services/reporting/nightly_report.py",
    }
}

/// 按路径取视图里的文件事实（业务域 + Dock 一起找）。
fn view_file<'a>(view: &'a DomainGovernanceView, path: &str) -> Option<&'a DomainFile> {
    view.domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .chain(view.dock.iter().flat_map(|dock| dock.files.iter()))
        .find(|file| file.file == path)
}

/// 守恒：每个夹具文件恰好出现一次。
fn assert_every_file_once(view: &DomainGovernanceView, expected: &BTreeSet<String>) {
    let mut seen = BTreeSet::new();
    for file in view
        .domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .chain(view.dock.iter().flat_map(|dock| dock.files.iter()))
    {
        assert!(
            expected.contains(&file.file),
            "视图出现夹具之外的文件: {}",
            file.file
        );
        assert!(
            seen.insert(file.file.clone()),
            "文件重复出现: {}",
            file.file
        );
    }
    assert_eq!(&seen, expected, "有夹具文件没有进入视图");
}

#[test]
fn multilang_fixture_attributes_files_roles_and_encapsulation_leaks() {
    let fixture = multilang_leak_fixture();
    let options = DomainEngineOptions::default();
    let view = compute_domains_with_spec(&fixture.graph, Some(&fixture.spec), &options).view;
    let actual = predicted(&view);

    // 1) 多语文件归属：五种语言各自落回期望域，共享契约/日志停靠 Dock。
    assert_eq!(actual, fixture.gold, "多语言归属不一致: {actual:#?}");

    // 2) 四类边界角色（六语言路径约定一致）。
    let role = |path: &str| {
        view_file(&view, path)
            .unwrap_or_else(|| panic!("缺少文件 {path}"))
            .boundary_role
    };
    assert_eq!(
        role("services/orders/handler.go"),
        DomainBoundaryRole::Entrypoint
    );
    assert_eq!(
        role("services/orders/internal/store.go"),
        DomainBoundaryRole::DataAccess
    );
    assert_eq!(
        role("py/app/orders/models.py"),
        DomainBoundaryRole::DataAccess
    );
    assert_eq!(
        role("java/com/acme/orders/Invoice.java"),
        DomainBoundaryRole::DataAccess
    );
    assert_eq!(
        role("crates/orders/src/lib.rs"),
        DomainBoundaryRole::ExportedApi
    );
    assert_eq!(
        role("web/src/orders/index.ts"),
        DomainBoundaryRole::ExportedApi
    );
    assert_eq!(
        role("web/src/billing/charge.ts"),
        DomainBoundaryRole::Internal
    );

    // 3) 封装泄露：只有穿越 Go `internal/` 的那条生产调用被记为泄露证据。
    let store = view_file(&view, "services/orders/internal/store.go").expect("Go 私有存储");
    assert!(store.encapsulation_leak, "Go internal 越界访问未被标记");
    assert_eq!(
        store.leak_evidence.len(),
        1,
        "泄露证据应精确到唯一边: {:#?}",
        store.leak_evidence
    );
    let evidence = &store.leak_evidence[0];
    assert_eq!(evidence.file, "services/billing/service.go");
    assert_eq!(evidence.line, 15);
    assert_eq!(evidence.label.as_deref(), Some("calls"));
    assert_eq!(
        evidence.target.as_deref(),
        Some("services/orders/internal/store.go")
    );
    // TS `import type` 与公开门面都不算泄露。
    for path in [
        "web/src/orders/index.ts",
        "crates/orders/src/lib.rs",
        "web/src/billing/charge.ts",
        "contracts/shared/api_types.ts",
    ] {
        let file = view_file(&view, path).expect("文件在视图内");
        assert!(!file.encapsulation_leak, "{path} 不应被标记封装泄露");
        assert!(file.leak_evidence.is_empty(), "{path} 不该有泄露证据");
    }

    // 4) 共享契约与公共底座由护栏剥离，而不是散进业务域。
    let contract = view_file(&view, "contracts/shared/api_types.ts").expect("共享契约");
    assert_eq!(contract.domain_id, "shared_contract");
    assert_eq!(
        contract.provenance_tier,
        karta_view::DomainProvenanceTier::MultiSignalConsensus
    );
    let logger = view_file(&view, "shared/logger.ts").expect("公共日志");
    assert_eq!(logger.domain_id, "infra");

    // 5) 去噪共变快照：无静态边的孤儿文件由 orders 邻居召回，并留下短哈希证据。
    let orphan = view_file(&view, fixture.cochange_orphan).expect("共变孤儿文件");
    assert_eq!(orphan.domain_id, "orders");
    let cochange = orphan
        .signals
        .iter()
        .find(|signal| signal.kind == DomainSignalKind::Cochange)
        .expect("共变信号");
    assert!(cochange.contribution > 0.0, "共变贡献应 > 0: {cochange:?}");
    assert!(
        cochange
            .evidence
            .iter()
            .any(|item| item.contains("9f2a1b3")),
        "共变证据应带提交短哈希: {:#?}",
        cochange.evidence
    );

    // 6) 消融对照：关掉共变通道，孤儿文件没有其它通道可依，只能留在未归属。
    let without_cochange = DomainEngineOptions {
        cochange: false,
        ..DomainEngineOptions::default()
    };
    let ablated =
        compute_domains_with_spec(&fixture.graph, Some(&fixture.spec), &without_cochange).view;
    assert_eq!(
        predicted(&ablated)
            .get(fixture.cochange_orphan)
            .map(String::as_str),
        Some("unassigned"),
        "共变通道关闭后孤儿不应被召回"
    );
}

#[test]
fn multilang_fixture_is_deterministic_and_conserves_every_file() {
    let fixture = multilang_leak_fixture();
    let expected = fixture.gold.keys().cloned().collect::<BTreeSet<_>>();
    let first = compute_domains_with_spec(
        &fixture.graph,
        Some(&fixture.spec),
        &DomainEngineOptions::default(),
    )
    .view;
    let second = compute_domains_with_spec(
        &fixture.graph,
        Some(&fixture.spec),
        &DomainEngineOptions::default(),
    )
    .view;
    assert_eq!(
        serde_json::to_string(&first).expect("序列化视图"),
        serde_json::to_string(&second).expect("序列化视图"),
        "同一夹具两次投影必须字节一致"
    );
    assert_every_file_once(&first, &expected);

    // 15 个文件都被统计进域/停靠区的 file_count，守恒口径不依赖 Dock 是否为空。
    let counted = first
        .domains
        .iter()
        .map(|domain| domain.file_count)
        .sum::<usize>()
        + first
            .dock
            .iter()
            .map(|dock| dock.files.len())
            .sum::<usize>();
    assert_eq!(counted, expected.len());

    // 指标合约有界（不做任何墙钟阈值断言）。
    let metrics = &first.metrics;
    for (name, value) in [
        ("v_measure", metrics.v_measure),
        ("homogeneity", metrics.homogeneity),
        ("completeness", metrics.completeness),
        ("mean_dos", metrics.mean_dos),
        ("mean_dof", metrics.mean_dof),
        ("directory_purity", metrics.directory_purity),
    ] {
        assert!(
            (0.0..=1.0).contains(&value) && value.is_finite(),
            "{name} 越界: {value}"
        );
    }
}
