//! 纯计算视图投影:架构、蝴蝶流、DSM、Treemap 与诊断叠加层。
//!
//! 本文件包含共享的 [`FilterOptions`]、[`ViewRecipe`]、[`group_of`] 与模块重导出;
//! 路径视图直接复用 [`crate::query::trace_paths`]。所有输出 Vec 都显式稳定排序,
//! 不让 `HashMap`/`HashSet` 的迭代顺序泄露到 JSON。

use serde::{Deserialize, Serialize};

use crate::graph::{Confidence, Edge, EdgeScope, Graph, Node, Provenance, Relation};

mod alignment;
mod arch;
mod arch_baseline;
mod arch_sarif;
#[cfg(feature = "fs")]
pub(crate) mod arch_toml;
mod business_flow;
mod butterfly;
mod cluster;
mod contracts;
pub mod cycles;
mod data_model;
mod domain;
pub mod domain_engine;
mod dsm;
mod events;
pub mod file_graph;
mod flow;
pub mod outcome;
mod overlay;
mod reflexion;
mod topology;
mod treemap;

pub use alignment::{
    AlignmentRibbon, DomainAlignmentNode, DomainAlignmentNodeKind, DomainAlignmentView,
    domain_alignment_view,
};
pub use arch::{
    ArchChannelCounts, ArchEdge, ArchMetrics, ArchNode, ArchNodeKind, ArchOptions,
    ArchitectureView, ContributingCallSite, ContributingFilePair, ContributingOptions,
    ContributingPackage, ContributingView, HierarchyTreeMode, architecture_view,
    architecture_view_with_spec, contributing_view, contributing_view_with_spec,
};
pub use arch_baseline::{
    ARCH_BASELINE_FILE, ARCH_BASELINE_SCHEMA, ArchBaseline, BaselineDiff, BaselineEntry,
    compare_baseline,
};
#[cfg(feature = "fs")]
pub use arch_baseline::{load_arch_baseline, save_arch_baseline_atomic};
pub use arch_sarif::{
    RULE_ALLOWLIST, RULE_BASELINE, RULE_FORBID, reflexion_to_sarif, stable_fingerprint,
};
pub use business_flow::{
    BusinessFlowView, DecisionTreeNode, FlowPhase, FlowSnapshotBundle, SequenceEvent,
    business_flow_view, business_flow_view_from_icfg, decision_tree_text, is_business_entry_kind,
};
pub use butterfly::{ButterflyOptions, ButterflyView, butterfly_view};
pub use cluster::{
    ClusterEdge, ClusterFile, ClusterGroupShare, ClusterNode, ClusterOptions, ClusterSummary,
    ClusterView, DEFAULT_CLUSTER_LIMIT, DEFAULT_MAX_FILES, DEFAULT_RESOLUTION, MAX_RESOLUTION,
    MIN_RESOLUTION, MisplacedFile, cluster_view,
};
pub use contracts::{
    ContractContainer, ContractEdge, ContractEndpointCard, ContractOptions, ContractPartyNode,
    ContractSide, ContractSummary, ContractsView, DEFAULT_CONTRACT_LIMIT, MAX_CONTRACT_EDGES,
    MAX_CONTRACT_LIMIT, MIN_CONTRACT_LIMIT, contracts_view,
};
pub use cycles::{
    COST_SCALE, ComponentCoupling, ContainerGraph, CouplingMetrics, CycleCause, MfasBreakEdge,
    SccAttribution, WeightedEdge, attribute_sccs, cost_factor_milli, coupling_metrics, has_cycle,
    instability, minimum_feedback_arc_set, relation_cost_factor_milli, weight_milli,
};
pub use data_model::{
    DEFAULT_DATA_LIMIT, DEFAULT_ERD_HOPS, DataContainer, DataModelEdge, DataModelOptions,
    DataModelSummary, DataModelView, DataPartyNode, DataPartySide, DataTableNode, MAX_DATA_EDGES,
    MAX_DATA_LIMIT, MAX_ERD_HOPS, MIN_DATA_LIMIT, MIN_ERD_HOPS, TableOwnershipStatus,
    data_model_view,
};
pub use domain::{
    DOMAIN_FILE_SYMBOL_LIMIT, DOMAIN_FILE_TYPE_LIMIT, DomainContainer, DomainEdge, DomainEdgeKind,
    DomainFileSymbol, DomainFileSymbolGroup, DomainFileSymbols, DomainModelView, DomainOptions,
    DomainRole, DomainTypeNode, domain_model_view, domain_model_view_with_spec,
};
pub use domain_engine::{
    ArchDomainPatch, ArchPatchMode, ArchPatchPlan, DomainAssignment, DomainAuditItem,
    DomainBoundaryRole, DomainDockGroup, DomainDockId, DomainEngineOptions, DomainEngineOutput,
    DomainEvidence, DomainFile, DomainFileEdge, DomainGovernanceDomain, DomainGovernanceEdge,
    DomainGovernanceMetrics, DomainGovernanceView, DomainProvenanceTier, DomainSignalBreakdown,
    DomainSignalKind, IncrementalDomainCache, IncrementalStats, PprState, RecomputeMode,
    compress_full_assignments, compute_domains, compute_domains_with_spec, domain_governance_view,
    human_patch, ppr::incremental_recompute_around, v_measure_from_contingency,
};
pub use dsm::{
    DSM_MAX_LIMIT, DsmCell, DsmCycleBlock, DsmDirection, DsmGranularity, DsmItem, DsmOptions,
    DsmSequencing, DsmView, dsm_view,
};
pub use events::{
    DEFAULT_EVENT_LIMIT, EventBroker, EventChannelCard, EventChannelHealth, EventContainer,
    EventEdge, EventPartyNode, EventSide, EventSummary, EventsOptions, EventsView, MAX_EVENT_EDGES,
    MAX_EVENT_LIMIT, MIN_EVENT_LIMIT, events_view,
};
pub use file_graph::{EdgeId, FileEdgeBucket, FileGraph, FileId};
pub use flow::{
    EntryCandidate, EntryFlowView, FlowEdgeKind, FlowLane, FlowLaneGranularity, FlowNode,
    FlowOptions, FlowStep, discover_entry_points, entry_flow_view,
};
pub use outcome::{
    EarlyExitAnchor, OutcomeProjection, OutcomeRow, SideEffectSlice, outcome_projection,
    simplify_dnf,
};
pub use overlay::{
    AuditOverlay, AuditSymbol, ImpactNode, ImpactOverlay, audit_overlay, impact_overlay,
};
pub use reflexion::{
    ALLOWLIST_VIOLATION_REASON, ARCH_SPEC_FILE, ARCH_SPEC_VERSION, AbsentRule, AllowedDepSpec,
    ArchDomain, ArchDomainKind, ArchInitOptions, ArchMode, ArchModule, ArchRule, ArchSpec,
    DEFAULT_MODULE_FILES, DEFAULT_REFLEXION_LIMIT, DEFAULT_UNMAPPED_LIMIT, DiscoveryConfig,
    DomainAnchors, ProposedCheckRequest, ProposedCheckResult, ProposedVerdict, ReflexionEdge,
    ReflexionModule, ReflexionOptions, ReflexionState, ReflexionSummary, ReflexionView,
    UnmappedFile, arch_init_draft, check_proposed_dependency, glob_match, reflexion_view,
    relation_token,
};
pub use treemap::{
    TreemapMode, TreemapNode, TreemapNodeKind, TreemapOptions, TreemapView, treemap_view,
    treemap_view_with_domains, treemap_view_with_spec,
};

/// 视图共用的降噪与边过滤器。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterOptions {
    /// 隐藏由路径启发式识别出的测试文件与符号。
    pub hide_tests: bool,
    /// 只保留 AST 直接抽取的边，丢弃 `INFERRED`。
    pub extracted_only: bool,
    /// 允许的依赖关系；空数组表示全部非归属关系。
    pub relations: Vec<Relation>,
    /// 是否纳入只在类型检查期存在的边。
    pub include_type_only: bool,
    /// 是否纳入构建脚本与开发依赖。
    pub include_build_dev: bool,
    /// 可选的最低来源精度；`None` 保留全部精度用于审计。
    pub min_provenance: Option<Provenance>,
}

impl Default for FilterOptions {
    fn default() -> Self {
        Self {
            hide_tests: true,
            extracted_only: false,
            include_type_only: false,
            include_build_dev: false,
            min_provenance: None,
            relations: vec![
                Relation::Calls,
                Relation::References,
                Relation::HasField,
                Relation::Imports,
                Relation::ManifestDep,
                Relation::Implements,
                Relation::Inherits,
                Relation::Uses,
                // 跨边界关系默认参与视图:契约图与表读写图都靠这几条边聚合，
                // 少了它们架构视图无法经由端点/表把文件连通。
                Relation::CallsEndpoint,
                Relation::HandledBy,
                Relation::ReadsTable,
                Relation::WritesTable,
                Relation::ForeignKey,
                // 异步事件:生产者 → 事件通道 → 消费者,缺任一条链路就断。
                Relation::PublishesEvent,
                Relation::SubscribesEvent,
            ],
        }
    }
}

impl FilterOptions {
    pub(crate) fn allows_node(&self, node: &Node) -> bool {
        !self.hide_tests || !node.is_test_heuristic()
    }

    pub(crate) fn allows_edge(&self, edge: &Edge) -> bool {
        !matches!(edge.relation, Relation::Contains | Relation::Defines)
            && (!self.hide_tests || edge.scope != EdgeScope::Test)
            && (edge.scope != EdgeScope::TypeOnly || self.include_type_only)
            && (edge.scope != EdgeScope::BuildDev || self.include_build_dev)
            && self
                .min_provenance
                .is_none_or(|minimum| edge.provenance.cap_score() >= minimum.cap_score())
            && (!self.extracted_only || edge.confidence == Confidence::Extracted)
            && (self.relations.is_empty() || self.relations.contains(&edge.relation))
    }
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
        self.arch_scope = arch::normalize_scope(self.arch_scope.as_deref());
        self.dsm_scope = arch::normalize_scope(self.dsm_scope.as_deref());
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

/// 文件所属的稳定顶层分组。
pub fn group_of(file: &str) -> String {
    let normalized = file.replace('\\', "/");
    let path = normalized
        .strip_prefix("file:")
        .or_else(|| normalized.strip_prefix("dir:"))
        .unwrap_or(normalized.as_str());
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        ["crates", name, ..] => format!("crates/{name}"),
        ["plugins", name, ..] => format!("plugins/{name}"),
        [first, _, ..] => (*first).to_string(),
        _ => "(root)".to_string(),
    }
}

pub(crate) fn canonical_graph(graph: &Graph) -> Graph {
    let mut nodes: Vec<Node> = graph.nodes().cloned().collect();
    nodes.sort_by(|left, right| left.id.cmp(&right.id));
    let mut edges = graph.edges().to_vec();
    edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
            .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.confidence.cmp(&right.confidence))
            .then_with(|| left.scope.cmp(&right.scope))
            .then_with(|| left.provenance.cmp(&right.provenance))
    });
    let mut canonical = Graph::from_parts(nodes, edges);
    canonical.set_hierarchy(graph.hierarchy().to_vec());
    canonical.set_cochange(graph.cochange.clone());
    canonical
}

pub(crate) fn label_of_group(group: &str) -> String {
    group
        .rsplit('/')
        .next()
        .filter(|label| !label.is_empty())
        .unwrap_or(group)
        .to_string()
}

#[cfg(test)]
mod schema_tests {
    use super::*;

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

#[cfg(test)]
mod tests;
