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
use karta_index::extract::{
    ENDPOINT_ID_PREFIX, UNRESOLVED_ENDPOINT_SIGNATURE, endpoint_label_from_id,
};
use karta_model::filter::FilterOptions;
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeId, NodeKind, Relation};
use karta_model::hierarchy::{group_of, label_of_group};

/// 端点数量的默认预算。
pub const DEFAULT_CONTRACT_LIMIT: usize = 100;
/// 端点数量预算的下界。
pub const MIN_CONTRACT_LIMIT: usize = 10;
/// 端点数量预算的上界。
pub const MAX_CONTRACT_LIMIT: usize = 200;
/// 单次投影输出的契约边上限(防御性预算,正常仓库远达不到)。
pub const MAX_CONTRACT_EDGES: usize = 4_000;

/// 连线的一侧:发起调用的端,还是处理请求的端。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractSide {
    /// 调用方(`calls_endpoint` 的起点)。
    Client,
    /// 处理方(`handled_by` 的终点)。
    Server,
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
    /// 最多返回端点数(10..=200,默认 100)。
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
    /// 端点卡片(已限量,按协议/路径/ID 稳定排序)。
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
    // 协议(HTTP→RPC→MCP)+ 路径 + ID:截断时先丢什么完全可复现。
    selected.sort_by(|left, right| {
        candidates[left]
            .protocol
            .cmp(&candidates[right].protocol)
            .then_with(|| candidates[left].path.cmp(&candidates[right].path))
            .then_with(|| left.cmp(right))
    });

    // summary/total_count 用「过滤后、限量前」口径:健康汇总与可见端点集合永远自洽。
    let total_count = selected.len();
    let summary = summarize(&selected, &candidates);
    selected.truncate(limit);

    let mut endpoints: Vec<ContractEndpointCard> = Vec::with_capacity(selected.len());
    let mut edges: Vec<ContractEdge> = Vec::new();
    for id in &selected {
        let Some(candidate) = candidates.get(id) else {
            continue;
        };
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
    use karta_model::graph::{Confidence, Graph};

    fn add_endpoint(graph: &mut Graph, id: &str, file: &str, line: u32, signature: Option<&str>) {
        graph.add_node(Node {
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
        // 协议序(HTTP→RPC→MCP)+ 路径序:`/api/missing` 排在 `/api/view/arch` 前。
        assert_eq!(
            ids,
            vec![DANGLING, CONNECTED, RPC, ORPHAN],
            "端点排序必须确定"
        );
        let health: Vec<ContractHealth> = view.endpoints.iter().map(|card| card.health).collect();
        assert_eq!(
            health,
            vec![
                ContractHealth::DanglingClient,
                ContractHealth::Connected,
                ContractHealth::OrphanServer,
                ContractHealth::OrphanServer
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
    fn limit_is_clamped_and_reports_truncated_with_pre_limit_total() {
        let mut graph = fixture();
        for index in 0..30 {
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
        assert_eq!(clamped_small.total_count, 34);
        assert!(clamped_small.truncated);
        assert_eq!(clamped_small.summary.total_endpoints, 34);

        let clamped_large = contracts_view(
            &graph,
            &ContractOptions {
                limit: 10_000,
                ..ContractOptions::default()
            },
        );
        assert_eq!(clamped_large.endpoints.len(), 34);
        assert!(!clamped_large.truncated);
        assert!(clamped_large.endpoints.len() <= MAX_CONTRACT_LIMIT);

        let defaulted = contracts_view(
            &graph,
            &ContractOptions {
                limit: 0,
                ..ContractOptions::default()
            },
        );
        assert_eq!(defaulted.endpoints.len(), 34, "0 落到默认 100");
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
        assert_eq!(value["endpoints"][1]["health"], "connected");
        assert_eq!(value["endpoints"][3]["protocol"], "mcp");
        assert_eq!(value["parties"][0]["side"], "client");
        assert_eq!(value["parties"][0]["kind"], "function");
        assert_eq!(value["edges"][0]["relation"], "handled_by");
        assert_eq!(value["edges"][0]["confidence"], "EXTRACTED");
        assert_eq!(value["edges"][1]["relation"], "calls_endpoint");
        // 空 method 不出现:RPC/MCP 卡片不伪造 HTTP 方言。
        assert!(value["endpoints"][2].get("method").is_none());
        assert!(value["endpoints"][3].get("method").is_none());
    }
}
