//! Phase 1 单接口证据：只消费现有 Graph、EffectSummaryTable 与 ArchSpec，不改索引。

use super::{Candidate, ContractEdge};
use karta_model::effects::{EffectModality, EffectSummaryTable};
use karta_model::graph::{Confidence, EdgeScope, Graph, Node, NodeId, NodeKind, Relation};
use karta_model::ordered::{OrderedMap, OrderedSet};
use karta_model::pipeline::{EffectKind, StateScope};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

use crate::governance::ArchSpec;

const MAX_SIMILAR_ENDPOINTS: usize = 8;

/// 契约类型在 handler 签名中的静态角色。
///
/// 只表达静态可见的位置语义：参数请求 DTO、成功返回、`Result` Err 侧错误类型；
/// 无法判定或仅被引用时保持 `Reference`，不按类型名猜测，也不推断 HTTP 状态码。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractTypeRole {
    Request,
    Response,
    Error,
    #[default]
    Reference,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractTypeRef {
    pub id: NodeId,
    pub label: String,
    pub kind: NodeKind,
    pub file: String,
    pub line: u32,
    /// handler 签名中该类型的静态语义角色；无签名上下文时保持 `reference`。
    #[serde(default)]
    pub role: ContractTypeRole,
    /// 节点 `signature` 原始静态摘要（字段/变体等），缺失为 `None`；不改写、不编造。
    #[serde(default)]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractResourceEffect {
    pub resource: String,
    pub modality: EffectModality,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContractEffectProfile {
    pub reads_tables: Vec<ContractResourceEffect>,
    pub writes_tables: Vec<ContractResourceEffect>,
    pub emits_events: Vec<ContractResourceEffect>,
    pub external_calls: Vec<ContractResourceEffect>,
    pub is_pure_utility: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractDomainDrift {
    pub source_domain: String,
    pub target_domain: String,
    pub resource: String,
    pub relation: Relation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractOverlap {
    pub endpoint_id: NodeId,
    pub label: String,
    pub shared_tables: Vec<String>,
    pub shared_calls: Vec<String>,
    pub shared_types: Vec<String>,
    /// Jaccard 的万分比整数，避免浮点跨平台差异。
    pub jaccard_bps: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContractSignals {
    pub dangling_client: bool,
    pub zero_in_repo_callers: bool,
    pub zero_test_refs: bool,
    pub no_downstream_effects: bool,
    pub read_method_has_write_effect: Option<EffectModality>,
    pub cross_domain_drift: Vec<ContractDomainDrift>,
    pub similar_endpoints: Vec<ContractOverlap>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractFlowRole {
    Caller,
    Endpoint,
    Handler,
    /// 处理方签名直接引用，或沿图内 `HasField` 展开的契约 DTO / Enum / TypeAlias。
    Dto,
    Service,
    Table,
    Event,
    External,
    Resource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractFlowNode {
    pub id: NodeId,
    pub label: String,
    pub kind: NodeKind,
    pub role: ContractFlowRole,
    pub file: String,
    pub line: u32,
    #[serde(default)]
    pub signature: Option<String>,
    /// 真实测试引用者（仅 `EdgeScope::Test` 的 `Calls`/`CallsEndpoint` 来源）为 true；
    /// 生产调用方、处理方、DTO、服务、表、事件等一律为 false。
    #[serde(default)]
    pub is_test: bool,
}

/// 一条真实边在源码中的触发位置；聚合边保留全部去重后的证据行。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ContractFlowOccurrence {
    pub file: Option<String>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ContractFlowEdge {
    pub src: NodeId,
    pub dst: NodeId,
    pub relation: Relation,
    pub confidence: Confidence,
    #[serde(default)]
    pub file: Option<String>,
    pub line: u32,
    /// 图内真实边也可带效果类别；只有 EffectSummary 补出的边带 Must/May。
    #[serde(default)]
    pub effect: Option<EffectKind>,
    #[serde(default)]
    pub modality: Option<EffectModality>,
    /// 聚合到本边的真实触发位置数；无源码位置的合成 effect 边至少为 1。
    #[serde(default)]
    pub call_count: u32,
    /// 全部真实触发行（按 file/line 稳定排序去重），不丢不同行。
    #[serde(default)]
    pub occurrences: Vec<ContractFlowOccurrence>,
    /// 仅 endpoint→DTO 语义边携带入参/返回/错误/引用角色，其余边为 `None`。
    #[serde(default)]
    pub contract_role: Option<ContractTypeRole>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContractLocalFlow {
    pub nodes: Vec<ContractFlowNode>,
    pub edges: Vec<ContractFlowEdge>,
}

#[derive(Debug, Default, Clone)]
pub(super) struct EndpointEvidence {
    pub domain_id: Option<String>,
    pub domain_label: Option<String>,
    pub tables: Vec<String>,
    pub handler_signatures: Vec<String>,
    pub referenced_types: Vec<ContractTypeRef>,
    pub test_caller_count: usize,
    pub deprecated: bool,
    pub effects: ContractEffectProfile,
    pub signals: ContractSignals,
    pub doc: Option<String>,
    pub flow: ContractLocalFlow,
}

#[derive(Debug, Default)]
struct FeatureSets {
    calls: OrderedSet<String>,
    tables: OrderedSet<String>,
    types: OrderedSet<String>,
}

impl FeatureSets {
    fn all(&self) -> OrderedSet<String> {
        self.calls
            .iter()
            .map(|id| format!("call:{id}"))
            .chain(self.tables.iter().map(|id| format!("table:{id}")))
            .chain(self.types.iter().map(|id| format!("type:{id}")))
            .collect()
    }

    fn is_empty(&self) -> bool {
        self.calls.is_empty() && self.tables.is_empty() && self.types.is_empty()
    }
}

pub(super) fn candidate_route_file(candidate: &Candidate) -> &str {
    if !candidate.is_placeholder() && !candidate.file.is_empty() {
        return &candidate.file;
    }
    candidate
        .handlers
        .values()
        .map(|party| party.file.as_str())
        .find(|file| !file.is_empty())
        .unwrap_or(candidate.file.as_str())
}

pub(super) fn build_endpoint_evidence(
    graph: &Graph,
    candidates: &OrderedMap<NodeId, Candidate>,
    selected: &[NodeId],
    effects: Option<&EffectSummaryTable>,
    spec: Option<&ArchSpec>,
) -> OrderedMap<NodeId, EndpointEvidence> {
    let mut ids = selected.to_vec();
    ids.sort();
    ids.dedup();
    let test_refs = test_references(graph);
    let mut output = OrderedMap::new();
    let mut features = OrderedMap::new();
    for id in ids {
        let Some(candidate) = candidates.get(&id) else {
            continue;
        };
        let (evidence, feature_set) =
            endpoint_evidence(graph, candidate, effects, spec, &test_refs);
        output.insert(id.clone(), evidence);
        features.insert(id, feature_set);
    }
    apply_overlaps(graph, candidates, &mut output, &features);
    output
}

fn test_references(graph: &Graph) -> OrderedMap<NodeId, OrderedSet<NodeId>> {
    let mut refs: OrderedMap<NodeId, OrderedSet<NodeId>> = OrderedMap::new();
    for edge in graph.edges().iter().filter(|edge| {
        edge.scope == EdgeScope::Test
            && matches!(edge.relation, Relation::Calls | Relation::CallsEndpoint)
            && edge.src != edge.dst
    }) {
        if graph.node(&edge.src).is_some() {
            refs.entry(edge.dst.clone())
                .or_default()
                .insert(edge.src.clone());
        }
    }
    refs
}

fn endpoint_evidence(
    graph: &Graph,
    candidate: &Candidate,
    effects: Option<&EffectSummaryTable>,
    spec: Option<&ArchSpec>,
    test_refs: &OrderedMap<NodeId, OrderedSet<NodeId>>,
) -> (EndpointEvidence, FeatureSets) {
    let domain = spec.and_then(|spec| spec.domain_of(candidate_route_file(candidate)));
    let domain_id = domain.map(|domain| domain.id.clone());
    let domain_label = domain.map(|domain| domain.label.clone());
    let mut handler_signatures = OrderedSet::new();
    let mut handler_facts: Vec<HandlerSignatureFact> = Vec::new();
    let mut referenced_types: OrderedMap<NodeId, ContractTypeRef> = OrderedMap::new();
    let mut reference_locations: OrderedMap<NodeId, OrderedSet<ContractFlowOccurrence>> =
        OrderedMap::new();
    let mut tests = OrderedSet::new();
    if let Some(refs) = test_refs.get(&candidate.id) {
        tests.extend(refs.iter().cloned());
    }

    let mut feature_set = FeatureSets::default();
    let mut flow = LocalFlowBuilder::new(graph, candidate);
    let mut merged: OrderedMap<(EffectKind, String), EffectModality> = OrderedMap::new();
    let mut direct_writes = OrderedSet::new();
    let mut has_downstream_effects = false;
    let endpoint_node = graph.node(&candidate.id);
    let mut deprecated = endpoint_node.is_some_and(|node| node.deprecated);
    let endpoint_doc = endpoint_node.and_then(|node| node.doc.clone());
    let mut handler_doc = None;
    let mut all_pure = !candidate.handlers.is_empty();
    let is_read_method = candidate
        .method
        .as_deref()
        .is_some_and(|method| matches!(method, "GET" | "HEAD"));
    let mut read_method_has_write_effect = None;
    for handler in candidate.handlers.values() {
        let Some(node) = graph.node(&handler.id) else {
            continue;
        };
        deprecated |= node.deprecated;
        if handler_doc.is_none() {
            handler_doc = node.doc.clone();
        }
        if let Some(signature) = node
            .signature
            .as_ref()
            .filter(|text| !text.trim().is_empty())
        {
            handler_signatures.insert(signature.clone());
            handler_facts.push(HandlerSignatureFact {
                signature: signature.clone(),
                language: node.language.clone(),
            });
        }
        let handler_occurrence = edge_occurrence(node.file.as_str(), node.line);
        if let Some(refs) = test_refs.get(&handler.id) {
            tests.extend(refs.iter().cloned());
        }
        for edge in graph.out_edges(&handler.id) {
            if edge.scope == EdgeScope::Test {
                continue;
            }
            if edge.relation == Relation::References
                && let Some(target) = graph.node(&edge.dst)
                && matches!(
                    target.kind,
                    NodeKind::Struct | NodeKind::Enum | NodeKind::TypeAlias | NodeKind::Trait
                )
            {
                feature_set.types.insert(target.id.clone());
                referenced_types.insert(target.id.clone(), type_ref(target));
                if let Some(occurrence) = &handler_occurrence {
                    reference_locations
                        .entry(target.id.clone())
                        .or_default()
                        .insert(occurrence.clone());
                }
            }
            if edge.scope != EdgeScope::Production {
                continue;
            }
            let role = match edge.relation {
                Relation::Calls => {
                    let is_ctor = edge.dst.ends_with("::new")
                        || edge.dst.ends_with("::default")
                        || graph
                            .node(&edge.dst)
                            .is_some_and(|node| node.label == "new" || node.label == "default");
                    if is_ctor {
                        // 纯构造函数调用噪音既不进核心服务，也不画进契约流。
                        continue;
                    }
                    feature_set.calls.insert(edge.dst.clone());
                    Some(ContractFlowRole::Service)
                }
                Relation::ReadsTable | Relation::WritesTable => Some(ContractFlowRole::Table),
                Relation::PublishesEvent => Some(ContractFlowRole::Event),
                Relation::CallsEndpoint => Some(ContractFlowRole::External),
                _ => None,
            };
            if let Some(role) = role
                && let Some(target) = graph.node(&edge.dst)
            {
                match edge.relation {
                    Relation::ReadsTable => {
                        feature_set.tables.insert(target.label.clone());
                        has_downstream_effects = true;
                    }
                    Relation::WritesTable => {
                        feature_set.tables.insert(target.label.clone());
                        direct_writes.insert(target.label.clone());
                        has_downstream_effects = true;
                    }
                    Relation::PublishesEvent | Relation::CallsEndpoint => {
                        has_downstream_effects = true;
                    }
                    _ => {}
                }
                flow.insert_node(target, role);
                flow.insert_graph_edge(edge, effect_for_relation(edge.relation), None, None);
            }
        }
        if let Some(table) = effects {
            all_pure &= table
                .get(&handler.id)
                .is_some_and(|summary| summary.is_pure_utility);
            for effect in table.effects_for(&handler.id) {
                if is_read_method && is_read_method_write(effect.kind, effect.scope) {
                    read_method_has_write_effect = match read_method_has_write_effect {
                        Some(EffectModality::Must) => Some(EffectModality::Must),
                        _ => Some(effect.modality),
                    };
                }
                merged
                    .entry((effect.kind, effect.resource.clone()))
                    .and_modify(|modality| {
                        if effect.modality == EffectModality::Must {
                            *modality = EffectModality::Must;
                        }
                    })
                    .or_insert(effect.modality);
                flow.insert_effect(
                    graph,
                    &handler.id,
                    effect.kind,
                    &effect.resource,
                    effect.modality,
                );
            }
        } else {
            all_pure = false;
        }
    }

    for ((kind, resource), _) in &merged {
        if matches!(kind, EffectKind::DbRead | EffectKind::DbWrite) {
            feature_set.tables.insert(resource.clone());
        }
    }

    let classification = apply_signature_roles(&handler_facts, &mut referenced_types);
    if !classification.excluded_ids.is_empty() {
        referenced_types = referenced_types
            .into_iter()
            .filter(|(id, _)| !classification.excluded_ids.contains(id))
            .collect();
        feature_set.types = feature_set
            .types
            .iter()
            .filter(|id| !classification.excluded_ids.contains(*id))
            .cloned()
            .collect();
    }
    insert_dto_flow(
        graph,
        candidate,
        &referenced_types,
        &reference_locations,
        &classification.non_dto_names,
        &mut flow,
    );

    let effect_profile = effect_profile(&merged, all_pure);
    let write_resources: OrderedSet<String> = merged
        .iter()
        .filter(|((kind, _), _)| *kind == EffectKind::DbWrite)
        .map(|((_, resource), _)| resource.clone())
        .chain(direct_writes)
        .collect();
    let mut cross_domain_drift = Vec::new();
    if let (Some(spec), Some(source_domain)) = (spec, domain_id.as_deref()) {
        for resource in write_resources {
            for table in matching_resources(graph, NodeKind::DbTable, &resource) {
                if let Some(target_domain) = spec.domain_of(&table.file)
                    && target_domain.id != source_domain
                {
                    cross_domain_drift.push(ContractDomainDrift {
                        source_domain: source_domain.to_string(),
                        target_domain: target_domain.id.clone(),
                        resource: resource.clone(),
                        relation: Relation::WritesTable,
                    });
                }
            }
        }
    }
    cross_domain_drift.sort_by(|left, right| {
        left.resource
            .cmp(&right.resource)
            .then_with(|| left.target_domain.cmp(&right.target_domain))
    });
    cross_domain_drift.dedup();

    let evidence = EndpointEvidence {
        domain_id,
        domain_label,
        tables: feature_set.tables.iter().cloned().collect(),
        handler_signatures: handler_signatures.into_iter().collect(),
        referenced_types: referenced_types.into_values().collect(),
        test_caller_count: tests.len(),
        deprecated,
        signals: ContractSignals {
            dangling_client: candidate.health
                == crate::domain::schema::ContractHealth::DanglingClient,
            zero_in_repo_callers: candidate.callers.is_empty(),
            zero_test_refs: tests.is_empty(),
            no_downstream_effects: merged.is_empty() && !has_downstream_effects,
            read_method_has_write_effect,
            cross_domain_drift,
            similar_endpoints: Vec::new(),
        },
        effects: effect_profile,
        doc: endpoint_doc
            .or(handler_doc)
            .or_else(|| candidate.signature.as_deref().and_then(openapi_summary)),
        flow: flow.finish(),
    };
    (evidence, feature_set)
}

fn openapi_summary(signature: &str) -> Option<String> {
    signature
        .split_once(" - ")
        .map(|(_, summary)| summary.trim().to_string())
        .filter(|summary| !summary.is_empty())
}

fn type_ref(node: &Node) -> ContractTypeRef {
    ContractTypeRef {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        file: node.file.clone(),
        line: node.line,
        role: ContractTypeRole::Reference,
        // 原始 `node.signature` 透传（DTO 字段/变体摘要由解析器写入），缺失保持 None。
        summary: node.signature.clone(),
    }
}

/// `GET 写` 只报告有明确跨请求/外部写证据的副作用。
/// `Param` / `ReqContext` 是调用方或单次请求内的写；`Unknown` 只证明发生了状态变更，
/// 但无法证明逃逸，不据此发出契约告警。ICFG 仍使用完整的 `EffectKind::is_write()` 口径。
fn is_read_method_write(kind: EffectKind, scope: StateScope) -> bool {
    match kind {
        EffectKind::DbWrite
        | EffectKind::CacheWrite
        | EffectKind::CacheInvalidate
        | EffectKind::EventEmit
        | EffectKind::ExternalWrite => true,
        EffectKind::StateMut => matches!(
            scope,
            StateScope::GlobalStatic | StateScope::Session | StateScope::SelfField
        ),
        _ => false,
    }
}

fn effect_profile(
    effects: &OrderedMap<(EffectKind, String), EffectModality>,
    is_pure_utility: bool,
) -> ContractEffectProfile {
    let mut profile = ContractEffectProfile {
        is_pure_utility,
        ..ContractEffectProfile::default()
    };
    for ((kind, resource), modality) in effects {
        let item = ContractResourceEffect {
            resource: resource.clone(),
            modality: *modality,
        };
        match kind {
            EffectKind::DbRead => profile.reads_tables.push(item),
            EffectKind::DbWrite => profile.writes_tables.push(item),
            EffectKind::EventEmit => profile.emits_events.push(item),
            EffectKind::ExternalRead | EffectKind::ExternalWrite => {
                profile.external_calls.push(item)
            }
            _ => {}
        }
    }
    for values in [
        &mut profile.reads_tables,
        &mut profile.writes_tables,
        &mut profile.emits_events,
        &mut profile.external_calls,
    ] {
        values.sort_by(|left, right| {
            left.resource
                .cmp(&right.resource)
                .then_with(|| left.modality.cmp(&right.modality))
        });
    }
    profile
}

fn apply_overlaps(
    graph: &Graph,
    candidates: &OrderedMap<NodeId, Candidate>,
    evidence: &mut OrderedMap<NodeId, EndpointEvidence>,
    features: &OrderedMap<NodeId, FeatureSets>,
) {
    let ids: Vec<NodeId> = features.keys().cloned().collect();
    let active_endpoints = features.values().filter(|set| !set.is_empty()).count();
    let mut doc_freq: OrderedMap<String, usize> = OrderedMap::new();
    for set in features.values() {
        for resource in set.all() {
            *doc_freq.entry(resource).or_default() += 1;
        }
    }
    let is_ubiquitous = |prefixed: &str| -> bool {
        if active_endpoints < 5 || prefixed.starts_with("table:") {
            return false;
        }
        doc_freq
            .get(prefixed)
            .is_some_and(|&df| df >= 4 && df * 5 > active_endpoints)
    };

    let mut effective: OrderedMap<NodeId, FeatureSets> = OrderedMap::new();
    for (id, set) in features {
        let filtered = FeatureSets {
            calls: set
                .calls
                .iter()
                .filter(|call| !is_ubiquitous(&format!("call:{call}")))
                .cloned()
                .collect(),
            tables: set.tables.clone(),
            types: set
                .types
                .iter()
                .filter(|ty| !is_ubiquitous(&format!("type:{ty}")))
                .cloned()
                .collect(),
        };
        effective.insert(id.clone(), filtered);
    }

    let mut inverted: OrderedMap<String, Vec<usize>> = OrderedMap::new();
    for (index, id) in ids.iter().enumerate() {
        let Some(features) = effective.get(id).filter(|features| !features.is_empty()) else {
            continue;
        };
        for resource in features.all() {
            inverted.entry(resource).or_default().push(index);
        }
    }
    let mut pairs = OrderedSet::new();
    for indexes in inverted.values() {
        for (offset, left) in indexes.iter().enumerate() {
            for right in &indexes[offset + 1..] {
                pairs.insert((*left.min(right), *left.max(right)));
            }
        }
    }
    for (left_index, right_index) in pairs {
        if let (Some(left_cand), Some(right_cand)) = (
            candidates.get(&ids[left_index]),
            candidates.get(&ids[right_index]),
        ) && left_cand.protocol == crate::domain::schema::ContractProtocol::Http
            && right_cand.protocol == crate::domain::schema::ContractProtocol::Http
            && left_cand.method != right_cand.method
        {
            continue;
        }
        let (Some(left_features), Some(right_features)) = (
            effective.get(&ids[left_index]),
            effective.get(&ids[right_index]),
        ) else {
            continue;
        };
        let shared_calls = shared(&left_features.calls, &right_features.calls);
        let shared_tables = shared(&left_features.tables, &right_features.tables);
        let shared_types = shared(&left_features.types, &right_features.types);
        let shared_count = shared_calls.len() + shared_tables.len() + shared_types.len();
        let union_count = left_features.all().len() + right_features.all().len() - shared_count;
        if union_count == 0 {
            continue;
        }
        let jaccard_bps = ((shared_count as u64 * 10_000) / union_count as u64) as u32;
        let qualified = if shared_tables.is_empty() && shared_calls.is_empty() {
            shared_types.len() >= 2 && jaccard_bps >= 5_000
        } else {
            shared_count >= 2 || jaccard_bps >= 5_000
        };
        if !qualified {
            continue;
        }
        for (source, target) in [(left_index, right_index), (right_index, left_index)] {
            let Some(target_card) = graph.node(&ids[target]) else {
                continue;
            };
            if let Some(source_evidence) = evidence.get_mut(&ids[source]) {
                source_evidence
                    .signals
                    .similar_endpoints
                    .push(ContractOverlap {
                        endpoint_id: target_card.id.clone(),
                        label: target_card.label.clone(),
                        shared_tables: shared_tables.clone(),
                        shared_calls: shared_calls.clone(),
                        shared_types: shared_types.clone(),
                        jaccard_bps,
                    });
            }
        }
    }
    for item in evidence.values_mut() {
        item.signals.similar_endpoints.sort_by(|left, right| {
            right
                .jaccard_bps
                .cmp(&left.jaccard_bps)
                .then_with(|| left.endpoint_id.cmp(&right.endpoint_id))
        });
        item.signals
            .similar_endpoints
            .truncate(MAX_SIMILAR_ENDPOINTS);
    }
}

fn shared(left: &OrderedSet<String>, right: &OrderedSet<String>) -> Vec<String> {
    left.intersection(right).cloned().collect()
}

fn effect_for_relation(relation: Relation) -> Option<EffectKind> {
    Some(match relation {
        Relation::ReadsTable => EffectKind::DbRead,
        Relation::WritesTable => EffectKind::DbWrite,
        Relation::PublishesEvent => EffectKind::EventEmit,
        _ => return None,
    })
}

fn effect_token(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::DbRead => "db_read",
        EffectKind::DbWrite => "db_write",
        EffectKind::TxBegin => "tx_begin",
        EffectKind::TxCommit => "tx_commit",
        EffectKind::TxRollback => "tx_rollback",
        EffectKind::TxSavepoint => "tx_savepoint",
        EffectKind::CacheRead => "cache_read",
        EffectKind::CacheWrite => "cache_write",
        EffectKind::CacheInvalidate => "cache_invalidate",
        EffectKind::EventEmit => "event_emit",
        EffectKind::ExternalRead => "external_read",
        EffectKind::ExternalWrite => "external_write",
        EffectKind::StateMut => "state_mut",
    }
}

fn effect_relation(kind: EffectKind) -> Relation {
    match kind {
        EffectKind::DbRead => Relation::ReadsTable,
        EffectKind::DbWrite => Relation::WritesTable,
        EffectKind::EventEmit => Relation::PublishesEvent,
        EffectKind::ExternalRead | EffectKind::ExternalWrite => Relation::CallsEndpoint,
        _ => Relation::Uses,
    }
}

fn effect_role(kind: EffectKind) -> ContractFlowRole {
    match kind {
        EffectKind::DbRead | EffectKind::DbWrite => ContractFlowRole::Table,
        EffectKind::EventEmit => ContractFlowRole::Event,
        EffectKind::ExternalRead | EffectKind::ExternalWrite => ContractFlowRole::External,
        _ => ContractFlowRole::Resource,
    }
}

/// 只有真实跨边界资源才进入接口契约流：内存字段突变、事务控制原语与空资源名都不算下游资源。
fn is_contract_flow_effect(kind: EffectKind, resource: &str) -> bool {
    if resource.trim().is_empty() {
        return false;
    }
    matches!(
        kind,
        EffectKind::DbRead
            | EffectKind::DbWrite
            | EffectKind::EventEmit
            | EffectKind::ExternalRead
            | EffectKind::ExternalWrite
            | EffectKind::CacheRead
            | EffectKind::CacheWrite
            | EffectKind::CacheInvalidate
    )
}

fn flow_edge(
    edge: &karta_model::graph::Edge,
    effect: Option<EffectKind>,
    modality: Option<EffectModality>,
    contract_role: Option<ContractTypeRole>,
) -> ContractFlowEdge {
    let occurrence = occurrence_of(edge.file.clone(), edge.line);
    let occurrences: Vec<_> = occurrence.into_iter().collect();
    ContractFlowEdge {
        src: edge.src.clone(),
        dst: edge.dst.clone(),
        relation: edge.relation,
        confidence: edge.confidence,
        file: occurrences.first().and_then(|item| item.file.clone()),
        line: occurrences
            .first()
            .map(|item| item.line)
            .unwrap_or(edge.line),
        effect,
        modality,
        call_count: 1,
        occurrences,
        contract_role,
    }
}

fn occurrence_of(file: Option<String>, line: u32) -> Option<ContractFlowOccurrence> {
    let file = file.filter(|value| !value.trim().is_empty());
    (file.is_some() || line > 0).then_some(ContractFlowOccurrence { file, line })
}

fn edge_occurrence(file: &str, line: u32) -> Option<ContractFlowOccurrence> {
    occurrence_of((!file.trim().is_empty()).then(|| file.to_string()), line)
}

/// 聚合边的计数口径：有真实触发行时等于去重后的行数，否则至少为 1。
fn effective_call_count(occurrences: &[ContractFlowOccurrence], fallback: u32) -> u32 {
    if occurrences.is_empty() {
        fallback.max(1)
    } else {
        u32::try_from(occurrences.len()).unwrap_or(u32::MAX)
    }
}

/// 同一资源同时出现 Must 与 May 时，Must 压过 May，不丢强保证。
fn merge_modality(
    left: Option<EffectModality>,
    right: Option<EffectModality>,
) -> Option<EffectModality> {
    match (left, right) {
        (Some(EffectModality::Must), _) | (_, Some(EffectModality::Must)) => {
            Some(EffectModality::Must)
        }
        (Some(EffectModality::May), _) | (_, Some(EffectModality::May)) => {
            Some(EffectModality::May)
        }
        _ => None,
    }
}

struct LocalFlowBuilder {
    nodes: OrderedMap<NodeId, ContractFlowNode>,
    edges: Vec<ContractFlowEdge>,
}

impl LocalFlowBuilder {
    fn new(graph: &Graph, candidate: &Candidate) -> Self {
        let mut nodes = OrderedMap::new();
        nodes.insert(
            candidate.id.clone(),
            ContractFlowNode {
                id: candidate.id.clone(),
                label: candidate.label.clone(),
                kind: NodeKind::ApiEndpoint,
                role: ContractFlowRole::Endpoint,
                file: candidate.file.clone(),
                line: candidate.line,
                signature: candidate.signature.clone(),
                is_test: false,
            },
        );
        for party in candidate.callers.values() {
            nodes.insert(
                party.id.clone(),
                ContractFlowNode {
                    id: party.id.clone(),
                    label: party.label.clone(),
                    kind: party.kind,
                    role: ContractFlowRole::Caller,
                    file: party.file.clone(),
                    line: party.line,
                    signature: graph
                        .node(&party.id)
                        .and_then(|node| node.signature.clone()),
                    is_test: false,
                },
            );
        }
        for party in candidate.handlers.values() {
            nodes.insert(
                party.id.clone(),
                ContractFlowNode {
                    id: party.id.clone(),
                    label: party.label.clone(),
                    kind: party.kind,
                    role: ContractFlowRole::Handler,
                    file: party.file.clone(),
                    line: party.line,
                    signature: graph
                        .node(&party.id)
                        .and_then(|node| node.signature.clone()),
                    is_test: false,
                },
            );
        }
        let mut builder = Self {
            nodes,
            edges: Vec::new(),
        };
        for edge in &candidate.edges {
            builder.insert_edge(flow_edge_from_contract(edge));
        }
        builder.insert_test_references(graph, candidate);
        builder
    }

    /// 真实测试引用者进入 L3 左侧消费面：仅 `EdgeScope::Test` 的 `Calls`/`CallsEndpoint`
    /// 且指向本端点或其 handler 的边；不参与生产 caller_count、DTO、服务、表或重合特征。
    fn insert_test_references(&mut self, graph: &Graph, candidate: &Candidate) {
        for edge in graph.edges() {
            if edge.scope != EdgeScope::Test
                || !matches!(edge.relation, Relation::Calls | Relation::CallsEndpoint)
                || edge.src == edge.dst
                || (edge.dst != candidate.id && !candidate.handlers.contains_key(&edge.dst))
            {
                continue;
            }
            let Some(source) = graph.node(&edge.src) else {
                continue;
            };
            self.nodes
                .entry(source.id.clone())
                .or_insert_with(|| ContractFlowNode {
                    id: source.id.clone(),
                    label: source.label.clone(),
                    kind: source.kind,
                    role: ContractFlowRole::Caller,
                    file: source.file.clone(),
                    line: source.line,
                    signature: source.signature.clone(),
                    is_test: true,
                });
            // 保留测试边真实 dst（handler 就保持 handler）与真实 file/line，多行由聚合器合并。
            self.insert_graph_edge(edge, effect_for_relation(edge.relation), None, None);
        }
    }

    fn insert_node(&mut self, node: &Node, role: ContractFlowRole) {
        self.nodes
            .entry(node.id.clone())
            .or_insert_with(|| ContractFlowNode {
                id: node.id.clone(),
                label: node.label.clone(),
                kind: node.kind,
                role,
                file: node.file.clone(),
                line: node.line,
                signature: node.signature.clone(),
                is_test: false,
            });
    }

    /// DTO 节点：真实 Struct/Enum/TypeAlias 引用优先归为 `Dto`，避免被同名服务边抢走角色。
    fn insert_dto_node(&mut self, node: &Node) {
        if let Some(existing) = self.nodes.get_mut(&node.id) {
            if existing.role != ContractFlowRole::Dto {
                existing.role = ContractFlowRole::Dto;
                existing.kind = node.kind;
                existing.label = node.label.clone();
                existing.file = node.file.clone();
                existing.line = node.line;
                existing.signature = node.signature.clone();
                existing.is_test = false;
            }
            return;
        }
        self.insert_node(node, ContractFlowRole::Dto);
    }

    /// 按 `(src, dst, relation, contract_role)` 聚合单条边：
    /// 保留全部去重后的真实触发位置，计数为触发行数；Modality 取 Must 压过 May。
    fn insert_edge(&mut self, mut incoming: ContractFlowEdge) {
        incoming.occurrences.sort();
        incoming.occurrences.dedup();
        let incoming_count = incoming.call_count.max(1);
        if let Some(existing) = self.edges.iter_mut().find(|edge| {
            edge.src == incoming.src
                && edge.dst == incoming.dst
                && edge.relation == incoming.relation
                && edge.contract_role == incoming.contract_role
        }) {
            existing
                .occurrences
                .extend(incoming.occurrences.iter().cloned());
            existing.occurrences.sort();
            existing.occurrences.dedup();
            existing.call_count = effective_call_count(
                &existing.occurrences,
                existing.call_count.max(incoming_count),
            );
            if existing.effect.is_none() {
                existing.effect = incoming.effect;
            }
            existing.modality = merge_modality(existing.modality, incoming.modality);
            existing.confidence = existing.confidence.min(incoming.confidence);
            if let Some(first) = existing.occurrences.first() {
                existing.file = first.file.clone();
                existing.line = first.line;
            } else if existing.file.is_none() && existing.line == 0 {
                existing.file = incoming.file;
                existing.line = incoming.line;
            }
        } else {
            incoming.call_count = effective_call_count(&incoming.occurrences, incoming_count);
            if let Some(first) = incoming.occurrences.first() {
                incoming.file = first.file.clone();
                incoming.line = first.line;
            }
            self.edges.push(incoming);
        }
    }

    fn insert_graph_edge(
        &mut self,
        edge: &karta_model::graph::Edge,
        effect: Option<EffectKind>,
        modality: Option<EffectModality>,
        contract_role: Option<ContractTypeRole>,
    ) {
        self.insert_edge(flow_edge(edge, effect, modality, contract_role));
    }

    fn insert_effect(
        &mut self,
        graph: &Graph,
        handler_id: &str,
        kind: EffectKind,
        resource: &str,
        modality: EffectModality,
    ) {
        if !is_contract_flow_effect(kind, resource) {
            return;
        }
        let resource_kind = match kind {
            EffectKind::DbRead | EffectKind::DbWrite => Some(NodeKind::DbTable),
            EffectKind::EventEmit => Some(NodeKind::EventChannel),
            _ => None,
        };
        let existing = resource_kind.and_then(|node_kind| {
            matching_resources(graph, node_kind, resource)
                .into_iter()
                .next()
        });
        let target = if let Some(node) = existing {
            node.id.clone()
        } else {
            format!("effect:{}:{}", effect_token(kind), resource)
        };
        if !self.nodes.contains_key(&target) {
            if let Some(node) = graph.node(&target) {
                self.insert_node(node, effect_role(kind));
            } else {
                self.nodes.insert(
                    target.clone(),
                    ContractFlowNode {
                        id: target.clone(),
                        label: resource.to_string(),
                        kind: NodeKind::Unknown,
                        role: effect_role(kind),
                        file: String::new(),
                        line: 0,
                        signature: None,
                        is_test: false,
                    },
                );
            }
        }
        let relation = effect_relation(kind);
        // 若图内已有同一条真实边，把 Must/May 与 effect 合并进去：
        // 保留原 confidence / file:line / occurrences / call_count，不画两条重复线。
        let existing_edge = self
            .edges
            .iter()
            .find(|edge| {
                edge.src == handler_id
                    && edge.dst == target
                    && edge.relation == relation
                    && edge.contract_role.is_none()
            })
            .map(|edge| edge.confidence);
        self.insert_edge(ContractFlowEdge {
            src: handler_id.to_string(),
            dst: target,
            relation,
            confidence: existing_edge.unwrap_or(Confidence::Extracted),
            file: None,
            line: 0,
            effect: Some(kind),
            modality: Some(modality),
            call_count: 1,
            occurrences: Vec::new(),
            contract_role: None,
        });
    }

    fn finish(self) -> ContractLocalFlow {
        let mut nodes: Vec<_> = self.nodes.into_values().collect();
        nodes.sort_by(|left, right| {
            left.role
                .cmp(&right.role)
                .then_with(|| left.label.cmp(&right.label))
                .then_with(|| left.id.cmp(&right.id))
        });
        let mut edges: Vec<_> = self.edges.into_iter().collect();
        edges.sort_by(|left, right| {
            left.src
                .cmp(&right.src)
                .then_with(|| left.dst.cmp(&right.dst))
                .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
                .then_with(|| left.effect.cmp(&right.effect))
                .then_with(|| left.modality.cmp(&right.modality))
                .then_with(|| left.contract_role.cmp(&right.contract_role))
        });
        // 聚合已在 insert_edge 完成；这里不再按完整值 dedup，避免误丢 occurrences 证据。
        ContractLocalFlow { nodes, edges }
    }
}

fn flow_edge_from_contract(edge: &ContractEdge) -> ContractFlowEdge {
    let occurrence = occurrence_of(edge.file.clone(), edge.line);
    let occurrences: Vec<_> = occurrence.into_iter().collect();
    ContractFlowEdge {
        src: edge.src.clone(),
        dst: edge.dst.clone(),
        relation: edge.relation,
        confidence: edge.confidence,
        file: occurrences.first().and_then(|item| item.file.clone()),
        line: occurrences
            .first()
            .map(|item| item.line)
            .unwrap_or(edge.line),
        effect: effect_for_relation(edge.relation),
        modality: None,
        call_count: 1,
        occurrences,
        contract_role: None,
    }
}

fn is_dto_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Struct | NodeKind::Enum | NodeKind::TypeAlias
    )
}

/// 真实 DTO 节点：不得是链接阶段物化的 unresolved 占位。
fn is_real_dto_node(node: &Node) -> bool {
    if !is_dto_kind(node.kind) || node.id.starts_with("unresolved:") {
        return false;
    }
    !node.signature.as_deref().is_some_and(|signature| {
        matches!(
            signature,
            karta_index::extract::UNRESOLVED_ENDPOINT_SIGNATURE
                | karta_index::extract::UNRESOLVED_EVENT_SIGNATURE
                | karta_index::extract::IMPLICIT_TABLE_SIGNATURE
                | "unresolved_type"
                | "unresolved"
        )
    })
}

/// 为每个直接引用的真实 DTO 构造 endpoint→DTO 语义边（角色取自签名归类），
/// 并沿图内 `HasField` 展开 1–2 跳嵌套子 DTO（根为第 0 跳，最多到第 2 跳）。
fn insert_dto_flow(
    graph: &Graph,
    candidate: &Candidate,
    referenced_types: &OrderedMap<NodeId, ContractTypeRef>,
    reference_locations: &OrderedMap<NodeId, OrderedSet<ContractFlowOccurrence>>,
    non_dto_names: &OrderedSet<String>,
    flow: &mut LocalFlowBuilder,
) {
    for ty in referenced_types.values() {
        if !is_dto_kind(ty.kind) || non_dto_names.contains(&ty.label) {
            continue;
        }
        let Some(node) = graph.node(&ty.id) else {
            continue;
        };
        if !is_real_dto_node(node) {
            continue;
        }
        flow.insert_dto_node(node);
        let mut locations: Vec<ContractFlowOccurrence> = reference_locations
            .get(&ty.id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        if locations.is_empty()
            && let Some(occurrence) = occurrence_of(Some(candidate.file.clone()), candidate.line)
        {
            locations.push(occurrence);
        }
        locations.sort();
        locations.dedup();
        let file = locations.first().and_then(|item| item.file.clone());
        let line = locations.first().map(|item| item.line).unwrap_or(0);
        flow.insert_edge(ContractFlowEdge {
            src: candidate.id.clone(),
            dst: ty.id.clone(),
            relation: Relation::References,
            confidence: Confidence::Extracted,
            file,
            line,
            effect: None,
            modality: None,
            call_count: effective_call_count(&locations, 1),
            occurrences: locations,
            contract_role: Some(ty.role),
        });
        expand_dto_fields(graph, flow, node, non_dto_names);
    }
}

fn expand_dto_fields(
    graph: &Graph,
    flow: &mut LocalFlowBuilder,
    root: &Node,
    non_dto_names: &OrderedSet<String>,
) {
    let mut visited: OrderedSet<NodeId> = OrderedSet::new();
    let mut queue: VecDeque<(NodeId, u32)> = VecDeque::new();
    visited.insert(root.id.clone());
    queue.push_back((root.id.clone(), 0));
    while let Some((current, depth)) = queue.pop_front() {
        if depth >= 2 {
            continue;
        }
        for edge in graph.out_edges(&current) {
            if edge.relation != Relation::HasField {
                continue;
            }
            let Some(target) = graph.node(&edge.dst) else {
                continue;
            };
            if !is_real_dto_node(target) || non_dto_names.contains(&target.label) {
                continue;
            }
            flow.insert_dto_node(target);
            flow.insert_graph_edge(edge, None, None, None);
            let next_depth = depth + 1;
            if visited.insert(target.id.clone()) && next_depth < 2 {
                queue.push_back((target.id.clone(), next_depth));
            }
        }
    }
}

#[derive(Debug, Clone)]
struct HandlerSignatureFact {
    signature: String,
    language: Option<String>,
}

#[derive(Debug, Default)]
struct RoleClassification {
    /// 仅出现在框架注入/语法包装位置、且没有真实语义角色的类型：不进入 referenced_types/flow。
    excluded_ids: OrderedSet<NodeId>,
    /// 语法包装/框架对象名：即使真实图内有同名类型节点，也不当作契约 DTO。
    non_dto_names: OrderedSet<String>,
}

#[derive(Debug)]
struct SignatureAssignment {
    mention: Vec<String>,
    role: ContractTypeRole,
}

#[derive(Debug, Default)]
struct SignatureFacts {
    assignments: Vec<SignatureAssignment>,
    injected: OrderedSet<String>,
    wrappers: OrderedSet<String>,
}

/// 多 handler 对同一类型角色不一致时的确定性合并：Error > Response > Request > Reference。
/// 只合并真实签名位置得出的角色，绝不按类型名猜测。
fn role_priority(role: ContractTypeRole) -> u8 {
    match role {
        ContractTypeRole::Error => 3,
        ContractTypeRole::Response => 2,
        ContractTypeRole::Request => 1,
        ContractTypeRole::Reference => 0,
    }
}

fn apply_signature_roles(
    handlers: &[HandlerSignatureFact],
    referenced_types: &mut OrderedMap<NodeId, ContractTypeRef>,
) -> RoleClassification {
    let mut roles: OrderedMap<NodeId, ContractTypeRole> = OrderedMap::new();
    let mut injected: OrderedSet<String> = OrderedSet::new();
    let mut wrappers: OrderedSet<String> = OrderedSet::new();
    for handler in handlers {
        let facts = signature_facts(&handler.signature, handler.language.as_deref());
        injected.extend(facts.injected.iter().cloned());
        wrappers.extend(facts.wrappers.iter().cloned());
        for assignment in &facts.assignments {
            for id in matching_type_ids(referenced_types, &assignment.mention) {
                let entry = roles.entry(id).or_insert(ContractTypeRole::Reference);
                if role_priority(assignment.role) > role_priority(*entry) {
                    *entry = assignment.role;
                }
            }
        }
    }
    let mut excluded_ids = OrderedSet::new();
    let mut non_dto_names = wrappers;
    for (id, ty) in referenced_types.iter_mut() {
        if let Some(role) = roles.get(id) {
            ty.role = *role;
        }
        // 外层 Router/框架装配包装即使作为普通引用出现在 referenced_types，只要没有真实
        // 契约角色（仍是 Reference）就必须剔除，不能留下假 DTO。
        if is_response_assembly_wrapper(&ty.label) {
            non_dto_names.insert(ty.label.clone());
        }
        if ty.role == ContractTypeRole::Reference
            && (injected.contains(&ty.label) || non_dto_names.contains(&ty.label))
        {
            excluded_ids.insert(id.clone());
        }
    }
    RoleClassification {
        excluded_ids,
        non_dto_names,
    }
}

/// 签名里的类型路径可能是短名或限定名；仅匹配真实存在的 referenced_types。
/// 同名多候选时优先用限定段在类型节点 ID/文件上的命中消歧，仍并列则全部命中（确定性）。
fn matching_type_ids(
    referenced_types: &OrderedMap<NodeId, ContractTypeRef>,
    mention: &[String],
) -> Vec<NodeId> {
    let Some(last) = mention.last() else {
        return Vec::new();
    };
    let candidates: Vec<(&NodeId, &ContractTypeRef)> = referenced_types
        .iter()
        .filter(|(_, ty)| ty.label == *last)
        .collect();
    if candidates.len() <= 1 || mention.len() <= 1 {
        return candidates.into_iter().map(|(id, _)| id.clone()).collect();
    }
    let qualifiers = &mention[..mention.len() - 1];
    let mut scored: Vec<(usize, NodeId)> = candidates
        .into_iter()
        .map(|(id, ty)| (qualifier_score(qualifiers, id, &ty.file), id.clone()))
        .collect();
    let best = scored.iter().map(|(score, _)| *score).max().unwrap_or(0);
    if best > 0 {
        scored.retain(|(score, _)| *score == best);
    }
    scored.into_iter().map(|(_, id)| id).collect()
}

fn qualifier_score(qualifiers: &[String], id: &str, file: &str) -> usize {
    let tokens: Vec<&str> = id
        .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        .chain(file.split(|ch: char| !(ch.is_alphanumeric() || ch == '_')))
        .filter(|token| !token.is_empty())
        .collect();
    qualifiers
        .iter()
        .filter(|segment| {
            let segment = segment.as_str();
            !matches!(segment, "crate" | "self" | "super") && tokens.contains(&segment)
        })
        .count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TypeMode {
    Request,
    Return,
    Error,
    Reference,
    Injection,
}

impl TypeMode {
    fn role(self) -> ContractTypeRole {
        match self {
            Self::Request => ContractTypeRole::Request,
            Self::Return => ContractTypeRole::Response,
            Self::Error => ContractTypeRole::Error,
            Self::Reference | Self::Injection => ContractTypeRole::Reference,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignatureSyntax {
    Rust,
    Python,
    Go,
    Java,
    Js,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WrapperKind {
    Result,
    RequestExtractor,
    Injection,
    Transparent,
    Annotated,
    Literal,
    ResponseObject,
    /// 框架路由装配/注入容器（`Router<T>`、`axum::Router<T>`、`utoipa_router` 别名等）。
    ResponseAssembly,
    FrameworkRequest,
    None,
}

/// 外层 Router 类型是框架路由装配容器（`Router` / `axum::Router` / `MethodRouter` /
/// `UtoipaRouter` / `utoipa_router` 等别名），不是业务响应 DTO。大小写不敏感地识别
/// 以 `router` 结尾的末段名，保守覆盖各类外层 Router 别名。
fn is_response_assembly_wrapper(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with("router")
}

/// 静态语法容器分类：只用于签名位置解析，不臆造 HTTP 状态码/DTO 字段。
fn wrapper_kind(name: &str) -> WrapperKind {
    if is_response_assembly_wrapper(name) {
        return WrapperKind::ResponseAssembly;
    }
    match name {
        "Result" => WrapperKind::Result,
        "Path" | "Query" | "Json" | "Form" | "Multipart" | "RawForm" | "RawQuery" | "NdJson"
        | "TypedHeader" => WrapperKind::RequestExtractor,
        "State" | "Extension" | "ConnectInfo" => WrapperKind::Injection,
        "Option" | "Vec" | "Box" | "Arc" | "Rc" | "Cow" | "Pin" | "Ref" | "RefMut" | "Mutex"
        | "RwLock" | "Cell" | "HashMap" | "BTreeMap" | "Map" | "HashSet" | "BTreeSet"
        | "VecDeque" | "LinkedList" | "Array" | "List" | "Set" | "Dict" | "Mapping"
        | "Sequence" | "Iterable" | "Iterator" | "Collection" | "Optional" | "Union"
        | "Promise" | "Observable" | "Future" | "CompletableFuture" | "CompletionStage"
        | "Mono" | "Flux" | "Task" | "IO" | "Deferred" | "Either" | "Tuple" => {
            WrapperKind::Transparent
        }
        "Annotated" => WrapperKind::Annotated,
        "Literal" => WrapperKind::Literal,
        "Response" | "HttpResponse" | "ResponseEntity" | "Html" | "Sse" | "WithStatus"
        | "Created" | "Accepted" | "Ok" | "Err" => WrapperKind::ResponseObject,
        "Request" | "HttpRequest" | "ServerRequest" | "ServerResponse" | "RequestContext"
        | "HttpContext" | "HttpServerRequest" | "NextFunction" | "IRRequest" | "Context"
        | "Ctx" | "ResponseWriter" | "WebSocketUpgrade" | "UploadFile" | "BackgroundTasks"
        | "HTTPConnection" | "HeaderMap" | "HeaderValue" | "Headers" | "Body" | "Bytes"
        | "Cookies" | "Session" | "Method" | "Uri" | "Version" | "StatusCode" | "SocketAddr"
        | "TcpStream" | "Redirect" | "Host" => WrapperKind::FrameworkRequest,
        _ => WrapperKind::None,
    }
}

fn is_primitive_or_keyword(name: &str) -> bool {
    matches!(
        name,
        "String"
            | "str"
            | "bool"
            | "char"
            | "byte"
            | "rune"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f16"
            | "f32"
            | "f64"
            | "f128"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "float32"
            | "float64"
            | "complex64"
            | "complex128"
            | "string"
            | "error"
            | "any"
            | "void"
            | "var"
            | "boolean"
            | "number"
            | "bigint"
            | "symbol"
            | "undefined"
            | "null"
            | "never"
            | "unknown"
            | "object"
            | "None"
            | "Any"
            | "bytes"
            | "list"
            | "dict"
            | "set"
            | "tuple"
            | "type"
            | "Self"
            | "self"
            | "super"
            | "crate"
            | "fn"
            | "func"
            | "fun"
            | "map"
            | "chan"
            | "struct"
            | "interface"
            | "enum"
            | "union"
            | "class"
            | "where"
            | "dyn"
            | "impl"
            | "async"
            | "await"
            | "true"
            | "false"
            | "nil"
            | "Record"
            | "Partial"
            | "Pick"
            | "Omit"
            | "Readonly"
            | "Required"
            | "Exclude"
            | "Extract"
            | "ReturnType"
            | "Parameters"
    )
}

fn signature_syntax(chars: &[char], language: Option<&str>) -> SignatureSyntax {
    let lang = language.unwrap_or("").to_ascii_lowercase();
    match lang.as_str() {
        "rust" => return SignatureSyntax::Rust,
        "python" => return SignatureSyntax::Python,
        "go" | "golang" => return SignatureSyntax::Go,
        "java" | "kotlin" => return SignatureSyntax::Java,
        "javascript" | "typescript" | "js" | "ts" | "jsx" | "tsx" => return SignatureSyntax::Js,
        _ => {}
    }
    if find_keyword(chars, "fn").is_some() {
        SignatureSyntax::Rust
    } else if find_keyword(chars, "def").is_some() {
        SignatureSyntax::Python
    } else if find_keyword(chars, "func").is_some() {
        SignatureSyntax::Go
    } else if find_keyword(chars, "function").is_some() {
        SignatureSyntax::Js
    } else if (find_keyword(chars, "public").is_some()
        || find_keyword(chars, "private").is_some()
        || find_keyword(chars, "protected").is_some())
        && !chars.windows(2).any(|pair| pair == [')', ':'])
        && !chars.windows(2).any(|pair| pair == ['-', '>'])
    {
        SignatureSyntax::Java
    } else {
        SignatureSyntax::Unknown
    }
}

fn signature_facts(signature: &str, language: Option<&str>) -> SignatureFacts {
    let mut facts = SignatureFacts::default();
    let chars: Vec<char> = signature.trim().chars().collect();
    if chars.is_empty() {
        return facts;
    }
    let syntax = signature_syntax(&chars, language);
    let Some((open, close)) = locate_param_parens(&chars, syntax) else {
        return facts;
    };
    let params: String = chars[open + 1..close].iter().collect();
    for raw in split_top_level_chars(&params, ',') {
        classify_param(&raw, syntax, &mut facts);
    }
    let remainder: String = chars[close + 1..].iter().collect();
    let prefix: String = chars[..open].iter().collect();
    append_return_facts(&remainder, &prefix, syntax, &mut facts);
    facts
}

// ---- 签名定位与参数/返回值分段 ------------------------------------------------

fn is_ident_char(ch: char) -> bool {
    ch == '_' || ch == '$' || ch.is_alphanumeric()
}

fn find_keyword(chars: &[char], keyword: &str) -> Option<usize> {
    let kw: Vec<char> = keyword.chars().collect();
    if kw.is_empty() || chars.len() < kw.len() {
        return None;
    }
    for index in 0..=chars.len() - kw.len() {
        if chars[index..index + kw.len()] == kw[..]
            && (index == 0 || !is_ident_char(chars[index - 1]))
            && (index + kw.len() == chars.len() || !is_ident_char(chars[index + kw.len()]))
        {
            return Some(index);
        }
    }
    None
}

fn skip_ws(chars: &[char], mut index: usize) -> usize {
    while index < chars.len() && chars[index].is_whitespace() {
        index += 1;
    }
    index
}

fn skip_identifier(chars: &[char], mut index: usize) -> usize {
    while index < chars.len() && is_ident_char(chars[index]) {
        index += 1;
    }
    index
}

/// 从 `open` 的括号/尖括号/方括号/花括号找到匹配的闭括号（跳过 `->`/`=>` 的 `>`）。
fn matching_delim(chars: &[char], open: usize) -> Option<usize> {
    let (open_ch, close_ch) = match chars.get(open)? {
        '(' => ('(', ')'),
        '[' => ('[', ']'),
        '{' => ('{', '}'),
        '<' => ('<', '>'),
        _ => return None,
    };
    let mut depth = 0i32;
    let mut index = open;
    while index < chars.len() {
        let ch = chars[index];
        if ch == open_ch {
            depth += 1;
        } else if ch == close_ch {
            if open_ch == '<' && index > 0 && matches!(chars[index - 1], '-' | '=') {
                index += 1;
                continue;
            }
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

/// 找到标识符/名称之后的参数列表左括号；跳过 Rust/Go/TS 的泛型尖括号/方括号。
fn find_param_open_after_name(chars: &[char], mut index: usize) -> Option<usize> {
    while index < chars.len() {
        match chars[index] {
            '<' | '[' => {
                let close = matching_delim(chars, index)?;
                index = close + 1;
            }
            '(' => return Some(index),
            '{' | ';' => return None,
            _ => index += 1,
        }
    }
    None
}

fn skip_annotation(chars: &[char], mut index: usize) -> usize {
    if chars.get(index) != Some(&'@') {
        return index;
    }
    index += 1;
    let end = skip_identifier(chars, index);
    if end > index {
        index = end;
        while chars.get(index) == Some(&'.') {
            let next = skip_identifier(chars, index + 1);
            if next == index + 1 {
                break;
            }
            index = next;
        }
    }
    let probe = skip_ws(chars, index);
    if chars.get(probe) == Some(&'(')
        && let Some(close) = matching_delim(chars, probe)
    {
        return close + 1;
    }
    probe
}

fn skip_leading_annotations(chars: &[char], mut index: usize) -> usize {
    index = skip_ws(chars, index);
    while chars.get(index) == Some(&'@') {
        index = skip_ws(chars, skip_annotation(chars, index));
    }
    index
}

fn locate_last_top_level_paren(chars: &[char]) -> Option<(usize, usize)> {
    let mut found = None;
    let mut depth = 0i32;
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        match ch {
            '(' if depth == 0 => {
                let close = matching_delim(chars, index)?;
                found = Some((index, close));
                index = close + 1;
                continue;
            }
            '<' => depth += 1,
            '>' if !(index > 0 && matches!(chars[index - 1], '-' | '=')) => {
                depth = depth.saturating_sub(1);
            }
            '[' | '{' => depth += 1,
            ']' | '}' if depth > 0 => depth -= 1,
            _ => {}
        }
        index += 1;
    }
    found
}

fn locate_param_parens(chars: &[char], syntax: SignatureSyntax) -> Option<(usize, usize)> {
    match syntax {
        SignatureSyntax::Java => locate_last_top_level_paren(chars),
        SignatureSyntax::Rust => {
            if let Some(keyword) = find_keyword(chars, "fn") {
                let start = skip_identifier(chars, skip_ws(chars, keyword + 2));
                let open = find_param_open_after_name(chars, start)?;
                let close = matching_delim(chars, open)?;
                return Some((open, close));
            }
            // 容错：调用方只保留了 `name(Args) -> Ret` 的简短签名形态。
            let start = skip_leading_annotations(chars, 0);
            let open = find_param_open_after_name(chars, start)?;
            let close = matching_delim(chars, open)?;
            Some((open, close))
        }
        SignatureSyntax::Python => {
            let index = find_keyword(chars, "def")?;
            let start = skip_identifier(chars, skip_ws(chars, index + 3));
            let open = find_param_open_after_name(chars, start)?;
            let close = matching_delim(chars, open)?;
            Some((open, close))
        }
        SignatureSyntax::Go => {
            let index = find_keyword(chars, "func")?;
            let mut start = skip_ws(chars, index + 4);
            if chars.get(start) == Some(&'(') {
                let receiver_close = matching_delim(chars, start)?;
                let after = skip_ws(chars, receiver_close + 1);
                let after_name = skip_identifier(chars, after);
                if after_name > after {
                    let probe = skip_ws(chars, after_name);
                    if probe < chars.len() && matches!(chars[probe], '(' | '[' | '<') {
                        let open = find_param_open_after_name(chars, after_name)?;
                        let close = matching_delim(chars, open)?;
                        return Some((open, close));
                    }
                }
                return Some((start, receiver_close));
            }
            start = skip_identifier(chars, start);
            let open = find_param_open_after_name(chars, start)?;
            let close = matching_delim(chars, open)?;
            Some((open, close))
        }
        SignatureSyntax::Js if find_keyword(chars, "function").is_some() => {
            let index = find_keyword(chars, "function")?;
            let mut start = skip_ws(chars, index + 8);
            if chars.get(start) == Some(&'*') {
                start = skip_ws(chars, start + 1);
            }
            let start = skip_identifier(chars, start);
            let open = find_param_open_after_name(chars, start)?;
            let close = matching_delim(chars, open)?;
            Some((open, close))
        }
        SignatureSyntax::Js | SignatureSyntax::Unknown => {
            let start = skip_leading_annotations(chars, 0);
            let open = find_param_open_after_name(chars, start)?;
            let close = matching_delim(chars, open)?;
            Some((open, close))
        }
    }
}

/// 跳过字符串字面量或 Rust 生命周期/字符字面量，返回下一个扫描位置。
fn skip_quoted_or_lifetime(chars: &[char], index: usize) -> Option<usize> {
    let ch = *chars.get(index)?;
    match ch {
        '"' | '`' => {
            let mut cursor = index + 1;
            while cursor < chars.len() {
                if ch == '"' && chars[cursor] == '\\' {
                    cursor += 2;
                    continue;
                }
                if chars[cursor] == ch {
                    return Some(cursor + 1);
                }
                cursor += 1;
            }
            Some(chars.len())
        }
        '\'' => {
            let next = *chars.get(index + 1)?;
            if next.is_alphabetic() || next == '_' {
                let mut cursor = index + 2;
                while cursor < chars.len()
                    && (chars[cursor].is_alphanumeric() || chars[cursor] == '_')
                {
                    cursor += 1;
                }
                if chars.get(cursor) == Some(&'\'') {
                    return Some(cursor + 1);
                }
                return Some(cursor);
            }
            if chars.get(index + 2) == Some(&'\'') {
                return Some(index + 3);
            }
            Some(index + 1)
        }
        _ => None,
    }
}

fn split_top_level_chars(text: &str, separator: char) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    let (mut paren, mut bracket, mut brace, mut angle) = (0i32, 0i32, 0i32, 0i32);
    while index < chars.len() {
        if let Some(next) = skip_quoted_or_lifetime(&chars, index) {
            index = next;
            continue;
        }
        let ch = chars[index];
        if ch == '-' && chars.get(index + 1) == Some(&'>') {
            index += 2;
            continue;
        }
        if ch == '=' && chars.get(index + 1) == Some(&'>') {
            index += 2;
            continue;
        }
        if ch == separator && paren == 0 && bracket == 0 && brace == 0 && angle == 0 {
            parts.push(chars[start..index].iter().collect());
            start = index + 1;
            index += 1;
            continue;
        }
        match ch {
            '(' => paren += 1,
            ')' => paren -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            '{' => brace += 1,
            '}' => brace -= 1,
            '<' => angle += 1,
            '>' if angle > 0 => angle -= 1,
            _ => {}
        }
        index += 1;
    }
    if start <= chars.len() {
        parts.push(chars[start..].iter().collect());
    }
    parts
}

fn top_level_colon(chars: &[char]) -> Option<usize> {
    let mut index = 0usize;
    let (mut paren, mut bracket, mut brace, mut angle) = (0i32, 0i32, 0i32, 0i32);
    while index < chars.len() {
        if let Some(next) = skip_quoted_or_lifetime(chars, index) {
            index = next;
            continue;
        }
        let ch = chars[index];
        if ch == '-' && chars.get(index + 1) == Some(&'>') {
            index += 2;
            continue;
        }
        if ch == '=' && chars.get(index + 1) == Some(&'>') {
            index += 2;
            continue;
        }
        if ch == ':' && paren == 0 && bracket == 0 && brace == 0 && angle == 0 {
            if chars.get(index + 1) == Some(&':') {
                index += 2;
                continue;
            }
            if index > 0 && chars[index - 1] == ':' {
                index += 1;
                continue;
            }
            return Some(index);
        }
        match ch {
            '(' => paren += 1,
            ')' => paren -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            '{' => brace += 1,
            '}' => brace -= 1,
            '<' => angle += 1,
            '>' if angle > 0 => angle -= 1,
            _ => {}
        }
        index += 1;
    }
    None
}

fn top_level_equal(chars: &[char]) -> Option<usize> {
    let mut index = 0usize;
    let (mut paren, mut bracket, mut brace, mut angle) = (0i32, 0i32, 0i32, 0i32);
    while index < chars.len() {
        if let Some(next) = skip_quoted_or_lifetime(chars, index) {
            index = next;
            continue;
        }
        let ch = chars[index];
        if ch == '-' && chars.get(index + 1) == Some(&'>') {
            index += 2;
            continue;
        }
        if ch == '=' && chars.get(index + 1) == Some(&'>') {
            index += 2;
            continue;
        }
        if ch == '=' && paren == 0 && bracket == 0 && brace == 0 && angle == 0 {
            let next = chars.get(index + 1).copied();
            let prev = index
                .checked_sub(1)
                .and_then(|prev| chars.get(prev).copied());
            if !matches!(next, Some('=')) && !matches!(prev, Some('=' | '!' | '<' | '>')) {
                return Some(index);
            }
            index += 1;
            continue;
        }
        match ch {
            '(' => paren += 1,
            ')' => paren -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            '{' => brace += 1,
            '}' => brace -= 1,
            '<' => angle += 1,
            '>' if angle > 0 => angle -= 1,
            _ => {}
        }
        index += 1;
    }
    None
}

fn first_top_level_whitespace(chars: &[char]) -> Option<usize> {
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    for (index, ch) in chars.iter().enumerate() {
        if ch.is_whitespace() && paren == 0 && bracket == 0 && brace == 0 {
            return Some(index);
        }
        match ch {
            '(' => paren += 1,
            ')' => paren -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            '{' => brace += 1,
            '}' => brace -= 1,
            _ => {}
        }
    }
    None
}

fn is_self_pattern(pattern: &str, syntax: SignatureSyntax) -> bool {
    let mut cleaned = pattern.trim().trim_start_matches('@');
    cleaned = cleaned.trim();
    for prefix in ["&mut ", "&", "mut ", "ref ", "final "] {
        if let Some(rest) = cleaned.strip_prefix(prefix) {
            cleaned = rest.trim();
        }
    }
    let cleaned = cleaned.trim_start_matches('&').trim();
    let cleaned = cleaned
        .strip_prefix("mut ")
        .map(str::trim)
        .unwrap_or(cleaned);
    let name = cleaned.trim_end_matches('?').trim();
    match syntax {
        SignatureSyntax::Rust => name == "self",
        SignatureSyntax::Python => matches!(name, "self" | "cls"),
        SignatureSyntax::Js => name == "this",
        _ => false,
    }
}

fn is_self_type_only(chars: &[char]) -> bool {
    let text: String = chars.iter().collect();
    let cleaned = text.trim().trim_start_matches('&').trim();
    let cleaned = cleaned
        .strip_prefix("mut ")
        .map(str::trim)
        .unwrap_or(cleaned);
    matches!(cleaned, "self" | "mut self")
}

fn is_injection_default(expr: &str) -> bool {
    let trimmed = expr.trim();
    ["Depends(", "Security(", "Inject(", "Provide("]
        .iter()
        .any(|name| trimmed.contains(name))
}

fn go_param_type(chars: &[char]) -> Option<String> {
    let trimmed = chars.iter().collect::<String>().trim().to_string();
    if trimmed.is_empty() {
        return None;
    }
    let trimmed_chars: Vec<char> = trimmed.chars().collect();
    if let Some(space) = first_top_level_whitespace(&trimmed_chars) {
        let rest: String = trimmed_chars[space..].iter().collect();
        let rest = rest.trim();
        if rest.is_empty() {
            return None;
        }
        return Some(rest.to_string());
    }
    if trimmed
        .chars()
        .next()
        .is_some_and(|ch| ch.is_uppercase() || matches!(ch, '*' | '[' | '.'))
    {
        Some(trimmed)
    } else {
        None
    }
}

fn strip_java_annotations_and_modifiers(chars: &[char]) -> Vec<char> {
    let mut index = skip_ws(chars, 0);
    loop {
        if chars.get(index) == Some(&'@') {
            index = skip_ws(chars, skip_annotation(chars, index));
            continue;
        }
        let end = skip_identifier(chars, index);
        if end > index {
            let word: String = chars[index..end].iter().collect();
            if matches!(
                word.as_str(),
                "public"
                    | "protected"
                    | "private"
                    | "static"
                    | "final"
                    | "abstract"
                    | "synchronized"
                    | "native"
                    | "default"
                    | "strictfp"
                    | "transient"
                    | "volatile"
            ) {
                index = skip_ws(chars, end);
                continue;
            }
        }
        break;
    }
    chars[index..].to_vec()
}

fn java_top_level_type_before_name(chars: &[char]) -> Option<String> {
    let cleaned = strip_java_annotations_and_modifiers(chars);
    let mut split = None;
    let (mut paren, mut bracket, mut angle) = (0i32, 0i32, 0i32);
    for (index, ch) in cleaned.iter().enumerate() {
        if ch.is_whitespace() && paren == 0 && bracket == 0 && angle == 0 {
            split = Some(index);
        }
        match ch {
            '(' => paren += 1,
            ')' => paren -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            '<' => angle += 1,
            '>' if angle > 0 => angle -= 1,
            _ => {}
        }
    }
    let split = split?;
    let type_part: String = cleaned[..split].iter().collect();
    let type_part = type_part.trim();
    if type_part.is_empty() {
        None
    } else {
        Some(type_part.to_string())
    }
}

fn classify_param(raw: &str, syntax: SignatureSyntax, facts: &mut SignatureFacts) {
    let param = raw.trim();
    if param.is_empty() {
        return;
    }
    let chars: Vec<char> = param.chars().collect();
    if syntax == SignatureSyntax::Java {
        let stripped = strip_java_annotations_and_modifiers(&chars);
        if let Some(colon) = top_level_colon(&stripped) {
            // Java 参数本身没有顶层冒号；保留统一分支以防注解/特殊语法误伤。
            let pattern: String = stripped[..colon].iter().collect();
            if is_self_pattern(&pattern, syntax) {
                return;
            }
            let type_text: String = stripped[colon + 1..].iter().collect();
            parse_type_string(&type_text, TypeMode::Request, facts);
            return;
        }
        if let Some(type_text) = java_top_level_type_before_name(&chars) {
            parse_type_string(&type_text, TypeMode::Request, facts);
        }
        return;
    }
    if let Some(colon) = top_level_colon(&chars) {
        let pattern: String = chars[..colon].iter().collect();
        if is_self_pattern(&pattern, syntax) {
            return;
        }
        let type_full: Vec<char> = chars[colon + 1..].to_vec();
        let (type_chars, default_expr) = match top_level_equal(&type_full) {
            Some(equal) => (
                &type_full[..equal],
                Some(type_full[equal + 1..].iter().collect::<String>()),
            ),
            None => (&type_full[..], None),
        };
        let type_text: String = type_chars.iter().collect();
        if type_text.trim().is_empty() {
            return;
        }
        let mode = if default_expr.as_deref().is_some_and(is_injection_default) {
            TypeMode::Injection
        } else {
            TypeMode::Request
        };
        parse_type_string(&type_text, mode, facts);
        return;
    }
    match syntax {
        SignatureSyntax::Rust => {
            if is_self_type_only(&chars) {
                return;
            }
            let text: String = chars.iter().collect();
            parse_type_string(&text, TypeMode::Request, facts);
        }
        SignatureSyntax::Go => {
            if let Some(type_text) = go_param_type(&chars) {
                parse_type_string(&type_text, TypeMode::Request, facts);
            }
        }
        SignatureSyntax::Java => {}
        SignatureSyntax::Python | SignatureSyntax::Js | SignatureSyntax::Unknown => {}
    }
}

fn cut_return_tail(rest: &str, syntax: SignatureSyntax) -> String {
    let chars: Vec<char> = rest.chars().collect();
    let mut index = 0usize;
    let (mut paren, mut bracket, mut brace, mut angle) = (0i32, 0i32, 0i32, 0i32);
    while index < chars.len() {
        if let Some(next) = skip_quoted_or_lifetime(&chars, index) {
            index = next;
            continue;
        }
        let ch = chars[index];
        if ch == '-' && chars.get(index + 1) == Some(&'>') {
            index += 2;
            continue;
        }
        if ch == '=' && chars.get(index + 1) == Some(&'>') {
            if paren == 0 && bracket == 0 && brace == 0 && angle == 0 {
                return chars[..index].iter().collect();
            }
            index += 2;
            continue;
        }
        if paren == 0
            && bracket == 0
            && brace == 0
            && angle == 0
            && ch.is_alphabetic()
            && (index == 0 || !is_ident_char(chars[index - 1]))
        {
            let end = skip_identifier(&chars, index);
            let word: String = chars[index..end].iter().collect();
            if word == "where" {
                return chars[..index].iter().collect();
            }
            index = end;
            continue;
        }
        match ch {
            '(' => paren += 1,
            ')' => paren -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            '{' => {
                if paren == 0 && bracket == 0 && angle == 0 {
                    return chars[..index].iter().collect();
                }
                brace += 1;
            }
            '}' => brace -= 1,
            '<' => angle += 1,
            '>' => {
                if angle > 0 {
                    angle -= 1;
                }
            }
            ':' if syntax == SignatureSyntax::Python
                && paren == 0
                && bracket == 0
                && brace == 0
                && angle == 0 =>
            {
                return chars[..index].iter().collect();
            }
            ';' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                return chars[..index].iter().collect();
            }
            _ => {}
        }
        index += 1;
    }
    chars.iter().collect()
}

fn go_return_part_type(part: &str) -> Option<String> {
    let trimmed = part.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if let Some(space) = first_top_level_whitespace(&chars) {
        let rest: String = chars[space..].iter().collect();
        let rest = rest.trim();
        if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        }
    } else {
        Some(trimmed.to_string())
    }
}

fn classify_go_return(remainder: &str, facts: &mut SignatureFacts) {
    let trimmed = remainder.trim().trim_end_matches('{').trim();
    if trimmed.is_empty() {
        return;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.first() == Some(&'(') {
        let Some(close) = matching_delim(&chars, 0) else {
            return;
        };
        let inner: String = chars[1..close].iter().collect();
        for part in split_top_level_chars(&inner, ',') {
            if let Some(type_text) = go_return_part_type(&part)
                && type_text != "error"
            {
                parse_type_string(&type_text, TypeMode::Return, facts);
            }
        }
    } else if let Some(type_text) = go_return_part_type(trimmed)
        && type_text != "error"
    {
        parse_type_string(&type_text, TypeMode::Return, facts);
    }
}

fn append_return_facts(
    remainder: &str,
    prefix: &str,
    syntax: SignatureSyntax,
    facts: &mut SignatureFacts,
) {
    let trimmed = remainder.trim().trim_end_matches('{').trim();
    match syntax {
        SignatureSyntax::Go => classify_go_return(trimmed, facts),
        SignatureSyntax::Java => {
            if let Some(type_text) =
                java_top_level_type_before_name(&prefix.chars().collect::<Vec<_>>())
            {
                parse_type_string(&type_text, TypeMode::Return, facts);
            }
        }
        _ => {
            if let Some(rest) = trimmed.strip_prefix("->") {
                let return_part = cut_return_tail(rest, syntax);
                parse_type_string(return_part.trim(), TypeMode::Return, facts);
            } else if let Some(rest) = trimmed.strip_prefix(':')
                && !rest.starts_with(':')
            {
                let return_part = cut_return_tail(rest, syntax);
                parse_type_string(return_part.trim(), TypeMode::Return, facts);
            }
        }
    }
}

// ---- 类型表达式解析 ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum TypeToken {
    Ident(String),
    PathSep,
    Arrow,
    FatArrow,
    Punct(char),
}

fn tokenize_type(text: &str) -> Vec<TypeToken> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let start = index;
            index += 1;
            while index < chars.len() && is_ident_char(chars[index]) {
                index += 1;
            }
            tokens.push(TypeToken::Ident(chars[start..index].iter().collect()));
            continue;
        }
        if ch.is_ascii_digit() {
            let start = index;
            index += 1;
            while index < chars.len()
                && (chars[index].is_alphanumeric() || chars[index] == '_' || chars[index] == '.')
            {
                index += 1;
            }
            tokens.push(TypeToken::Ident(chars[start..index].iter().collect()));
            continue;
        }
        if ch == ':' && chars.get(index + 1) == Some(&':') {
            tokens.push(TypeToken::PathSep);
            index += 2;
            continue;
        }
        if ch == '-' && chars.get(index + 1) == Some(&'>') {
            tokens.push(TypeToken::Arrow);
            index += 2;
            continue;
        }
        if ch == '=' && chars.get(index + 1) == Some(&'>') {
            tokens.push(TypeToken::FatArrow);
            index += 2;
            continue;
        }
        if matches!(ch, '\'' | '"' | '`')
            && let Some((ident, next)) = read_quoted_or_lifetime(&chars, index)
        {
            if let Some(ident) = ident {
                tokens.push(TypeToken::Ident(ident));
            }
            index = next;
            continue;
        }
        tokens.push(TypeToken::Punct(ch));
        index += 1;
    }
    tokens
}

fn read_quoted_or_lifetime(chars: &[char], index: usize) -> Option<(Option<String>, usize)> {
    let ch = *chars.get(index)?;
    match ch {
        '"' | '`' => {
            let mut cursor = index + 1;
            let mut inner = String::new();
            while cursor < chars.len() {
                if ch == '"' && chars[cursor] == '\\' {
                    cursor += 2;
                    continue;
                }
                if chars[cursor] == ch {
                    let trimmed = inner.trim();
                    return Some((
                        (!trimmed.is_empty()).then(|| trimmed.to_string()),
                        cursor + 1,
                    ));
                }
                inner.push(chars[cursor]);
                cursor += 1;
            }
            Some((None, chars.len()))
        }
        '\'' => {
            let next = *chars.get(index + 1)?;
            if next.is_alphabetic() || next == '_' {
                let mut cursor = index + 2;
                while cursor < chars.len()
                    && (chars[cursor].is_alphanumeric() || chars[cursor] == '_')
                {
                    cursor += 1;
                }
                if chars.get(cursor) == Some(&'\'') {
                    let inner: String = chars[index + 1..cursor].iter().collect();
                    return Some((Some(inner), cursor + 1));
                }
                return Some((None, cursor));
            }
            if chars.get(index + 2) == Some(&'\'') {
                return Some((None, index + 3));
            }
            Some((None, index + 1))
        }
        _ => None,
    }
}

fn matching_token_delim(tokens: &[TypeToken], open: usize) -> Option<usize> {
    let (open_ch, close_ch) = match tokens.get(open)? {
        TypeToken::Punct('(') => ('(', ')'),
        TypeToken::Punct('[') => ('[', ']'),
        TypeToken::Punct('{') => ('{', '}'),
        TypeToken::Punct('<') => ('<', '>'),
        _ => return None,
    };
    let mut depth = 0i32;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if let TypeToken::Punct(ch) = token {
            if *ch == open_ch {
                depth += 1;
            } else if *ch == close_ch {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
        }
    }
    None
}

fn split_type_args(tokens: &[TypeToken]) -> Vec<&[TypeToken]> {
    if tokens.is_empty() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut start = 0usize;
    let (mut paren, mut bracket, mut brace, mut angle) = (0i32, 0i32, 0i32, 0i32);
    for (index, token) in tokens.iter().enumerate() {
        if let TypeToken::Punct(ch) = token {
            match ch {
                '(' => paren += 1,
                ')' => paren -= 1,
                '[' => bracket += 1,
                ']' => bracket -= 1,
                '{' => brace += 1,
                '}' => brace -= 1,
                '<' => angle += 1,
                '>' => {
                    if angle > 0 {
                        angle -= 1;
                    }
                }
                ',' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                    parts.push(&tokens[start..index]);
                    start = index + 1;
                }
                _ => {}
            }
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

fn top_level_token_char(tokens: &[TypeToken], target: char) -> Option<usize> {
    let (mut paren, mut bracket, mut brace, mut angle) = (0i32, 0i32, 0i32, 0i32);
    for (index, token) in tokens.iter().enumerate() {
        if let TypeToken::Punct(ch) = token {
            if *ch == target && paren == 0 && bracket == 0 && brace == 0 && angle == 0 {
                return Some(index);
            }
            match ch {
                '(' => paren += 1,
                ')' => paren -= 1,
                '[' => bracket += 1,
                ']' => bracket -= 1,
                '{' => brace += 1,
                '}' => brace -= 1,
                '<' => angle += 1,
                '>' if angle > 0 => angle -= 1,
                _ => {}
            }
        }
    }
    None
}

fn parse_type_string(text: &str, mode: TypeMode, facts: &mut SignatureFacts) {
    let tokens = tokenize_type(text);
    if tokens.is_empty() {
        return;
    }
    parse_type_tokens(&tokens, mode, facts);
}

fn parse_type_tokens(tokens: &[TypeToken], mode: TypeMode, facts: &mut SignatureFacts) {
    let mut parser = TypeExpressionParser { tokens, facts };
    let mut index = 0usize;
    while index < tokens.len() {
        let next = parser.parse_type(index, mode);
        if next > index {
            index = next;
        } else {
            index += 1;
        }
    }
}

struct TypeExpressionParser<'a> {
    tokens: &'a [TypeToken],
    facts: &'a mut SignatureFacts,
}

impl TypeExpressionParser<'_> {
    fn emit_path(&mut self, path: &[String], mode: TypeMode) {
        let Some(last) = path.last() else {
            return;
        };
        if last.is_empty() || is_primitive_or_keyword(last) {
            return;
        }
        match mode {
            TypeMode::Injection => {
                self.facts.injected.insert(last.clone());
            }
            _ => self.facts.assignments.push(SignatureAssignment {
                mention: path.to_vec(),
                role: mode.role(),
            }),
        }
    }

    fn parse_type(&mut self, mut index: usize, mode: TypeMode) -> usize {
        let tokens = self.tokens;
        let len = tokens.len();
        while index < len {
            match &tokens[index] {
                TypeToken::Punct('&' | '*' | '?' | '!') => {
                    index += 1;
                }
                TypeToken::Ident(word)
                    if matches!(
                        word.as_str(),
                        "mut"
                            | "const"
                            | "ref"
                            | "static"
                            | "in"
                            | "out"
                            | "volatile"
                            | "restrict"
                            | "readonly"
                            | "keyof"
                            | "typeof"
                    ) =>
                {
                    index += 1;
                }
                TypeToken::Ident(word) if word == "dyn" || word == "impl" => {
                    index += 1;
                    let mut cursor = index;
                    while cursor < len {
                        let next = self.parse_type(cursor, TypeMode::Reference);
                        if next <= cursor {
                            return cursor;
                        }
                        cursor = next;
                        if matches!(tokens.get(cursor), Some(TypeToken::Punct('+'))) {
                            cursor += 1;
                            continue;
                        }
                        return cursor;
                    }
                    return cursor;
                }
                _ => break,
            }
        }
        if index >= len {
            return len;
        }
        match &tokens[index] {
            TypeToken::Punct('(') => {
                if let Some(close) = matching_token_delim(tokens, index) {
                    parse_type_tokens(&tokens[index + 1..close], mode, self.facts);
                    return close + 1;
                }
                return len;
            }
            TypeToken::Punct('[') => {
                if let Some(close) = matching_token_delim(tokens, index) {
                    let inner = &tokens[index + 1..close];
                    if let Some(semicolon) = top_level_token_char(inner, ';') {
                        parse_type_tokens(&inner[..semicolon], mode, self.facts);
                    } else if !inner.is_empty() {
                        parse_type_tokens(inner, mode, self.facts);
                    }
                    return close + 1;
                }
                return len;
            }
            TypeToken::Punct('{') => {
                if let Some(close) = matching_token_delim(tokens, index) {
                    return close + 1;
                }
                return len;
            }
            TypeToken::Ident(_) => {}
            _ => return index + 1,
        }
        let TypeToken::Ident(first) = &tokens[index] else {
            return index + 1;
        };
        let mut path = vec![first.clone()];
        index += 1;
        while index < len {
            let separator = matches!(
                tokens.get(index),
                Some(TypeToken::PathSep)
                    | Some(TypeToken::Punct('.'))
                    | Some(TypeToken::Punct('\\'))
            );
            if !separator {
                break;
            }
            let Some(TypeToken::Ident(next)) = tokens.get(index + 1) else {
                break;
            };
            path.push(next.clone());
            index += 2;
        }
        let mut args: Option<(usize, usize)> = None;
        if matches!(tokens.get(index), Some(TypeToken::Punct('<')))
            || matches!(tokens.get(index), Some(TypeToken::Punct('[')))
        {
            if let Some(close) = matching_token_delim(tokens, index) {
                args = Some((index + 1, close));
                index = close + 1;
            } else {
                // 签名被截断/括号不平衡：不猜测角色，仅保留 reference 提及。
                let last = path.last().map(String::as_str).unwrap_or("");
                if mode != TypeMode::Injection
                    && !is_primitive_or_keyword(last)
                    && let Some(last_name) = path.last()
                {
                    self.facts.assignments.push(SignatureAssignment {
                        mention: vec![last_name.clone()],
                        role: ContractTypeRole::Reference,
                    });
                }
                return len;
            }
        }
        if matches!(tokens.get(index), Some(TypeToken::Punct('='))) {
            index += 1;
            return if index < len {
                self.parse_type(index, mode)
            } else {
                len
            };
        }
        if matches!(tokens.get(index), Some(TypeToken::Punct(':'))) {
            index += 1;
            return if index < len {
                self.parse_type(index, TypeMode::Reference)
            } else {
                len
            };
        }
        let last = path.last().cloned().unwrap_or_default();
        let args_slice = args.map(|(start, end)| &tokens[start..end]);
        match wrapper_kind(&last) {
            WrapperKind::Result => {
                self.facts.wrappers.insert(last);
                if let Some(args_tokens) = args_slice {
                    let parts = split_type_args(args_tokens);
                    match mode {
                        TypeMode::Return => {
                            if let Some(success) = parts.first() {
                                parse_type_tokens(success, TypeMode::Return, self.facts);
                            }
                            for error in parts.iter().skip(1) {
                                parse_type_tokens(error, TypeMode::Error, self.facts);
                            }
                        }
                        TypeMode::Request => {
                            for part in &parts {
                                parse_type_tokens(part, TypeMode::Reference, self.facts);
                            }
                        }
                        other => {
                            for part in &parts {
                                parse_type_tokens(part, other, self.facts);
                            }
                        }
                    }
                }
                return index;
            }
            WrapperKind::RequestExtractor => {
                self.facts.wrappers.insert(last);
                if let Some(args_tokens) = args_slice {
                    parse_type_tokens(args_tokens, mode, self.facts);
                }
                return index;
            }
            WrapperKind::Injection => {
                self.facts.wrappers.insert(last);
                if let Some(args_tokens) = args_slice {
                    parse_type_tokens(args_tokens, TypeMode::Injection, self.facts);
                }
                return index;
            }
            WrapperKind::Transparent => {
                self.facts.wrappers.insert(last);
                if let Some(args_tokens) = args_slice {
                    parse_type_tokens(args_tokens, mode, self.facts);
                }
                return index;
            }
            WrapperKind::Annotated => {
                self.facts.wrappers.insert(last);
                if let Some(args_tokens) = args_slice {
                    let parts = split_type_args(args_tokens);
                    if let Some(first) = parts.first() {
                        parse_type_tokens(first, mode, self.facts);
                    }
                }
                return index;
            }
            WrapperKind::Literal => {
                self.facts.wrappers.insert(last);
                return index;
            }
            WrapperKind::ResponseObject => {
                self.facts.wrappers.insert(last);
                if let Some(args_tokens) = args_slice {
                    let arg_mode = match mode {
                        TypeMode::Request => TypeMode::Reference,
                        other => other,
                    };
                    parse_type_tokens(args_tokens, arg_mode, self.facts);
                }
                return index;
            }
            WrapperKind::ResponseAssembly => {
                self.facts.wrappers.insert(last);
                if let Some(args_tokens) = args_slice {
                    // Router<T> 的泛型是路由共享状态/注入装配（如 AppState），不是返回 DTO：
                    // 内部类型按注入处理，不标 Response，也不进入 flow DTO / HasField 展开根。
                    parse_type_tokens(args_tokens, TypeMode::Injection, self.facts);
                }
                return index;
            }
            WrapperKind::FrameworkRequest => {
                self.facts.wrappers.insert(last);
                if let Some(args_tokens) = args_slice {
                    parse_type_tokens(args_tokens, TypeMode::Reference, self.facts);
                }
                return index;
            }
            WrapperKind::None => {}
        }
        if matches!(tokens.get(index), Some(TypeToken::Punct('(')))
            && let Some(close) = matching_token_delim(tokens, index)
        {
            if mode != TypeMode::Injection && !is_primitive_or_keyword(&last) {
                self.emit_path(&path, TypeMode::Reference);
            }
            parse_type_tokens(&tokens[index + 1..close], TypeMode::Reference, self.facts);
            index = close + 1;
            if matches!(tokens.get(index), Some(TypeToken::Arrow)) {
                index += 1;
                if index < len {
                    return self.parse_type(index, TypeMode::Reference);
                }
            }
            return index;
        }
        if mode == TypeMode::Injection {
            self.emit_path(&path, TypeMode::Injection);
            if let Some(args_tokens) = args_slice {
                parse_type_tokens(args_tokens, TypeMode::Injection, self.facts);
            }
            return index;
        }
        if is_primitive_or_keyword(&last) {
            if let Some(args_tokens) = args_slice {
                parse_type_tokens(args_tokens, mode, self.facts);
            }
            return index;
        }
        self.facts.assignments.push(SignatureAssignment {
            mention: path,
            role: mode.role(),
        });
        if let Some(args_tokens) = args_slice {
            parse_type_tokens(args_tokens, mode, self.facts);
        }
        index
    }
}

fn matching_resources<'a>(graph: &'a Graph, kind: NodeKind, resource: &str) -> Vec<&'a Node> {
    let normalized = resource
        .trim()
        .trim_start_matches(match kind {
            NodeKind::DbTable => "table:",
            NodeKind::EventChannel => "event:",
            _ => "",
        })
        .to_ascii_lowercase();
    let mut nodes: Vec<_> = graph
        .nodes()
        .filter(|node| {
            if node.kind != kind {
                return false;
            }
            let id = node.id.to_ascii_lowercase();
            let label = node.label.to_ascii_lowercase();
            label == normalized
                || id == normalized
                || id.strip_prefix(match kind {
                    NodeKind::DbTable => "table:",
                    NodeKind::EventChannel => "event:",
                    _ => "",
                }) == Some(normalized.as_str())
                || (kind == NodeKind::EventChannel && id.ends_with(&format!(":{normalized}")))
        })
        .collect();
    nodes.sort_by(|left, right| left.id.cmp(&right.id));
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles_of(facts: &SignatureFacts, name: &str) -> Vec<ContractTypeRole> {
        facts
            .assignments
            .iter()
            .filter(|assignment| assignment.mention.last().map(String::as_str) == Some(name))
            .map(|assignment| assignment.role)
            .collect()
    }

    fn type_ref_stub(id: &str, label: &str, summary: Option<&str>) -> ContractTypeRef {
        ContractTypeRef {
            id: id.to_string(),
            label: label.to_string(),
            kind: NodeKind::Struct,
            file: "src/dto.rs".to_string(),
            line: 1,
            role: ContractTypeRole::Reference,
            summary: summary.map(str::to_string),
        }
    }

    #[test]
    fn axum_signature_classifies_request_response_error_and_strips_injection() {
        let facts = signature_facts(
            "pub async fn create_order(State(state): State<AppState>, Json(req): Json<CreateOrderReq>) -> Result<Json<OrderResp>, AppError>",
            Some("rust"),
        );
        assert_eq!(
            roles_of(&facts, "CreateOrderReq"),
            vec![ContractTypeRole::Request]
        );
        assert_eq!(
            roles_of(&facts, "OrderResp"),
            vec![ContractTypeRole::Response]
        );
        assert_eq!(roles_of(&facts, "AppError"), vec![ContractTypeRole::Error]);
        for skipped in [
            "AppState",
            "State",
            "Json",
            "Result",
            "CreateOrderReq",
            "OrderResp",
            "AppError",
        ] {
            if matches!(skipped, "CreateOrderReq" | "OrderResp" | "AppError") {
                continue;
            }
            assert!(
                roles_of(&facts, skipped).is_empty(),
                "{skipped} 不应被当作真实 DTO 角色"
            );
        }
        assert!(facts.injected.contains("AppState"));
        assert!(facts.wrappers.contains("State"));
        assert!(facts.wrappers.contains("Json"));
        assert!(facts.wrappers.contains("Result"));
        assert!(!facts.wrappers.contains("AppState"));
    }

    #[test]
    fn signature_roles_follow_position_and_generic_container_syntax() {
        // 名字以 Error 结尾不猜 error：参数位 → request，返回位非 Result → response。
        let param = signature_facts("fn handle(err: AppError)", Some("rust"));
        assert_eq!(
            roles_of(&param, "AppError"),
            vec![ContractTypeRole::Request]
        );
        let returned = signature_facts("fn handle() -> AppError", Some("rust"));
        assert_eq!(
            roles_of(&returned, "AppError"),
            vec![ContractTypeRole::Response]
        );

        // 参数请求包装 + 嵌套泛型；返回非 Result 包装 + 嵌套泛型。
        let nested = signature_facts(
            "fn list(Query(filters): Query<Option<FilterPage>>, Path(id): Path<u64>) -> Json<Vec<Item>>",
            Some("rust"),
        );
        assert_eq!(
            roles_of(&nested, "FilterPage"),
            vec![ContractTypeRole::Request]
        );
        assert_eq!(roles_of(&nested, "Item"), vec![ContractTypeRole::Response]);
        for wrapper in ["Query", "Option", "Path", "Json", "Vec"] {
            assert!(roles_of(&nested, wrapper).is_empty(), "{wrapper} 是包装名");
            assert!(nested.wrappers.contains(wrapper));
        }

        // Result 成功/错误泛型内真实 DTO 可见；Option/Vec 透传角色。
        let nested_result = signature_facts(
            "fn fetch() -> Result<Option<Json<Vec<Item>>>, Box<AppError>>",
            Some("rust"),
        );
        assert_eq!(
            roles_of(&nested_result, "Item"),
            vec![ContractTypeRole::Response]
        );
        assert_eq!(
            roles_of(&nested_result, "AppError"),
            vec![ContractTypeRole::Error]
        );
        for wrapper in ["Result", "Option", "Json", "Vec", "Box"] {
            assert!(roles_of(&nested_result, wrapper).is_empty());
        }

        // impl/dyn trait 返回不是 DTO，保持 reference；无 type 引用为空。
        let opaque = signature_facts("fn stream() -> impl Iterator<Item = Resp>", Some("rust"));
        assert_eq!(roles_of(&opaque, "Resp"), vec![ContractTypeRole::Reference]);
        let empty = signature_facts("fn plain()", Some("rust"));
        assert!(empty.assignments.is_empty());

        // 注入容器不产生 request；Extension/ConnectInfo 内部类型同样被识别为注入。
        let injected = signature_facts(
            "fn state_only(State(state): State<AppState>, Extension(ext): Extension<AuthCtx>, ConnectInfo(peer): ConnectInfo<PeerInfo>)",
            Some("rust"),
        );
        assert!(injected.assignments.is_empty());
        for name in ["AppState", "AuthCtx", "PeerInfo"] {
            assert!(injected.injected.contains(name), "{name} 应被标为注入类型");
        }
        for wrapper in ["State", "Extension", "ConnectInfo"] {
            assert!(injected.wrappers.contains(wrapper));
        }

        // 框架请求/响应对象不能成为 DTO。
        let framework = signature_facts(
            "fn raw(req: HttpRequest, resp: HttpResponse, headers: HeaderMap)",
            Some("rust"),
        );
        assert!(framework.assignments.is_empty());
        for name in ["HttpRequest", "HttpResponse", "HeaderMap"] {
            assert!(framework.wrappers.contains(name));
        }
    }

    #[test]
    fn router_return_is_framework_assembly_not_a_response_dto() {
        for signature in [
            "pub fn router() -> Router<AppState>",
            "pub fn router() -> axum::Router<AppState>",
            "pub fn router() -> utoipa_router::Router<AppState>",
            "pub fn router() -> UtoipaRouter<AppState>",
        ] {
            let facts = signature_facts(signature, Some("rust"));
            assert!(
                facts.assignments.is_empty(),
                "{signature} 不应产出任何 DTO 角色: {:?}",
                facts.assignments
            );
            assert!(facts.injected.contains("AppState"), "{signature}");
            assert!(
                facts
                    .wrappers
                    .iter()
                    .any(|name| is_response_assembly_wrapper(name))
            );
            for name in ["Router", "UtoipaRouter", "AppState"] {
                assert!(roles_of(&facts, name).is_empty(), "{signature}: {name}");
            }
        }

        // Router 不在返回位置时也不能把共享状态/注入类型当成业务入参 DTO。
        let mounted = signature_facts("pub fn mount(router: Router<AppState>)", Some("rust"));
        assert!(mounted.assignments.is_empty());
        assert!(mounted.injected.contains("AppState"));
        assert!(mounted.wrappers.contains("Router"));

        // 真实业务返回不被误伤。
        let result = signature_facts(
            "pub async fn create() -> Result<Json<Post>, AppError>",
            Some("rust"),
        );
        assert_eq!(roles_of(&result, "Post"), vec![ContractTypeRole::Response]);
        assert_eq!(roles_of(&result, "AppError"), vec![ContractTypeRole::Error]);
        let list = signature_facts("pub fn list() -> Json<Vec<Post>>", Some("rust"));
        assert_eq!(roles_of(&list, "Post"), vec![ContractTypeRole::Response]);
        for wrapper in ["Json", "Vec"] {
            assert!(roles_of(&list, wrapper).is_empty());
            assert!(list.wrappers.contains(wrapper));
        }
        let html = signature_facts("pub fn page() -> Html<String>", Some("rust"));
        assert!(html.assignments.is_empty());
        assert!(html.wrappers.contains("Html"));
        assert!(
            !html.injected.contains("String"),
            "String 是内建类型，不是注入类型"
        );

        // Router 与真实业务返回出现在同一返回类型时，只抑制 Router 内部。
        let mixed = signature_facts(
            "pub fn mixed() -> (Router<AppState>, Json<Post>)",
            Some("rust"),
        );
        assert_eq!(roles_of(&mixed, "Post"), vec![ContractTypeRole::Response]);
        assert!(roles_of(&mixed, "AppState").is_empty());
        assert!(mixed.injected.contains("AppState"));
    }

    #[test]
    fn simple_other_language_signatures_are_handled_conservatively() {
        let ts = signature_facts(
            "@Post() async create(@Body() dto: CreateReq): Promise<Resp>",
            Some("typescript"),
        );
        assert_eq!(roles_of(&ts, "CreateReq"), vec![ContractTypeRole::Request]);
        assert_eq!(roles_of(&ts, "Resp"), vec![ContractTypeRole::Response]);
        assert!(roles_of(&ts, "Promise").is_empty());
        assert!(ts.wrappers.contains("Promise"));

        let py = signature_facts(
            "def create(req: CreateReq, user: User = Depends(get_user)) -> Resp:",
            Some("python"),
        );
        assert_eq!(roles_of(&py, "CreateReq"), vec![ContractTypeRole::Request]);
        assert_eq!(roles_of(&py, "Resp"), vec![ContractTypeRole::Response]);
        assert!(roles_of(&py, "User").is_empty());
        assert!(py.injected.contains("User"));

        let go = signature_facts(
            "func (h *Handler) Create(c *gin.Context, req *CreateReq) (*Resp, error)",
            Some("go"),
        );
        assert_eq!(roles_of(&go, "CreateReq"), vec![ContractTypeRole::Request]);
        assert_eq!(roles_of(&go, "Resp"), vec![ContractTypeRole::Response]);
        assert!(roles_of(&go, "Context").is_empty());
        assert!(go.wrappers.contains("Context"));

        let java = signature_facts(
            "public ResponseEntity<Resp> create(@RequestBody CreateReq req) throws IOException",
            Some("java"),
        );
        assert_eq!(
            roles_of(&java, "CreateReq"),
            vec![ContractTypeRole::Request]
        );
        assert_eq!(roles_of(&java, "Resp"), vec![ContractTypeRole::Response]);
        assert!(roles_of(&java, "ResponseEntity").is_empty());
        assert!(java.wrappers.contains("ResponseEntity"));
    }

    #[test]
    fn multi_handler_role_merge_is_deterministic_and_unmatched_stays_reference() {
        let mut referenced_types: OrderedMap<NodeId, ContractTypeRef> = OrderedMap::new();
        referenced_types.insert(
            "src/dto.rs::Shared".into(),
            type_ref_stub("src/dto.rs::Shared", "Shared", Some("value: String")),
        );
        referenced_types.insert(
            "src/err.rs::AppError".into(),
            type_ref_stub("src/err.rs::AppError", "AppError", Some("Internal")),
        );
        let request_handler = HandlerSignatureFact {
            signature: "fn a(Json(req): Json<Shared>)".into(),
            language: Some("rust".into()),
        };
        let response_handler = HandlerSignatureFact {
            signature: "fn b() -> Result<Json<Shared>, AppError>".into(),
            language: Some("rust".into()),
        };
        for handlers in [
            vec![request_handler.clone(), response_handler.clone()],
            vec![response_handler.clone(), request_handler.clone()],
        ] {
            let mut types = referenced_types.clone();
            let classification = apply_signature_roles(&handlers, &mut types);
            assert!(classification.excluded_ids.is_empty());
            // Error > Response > Request > Reference：Response 稳定压过 Request。
            assert_eq!(
                types.get("src/dto.rs::Shared").map(|item| item.role),
                Some(ContractTypeRole::Response)
            );
            assert_eq!(
                types.get("src/err.rs::AppError").map(|item| item.role),
                Some(ContractTypeRole::Error)
            );
        }

        // 无签名上下文：不猜角色、不改写摘要。
        let mut types = referenced_types.clone();
        let classification = apply_signature_roles(
            &[HandlerSignatureFact {
                signature: "fn plain()".into(),
                language: Some("rust".into()),
            }],
            &mut types,
        );
        assert!(classification.excluded_ids.is_empty());
        for ty in types.values() {
            assert_eq!(ty.role, ContractTypeRole::Reference);
        }
        assert_eq!(
            types
                .get("src/dto.rs::Shared")
                .and_then(|item| item.summary.as_deref()),
            Some("value: String")
        );
        // 签名提到但 referenced_types 不存在的类型绝不生成图外节点。
        assert!(!types.contains_key("Json"));
    }

    #[test]
    fn injected_and_wrapper_types_are_excluded_unless_real_semantic_role_exists() {
        let mut referenced_types: OrderedMap<NodeId, ContractTypeRef> = OrderedMap::new();
        for (id, label) in [
            ("src/state.rs::AppState", "AppState"),
            ("src/dto.rs::CreateReq", "CreateReq"),
            ("src/framework.rs::Json", "Json"),
        ] {
            referenced_types.insert(id.into(), type_ref_stub(id, label, Some("field: u64")));
        }
        let handlers = [HandlerSignatureFact {
            signature: "fn create(State(state): State<AppState>, Json(req): Json<CreateReq>)"
                .into(),
            language: Some("rust".into()),
        }];
        let classification = apply_signature_roles(&handlers, &mut referenced_types);
        assert!(
            classification
                .excluded_ids
                .contains("src/state.rs::AppState")
        );
        assert!(
            classification
                .excluded_ids
                .contains("src/framework.rs::Json")
        );
        assert!(
            !classification
                .excluded_ids
                .contains("src/dto.rs::CreateReq")
        );
        assert_eq!(
            referenced_types
                .get("src/dto.rs::CreateReq")
                .map(|item| item.role),
            Some(ContractTypeRole::Request)
        );
        assert!(classification.non_dto_names.contains("Json"));
        assert!(classification.non_dto_names.contains("State"));
    }

    #[test]
    fn contract_evidence_new_fields_have_stable_serde_names_and_legacy_defaults() {
        for (role, token) in [
            (ContractTypeRole::Request, "request"),
            (ContractTypeRole::Response, "response"),
            (ContractTypeRole::Error, "error"),
            (ContractTypeRole::Reference, "reference"),
        ] {
            assert_eq!(serde_json::to_value(role).expect("role 可序列化"), token);
        }
        assert_eq!(
            serde_json::to_value(ContractFlowRole::Dto).expect("flow role 可序列化"),
            "dto"
        );
        assert_eq!(ContractTypeRole::default(), ContractTypeRole::Reference);

        let type_ref = ContractTypeRef {
            id: "src/dto.rs::Req".into(),
            label: "Req".into(),
            kind: NodeKind::Struct,
            file: "src/dto.rs".into(),
            line: 4,
            role: ContractTypeRole::Request,
            summary: Some("id: u64".into()),
        };
        let value = serde_json::to_value(&type_ref).expect("type ref 可序列化");
        assert_eq!(value["role"], "request");
        assert_eq!(value["summary"], "id: u64");
        let legacy_type: ContractTypeRef = serde_json::from_value(serde_json::json!({
            "id": "src/dto.rs::Req",
            "label": "Req",
            "kind": "struct",
            "file": "src/dto.rs",
            "line": 4
        }))
        .expect("旧 JSON 缺省 role/summary 仍可反序列化");
        assert_eq!(legacy_type.role, ContractTypeRole::Reference);
        assert_eq!(legacy_type.summary, None);

        let edge = ContractFlowEdge {
            src: "a".into(),
            dst: "b".into(),
            relation: Relation::References,
            confidence: Confidence::Extracted,
            file: Some("src/api.rs".into()),
            line: 12,
            effect: None,
            modality: None,
            call_count: 2,
            occurrences: vec![
                ContractFlowOccurrence {
                    file: Some("src/api.rs".into()),
                    line: 12,
                },
                ContractFlowOccurrence {
                    file: Some("src/api.rs".into()),
                    line: 18,
                },
            ],
            contract_role: Some(ContractTypeRole::Response),
        };
        let value = serde_json::to_value(&edge).expect("flow edge 可序列化");
        assert_eq!(value["call_count"], 2);
        assert_eq!(
            value["occurrences"][1],
            serde_json::json!({"file": "src/api.rs", "line": 18})
        );
        assert_eq!(value["contract_role"], "response");
        let legacy_edge: ContractFlowEdge = serde_json::from_value(serde_json::json!({
            "src": "a",
            "dst": "b",
            "relation": "calls",
            "confidence": "EXTRACTED",
            "file": "src/a.rs",
            "line": 9
        }))
        .expect("旧 JSON 缺省 call_count/occurrences/contract_role 仍可反序列化");
        assert_eq!(legacy_edge.call_count, 0);
        assert!(legacy_edge.occurrences.is_empty());
        assert_eq!(legacy_edge.contract_role, None);
        assert_eq!(legacy_edge.file.as_deref(), Some("src/a.rs"));
        assert_eq!(legacy_edge.line, 9);

        let node = ContractFlowNode {
            id: "tests/items_test.rs::test_list".into(),
            label: "test_list".into(),
            kind: NodeKind::Function,
            role: ContractFlowRole::Caller,
            file: "tests/items_test.rs".into(),
            line: 5,
            signature: Some("fn test_list()".into()),
            is_test: true,
        };
        let value = serde_json::to_value(&node).expect("flow node 可序列化");
        assert_eq!(value["role"], "caller");
        assert_eq!(value["is_test"], true);
        let legacy_node: ContractFlowNode = serde_json::from_value(serde_json::json!({
            "id": "tests/items_test.rs::test_list",
            "label": "test_list",
            "kind": "function",
            "role": "caller",
            "file": "tests/items_test.rs",
            "line": 5,
            "signature": "fn test_list()"
        }))
        .expect("旧 JSON 缺省 is_test 仍可反序列化");
        assert!(!legacy_node.is_test);
        assert_eq!(legacy_node.signature.as_deref(), Some("fn test_list()"));
        assert_eq!(legacy_node.role, ContractFlowRole::Caller);
    }
}
