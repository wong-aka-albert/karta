//! 接口契约与跨端通信图:协议/健康态投影与三段容器。
//!
//! 本文件包含:
//! - [`ContractSide`] —参与连线的调用方/处理方;
//! - [`ContractOptions`] —过滤口径与端点预算;
//! - [`ContractSummary`]/[`ContractContainer`]/[`ContractEndpointCard`]/
//!   [`ContractPartyNode`]/[`ContractEdge`]/[`ContractsView`] —输出形状;
//! - [`contracts_view`] —纯计算投影:先过滤、再确定性排序、最后限量。
//!
//! 语义口径(与 `docs/business-views-phase2-plan.md` §3.2 一致):
//! - **协议**只从规范 ID(`endpoint:http|rpc|mcp:…`)精确派生,派生不出的端点保守跳过;
//! - **健康态**只看真实边:有调用方且有处理方 = [`ContractHealth::Connected`];有调用方
//!   但没有处理方 = [`ContractHealth::DanglingClient`](包含链接阶段物化的
//!   `unresolved_endpoint` 占位节点);没有任何站内调用方 = [`ContractHealth::OrphanServer`]
//!   (端点定义或处理方仍保留在结果里)。既无调用方也非定义的占位节点没有可核实事实,跳过;
//! - **summary / total_count** 是「过滤后、限量前」的口径,`truncated` 表示输出被预算截断;
//! - **parties** 只包含真正落在输出边上的节点,`client_groups`/`server_groups` 由这些边
//!   按 [`group_of`] 聚合,`caller_count`/`handler_count` 是去重后的参与方数量;
//! - 端点的定义文件不伪装成参与方,但 `scope` 也接受它(见 [`contracts_view`] 注释),
//!   这样「只有定义、没有站内调用」的接口在模块作用域里不会凭空消失;
//! - 默认 [`FilterOptions`] 保留跨端新关系,契约图只消费 `calls_endpoint`/`handled_by`。

use karta_model::ordered::{OrderedMap, OrderedSet};

use serde::{Deserialize, Serialize};

use crate::domain::schema::{ContractHealth, ContractProtocol};
use crate::domain::shared::graph_util::canonical_graph;
use crate::governance::ArchSpec;
use karta_index::extract::{
    ENDPOINT_ID_PREFIX, UNRESOLVED_ENDPOINT_SIGNATURE, endpoint_label_from_id,
};
use karta_model::effects::EffectSummaryTable;
use karta_model::filter::FilterOptions;
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeId, NodeKind, Relation};
use karta_model::hierarchy::{group_of, label_of_group};

mod evidence;
pub use evidence::{
    ContractDomainDrift, ContractEffectProfile, ContractFlowEdge, ContractFlowNode,
    ContractFlowOccurrence, ContractFlowRole, ContractHandlerPorts, ContractLocalFlow,
    ContractOverlap, ContractPort, ContractPortSource, ContractResourceEffect, ContractSignals,
    ContractTypeRef, ContractTypeRole,
};
use evidence::{EndpointEvidence, build_endpoint_evidence, candidate_route_file};

/// 端点数量的默认预算。
pub const DEFAULT_CONTRACT_LIMIT: usize = 100;
/// 端点数量预算的下界。
pub const MIN_CONTRACT_LIMIT: usize = 10;
/// 端点数量预算的上界。
pub const MAX_CONTRACT_LIMIT: usize = 200;
/// 单次投影输出的契约边上限(防御性预算,正常仓库远达不到)。
pub const MAX_CONTRACT_EDGES: usize = 4_000;
/// 仅显式路径分组使用：大桶按真实下一层细分，最多首段之后再两段。
const CONTRACT_GROUP_SPLIT_THRESHOLD: usize = 24;

/// 连线的一侧:发起调用的端,还是处理请求的端。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractSide {
    /// 调用方(`calls_endpoint` 的起点)。
    Client,
    /// 处理方(`handled_by` 的终点)。
    Server,
}

/// 契约诊断目录的聚合方式；默认优先业务域，无域时回退路由文件。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractGroupBy {
    #[default]
    Domain,
    RouteFile,
    Path,
    Table,
}

/// 可核实的诊断信号筛选；`None` 不过滤。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractSignalFilter {
    Dangling,
    ReadWrite,
    Overlap,
    CrossDomain,
    Unused,
    Deprecated,
}

/// 契约视图投影选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContractOptions {
    /// 降噪与边过滤;只消费 `calls_endpoint`/`handled_by`。
    pub filters: FilterOptions,
    /// 过滤协议;空数组表示全部。
    pub protocols: Vec<ContractProtocol>,
    /// 健康状态过滤;空数组表示全部。
    pub health: Vec<ContractHealth>,
    /// 作用域过滤(文件路径/分组前缀,匹配调用方、处理方或端点定义文件之一)。
    pub scope: Option<String>,
    /// 路径或端点名前缀过滤(如 `/api/`)。
    pub path_prefix: Option<String>,
    /// 诊断目录的聚合方式；默认业务域，无域时回退路由文件。
    pub group_by: ContractGroupBy,
    /// 客观信号快捷筛选。
    pub signal: Option<ContractSignalFilter>,
    /// 当前分组 ID；`None` 显示完整目录，`Some` 只保留该组成员。
    pub group: Option<String>,
    /// 目录输出端点预算(10..=200,默认 100)；局部图只围绕单端点，不使用它控制布局。
    pub limit: usize,
}

impl Default for ContractOptions {
    fn default() -> Self {
        Self {
            // 保持 `FilterOptions::default()` 里的跨端新关系,只把两条契约边挑出来:
            // 契约图不该因为别的视图改了共享过滤口径而变形。
            filters: FilterOptions {
                hide_tests: true,
                relations: vec![Relation::CallsEndpoint, Relation::HandledBy],
                ..FilterOptions::default()
            },
            protocols: Vec::new(),
            health: Vec::new(),
            scope: None,
            path_prefix: None,
            group_by: ContractGroupBy::Domain,
            signal: None,
            group: None,
            limit: DEFAULT_CONTRACT_LIMIT,
        }
    }
}

impl ContractOptions {
    /// 确定性收敛预算:`0`(未填)落到默认值,其余夹到 `10..=200`。
    fn clamped_limit(&self) -> usize {
        if self.limit == 0 {
            return DEFAULT_CONTRACT_LIMIT;
        }
        self.limit.clamp(MIN_CONTRACT_LIMIT, MAX_CONTRACT_LIMIT)
    }
}

/// 契约健康度汇总(过滤后、限量前口径)。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractSummary {
    /// 过滤后看到的端点总数(等于 `ContractsView::total_count`)。
    pub total_endpoints: usize,
    /// 同时有调用方与处理方。
    pub connected_count: usize,
    /// 只有调用方(契约漂移)。
    pub dangling_client_count: usize,
    /// 没有站内调用方(孤立定义/处理方)。
    pub orphan_server_count: usize,
}

/// 调用方/处理方模块复合容器(按 [`group_of`] 聚合)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractContainer {
    /// 稳定容器 ID:`container:<group>`。
    pub id: String,
    /// 展示名(分组末段)。
    pub label: String,
    /// 分组路径。
    pub path: String,
    /// 容器内参与连线的去重端点数。
    pub endpoint_count: usize,
    /// 容器内去重参与方节点数。
    pub party_count: usize,
}

/// 分组中的客观诊断信号计数；无仓内调用不计入红色异常。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractGroupSignalCounts {
    pub dangling: usize,
    pub read_write: usize,
    pub overlap: usize,
    pub cross_domain: usize,
    pub deprecated: usize,
}

/// 诊断目录分组卡：业务域 / 路由文件 / 路径 / 关联表，汇总不受端点预算影响。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractGroupCard {
    /// 稳定分组 ID，用于精确定位，不能拿展示名代替。
    pub id: String,
    /// 业务域名、路由文件、路径前缀或关联表名。
    pub label: String,
    /// 组内只有一个协议时为该协议；混合协议为 `None`，不伪造单一协议。
    #[serde(default)]
    pub protocol: Option<ContractProtocol>,
    /// 可核实的 URL 前缀惯例；无法归一时为空串。
    pub prefix: String,
    #[serde(default)]
    pub domain_id: Option<String>,
    #[serde(default)]
    pub route_files: Vec<String>,
    #[serde(default)]
    pub tables: Vec<String>,
    #[serde(default)]
    pub signal_counts: ContractGroupSignalCounts,
    /// 当前过滤后的完整组内汇总。
    pub summary: ContractSummary,
}

/// 模块 → 分组 / 分组 → 模块的真实聚合边；两个方向分别计数，不伪造组间关系。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractGroupEdge {
    #[serde(default)]
    pub src_container_id: Option<String>,
    pub group_id: String,
    #[serde(default)]
    pub dst_container_id: Option<String>,
    pub call_count: usize,
    pub handler_count: usize,
    pub dangling_count: usize,
}

/// 一张契约端点卡片。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractEndpointCard {
    /// 规范端点 ID(`endpoint:http|rpc|mcp:…`)。
    pub id: NodeId,
    /// 协议。
    pub protocol: ContractProtocol,
    /// HTTP 方法;RPC/MCP 没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// 规范路径:HTTP 是归一化路径,RPC 是 `Package.Service/Method`,MCP 是工具名。
    pub path: String,
    /// 展示名(HTTP 为 `GET /api/x`)。
    pub label: String,
    /// 健康态。
    pub health: ContractHealth,
    /// 定义(或占位物化)所在文件。
    pub file: String,
    /// 定义(或占位物化)所在行。
    pub line: u32,
    /// 节点签名;契约漂移的占位节点保留 `unresolved_endpoint`,不伪装成真实定义。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 去重调用方数量。
    pub caller_count: usize,
    /// 去重处理方数量。
    pub handler_count: usize,
    #[serde(default)]
    pub domain_id: Option<String>,
    #[serde(default)]
    pub handler_signatures: Vec<String>,
    /// 后端一次解析得到的结构化端口；主卡、DTO 链接与边标签共用此事实源。
    #[serde(default)]
    pub handler_ports: Vec<ContractHandlerPorts>,
    #[serde(default)]
    pub referenced_types: Vec<ContractTypeRef>,
    /// 测试调用独立计数，不污染生产 caller_count，也不受 hide_tests 影响。
    #[serde(default)]
    pub test_caller_count: usize,
    #[serde(default)]
    pub effects: ContractEffectProfile,
    #[serde(default)]
    pub signals: ContractSignals,
    /// Phase 1 没有显式废弃提取，恒为 false；Phase 2 再接真实标记。
    #[serde(default)]
    pub deprecated: bool,
    #[serde(default)]
    pub doc: Option<String>,
    /// 当前 `group_by` 口径下该端点归属的分组 ID（确定性有序）。
    #[serde(default)]
    pub group_ids: Vec<String>,
    /// 当前端点的真实局部流向；只含一跳参与方和可核实下游。
    #[serde(default)]
    pub flow: ContractLocalFlow,
}

/// 参与连线的调用方/处理方节点(跨端点去重)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractPartyNode {
    /// 所在侧。
    pub side: ContractSide,
    /// 所属模块复合容器 ID(`container:<group>`)。
    pub container_id: String,
    /// 节点稳定 ID。
    pub id: NodeId,
    /// 展示名。
    pub label: String,
    /// 节点种类。
    pub kind: NodeKind,
    /// 所在文件。
    pub file: String,
    /// 所在行。
    pub line: u32,
    /// Handler 完整签名；调用方也保留已有签名，缺失时留空。
    #[serde(default)]
    pub signature: Option<String>,
}

/// 一条契约边(调用处/路由绑定处的 `file:line`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractEdge {
    /// 起点:调用方或端点。
    pub src: NodeId,
    /// 终点:端点或处理方。
    pub dst: NodeId,
    /// `calls_endpoint` 或 `handled_by`。
    pub relation: Relation,
    /// 置信度。
    pub confidence: Confidence,
    /// 源码位置文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 源码位置行号。
    pub line: u32,
}

/// 契约视图完整投影。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractsView {
    /// 健康度汇总(过滤后、限量前)。
    pub summary: ContractSummary,
    /// 左栏:调用方容器。
    pub client_groups: Vec<ContractContainer>,
    /// 右栏:处理方容器。
    pub server_groups: Vec<ContractContainer>,
    /// 诊断目录分组（过滤后、分组选择与端点限量前）。
    #[serde(default)]
    pub groups: Vec<ContractGroupCard>,
    /// 调用方模块 → 分组 → 处理方模块的真实聚合边。
    #[serde(default)]
    pub group_edges: Vec<ContractGroupEdge>,
    /// 下钻端点卡片(已限量,异常优先，再按协议/路径/ID 稳定排序)。
    pub endpoints: Vec<ContractEndpointCard>,
    /// 参与连线的去重调用方/处理方节点。
    pub parties: Vec<ContractPartyNode>,
    /// 输出边,带调用处/绑定处位置。
    pub edges: Vec<ContractEdge>,
    /// 输出是否被预算截断(端点 `limit` 或边预算)。
    pub truncated: bool,
    /// 过滤后、限量前的端点总数。
    pub total_count: usize,
}

/// 参与方节点(视图内部模型)。
#[derive(Debug, Clone)]
struct Party {
    id: NodeId,
    label: String,
    kind: NodeKind,
    file: String,
    line: u32,
    group: String,
}

/// 端点候选(视图内部模型)。
#[derive(Debug)]
struct Candidate {
    id: NodeId,
    protocol: ContractProtocol,
    method: Option<String>,
    path: String,
    label: String,
    file: String,
    line: u32,
    signature: Option<String>,
    health: ContractHealth,
    callers: OrderedMap<NodeId, Party>,
    handlers: OrderedMap<NodeId, Party>,
    edges: Vec<ContractEdge>,
}

impl Candidate {
    /// 是链接阶段物化的占位节点(契约漂移)吗?
    fn is_placeholder(&self) -> bool {
        self.signature.as_deref() == Some(UNRESOLVED_ENDPOINT_SIGNATURE)
    }
}

/// 计算契约图投影。
///
/// 流水线:收集端点(协议精确派生)→ 挂调用方/处理方 → 算健康态 → 过滤
/// (protocols / health / path_prefix / scope)→ 稳定排序 → 限量 → 投影三段容器。
///
/// `scope` 的口径:调用方或处理方的 `file`/`group_of(file)` 以该前缀开头即命中;另外
/// **真实定义**(非占位节点)所在文件也参与匹配 —— 否则「只在服务端定义、仓库内没人调用」
/// 的接口会在模块作用域里被过滤器吃掉,而这正是 [`ContractHealth::OrphanServer`] 要展示的东西。
pub fn contracts_view(graph: &Graph, options: &ContractOptions) -> ContractsView {
    contracts_view_with_context(graph, None, None, options)
}

/// Phase 1 带上下文投影：旧签名保持兼容，新证据只来自宿主同代 effects 与可选 ArchSpec。
pub fn contracts_view_with_context(
    graph: &Graph,
    effects: Option<&EffectSummaryTable>,
    spec: Option<&ArchSpec>,
    options: &ContractOptions,
) -> ContractsView {
    let graph = canonical_graph(graph);
    let limit = options.clamped_limit();
    let scope = normalize_scope(options.scope.as_deref());
    let path_prefix = options
        .path_prefix
        .as_deref()
        .map(str::trim)
        .filter(|prefix| !prefix.is_empty());
    let mut candidates = collect_candidates(&graph, options);

    let mut selected: Vec<NodeId> = Vec::new();
    for (id, candidate) in candidates.iter_mut() {
        let Some(health) = classify(candidate) else {
            continue;
        };
        candidate.health = health;
        if !options.protocols.is_empty() && !options.protocols.contains(&candidate.protocol) {
            continue;
        }
        if !options.health.is_empty() && !options.health.contains(&health) {
            continue;
        }
        if let Some(prefix) = path_prefix
            && !candidate.path.starts_with(prefix)
            && !candidate.label.starts_with(prefix)
        {
            continue;
        }
        if let Some(scope) = scope.as_deref()
            && !in_scope(candidate, scope)
        {
            continue;
        }
        selected.push(id.clone());
    }
    let evidence = build_endpoint_evidence(&graph, &candidates, &selected, effects, spec);
    if let Some(signal) = options.signal {
        selected.retain(|id| {
            evidence
                .get(id)
                .is_some_and(|evidence| matches_signal(evidence, signal))
        });
    }
    // 分组与模块聚合边都基于完整过滤集，绝不能用截断后的端点反推全仓统计。
    let (groups, assignments) =
        contract_groups(&selected, &candidates, &evidence, options.group_by);
    let group_edges = contract_group_edges(&selected, &candidates, &assignments);
    if let Some(group) = options
        .group
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        selected.retain(|id| {
            assignments
                .get(id)
                .is_some_and(|groups| groups.contains(group))
        });
    }
    // 下钻明细异常优先，再按协议 + 路径 + ID 稳定排序，预算截断完全可复现。
    selected.sort_by(|left, right| {
        let left = &candidates[left];
        let right = &candidates[right];
        health_rank(left.health)
            .cmp(&health_rank(right.health))
            .then_with(|| left.protocol.cmp(&right.protocol))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.id.cmp(&right.id))
    });

    // summary/total_count 用「过滤与分组选择后、限量前」口径:健康汇总与可见端点集合永远自洽。
    let total_count = selected.len();
    let summary = summarize(&selected, &candidates);
    selected.truncate(limit);

    let mut endpoints: Vec<ContractEndpointCard> = Vec::with_capacity(selected.len());
    let mut edges: Vec<ContractEdge> = Vec::new();
    for id in &selected {
        let Some(candidate) = candidates.get(id) else {
            continue;
        };
        let evidence = evidence.get(id).cloned().unwrap_or_default();
        endpoints.push(ContractEndpointCard {
            id: candidate.id.clone(),
            protocol: candidate.protocol,
            method: candidate.method.clone(),
            path: candidate.path.clone(),
            label: candidate.label.clone(),
            health: candidate.health,
            file: candidate.file.clone(),
            line: candidate.line,
            signature: candidate.signature.clone(),
            caller_count: candidate.callers.len(),
            handler_count: candidate.handlers.len(),
            domain_id: evidence.domain_id,
            handler_signatures: evidence.handler_signatures,
            handler_ports: evidence.handler_ports,
            referenced_types: evidence.referenced_types,
            test_caller_count: evidence.test_caller_count,
            effects: evidence.effects,
            signals: evidence.signals,
            deprecated: evidence.deprecated,
            doc: evidence.doc,
            group_ids: assignments
                .get(id)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default(),
            flow: evidence.flow,
        });
        edges.extend(candidate.edges.iter().cloned());
    }
    edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.confidence.cmp(&right.confidence))
    });
    edges.dedup();
    let edges_truncated = edges.len() > MAX_CONTRACT_EDGES;
    edges.truncate(MAX_CONTRACT_EDGES);

    // parties 只收真正落在输出边上的节点:没有边就没有参与方。
    let mut parties: OrderedMap<(ContractSide, NodeId), ContractPartyNode> = OrderedMap::new();
    for edge in &edges {
        let linked = match edge.relation {
            Relation::CallsEndpoint => candidates
                .get(&edge.dst)
                .and_then(|candidate| candidate.callers.get(&edge.src))
                .map(|party| (ContractSide::Client, party)),
            Relation::HandledBy => candidates
                .get(&edge.src)
                .and_then(|candidate| candidate.handlers.get(&edge.dst))
                .map(|party| (ContractSide::Server, party)),
            _ => None,
        };
        if let Some((side, party)) = linked {
            parties
                .entry((side, party.id.clone()))
                .or_insert_with(|| ContractPartyNode {
                    side,
                    container_id: format!("container:{}", party.group),
                    id: party.id.clone(),
                    label: party.label.clone(),
                    kind: party.kind,
                    file: party.file.clone(),
                    line: party.line,
                    signature: graph
                        .node(&party.id)
                        .and_then(|node| node.signature.clone()),
                });
        }
    }
    let mut parties: Vec<ContractPartyNode> = parties.into_values().collect();
    parties.sort_by(|left, right| {
        left.side
            .cmp(&right.side)
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.id.cmp(&right.id))
    });

    let truncated = total_count > endpoints.len() || edges_truncated;
    let (client_groups, server_groups) = containers_for(&parties, &edges);
    ContractsView {
        summary,
        client_groups,
        server_groups,
        groups,
        group_edges,
        endpoints,
        parties,
        edges,
        truncated,
        total_count,
    }
}

/// 收集端点候选并挂上调用方/处理方。
fn collect_candidates(graph: &Graph, options: &ContractOptions) -> OrderedMap<NodeId, Candidate> {
    let mut candidates: OrderedMap<NodeId, Candidate> = OrderedMap::new();
    for node in graph.nodes() {
        if node.kind != NodeKind::ApiEndpoint || !options.filters.allows_node(node) {
            continue;
        }
        // 协议/路径/展示名都从规范 ID 精确派生:派生不出来就不猜。
        let Some((protocol, method, path)) = split_endpoint_id(&node.id) else {
            continue;
        };
        let Some(label) = endpoint_label_from_id(&node.id) else {
            continue;
        };
        candidates.insert(
            node.id.clone(),
            Candidate {
                id: node.id.clone(),
                protocol,
                method,
                path,
                label,
                file: node.file.clone(),
                line: node.line,
                signature: node.signature.clone(),
                health: ContractHealth::Connected,
                callers: OrderedMap::new(),
                handlers: OrderedMap::new(),
                edges: Vec::new(),
            },
        );
    }
    if candidates.is_empty() {
        return candidates;
    }
    for edge in graph.edges() {
        if !options.filters.allows_edge(edge) || edge.src == edge.dst {
            continue;
        }
        match edge.relation {
            Relation::CallsEndpoint => {
                let Some(party) = party_of(graph, options, &edge.src) else {
                    continue;
                };
                if let Some(candidate) = candidates.get_mut(&edge.dst) {
                    candidate.callers.entry(party.id.clone()).or_insert(party);
                    candidate.edges.push(contract_edge(edge));
                }
            }
            Relation::HandledBy => {
                let Some(party) = party_of(graph, options, &edge.dst) else {
                    continue;
                };
                if let Some(candidate) = candidates.get_mut(&edge.src) {
                    candidate.handlers.entry(party.id.clone()).or_insert(party);
                    candidate.edges.push(contract_edge(edge));
                }
            }
            _ => {}
        }
    }
    candidates
}

/// 端点 ID → (协议, HTTP 方法, 规范路径)。
///
/// 只认三种协议前缀;HTTP 必须同时有方法与路径,其它前缀一律返回 `None`(保守跳过)。
fn split_endpoint_id(id: &str) -> Option<(ContractProtocol, Option<String>, String)> {
    let rest = id.strip_prefix(ENDPOINT_ID_PREFIX)?;
    let (scheme, tail) = rest.split_once(':')?;
    match scheme {
        "http" => {
            let (method, path) = tail.split_once(':')?;
            if method.is_empty() || path.is_empty() {
                return None;
            }
            Some((
                ContractProtocol::Http,
                Some(method.to_string()),
                path.to_string(),
            ))
        }
        "rpc" if !tail.is_empty() => Some((ContractProtocol::Rpc, None, tail.to_string())),
        "mcp" if !tail.is_empty() => Some((ContractProtocol::Mcp, None, tail.to_string())),
        _ => None,
    }
}

/// 生成参与方;节点缺失、被过滤或本身是规范中间节点时返回 `None`。
fn party_of(graph: &Graph, options: &ContractOptions, id: &str) -> Option<Party> {
    let node = graph.node(id)?;
    if node.kind.is_canonical() || !options.filters.allows_node(node) {
        return None;
    }
    Some(party_from_node(node))
}

fn party_from_node(node: &Node) -> Party {
    Party {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        file: node.file.clone(),
        line: node.line,
        group: group_of(&node.file),
    }
}

fn contract_edge(edge: &Edge) -> ContractEdge {
    ContractEdge {
        src: edge.src.clone(),
        dst: edge.dst.clone(),
        relation: edge.relation,
        confidence: edge.confidence,
        file: edge.file.clone(),
        line: edge.line,
    }
}

/// 健康态分类:只看真实边。占位节点既无调用方也无处理方时没有可核实事实,跳过。
fn classify(candidate: &Candidate) -> Option<ContractHealth> {
    let has_client = !candidate.callers.is_empty();
    let has_handler = !candidate.handlers.is_empty();
    match (has_client, has_handler) {
        (true, true) => Some(ContractHealth::Connected),
        (true, false) => Some(ContractHealth::DanglingClient),
        // 既没有调用方也不是定义/处理方:占位节点没有可核实事实,不进结果。
        (false, false) if candidate.is_placeholder() => None,
        (false, _) => Some(ContractHealth::OrphanServer),
    }
}

fn summarize(selected: &[NodeId], candidates: &OrderedMap<NodeId, Candidate>) -> ContractSummary {
    let mut summary = ContractSummary {
        total_endpoints: selected.len(),
        ..ContractSummary::default()
    };
    for id in selected {
        let Some(candidate) = candidates.get(id) else {
            continue;
        };
        match candidate.health {
            ContractHealth::Connected => summary.connected_count += 1,
            ContractHealth::DanglingClient => summary.dangling_client_count += 1,
            ContractHealth::OrphanServer => summary.orphan_server_count += 1,
        }
    }
    summary
}

fn health_rank(health: ContractHealth) -> u8 {
    match health {
        ContractHealth::DanglingClient => 0,
        ContractHealth::OrphanServer => 1,
        ContractHealth::Connected => 2,
    }
}

fn protocol_key(protocol: ContractProtocol) -> &'static str {
    match protocol {
        ContractProtocol::Http => "http",
        ContractProtocol::Rpc => "rpc",
        ContractProtocol::Mcp => "mcp",
    }
}

fn contract_group_prefix(candidate: &Candidate) -> String {
    match candidate.protocol {
        ContractProtocol::Http if candidate.path.starts_with('/') => candidate
            .path
            .split('/')
            .find(|segment| !segment.is_empty())
            .map(|segment| format!("/{segment}"))
            .unwrap_or_else(|| "/".to_string()),
        ContractProtocol::Http => candidate.path.clone(),
        ContractProtocol::Rpc => candidate
            .path
            .split('/')
            .next()
            .filter(|prefix| !prefix.is_empty())
            .unwrap_or("*")
            .to_string(),
        ContractProtocol::Mcp => "*".to_string(),
    }
}

fn adaptive_path_groups(
    selected: &[NodeId],
    candidates: &OrderedMap<NodeId, Candidate>,
) -> OrderedMap<NodeId, String> {
    let mut prefixes = selected
        .iter()
        .filter_map(|id| {
            candidates
                .get(id)
                .map(|candidate| (id.clone(), contract_group_prefix(candidate)))
        })
        .collect::<OrderedMap<_, _>>();
    for _ in 0..2 {
        let mut counts: OrderedMap<(ContractProtocol, String), usize> = OrderedMap::new();
        for id in prefixes.keys() {
            if let (Some(candidate), Some(prefix)) = (candidates.get(id), prefixes.get(id)) {
                *counts
                    .entry((candidate.protocol, prefix.clone()))
                    .or_default() += 1;
            }
        }
        let mut changed = false;
        for (id, prefix) in prefixes.iter_mut() {
            let Some(candidate) = candidates.get(id) else {
                continue;
            };
            let count = counts
                .get(&(candidate.protocol, prefix.clone()))
                .copied()
                .unwrap_or(0);
            if count <= CONTRACT_GROUP_SPLIT_THRESHOLD || prefix == "*" || candidate.path == *prefix
            {
                continue;
            }
            let Some(rest) = candidate.path.strip_prefix(prefix.as_str()) else {
                continue;
            };
            let Some(next) = rest
                .trim_start_matches('/')
                .split('/')
                .find(|segment| !segment.is_empty())
            else {
                continue;
            };
            *prefix = if prefix == "/" {
                format!("/{next}")
            } else {
                format!("{prefix}/{next}")
            };
            changed = true;
        }
        if !changed {
            break;
        }
    }
    prefixes
}

fn contract_group_id(protocol: ContractProtocol, prefix: &str) -> String {
    format!("contract-group:{}:{}", protocol_key(protocol), prefix)
}

#[derive(Debug, Clone)]
struct GroupSeed {
    id: String,
    label: String,
    prefix: String,
    domain_id: Option<String>,
}

#[derive(Debug)]
struct GroupAccumulator {
    card: ContractGroupCard,
    protocols: OrderedSet<ContractProtocol>,
    paths: OrderedSet<String>,
}

/// 诊断目录分组：Domain 优先真实 ArchSpec，无域时回退路由文件；Table 允许一端点多组。
fn contract_groups(
    selected: &[NodeId],
    candidates: &OrderedMap<NodeId, Candidate>,
    evidence: &OrderedMap<NodeId, EndpointEvidence>,
    group_by: ContractGroupBy,
) -> (
    Vec<ContractGroupCard>,
    OrderedMap<NodeId, OrderedSet<String>>,
) {
    let mut assignments: OrderedMap<NodeId, OrderedSet<String>> = OrderedMap::new();
    let mut groups: OrderedMap<String, GroupAccumulator> = OrderedMap::new();
    let path_groups =
        (group_by == ContractGroupBy::Path).then(|| adaptive_path_groups(selected, candidates));
    for id in selected {
        let Some(candidate) = candidates.get(id) else {
            continue;
        };
        let Some(evidence) = evidence.get(id) else {
            continue;
        };
        let mut seeds = Vec::new();
        match group_by {
            ContractGroupBy::Domain => {
                if let Some(domain) = evidence.domain_id.as_deref() {
                    seeds.push(GroupSeed {
                        id: format!("contract-group:domain:{domain}"),
                        label: evidence
                            .domain_label
                            .clone()
                            .unwrap_or_else(|| domain.to_string()),
                        prefix: String::new(),
                        domain_id: Some(domain.to_string()),
                    });
                } else {
                    seeds.push(route_file_group(candidate));
                }
            }
            ContractGroupBy::RouteFile => seeds.push(route_file_group(candidate)),
            ContractGroupBy::Path => {
                let prefix = path_groups
                    .as_ref()
                    .and_then(|groups| groups.get(id))
                    .cloned()
                    .unwrap_or_else(|| contract_group_prefix(candidate));
                seeds.push(GroupSeed {
                    id: contract_group_id(candidate.protocol, &prefix),
                    label: prefix.clone(),
                    prefix,
                    domain_id: evidence.domain_id.clone(),
                });
            }
            ContractGroupBy::Table => {
                let tables: OrderedSet<String> = evidence.tables.iter().cloned().collect();
                if tables.is_empty() {
                    seeds.push(GroupSeed {
                        id: "contract-group:table:none".into(),
                        label: "无关联表".into(),
                        prefix: String::new(),
                        domain_id: None,
                    });
                } else {
                    seeds.extend(tables.into_iter().map(|table| GroupSeed {
                        id: format!("contract-group:table:{table}"),
                        label: table,
                        prefix: String::new(),
                        domain_id: None,
                    }));
                }
            }
        }
        for seed in seeds {
            assignments
                .entry(id.clone())
                .or_default()
                .insert(seed.id.clone());
            let group = groups
                .entry(seed.id.clone())
                .or_insert_with(|| GroupAccumulator {
                    card: ContractGroupCard {
                        id: seed.id,
                        label: seed.label,
                        protocol: None,
                        prefix: seed.prefix,
                        domain_id: seed.domain_id,
                        route_files: Vec::new(),
                        tables: Vec::new(),
                        signal_counts: ContractGroupSignalCounts::default(),
                        summary: ContractSummary::default(),
                    },
                    protocols: OrderedSet::new(),
                    paths: OrderedSet::new(),
                });
            group.protocols.insert(candidate.protocol);
            group.paths.insert(candidate.path.clone());
            let route_file = candidate_route_file(candidate);
            if !candidate.is_placeholder() && !route_file.is_empty() {
                group.card.route_files.push(route_file.to_string());
            }
            group.card.tables.extend(evidence.tables.iter().cloned());
            group.card.summary.total_endpoints += 1;
            match candidate.health {
                ContractHealth::Connected => group.card.summary.connected_count += 1,
                ContractHealth::DanglingClient => group.card.summary.dangling_client_count += 1,
                ContractHealth::OrphanServer => group.card.summary.orphan_server_count += 1,
            }
            group.card.signal_counts.dangling += usize::from(evidence.signals.dangling_client);
            group.card.signal_counts.read_write +=
                usize::from(evidence.signals.read_method_has_write_effect.is_some());
            group.card.signal_counts.overlap +=
                usize::from(!evidence.signals.similar_endpoints.is_empty());
            group.card.signal_counts.cross_domain +=
                usize::from(!evidence.signals.cross_domain_drift.is_empty());
            group.card.signal_counts.deprecated += usize::from(evidence.deprecated);
        }
    }

    let mut output = Vec::with_capacity(groups.len());
    for (_, mut group) in groups {
        group.card.protocol = if group.protocols.len() == 1 {
            group.protocols.iter().next().copied()
        } else {
            None
        };
        if group.card.prefix.is_empty() {
            group.card.prefix = common_path_prefix(&group.paths);
        }
        group.card.route_files.sort();
        group.card.route_files.dedup();
        group.card.tables.sort();
        group.card.tables.dedup();
        output.push(group.card);
    }
    output.sort_by(|left, right| {
        right
            .signal_counts
            .dangling
            .cmp(&left.signal_counts.dangling)
            .then_with(|| left.label.cmp(&right.label))
            .then_with(|| left.id.cmp(&right.id))
    });
    (output, assignments)
}

fn route_file_group(candidate: &Candidate) -> GroupSeed {
    let file = candidate_route_file(candidate);
    let (id, label) = if candidate.is_placeholder() || file.is_empty() {
        (
            format!(
                "contract-group:route:unresolved:{}",
                protocol_key(candidate.protocol)
            ),
            "未解析路由".to_string(),
        )
    } else {
        (format!("contract-group:route:{file}"), file.to_string())
    };
    GroupSeed {
        id,
        label,
        prefix: String::new(),
        domain_id: None,
    }
}

fn common_path_prefix(paths: &OrderedSet<String>) -> String {
    let mut paths = paths.iter();
    let Some(first) = paths.next() else {
        return String::new();
    };
    let absolute = first.starts_with('/');
    let mut common: Vec<&str> = first.split('/').filter(|part| !part.is_empty()).collect();
    for path in paths {
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let mut length = 0;
        while length < common.len() && length < parts.len() && common[length] == parts[length] {
            length += 1;
        }
        common.truncate(length);
    }
    let prefix = common.join("/");
    if absolute && !prefix.is_empty() {
        format!("/{prefix}")
    } else {
        prefix
    }
}

fn matches_signal(evidence: &EndpointEvidence, signal: ContractSignalFilter) -> bool {
    match signal {
        ContractSignalFilter::Dangling => evidence.signals.dangling_client,
        ContractSignalFilter::ReadWrite => evidence.signals.read_method_has_write_effect.is_some(),
        ContractSignalFilter::Overlap => !evidence.signals.similar_endpoints.is_empty(),
        ContractSignalFilter::CrossDomain => !evidence.signals.cross_domain_drift.is_empty(),
        ContractSignalFilter::Unused => {
            evidence.signals.zero_in_repo_callers
                && evidence.signals.zero_test_refs
                && evidence.signals.no_downstream_effects
        }
        // Phase 1 尚无显式废弃事实；筛选必须返回空，不能猜。
        ContractSignalFilter::Deprecated => evidence.deprecated,
    }
}

/// 真实 calls_endpoint / handled_by 按模块与目录分组聚合；方向分别保存，绝不创建组间边。
fn contract_group_edges(
    selected: &[NodeId],
    candidates: &OrderedMap<NodeId, Candidate>,
    assignments: &OrderedMap<NodeId, OrderedSet<String>>,
) -> Vec<ContractGroupEdge> {
    let mut edges: OrderedMap<(Option<String>, String, Option<String>), ContractGroupEdge> =
        OrderedMap::new();
    let mut dangling = OrderedSet::new();
    for id in selected {
        let Some(candidate) = candidates.get(id) else {
            continue;
        };
        let Some(groups) = assignments.get(id) else {
            continue;
        };
        for edge in &candidate.edges {
            for group_id in groups {
                let (src, dst) = match edge.relation {
                    Relation::CallsEndpoint => {
                        let Some(party) = candidate.callers.get(&edge.src) else {
                            continue;
                        };
                        (Some(format!("container:{}", party.group)), None)
                    }
                    Relation::HandledBy => {
                        let Some(party) = candidate.handlers.get(&edge.dst) else {
                            continue;
                        };
                        (None, Some(format!("container:{}", party.group)))
                    }
                    _ => continue,
                };
                let edge = edges
                    .entry((src.clone(), group_id.clone(), dst.clone()))
                    .or_insert_with(|| ContractGroupEdge {
                        src_container_id: src.clone(),
                        group_id: group_id.clone(),
                        dst_container_id: dst.clone(),
                        call_count: 0,
                        handler_count: 0,
                        dangling_count: 0,
                    });
                match (src, dst) {
                    (Some(container), None) => {
                        edge.call_count += 1;
                        if candidate.handlers.is_empty()
                            && dangling.insert((candidate.id.clone(), container, group_id.clone()))
                        {
                            edge.dangling_count += 1;
                        }
                    }
                    (None, Some(_)) => edge.handler_count += 1,
                    _ => {}
                }
            }
        }
    }
    let mut output: Vec<_> = edges.into_values().collect();
    output.sort_by(|left, right| {
        left.group_id
            .cmp(&right.group_id)
            .then_with(|| left.src_container_id.cmp(&right.src_container_id))
            .then_with(|| left.dst_container_id.cmp(&right.dst_container_id))
    });
    output
}

fn normalize_scope(scope: Option<&str>) -> Option<String> {
    scope
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .map(|scope| {
            scope
                .trim_start_matches("container:")
                .trim_start_matches("group:")
                .trim_start_matches("file:")
                .trim_matches('/')
                .to_string()
        })
        .filter(|scope| !scope.is_empty())
}

/// 作用域命中:调用方/处理方的 file 或 group 前缀,外加真实定义文件。
fn in_scope(candidate: &Candidate, scope: &str) -> bool {
    let linked = candidate
        .callers
        .values()
        .chain(candidate.handlers.values())
        .any(|party| path_in_scope(&party.file, scope) || path_in_scope(&party.group, scope));
    linked || (!candidate.is_placeholder() && path_in_scope(&candidate.file, scope))
}

fn path_in_scope(path: &str, scope: &str) -> bool {
    path == scope
        || path
            .strip_prefix(scope)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// 由输出边反推左栏/右栏容器(没有参与边就没有容器)。
fn containers_for(
    parties: &[ContractPartyNode],
    edges: &[ContractEdge],
) -> (Vec<ContractContainer>, Vec<ContractContainer>) {
    let groups: OrderedMap<&str, String> = parties
        .iter()
        .map(|party| (party.id.as_str(), group_of(&party.file)))
        .collect();
    let mut acc: OrderedMap<(ContractSide, String), (OrderedSet<NodeId>, OrderedSet<NodeId>)> =
        OrderedMap::new();
    for edge in edges {
        let (side, party_id, endpoint_id) = match edge.relation {
            Relation::CallsEndpoint => (ContractSide::Client, edge.src.as_str(), edge.dst.clone()),
            Relation::HandledBy => (ContractSide::Server, edge.dst.as_str(), edge.src.clone()),
            _ => continue,
        };
        let Some(group) = groups.get(party_id) else {
            continue;
        };
        let bucket = acc.entry((side, group.clone())).or_default();
        bucket.0.insert(party_id.to_string());
        bucket.1.insert(endpoint_id);
    }
    let mut client = Vec::new();
    let mut server = Vec::new();
    for ((side, path), (members, endpoint_ids)) in acc {
        let container = ContractContainer {
            id: format!("container:{path}"),
            label: label_of_group(&path),
            path,
            endpoint_count: endpoint_ids.len(),
            party_count: members.len(),
        };
        match side {
            ContractSide::Client => client.push(container),
            ContractSide::Server => server.push(container),
        }
    }
    (client, server)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::arch_spec::ArchDomain;
    use karta_model::effects::{CompactEffectSummary, EffectModality, EffectSummaryTable};
    use karta_model::graph::{Confidence, EdgeScope, Graph};
    use karta_model::pipeline::{EffectKind, StateScope};

    fn add_endpoint(graph: &mut Graph, id: &str, file: &str, line: u32, signature: Option<&str>) {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.to_string(),
            label: default_label(id),
            kind: NodeKind::ApiEndpoint,
            file: file.to_string(),
            line,
            end_line: line,
            signature: signature.map(str::to_string),
            language: None,
        });
    }

    fn default_label(id: &str) -> String {
        endpoint_label_from_id(id).unwrap_or_default()
    }

    fn add_symbol(graph: &mut Graph, file: &str, name: &str, line: u32) -> String {
        let id = format!("{file}::{name}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.clone(),
            label: name.to_string(),
            kind: NodeKind::Function,
            file: file.to_string(),
            line,
            end_line: line,
            signature: Some(format!("fn {name}()")),
            language: Some("rust".to_string()),
        });
        id
    }

    fn add_typed_node(graph: &mut Graph, id: &str, label: &str, kind: NodeKind, file: &str) {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.to_string(),
            label: label.to_string(),
            kind,
            file: file.to_string(),
            line: 1,
            end_line: 1,
            signature: None,
            language: None,
        });
    }

    fn add_typed_with_signature(
        graph: &mut Graph,
        id: &str,
        label: &str,
        kind: NodeKind,
        file: &str,
        line: u32,
        signature: Option<&str>,
    ) {
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.to_string(),
            label: label.to_string(),
            kind,
            file: file.to_string(),
            line,
            end_line: line,
            signature: signature.map(str::to_string),
            language: None,
        });
    }

    fn add_handler_with_signature(
        graph: &mut Graph,
        file: &str,
        name: &str,
        line: u32,
        signature: &str,
    ) -> String {
        let id = format!("{file}::{name}");
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: id.clone(),
            label: name.to_string(),
            kind: NodeKind::Function,
            file: file.to_string(),
            line,
            end_line: line,
            signature: Some(signature.to_string()),
            language: Some("rust".to_string()),
        });
        id
    }

    fn insert_effects(
        table: &mut EffectSummaryTable,
        handler: &str,
        effects: &[(EffectKind, &str, EffectModality)],
    ) {
        let start = table.resource_pool.len() as u32;
        let mut must_bits = 0;
        let mut may_bits = 0;
        for (kind, resource, modality) in effects {
            table
                .resource_pool
                .push(format!("{}:{resource}", effect_name(*kind)));
            table.resource_modalities.push(*modality);
            table.resource_scopes.push(StateScope::Unknown);
            match modality {
                EffectModality::Must => must_bits |= 1 << kind.bit(),
                EffectModality::May => may_bits |= 1 << kind.bit(),
            }
        }
        let end = table.resource_pool.len() as u32;
        table.summaries.insert(
            handler.to_string(),
            CompactEffectSummary {
                symbol_id: 0,
                must_bits,
                may_bits,
                mutated_params: 0,
                tx_flags: 0,
                scc_id: 0,
                is_pure_utility: false,
                resource_range: (start, end),
            },
        );
    }

    fn insert_scoped_effects(
        table: &mut EffectSummaryTable,
        handler: &str,
        effects: &[(EffectKind, StateScope, &str, EffectModality)],
    ) {
        let start = table.resource_pool.len() as u32;
        let mut must_bits = 0;
        let mut may_bits = 0;
        for (kind, scope, resource, modality) in effects {
            table
                .resource_pool
                .push(format!("{}:{resource}", effect_name(*kind)));
            table.resource_modalities.push(*modality);
            table.resource_scopes.push(*scope);
            match modality {
                EffectModality::Must => must_bits |= 1 << kind.bit(),
                EffectModality::May => may_bits |= 1 << kind.bit(),
            }
        }
        let end = table.resource_pool.len() as u32;
        table.summaries.insert(
            handler.to_string(),
            CompactEffectSummary {
                symbol_id: 0,
                must_bits,
                may_bits,
                mutated_params: 0,
                tx_flags: 0,
                scc_id: 0,
                is_pure_utility: false,
                resource_range: (start, end),
            },
        );
    }

    fn effect_name(kind: EffectKind) -> &'static str {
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

    fn add_edge(
        graph: &mut Graph,
        src: &str,
        dst: &str,
        relation: Relation,
        file: &str,
        line: u32,
    ) {
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.to_string(),
            dst: dst.to_string(),
            relation,
            confidence: Confidence::Extracted,
            file: Some(file.to_string()),
            line,
        });
    }

    const CONNECTED: &str = "endpoint:http:GET:/api/view/arch";
    const DANGLING: &str = "endpoint:http:POST:/api/missing";
    const ORPHAN: &str = "endpoint:mcp:list_tools";
    const RPC: &str = "endpoint:rpc:demo.Api/Ping";

    fn fixture() -> Graph {
        let mut graph = Graph::new();
        add_endpoint(&mut graph, CONNECTED, "crates/viz/src/api.rs", 12, None);
        add_endpoint(
            &mut graph,
            DANGLING,
            "web/src/api/client.ts",
            40,
            Some(UNRESOLVED_ENDPOINT_SIGNATURE),
        );
        add_endpoint(&mut graph, ORPHAN, "crates/mcp/src/tools.rs", 20, None);
        add_endpoint(&mut graph, RPC, "proto/routes.proto", 3, None);

        let call = add_symbol(&mut graph, "web/src/api/client.ts", "arch", 38);
        add_edge(
            &mut graph,
            &call,
            CONNECTED,
            Relation::CallsEndpoint,
            "web/src/api/client.ts",
            39,
        );
        add_edge(
            &mut graph,
            &call,
            DANGLING,
            Relation::CallsEndpoint,
            "web/src/api/client.ts",
            41,
        );
        let handler = add_symbol(&mut graph, "crates/viz/src/api.rs", "api", 15);
        add_edge(
            &mut graph,
            CONNECTED,
            &handler,
            Relation::HandledBy,
            "crates/viz/src/api.rs",
            13,
        );
        graph
    }

    #[test]
    fn endpoint_doc_precedes_handler_doc_and_deprecated_is_inherited_and_filterable() {
        let mut graph = fixture();
        let mut endpoint = graph.node(CONNECTED).cloned().expect("端点");
        endpoint.doc = Some("Endpoint documentation".into());
        graph.add_node(endpoint);
        let mut handler = graph
            .nodes()
            .find(|node| node.label == "api" && node.file == "crates/viz/src/api.rs")
            .cloned()
            .expect("handler");
        handler.doc = Some("Handler documentation".into());
        handler.deprecated = true;
        graph.add_node(handler);

        let view = contracts_view_with_context(&graph, None, None, &ContractOptions::default());
        let connected = card(&view, CONNECTED);
        assert_eq!(connected.doc.as_deref(), Some("Endpoint documentation"));
        assert!(connected.deprecated);
        let deprecated_group = view
            .groups
            .iter()
            .find(|group| {
                group
                    .route_files
                    .iter()
                    .any(|file| file == "crates/viz/src/api.rs")
            })
            .expect("端点路由文件分组");
        assert_eq!(deprecated_group.signal_counts.deprecated, 1);
        let filtered = contracts_view_with_context(
            &graph,
            None,
            None,
            &ContractOptions {
                signal: Some(ContractSignalFilter::Deprecated),
                ..ContractOptions::default()
            },
        );
        assert_eq!(filtered.total_count, 1);
        assert_eq!(filtered.endpoints[0].id, CONNECTED);

        let mut endpoint = graph.node(CONNECTED).cloned().expect("端点");
        endpoint.doc = None;
        graph.add_node(endpoint);
        let inherited =
            contracts_view_with_context(&graph, None, None, &ContractOptions::default());
        assert_eq!(
            card(&inherited, CONNECTED).doc.as_deref(),
            Some("Handler documentation")
        );
    }

    fn card<'a>(view: &'a ContractsView, id: &str) -> &'a ContractEndpointCard {
        view.endpoints
            .iter()
            .find(|card| card.id == id)
            .unwrap_or_else(|| panic!("{id} 应在投影里"))
    }

    #[test]
    fn classifies_connected_dangling_and_orphan_endpoints() {
        let view = contracts_view(&fixture(), &ContractOptions::default());
        let ids: Vec<&str> = view.endpoints.iter().map(|card| card.id.as_str()).collect();
        // 异常优先，再按协议/路径稳定排序；健康端点不能被埋在上百张卡片后面。
        assert_eq!(
            ids,
            vec![DANGLING, RPC, ORPHAN, CONNECTED],
            "异常端点必须先于健康端点，且顺序确定"
        );
        let health: Vec<ContractHealth> = view.endpoints.iter().map(|card| card.health).collect();
        assert_eq!(
            health,
            vec![
                ContractHealth::DanglingClient,
                ContractHealth::OrphanServer,
                ContractHealth::OrphanServer,
                ContractHealth::Connected
            ]
        );
        assert_eq!(
            view.summary,
            ContractSummary {
                total_endpoints: 4,
                connected_count: 1,
                dangling_client_count: 1,
                orphan_server_count: 2,
            }
        );
        assert_eq!(view.total_count, 4);
        assert!(!view.truncated);
        let connected = card(&view, CONNECTED);
        assert_eq!(connected.method.as_deref(), Some("GET"));
        assert_eq!(connected.path, "/api/view/arch");
        assert_eq!(connected.label, "GET /api/view/arch");
        assert_eq!(connected.caller_count, 1);
        assert_eq!(connected.handler_count, 1);
        // 占位节点保留物化签名,不伪装成真实定义。
        let dangling = card(&view, DANGLING);
        assert_eq!(
            dangling.signature.as_deref(),
            Some(UNRESOLVED_ENDPOINT_SIGNATURE)
        );
        assert_eq!(dangling.method.as_deref(), Some("POST"));
        assert_eq!(dangling.health, ContractHealth::DanglingClient);
        let rpc = card(&view, RPC);
        assert_eq!(rpc.path, "demo.Api/Ping");
        assert_eq!(rpc.method, None);
        assert_eq!(rpc.signature, None);
        let orphan = card(&view, ORPHAN);
        assert_eq!(orphan.path, "list_tools");
        assert_eq!(orphan.caller_count, 0);
    }

    #[test]
    fn parties_edges_and_containers_come_from_real_edges_only() {
        let view = contracts_view(&fixture(), &ContractOptions::default());
        let parties: Vec<(&ContractSide, &str, &str)> = view
            .parties
            .iter()
            .map(|party| (&party.side, party.id.as_str(), party.container_id.as_str()))
            .collect();
        assert_eq!(
            parties,
            vec![
                (
                    &ContractSide::Client,
                    "web/src/api/client.ts::arch",
                    "container:web"
                ),
                (
                    &ContractSide::Server,
                    "crates/viz/src/api.rs::api",
                    "container:crates/viz"
                ),
            ],
            "parties 只包含参与边,且跨端点去重"
        );
        assert_eq!(view.edges.len(), 3, "三条契约边全部带位置");
        assert!(view.edges.iter().all(|edge| edge.file.is_some()));
        assert!(
            view.edges
                .iter()
                .any(|edge| edge.relation == Relation::CallsEndpoint && edge.line == 41)
        );
        let client: Vec<&str> = view
            .client_groups
            .iter()
            .map(|group| group.path.as_str())
            .collect();
        assert_eq!(client, vec!["web"]);
        assert_eq!(view.client_groups[0].endpoint_count, 2);
        assert_eq!(view.client_groups[0].party_count, 1);
        assert_eq!(view.client_groups[0].label, "web");
        assert_eq!(view.client_groups[0].id, "container:web");
        let server: Vec<&str> = view
            .server_groups
            .iter()
            .map(|group| group.path.as_str())
            .collect();
        assert_eq!(server, vec!["crates/viz"]);
        assert_eq!(view.server_groups[0].endpoint_count, 1);
    }

    #[test]
    fn filters_by_protocol_health_path_prefix_and_scope() {
        let graph = fixture();
        let http_only = contracts_view(
            &graph,
            &ContractOptions {
                protocols: vec![ContractProtocol::Http],
                ..ContractOptions::default()
            },
        );
        assert_eq!(http_only.summary.total_endpoints, 2);
        assert_eq!(
            http_only.summary,
            ContractSummary {
                total_endpoints: 2,
                connected_count: 1,
                dangling_client_count: 1,
                orphan_server_count: 0,
            },
            "summary 跟随过滤口径"
        );

        let dangling = contracts_view(
            &graph,
            &ContractOptions {
                health: vec![ContractHealth::DanglingClient],
                ..ContractOptions::default()
            },
        );
        assert_eq!(dangling.endpoints.len(), 1);
        assert_eq!(dangling.endpoints[0].id, DANGLING);
        assert_eq!(dangling.total_count, 1);

        let prefixed = contracts_view(
            &graph,
            &ContractOptions {
                path_prefix: Some("/api/view/".into()),
                ..ContractOptions::default()
            },
        );
        assert_eq!(prefixed.endpoints.len(), 1);
        assert_eq!(prefixed.endpoints[0].id, CONNECTED);

        // scope 命中调用方所在分组(web)时,该调用方连着的两个端点都进来。
        let by_client = contracts_view(
            &graph,
            &ContractOptions {
                scope: Some("web".into()),
                ..ContractOptions::default()
            },
        );
        assert_eq!(by_client.endpoints.len(), 2);
        // scope 命中的是处理方(server)时,只连出该端点。
        let by_server = contracts_view(
            &graph,
            &ContractOptions {
                scope: Some("crates/viz".into()),
                ..ContractOptions::default()
            },
        );
        assert_eq!(by_server.endpoints.len(), 1);
        assert_eq!(by_server.endpoints[0].id, CONNECTED);
        // scope 也认真实定义文件:`endpoint:mcp:list_tools` 没有处理方与调用方,
        // 只有定义仍在 crates/mcp 里,作用域过滤不该把它吞掉。
        let by_definition = contracts_view(
            &graph,
            &ContractOptions {
                scope: Some("crates/mcp".into()),
                ..ContractOptions::default()
            },
        );
        assert_eq!(by_definition.endpoints.len(), 1);
        assert_eq!(by_definition.endpoints[0].id, ORPHAN);
        // 占位节点不是定义,不能被自己物化到的前端文件「认领」。
        let by_placeholder_file = contracts_view(
            &graph,
            &ContractOptions {
                scope: Some("web/src/api".into()),
                ..ContractOptions::default()
            },
        );
        assert_eq!(by_placeholder_file.endpoints.len(), 2);
        assert_eq!(
            card(&by_placeholder_file, DANGLING).signature.as_deref(),
            Some(UNRESOLVED_ENDPOINT_SIGNATURE),
            "占位端点仍按契约漂移展示"
        );

        // 前缀作用域按路径段切:`crates/viz2` 不该命中 `crates/viz`。
        let unrelated = contracts_view(
            &graph,
            &ContractOptions {
                scope: Some("crates/viz2".into()),
                ..ContractOptions::default()
            },
        );
        assert_eq!(unrelated.summary.total_endpoints, 0);
        assert_eq!(unrelated.total_count, 0);
        assert!(!unrelated.truncated);
        assert!(unrelated.endpoints.is_empty());
        assert!(unrelated.parties.is_empty());
        assert!(unrelated.client_groups.is_empty());
        assert!(unrelated.server_groups.is_empty());
    }

    #[test]
    fn context_projects_effects_tests_overlap_signatures_and_domain_drift() {
        let mut graph = Graph::new();
        const A: &str = "endpoint:http:GET:/api/a";
        const B: &str = "endpoint:http:GET:/api/b";
        const C: &str = "endpoint:http:GET:/api/maybe";
        for (id, line) in [(A, 10), (B, 20), (C, 30)] {
            add_endpoint(&mut graph, id, "src/api.rs", line, None);
        }
        let handler_a = add_symbol(&mut graph, "src/api.rs", "a", 11);
        let handler_b = add_symbol(&mut graph, "src/api.rs", "b", 21);
        let handler_c = add_symbol(&mut graph, "src/api.rs", "maybe", 31);
        for (endpoint, handler) in [(A, &handler_a), (B, &handler_b), (C, &handler_c)] {
            add_edge(
                &mut graph,
                endpoint,
                handler,
                Relation::HandledBy,
                "src/api.rs",
                12,
            );
        }
        let save = add_symbol(&mut graph, "src/service.rs", "save", 5);
        add_typed_node(
            &mut graph,
            "src/types.rs::Payload",
            "Payload",
            NodeKind::Struct,
            "src/types.rs",
        );
        add_typed_node(
            &mut graph,
            "table:orders",
            "orders",
            NodeKind::DbTable,
            "db/orders.sql",
        );
        for handler in [&handler_a, &handler_b] {
            add_edge(
                &mut graph,
                handler,
                &save,
                Relation::Calls,
                "src/api.rs",
                13,
            );
            add_edge(
                &mut graph,
                handler,
                "src/types.rs::Payload",
                Relation::References,
                "src/api.rs",
                14,
            );
            add_edge(
                &mut graph,
                handler,
                "table:orders",
                Relation::WritesTable,
                "src/api.rs",
                15,
            );
        }

        let test = add_symbol(&mut graph, "tests/api_test.rs", "test_a", 3);
        for target in [A, &handler_a] {
            graph.add_edge(Edge {
                src: test.clone(),
                dst: target.to_string(),
                relation: if target == A {
                    Relation::CallsEndpoint
                } else {
                    Relation::Calls
                },
                confidence: Confidence::Extracted,
                file: Some("tests/api_test.rs".into()),
                line: 5,
                scope: EdgeScope::Test,
                provenance: Default::default(),
            });
        }

        let mut effects = EffectSummaryTable::default();
        insert_effects(
            &mut effects,
            &handler_a,
            &[
                (EffectKind::DbWrite, "orders", EffectModality::Must),
                (EffectKind::EventEmit, "audit", EffectModality::May),
            ],
        );
        insert_effects(
            &mut effects,
            &handler_b,
            &[(EffectKind::DbWrite, "orders", EffectModality::Must)],
        );
        insert_effects(
            &mut effects,
            &handler_c,
            &[(EffectKind::DbWrite, "logs", EffectModality::May)],
        );
        let spec = ArchSpec {
            domains: vec![
                ArchDomain {
                    id: "api".into(),
                    include_globs: vec!["src/**".into()],
                    ..ArchDomain::default()
                },
                ArchDomain {
                    id: "data".into(),
                    include_globs: vec!["db/**".into()],
                    ..ArchDomain::default()
                },
            ],
            ..ArchSpec::default()
        };
        let view = contracts_view_with_context(
            &graph,
            Some(&effects),
            Some(&spec),
            &ContractOptions {
                limit: 200,
                ..ContractOptions::default()
            },
        );
        let a = card(&view, A);
        assert_eq!(a.domain_id.as_deref(), Some("api"));
        assert_eq!(a.caller_count, 0, "测试调用不能污染生产调用");
        assert_eq!(a.test_caller_count, 1, "端点与 handler 的同一测试须去重");
        assert_eq!(a.handler_signatures, vec!["fn a()"]);
        assert!(a.flow.nodes.iter().any(|node| {
            node.role == ContractFlowRole::Handler && node.signature.as_deref() == Some("fn a()")
        }));
        assert_eq!(a.referenced_types[0].label, "Payload");
        assert_eq!(a.effects.writes_tables[0].resource, "orders");
        assert_eq!(a.effects.writes_tables[0].modality, EffectModality::Must);
        assert_eq!(a.effects.emits_events[0].modality, EffectModality::May);
        assert_eq!(
            a.signals.read_method_has_write_effect,
            Some(EffectModality::Must)
        );
        assert!(a.signals.zero_in_repo_callers);
        assert!(!a.signals.no_downstream_effects);
        assert_eq!(a.signals.cross_domain_drift.len(), 1);
        assert_eq!(a.signals.cross_domain_drift[0].source_domain, "api");
        assert_eq!(a.signals.cross_domain_drift[0].target_domain, "data");
        assert_eq!(a.signals.similar_endpoints[0].endpoint_id, B);
        assert_eq!(a.signals.similar_endpoints[0].shared_tables, vec!["orders"]);
        assert_eq!(a.signals.similar_endpoints[0].shared_calls, vec![save]);
        assert_eq!(a.signals.similar_endpoints[0].shared_types.len(), 1);
        assert_eq!(a.signals.similar_endpoints[0].jaccard_bps, 10_000);
        assert!(
            a.flow
                .nodes
                .iter()
                .any(|node| node.role == ContractFlowRole::Service)
        );
        assert!(a.flow.nodes.iter().any(|node| node.id == "table:orders"));
        assert!(
            a.flow
                .nodes
                .iter()
                .any(|node| node.label == "audit" && node.role == ContractFlowRole::Event)
        );
        assert!(
            a.flow
                .edges
                .iter()
                .any(|edge| edge.modality == Some(EffectModality::Must))
        );

        let maybe = card(&view, C);
        assert_eq!(
            maybe.signals.read_method_has_write_effect,
            Some(EffectModality::May)
        );
        assert!(maybe.flow.nodes.iter().any(|node| {
            node.label == "logs" && node.kind == NodeKind::Unknown && node.file.is_empty()
        }));
        let domain = view
            .groups
            .iter()
            .find(|group| group.id == "contract-group:domain:api")
            .expect("业务域分组");
        assert_eq!(domain.summary.total_endpoints, 3);
        assert_eq!(domain.route_files, vec!["src/api.rs"]);
        assert_eq!(domain.tables, vec!["logs", "orders"]);
        assert_eq!(domain.signal_counts.read_write, 3);
        assert_eq!(domain.signal_counts.overlap, 2);
        assert_eq!(domain.signal_counts.cross_domain, 2);
        assert_eq!(domain.signal_counts.dangling, 0);
        assert!(view.group_edges.iter().any(|edge| {
            edge.group_id == "contract-group:domain:api"
                && edge.dst_container_id.as_deref() == Some("container:src")
                && edge.handler_count == 3
        }));
        assert!(
            view.groups
                .iter()
                .all(|group| group.signal_counts.deprecated == 0)
        );
        let without_flow_index = contracts_view_with_context(
            &graph,
            None,
            Some(&spec),
            &ContractOptions {
                limit: 200,
                ..ContractOptions::default()
            },
        );
        let legacy_a = card(&without_flow_index, A);
        assert!(
            !legacy_a.signals.no_downstream_effects,
            "真实写表边不能被旧图误报为空壳"
        );
        assert_eq!(legacy_a.signals.cross_domain_drift.len(), 1);
        assert!(
            legacy_a.effects.writes_tables.is_empty(),
            "模态未知时不编造 Must/May"
        );

        let deprecated = contracts_view_with_context(
            &graph,
            Some(&effects),
            Some(&spec),
            &ContractOptions {
                signal: Some(ContractSignalFilter::Deprecated),
                ..ContractOptions::default()
            },
        );
        assert_eq!(deprecated.total_count, 0, "Phase 1 不得编造废弃标记");

        let read_write = contracts_view_with_context(
            &graph,
            Some(&effects),
            Some(&spec),
            &ContractOptions {
                signal: Some(ContractSignalFilter::ReadWrite),
                ..ContractOptions::default()
            },
        );
        assert_eq!(read_write.total_count, 3);
    }

    #[test]
    fn limit_is_clamped_and_reports_truncated_with_pre_limit_total() {
        let mut graph = fixture();
        // 109 个端点验证：全景分组覆盖完整事实，下钻明细仍受默认 100 预算保护。
        for index in 0..105 {
            let id = format!("endpoint:mcp:tool_{index:02}");
            add_endpoint(
                &mut graph,
                &id,
                "crates/mcp/src/tools.rs",
                100 + index,
                None,
            );
        }
        let clamped_small = contracts_view(
            &graph,
            &ContractOptions {
                limit: 1,
                ..ContractOptions::default()
            },
        );
        assert_eq!(clamped_small.endpoints.len(), MIN_CONTRACT_LIMIT);
        assert_eq!(clamped_small.total_count, 109);
        assert!(clamped_small.truncated);
        assert_eq!(clamped_small.summary.total_endpoints, 109);

        let clamped_large = contracts_view(
            &graph,
            &ContractOptions {
                limit: 10_000,
                ..ContractOptions::default()
            },
        );
        assert_eq!(clamped_large.endpoints.len(), 109);
        assert!(!clamped_large.truncated);
        assert!(clamped_large.endpoints.len() <= MAX_CONTRACT_LIMIT);

        let defaulted = contracts_view(
            &graph,
            &ContractOptions {
                limit: 0,
                group_by: ContractGroupBy::Path,
                ..ContractOptions::default()
            },
        );
        assert_eq!(defaulted.endpoints.len(), 100, "0 落到默认 100");
        assert!(defaulted.truncated);
        assert_eq!(defaulted.total_count, 109);
        assert_eq!(
            defaulted
                .groups
                .iter()
                .map(|group| group.summary.total_endpoints)
                .sum::<usize>(),
            109,
            "全景分组必须覆盖限量前的全部端点"
        );
        let mcp_group = defaulted
            .groups
            .iter()
            .find(|group| group.protocol == Some(ContractProtocol::Mcp))
            .expect("MCP 分组")
            .id
            .clone();
        let drilled = contracts_view(
            &graph,
            &ContractOptions {
                group: Some(mcp_group),
                group_by: ContractGroupBy::Path,
                ..ContractOptions::default()
            },
        );
        assert_eq!(drilled.total_count, 106);
        assert_eq!(drilled.endpoints.len(), 100);
        assert!(drilled.truncated);
        assert!(
            drilled
                .endpoints
                .iter()
                .all(|endpoint| endpoint.protocol == ContractProtocol::Mcp),
            "下钻必须精确过滤组，而不是从全局前 100 条里二次筛选"
        );
        assert_eq!(
            drilled
                .groups
                .iter()
                .map(|group| group.summary.total_endpoints)
                .sum::<usize>(),
            109,
            "下钻响应仍保留完整全景分组供返回"
        );
    }

    #[test]
    fn large_path_prefixes_refine_to_real_resources_without_losing_members() {
        let mut graph = Graph::default();
        for (resource, count) in [("posts", 20), ("users", 18), ("comments", 10)] {
            for index in 0..count {
                add_endpoint(
                    &mut graph,
                    &format!("endpoint:http:GET:/apis/console/{resource}/r{index}"),
                    "crates/api/src/routes.rs",
                    10 + index,
                    None,
                );
            }
        }
        let view = contracts_view(
            &graph,
            &ContractOptions {
                group_by: ContractGroupBy::Path,
                ..ContractOptions::default()
            },
        );
        assert_eq!(view.total_count, 48);
        assert_eq!(view.groups.len(), 3);
        assert!(!view.groups.iter().any(|group| group.prefix == "/apis"));
        for resource in ["posts", "users", "comments"] {
            let prefix = format!("/apis/console/{resource}");
            let group = view
                .groups
                .iter()
                .find(|group| group.prefix == prefix)
                .unwrap_or_else(|| panic!("缺少真实资源分组 {prefix}"));
            let drilled = contracts_view(
                &graph,
                &ContractOptions {
                    group: Some(group.id.clone()),
                    group_by: ContractGroupBy::Path,
                    ..ContractOptions::default()
                },
            );
            assert_eq!(drilled.total_count, group.summary.total_endpoints);
            assert!(
                drilled
                    .endpoints
                    .iter()
                    .all(|endpoint| { endpoint.path.starts_with(&format!("{prefix}/")) })
            );
        }
    }

    #[test]
    fn skips_endpoints_whose_protocol_cannot_be_derived() {
        let mut graph = fixture();
        add_endpoint(
            &mut graph,
            "endpoint:grpc:demo.Api/Ping",
            "p.proto",
            1,
            None,
        );
        add_endpoint(&mut graph, "endpoint:http:GET", "broken.rs", 2, None);
        add_endpoint(&mut graph, "not-an-endpoint", "broken.rs", 3, None);
        let view = contracts_view(&graph, &ContractOptions::default());
        assert_eq!(view.total_count, 4, "派生不出协议的端点一律跳过");
        assert!(
            view.endpoints.iter().all(
                |card| !card.id.starts_with("endpoint:grpc:") && card.id != "endpoint:http:GET"
            )
        );
    }

    #[test]
    fn placeholder_without_any_edge_is_not_reported() {
        let mut graph = fixture();
        add_endpoint(
            &mut graph,
            "endpoint:http:GET:/api/ghost",
            "web/src/api/client.ts",
            90,
            Some(UNRESOLVED_ENDPOINT_SIGNATURE),
        );
        let view = contracts_view(&graph, &ContractOptions::default());
        assert_eq!(view.total_count, 4, "没有边也没有定义的占位节点不展示");
        assert!(
            view.endpoints
                .iter()
                .all(|card| card.id != "endpoint:http:GET:/api/ghost")
        );
    }

    #[test]
    fn hide_tests_filters_contract_parties() {
        let mut graph = fixture();
        let test_caller = add_symbol(&mut graph, "crates/a/tests/it.rs", "probe", 4);
        add_endpoint(
            &mut graph,
            "endpoint:mcp:test_only",
            "crates/a/tests/it.rs",
            9,
            None,
        );
        add_edge(
            &mut graph,
            &test_caller,
            "endpoint:mcp:test_only",
            Relation::CallsEndpoint,
            "crates/a/tests/it.rs",
            5,
        );
        let default_view = contracts_view(&graph, &ContractOptions::default());
        assert!(
            default_view
                .endpoints
                .iter()
                .all(|card| card.id != "endpoint:mcp:test_only")
        );
        let with_tests = contracts_view(
            &graph,
            &ContractOptions {
                filters: FilterOptions {
                    hide_tests: false,
                    relations: vec![Relation::CallsEndpoint, Relation::HandledBy],
                    ..FilterOptions::default()
                },
                ..ContractOptions::default()
            },
        );
        let test_card = with_tests
            .endpoints
            .iter()
            .find(|card| card.id == "endpoint:mcp:test_only")
            .expect("关掉 hide_tests 后测试端点应可见");
        assert_eq!(test_card.health, ContractHealth::DanglingClient);
    }

    #[test]
    fn serializes_to_plan_shaped_json() {
        let view = contracts_view(&fixture(), &ContractOptions::default());
        let value = serde_json::to_value(&view).expect("可序列化");
        for key in [
            "summary",
            "client_groups",
            "server_groups",
            "groups",
            "endpoints",
            "parties",
            "edges",
            "truncated",
            "total_count",
        ] {
            assert!(value.get(key).is_some(), "缺少 {key}");
        }
        assert_eq!(value["summary"]["total_endpoints"], 4);
        assert_eq!(value["endpoints"][0]["protocol"], "http");
        assert_eq!(value["endpoints"][0]["health"], "dangling_client");
        assert_eq!(value["endpoints"][1]["health"], "orphan_server");
        assert_eq!(value["endpoints"][2]["protocol"], "mcp");
        assert_eq!(value["endpoints"][3]["health"], "connected");
        assert_eq!(value["parties"][0]["side"], "client");
        assert_eq!(value["parties"][0]["kind"], "function");
        assert_eq!(value["edges"][0]["relation"], "handled_by");
        assert_eq!(value["edges"][0]["confidence"], "EXTRACTED");
        assert_eq!(value["edges"][1]["relation"], "calls_endpoint");
        // 空 method 不出现:RPC/MCP 卡片不伪造 HTTP 方言。
        assert!(value["endpoints"][1].get("method").is_none());
        assert!(value["endpoints"][2].get("method").is_none());
    }

    #[test]
    fn overlap_filters_ubiquitous_framework_types() {
        let mut graph = Graph::default();
        let app_state = "src/state.rs::AppState";
        let app_error = "src/error.rs::AppError";
        add_typed_node(
            &mut graph,
            app_state,
            "AppState",
            NodeKind::Struct,
            "src/state.rs",
        );
        add_typed_node(
            &mut graph,
            app_error,
            "AppError",
            NodeKind::Struct,
            "src/error.rs",
        );
        let shared_svc = add_symbol(&mut graph, "src/services/orders.rs", "query_orders", 10);
        add_typed_node(
            &mut graph,
            "table:orders",
            "orders",
            NodeKind::DbTable,
            "db/schema.sql",
        );

        for idx in 0..10u32 {
            let file = format!("src/api/r{idx}.rs");
            let ep_id = format!("endpoint:http:GET:/api/r{idx}");
            let h_id = add_symbol(&mut graph, &file, &format!("handler_{idx}"), 11);
            add_endpoint(&mut graph, &ep_id, &file, 10, None);
            add_edge(&mut graph, &ep_id, &h_id, Relation::HandledBy, &file, 10);
            for ty in [app_state, app_error] {
                add_edge(&mut graph, &h_id, ty, Relation::References, &file, 12);
            }
            if idx < 2 {
                add_edge(&mut graph, &h_id, &shared_svc, Relation::Calls, &file, 13);
                add_edge(
                    &mut graph,
                    &h_id,
                    "table:orders",
                    Relation::ReadsTable,
                    &file,
                    14,
                );
            }
        }

        let view = contracts_view(&graph, &ContractOptions::default());
        assert_eq!(view.endpoints.len(), 10);
        for idx in 0..2 {
            let ep = card(&view, &format!("endpoint:http:GET:/api/r{idx}"));
            assert_eq!(
                ep.signals.similar_endpoints.len(),
                1,
                "只有共享业务表/服务的 2 个端点应互判重合"
            );
            assert!(
                !ep.signals.similar_endpoints[0]
                    .shared_types
                    .iter()
                    .any(|ty| ty == app_state || ty == app_error)
            );
        }
        for idx in 2..10 {
            let ep = card(&view, &format!("endpoint:http:GET:/api/r{idx}"));
            assert!(
                ep.signals.similar_endpoints.is_empty(),
                "仅共享全仓通用框架类型 AppState/AppError 不应判为重合"
            );
        }
    }

    #[test]
    fn endpoint_cards_carry_exact_group_ids_across_group_by_modes() {
        let mut graph = Graph::default();
        let h1 = add_symbol(&mut graph, "src/api/orders.rs", "list_orders", 10);
        let h2 = add_symbol(&mut graph, "src/api/users.rs", "list_users", 10);
        add_endpoint(
            &mut graph,
            "endpoint:http:GET:/api/orders",
            "src/api/orders.rs",
            9,
            None,
        );
        add_endpoint(
            &mut graph,
            "endpoint:http:GET:/api/users",
            "src/api/users.rs",
            9,
            None,
        );
        add_edge(
            &mut graph,
            "endpoint:http:GET:/api/orders",
            &h1,
            Relation::HandledBy,
            "src/api/orders.rs",
            9,
        );
        add_edge(
            &mut graph,
            "endpoint:http:GET:/api/users",
            &h2,
            Relation::HandledBy,
            "src/api/users.rs",
            9,
        );
        add_typed_node(
            &mut graph,
            "table:orders",
            "orders",
            NodeKind::DbTable,
            "db/schema.sql",
        );
        add_edge(
            &mut graph,
            &h1,
            "table:orders",
            Relation::ReadsTable,
            "src/api/orders.rs",
            12,
        );

        let spec = ArchSpec {
            domains: vec![ArchDomain {
                id: "orders_domain".to_string(),
                label: "订单域".to_string(),
                include_globs: vec!["src/api/orders.rs".to_string()],
                ..ArchDomain::default()
            }],
            ..ArchSpec::default()
        };

        for group_by in [
            ContractGroupBy::Domain,
            ContractGroupBy::RouteFile,
            ContractGroupBy::Path,
            ContractGroupBy::Table,
        ] {
            let view = contracts_view_with_context(
                &graph,
                None,
                Some(&spec),
                &ContractOptions {
                    group_by,
                    ..ContractOptions::default()
                },
            );
            let group_ids: OrderedSet<&str> = view.groups.iter().map(|g| g.id.as_str()).collect();
            for ep in &view.endpoints {
                assert!(
                    !ep.group_ids.is_empty(),
                    "{group_by:?} 下 {} 的 group_ids 不应为空",
                    ep.id
                );
                for gid in &ep.group_ids {
                    assert!(
                        group_ids.contains(gid.as_str()),
                        "{group_by:?} 下 group_id {gid} 必须在 view.groups 中存在"
                    );
                }
            }
        }
    }

    #[test]
    fn overlap_ignores_different_http_methods_and_constructors() {
        let mut graph = Graph::default();
        let ctor = add_symbol(&mut graph, "src/services/ext.rs", "new", 5);
        add_typed_node(
            &mut graph,
            "table:ext",
            "ext",
            NodeKind::DbTable,
            "db/schema.sql",
        );

        let endpoints = [
            ("endpoint:http:GET:/api/ext", "list_ext"),
            ("endpoint:http:POST:/api/ext", "create_ext"),
            ("endpoint:http:DELETE:/api/ext", "delete_ext"),
            ("endpoint:http:GET:/api/ext/other", "other_ext"),
        ];
        for (idx, (ep_id, h_name)) in endpoints.iter().enumerate() {
            let file = "src/api/ext.rs";
            let h_id = add_symbol(&mut graph, file, h_name, 20 + idx as u32 * 5);
            add_endpoint(&mut graph, ep_id, file, 19 + idx as u32 * 5, None);
            add_edge(&mut graph, ep_id, &h_id, Relation::HandledBy, file, 19);
            add_edge(&mut graph, &h_id, &ctor, Relation::Calls, file, 21);
            if idx < 3 {
                add_edge(
                    &mut graph,
                    &h_id,
                    "table:ext",
                    Relation::WritesTable,
                    file,
                    22,
                );
            }
        }

        let view = contracts_view(&graph, &ContractOptions::default());
        for (ep_id, _) in endpoints {
            let ep = card(&view, ep_id);
            assert!(
                ep.signals.similar_endpoints.is_empty(),
                "{ep_id} 不应与不同 HTTP 动词或仅共享 ::new 构造函数的接口互判重合"
            );
        }
    }

    #[test]
    fn flow_dto_roles_strip_injected_state_and_preserve_type_summaries() {
        let mut graph = Graph::default();
        const EP: &str = "endpoint:http:POST:/api/orders";
        add_endpoint(&mut graph, EP, "src/api/orders.rs", 10, None);
        let handler = add_handler_with_signature(
            &mut graph,
            "src/api/orders.rs",
            "create_order",
            24,
            "pub async fn create_order(State(state): State<AppState>, Extension(auth): Extension<AuthCtx>, Json(req): Json<CreateOrderReq>) -> Result<Json<OrderResp>, AppError>",
        );
        add_edge(
            &mut graph,
            EP,
            &handler,
            Relation::HandledBy,
            "src/api/orders.rs",
            12,
        );

        let app_state = "src/state.rs::AppState";
        let auth_ctx = "src/auth.rs::AuthCtx";
        let req_ty = "src/dto/orders.rs::CreateOrderReq";
        let resp_ty = "src/dto/orders.rs::OrderResp";
        let err_ty = "src/error.rs::AppError";
        add_typed_with_signature(
            &mut graph,
            app_state,
            "AppState",
            NodeKind::Struct,
            "src/state.rs",
            3,
            Some("pool: PgPool"),
        );
        add_typed_with_signature(
            &mut graph,
            auth_ctx,
            "AuthCtx",
            NodeKind::Struct,
            "src/auth.rs",
            4,
            Some("user_id: u64"),
        );
        add_typed_with_signature(
            &mut graph,
            req_ty,
            "CreateOrderReq",
            NodeKind::Struct,
            "src/dto/orders.rs",
            6,
            Some("items: Vec<OrderItem>, note: Option<String>"),
        );
        add_typed_with_signature(
            &mut graph,
            resp_ty,
            "OrderResp",
            NodeKind::Struct,
            "src/dto/orders.rs",
            18,
            Some("id: u64, status: String"),
        );
        add_typed_with_signature(
            &mut graph,
            err_ty,
            "AppError",
            NodeKind::Enum,
            "src/error.rs",
            9,
            Some("Conflict, NotFound"),
        );
        // 真实图里即使有同名包装类型节点，也不能被当作契约 DTO。
        let wrapper_ids = [
            ("src/framework.rs::Json", "Json"),
            ("src/framework.rs::Result", "Result"),
            ("src/framework.rs::State", "State"),
        ];
        for (index, (id, label)) in wrapper_ids.iter().enumerate() {
            add_typed_with_signature(
                &mut graph,
                id,
                label,
                NodeKind::Struct,
                "src/framework.rs",
                30 + index as u32,
                Some("value: T"),
            );
        }
        for target in [
            app_state,
            auth_ctx,
            req_ty,
            resp_ty,
            err_ty,
            wrapper_ids[0].0,
            wrapper_ids[1].0,
            wrapper_ids[2].0,
        ] {
            add_edge(
                &mut graph,
                &handler,
                target,
                Relation::References,
                "src/api/orders.rs",
                25,
            );
        }

        let view = contracts_view(&graph, &ContractOptions::default());
        let card = card(&view, EP);
        assert_eq!(
            card.referenced_types.len(),
            3,
            "注入类型 AppState/AuthCtx 与包装名 Json/Result/State 都必须剔除"
        );
        for excluded in ["AppState", "AuthCtx", "Json", "Result", "State"] {
            assert!(
                card.referenced_types
                    .iter()
                    .all(|item| item.label != excluded),
                "{excluded} 不应留在 referenced_types"
            );
        }
        let by_label: OrderedMap<&str, &ContractTypeRef> = card
            .referenced_types
            .iter()
            .map(|item| (item.label.as_str(), item))
            .collect();
        let req_ref = by_label["CreateOrderReq"];
        assert_eq!(req_ref.role, ContractTypeRole::Request);
        assert_eq!(
            req_ref.summary.as_deref(),
            Some("items: Vec<OrderItem>, note: Option<String>")
        );
        assert_eq!(req_ref.file, "src/dto/orders.rs");
        assert_eq!(req_ref.line, 6);
        let resp_ref = by_label["OrderResp"];
        assert_eq!(resp_ref.role, ContractTypeRole::Response);
        assert_eq!(resp_ref.summary.as_deref(), Some("id: u64, status: String"));
        let err_ref = by_label["AppError"];
        assert_eq!(err_ref.role, ContractTypeRole::Error);
        assert_eq!(err_ref.summary.as_deref(), Some("Conflict, NotFound"));
        assert_eq!(err_ref.kind, NodeKind::Enum);

        let dto_nodes: Vec<&ContractFlowNode> = card
            .flow
            .nodes
            .iter()
            .filter(|node| node.role == ContractFlowRole::Dto)
            .collect();
        assert_eq!(
            dto_nodes
                .iter()
                .map(|node| node.label.as_str())
                .collect::<Vec<_>>(),
            vec!["AppError", "CreateOrderReq", "OrderResp"],
            "flow Dto 节点按角色/标签稳定排序"
        );
        for (label, summary) in [
            (
                "CreateOrderReq",
                "items: Vec<OrderItem>, note: Option<String>",
            ),
            ("OrderResp", "id: u64, status: String"),
            ("AppError", "Conflict, NotFound"),
        ] {
            let node = dto_nodes
                .iter()
                .find(|node| node.label == label)
                .unwrap_or_else(|| panic!("{label} 应在 flow Dto 节点中"));
            assert_eq!(node.signature.as_deref(), Some(summary));
        }
        assert!(card.flow.nodes.iter().all(|node| {
            !matches!(
                node.label.as_str(),
                "AppState" | "AuthCtx" | "Json" | "Result" | "State"
            )
        }));

        let semantic: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| edge.src == EP && edge.relation == Relation::References)
            .collect();
        assert_eq!(
            semantic.len(),
            3,
            "endpoint→DTO 语义边各一条，不重复输出 handler→DTO References"
        );
        for (label, role) in [
            ("CreateOrderReq", ContractTypeRole::Request),
            ("OrderResp", ContractTypeRole::Response),
            ("AppError", ContractTypeRole::Error),
        ] {
            let node = dto_nodes
                .iter()
                .find(|node| node.label == label)
                .expect("dto");
            let edges: Vec<&&ContractFlowEdge> =
                semantic.iter().filter(|edge| edge.dst == node.id).collect();
            assert_eq!(edges.len(), 1, "{label} 单条语义边");
            let edge = edges[0];
            assert_eq!(edge.confidence, Confidence::Extracted);
            assert_eq!(edge.contract_role, Some(role));
            assert_eq!(edge.file.as_deref(), Some("src/api/orders.rs"));
            assert_eq!(edge.line, 24, "语义边定位到定义该类型的 handler 真实行");
            assert_eq!(edge.call_count, 1);
            assert_eq!(
                edge.occurrences,
                vec![ContractFlowOccurrence {
                    file: Some("src/api/orders.rs".into()),
                    line: 24,
                }]
            );
            assert_eq!(edge.effect, None);
            assert_eq!(edge.modality, None);
        }
        assert!(
            card.flow
                .edges
                .iter()
                .all(|edge| !(edge.src == handler && edge.relation == Relation::References)),
            "handler→DTO 引用由 endpoint 语义边统一表达"
        );
        assert!(
            card.flow
                .nodes
                .iter()
                .any(|node| node.id == handler && node.role == ContractFlowRole::Handler),
            "handler 节点必须保留"
        );
        let handled_by: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| {
                edge.src == EP && edge.dst == handler && edge.relation == Relation::HandledBy
            })
            .collect();
        assert_eq!(handled_by.len(), 1);
        assert_eq!(handled_by[0].contract_role, None);
        assert_eq!(handled_by[0].call_count, 1);
        assert_eq!(handled_by[0].line, 12);
    }

    #[test]
    fn flow_expands_nested_has_field_two_hops_with_cycle_guard_and_skips_unresolved() {
        let mut graph = Graph::default();
        const EP: &str = "endpoint:http:GET:/api/orders/{id}";
        add_endpoint(&mut graph, EP, "src/api/orders.rs", 5, None);
        let handler = add_handler_with_signature(
            &mut graph,
            "src/api/orders.rs",
            "get_order",
            9,
            "pub fn get_order(Path(id): Path<u64>) -> Json<OrderDetail>",
        );
        add_edge(
            &mut graph,
            EP,
            &handler,
            Relation::HandledBy,
            "src/api/orders.rs",
            6,
        );

        let root = "src/dto/order.rs::OrderDetail";
        let child = "src/dto/order.rs::OrderLine";
        let alias = "src/dto/order.rs::OrderId";
        let grand = "src/dto/shipping.rs::ShippingStatus";
        let leaf = "src/dto/extra.rs::ThirdHop";
        let placeholder = "src/dto/missing.rs::Missing";
        let trait_node = "src/dto/trait.rs::Displayable";
        add_typed_with_signature(
            &mut graph,
            root,
            "OrderDetail",
            NodeKind::Struct,
            "src/dto/order.rs",
            4,
            Some("line: OrderLine, id: OrderId"),
        );
        add_typed_with_signature(
            &mut graph,
            child,
            "OrderLine",
            NodeKind::Struct,
            "src/dto/order.rs",
            10,
            Some("sku: String, status: ShippingStatus"),
        );
        add_typed_with_signature(
            &mut graph,
            alias,
            "OrderId",
            NodeKind::TypeAlias,
            "src/dto/order.rs",
            20,
            Some("String"),
        );
        add_typed_with_signature(
            &mut graph,
            grand,
            "ShippingStatus",
            NodeKind::Enum,
            "src/dto/shipping.rs",
            3,
            Some("Pending, Shipped"),
        );
        add_typed_with_signature(
            &mut graph,
            leaf,
            "ThirdHop",
            NodeKind::Struct,
            "src/dto/extra.rs",
            2,
            Some("deep: bool"),
        );
        add_typed_with_signature(
            &mut graph,
            placeholder,
            "Missing",
            NodeKind::Struct,
            "src/dto/missing.rs",
            1,
            Some(UNRESOLVED_ENDPOINT_SIGNATURE),
        );
        add_typed_with_signature(
            &mut graph,
            trait_node,
            "Displayable",
            NodeKind::Trait,
            "src/dto/trait.rs",
            1,
            Some("fn fmt(&self)"),
        );
        add_edge(
            &mut graph,
            &handler,
            root,
            Relation::References,
            "src/api/orders.rs",
            9,
        );
        for (src, dst, line) in [
            (root, child, 12u32),
            (root, alias, 13),
            (root, trait_node, 14),
            (child, grand, 30),
            (child, root, 31),
            (child, placeholder, 32),
            (grand, leaf, 50),
        ] {
            add_edge(
                &mut graph,
                src,
                dst,
                Relation::HasField,
                "src/dto/order.rs",
                line,
            );
        }

        let view = contracts_view(&graph, &ContractOptions::default());
        let card = card(&view, EP);
        assert_eq!(card.referenced_types.len(), 1);
        assert_eq!(card.referenced_types[0].label, "OrderDetail");
        assert_eq!(card.referenced_types[0].role, ContractTypeRole::Response);
        assert_eq!(
            card.referenced_types[0].summary.as_deref(),
            Some("line: OrderLine, id: OrderId")
        );

        let dto: OrderedMap<&str, &ContractFlowNode> = card
            .flow
            .nodes
            .iter()
            .filter(|node| node.role == ContractFlowRole::Dto)
            .map(|node| (node.label.as_str(), node))
            .collect();
        assert_eq!(
            dto.keys().copied().collect::<Vec<_>>(),
            vec!["OrderDetail", "OrderId", "OrderLine", "ShippingStatus"],
            "1–2 跳真实 DTO/Enum/TypeAlias 加入 flow；第 3 跳、占位与 Trait 不加入"
        );
        assert!(!dto.contains_key("ThirdHop"));
        assert!(!dto.contains_key("Missing"));
        assert!(!dto.contains_key("Displayable"));
        for (label, signature) in [
            ("OrderDetail", "line: OrderLine, id: OrderId"),
            ("OrderLine", "sku: String, status: ShippingStatus"),
            ("OrderId", "String"),
            ("ShippingStatus", "Pending, Shipped"),
        ] {
            assert_eq!(
                dto[label].signature.as_deref(),
                Some(signature),
                "{label} signature 原样透传"
            );
        }
        assert!(
            dto["ShippingStatus"].kind == NodeKind::Enum
                && dto["OrderId"].kind == NodeKind::TypeAlias
        );

        let has_field = |src: &str, dst: &str| -> Vec<&ContractFlowEdge> {
            card.flow
                .edges
                .iter()
                .filter(|edge| {
                    edge.src == src && edge.dst == dst && edge.relation == Relation::HasField
                })
                .collect()
        };
        let root_child = has_field(root, child);
        assert_eq!(root_child.len(), 1);
        assert_eq!(root_child[0].file.as_deref(), Some("src/dto/order.rs"));
        assert_eq!(root_child[0].line, 12);
        assert_eq!(root_child[0].call_count, 1);
        assert_eq!(
            root_child[0].occurrences,
            vec![ContractFlowOccurrence {
                file: Some("src/dto/order.rs".into()),
                line: 12,
            }]
        );
        assert_eq!(root_child[0].contract_role, None);
        assert_eq!(root_child[0].effect, None);
        assert_eq!(has_field(root, alias).len(), 1);
        assert_eq!(has_field(child, grand).len(), 1);
        assert_eq!(has_field(child, root).len(), 1, "真实环回边保留且 BFS 终止");
        assert!(has_field(grand, leaf).is_empty(), "第 3 跳的边不加入");
        assert!(has_field(root, trait_node).is_empty());
        assert!(has_field(child, placeholder).is_empty());
        let root_semantic: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| {
                edge.src == EP && edge.dst == root && edge.relation == Relation::References
            })
            .collect();
        assert_eq!(root_semantic.len(), 1);
        assert_eq!(
            root_semantic[0].contract_role,
            Some(ContractTypeRole::Response)
        );
        assert!(
            card.flow.edges.iter().all(|edge| !(edge.src == EP
                && edge.relation == Relation::References
                && edge.dst != root)),
            "嵌套 DTO 只经 HasField 连接，不冒充端点直接引用"
        );
    }

    #[test]
    fn flow_aggregates_repeated_edges_and_merges_effects_without_losing_evidence() {
        let mut graph = Graph::default();
        const EP: &str = "endpoint:http:POST:/api/orders";
        add_endpoint(&mut graph, EP, "src/api/orders.rs", 10, None);
        let handler = add_handler_with_signature(
            &mut graph,
            "src/api/orders.rs",
            "create_order",
            20,
            "pub async fn create_order()",
        );
        add_edge(
            &mut graph,
            EP,
            &handler,
            Relation::HandledBy,
            "src/api/orders.rs",
            11,
        );
        let caller = add_symbol(&mut graph, "web/src/client.ts", "submit", 5);
        for line in [31u32, 27, 44] {
            add_edge(
                &mut graph,
                &caller,
                EP,
                Relation::CallsEndpoint,
                "web/src/client.ts",
                line,
            );
        }
        let service = add_symbol(&mut graph, "src/service/orders.rs", "persist", 8);
        for line in [22u32, 18, 25] {
            add_edge(
                &mut graph,
                &handler,
                &service,
                Relation::Calls,
                "src/api/orders.rs",
                line,
            );
        }
        // 同一 (src,dst,relation,file,line) 不同置信度的重复边只算一个触发行。
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: handler.clone(),
            dst: service.clone(),
            relation: Relation::Calls,
            confidence: Confidence::Inferred,
            file: Some("src/api/orders.rs".into()),
            line: 18,
        });

        let table = "table:orders";
        add_typed_with_signature(
            &mut graph,
            table,
            "orders",
            NodeKind::DbTable,
            "db/migrations/001.sql",
            4,
            Some("id bigint PK, user_id bigint FK, total numeric"),
        );
        for line in [40u32, 46] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: handler.clone(),
                dst: table.to_string(),
                relation: Relation::WritesTable,
                confidence: Confidence::Inferred,
                file: Some("src/api/orders.rs".into()),
                line,
            });
        }
        let mut effects = EffectSummaryTable::default();
        insert_effects(
            &mut effects,
            &handler,
            &[
                (EffectKind::DbWrite, "orders", EffectModality::May),
                (EffectKind::DbWrite, "orders", EffectModality::Must),
                (EffectKind::EventEmit, "audit", EffectModality::May),
                (EffectKind::DbWrite, "audit_logs", EffectModality::May),
            ],
        );

        let view = contract_view_with_effects(&graph, &effects);
        let card = card(&view, EP);

        // 同一 key 只输出单条边。
        let keys: OrderedSet<(String, String, &'static str, Option<ContractTypeRole>)> = card
            .flow
            .edges
            .iter()
            .map(|edge| {
                (
                    edge.src.clone(),
                    edge.dst.clone(),
                    edge.relation.as_str(),
                    edge.contract_role,
                )
            })
            .collect();
        assert_eq!(keys.len(), card.flow.edges.len(), "禁止平行重复边");
        assert!(card.flow.edges.iter().all(|edge| edge.call_count >= 1));

        let caller_edges: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| {
                edge.src == caller && edge.dst == EP && edge.relation == Relation::CallsEndpoint
            })
            .collect();
        assert_eq!(caller_edges.len(), 1);
        let caller_edge = caller_edges[0];
        assert_eq!(caller_edge.call_count, 3);
        assert_eq!(
            caller_edge.occurrences,
            vec![
                ContractFlowOccurrence {
                    file: Some("web/src/client.ts".into()),
                    line: 27,
                },
                ContractFlowOccurrence {
                    file: Some("web/src/client.ts".into()),
                    line: 31,
                },
                ContractFlowOccurrence {
                    file: Some("web/src/client.ts".into()),
                    line: 44,
                },
            ]
        );
        assert_eq!(caller_edge.file.as_deref(), Some("web/src/client.ts"));
        assert_eq!(caller_edge.line, 27);
        assert_eq!(caller_edge.contract_role, None);

        let service_edges: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| {
                edge.src == handler && edge.dst == service && edge.relation == Relation::Calls
            })
            .collect();
        assert_eq!(service_edges.len(), 1);
        let service_edge = service_edges[0];
        assert_eq!(service_edge.call_count, 3, "触发行数=去重后的不同行数");
        assert_eq!(
            service_edge
                .occurrences
                .iter()
                .map(|item| item.line)
                .collect::<Vec<_>>(),
            vec![18, 22, 25],
            "occurrences 保留全部真实行且稳定排序去重"
        );
        assert_eq!(service_edge.line, 18);
        assert_eq!(service_edge.file.as_deref(), Some("src/api/orders.rs"));
        assert_eq!(service_edge.confidence, Confidence::Extracted);
        assert!(
            card.flow
                .nodes
                .iter()
                .any(|node| node.id == service && node.role == ContractFlowRole::Service)
        );

        // 真实写表边与 EffectSummary 合并：保留原 file/line/occurrences/confidence，Must 压过 May。
        let write_edges: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| edge.src == handler && edge.dst == table)
            .collect();
        assert_eq!(write_edges.len(), 1);
        let write_edge = write_edges[0];
        assert_eq!(write_edge.relation, Relation::WritesTable);
        assert_eq!(write_edge.call_count, 2);
        assert_eq!(
            write_edge.occurrences,
            vec![
                ContractFlowOccurrence {
                    file: Some("src/api/orders.rs".into()),
                    line: 40,
                },
                ContractFlowOccurrence {
                    file: Some("src/api/orders.rs".into()),
                    line: 46,
                },
            ]
        );
        assert_eq!(write_edge.file.as_deref(), Some("src/api/orders.rs"));
        assert_eq!(write_edge.line, 40);
        assert_eq!(write_edge.confidence, Confidence::Inferred);
        assert_eq!(write_edge.effect, Some(EffectKind::DbWrite));
        assert_eq!(write_edge.modality, Some(EffectModality::Must));
        assert_eq!(write_edge.contract_role, None);
        let table_node = card
            .flow
            .nodes
            .iter()
            .find(|node| node.id == table)
            .expect("表节点");
        assert_eq!(table_node.role, ContractFlowRole::Table);
        assert_eq!(
            table_node.signature.as_deref(),
            Some("id bigint PK, user_id bigint FK, total numeric"),
            "DbTable 已知列摘要必须保留在 flow 节点"
        );

        // 无真实位置的合成 effect 边：call_count 至少 1，occurrences 为空，不伪造位置。
        let event_edge = card
            .flow
            .edges
            .iter()
            .find(|edge| {
                edge.src == handler
                    && edge.relation == Relation::PublishesEvent
                    && edge.effect == Some(EffectKind::EventEmit)
            })
            .expect("合成事件边");
        assert_eq!(event_edge.modality, Some(EffectModality::May));
        assert_eq!(event_edge.call_count, 1);
        assert!(event_edge.occurrences.is_empty());
        assert_eq!(event_edge.file, None);
        assert_eq!(event_edge.line, 0);
        assert!(card.flow.nodes.iter().any(|node| {
            node.label == "audit"
                && node.role == ContractFlowRole::Event
                && node.signature.is_none()
        }));

        // 现有 effect profile / GET 写信号语义不受影响。
        assert_eq!(card.effects.emits_events.len(), 1);
        assert_eq!(card.effects.emits_events[0].modality, EffectModality::May);
    }

    #[test]
    fn flow_virtual_effect_node_id_is_stable_across_same_group_endpoints() {
        let mut graph = Graph::default();
        const EP_A: &str = "endpoint:http:GET:/api/orders";
        const EP_B: &str = "endpoint:http:GET:/api/orders/{id}";
        add_endpoint(&mut graph, EP_A, "src/api/orders.rs", 4, None);
        add_endpoint(&mut graph, EP_B, "src/api/orders.rs", 8, None);
        let handler_a = add_handler_with_signature(
            &mut graph,
            "src/api/orders.rs",
            "list_orders",
            12,
            "pub fn list_orders()",
        );
        let handler_b = add_handler_with_signature(
            &mut graph,
            "src/api/orders.rs",
            "get_order",
            20,
            "pub fn get_order()",
        );
        add_edge(
            &mut graph,
            EP_A,
            &handler_a,
            Relation::HandledBy,
            "src/api/orders.rs",
            5,
        );
        add_edge(
            &mut graph,
            EP_B,
            &handler_b,
            Relation::HandledBy,
            "src/api/orders.rs",
            9,
        );
        let mut effects = EffectSummaryTable::default();
        insert_effects(
            &mut effects,
            &handler_a,
            &[(EffectKind::ExternalRead, "rates-api", EffectModality::May)],
        );
        insert_effects(
            &mut effects,
            &handler_b,
            &[(EffectKind::ExternalRead, "rates-api", EffectModality::May)],
        );
        let view = contract_view_with_effects(&graph, &effects);
        let a = card(&view, EP_A);
        let b = card(&view, EP_B);
        assert!(
            a.group_ids.iter().any(|id| b.group_ids.contains(id)),
            "两个接口应命中同一 L2 分组"
        );
        let node_a = a
            .flow
            .nodes
            .iter()
            .find(|node| node.id.starts_with("effect:"))
            .expect("接口 A 的虚拟副作用节点");
        let node_b = b
            .flow
            .nodes
            .iter()
            .find(|node| node.id.starts_with("effect:"))
            .expect("接口 B 的虚拟副作用节点");
        assert_eq!(node_a.id, "effect:external_read:rates-api");
        assert_eq!(
            node_b.id, node_a.id,
            "同组多接口共享同一虚拟副作用必须得到相同节点 ID"
        );
        assert!(!node_a.id.contains(&handler_a) && !node_a.id.contains(&handler_b));
        assert!(a.flow.edges.iter().any(|edge| {
            edge.src == handler_a
                && edge.dst == node_a.id
                && edge.relation == Relation::CallsEndpoint
        }));
        assert!(b.flow.edges.iter().any(|edge| {
            edge.src == handler_b
                && edge.dst == node_b.id
                && edge.relation == Relation::CallsEndpoint
        }));
        // 模拟 L2 的 node.id 去重：两个接口的 flow 合并后只保留一个虚拟副作用节点。
        let mut l2_nodes: OrderedMap<String, &ContractFlowNode> = OrderedMap::new();
        for node in a.flow.nodes.iter().chain(b.flow.nodes.iter()) {
            if node.id.starts_with("effect:") {
                l2_nodes.entry(node.id.clone()).or_insert(node);
            }
        }
        assert_eq!(l2_nodes.len(), 1);
        assert_eq!(
            l2_nodes.keys().next().map(String::as_str),
            Some(node_a.id.as_str())
        );
    }

    #[test]
    fn flow_projects_only_cross_boundary_effects_with_non_empty_resources() {
        let mut graph = Graph::default();
        const EP: &str = "endpoint:http:POST:/api/checkout";
        add_endpoint(&mut graph, EP, "src/api/checkout.rs", 4, None);
        let handler = add_handler_with_signature(
            &mut graph,
            "src/api/checkout.rs",
            "checkout",
            12,
            "pub fn checkout()",
        );
        add_edge(
            &mut graph,
            EP,
            &handler,
            Relation::HandledBy,
            "src/api/checkout.rs",
            5,
        );
        let mut effects = EffectSummaryTable::default();
        insert_effects(
            &mut effects,
            &handler,
            &[
                (EffectKind::DbRead, "orders", EffectModality::May),
                (EffectKind::DbWrite, "orders", EffectModality::Must),
                (EffectKind::EventEmit, "order.created", EffectModality::May),
                (EffectKind::ExternalRead, "rates-api", EffectModality::May),
                (
                    EffectKind::ExternalWrite,
                    "billing-api",
                    EffectModality::Must,
                ),
                (EffectKind::CacheRead, "session-cache", EffectModality::May),
                (EffectKind::CacheWrite, "rates-cache", EffectModality::Must),
                (
                    EffectKind::CacheInvalidate,
                    "rates-cache",
                    EffectModality::May,
                ),
                (EffectKind::StateMut, "changed", EffectModality::Must),
                (EffectKind::TxBegin, "tx", EffectModality::Must),
                (EffectKind::TxCommit, "", EffectModality::May),
                (EffectKind::TxRollback, "tx", EffectModality::May),
                (EffectKind::TxSavepoint, "", EffectModality::Must),
                (EffectKind::DbWrite, "", EffectModality::May),
                (EffectKind::CacheRead, "   ", EffectModality::May),
                (EffectKind::ExternalWrite, "", EffectModality::May),
            ],
        );
        let view = contract_view_with_effects(&graph, &effects);
        let card = card(&view, EP);
        let effect_nodes: Vec<&ContractFlowNode> = card
            .flow
            .nodes
            .iter()
            .filter(|node| node.id.starts_with("effect:"))
            .collect();
        let mut actual: Vec<&str> = effect_nodes.iter().map(|node| node.id.as_str()).collect();
        actual.sort_unstable();
        assert_eq!(
            actual,
            vec![
                "effect:cache_invalidate:rates-cache",
                "effect:cache_read:session-cache",
                "effect:cache_write:rates-cache",
                "effect:db_read:orders",
                "effect:db_write:orders",
                "effect:event_emit:order.created",
                "effect:external_read:rates-api",
                "effect:external_write:billing-api",
            ]
        );
        assert!(effect_nodes.iter().any(|node| {
            node.id == "effect:cache_read:session-cache" && node.role == ContractFlowRole::Resource
        }));
        assert!(effect_nodes.iter().any(|node| {
            node.id == "effect:external_read:rates-api" && node.role == ContractFlowRole::External
        }));
        assert!(card.flow.edges.iter().all(|edge| {
            !edge.dst.contains("state_mut")
                && !edge.dst.contains("tx_begin")
                && !edge.dst.contains("tx_commit")
                && !edge.dst.contains("tx_rollback")
                && !edge.dst.contains("tx_savepoint")
        }));
        assert!(card.flow.nodes.iter().all(|node| {
            let label = node.label.trim();
            !label.is_empty()
                && !matches!(
                    label,
                    "changed" | "tx" | "tx_savepoint:" | "state_mut:changed"
                )
        }));
        assert!(card.flow.nodes.iter().all(|node| node.label != "   "
            && node.role != ContractFlowRole::Resource
            || node.id == "effect:cache_read:session-cache"
            || node.id == "effect:cache_write:rates-cache"
            || node.id == "effect:cache_invalidate:rates-cache"));
    }

    #[test]
    fn read_method_write_signal_requires_an_escaping_state_scope() {
        let mut graph = Graph::default();
        const EP: &str = "endpoint:http:GET:/api/view/x";
        add_endpoint(&mut graph, EP, "src/api/view.rs", 4, None);
        let handler =
            add_handler_with_signature(&mut graph, "src/api/view.rs", "view", 12, "pub fn view()");
        add_edge(
            &mut graph,
            EP,
            &handler,
            Relation::HandledBy,
            "src/api/view.rs",
            5,
        );

        for (scope, modality, expected) in [
            (StateScope::Param, EffectModality::Must, None),
            (StateScope::ReqContext, EffectModality::Must, None),
            (StateScope::Unknown, EffectModality::Must, None),
            (
                StateScope::SelfField,
                EffectModality::Must,
                Some(EffectModality::Must),
            ),
            (
                StateScope::GlobalStatic,
                EffectModality::May,
                Some(EffectModality::May),
            ),
            (
                StateScope::Session,
                EffectModality::Must,
                Some(EffectModality::Must),
            ),
        ] {
            let mut effects = EffectSummaryTable::default();
            insert_scoped_effects(
                &mut effects,
                &handler,
                &[(EffectKind::StateMut, scope, "changed", modality)],
            );
            let view = contract_view_with_effects(&graph, &effects);
            assert_eq!(
                card(&view, EP).signals.read_method_has_write_effect,
                expected,
                "scope={scope:?} modality={modality:?}"
            );
        }

        // 同名资源也不能把局部 Must 与逃逸 May 合并成一条：信号必须是 May。
        let mut effects = EffectSummaryTable::default();
        insert_scoped_effects(
            &mut effects,
            &handler,
            &[
                (
                    EffectKind::StateMut,
                    StateScope::Param,
                    "changed",
                    EffectModality::Must,
                ),
                (
                    EffectKind::StateMut,
                    StateScope::GlobalStatic,
                    "changed",
                    EffectModality::May,
                ),
            ],
        );
        let view = contract_view_with_effects(&graph, &effects);
        assert_eq!(
            card(&view, EP).signals.read_method_has_write_effect,
            Some(EffectModality::May)
        );

        let mut effects = EffectSummaryTable::default();
        insert_scoped_effects(
            &mut effects,
            &handler,
            &[(
                EffectKind::DbWrite,
                StateScope::Unknown,
                "orders",
                EffectModality::Must,
            )],
        );
        let view = contract_view_with_effects(&graph, &effects);
        assert_eq!(
            card(&view, EP).signals.read_method_has_write_effect,
            Some(EffectModality::Must)
        );
    }

    fn contract_view_with_effects(graph: &Graph, effects: &EffectSummaryTable) -> ContractsView {
        contracts_view_with_context(graph, Some(effects), None, &ContractOptions::default())
    }

    #[test]
    fn flow_filters_constructor_noise_but_keeps_core_services() {
        let mut graph = Graph::default();
        const EP: &str = "endpoint:http:GET:/api/view/x";
        add_endpoint(&mut graph, EP, "src/api/view.rs", 4, None);
        let handler = add_handler_with_signature(
            &mut graph,
            "src/api/view.rs",
            "list_x",
            10,
            "pub fn list_x()",
        );
        add_edge(
            &mut graph,
            EP,
            &handler,
            Relation::HandledBy,
            "src/api/view.rs",
            5,
        );
        let new_fn = add_symbol(&mut graph, "src/service/a.rs", "new", 3);
        let default_fn = add_symbol(&mut graph, "src/service/b.rs", "default", 7);
        let label_new = "src/factory.rs::make_one";
        add_typed_with_signature(
            &mut graph,
            label_new,
            "new",
            NodeKind::Function,
            "src/factory.rs",
            9,
            Some("fn make_one() -> Self"),
        );
        let core = add_symbol(&mut graph, "src/service/core.rs", "load_records", 20);
        for (target, line) in [
            (&new_fn, 30u32),
            (&default_fn, 31),
            (&label_new.to_string(), 32),
        ] {
            add_edge(
                &mut graph,
                &handler,
                target,
                Relation::Calls,
                "src/api/view.rs",
                line,
            );
        }
        for line in [35u32, 37] {
            add_edge(
                &mut graph,
                &handler,
                &core,
                Relation::Calls,
                "src/api/view.rs",
                line,
            );
        }

        let view = contracts_view(&graph, &ContractOptions::default());
        let card = card(&view, EP);
        for noise in [new_fn.as_str(), default_fn.as_str(), label_new] {
            assert!(
                card.flow.nodes.iter().all(|node| node.id != noise),
                "构造函数噪音 {noise} 不应进入 flow"
            );
            assert!(
                card.flow.edges.iter().all(|edge| edge.dst != noise),
                "构造函数噪音 {noise} 不应有 flow 边"
            );
        }
        let service_nodes: Vec<&ContractFlowNode> = card
            .flow
            .nodes
            .iter()
            .filter(|node| node.role == ContractFlowRole::Service)
            .collect();
        assert_eq!(service_nodes.len(), 1);
        assert_eq!(service_nodes[0].id, core);
        assert_eq!(
            service_nodes[0].signature.as_deref(),
            Some("fn load_records()")
        );
        let core_edges: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| {
                edge.src == handler && edge.dst == core && edge.relation == Relation::Calls
            })
            .collect();
        assert_eq!(core_edges.len(), 1);
        assert_eq!(core_edges[0].call_count, 2);
        assert_eq!(
            core_edges[0]
                .occurrences
                .iter()
                .map(|item| item.line)
                .collect::<Vec<_>>(),
            vec![35, 37]
        );
    }

    fn shared_roles_fixture(response_first: bool) -> Graph {
        let mut graph = Graph::default();
        const EP: &str = "endpoint:http:POST:/api/shared";
        add_endpoint(&mut graph, EP, "src/api/shared.rs", 5, None);
        let (a_sig, b_sig) = if response_first {
            (
                "pub async fn a_create() -> Result<Json<SharedDto>, AppError>",
                "pub async fn b_fetch(Json(req): Json<SharedDto>) -> Json<SharedResp>",
            )
        } else {
            (
                "pub async fn a_create(Json(req): Json<SharedDto>) -> Json<SharedResp>",
                "pub async fn b_fetch() -> Result<Json<SharedDto>, AppError>",
            )
        };
        let h_a =
            add_handler_with_signature(&mut graph, "src/api/shared.rs", "a_handler", 10, a_sig);
        let h_b =
            add_handler_with_signature(&mut graph, "src/api/shared.rs", "b_handler", 20, b_sig);
        add_edge(
            &mut graph,
            EP,
            &h_a,
            Relation::HandledBy,
            "src/api/shared.rs",
            6,
        );
        add_edge(
            &mut graph,
            EP,
            &h_b,
            Relation::HandledBy,
            "src/api/shared.rs",
            7,
        );
        let shared = "src/dto.rs::SharedDto";
        let resp = "src/dto.rs::SharedResp";
        let err = "src/error.rs::AppError";
        let only_ref = "src/model.rs::OnlyReferenced";
        let no_context = "src/model.rs::NoContextError";
        add_typed_with_signature(
            &mut graph,
            shared,
            "SharedDto",
            NodeKind::Struct,
            "src/dto.rs",
            3,
            Some("value: String"),
        );
        add_typed_with_signature(
            &mut graph,
            resp,
            "SharedResp",
            NodeKind::Struct,
            "src/dto.rs",
            8,
            Some("ok: bool"),
        );
        add_typed_with_signature(
            &mut graph,
            err,
            "AppError",
            NodeKind::Enum,
            "src/error.rs",
            2,
            Some("Internal"),
        );
        add_typed_with_signature(
            &mut graph,
            only_ref,
            "OnlyReferenced",
            NodeKind::Struct,
            "src/model.rs",
            4,
            Some("raw: bool"),
        );
        add_typed_with_signature(
            &mut graph,
            no_context,
            "NoContextError",
            NodeKind::Enum,
            "src/model.rs",
            9,
            Some("Code"),
        );
        for target in [shared, resp, err, only_ref] {
            add_edge(
                &mut graph,
                &h_a,
                target,
                Relation::References,
                "src/api/shared.rs",
                12,
            );
        }
        for target in [shared, err] {
            add_edge(
                &mut graph,
                &h_b,
                target,
                Relation::References,
                "src/api/shared.rs",
                22,
            );
        }
        let h_c = add_handler_with_signature(
            &mut graph,
            "src/api/shared.rs",
            "c_handler",
            30,
            "pub fn c_handler()",
        );
        add_edge(
            &mut graph,
            EP,
            &h_c,
            Relation::HandledBy,
            "src/api/shared.rs",
            8,
        );
        add_edge(
            &mut graph,
            &h_c,
            no_context,
            Relation::References,
            "src/api/shared.rs",
            32,
        );
        graph
    }

    #[test]
    fn multi_handler_roles_are_deterministic_and_signatureless_refs_stay_reference() {
        for response_first in [false, true] {
            let graph = shared_roles_fixture(response_first);
            let view = contracts_view(&graph, &ContractOptions::default());
            let card = card(&view, "endpoint:http:POST:/api/shared");
            let by_label: OrderedMap<&str, &ContractTypeRef> = card
                .referenced_types
                .iter()
                .map(|item| (item.label.as_str(), item))
                .collect();
            // Request + Response 两个 handler → 确定性取 Response（Error > Response > Request > Reference）。
            assert_eq!(
                by_label["SharedDto"].role,
                ContractTypeRole::Response,
                "response_first={response_first}"
            );
            assert_eq!(by_label["SharedResp"].role, ContractTypeRole::Response);
            assert_eq!(by_label["AppError"].role, ContractTypeRole::Error);
            assert_eq!(by_label["OnlyReferenced"].role, ContractTypeRole::Reference);
            assert_eq!(
                by_label["NoContextError"].role,
                ContractTypeRole::Reference,
                "名字以 Error 结尾但没有签名错误位置，不能猜 error"
            );
            assert_eq!(
                by_label["SharedDto"].summary.as_deref(),
                Some("value: String")
            );
            assert_eq!(by_label["NoContextError"].summary.as_deref(), Some("Code"));

            let dto_roles: OrderedMap<&str, Option<ContractTypeRole>> = card
                .flow
                .edges
                .iter()
                .filter(|edge| {
                    edge.src == "endpoint:http:POST:/api/shared"
                        && edge.relation == Relation::References
                })
                .filter_map(|edge| {
                    let node = card.flow.nodes.iter().find(|node| node.id == edge.dst)?;
                    Some((node.label.as_str(), edge.contract_role))
                })
                .collect();
            assert_eq!(dto_roles["SharedDto"], Some(ContractTypeRole::Response));
            assert_eq!(
                dto_roles["OnlyReferenced"],
                Some(ContractTypeRole::Reference)
            );
            assert_eq!(
                dto_roles["NoContextError"],
                Some(ContractTypeRole::Reference)
            );
            assert_eq!(dto_roles["AppError"], Some(ContractTypeRole::Error));
        }
    }

    #[test]
    fn flow_includes_real_test_callers_without_polluting_production_counts() {
        let mut graph = Graph::default();
        const EP: &str = "endpoint:http:GET:/api/items";
        add_endpoint(&mut graph, EP, "src/api/items.rs", 10, None);
        let handler = add_handler_with_signature(
            &mut graph,
            "src/api/items.rs",
            "list_items",
            15,
            "pub fn list_items()",
        );
        add_edge(
            &mut graph,
            EP,
            &handler,
            Relation::HandledBy,
            "src/api/items.rs",
            11,
        );
        let prod_caller = add_symbol(&mut graph, "web/src/items.ts", "loadItems", 8);
        add_edge(
            &mut graph,
            &prod_caller,
            EP,
            Relation::CallsEndpoint,
            "web/src/items.ts",
            12,
        );
        let test_a = add_symbol(&mut graph, "tests/items_test.rs", "test_list", 5);
        let test_b = add_symbol(&mut graph, "tests/items_test.rs", "test_more", 31);
        let orphan_test = add_symbol(&mut graph, "tests/items_test.rs", "test_other", 50);
        let unrelated = add_symbol(&mut graph, "src/service/items.rs", "helper", 4);
        let mut add_test_edge = |src: &str, dst: &str, relation: Relation, line: u32| {
            graph.add_edge(Edge {
                scope: EdgeScope::Test,
                provenance: Default::default(),
                src: src.to_string(),
                dst: dst.to_string(),
                relation,
                confidence: Confidence::Extracted,
                file: Some("tests/items_test.rs".into()),
                line,
            });
        };
        // test_list 同时有 calls_endpoint 与到 handler 的 Calls，且 handler 有两行真实调用。
        add_test_edge(&test_a, EP, Relation::CallsEndpoint, 20);
        add_test_edge(&test_a, &handler, Relation::Calls, 24);
        add_test_edge(&test_a, &handler, Relation::Calls, 18);
        // test_more 只覆盖 handler 与端点各一处。
        add_test_edge(&test_b, EP, Relation::CallsEndpoint, 38);
        add_test_edge(&test_b, &handler, Relation::Calls, 40);
        // 未连向本端点/handler 的测试调用不进入本接口 flow。
        add_test_edge(&orphan_test, &unrelated, Relation::Calls, 52);
        drop(add_test_edge);
        // 源节点缺失的悬空测试边没有真实节点，不能伪造 Caller 节点。
        graph.add_edge(Edge {
            scope: EdgeScope::Test,
            provenance: Default::default(),
            src: "tests/ghost.rs::missing".into(),
            dst: EP.into(),
            relation: Relation::CallsEndpoint,
            confidence: Confidence::Extracted,
            file: Some("tests/ghost.rs".into()),
            line: 60,
        });

        let view = contracts_view(&graph, &ContractOptions::default());
        let card = card(&view, EP);
        assert_eq!(card.caller_count, 1, "测试调用不得增加生产 caller_count");
        assert_eq!(card.test_caller_count, 2, "test_list/test_more 去重计数");
        assert!(card.referenced_types.is_empty());
        assert!(card.signals.similar_endpoints.is_empty());

        let by_id: OrderedMap<&str, &ContractFlowNode> = card
            .flow
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node))
            .collect();
        let prod_node = by_id[prod_caller.as_str()];
        assert_eq!(prod_node.role, ContractFlowRole::Caller);
        assert!(!prod_node.is_test, "生产 Caller 仍 is_test=false");
        assert_eq!(prod_node.file, "web/src/items.ts");
        assert_eq!(prod_node.line, 8);
        assert_eq!(prod_node.signature.as_deref(), Some("fn loadItems()"));

        for (test_id, label, line) in [
            (test_a.as_str(), "test_list", 5u32),
            (test_b.as_str(), "test_more", 31),
        ] {
            let node = by_id[test_id];
            assert_eq!(node.role, ContractFlowRole::Caller);
            assert!(node.is_test, "{label} 是真实测试引用 Caller");
            assert_eq!(node.label, label);
            assert_eq!(node.file, "tests/items_test.rs");
            assert_eq!(node.line, line);
            let expected_signature = format!("fn {label}()");
            assert_eq!(node.signature.as_deref(), Some(expected_signature.as_str()));
        }
        let test_nodes: Vec<&str> = card
            .flow
            .nodes
            .iter()
            .filter(|node| node.is_test)
            .map(|node| node.id.as_str())
            .collect();
        assert_eq!(
            test_nodes,
            vec![test_a.as_str(), test_b.as_str()],
            "只有真实指向本端点/handler 的测试引用者进入 flow"
        );
        assert!(card.flow.nodes.iter().all(|node| {
            node.is_test || node.role != ContractFlowRole::Caller || node.id == prod_caller
        }));
        assert!(card.flow.nodes.iter().all(|node| {
            node.is_test
                || matches!(
                    node.role,
                    ContractFlowRole::Endpoint
                        | ContractFlowRole::Handler
                        | ContractFlowRole::Caller
                )
        }));
        assert!(
            card.flow
                .nodes
                .iter()
                .all(|node| node.id != orphan_test && !node.id.contains("ghost"))
        );

        // 生产调用边仍真实保留。
        let prod_edges: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| edge.src == prod_caller && edge.dst == EP)
            .collect();
        assert_eq!(prod_edges.len(), 1);
        assert_eq!(prod_edges[0].relation, Relation::CallsEndpoint);
        assert_eq!(prod_edges[0].file.as_deref(), Some("web/src/items.ts"));
        assert_eq!(prod_edges[0].line, 12);
        assert_eq!(prod_edges[0].call_count, 1);
        assert_eq!(prod_edges[0].contract_role, None);

        // 测试→端点：保留真实 calls_endpoint 行。
        let test_endpoint_edges: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| {
                (edge.src == test_a || edge.src == test_b)
                    && edge.dst == EP
                    && edge.relation == Relation::CallsEndpoint
            })
            .collect();
        assert_eq!(test_endpoint_edges.len(), 2);
        let edge_a = test_endpoint_edges
            .iter()
            .find(|edge| edge.src == test_a)
            .expect("test_list→端点边");
        assert_eq!(edge_a.file.as_deref(), Some("tests/items_test.rs"));
        assert_eq!(edge_a.line, 20);
        assert_eq!(edge_a.call_count, 1);
        assert_eq!(
            edge_a.occurrences,
            vec![ContractFlowOccurrence {
                file: Some("tests/items_test.rs".into()),
                line: 20,
            }]
        );
        assert_eq!(edge_a.effect, None);
        assert_eq!(edge_a.modality, None);
        assert_eq!(edge_a.contract_role, None);
        let edge_b = test_endpoint_edges
            .iter()
            .find(|edge| edge.src == test_b)
            .expect("test_more→端点边");
        assert_eq!(edge_b.line, 38);
        assert_eq!(edge_b.call_count, 1);

        // 测试→handler：保留真实 dst=handler，不伪造成端点；同调用者多行聚合为单边。
        let test_handler_edges: Vec<&ContractFlowEdge> = card
            .flow
            .edges
            .iter()
            .filter(|edge| {
                (edge.src == test_a || edge.src == test_b)
                    && edge.dst == handler
                    && edge.relation == Relation::Calls
            })
            .collect();
        assert_eq!(test_handler_edges.len(), 2);
        let edge_a_handler = test_handler_edges
            .iter()
            .find(|edge| edge.src == test_a)
            .expect("test_list→handler边");
        assert_eq!(edge_a_handler.file.as_deref(), Some("tests/items_test.rs"));
        assert_eq!(edge_a_handler.line, 18);
        assert_eq!(edge_a_handler.call_count, 2);
        assert_eq!(
            edge_a_handler
                .occurrences
                .iter()
                .map(|item| item.line)
                .collect::<Vec<_>>(),
            vec![18, 24]
        );
        let edge_b_handler = test_handler_edges
            .iter()
            .find(|edge| edge.src == test_b)
            .expect("test_more→handler边");
        assert_eq!(edge_b_handler.line, 40);
        assert_eq!(edge_b_handler.call_count, 1);
        assert!(
            card.flow.edges.iter().all(|edge| !(edge.src == test_a
                && edge.dst == EP
                && edge.relation == Relation::Calls)),
            "不得把测试→handler 改写成测试→endpoint"
        );
        assert!(
            card.flow
                .edges
                .iter()
                .all(|edge| { edge.src != orphan_test && edge.src != "tests/ghost.rs::missing" })
        );
    }

    #[test]
    fn flow_has_no_test_caller_nodes_without_test_references() {
        let graph = fixture();
        let view = contracts_view(&graph, &ContractOptions::default());
        let connected = card(&view, CONNECTED);
        assert_eq!(connected.test_caller_count, 0);
        assert!(connected.flow.nodes.iter().all(|node| !node.is_test));
        let caller = connected
            .flow
            .nodes
            .iter()
            .find(|node| node.role == ContractFlowRole::Caller)
            .expect("生产调用方仍在");
        assert!(!caller.is_test);
        assert_eq!(caller.id, "web/src/api/client.ts::arch");
        assert!(connected.flow.nodes.iter().all(|node| {
            node.role != ContractFlowRole::Caller || node.id == "web/src/api/client.ts::arch"
        }));
    }

    #[test]
    fn router_assembly_return_does_not_create_response_dto_or_expand_has_field() {
        for signature in [
            "pub fn router() -> Router<AppState>",
            "pub fn router() -> axum::Router<AppState>",
            "pub fn router() -> utoipa_router::Router<AppState>",
            "pub fn router() -> UtoipaRouter<AppState>",
        ] {
            let mut graph = Graph::default();
            const EP: &str = "endpoint:http:GET:/api/docs";
            add_endpoint(&mut graph, EP, "src/api/docs.rs", 12, None);
            let handler =
                add_handler_with_signature(&mut graph, "src/api/docs.rs", "router", 40, signature);
            add_edge(
                &mut graph,
                EP,
                &handler,
                Relation::HandledBy,
                "src/api/docs.rs",
                13,
            );

            let router_id = "src/framework.rs::Router";
            let app_state = "src/state.rs::AppState";
            let app_config = "src/config.rs::AppConfig";
            let audit_entry = "src/audit.rs::AuditEntry";
            let rate_limiter = "src/ratelimit.rs::RateLimiter";
            let theme_service = "src/theme.rs::ThemeService";
            for (id, label, file, line, summary) in [
                (router_id, "Router", "src/framework.rs", 1, "state: S"),
                (
                    app_state,
                    "AppState",
                    "src/state.rs",
                    5,
                    "config: AppConfig, audit: AuditEntry",
                ),
                (
                    app_config,
                    "AppConfig",
                    "src/config.rs",
                    3,
                    "docs_title: String",
                ),
                (
                    audit_entry,
                    "AuditEntry",
                    "src/audit.rs",
                    4,
                    "actor: String",
                ),
                (
                    rate_limiter,
                    "RateLimiter",
                    "src/ratelimit.rs",
                    6,
                    "limit: u32",
                ),
                (
                    theme_service,
                    "ThemeService",
                    "src/theme.rs",
                    7,
                    "theme: String",
                ),
            ] {
                add_typed_with_signature(
                    &mut graph,
                    id,
                    label,
                    NodeKind::Struct,
                    file,
                    line,
                    Some(summary),
                );
            }
            // 真实 Rust 索引会为签名里的 Router 与 AppState 都留下 References。
            for target in [router_id, app_state] {
                add_edge(
                    &mut graph,
                    &handler,
                    target,
                    Relation::References,
                    "src/api/docs.rs",
                    40,
                );
            }
            // 即使图内存在从 Router/AppState 出发的 HasField，也不得以 Router 为根展开。
            for (src, dst, line) in [
                (router_id, app_state, 2u32),
                (app_state, app_config, 6),
                (app_state, audit_entry, 7),
                (app_state, rate_limiter, 8),
                (app_state, theme_service, 9),
            ] {
                add_edge(
                    &mut graph,
                    src,
                    dst,
                    Relation::HasField,
                    "src/state.rs",
                    line,
                );
            }

            let view = contracts_view(&graph, &ContractOptions::default());
            let card = card(&view, EP);
            assert!(
                card.referenced_types.is_empty(),
                "{signature}: Router/AppState 无真实契约角色时不能留在 referenced_types: {:?}",
                card.referenced_types
                    .iter()
                    .map(|item| (item.label.as_str(), item.role))
                    .collect::<Vec<_>>()
            );
            assert_eq!(card.handler_signatures, vec![signature]);
            assert!(
                card.flow
                    .nodes
                    .iter()
                    .all(|node| node.role != ContractFlowRole::Dto),
                "{signature}: Router 返回不得产生 DTO 节点"
            );
            let excluded_ids = [
                router_id,
                app_state,
                app_config,
                audit_entry,
                rate_limiter,
                theme_service,
            ];
            for excluded in excluded_ids {
                assert!(
                    card.flow.nodes.iter().all(|node| node.id != excluded),
                    "{signature}: {excluded} 不应进入 flow"
                );
                assert!(
                    card.flow.edges.iter().all(|edge| {
                        edge.src != excluded
                            && edge.dst != excluded
                            && edge.relation != Relation::HasField
                    }),
                    "{signature}: 不得从 Router 根展开 HasField 或保留其边"
                );
            }
            assert!(
                card.flow.nodes.iter().any(|node| node.id == handler
                    && node.role == ContractFlowRole::Handler
                    && !node.is_test),
                "{signature}: handler 节点必须保留"
            );
            assert!(card.flow.edges.iter().any(|edge| {
                edge.src == EP
                    && edge.dst == handler
                    && edge.relation == Relation::HandledBy
                    && edge.call_count == 1
                    && edge.contract_role.is_none()
            }));
            assert!(!card.deprecated);
        }
    }
}
