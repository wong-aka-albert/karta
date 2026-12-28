//! 领域引擎总控：种子、PPR、Leiden、护栏、角色与治理投影。

use std::collections::{BTreeMap, BTreeSet};

use karta_analysis::query::PathEdge;
use karta_model::graph::{Confidence, EdgeScope, Graph, Relation};

use super::anchors::extract_anchor_groups;
use super::guardrail::apply_guardrails;
use super::leiden_cpm::leiden_cpm;
use super::lexical::{build_lexical_affinity, top_domain_terms};
use super::metrics::alignment_metrics;
use super::ppr::{fuse_channels, propagate};
use super::roles::{RoleFacts, classify_roles};
use super::types::{
    AffinityData, AnchorGroup, CandidateAssignment, DomainAuditItem, DomainBoundaryRole,
    DomainDockGroup, DomainDockId, DomainEngineOptions, DomainFile, DomainFileEdge,
    DomainGovernanceDomain, DomainGovernanceEdge, DomainGovernanceView, DomainProvenanceTier,
    DomainSignalBreakdown, DomainSignalKind, PprState,
};
use super::weights::{attach_cochange, build_structural_affinity};
use crate::domain::shared::arch_spec::{
    ArchDomainKind, ArchSpec, ReflexionEdgeStates, ReflexionState, evaluate_reflexion,
};
use crate::domain::shared::file_graph::dependency_links;
use karta_model::filter::FilterOptions;

const MAX_FILE_EDGES: usize = 5_000;

/// 共享计算结果：图 1 逻辑树与图 2 视图使用同一个 `view`，增量接口可复用 `ppr`。
#[derive(Debug, Clone)]
pub struct DomainEngineOutput {
    /// 统一治理事实源。
    pub view: DomainGovernanceView,
    /// 稀疏传播状态，供 ACL 局部改派使用。
    pub ppr: PprState,
}

/// 全量管线前半段的可复用中间事实：三通道亲和、锚点、基线域字典与稀疏 PPR 状态。
///
/// 这是整条管线里唯一需要全图重算的部分（结构亲和、稀疏 TF-IDF、锚点抽取与 PPR 传播）。
/// 增量改派直接复用它，只重跑 [`project_state`] 的投影层，三通道不会被重复构建。
pub(crate) struct DomainEngineState {
    /// 结构/词法/共变三通道亲和与文件元数据。
    pub(crate) data: AffinityData,
    /// 互斥业务锚点种子群。
    pub(crate) anchors: Vec<AnchorGroup>,
    /// 基线域字典：spec 声明域 + 锚点域（尚未追加 Leiden 自动域）。
    pub(crate) base_domain_ids: Vec<String>,
    /// 基线域展示名。
    pub(crate) base_domain_labels: Vec<String>,
    /// 基线域种类。
    pub(crate) base_domain_kinds: Vec<ArchDomainKind>,
    /// 基线域父 ID（spec 声明的 parent；锚点/自动域缺省 None）。
    pub(crate) base_domain_parents: Vec<Option<String>>,
    /// 稀疏 PPR 状态（含融合矩阵），增量 ACL 直接在其上更新。
    pub(crate) ppr: PprState,
    /// 前半段产生的降级提醒。
    pub(crate) warnings: Vec<String>,
    /// 进入投影的文件字典下标（`include_tests` 过滤后），顺序稳定。
    pub(crate) selected: Vec<usize>,
    /// 文件级耦合边：只依赖文件集合、与归属无关，因此可缓存复用。
    pub(crate) file_edges: Vec<DomainFileEdge>,
    /// 文件边是否被预算截断。
    pub(crate) edges_truncated: bool,
}

/// 全量管线「中间事实 + 治理投影」会话：增量改派复用中间事实，只重算投影层。
pub(crate) struct DomainEngineSession {
    /// 前半段可复用事实。
    pub(crate) state: DomainEngineState,
    /// 统一治理事实源。
    pub(crate) view: DomainGovernanceView,
}

impl DomainEngineSession {
    /// 用同一条中间事实链重跑投影层（归属候选、护栏、角色、分组、边、审计）。
    pub(crate) fn reproject(
        &mut self,
        graph: &Graph,
        spec: Option<&ArchSpec>,
        options: &DomainEngineOptions,
    ) {
        self.view = project_state(graph, spec, options, &self.state);
    }
}

/// 零配置领域发现。
pub fn compute_domains(graph: &Graph, options: &DomainEngineOptions) -> DomainEngineOutput {
    compute_domains_with_spec(graph, None, options)
}

/// 配置 + 自动发现的完整领域管线。
pub fn compute_domains_with_spec(
    graph: &Graph,
    spec: Option<&ArchSpec>,
    options: &DomainEngineOptions,
) -> DomainEngineOutput {
    let state = discover_state(graph, spec, options);
    let view = project_state(graph, spec, options, &state);
    DomainEngineOutput {
        view,
        ppr: state.ppr,
    }
}

/// 完整管线 + 可复用中间事实；增量缓存用它建立首份会话。
pub(crate) fn compute_domain_session(
    graph: &Graph,
    spec: Option<&ArchSpec>,
    options: &DomainEngineOptions,
) -> DomainEngineSession {
    let state = discover_state(graph, spec, options);
    let view = project_state(graph, spec, options, &state);
    DomainEngineSession { state, view }
}

/// 管线前半段：三通道亲和、锚点、基线域字典与 PPR 传播。
fn discover_state(
    graph: &Graph,
    spec: Option<&ArchSpec>,
    options: &DomainEngineOptions,
) -> DomainEngineState {
    let mut options = options.clone();
    if let Some(spec) = spec {
        options.discovery = spec.discovery.clone();
    }
    let mut warnings = Vec::new();
    let mut data = build_structural_affinity(graph, options.discovery.sarf_beta);
    if options.lexical {
        let lexical = build_lexical_affinity(graph, &data.files);
        data.lexical = lexical.matrix;
        data.lexical_terms = lexical.terms;
    }
    if options.cochange && graph.cochange.is_some() {
        attach_cochange(graph.cochange.as_ref(), &mut data);
    } else if options.cochange && !data.files.is_empty() {
        warnings
            .push("没有可用 Git 共变快照；共变通道自动降级，其余通道按行重新归一化".to_string());
    }
    let anchors = if options.anchors {
        extract_anchor_groups(graph, &data, spec)
    } else {
        Vec::new()
    };
    if anchors.is_empty() && !data.files.is_empty() {
        warnings.push(
            "未发现表写入/路由/RPC/MCP/事件发布锚点；无锚点子图使用确定性 Leiden CPM".to_string(),
        );
    }

    let mut domain_ids = Vec::<String>::new();
    let mut domain_labels = Vec::<String>::new();
    let mut domain_kinds = Vec::<ArchDomainKind>::new();
    let mut domain_parents = Vec::<Option<String>>::new();
    if let Some(spec) = spec {
        for domain in &spec.domains {
            domain_ids.push(domain.id.clone());
            domain_labels.push(domain.display_label().to_string());
            domain_kinds.push(domain.kind);
            domain_parents.push(domain.parent.clone());
        }
    }
    for anchor in &anchors {
        if !domain_ids.contains(&anchor.id) {
            domain_ids.push(anchor.id.clone());
            domain_labels.push(anchor.label.clone());
            domain_kinds.push(ArchDomainKind::Closed);
            domain_parents.push(None);
        }
    }

    let mut seeds = vec![BTreeMap::<usize, f64>::new(); data.len()];
    let mut locked = vec![None; data.len()];
    let mut anchor_direct = vec![false; data.len()];
    if let Some(spec) = spec {
        for file in 0..data.len() {
            // 与 ArchSpec::domain_of 同一优先级：全局 pin > 最深 locked > 最深 matches > 声明序。
            // 口径约定：未锁定重叠域也只取单一胜出者作为种子（不做跨分支多候选软竞争），
            // 这样种子归属、最终 domain 归属与 reflexion 的 pair 判定都使用同一个 DomainTree 结论。
            let Some(domain) = spec.domain_of(&data.files[file]) else {
                continue;
            };
            let Some(domain_index) = domain_ids.iter().position(|id| id == &domain.id) else {
                continue;
            };
            seeds[file].insert(domain_index, 1.0);
            if domain.pins(&data.files[file]) || domain.locked {
                locked[file] = Some(domain_index);
            }
        }
    }
    for anchor in &anchors {
        let Some(domain) = domain_ids.iter().position(|id| id == &anchor.id) else {
            continue;
        };
        for file in &anchor.files {
            anchor_direct[*file] = true;
            if locked[*file].is_none() {
                seeds[*file].insert(domain, 1.0);
            }
        }
    }
    for seed in &mut seeds {
        normalize_scores(seed);
    }
    let ppr = if options.ppr {
        propagate(
            &data,
            domain_ids.clone(),
            seeds,
            locked.clone(),
            &options.discovery,
            options.max_iterations,
        )
    } else {
        let scores = seeds
            .iter()
            .map(|seed| {
                let mut row = seed
                    .iter()
                    .map(|(domain, score)| (*domain as u32, *score))
                    .collect::<Vec<_>>();
                row.sort_by(|(left_domain, left_score), (right_domain, right_score)| {
                    right_score
                        .total_cmp(left_score)
                        .then_with(|| left_domain.cmp(right_domain))
                });
                row.truncate(4);
                row
            })
            .collect();
        PprState {
            files: data.files.clone(),
            domains: domain_ids.clone(),
            scores,
            iterations: 0,
            fused: fuse_channels(&data, &options.discovery),
            seeds,
            locked: locked.clone(),
            alpha: options.discovery.ppr_alpha,
        }
    };
    // 进入投影的文件字典与文件级边只依赖图与过滤参数，与归属无关，因此在这里一次算好。
    let selected = (0..data.len())
        .filter(|file| options.include_tests || data.production[*file])
        .collect::<Vec<usize>>();
    let selected_paths = selected
        .iter()
        .map(|file| data.files[*file].clone())
        .collect::<Vec<_>>();
    let (file_edges, edges_truncated) = build_file_edges(
        graph,
        &selected_paths,
        options.include_tests,
        options.exact_only,
    );
    DomainEngineState {
        data,
        anchors,
        base_domain_ids: domain_ids,
        base_domain_labels: domain_labels,
        base_domain_kinds: domain_kinds,
        base_domain_parents: domain_parents,
        ppr,
        warnings,
        selected,
        file_edges,
        edges_truncated,
    }
}

/// 管线后半段：由中间事实派生治理投影。
///
/// 归属候选、孤儿接纳、护栏、测试继承、角色、文件事实、分组、域间边与审计队列全部
/// 集中在这里，全量入口与增量改派共用同一份实现，口径不会分叉。
fn project_state(
    graph: &Graph,
    spec: Option<&ArchSpec>,
    options: &DomainEngineOptions,
    state: &DomainEngineState,
) -> DomainGovernanceView {
    let mut options = options.clone();
    if let Some(spec) = spec {
        options.discovery = spec.discovery.clone();
    }
    let data = &state.data;
    let anchors = &state.anchors;
    let ppr = &state.ppr;
    let mut domain_ids = state.base_domain_ids.clone();
    let mut domain_labels = state.base_domain_labels.clone();
    let mut domain_kinds = state.base_domain_kinds.clone();
    let mut domain_parents = state.base_domain_parents.clone();
    let mut anchor_direct = vec![false; data.len()];
    for anchor in anchors {
        for file in &anchor.files {
            anchor_direct[*file] = true;
        }
    }
    let mut assignments = initial_assignments(data, ppr, &ppr.locked, &anchor_direct);

    // 显式开放域不等待自动剥离，直接进入对应 Dock；不要求用户额外写 locked = true。
    if let Some(spec) = spec {
        for file in 0..data.len() {
            let Some(domain) = spec.domain_of(&data.files[file]) else {
                continue;
            };
            if domain.kind == ArchDomainKind::Open {
                assignments[file].dock = Some(configured_open_dock(&domain.id));
                assignments[file].domain = None;
                assignments[file].scores.clear();
                assignments[file].tier = DomainProvenanceTier::ExplicitRule;
            }
        }
    }

    adopt_and_cluster_orphans(
        data,
        &options,
        &mut domain_ids,
        &mut domain_labels,
        &mut domain_kinds,
        &mut domain_parents,
        &mut assignments,
    );
    if options.guardrails {
        let anchor_files = anchors
            .iter()
            .flat_map(|anchor| anchor.files.iter().copied())
            .collect::<BTreeSet<_>>();
        apply_guardrails(
            graph,
            data,
            &mut assignments,
            domain_ids.len(),
            &anchor_files,
        );
    }
    inherit_test_domains(graph, data, &mut assignments);

    let roles = classify_roles(graph, data, &assignments, spec);
    let mut files = Vec::with_capacity(state.selected.len());
    for file in &state.selected {
        files.push(build_domain_file(
            data,
            &assignments,
            &domain_ids,
            &domain_labels,
            anchors,
            &options,
            &roles,
            *file,
        ));
    }
    let metrics = alignment_metrics(&files);
    let reflexion = spec.map(|spec| {
        let filters = FilterOptions {
            hide_tests: !options.include_tests,
            extracted_only: options.exact_only,
            ..FilterOptions::default()
        };
        let evaluation = evaluate_reflexion(graph, spec, &filters);
        let states = evaluation.edge_states();
        let view = evaluation.into_view(&crate::domain::shared::arch_spec::ReflexionOptions {
            filters,
            ..crate::domain::shared::arch_spec::ReflexionOptions::default()
        });
        (view, states)
    });
    // 文件边的边界越界标记依赖角色与归属（增量改派也会改变角色），因此在投影层现算。
    let mut file_edges = state.file_edges.clone();
    annotate_boundary_violations(&mut file_edges, &files);
    let edges = build_domain_edges(
        &file_edges,
        &files,
        reflexion.as_ref().map(|(_, states)| states),
    );
    let (mut domains, dock) = build_domain_groups(
        &files,
        &domain_ids,
        &domain_labels,
        &domain_kinds,
        &domain_parents,
        &file_edges,
    );
    // 自动锚点若全部落在其它域的 P0 锁内，不应留下零文件“空壳域”；显式声明的空域仍保留。
    domains.retain(|domain| {
        domain.file_count > 0 || spec.is_some_and(|spec| spec.domain(&domain.id).is_some())
    });
    // 契约：这里保留的显式纯分组容器（0 文件、有子域）是 Alluvial 父链折叠与父域标签解析的依据，
    // 不得在引擎投影阶段删除；前端 DomainGovernanceView / DomainOutline 展示层负责过滤空壳卡片。
    let (audit_queue, audit_truncated) =
        build_audit_queue(graph, data, &files, options.audit_limit);
    // 单文件展开数据：随治理投影同步下发，前端点 + / − 不再发第二请求。
    // 按业务域分组传入：跨文件符号只认同域文件之间的连线，避免把跨域库调用误算成 L2 内部连线。
    let domain_files: Vec<Vec<String>> = domains
        .iter()
        .map(|domain| domain.files.iter().map(|file| file.file.clone()).collect())
        .collect();
    let (file_symbols, symbol_edges) = crate::domain::domain_model::build_domain_file_symbols(
        graph,
        &domain_files,
        options.include_tests,
        options.exact_only,
    );
    DomainGovernanceView {
        domains,
        dock,
        edges,
        file_edges,
        file_symbols,
        symbol_edges,
        audit_queue,
        metrics,
        reflexion: reflexion.map(|(view, _)| view),
        warnings: state.warnings.clone(),
        truncated: state.edges_truncated || audit_truncated,
    }
}

/// 只取治理投影的便捷入口。
pub fn domain_governance_view(
    graph: &Graph,
    spec: Option<&ArchSpec>,
    options: &DomainEngineOptions,
) -> DomainGovernanceView {
    compute_domains_with_spec(graph, spec, options).view
}

fn normalize_scores(scores: &mut BTreeMap<usize, f64>) {
    let sum = scores.values().sum::<f64>();
    if sum > 0.0 {
        for score in scores.values_mut() {
            *score /= sum;
        }
    }
}

fn initial_assignments(
    data: &AffinityData,
    ppr: &PprState,
    locked: &[Option<usize>],
    anchor_direct: &[bool],
) -> Vec<CandidateAssignment> {
    (0..data.len())
        .map(|file| {
            let scores = ppr.scores[file]
                .iter()
                .map(|(domain, score)| (*domain as usize, *score))
                .collect::<Vec<_>>();
            let domain = locked[file].or_else(|| scores.first().map(|(domain, _)| *domain));
            let active_channels = usize::from(!data.structural[file].is_empty())
                + usize::from(!data.lexical[file].is_empty())
                + usize::from(!data.cochange[file].is_empty());
            let tier = if locked[file].is_some() {
                DomainProvenanceTier::ExplicitRule
            } else if anchor_direct[file] {
                DomainProvenanceTier::AnchorDirect
            } else if active_channels >= 2 {
                DomainProvenanceTier::MultiSignalConsensus
            } else {
                DomainProvenanceTier::SingleSignalPropagated
            };
            CandidateAssignment {
                domain,
                scores,
                locked: locked[file].is_some(),
                anchor_direct: anchor_direct[file],
                dock: None,
                tier,
            }
        })
        .collect()
}

fn configured_open_dock(id: &str) -> DomainDockId {
    let lower = id.to_ascii_lowercase();
    if lower.contains("contract") || lower.contains("dto") {
        DomainDockId::SharedContract
    } else if lower.contains("infra") || lower.contains("util") {
        DomainDockId::Infra
    } else {
        DomainDockId::SharedKernel
    }
}

fn adopt_and_cluster_orphans(
    data: &AffinityData,
    options: &DomainEngineOptions,
    domain_ids: &mut Vec<String>,
    domain_labels: &mut Vec<String>,
    domain_kinds: &mut Vec<ArchDomainKind>,
    domain_parents: &mut Vec<Option<String>>,
    assignments: &mut [CandidateAssignment],
) {
    let fused = fuse_channels(data, &options.discovery);
    let mut eligible = vec![false; data.len()];
    let mut pending = vec![false; data.len()];
    let mut coverage = vec![0.0; data.len()];

    // 第一遍只判定并清空所有待处理孤儿，形成一份稳定的“非孤儿”快照。
    // 不能边读边写：否则 a 会先吸到 b 的弱域，b 再反过来吸 a，结果依赖文件名字典序。
    for file in 0..data.len() {
        if !data.production[file] || assignments[file].locked || assignments[file].dock.is_some() {
            continue;
        }
        let score = assignments[file]
            .scores
            .first()
            .map(|(_, score)| *score)
            .unwrap_or(0.0);
        if assignments[file].domain.is_none() || score < options.coverage_threshold {
            pending[file] = true;
            coverage[file] = score;
            assignments[file].domain = None;
            assignments[file].scores.clear();
        }
    }

    // 第二遍只基于非孤儿快照做 ACDC 接纳；没有可用邻居才进入 Leiden / Unassigned。
    for file in 0..data.len() {
        if !pending[file] {
            continue;
        }
        let mut neighbor_domains = BTreeMap::<usize, f64>::new();
        for (neighbor, weight) in &fused[file] {
            if pending[*neighbor] {
                continue;
            }
            // ACDC 接纳的是主导已归属邻居，不应只认 P0/锚点锁；否则词法或共变
            // 已连到正确业务域的接口文件仍会被误拆成新社区。
            if let Some(domain) = assignments[*neighbor].domain {
                *neighbor_domains.entry(domain).or_insert(0.0) += *weight;
            }
        }
        if let Some((domain, _)) = neighbor_domains.into_iter().max_by(
            |(left_domain, left_weight), (right_domain, right_weight)| {
                left_weight
                    .total_cmp(right_weight)
                    .then_with(|| right_domain.cmp(left_domain))
            },
        ) {
            assignments[file].domain = Some(domain);
            assignments[file].scores = vec![(domain, coverage[file].max(0.08))];
            assignments[file].tier = DomainProvenanceTier::SingleSignalPropagated;
        } else {
            eligible[file] = true;
        }
    }
    if !eligible.iter().any(|eligible| *eligible) {
        return;
    }
    if !options.leiden {
        for (file, eligible) in eligible.into_iter().enumerate() {
            if eligible {
                assignments[file].dock = Some(DomainDockId::Unassigned);
                assignments[file].tier = DomainProvenanceTier::UnsupervisedCluster;
            }
        }
        return;
    }
    let communities = leiden_cpm(&fused, &eligible, options.discovery.leiden_gamma);
    let mut members = BTreeMap::<usize, Vec<usize>>::new();
    for (file, community) in communities.into_iter().enumerate() {
        if let Some(community) = community {
            members.entry(community).or_default().push(file);
        }
    }
    for (_, members) in members {
        if members.len() == 1 && fused[members[0]].is_empty() {
            assignments[members[0]].dock = Some(DomainDockId::Unassigned);
            assignments[members[0]].tier = DomainProvenanceTier::UnsupervisedCluster;
            continue;
        }
        let terms = top_domain_terms(&data.lexical_terms, &members, 3);
        let base = terms.first().map(String::as_str).unwrap_or("domain");
        let mut id = slug(base);
        if domain_ids.contains(&id) {
            id = format!("auto_{id}");
        }
        let original = id.clone();
        let mut suffix = 2;
        while domain_ids.contains(&id) {
            id = format!("{original}_{suffix}");
            suffix += 1;
        }
        let domain = domain_ids.len();
        domain_ids.push(id.clone());
        domain_labels.push(if terms.is_empty() {
            format!("Domain {}", domain + 1)
        } else {
            terms.join(" · ")
        });
        domain_kinds.push(ArchDomainKind::Closed);
        domain_parents.push(None);
        for file in members {
            assignments[file].domain = Some(domain);
            assignments[file].scores = vec![(domain, 1.0)];
            assignments[file].tier = DomainProvenanceTier::UnsupervisedCluster;
        }
    }
}

fn slug(raw: &str) -> String {
    let mut output = String::new();
    for character in raw.chars() {
        if character.is_ascii_alphanumeric() {
            output.push(character.to_ascii_lowercase());
        } else if !output.ends_with('_') {
            output.push('_');
        }
    }
    let output = output.trim_matches('_');
    if output.is_empty() {
        "domain".into()
    } else {
        output.into()
    }
}

fn inherit_test_domains(
    graph: &Graph,
    data: &AffinityData,
    assignments: &mut [CandidateAssignment],
) {
    let file_ids: BTreeMap<&str, usize> = data
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| (file.as_str(), index))
        .collect();
    let mut votes = BTreeMap::<usize, BTreeMap<usize, usize>>::new();
    for edge in graph.edges() {
        if matches!(edge.relation, Relation::Contains | Relation::Defines) {
            continue;
        }
        let src = graph
            .node(&edge.src)
            .and_then(|node| file_ids.get(node.file.as_str()))
            .copied();
        let dst = graph
            .node(&edge.dst)
            .and_then(|node| file_ids.get(node.file.as_str()))
            .copied();
        let (Some(src), Some(dst)) = (src, dst) else {
            continue;
        };
        let (test, production) = if !data.production[src] && data.production[dst] {
            (src, dst)
        } else if !data.production[dst] && data.production[src] {
            (dst, src)
        } else {
            continue;
        };
        if let Some(domain) = assignments[production].domain {
            *votes.entry(test).or_default().entry(domain).or_insert(0) += 1;
        }
    }
    for test in 0..data.len() {
        if data.production[test] || assignments[test].locked {
            continue;
        }
        if let Some((domain, _)) = votes.get(&test).into_iter().flatten().max_by(
            |(left_domain, left_count), (right_domain, right_count)| {
                left_count
                    .cmp(right_count)
                    .then_with(|| right_domain.cmp(left_domain))
            },
        ) {
            assignments[test].domain = Some(*domain);
            assignments[test].dock = None;
            assignments[test].scores = vec![(*domain, 1.0)];
            assignments[test].tier = DomainProvenanceTier::SingleSignalPropagated;
        } else if assignments[test].domain.is_none() {
            assignments[test].dock = Some(DomainDockId::Unassigned);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_domain_file(
    data: &AffinityData,
    assignments: &[CandidateAssignment],
    domain_ids: &[String],
    domain_labels: &[String],
    anchors: &[AnchorGroup],
    options: &DomainEngineOptions,
    roles: &[RoleFacts],
    file: usize,
) -> DomainFile {
    let assignment = &assignments[file];
    let domain_id = assignment
        .domain
        .and_then(|domain| domain_ids.get(domain))
        .cloned()
        .or_else(|| assignment.dock.map(|dock| dock.as_str().to_string()))
        .unwrap_or_else(|| "unassigned".to_string());
    let domain_label = assignment
        .domain
        .and_then(|domain| domain_labels.get(domain))
        .cloned()
        .or_else(|| assignment.dock.map(|dock| dock.label().to_string()));
    let mut distribution = assignment.scores.clone();
    let sum = distribution.iter().map(|(_, score)| *score).sum::<f64>();
    if sum > 0.0 {
        for (_, score) in &mut distribution {
            *score /= sum;
        }
    } else if assignment.domain.is_some() || assignment.dock.is_some() {
        distribution = vec![(assignment.domain.unwrap_or(0), 1.0)];
    }
    distribution.sort_by(|(left_domain, left_score), (right_domain, right_score)| {
        right_score
            .total_cmp(left_score)
            .then_with(|| left_domain.cmp(right_domain))
    });
    let p1 = distribution.first().map(|(_, score)| *score).unwrap_or(0.0);
    let p2 = distribution.get(1).map(|(_, score)| *score).unwrap_or(0.0);
    let margin = (p1 - p2).max(0.0);
    let entropy = if distribution.len() <= 1 {
        0.0
    } else {
        (-distribution
            .iter()
            .filter(|(_, score)| *score > 0.0)
            .map(|(_, score)| score * score.ln())
            .sum::<f64>()
            / (distribution.len() as f64).ln())
        .clamp(0.0, 1.0)
    };
    let confidence = if assignment.dock == Some(DomainDockId::Unassigned) {
        0.0
    } else {
        (0.50 * p1 + 0.30 * margin + 0.20 * (1.0 - entropy))
            .min(assignment.tier.cap())
            .clamp(0.0, 1.0)
    };
    let signals = signal_breakdown(data, assignments, domain_ids, anchors, options, file);
    let conflict = margin < 0.15 && channel_conflict(data, assignments, file);
    let secondary_domain = distribution
        .get(1)
        .filter(|(_, score)| *score >= 0.20)
        .and_then(|(domain, _)| domain_ids.get(*domain))
        .cloned();
    DomainFile {
        file: data.files[file].clone(),
        domain_id,
        domain_label,
        boundary_role: roles[file].primary,
        confidence,
        entropy,
        churn_score: data.churn_score[file],
        revision_count: data.revision_count[file],
        loc: data.loc[file],
        margin,
        secondary_domain,
        provenance_tier: assignment.tier,
        conflict,
        signals,
        secondary_roles: roles[file].secondary_roles.clone(),
        encapsulation_leak: roles[file].encapsulation_leak,
        leak_evidence: roles[file].leak_evidence.clone(),
        mixed_direct_db_access: roles[file].mixed_direct_db_access,
        is_pure_facade: roles[file].is_pure_facade,
        line: roles[file].line,
    }
}

fn channel_support(
    row: &BTreeMap<usize, f64>,
    assignments: &[CandidateAssignment],
    domain: usize,
) -> (f64, BTreeMap<usize, f64>) {
    let mut by_domain = BTreeMap::<usize, f64>::new();
    let mut total = 0.0;
    for (neighbor, weight) in row {
        if let Some(neighbor_domain) = assignments[*neighbor].domain {
            *by_domain.entry(neighbor_domain).or_insert(0.0) += *weight;
            total += *weight;
        }
    }
    let support = if total > 0.0 {
        by_domain.get(&domain).copied().unwrap_or(0.0) / total
    } else {
        0.0
    };
    (support, by_domain)
}

fn signal_breakdown(
    data: &AffinityData,
    assignments: &[CandidateAssignment],
    domain_ids: &[String],
    anchors: &[AnchorGroup],
    options: &DomainEngineOptions,
    file: usize,
) -> Vec<DomainSignalBreakdown> {
    let Some(domain) = assignments[file].domain else {
        return vec![
            DomainSignalKind::Struct,
            DomainSignalKind::Anchor,
            DomainSignalKind::Lexical,
            DomainSignalKind::Cochange,
            DomainSignalKind::P0,
        ]
        .into_iter()
        .map(|kind| DomainSignalBreakdown {
            kind,
            contribution: 0.0,
            evidence: Vec::new(),
        })
        .collect();
    };
    let (struct_support, _) = channel_support(&data.structural[file], assignments, domain);
    let (lex_support, _) = channel_support(&data.lexical[file], assignments, domain);
    let (git_support, _) = channel_support(&data.cochange[file], assignments, domain);
    let p0 = f64::from(assignments[file].locked);
    let anchor = f64::from(assignments[file].anchor_direct);
    let mut contributions = [
        struct_support * options.discovery.struct_weight,
        anchor * 0.95,
        lex_support * options.discovery.lexical_weight,
        git_support * options.discovery.cochange_weight,
        p0,
    ];
    let sum = contributions.iter().sum::<f64>();
    if sum > 0.0 {
        for value in &mut contributions {
            *value /= sum;
        }
    }
    let mut structural_evidence = Vec::new();
    let mut lexical_evidence = BTreeMap::<String, f64>::new();
    let mut git_evidence = Vec::new();
    // 三通道稀疏矩阵只保留有效边：遍历其并集即可覆盖全部证据键，
    // 不再对每个文件线性扫全域（原 O(|V|²)）。
    let mut neighbors = BTreeSet::new();
    neighbors.extend(data.structural[file].keys().copied());
    neighbors.extend(data.lexical[file].keys().copied());
    neighbors.extend(data.cochange[file].keys().copied());
    for neighbor in neighbors {
        if assignments[neighbor].domain != Some(domain) || neighbor == file {
            continue;
        }
        if let Some(evidence) = data.structural_evidence.get(&(file, neighbor)) {
            structural_evidence.extend(evidence.iter().cloned());
        }
        for (token, weight) in &data.lexical_terms[file] {
            if let Some(neighbor_weight) = data.lexical_terms[neighbor].get(token) {
                *lexical_evidence.entry(token.clone()).or_insert(0.0) +=
                    weight.min(*neighbor_weight);
            }
        }
        if let Some(evidence) = data.cochange_evidence.get(&(file, neighbor)) {
            git_evidence.push(evidence.clone());
        }
    }
    structural_evidence.sort();
    structural_evidence.dedup();
    structural_evidence.truncate(3);
    let mut lexical_evidence: Vec<(String, f64)> = lexical_evidence.into_iter().collect();
    lexical_evidence.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    let lexical_evidence = lexical_evidence
        .into_iter()
        .take(3)
        .map(|(token, _)| token)
        .collect();
    git_evidence.sort();
    git_evidence.dedup();
    git_evidence.truncate(3);
    let anchor_evidence = anchors
        .iter()
        .filter(|anchor| anchor.files.contains(&file))
        .flat_map(|anchor| anchor.evidence.iter().cloned())
        .take(3)
        .collect();
    let p0_evidence = if assignments[file].locked {
        let label = domain_ids
            .get(domain)
            .cloned()
            .unwrap_or_else(|| domain.to_string());
        vec![format!("locked/pinned → {label}")]
    } else {
        Vec::new()
    };
    vec![
        DomainSignalBreakdown {
            kind: DomainSignalKind::Struct,
            contribution: contributions[0],
            evidence: structural_evidence,
        },
        DomainSignalBreakdown {
            kind: DomainSignalKind::Anchor,
            contribution: contributions[1],
            evidence: anchor_evidence,
        },
        DomainSignalBreakdown {
            kind: DomainSignalKind::Lexical,
            contribution: contributions[2],
            evidence: lexical_evidence,
        },
        DomainSignalBreakdown {
            kind: DomainSignalKind::Cochange,
            contribution: contributions[3],
            evidence: git_evidence,
        },
        DomainSignalBreakdown {
            kind: DomainSignalKind::P0,
            contribution: contributions[4],
            evidence: p0_evidence,
        },
    ]
}

fn channel_conflict(data: &AffinityData, assignments: &[CandidateAssignment], file: usize) -> bool {
    let mut winners = BTreeSet::new();
    for row in [
        &data.structural[file],
        &data.lexical[file],
        &data.cochange[file],
    ] {
        let (_, by_domain) = channel_support(row, assignments, usize::MAX);
        if let Some((domain, _)) = by_domain.into_iter().max_by(|left, right| {
            left.1
                .total_cmp(&right.1)
                .then_with(|| right.0.cmp(&left.0))
        }) {
            winners.insert(domain);
        }
    }
    if assignments[file].anchor_direct
        && let Some(domain) = assignments[file].domain
    {
        winners.insert(domain);
    }
    winners.len() >= 2
}

#[derive(Default)]
struct FileEdgeAccumulator {
    ref_count: usize,
    samples: Vec<PathEdge>,
    relations: BTreeMap<String, usize>,
    inferred_ref_count: usize,
    test_ref_count: usize,
}

fn build_file_edges(
    graph: &Graph,
    selected: &[String],
    include_tests: bool,
    exact_only: bool,
) -> (Vec<DomainFileEdge>, bool) {
    let selected = selected.iter().map(String::as_str).collect::<BTreeSet<_>>();
    let filters = FilterOptions {
        // 与 `DomainEngineOptions.include_tests` 严格同口径：隐藏测试时不仅裁剪测试文件，
        // 也过滤生产文件内 `EdgeScope::Test`（如 `#[cfg(test)]`）的引用，保证 `file_edges`
        // 与同 filters 的 contributing 证据树总数/文件对一致。
        hide_tests: !include_tests,
        include_type_only: true,
        extracted_only: exact_only,
        ..FilterOptions::default()
    };
    let mut aggregated = BTreeMap::<(String, String), FileEdgeAccumulator>::new();
    for link in dependency_links(graph, &filters) {
        if !selected.contains(link.src_file.as_str())
            || !selected.contains(link.dst_file.as_str())
            || link.src_file == link.dst_file
        {
            continue;
        }
        let edge = graph.edges().get(link.edge_id as usize);
        let entry = aggregated
            .entry((link.src_file, link.dst_file))
            .or_default();
        entry.ref_count += 1;
        if entry.samples.len() < 10 {
            entry.samples.push(link.evidence.clone());
        }
        *entry
            .relations
            .entry(link.evidence.relation.as_str().to_string())
            .or_default() += 1;
        if let Some(edge) = edge {
            if edge.confidence == Confidence::Inferred {
                entry.inferred_ref_count += 1;
            }
            if matches!(edge.scope, EdgeScope::Test | EdgeScope::BuildDev) {
                entry.test_ref_count += 1;
            }
        }
    }
    let truncated = aggregated.len() > MAX_FILE_EDGES;
    let edges = aggregated
        .into_iter()
        .take(MAX_FILE_EDGES)
        .map(|((src, dst), accumulator)| {
            let mut samples = accumulator.samples;
            samples.sort_by(|left, right| {
                left.file
                    .cmp(&right.file)
                    .then_with(|| left.line.cmp(&right.line))
                    .then_with(|| left.src.cmp(&right.src))
            });
            DomainFileEdge {
                src,
                dst,
                ref_count: accumulator.ref_count,
                sample_callsites: samples,
                relations: accumulator.relations,
                boundary_violation: false,
                inferred_ref_count: accumulator.inferred_ref_count,
                test_ref_count: accumulator.test_ref_count,
            }
        })
        .collect();
    (edges, truncated)
}

/// 同一业务域内按四角色列序标注越界文件边。
///
/// 角色列序沿用 [`role_rank`]：`Entrypoint(0) → ExportedApi(1) → Internal(2) → DataAccess(3)`。
/// 同列或向相邻右列（`dst == src + 1`）是正常依赖；逆向（`dst < src`）或跨两级及以上
/// （`dst > src + 1`，如 `Entrypoint → DataAccess`）记为越界。仅同一业务域两端参与计算，
/// Dock 与跨域边不标。
fn annotate_boundary_violations(file_edges: &mut [DomainFileEdge], files: &[DomainFile]) {
    let index = files
        .iter()
        .map(|file| {
            (
                file.file.as_str(),
                (file.domain_id.as_str(), file.boundary_role),
            )
        })
        .collect::<BTreeMap<_, _>>();
    for edge in file_edges {
        let Some((src_domain, src_role)) = index.get(edge.src.as_str()).copied() else {
            continue;
        };
        let Some((dst_domain, dst_role)) = index.get(edge.dst.as_str()).copied() else {
            continue;
        };
        if src_domain != dst_domain || is_dock_domain_id(src_domain) {
            continue;
        }
        let src_rank = role_rank(src_role);
        let dst_rank = role_rank(dst_role);
        edge.boundary_violation = dst_rank < src_rank || dst_rank > src_rank + 1;
    }
}

fn is_dock_domain_id(id: &str) -> bool {
    [
        DomainDockId::SharedKernel,
        DomainDockId::SharedContract,
        DomainDockId::Infra,
        DomainDockId::Unassigned,
    ]
    .into_iter()
    .any(|dock| dock.as_str() == id)
}

#[derive(Default)]
struct DomainEdgeAccumulator {
    ref_count: usize,
    file_pairs: BTreeSet<(String, String)>,
    relation_counts: BTreeMap<String, usize>,
    inferred_ref_count: usize,
    test_ref_count: usize,
    samples: Vec<PathEdge>,
}

fn build_domain_edges(
    file_edges: &[DomainFileEdge],
    files: &[DomainFile],
    rule_states: Option<&ReflexionEdgeStates>,
) -> Vec<DomainGovernanceEdge> {
    let domains = files
        .iter()
        .map(|file| (file.file.as_str(), file.domain_id.as_str()))
        .collect::<BTreeMap<_, _>>();
    let mut aggregated = BTreeMap::<(String, String), DomainEdgeAccumulator>::new();
    for edge in file_edges {
        let (Some(src), Some(dst)) = (
            domains.get(edge.src.as_str()),
            domains.get(edge.dst.as_str()),
        ) else {
            continue;
        };
        if src == dst {
            continue;
        }
        let entry = aggregated
            .entry(((*src).to_string(), (*dst).to_string()))
            .or_default();
        entry.ref_count += edge.ref_count;
        entry
            .file_pairs
            .insert((edge.src.clone(), edge.dst.clone()));
        for (relation, count) in &edge.relations {
            *entry.relation_counts.entry(relation.clone()).or_default() += *count;
        }
        entry.inferred_ref_count += edge.inferred_ref_count;
        entry.test_ref_count += edge.test_ref_count;
        for sample in &edge.sample_callsites {
            if entry.samples.len() < 10 {
                entry.samples.push(sample.clone());
            }
        }
    }
    aggregated
        .into_iter()
        .map(|((src, dst), accumulator)| {
            let rule = rule_states.and_then(|states| states.get(&(src.clone(), dst.clone())));
            DomainGovernanceEdge {
                src,
                dst,
                state: rule
                    .map(|(state, _)| *state)
                    .unwrap_or(ReflexionState::Unmapped),
                ref_count: accumulator.ref_count,
                unique_file_pairs: accumulator.file_pairs.len(),
                relation_counts: accumulator.relation_counts,
                inferred_ref_count: accumulator.inferred_ref_count,
                test_ref_count: accumulator.test_ref_count,
                sample_callsites: accumulator.samples,
                reason: rule.and_then(|(_, reason)| reason.clone()),
            }
        })
        .collect()
}

fn build_domain_groups(
    files: &[DomainFile],
    domain_ids: &[String],
    domain_labels: &[String],
    domain_kinds: &[ArchDomainKind],
    domain_parents: &[Option<String>],
    file_edges: &[DomainFileEdge],
) -> (Vec<DomainGovernanceDomain>, Vec<DomainDockGroup>) {
    let mut domains = domain_ids
        .iter()
        .enumerate()
        .map(|(index, id)| DomainGovernanceDomain {
            id: id.clone(),
            label: domain_labels[index].clone(),
            kind: domain_kinds[index],
            parent: domain_parents.get(index).cloned().flatten(),
            file_count: 0,
            loc: 0,
            files: Vec::new(),
            smells: Vec::new(),
            instability: 0.0,
        })
        .collect::<Vec<_>>();
    let mut dock = [
        DomainDockId::SharedKernel,
        DomainDockId::SharedContract,
        DomainDockId::Infra,
        DomainDockId::Unassigned,
    ]
    .into_iter()
    .map(|id| DomainDockGroup {
        id,
        label: id.label().to_string(),
        files: Vec::new(),
    })
    .collect::<Vec<_>>();
    // 文件 → 域/入坞组下标与全局位置索引：边聚合与连通分量都只做一次 O(1) 定位，
    // 不再逐条边线性搜索各域文件表（原 O(|E|·|V|)）。
    let mut domain_index = BTreeMap::<String, usize>::new();
    for (index, id) in domain_ids.iter().enumerate() {
        domain_index.insert(id.clone(), index);
    }
    let mut dock_index = BTreeMap::<String, usize>::new();
    for (index, group) in dock.iter().enumerate() {
        dock_index.insert(group.id.as_str().to_string(), index);
    }
    let mut file_domain = BTreeMap::<&str, usize>::new();
    let mut file_position = BTreeMap::<&str, usize>::new();
    for (position, file) in files.iter().enumerate() {
        // Dock ID 可能同时出现在显式开放域声明里；文件事实以 Dock 归属为准，
        // 否则开放的 shared_kernel/infra 会落回同名的空业务域容器。
        if let Some(&index) = dock_index.get(file.domain_id.as_str()) {
            dock[index].files.push(file.clone());
        } else if let Some(&index) = domain_index.get(file.domain_id.as_str()) {
            domains[index].file_count += 1;
            domains[index].loc += file.loc;
            domains[index].files.push(file.clone());
            file_domain.insert(file.file.as_str(), index);
            file_position.insert(file.file.as_str(), position);
        }
    }
    let mut ca = vec![0usize; domains.len()];
    let mut ce = vec![0usize; domains.len()];
    let mut internal = vec![0usize; domains.len()];
    // 每个域真实出边的目标域集合；unstable 异味只认这些目标（P1-2）。
    let mut outgoing_domains = vec![BTreeSet::<usize>::new(); domains.len()];
    let mut internal_edges = vec![Vec::<(usize, usize)>::new(); domains.len()];
    for edge in file_edges {
        let (Some(&src_domain), Some(&dst_domain)) = (
            file_domain.get(edge.src.as_str()),
            file_domain.get(edge.dst.as_str()),
        ) else {
            continue;
        };
        if src_domain == dst_domain {
            internal[src_domain] += edge.ref_count;
            if let (Some(&src), Some(&dst)) = (
                file_position.get(edge.src.as_str()),
                file_position.get(edge.dst.as_str()),
            ) {
                internal_edges[src_domain].push((src, dst));
            }
        } else {
            ce[src_domain] += edge.ref_count;
            ca[dst_domain] += edge.ref_count;
            outgoing_domains[src_domain].insert(dst_domain);
        }
    }
    let instabilities = (0..domains.len())
        .map(|index| {
            if ca[index] + ce[index] == 0 {
                0.0
            } else {
                ce[index] as f64 / (ca[index] + ce[index]) as f64
            }
        })
        .collect::<Vec<_>>();
    for (index, domain) in domains.iter_mut().enumerate() {
        domain.files.sort_by(|left, right| {
            role_rank(left.boundary_role)
                .cmp(&role_rank(right.boundary_role))
                .then_with(|| left.file.cmp(&right.file))
        });
        domain.instability = instabilities[index];
        let total_files = files.len().max(1);
        let components = internal_components(&domain.files, &internal_edges[index], &file_position);
        if domain.file_count * 100 > total_files * 35 && components > 1 {
            domain.smells.push("god_domain".into());
        }
        let cohesion = if internal[index] + ce[index] == 0 {
            0.0
        } else {
            internal[index] as f64 / (internal[index] + ce[index]) as f64
        };
        if domain.file_count > 0 && (domain.file_count <= 2 || cohesion < 0.20) {
            domain.smells.push("anemic_domain".into());
        }
        let tangled = domain
            .files
            .iter()
            .filter(|file| file.entropy >= 0.70 && file.margin < 0.15)
            .count();
        if tangled > 0 {
            domain
                .smells
                .push(format!("cross_domain_tangled:{tangled}"));
        }
        for target in &outgoing_domains[index] {
            if *target == index {
                continue;
            }
            let target_i = instabilities[*target];
            if domain.instability < target_i - 0.15 {
                domain
                    .smells
                    .push(format!("unstable_dependency:{}", domain_ids[*target]));
            }
        }
        domain.smells.sort();
        domain.smells.dedup();
    }
    for group in &mut dock {
        group
            .files
            .sort_by(|left, right| left.file.cmp(&right.file));
    }
    // 保留显式声明顺序；自动域已在总控中按最小文件/词元顺序追加。
    (domains, dock)
}

fn role_rank(role: DomainBoundaryRole) -> usize {
    match role {
        DomainBoundaryRole::Entrypoint => 0,
        DomainBoundaryRole::ExportedApi => 1,
        DomainBoundaryRole::Internal => 2,
        DomainBoundaryRole::DataAccess => 3,
    }
}

fn internal_components(
    members: &[DomainFile],
    internal_edges: &[(usize, usize)],
    file_position: &BTreeMap<&str, usize>,
) -> usize {
    let member_positions = members
        .iter()
        .filter_map(|file| file_position.get(file.file.as_str()).copied())
        .collect::<BTreeSet<_>>();
    let mut adjacency = BTreeMap::<usize, BTreeSet<usize>>::new();
    for (src, dst) in internal_edges {
        adjacency.entry(*src).or_default().insert(*dst);
        adjacency.entry(*dst).or_default().insert(*src);
    }
    let mut seen = BTreeSet::new();
    let mut count = 0;
    for start in member_positions {
        if seen.contains(&start) {
            continue;
        }
        count += 1;
        let mut stack = vec![start];
        seen.insert(start);
        while let Some(node) = stack.pop() {
            for next in adjacency.get(&node).into_iter().flatten() {
                if seen.insert(*next) {
                    stack.push(*next);
                }
            }
        }
    }
    count
}

/// 单遍聚合每个文件的跨文件生产/测试入边计数（原实现逐文件全图扫描为 O(|V|·|E|)）。
///
/// 只统计真正的跨文件依赖：`Contains`/`Defines` 这类归属边与同文件边（文件节点指向
/// 自身符号）都不是外部引用，必须排除，否则每个生产文件都会被自身的结构边“救活”。
/// 严格按边作用域统计：只有 `EdgeScope::Production` 是生产入边，只有 `EdgeScope::Test`
/// 是测试入边；`TypeOnly`/`BuildDev`/`Generated` 不会被偷偷算成生产消费者。
fn incoming_edge_scopes(
    graph: &Graph,
    data: &AffinityData,
    file_ids: &BTreeMap<&str, usize>,
) -> (Vec<usize>, Vec<usize>) {
    let mut production_in = vec![0usize; data.len()];
    let mut test_in = vec![0usize; data.len()];
    for edge in graph.edges() {
        if matches!(edge.relation, Relation::Contains | Relation::Defines) {
            continue;
        }
        let Some(dst) = graph
            .node(&edge.dst)
            .and_then(|node| file_ids.get(node.file.as_str()))
            .copied()
        else {
            continue;
        };
        let source = graph
            .node(&edge.src)
            .and_then(|node| file_ids.get(node.file.as_str()))
            .copied();
        if source == Some(dst) {
            continue;
        }
        match edge.scope {
            EdgeScope::Production => production_in[dst] += 1,
            EdgeScope::Test => test_in[dst] += 1,
            EdgeScope::TypeOnly | EdgeScope::BuildDev | EdgeScope::Generated => {}
        }
    }
    (production_in, test_in)
}

fn build_audit_queue(
    graph: &Graph,
    data: &AffinityData,
    files: &[DomainFile],
    limit: usize,
) -> (Vec<DomainAuditItem>, bool) {
    let file_ids: BTreeMap<&str, usize> = data
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| (file.as_str(), index))
        .collect();
    let (production_in, test_in) = incoming_edge_scopes(graph, data, &file_ids);
    let mut items = Vec::new();
    for file in files {
        let mut reasons = Vec::new();
        if file.conflict {
            reasons.push("conflict".to_string());
        }
        if file.encapsulation_leak {
            reasons.push("encapsulation_leak".to_string());
        }
        if file.confidence < 0.70 {
            reasons.push("low_confidence".to_string());
        }
        if file.domain_id == "unassigned" {
            reasons.push("unassigned".to_string());
        }
        if file.entropy >= 0.70 && file.margin < 0.15 {
            reasons.push("cross_domain_tangled".to_string());
        }
        // TestOnlyDead：生产文件、Internal 边界、零跨文件生产入边、仅被测试引用。
        // 测试文件自身不是生产文件，天然不会入队。
        let index = file_ids.get(file.file.as_str()).copied();
        let is_test_only_dead = index.is_some_and(|index| {
            data.production[index]
                && file.boundary_role == DomainBoundaryRole::Internal
                && production_in[index] == 0
                && test_in[index] > 0
        });
        if is_test_only_dead {
            reasons.push("test_only_dead".to_string());
        }
        if !reasons.is_empty() {
            items.push(DomainAuditItem {
                assignment: file.clone(),
                reasons,
            });
        }
    }
    items.sort_by(|left, right| {
        audit_priority(&left.reasons)
            .cmp(&audit_priority(&right.reasons))
            .then_with(|| {
                left.assignment
                    .confidence
                    .total_cmp(&right.assignment.confidence)
            })
            .then_with(|| left.assignment.file.cmp(&right.assignment.file))
    });
    let truncated = items.len() > limit.clamp(1, 5_000);
    items.truncate(limit.clamp(1, 5_000));
    (items, truncated)
}

fn audit_priority(reasons: &[String]) -> usize {
    if reasons.iter().any(|reason| reason == "conflict") {
        0
    } else if reasons.iter().any(|reason| reason == "encapsulation_leak") {
        1
    } else if reasons.iter().any(|reason| reason == "low_confidence") {
        2
    } else if reasons.iter().any(|reason| reason == "unassigned") {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, Node, Provenance};

    fn domain_file(path: &str, domain_id: &str) -> DomainFile {
        DomainFile {
            file: path.to_string(),
            domain_id: domain_id.to_string(),
            domain_label: Some(domain_id.to_string()),
            boundary_role: DomainBoundaryRole::Internal,
            confidence: 0.90,
            entropy: 0.0,
            churn_score: 0.0,
            revision_count: 0.0,
            loc: 10,
            margin: 0.50,
            secondary_domain: None,
            provenance_tier: DomainProvenanceTier::MultiSignalConsensus,
            conflict: false,
            signals: Vec::new(),
            secondary_roles: Vec::new(),
            encapsulation_leak: false,
            leak_evidence: Vec::new(),
            mixed_direct_db_access: false,
            is_pure_facade: false,
            line: None,
        }
    }

    fn file_edge(src: &str, dst: &str, ref_count: usize) -> DomainFileEdge {
        DomainFileEdge {
            src: src.to_string(),
            dst: dst.to_string(),
            ref_count,
            sample_callsites: Vec::new(),
            relations: BTreeMap::new(),
            boundary_violation: false,
            inferred_ref_count: 0,
            test_ref_count: 0,
        }
    }

    fn call(src: &str, dst: &str) -> Edge {
        Edge {
            src: format!("{src}::run"),
            dst: format!("{dst}::run"),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 2,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        }
    }

    fn test_call(src: &str, dst: &str) -> Edge {
        Edge {
            scope: EdgeScope::Test,
            ..call(src, dst)
        }
    }

    fn files_and_symbols(graph: &mut Graph, files: &[&str]) {
        for file in files {
            graph.add_node(Node::file_with_meta(file, 10, Some("rust")));
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("{file}::run"),
                label: "run".into(),
                kind: karta_model::graph::NodeKind::Function,
                file: (*file).into(),
                line: 1,
                end_line: 2,
                signature: None,
                language: Some("rust".into()),
            });
        }
    }

    fn weak_assignment(domain: usize, score: f64) -> CandidateAssignment {
        CandidateAssignment {
            domain: Some(domain),
            scores: vec![(domain, score)],
            locked: false,
            anchor_direct: false,
            dock: None,
            tier: DomainProvenanceTier::MultiSignalConsensus,
        }
    }

    #[test]
    fn no_anchor_repository_keeps_spec_ppr_above_the_coverage_threshold() {
        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta("alpha/only.rs", 10, Some("rust")));
        let data = build_structural_affinity(&graph, 1.0);
        let mut assignments = vec![weak_assignment(0, 0.50)];
        let mut ids = vec!["alpha".to_string()];
        let mut labels = vec!["Alpha".to_string()];
        let mut kinds = vec![ArchDomainKind::Closed];
        let mut parents = vec![None];
        adopt_and_cluster_orphans(
            &data,
            &DomainEngineOptions {
                anchors: false,
                leiden: false,
                ..DomainEngineOptions::default()
            },
            &mut ids,
            &mut labels,
            &mut kinds,
            &mut parents,
            &mut assignments,
        );
        assert_eq!(assignments[0].domain, Some(0));
        assert_eq!(assignments[0].dock, None);
        assert_eq!(
            assignments[0].tier,
            DomainProvenanceTier::MultiSignalConsensus
        );
    }

    #[test]
    fn adjacent_weak_orphans_cannot_adopt_each_other_in_place() {
        let mut graph = Graph::new();
        files_and_symbols(&mut graph, &["alpha/a.rs", "alpha/b.rs"]);
        graph.add_edge(call("alpha/a.rs", "alpha/b.rs"));
        let data = build_structural_affinity(&graph, 1.0);
        let mut assignments = vec![weak_assignment(0, 0.01), weak_assignment(0, 0.01)];
        let mut ids = vec!["alpha".to_string()];
        let mut labels = vec!["Alpha".to_string()];
        let mut kinds = vec![ArchDomainKind::Closed];
        let mut parents = vec![None];
        adopt_and_cluster_orphans(
            &data,
            &DomainEngineOptions {
                anchors: false,
                leiden: false,
                ..DomainEngineOptions::default()
            },
            &mut ids,
            &mut labels,
            &mut kinds,
            &mut parents,
            &mut assignments,
        );
        assert!(
            assignments
                .iter()
                .all(|assignment| assignment.domain.is_none())
        );
        assert!(
            assignments
                .iter()
                .all(|assignment| assignment.dock == Some(DomainDockId::Unassigned))
        );
    }

    #[test]
    fn global_pin_beats_earlier_locked_glob_during_engine_seeding() {
        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta("src/pinned.rs", 10, Some("rust")));
        let spec = ArchSpec {
            domains: vec![
                crate::domain::shared::arch_spec::ArchDomain {
                    id: "first".into(),
                    locked: true,
                    include_globs: vec!["src/**".into()],
                    ..crate::domain::shared::arch_spec::ArchDomain::default()
                },
                crate::domain::shared::arch_spec::ArchDomain {
                    id: "second".into(),
                    pinned_files: vec!["src/pinned.rs".into()],
                    ..crate::domain::shared::arch_spec::ArchDomain::default()
                },
            ],
            ..ArchSpec::default()
        };
        let view = compute_domains_with_spec(&graph, Some(&spec), &DomainEngineOptions::default());
        let assigned = view
            .view
            .domains
            .iter()
            .flat_map(|domain| domain.files.iter())
            .find(|file| file.file == "src/pinned.rs")
            .map(|file| file.domain_id.as_str());
        assert_eq!(assigned, Some("second"));
    }

    #[test]
    fn parent_declared_before_locked_child_still_assigns_deepest_locked() {
        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta(
            "crates/a/src/lib.rs",
            10,
            Some("rust"),
        ));
        let spec = ArchSpec {
            domains: vec![
                crate::domain::shared::arch_spec::ArchDomain {
                    id: "parent".into(),
                    locked: true,
                    include_globs: vec!["crates/**".into()],
                    ..crate::domain::shared::arch_spec::ArchDomain::default()
                },
                crate::domain::shared::arch_spec::ArchDomain {
                    id: "child".into(),
                    parent: Some("parent".into()),
                    label: "Child".into(),
                    locked: true,
                    include_globs: vec!["crates/a/**".into()],
                    ..crate::domain::shared::arch_spec::ArchDomain::default()
                },
            ],
            ..ArchSpec::default()
        };
        let output =
            compute_domains_with_spec(&graph, Some(&spec), &DomainEngineOptions::default());
        let assigned = output
            .view
            .domains
            .iter()
            .flat_map(|domain| domain.files.iter())
            .find(|file| file.file == "crates/a/src/lib.rs")
            .map(|file| file.domain_id.as_str());
        assert_eq!(assigned, Some("child"));
        let child = output
            .view
            .domains
            .iter()
            .find(|domain| domain.id == "child")
            .expect("child domain");
        assert_eq!(child.parent.as_deref(), Some("parent"));
    }

    #[test]
    fn open_domain_enters_dock_without_explicit_locked_flag() {
        let mut graph = Graph::new();
        files_and_symbols(&mut graph, &["alpha/a.rs", "beta/b.rs", "shared/logger.rs"]);
        graph.add_edge(call("alpha/a.rs", "shared/logger.rs"));
        graph.add_edge(call("beta/b.rs", "shared/logger.rs"));
        let spec = ArchSpec {
            domains: vec![
                crate::domain::shared::arch_spec::ArchDomain {
                    id: "alpha".into(),
                    locked: true,
                    include_globs: vec!["alpha/**".into()],
                    ..crate::domain::shared::arch_spec::ArchDomain::default()
                },
                crate::domain::shared::arch_spec::ArchDomain {
                    id: "beta".into(),
                    locked: true,
                    include_globs: vec!["beta/**".into()],
                    ..crate::domain::shared::arch_spec::ArchDomain::default()
                },
                crate::domain::shared::arch_spec::ArchDomain {
                    id: "shared_kernel".into(),
                    kind: ArchDomainKind::Open,
                    locked: false,
                    include_globs: vec!["shared/**".into()],
                    ..crate::domain::shared::arch_spec::ArchDomain::default()
                },
            ],
            ..ArchSpec::default()
        };
        let output =
            compute_domains_with_spec(&graph, Some(&spec), &DomainEngineOptions::default());
        let dock_file = output
            .view
            .dock
            .iter()
            .flat_map(|dock| dock.files.iter())
            .find(|file| file.file == "shared/logger.rs")
            .expect("open domain file should enter dock");
        assert_eq!(dock_file.domain_id, "shared_kernel");
        assert!((dock_file.confidence - 1.0).abs() < 1e-9);
        assert!((dock_file.entropy - 0.0).abs() < 1e-9);
        assert!(dock_file.secondary_domain.is_none());
        let reasons = output
            .view
            .audit_queue
            .iter()
            .find(|item| item.assignment.file == "shared/logger.rs")
            .map(|item| item.reasons.clone())
            .unwrap_or_default();
        assert!(
            !reasons
                .iter()
                .any(|reason| reason == "low_confidence" || reason == "cross_domain_tangled"),
            "显式开放域不应因多域入边散布被误推入低置信/纠缠审计队列：{reasons:?}"
        );
    }

    #[test]
    fn unstable_dependency_only_follows_real_outgoing_domain_edges() {
        let files = vec![
            domain_file("auth/a.rs", "auth"),
            domain_file("billing/b.rs", "billing"),
            domain_file("shared/s.rs", "shared"),
        ];
        let ids = vec![
            "auth".to_string(),
            "billing".to_string(),
            "shared".to_string(),
        ];
        let labels = ids.clone();
        let kinds = vec![ArchDomainKind::Closed; 3];
        let edges = vec![
            // auth 高度稳定但只依赖 shared：不得凭空误报 billing 不稳定。
            file_edge("shared/s.rs", "auth/a.rs", 10),
            file_edge("auth/a.rs", "shared/s.rs", 1),
            // billing 只稳定自身、出边全部指向 shared。
            file_edge("billing/b.rs", "shared/s.rs", 50),
            // shared 真实依赖 billing：这条才是合法的不稳定依赖异味。
            file_edge("shared/s.rs", "billing/b.rs", 1),
        ];
        let parents = vec![None; 3];
        let (domains, _dock) = build_domain_groups(&files, &ids, &labels, &kinds, &parents, &edges);
        let auth = domains
            .iter()
            .find(|domain| domain.id == "auth")
            .expect("auth");
        assert!(
            !auth
                .smells
                .iter()
                .any(|smell| smell.starts_with("unstable_dependency")),
            "auth 没有指向 billing 的真实出边，不得误报：{:?}",
            auth.smells
        );
        let shared = domains
            .iter()
            .find(|domain| domain.id == "shared")
            .expect("shared");
        assert!(
            shared
                .smells
                .iter()
                .any(|smell| smell == "unstable_dependency:billing"),
            "shared 真实依赖 billing，应报不稳定依赖：{:?}",
            shared.smells
        );
        assert!(auth.instability < domains[1].instability - 0.15);
    }

    #[test]
    fn test_only_dead_flags_production_files_but_never_test_files() {
        let mut graph = Graph::new();
        files_and_symbols(
            &mut graph,
            &[
                "order/service.rs",
                "order/live.rs",
                "order/main.rs",
                "order/tests/service_test.rs",
            ],
        );
        // 仅被测试文件引用：生产入边 0、测试入边 >0。
        graph.add_edge(test_call("order/tests/service_test.rs", "order/service.rs"));
        // 有生产调用方：不是死代码。
        graph.add_edge(call("order/main.rs", "order/live.rs"));
        let data = build_structural_affinity(&graph, 1.0);
        let files = vec![
            domain_file("order/service.rs", "order"),
            domain_file("order/live.rs", "order"),
            domain_file("order/main.rs", "order"),
            domain_file("order/tests/service_test.rs", "order"),
        ];
        let (items, _truncated) = build_audit_queue(&graph, &data, &files, 100);
        let reasons = |path: &str| -> Vec<String> {
            items
                .iter()
                .find(|item| item.assignment.file == path)
                .map(|item| item.reasons.clone())
                .unwrap_or_default()
        };
        assert!(
            reasons("order/service.rs")
                .iter()
                .any(|r| r == "test_only_dead")
        );
        assert!(
            !reasons("order/live.rs")
                .iter()
                .any(|r| r == "test_only_dead")
        );
        assert!(
            !reasons("order/main.rs")
                .iter()
                .any(|r| r == "test_only_dead")
        );
        // 测试文件自身永远不是 test_only_dead 候选。
        assert!(
            !reasons("order/tests/service_test.rs")
                .iter()
                .any(|r| r == "test_only_dead")
        );
    }

    #[test]
    fn test_only_dead_does_not_treat_type_only_as_production_scope() {
        let mut graph = Graph::new();
        files_and_symbols(
            &mut graph,
            &[
                "order/types.rs",
                "order/main.rs",
                "order/tests/types_test.rs",
            ],
        );
        graph.add_edge(Edge {
            scope: EdgeScope::TypeOnly,
            ..call("order/main.rs", "order/types.rs")
        });
        graph.add_edge(test_call("order/tests/types_test.rs", "order/types.rs"));
        let data = build_structural_affinity(&graph, 1.0);
        let files = vec![
            domain_file("order/types.rs", "order"),
            domain_file("order/main.rs", "order"),
            domain_file("order/tests/types_test.rs", "order"),
        ];
        let (items, _) = build_audit_queue(&graph, &data, &files, 100);
        assert!(items.iter().any(|item| {
            item.assignment.file == "order/types.rs"
                && item.reasons.iter().any(|reason| reason == "test_only_dead")
        }));
    }

    #[test]
    fn test_only_dead_ignores_same_file_contains_and_defines_edges() {
        let mut graph = Graph::new();
        files_and_symbols(
            &mut graph,
            &["order/orphan.rs", "order/tests/orphan_test.rs"],
        );
        // 文件节点 → 自身符号的归属边 + 同文件 Defines 边都不是外部依赖。
        for relation in [Relation::Contains, Relation::Defines] {
            graph.add_edge(Edge {
                src: "file:order/orphan.rs".into(),
                dst: "order/orphan.rs::run".into(),
                relation,
                confidence: Confidence::Extracted,
                file: Some("order/orphan.rs".into()),
                line: 1,
                scope: EdgeScope::Production,
                provenance: Provenance::StaticNormalized,
            });
        }
        graph.add_edge(test_call("order/tests/orphan_test.rs", "order/orphan.rs"));
        let data = build_structural_affinity(&graph, 1.0);
        let files = vec![
            domain_file("order/orphan.rs", "order"),
            domain_file("order/tests/orphan_test.rs", "order"),
        ];
        let (items, _truncated) = build_audit_queue(&graph, &data, &files, 100);
        let orphan = items
            .iter()
            .find(|item| item.assignment.file == "order/orphan.rs")
            .map(|item| item.reasons.clone())
            .unwrap_or_default();
        assert!(
            orphan.iter().any(|reason| reason == "test_only_dead"),
            "只有自身结构边与外部测试入边时仍应判为测试专属死代码：{orphan:?}"
        );
    }

    #[test]
    fn signal_breakdown_walks_only_sparse_channel_neighbors() {
        let mut graph = Graph::new();
        files_and_symbols(&mut graph, &["order/a.rs", "order/b.rs", "order/c.rs"]);
        graph.add_edge(call("order/a.rs", "order/b.rs"));
        let data = build_structural_affinity(&graph, 1.0);
        let assignments = data
            .files
            .iter()
            .map(|_| CandidateAssignment {
                domain: Some(0),
                scores: vec![(0, 1.0)],
                locked: false,
                anchor_direct: false,
                dock: None,
                tier: DomainProvenanceTier::MultiSignalConsensus,
            })
            .collect::<Vec<_>>();
        let a = data
            .files
            .iter()
            .position(|file| file == "order/a.rs")
            .expect("order/a.rs");
        let signals = signal_breakdown(
            &data,
            &assignments,
            &["orders".to_string()],
            &[],
            &DomainEngineOptions::default(),
            a,
        );
        let structural = signals
            .iter()
            .find(|signal| signal.kind == DomainSignalKind::Struct)
            .expect("结构信号");
        assert!(
            structural
                .evidence
                .iter()
                .any(|line| line.contains("order/b.rs")),
            "稀疏邻居并集必须保留结构证据：{:?}",
            structural.evidence
        );
        let kinds = signals.iter().map(|signal| signal.kind).collect::<Vec<_>>();
        assert_eq!(
            kinds,
            vec![
                DomainSignalKind::Struct,
                DomainSignalKind::Anchor,
                DomainSignalKind::Lexical,
                DomainSignalKind::Cochange,
                DomainSignalKind::P0,
            ]
        );
    }

    #[test]
    fn p0_evidence_uses_the_readable_domain_id_not_its_array_index() {
        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta("order/a.rs", 10, Some("rust")));
        let data = build_structural_affinity(&graph, 1.0);
        let mut assignment = weak_assignment(0, 1.0);
        assignment.locked = true;
        let signals = signal_breakdown(
            &data,
            &[assignment],
            &["orders".to_string()],
            &[],
            &DomainEngineOptions::default(),
            0,
        );
        let p0 = signals
            .iter()
            .find(|signal| signal.kind == DomainSignalKind::P0)
            .expect("P0 信号");
        assert_eq!(p0.evidence, vec!["locked/pinned → orders"]);
    }

    #[test]
    fn file_edges_track_relations_inferred_test_counts_and_exact_only() {
        let mut graph = Graph::new();
        files_and_symbols(&mut graph, &["order/a.rs", "order/b.rs"]);
        graph.add_edge(call("order/a.rs", "order/b.rs"));
        graph.add_edge(Edge {
            confidence: Confidence::Inferred,
            provenance: Provenance::HeuristicAst,
            ..call("order/a.rs", "order/b.rs")
        });
        graph.add_edge(test_call("order/a.rs", "order/b.rs"));
        let selected = vec!["order/a.rs".to_string(), "order/b.rs".to_string()];
        let (all, truncated) = build_file_edges(&graph, &selected, true, false);
        assert!(!truncated);
        assert_eq!(all.len(), 1);
        let edge = &all[0];
        assert_eq!(edge.ref_count, 3);
        assert_eq!(edge.relations.get("calls"), Some(&3));
        assert_eq!(edge.inferred_ref_count, 1);
        assert_eq!(edge.test_ref_count, 1);
        assert!(!edge.boundary_violation, "归属投影前默认不标越界");

        // include_tests=false ⇔ hide_tests=true：Test 作用域引用不再进入 file_edges。
        let (prod, _) = build_file_edges(&graph, &selected, false, false);
        assert_eq!(prod.len(), 1);
        let edge = &prod[0];
        assert_eq!(edge.ref_count, 2, "hide_tests 必须过滤 Test 作用域边");
        assert_eq!(edge.relations, BTreeMap::from([("calls".to_string(), 2)]));
        assert_eq!(edge.inferred_ref_count, 1);
        assert_eq!(edge.test_ref_count, 0, "测试边被过滤后计数自然为 0");

        let (exact, _) = build_file_edges(&graph, &selected, true, true);
        assert_eq!(exact.len(), 1);
        let edge = &exact[0];
        assert_eq!(edge.ref_count, 2, "exact_only 必须过滤 Inferred 启发式边");
        assert_eq!(edge.relations, BTreeMap::from([("calls".to_string(), 2)]));
        assert_eq!(edge.inferred_ref_count, 0);
        assert_eq!(edge.test_ref_count, 1, "Test 作用域的 AST 抽取边仍保留");

        let (exact_prod, _) = build_file_edges(&graph, &selected, false, true);
        let edge = &exact_prod[0];
        assert_eq!(edge.ref_count, 1);
        assert_eq!(edge.relations, BTreeMap::from([("calls".to_string(), 1)]));
        assert_eq!(edge.inferred_ref_count, 0);
        assert_eq!(edge.test_ref_count, 0);
    }

    fn closed_domain(
        id: &str,
        globs: &[&str],
        exported: &[&str],
    ) -> crate::domain::shared::arch_spec::ArchDomain {
        crate::domain::shared::arch_spec::ArchDomain {
            id: id.to_string(),
            label: id.to_string(),
            kind: ArchDomainKind::Closed,
            locked: true,
            include_globs: globs.iter().map(|glob| (*glob).to_string()).collect(),
            exported_api_globs: exported.iter().map(|glob| (*glob).to_string()).collect(),
            ..crate::domain::shared::arch_spec::ArchDomain::default()
        }
    }

    fn role_fixture_graph() -> Graph {
        let mut graph = Graph::new();
        files_and_symbols(
            &mut graph,
            &[
                "order/main.rs",
                "order/api/public.rs",
                "order/internal/svc.rs",
                "order/internal/other.rs",
                "order/repo.rs",
            ],
        );
        // 入口函数 `main` → Entrypoint。
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "order/main.rs::main".into(),
            label: "main".into(),
            kind: karta_model::graph::NodeKind::Function,
            file: "order/main.rs".into(),
            line: 1,
            end_line: 2,
            signature: None,
            language: Some("rust".into()),
        });
        // 表读写出边 → DataAccess（目标节点不在图里也不影响角色判定）。
        graph.add_edge(Edge {
            src: "order/repo.rs::run".into(),
            dst: "table:orders".into(),
            relation: Relation::ReadsTable,
            confidence: Confidence::Extracted,
            file: Some("order/repo.rs".into()),
            line: 3,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        });
        // 正常逐层右移。
        graph.add_edge(call("order/main.rs", "order/api/public.rs"));
        graph.add_edge(call("order/api/public.rs", "order/internal/svc.rs"));
        graph.add_edge(call("order/internal/other.rs", "order/repo.rs"));
        // 同角色互调。
        graph.add_edge(call("order/internal/svc.rs", "order/internal/other.rs"));
        // 跳级与逆向：Entrypoint → DataAccess、ExportedApi → DataAccess、Internal → Entrypoint。
        graph.add_edge(call("order/main.rs", "order/repo.rs"));
        graph.add_edge(Edge {
            confidence: Confidence::Inferred,
            provenance: Provenance::HeuristicAst,
            ..call("order/main.rs", "order/repo.rs")
        });
        graph.add_edge(test_call("order/main.rs", "order/repo.rs"));
        graph.add_edge(call("order/api/public.rs", "order/repo.rs"));
        graph.add_edge(call("order/internal/svc.rs", "order/main.rs"));
        graph
    }

    #[test]
    fn file_edges_flag_boundary_violations_by_role_rank() {
        let graph = role_fixture_graph();
        let spec = ArchSpec {
            domains: vec![closed_domain("order", &["order/**"], &["order/api/**"])],
            ..ArchSpec::default()
        };
        let output =
            compute_domains_with_spec(&graph, Some(&spec), &DomainEngineOptions::default());
        let view = output.view;
        let role = |path: &str| {
            view.domains
                .iter()
                .flat_map(|domain| domain.files.iter())
                .find(|file| file.file == path)
                .unwrap_or_else(|| panic!("missing file {path}"))
                .boundary_role
        };
        assert_eq!(role("order/main.rs"), DomainBoundaryRole::Entrypoint);
        assert_eq!(role("order/api/public.rs"), DomainBoundaryRole::ExportedApi);
        assert_eq!(role("order/internal/svc.rs"), DomainBoundaryRole::Internal);
        assert_eq!(
            role("order/internal/other.rs"),
            DomainBoundaryRole::Internal
        );
        assert_eq!(role("order/repo.rs"), DomainBoundaryRole::DataAccess);

        let edge = |src: &str, dst: &str| {
            view.file_edges
                .iter()
                .find(|edge| edge.src == src && edge.dst == dst)
                .unwrap_or_else(|| panic!("missing file edge {src} -> {dst}"))
        };
        // 相邻右移与同角色都是正常依赖。
        assert!(!edge("order/main.rs", "order/api/public.rs").boundary_violation);
        assert!(!edge("order/api/public.rs", "order/internal/svc.rs").boundary_violation);
        assert!(!edge("order/internal/other.rs", "order/repo.rs").boundary_violation);
        assert!(!edge("order/internal/svc.rs", "order/internal/other.rs").boundary_violation);
        // 跨两级及以上与任何逆向都算越界。
        let jump = edge("order/main.rs", "order/repo.rs");
        assert!(
            jump.boundary_violation,
            "Entrypoint → DataAccess 必须标越界"
        );
        assert_eq!(jump.ref_count, 3);
        assert_eq!(jump.relations.get("calls"), Some(&3));
        assert_eq!(jump.inferred_ref_count, 1);
        assert_eq!(jump.test_ref_count, 1);
        assert!(edge("order/api/public.rs", "order/repo.rs").boundary_violation);
        assert!(edge("order/internal/svc.rs", "order/main.rs").boundary_violation);

        let exact = compute_domains_with_spec(
            &graph,
            Some(&spec),
            &DomainEngineOptions {
                exact_only: true,
                ..DomainEngineOptions::default()
            },
        );
        let jump = exact
            .view
            .file_edges
            .iter()
            .find(|edge| edge.src == "order/main.rs" && edge.dst == "order/repo.rs")
            .expect("exact edge");
        assert!(jump.boundary_violation);
        assert_eq!(jump.ref_count, 2);
        assert_eq!(jump.inferred_ref_count, 0);
        assert_eq!(jump.relations.get("calls"), Some(&2));
        assert_eq!(jump.test_ref_count, 1);

        // include_tests=false：同一图上 Test 作用域边不再进入 file_edges。
        let no_tests = compute_domains_with_spec(
            &graph,
            Some(&spec),
            &DomainEngineOptions {
                include_tests: false,
                ..DomainEngineOptions::default()
            },
        );
        let jump = no_tests
            .view
            .file_edges
            .iter()
            .find(|edge| edge.src == "order/main.rs" && edge.dst == "order/repo.rs")
            .expect("no-tests edge");
        assert!(jump.boundary_violation);
        assert_eq!(jump.ref_count, 2);
        assert_eq!(jump.relations.get("calls"), Some(&2));
        assert_eq!(jump.inferred_ref_count, 1);
        assert_eq!(jump.test_ref_count, 0);
    }

    #[test]
    fn domain_edges_aggregate_file_pairs_relations_and_counts() {
        let mut graph = Graph::new();
        files_and_symbols(
            &mut graph,
            &[
                "order/main.rs",
                "order/internal/svc.rs",
                "billing/service.rs",
            ],
        );
        graph.add_edge(call("order/main.rs", "billing/service.rs"));
        graph.add_edge(Edge {
            confidence: Confidence::Inferred,
            provenance: Provenance::HeuristicAst,
            ..call("order/main.rs", "billing/service.rs")
        });
        graph.add_edge(test_call("order/main.rs", "billing/service.rs"));
        graph.add_edge(call("order/internal/svc.rs", "billing/service.rs"));
        graph.add_edge(Edge {
            relation: Relation::Imports,
            ..call("order/internal/svc.rs", "billing/service.rs")
        });
        let spec = ArchSpec {
            domains: vec![
                closed_domain("order", &["order/**"], &[]),
                closed_domain("billing", &["billing/**"], &[]),
            ],
            ..ArchSpec::default()
        };
        let output =
            compute_domains_with_spec(&graph, Some(&spec), &DomainEngineOptions::default());
        let edge = output
            .view
            .edges
            .iter()
            .find(|edge| edge.src == "order" && edge.dst == "billing")
            .expect("order → billing 域间边");
        assert_eq!(edge.ref_count, 5);
        assert_eq!(edge.unique_file_pairs, 2);
        assert_eq!(edge.relation_counts.get("calls"), Some(&4));
        assert_eq!(edge.relation_counts.get("imports"), Some(&1));
        assert_eq!(edge.inferred_ref_count, 1);
        assert_eq!(edge.test_ref_count, 1);
        assert!(edge.sample_callsites.len() <= 10);

        // 同一 spec/graph：include_tests=false 时 Test 作用域边不计入 file_edges/域间边 ref_count。
        let hidden = compute_domains_with_spec(
            &graph,
            Some(&spec),
            &DomainEngineOptions {
                include_tests: false,
                ..DomainEngineOptions::default()
            },
        );
        let edge = hidden
            .view
            .edges
            .iter()
            .find(|edge| edge.src == "order" && edge.dst == "billing")
            .expect("order → billing 域间边");
        assert_eq!(edge.ref_count, 4);
        assert_eq!(edge.unique_file_pairs, 2);
        assert_eq!(edge.relation_counts.get("calls"), Some(&3));
        assert_eq!(edge.relation_counts.get("imports"), Some(&1));
        assert_eq!(edge.inferred_ref_count, 1);
        assert_eq!(edge.test_ref_count, 0);
        let hidden_file = hidden
            .view
            .file_edges
            .iter()
            .find(|edge| edge.src == "order/main.rs" && edge.dst == "billing/service.rs")
            .expect("order/main.rs → billing/service.rs 文件边");
        assert_eq!(hidden_file.ref_count, 2);
        assert_eq!(
            hidden_file.relations,
            BTreeMap::from([("calls".to_string(), 2)])
        );
        assert_eq!(hidden_file.inferred_ref_count, 1);
        assert_eq!(hidden_file.test_ref_count, 0);
    }

    #[test]
    fn governance_edges_use_unbounded_rule_states_beyond_the_200_edge_budget() {
        let mut graph = Graph::new();
        let mut spec = ArchSpec {
            mode: crate::domain::shared::arch_spec::ArchMode::Denylist,
            domains: vec![closed_domain("a", &["a/**"], &[])],
            forbid: vec![crate::domain::shared::arch_spec::ArchRule {
                from: "a".into(),
                to: "*".into(),
                relations: Vec::new(),
                reason: Some("a 不得到处乱连".into()),
            }],
            ..ArchSpec::default()
        };
        let source = "a/src/lib.rs";
        let targets: Vec<String> = (0..201)
            .map(|index| format!("m{index:03}/src/lib.rs"))
            .collect();
        let mut files = vec![source];
        files.extend(targets.iter().map(String::as_str));
        files_and_symbols(&mut graph, &files);
        for (index, target) in targets.iter().enumerate() {
            let id = format!("m{index:03}");
            let glob = format!("{id}/**");
            spec.domains.push(closed_domain(&id, &[glob.as_str()], &[]));
            graph.add_edge(call(source, target));
        }
        spec.normalize();
        spec.rebuild_allow_rules();

        let output =
            compute_domains_with_spec(&graph, Some(&spec), &DomainEngineOptions::default());
        let view = output.view;
        let reflexion = view.reflexion.as_ref().expect("配置了规则就应有规则投影");
        assert_eq!(reflexion.summary.divergent_count, 201);
        assert!(reflexion.truncated);
        assert_eq!(reflexion.edges.len(), 200);
        assert!(
            !reflexion
                .edges
                .iter()
                .any(|edge| edge.src == "a" && edge.dst == "m200"),
            "展示预算内无法容纳全部 201 条违规"
        );
        let canvas_edge = view
            .edges
            .iter()
            .find(|edge| edge.src == "a" && edge.dst == "m200")
            .expect("主画布必须保留第 201 条违规边");
        assert_eq!(canvas_edge.state, ReflexionState::Divergent);
        assert_eq!(canvas_edge.reason.as_deref(), Some("a 不得到处乱连"));
    }

    #[test]
    fn governance_reflexion_honors_include_tests_and_exact_only_filters() {
        let mut graph = Graph::new();
        files_and_symbols(
            &mut graph,
            &[
                "a/src/lib.rs",
                "b/src/lib.rs",
                "c/src/lib.rs",
                "qa/tests/it.rs",
            ],
        );
        graph.add_edge(call("a/src/lib.rs", "b/src/lib.rs"));
        graph.add_edge(Edge {
            confidence: Confidence::Inferred,
            provenance: Provenance::HeuristicAst,
            ..call("a/src/lib.rs", "c/src/lib.rs")
        });
        graph.add_edge(test_call("qa/tests/it.rs", "b/src/lib.rs"));
        let spec = ArchSpec {
            domains: vec![
                closed_domain("a", &["a/**"], &[]),
                closed_domain("b", &["b/**"], &[]),
                closed_domain("c", &["c/**"], &[]),
                closed_domain("tests", &["qa/tests/**"], &[]),
            ],
            ..ArchSpec::default()
        };

        for (include_tests, exact_only, expected_files, expected_edges) in [
            (true, false, 4, 3),
            (false, false, 3, 2),
            (true, true, 4, 2),
            (false, true, 3, 1),
        ] {
            let options = DomainEngineOptions {
                include_tests,
                exact_only,
                ..DomainEngineOptions::default()
            };
            let output = compute_domains_with_spec(&graph, Some(&spec), &options);
            let reflexion = output.view.reflexion.expect("规则投影");
            let filters = FilterOptions {
                hide_tests: !include_tests,
                extracted_only: exact_only,
                ..FilterOptions::default()
            };
            let full = evaluate_reflexion(&graph, &spec, &filters);
            assert_eq!(reflexion.summary, full.summary);
            assert_eq!(reflexion.summary.file_count, expected_files, "{options:?}");
            assert_eq!(
                reflexion.summary.convergent_count + reflexion.summary.divergent_count,
                expected_edges,
                "{options:?}"
            );
            for edge in &output.view.edges {
                let state = full
                    .edge_states()
                    .get(&(edge.src.clone(), edge.dst.clone()))
                    .map(|(state, _)| *state)
                    .unwrap_or(ReflexionState::Unmapped);
                assert_eq!(edge.state, state, "画布与规则求值同口径: {options:?}");
            }
        }
    }
}
