//! 导出的稳定公共契约与中间图模型（`ExportFormat`/`ExportView`/`ViewSnapshot`/`Diagram` 等）。
//!
//! 从 `export/mod.rs` 与 `common.rs` 中拆出，渲染器与映射层只依赖本模型或 `common`
//! 的工具函数，不反向依赖 `export/mod.rs` 的分派入口。

use serde::{Deserialize, Serialize};

use crate::arch::{ArchitectureView, DsmView, TreemapView};
use crate::boundaries::{ContractsView, DataModelView, EventsView};
use crate::domain::DomainModelView;
use crate::flow::ButterflyView;
use crate::governance::ReflexionView;
use karta_analysis::flow::EntryFlowView;
use karta_analysis::query::PathSubgraph;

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

/// 可导出的图视图（独立导出 token，不等同于工作台 `#v=` 的形态枚举）。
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
    /// 规则反射（CI / 图导出；工作台规则叠加随业务域边界一起展示）。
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
    pub(crate) fn clamped_nodes(&self) -> usize {
        if self.max_nodes == 0 {
            DEFAULT_MAX_NODES
        } else {
            self.max_nodes.clamp(1, MAX_EXPORT_NODES)
        }
    }

    pub(crate) fn clamped_edges(&self) -> usize {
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
    /// 规则反射。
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
    pub(crate) fn new(mode: DiagramMode, title: impl Into<String>) -> Self {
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

    pub(crate) fn group(&mut self, label: impl Into<String>) -> usize {
        self.groups.push(DiagramGroup {
            label: label.into(),
        });
        self.groups.len() - 1
    }

    pub(crate) fn node(&mut self, node: DiagramNode) {
        self.nodes.push(node);
    }

    pub(crate) fn edge(&mut self, edge: DiagramEdge) {
        self.edges.push(edge);
    }

    /// 施加出口预算:节点/边超限就截断,并丢掉两端不在输出里的边。
    pub(crate) fn enforce_budget(&mut self, max_nodes: usize, max_edges: usize) {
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
    /// 执行流/路径深度；路径查询的 0 表示不限跳数。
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
