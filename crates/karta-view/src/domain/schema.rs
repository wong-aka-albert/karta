//! 视图共享契约:视图种类、过滤枚举、预算常量与可序列化视图配方。
//!
//! 本模块是叶子模块:只依赖 serde、分析层的小枚举与路径原语，不依赖任何视图实现；
//! 各视图实现直接从这里取共享契约，避免反向依赖门面形成环。

use serde::{Deserialize, Serialize};

use karta_analysis::flow::FlowLaneGranularity;
use karta_model::filter::FilterOptions;
use karta_model::graph::{NodeId, NodeKind};

use super::shared::paths::normalize_scope;

/// 可点击的孤立符号（审计叠加层与领域类型模型共用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditSymbol {
    /// 节点 ID。
    pub id: NodeId,
    /// 展示名。
    pub label: String,
    /// 节点种类。
    pub kind: NodeKind,
    /// 定义文件。
    pub file: String,
    /// 定义行。
    pub line: u32,
}

/// DSM 矩阵安全上限(稀疏单元格 + Canvas 2D 虚拟视口可流畅支撑 20,000 行/列)。
pub const DSM_MAX_LIMIT: usize = 20_000;

/// DSM 的聚合粒度。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DsmGranularity {
    /// 清单包粒度（`pkg:`）。
    Package,
    /// 顶层分组(或当前 `scope` 下的直接子模块)，保留旧 URL 语义。
    #[default]
    Group,
    /// 目录/子模块粒度。
    Directory,
    /// 文件。
    File,
}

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

/// 可序列化的视图类型；配方只保存语义状态，不保存屏幕坐标。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewKind {
    /// 分层架构。
    #[default]
    Architecture,
    /// 业务入口执行流。
    Flow,
    /// 全局领域类型与关系。
    Domain,
    /// 焦点蝴蝶流。
    Butterfly,
    /// 两点路径。
    Path,
    /// 依赖结构矩阵。
    Dsm,
    /// 文件指标 Treemap。
    Treemap,
    /// 接口契约与跨端通信。
    Contracts,
    /// 数据模型与表读写所有权。
    DataModel,
    /// 业务域聚类与逻辑反射。
    Reflexion,
    /// 异步事件流。
    Events,
}

/// 契约协议(视图 8 的过滤口径)。
///
/// 定义放在共享视图层,供 `view/contracts.rs`、宿主与 [`ViewRecipe`] 共用;视图算法
/// 仍留在各自的 `view/*.rs` 里。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ContractProtocol {
    /// HTTP 路由/调用。
    #[default]
    Http,
    /// gRPC/Protobuf RPC。
    Rpc,
    /// MCP 工具。
    Mcp,
}

/// 契约健康态(视图 8 的过滤口径)。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ContractHealth {
    /// 调用方与处理方都在(已联通)。
    #[default]
    Connected,
    /// 只有调用方:契约漂移。
    DanglingClient,
    /// 只有服务端定义,仓库内没有调用方。
    OrphanServer,
}

/// 数据模型视图模式(视图 9 的过滤口径)。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DataViewMode {
    /// 表读写所有权视图。
    #[default]
    Ownership,
    /// 局部聚合 ERD(Viewpoint)。
    Erd,
}

/// 业务域聚类与逻辑反射视图的模式(视图 10)。
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReflexionMode {
    /// 零配置:确定性聚类发现真实业务域。
    #[default]
    Cluster,
    /// 有 `karta.arch.toml` 时:四态逻辑反射。
    Reflect,
}

/// 可复制到 URL 或 MCP Apps 的语义视图配方。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewRecipe {
    /// 当前视图。
    pub view: ViewKind,
    /// 蝴蝶流焦点。
    pub focus: Option<String>,
    /// 路径起终点。
    pub from: Option<String>,
    /// 路径终点。
    pub to: Option<String>,
    /// 展开的容器路径。
    pub expanded_containers: Vec<String>,
    /// 架构图目录作用域(None 表示全仓顶层分组)。
    pub arch_scope: Option<String>,
    /// DSM 聚合粒度。
    pub dsm_granularity: DsmGranularity,
    /// DSM 目录作用域前缀(None 表示全仓)。
    pub dsm_scope: Option<String>,
    /// DSM 行列上限;0 表示全部(受 [`DSM_MAX_LIMIT`] 封顶)。
    pub dsm_limit: usize,
    /// 共用过滤器。
    pub filters: FilterOptions,
    /// 是否隐藏传递冗余边。
    pub reduce: bool,
    /// 是否展开跨容器文件级细线。
    pub expand_cross_edges: bool,
    /// 执行流泳道粒度。
    pub flow_granularity: FlowLaneGranularity,
    /// 执行流最大调用深度。
    pub flow_depth: usize,
    /// 是否折叠同泳道内部辅助调用。
    pub collapse_same_lane: bool,
    /// 领域模型作用域。
    pub domain_scope: Option<String>,
    /// 是否隐藏领域脚手架类型。
    pub hide_scaffolding: bool,
    /// 是否只显示类型/trait 模型。
    pub type_model_only: bool,
    /// 契约视图协议过滤(空 = 全部)。
    pub contract_protocols: Vec<ContractProtocol>,
    /// 契约视图健康态过滤(空 = 全部)。
    pub contract_health: Vec<ContractHealth>,
    /// 契约视图作用域过滤(文件路径/分组前缀)。
    pub contract_scope: Option<String>,
    /// 契约视图路径或端点名前缀过滤(如 `/api/`)。
    pub contract_path_prefix: Option<String>,
    /// 数据模型视图模式:表读写所有权 / 局部 ERD。
    pub data_mode: DataViewMode,
    /// 数据模型局部 ERD 的焦点表(`table:orders` 或 `orders`)。
    pub data_focus_table: Option<String>,
    /// 数据模型作用域过滤(模块/分组前缀)。
    pub data_scope: Option<String>,
    /// 数据模型视图:只显示被多个分组共写的表。
    pub shared_writes_only: bool,
    /// 数据模型 ERD 的外键展开跳数(1..=2)。
    pub erd_hops: usize,
    /// 视图 10 模式:业务域聚类 / 逻辑反射。
    pub reflexion_mode: ReflexionMode,
    /// 聚类分辨率 γ(0.4..=2.5)。
    pub cluster_resolution: f64,
    /// 聚类是否隐藏零连边的孤立文件。
    pub cluster_hide_isolated: bool,
    /// 聚类最小域文件数。
    pub cluster_min_size: usize,
    /// 事件视图协议过滤(空 = 全部)。
    pub events_brokers: Vec<EventBroker>,
    /// 事件视图健康态过滤(空 = 全部)。
    pub events_health: Vec<EventChannelHealth>,
    /// 事件视图作用域过滤(文件路径/分组前缀)。
    pub events_scope: Option<String>,
    /// 事件视图 topic 前缀过滤。
    pub events_topic_prefix: Option<String>,
    /// 事件视图通道预算(10..=200)。
    pub events_limit: usize,
    /// Audit Lens 开关。
    pub audit: bool,
    /// Blast Radius 开关。
    pub impact: bool,
}

impl Default for ViewRecipe {
    fn default() -> Self {
        Self {
            view: ViewKind::Architecture,
            focus: None,
            from: None,
            to: None,
            expanded_containers: Vec::new(),
            arch_scope: None,
            dsm_granularity: DsmGranularity::Group,
            dsm_scope: None,
            dsm_limit: 0,
            filters: FilterOptions::default(),
            reduce: false,
            expand_cross_edges: false,
            flow_granularity: FlowLaneGranularity::Group,
            flow_depth: 5,
            collapse_same_lane: false,
            domain_scope: None,
            hide_scaffolding: true,
            type_model_only: false,
            contract_protocols: Vec::new(),
            contract_health: Vec::new(),
            contract_scope: None,
            contract_path_prefix: None,
            data_mode: DataViewMode::Ownership,
            data_focus_table: None,
            data_scope: None,
            shared_writes_only: false,
            erd_hops: 1,
            reflexion_mode: ReflexionMode::Cluster,
            cluster_resolution: 1.0,
            cluster_hide_isolated: true,
            cluster_min_size: 2,
            events_brokers: Vec::new(),
            events_health: Vec::new(),
            events_scope: None,
            events_topic_prefix: None,
            events_limit: DEFAULT_EVENT_LIMIT,
            audit: false,
            impact: false,
        }
    }
}

impl ViewRecipe {
    /// 归一化顺序，保证同一语义配方序列化一致。
    pub fn normalize(&mut self) {
        self.expanded_containers.sort();
        self.expanded_containers.dedup();
        self.arch_scope = normalize_scope(self.arch_scope.as_deref());
        self.dsm_scope = normalize_scope(self.dsm_scope.as_deref());
        if self.dsm_limit > 0 {
            self.dsm_limit = self.dsm_limit.clamp(1, DSM_MAX_LIMIT);
        }
        self.filters
            .relations
            .sort_by_key(|relation| relation.as_str());
        self.filters.relations.dedup();
        self.contract_protocols.sort();
        self.contract_protocols.dedup();
        self.contract_health.sort();
        self.contract_health.dedup();
        if !self.cluster_resolution.is_finite() {
            self.cluster_resolution = 1.0;
        }
        self.cluster_resolution = self.cluster_resolution.clamp(0.4, 2.5);
        self.cluster_min_size = self.cluster_min_size.min(1_000);
        self.events_brokers.sort();
        self.events_brokers.dedup();
        self.events_health.sort();
        self.events_health.dedup();
        self.events_limit = self.events_limit.clamp(MIN_EVENT_LIMIT, MAX_EVENT_LIMIT);
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, EdgeScope, Provenance, Relation};

    fn scoped_edge(scope: EdgeScope, provenance: Provenance) -> Edge {
        Edge {
            src: "file:a.rs".into(),
            dst: "file:b.rs".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("a.rs".into()),
            line: 1,
            scope,
            provenance,
        }
    }

    #[test]
    fn default_filters_isolate_non_production_scopes() {
        let filters = FilterOptions::default();
        assert!(filters.hide_tests);
        assert!(filters.allows_edge(&scoped_edge(
            EdgeScope::Production,
            Provenance::HeuristicAst
        )));
        for scope in [EdgeScope::Test, EdgeScope::TypeOnly, EdgeScope::BuildDev] {
            assert!(!filters.allows_edge(&scoped_edge(scope, Provenance::HeuristicAst)));
        }
        let audit = FilterOptions {
            hide_tests: false,
            include_type_only: true,
            include_build_dev: true,
            ..FilterOptions::default()
        };
        assert!(audit.allows_edge(&scoped_edge(EdgeScope::Test, Provenance::HeuristicAst)));
        assert!(audit.allows_edge(&scoped_edge(EdgeScope::TypeOnly, Provenance::HeuristicAst)));
        assert!(audit.allows_edge(&scoped_edge(EdgeScope::BuildDev, Provenance::HeuristicAst)));
    }

    #[test]
    fn provenance_threshold_uses_precision_scores() {
        let filters = FilterOptions {
            min_provenance: Some(Provenance::StaticNormalized),
            ..FilterOptions::default()
        };
        assert!(!filters.allows_edge(&scoped_edge(
            EdgeScope::Production,
            Provenance::HeuristicAst
        )));
        assert!(filters.allows_edge(&scoped_edge(
            EdgeScope::Production,
            Provenance::StaticNormalized
        )));
        assert!(filters.allows_edge(&scoped_edge(
            EdgeScope::Production,
            Provenance::ExactCompiler
        )));
    }
}
