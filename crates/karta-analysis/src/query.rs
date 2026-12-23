//! 查询:符号搜索、目标解析、调用者/被调用者、路径、上下文、影响面、代码地图、导入环。
//!
//! 本文件包含:
//! - [`QueryOptions`]/[`SymbolQuery`] —查询预算与符号检索条件;
//! - [`SymbolHit`]/[`ResolveError`] —检索结果与"不猜"的解析错误;
//! - [`CallSite`] —带源码位置的调用/被调用点;
//! - [`PathSubgraph`]/[`PathEdge`] —两点间的预算化路径子图;
//! - [`SymbolContext`]/[`ContextNode`] —带父作用域和度数的三栏符号上下文;
//! - [`Impact`]/[`ImpactFile`] —反向影响面;
//! - [`CodeMap`]/[`CodeMapGroup`]/[`CodeMapEntry`] —仓库地图;
//! - [`CycleGroup`] —文件级导入环;
//! - 纯函数:[`search`]、[`resolve_target`]、[`callers`]、[`callees`]、
//!   [`trace_paths`]、[`symbol_context`]、[`impact`]、[`code_map`]、[`import_cycles`]。
//!
//! 纪律:
//! - 结果是确定性的:所有列表都有稳定的二级排序;
//! - 歧义不猜:解析不到唯一目标就返回候选,由调用方决定;
//! - 任何结果都带 `file:line`,方便模型回到源码核实。

use std::collections::{HashSet, VecDeque};

use karta_model::ordered::{OrderedMap, OrderedSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use karta_model::graph::{Confidence, Edge, Graph, Node, NodeId, NodeKind, Relation};

/// 调用/影响遍历的预算。
#[derive(Debug, Clone, Copy)]
pub struct QueryOptions {
    /// 最大深度(1 = 只看一跳)。
    pub depth: usize,
    /// 最大返回条数。
    pub limit: usize,
    /// 最大访问节点数(防止大图爆炸)。
    pub max_visited: usize,
}

impl Default for QueryOptions {
    fn default() -> Self {
        Self {
            depth: 1,
            limit: 30,
            max_visited: 5_000,
        }
    }
}

impl QueryOptions {
    /// 收紧到安全范围,工具层直接调用。
    pub fn clamped(&self) -> Self {
        Self {
            depth: self.depth.clamp(1, 4),
            limit: self.limit.clamp(1, 500),
            max_visited: self.max_visited.clamp(100, 50_000),
        }
    }
}

/// 符号检索条件。
#[derive(Debug, Clone)]
pub struct SymbolQuery {
    /// 查询串(符号名、文件名或路径片段)。
    pub text: String,
    /// 只看某种节点(可选)。
    pub kind: Option<NodeKind>,
    /// 最多返回条数。
    pub limit: usize,
}

/// 一条符号命中。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolHit {
    /// 节点 ID。
    pub id: NodeId,
    /// 展示名。
    pub label: String,
    /// 节点种类。
    pub kind: NodeKind,
    /// 所在文件。
    pub file: String,
    /// 起始行。
    pub line: u32,
    /// 结束行。
    pub end_line: u32,
    /// 签名(可选)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 匹配分数(越高越相关)。
    pub score: u32,
}

/// 路径端点目录树的一层条目；目录与文件只携带计数，符号保留真实节点身份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entry_kind", rename_all = "snake_case")]
pub enum SymbolTreeEntry {
    /// 物理目录。
    Directory {
        /// 树内稳定 ID。
        id: String,
        /// 目录名。
        label: String,
        /// 工作区相对目录。
        path: String,
        /// 递归文件数。
        file_count: usize,
        /// 递归符号数。
        symbol_count: usize,
    },
    /// 物理文件。
    File {
        /// 树内稳定 ID。
        id: String,
        /// 文件名。
        label: String,
        /// 工作区相对文件路径。
        path: String,
        /// 文件内可选符号数。
        symbol_count: usize,
    },
    /// 文件内真实图节点。
    Symbol {
        /// 原始节点 ID，路径查询直接使用它。
        id: NodeId,
        /// 符号显示名。
        label: String,
        /// 原始节点类型。
        kind: NodeKind,
        /// 所在文件。
        file: String,
        /// 起始行。
        line: u32,
        /// 结束行。
        end_line: u32,
        /// 签名。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
}

/// 目录树按需加载的一层；`path=None` 是仓库根，文件路径则返回文件内符号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolTreeLevel {
    /// 回显规范化后的目录 / 文件路径。
    pub path: Option<String>,
    /// 当前层的直接子项，稳定排序且不按架构连通性删减。
    pub entries: Vec<SymbolTreeEntry>,
}

/// 目标解析失败:没找到,或命中多个候选。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// 没有匹配。
    NotFound {
        /// 原始输入。
        value: String,
    },
    /// 有多个候选,需要调用方收窄。
    Ambiguous {
        /// 原始输入。
        value: String,
        /// 候选列表(按相关度/位置排序)。
        candidates: Vec<SymbolHit>,
    },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { value } => write!(formatter, "未找到符号: {value}"),
            Self::Ambiguous { value, candidates } => {
                write!(formatter, "符号 {value} 有 {} 个候选:", candidates.len())?;
                for candidate in candidates {
                    write!(
                        formatter,
                        "\n- {} ({}) {}:{}",
                        candidate.label,
                        candidate.kind.as_str(),
                        candidate.file,
                        candidate.line
                    )?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ResolveError {}

/// 调用点/被调用点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSite {
    /// 另一端的节点 ID。
    pub id: NodeId,
    /// 另一端的展示名。
    pub label: String,
    /// 另一端的种类。
    pub kind: NodeKind,
    /// 另一端的定义文件。
    pub node_file: String,
    /// 另一端的定义行。
    pub node_line: u32,
    /// 调用发生的文件(边位置;未知时回落调用方文件)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_file: Option<String>,
    /// 调用发生的行(0 = 未知)。
    pub call_line: u32,
    /// 关系。
    pub relation: Relation,
    /// 置信度。
    pub confidence: Confidence,
    /// 距离目标几跳。
    pub depth: usize,
}

/// 路径或上下文里的一条边，完整保留关系、置信度与源码位置。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PathEdge {
    /// 起点节点 ID。
    pub src: NodeId,
    /// 终点节点 ID。
    pub dst: NodeId,
    /// 关系。
    pub relation: Relation,
    /// 置信度。
    pub confidence: Confidence,
    /// 引用所在文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 引用所在行（0 = 未知）。
    pub line: u32,
}

impl PathEdge {
    pub fn from_edge(edge: &Edge) -> Self {
        Self {
            src: edge.src.clone(),
            dst: edge.dst.clone(),
            relation: edge.relation,
            confidence: edge.confidence,
            file: edge.file.clone(),
            line: edge.line,
        }
    }
}

/// 两点之间的预算化路径子图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathSubgraph {
    /// 解析后的起点。
    pub from: NodeId,
    /// 解析后的终点。
    pub to: NodeId,
    /// 是否至少找到一条路径。
    pub reachable: bool,
    /// 简单路径（节点 ID 列表），按跳数、完整节点 ID 序列排序。
    pub paths: Vec<Vec<NodeId>>,
    /// 路径涉及的节点，按 ID 排序。
    pub nodes: Vec<Node>,
    /// 路径涉及的原始边；同一节点对的多条位置证据都会保留。
    pub edges: Vec<PathEdge>,
    /// 是否达到路径数或访问预算。
    pub truncated: bool,
}

/// 上下文节点所在栏。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSide {
    /// 指向焦点的入向上下文。
    Inbound,
    /// 焦点自身。
    Focus,
    /// 焦点指向的出向上下文。
    Outbound,
}

/// 蝴蝶流/符号上下文里的富节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextNode {
    /// 节点 ID。
    pub id: NodeId,
    /// 展示名。
    pub label: String,
    /// 节点种类。
    pub kind: NodeKind,
    /// 所在文件。
    pub file: String,
    /// 定义起止行。
    pub line: u32,
    /// 定义结束行。
    pub end_line: u32,
    /// 签名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 最近的作用域（不含文件前缀），自由函数可为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_scope: Option<String>,
    /// 全图入度与出度。
    pub in_degree: usize,
    /// 全图出度。
    pub out_degree: usize,
    /// 所属栏。
    pub side: ContextSide,
    /// 距焦点跳数；焦点为 0。
    pub depth: usize,
}

/// 以目标为中心的双向符号上下文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolContext {
    /// 焦点节点 ID。
    pub target: NodeId,
    /// 三栏节点，按栏、深度、ID 稳定排序。
    pub nodes: Vec<ContextNode>,
    /// 选中节点之间的原始边。
    pub edges: Vec<PathEdge>,
    /// 是否达到节点数或访问预算。
    pub truncated: bool,
}

/// 一个受影响文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactFile {
    /// 文件路径。
    pub file: String,
    /// 该文件里命中的节点数。
    pub sites: usize,
}

/// 反向影响面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Impact {
    /// 起点节点(多目标时等于 `targets[0]`,保留给单目标调用与旧数据)。
    pub target: NodeId,
    /// 全部起点:一次评估多个目标(比如"这次改了这几个文件")。
    #[serde(default)]
    pub targets: Vec<NodeId>,
    /// 按命中数排序的受影响文件。
    pub files: Vec<ImpactFile>,
    /// 具体的受影响节点。
    pub sites: Vec<CallSite>,
    /// 是否因为预算截断。
    pub truncated: bool,
}

/// 代码地图里的一个符号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeMapEntry {
    /// 节点 ID。
    pub id: NodeId,
    /// 展示名。
    pub label: String,
    /// 种类。
    pub kind: NodeKind,
    /// 文件。
    pub file: String,
    /// 行。
    pub line: u32,
    /// 度数(入+出)。
    pub degree: usize,
}

/// 代码地图里的一个分组(通常是一个 crate/顶层目录)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeMapGroup {
    /// 分组路径(如 `crates/foo`、`src`)。
    pub path: String,
    /// 文件数。
    pub files: usize,
    /// 符号数。
    pub symbols: usize,
    /// 该分组最相关的符号。
    pub top: Vec<CodeMapEntry>,
}

/// 仓库地图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeMap {
    /// 分组。
    pub groups: Vec<CodeMapGroup>,
    /// 是否因为预算截断。
    pub truncated: bool,
    /// 文件总数。
    pub total_files: usize,
    /// 符号总数。
    pub total_symbols: usize,
}

impl CodeMap {
    /// 渲染成紧凑文本(给模型/终端看)。
    pub fn render(&self) -> String {
        let mut output = format!(
            "# Code map ({} files, {} symbols)\n",
            self.total_files, self.total_symbols
        );
        if self.groups.is_empty() {
            output.push_str("(索引为空;先运行 karta index 或 import)\n");
            return output;
        }
        for group in &self.groups {
            output.push_str(&format!(
                "\n{} — {} files, {} symbols\n",
                group.path, group.files, group.symbols
            ));
            for entry in &group.top {
                output.push_str(&format!(
                    "  - {} ({}) {}:{} · degree {}\n",
                    entry.label,
                    entry.kind.as_str(),
                    entry.file,
                    entry.line,
                    entry.degree
                ));
            }
        }
        if self.truncated {
            output.push_str("\n(还有更多分组未显示;用 find_symbol 精确定位)\n");
        }
        output
    }
}

/// 文件级导入环。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleGroup {
    /// 环上的文件节点 ID。
    pub node_ids: Vec<NodeId>,
    /// 环上的文件路径。
    pub files: Vec<String>,
}

/// 反向影响分析的默认关系集合(不含 `Contains`，避免单个符号通过文件节点误波及同文件无关导入)。
///
/// 跨边界关系(`calls_endpoint`/`handled_by`/`reads_table`/`writes_table`/`foreign_key`)
/// 也在集合里:改一个后端接口要能反向波及前端调用处,改一张表要能波及所有读写方。
pub const DEFAULT_IMPACT_RELATIONS: &[Relation] = &[
    Relation::Calls,
    Relation::Imports,
    Relation::References,
    Relation::HasField,
    Relation::Implements,
    Relation::Inherits,
    Relation::Uses,
    Relation::CallsEndpoint,
    Relation::HandledBy,
    Relation::ReadsTable,
    Relation::WritesTable,
    Relation::ForeignKey,
    Relation::PublishesEvent,
    Relation::SubscribesEvent,
];

/// 符号检索:精确名 > 前缀 > 子串 > 多词命中 > 路径/签名命中。
///
/// 结果按 score、节点种类、文件、行稳定排序;`limit` 在函数内收紧到 1..=200。
pub fn search(graph: &Graph, query: &SymbolQuery) -> Vec<SymbolHit> {
    let text = query.text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let lower = text.to_lowercase();
    let tokens = tokenize(&lower);
    let mut hits = Vec::new();
    for node in graph.nodes() {
        if query.kind.is_some_and(|kind| node.kind != kind) {
            continue;
        }
        let label = node.label.to_lowercase();
        let id = node.id.to_lowercase();
        let file = node.file.to_lowercase();
        let signature = node.signature.as_deref().unwrap_or("").to_lowercase();
        let score = if label == lower {
            1_000
        } else if id == lower {
            950
        } else if label.starts_with(&lower) {
            850
        } else if label.contains(&lower) {
            700
        } else if !tokens.is_empty()
            && tokens
                .iter()
                .all(|token| label.contains(token) || file.contains(token))
        {
            550 + 10 * u32::try_from(tokens.len()).unwrap_or(0)
        } else if id.contains(&lower) {
            500
        } else if file.contains(&lower) {
            400
        } else if !signature.is_empty() && signature.contains(&lower) {
            300
        } else {
            continue;
        };
        let adjusted_score = if node.is_test_heuristic() {
            score.saturating_sub(50)
        } else {
            score
        };
        hits.push(hit_from_node(node, adjusted_score));
    }
    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.kind.rank().cmp(&right.kind.rank()))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.label.cmp(&right.label))
            .then_with(|| left.id.cmp(&right.id))
    });
    hits.truncate(query.limit.clamp(1, 200));
    hits
}

/// 路径端点选择器的物理目录树，按层加载且不依赖架构图的展开 / 连通性投影。
///
/// 根层只返回顶级目录与根文件；目录层只返回直接子目录与直属文件；文件层返回全部真实
/// 符号节点。所有文件与符号计数直接来自原图，孤立目录也不会被漏掉。
pub fn symbol_tree(graph: &Graph, path: Option<&str>) -> SymbolTreeLevel {
    let requested = path
        .map(|value| {
            value
                .trim()
                .replace('\\', "/")
                .trim_matches('/')
                .to_string()
        })
        .filter(|value| !value.is_empty());
    let files: OrderedSet<String> = graph
        .nodes()
        .map(|node| node.file.trim().replace('\\', "/"))
        .filter(|file| !file.is_empty())
        .collect();
    let mut symbol_counts: OrderedMap<String, usize> = OrderedMap::new();
    for node in graph.nodes().filter(|node| node.kind != NodeKind::File) {
        *symbol_counts.entry(node.file.clone()).or_insert(0) += 1;
    }

    if let Some(file_path) = requested.as_deref().filter(|path| files.contains(*path)) {
        let mut symbols: Vec<_> = graph
            .nodes()
            .filter(|node| node.kind != NodeKind::File && node.file == file_path)
            .collect();
        symbols.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                .then_with(|| left.label.cmp(&right.label))
                .then_with(|| left.id.cmp(&right.id))
        });
        return SymbolTreeLevel {
            path: requested,
            entries: symbols
                .into_iter()
                .map(|node| SymbolTreeEntry::Symbol {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    kind: node.kind,
                    file: node.file.clone(),
                    line: node.line,
                    end_line: node.end_line,
                    signature: node.signature.clone(),
                })
                .collect(),
        };
    }

    let mut directories: OrderedMap<String, (usize, usize)> = OrderedMap::new();
    let mut direct_files = Vec::new();
    for file in &files {
        let relative = match requested.as_deref() {
            Some(directory) => {
                let Some(relative) = file.strip_prefix(&format!("{directory}/")) else {
                    continue;
                };
                relative
            }
            None => file.as_str(),
        };
        let count = symbol_counts.get(file).copied().unwrap_or(0);
        if let Some((directory, _)) = relative.split_once('/') {
            let path = match requested.as_deref() {
                Some(parent) => format!("{parent}/{directory}"),
                None => directory.to_string(),
            };
            let entry = directories.entry(path).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += count;
        } else {
            direct_files.push(file.clone());
        }
    }

    let mut entries = Vec::with_capacity(directories.len() + direct_files.len());
    for (directory, (file_count, symbol_count)) in directories {
        entries.push(SymbolTreeEntry::Directory {
            id: format!("dir:{directory}"),
            label: directory
                .rsplit('/')
                .next()
                .unwrap_or(&directory)
                .to_string(),
            path: directory,
            file_count,
            symbol_count,
        });
    }
    direct_files.sort();
    for file in direct_files {
        entries.push(SymbolTreeEntry::File {
            id: format!("file:{file}"),
            label: file.rsplit('/').next().unwrap_or(&file).to_string(),
            symbol_count: symbol_counts.get(&file).copied().unwrap_or(0),
            path: file,
        });
    }
    SymbolTreeLevel {
        path: requested,
        entries,
    }
}

/// 把用户输入解析成唯一节点 ID。
///
/// 解析顺序:精确 ID → `Scope::name`/`Scope.name` → `file#name`/`file::name` →
/// 文件路径 → 精确大小写的名字 → 忽略大小写的名字 → 唯一前缀。
/// 任何一步出现多个候选就返回 [`ResolveError::Ambiguous`],绝不猜。
pub fn resolve_target(graph: &Graph, value: &str) -> Result<NodeId, ResolveError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ResolveError::NotFound {
            value: value.to_string(),
        });
    }
    if let Some(node) = graph.node(value) {
        return Ok(node.id.clone());
    }

    // `Type::method`(Rust 写法)与 `pkg.Func` / `Type.method`(Go/Java 写法):
    // 统一按 `::` 拼回去,再做作用域后缀匹配。agent 看到 `context.NewPagination(...)`
    // 或 `Graph::add_node` 时最自然的输入就是这两种。
    if !value.contains('/') && !value.contains('#') && (value.contains("::") || value.contains('.'))
    {
        let qualified = value.trim_start_matches("::").replace('.', "::");
        let suffix = format!("::{qualified}");
        let mut matches: Vec<&Node> = graph
            .nodes()
            .filter(|node| node.id.ends_with(&suffix))
            .collect();
        match matches.len() {
            1 => return Ok(matches.remove(0).id.clone()),
            count if count > 1 => {
                matches.sort_by(|left, right| compare_nodes(left, right));
                return Err(ResolveError::Ambiguous {
                    value: value.to_string(),
                    candidates: matches
                        .into_iter()
                        .take(10)
                        .map(|node| hit_from_node(node, 1_000))
                        .collect(),
                });
            }
            _ => {}
        }
    }

    if let Some((file, label)) = value.rsplit_once('#').or_else(|| value.rsplit_once("::")) {
        let file = file.trim();
        let label = label.trim();
        let mut matches: Vec<&Node> = graph
            .nodes()
            .filter(|node| {
                node.label.eq_ignore_ascii_case(label)
                    && (node.file == file || node.file.ends_with(&format!("/{file}")))
            })
            .collect();
        match matches.len() {
            1 => return Ok(matches.remove(0).id.clone()),
            count if count > 1 => {
                matches.sort_by(|left, right| compare_nodes(left, right));
                return Err(ResolveError::Ambiguous {
                    value: value.to_string(),
                    candidates: matches
                        .into_iter()
                        .take(10)
                        .map(|node| hit_from_node(node, 1_000))
                        .collect(),
                });
            }
            _ => {}
        }
    }

    if let Some(node) = graph.nodes().find(|node| {
        node.kind == NodeKind::File && (node.file == value || node.id == format!("file:{value}"))
    }) {
        return Ok(node.id.clone());
    }

    // 精确大小写先走一遍:用户敲的 `Graph` 不该被同名的 `graph` 挤成多义。
    // 只有恰好一条时才认——多条精确同名本来就没有答案,继续往下走能给出完整候选。
    let exact_case: Vec<&Node> = graph.nodes().filter(|node| node.label == value).collect();
    if let [only] = exact_case.as_slice() {
        return Ok(only.id.clone());
    }

    let lower = value.to_lowercase();
    let mut exact: Vec<&Node> = graph
        .nodes()
        .filter(|node| node.label.to_lowercase() == lower)
        .collect();
    match exact.len() {
        1 => return Ok(exact.remove(0).id.clone()),
        count if count > 1 => {
            exact.sort_by(|left, right| compare_nodes(left, right));
            return Err(ResolveError::Ambiguous {
                value: value.to_string(),
                candidates: exact
                    .into_iter()
                    .take(10)
                    .map(|node| hit_from_node(node, 1_000))
                    .collect(),
            });
        }
        _ => {}
    }

    let mut prefix: Vec<&Node> = graph
        .nodes()
        .filter(|node| node.label.to_lowercase().starts_with(&lower))
        .collect();
    match prefix.len() {
        1 => Ok(prefix.remove(0).id.clone()),
        count if count > 1 => {
            prefix.sort_by(|left, right| compare_nodes(left, right));
            Err(ResolveError::Ambiguous {
                value: value.to_string(),
                candidates: prefix
                    .into_iter()
                    .take(10)
                    .map(|node| hit_from_node(node, 1_000))
                    .collect(),
            })
        }
        _ => Err(ResolveError::NotFound {
            value: value.to_string(),
        }),
    }
}

/// 直接调用者(反向 `calls`,深度可配置)。
pub fn callers(graph: &Graph, target: &NodeId, options: &QueryOptions) -> Vec<CallSite> {
    walk_calls(graph, target, options, Direction::Reverse)
}

/// 直接/间接被调用者(正向 `calls`)。
pub fn callees(graph: &Graph, target: &NodeId, options: &QueryOptions) -> Vec<CallSite> {
    walk_calls(graph, target, options, Direction::Forward)
}

/// 反向影响面:沿 `calls`/`imports`/`references`/`has_field`/`implements`/`inherits`/`uses`/
/// 反走,回答"改这里会波及谁"。
pub fn impact(
    graph: &Graph,
    target: &NodeId,
    relations: &[Relation],
    options: &QueryOptions,
) -> Impact {
    impact_many(graph, std::slice::from_ref(target), relations, options)
}

/// 一次评估多个目标的影响面(并集)。
///
/// agent 最常见的问法是"我改了这几个文件,还要看哪些",逐个调用再合并既慢又会重复;
/// 这里一次遍历多源 BFS,按节点去重,结果仍是确定性的。
pub fn impact_many(
    graph: &Graph,
    targets: &[NodeId],
    relations: &[Relation],
    options: &QueryOptions,
) -> Impact {
    let options = options.clamped();
    let relations: HashSet<Relation> = relations.iter().copied().collect();
    let mut sites: Vec<CallSite> = Vec::new();
    let mut seen: HashSet<(String, Option<String>, u32, Relation)> = HashSet::new();
    let mut impacted: HashSet<String> = HashSet::new();
    let mut file_counts: OrderedMap<String, usize> = OrderedMap::new();
    let mut target_files: Vec<String> = Vec::new();
    for target in targets {
        if let Some(file) = graph
            .node(target)
            .map(|node| node.file.clone())
            .filter(|file| !file.is_empty())
        {
            target_files.push(file);
        }
    }
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    let mut seed_contained = VecDeque::new();
    for target in targets {
        if visited.insert(target.clone()) {
            queue.push_back((target.clone(), 0));
            if graph
                .node(target)
                .is_some_and(|node| node.kind == NodeKind::File)
            {
                seed_contained.push_back(target.clone());
            }
        }
    }
    // 目标本身是文件时，一并纳入该文件内定义的符号作为 depth=0 起点，保证既查文件导入也查符号调用。
    while let Some(container_id) = seed_contained.pop_front() {
        for edge in graph
            .out_edges(&container_id)
            .filter(|edge| edge.relation == Relation::Contains)
        {
            if visited.insert(edge.dst.clone()) {
                queue.push_back((edge.dst.clone(), 0));
                seed_contained.push_back(edge.dst.clone());
            }
        }
    }
    let candidate_cap = options.max_visited.max(options.limit);
    let mut truncated = false;

    while let Some((id, depth)) = queue.pop_front() {
        if depth >= options.depth {
            continue;
        }
        let edges: Vec<&Edge> = graph
            .in_edges(&id)
            .filter(|edge| relations.contains(&edge.relation))
            .collect();
        for edge in edges {
            let other = &edge.src;
            let Some(node) = graph.node(other) else {
                continue;
            };
            // 按节点去重统计受影响文件;同一符号被多条边命中时只算一次。
            if impacted.insert(other.clone()) && !node.file.is_empty() {
                *file_counts.entry(node.file.clone()).or_default() += 1;
            }
            // 对非文件节点或文件级 Imports 边记录可定位的 site；纯结构节点不重复挤占明细。
            if node.kind != NodeKind::File || edge.relation == Relation::Imports {
                let site = call_site(graph, node, edge, depth + 1);
                let key = (
                    site.id.clone(),
                    site.call_file.clone(),
                    site.call_line,
                    site.relation,
                );
                if sites.len() < candidate_cap && seen.insert(key) {
                    sites.push(site);
                } else if sites.len() >= candidate_cap {
                    truncated = true;
                }
            }
            if visited.insert(other.clone()) {
                queue.push_back((other.clone(), depth + 1));
            }
        }
        if visited.len() > options.max_visited {
            truncated = true;
            break;
        }
    }

    sites.sort_by(|left, right| {
        let left_test = graph.node(&left.id).is_some_and(Node::is_test_heuristic);
        let right_test = graph.node(&right.id).is_some_and(Node::is_test_heuristic);
        left_test
            .cmp(&right_test)
            .then_with(|| compare_sites(left, right))
    });
    if sites.len() > options.limit {
        sites.truncate(options.limit);
        truncated = true;
    }
    // 目标自身所在的文件至少算一个受影响文件(没有 contains 边时也能回答)。
    for file in target_files {
        file_counts.entry(file).or_insert(1);
    }
    let mut files: Vec<ImpactFile> = file_counts
        .into_iter()
        .map(|(file, sites)| ImpactFile { file, sites })
        .collect();
    files.sort_by(|left, right| {
        right
            .sites
            .cmp(&left.sites)
            .then_with(|| left.file.cmp(&right.file))
    });
    Impact {
        target: targets.first().cloned().unwrap_or_default(),
        targets: targets.to_vec(),
        files,
        sites,
        truncated,
    }
}

/// 仓库地图:按 crate/顶层目录分组,列每组的文件数、符号数与最相关符号。
pub fn code_map(graph: &Graph, budget_tokens: usize) -> CodeMap {
    let budget = budget_tokens.clamp(200, 8_000);
    let max_groups = (budget / 100).clamp(4, 40);
    let top_per_group = if budget >= 800 { 3 } else { 1 };

    #[derive(Default)]
    struct GroupAccumulator {
        files: HashSet<String>,
        symbols: usize,
        top: Vec<(usize, Node)>,
    }

    let mut groups: OrderedMap<String, GroupAccumulator> = OrderedMap::new();
    for node in graph.nodes() {
        if node.file.is_empty() {
            continue;
        }
        let accumulator = groups.entry(group_key(&node.file)).or_default();
        if node.kind == NodeKind::File {
            accumulator.files.insert(node.file.clone());
            continue;
        }
        accumulator.symbols += 1;
        accumulator.top.push((graph.degree(&node.id), node.clone()));
    }

    let total_files = groups.values().map(|group| group.files.len()).sum();
    let total_symbols = groups.values().map(|group| group.symbols).sum();
    let mut mapped: Vec<CodeMapGroup> = groups
        .into_iter()
        .map(|(path, mut accumulator)| {
            accumulator.top.sort_by(|left, right| {
                right
                    .0
                    .cmp(&left.0)
                    .then_with(|| left.1.label.cmp(&right.1.label))
                    .then_with(|| left.1.file.cmp(&right.1.file))
                    .then_with(|| left.1.line.cmp(&right.1.line))
                    .then_with(|| left.1.id.cmp(&right.1.id))
            });
            accumulator.top.truncate(top_per_group);
            CodeMapGroup {
                path,
                files: accumulator.files.len(),
                symbols: accumulator.symbols,
                top: accumulator
                    .top
                    .into_iter()
                    .map(|(degree, node)| CodeMapEntry {
                        id: node.id,
                        label: node.label,
                        kind: node.kind,
                        file: node.file,
                        line: node.line,
                        degree,
                    })
                    .collect(),
            }
        })
        .collect();
    mapped.sort_by(|left, right| {
        right
            .symbols
            .cmp(&left.symbols)
            .then_with(|| right.files.cmp(&left.files))
            .then_with(|| left.path.cmp(&right.path))
    });
    let truncated = mapped.len() > max_groups;
    mapped.truncate(max_groups);
    CodeMap {
        groups: mapped,
        truncated,
        total_files,
        total_symbols,
    }
}

/// 文件级导入环(强连通分量;单节点自环也算)。
pub fn import_cycles(graph: &Graph, max_cycles: usize) -> Vec<CycleGroup> {
    let mut adjacency: OrderedMap<String, Vec<String>> = OrderedMap::new();
    for node in graph.nodes().filter(|node| node.kind == NodeKind::File) {
        adjacency.entry(node.id.clone()).or_default();
    }
    // 包级导入(Java/Go):`dir:<path>` 节点代表一个包,展开成它包含的文件。
    let mut package_files: OrderedMap<String, Vec<String>> = OrderedMap::new();
    for edge in graph.edges() {
        if edge.relation == Relation::Contains && edge.src.starts_with("dir:") {
            package_files
                .entry(edge.src.clone())
                .or_default()
                .push(edge.dst.clone());
        }
    }
    for edge in graph.edges() {
        if edge.relation != Relation::Imports {
            continue;
        }
        if edge.dst.starts_with("dir:") {
            let files: Vec<String> = package_files
                .get(&edge.dst)
                .map(|files| {
                    files
                        .iter()
                        .filter(|file| adjacency.contains_key(file.as_str()))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if let Some(neighbors) = adjacency.get_mut(&edge.src) {
                neighbors.extend(files);
            }
            continue;
        }
        if !adjacency.contains_key(&edge.src) || !adjacency.contains_key(&edge.dst) {
            continue;
        }
        if let Some(neighbors) = adjacency.get_mut(&edge.src) {
            neighbors.push(edge.dst.clone());
        }
    }
    for neighbors in adjacency.values_mut() {
        neighbors.sort();
        neighbors.dedup();
    }

    let mut groups: Vec<CycleGroup> = strongly_connected(&adjacency)
        .into_iter()
        .filter(|component| {
            component.len() > 1
                || component
                    .first()
                    .and_then(|node| adjacency.get(node))
                    .is_some_and(|neighbors| neighbors.iter().any(|next| component.contains(next)))
        })
        .map(|node_ids| {
            let mut files: Vec<String> = node_ids
                .iter()
                .map(|id| {
                    graph
                        .node(id)
                        .map(|node| {
                            if node.file.is_empty() {
                                id.strip_prefix("file:").unwrap_or(id).to_string()
                            } else {
                                node.file.clone()
                            }
                        })
                        .unwrap_or_else(|| id.clone())
                })
                .collect();
            files.sort();
            files.dedup();
            CycleGroup { node_ids, files }
        })
        .collect();
    groups.sort_by(|left, right| {
        right
            .files
            .len()
            .cmp(&left.files.len())
            .then_with(|| left.files.cmp(&right.files))
    });
    groups.truncate(max_cycles.clamp(1, 200));
    groups
}

/// 追踪 `from → to` 的简单路径；BFS 保证最短路径优先，逐路径去环避免死循环。
///
/// `options.depth = 0` 表示不限跳数，正整数保留显式深度上限。`options.limit` 限制路径数，
/// `max_visited` 限制已发现的路径状态数。后两者都会设置 `truncated`；不可达或端点不存在
/// 返回空 `paths`，不是错误。`relations` 为空时不沿边扩展。
pub fn trace_paths(
    graph: &Graph,
    from: &NodeId,
    to: &NodeId,
    relations: &[Relation],
    options: &QueryOptions,
) -> PathSubgraph {
    let unlimited_depth = options.depth == 0;
    let mut options = options.clamped();
    if unlimited_depth {
        options.depth = usize::MAX;
    }
    let mut result = PathSubgraph {
        from: from.clone(),
        to: to.clone(),
        reachable: false,
        paths: Vec::new(),
        nodes: Vec::new(),
        edges: Vec::new(),
        truncated: false,
    };
    if graph.node(from).is_none() || graph.node(to).is_none() {
        return result;
    }
    if from == to {
        result.reachable = true;
        result.paths.push(vec![from.clone()]);
        if let Some(node) = graph.node(from) {
            result.nodes.push(node.clone());
        }
        return result;
    }

    let allowed: HashSet<Relation> = relations.iter().copied().collect();
    let mut adjacency: OrderedMap<&str, Vec<&Edge>> = OrderedMap::new();
    for edge in graph
        .edges()
        .iter()
        .filter(|edge| allowed.contains(&edge.relation))
    {
        adjacency.entry(edge.src.as_str()).or_default().push(edge);
    }
    for edges in adjacency.values_mut() {
        edges.sort_by(|left, right| compare_raw_edges(left, right));
    }

    let mut queue: VecDeque<Vec<NodeId>> = VecDeque::from([vec![from.clone()]]);
    let mut discovered = 1usize;
    'search: while let Some(path) = queue.pop_front() {
        let depth = path.len().saturating_sub(1);
        if depth >= options.depth {
            continue;
        }
        let Some(current) = path.last() else {
            continue;
        };
        let mut previous_destination: Option<&str> = None;
        for edge in adjacency.get(current.as_str()).into_iter().flatten() {
            // 并行边是不同源码证据，但只产生一个节点级 BFS 状态。
            if previous_destination == Some(edge.dst.as_str()) {
                continue;
            }
            previous_destination = Some(edge.dst.as_str());
            // 只枚举简单路径；环仍可作为其它路径的中间证据，但不会造成无限状态。
            if path.contains(&edge.dst) {
                continue;
            }
            if discovered >= options.max_visited {
                result.truncated = true;
                break 'search;
            }
            discovered += 1;
            let mut next_path = path.clone();
            next_path.push(edge.dst.clone());
            if edge.dst.as_str() == to.as_str() {
                result.paths.push(next_path);
                if result.paths.len() >= options.limit {
                    result.truncated = true;
                    break 'search;
                }
            } else {
                queue.push_back(next_path);
            }
        }
    }

    result
        .paths
        .sort_by(|left, right| left.len().cmp(&right.len()).then_with(|| left.cmp(right)));
    result.reachable = !result.paths.is_empty();
    let node_ids: OrderedSet<NodeId> = result.paths.iter().flatten().cloned().collect();
    result.nodes = node_ids
        .iter()
        .filter_map(|id| graph.node(id).cloned())
        .collect();

    let path_pairs: OrderedSet<(NodeId, NodeId)> = result
        .paths
        .iter()
        .flat_map(|path| {
            path.windows(2)
                .map(|pair| (pair[0].clone(), pair[1].clone()))
        })
        .collect();
    result.edges = graph
        .edges()
        .iter()
        .filter(|edge| {
            allowed.contains(&edge.relation)
                && path_pairs.contains(&(edge.src.clone(), edge.dst.clone()))
        })
        .map(PathEdge::from_edge)
        .collect();
    result.edges.sort_by(compare_path_edges);
    result.edges.dedup();
    result
}

/// 计算目标两侧的多跳上下文。遍历不含 `contains/defines`，它们只用于恢复归属链。
pub fn symbol_context(
    graph: &Graph,
    target: &NodeId,
    hops_in: usize,
    hops_out: usize,
    options: &QueryOptions,
) -> SymbolContext {
    let options = options.clamped();
    let mut result = SymbolContext {
        target: target.clone(),
        nodes: Vec::new(),
        edges: Vec::new(),
        truncated: false,
    };
    let Some(focus) = graph.node(target) else {
        return result;
    };
    result
        .nodes
        .push(context_node(graph, focus, ContextSide::Focus, 0));

    let mut visited_states = 0usize;
    let (mut inbound, inbound_truncated) = context_side(
        graph,
        target,
        hops_in.min(options.depth),
        ContextSide::Inbound,
        &options,
        &mut visited_states,
    );
    let (mut outbound, outbound_truncated) = context_side(
        graph,
        target,
        hops_out.min(options.depth),
        ContextSide::Outbound,
        &options,
        &mut visited_states,
    );
    result.truncated = inbound_truncated || outbound_truncated;
    result.nodes.append(&mut inbound);
    result.nodes.append(&mut outbound);
    result.nodes.sort_by(|left, right| {
        left.side
            .cmp(&right.side)
            .then_with(|| left.depth.cmp(&right.depth))
            .then_with(|| left.id.cmp(&right.id))
    });

    let selected: HashSet<&str> = result.nodes.iter().map(|node| node.id.as_str()).collect();
    result.edges = graph
        .edges()
        .iter()
        .filter(|edge| {
            is_context_relation(edge.relation)
                && selected.contains(edge.src.as_str())
                && selected.contains(edge.dst.as_str())
        })
        .map(PathEdge::from_edge)
        .collect();
    result.edges.sort_by(compare_path_edges);
    result.edges.dedup();
    result
}

fn context_side(
    graph: &Graph,
    target: &NodeId,
    max_hops: usize,
    side: ContextSide,
    options: &QueryOptions,
    visited_states: &mut usize,
) -> (Vec<ContextNode>, bool) {
    if max_hops == 0 {
        return (Vec::new(), false);
    }
    let direction = match side {
        ContextSide::Inbound => Direction::Reverse,
        ContextSide::Focus => Direction::Forward,
        ContextSide::Outbound => Direction::Forward,
    };
    let mut nodes = Vec::new();
    let mut seen: HashSet<NodeId> = HashSet::from([target.clone()]);
    let mut queue = VecDeque::from([(target.clone(), 0usize)]);
    let mut truncated = false;
    while let Some((id, depth)) = queue.pop_front() {
        if *visited_states >= options.max_visited {
            truncated = true;
            break;
        }
        *visited_states += 1;
        if depth >= max_hops {
            continue;
        }
        let mut edges: Vec<&Edge> = match direction {
            Direction::Forward => graph.out_edges(&id).collect(),
            Direction::Reverse => graph.in_edges(&id).collect(),
        };
        edges.retain(|edge| is_context_relation(edge.relation));
        edges.sort_by(|left, right| compare_raw_edges(left, right));
        for edge in edges {
            let other = match direction {
                Direction::Forward => &edge.dst,
                Direction::Reverse => &edge.src,
            };
            if seen.contains(other) {
                continue;
            }
            let Some(node) = graph.node(other) else {
                continue;
            };
            if nodes.len() >= options.limit {
                truncated = true;
                break;
            }
            seen.insert(other.clone());
            nodes.push(context_node(graph, node, side, depth + 1));
            queue.push_back((other.clone(), depth + 1));
        }
        if truncated {
            break;
        }
    }
    (nodes, truncated)
}

fn is_context_relation(relation: Relation) -> bool {
    !matches!(relation, Relation::Contains | Relation::Defines)
}

pub fn context_node(graph: &Graph, node: &Node, side: ContextSide, depth: usize) -> ContextNode {
    let mut parents: Vec<&Node> = graph
        .in_edges(&node.id)
        .filter(|edge| edge.relation == Relation::Contains)
        .filter_map(|edge| graph.node(&edge.src))
        .collect();
    parents.sort_by(|left, right| {
        (left.kind == NodeKind::File)
            .cmp(&(right.kind == NodeKind::File))
            .then_with(|| left.id.cmp(&right.id))
    });
    let file = if node.file.is_empty() {
        parents
            .iter()
            .find_map(|parent| {
                (!parent.file.is_empty() && !parent.file.ends_with('/'))
                    .then(|| parent.file.clone())
            })
            .unwrap_or_default()
    } else {
        node.file.clone()
    };
    let file_prefix = format!("{}::", node.file);
    let qualified = node.id.strip_prefix(&file_prefix).unwrap_or(&node.id);
    let parent_scope = parents
        .iter()
        .find(|parent| parent.kind != NodeKind::File)
        .map(|parent| {
            let prefix = format!("{}::", parent.file);
            parent
                .id
                .strip_prefix(&prefix)
                .unwrap_or(&parent.id)
                .to_string()
        })
        .or_else(|| {
            qualified
                .rsplit_once("::")
                .map(|(scope, _)| scope.to_string())
        });
    ContextNode {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        file,
        line: node.line,
        end_line: node.end_line,
        signature: node.signature.clone(),
        parent_scope,
        in_degree: graph.in_edges(&node.id).count(),
        out_degree: graph.out_edges(&node.id).count(),
        side,
        depth,
    }
}

fn compare_path_edges(left: &PathEdge, right: &PathEdge) -> std::cmp::Ordering {
    left.src
        .cmp(&right.src)
        .then_with(|| left.dst.cmp(&right.dst))
        .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
        .then_with(|| left.file.cmp(&right.file))
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.confidence.cmp(&right.confidence))
}

fn compare_raw_edges(left: &Edge, right: &Edge) -> std::cmp::Ordering {
    left.src
        .cmp(&right.src)
        .then_with(|| left.dst.cmp(&right.dst))
        .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
        .then_with(|| left.file.cmp(&right.file))
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.confidence.cmp(&right.confidence))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Forward,
    Reverse,
}

fn walk_calls(
    graph: &Graph,
    target: &NodeId,
    options: &QueryOptions,
    direction: Direction,
) -> Vec<CallSite> {
    let options = options.clamped();
    let mut sites: Vec<CallSite> = Vec::new();
    let mut seen: HashSet<(String, Option<String>, u32, Relation)> = HashSet::new();
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(target.clone());
    let mut queue: VecDeque<(String, usize)> = VecDeque::from([(target.clone(), 0)]);

    while let Some((id, depth)) = queue.pop_front() {
        if depth >= options.depth {
            continue;
        }
        let edges: Vec<&Edge> = match direction {
            Direction::Forward => graph.out_edges(&id).collect(),
            Direction::Reverse => graph.in_edges(&id).collect(),
        };
        for edge in edges {
            if edge.relation != Relation::Calls {
                continue;
            }
            let other = match direction {
                Direction::Forward => &edge.dst,
                Direction::Reverse => &edge.src,
            };
            let Some(node) = graph.node(other) else {
                continue;
            };
            let site = call_site(graph, node, edge, depth + 1);
            let key = (
                site.id.clone(),
                site.call_file.clone(),
                site.call_line,
                site.relation,
            );
            if seen.insert(key) {
                sites.push(site);
            }
            if visited.insert(other.clone()) {
                queue.push_back((other.clone(), depth + 1));
            }
            if sites.len() >= options.limit {
                sites.sort_by(compare_sites);
                return sites;
            }
        }
        if visited.len() > options.max_visited {
            break;
        }
    }
    sites.sort_by(compare_sites);
    sites
}

fn call_site(graph: &Graph, node: &Node, edge: &Edge, depth: usize) -> CallSite {
    let call_file = edge
        .file
        .clone()
        .or_else(|| graph.node(&edge.src).map(|source| source.file.clone()));
    CallSite {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        node_file: node.file.clone(),
        node_line: node.line,
        call_file,
        call_line: edge.line,
        relation: edge.relation,
        confidence: edge.confidence,
        depth,
    }
}

fn compare_sites(left: &CallSite, right: &CallSite) -> std::cmp::Ordering {
    left.depth
        .cmp(&right.depth)
        .then_with(|| left.node_file.cmp(&right.node_file))
        .then_with(|| left.node_line.cmp(&right.node_line))
        .then_with(|| left.label.cmp(&right.label))
        .then_with(|| left.id.cmp(&right.id))
        .then_with(|| left.call_file.cmp(&right.call_file))
        .then_with(|| left.call_line.cmp(&right.call_line))
        .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
        .then_with(|| left.confidence.cmp(&right.confidence))
}

fn compare_nodes(left: &Node, right: &Node) -> std::cmp::Ordering {
    left.kind
        .rank()
        .cmp(&right.kind.rank())
        .then_with(|| left.file.cmp(&right.file))
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.label.cmp(&right.label))
        .then_with(|| left.id.cmp(&right.id))
}

fn hit_from_node(node: &Node, score: u32) -> SymbolHit {
    SymbolHit {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        file: node.file.clone(),
        line: node.line,
        end_line: node.end_line,
        signature: node.signature.clone(),
        score,
    }
}

fn tokenize(text: &str) -> Vec<&str> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect()
}

fn group_key(file: &str) -> String {
    let parts: Vec<&str> = file.split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        [] => ".".into(),
        ["crates", name, ..] => format!("crates/{name}"),
        ["src", ..] => "src".into(),
        [first, ..] if parts.len() > 1 => (*first).to_string(),
        _ => ".".into(),
    }
}

pub fn strongly_connected(adjacency: &OrderedMap<String, Vec<String>>) -> Vec<Vec<String>> {
    let mut visited: HashSet<String> = HashSet::new();
    let mut order: Vec<String> = Vec::new();
    for start in adjacency.keys() {
        if !visited.insert(start.clone()) {
            continue;
        }
        let mut stack: Vec<(String, usize)> = vec![(start.clone(), 0)];
        while let Some((node, index)) = stack.pop() {
            let neighbors = adjacency.get(&node).map(Vec::as_slice).unwrap_or(&[]);
            if let Some(next) = neighbors.get(index) {
                stack.push((node, index + 1));
                if visited.insert(next.clone()) {
                    stack.push((next.clone(), 0));
                }
            } else {
                order.push(node);
            }
        }
    }

    let mut reverse: OrderedMap<String, Vec<String>> = OrderedMap::new();
    for (source, targets) in adjacency {
        for target in targets {
            reverse
                .entry(target.clone())
                .or_default()
                .push(source.clone());
        }
    }
    for neighbors in reverse.values_mut() {
        neighbors.sort();
    }

    let mut assigned: HashSet<String> = HashSet::new();
    let mut components: Vec<Vec<String>> = Vec::new();
    for start in order.into_iter().rev() {
        if !assigned.insert(start.clone()) {
            continue;
        }
        let mut component = Vec::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            component.push(node.clone());
            for next in reverse.get(&node).into_iter().flatten() {
                if assigned.insert(next.clone()) {
                    stack.push(next.clone());
                }
            }
        }
        component.sort();
        components.push(component);
    }
    components
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, Node};

    fn node(id: &str, label: &str, kind: NodeKind, file: &str, line: u32) -> Node {
        Node {
            id: id.into(),
            label: label.into(),
            kind,
            file: file.into(),
            line,
            end_line: line,
            signature: None,
            language: Some("rust".into()),
            doc: None,
            deprecated: false,
        }
    }

    fn edge(src: &str, dst: &str, relation: Relation, line: u32) -> Edge {
        Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.into(),
            dst: dst.into(),
            relation,
            confidence: Confidence::Extracted,
            file: Some("src/lib.rs".into()),
            line,
        }
    }

    fn sample() -> Graph {
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/lib.rs"));
        graph.add_node(node(
            "src/lib.rs::main",
            "main",
            NodeKind::Function,
            "src/lib.rs",
            1,
        ));
        graph.add_node(node(
            "src/lib.rs::run",
            "run",
            NodeKind::Function,
            "src/lib.rs",
            5,
        ));
        graph.add_node(node(
            "src/lib.rs::helper",
            "helper",
            NodeKind::Function,
            "src/lib.rs",
            9,
        ));
        graph.add_edge(edge(
            "file:src/lib.rs",
            "src/lib.rs::main",
            Relation::Contains,
            1,
        ));
        graph.add_edge(edge(
            "file:src/lib.rs",
            "src/lib.rs::run",
            Relation::Contains,
            5,
        ));
        graph.add_edge(edge(
            "file:src/lib.rs",
            "src/lib.rs::helper",
            Relation::Contains,
            9,
        ));
        graph.add_edge(edge(
            "src/lib.rs::main",
            "src/lib.rs::run",
            Relation::Calls,
            2,
        ));
        graph.add_edge(edge(
            "src/lib.rs::run",
            "src/lib.rs::helper",
            Relation::Calls,
            6,
        ));
        graph
    }

    #[test]
    fn search_ranks_exact_before_prefix() {
        let graph = sample();
        let hits = search(
            &graph,
            &SymbolQuery {
                text: "run".into(),
                kind: None,
                limit: 10,
            },
        );
        assert_eq!(hits[0].label, "run");
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn symbol_tree_drills_from_directories_to_real_symbols_without_edge_filtering() {
        let mut graph = sample();
        graph.add_node(Node::file_with_meta("isolated/island.rs", 1, Some("rust")));
        graph.add_node(node(
            "isolated/island.rs::island",
            "island",
            NodeKind::Function,
            "isolated/island.rs",
            1,
        ));

        let root = symbol_tree(&graph, None);
        assert!(root.entries.iter().any(|entry| matches!(
            entry,
            SymbolTreeEntry::Directory { path, file_count: 1, symbol_count: 1, .. }
                if path == "isolated"
        )));
        let src = symbol_tree(&graph, Some("src"));
        assert!(matches!(
            src.entries.as_slice(),
            [SymbolTreeEntry::File { path, symbol_count: 3, .. }] if path == "src/lib.rs"
        ));
        let file = symbol_tree(&graph, Some("src/lib.rs"));
        let ids: Vec<_> = file
            .entries
            .iter()
            .map(|entry| match entry {
                SymbolTreeEntry::Symbol { id, .. } => id.as_str(),
                _ => panic!("文件层只能返回符号"),
            })
            .collect();
        assert_eq!(
            ids,
            ["src/lib.rs::main", "src/lib.rs::run", "src/lib.rs::helper"]
        );
    }

    #[test]
    fn resolve_rejects_ambiguity() {
        let mut graph = sample();
        graph.add_node(node(
            "src/other.rs::run",
            "run",
            NodeKind::Function,
            "src/other.rs",
            1,
        ));
        assert!(matches!(
            resolve_target(&graph, "run"),
            Err(ResolveError::Ambiguous { .. })
        ));
        assert!(resolve_target(&graph, "src/lib.rs::run").is_ok());
        assert!(resolve_target(&graph, "src/lib.rs#run").is_ok());
    }

    #[test]
    fn resolve_accepts_rust_scope_separator() {
        let mut graph = sample();
        graph.add_node(node(
            "src/lib.rs::Widget",
            "Widget",
            NodeKind::Struct,
            "src/lib.rs",
            9,
        ));
        graph.add_node(node(
            "src/lib.rs::Widget::new",
            "new",
            NodeKind::Method,
            "src/lib.rs",
            10,
        ));
        // `Type::method` 是 Rust 里最自然的写法,不能只认 `.`。
        assert_eq!(
            resolve_target(&graph, "Widget::new").expect("解析失败"),
            "src/lib.rs::Widget::new"
        );
        assert_eq!(
            resolve_target(&graph, "Widget.new").expect("解析失败"),
            "src/lib.rs::Widget::new"
        );
        // 带文件路径的写法仍然按"文件 + 名字"解析,不会被作用域后缀截胡。
        assert!(resolve_target(&graph, "src/lib.rs::Widget::new").is_ok());
    }

    #[test]
    fn resolve_prefers_the_exact_case() {
        let mut graph = sample();
        graph.add_node(node(
            "src/lib.rs::Widget",
            "Widget",
            NodeKind::Struct,
            "src/lib.rs",
            9,
        ));
        graph.add_node(node(
            "src/lib.rs::widget",
            "widget",
            NodeKind::Function,
            "src/lib.rs",
            11,
        ));
        // 小写的 `widget` 只是另一个符号,不该让 `Widget` 变成多义。
        assert_eq!(
            resolve_target(&graph, "Widget").expect("解析失败"),
            "src/lib.rs::Widget"
        );
        assert_eq!(
            resolve_target(&graph, "widget").expect("解析失败"),
            "src/lib.rs::widget"
        );
    }

    #[test]
    fn callers_and_callees_walk_depth() {
        let graph = sample();
        let one = QueryOptions {
            depth: 1,
            ..Default::default()
        };
        let callers_one = callers(&graph, &"src/lib.rs::helper".to_string(), &one);
        assert_eq!(callers_one.len(), 1);
        assert_eq!(callers_one[0].label, "run");
        assert_eq!(callers_one[0].call_line, 6);

        let two = QueryOptions {
            depth: 2,
            ..Default::default()
        };
        let callers_two = callers(&graph, &"src/lib.rs::helper".to_string(), &two);
        assert_eq!(callers_two.len(), 2);
        assert_eq!(callers_two[0].depth, 1);
        assert_eq!(callers_two[1].depth, 2);

        let callees_two = callees(&graph, &"src/lib.rs::main".to_string(), &two);
        assert_eq!(callees_two.len(), 2);
        assert_eq!(callees_two[0].label, "run");
        assert_eq!(callees_two[1].label, "helper");
    }

    #[test]
    fn impact_groups_files() {
        let graph = sample();
        let impact = impact(
            &graph,
            &"src/lib.rs::helper".to_string(),
            DEFAULT_IMPACT_RELATIONS,
            &QueryOptions {
                depth: 2,
                limit: 100,
                ..Default::default()
            },
        );
        assert!(!impact.files.is_empty());
        assert!(impact.sites.iter().any(|site| site.label == "main"));
    }

    #[test]
    fn impact_many_unions_targets_without_duplicates() {
        let mut graph = Graph::new();
        for file in ["src/a.rs", "src/b.rs", "src/c.rs"] {
            graph.add_node(Node::file(file));
        }
        let mut symbol = |id: &str, file: &str, line: u32| {
            graph.add_node(Node {
                id: id.to_string(),
                label: id.rsplit("::").next().unwrap_or(id).to_string(),
                kind: NodeKind::Function,
                file: file.to_string(),
                line,
                end_line: line,
                signature: None,
                language: Some("rust".into()),
                doc: None,
                deprecated: false,
            });
        };
        symbol("src/a.rs::run_a", "src/a.rs", 1);
        symbol("src/b.rs::run_b", "src/b.rs", 1);
        symbol("src/c.rs::helper", "src/c.rs", 3);
        // 同一个 helper 同时调用两个目标:反向遍历时它只应出现一次。
        for (dst, line) in [("src/a.rs::run_a", 2), ("src/b.rs::run_b", 3)] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "src/c.rs::helper".into(),
                dst: dst.into(),
                relation: Relation::Calls,
                confidence: Confidence::Extracted,
                file: Some("src/c.rs".into()),
                line,
            });
        }
        let result = impact_many(
            &graph,
            ["src/a.rs::run_a".to_string(), "src/b.rs::run_b".to_string()].as_slice(),
            DEFAULT_IMPACT_RELATIONS,
            &QueryOptions::default(),
        );
        assert_eq!(result.targets.len(), 2);
        // 两个调用点(helper 各调一次),同一个符号。
        assert_eq!(
            result.sites.len(),
            2,
            "调用点按位置去重: {:?}",
            result.sites
        );
        assert!(
            result
                .sites
                .iter()
                .all(|site| site.id == "src/c.rs::helper")
        );
        // 文件计数按**节点**去重:两个目标共用的调用方只算一个受影响符号。
        let file = result
            .files
            .iter()
            .find(|file| file.file == "src/c.rs")
            .expect("受影响文件要包含 helper 所在文件");
        assert_eq!(file.sites, 1, "同一符号只算一次: {:?}", result.files);
    }

    #[test]
    fn code_map_groups_by_crate() {
        let mut graph = sample();
        graph.add_node(node(
            "crates/foo/src/lib.rs::Foo::new",
            "new",
            NodeKind::Method,
            "crates/foo/src/lib.rs",
            10,
        ));
        let map = code_map(&graph, 1_200);
        assert!(map.groups.iter().any(|group| group.path == "crates/foo"));
        assert!(map.groups.iter().any(|group| group.path == "src"));
        assert!(map.render().contains("Code map"));
    }

    #[test]
    fn import_cycles_finds_scc() {
        let mut graph = Graph::new();
        for file in ["src/a.rs", "src/b.rs", "src/c.rs"] {
            graph.add_node(Node::file(file));
        }
        graph.add_edge(edge("file:src/a.rs", "file:src/b.rs", Relation::Imports, 1));
        graph.add_edge(edge("file:src/b.rs", "file:src/a.rs", Relation::Imports, 1));
        graph.add_edge(edge("file:src/b.rs", "file:src/c.rs", Relation::Imports, 1));
        let cycles = import_cycles(&graph, 10);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].files, vec!["src/a.rs", "src/b.rs"]);
    }

    #[test]
    fn trace_paths_handles_cycles_and_budget() {
        let mut graph = Graph::new();
        for id in ["a", "b", "c", "d", "isolated"] {
            graph.add_node(node(id, id, NodeKind::Function, "src/lib.rs", 1));
        }
        for (src, dst, line) in [
            ("a", "b", 2),
            ("b", "d", 3),
            ("a", "c", 4),
            ("c", "d", 5),
            ("a", "d", 6),
            ("b", "a", 7),
        ] {
            graph.add_edge(edge(src, dst, Relation::Calls, line));
        }
        graph.add_edge(edge("a", "d", Relation::Calls, 60));
        let options = QueryOptions {
            depth: 4,
            limit: 10,
            max_visited: 5_000,
        };
        let traced = trace_paths(
            &graph,
            &"a".to_string(),
            &"d".to_string(),
            &[Relation::Calls],
            &options,
        );
        let rendered: Vec<String> = traced.paths.iter().map(|path| path.join(">")).collect();
        assert_eq!(rendered, vec!["a>d", "a>b>d", "a>c>d"]);
        assert!(traced.reachable);
        assert!(!traced.truncated);
        let direct = traced
            .edges
            .iter()
            .find(|edge| edge.src == "a" && edge.dst == "d")
            .expect("直接边应保留");
        assert_eq!(direct.file.as_deref(), Some("src/lib.rs"));
        assert_eq!(direct.line, 6);
        assert_eq!(direct.confidence, Confidence::Extracted);
        let direct_lines: Vec<u32> = traced
            .edges
            .iter()
            .filter(|edge| edge.src == "a" && edge.dst == "d")
            .map(|edge| edge.line)
            .collect();
        assert_eq!(direct_lines, vec![6, 60], "路径去重不能丢并行调用证据");

        let unreachable = trace_paths(
            &graph,
            &"a".to_string(),
            &"isolated".to_string(),
            &[Relation::Calls],
            &options,
        );
        assert!(unreachable.paths.is_empty());
        assert!(!unreachable.reachable);
        assert!(!unreachable.truncated);

        let limited = trace_paths(
            &graph,
            &"a".to_string(),
            &"d".to_string(),
            &[Relation::Calls],
            &QueryOptions {
                limit: 1,
                ..options
            },
        );
        assert_eq!(limited.paths.len(), 1);
        assert!(limited.truncated);

        for index in 0..120 {
            let id = format!("middle{index:03}");
            graph.add_node(node(&id, &id, NodeKind::Function, "src/lib.rs", 10));
            graph.add_edge(edge("a", &id, Relation::Calls, 20));
            graph.add_edge(edge(&id, "d", Relation::Calls, 21));
        }
        let budgeted = trace_paths(
            &graph,
            &"a".to_string(),
            &"d".to_string(),
            &[Relation::Calls],
            &QueryOptions {
                max_visited: 1,
                ..options
            },
        );
        assert!(budgeted.truncated, "访问预算必须能截断分支爆炸");
    }

    #[test]
    fn trace_paths_zero_depth_finds_paths_beyond_four_hops() {
        let mut graph = Graph::new();
        for index in 0..=6 {
            let id = format!("n{index}");
            graph.add_node(node(
                &id,
                &id,
                NodeKind::Function,
                "src/chain.rs",
                index + 1,
            ));
        }
        for index in 0..6 {
            graph.add_edge(edge(
                &format!("n{index}"),
                &format!("n{}", index + 1),
                Relation::Calls,
                index + 10,
            ));
        }
        let unlimited = trace_paths(
            &graph,
            &"n0".to_string(),
            &"n6".to_string(),
            &[Relation::Calls],
            &QueryOptions {
                depth: 0,
                ..QueryOptions::default()
            },
        );
        assert!(unlimited.reachable);
        assert!(!unlimited.truncated);
        assert_eq!(unlimited.paths[0].len(), 7, "6 跳路径应包含 7 个节点");

        let bounded = trace_paths(
            &graph,
            &"n0".to_string(),
            &"n6".to_string(),
            &[Relation::Calls],
            &QueryOptions {
                depth: 4,
                ..QueryOptions::default()
            },
        );
        assert!(!bounded.reachable, "显式正整数深度仍保留原有上限语义");
    }

    #[test]
    fn symbol_context_disambiguates_same_label() {
        let mut graph = Graph::new();
        for (file, scope) in [("src/agent.rs", "Agent"), ("src/store.rs", "Store")] {
            graph.add_node(Node::file(file));
            let scope_id = format!("{file}::{scope}");
            let method_id = format!("{scope_id}::new");
            graph.add_node(node(&scope_id, scope, NodeKind::Struct, file, 1));
            graph.add_node(node(&method_id, "new", NodeKind::Method, file, 2));
            graph.add_edge(edge(
                &format!("file:{file}"),
                &scope_id,
                Relation::Contains,
                1,
            ));
            graph.add_edge(edge(&scope_id, &method_id, Relation::Contains, 2));
        }
        graph.add_edge(edge(
            "src/agent.rs::Agent::new",
            "src/store.rs::Store::new",
            Relation::Calls,
            3,
        ));

        let agent = symbol_context(
            &graph,
            &"src/agent.rs::Agent::new".to_string(),
            0,
            1,
            &QueryOptions::default(),
        );
        let agent_focus = agent
            .nodes
            .iter()
            .find(|node| node.id == "src/agent.rs::Agent::new")
            .expect("Agent::new 焦点");
        assert_eq!(agent_focus.parent_scope.as_deref(), Some("Agent"));
        assert_eq!(agent_focus.file, "src/agent.rs");
        assert!(agent.nodes.iter().any(|node| {
            node.id == "src/store.rs::Store::new" && node.side == ContextSide::Outbound
        }));
        assert_eq!(agent.edges[0].file.as_deref(), Some("src/lib.rs"));
        assert_eq!(agent.edges[0].line, 3);

        let store = symbol_context(
            &graph,
            &"src/store.rs::Store::new".to_string(),
            1,
            0,
            &QueryOptions::default(),
        );
        let store_focus = store
            .nodes
            .iter()
            .find(|node| node.side == ContextSide::Focus)
            .expect("Store::new 焦点");
        assert_eq!(store_focus.parent_scope.as_deref(), Some("Store"));
        assert_eq!(store_focus.file, "src/store.rs");
        assert_eq!(store_focus.in_degree, 2);
        assert!(store.nodes.iter().any(|node| {
            node.id == "src/agent.rs::Agent::new" && node.side == ContextSide::Inbound
        }));
    }

    #[test]
    fn symbol_impact_excludes_unrelated_file_importers_and_prioritizes_production() {
        let mut graph = Graph::new();
        for file in [
            "src/query.rs",
            "src/view.rs",
            "src/caller.rs",
            "src/query_test.rs",
        ] {
            graph.add_node(Node::file(file));
        }
        graph.add_node(node(
            "src/query.rs::resolve",
            "resolve",
            NodeKind::Function,
            "src/query.rs",
            10,
        ));
        graph.add_node(node(
            "src/query.rs::other_helper",
            "other_helper",
            NodeKind::Function,
            "src/query.rs",
            20,
        ));
        graph.add_node(node(
            "src/caller.rs::use_resolve",
            "use_resolve",
            NodeKind::Function,
            "src/caller.rs",
            5,
        ));
        graph.add_node(node(
            "src/query_test.rs::test_resolve",
            "test_resolve",
            NodeKind::Function,
            "src/query_test.rs",
            5,
        ));
        graph.add_node(node(
            "src/query.rs::tests::resolve",
            "resolve",
            NodeKind::Function,
            "src/query.rs",
            40,
        ));
        graph.add_edge(edge(
            "file:src/query.rs",
            "src/query.rs::resolve",
            Relation::Contains,
            10,
        ));
        // `view.rs` 仅导入 `query.rs`，并未调用 `resolve`。
        graph.add_edge(edge(
            "file:src/view.rs",
            "file:src/query.rs",
            Relation::Imports,
            1,
        ));
        graph.add_edge(edge(
            "src/caller.rs::use_resolve",
            "src/query.rs::resolve",
            Relation::Calls,
            6,
        ));
        graph.add_edge(edge(
            "src/query_test.rs::test_resolve",
            "src/query.rs::resolve",
            Relation::Calls,
            6,
        ));

        let sym_impact = impact(
            &graph,
            &"src/query.rs::resolve".to_string(),
            DEFAULT_IMPACT_RELATIONS,
            &QueryOptions {
                depth: 2,
                limit: 1,
                ..Default::default()
            },
        );
        assert!(
            !sym_impact.files.iter().any(|f| f.file == "src/view.rs"),
            "符号 impact 不应沿 contains 误伤仅导入同文件的 view.rs: {:?}",
            sym_impact.files
        );
        assert_eq!(sym_impact.sites.len(), 1);
        assert_eq!(
            sym_impact.sites[0].id, "src/caller.rs::use_resolve",
            "limit=1 时生产代码应优先于测试代码"
        );
        assert!(sym_impact.truncated);

        // 文件级 impact 应同时涵盖导入文件（且 sites 非空）与内部符号调用者。
        let file_impact = impact(
            &graph,
            &"file:src/query.rs".to_string(),
            DEFAULT_IMPACT_RELATIONS,
            &QueryOptions {
                depth: 1,
                limit: 20,
                ..Default::default()
            },
        );
        assert!(file_impact.files.iter().any(|f| f.file == "src/view.rs"));
        assert!(
            file_impact
                .sites
                .iter()
                .any(|s| s.id == "file:src/view.rs" && s.relation == Relation::Imports),
            "文件导入命中应进入 sites: {:?}",
            file_impact.sites
        );
        assert!(
            file_impact
                .sites
                .iter()
                .any(|s| s.id == "src/caller.rs::use_resolve"),
            "文件内符号调用者也应命中"
        );

        // search 同样把生产符号排在同名测试符号前面。
        let hits = search(
            &graph,
            &SymbolQuery {
                text: "resolve".into(),
                kind: None,
                limit: 10,
            },
        );
        assert_eq!(hits[0].id, "src/query.rs::resolve");
        assert!(hits[0].score > hits[1].score);
    }

    #[test]
    fn impact_walks_from_field_type_to_aggregate() {
        let mut graph = Graph::new();
        graph.add_node(node(
            "src/lib.rs::Order",
            "Order",
            NodeKind::Struct,
            "src/lib.rs",
            1,
        ));
        graph.add_node(node(
            "src/lib.rs::Item",
            "Item",
            NodeKind::Struct,
            "src/lib.rs",
            5,
        ));
        graph.add_edge(edge(
            "src/lib.rs::Order",
            "src/lib.rs::Item",
            Relation::HasField,
            2,
        ));
        let result = impact(
            &graph,
            &"src/lib.rs::Item".to_string(),
            DEFAULT_IMPACT_RELATIONS,
            &QueryOptions::default(),
        );
        assert!(
            result.sites.iter().any(|site| {
                site.id == "src/lib.rs::Order" && site.relation == Relation::HasField
            })
        );
    }

    #[test]
    fn impact_crosses_from_handler_back_to_client_and_table_owners() {
        // Client --calls_endpoint--> Endpoint --handled_by--> Handler
        //   \-- 反向影响面必须沿这条链一路回到前端调用处。
        let mut graph = Graph::new();
        for file in [
            "web/src/api/client.ts",
            "crates/server/src/api.rs",
            "src/repo.rs",
        ] {
            graph.add_node(Node::file(file));
        }
        graph.add_node(node(
            "web/src/api/client.ts::arch",
            "arch",
            NodeKind::Function,
            "web/src/api/client.ts",
            12,
        ));
        graph.add_node(node(
            "crates/server/src/api.rs::Bridge::arch",
            "arch",
            NodeKind::Method,
            "crates/server/src/api.rs",
            120,
        ));
        graph.add_node(Node {
            id: "endpoint:http:GET:/api/view/arch".into(),
            label: "GET /api/view/arch".into(),
            kind: NodeKind::ApiEndpoint,
            file: "crates/server/src/api.rs".into(),
            line: 40,
            end_line: 40,
            signature: None,
            language: None,
            doc: None,
            deprecated: false,
        });
        graph.add_node(Node {
            id: "table:orders".into(),
            label: "orders".into(),
            kind: NodeKind::DbTable,
            file: "db/schema.sql".into(),
            line: 3,
            end_line: 3,
            signature: None,
            language: None,
            doc: None,
            deprecated: false,
        });
        graph.add_node(node(
            "src/repo.rs::load",
            "load",
            NodeKind::Function,
            "src/repo.rs",
            8,
        ));
        graph.add_edge(edge(
            "web/src/api/client.ts::arch",
            "endpoint:http:GET:/api/view/arch",
            Relation::CallsEndpoint,
            12,
        ));
        graph.add_edge(edge(
            "endpoint:http:GET:/api/view/arch",
            "crates/server/src/api.rs::Bridge::arch",
            Relation::HandledBy,
            41,
        ));
        graph.add_edge(edge(
            "crates/server/src/api.rs::Bridge::arch",
            "src/repo.rs::load",
            Relation::Calls,
            130,
        ));
        graph.add_edge(edge(
            "src/repo.rs::load",
            "table:orders",
            Relation::ReadsTable,
            9,
        ));

        let options = QueryOptions {
            depth: 4,
            limit: 100,
            ..Default::default()
        };
        let handler = impact(
            &graph,
            &"crates/server/src/api.rs::Bridge::arch".to_string(),
            DEFAULT_IMPACT_RELATIONS,
            &options,
        );
        let files: Vec<&str> = handler
            .files
            .iter()
            .map(|file| file.file.as_str())
            .collect();
        assert!(
            files.contains(&"web/src/api/client.ts"),
            "改后端接口必须能反向波及前端调用处: {files:?}"
        );

        let table = impact(
            &graph,
            &"table:orders".to_string(),
            DEFAULT_IMPACT_RELATIONS,
            &options,
        );
        let table_files: Vec<&str> = table.files.iter().map(|file| file.file.as_str()).collect();
        assert!(
            table_files.contains(&"src/repo.rs"),
            "改表必须波及读写方: {table_files:?}"
        );
    }

    #[test]
    fn event_relations_penetrate_impact_and_trace_across_languages() {
        let mut graph = Graph::new();
        graph.add_node(node(
            "src/publish.rs::send",
            "send",
            NodeKind::Function,
            "src/publish.rs",
            10,
        ));
        graph.add_node(node(
            "web/consume.ts::handle",
            "handle",
            NodeKind::Function,
            "web/consume.ts",
            20,
        ));
        graph.add_node(Node {
            id: "event:kafka:order.created".into(),
            label: "kafka:order.created".into(),
            kind: NodeKind::EventChannel,
            file: "docs/asyncapi.json".into(),
            line: 4,
            end_line: 4,
            signature: Some("publish".into()),
            language: None,
            doc: None,
            deprecated: false,
        });
        graph.add_edge(edge(
            "src/publish.rs::send",
            "event:kafka:order.created",
            Relation::PublishesEvent,
            12,
        ));
        graph.add_edge(edge(
            "event:kafka:order.created",
            "web/consume.ts::handle",
            Relation::SubscribesEvent,
            22,
        ));

        // 反向波及:改消费者 → 沿订阅边回到通道 → 再沿发布边回到发布方。
        let impact = impact_many(
            &graph,
            &["web/consume.ts::handle".to_string()],
            DEFAULT_IMPACT_RELATIONS,
            &QueryOptions {
                depth: 3,
                limit: 20,
                ..QueryOptions::default()
            },
        );
        let files: Vec<&str> = impact.files.iter().map(|file| file.file.as_str()).collect();
        assert!(files.contains(&"src/publish.rs"), "{impact:#?}");
        assert!(
            impact
                .sites
                .iter()
                .any(|site| site.id == "src/publish.rs::send")
        );

        // 正向路径:发布方 → 通道 → 跨语言消费者。
        let paths = trace_paths(
            &graph,
            &"src/publish.rs::send".to_string(),
            &"web/consume.ts::handle".to_string(),
            DEFAULT_IMPACT_RELATIONS,
            &QueryOptions {
                depth: 3,
                limit: 10,
                ..QueryOptions::default()
            },
        );
        assert!(paths.reachable, "{paths:#?}");
        assert!(
            paths
                .paths
                .iter()
                .flatten()
                .any(|id| id == "event:kafka:order.created"),
            "{paths:#?}"
        );
    }
}
