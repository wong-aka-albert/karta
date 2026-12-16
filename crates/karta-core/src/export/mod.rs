//! 确定性工程图导出:Mermaid / D2 / LikeC4。
//!
//! 本文件包含:
//! - [`ExportFormat`]/[`ExportView`]/[`ExportRequest`] —导出入口的稳定契约;
//! - [`ViewSnapshot`] —11 个视图投影的只读快照(导出器**只消费已算好的视图**);
//! - [`Diagram`] —归一化的中间图(节点/分组/边/时序消息),三种 DSL 共用;
//! - [`export`] —视图快照 → DSL 文本(`ExportDocument`);
//! - 各视图的映射函数与安全 ID/标签清洗工具。
//!
//! 纪律:
//! - **不重算任何图语义**:分组、排序、预算、SCC、折叠全部沿用视图投影的输出;
//! - **确定性**:节点/边严格按视图 Vec 顺序分配 `n0`、`n1`…,同一图两次导出逐字节一致;
//! - **防破坏转义**:标签里的引号、反斜杠、泛型尖括号、`{}`、`;`、`#`、路径斜杠统一清洗,
//!   绝不把用户输入拼进 DSL 的结构边界;
//! - **出口预算**:默认 ≤300 节点 / ≤800 边,超限截断并在首行注释写 `TRUNCATED`;
//! - 纯字符串计算:不读磁盘、不写文件、不依赖 `fs` 特性(WASM 依赖树里也没有 TOML)。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::graph::NodeKind;
use crate::query::PathSubgraph;
use crate::view::{
    ArchNodeKind, ArchitectureView, ButterflyView, ContractsView, DataModelView, DomainEdgeKind,
    DomainModelView, DsmView, EntryFlowView, EventsView, ReflexionState, ReflexionView,
    TreemapNode, TreemapNodeKind, TreemapView,
};

mod d2;
mod likec4;
mod mermaid;

/// 支持的图 DSL。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    /// Mermaid(`flowchart` / `sequenceDiagram` / `classDiagram` / `erDiagram`)。
    Mermaid,
    /// D2(嵌套容器 + 形状 + 虚线/告警样式)。
    D2,
    /// LikeC4(`specification`/`model`/`views`)。
    Likec4,
}

impl ExportFormat {
    /// 展示/文件后缀用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mermaid => "mermaid",
            Self::D2 => "d2",
            Self::Likec4 => "likec4",
        }
    }

    /// Markdown 代码围栏的语言标记。
    pub fn fence(self) -> &'static str {
        self.as_str()
    }

    /// 该 DSL 的单行注释前缀(三种格式各不相同,混用会让渲染器首行即报错)。
    pub fn comment_prefix(self) -> &'static str {
        match self {
            Self::Mermaid => "%%",
            Self::D2 => "#",
            Self::Likec4 => "//",
        }
    }

    /// 按 CLI/HTTP 参数解析;未知值返回 `None`。
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "mermaid" | "mmd" => Some(Self::Mermaid),
            "d2" => Some(Self::D2),
            "likec4" | "c4" => Some(Self::Likec4),
            _ => None,
        }
    }
}

/// 可导出的视图(与 `ViewKind` 一一对应)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportView {
    /// 分层架构。
    Architecture,
    /// 执行流(时序图)。
    Flow,
    /// 领域模型(类图)。
    Domain,
    /// 蝴蝶流。
    Butterfly,
    /// 两点路径。
    Path,
    /// DSM。
    Dsm,
    /// Treemap。
    Treemap,
    /// 接口契约。
    Contracts,
    /// 数据模型(ER 图)。
    DataModel,
    /// 业务域聚类与逻辑反射。
    Reflexion,
    /// 异步事件流。
    Events,
}

impl ExportView {
    /// 展示/参数用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Architecture => "architecture",
            Self::Flow => "flow",
            Self::Domain => "domain",
            Self::Butterfly => "butterfly",
            Self::Path => "path",
            Self::Dsm => "dsm",
            Self::Treemap => "treemap",
            Self::Contracts => "contracts",
            Self::DataModel => "data_model",
            Self::Reflexion => "reflexion",
            Self::Events => "events",
        }
    }

    /// 按 CLI/HTTP 参数解析;未知值返回 `None`。
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "architecture" | "arch" => Some(Self::Architecture),
            "flow" | "entry_flow" => Some(Self::Flow),
            "domain" | "domain_model" => Some(Self::Domain),
            "butterfly" => Some(Self::Butterfly),
            "path" => Some(Self::Path),
            "dsm" => Some(Self::Dsm),
            "treemap" => Some(Self::Treemap),
            "contracts" => Some(Self::Contracts),
            "data_model" | "data" | "data-model" => Some(Self::DataModel),
            "reflexion" => Some(Self::Reflexion),
            "events" | "event" => Some(Self::Events),
            _ => None,
        }
    }
}

/// 默认节点预算。
pub const DEFAULT_MAX_NODES: usize = 300;
/// 默认边预算。
pub const DEFAULT_MAX_EDGES: usize = 800;
/// 节点预算硬上限。
pub const MAX_EXPORT_NODES: usize = 300;
/// 边预算硬上限。
pub const MAX_EXPORT_EDGES: usize = 800;

/// 导出请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportRequest {
    /// 目标 DSL。
    pub format: ExportFormat,
    /// 图标题;缺省由视图名派生。
    pub title: Option<String>,
    /// 节点预算(1..=300)。
    pub max_nodes: usize,
    /// 边预算(1..=800)。
    pub max_edges: usize,
}

impl Default for ExportRequest {
    fn default() -> Self {
        Self {
            format: ExportFormat::Mermaid,
            title: None,
            max_nodes: DEFAULT_MAX_NODES,
            max_edges: DEFAULT_MAX_EDGES,
        }
    }
}

impl ExportRequest {
    fn clamped_nodes(&self) -> usize {
        if self.max_nodes == 0 {
            DEFAULT_MAX_NODES
        } else {
            self.max_nodes.clamp(1, MAX_EXPORT_NODES)
        }
    }

    fn clamped_edges(&self) -> usize {
        if self.max_edges == 0 {
            DEFAULT_MAX_EDGES
        } else {
            self.max_edges.clamp(1, MAX_EXPORT_EDGES)
        }
    }
}

/// 视图投影的只读快照。
#[derive(Debug, Clone, Copy)]
pub enum ViewSnapshot<'a> {
    /// 分层架构。
    Architecture(&'a ArchitectureView),
    /// 执行流。
    Flow(&'a EntryFlowView),
    /// 领域模型。
    Domain(&'a DomainModelView),
    /// 蝴蝶流。
    Butterfly(&'a ButterflyView),
    /// 两点路径。
    Path(&'a PathSubgraph),
    /// DSM。
    Dsm(&'a DsmView),
    /// Treemap。
    Treemap(&'a TreemapView),
    /// 接口契约。
    Contracts(&'a ContractsView),
    /// 数据模型。
    DataModel(&'a DataModelView),
    /// 业务域聚类与逻辑反射。
    Reflexion(&'a ReflexionView),
    /// 异步事件流。
    Events(&'a EventsView),
}

impl ViewSnapshot<'_> {
    /// 快照对应的视图种类。
    pub fn view(&self) -> ExportView {
        match self {
            Self::Architecture(_) => ExportView::Architecture,
            Self::Flow(_) => ExportView::Flow,
            Self::Domain(_) => ExportView::Domain,
            Self::Butterfly(_) => ExportView::Butterfly,
            Self::Path(_) => ExportView::Path,
            Self::Dsm(_) => ExportView::Dsm,
            Self::Treemap(_) => ExportView::Treemap,
            Self::Contracts(_) => ExportView::Contracts,
            Self::DataModel(_) => ExportView::DataModel,
            Self::Reflexion(_) => ExportView::Reflexion,
            Self::Events(_) => ExportView::Events,
        }
    }
}

/// 一次导出的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportDocument {
    /// DSL 文本(以注释头开始)。
    pub content: String,
    /// 实际使用的 DSL。
    pub format: ExportFormat,
    /// 视图种类。
    pub view: ExportView,
    /// 是否因预算截断。
    pub truncated: bool,
    /// 实际输出节点数。
    pub node_count: usize,
    /// 实际输出边数。
    pub edge_count: usize,
    /// 口径/空态说明。
    pub hints: Vec<String>,
}

/// 中间图的渲染模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagramMode {
    /// 流程图/架构图。
    Flow,
    /// 时序图(执行流)。
    Sequence,
    /// 类图(领域模型)。
    Class,
    /// ER 图(数据模型)。
    Er,
}

/// 节点形状(D2/LikeC4 用;Mermaid 按其模式忽略)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeShape {
    /// 普通节点。
    Box,
    /// 服务/模块。
    Service,
    /// API 端点。
    Api,
    /// 数据库表。
    Database,
    /// 事件通道。
    Event,
    /// 参与者/角色。
    Actor,
}

/// 一个分组(单层;嵌套视图压平成顶层分组)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramGroup {
    /// 分组展示名。
    pub label: String,
}

/// 一个节点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramNode {
    /// 原始 ID(用于边映射,不进 DSL)。
    pub raw_id: String,
    /// 展示名(未转义)。
    pub label: String,
    /// 所属分组下标。
    pub group: Option<usize>,
    /// 形状。
    pub shape: NodeShape,
    /// 类图成员(方法名/签名)。
    pub members: Vec<String>,
    /// ER 图属性(列摘要)。
    pub attributes: Vec<String>,
    /// 是否告警(违规/风险)。
    pub warning: bool,
}

/// 一条边。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramEdge {
    /// 起点。
    pub src: String,
    /// 终点。
    pub dst: String,
    /// 边标签。
    pub label: String,
    /// 是否虚线(文档过期/缺失/跨边界)。
    pub dashed: bool,
    /// 是否告警(违规/风险)。
    pub warning: bool,
}

/// 时序图的一条消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceMessage {
    /// 发送方(节点 raw_id)。
    pub from: String,
    /// 接收方(节点 raw_id)。
    pub to: String,
    /// 标签(调用序号 + 说明)。
    pub label: String,
}

/// 归一化后的中间图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagram {
    /// 渲染模式。
    pub mode: DiagramMode,
    /// 标题。
    pub title: String,
    /// 分组。
    pub groups: Vec<DiagramGroup>,
    /// 节点。
    pub nodes: Vec<DiagramNode>,
    /// 边。
    pub edges: Vec<DiagramEdge>,
    /// 时序消息(仅 [`DiagramMode::Sequence`])。
    pub messages: Vec<SequenceMessage>,
    /// 是否截断。
    pub truncated: bool,
    /// 截断前节点总数。
    pub total_nodes: usize,
    /// 截断前边总数。
    pub total_edges: usize,
    /// 口径说明。
    pub hints: Vec<String>,
}

impl Diagram {
    fn new(mode: DiagramMode, title: impl Into<String>) -> Self {
        Self {
            mode,
            title: title.into(),
            groups: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            messages: Vec::new(),
            truncated: false,
            total_nodes: 0,
            total_edges: 0,
            hints: Vec::new(),
        }
    }

    fn group(&mut self, label: impl Into<String>) -> usize {
        self.groups.push(DiagramGroup {
            label: label.into(),
        });
        self.groups.len() - 1
    }

    fn node(&mut self, node: DiagramNode) {
        self.nodes.push(node);
    }

    fn edge(&mut self, edge: DiagramEdge) {
        self.edges.push(edge);
    }

    /// 施加出口预算:节点/边超限就截断,并丢掉两端不在输出里的边。
    fn enforce_budget(&mut self, max_nodes: usize, max_edges: usize) {
        self.total_nodes = self.nodes.len();
        self.total_edges = self.edges.len();
        if self.nodes.len() > max_nodes {
            self.nodes.truncate(max_nodes);
            self.truncated = true;
        }
        let keep: std::collections::BTreeSet<&str> =
            self.nodes.iter().map(|node| node.raw_id.as_str()).collect();
        self.edges
            .retain(|edge| keep.contains(edge.src.as_str()) && keep.contains(edge.dst.as_str()));
        self.messages.retain(|message| {
            keep.contains(message.from.as_str()) && keep.contains(message.to.as_str())
        });
        if self.edges.len() > max_edges {
            self.edges.truncate(max_edges);
            self.truncated = true;
        }
        if self.messages.len() > max_edges {
            self.messages.truncate(max_edges);
            self.truncated = true;
        }
        if self.truncated {
            self.hints.push(format!(
                "TRUNCATED: showing {} / {} 节点, {} / {} 边",
                self.nodes.len(),
                self.total_nodes,
                self.edges.len().max(self.messages.len()),
                self.total_edges,
            ));
        }
    }
}

/// 导出:视图快照 → DSL 文本。
pub fn export(view: ViewSnapshot<'_>, request: &ExportRequest) -> ExportDocument {
    let mut diagram = match view {
        ViewSnapshot::Architecture(view) => from_architecture(view),
        ViewSnapshot::Flow(view) => from_flow(view),
        ViewSnapshot::Domain(view) => from_domain(view),
        ViewSnapshot::Butterfly(view) => from_butterfly(view),
        ViewSnapshot::Path(view) => from_path(view),
        ViewSnapshot::Dsm(view) => from_dsm(view),
        ViewSnapshot::Treemap(view) => from_treemap(view),
        ViewSnapshot::Contracts(view) => from_contracts(view),
        ViewSnapshot::DataModel(view) => from_data_model(view),
        ViewSnapshot::Reflexion(view) => from_reflexion(view),
        ViewSnapshot::Events(view) => from_events(view),
    };
    if let Some(title) = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        diagram.title = title.to_string();
    }
    diagram.enforce_budget(request.clamped_nodes(), request.clamped_edges());
    let view = view.view();
    let content = match request.format {
        ExportFormat::Mermaid => mermaid::render(&diagram, view, request.format),
        ExportFormat::D2 => d2::render(&diagram, view, request.format),
        ExportFormat::Likec4 => likec4::render(&diagram, view, request.format),
    };
    ExportDocument {
        content,
        format: request.format,
        view,
        truncated: diagram.truncated,
        node_count: diagram.nodes.len(),
        edge_count: diagram.edges.len().max(diagram.messages.len()),
        hints: diagram.hints,
    }
}

/// 视图参数(CLI / Bridge / MCP 共用的一份适配结构)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportViewOptions {
    /// 焦点符号(执行流入口 / 蝴蝶流目标 / 路径起点)。
    pub focus: Option<String>,
    /// 路径终点。
    pub to: Option<String>,
    /// 作用域前缀(领域模型 / 数据模型)。
    pub scope: Option<String>,
    /// 数据模型模式:`ownership` / `erd`。
    pub mode: Option<String>,
    /// 架构图折叠无关目录。
    pub reduce: bool,
    /// 架构图展开的容器。
    pub expand: Vec<String>,
    /// 事件 topic 前缀。
    pub topic_prefix: Option<String>,
    /// 执行流/路径深度。
    pub depth: usize,
    /// 蝴蝶流上游跳数。
    pub hops_in: usize,
    /// 蝴蝶流下游跳数。
    pub hops_out: usize,
}

impl Default for ExportViewOptions {
    fn default() -> Self {
        Self {
            focus: None,
            to: None,
            scope: None,
            mode: None,
            reduce: false,
            expand: Vec::new(),
            topic_prefix: None,
            depth: 4,
            hops_in: 2,
            hops_out: 2,
        }
    }
}

/// 便捷入口:图 + 视图参数 → 导出文档(三种宿主共用,避免各写一份视图选项)。
///
/// `spec` 只在 `view == Reflexion` 时使用(TOML 解析留在宿主层的 `fs` 特性里);
/// 缺规则文件时返回明确错误,不返回空图。
pub fn export_view(
    graph: &crate::graph::Graph,
    graph_file: &crate::store::GraphFile,
    view: ExportView,
    request: &ExportRequest,
    options: &ExportViewOptions,
    spec: Option<&crate::view::ArchSpec>,
) -> Result<ExportDocument, String> {
    use crate::view::*;
    let filters = FilterOptions::default();
    let document = match view {
        ExportView::Architecture => {
            let view = architecture_view(
                graph,
                &ArchOptions {
                    filters,
                    expanded_containers: options.expand.clone(),
                    reduce: options.reduce,
                    ..ArchOptions::default()
                },
            );
            export(ViewSnapshot::Architecture(&view), request)
        }
        ExportView::Flow => {
            let view = entry_flow_view(
                graph,
                options.focus.as_ref(),
                &FlowOptions {
                    filters,
                    max_depth: options.depth,
                    ..FlowOptions::default()
                },
            );
            export(ViewSnapshot::Flow(&view), request)
        }
        ExportView::Domain => {
            let view = domain_model_view(
                graph,
                &DomainOptions {
                    filters,
                    scope: options.scope.clone(),
                    ..DomainOptions::default()
                },
            );
            export(ViewSnapshot::Domain(&view), request)
        }
        ExportView::Butterfly => {
            let view = butterfly_view(
                graph,
                options.focus.as_ref(),
                &ButterflyOptions {
                    filters,
                    hops_in: options.hops_in,
                    hops_out: options.hops_out,
                    ..ButterflyOptions::default()
                },
            );
            export(ViewSnapshot::Butterfly(&view), request)
        }
        ExportView::Path => {
            let from = options.focus.as_ref().ok_or("path 导出需要 focus(起点)")?;
            let to = options.to.as_ref().ok_or("path 导出需要 to(终点)")?;
            let view = crate::query::trace_paths(
                graph,
                from,
                to,
                &[crate::graph::Relation::Calls],
                &crate::query::QueryOptions {
                    depth: options.depth,
                    ..crate::query::QueryOptions::default()
                },
            );
            export(ViewSnapshot::Path(&view), request)
        }
        ExportView::Dsm => {
            let view = dsm_view(graph, &DsmOptions::default());
            export(ViewSnapshot::Dsm(&view), request)
        }
        ExportView::Treemap => {
            let view = treemap_view(graph, graph_file, &TreemapOptions::default());
            export(ViewSnapshot::Treemap(&view), request)
        }
        ExportView::Contracts => {
            let view = contracts_view(graph, &ContractOptions::default());
            export(ViewSnapshot::Contracts(&view), request)
        }
        ExportView::DataModel => {
            let mode = match options.mode.as_deref() {
                None | Some("") | Some("ownership") => DataViewMode::Ownership,
                Some("erd") => DataViewMode::Erd,
                Some(other) => {
                    return Err(format!("未知数据模型模式 `{other}`;支持 ownership / erd"));
                }
            };
            let view = data_model_view(
                graph,
                &DataModelOptions {
                    filters,
                    mode,
                    scope: options.scope.clone(),
                    ..DataModelOptions::default()
                },
            );
            export(ViewSnapshot::DataModel(&view), request)
        }
        ExportView::Reflexion => {
            let spec =
                spec.ok_or("逻辑反射导出需要 karta.arch.toml(用 --spec 指定或先 arch init)")?;
            let view = reflexion_view(
                graph,
                spec,
                &ReflexionOptions {
                    scope: options.scope.clone(),
                    ..ReflexionOptions::default()
                },
            );
            export(ViewSnapshot::Reflexion(&view), request)
        }
        ExportView::Events => {
            // 用 `EventsOptions` 自己的默认降噪(hide_tests:true):Web 视图与导出同一口径,
            // 不能拿 `FilterOptions::default()` 把测试文件重新放回来。
            let view = events_view(
                graph,
                &EventsOptions {
                    scope: options.scope.clone(),
                    topic_prefix: options.topic_prefix.clone(),
                    ..EventsOptions::default()
                },
            );
            export(ViewSnapshot::Events(&view), request)
        }
    };
    Ok(document)
}

// ---------- 视图 → 中间图 ----------

fn from_architecture(view: &ArchitectureView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "分层架构");
    let parent_of: BTreeMap<&str, Option<&str>> = view
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node.parent.as_deref()))
        .collect();
    // 只有「真正有子节点」的模块才用 subgraph 表达;否则模块自己就是一个节点,
    // 这样未展开时分组之间的边不会因为容器没内容而整条消失。
    let mut expanded: BTreeMap<&str, bool> = BTreeMap::new();
    for node in &view.nodes {
        if node.kind == ArchNodeKind::Group {
            expanded.entry(node.id.as_str()).or_insert(false);
        }
    }
    for node in &view.nodes {
        if node.kind == ArchNodeKind::Group {
            continue;
        }
        let mut current = node.parent.as_deref();
        while let Some(id) = current {
            if let Some(flag) = expanded.get_mut(id) {
                *flag = true;
                break;
            }
            current = parent_of.get(id).copied().flatten();
        }
    }
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for node in &view.nodes {
        if node.kind == ArchNodeKind::Group && expanded.get(node.id.as_str()) == Some(&true) {
            groups.insert(node.id.as_str(), diagram.group(node.label.clone()));
        }
    }
    for node in &view.nodes {
        let mut group = None;
        let mut current = node.parent.as_deref();
        while let Some(id) = current {
            if let Some(index) = groups.get(id) {
                group = Some(*index);
                break;
            }
            current = parent_of.get(id).copied().flatten();
        }
        // 有子节点的模块已经由 subgraph 承担;其余模块（含未展开的顶层分组）落成节点。
        if node.kind == ArchNodeKind::Group && expanded.get(node.id.as_str()) == Some(&true) {
            continue;
        }
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: node.label.clone(),
            group,
            shape: match node.kind {
                ArchNodeKind::Group => NodeShape::Service,
                ArchNodeKind::Directory => NodeShape::Box,
                ArchNodeKind::File => NodeShape::Box,
            },
            members: Vec::new(),
            attributes: Vec::new(),
            warning: node.has_cycle,
        });
    }
    for node in &view.isolated_groups {
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: format!("{} · 孤立", node.label),
            group: None,
            shape: NodeShape::Service,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: false,
        });
    }
    for edge in &view.edges {
        if edge.is_transitive_redundant {
            continue;
        }
        diagram.edge(DiagramEdge {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            label: format!("×{}", edge.raw_ref_count),
            dashed: edge.is_feedback_cycle,
            warning: edge.is_feedback_cycle,
        });
    }
    if diagram.nodes.is_empty() {
        diagram
            .hints
            .push("架构视图为空:放宽展开容器或过滤条件。".to_string());
    }
    diagram
}

fn from_flow(view: &EntryFlowView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Sequence, "执行流");
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for lane in &view.lanes {
        groups.insert(lane.id.as_str(), diagram.group(lane.label.clone()));
    }
    for node in &view.nodes {
        let group = groups.get(node.lane_id.as_str()).copied();
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: node.label.clone(),
            group,
            shape: NodeShape::Actor,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: node.is_utility,
        });
    }
    for step in &view.steps {
        diagram.messages.push(SequenceMessage {
            from: step.src.clone(),
            to: step.dst.clone(),
            label: format!(
                "{} {}",
                step.call_order,
                if step.cross_lane {
                    "跨泳道"
                } else {
                    "调用"
                }
            ),
        });
    }
    if diagram.nodes.is_empty() {
        diagram
            .hints
            .push("执行流为空:给一个入口符号,或先确认索引里有 main/handler。".to_string());
    }
    diagram
}

fn from_domain(view: &DomainModelView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Class, "领域模型");
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for container in &view.containers {
        groups.insert(
            container.id.as_str(),
            diagram.group(container.label.clone()),
        );
    }
    for node in &view.nodes {
        let mut members = node.sample_methods.clone();
        if let Some(signature) = &node.signature {
            members.insert(0, signature.clone());
        }
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: format!("{} ({:?})", node.label, node.role),
            group: groups.get(node.container_id.as_str()).copied(),
            shape: NodeShape::Box,
            members,
            attributes: Vec::new(),
            warning: node.kind == NodeKind::Trait && node.impl_count == 0,
        });
    }
    for node in &view.isolated_types {
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: format!("{} (孤立)", node.label),
            group: None,
            shape: NodeShape::Box,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: true,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            label: format!("{} ×{}", domain_edge_label(edge.kind), edge.count),
            dashed: matches!(edge.kind, DomainEdgeKind::References),
            warning: false,
        });
    }
    if diagram.nodes.is_empty() {
        diagram
            .hints
            .push("领域模型为空:放宽 scope 或关闭脚手架隐藏。".to_string());
    }
    diagram
}

fn domain_edge_label(kind: DomainEdgeKind) -> &'static str {
    match kind {
        DomainEdgeKind::HasField => "字段",
        DomainEdgeKind::Implements => "实现",
        DomainEdgeKind::Inherits => "继承",
        DomainEdgeKind::References | DomainEdgeKind::Calls => "引用",
    }
}

fn from_butterfly(view: &ButterflyView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "蝴蝶流");
    let inbound = diagram.group("上游");
    let focus = diagram.group("焦点");
    let outbound = diagram.group("下游");
    for node in &view.nodes {
        let group = match node.side {
            crate::query::ContextSide::Inbound => inbound,
            crate::query::ContextSide::Focus => focus,
            crate::query::ContextSide::Outbound => outbound,
        };
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: node.label.clone(),
            group: Some(group),
            shape: NodeShape::Box,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: false,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            label: edge.relation.as_str().to_string(),
            dashed: false,
            warning: false,
        });
    }
    if view.target.is_none() {
        diagram
            .hints
            .push("没有焦点:先选中一个符号再导出蝴蝶流。".to_string());
    }
    diagram
}

fn from_path(view: &PathSubgraph) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "路径追踪");
    diagram.group("路径");
    for node in &view.nodes {
        diagram.node(DiagramNode {
            raw_id: node.id.clone(),
            label: node.label.clone(),
            group: Some(0),
            shape: NodeShape::Box,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: false,
        });
    }
    for path in &view.paths {
        for pair in path.windows(2) {
            if let [src, dst] = pair {
                diagram.edge(DiagramEdge {
                    src: src.clone(),
                    dst: dst.clone(),
                    label: String::new(),
                    dashed: false,
                    warning: false,
                });
            }
        }
    }
    if !view.reachable {
        diagram
            .hints
            .push("两点之间不可达:图里只有端点与已探索的边。".to_string());
    }
    diagram
}

fn from_dsm(view: &DsmView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "依赖结构矩阵");
    diagram.group("模块");
    for item in &view.items {
        diagram.node(DiagramNode {
            raw_id: item.id.clone(),
            label: item.label.clone(),
            group: Some(0),
            shape: NodeShape::Service,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: item.is_cycle,
        });
    }
    for cell in &view.cells {
        let (Some(src), Some(dst)) = (view.items.get(cell.row), view.items.get(cell.column)) else {
            continue;
        };
        diagram.edge(DiagramEdge {
            src: src.id.clone(),
            dst: dst.id.clone(),
            label: format!("×{}", cell.count),
            dashed: cell.in_upper_triangle,
            warning: cell.is_cycle,
        });
    }
    diagram
}

fn from_treemap(view: &TreemapView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "文件体积");
    for root in &view.roots {
        let group = diagram.group(root.label.clone());
        append_treemap(&mut diagram, root, group, "");
    }
    diagram.hints.push(format!(
        "{} 个文件 · {} 行;文件在分组内按路径深度展开。",
        view.total_files, view.total_loc
    ));
    diagram
}

fn append_treemap(diagram: &mut Diagram, node: &TreemapNode, group: usize, prefix: &str) {
    if node.kind == TreemapNodeKind::File || node.children.is_empty() {
        if node.kind == TreemapNodeKind::File {
            diagram.node(DiagramNode {
                raw_id: node.id.clone(),
                label: if prefix.is_empty() {
                    node.label.clone()
                } else {
                    format!("{prefix}/{}", node.label)
                },
                group: Some(group),
                shape: NodeShape::Box,
                members: Vec::new(),
                attributes: vec![format!("LOC {}", node.loc)],
                warning: node.cross_coupling > 0,
            });
        }
        return;
    }
    let next = if prefix.is_empty() {
        node.label.clone()
    } else {
        format!("{prefix}/{}", node.label)
    };
    for child in &node.children {
        append_treemap(diagram, child, group, &next);
    }
}

fn from_contracts(view: &ContractsView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "接口契约");
    let client = diagram.group("客户端模块");
    let bus = diagram.group("契约端点");
    let server = diagram.group("服务端模块");
    // 同一个符号可能既是某个端点的调用方、又是另一个端点的处理方:节点 ID 必须带侧别,
    // 否则两边 subgraph 声明同一个节点,渲染器只认最后一次归属、连线端点也无法区分。
    let mut client_ids: BTreeSet<&str> = BTreeSet::new();
    let mut server_ids: BTreeSet<&str> = BTreeSet::new();
    for party in &view.parties {
        let (group, prefix) = match party.side {
            crate::view::ContractSide::Client => {
                client_ids.insert(party.id.as_str());
                (client, "client")
            }
            crate::view::ContractSide::Server => {
                server_ids.insert(party.id.as_str());
                (server, "server")
            }
        };
        diagram.node(DiagramNode {
            raw_id: sided_id(prefix, &party.id),
            label: party.label.clone(),
            group: Some(group),
            shape: NodeShape::Actor,
            members: Vec::new(),
            attributes: vec![format!("{}:{}", party.file, party.line)],
            warning: false,
        });
    }
    for endpoint in &view.endpoints {
        diagram.node(DiagramNode {
            raw_id: endpoint.id.clone(),
            label: endpoint.label.clone(),
            group: Some(bus),
            shape: NodeShape::Api,
            members: Vec::new(),
            attributes: vec![format!("{}:{}", endpoint.file, endpoint.line)],
            warning: endpoint.health != crate::view::ContractHealth::Connected,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: sided_endpoint(
                &[(&client_ids, "client"), (&server_ids, "server")],
                &edge.src,
                "client",
            ),
            dst: sided_endpoint(
                &[(&client_ids, "client"), (&server_ids, "server")],
                &edge.dst,
                "server",
            ),
            label: edge.relation.as_str().to_string(),
            dashed: edge.confidence == crate::graph::Confidence::Inferred,
            warning: false,
        });
    }
    if view.endpoints.is_empty() {
        diagram
            .hints
            .push("没有端点:确认索引含路由/MCP 注册/.proto/OpenAPI。".to_string());
    }
    diagram
}

fn from_data_model(view: &DataModelView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Er, "数据模型");
    for table in &view.tables {
        let attributes = table
            .columns_summary
            .as_deref()
            .map(|columns| {
                columns
                    .split(',')
                    .map(str::trim)
                    .filter(|column| !column.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        diagram.node(DiagramNode {
            raw_id: table.id.clone(),
            label: table.label.clone(),
            group: None,
            shape: NodeShape::Database,
            members: Vec::new(),
            attributes,
            warning: table.is_shared_write || table.is_implicit,
        });
    }
    // 读写方是 `reads_table`/`writes_table` 的一端:不加入节点,`enforce_budget` 会把
    // 这些边整段丢掉(所有权模式最后只剩几张没有任何连线的表)。
    let mut reader_ids: BTreeSet<&str> = BTreeSet::new();
    let mut writer_ids: BTreeSet<&str> = BTreeSet::new();
    for party in &view.parties {
        let prefix = match party.side {
            crate::view::DataPartySide::Reader => {
                reader_ids.insert(party.id.as_str());
                "reader"
            }
            crate::view::DataPartySide::Writer => {
                writer_ids.insert(party.id.as_str());
                "writer"
            }
        };
        diagram.node(DiagramNode {
            raw_id: sided_id(prefix, &party.id),
            label: party.label.clone(),
            group: None,
            shape: NodeShape::Actor,
            members: Vec::new(),
            attributes: vec![format!("{}:{}", party.file, party.line)],
            warning: false,
        });
    }
    for edge in &view.edges {
        // 读写边的起点是读写方;外键边的两端都是表,保持裸 ID。
        let src = match edge.relation {
            crate::graph::Relation::ReadsTable => {
                sided_endpoint(&[(&reader_ids, "reader")], &edge.src, "reader")
            }
            crate::graph::Relation::WritesTable => {
                sided_endpoint(&[(&writer_ids, "writer")], &edge.src, "writer")
            }
            _ => edge.src.clone(),
        };
        diagram.edge(DiagramEdge {
            src,
            dst: edge.dst.clone(),
            label: edge.relation.as_str().to_string(),
            dashed: edge.relation != crate::graph::Relation::ForeignKey,
            warning: false,
        });
    }
    if view.tables.is_empty() {
        diagram
            .hints
            .push("没有数据表:确认索引含 DDL/ORM Schema 或源码读写。".to_string());
    }
    diagram
}

fn from_reflexion(view: &ReflexionView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "逻辑反射");
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for module in &view.modules {
        groups.insert(module.id.as_str(), diagram.group(module.label.clone()));
    }
    for module in &view.modules {
        diagram.node(DiagramNode {
            raw_id: module.id.clone(),
            label: format!("{} · {} 文件", module.label, module.file_count),
            group: groups.get(module.id.as_str()).copied(),
            shape: NodeShape::Service,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: false,
        });
    }
    if !view.unmapped_files.is_empty() {
        let unmapped = diagram.group("未归档");
        diagram.node(DiagramNode {
            raw_id: "unmapped".to_string(),
            label: format!("未归档 · {} 文件", view.unmapped_files.len()),
            group: Some(unmapped),
            shape: NodeShape::Box,
            members: Vec::new(),
            attributes: Vec::new(),
            warning: true,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            label: if edge.state == ReflexionState::Divergent {
                format!("违规 ×{}", edge.ref_count)
            } else {
                format!("一致 ×{}", edge.ref_count)
            },
            dashed: false,
            warning: edge.state == ReflexionState::Divergent,
        });
    }
    for rule in &view.absent_rules {
        diagram.edge(DiagramEdge {
            src: rule.from.clone(),
            dst: rule.to.clone(),
            label: "缺失规则".to_string(),
            dashed: true,
            warning: false,
        });
    }
    diagram
}

fn from_events(view: &EventsView) -> Diagram {
    let mut diagram = Diagram::new(DiagramMode::Flow, "异步事件流");
    let publisher = diagram.group("发布方模块");
    let bus = diagram.group("事件通道");
    let consumer = diagram.group("消费方模块");
    // 同一个函数可能既发布又订阅:节点 ID 带侧别,避免同号节点被两个 subgraph 抢归属。
    let mut publisher_ids: BTreeSet<&str> = BTreeSet::new();
    let mut consumer_ids: BTreeSet<&str> = BTreeSet::new();
    for party in &view.parties {
        let (group, prefix) = match party.side {
            crate::view::EventSide::Publisher => {
                publisher_ids.insert(party.id.as_str());
                (publisher, "publisher")
            }
            crate::view::EventSide::Consumer => {
                consumer_ids.insert(party.id.as_str());
                (consumer, "consumer")
            }
        };
        diagram.node(DiagramNode {
            raw_id: sided_id(prefix, &party.id),
            label: party.label.clone(),
            group: Some(group),
            shape: NodeShape::Actor,
            members: Vec::new(),
            attributes: vec![format!("{}:{}", party.file, party.line)],
            warning: false,
        });
    }
    for channel in &view.channels {
        diagram.node(DiagramNode {
            raw_id: channel.id.clone(),
            label: format!("{} · {}", channel.broker.as_str(), channel.topic),
            group: Some(bus),
            shape: NodeShape::Event,
            members: Vec::new(),
            attributes: vec![format!(
                "{} 发布 / {} 消费",
                channel.publisher_count, channel.consumer_count
            )],
            warning: channel.health != crate::view::EventChannelHealth::Connected,
        });
    }
    for edge in &view.edges {
        diagram.edge(DiagramEdge {
            src: sided_endpoint(
                &[(&publisher_ids, "publisher"), (&consumer_ids, "consumer")],
                &edge.src,
                "publisher",
            ),
            dst: sided_endpoint(
                &[(&publisher_ids, "publisher"), (&consumer_ids, "consumer")],
                &edge.dst,
                "consumer",
            ),
            label: match edge.relation {
                crate::graph::Relation::PublishesEvent => "发布".to_string(),
                _ => "订阅".to_string(),
            },
            dashed: edge.relation == crate::graph::Relation::SubscribesEvent,
            warning: false,
        });
    }
    if view.channels.is_empty() {
        diagram
            .hints
            .push("没有事件通道:确认索引含 AsyncAPI 或消息客户端调用。".to_string());
    }
    diagram
}

// ---------- 渲染共用工具 ----------

/// 参与方节点 ID:带侧别前缀。同一符号可能同时是调用方与处理方、发布方与消费方、
/// 读者与写者,裸 ID 会让两栏抢同一个节点。
fn sided_id(prefix: &str, id: &str) -> String {
    format!("{prefix}:{id}")
}

/// 边端点:命中参与方就换成带侧别的 ID(优先 `preferred` 那一侧),
/// 端点/表/通道这类非参与方节点保持裸 ID。
fn sided_endpoint(sides: &[(&BTreeSet<&str>, &str)], id: &str, preferred: &str) -> String {
    let mut fallback: Option<&str> = None;
    for (ids, prefix) in sides {
        if !ids.contains(id) {
            continue;
        }
        if *prefix == preferred {
            return sided_id(prefix, id);
        }
        fallback.get_or_insert(prefix);
    }
    match fallback {
        Some(prefix) => sided_id(prefix, id),
        None => id.to_string(),
    }
}

/// 确定性 ID 分配器:按第一次出现顺序给 `n0`、`n1`…。
pub(crate) struct IdMap<'a> {
    ids: BTreeMap<&'a str, String>,
}

impl<'a> IdMap<'a> {
    fn new(diagram: &'a Diagram) -> Self {
        let mut ids = BTreeMap::new();
        let mut next = 0usize;
        for node in &diagram.nodes {
            ids.entry(node.raw_id.as_str()).or_insert_with(|| {
                let id = format!("n{next}");
                next += 1;
                id
            });
        }
        for message in &diagram.messages {
            for id in [message.from.as_str(), message.to.as_str()] {
                ids.entry(id).or_insert_with(|| {
                    let id = format!("n{next}");
                    next += 1;
                    id
                });
            }
        }
        Self { ids }
    }

    /// 原始 ID → DSL 安全 ID;没出现过的返回 `None`(调用方丢边)。
    fn get(&self, raw: &str) -> Option<&str> {
        self.ids.get(raw).map(String::as_str)
    }
}

/// 清洗标签:去掉会破坏 DSL 的结构字符,压缩空白,限制长度。
pub(crate) fn clean_label(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let mapped = match ch {
            '"' => '\'',
            '\\' => '/',
            '\n' | '\r' | '\t' => ' ',
            '<' => '‹',
            '>' => '›',
            '{' => '(',
            '}' => ')',
            ';' => ',',
            '#' => '♯',
            '|' => '¦',
            _ => ch,
        };
        cleaned.push(mapped);
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 80;
    if collapsed.chars().count() > MAX {
        let mut truncated: String = collapsed.chars().take(MAX - 1).collect();
        truncated.push('…');
        truncated
    } else {
        collapsed
    }
}

/// 文件头注释:格式、视图、标题与截断说明;三种 DSL 共用同一套字段,但注释前缀必须各用各的
/// (Mermaid `%%`、D2 `#`、LikeC4 `//`)。
pub(crate) fn header(diagram: &Diagram, view: ExportView, format: ExportFormat) -> String {
    let mut out = String::new();
    let prefix = format.comment_prefix();
    let _ = writeln!(
        out,
        "{prefix} karta export · view={} format={} title={}",
        view.as_str(),
        format.as_str(),
        clean_label(&diagram.title)
    );
    if diagram.truncated {
        let _ = writeln!(
            out,
            "{prefix} TRUNCATED: showing {} / {} nodes, {} / {} edges",
            diagram.nodes.len(),
            diagram.total_nodes,
            diagram.edges.len().max(diagram.messages.len()),
            diagram.total_edges,
        );
    }
    for hint in &diagram.hints {
        let _ = writeln!(out, "{prefix} note: {}", clean_label(hint));
    }
    out
}

#[cfg(test)]
mod tests;
