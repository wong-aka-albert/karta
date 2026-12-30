//! 按需业务 ICFG 的纯数据、缓存与事务一致性引擎。
//!
//! CFG 的语法降级由语言 provider 完成；本模块只消费降级结果或图内摘要。
//! `(file_hash, fn_id)`  LRU 让文件内容变化天然失效，预算边界始终粘贴摘要，
//! 不因截断而丢掉深层副作用。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::cfg::{
    BranchSemantic, BusinessCfg, CfgEdgeKind as ProviderEdgeKind, CfgExtractorRegistry,
    CfgNodeKind as ProviderNodeKind, FnCfgTarget,
};
use crate::flow::{FlowEdgeKind, FlowOptions, entry_flow_view};
use karta_index::extract::SourceFile;
use karta_model::effects::{EffectModality, SummarizedEffect};
use karta_model::graph::{Graph, Node, NodeKind, Relation};
use karta_model::pipeline::{DiBinding, EffectKind, FlowFileFacts, RawEffect, TxPropagation};

/// 源码供应接口；Native 在宿主实现，WASM 不实现磁盘读取。
pub trait SourceReader: Send + Sync {
    fn read_source(&self, rel_path: &str) -> karta_model::Result<Option<SourceSlice>>;
}

/// 一次按需读取的源码切片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSlice {
    pub path: String,
    pub hash: String,
    pub language: karta_model::Language,
    pub source: String,
}

/// 全 ICFG、预构快照与纯摘要降级的统一标识。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisMode {
    FullIcfg,
    CachedSnapshot,
    #[default]
    DegradedSummaryOnly,
}

/// 多态消歧证据等级；ExactCompiler 为 Phase 4 预留。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchProvenance {
    ExactCompiler,
    DiContainerBound,
    LocalTypeInferred,
    RtaInstantiated,
    UnresolvedDynamic,
}

/// 固定四条业务泳道。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowLaneKind {
    Client,
    Middleware,
    #[default]
    Domain,
    DataCache,
}

/// 单个副作用在特定路径上的终态。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectStatus {
    #[default]
    Pending,
    Committed,
    RolledBack,
}

/// 同源投影共用的副作用记录。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowEffect {
    pub kind: EffectKind,
    pub resource: String,
    pub modality: EffectModality,
    pub status: EffectStatus,
    pub tx_escaped: bool,
    pub transactional_outbox: bool,
    pub idempotent: bool,
    pub propagation: TxPropagation,
    pub consistency_risk: Option<String>,
    /// 声明式事务的 `rollbackFor` 规则（简单类名）。
    pub rollback_for: Vec<String>,
    /// 声明式事务的 `noRollbackFor` 规则。
    pub no_rollback_for: Vec<String>,
    /// 受检异常默认提交（Spring 语义）。
    pub checked_exception_commits: bool,
    /// 正常返回时由代理提交（声明式事务）。
    pub auto_commit_on_return: bool,
}

impl Default for FlowEffect {
    fn default() -> Self {
        Self {
            kind: EffectKind::StateMut,
            resource: String::new(),
            modality: EffectModality::May,
            status: EffectStatus::Pending,
            tx_escaped: false,
            transactional_outbox: false,
            idempotent: false,
            propagation: TxPropagation::None,
            consistency_risk: None,
            rollback_for: Vec::new(),
            no_rollback_for: Vec::new(),
            checked_exception_commits: false,
            auto_commit_on_return: false,
        }
    }
}

impl FlowEffect {
    pub fn from_raw(raw: &RawEffect) -> Self {
        Self {
            kind: raw.kind,
            resource: raw.resource.clone(),
            modality: if raw.conditional {
                EffectModality::May
            } else {
                EffectModality::Must
            },
            status: EffectStatus::Pending,
            tx_escaped: raw.tx_escaped,
            transactional_outbox: raw.transactional_outbox,
            idempotent: raw.idempotent,
            propagation: raw.propagation,
            consistency_risk: None,
            rollback_for: raw.rollback_for.clone(),
            no_rollback_for: raw.no_rollback_for.clone(),
            checked_exception_commits: raw.checked_exception_commits,
            auto_commit_on_return: raw.auto_commit_on_return,
        }
    }

    pub fn from_summary(summary: &SummarizedEffect) -> Self {
        Self {
            kind: summary.kind,
            resource: summary.resource.clone(),
            modality: summary.modality,
            status: EffectStatus::Committed,
            ..Self::default()
        }
    }

    pub fn signature(&self) -> String {
        format!("{:?}:{}:{:?}", self.kind, self.resource, self.status)
    }
}

/// ICFG 节点类型；包含动态网关与截断边界两个跨过程专用类型。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IcfgNodeKind {
    Entry,
    ActionBlock,
    CallSite,
    BranchHead,
    LoopHeader,
    EffectPrim,
    Continuation,
    EarlyExit,
    NormalExit,
    ExceptionExit,
    #[default]
    OpaqueStep,
    DynamicGateway,
    DynamicSink,
    Truncated,
}

/// ICFG 边类型。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IcfgEdgeKind {
    #[default]
    Next,
    True,
    False,
    Exception,
    Call,
    Return,
    BackEdge,
}

/// 语义压缩合并前的原始节点位置；供前端源码核实与悬停。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergedSpan {
    pub id: String,
    pub label: String,
    pub file: String,
    pub line: u32,
}

/// 业务流节点，字段直接供四种前端投影与 MCP 使用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IcfgNode {
    pub id: String,
    pub label: String,
    pub kind: IcfgNodeKind,
    pub lane: FlowLaneKind,
    pub fn_id: Option<String>,
    pub file: String,
    pub line: u32,
    pub predicate: Option<String>,
    pub http_status: Option<u16>,
    pub effects: Vec<FlowEffect>,
    pub is_back_edge: bool,
    pub folded_pure: bool,
    pub dispatch_provenance: Option<DispatchProvenance>,
    /// 早退/异常出口抛出的异常类型（来自 `MayThrowFact`；`throw new IOException(…)` → `IOException`）。
    pub exception_type: Option<String>,
    /// 被折叠调用可展开到的被调函数稳定 ID；`None` 表示不可继续展开。
    pub expand_target: Option<String>,
    /// 在所有可达路径上唯一归属的事务 `TxBegin` 节点 ID；歧义或事务外为 `None`。
    pub tx_scope: Option<String>,
    /// 语义压缩后的原始节点列表（首项即本节点自身）；未合并时为空。
    pub merged_spans: Vec<MergedSpan>,
}

impl Default for IcfgNode {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            kind: IcfgNodeKind::OpaqueStep,
            lane: FlowLaneKind::Domain,
            fn_id: None,
            file: String::new(),
            line: 0,
            predicate: None,
            http_status: None,
            effects: Vec::new(),
            is_back_edge: false,
            folded_pure: false,
            dispatch_provenance: None,
            exception_type: None,
            expand_target: None,
            tx_scope: None,
            merged_spans: Vec::new(),
        }
    }
}

/// 有界 ICFG 边；`converges_to` 让决策树引用既有汇合节点而不复制子树。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IcfgEdge {
    pub src: String,
    pub dst: String,
    pub kind: IcfgEdgeKind,
    pub label: Option<String>,
    pub is_back_edge: bool,
    pub converges_to: Option<String>,
}

/// 按需构建的跨过程业务图。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BusinessIcfg {
    pub entry_id: String,
    pub nodes: Vec<IcfgNode>,
    pub edges: Vec<IcfgEdge>,
    pub truncated: bool,
    pub truncate_reason: Option<String>,
    pub warnings: Vec<String>,
}

impl BusinessIcfg {
    pub fn normalize(&mut self) {
        self.nodes.sort_by(|left, right| left.id.cmp(&right.id));
        self.nodes.dedup_by(|left, right| left.id == right.id);
        self.edges.sort_by(|left, right| {
            left.src
                .cmp(&right.src)
                .then_with(|| left.dst.cmp(&right.dst))
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.label.cmp(&right.label))
        });
        self.edges.dedup();
        for node in &mut self.nodes {
            node.effects.sort();
            node.effects.dedup();
        }
        self.warnings.sort();
        self.warnings.dedup();
    }

    pub fn node(&self, id: &str) -> Option<&IcfgNode> {
        self.nodes.iter().find(|node| node.id == id)
    }
}

/// LRU 中保存的函数级 CFG/ICFG 片段，不含任何磁盘句柄。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcfgFragment {
    pub nodes: Vec<IcfgNode>,
    pub edges: Vec<IcfgEdge>,
    /// 聚焦降级后保留的源码行区间（与缓存条目一起保存，确保缓存命中与未命中语义一致）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub focused_line_spans: Vec<(u32, u32)>,
}

#[derive(Debug, Default)]
struct CacheInner {
    values: BTreeMap<(String, String), IcfgFragment>,
    order: VecDeque<(String, String)>,
}

/// 有界函数缓存，默认 256；命中会提升为最近使用。
#[derive(Debug)]
pub struct LazyCfgCache {
    capacity: usize,
    inner: Mutex<CacheInner>,
}

impl Default for LazyCfgCache {
    fn default() -> Self {
        Self::new(256)
    }
}

impl LazyCfgCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.clamp(1, 4_096),
            inner: Mutex::new(CacheInner::default()),
        }
    }

    pub fn get(&self, file_hash: &str, fn_id: &str) -> Option<IcfgFragment> {
        let key = (file_hash.to_string(), fn_id.to_string());
        let mut guard = self.inner.lock().ok()?;
        let value = guard.values.get(&key).cloned();
        if value.is_some() {
            guard.order.retain(|existing| existing != &key);
            guard.order.push_back(key);
        }
        value
    }

    pub fn insert(&self, file_hash: &str, fn_id: &str, fragment: IcfgFragment) {
        let key = (file_hash.to_string(), fn_id.to_string());
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        guard.order.retain(|existing| existing != &key);
        guard.order.push_back(key.clone());
        guard.values.insert(key, fragment);
        while guard.values.len() > self.capacity {
            let Some(oldest) = guard.order.pop_front() else {
                break;
            };
            guard.values.remove(&oldest);
        }
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map_or(0, |guard| guard.values.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.values.clear();
            guard.order.clear();
        }
    }
}

/// 多态候选解析结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchResolution {
    pub provenance: DispatchProvenance,
    pub candidates: Vec<String>,
    pub collapsed: bool,
}

/// L1–L4 消歧：DI 唯一绑定（含 `@Primary`）优先，其次局部唯一调用，再取生产实现交集。
///
/// `interface_id` 既可以是完整符号 ID，也可以是简单类名；匹配一律按 `::` 边界，
/// 不会用前缀子串错配（`Order` 不能命中 `OrderService`）。同类自调用绑定是
/// “绕过代理”的证据，不作为 DI 分派证据。
pub fn resolve_dispatch(
    graph: &Graph,
    interface_id: &str,
    method: &str,
    direct_candidates: &[String],
) -> DispatchResolution {
    let flow = graph.flow_index.as_ref();
    let interface_label = graph
        .node(interface_id)
        .map(|node| node.label.as_str())
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| simple_type_name(interface_id));
    let mut di: BTreeSet<String> = BTreeSet::new();
    let mut primary: BTreeSet<String> = BTreeSet::new();
    for facts in flow.into_iter().flat_map(|flow| flow.files.values()) {
        for binding in &facts.di_bindings {
            if binding.self_invocation
                || !same_type(&binding.interface, interface_id, interface_label)
            {
                continue;
            }
            for node in graph.nodes().filter(|node| {
                !node.is_test_heuristic()
                    && matches!(
                        node.kind,
                        karta_model::NodeKind::Function | karta_model::NodeKind::Method
                    )
                    && node.label == method
                    && symbol_in_scope(&node.id, &binding.implementation)
            }) {
                di.insert(node.id.clone());
                if binding.primary {
                    primary.insert(node.id.clone());
                }
            }
        }
    }
    if di.len() == 1 {
        return DispatchResolution {
            provenance: DispatchProvenance::DiContainerBound,
            candidates: di.into_iter().collect(),
            collapsed: false,
        };
    }
    // `@Primary` 唯一优先于按名字猜。
    if di.len() > 1 && primary.len() == 1 {
        return DispatchResolution {
            provenance: DispatchProvenance::DiContainerBound,
            candidates: primary.into_iter().collect(),
            collapsed: false,
        };
    }
    let production: Vec<String> = direct_candidates
        .iter()
        .filter(|id| graph.node(id).is_some_and(|node| !node.is_test_heuristic()))
        .cloned()
        .collect();
    if production.len() == 1 {
        return DispatchResolution {
            provenance: DispatchProvenance::LocalTypeInferred,
            candidates: production,
            collapsed: false,
        };
    }
    if !production.is_empty() {
        return DispatchResolution {
            provenance: if production.len() <= 3 {
                DispatchProvenance::RtaInstantiated
            } else {
                DispatchProvenance::UnresolvedDynamic
            },
            collapsed: production.len() > 3,
            candidates: production,
        };
    }
    DispatchResolution {
        provenance: DispatchProvenance::UnresolvedDynamic,
        candidates: Vec::new(),
        collapsed: false,
    }
}

/// 符号/类型 ID 的简单名（最后一段）。
fn simple_type_name(id: &str) -> &str {
    id.rsplit("::").next().unwrap_or(id).trim()
}

/// 两个类型标识是否指同一类型（完整 ID、简单名或 `::` 边界后缀）。
fn same_type(candidate: &str, full: &str, label: &str) -> bool {
    if candidate == full || candidate == label {
        return true;
    }
    let simple = simple_type_name(candidate);
    if !simple.is_empty() && simple == label {
        return true;
    }
    candidate.ends_with(&format!("::{label}")) || full.ends_with(&format!("::{candidate}"))
}

/// `id` 是否就是 `scope` 或以 `scope::` 为边界落在它下面。
fn symbol_in_scope(id: &str, scope: &str) -> bool {
    if scope.is_empty() {
        return false;
    }
    id == scope
        || id.starts_with(&format!("{scope}::"))
        || id.contains(&format!("::{scope}::"))
        || id.ends_with(&format!("::{scope}"))
}

/// 无 CFG/源码时，从静态调用边与 FlowIndex 构造摘要 ICFG。
pub fn build_summary_icfg(graph: &Graph, entry: &str, options: &FlowOptions) -> BusinessIcfg {
    let legacy = entry_flow_view(graph, Some(&entry.to_string()), options);
    let mut icfg = BusinessIcfg {
        entry_id: entry.to_string(),
        ..BusinessIcfg::default()
    };
    for node in legacy.nodes {
        let effects = graph
            .flow_index
            .as_ref()
            .map(|flow| {
                flow.effect_summary
                    .effects_for(&node.id)
                    .iter()
                    .map(FlowEffect::from_summary)
                    .collect()
            })
            .unwrap_or_default();
        let is_client = graph
            .out_edges(&node.id)
            .any(|edge| edge.relation == Relation::CallsEndpoint && edge.dst == entry);
        let lane = if is_client {
            FlowLaneKind::Client
        } else if node.kind == karta_model::NodeKind::DbTable
            || node.kind == karta_model::NodeKind::EventChannel
        {
            FlowLaneKind::DataCache
        } else {
            FlowLaneKind::Domain
        };
        icfg.nodes.push(IcfgNode {
            id: node.id.clone(),
            label: node.label,
            kind: if node.is_utility {
                IcfgNodeKind::ActionBlock
            } else {
                IcfgNodeKind::CallSite
            },
            lane,
            fn_id: Some(node.id),
            file: node.file,
            line: node.line,
            predicate: None,
            http_status: None,
            effects,
            is_back_edge: false,
            folded_pure: node.is_utility,
            dispatch_provenance: None,
            exception_type: None,
            expand_target: None,
            tx_scope: None,
            merged_spans: Vec::new(),
        });
    }
    for step in legacy.steps {
        let converges_to = (step.edge_kind == FlowEdgeKind::Revisit).then(|| step.dst.clone());
        icfg.edges.push(IcfgEdge {
            src: step.src,
            dst: step.dst,
            kind: match step.edge_kind {
                FlowEdgeKind::BackEdge => IcfgEdgeKind::BackEdge,
                _ => IcfgEdgeKind::Call,
            },
            label: None,
            is_back_edge: step.edge_kind == FlowEdgeKind::BackEdge,
            converges_to,
        });
    }
    if icfg.nodes.is_empty()
        && let Some(node) = graph.node(entry)
    {
        icfg.nodes.push(IcfgNode {
            id: node.id.clone(),
            label: node.label.clone(),
            fn_id: Some(node.id.clone()),
            file: node.file.clone(),
            line: node.line,
            ..IcfgNode::default()
        });
    }
    // 没有语法终态时保留一个显式正常出口，Outcome Matrix 不会假装知道更多分支。
    if !icfg.nodes.is_empty()
        && !icfg.nodes.iter().any(|node| {
            matches!(
                node.kind,
                IcfgNodeKind::NormalExit | IcfgNodeKind::EarlyExit | IcfgNodeKind::ExceptionExit
            )
        })
    {
        let exit_id = format!("{entry}::normal_exit");
        let sources: Vec<String> = icfg
            .nodes
            .iter()
            .filter(|node| {
                !icfg
                    .edges
                    .iter()
                    .any(|edge| edge.src == node.id && !edge.is_back_edge)
            })
            .map(|node| node.id.clone())
            .collect();
        for src in sources {
            icfg.edges.push(IcfgEdge {
                src,
                dst: exit_id.clone(),
                kind: IcfgEdgeKind::Return,
                ..IcfgEdge::default()
            });
        }
        icfg.nodes.push(IcfgNode {
            id: exit_id,
            label: "200 OK".into(),
            kind: IcfgNodeKind::NormalExit,
            http_status: Some(200),
            ..IcfgNode::default()
        });
    }
    icfg.truncated = legacy.truncated;
    icfg.truncate_reason = legacy.truncate_reason;
    icfg.normalize();
    icfg
}

/// 查询期 ICFG 构建选项；默认与交互预算一致。
#[derive(Debug, Clone, Default)]
pub struct IcfgBuildOptions {
    pub flow: FlowOptions,
    pub expanded_fn_ids: BTreeSet<String>,
}

/// 按需读取调用锥体并构建完整 ICFG。源码不可用时逐函数退化为带摘要的 OpaqueStep。
pub fn build_business_icfg(
    graph: &Graph,
    entry: &str,
    options: &IcfgBuildOptions,
    registry: &CfgExtractorRegistry,
    reader: &dyn SourceReader,
    cache: &LazyCfgCache,
) -> BusinessIcfg {
    let mut builder = IcfgBuilder {
        graph,
        options,
        registry,
        reader,
        cache,
        sources: BTreeMap::new(),
        fragments: BTreeMap::new(),
        depths: BTreeMap::new(),
        root_focus_lines: BTreeMap::new(),
        focused_line_spans: BTreeMap::new(),
        warnings: Vec::new(),
        truncated: false,
        truncate_reason: None,
    };
    builder.build(entry)
}

struct IcfgBuilder<'a> {
    graph: &'a Graph,
    options: &'a IcfgBuildOptions,
    registry: &'a CfgExtractorRegistry,
    reader: &'a dyn SourceReader,
    cache: &'a LazyCfgCache,
    sources: BTreeMap<String, Option<SourceSlice>>,
    fragments: BTreeMap<String, IcfgFragment>,
    depths: BTreeMap<String, usize>,
    root_focus_lines: BTreeMap<String, u32>,
    focused_line_spans: BTreeMap<String, Vec<(u32, u32)>>,
    warnings: Vec<String>,
    truncated: bool,
    truncate_reason: Option<String>,
}

fn error_check_edge_label(cfg: &BusinessCfg, src: &str, kind: ProviderEdgeKind) -> Option<String> {
    let branch = cfg.nodes.iter().find(|node| node.id == src)?;
    if branch.branch_semantic != Some(BranchSemantic::ErrorCheck) || !branch.label.ends_with('?') {
        return None;
    }
    match kind {
        ProviderEdgeKind::BranchTrue => Some("失败".to_string()),
        ProviderEdgeKind::BranchFalse => Some("正常".to_string()),
        _ => None,
    }
}

impl IcfgBuilder<'_> {
    fn build(&mut self, entry: &str) -> BusinessIcfg {
        let roots: Vec<String> = match self.graph.node(entry).map(|node| node.kind) {
            Some(NodeKind::ApiEndpoint) => {
                let mut edges: Vec<&karta_model::Edge> = self
                    .graph
                    .out_edges(entry)
                    .filter(|edge| edge.relation == Relation::HandledBy)
                    .collect();
                edges.sort_by(|left, right| {
                    left.dst
                        .cmp(&right.dst)
                        .then_with(|| left.line.cmp(&right.line))
                });
                let mut lines_by_dst: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
                let mut ordered_roots: Vec<String> = Vec::new();
                for edge in &edges {
                    if !ordered_roots.contains(&edge.dst) {
                        ordered_roots.push(edge.dst.clone());
                    }
                    if let Some(dst_node) = self.graph.node(&edge.dst)
                        && edge.file.as_deref() == Some(dst_node.file.as_str())
                        && edge.line > dst_node.line
                        && edge.line <= dst_node.end_line
                    {
                        lines_by_dst
                            .entry(edge.dst.clone())
                            .or_default()
                            .insert(edge.line);
                    }
                }
                for (dst, lines) in lines_by_dst {
                    if lines.len() == 1
                        && let Some(&line) = lines.iter().next()
                    {
                        self.root_focus_lines.insert(dst, line);
                    }
                }
                ordered_roots
            }
            Some(NodeKind::EventChannel) => self
                .graph
                .out_edges(entry)
                .filter(|edge| edge.relation == Relation::SubscribesEvent)
                .map(|edge| edge.dst.clone())
                .collect(),
            _ => vec![entry.to_string()],
        };
        let mut queue: VecDeque<(String, usize)> = roots
            .iter()
            .filter(|id| {
                self.graph.node(id).is_some_and(|node| {
                    matches!(node.kind, NodeKind::Function | NodeKind::Method)
                        && !node.is_test_heuristic()
                })
            })
            .map(|id| (id.clone(), 0))
            .collect();
        let max_depth = self.options.flow.max_depth.clamp(1, 12);
        let max_nodes = self.options.flow.max_nodes.clamp(10, 400);
        // endpoint/EventChannel 根在片段之后接线，先保留它的份额，避免最后越过上限。
        let endpoint_reserve = usize::from(self.graph.node(entry).is_some_and(|node| {
            matches!(node.kind, NodeKind::ApiEndpoint | NodeKind::EventChannel)
        }));
        // 多态调用点会在片段之后追加 DynamicGateway。端点入口之外再保留一个
        // 后接线份额，避免“片段 + 网关 == max_nodes”时恰好挤掉 entry_id；
        // 更多网关仍由下面的硬上限检查统一降级。
        let post_wiring_reserve = endpoint_reserve;
        let fragment_max_nodes =
            max_nodes.saturating_sub(endpoint_reserve.saturating_add(post_wiring_reserve));
        let mut node_budget = 0_usize;
        while let Some((fn_id, depth)) = queue.pop_front() {
            if self.depths.get(&fn_id).is_some_and(|old| *old <= depth) {
                continue;
            }
            self.depths.insert(fn_id.clone(), depth);
            let Some(node) = self.graph.node(&fn_id) else {
                continue;
            };
            // 预算耗尽:整条 BFS 停止,不再为排队中的函数追加 `Truncated` 边界。
            // 旧实现每弹出一个函数就再写 2 个节点,`max_nodes` 形同虚设。
            if node_budget >= fragment_max_nodes {
                self.note_truncation("max_nodes");
                break;
            }
            let has_children = self.graph.out_edges(&fn_id).any(|edge| {
                edge.relation == Relation::Calls && edge.scope == karta_model::EdgeScope::Production
            });
            let must_truncate = depth >= max_depth && has_children;
            let expanded = self.options.expanded_fn_ids.contains(&fn_id);
            let summary_pure = self
                .graph
                .flow_index
                .as_ref()
                .and_then(|flow| flow.summary(&fn_id))
                .is_some_and(|summary| summary.is_pure_utility)
                && !expanded;
            // 默认折叠跨函数调用：只有入口根函数与用户显式展开的目标加载完整 CFG。
            let fold_summary = summary_pure || (depth > 0 && !expanded);
            let candidate = if must_truncate {
                self.note_truncation("max_depth");
                self.truncated_fragment(node)
            } else if fold_summary {
                self.folded_fragment(node, summary_pure)
            } else {
                self.load_fragment(node)
            };
            if node_budget.saturating_add(candidate.nodes.len()) > fragment_max_nodes {
                self.note_truncation("max_nodes");
                // 首个函数本身过大也不能豁免：至少保留可识别的 Entry 与携带
                // 跨过程摘要的 Truncated 边界；剩余不足两个节点则不再追加。
                if node_budget.saturating_add(2) <= fragment_max_nodes {
                    self.fragments.insert(fn_id, self.truncated_fragment(node));
                }
                break;
            }
            node_budget = node_budget.saturating_add(candidate.nodes.len());
            self.fragments.insert(fn_id.clone(), candidate);
            // 折叠摘要与深度截断都不再展开子函数:折叠片段没有 `CallSite`,
            // 继续展开只会得到无法接线的孤立子图碎片。
            if must_truncate || fold_summary {
                continue;
            }
            let mut children: Vec<&karta_model::Edge> = self
                .graph
                .out_edges(&fn_id)
                .filter(|edge| {
                    edge.relation == Relation::Calls
                        && edge.scope == karta_model::EdgeScope::Production
                        && self.edge_in_focused_scope(&edge.src, edge.line)
                        && self.graph.node(&edge.dst).is_some_and(|node| {
                            matches!(node.kind, NodeKind::Function | NodeKind::Method)
                                && !node.is_test_heuristic()
                        })
                })
                .collect();
            children.sort_by(|left, right| {
                left.line
                    .cmp(&right.line)
                    .then_with(|| left.dst.cmp(&right.dst))
            });
            for child in children {
                queue.push_back((child.dst.clone(), depth + 1));
            }
        }

        let mut icfg = BusinessIcfg {
            entry_id: entry.to_string(),
            truncated: self.truncated,
            truncate_reason: self.truncate_reason.clone(),
            warnings: std::mem::take(&mut self.warnings),
            ..BusinessIcfg::default()
        };
        for fragment in self.fragments.values() {
            icfg.nodes.extend(fragment.nodes.clone());
            icfg.edges.extend(fragment.edges.clone());
        }
        self.strip_self_invocation_proxies(&mut icfg);
        self.wire_calls(&mut icfg);
        if self
            .graph
            .node(entry)
            .is_some_and(|node| matches!(node.kind, NodeKind::ApiEndpoint | NodeKind::EventChannel))
            && icfg.nodes.len() >= max_nodes
        {
            self.note_truncation("max_nodes");
        }
        if let Some(node) = self.graph.node(entry)
            && matches!(node.kind, NodeKind::ApiEndpoint | NodeKind::EventChannel)
            && icfg.nodes.len() < max_nodes
        {
            icfg.nodes.push(IcfgNode {
                id: entry.to_string(),
                label: node.label.clone(),
                kind: IcfgNodeKind::Entry,
                lane: FlowLaneKind::Domain,
                fn_id: Some(entry.to_string()),
                file: node.file.clone(),
                line: node.line,
                ..IcfgNode::default()
            });
            for root in &roots {
                if let Some(root_entry) = self.function_entry(root) {
                    icfg.edges.push(IcfgEdge {
                        src: entry.to_string(),
                        dst: root_entry,
                        kind: IcfgEdgeKind::Next,
                        ..IcfgEdge::default()
                    });
                }
            }
        } else if let Some(root_entry) = self.function_entry(entry) {
            icfg.entry_id = root_entry;
        }
        if self.options.flow.include_callers
            && self
                .graph
                .node(entry)
                .is_some_and(|node| node.kind == NodeKind::ApiEndpoint)
        {
            let mut callers: Vec<&karta_model::Edge> = self
                .graph
                .in_edges(entry)
                .filter(|edge| edge.relation == Relation::CallsEndpoint)
                .collect();
            callers.sort_by(|left, right| left.src.cmp(&right.src));
            for caller in callers {
                let Some(node) = self.graph.node(&caller.src) else {
                    continue;
                };
                if icfg.node(&caller.src).is_none() {
                    if icfg.nodes.len() >= max_nodes {
                        // 未装入的 caller 不能让总量越界；保留已接线的确定性前缀并明确截断。
                        self.note_truncation("max_nodes");
                        break;
                    }
                    icfg.nodes.push(IcfgNode {
                        id: caller.src.clone(),
                        label: node.label.clone(),
                        kind: IcfgNodeKind::CallSite,
                        lane: FlowLaneKind::Client,
                        fn_id: Some(node.id.clone()),
                        file: node.file.clone(),
                        line: caller.line,
                        effects: self.summary_effects(&node.id),
                        ..IcfgNode::default()
                    });
                }
                icfg.edges.push(IcfgEdge {
                    src: caller.src.clone(),
                    dst: entry.to_string(),
                    kind: IcfgEdgeKind::Call,
                    ..IcfgEdge::default()
                });
            }
        }
        self.prune_orphan_fragments(&mut icfg);
        if icfg.nodes.len() > max_nodes || icfg.node(&icfg.entry_id).is_none() {
            // 动态分派网关等后接线节点也受同一硬上限约束。无法安全保留原图时，
            // 明确降级为入口摘要边界，而不是按 ID 删除鉴权/分支后假装图仍完整。
            // 即使总数恰好等于预算，入口被后接线节点挤掉也必须走同一回退。
            self.note_truncation("max_nodes");
            let warnings = std::mem::take(&mut icfg.warnings);
            let mut fallback = BusinessIcfg {
                entry_id: entry.to_string(),
                truncated: true,
                truncate_reason: Some("max_nodes".into()),
                warnings,
                ..BusinessIcfg::default()
            };
            let endpoint_root = self
                .graph
                .node(entry)
                .filter(|node| matches!(node.kind, NodeKind::ApiEndpoint | NodeKind::EventChannel));
            if let Some(node) = endpoint_root {
                fallback.nodes.push(IcfgNode {
                    id: entry.to_string(),
                    label: node.label.clone(),
                    kind: IcfgNodeKind::Entry,
                    lane: FlowLaneKind::Domain,
                    fn_id: Some(entry.to_string()),
                    file: node.file.clone(),
                    line: node.line,
                    ..IcfgNode::default()
                });
            }
            if let Some(root) = roots.first().and_then(|id| self.graph.node(id)) {
                let fragment = self.truncated_fragment(root);
                if let Some(root_entry) = fragment.nodes.first().map(|node| node.id.clone()) {
                    if endpoint_root.is_some() {
                        fallback.edges.push(IcfgEdge {
                            src: entry.to_string(),
                            dst: root_entry,
                            kind: IcfgEdgeKind::Next,
                            ..IcfgEdge::default()
                        });
                    } else {
                        fallback.entry_id = root_entry;
                    }
                }
                fallback.nodes.extend(fragment.nodes);
                fallback.edges.extend(fragment.edges);
            }
            icfg = fallback;
        }
        icfg.truncated = self.truncated;
        icfg.truncate_reason = self.truncate_reason.clone();
        if icfg.nodes.is_empty() {
            return build_summary_icfg(self.graph, entry, &self.options.flow);
        }
        icfg.normalize();
        icfg
    }

    /// 记录第一次截断原因；`max_nodes` 是硬上界，优先于深度截断展示。
    fn note_truncation(&mut self, reason: &str) {
        self.truncated = true;
        match self.truncate_reason.as_deref() {
            Some("max_nodes") => {}
            Some(_) if reason != "max_nodes" => {}
            _ => self.truncate_reason = Some(reason.to_string()),
        }
    }

    /// 丢弃从未被接线的被调函数子图（孤立碎片）。
    ///
    /// 只按**整个函数片段**的连通性判定：调用方片段即使在截断边界之后也整体
    /// 保留（否则调用点之后的代码会凭空消失）；而被预算挡在门外、或被 DI 消歧
    /// 淘汰的函数片段没有任何跨片段边，整体丢弃，不再污染事务结算与路径枚举。
    fn prune_orphan_fragments(&self, icfg: &mut BusinessIcfg) {
        let Some(entry_key) = icfg
            .node(&icfg.entry_id)
            .map(|node| node.fn_id.clone().unwrap_or_else(|| node.id.clone()))
        else {
            return;
        };
        let owner: BTreeMap<String, String> = icfg
            .nodes
            .iter()
            .map(|node| {
                (
                    node.id.clone(),
                    node.fn_id.clone().unwrap_or_else(|| node.id.clone()),
                )
            })
            .collect();
        let mut adjacent: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for edge in &icfg.edges {
            let (Some(from), Some(to)) = (owner.get(&edge.src), owner.get(&edge.dst)) else {
                continue;
            };
            if from == to {
                continue;
            }
            adjacent.entry(from.clone()).or_default().insert(to.clone());
            adjacent.entry(to.clone()).or_default().insert(from.clone());
        }
        let mut kept: BTreeSet<String> = BTreeSet::new();
        let mut queue = VecDeque::from([entry_key]);
        while let Some(current) = queue.pop_front() {
            if !kept.insert(current.clone()) {
                continue;
            }
            if let Some(next) = adjacent.get(&current) {
                for key in next {
                    if !kept.contains(key) {
                        queue.push_back(key.clone());
                    }
                }
            }
        }
        let before = icfg.nodes.len();
        icfg.nodes
            .retain(|node| owner.get(&node.id).is_some_and(|key| kept.contains(key)));
        if icfg.nodes.len() == before {
            return;
        }
        icfg.edges.retain(|edge| {
            owner.get(&edge.src).is_some_and(|key| kept.contains(key))
                && owner.get(&edge.dst).is_some_and(|key| kept.contains(key))
        });
    }

    fn function_entry(&self, fn_id: &str) -> Option<String> {
        self.fragments.get(fn_id).and_then(|fragment| {
            fragment
                .nodes
                .iter()
                .find(|node| node.kind == IcfgNodeKind::Entry)
                .or_else(|| fragment.nodes.first())
                .map(|node| node.id.clone())
        })
    }

    fn truncated_fragment(&self, node: &Node) -> IcfgFragment {
        let id = format!("{}#truncated", node.id);
        IcfgFragment {
            nodes: vec![
                IcfgNode {
                    id: format!("{}#entry", node.id),
                    label: node.label.clone(),
                    kind: IcfgNodeKind::Entry,
                    fn_id: Some(node.id.clone()),
                    file: node.file.clone(),
                    line: node.line,
                    ..IcfgNode::default()
                },
                IcfgNode {
                    id: id.clone(),
                    label: format!("{} · summarized boundary", node.label),
                    kind: IcfgNodeKind::Truncated,
                    fn_id: Some(node.id.clone()),
                    file: node.file.clone(),
                    line: node.line,
                    effects: self.summary_effects(&node.id),
                    ..IcfgNode::default()
                },
            ],
            edges: vec![IcfgEdge {
                src: format!("{}#entry", node.id),
                dst: id,
                ..IcfgEdge::default()
            }],
            focused_line_spans: Vec::new(),
        }
    }

    /// 单张折叠调用摘要卡：既是该函数片段的入口也是返回终端，不伪造内部 `NormalExit`。
    fn folded_fragment(&self, node: &Node, pure_utility: bool) -> IcfgFragment {
        IcfgFragment {
            nodes: vec![IcfgNode {
                id: format!("{}#folded", node.id),
                label: node.label.clone(),
                kind: IcfgNodeKind::CallSite,
                lane: FlowLaneKind::Domain,
                fn_id: Some(node.id.clone()),
                file: node.file.clone(),
                line: node.line,
                effects: self.summary_effects(&node.id),
                folded_pure: pure_utility,
                expand_target: Some(node.id.clone()),
                ..IcfgNode::default()
            }],
            edges: Vec::new(),
            focused_line_spans: Vec::new(),
        }
    }

    fn edge_in_focused_scope(&self, src_fn: &str, edge_line: u32) -> bool {
        let Some(spans) = self.focused_line_spans.get(src_fn) else {
            return true;
        };
        spans
            .iter()
            .any(|&(start, end)| edge_line >= start && edge_line <= end)
    }

    fn load_fragment(&mut self, node: &Node) -> IcfgFragment {
        let source = match self.sources.get(&node.file) {
            Some(source) => source.clone(),
            None => {
                let source = self.reader.read_source(&node.file).unwrap_or(None);
                self.sources.insert(node.file.clone(), source.clone());
                source
            }
        };
        let Some(source) = source else {
            self.warnings.push(format!(
                "{}: source unavailable, summary fallback",
                node.file
            ));
            return self.opaque_fragment(node, "source_unavailable");
        };
        let focus_line = self.root_focus_lines.get(&node.id).copied();
        let cache_key = match focus_line {
            Some(line) => format!("{}@focus:{line}", node.id),
            None => node.id.clone(),
        };
        if let Some(cached) = self.cache.get(&source.hash, &cache_key) {
            if !cached.focused_line_spans.is_empty() {
                self.focused_line_spans
                    .insert(node.id.clone(), cached.focused_line_spans.clone());
            }
            return cached;
        }
        let target = FnCfgTarget::new(
            node.id.clone(),
            node.label.clone(),
            node.line,
            node.end_line.max(node.line),
        )
        .with_focus_line(focus_line);
        let file = SourceFile {
            path: &source.path,
            source: &source.source,
            language: source.language,
        };
        let cfg = self
            .registry
            .lower(&file, std::slice::from_ref(&target))
            .ok()
            .and_then(|mut values| values.pop())
            .unwrap_or_else(|| {
                BusinessCfg::opaque(
                    node.id.clone(),
                    node.file.clone(),
                    source.language,
                    node.line,
                    "cfg_lowering_failed",
                )
            });
        if cfg.has_opaque {
            self.warnings
                .push(format!("{}: CFG contains opaque steps", node.id));
        }
        let mut fragment = self.convert_cfg(node, &cfg);
        if !cfg.focused_spans.is_empty() {
            fragment.focused_line_spans = cfg.focused_spans.clone();
            self.focused_line_spans
                .insert(node.id.clone(), cfg.focused_spans);
        }
        self.cache
            .insert(&source.hash, &cache_key, fragment.clone());
        fragment
    }

    fn opaque_fragment(&self, node: &Node, reason: &str) -> IcfgFragment {
        let entry = format!("{}#entry", node.id);
        let opaque = format!("{}#opaque", node.id);
        let exit = format!("{}#exit:normal", node.id);
        IcfgFragment {
            nodes: vec![
                IcfgNode {
                    id: entry.clone(),
                    label: node.label.clone(),
                    kind: IcfgNodeKind::Entry,
                    fn_id: Some(node.id.clone()),
                    file: node.file.clone(),
                    line: node.line,
                    ..IcfgNode::default()
                },
                IcfgNode {
                    id: opaque.clone(),
                    label: reason.into(),
                    kind: IcfgNodeKind::OpaqueStep,
                    fn_id: Some(node.id.clone()),
                    file: node.file.clone(),
                    line: node.line,
                    effects: self.summary_effects(&node.id),
                    ..IcfgNode::default()
                },
                IcfgNode {
                    id: exit.clone(),
                    label: "200 OK".into(),
                    kind: IcfgNodeKind::NormalExit,
                    fn_id: Some(node.id.clone()),
                    file: node.file.clone(),
                    line: node.end_line,
                    http_status: Some(200),
                    ..IcfgNode::default()
                },
            ],
            edges: vec![
                IcfgEdge {
                    src: entry,
                    dst: opaque.clone(),
                    ..IcfgEdge::default()
                },
                IcfgEdge {
                    src: opaque,
                    dst: exit,
                    kind: IcfgEdgeKind::Return,
                    ..IcfgEdge::default()
                },
            ],
            focused_line_spans: Vec::new(),
        }
    }

    fn convert_cfg(&self, node: &Node, cfg: &BusinessCfg) -> IcfgFragment {
        let raw = self.raw_effects(&node.id);
        let mut fragment = IcfgFragment {
            focused_line_spans: Vec::new(),
            ..IcfgFragment::default()
        };
        for cfg_node in &cfg.nodes {
            let mut effects: Vec<FlowEffect> = cfg_node
                .effects
                .iter()
                .map(|effect| FlowEffect {
                    kind: effect.kind,
                    resource: effect.resource.clone(),
                    modality: EffectModality::Must,
                    ..FlowEffect::default()
                })
                .collect();
            effects.extend(
                raw.iter()
                    .filter(|effect| effect.line == cfg_node.line)
                    .map(FlowEffect::from_raw),
            );
            effects.sort();
            effects
                .dedup_by(|left, right| left.kind == right.kind && left.resource == right.resource);
            let kind = match cfg_node.kind {
                ProviderNodeKind::Entry => IcfgNodeKind::Entry,
                ProviderNodeKind::ActionBlock => IcfgNodeKind::ActionBlock,
                ProviderNodeKind::CallSite => IcfgNodeKind::CallSite,
                ProviderNodeKind::BranchHead => IcfgNodeKind::BranchHead,
                ProviderNodeKind::LoopHeader => IcfgNodeKind::LoopHeader,
                ProviderNodeKind::EffectPrim => IcfgNodeKind::EffectPrim,
                ProviderNodeKind::Continuation => IcfgNodeKind::Continuation,
                ProviderNodeKind::EarlyExit => IcfgNodeKind::EarlyExit,
                ProviderNodeKind::NormalExit => IcfgNodeKind::NormalExit,
                ProviderNodeKind::ExceptionExit => IcfgNodeKind::ExceptionExit,
                ProviderNodeKind::OpaqueStep => IcfgNodeKind::OpaqueStep,
            };
            // 出口节点的异常类型来自扫描事实(`throw new IOException(…)`),供事务策略结算使用。
            let exception_type =
                matches!(kind, IcfgNodeKind::EarlyExit | IcfgNodeKind::ExceptionExit)
                    .then(|| self.exception_type_at(&node.id, cfg_node.line))
                    .flatten();
            let status = status_from_label(&cfg_node.label).or(match kind {
                IcfgNodeKind::NormalExit => Some(200),
                IcfgNodeKind::ExceptionExit => Some(500),
                IcfgNodeKind::EarlyExit if cfg_node.propagates_error => Some(500),
                _ => None,
            });
            let lane = if kind == IcfgNodeKind::EffectPrim
                && effects.iter().any(|effect| {
                    matches!(
                        effect.kind,
                        EffectKind::DbRead
                            | EffectKind::DbWrite
                            | EffectKind::CacheRead
                            | EffectKind::CacheWrite
                            | EffectKind::CacheInvalidate
                            | EffectKind::EventEmit
                            | EffectKind::ExternalRead
                            | EffectKind::ExternalWrite
                    )
                }) {
                FlowLaneKind::DataCache
            } else {
                FlowLaneKind::Domain
            };
            fragment.nodes.push(IcfgNode {
                id: cfg_node.id.clone(),
                label: cfg_node.label.clone(),
                kind,
                lane,
                fn_id: Some(node.id.clone()),
                file: node.file.clone(),
                line: cfg_node.line,
                predicate: (kind == IcfgNodeKind::BranchHead).then(|| cfg_node.label.clone()),
                http_status: status,
                effects,
                is_back_edge: false,
                folded_pure: false,
                dispatch_provenance: cfg_node
                    .callee
                    .as_ref()
                    .map(|_| DispatchProvenance::LocalTypeInferred),
                exception_type,
                expand_target: None,
                tx_scope: None,
                merged_spans: Vec::new(),
            });
        }
        for edge in &cfg.edges {
            fragment.edges.push(IcfgEdge {
                src: edge.src.clone(),
                dst: edge.dst.clone(),
                kind: match edge.kind {
                    ProviderEdgeKind::Sequential => IcfgEdgeKind::Next,
                    ProviderEdgeKind::BranchTrue => IcfgEdgeKind::True,
                    ProviderEdgeKind::BranchFalse | ProviderEdgeKind::BranchCase => {
                        IcfgEdgeKind::False
                    }
                    ProviderEdgeKind::LoopEnter | ProviderEdgeKind::LoopExit => IcfgEdgeKind::Next,
                    ProviderEdgeKind::LoopBack => IcfgEdgeKind::BackEdge,
                    ProviderEdgeKind::Exception => IcfgEdgeKind::Exception,
                },
                label: error_check_edge_label(cfg, &edge.src, edge.kind),
                is_back_edge: edge.is_back_edge || edge.kind.is_back_edge(),
                converges_to: None,
            });
        }
        // 原语提取覆盖 CFG 降级器未识别的行；挂到最近的前驱节点，保证零漏报。
        let missing_effects: Vec<&RawEffect> = raw
            .iter()
            .filter(|effect| {
                !fragment.nodes.iter().any(|node| {
                    node.line == effect.line
                        && node.effects.iter().any(|existing| {
                            existing.kind == effect.kind && existing.resource == effect.resource
                        })
                })
            })
            .collect();
        for effect in missing_effects {
            if let Some(target) = fragment
                .nodes
                .iter_mut()
                .filter(|node| node.line <= effect.line)
                .max_by_key(|node| node.line)
            {
                target.effects.push(FlowEffect::from_raw(effect));
            } else if let Some(target) = fragment.nodes.first_mut() {
                target.effects.push(FlowEffect::from_raw(effect));
            }
        }
        inherit_early_exit_status(&mut fragment);
        fragment
    }

    fn raw_effects(&self, fn_id: &str) -> Vec<RawEffect> {
        self.graph
            .flow_index
            .as_ref()
            .into_iter()
            .flat_map(|flow| flow.files.values())
            .flat_map(|facts: &FlowFileFacts| facts.raw_effects.iter())
            .filter(|effect| effect.fn_id == fn_id)
            .cloned()
            .collect()
    }

    /// 出口行上抛出的异常类型；优先真正的异常类名(`*Exception`/`*Error`)。
    fn exception_type_at(&self, fn_id: &str, line: u32) -> Option<String> {
        let mut candidates: Vec<String> = self
            .graph
            .flow_index
            .as_ref()
            .into_iter()
            .flat_map(|flow| flow.files.values())
            .flat_map(|facts: &FlowFileFacts| facts.may_throw.iter())
            .filter(|fact| fact.fn_id == fn_id && fact.line == line)
            .map(|fact| fact.error_type.clone())
            .filter(|error| !error.is_empty())
            .collect();
        candidates.sort();
        candidates.dedup();
        if let Some(named) = candidates
            .iter()
            .find(|error| error.ends_with("Exception") || error.ends_with("Error"))
        {
            return Some(named.clone());
        }
        candidates.into_iter().next()
    }

    fn summary_effects(&self, fn_id: &str) -> Vec<FlowEffect> {
        self.graph
            .flow_index
            .as_ref()
            .map(|flow| {
                flow.effect_summary
                    .effects_for(fn_id)
                    .iter()
                    .map(FlowEffect::from_summary)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 自调用绕过事务代理：同类 `this.method()` 不经过 Spring 代理。
    ///
    /// 只有当被调函数的**全部**已加载调用点都是同类自调用时才抹掉它的声明式
    /// `TxBegin`；同一方法若还从别的类经代理调用，就保留事务语义。显式事务
    /// （`BEGIN`/`tx.begin()`）不受影响。
    fn strip_self_invocation_proxies(&self, icfg: &mut BusinessIcfg) {
        let Some(flow) = self.graph.flow_index.as_ref() else {
            return;
        };
        let mut bindings: Vec<&DiBinding> = flow
            .files
            .values()
            .flat_map(|facts| facts.di_bindings.iter())
            .filter(|binding| binding.self_invocation)
            .collect();
        if bindings.is_empty() {
            return;
        }
        bindings.sort();
        let mut bypassed: Vec<String> = Vec::new();
        for fn_id in self.fragments.keys() {
            // 业务入口本身就是代理入口，不能因为“调用者是同类”而丢掉事务。
            if self.depths.get(fn_id).copied() == Some(0) {
                continue;
            }
            if self.only_self_invoked(fn_id, &bindings) {
                bypassed.push(fn_id.clone());
            }
        }
        if bypassed.is_empty() {
            return;
        }
        let names: BTreeSet<&str> = bypassed.iter().map(String::as_str).collect();
        for node in &mut icfg.nodes {
            if !node
                .fn_id
                .as_deref()
                .is_some_and(|fn_id| names.contains(fn_id))
            {
                continue;
            }
            let before = node.effects.len();
            node.effects.retain(|effect| {
                !(effect.kind == EffectKind::TxBegin
                    && (effect.auto_commit_on_return || effect.checked_exception_commits))
            });
            if node.effects.len() != before {
                icfg.warnings.push(format!(
                    "self-invocation bypasses transaction proxy: {}",
                    node.fn_id.clone().unwrap_or_default()
                ));
            }
        }
    }

    /// 目标函数的所有已加载调用点是否都是同类自调用。
    fn only_self_invoked(&self, fn_id: &str, bindings: &[&DiBinding]) -> bool {
        let loaded: BTreeSet<&str> = self.fragments.keys().map(String::as_str).collect();
        let mut callers: Vec<&karta_model::Edge> = self
            .graph
            .in_edges(fn_id)
            .filter(|edge| {
                edge.relation == Relation::Calls
                    && edge.scope == karta_model::EdgeScope::Production
                    && loaded.contains(edge.src.as_str())
            })
            .collect();
        callers.sort_by(|left, right| {
            left.src
                .cmp(&right.src)
                .then_with(|| left.line.cmp(&right.line))
        });
        callers.dedup_by(|left, right| left.src == right.src);
        !callers.is_empty()
            && callers
                .iter()
                .all(|edge| is_self_invocation(&edge.src, fn_id, bindings))
    }

    /// 回边判定：只有指向**当前 DFS 栈**上函数的调用边才是回边。
    ///
    /// 旧实现用「callee 能否传递到达 caller」判递归，互递归 `A ⇄ B` 会让
    /// `A → B` 与 `B → A` 双向都变成 `BackEdge`，`B` 一次都不进入。
    fn recursive_call_edges(&self, edges: &[karta_model::Edge]) -> BTreeSet<(String, String, u32)> {
        let mut outgoing: BTreeMap<String, Vec<(u32, String)>> = BTreeMap::new();
        for edge in edges {
            outgoing
                .entry(edge.src.clone())
                .or_default()
                .push((edge.line, edge.dst.clone()));
        }
        for list in outgoing.values_mut() {
            list.sort();
            list.dedup();
        }
        let mut roots: Vec<&String> = self.fragments.keys().collect();
        roots.sort_by_key(|id| {
            (
                self.depths.get(*id).copied().unwrap_or(usize::MAX),
                (*id).clone(),
            )
        });
        // 1 = 在栈上,2 = 已完成。
        let mut state: BTreeMap<String, u8> = BTreeMap::new();
        let mut back: BTreeSet<(String, String, u32)> = BTreeSet::new();
        for root in roots {
            if state.contains_key(root.as_str()) {
                continue;
            }
            // 显式栈:调用锥体深度有界,但避免依赖递归深度更稳。
            let mut stack: Vec<(String, usize)> = vec![(root.clone(), 0)];
            state.insert(root.clone(), 1);
            while let Some((current, index)) = stack.pop() {
                let next = outgoing
                    .get(&current)
                    .and_then(|list| list.get(index))
                    .cloned();
                let Some((line, target)) = next else {
                    state.insert(current, 2);
                    continue;
                };
                stack.push((current.clone(), index + 1));
                match state.get(target.as_str()).copied() {
                    Some(1) => {
                        back.insert((current, target, line));
                    }
                    Some(_) => {}
                    None => {
                        state.insert(target.clone(), 1);
                        stack.push((target, 0));
                    }
                }
            }
        }
        back
    }

    /// 定位调用边对应的 `CallSite`：callee 名称匹配优先，其次只接受严格同行号，
    /// 且不抢已被其它 callee 占用的节点（P1-CORE-9）。
    fn locate_callsite(
        &self,
        icfg: &BusinessIcfg,
        edge: &karta_model::Edge,
        target: &Node,
        claimed: &BTreeMap<String, BTreeSet<String>>,
    ) -> Option<String> {
        let mut candidates: Vec<&IcfgNode> = icfg
            .nodes
            .iter()
            .filter(|node| {
                node.fn_id.as_deref() == Some(edge.src.as_str())
                    && node.kind == IcfgNodeKind::CallSite
            })
            .collect();
        candidates.sort_by_key(|node| (node.line.abs_diff(edge.line), node.id.clone()));
        if let Some(matched) = candidates
            .iter()
            .find(|node| mentions_identifier(&node.label, &target.label))
        {
            return Some(matched.id.clone());
        }
        candidates
            .iter()
            .find(|node| {
                node.line == edge.line
                    && !claimed.get(&node.id).is_some_and(|labels| {
                        labels.iter().any(|label| {
                            label != &target.label && !mentions_identifier(label, &target.label)
                        })
                    })
            })
            .map(|node| node.id.clone())
    }

    /// 多候选调用的消歧：DI 唯一绑定（含 `@Primary`）优先，其次按生产候选集。
    fn dispatch_resolution(&self, candidates: &[String], method: &str) -> DispatchResolution {
        let mut interfaces: BTreeSet<String> = BTreeSet::new();
        for candidate in candidates {
            if let Some((parent, _)) = candidate.rsplit_once("::")
                && !parent.is_empty()
            {
                interfaces.insert(parent.to_string());
                // 调用边常常只列具体实现方法。实现类型 -> 接口的图证据必须
                // 反向补回分派上下文，否则 DI 绑定永远拿不到接口 ID。
                interfaces.extend(
                    self.graph
                        .out_edges(parent)
                        .filter(|edge| edge.relation == Relation::Implements)
                        .map(|edge| edge.dst.clone()),
                );
            }
        }
        // 外部图或轻量索引可能只有 DiBinding、尚未链接 Implements。绑定本身
        // 也提供“该实现方法属于哪个接口”的证据；self-invocation 不是分派证据。
        for binding in self
            .graph
            .flow_index
            .as_ref()
            .into_iter()
            .flat_map(|flow| flow.files.values())
            .flat_map(|facts| facts.di_bindings.iter())
            .filter(|binding| !binding.self_invocation)
        {
            if candidates.iter().any(|candidate| {
                simple_type_name(candidate) == method
                    && symbol_in_scope(candidate, &binding.implementation)
            }) {
                interfaces.insert(binding.interface.clone());
            }
        }

        let mut fallback: Option<DispatchResolution> = None;
        let mut di_selections: BTreeSet<Vec<String>> = BTreeSet::new();
        for interface in interfaces {
            let resolution = resolve_dispatch(self.graph, &interface, method, candidates);
            if resolution.provenance == DispatchProvenance::DiContainerBound {
                let mut selected: Vec<String> = resolution
                    .candidates
                    .into_iter()
                    .filter(|id| candidates.contains(id))
                    .collect();
                selected.sort();
                selected.dedup();
                if !selected.is_empty() {
                    di_selections.insert(selected);
                }
            } else if fallback.is_none() {
                fallback = Some(resolution);
            }
        }
        // 多份接口证据只有指向同一组实现时才能折叠；冲突时保留候选，
        // 不按接口 ID 的字典序挑一个“看起来可用”的实现。
        if di_selections.len() == 1 {
            return DispatchResolution {
                provenance: DispatchProvenance::DiContainerBound,
                candidates: di_selections.into_iter().next().unwrap_or_default(),
                collapsed: false,
            };
        }
        fallback.unwrap_or_else(|| DispatchResolution {
            provenance: if candidates.len() <= 3 {
                DispatchProvenance::RtaInstantiated
            } else {
                DispatchProvenance::UnresolvedDynamic
            },
            candidates: candidates.to_vec(),
            collapsed: candidates.len() > 3,
        })
    }

    /// 被调函数的返回点：正常出口 + 普通 `return` + 预算摘要边界。
    ///
    /// 六门语言把 `return expr;` 全部降级为 `EarlyExit`；没有异常类型、也不是
    /// 失败状态码的早退就是函数返回点。预算截断的摘要边界同样会把控制权交回
    /// 调用方（截断信号由 `icfg.truncated` 承载），否则调用点之后的代码会整体
    /// 变成不可达。
    fn return_terminals(&self, icfg: &BusinessIcfg, fn_id: &str) -> Vec<String> {
        let mut values: Vec<String> = icfg
            .nodes
            .iter()
            .filter(|node| {
                node.fn_id.as_deref() == Some(fn_id)
                    && (match node.kind {
                        IcfgNodeKind::NormalExit | IcfgNodeKind::Truncated => true,
                        IcfgNodeKind::EarlyExit => !is_failure_exit(node),
                        // 折叠调用摘要卡同时承担该被调函数的返回终端，等待接线到调用方后继。
                        IcfgNodeKind::CallSite if node.expand_target.is_some() => true,
                        _ => false,
                    })
                    // finally/catch 之前的 EarlyExit 仍有过程内后继，不是函数返回点。
                    // 只排除同函数出边；此前已接好的跨过程 Return 不影响其它调用点。
                    && !icfg.edges.iter().any(|edge| {
                        edge.src == node.id
                            && icfg.node(&edge.dst).is_some_and(|destination| {
                                destination.fn_id.as_deref() == Some(fn_id)
                            })
                    })
            })
            .map(|node| node.id.clone())
            .collect();
        values.sort();
        values.dedup();
        values
    }

    fn wire_calls(&mut self, icfg: &mut BusinessIcfg) {
        let loaded: BTreeSet<String> = self.fragments.keys().cloned().collect();
        let mut edges: Vec<karta_model::Edge> = self
            .graph
            .edges()
            .iter()
            .filter(|edge| {
                edge.relation == Relation::Calls
                    && edge.scope == karta_model::EdgeScope::Production
                    && loaded.contains(&edge.src)
                    && loaded.contains(&edge.dst)
                    && self.edge_in_focused_scope(&edge.src, edge.line)
            })
            .cloned()
            .collect();
        edges.sort_by(|left, right| {
            left.src
                .cmp(&right.src)
                .then_with(|| left.line.cmp(&right.line))
                .then_with(|| left.dst.cmp(&right.dst))
        });
        if edges.is_empty() {
            return;
        }
        let recursive = self.recursive_call_edges(&edges);

        // 1) 定位调用点：名称证据优先，同行号其次；已被别的 callee 占用则不抢。
        let mut claimed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, edge) in edges.iter().enumerate() {
            let Some(target) = self.graph.node(&edge.dst) else {
                continue;
            };
            let Some(callsite) = self.locate_callsite(icfg, edge, target, &claimed) else {
                continue;
            };
            claimed
                .entry(callsite.clone())
                .or_default()
                .insert(target.label.clone());
            groups.entry(callsite).or_default().push(index);
        }

        // 2) 逐调用点接线：一个调用点对应多个目标时只删一次后续边，
        //    所有目标共享同一组返回目标（P0-3）。
        for (callsite, indices) in groups {
            let mut backward: Vec<usize> = Vec::new();
            let mut forward: Vec<usize> = Vec::new();
            for index in indices {
                let edge = &edges[index];
                let key = (edge.src.clone(), edge.dst.clone(), edge.line);
                if recursive.contains(&key) {
                    backward.push(index);
                } else if self.function_entry(&edge.dst).is_some() {
                    forward.push(index);
                }
            }
            for index in backward {
                let edge = &edges[index];
                let Some(target_entry) = self.function_entry(&edge.dst) else {
                    continue;
                };
                icfg.edges.push(IcfgEdge {
                    src: callsite.clone(),
                    dst: target_entry,
                    kind: IcfgEdgeKind::BackEdge,
                    is_back_edge: true,
                    converges_to: Some(edge.dst.clone()),
                    ..IcfgEdge::default()
                });
            }
            if forward.is_empty() {
                continue;
            }
            forward.sort_by(|left, right| {
                edges[*left]
                    .line
                    .cmp(&edges[*right].line)
                    .then_with(|| edges[*left].dst.cmp(&edges[*right].dst))
            });
            forward.dedup_by(|left, right| edges[*left].dst == edges[*right].dst);
            let mut targets: Vec<(String, String)> = Vec::new();
            for index in &forward {
                let edge = &edges[*index];
                if let Some(entry) = self.function_entry(&edge.dst) {
                    targets.push((edge.dst.clone(), entry));
                }
            }
            if targets.is_empty() {
                continue;
            }
            let return_targets: Vec<String> = {
                let mut values: Vec<String> = icfg
                    .edges
                    .iter()
                    .filter(|candidate| {
                        candidate.src == callsite
                            && matches!(
                                candidate.kind,
                                IcfgEdgeKind::Next | IcfgEdgeKind::True | IcfgEdgeKind::False
                            )
                    })
                    .map(|candidate| candidate.dst.clone())
                    .collect();
                values.sort();
                values.dedup();
                values
            };
            icfg.edges.retain(|candidate| {
                candidate.src != callsite
                    || !matches!(
                        candidate.kind,
                        IcfgEdgeKind::Next | IcfgEdgeKind::True | IcfgEdgeKind::False
                    )
            });
            let method = self
                .graph
                .node(&targets[0].0)
                .map(|node| node.label.clone())
                .unwrap_or_default();
            let resolution = if targets.len() > 1 {
                self.dispatch_resolution(
                    &targets
                        .iter()
                        .map(|(dst, _)| dst.clone())
                        .collect::<Vec<_>>(),
                    &method,
                )
            } else {
                DispatchResolution {
                    provenance: DispatchProvenance::LocalTypeInferred,
                    candidates: vec![targets[0].0.clone()],
                    collapsed: false,
                }
            };
            // DI 唯一绑定/局部唯一类型：保守地只接一个目标，其余候选丢弃。
            let selected: Vec<(String, String)> = match resolution.provenance {
                DispatchProvenance::DiContainerBound => {
                    let chosen: Vec<(String, String)> = targets
                        .iter()
                        .filter(|(dst, _)| resolution.candidates.contains(dst))
                        .cloned()
                        .collect();
                    if chosen.is_empty() {
                        targets.clone()
                    } else {
                        chosen
                    }
                }
                _ => targets.clone(),
            };
            if resolution.collapsed {
                icfg.warnings.push(format!(
                    "{}: {} polymorphic candidates collapsed (unresolved dynamic dispatch)",
                    callsite,
                    selected.len()
                ));
            }
            if let Some(node) = icfg.nodes.iter_mut().find(|node| node.id == callsite) {
                node.dispatch_provenance = Some(resolution.provenance);
            }
            // 多个目标时插一个聚合网关:既保留候选分支,又给出唯一汇聚点。
            // 未解析动态分派(候选 > 3)用 `DynamicSink` 标成“聚合提示”节点。
            let converges = if selected.len() > 1 {
                let gateway = format!("{callsite}#dispatch");
                if icfg.nodes.iter().all(|node| node.id != gateway) {
                    let anchor = icfg.node(&callsite).cloned().unwrap_or_default();
                    icfg.nodes.push(IcfgNode {
                        id: gateway.clone(),
                        label: if resolution.collapsed {
                            format!("{method} · {} candidates (unresolved)", selected.len())
                        } else {
                            format!("{method} · {} candidates", selected.len())
                        },
                        kind: if resolution.collapsed {
                            IcfgNodeKind::DynamicSink
                        } else {
                            IcfgNodeKind::DynamicGateway
                        },
                        lane: FlowLaneKind::Domain,
                        fn_id: anchor.fn_id.clone(),
                        file: anchor.file.clone(),
                        line: anchor.line,
                        dispatch_provenance: Some(resolution.provenance),
                        ..IcfgNode::default()
                    });
                }
                icfg.edges.push(IcfgEdge {
                    src: callsite.clone(),
                    dst: gateway.clone(),
                    // 网关只是调用方内部的分派步骤；只有 gateway -> callee 才压调用栈。
                    kind: IcfgEdgeKind::Next,
                    ..IcfgEdge::default()
                });
                gateway
            } else {
                callsite.clone()
            };
            let returns: Vec<(String, Vec<String>)> = selected
                .iter()
                .map(|(dst, entry)| (entry.clone(), self.return_terminals(icfg, dst)))
                .collect();
            for (entry, exits) in returns {
                icfg.edges.push(IcfgEdge {
                    src: converges.clone(),
                    dst: entry,
                    kind: IcfgEdgeKind::Call,
                    ..IcfgEdge::default()
                });
                for source in exits {
                    for target in &return_targets {
                        icfg.edges.push(IcfgEdge {
                            src: source.clone(),
                            dst: target.clone(),
                            kind: IcfgEdgeKind::Return,
                            converges_to: Some(converges.clone()),
                            ..IcfgEdge::default()
                        });
                    }
                }
            }
        }
    }
}

/// `needle` 是否作为独立标识符出现在 `haystack` 里（`get` 不匹配 `widget`）。
fn mentions_identifier(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() || haystack.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(found) = haystack[start..].find(needle) {
        let begin = start + found;
        let end = begin + needle.len();
        let before_ok = begin == 0 || !is_identifier_byte(bytes[begin - 1]);
        let after_ok = end >= bytes.len() || !is_identifier_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// 失败出口：抛异常或显式 4xx/5xx 的早退不会再回到调用方继续执行。
fn is_failure_exit(node: &IcfgNode) -> bool {
    node.exception_type.is_some() || node.http_status.is_some_and(|status| status >= 400)
}

/// 同类 `this.method()`/裸 `method()` 自调用（绕过事务代理）。
fn is_self_invocation(src: &str, dst: &str, bindings: &[&DiBinding]) -> bool {
    let Some((src_scope, _)) = src.rsplit_once("::") else {
        return false;
    };
    let Some((dst_scope, _)) = dst.rsplit_once("::") else {
        return false;
    };
    bindings.iter().any(|binding| {
        symbol_in_scope(dst, &binding.implementation)
            && (src_scope == dst_scope || src_scope.ends_with(&format!("::{}", binding.interface)))
    })
}

fn status_from_label(label: &str) -> Option<u16> {
    label
        .split(|character: char| !character.is_ascii_digit())
        .filter(|part| part.len() == 3)
        .find_map(|part| {
            part.parse::<u16>()
                .ok()
                .filter(|status| (100..=599).contains(status))
        })
}

/// 裸 `return` 降级出的 EarlyExit 没有状态码,从同函数内唯一/一致的前驱响应调用继承。
///
/// Go `if stock { tx.Rollback(); c.JSON(409, …); return }` 的 `return` 只在 label 里留下
/// `return`;紧邻的 `c.JSON(409, …)` CallSite 已经带 409。规则保持保守:
/// - 前驱状态一致且是 3xx/4xx/5xx 才继承;状态互相冲突一律不猜;
/// - 2xx 只在**唯一前驱**时继承(`c.JSON(200, …); return` 是确定的成功返回,
///   汇合点上的 2xx 可能是别的分支写的响应);
/// - 前驱自己也没有状态时,只沿唯一前驱继续回看(允许 `c.JSON(409); tx.Rollback(); return`);
/// - 节点已有显式状态时永不覆盖。
fn inherit_early_exit_status(fragment: &mut IcfgFragment) {
    if fragment.nodes.is_empty() {
        return;
    }
    // 先拷成自持副本,避免与后面的可变遍历冲突。
    let statuses: BTreeMap<String, Option<u16>> = fragment
        .nodes
        .iter()
        .map(|node| (node.id.clone(), node.http_status))
        .collect();
    let mut predecessors: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &fragment.edges {
        if matches!(
            edge.kind,
            IcfgEdgeKind::Next | IcfgEdgeKind::True | IcfgEdgeKind::False | IcfgEdgeKind::Exception
        ) {
            predecessors
                .entry(edge.dst.as_str())
                .or_default()
                .push(edge.src.as_str());
        }
    }
    let mut resolved: Vec<(usize, u16)> = Vec::new();
    for (index, node) in fragment.nodes.iter().enumerate() {
        if node.kind != IcfgNodeKind::EarlyExit || node.http_status.is_some() {
            continue;
        }
        if let Some(status) = inherited_status(node.id.as_str(), &statuses, &predecessors) {
            resolved.push((index, status));
        }
    }
    for (index, status) in resolved {
        if let Some(node) = fragment.nodes.get_mut(index) {
            node.http_status = Some(status);
        }
    }
}

/// 沿前驱回看响应状态;`MAX_STATUS_LOOKBACK` 限制线性链长度。
fn inherited_status(
    id: &str,
    statuses: &BTreeMap<String, Option<u16>>,
    predecessors: &BTreeMap<&str, Vec<&str>>,
) -> Option<u16> {
    const MAX_STATUS_LOOKBACK: usize = 8;
    let mut current = id;
    for _ in 0..MAX_STATUS_LOOKBACK {
        let sources = predecessors.get(current)?;
        let distinct: BTreeSet<&str> = sources.iter().copied().collect();
        let explicit: BTreeSet<u16> = sources
            .iter()
            .filter_map(|src| statuses.get(*src).copied().flatten())
            .collect();
        if !explicit.is_empty() {
            let status = explicit.iter().next().copied()?;
            if explicit.len() != 1 {
                // 前驱状态互相冲突（200 与 409 汇合）：一律不猜。
                return None;
            }
            // 3xx/4xx/5xx 只要前驱一致就继承；2xx 只在**唯一前驱**时继承——
            // 线性 `c.JSON(200, …); return` 是确定的成功返回，而汇合点上的 2xx
            // 可能是别的分支写的响应，不能猜（否则会把裸 `return` 变成假 200）。
            if status >= 300 || distinct.len() == 1 {
                return Some(status);
            }
            return None;
        }
        // 前驱都没有状态:只有唯一前驱时才继续回看。
        if distinct.len() != 1 {
            return None;
        }
        current = *distinct.first()?;
    }
    None
}

/// 声明式事务在出口处的异常/返回策略，随 `TxBegin` 的 [`FlowEffect`] 一起流转。
///
/// Spring 的默认规则是:普通返回由代理提交;**受检异常**不触发回滚(RuntimeException/
/// Error 才回滚);`rollbackFor`/`noRollbackFor` 显式覆盖默认。显式事务(sqlx/`BEGIN`/
/// `queryRunner.startTransaction`)没有声明式策略,仍按作用域结束回滚处理。
#[derive(Debug, Clone, Default)]
pub(crate) struct TxPolicy {
    rollback_for: Vec<String>,
    no_rollback_for: Vec<String>,
    checked_exception_commits: bool,
    auto_commit_on_return: bool,
}

/// 事务出口的语义。
#[derive(Debug, Clone, Copy)]
pub(crate) enum TxExit<'a> {
    /// 正常返回或路径结束。
    Return,
    /// 抛出异常;`None` 表示类型未识别(保守回滚)。
    Throw(Option<&'a str>),
}

/// 出口处置结果:是否回滚,以及提交时必须挂上的一致性预警。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TxSettlement {
    pub rollback: bool,
    pub risk: Option<String>,
}

impl TxPolicy {
    pub(crate) fn from_effect(effect: &FlowEffect) -> Self {
        Self {
            rollback_for: effect.rollback_for.clone(),
            no_rollback_for: effect.no_rollback_for.clone(),
            checked_exception_commits: effect.checked_exception_commits,
            auto_commit_on_return: effect.auto_commit_on_return,
        }
    }

    /// 是否声明式(由框架代理提交)事务。
    fn declarative(&self) -> bool {
        self.auto_commit_on_return || self.checked_exception_commits
    }

    pub(crate) fn settle(&self, exit: TxExit<'_>) -> TxSettlement {
        match exit {
            // 显式事务在作用域正常结束时仍等价于回滚(未提交);声明式事务由代理提交。
            TxExit::Return => TxSettlement {
                rollback: !self.declarative(),
                risk: None,
            },
            TxExit::Throw(None) => TxSettlement {
                rollback: true,
                risk: None,
            },
            TxExit::Throw(Some(error)) => {
                if matches_exception_rule(&self.no_rollback_for, error) {
                    return TxSettlement {
                        rollback: false,
                        risk: None,
                    };
                }
                if matches_exception_rule(&self.rollback_for, error) {
                    return TxSettlement {
                        rollback: true,
                        risk: None,
                    };
                }
                if self.checked_exception_commits && is_checked_exception(error) {
                    return TxSettlement {
                        rollback: false,
                        risk: Some(format!(
                            "SpringCheckedException: checked exception {error} commits without rollback"
                        )),
                    };
                }
                TxSettlement {
                    rollback: true,
                    risk: None,
                }
            }
        }
    }
}

/// 节点若是出口,返回它的出口语义;`EarlyExit` 没有异常类型时视为普通返回。
pub(crate) fn node_exit(node: &IcfgNode) -> Option<TxExit<'_>> {
    match node.kind {
        IcfgNodeKind::ExceptionExit => Some(TxExit::Throw(node.exception_type.as_deref())),
        IcfgNodeKind::EarlyExit => Some(match node.exception_type.as_deref() {
            Some(error) => TxExit::Throw(Some(error)),
            None => TxExit::Return,
        }),
        _ => None,
    }
}

/// 异常简单类名:`java.io.IOException` / `IOException.class` → `IOException`。
pub fn simple_exception_name(name: &str) -> &str {
    let trimmed = name.trim();
    let trimmed = trimmed.strip_suffix(".class").unwrap_or(trimmed);
    trimmed.rsplit('.').next().unwrap_or(trimmed).trim()
}

/// Java 里常见的不受检异常(RuntimeException/Error 子树);其余 `*Exception` 一律按受检处理。
const UNCHECKED_EXCEPTIONS: &[&str] = &[
    "IllegalArgumentException",
    "IllegalStateException",
    "NullPointerException",
    "IndexOutOfBoundsException",
    "ArrayIndexOutOfBoundsException",
    "StringIndexOutOfBoundsException",
    "ClassCastException",
    "NumberFormatException",
    "ArithmeticException",
    "UnsupportedOperationException",
    "ConcurrentModificationException",
    "NoSuchElementException",
    "SecurityException",
    "DateTimeException",
    "DateTimeParseException",
    "NegativeArraySizeException",
    "ArrayStoreException",
    "PatternSyntaxException",
    "InvalidPathException",
    "UncheckedIOException",
    "MissingResourceException",
    "EmptyStackException",
    "RejectedExecutionException",
    "CancellationException",
    "CompletionException",
    "ProviderNotFoundException",
];

/// 受检异常:以 `Exception` 结尾且不在不受检名单里(`IOException`/`Exception`/`SQLException`)。
///
/// 未以 `Exception`/`Error` 结尾的自定义类型判不准,按不受检处理(回滚),保持保守。
pub(crate) fn is_checked_exception(name: &str) -> bool {
    let simple = simple_exception_name(name);
    if simple.is_empty() || simple.ends_with("Error") || simple.ends_with("RuntimeException") {
        return false;
    }
    if UNCHECKED_EXCEPTIONS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(simple))
    {
        return false;
    }
    simple.ends_with("Exception")
}

/// `rollbackFor`/`noRollbackFor` 规则命中判定:`Exception`/`Throwable`/`RuntimeException`
/// 按近似超类展开,其余按简单类名精确匹配。
fn matches_exception_rule(rules: &[String], thrown: &str) -> bool {
    let simple = simple_exception_name(thrown);
    let checked = is_checked_exception(simple);
    let error = simple.ends_with("Error");
    rules.iter().any(|rule| {
        let rule = simple_exception_name(rule);
        if rule.is_empty() {
            return false;
        }
        if rule.eq_ignore_ascii_case(simple) {
            return true;
        }
        if rule.eq_ignore_ascii_case("Throwable") {
            return true;
        }
        if rule.eq_ignore_ascii_case("Exception") {
            return !error;
        }
        rule.eq_ignore_ascii_case("RuntimeException") && !checked && !error
    })
}

/// 事务栈帧：记录开启它的函数，出口只结算本函数作用域内的事务。
#[derive(Debug, Clone)]
struct TxFrame {
    id: String,
    /// 开启本帧的 `TxBegin` 节点稳定 ID；仅 begin 帧持有，savepoint 继承外层。
    begin_node: Option<String>,
    /// 开启帧的函数；`None` 表示无函数归属（合成/管道节点）。
    fn_id: Option<String>,
    propagation: TxPropagation,
    policy: TxPolicy,
    /// 加入外层事务（savepoint / `REQUIRED` / `SUPPORTS` / `MANDATORY` / `NESTED`）。
    joined: bool,
    /// 由 SQL 保存点加入：回滚只抵消本帧。
    savepoint: bool,
    /// 同一物理事务已被内层加入式事务标记回滚。
    rollback_only: bool,
    /// `NotSupported` 或违例的 `Never`：不参与事务，写操作立即提交。
    suppressed: bool,
    /// 本帧跟踪的效果（下标指向单路径重放向量）。
    pending: Vec<usize>,
}

/// 前向事务栈；支持嵌套/savepoint、`REQUIRES_NEW` 独立提交与逃逸写入。
#[derive(Debug, Default, Clone)]
pub struct TxStack {
    active: Vec<TxFrame>,
    warnings: Vec<String>,
}

impl TxStack {
    pub fn active_len(&self) -> usize {
        self.active.len()
    }

    /// 当前活跃最内层事务作用域的 `TxBegin` 节点 ID。
    ///
    /// `NotSupported/Never/SUPPORTS(无外层)` 的 suppressed 帧遮蔽外层事务，返回 `None`；
    /// SQL savepoint 继承所属 begin 节点，不产生新的作用域身份。
    fn active_scope(&self) -> Option<String> {
        for frame in self.active.iter().rev() {
            if frame.suppressed {
                return None;
            }
            if let Some(begin) = &frame.begin_node {
                return Some(begin.clone());
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)] // 帧标志集中入参，避免调用点拼装漏项。
    fn push_frame(
        &mut self,
        id: String,
        begin_node: Option<String>,
        fn_id: Option<&str>,
        propagation: TxPropagation,
        policy: TxPolicy,
        joined: bool,
        savepoint: bool,
        suppressed: bool,
    ) {
        self.active.push(TxFrame {
            id,
            begin_node,
            fn_id: fn_id.map(str::to_string),
            propagation,
            policy,
            joined,
            savepoint,
            rollback_only: false,
            suppressed,
            pending: Vec::new(),
        });
    }

    /// 进入一个事务作用域，按 Spring 传播行为决定新建、加入还是挂起。
    fn begin(
        &mut self,
        effect: &FlowEffect,
        node_index: usize,
        node_id: &str,
        fn_id: Option<&str>,
    ) {
        let id = frame_id(effect, node_index);
        let begin_node = Some(node_id.to_string());
        let policy = TxPolicy::from_effect(effect);
        let propagation = effect.propagation;
        // 挂起帧遮蔽外层物理事务：Propagation 只看当前最近作用域是否活动，
        // 不能隔着 NotSupported/Never 继续看到更外层事务。
        let active = self.active.last().is_some_and(|frame| !frame.suppressed);
        match propagation {
            // 挂起外层事务：作用域内的写立即提交，外层回滚不能抵消。
            TxPropagation::NotSupported => {
                self.push_frame(
                    id,
                    begin_node.clone(),
                    fn_id,
                    propagation,
                    policy,
                    false,
                    false,
                    true,
                );
            }
            TxPropagation::Never => {
                if active {
                    // Spring 在进入方法前抛 IllegalTransactionStateException，
                    // 外层物理事务随之回滚；这里如实记录违例与后果。
                    if let Some(parent) = self.active.last_mut() {
                        parent.rollback_only = true;
                    }
                    self.warnings.push(format!(
                        "TransactionPropagationViolation: NEVER transaction {id} invoked inside an active transaction"
                    ));
                }
                self.push_frame(
                    id,
                    begin_node.clone(),
                    fn_id,
                    propagation,
                    policy,
                    false,
                    false,
                    true,
                );
            }
            TxPropagation::Mandatory if !active => {
                self.warnings.push(format!(
                    "TransactionPropagationViolation: MANDATORY transaction {id} has no enclosing transaction"
                ));
                self.push_frame(
                    id,
                    begin_node.clone(),
                    fn_id,
                    propagation,
                    policy,
                    false,
                    false,
                    false,
                );
                if let Some(frame) = self.active.last_mut() {
                    frame.rollback_only = true;
                }
            }
            // `REQUIRED`/`SUPPORTS`/`MANDATORY` 加入既有事务；`NESTED`
            // 通过保存点加入，内层回滚不能把外层标成 rollback-only。
            TxPropagation::Required
            | TxPropagation::Mandatory
            | TxPropagation::Supports
            | TxPropagation::Nested
                if active =>
            {
                let savepoint = propagation == TxPropagation::Nested;
                self.push_frame(
                    id,
                    begin_node.clone(),
                    fn_id,
                    propagation,
                    policy,
                    true,
                    savepoint,
                    false,
                );
            }
            // SUPPORTS 没有活动事务时按非事务方式执行，写入立即提交，
            // 而不是偷偷开启一个随后按作用域回滚的新事务。
            TxPropagation::Supports => {
                self.push_frame(
                    id,
                    begin_node.clone(),
                    fn_id,
                    propagation,
                    policy,
                    false,
                    false,
                    true,
                );
            }
            // `REQUIRES_NEW` 与其它传播在无外层事务时独立开启。
            _ => self.push_frame(
                id,
                begin_node,
                fn_id,
                propagation,
                policy,
                false,
                false,
                false,
            ),
        }
    }

    /// 保存点：策略随外层，回滚只抵消保存点之后的写。
    fn savepoint(&mut self, effect: &FlowEffect, node_index: usize, fn_id: Option<&str>) {
        let id = frame_id(effect, node_index);
        let policy = self
            .active
            .last()
            .map(|frame| frame.policy.clone())
            .unwrap_or_default();
        let begin_node = self
            .active
            .last()
            .and_then(|frame| frame.begin_node.clone());
        self.push_frame(
            id,
            begin_node,
            fn_id,
            effect.propagation,
            policy,
            true,
            true,
            false,
        );
    }

    fn commit(&mut self, effects: &mut [FlowEffect]) {
        let Some(frame) = self.active.pop() else {
            return;
        };
        if frame.suppressed {
            return;
        }
        // 释放保存点/加入式事务:效果留在外层事务里,等外层结算。
        if frame.joined
            && let Some(parent) = self.active.last_mut()
        {
            parent.pending.extend(frame.pending);
            if frame.rollback_only {
                parent.rollback_only = true;
            }
            return;
        }
        mark_committed(effects, &frame.pending, None);
    }

    /// 显式 `rollback()`:不看声明式策略,一律回滚。
    fn rollback(&mut self, effects: &mut [FlowEffect]) {
        let Some(frame) = self.active.pop() else {
            return;
        };
        if frame.suppressed {
            return;
        }
        // 加入式内层回滚把同一物理事务标成 rollback-only;保存点只抵消自己。
        if frame.joined
            && !frame.savepoint
            && let Some(parent) = self.active.last_mut()
        {
            parent.pending.extend(frame.pending);
            parent.rollback_only = true;
            self.warnings.push(format!(
                "TransactionRollbackOnly: {} rolled back a joined transaction",
                frame.id
            ));
            return;
        }
        if mark_rolled_back(effects, &frame.pending) {
            self.warnings.push(format!(
                "IrreversibleConsistencyRisk: transaction {} ({:?}) rolled back with irreversible effects",
                frame.id, frame.propagation
            ));
        }
    }

    /// 函数出口结算：只关闭属于该函数的事务帧。
    ///
    /// 这是 `REQUIRES_NEW` 的关键：内层方法在**自己的** `NormalExit` 就独立提交，
    /// 外层随后的异常不会把它一起回滚。
    fn settle_scope(&mut self, effects: &mut [FlowEffect], fn_id: Option<&str>, exit: TxExit<'_>) {
        while self
            .active
            .last()
            .is_some_and(|frame| frame.fn_id.as_deref() == fn_id)
        {
            let Some(frame) = self.active.pop() else {
                break;
            };
            self.settle_frame(effects, frame, exit);
        }
    }

    /// 路径结束：剩余事务按出口语义结算。
    fn settle_all(&mut self, effects: &mut [FlowEffect], exit: TxExit<'_>) {
        while let Some(frame) = self.active.pop() {
            self.settle_frame(effects, frame, exit);
        }
    }

    fn settle_frame(&mut self, effects: &mut [FlowEffect], frame: TxFrame, exit: TxExit<'_>) {
        if frame.suppressed {
            // 无事务作用域：写操作在发生的瞬间已提交，回滚不能抵消。
            return;
        }
        let settlement = frame.policy.settle(exit);
        if settlement.rollback || frame.rollback_only {
            // 加入式内层回滚把同一物理事务标成 rollback-only，交给外层统一回滚。
            if frame.joined
                && !frame.savepoint
                && let Some(parent) = self.active.last_mut()
            {
                parent.pending.extend(frame.pending);
                parent.rollback_only = true;
                self.warnings.push(format!(
                    "TransactionRollbackOnly: {} rolled back its joined transaction",
                    frame.id
                ));
                return;
            }
            if frame.rollback_only && !settlement.rollback {
                self.warnings.push(format!(
                    "TransactionRollbackOnly: transaction {} rolled back because a joined inner transaction failed",
                    frame.id
                ));
            }
            if mark_rolled_back(effects, &frame.pending) {
                self.warnings.push(format!(
                    "IrreversibleConsistencyRisk: transaction {} ({:?}) rolled back with irreversible effects",
                    frame.id, frame.propagation
                ));
            }
            return;
        }
        mark_committed(effects, &frame.pending, settlement.risk.as_deref());
        if let Some(risk) = settlement.risk {
            self.warnings
                .push(format!("{risk} (transaction {})", frame.id));
        }
        // 加入式事务:同时把效果记到父帧,外层若回滚仍可覆盖为 `RolledBack`。
        if frame.joined
            && let Some(parent) = self.active.last_mut()
        {
            parent.pending.extend(frame.pending.iter().copied());
            if frame.rollback_only {
                parent.rollback_only = true;
            }
        }
    }

    /// 记录一条普通副作用：在事务里追踪，在事务外立即提交。
    fn track(&mut self, effects: &mut [FlowEffect], index: usize) {
        let Some(effect) = effects.get(index) else {
            return;
        };
        let kind = effect.kind;
        let tx_escaped = effect.tx_escaped;
        let transactional_outbox = kind == EffectKind::EventEmit && effect.transactional_outbox;
        let tracked = matches!(
            kind,
            EffectKind::DbWrite
                | EffectKind::CacheWrite
                | EffectKind::CacheInvalidate
                | EffectKind::EventEmit
                | EffectKind::ExternalWrite
        );
        let suppressed = self.active.last().is_some_and(|frame| frame.suppressed);
        if !suppressed
            && let Some(frame) = self.active.last_mut()
            && tracked
        {
            frame.pending.push(index);
        }
        let transactional_db = kind == EffectKind::DbWrite && !tx_escaped;
        if (self.active.is_empty() || suppressed || !(transactional_db || transactional_outbox))
            && let Some(value) = effects.get_mut(index)
        {
            value.status = EffectStatus::Committed;
        }
    }
}

fn frame_id(effect: &FlowEffect, node_index: usize) -> String {
    if effect.resource.is_empty() {
        format!("tx:{node_index}")
    } else {
        effect.resource.clone()
    }
}

fn mark_committed(effects: &mut [FlowEffect], pending: &[usize], risk: Option<&str>) {
    for index in pending {
        if let Some(value) = effects.get_mut(*index) {
            value.status = EffectStatus::Committed;
            if let Some(risk) = risk
                && (value.kind == EffectKind::DbWrite
                    || (value.kind == EffectKind::EventEmit && value.transactional_outbox))
            {
                value.consistency_risk = Some(risk.to_string());
            }
        }
    }
}

/// 回滚抵消；返回是否存在不可逆（逃逸/非事务）副作用。
fn mark_rolled_back(effects: &mut [FlowEffect], pending: &[usize]) -> bool {
    let mut irreversible = false;
    for index in pending {
        if let Some(value) = effects.get_mut(*index) {
            if matches!(value.kind, EffectKind::DbWrite)
                || (value.kind == EffectKind::EventEmit && value.transactional_outbox)
            {
                if value.tx_escaped {
                    value.status = EffectStatus::Committed;
                    value.consistency_risk =
                        Some("IrreversibleConsistencyRisk: transaction executor escaped".into());
                    irreversible = true;
                } else {
                    value.status = EffectStatus::RolledBack;
                    value.consistency_risk = None;
                }
            } else {
                value.status = EffectStatus::Committed;
                value.consistency_risk =
                    Some("IrreversibleConsistencyRisk: effect survives database rollback".into());
                irreversible = true;
            }
        }
    }
    irreversible
}

/// 出口语义：正常出口按“正常返回”结算，其余沿用 [`node_exit`]。
fn settle_exit(node: &IcfgNode) -> Option<TxExit<'_>> {
    match node.kind {
        IcfgNodeKind::NormalExit => Some(TxExit::Return),
        _ => node_exit(node),
    }
}

/// 单条终态路径上的事务重放：效果向量 + 来源映射 + 独立事务栈。
#[derive(Debug, Default)]
struct PathReplay {
    effects: Vec<FlowEffect>,
    /// 每个重放效果的来源 `(节点下标, 节点内效果下标)`。
    origins: Vec<(usize, usize)>,
    stack: TxStack,
}

impl PathReplay {
    fn push(&mut self, node_index: usize, effect_index: usize, effect: FlowEffect) -> usize {
        self.origins.push((node_index, effect_index));
        self.effects.push(effect);
        self.effects.len() - 1
    }
}

/// 多路径合并：`RolledBack` 优先于 `Pending` 优先于 `Committed`。
///
/// 同一 CFG 节点可能被多条路径复用；只要有一条路径回滚，就不能把它显示成
/// 已提交的写（假“已提交”比漏报更有害）。
fn merge_settlement(
    current: (EffectStatus, Option<String>),
    candidate: (EffectStatus, Option<String>),
) -> (EffectStatus, Option<String>) {
    fn rank(status: EffectStatus) -> u8 {
        match status {
            EffectStatus::RolledBack => 0,
            EffectStatus::Pending => 1,
            EffectStatus::Committed => 2,
        }
    }
    if rank(candidate.0) < rank(current.0) {
        return candidate;
    }
    if rank(candidate.0) > rank(current.0) {
        return current;
    }
    let risk = match (current.1, candidate.1) {
        (Some(left), Some(right)) => Some(if left <= right { left } else { right }),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    };
    (current.0, risk)
}

/// 有界终态路径枚举：跳过回边与不匹配当前调用栈的跨过程返回边。
fn enumerate_effect_paths(icfg: &BusinessIcfg) -> Vec<Vec<String>> {
    const MAX_PATHS: usize = 512;
    const MAX_STEPS: usize = 2_048;
    let mut adjacency: BTreeMap<&str, Vec<&IcfgEdge>> = BTreeMap::new();
    for edge in &icfg.edges {
        if edge.is_back_edge || edge.kind == IcfgEdgeKind::BackEdge {
            continue;
        }
        adjacency.entry(edge.src.as_str()).or_default().push(edge);
    }
    for list in adjacency.values_mut() {
        list.sort_by(|left, right| {
            left.dst
                .cmp(&right.dst)
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.label.cmp(&right.label))
        });
    }
    let mut roots: Vec<&str> = if icfg.node(&icfg.entry_id).is_some() {
        vec![icfg.entry_id.as_str()]
    } else {
        // 入口缺失时回退到没有前驱的节点（按 ID 排序保证确定性）。
        let mut incoming: BTreeSet<&str> = BTreeSet::new();
        for edge in &icfg.edges {
            if edge.is_back_edge || edge.kind == IcfgEdgeKind::BackEdge {
                continue;
            }
            incoming.insert(edge.dst.as_str());
        }
        let mut roots: Vec<&str> = icfg
            .nodes
            .iter()
            .map(|node| node.id.as_str())
            .filter(|id| !incoming.contains(id))
            .collect();
        if roots.is_empty() {
            roots = icfg.nodes.iter().map(|node| node.id.as_str()).collect();
        }
        roots.sort();
        roots
    };
    roots.dedup();
    let mut paths: Vec<Vec<String>> = Vec::new();
    for root in roots {
        let mut stack: Vec<String> = Vec::new();
        let mut active: BTreeSet<String> = BTreeSet::new();
        let mut calls: Vec<String> = Vec::new();
        walk_paths(
            root,
            &adjacency,
            &mut stack,
            &mut active,
            &mut calls,
            &mut paths,
            MAX_PATHS,
            MAX_STEPS,
        );
        if paths.len() >= MAX_PATHS {
            break;
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

#[allow(clippy::too_many_arguments)] // 路径状态集中显式传递，避免共享可变全局。
fn walk_paths(
    current: &str,
    adjacency: &BTreeMap<&str, Vec<&IcfgEdge>>,
    stack: &mut Vec<String>,
    active: &mut BTreeSet<String>,
    calls: &mut Vec<String>,
    paths: &mut Vec<Vec<String>>,
    max_paths: usize,
    max_steps: usize,
) {
    if paths.len() >= max_paths {
        return;
    }
    stack.push(current.to_string());
    active.insert(current.to_string());
    if stack.len() >= max_steps {
        paths.push(stack.clone());
        active.remove(current);
        stack.pop();
        return;
    }
    let edges: Vec<&IcfgEdge> = adjacency
        .get(current)
        .map(|list| {
            list.iter()
                .copied()
                .filter(|edge| {
                    edge.kind != IcfgEdgeKind::Return
                        || edge.converges_to.is_none()
                        || edge.converges_to.as_ref() == calls.last()
                })
                .collect()
        })
        .unwrap_or_default();
    let mut descended = false;
    for edge in edges {
        if active.contains(&edge.dst) {
            continue;
        }
        if edge.kind == IcfgEdgeKind::Call {
            calls.push(edge.src.clone());
        }
        let returned = (edge.kind == IcfgEdgeKind::Return && edge.converges_to.is_some())
            .then(|| calls.pop())
            .flatten();
        walk_paths(
            &edge.dst, adjacency, stack, active, calls, paths, max_paths, max_steps,
        );
        descended = true;
        if edge.kind == IcfgEdgeKind::Call {
            calls.pop();
        }
        if let Some(returned) = returned {
            calls.push(returned);
        }
        if paths.len() >= max_paths {
            break;
        }
    }
    if !descended {
        paths.push(stack.clone());
    }
    active.remove(current);
    stack.pop();
}

/// 沿单条路径重放全部副作用，返回 `(效果, 来源, 告警)`。
///
/// `Outcome` 与全局 ICFG 结算共用此入口，避免传播规则在两套重放器中漂移。
pub fn replay_path(
    icfg: &BusinessIcfg,
    path: &[String],
) -> (Vec<FlowEffect>, Vec<(usize, usize)>, Vec<String>) {
    let replay = replay_path_with_scopes(icfg, path);
    (replay.effects, replay.origins, replay.warnings)
}

/// 单条路径重放结果：副作用、来源索引、告警与各节点唯一活跃事务作用域。
struct PathReplayResult {
    effects: Vec<FlowEffect>,
    origins: Vec<(usize, usize)>,
    warnings: Vec<String>,
    node_scopes: BTreeMap<String, Option<String>>,
}

/// 与 [`replay_path`] 同源，同时返回路径上每个节点观察到的唯一活跃事务作用域。
fn replay_path_with_scopes(icfg: &BusinessIcfg, path: &[String]) -> PathReplayResult {
    let indices: BTreeMap<&str, usize> = icfg
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    let mut replay = PathReplay::default();
    let mut scopes: BTreeMap<String, Option<String>> = BTreeMap::new();
    for (path_index, id) in path.iter().enumerate() {
        let Some(node_index) = indices.get(id.as_str()).copied() else {
            continue;
        };
        let Some(node) = icfg.nodes.get(node_index) else {
            continue;
        };
        // 同一节点可能同时挂着隐式事务开始与同行的首条数据库语句（Python DB-API）：
        // 先处理 TxBegin，再处理其它效果，保证事务内语句进入 pending 而不是记为事务外提交。
        let mut effect_order: Vec<usize> = (0..node.effects.len()).collect();
        effect_order.sort_by_key(|&index| {
            (
                node.effects.get(index).map(|effect| effect.kind) != Some(EffectKind::TxBegin),
                index,
            )
        });
        for effect_index in effect_order {
            let Some(original) = node.effects.get(effect_index) else {
                continue;
            };
            let mut effect = original.clone();
            effect.status = EffectStatus::Pending;
            effect.consistency_risk = None;
            let position = replay.push(node_index, effect_index, effect);
            let Some(effect) = replay.effects.get(position).cloned() else {
                continue;
            };
            match effect.kind {
                EffectKind::TxBegin => {
                    replay
                        .stack
                        .begin(&effect, node_index, &node.id, node.fn_id.as_deref())
                }
                EffectKind::TxSavepoint => {
                    replay
                        .stack
                        .savepoint(&effect, node_index, node.fn_id.as_deref());
                }
                EffectKind::TxCommit => replay.stack.commit(&mut replay.effects),
                EffectKind::TxRollback => replay.stack.rollback(&mut replay.effects),
                _ => replay.stack.track(&mut replay.effects, position),
            }
        }
        let next_id = path.get(path_index + 1);
        let next_leaves_scope = next_id.is_some_and(|next_id| {
            let real_return = icfg.edges.iter().any(|edge| {
                edge.src == node.id
                    && edge.dst == next_id.as_str()
                    && edge.kind == IcfgEdgeKind::Return
            });
            let crosses_function = indices
                .get(next_id.as_str())
                .and_then(|index| icfg.nodes.get(*index))
                .is_some_and(|next| next.fn_id.as_deref() != node.fn_id.as_deref());
            real_return || crosses_function
        });
        // EarlyExit 可能还要沿同函数 Next/Exception 进入 finally/catch。
        // 只有路径末端、真实 Return 或跨出函数时才结束本函数事务作用域。
        if (next_id.is_none() || next_leaves_scope)
            && let Some(exit) = settle_exit(node)
        {
            let fn_id = node.fn_id.clone();
            replay
                .stack
                .settle_scope(&mut replay.effects, fn_id.as_deref(), exit);
        }
        // 出口/提交节点本身已在作用域外；写步骤、事件与 TxBegin 节点记录其结算后的活跃作用域。
        let scope = replay.stack.active_scope();
        match scopes.entry(node.id.clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(scope);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                if entry.get() != &scope {
                    *entry.get_mut() = None;
                }
            }
        }
    }
    // 路径结束等价于正常返回:显式事务仍未提交按作用域回滚,声明式由代理提交。
    let final_exit = path
        .last()
        .and_then(|id| indices.get(id.as_str()))
        .and_then(|index| icfg.nodes.get(*index))
        .and_then(settle_exit)
        .unwrap_or(TxExit::Return);
    replay.stack.settle_all(&mut replay.effects, final_exit);
    PathReplayResult {
        effects: replay.effects,
        origins: replay.origins,
        warnings: replay.stack.warnings,
        node_scopes: scopes,
    }
}

/// 逐条终态路径重放事务，再把各路径结果合并回 ICFG。
///
/// 旧实现让所有分支共用一条全局栈、并按节点 ID 字典序推进，兄弟分支会互相
/// 提交/回滚对方的写。现在每条路径独立结算：路径内按函数作用域出栈
/// （`REQUIRES_NEW` 在内层方法返回时独立提交），路径间按保守优先级合并。
pub fn reconcile_transactions(icfg: &mut BusinessIcfg) {
    for node in &mut icfg.nodes {
        node.tx_scope = None;
    }
    let mut paths = enumerate_effect_paths(icfg);
    if paths.is_empty() {
        // 退化图（无可达终态）仍按稳定拓扑序结算一次，保持旧行为的兜底。
        let order = topological_order(icfg);
        paths.push(
            order
                .into_iter()
                .filter_map(|index| icfg.nodes.get(index).map(|node| node.id.clone()))
                .collect(),
        );
    }
    let mut merged: BTreeMap<(usize, usize), (EffectStatus, Option<String>)> = BTreeMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut node_scopes: BTreeMap<String, Option<String>> = BTreeMap::new();
    for path in &paths {
        let replay = replay_path_with_scopes(icfg, path);
        let effects = replay.effects;
        let origins = replay.origins;
        warnings.extend(replay.warnings);
        for (node_id, scope) in replay.node_scopes {
            match node_scopes.entry(node_id) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(scope);
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    if entry.get() != &scope {
                        *entry.get_mut() = None;
                    }
                }
            }
        }
        for (position, effect) in effects.iter().enumerate() {
            let Some(origin) = origins.get(position).copied() else {
                continue;
            };
            let candidate = (effect.status, effect.consistency_risk.clone());
            match merged.get(&origin).cloned() {
                Some(current) => {
                    merged.insert(origin, merge_settlement(current, candidate));
                }
                None => {
                    merged.insert(origin, candidate);
                }
            }
        }
    }
    for ((node_index, effect_index), (status, risk)) in merged {
        if let Some(effect) = icfg
            .nodes
            .get_mut(node_index)
            .and_then(|node| node.effects.get_mut(effect_index))
        {
            effect.status = status;
            effect.consistency_risk = risk;
        }
    }
    for node in &mut icfg.nodes {
        node.tx_scope = node_scopes.get(&node.id).cloned().flatten();
    }
    icfg.warnings.extend(warnings);
    icfg.normalize();
}

/// 稳定拓扑序；回边跳过，非连通节点按 ID 补足。
fn topological_order(icfg: &BusinessIcfg) -> Vec<usize> {
    let indices: BTreeMap<&str, usize> = icfg
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    let mut indegree = vec![0_usize; icfg.nodes.len()];
    let mut outgoing = vec![Vec::new(); icfg.nodes.len()];
    for edge in &icfg.edges {
        if edge.is_back_edge || edge.kind == IcfgEdgeKind::BackEdge {
            continue;
        }
        let (Some(&src), Some(&dst)) = (
            indices.get(edge.src.as_str()),
            indices.get(edge.dst.as_str()),
        ) else {
            continue;
        };
        outgoing[src].push(dst);
        indegree[dst] += 1;
    }
    let mut ready: BTreeSet<usize> = indegree
        .iter()
        .enumerate()
        .filter_map(|(index, degree)| (*degree == 0).then_some(index))
        .collect();
    let mut order = Vec::new();
    while let Some(index) = ready.pop_first() {
        order.push(index);
        for next in &outgoing[index] {
            indegree[*next] = indegree[*next].saturating_sub(1);
            if indegree[*next] == 0 {
                ready.insert(*next);
            }
        }
    }
    let missing: Vec<usize> = (0..icfg.nodes.len())
        .filter(|index| !order.contains(index))
        .collect();
    order.extend(missing);
    order
}

/// 事务传播是否应创建独立栈帧；供 CFG 转换器统一调用。
pub fn starts_independent_transaction(propagation: TxPropagation) -> bool {
    matches!(
        propagation,
        TxPropagation::RequiresNew | TxPropagation::Nested
    )
}

/// 从效果集派生跨终态读/写签名，供 Outcome 与切片共用。
pub fn effect_resources(effects: &[FlowEffect]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut reads = BTreeSet::new();
    let mut writes = BTreeSet::new();
    for effect in effects {
        if matches!(
            effect.kind,
            EffectKind::DbRead | EffectKind::CacheRead | EffectKind::ExternalRead
        ) {
            reads.insert(effect.resource.clone());
        }
        if effect.kind.is_write() {
            writes.insert(format!("{}:{:?}", effect.resource, effect.status));
        }
    }
    (reads, writes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn early(id: &str, status: Option<u16>) -> IcfgNode {
        IcfgNode {
            id: id.into(),
            label: "return".into(),
            kind: IcfgNodeKind::EarlyExit,
            http_status: status,
            ..IcfgNode::default()
        }
    }

    fn call(id: &str, status: Option<u16>) -> IcfgNode {
        IcfgNode {
            id: id.into(),
            label: format!("c.JSON({}, …)", status.unwrap_or(0)),
            kind: IcfgNodeKind::CallSite,
            http_status: status,
            ..IcfgNode::default()
        }
    }

    fn edge(src: &str, dst: &str) -> IcfgEdge {
        IcfgEdge {
            src: src.into(),
            dst: dst.into(),
            kind: IcfgEdgeKind::Next,
            ..IcfgEdge::default()
        }
    }

    #[test]
    fn error_check_question_mark_branch_edges_get_failure_and_normal_labels() {
        let mut cfg = BusinessCfg::empty("f", "f.rs", karta_model::Language::Rust);
        cfg.nodes.push(crate::cfg::CfgNode {
            id: "branch".into(),
            kind: crate::cfg::CfgNodeKind::BranchHead,
            branch_semantic: Some(BranchSemantic::ErrorCheck),
            label: "query.usize(\"max_modules\", defaults.max_modules)?".into(),
            ..crate::cfg::CfgNode::default()
        });
        cfg.nodes.push(crate::cfg::CfgNode {
            id: "plain".into(),
            kind: crate::cfg::CfgNodeKind::BranchHead,
            branch_semantic: Some(BranchSemantic::ErrorCheck),
            label: "let Some(value) = x else { return }".into(),
            ..crate::cfg::CfgNode::default()
        });
        assert_eq!(
            error_check_edge_label(&cfg, "branch", ProviderEdgeKind::BranchTrue).as_deref(),
            Some("失败")
        );
        assert_eq!(
            error_check_edge_label(&cfg, "branch", ProviderEdgeKind::BranchFalse).as_deref(),
            Some("正常")
        );
        assert_eq!(
            error_check_edge_label(&cfg, "branch", ProviderEdgeKind::BranchCase),
            None
        );
        assert_eq!(
            error_check_edge_label(&cfg, "plain", ProviderEdgeKind::BranchTrue),
            None
        );
        assert_eq!(
            error_check_edge_label(&cfg, "missing", ProviderEdgeKind::BranchTrue),
            None
        );
    }

    #[test]
    fn bare_return_inherits_status_from_response_call() {
        let mut fragment = IcfgFragment {
            nodes: vec![
                IcfgNode {
                    id: "entry".into(),
                    kind: IcfgNodeKind::Entry,
                    ..IcfgNode::default()
                },
                call("json", Some(409)),
                early("ret", None),
            ],
            edges: vec![edge("entry", "json"), edge("json", "ret")],
            ..IcfgFragment::default()
        };
        inherit_early_exit_status(&mut fragment);
        let ret = fragment.nodes.iter().find(|node| node.id == "ret");
        assert_eq!(ret.and_then(|node| node.http_status), Some(409));
    }

    #[test]
    fn explicit_status_is_never_overwritten() {
        let mut fragment = IcfgFragment {
            nodes: vec![call("json", Some(409)), early("ret", Some(401))],
            edges: vec![edge("json", "ret")],
            ..IcfgFragment::default()
        };
        inherit_early_exit_status(&mut fragment);
        let ret = fragment.nodes.iter().find(|node| node.id == "ret");
        assert_eq!(ret.and_then(|node| node.http_status), Some(401));
    }

    #[test]
    fn inconsistent_predecessors_are_not_guessed() {
        let mut fragment = IcfgFragment {
            nodes: vec![
                call("json409", Some(409)),
                call("json500", Some(500)),
                early("ret", None),
            ],
            edges: vec![edge("json409", "ret"), edge("json500", "ret")],
            ..IcfgFragment::default()
        };
        inherit_early_exit_status(&mut fragment);
        let ret = fragment.nodes.iter().find(|node| node.id == "ret");
        assert_eq!(ret.and_then(|node| node.http_status), None);
    }

    #[test]
    fn mixed_success_and_failure_predecessors_are_not_guessed() {
        let mut fragment = IcfgFragment {
            nodes: vec![
                call("json200", Some(200)),
                call("json409", Some(409)),
                early("ret", None),
            ],
            edges: vec![edge("json200", "ret"), edge("json409", "ret")],
            ..IcfgFragment::default()
        };
        inherit_early_exit_status(&mut fragment);
        let ret = fragment.nodes.iter().find(|node| node.id == "ret");
        assert_eq!(ret.and_then(|node| node.http_status), None);
    }

    #[test]
    fn linear_success_status_is_inherited_but_merged_success_is_not() {
        // 线性 `c.JSON(200, …); return`:唯一前驱的 200 是确定的成功返回。
        let mut fragment = IcfgFragment {
            nodes: vec![call("json", Some(200)), early("ret", None)],
            edges: vec![edge("json", "ret")],
            ..IcfgFragment::default()
        };
        inherit_early_exit_status(&mut fragment);
        let ret = fragment.nodes.iter().find(|node| node.id == "ret");
        assert_eq!(ret.and_then(|node| node.http_status), Some(200));

        // 汇合点上的 2xx 可能是别的分支写的响应:不猜。
        let mut fragment = IcfgFragment {
            nodes: vec![
                call("json", Some(200)),
                IcfgNode {
                    id: "other".into(),
                    kind: IcfgNodeKind::ActionBlock,
                    ..IcfgNode::default()
                },
                early("ret", None),
            ],
            edges: vec![edge("json", "ret"), edge("other", "ret")],
            ..IcfgFragment::default()
        };
        inherit_early_exit_status(&mut fragment);
        let ret = fragment.nodes.iter().find(|node| node.id == "ret");
        assert_eq!(ret.and_then(|node| node.http_status), None);
    }

    #[test]
    fn rollback_call_between_response_and_return_still_inherits() {
        // Go: `c.JSON(409, …)` 与 `return` 之间常夹着 `tx.Rollback()`。
        let mut fragment = IcfgFragment {
            nodes: vec![
                call("json", Some(409)),
                IcfgNode {
                    id: "rollback".into(),
                    kind: IcfgNodeKind::CallSite,
                    http_status: None,
                    ..IcfgNode::default()
                },
                early("ret", None),
            ],
            edges: vec![edge("json", "rollback"), edge("rollback", "ret")],
            ..IcfgFragment::default()
        };
        inherit_early_exit_status(&mut fragment);
        let ret = fragment.nodes.iter().find(|node| node.id == "ret");
        // 无状态的前驱不阻断继承:沿唯一前驱回看到 409。
        assert_eq!(ret.and_then(|node| node.http_status), Some(409));
    }

    #[test]
    fn legacy_snapshot_without_transaction_policy_still_deserializes() {
        // 老快照没有声明式事务策略/异常类型字段,必须按默认值(显式事务)读回。
        let mut value = serde_json::to_value(FlowEffect {
            kind: EffectKind::TxBegin,
            resource: "spring:tx".into(),
            rollback_for: vec!["IOException".into()],
            checked_exception_commits: true,
            auto_commit_on_return: true,
            ..FlowEffect::default()
        })
        .unwrap_or_else(|error| panic!("serialize effect: {error}"));
        if let Some(object) = value.as_object_mut() {
            for key in [
                "rollback_for",
                "no_rollback_for",
                "checked_exception_commits",
                "auto_commit_on_return",
            ] {
                object.remove(key);
            }
        }
        let restored: FlowEffect =
            serde_json::from_value(value).unwrap_or_else(|error| panic!("legacy effect: {error}"));
        assert!(restored.rollback_for.is_empty());
        assert!(!restored.checked_exception_commits);
        assert!(!restored.auto_commit_on_return);

        let mut node_value = serde_json::to_value(IcfgNode {
            id: "ret".into(),
            exception_type: Some("IOException".into()),
            ..IcfgNode::default()
        })
        .unwrap_or_else(|error| panic!("serialize node: {error}"));
        if let Some(object) = node_value.as_object_mut() {
            object.remove("exception_type");
        }
        let restored: IcfgNode = serde_json::from_value(node_value)
            .unwrap_or_else(|error| panic!("legacy node: {error}"));
        assert!(restored.exception_type.is_none());
    }
}
