//! 文件级业务领域发现、共享底座治理与可审计投影。
//!
//! 本模块与 [`super::domain`] 的符号级领域类型模型不同：这里回答“每个文件属于
//! 哪个业务域、是否为共享底座、位于哪种边界”。结构、词法和 Git 共变矩阵仅用于
//! 归属计算，绝不物化为代码图依赖边。所有字典和输出都采用稳定排序，同一图在
//! Native、WASM 与不同输入插入顺序下得到相同结果。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::arch_spec::{ReflexionState, ReflexionView};
use karta_analysis::query::PathEdge;

pub(crate) mod anchors;
mod engine;
pub(crate) mod guardrail;
mod incremental;
pub(crate) mod leiden_cpm;
pub(crate) mod lexical;
pub mod mdl;
pub(crate) mod metrics;
pub mod ppr;
pub(crate) mod roles;
pub(crate) mod weights;

pub use engine::{
    DomainEngineOutput, compute_domains, compute_domains_with_spec, domain_governance_view,
};
pub use incremental::{IncrementalDomainCache, IncrementalStats, RecomputeMode};
pub use mdl::{
    ArchDomainPatch, ArchPatchMode, ArchPatchPlan, DomainAssignment, compress_full_assignments,
    human_patch,
};
pub use metrics::v_measure_from_contingency;

/// 文件在业务域边界上的主角色。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainBoundaryRole {
    /// HTTP/RPC/MCP/事件订阅或程序入口。
    Entrypoint,
    /// 允许域外访问的公开门面。
    ExportedApi,
    /// 数据库、外部端点或事件发布适配器。
    DataAccess,
    /// 域内私有业务逻辑。
    #[default]
    Internal,
}

/// 归属结论的证据等级与置信度上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainProvenanceTier {
    /// pin 或 locked 配置，置信度上限 1.0。
    ExplicitRule,
    /// 业务资产锚点直接绑定，上限 0.95。
    AnchorDirect,
    /// 多通道一致传播，上限 0.90。
    MultiSignalConsensus,
    /// 单通道传播，上限 0.75。
    SingleSignalPropagated,
    /// Leiden CPM 无监督兜底，上限 0.65。
    UnsupervisedCluster,
}

impl DomainProvenanceTier {
    /// 对应证据等级的置信度上限。
    pub(crate) fn cap(self) -> f64 {
        match self {
            Self::ExplicitRule => 1.0,
            Self::AnchorDirect => 0.95,
            Self::MultiSignalConsensus => 0.90,
            Self::SingleSignalPropagated => 0.75,
            Self::UnsupervisedCluster => 0.65,
        }
    }
}

/// 五类归属证据。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainSignalKind {
    /// 静态结构亲和。
    Struct,
    /// 表、路由、RPC 与事件发布锚点。
    Anchor,
    /// ZBR 稀疏 TF-IDF。
    Lexical,
    /// 去噪 Git 共变。
    Cochange,
    /// 显式 pin/locked 规则。
    P0,
}

/// 共享底座与未归属停靠区。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainDockId {
    /// 携带共享领域语义的基础原语。
    SharedKernel,
    /// 跨域共享 DTO、接口与类型契约。
    SharedContract,
    /// 无领域语义的技术基础设施。
    Infra,
    /// 没有任何可用归属证据。
    Unassigned,
}

impl DomainDockId {
    /// 稳定字符串 ID。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SharedKernel => "shared_kernel",
            Self::SharedContract => "shared_contract",
            Self::Infra => "infra",
            Self::Unassigned => "unassigned",
        }
    }

    /// 展示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::SharedKernel => "SharedKernel",
            Self::SharedContract => "SharedContract",
            Self::Infra => "Infra",
            Self::Unassigned => "Unassigned",
        }
    }
}

/// 一条可定位的封装泄露或边界证据。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainEvidence {
    /// 工作区相对路径。
    pub file: String,
    /// 1 基源码行号；未知为 0。
    pub line: u32,
    /// 可选展示标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 可选目标符号、文件或规范资源。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// 可选证据类别。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// 单个信号的贡献及最多三条人读依据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainSignalBreakdown {
    /// 信号类型。
    pub kind: DomainSignalKind,
    /// 对主域的归一化贡献，0..=1。
    pub contribution: f64,
    /// 表/路由/引用/词元/共变短哈希等证据。
    pub evidence: Vec<String>,
}

/// 一个文件的完整归属事实；图 1、图 2、Treemap 与 MCP 共用此模型。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainFile {
    /// 工作区相对路径。
    pub file: String,
    /// 主业务域 ID，或共享 Dock ID。
    pub domain_id: String,
    /// 可选展示名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_label: Option<String>,
    /// 四类边界主角色。
    pub boundary_role: DomainBoundaryRole,
    /// 综合置信度。
    pub confidence: f64,
    /// 归一化成员熵。
    pub entropy: f64,
    /// Git 单文件变更热点，0..=1；无快照为 0。
    pub churn_score: f64,
    /// 衰减加权修订数；无快照为 0。
    pub revision_count: f64,
    /// 文件真实 LOC。
    pub loc: u64,
    /// 第一、第二候选域得分差。
    pub margin: f64,
    /// 得分至少 0.20 的次域。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_domain: Option<String>,
    /// 证据等级。
    pub provenance_tier: DomainProvenanceTier,
    /// 强通道冲突且 margin < 0.15。
    pub conflict: bool,
    /// 五信号贡献与依据。
    pub signals: Vec<DomainSignalBreakdown>,
    /// 胖控制器等次角色标签。
    pub secondary_roles: Vec<String>,
    /// 是否存在封装泄露。
    pub encapsulation_leak: bool,
    /// 精确越界访问证据。
    pub leak_evidence: Vec<DomainEvidence>,
    /// 是否入口文件直接访问数据库。
    pub mixed_direct_db_access: bool,
    /// 推荐读入口行号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// 审计队列条目，内联完整文件事实以避免二次请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainAuditItem {
    /// 文件归属事实。
    #[serde(flatten)]
    pub assignment: DomainFile,
    /// 按优先级排列的入队原因。
    pub reasons: Vec<String>,
}

/// 一个业务域及其文件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainGovernanceDomain {
    /// 稳定域 ID。
    pub id: String,
    /// 展示名。
    pub label: String,
    /// closed/open。
    pub kind: super::arch_spec::ArchDomainKind,
    /// 文件数。
    pub file_count: usize,
    /// LOC 汇总。
    pub loc: u64,
    /// 按边界角色和路径排序的文件。
    pub files: Vec<DomainFile>,
    /// 域级异味。
    pub smells: Vec<String>,
    /// Martin 不稳定性。
    pub instability: f64,
}

/// Shared Dock 中的一个分组。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainDockGroup {
    /// Dock ID。
    pub id: DomainDockId,
    /// 展示名。
    pub label: String,
    /// 文件列表。
    pub files: Vec<DomainFile>,
}

/// 全局物理/逻辑对齐指标。
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DomainGovernanceMetrics {
    /// V-measure。
    pub v_measure: f64,
    /// 同质性。
    pub homogeneity: f64,
    /// 完整性。
    pub completeness: f64,
    /// 平均 Eaddy 关注点散射度。
    pub mean_dos: f64,
    /// 平均目录聚焦度。
    pub mean_dof: f64,
    /// 加权目录纯度。
    pub directory_purity: f64,
}

/// 跨域依赖及四态规则反射。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DomainGovernanceEdge {
    /// 来源域。
    pub src: String,
    /// 目标域。
    pub dst: String,
    /// 四态。
    pub state: ReflexionState,
    /// 原始引用数。
    pub ref_count: usize,
    /// 贡献该域间边的不同有向文件对数。
    #[serde(default)]
    pub unique_file_pairs: usize,
    /// 按关系名分类的原始引用计数。
    #[serde(default)]
    pub relation_counts: BTreeMap<String, usize>,
    /// 启发式推断（`Confidence::Inferred`）的原始引用边数。
    #[serde(default)]
    pub inferred_ref_count: usize,
    /// 测试 / 构建开发作用域（`Test` / `BuildDev`）的原始引用边数。
    #[serde(default)]
    pub test_ref_count: usize,
    /// 最多十条定位证据。
    pub sample_callsites: Vec<PathEdge>,
    /// 可选违规原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// 文件级耦合边，用于角色分区图内部连线。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainFileEdge {
    /// 来源文件。
    pub src: String,
    /// 目标文件。
    pub dst: String,
    /// 去重引用数。
    pub ref_count: usize,
    /// 定位证据。
    pub sample_callsites: Vec<PathEdge>,
    /// 按关系名（如 `calls`/`imports`）分类的引用计数，稳定有序。
    #[serde(default)]
    pub relations: BTreeMap<String, usize>,
    /// 同一业务域内是否跨角色越界：逆向依赖或跳过相邻角色列。
    #[serde(default)]
    pub boundary_violation: bool,
    /// 启发式推断（`Confidence::Inferred`）的原始引用边数。
    #[serde(default)]
    pub inferred_ref_count: usize,
    /// 测试 / 构建开发作用域（`Test` / `BuildDev`）的原始引用边数。
    #[serde(default)]
    pub test_ref_count: usize,
}

/// 图 2 的统一治理投影。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DomainGovernanceView {
    /// 业务域。
    pub domains: Vec<DomainGovernanceDomain>,
    /// 共享底座与未归属 Dock。
    pub dock: Vec<DomainDockGroup>,
    /// 跨域依赖。
    pub edges: Vec<DomainGovernanceEdge>,
    /// 文件级依赖。
    pub file_edges: Vec<DomainFileEdge>,
    /// 随投影同步下发的单文件展开数据（类型卡片 + 关键入口符号），按文件路径稳定排序。
    #[serde(default)]
    pub file_symbols: Vec<super::domain::DomainFileSymbols>,
    /// 展开文件内部类型之间的结构边（字段组合/实现/继承/签名引用），稳定排序。
    #[serde(default)]
    pub symbol_edges: Vec<super::domain::DomainEdge>,
    /// 冲突、泄露、低置信与孤儿审计队列。
    pub audit_queue: Vec<DomainAuditItem>,
    /// 全局对齐指标。
    pub metrics: DomainGovernanceMetrics,
    /// 可选规则反射叠加。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reflexion: Option<ReflexionView>,
    /// 样本不足、通道降级等提醒。
    pub warnings: Vec<String>,
    /// 审计或文件边是否被预算截断。
    pub truncated: bool,
}

/// 归属引擎参数。配置中的 `[discovery]` 会覆盖默认通道参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DomainEngineOptions {
    /// 五信号参数。
    pub discovery: super::arch_spec::DiscoveryConfig,
    /// PPR 覆盖阈值。
    pub coverage_threshold: f64,
    /// 最大全局传播轮数。
    pub max_iterations: usize,
    /// 审计队列上限。
    pub audit_limit: usize,
    /// 是否输出测试文件并继承生产主域；同时决定 `file_edges` 是否纳入 `EdgeScope::Test`
    /// 引用（`false` 等价于对文件边应用 `hide_tests: true`）。
    pub include_tests: bool,
    /// 是否启用共享底座自动剥离；消融基准可关闭。
    pub guardrails: bool,
    /// 是否启用词法通道。
    pub lexical: bool,
    /// 是否启用共变通道。
    pub cochange: bool,
    /// 是否提取业务锚点；消融基准可关闭。
    pub anchors: bool,
    /// 是否执行阻尼 PPR；关闭时只保留直接种子。
    pub ppr: bool,
    /// 是否对孤儿执行确定性 Leiden CPM。
    pub leiden: bool,
    /// 是否只保留 AST 直接抽取的边：用于 `file_edges` 过滤 `Confidence::Inferred` 启发式推断。
    pub exact_only: bool,
}

impl Default for DomainEngineOptions {
    fn default() -> Self {
        Self {
            discovery: super::arch_spec::DiscoveryConfig::default(),
            coverage_threshold: 0.08,
            max_iterations: 25,
            audit_limit: 500,
            include_tests: true,
            guardrails: true,
            lexical: true,
            cochange: true,
            anchors: true,
            ppr: true,
            leiden: true,
            exact_only: false,
        }
    }
}

/// 稀疏行矩阵：行下标对应稳定文件字典，列下标为目标文件。
pub(crate) type SparseMatrix = Vec<BTreeMap<usize, f64>>;

/// 引擎内部共享的文件与亲和数据。
pub(crate) struct AffinityData {
    pub(crate) files: Vec<String>,
    pub(crate) production: Vec<bool>,
    pub(crate) loc: Vec<u64>,
    pub(crate) languages: Vec<String>,
    pub(crate) churn_score: Vec<f64>,
    pub(crate) revision_count: Vec<f64>,
    pub(crate) structural: SparseMatrix,
    pub(crate) lexical: SparseMatrix,
    pub(crate) cochange: SparseMatrix,
    pub(crate) lexical_terms: Vec<BTreeMap<String, f64>>,
    pub(crate) structural_evidence: BTreeMap<(usize, usize), Vec<String>>,
    pub(crate) cochange_evidence: BTreeMap<(usize, usize), String>,
    pub(crate) incoming_production: Vec<BTreeSet<usize>>,
    pub(crate) outgoing_production: Vec<BTreeSet<usize>>,
}

impl AffinityData {
    pub(crate) fn len(&self) -> usize {
        self.files.len()
    }
}

/// 一个互斥业务锚点种子群。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AnchorGroup {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) files: BTreeSet<usize>,
    pub(crate) evidence: BTreeSet<String>,
    /// 命中显式 `[domains.<id>].anchors` 时的已知域。
    pub(crate) explicit_domain: Option<String>,
}

/// 引擎内部候选归属；最终转换为公开 [`DomainFile`]。
#[derive(Debug, Clone)]
pub(crate) struct CandidateAssignment {
    pub(crate) domain: Option<usize>,
    pub(crate) scores: Vec<(usize, f64)>,
    pub(crate) locked: bool,
    pub(crate) anchor_direct: bool,
    pub(crate) dock: Option<DomainDockId>,
    pub(crate) tier: DomainProvenanceTier,
}

/// PPR 稀疏状态，供全量与局部 ACL 重算共用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PprState {
    /// 稳定文件字典。
    pub files: Vec<String>,
    /// 候选域 ID。
    pub domains: Vec<String>,
    /// 每文件 Top-4 `(域下标, 得分)`。
    pub scores: Vec<Vec<(u32, f64)>>,
    /// 本轮全局传播轮数。
    pub iterations: usize,
    /// 局部 ACL 使用的融合矩阵，不进入 JSON 合约。
    #[serde(skip)]
    pub(crate) fused: SparseMatrix,
    /// 每文件重启种子。
    #[serde(skip)]
    pub(crate) seeds: Vec<BTreeMap<usize, f64>>,
    /// 吸收态锁定域。
    #[serde(skip)]
    pub(crate) locked: Vec<Option<usize>>,
    /// 阻尼重启概率。
    #[serde(skip)]
    pub(crate) alpha: f64,
}
