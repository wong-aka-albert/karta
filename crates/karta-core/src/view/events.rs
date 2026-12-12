//! 异步事件流图:发布方 → 事件通道 → 消费方的三列投影。
//!
//! 本文件包含:
//! - [`EventBroker`] —协议家族(`kafka`/`amqp`/`nats`/`redis`/`bus`);
//! - [`EventChannelHealth`] —通道健康三态;
//! - [`EventsOptions`]/[`EventsView`] 及卡片/容器/参与方类型;
//! - [`events_view`] —纯计算投影:先过滤、再确定性排序、最后限量。
//!
//! 语义口径(与 `docs/business-views-phase3-plan.md` §3.3 一致):
//! - 通道身份只来自规范 ID `event:<broker>:<topic>`,协议家族与 topic 都从 ID 精确派生;
//! - 健康态只看真实边:有发布方且有消费方 = [`EventChannelHealth::Connected`];只有发布方
//!   = [`EventChannelHealth::Unconsumed`];只有消费方(外部上游或遗留订阅)=
//!   [`EventChannelHealth::OrphanConsumer`]。两侧都没有真实边的占位通道没有可核实事实,
//!   不进结果(数量写进 `hints`,不伪造状态);
//! - `summary`/`total_count` 是「过滤后、限量前」口径,`truncated` 表示输出被预算截断;
//! - `parties` 只包含真正落在输出边上的节点,`publisher_groups`/`consumer_groups` 由这些
//!   边按 [`group_of`] 聚合;
//! - 默认过滤只保留两条事件关系:事件图不该因为别的视图改了共享过滤口径而变形。

use serde::{Deserialize, Serialize};

use crate::extract::{EVENT_ID_PREFIX, event_label_from_id, event_topic_from_id};
use crate::graph::{Confidence, Edge, Graph, NodeId, NodeKind, Relation};
use crate::ordered::{OrderedMap, OrderedSet};

use super::{FilterOptions, canonical_graph, group_of, label_of_group};

/// 通道数量的默认预算。
pub const DEFAULT_EVENT_LIMIT: usize = 100;
/// 通道数量预算的下界。
pub const MIN_EVENT_LIMIT: usize = 10;
/// 通道数量预算的上界。
pub const MAX_EVENT_LIMIT: usize = 200;
/// 单次投影输出的边上限(防御性预算,正常仓库远达不到)。
pub const MAX_EVENT_EDGES: usize = 4_000;

/// 协议家族。`<broker>` 段只允许这五个值,SDK 名不进 ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventBroker {
    /// Kafka(`rdkafka`/`kafkajs`/`confluent_kafka`/Sarama/Spring)。
    Kafka,
    /// RabbitMQ(AMQP 0-9-1:`pika`/`amqplib`/Spring AMQP)。
    Amqp,
    /// NATS。
    Nats,
    /// Redis Pub/Sub。
    Redis,
    /// 进程内显式事件总线(Spring `ApplicationEventPublisher`、`eventBus` 等)。
    Bus,
}

impl EventBroker {
    /// 展示/过滤用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kafka => "kafka",
            Self::Amqp => "amqp",
            Self::Nats => "nats",
            Self::Redis => "redis",
            Self::Bus => "bus",
        }
    }

    /// 由规范 ID 的 `<broker>` 段派生;不认识的家族返回 `None`(保守跳过)。
    pub fn from_token(token: &str) -> Option<Self> {
        match token {
            "kafka" => Some(Self::Kafka),
            "amqp" => Some(Self::Amqp),
            "nats" => Some(Self::Nats),
            "redis" => Some(Self::Redis),
            "bus" => Some(Self::Bus),
            _ => None,
        }
    }
}

/// 通道健康态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventChannelHealth {
    /// 有发布方也有消费方。
    Connected,
    /// 只有发布方,没有消费方(潜在废弃事件)。
    Unconsumed,
    /// 只有消费方,没有发布方(外部上游或遗留死订阅)。
    OrphanConsumer,
}

/// 连线的一侧:发布方还是消费方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSide {
    /// `publishes_event` 的起点。
    Publisher,
    /// `subscribes_event` 的终点。
    Consumer,
}

/// 事件视图投影选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventsOptions {
    /// 降噪与边过滤;只消费 `publishes_event`/`subscribes_event`。
    pub filters: FilterOptions,
    /// 过滤协议;空数组表示全部。
    pub brokers: Vec<EventBroker>,
    /// 健康状态过滤;空数组表示全部。
    pub health: Vec<EventChannelHealth>,
    /// 作用域过滤(文件路径/分组前缀,匹配发布方、消费方或通道定义文件之一)。
    pub scope: Option<String>,
    /// topic 前缀过滤(如 `order.`)。
    pub topic_prefix: Option<String>,
    /// 最多返回通道数(10..=200,默认 100)。
    pub limit: usize,
}

impl Default for EventsOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions {
                hide_tests: true,
                relations: vec![Relation::PublishesEvent, Relation::SubscribesEvent],
                ..FilterOptions::default()
            },
            brokers: Vec::new(),
            health: Vec::new(),
            scope: None,
            topic_prefix: None,
            limit: DEFAULT_EVENT_LIMIT,
        }
    }
}

impl EventsOptions {
    /// 确定性收敛预算:`0`(未填)落到默认值,其余夹到 `10..=200`。
    fn clamped_limit(&self) -> usize {
        if self.limit == 0 {
            return DEFAULT_EVENT_LIMIT;
        }
        self.limit.clamp(MIN_EVENT_LIMIT, MAX_EVENT_LIMIT)
    }
}

/// 事件流汇总(过滤后、限量前口径)。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSummary {
    /// 过滤后看到的通道总数(等于 `EventsView::total_count`)。
    pub total_channels: usize,
    /// 有发布方也有消费方。
    pub connected_count: usize,
    /// 只有发布方。
    pub unconsumed_count: usize,
    /// 只有消费方。
    pub orphan_consumer_count: usize,
    /// 去重发布方数量。
    pub publisher_count: usize,
    /// 去重消费方数量。
    pub consumer_count: usize,
}

/// 通道卡片。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventChannelCard {
    /// 规范通道 ID(`event:<broker>:<topic>`)。
    pub id: NodeId,
    /// 协议家族。
    pub broker: EventBroker,
    /// 归一化 topic。
    pub topic: String,
    /// 展示名(`kafka:order.created`)。
    pub label: String,
    /// 健康态。
    pub health: EventChannelHealth,
    /// 定义(或占位物化)所在文件。
    pub file: String,
    /// 定义(或占位物化)所在行。
    pub line: u32,
    /// 节点签名;AsyncAPI 声明里有 `publish,subscribe`,占位节点保留 `unresolved_event`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 去重发布方数量。
    pub publisher_count: usize,
    /// 去重消费方数量。
    pub consumer_count: usize,
}

/// 发布方/消费方模块复合容器(按 [`group_of`] 聚合)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventContainer {
    /// 稳定容器 ID:`publisher:<group>` / `consumer:<group>`。
    pub id: String,
    /// 展示名(分组末段)。
    pub label: String,
    /// 分组路径。
    pub path: String,
    /// 容器内参与连线的去重通道数。
    pub channel_count: usize,
    /// 容器内去重参与方节点数。
    pub party_count: usize,
}

/// 参与连线的发布方/消费方节点(跨通道去重)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPartyNode {
    /// 所在侧。
    pub side: EventSide,
    /// 所属模块复合容器 ID。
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

/// 一条事件边(发布处/订阅处的 `file:line`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEdge {
    /// 起点:发布方或通道。
    pub src: NodeId,
    /// 终点:通道或消费方。
    pub dst: NodeId,
    /// `publishes_event` 或 `subscribes_event`。
    pub relation: Relation,
    /// 置信度。
    pub confidence: Confidence,
    /// 源码位置文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 源码位置行号。
    pub line: u32,
}

/// 事件流完整投影。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsView {
    /// 汇总(过滤后、限量前)。
    pub summary: EventSummary,
    /// 左栏:发布方容器。
    pub publisher_groups: Vec<EventContainer>,
    /// 右栏:消费方容器。
    pub consumer_groups: Vec<EventContainer>,
    /// 通道卡片(已限量,按协议/topic/ID 稳定排序)。
    pub channels: Vec<EventChannelCard>,
    /// 参与连线的去重发布方/消费方节点。
    pub parties: Vec<EventPartyNode>,
    /// 输出边,带发布处/订阅处位置。
    pub edges: Vec<EventEdge>,
    /// 输出是否被预算截断。
    pub truncated: bool,
    /// 过滤后、限量前的通道总数。
    pub total_count: usize,
    /// 空态与口径说明。
    pub hints: Vec<String>,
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

/// 通道候选(视图内部模型)。
#[derive(Debug)]
struct Candidate {
    id: NodeId,
    broker: EventBroker,
    topic: String,
    label: String,
    file: String,
    line: u32,
    signature: Option<String>,
    health: EventChannelHealth,
    publishers: OrderedMap<NodeId, Party>,
    consumers: OrderedMap<NodeId, Party>,
    edges: Vec<EventEdge>,
}

impl Candidate {
    /// 两侧都没有真实边的占位通道:没有可核实事实。
    fn is_unconnected(&self) -> bool {
        self.publishers.is_empty() && self.consumers.is_empty()
    }
}

/// 计算异步事件流投影。
///
/// 流水线:收集通道(协议/topic 精确派生)→ 挂发布方/消费方 → 算健康态 → 过滤
/// (brokers / health / topic_prefix / scope)→ 稳定排序 → 限量 → 投影三列容器。
pub fn events_view(graph: &Graph, options: &EventsOptions) -> EventsView {
    let graph = canonical_graph(graph);
    let limit = options.clamped_limit();
    let scope = normalize_scope(options.scope.as_deref());
    let topic_prefix = options
        .topic_prefix
        .as_deref()
        .map(str::trim)
        .filter(|prefix| !prefix.is_empty())
        .map(str::to_ascii_lowercase);
    let mut candidates = collect_candidates(&graph, options);
    let declared = candidates.len();

    let mut selected: Vec<NodeId> = Vec::new();
    let mut unconsumed_declared = 0usize;
    for (id, candidate) in candidates.iter_mut() {
        if candidate.is_unconnected() {
            // AsyncAPI 声明了但代码里没人发布/订阅:计数写进 hints,不伪造状态。
            if candidate.signature.is_some() {
                unconsumed_declared += 1;
            }
            continue;
        }
        candidate.health = if candidate.publishers.is_empty() {
            EventChannelHealth::OrphanConsumer
        } else if candidate.consumers.is_empty() {
            EventChannelHealth::Unconsumed
        } else {
            EventChannelHealth::Connected
        };
        if !options.brokers.is_empty() && !options.brokers.contains(&candidate.broker) {
            continue;
        }
        if !options.health.is_empty() && !options.health.contains(&candidate.health) {
            continue;
        }
        if let Some(prefix) = topic_prefix.as_deref()
            && !candidate.topic.starts_with(prefix)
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
    // 协议(kafka→amqp→nats→redis→bus)+ topic + ID:截断时先丢什么完全可复现。
    selected.sort_by(|left, right| {
        candidates[left]
            .broker
            .cmp(&candidates[right].broker)
            .then_with(|| candidates[left].topic.cmp(&candidates[right].topic))
            .then_with(|| left.cmp(right))
    });

    let total_count = selected.len();
    let summary = summarize(&selected, &candidates);
    selected.truncate(limit);

    let mut channels: Vec<EventChannelCard> = Vec::with_capacity(selected.len());
    let mut edges: Vec<EventEdge> = Vec::new();
    for id in &selected {
        let Some(candidate) = candidates.get(id) else {
            continue;
        };
        channels.push(EventChannelCard {
            id: candidate.id.clone(),
            broker: candidate.broker,
            topic: candidate.topic.clone(),
            label: candidate.label.clone(),
            health: candidate.health,
            file: candidate.file.clone(),
            line: candidate.line,
            signature: candidate.signature.clone(),
            publisher_count: candidate.publishers.len(),
            consumer_count: candidate.consumers.len(),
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
    let edges_truncated = edges.len() > MAX_EVENT_EDGES;
    edges.truncate(MAX_EVENT_EDGES);

    // parties 只收真正落在输出边上的节点:没有边就没有参与方。
    let mut parties: OrderedMap<(EventSide, NodeId), EventPartyNode> = OrderedMap::new();
    for edge in &edges {
        let linked = match edge.relation {
            Relation::PublishesEvent => candidates
                .get(&edge.dst)
                .and_then(|candidate| candidate.publishers.get(&edge.src))
                .map(|party| (EventSide::Publisher, party)),
            Relation::SubscribesEvent => candidates
                .get(&edge.src)
                .and_then(|candidate| candidate.consumers.get(&edge.dst))
                .map(|party| (EventSide::Consumer, party)),
            _ => None,
        };
        if let Some((side, party)) = linked {
            parties
                .entry((side, party.id.clone()))
                .or_insert_with(|| EventPartyNode {
                    side,
                    container_id: container_id(side, &party.group),
                    id: party.id.clone(),
                    label: party.label.clone(),
                    kind: party.kind,
                    file: party.file.clone(),
                    line: party.line,
                });
        }
    }
    let mut parties: Vec<EventPartyNode> = parties.into_values().collect();
    parties.sort_by(|left, right| {
        left.side
            .cmp(&right.side)
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.id.cmp(&right.id))
    });

    let truncated = total_count > channels.len() || edges_truncated;
    let (publisher_groups, consumer_groups) = containers_for(&parties, &edges);
    let mut hints = Vec::new();
    if declared == 0 {
        hints.push(
            "当前图里没有任何事件通道:支持 AsyncAPI JSON、Kafka、RabbitMQ、NATS、Redis Pub/Sub \
             与显式事件总线(bus/eventBus/broker/pubsub);UI 回调与动态 topic 一律不猜。"
                .to_string(),
        );
    } else if total_count == 0 {
        hints.push(
            "有事件通道,但都被当前过滤条件排除了;放宽协议/健康态/topic 前缀再试。".to_string(),
        );
    }
    if unconsumed_declared > 0 {
        hints.push(format!(
            "{unconsumed_declared} 个 AsyncAPI 声明通道在代码里没有任何发布/订阅,已单独计数、不伪造健康态"
        ));
    }
    EventsView {
        summary,
        publisher_groups,
        consumer_groups,
        channels,
        parties,
        edges,
        truncated,
        total_count,
        hints,
    }
}

/// 收集通道候选并挂上发布方/消费方。
fn collect_candidates(graph: &Graph, options: &EventsOptions) -> OrderedMap<NodeId, Candidate> {
    let mut candidates: OrderedMap<NodeId, Candidate> = OrderedMap::new();
    for node in graph.nodes() {
        if node.kind != NodeKind::EventChannel || !options.filters.allows_node(node) {
            continue;
        }
        let Some((broker, topic)) = split_event_id(&node.id) else {
            continue;
        };
        let Some(label) = event_label_from_id(&node.id) else {
            continue;
        };
        candidates.insert(
            node.id.clone(),
            Candidate {
                id: node.id.clone(),
                broker,
                topic,
                label,
                file: node.file.clone(),
                line: node.line,
                signature: node.signature.clone(),
                health: EventChannelHealth::Connected,
                publishers: OrderedMap::new(),
                consumers: OrderedMap::new(),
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
            Relation::PublishesEvent => {
                let Some(party) = party_of(graph, options, &edge.src) else {
                    continue;
                };
                if let Some(candidate) = candidates.get_mut(&edge.dst) {
                    candidate
                        .publishers
                        .entry(party.id.clone())
                        .or_insert(party);
                    candidate.edges.push(event_edge(edge));
                }
            }
            Relation::SubscribesEvent => {
                let Some(party) = party_of(graph, options, &edge.dst) else {
                    continue;
                };
                if let Some(candidate) = candidates.get_mut(&edge.src) {
                    candidate.consumers.entry(party.id.clone()).or_insert(party);
                    candidate.edges.push(event_edge(edge));
                }
            }
            _ => {}
        }
    }
    candidates
}

/// 规范事件 ID → (协议家族, topic)。
fn split_event_id(id: &str) -> Option<(EventBroker, String)> {
    let rest = id.strip_prefix(EVENT_ID_PREFIX)?;
    let (broker, _) = rest.split_once(':')?;
    let broker = EventBroker::from_token(broker)?;
    let topic = event_topic_from_id(id)?;
    Some((broker, topic.to_string()))
}

/// 生成参与方;节点缺失、被过滤或本身是规范中间节点时返回 `None`。
fn party_of(graph: &Graph, options: &EventsOptions, id: &str) -> Option<Party> {
    let node = graph.node(id)?;
    if node.kind.is_canonical() || !options.filters.allows_node(node) {
        return None;
    }
    Some(Party {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        file: node.file.clone(),
        line: node.line,
        group: group_of(&node.file),
    })
}

fn event_edge(edge: &Edge) -> EventEdge {
    EventEdge {
        src: edge.src.clone(),
        dst: edge.dst.clone(),
        relation: edge.relation,
        confidence: edge.confidence,
        file: edge.file.clone(),
        line: edge.line,
    }
}

fn summarize(selected: &[NodeId], candidates: &OrderedMap<NodeId, Candidate>) -> EventSummary {
    let mut summary = EventSummary {
        total_channels: selected.len(),
        ..EventSummary::default()
    };
    let mut publishers: OrderedSet<NodeId> = OrderedSet::new();
    let mut consumers: OrderedSet<NodeId> = OrderedSet::new();
    for id in selected {
        let Some(candidate) = candidates.get(id) else {
            continue;
        };
        match candidate.health {
            EventChannelHealth::Connected => summary.connected_count += 1,
            EventChannelHealth::Unconsumed => summary.unconsumed_count += 1,
            EventChannelHealth::OrphanConsumer => summary.orphan_consumer_count += 1,
        }
        for id in candidate.publishers.keys() {
            publishers.insert(id.clone());
        }
        for id in candidate.consumers.keys() {
            consumers.insert(id.clone());
        }
    }
    summary.publisher_count = publishers.len();
    summary.consumer_count = consumers.len();
    summary
}

fn normalize_scope(scope: Option<&str>) -> Option<String> {
    scope
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .map(|scope| {
            scope
                .trim_start_matches("publisher:")
                .trim_start_matches("consumer:")
                .trim_start_matches("container:")
                .trim_start_matches("group:")
                .trim_start_matches("file:")
                .trim_matches('/')
                .to_string()
        })
        .filter(|scope| !scope.is_empty())
}

/// 作用域命中:发布方/消费方的 file 或 group 前缀,外加通道定义文件。
fn in_scope(candidate: &Candidate, scope: &str) -> bool {
    let linked = candidate
        .publishers
        .values()
        .chain(candidate.consumers.values())
        .any(|party| path_in_scope(&party.file, scope) || path_in_scope(&party.group, scope));
    linked || path_in_scope(&candidate.file, scope)
}

fn path_in_scope(path: &str, scope: &str) -> bool {
    path == scope
        || path
            .strip_prefix(scope)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn container_id(side: EventSide, group: &str) -> String {
    match side {
        EventSide::Publisher => format!("publisher:{group}"),
        EventSide::Consumer => format!("consumer:{group}"),
    }
}

/// 按参与方聚合两列容器(只保留真正落在输出边上的节点)。
fn containers_for(
    parties: &[EventPartyNode],
    edges: &[EventEdge],
) -> (Vec<EventContainer>, Vec<EventContainer>) {
    let mut publishers: OrderedMap<String, (OrderedSet<NodeId>, OrderedSet<NodeId>)> =
        OrderedMap::new();
    let mut consumers: OrderedMap<String, (OrderedSet<NodeId>, OrderedSet<NodeId>)> =
        OrderedMap::new();
    for party in parties {
        let bucket = match party.side {
            EventSide::Publisher => &mut publishers,
            EventSide::Consumer => &mut consumers,
        };
        let entry = bucket
            .entry(party.container_id.clone())
            .or_insert_with(|| (OrderedSet::new(), OrderedSet::new()));
        entry.0.insert(party.id.clone());
    }
    for edge in edges {
        let (party_side, party_id, channel) = match edge.relation {
            Relation::PublishesEvent => (EventSide::Publisher, &edge.src, &edge.dst),
            Relation::SubscribesEvent => (EventSide::Consumer, &edge.dst, &edge.src),
            _ => continue,
        };
        let Some(party) = parties
            .iter()
            .find(|party| party.side == party_side && &party.id == party_id)
        else {
            continue;
        };
        let bucket = match party_side {
            EventSide::Publisher => &mut publishers,
            EventSide::Consumer => &mut consumers,
        };
        if let Some(entry) = bucket.get_mut(&party.container_id) {
            entry.1.insert(channel.clone());
        }
    }
    let build = |bucket: OrderedMap<String, (OrderedSet<NodeId>, OrderedSet<NodeId>)>| {
        let mut containers: Vec<EventContainer> = bucket
            .into_iter()
            .map(|(id, (members, channels))| {
                let path = id
                    .split_once(':')
                    .map(|(_, path)| path.to_string())
                    .unwrap_or_else(|| id.clone());
                EventContainer {
                    id,
                    label: label_of_group(&path),
                    path,
                    channel_count: channels.len(),
                    party_count: members.len(),
                }
            })
            .collect();
        containers.sort_by(|left, right| left.path.cmp(&right.path));
        containers
    };
    (build(publishers), build(consumers))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use crate::graph::{Confidence, Edge, Graph, Node, NodeKind, Relation};

    use super::*;

    fn node(kind: NodeKind, id: &str, file: &str, line: u32) -> Node {
        Node {
            id: id.to_string(),
            label: id.rsplit("::").next().unwrap_or(id).to_string(),
            kind,
            file: file.to_string(),
            line,
            end_line: line,
            signature: None,
            language: None,
        }
    }

    fn event_node(id: &str, file: &str, line: u32) -> Node {
        let mut node = node(NodeKind::EventChannel, id, file, line);
        node.label = event_label_from_id(id).expect("规范事件 ID");
        node
    }

    fn edge(src: &str, dst: &str, relation: Relation) -> Edge {
        Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.to_string(),
            dst: dst.to_string(),
            relation,
            confidence: Confidence::Extracted,
            file: Some("src/a.rs".to_string()),
            line: 10,
        }
    }

    fn fixture() -> Graph {
        let mut graph = Graph::new();
        graph.add_node(node(
            NodeKind::Function,
            "src/orders.rs::place_order",
            "src/orders.rs",
            10,
        ));
        graph.add_node(node(
            NodeKind::Function,
            "src/billing.rs::on_order",
            "src/billing.rs",
            20,
        ));
        graph.add_node(node(
            NodeKind::Function,
            "src/crm.rs::sync",
            "src/crm.rs",
            30,
        ));
        graph.add_node(event_node(
            "event:kafka:order.created",
            "docs/asyncapi.json",
            4,
        ));
        graph.add_node(event_node("event:kafka:order.cancelled", "src/x.rs", 5));
        let mut audit = event_node("event:bus:audit", "src/y.rs", 6);
        audit.signature = Some("publish".to_string());
        graph.add_node(audit);
        graph.add_edge(edge(
            "src/orders.rs::place_order",
            "event:kafka:order.created",
            Relation::PublishesEvent,
        ));
        graph.add_edge(edge(
            "event:kafka:order.created",
            "src/billing.rs::on_order",
            Relation::SubscribesEvent,
        ));
        graph.add_edge(edge(
            "event:kafka:order.cancelled",
            "src/crm.rs::sync",
            Relation::SubscribesEvent,
        ));
        graph
    }

    #[test]
    fn three_column_projection_counts_real_sides_only() {
        let view = events_view(&fixture(), &EventsOptions::default());
        assert_eq!(view.total_count, 2, "bus:audit 两边都没有边,不进结果");
        assert_eq!(view.summary.connected_count, 1);
        assert_eq!(view.summary.orphan_consumer_count, 1);
        assert_eq!(view.summary.unconsumed_count, 0);
        assert_eq!(view.summary.publisher_count, 1);
        assert_eq!(view.summary.consumer_count, 2);
        assert_eq!(view.publisher_groups.len(), 1);
        // `group_of` 只到顶层分组:src/billing.rs 与 src/crm.rs 同属 `src`。
        assert_eq!(view.consumer_groups.len(), 1);
        assert_eq!(view.edges.len(), 3);
        assert!(!view.truncated);
        assert!(
            view.hints
                .iter()
                .any(|hint| hint.contains("声明通道") || hint.contains("没有任何发布"))
        );
    }

    #[test]
    fn broker_and_health_filters_are_applied_before_truncation() {
        let options = EventsOptions {
            health: vec![EventChannelHealth::Connected],
            ..EventsOptions::default()
        };
        let view = events_view(&fixture(), &options);
        assert_eq!(view.total_count, 1);
        assert_eq!(view.channels[0].id, "event:kafka:order.created");

        let options = EventsOptions {
            brokers: vec![EventBroker::Bus],
            ..EventsOptions::default()
        };
        let view = events_view(&fixture(), &options);
        assert_eq!(view.total_count, 0);
        assert!(view.hints.iter().any(|hint| hint.contains("过滤条件")));
    }

    #[test]
    fn topic_prefix_and_scope_match_real_evidence() {
        let mut options = EventsOptions {
            topic_prefix: Some("order.".to_string()),
            ..EventsOptions::default()
        };
        // order.created 与 order.cancelled 都命中前缀。
        assert_eq!(events_view(&fixture(), &options).total_count, 2);
        options.topic_prefix = Some("order.created".to_string());
        assert_eq!(events_view(&fixture(), &options).total_count, 1);

        let options = EventsOptions {
            scope: Some("src/billing.rs".to_string()),
            ..EventsOptions::default()
        };
        let view = events_view(&fixture(), &options);
        assert_eq!(view.total_count, 1);
        assert_eq!(view.channels[0].id, "event:kafka:order.created");
    }

    #[test]
    fn output_is_byte_stable_and_sorted_by_broker_topic() {
        let first = serde_json::to_string(&events_view(&fixture(), &EventsOptions::default()))
            .expect("序列化");
        let second = serde_json::to_string(&events_view(&fixture(), &EventsOptions::default()))
            .expect("序列化");
        assert_eq!(first, second);
        let view = events_view(&fixture(), &EventsOptions::default());
        let topics: Vec<&str> = view
            .channels
            .iter()
            .map(|card| card.topic.as_str())
            .collect();
        let mut sorted = topics.clone();
        sorted.sort();
        assert_eq!(topics, sorted);
    }

    #[test]
    fn empty_graph_explains_supported_sources() {
        let view = events_view(&Graph::new(), &EventsOptions::default());
        assert_eq!(view.total_count, 0);
        assert!(view.channels.is_empty());
        assert!(
            view.hints
                .iter()
                .any(|hint| hint.contains("AsyncAPI") && hint.contains("Kafka"))
        );
    }

    #[test]
    fn parties_only_include_nodes_on_output_edges() {
        let view = events_view(&fixture(), &EventsOptions::default());
        let ids: BTreeSet<&str> = view.parties.iter().map(|party| party.id.as_str()).collect();
        assert!(ids.contains("src/orders.rs::place_order"));
        assert!(ids.contains("src/billing.rs::on_order"));
        assert!(ids.contains("src/crm.rs::sync"));
        assert_eq!(view.parties.len(), 3);
        assert_eq!(view.publisher_groups[0].id, "publisher:src");
    }
}
