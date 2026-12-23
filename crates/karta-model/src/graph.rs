//! 图模型:节点、边、关系、置信度与内存图。
//!
//! 本文件包含:
//! - [`NodeId`] —稳定节点身份(字符串,但语义是身份不是展示名);
//! - [`NodeKind`]/[`Relation`]/[`Confidence`] —节点种类、边种类、边的置信度;
//! - [`Node`]/[`Edge`] —可序列化的图元素;
//! - [`Graph`] —带正向/反向邻接索引的内存图;
//! - [`GraphStats`] —按种类聚合的统计。
//!
//! 纪律:
//! - 同一个 ID 表示同一个实体;重复 `add_node` 以后写入者为准(合并分片时用)。
//! - 边去重按完整字段(端点、关系、置信度、位置),避免分片重叠导致重复计数。
//! - 输出排序由查询层负责,本模块不承诺迭代顺序。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// 稳定节点身份。
pub type NodeId = String;

/// 节点种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// 文件。
    File,
    /// 模块/命名空间。
    Module,
    /// 自由函数。
    Function,
    /// 方法(impl/class 内)。
    Method,
    /// 结构体。
    Struct,
    /// 枚举。
    Enum,
    /// trait/接口。
    Trait,
    /// impl 块。
    Impl,
    /// 类型别名。
    TypeAlias,
    /// 常量。
    Const,
    /// 静态变量。
    Static,
    /// 宏。
    Macro,
    /// 接口端点(语言无关的规范中间节点)。
    ///
    /// ID 由规范命名协议给出(见 [`karta_index::extract`]):`endpoint:http:<METHOD>:<path>`、
    /// `endpoint:rpc:<Package.Service/Method>`、`endpoint:mcp:<tool>`。
    /// 只有路由/`.proto`/OpenAPI/MCP 注册这类**定义方**产出本节点;调用方只发引用,
    /// 由链接阶段按 ID 精确汇合。
    ApiEndpoint,
    /// 数据库表(语言无关的规范中间节点),ID 形如 `table:<normalized_name>`。
    ///
    /// 同样只由 DDL/ORM Schema 这类定义方产出,读写方发引用。
    DbTable,
    /// 事件通道(语言无关的规范中间节点),ID 形如 `event:<broker>:<canonical_topic>`。
    ///
    /// AsyncAPI 等权威定义与源码里的发布/订阅引用按完整 ID 精确汇合。
    EventChannel,
    /// 未识别种类(导入外部图时的兜底)。
    Unknown,
}

impl NodeKind {
    /// 序列化/展示用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Module => "module",
            Self::Function => "function",
            Self::Method => "method",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::TypeAlias => "type_alias",
            Self::Const => "const",
            Self::Static => "static",
            Self::Macro => "macro",
            Self::ApiEndpoint => "api_endpoint",
            Self::DbTable => "db_table",
            Self::EventChannel => "event_channel",
            Self::Unknown => "unknown",
        }
    }

    /// 宽容解析:外部图可能写 `fn`/`class`/`code` 等别名。
    pub fn from_token(token: &str) -> Self {
        match token.trim().to_ascii_lowercase().as_str() {
            "file" | "code" => Self::File,
            "module" | "mod" | "namespace" => Self::Module,
            "function" | "fn" | "func" => Self::Function,
            "method" => Self::Method,
            "struct" | "class" | "record" => Self::Struct,
            "enum" => Self::Enum,
            "trait" | "interface" => Self::Trait,
            "impl" => Self::Impl,
            "type" | "type_alias" | "typedef" | "alias" => Self::TypeAlias,
            "const" | "constant" => Self::Const,
            "static" => Self::Static,
            "macro" | "macro_rules" => Self::Macro,
            "endpoint" | "api_endpoint" | "route" => Self::ApiEndpoint,
            "table" | "db_table" => Self::DbTable,
            "event" | "event_channel" | "topic" => Self::EventChannel,
            _ => Self::Unknown,
        }
    }

    /// 同名候选的排序偏好:定义越具体越靠前。
    pub fn rank(self) -> u8 {
        match self {
            Self::Function | Self::Method => 0,
            Self::Struct | Self::Enum | Self::Trait => 1,
            Self::Module | Self::Impl => 2,
            Self::TypeAlias | Self::Const | Self::Static | Self::Macro => 3,
            // 规范中间节点不是"同名定义",不参与符号候选竞争,排在文件一档。
            Self::File | Self::ApiEndpoint | Self::DbTable | Self::EventChannel => 4,
            Self::Unknown => 5,
        }
    }

    /// 是否可当"按名字解析"的符号:文件、规范中间节点与兜底种类都不算。
    ///
    /// 规范中间节点(`endpoint:`/`table:`)按**完整 ID 精确汇合**,不参与同名候选;
    /// 视图与插件用本方法区分"源码里定义的符号"和"跨端中间实体"。
    pub fn is_symbol(self) -> bool {
        matches!(
            self,
            Self::Module
                | Self::Function
                | Self::Method
                | Self::Struct
                | Self::Enum
                | Self::Trait
                | Self::Impl
                | Self::TypeAlias
                | Self::Const
                | Self::Static
                | Self::Macro
        )
    }

    /// 是否是语言无关的规范中间节点(端点/表/事件通道)。
    pub fn is_canonical(self) -> bool {
        matches!(self, Self::ApiEndpoint | Self::DbTable | Self::EventChannel)
    }
}

/// 依赖边所属的使用场景；默认只看生产代码依赖。
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EdgeScope {
    /// 生产代码。
    #[default]
    Production,
    /// 测试代码。
    Test,
    /// 仅在类型检查期存在的依赖。
    TypeOnly,
    /// 构建脚本、开发依赖或对等依赖声明。
    BuildDev,
    /// 生成代码。
    Generated,
}

/// 边的解析来源与静态可信度；数值越高表示证据越精确。
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// 编译数据库或包清单给出的精确事实。
    ExactCompiler,
    /// OpenAPI、Proto 等跨端契约锚定。
    ContractAnchored,
    /// 经静态导入、导出或规范化规则解析。
    StaticNormalized,
    /// 基于单文件 AST 与保守名称解析。
    #[default]
    HeuristicAst,
    /// 低置信推测，仅供显式审计时纳入。
    Speculative,
}

impl Provenance {
    /// 精度过滤与聚合时使用的统一分数。
    pub fn cap_score(self) -> f64 {
        match self {
            Self::ExactCompiler => 1.00,
            Self::ContractAnchored => 0.95,
            Self::StaticNormalized => 0.85,
            Self::HeuristicAst => 0.60,
            Self::Speculative => 0.30,
        }
    }
}

/// 边的关系种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// 包含:文件→符号、impl→方法。
    Contains,
    /// 调用:函数→被调用函数/方法。
    Calls,
    /// 引用:类型/路径等非调用引用。
    References,
    /// 字段组合:类型→字段或枚举变体中包含的用户类型。
    HasField,
    /// 导入:文件→被导入文件。
    Imports,
    /// 包清单声明的内部包依赖。
    ManifestDep,
    /// 实现:trait 实现。
    Implements,
    /// 继承/扩展。
    Inherits,
    /// 使用(弱于 References,外部图导入时的兜底)。
    Uses,
    /// 定义:符号→定义所在文件(与 Contains 方向相反,导入外部图时兼容)。
    Defines,
    /// 跨端调用:客户端函数/文件 → [`NodeKind::ApiEndpoint`]。
    CallsEndpoint,
    /// 端点到处理方:[`NodeKind::ApiEndpoint`] → 服务端处理函数/文件。
    ///
    /// 与 `CallsEndpoint` 同向拼接(`Client -> Endpoint -> Handler`),`trace_paths`
    /// 才能从前端一路走到后端,`impact` 也能反向穿透回调用处。
    HandledBy,
    /// 读表:函数/文件 → [`NodeKind::DbTable`]。
    ReadsTable,
    /// 写表:函数/文件 → [`NodeKind::DbTable`]。
    WritesTable,
    /// 外键:子表 → 父表(两端都是 [`NodeKind::DbTable`])。
    ForeignKey,
    /// 发布事件:生产者函数/文件 → [`NodeKind::EventChannel`]。
    PublishesEvent,
    /// 订阅事件:[`NodeKind::EventChannel`] → 消费者函数/文件。
    ///
    /// 与 `PublishesEvent` 串联(`Producer -> EventChannel -> Consumer`),
    /// `trace_paths`/`impact` 才能穿透消息通道。
    SubscribesEvent,
}

impl Relation {
    /// 序列化/展示用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Contains => "contains",
            Self::Calls => "calls",
            Self::References => "references",
            Self::HasField => "has_field",
            Self::Imports => "imports",
            Self::ManifestDep => "manifest_dep",
            Self::Implements => "implements",
            Self::Inherits => "inherits",
            Self::Uses => "uses",
            Self::Defines => "defines",
            Self::CallsEndpoint => "calls_endpoint",
            Self::HandledBy => "handled_by",
            Self::ReadsTable => "reads_table",
            Self::WritesTable => "writes_table",
            Self::ForeignKey => "foreign_key",
            Self::PublishesEvent => "publishes_event",
            Self::SubscribesEvent => "subscribes_event",
        }
    }

    /// 宽容解析外部图的关系名。
    pub fn from_token(token: &str) -> Self {
        match token.trim().to_ascii_lowercase().as_str() {
            "contains" | "contains_file" => Self::Contains,
            "calls" | "call" | "invokes" => Self::Calls,
            "references" | "reference" | "ref" => Self::References,
            "has_field" | "field" | "aggregates" => Self::HasField,
            "imports" | "import" | "imports_from" | "import_from" => Self::Imports,
            "manifest_dep" | "manifest" => Self::ManifestDep,
            "implements" | "impl" => Self::Implements,
            "inherits" | "inherit" | "extends" => Self::Inherits,
            "uses" | "used_by" => Self::Uses,
            "defines" | "defined_in" => Self::Defines,
            "calls_endpoint" | "call_endpoint" | "requests_endpoint" | "requests" => {
                Self::CallsEndpoint
            }
            "handled_by" | "handler" | "handles" => Self::HandledBy,
            "reads_table" | "read_table" | "reads" => Self::ReadsTable,
            "writes_table" | "write_table" | "writes" => Self::WritesTable,
            "foreign_key" | "foreignkey" | "fk" => Self::ForeignKey,
            "publishes_event" | "publish_event" | "publishes" | "publish" => Self::PublishesEvent,
            "subscribes_event" | "subscribe_event" | "subscribes" | "subscribe" => {
                Self::SubscribesEvent
            }
            _ => Self::References,
        }
    }
}

/// 边的置信度。
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "UPPERCASE")]
pub enum Confidence {
    /// AST 直接可见的事实。
    #[default]
    Extracted,
    /// 通过名字/导入关系推断出来,可能不精确。
    Inferred,
}

impl Confidence {
    /// 序列化/展示用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Extracted => "EXTRACTED",
            Self::Inferred => "INFERRED",
        }
    }
}

/// 图节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    /// 稳定身份,例如 `crates/foo/src/lib.rs::Agent::run`。
    pub id: NodeId,
    /// 展示名(短名),例如 `run`。
    pub label: String,
    /// 节点种类。
    pub kind: NodeKind,
    /// 所在文件(工作区相对路径,`/` 分隔);文件节点填自身路径。
    #[serde(default)]
    pub file: String,
    /// 起始行(1 基);未知为 0。
    #[serde(default)]
    pub line: u32,
    /// 结束行(1 基);未知为 0。
    #[serde(default)]
    pub end_line: u32,
    /// 签名/类型摘要(可选)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 语言标识(可选,例如 `rust`)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// 源码文档注释首行摘要,或 OpenAPI/MCP 描述(可选,上限约 160 字符)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// 是否带有显式废弃声明(`#[deprecated]` / `@Deprecated` / `@deprecated` / OpenAPI / proto)。
    #[serde(default, skip_serializing_if = "is_false")]
    pub deprecated: bool,
}

/// serde `skip_serializing_if` 谓词:只省略 `false`,不影响 `true` 落盘。
fn is_false(value: &bool) -> bool {
    !*value
}

/// 语言是否以"目录 = 包"为作用域(Go/Java)。
///
/// 这两门语言的包内符号不需要 import 就互相可见,所以链接阶段把"同目录"当作可达;
/// Rust/Python/JS/C++ 都是文件级模块,同目录不代表可见,不能这么放宽。这是一张
/// 数据表,不是语法知识。
pub fn directory_is_package(language: Option<&str>) -> bool {
    matches!(language, Some("go" | "java"))
}

/// Rust 的 crate 根:最后一个 `src` 目录的上一级(`crates/foo/src/a.rs` → `crates/foo`)。
///
/// 同一 crate 里的 `pub`/`pub(crate)` 条目不需要 import 就能用,而 `pub use module::*`
/// 这种 re-export 我们不为它建 imports 边(§6.2 明确不追 re-export 链)。如果不把
/// "同 crate"算作可达,`TextSystem::new()` 这类调用会因为找不到 imports 边被整体丢弃。
pub fn rust_crate_root(file: &str) -> &str {
    match file.rfind("/src/") {
        Some(index) => &file[..index],
        None => file.rsplit_once('/').map(|(dir, _)| dir).unwrap_or(""),
    }
}

/// 两个文件是否在"同一个可见作用域"里(不含 import 关系)。
///
/// - Go/Java:同目录 = 同包;
/// - Rust:同 crate(见 [`rust_crate_root`]);
/// - 其它语言:文件级模块,只有同文件算,由调用方另行处理。
pub fn same_scope(
    caller: &str,
    target: &str,
    caller_language: Option<&str>,
    target_language: Option<&str>,
) -> bool {
    if caller == target {
        return true;
    }
    if caller_language != target_language {
        return false;
    }
    if directory_is_package(caller_language) {
        let directory = |path: &str| path.rsplit_once('/').map(|(dir, _)| dir.to_string());
        return directory(caller).is_some() && directory(caller) == directory(target);
    }
    if matches!(caller_language, Some("rust")) {
        return rust_crate_root(caller) == rust_crate_root(target);
    }
    false
}

impl Node {
    /// 构造文件节点。ID 统一用 `file:<相对路径>`。
    pub fn file(rel_path: &str) -> Self {
        Self::file_with_meta(rel_path, 1, None)
    }

    /// 构造带真实行数与语言的文件节点；空文件在图上仍占第 1 行。
    pub fn file_with_meta(rel_path: &str, lines: u32, language: Option<&str>) -> Self {
        let label = rel_path
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(rel_path);
        Self {
            id: format!("file:{rel_path}"),
            label: label.to_string(),
            kind: NodeKind::File,
            file: rel_path.to_string(),
            line: 1,
            end_line: lines.max(1),
            signature: None,
            language: language.map(str::to_string),
            doc: None,
            deprecated: false,
        }
    }

    /// 按路径与作用域确定性识别测试代码，不依赖具体语言解析器。
    pub fn is_test_heuristic(&self) -> bool {
        let path = self.file.replace('\\', "/");
        let file_name = path.rsplit('/').next().unwrap_or(path.as_str());
        let stem = file_name.split('.').next().unwrap_or(file_name);
        path.split('/')
            .any(|component| matches!(component, "test" | "tests" | "__tests__"))
            || matches!(stem, "test" | "tests")
            || stem.ends_with("_test")
            || file_name.contains(".test.")
            || file_name.contains(".spec.")
            || self.id.contains("::tests::")
            || self.id.contains("::test::")
            || self.id.ends_with("::tests")
    }

    /// 从签名派生可见性；未知或非 Rust 风格签名按私有处理。
    ///
    /// 返回 `public`、`restricted` 或 `private`，其中 `pub(crate)`、`pub(super)`
    /// 等受限可见性统一归为 `restricted`。
    pub fn visibility_heuristic(&self) -> &'static str {
        let signature = self.signature.as_deref().unwrap_or("").trim_start();
        if signature.starts_with("pub(") {
            "restricted"
        } else if signature
            .strip_prefix("pub")
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        {
            "public"
        } else {
            "private"
        }
    }

    /// 按入口文件和入口函数名派生入口点标志。
    pub fn is_entry_point_heuristic(&self) -> bool {
        let file_name = self.file.rsplit('/').next().unwrap_or(self.file.as_str());
        (self.kind == NodeKind::File && matches!(file_name, "main.rs" | "lib.rs"))
            || (self.kind == NodeKind::Function && self.label == "main")
    }
}

/// 图边。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Edge {
    /// 起点节点 ID。
    pub src: NodeId,
    /// 终点节点 ID。
    pub dst: NodeId,
    /// 关系种类。
    pub relation: Relation,
    /// 置信度。
    #[serde(default)]
    pub confidence: Confidence,
    /// 这条边在源码中的位置(可选;文件节点之间可为空)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 这条边在源码中的行号;未知为 0。
    #[serde(default)]
    pub line: u32,
    /// 生产、测试、类型或构建期使用场景。
    #[serde(default)]
    pub scope: EdgeScope,
    /// 静态解析来源与精度。
    #[serde(default)]
    pub provenance: Provenance,
}

/// 带邻接索引的内存图。
#[derive(Debug, Clone, Default)]
pub struct Graph {
    nodes: HashMap<NodeId, Node>,
    edges: Vec<Edge>,
    edge_keys: HashSet<Edge>,
    out: HashMap<NodeId, Vec<usize>>,
    inn: HashMap<NodeId, Vec<usize>>,
    hierarchy: Vec<crate::hierarchy::PhysicalUnit>,
    /// 可选 Git 共变快照；纯数据通道，不参与静态图节点/边索引。
    pub cochange: Option<crate::cochange::CochangeSnapshot>,
    /// 可选业务流程索引；旧图与外部导入图保持缺省。
    pub flow_index: Option<crate::effects::FlowIndex>,
}

impl Graph {
    /// 空图。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从分片构造(先加节点再加边)。
    pub fn from_parts(nodes: Vec<Node>, edges: Vec<Edge>) -> Self {
        let mut graph = Self::new();
        for node in nodes {
            graph.add_node(node);
        }
        for edge in edges {
            graph.add_edge(edge);
        }
        graph
    }

    /// 加节点;同 ID 覆盖旧值。
    pub fn add_node(&mut self, node: Node) {
        self.nodes.insert(node.id.clone(), node);
    }

    /// 加边；完全相同的边只保留一条。
    ///
    /// [`Graph::seal`] 之后去重集被回收：在非空边表上再次加边会先按现有边重建去重集，
    /// 保证「封存后再加边」仍不会静默接受重复边，邻接索引也不受影响。
    pub fn add_edge(&mut self, edge: Edge) {
        if !self.edges.is_empty() && self.edge_keys.is_empty() {
            self.edge_keys = self.edges.iter().cloned().collect();
        }
        if !self.edge_keys.insert(edge.clone()) {
            return;
        }
        let index = self.edges.len();
        self.out.entry(edge.src.clone()).or_default().push(index);
        self.inn.entry(edge.dst.clone()).or_default().push(index);
        self.edges.push(edge);
    }

    /// 建图与链接完成后回收去重集，释放与边数等量的内存。
    ///
    /// 去重集只服务 `add_edge` 去重；封存后图仍可查询、导出、克隆。若之后还要加边，
    /// [`Graph::add_edge`] 会按现有边惰性重建去重集，语义与未封存时一致。
    pub fn seal(&mut self) {
        self.edge_keys.clear();
        self.edge_keys.shrink_to_fit();
    }

    /// 去重集是否已被 [`Graph::seal`] 回收（有边但去重集为空）。
    pub fn is_sealed(&self) -> bool {
        !self.edges.is_empty() && self.edge_keys.is_empty()
    }

    /// 批量保留满足条件的边，并重建去重键与正反邻接索引。
    ///
    /// 只给索引装配阶段的确定性合并使用；调用方不能持有边的借用，否则重建索引会失效。
    #[cfg(feature = "fs")]
    pub fn retain_edges(&mut self, mut keep: impl FnMut(&Edge) -> bool) {
        self.edges.retain(|edge| keep(edge));
        self.edge_keys = self.edges.iter().cloned().collect();
        self.out.clear();
        self.inn.clear();
        for (index, edge) in self.edges.iter().enumerate() {
            self.out.entry(edge.src.clone()).or_default().push(index);
            self.inn.entry(edge.dst.clone()).or_default().push(index);
        }
    }

    /// 按 ID 取节点。
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.get(id)
    }

    /// 节点集合(顺序不承诺)。
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// 边集合(按加入顺序)。
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// 可选的清单/目录物理层级；外部图可由 [`crate::hierarchy::HierarchyModel`] 回退构建。
    pub fn hierarchy(&self) -> &[crate::hierarchy::PhysicalUnit] {
        &self.hierarchy
    }

    /// 写入完整物理层级。
    pub fn set_hierarchy(&mut self, hierarchy: Vec<crate::hierarchy::PhysicalUnit>) {
        self.hierarchy = hierarchy;
    }

    /// 写入或清除 Git 共变快照；`None` 表示该通道未采集或已降级。
    pub fn set_cochange(&mut self, cochange: Option<crate::cochange::CochangeSnapshot>) {
        self.cochange = cochange;
    }

    /// 写入或清除流程索引；完整 CFG 不进入图文件。
    pub fn set_flow_index(&mut self, flow_index: Option<crate::effects::FlowIndex>) {
        self.flow_index = flow_index;
    }

    /// 节点数。
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// 边数。
    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// 从某节点出发的边。
    pub fn out_edges(&self, id: &str) -> impl Iterator<Item = &Edge> {
        self.out
            .get(id)
            .into_iter()
            .flatten()
            .map(|index| &self.edges[*index])
    }

    /// 指向某节点的边。
    pub fn in_edges(&self, id: &str) -> impl Iterator<Item = &Edge> {
        self.inn
            .get(id)
            .into_iter()
            .flatten()
            .map(|index| &self.edges[*index])
    }

    /// 入度 + 出度。
    pub fn degree(&self, id: &str) -> usize {
        self.out.get(id).map_or(0, Vec::len) + self.inn.get(id).map_or(0, Vec::len)
    }

    /// 悬空边(端点不在节点表里)。
    pub fn dangling_edges(&self) -> Vec<&Edge> {
        self.edges
            .iter()
            .filter(|edge| {
                !self.nodes.contains_key(&edge.src) || !self.nodes.contains_key(&edge.dst)
            })
            .collect()
    }

    /// 自检:返回人类可读的问题列表;空 = 通过。
    pub fn validate(&self) -> Vec<String> {
        let dangling: Vec<String> = self
            .dangling_edges()
            .iter()
            .take(5)
            .map(|edge| format!("{} -[{}]-> {}", edge.src, edge.relation.as_str(), edge.dst))
            .collect();
        if dangling.is_empty() {
            Vec::new()
        } else {
            vec![format!(
                "{} 条边的端点不存在,前几条: {}",
                self.dangling_edges().len(),
                dangling.join("; ")
            )]
        }
    }

    /// 统计信息(按种类/关系/置信度聚合,排序稳定)。
    pub fn stats(&self) -> GraphStats {
        let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
        // 文件数只数**文件节点**:包节点(`dir:pkg`)的 `file` 字段是目录路径,
        // 按 distinct file 值统计会把它算成一个文件(实测 gitea 报 3700,
        // 实际只有 3329 个文件)。
        let mut files = 0usize;
        for node in self.nodes.values() {
            *by_kind.entry(node.kind.as_str().to_string()).or_default() += 1;
            if node.kind == NodeKind::File {
                files += 1;
            }
        }
        let mut by_relation: BTreeMap<String, usize> = BTreeMap::new();
        let mut by_confidence: BTreeMap<String, usize> = BTreeMap::new();
        for edge in &self.edges {
            *by_relation
                .entry(edge.relation.as_str().to_string())
                .or_default() += 1;
            *by_confidence
                .entry(edge.confidence.as_str().to_string())
                .or_default() += 1;
        }
        GraphStats {
            nodes: self.nodes.len(),
            edges: self.edges.len(),
            files,
            by_kind,
            by_relation,
            by_confidence,
        }
    }
}

/// 图统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphStats {
    /// 节点数。
    pub nodes: usize,
    /// 边数。
    pub edges: usize,
    /// 不同文件数。
    pub files: usize,
    /// 按节点种类计数。
    pub by_kind: BTreeMap<String, usize>,
    /// 按关系计数。
    pub by_relation: BTreeMap<String, usize>,
    /// 按置信度计数。
    pub by_confidence: BTreeMap<String, usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, kind: NodeKind) -> Node {
        Node {
            id: id.into(),
            label: id.rsplit("::").next().unwrap_or(id).into(),
            kind,
            file: "src/lib.rs".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: Some("rust".into()),
            doc: None,
            deprecated: false,
        }
    }

    #[test]
    fn node_doc_and_deprecated_roundtrip_and_old_json_defaults() {
        let mut with_doc = node("a", NodeKind::Function);
        with_doc.doc = Some("Reads a user.".into());
        with_doc.deprecated = true;
        let value = serde_json::to_value(&with_doc).unwrap();
        assert_eq!(value["doc"], "Reads a user.");
        assert_eq!(value["deprecated"], true);
        let restored: Node = serde_json::from_value(value).unwrap();
        assert_eq!(restored.doc.as_deref(), Some("Reads a user."));
        assert!(restored.deprecated);

        let plain = node("b", NodeKind::Function);
        let value = serde_json::to_value(&plain).unwrap();
        assert!(value.get("doc").is_none());
        assert!(value.get("deprecated").is_none());

        // 旧索引 JSON 没有 doc/deprecated:反序列化保持缺省,不破坏旧图。
        let legacy = serde_json::json!({
            "id": "src/lib.rs::legacy",
            "label": "legacy",
            "kind": "function",
            "file": "src/lib.rs",
            "line": 7,
            "end_line": 9,
            "signature": "fn legacy()",
            "language": "rust"
        });
        let parsed: Node = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.doc, None);
        assert!(!parsed.deprecated);
        assert_eq!(parsed.line, 7);
    }

    #[test]
    fn dedupes_identical_edges_and_builds_adjacency() {
        let mut graph = Graph::new();
        graph.add_node(node("a", NodeKind::Function));
        graph.add_node(node("b", NodeKind::Function));
        let edge = Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "a".into(),
            dst: "b".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("src/lib.rs".into()),
            line: 3,
        };
        graph.add_edge(edge.clone());
        graph.add_edge(edge);
        assert_eq!(graph.edge_count(), 1);
        assert_eq!(graph.out_edges("a").count(), 1);
        assert_eq!(graph.in_edges("b").count(), 1);
        assert_eq!(graph.degree("a"), 1);
    }

    #[test]
    fn validate_reports_dangling_edges() {
        let mut graph = Graph::new();
        graph.add_node(node("a", NodeKind::Function));
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "a".into(),
            dst: "missing".into(),
            relation: Relation::Calls,
            confidence: Confidence::Inferred,
            file: None,
            line: 0,
        });
        assert_eq!(graph.validate().len(), 1);
        assert_eq!(graph.dangling_edges().len(), 1);
    }

    #[test]
    fn stats_are_grouped_and_deterministic() {
        let mut graph = Graph::new();
        graph.add_node(node("a", NodeKind::Function));
        graph.add_node(node("b", NodeKind::Struct));
        graph.add_node(node("file:a.rs", NodeKind::File));
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "a".into(),
            dst: "b".into(),
            relation: Relation::References,
            confidence: Confidence::Inferred,
            file: None,
            line: 0,
        });
        let stats = graph.stats();
        assert_eq!(stats.nodes, 3);
        assert_eq!(stats.edges, 1);
        // 只数文件节点:两个符号节点共用一个 file 字段不算两个文件。
        assert_eq!(stats.files, 1);
        assert_eq!(stats.by_kind.get("function"), Some(&1));
        assert_eq!(stats.by_relation.get("references"), Some(&1));
        assert_eq!(stats.by_confidence.get("INFERRED"), Some(&1));
    }

    #[test]
    fn node_kind_and_relation_parse_aliases() {
        assert_eq!(NodeKind::from_token("fn"), NodeKind::Function);
        assert_eq!(NodeKind::from_token("class"), NodeKind::Struct);
        assert_eq!(NodeKind::from_token("code"), NodeKind::File);
        assert_eq!(Relation::from_token("imports_from"), Relation::Imports);
        assert_eq!(Relation::from_token("extends"), Relation::Inherits);
        for token in ["has_field", "field", "aggregates"] {
            assert_eq!(Relation::from_token(token), Relation::HasField);
        }
        assert_eq!(Relation::HasField.as_str(), "has_field");
        assert_eq!(
            serde_json::to_string(&Relation::HasField).expect("关系序列化"),
            "\"has_field\""
        );
        assert_eq!(Relation::from_token("nope"), Relation::References);
    }

    #[test]
    fn canonical_kinds_and_cross_boundary_relations_roundtrip() {
        // 节点种类:序列化名固定,别名兼容外部图。
        for (kind, token) in [
            (NodeKind::ApiEndpoint, "api_endpoint"),
            (NodeKind::DbTable, "db_table"),
        ] {
            assert_eq!(kind.as_str(), token);
            assert_eq!(NodeKind::from_token(token), kind);
            assert_eq!(
                serde_json::to_string(&kind).expect("节点种类序列化"),
                format!("\"{token}\"")
            );
        }
        for token in ["endpoint", "api_endpoint", "route", "  Route  "] {
            assert_eq!(
                NodeKind::from_token(token),
                NodeKind::ApiEndpoint,
                "{token}"
            );
        }
        for token in ["table", "db_table"] {
            assert_eq!(NodeKind::from_token(token), NodeKind::DbTable, "{token}");
        }
        assert_eq!(NodeKind::from_token("function"), NodeKind::Function);

        // 规范中间节点不是符号,也不与符号争抢同名候选。
        assert!(!NodeKind::ApiEndpoint.is_symbol());
        assert!(!NodeKind::DbTable.is_symbol());
        assert!(!NodeKind::File.is_symbol());
        assert!(NodeKind::Function.is_symbol());
        assert!(NodeKind::Macro.is_symbol());
        assert!(NodeKind::ApiEndpoint.is_canonical());
        assert!(NodeKind::DbTable.is_canonical());
        assert!(!NodeKind::Function.is_canonical());
        assert_eq!(NodeKind::ApiEndpoint.rank(), NodeKind::File.rank());
        assert!(NodeKind::Function.rank() < NodeKind::ApiEndpoint.rank());

        // 关系:token / 序列化 / 别名。
        for (relation, token, aliases) in [
            (
                Relation::CallsEndpoint,
                "calls_endpoint",
                &["call_endpoint"][..],
            ),
            (
                Relation::HandledBy,
                "handled_by",
                &["handler", "handles"][..],
            ),
            (
                Relation::ReadsTable,
                "reads_table",
                &["read_table", "reads"][..],
            ),
            (
                Relation::WritesTable,
                "writes_table",
                &["write_table", "writes"][..],
            ),
            (
                Relation::ForeignKey,
                "foreign_key",
                &["foreignkey", "fk"][..],
            ),
        ] {
            assert_eq!(relation.as_str(), token);
            assert_eq!(Relation::from_token(token), relation);
            assert_eq!(
                serde_json::to_string(&relation).expect("关系序列化"),
                format!("\"{token}\"")
            );
            for alias in aliases {
                assert_eq!(Relation::from_token(alias), relation, "{alias}");
            }
        }
    }

    #[test]
    fn file_metadata_and_heuristics_are_deterministic() {
        let file = Node::file_with_meta("src/lib.rs", 0, Some("rust"));
        assert_eq!(file.end_line, 1);
        assert_eq!(file.language.as_deref(), Some("rust"));
        assert!(file.is_entry_point_heuristic());
        assert!(!file.is_test_heuristic());

        for path in [
            "tests/integration.rs",
            "src/tests.rs",
            "src/parser_test.rs",
            "web/__tests__/app.ts",
            "web/app.test.ts",
        ] {
            assert!(Node::file(path).is_test_heuristic(), "未识别 {path}");
        }
        assert!(!Node::file("src/latest.rs").is_test_heuristic());

        let mut symbol = node("src/lib.rs::run", NodeKind::Function);
        assert_eq!(symbol.visibility_heuristic(), "private");
        symbol.signature = Some("pub fn run()".into());
        assert_eq!(symbol.visibility_heuristic(), "public");
        symbol.signature = Some("pub(crate) fn run()".into());
        assert_eq!(symbol.visibility_heuristic(), "restricted");
        symbol.label = "main".into();
        assert!(symbol.is_entry_point_heuristic());
    }

    #[test]
    fn seal_reclaims_dedup_set_and_add_edge_rebuilds_it() {
        let mut graph = Graph::new();
        for id in ["a", "b", "c"] {
            graph.add_node(node(id, NodeKind::Function));
        }
        let edge = |dst: &str| Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "a".into(),
            dst: dst.into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("src/lib.rs".into()),
            line: 3,
        };
        graph.add_edge(edge("b"));
        graph.add_edge(edge("b"));
        assert_eq!(graph.edge_count(), 1, "未封存时按完整字段去重");
        assert!(!graph.is_sealed());

        graph.seal();
        assert!(graph.is_sealed(), "封存后去重集必须为空");
        assert_eq!(graph.edge_count(), 1, "封存不改边表");

        // 封存后重复边仍被拒绝:惰性重建去重集,邻接不乱。
        graph.add_edge(edge("b"));
        assert_eq!(graph.edge_count(), 1);
        assert_eq!(graph.out_edges("a").count(), 1);
        assert_eq!(graph.in_edges("b").count(), 1);

        // 新边正常加入,正反邻接都要指向它。
        graph.add_edge(edge("c"));
        assert_eq!(graph.edge_count(), 2);
        assert_eq!(graph.out_edges("a").count(), 2);
        assert_eq!(graph.in_edges("c").count(), 1);
        assert!(graph.validate().is_empty());

        // 幂等:再次封存不改边表;空图封存不越界。
        graph.seal();
        assert_eq!(graph.edge_count(), 2);
        let mut empty = Graph::new();
        empty.seal();
        assert!(!empty.is_sealed(), "空图没有可回收的去重集");
        assert_eq!(empty.edge_count(), 0);
    }

    #[test]
    fn seal_keeps_queries_and_export_stable() {
        let mut graph = Graph::new();
        graph.add_node(node("a", NodeKind::Function));
        graph.add_node(node("b", NodeKind::Struct));
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "a".into(),
            dst: "b".into(),
            relation: Relation::References,
            confidence: Confidence::Inferred,
            file: None,
            line: 0,
        });
        let before = graph.stats();
        graph.seal();
        assert_eq!(graph.stats(), before);
        assert_eq!(graph.degree("a"), 1);
        assert_eq!(graph.in_edges("b").count(), 1);
        assert_eq!(graph.edges().len(), 1);
    }
}
