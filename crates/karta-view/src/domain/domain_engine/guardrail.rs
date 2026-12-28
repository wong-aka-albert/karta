//! 双阶段 SharedKernel / SharedContract / Infra 剥离与防过剥离护栏。
//!
//! 正向条件必须同时满足高扇入、跨候选域高熵和 HITS 供给侧形态；业务资产、
//! 纯类型契约及单域演化同步另走保护路径，且共变主导保护先于所有剥离分支生效。
//! 没有自有声明的纯入口门面照常接受护栏判定，判定后再与其可解析的转发实现对齐。
//! 所有阈值只作用于未被 P0 锁定的生产文件。

use std::collections::{BTreeMap, BTreeSet};

use karta_model::graph::{EdgeScope, Graph, NodeKind, Relation};

use super::facade::FacadeIndex;
use super::types::{AffinityData, CandidateAssignment, DomainDockId, DomainProvenanceTier};

/// 对候选归属执行阶段 B 底座剥离。
pub(crate) fn apply_guardrails(
    graph: &Graph,
    data: &AffinityData,
    assignments: &mut [CandidateAssignment],
    domain_count: usize,
    anchor_files: &BTreeSet<usize>,
) {
    if domain_count == 0 || assignments.len() != data.len() {
        return;
    }
    let fan_in_thresholds = language_fan_in_thresholds(data);
    let (authorities, hubs) = hits(data, 15);
    // 一次 O(|V|+|E|) 预建节点/入边/符号种类索引，替代逐文件三次全图扫描（P2-2）。
    let index = GraphFileIndex::build(graph, data);
    let facades = FacadeIndex::build(graph, data);
    for file in 0..data.len() {
        if !data.production[file] || assignments[file].locked || assignments[file].dock.is_some() {
            continue;
        }
        if anchor_files.contains(&file) {
            continue;
        }
        // 护栏 3 的共变主导保护先于所有剥离分支生效，纯类型契约也不得绕过（P2-3）。
        if cochange_dominated(data, assignments, file) {
            continue;
        }
        if pure_type_contract(data, assignments, &index, file, domain_count) {
            set_dock(&mut assignments[file], DomainDockId::SharedContract);
            continue;
        }
        let fan_in = data.incoming_production[file].len();
        let threshold = fan_in_thresholds
            .get(data.languages[file].as_str())
            .copied()
            .unwrap_or(4);
        if fan_in < threshold {
            continue;
        }
        let mut upstream_counts = BTreeMap::<usize, usize>::new();
        for upstream in &data.incoming_production[file] {
            if let Some(domain) = assignments[*upstream].domain {
                *upstream_counts.entry(domain).or_insert(0) += 1;
            }
        }
        let covered = upstream_counts.len();
        let required = domain_count.min(3);
        if covered < required || covered == 0 {
            continue;
        }
        let total: usize = upstream_counts.values().sum();
        if total == 0 {
            continue;
        }
        let entropy = normalized_entropy(
            upstream_counts
                .values()
                .map(|count| *count as f64 / total as f64),
        );
        if entropy < 0.70 {
            continue;
        }
        if !supply_side(data, assignments, file, authorities[file], hubs[file]) {
            continue;
        }
        let dock = if is_infra(data, file) {
            DomainDockId::Infra
        } else {
            DomainDockId::SharedKernel
        };
        set_dock(&mut assignments[file], dock);
    }
    realign_pure_facades(data, assignments, &facades);
}

/// 文件的实际归属：业务域，或已入坞的底座。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssignedOwner {
    Domain(usize),
    Dock(DomainDockId),
}

/// 同包纯入口门面跟随它导出的实现文件：
///
/// - 全部转发目标在同一业务域 ⇒ 回到该域（如 `market/src/lib.rs` 只重导出市场模块）；
/// - 全部转发目标在同一 Dock ⇒ 同坞（如 `fin-types/src/lib.rs` 只重导出共享值对象）。
///
/// 目标跨多个归属、没有代码级转发目标、或门面本身被显式锁定/锚定时保持原判，
/// 不凭猜测把混合门面塞回某个域。门面资格由 [`FacadeIndex`] 统一判定（标准入口名、
/// 几乎无独立定义、只重导出同包文件）；`ManifestDep` 不是模块转发，不计入目标。
fn realign_pure_facades(
    data: &AffinityData,
    assignments: &mut [CandidateAssignment],
    facades: &FacadeIndex,
) {
    for file in 0..data.len() {
        if !data.production[file] || assignments[file].locked || assignments[file].anchor_direct {
            continue;
        }
        if assignments[file].tier == DomainProvenanceTier::ExplicitRule || !facades.is_pure(file) {
            continue;
        }
        let Some(owner) = uniform_owner(facades.targets(file), assignments) else {
            continue;
        };
        match owner {
            AssignedOwner::Domain(domain) => {
                let assignment = &mut assignments[file];
                assignment.dock = None;
                assignment.domain = Some(domain);
                if !assignment
                    .scores
                    .iter()
                    .any(|(candidate, _)| *candidate == domain)
                {
                    assignment.scores = vec![(domain, 1.0)];
                }
            }
            AssignedOwner::Dock(dock) => set_dock(&mut assignments[file], dock),
        }
    }
}

fn uniform_owner(
    targets: &BTreeSet<usize>,
    assignments: &[CandidateAssignment],
) -> Option<AssignedOwner> {
    let mut owner = None;
    for target in targets {
        let assignment = assignments.get(*target)?;
        let current = match (assignment.domain, assignment.dock) {
            (Some(domain), _) => AssignedOwner::Domain(domain),
            (None, Some(dock)) => AssignedOwner::Dock(dock),
            (None, None) => return None,
        };
        match owner {
            Some(existing) if existing != current => return None,
            _ => owner = Some(current),
        }
    }
    owner
}

/// 确定性供给侧判定（P2-3）。
///
/// - 无生产出边：纯被依赖的供给侧，直接成立；
/// - 有出边时要求 `Authority >= Hub` 且出边不跨多个域：高层编排器 `Hub > Authority`，
///   即使只向下游一个域转发，也必须按消费侧保留，不能被剥离成共享底座。
fn supply_side(
    data: &AffinityData,
    assignments: &[CandidateAssignment],
    file: usize,
    authority: f64,
    hub: f64,
) -> bool {
    if data.outgoing_production[file].is_empty() {
        return true;
    }
    let outgoing_domains = data.outgoing_production[file]
        .iter()
        .filter_map(|target| assignments[*target].domain)
        .collect::<BTreeSet<_>>();
    authority >= hub && outgoing_domains.len() <= 1
}

fn set_dock(assignment: &mut CandidateAssignment, dock: DomainDockId) {
    assignment.domain = None;
    assignment.dock = Some(dock);
    assignment.tier = DomainProvenanceTier::MultiSignalConsensus;
}

fn language_fan_in_thresholds(data: &AffinityData) -> BTreeMap<&str, usize> {
    let mut by_language = BTreeMap::<&str, Vec<usize>>::new();
    for file in 0..data.len() {
        if data.production[file] {
            by_language
                .entry(data.languages[file].as_str())
                .or_default()
                .push(data.incoming_production[file].len());
        }
    }
    by_language
        .into_iter()
        .map(|(language, mut values)| {
            values.sort();
            // P85 = ceil(17n/20)；整数排名避免 WASM 引入非 MVP 浮点转换指令。
            let rank = values.len().saturating_mul(17).div_ceil(20).max(1);
            let p85 = values
                .get(rank.saturating_sub(1).min(values.len().saturating_sub(1)))
                .copied()
                .unwrap_or(0);
            (language, p85.max(4))
        })
        .collect()
}

fn normalized_entropy(probabilities: impl Iterator<Item = f64>) -> f64 {
    let values: Vec<f64> = probabilities.filter(|value| *value > 0.0).collect();
    if values.len() <= 1 {
        return 0.0;
    }
    let entropy = values
        .iter()
        .map(|probability| -probability * probability.ln())
        .sum::<f64>();
    (entropy / (values.len() as f64).ln()).clamp(0.0, 1.0)
}

fn hits(data: &AffinityData, iterations: usize) -> (Vec<f64>, Vec<f64>) {
    let mut authority = vec![1.0; data.len()];
    let mut hub = vec![1.0; data.len()];
    normalize_l2(&mut authority);
    normalize_l2(&mut hub);
    for _ in 0..iterations {
        let mut next_authority = vec![0.0; data.len()];
        let mut next_hub = vec![0.0; data.len()];
        for file in 0..data.len() {
            if !data.production[file] {
                continue;
            }
            for upstream in &data.incoming_production[file] {
                next_authority[file] += hub[*upstream];
            }
            for downstream in &data.outgoing_production[file] {
                next_hub[file] += authority[*downstream];
            }
        }
        normalize_l2(&mut next_authority);
        normalize_l2(&mut next_hub);
        authority = next_authority;
        hub = next_hub;
    }
    (authority, hub)
}

fn normalize_l2(values: &mut [f64]) {
    let norm = values.iter().map(|value| value * value).sum::<f64>().sqrt();
    if norm > 0.0 {
        for value in values {
            *value /= norm;
        }
    }
}

/// 预建的节点/入边索引：把“逐文件全图扫描”压成一次 `O(|V|+|E|)` 建表。
struct GraphFileIndex {
    /// 每个文件的入边 `(来源文件下标, 作用域)`，只保留两端都能落到文件字典的边。
    incoming: Vec<Vec<(usize, EdgeScope)>>,
    /// 文件是否含可执行符号；纯类型契约要求该标志为假。
    has_code_symbol: Vec<bool>,
}

impl GraphFileIndex {
    fn build(graph: &Graph, data: &AffinityData) -> Self {
        let file_ids = data
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| (file.as_str(), index))
            .collect::<BTreeMap<_, _>>();
        let mut node_file = BTreeMap::new();
        let mut has_code_symbol = vec![false; data.len()];
        for node in graph.nodes() {
            let Some(&index) = file_ids.get(node.file.as_str()) else {
                continue;
            };
            node_file.insert(node.id.as_str(), index);
            if node.kind != NodeKind::File && !is_type_only_kind(node.kind) {
                has_code_symbol[index] = true;
            }
        }
        let mut incoming = vec![Vec::new(); data.len()];
        for edge in graph.edges() {
            // 文件节点 → 同文件符号的 Contains/Defines 不是“外部消费者”，
            // 更不能用 Production 作用域污染纯类型契约的 TypeOnly 占比。
            if matches!(edge.relation, Relation::Contains | Relation::Defines) {
                continue;
            }
            let (Some(&src), Some(&dst)) = (
                node_file.get(edge.src.as_str()),
                node_file.get(edge.dst.as_str()),
            ) else {
                continue;
            };
            if src == dst {
                continue;
            }
            incoming[dst].push((src, edge.scope));
        }
        Self {
            incoming,
            has_code_symbol,
        }
    }
}

/// 纯类型契约允许出现的符号种类。
fn is_type_only_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Module
            | NodeKind::Struct
            | NodeKind::Enum
            | NodeKind::Trait
            | NodeKind::TypeAlias
            | NodeKind::Const
            | NodeKind::ApiEndpoint
    )
}

/// 纯类型契约可以在生产入边不足时提前识别。
fn pure_type_contract(
    data: &AffinityData,
    assignments: &[CandidateAssignment],
    index: &GraphFileIndex,
    file: usize,
    domain_count: usize,
) -> bool {
    let mut total = 0usize;
    let mut type_only = 0usize;
    let mut domains = BTreeSet::new();
    for (source, scope) in &index.incoming[file] {
        if !matches!(*scope, EdgeScope::Production | EdgeScope::TypeOnly) {
            continue;
        }
        if let Some(domain) = assignments[*source].domain {
            domains.insert(domain);
        }
        total += 1;
        if *scope == EdgeScope::TypeOnly {
            type_only += 1;
        }
    }
    if total == 0 || domains.len() < domain_count.min(3) || type_only * 100 <= total * 70 {
        return false;
    }
    let only_types = !index.has_code_symbol[file];
    let path = &data.files[file];
    let contract_path = {
        let lower = path.to_ascii_lowercase();
        ["contract", "dto", "types", "interface", "proto"]
            .iter()
            .any(|marker| lower.contains(marker))
    };
    only_types || contract_path
}

fn cochange_dominated(
    data: &AffinityData,
    assignments: &[CandidateAssignment],
    file: usize,
) -> bool {
    let mut by_domain = BTreeMap::<usize, f64>::new();
    let mut total = 0.0;
    for (neighbor, weight) in &data.cochange[file] {
        if let Some(domain) = assignments[*neighbor].domain {
            *by_domain.entry(domain).or_insert(0.0) += *weight;
            total += *weight;
        }
    }
    total > 0.0 && by_domain.values().any(|weight| *weight / total > 0.60)
}

fn is_infra(data: &AffinityData, file: usize) -> bool {
    let lower = data.files[file].to_ascii_lowercase();
    const INFRA_MARKERS: &[&str] = &[
        "util",
        "logger",
        "logging",
        "infra",
        "config",
        "error",
        "codec",
        "encoding",
        "json",
        "io/",
        "filesystem",
        "telemetry",
        "metrics",
    ];
    INFRA_MARKERS.iter().any(|marker| lower.contains(marker)) || data.lexical_terms[file].is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::domain_engine::weights::build_structural_affinity;
    use karta_model::graph::{Confidence, Edge, Node, Provenance, Relation};

    fn call(src: &str, dst: &str, scope: EdgeScope) -> Edge {
        Edge {
            src: format!("{src}::run"),
            dst: format!("{dst}::run"),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 2,
            scope,
            provenance: Provenance::StaticNormalized,
        }
    }

    fn fixture(
        target: &str,
        counts: [usize; 4],
    ) -> (Graph, AffinityData, Vec<CandidateAssignment>) {
        let mut graph = Graph::new();
        let mut files = vec![target.to_string()];
        for (domain, count) in counts.iter().enumerate() {
            for index in 0..*count {
                files.push(format!("domain{domain}/file{index}.rs"));
            }
        }
        for file in &files {
            graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("{file}::run"),
                label: "run".into(),
                kind: NodeKind::Function,
                file: file.into(),
                line: 1,
                end_line: 2,
                signature: None,
                language: Some("rust".into()),
            });
        }
        for (domain, count) in counts.iter().enumerate() {
            for index in 0..*count {
                graph.add_edge(call(
                    &format!("domain{domain}/file{index}.rs"),
                    target,
                    EdgeScope::Production,
                ));
            }
        }
        let data = build_structural_affinity(&graph, 1.0);
        let assignments = assignments_by_prefix(&data);
        (graph, data, assignments)
    }

    /// 按 `domain{n}/` 前缀派生候选归属；无法解析的文件（如目标文件）落到域 0。
    fn assignments_by_prefix(data: &AffinityData) -> Vec<CandidateAssignment> {
        data.files
            .iter()
            .map(|file| CandidateAssignment {
                domain: file
                    .strip_prefix("domain")
                    .and_then(|rest| rest.split('/').next())
                    .and_then(|domain| domain.parse::<usize>().ok())
                    .or(Some(0)),
                scores: Vec::new(),
                locked: false,
                anchor_direct: false,
                dock: None,
                tier: DomainProvenanceTier::MultiSignalConsensus,
            })
            .collect()
    }

    fn type_only(src: &str, dst: &str) -> Edge {
        Edge {
            src: format!("{src}::consume"),
            dst: format!("{dst}::order"),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 3,
            scope: EdgeScope::TypeOnly,
            provenance: Provenance::StaticNormalized,
        }
    }

    /// 纯类型契约夹具：目标文件只定义结构体，三个域各一个文件类型化引用它。
    fn contract_fixture(target: &str) -> (Graph, AffinityData, Vec<CandidateAssignment>) {
        let mut graph = Graph::new();
        let mut files = vec![target.to_string()];
        for domain in 0..3 {
            files.push(format!("domain{domain}/use{domain}.rs"));
        }
        for file in &files {
            graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
        }
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: format!("{target}::order"),
            label: "order".into(),
            kind: NodeKind::Struct,
            file: target.into(),
            line: 1,
            end_line: 9,
            signature: None,
            language: Some("rust".into()),
        });
        for domain in 0..3 {
            let file = format!("domain{domain}/use{domain}.rs");
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("{file}::consume"),
                label: "consume".into(),
                kind: NodeKind::Function,
                file: file.clone(),
                line: 1,
                end_line: 4,
                signature: None,
                language: Some("rust".into()),
            });
            graph.add_edge(type_only(&file, target));
        }
        let data = build_structural_affinity(&graph, 1.0);
        let assignments = assignments_by_prefix(&data);
        (graph, data, assignments)
    }

    fn position(data: &AffinityData, path: &str) -> usize {
        data.files
            .iter()
            .position(|file| file == path)
            .unwrap_or(usize::MAX)
    }

    /// 复刻真实 Rust crate 根：`domain0/lib.rs` 只有 File 节点，被 domain1/2/3 的
    /// crate 通过 manifest_dep 引用；`forwarded=true` 时它用 references 转发到
    /// `domain0/model.rs`，否则没有可解析的转发目标。
    fn facade_fixture(forwarded: bool) -> (Graph, AffinityData, Vec<CandidateAssignment>) {
        const FACADE: &str = "domain0/lib.rs";
        const IMPL: &str = "domain0/model.rs";
        let mut graph = Graph::new();
        let mut files = vec![FACADE.to_string(), IMPL.to_string()];
        for domain in 1..4 {
            for index in 0..5 {
                files.push(format!("domain{domain}/caller{index}.rs"));
            }
        }
        for file in &files {
            graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
        }
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: format!("{IMPL}::MarketModel"),
            label: "MarketModel".into(),
            kind: NodeKind::Struct,
            file: IMPL.into(),
            line: 1,
            end_line: 4,
            signature: None,
            language: Some("rust".into()),
        });
        if forwarded {
            graph.add_edge(Edge {
                src: format!("file:{FACADE}"),
                dst: format!("{IMPL}::MarketModel"),
                relation: Relation::References,
                confidence: Confidence::Extracted,
                file: Some(FACADE.into()),
                line: 3,
                scope: EdgeScope::Production,
                provenance: Provenance::StaticNormalized,
            });
        }
        for file in files.iter().skip(2) {
            graph.add_edge(Edge {
                src: format!("file:{file}"),
                dst: format!("file:{FACADE}"),
                relation: Relation::ManifestDep,
                confidence: Confidence::Extracted,
                file: Some(file.clone()),
                line: 1,
                scope: EdgeScope::Production,
                provenance: Provenance::ExactCompiler,
            });
        }
        let data = build_structural_affinity(&graph, 1.0);
        let assignments = assignments_by_prefix(&data);
        (graph, data, assignments)
    }

    #[test]
    fn pure_crate_facade_follows_reexported_domain_instead_of_becoming_shared_kernel() {
        let (graph, data, mut assignments) = facade_fixture(true);
        let facade = position(&data, "domain0/lib.rs");
        let implementation = position(&data, "domain0/model.rs");
        let facades = FacadeIndex::build(&graph, &data);
        let (authority, hub) = hits(&data, 15);

        // 它照常接受护栏判定，并确实命中底座正向条件：高扇入、跨三个域的高熵、Author 主导。
        assert!(facades.is_pure(facade));
        assert!(!facades.targets(facade).is_empty());
        assert!(data.incoming_production[facade].len() >= 15);
        assert!(authority[facade] >= hub[facade]);
        assert_eq!(assignments[facade].domain, Some(0));
        assert_eq!(assignments[implementation].domain, Some(0));

        apply_guardrails(&graph, &data, &mut assignments, 4, &BTreeSet::new());
        assert_eq!(
            assignments[facade].domain,
            Some(0),
            "lib.rs 只转发市场实现文件，必须留在市场域而不是 SharedKernel"
        );
        assert_eq!(assignments[facade].dock, None);

        // 如果被转发的实现文件整体属于同一个 Dock（如 fin-types 的共享值对象），
        // 纯门面跟随即同坞，不能出现 src 全进 Dock、lib.rs 单独留在业务域的裂缝。
        let mut docked = assignments.clone();
        docked[implementation].domain = None;
        docked[implementation].dock = Some(DomainDockId::SharedKernel);
        docked[facade].domain = Some(0);
        realign_pure_facades(&data, &mut docked, &facades);
        assert_eq!(docked[facade].domain, None);
        assert_eq!(docked[facade].dock, Some(DomainDockId::SharedKernel));
    }

    #[test]
    fn unresolvable_pure_facade_still_obeys_guardrail() {
        let (graph, data, mut assignments) = facade_fixture(false);
        let facade = position(&data, "domain0/lib.rs");
        let facades = FacadeIndex::build(&graph, &data);
        assert!(facades.targets(facade).is_empty());
        assert!(!facades.is_pure(facade));

        apply_guardrails(&graph, &data, &mut assignments, 4, &BTreeSet::new());
        assert_eq!(assignments[facade].domain, None);
        assert!(
            assignments[facade].dock.is_some(),
            "没有可解析转发目标的纯文件不能仅凭“无自有符号”获得反向豁免"
        );
    }

    #[test]
    fn mixed_or_manifest_only_facade_is_not_guessed_back_into_a_domain() {
        let (graph, data, mut assignments) = facade_fixture(true);
        let facade = position(&data, "domain0/lib.rs");
        let mut facades = FacadeIndex::build(&graph, &data);
        let first = position(&data, "domain0/model.rs");
        let mixed = position(&data, "domain1/caller0.rs");

        // manifest_dep 是 crate 依赖声明，不构成模块转发目标。
        assert_eq!(facades.targets(facade), &BTreeSet::from([first]));

        // 转发目标分属两个域：不做启发式归并，保留守卫原本的 Dock 判定。
        facades.targets_mut(facade).insert(mixed);
        assignments[facade].domain = None;
        assignments[facade].dock = Some(DomainDockId::SharedKernel);
        realign_pure_facades(&data, &mut assignments, &facades);
        assert_eq!(assignments[facade].domain, None);
        assert_eq!(assignments[facade].dock, Some(DomainDockId::SharedKernel));
    }

    #[test]
    fn single_domain_high_fan_in_entity_is_not_stripped() {
        let (graph, data, mut assignments) = fixture("order/model.rs", [25, 1, 0, 0]);
        apply_guardrails(&graph, &data, &mut assignments, 4, &BTreeSet::new());
        let target = data
            .files
            .iter()
            .position(|file| file == "order/model.rs")
            .unwrap_or(0);
        assert_eq!(assignments[target].dock, None);
    }

    #[test]
    fn uniform_cross_domain_logger_is_infra() {
        let (graph, data, mut assignments) = fixture("utils/logger.rs", [2, 2, 2, 2]);
        apply_guardrails(&graph, &data, &mut assignments, 4, &BTreeSet::new());
        let target = data
            .files
            .iter()
            .position(|file| file == "utils/logger.rs")
            .unwrap_or(0);
        assert_eq!(assignments[target].dock, Some(DomainDockId::Infra));
    }

    #[test]
    fn pure_type_contract_is_docked_but_cochange_dominated_contract_is_protected() {
        let (graph, data, mut assignments) = contract_fixture("shared/types.rs");
        let target = position(&data, "shared/types.rs");
        apply_guardrails(&graph, &data, &mut assignments, 3, &BTreeSet::new());
        assert_eq!(assignments[target].dock, Some(DomainDockId::SharedContract));

        // 共变主导时护栏 3 先于纯类型契约生效：契约不得被剥离到 SharedContract。
        let (graph, mut data, mut assignments) = contract_fixture("shared/types.rs");
        let target = position(&data, "shared/types.rs");
        let neighbor = position(&data, "domain0/use0.rs");
        data.cochange[target].insert(neighbor, 10.0);
        apply_guardrails(&graph, &data, &mut assignments, 3, &BTreeSet::new());
        assert_eq!(assignments[target].dock, None);
    }

    #[test]
    fn same_file_contains_edges_do_not_hide_type_only_contracts() {
        let (mut graph, data, mut assignments) = contract_fixture("shared/types.rs");
        // 真实索引会为每个类型定义生成 file → symbol 的 Production/Contains 自边。
        // 这些边若计入占比，3 条 TypeOnly 会被 3 条自边稀释到 50%，契约无法入 Dock。
        for index in 0..3 {
            let symbol = format!("shared/types.rs::Type{index}");
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: symbol.clone(),
                label: format!("Type{index}"),
                kind: NodeKind::Struct,
                file: "shared/types.rs".into(),
                line: index + 2,
                end_line: index + 2,
                signature: None,
                language: Some("rust".into()),
            });
            graph.add_edge(Edge {
                src: "file:shared/types.rs".into(),
                dst: symbol,
                relation: Relation::Contains,
                confidence: Confidence::Extracted,
                file: Some("shared/types.rs".into()),
                line: index + 2,
                scope: EdgeScope::Production,
                provenance: Provenance::StaticNormalized,
            });
        }
        let target = position(&data, "shared/types.rs");
        apply_guardrails(&graph, &data, &mut assignments, 3, &BTreeSet::new());
        assert_eq!(assignments[target].dock, Some(DomainDockId::SharedContract));
    }

    #[test]
    fn supply_side_rejects_hub_dominant_single_domain_orchestrator() {
        let (_graph, mut data, assignments) = fixture("shared/kernel.rs", [3, 3, 3, 3]);
        let target = position(&data, "shared/kernel.rs");
        let downstream = position(&data, "domain0/file0.rs");
        data.outgoing_production[target].insert(downstream);
        // 只向下游一个域转发，但 Hub 强于 Authority：高层编排器必须保留。
        assert!(!supply_side(&data, &assignments, target, 0.10, 0.90));
        // 同形态下 Authority 不弱于 Hub：真正的单域供应商。
        assert!(supply_side(&data, &assignments, target, 0.90, 0.10));
        assert!(supply_side(&data, &assignments, target, 0.50, 0.50));

        // 无出边：纯被依赖的供给侧，任何 HITS 形态都成立。
        data.outgoing_production[target].clear();
        assert!(supply_side(&data, &assignments, target, 0.10, 0.90));

        // 出边跨三个域：即使 Authority 主导也按编排器保留。
        for domain in 0..3 {
            let downstream = position(&data, &format!("domain{domain}/file0.rs"));
            data.outgoing_production[target].insert(downstream);
        }
        assert!(!supply_side(&data, &assignments, target, 0.90, 0.10));
    }
}
