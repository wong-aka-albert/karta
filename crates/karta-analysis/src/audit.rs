//! 图审计:把边拿回源码核对,给出可重复的精度指标。
//!
//! 本文件包含:
//! - [`AuditOptions`] —核对哪些关系、抽样上限、行文本容差;
//! - [`EdgeEvidence`] —一条边的身份证据(抽取事实 / 唯一名 / 限定路径 / 导入);
//! - [`AuditCounts`]/[`AuditIssue`]/[`AuditReport`] —计数、问题清单与汇总;
//! - [`audit`] —遍历边、读源码、给结论。
//!
//! 两个指标,口径分开写清楚:
//! - **位置精度**:边的 `file:line` 附近真的出现了目标名(对着源码核对,与解析器
//!   实现无关,是独立真值);
//! - **身份可解释率**:`INFERRED` 边必须能用"名字全图唯一 / 调用点写了限定路径 /
//!   调用方 import 了目标文件"之一解释;解释不了就是链接阶段越权猜了。
//!
//! 本模块只读源码,不改图、不打印(输出由 CLI 负责)。

use std::collections::BTreeMap;
#[cfg(feature = "fs")]
use std::collections::HashMap;
#[cfg(feature = "fs")]
use std::fs;
#[cfg(feature = "fs")]
use std::path::Path;

use karta_model::graph::Relation;
#[cfg(feature = "fs")]
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeKind};
use serde::{Deserialize, Serialize};

/// 审计选项。
#[derive(Debug, Clone)]
pub struct AuditOptions {
    /// 核对哪些关系。
    pub relations: Vec<Relation>,
    /// 最多核对多少条边;0 = 全部。
    pub max_edges: usize,
    /// 行文本容差:调用可能换行,允许从记录行往下多看几行。
    pub line_window: u32,
}

impl Default for AuditOptions {
    fn default() -> Self {
        Self {
            relations: vec![
                Relation::Calls,
                Relation::References,
                Relation::HasField,
                Relation::Implements,
                Relation::Inherits,
                // 跨边界关系同样逐条回源码核对:少了它们,契约漂移与表读写会变成
                // 无人核实的"看起来对"。
                Relation::CallsEndpoint,
                Relation::HandledBy,
                Relation::ReadsTable,
                Relation::WritesTable,
                Relation::ForeignKey,
                Relation::PublishesEvent,
                Relation::SubscribesEvent,
            ],
            max_edges: 0,
            line_window: 2,
        }
    }
}

/// 一条边的身份证据。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeEvidence {
    /// AST 直接看到(同文件事实),不需要额外证据。
    Extracted,
    /// 目标名在全图唯一。
    UniqueName,
    /// 调用点写了限定路径(`Type::name` / `mod::name`)。
    Qualified,
    /// 调用方文件 import 了目标文件。
    Imported,
    /// 以上都不成立:链接阶段越权了。
    Unexplained,
}

impl EdgeEvidence {
    /// 展示短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Extracted => "extracted",
            Self::UniqueName => "unique_name",
            Self::Qualified => "qualified",
            Self::Imported => "imported",
            Self::Unexplained => "unexplained",
        }
    }
}

/// 按"能不能当目标"分桶的名字计数。
#[cfg(feature = "fs")]
struct LabelCounts<'a> {
    /// 自由函数(链接阶段对无限定调用只认这一种)。
    functions: HashMap<(&'a str, &'a str), usize>,
    /// 调用目标(function + method,限定调用才可能是 method)。
    calls: HashMap<(&'a str, &'a str), usize>,
    /// 引用目标(类型类)。
    types: HashMap<(&'a str, &'a str), usize>,
    /// 实现/继承目标(只有 trait 能当)。
    traits: HashMap<(&'a str, &'a str), usize>,
}

/// 分组计数。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditCounts {
    /// 核对了多少条。
    pub checked: usize,
    /// 位置对上了多少条。
    pub located: usize,
    /// 身份解释得通多少条。
    pub explained: usize,
}

/// 一条没通过核对的边(最多保留前 [`MAX_ISSUES`] 条)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditIssue {
    /// 边起点。
    pub src: String,
    /// 边终点。
    pub dst: String,
    /// 关系。
    pub relation: Relation,
    /// 记录的文件。
    pub file: String,
    /// 记录的行。
    pub line: u32,
    /// 失败原因。
    pub reason: String,
}

/// 报告里最多保留多少条问题。
pub const MAX_ISSUES: usize = 50;

/// 审计报告。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditReport {
    /// 核对的边数。
    pub checked: usize,
    /// 位置对上的边数。
    pub located: usize,
    /// 身份解释得通的边数。
    pub explained: usize,
    /// 按关系分组的计数。
    pub by_relation: BTreeMap<String, AuditCounts>,
    /// 按证据分组的计数。
    pub by_evidence: BTreeMap<String, usize>,
    /// 问题清单(截断到 [`MAX_ISSUES`])。
    pub issues: Vec<AuditIssue>,
    /// 读不到源码的文件。
    pub unreadable: Vec<String>,
}

impl AuditReport {
    /// 位置精度:0 条边时按 1.0 处理(空图不该被判失败)。
    pub fn location_precision(&self) -> f64 {
        ratio(self.located, self.checked)
    }

    /// 身份可解释率。
    pub fn explained_ratio(&self) -> f64 {
        ratio(self.explained, self.checked)
    }
}

fn ratio(part: usize, total: usize) -> f64 {
    if total == 0 {
        1.0
    } else {
        part as f64 / total as f64
    }
}

/// 审计一张图。
#[cfg(feature = "fs")]
pub fn audit(graph: &Graph, root: &Path, options: &AuditOptions) -> AuditReport {
    let mut report = AuditReport::default();

    // 名字唯一性要按"能不能当这个关系的目标"来数:调用只可能落到 function/method,
    // 引用只可能落到类型。否则一个叫 `send` 的方法会让所有同名函数调用被误判为不可解释。
    // 计数按 (语言, 名字) 分桶:链接阶段本来就做语言隔离(Rust 的 `size` 不会连到
    // 打包 JS 里同名的 `size`),审计口径必须一致,否则合法边会被误判成"无法解释"。
    let mut function_labels: HashMap<(&str, &str), usize> = HashMap::new();
    let mut trait_labels: HashMap<(&str, &str), usize> = HashMap::new();
    let mut call_labels: HashMap<(&str, &str), usize> = HashMap::new();
    let mut type_labels: HashMap<(&str, &str), usize> = HashMap::new();
    for node in graph.nodes() {
        let key = (node.language.as_deref().unwrap_or(""), node.label.as_str());
        match node.kind {
            NodeKind::Function | NodeKind::Method => {
                *call_labels.entry(key).or_default() += 1;
                if node.kind == NodeKind::Function {
                    *function_labels.entry(key).or_default() += 1;
                }
            }
            NodeKind::Trait => {
                *trait_labels.entry(key).or_default() += 1;
                *type_labels.entry(key).or_default() += 1;
            }
            NodeKind::Struct
            | NodeKind::Enum
            | NodeKind::TypeAlias
            | NodeKind::Module
            | NodeKind::Const
            | NodeKind::Static
            | NodeKind::Macro => {
                *type_labels.entry(key).or_default() += 1;
            }
            _ => {}
        }
    }
    let label_counts = LabelCounts {
        functions: function_labels,
        calls: call_labels,
        types: type_labels,
        traits: trait_labels,
    };
    // 与链接器共用直接导入 + 有界门面重导出闭包，审计不能再只认第一层 import。
    let mut import_sites: Vec<&str> = graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == Relation::Imports)
        .filter_map(|edge| edge.file.as_deref())
        .collect();
    import_sites.sort_unstable();
    import_sites.dedup();
    let imports: HashMap<&str, karta_index::link::Imported<'_>> = import_sites
        .into_iter()
        .map(|file| (file, karta_index::link::imported_files(graph, file)))
        .collect();

    let mut contents: HashMap<&str, Option<Vec<String>>> = HashMap::new();
    let mut budget = if options.max_edges == 0 {
        usize::MAX
    } else {
        options.max_edges
    };

    for edge in graph.edges() {
        if budget == 0 {
            break;
        }
        if !options.relations.contains(&edge.relation) {
            continue;
        }
        let Some(file) = edge.file.as_deref() else {
            continue;
        };
        let lines = contents
            .entry(file)
            .or_insert_with(|| read_lines(root, file));
        let Some(lines) = lines else {
            if !report.unreadable.iter().any(|seen| seen == file) {
                report.unreadable.push(file.to_string());
            }
            continue;
        };

        budget -= 1;
        report.checked += 1;
        let located = locate(graph, edge, lines, options.line_window);
        let evidence = evidence(graph, &label_counts, &imports, edge, lines);
        let counts = report
            .by_relation
            .entry(edge.relation.as_str().to_string())
            .or_default();
        counts.checked += 1;
        if located {
            report.located += 1;
            counts.located += 1;
        }
        if evidence != EdgeEvidence::Unexplained {
            report.explained += 1;
            counts.explained += 1;
        }
        *report
            .by_evidence
            .entry(evidence.as_str().to_string())
            .or_default() += 1;

        if (!located || evidence == EdgeEvidence::Unexplained) && report.issues.len() < MAX_ISSUES {
            let reason = if !located {
                format!("{}:{} 附近没有出现目标名", file, edge.line)
            } else {
                "目标身份无法用唯一名/限定路径/导入解释".to_string()
            };
            report.issues.push(AuditIssue {
                src: edge.src.clone(),
                dst: edge.dst.clone(),
                relation: edge.relation,
                file: file.to_string(),
                line: edge.line,
                reason,
            });
        }
    }

    report
}

/// 记录行附近是否真的出现了目标名。
///
/// 普通符号按 `dst.label` 原串匹配;规范中间节点(`api_endpoint`/`db_table`)另有一套
/// 保守口径:端点核对**静态路径前缀**(源码里可能写成 `/api/users/${id}`,归一化后
/// 是 `/api/users/{param}`),表名忽略大小写与 SQL 引号按整词核对
/// (`FROM "Users"` 要能对上 `table:users`,但 `users_archive` 不能)。
#[cfg(feature = "fs")]
fn locate(graph: &Graph, edge: &Edge, lines: &[String], line_window: u32) -> bool {
    let Some(dst) = graph.node(&edge.dst) else {
        return false;
    };
    if edge.line == 0 {
        return false;
    }
    let start = edge.line as usize;
    let end = (start + line_window as usize).min(lines.len());
    let window = || {
        (start..=end)
            .filter_map(|line| lines.get(line - 1))
            .map(String::as_str)
    };
    match dst.kind {
        NodeKind::ApiEndpoint => window().any(|text| endpoint_matches(dst, text)),
        NodeKind::DbTable => window().any(|text| table_matches(dst, text)),
        // 事件通道:发布边 dst 是通道,订阅边 src 才是通道,两边要核对的都是 topic。
        NodeKind::EventChannel => window().any(|text| event_matches(dst, text, lines)),
        // 通配重导出没有单一目标符号可指；证据是声明行里出现了被转发的模块名
        // （`pub use date::*` 对 `date.rs`），不能拿带扩展名的文件展示名做字面匹配。
        NodeKind::File => {
            let name = file_module_name(&dst.file);
            !name.is_empty() && window().any(|text| text.contains(name))
        }
        _ => {
            if edge.relation == Relation::SubscribesEvent
                && let Some(channel) = graph.node(&edge.src)
                && channel.kind == NodeKind::EventChannel
            {
                return window().any(|text| event_matches(channel, text, lines));
            }
            window().any(|text| text.contains(dst.label.as_str()))
        }
    }
}

/// 文件目标的模块名：`src/date.rs` → `date`，`src/date/mod.rs` → `date`。
fn file_module_name(file: &str) -> &str {
    let mut parts = file
        .strip_suffix(".rs")
        .unwrap_or(file)
        .rsplit('/')
        .filter(|part| !part.is_empty());
    let last = parts.next().unwrap_or("");
    if last == "mod" {
        parts.next().unwrap_or("")
    } else {
        last
    }
}

/// 事件通道与源码行的保守匹配。
///
/// 调用行通常写 topic 字面量(`send("order.created")`),但同文件顶层常量会先被折叠
/// 成字面量值(`const ORDER_TOPIC: &str = "order.created"` → `.send(ORDER_TOPIC)`),
/// 此时调用行只剩常量名。核对口径因此是二选一:
/// 1. 行内直接出现 topic;或
/// 2. 行内某个标识符,在**同文件**里有一行同时写了该标识符与等值字面量。
///
/// 跨文件常量、函数参数、环境变量一律核不出来——那类边本来也不该被折叠物化。
#[cfg(feature = "fs")]
fn event_matches(channel: &Node, text: &str, lines: &[String]) -> bool {
    let Some(topic) = karta_index::extract::event_topic_from_id(&channel.id) else {
        return false;
    };
    if text.to_ascii_lowercase().contains(topic) {
        return true;
    }
    identifiers(text).any(|identifier| {
        lines.iter().any(|declaration| {
            contains_word(declaration, identifier)
                && quoted_literals(declaration).any(|literal| literal.eq_ignore_ascii_case(topic))
        })
    })
}

/// 源码行里的标识符(≥3 字符且含字母,过滤掉数字与单字符噪声)。
#[cfg(feature = "fs")]
fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| word.len() >= 3 && word.chars().any(|c| c.is_ascii_alphabetic()))
}

/// 整词匹配:前后不能紧邻标识符字符,避免 `ORDER_TOPIC` 命中 `XORDER_TOPIC`。
#[cfg(feature = "fs")]
fn contains_word(text: &str, word: &str) -> bool {
    let mut start = 0usize;
    while let Some(offset) = text[start..].find(word) {
        let at = start + offset;
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        if boundary(before) && boundary(after) {
            return true;
        }
        start = at + word.len();
    }
    false
}

/// 行内所有字符串字面量的内容(引号不配对时丢弃尾部)。
#[cfg(feature = "fs")]
fn quoted_literals(text: &str) -> impl Iterator<Item = &str> {
    let mut literals = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find(['"', '\'', '`']) {
        let quote = rest.as_bytes()[open] as char;
        let after = &rest[open + 1..];
        let Some(close) = after.find(quote) else {
            break;
        };
        literals.push(&after[..close]);
        rest = &after[close + 1..];
    }
    literals.into_iter()
}

/// 端点节点与源码行的保守匹配。
///
/// 口径按协议分派:
/// - HTTP:核对静态路径前缀(`/api/view/arch`),前缀不可用时退到最后一段静态路径;
/// - RPC:核对方法名(`pkg.Svc/Method` → `Method`);
/// - MCP:核对工具名。
///
/// 全部参数化(`{param}`)的路径没有可核对内容,直接判失败——宁可报问题也不放宽。
#[cfg(feature = "fs")]
fn endpoint_matches(node: &Node, text: &str) -> bool {
    let label = node.label.as_str();
    if let Some((_method, path)) = label.split_once(' ') {
        // 行里通常只写路径;带参数的路径要按静态前缀核对。
        // 路径本身太短(只有 `/`)时不做整路径匹配,否则任意含斜杠的行都会命中。
        if path.len() >= 2 && contains_path_prefix(text, path) {
            return true;
        }
        let static_prefix = path.split('{').next().unwrap_or(path).trim_end_matches('/');
        if static_prefix.len() >= 2 && contains_path_prefix(text, static_prefix) {
            return true;
        }
        // 嵌套路由的注册行可能只写尾段(`.nest("/api/view", route("/arch"))`),
        // 所以允许退到最后一个静态段,但必须整段命中(`/api/usersX` 不含 `users`)。
        return path
            .split('/')
            .rfind(|segment| !segment.is_empty() && !segment.starts_with('{'))
            .is_some_and(|segment| segment.len() >= 2 && contains_segment(text, segment));
    }
    if let Some(rpc) = label.rsplit('/').next()
        && rpc.len() >= 2
        && contains_segment(text, rpc)
    {
        return true;
    }
    contains_segment(text, label)
}

/// 路径片段里算作"同一个词"的字符(前后紧邻这些字符说明只是更长标识符的一部分)。
#[cfg(feature = "fs")]
fn is_segment_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// 路径前缀匹配:前缀后面必须是路径边界,避免 `/api/users` 命中 `/api/usersX`。
#[cfg(feature = "fs")]
fn contains_path_prefix(text: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return false;
    }
    let mut start = 0usize;
    while let Some(offset) = text[start..].find(prefix) {
        let at = start + offset;
        let after = text[at + prefix.len()..].chars().next();
        if after.is_none_or(|c| !is_segment_char(c)) {
            return true;
        }
        start = at + prefix.len();
    }
    false
}

/// 整段匹配:`/arch` 里能命中 `arch`,但 `users_archive`/`usersX` 里不能命中 `users`。
#[cfg(feature = "fs")]
fn contains_segment(text: &str, segment: &str) -> bool {
    if segment.is_empty() {
        return false;
    }
    let mut start = 0usize;
    while let Some(offset) = text[start..].find(segment) {
        let at = start + offset;
        let before = text[..at].chars().next_back();
        let after = text[at + segment.len()..].chars().next();
        let bounded = |c: Option<char>| c.is_none_or(|c| !is_segment_char(c));
        if bounded(before) && bounded(after) {
            return true;
        }
        start = at + segment.len();
    }
    false
}

/// 表名匹配:忽略大小写与 `"`/`` ` ``/`[]` 引号,按整词核对。
#[cfg(feature = "fs")]
fn table_matches(node: &Node, text: &str) -> bool {
    let name = node.label.to_ascii_lowercase();
    if name.is_empty() {
        return false;
    }
    let haystack = text.to_ascii_lowercase();
    let mut start = 0usize;
    while let Some(offset) = haystack[start..].find(name.as_str()) {
        let at = start + offset;
        let before = haystack[..at].chars().next_back();
        let after = haystack[at + name.len()..].chars().next();
        let boundary = |c: Option<char>| {
            c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        };
        if boundary(before) && boundary(after) {
            return true;
        }
        start = at + name.len();
    }
    false
}

/// 身份证据:抽取事实 → 唯一名 → 限定路径 → 导入。
#[cfg(feature = "fs")]
fn evidence<'a>(
    graph: &Graph,
    label_counts: &LabelCounts<'a>,
    imports: &HashMap<&'a str, karta_index::link::Imported<'a>>,
    edge: &Edge,
    lines: &[String],
) -> EdgeEvidence {
    if edge.confidence == Confidence::Extracted {
        return EdgeEvidence::Extracted;
    }
    let Some(dst) = graph.node(&edge.dst) else {
        return EdgeEvidence::Unexplained;
    };
    // 规范中间节点(端点/表)按完整 ID 精确汇合,同一 ID 只有一个节点:身份天然唯一,
    // 不需要靠"同名候选数"解释,也不受语言隔离影响。
    if dst.kind.is_canonical() {
        return EdgeEvidence::UniqueName;
    }
    let source_language = graph
        .node(&edge.src)
        .and_then(|node| node.language.as_deref());
    // 唯一性口径必须与链接阶段一致:
    // - 起点有语言时按 (语言, 名字) 分桶(链接阶段做语言隔离);
    // - 起点是语言无关的规范中间节点(或外部导入的无语言节点)时,链接阶段不做隔离,
    //   所以这里要跨语言数同名,否则合法的 `handled_by` 会被判成"无法解释"。
    let counts = |map: &HashMap<(&str, &str), usize>| match source_language {
        Some(language) => map
            .get(&(language, dst.label.as_str()))
            .copied()
            .unwrap_or(0),
        None => map
            .iter()
            .filter(|((_, label), _)| *label == dst.label.as_str())
            .map(|(_, count)| *count)
            .sum(),
    };
    let unique = match edge.relation {
        // 和链接阶段同一口径:无限定调用只可能是自由函数,限定调用才可能是方法。
        // 实现/继承只可能落到 trait:别被同名的 struct/enum 拖累。
        Relation::Implements | Relation::Inherits => counts(&label_counts.traits) == 1,
        // 处理方就是函数/方法:和普通调用同一套身份证据。
        Relation::Calls | Relation::HandledBy => {
            counts(&label_counts.functions) == 1 || counts(&label_counts.calls) == 1
        }
        // 跨端关系落到规范节点的边已在上面按 ID 精确返回;能走到这里说明目标不是
        // 规范节点(异常数据),不按名字给证据。
        Relation::CallsEndpoint
        | Relation::ReadsTable
        | Relation::WritesTable
        | Relation::ForeignKey => false,
        _ => counts(&label_counts.types) == 1,
    };
    if unique {
        return EdgeEvidence::UniqueName;
    }
    // 作用域尾段(`Agent::run` 里的 `Agent`)出现在调用行上 → 调用点写了限定路径。
    if let Some(scope) = scope_tail(&dst.id, &dst.file)
        && local_line(edge, lines).is_some_and(|text| text.contains(scope))
    {
        return EdgeEvidence::Qualified;
    }
    if local_line(edge, lines).is_some_and(|text| qualified_name(text, &dst.label)) {
        return EdgeEvidence::Qualified;
    }
    if let Some(file) = edge.file.as_deref() {
        if imports
            .get(file)
            .is_some_and(|targets| targets.reaches(&dst.file))
        {
            return EdgeEvidence::Imported;
        }
        // 同包(Go/Java 同目录)或同 crate(Rust):链接阶段也是这么收窄的。
        let caller_language = graph
            .nodes()
            .filter(|node| node.file == file)
            .find_map(|node| node.language.as_deref());
        if karta_model::graph::same_scope(file, &dst.file, caller_language, dst.language.as_deref())
        {
            return EdgeEvidence::Imported;
        }
    }
    EdgeEvidence::Unexplained
}

/// 调用行是否写出 `crate::name` / `receiver.name`，且名字边界完整。
#[cfg(feature = "fs")]
fn qualified_name(text: &str, label: &str) -> bool {
    text.match_indices(label).any(|(index, _)| {
        let prefix = text.get(..index).unwrap_or("");
        let suffix = text.get(index + label.len()..).unwrap_or("");
        (prefix.ends_with("::") || prefix.ends_with('.'))
            && suffix
                .chars()
                .next()
                .is_none_or(|ch| ch != '_' && !ch.is_alphanumeric())
    })
}

/// 记录行本身(不扩散到 window),用于判断调用点写法。
#[cfg(feature = "fs")]
fn local_line<'a>(edge: &Edge, lines: &'a [String]) -> Option<&'a str> {
    let index = usize::try_from(edge.line).ok()?.checked_sub(1)?;
    lines.get(index).map(String::as_str)
}

/// 节点 ID 的作用域尾段:`a.rs::Agent::run` → `Agent`。
#[cfg(feature = "fs")]
fn scope_tail<'a>(id: &'a str, file: &str) -> Option<&'a str> {
    let scope = id.strip_prefix(file)?.strip_prefix("::")?;
    let (parent, _) = scope.rsplit_once("::")?;
    parent.rsplit("::").next()
}

/// 读源码行;读不到返回 `None`(跨平台路径、非 UTF-8、越界路径都算读不到)。
///
/// 图文件是外部输入,`..` 逃逸一律不读(§13 路径边界)。
#[cfg(feature = "fs")]
fn read_lines(root: &Path, file: &str) -> Option<Vec<String>> {
    if file.split('/').any(|segment| segment == "..") || file.starts_with('/') {
        return None;
    }
    let text = fs::read_to_string(root.join(file)).ok()?;
    Some(text.lines().map(str::to_string).collect())
}

#[cfg(all(test, feature = "fs"))]
mod tests {
    use super::*;
    use karta_model::graph::{Edge, Node, NodeKind};
    use std::fs;

    fn node(id: &str, kind: NodeKind, file: &str, line: u32) -> Node {
        Node {
            id: id.to_string(),
            label: id.rsplit("::").next().unwrap_or(id).to_string(),
            kind,
            file: file.to_string(),
            line,
            end_line: line,
            signature: None,
            language: Some("rust".into()),
            doc: None,
            deprecated: false,
        }
    }

    fn call_edge(src: &str, dst: &str, confidence: Confidence, file: &str, line: u32) -> Edge {
        Edge {
            src: src.to_string(),
            dst: dst.to_string(),
            relation: Relation::Calls,
            confidence,
            scope: Default::default(),
            provenance: Default::default(),
            file: Some(file.to_string()),
            line,
        }
    }

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/a.rs"),
            "fn caller() {\n    helper();\n}\n",
        )
        .unwrap();
        fs::write(dir.path().join("src/b.rs"), "fn helper() {}\n").unwrap();
        dir
    }

    #[test]
    fn located_edges_report_full_location_precision() {
        let dir = workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                Node::file("src/b.rs"),
                node("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                node("src/b.rs::helper", NodeKind::Function, "src/b.rs", 1),
            ],
            vec![call_edge(
                "src/a.rs::caller",
                "src/b.rs::helper",
                Confidence::Extracted,
                "src/a.rs",
                2,
            )],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.checked, 1);
        assert_eq!(report.located, 1);
        assert_eq!(report.location_precision(), 1.0);
        assert_eq!(
            report.by_evidence.get("extracted"),
            Some(&1),
            "EXTRACTED 不需要额外证据"
        );
        assert!(report.issues.is_empty());
    }

    #[test]
    fn wrong_line_is_reported_with_reason() {
        let dir = workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                Node::file("src/b.rs"),
                node("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                node("src/b.rs::helper", NodeKind::Function, "src/b.rs", 1),
            ],
            vec![call_edge(
                "src/a.rs::caller",
                "src/b.rs::helper",
                Confidence::Extracted,
                "src/a.rs",
                1,
            )],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.located, 1, "第 1 行是函数定义,允许 window 内命中");
        assert!(report.issues.is_empty());

        // window=0 时同一行必须命中,否则报问题。
        let strict = AuditOptions {
            line_window: 0,
            ..Default::default()
        };
        let report = audit(&graph, dir.path(), &strict);
        assert_eq!(report.located, 0);
        assert_eq!(report.issues.len(), 1);
        assert!(report.issues[0].reason.contains("没有出现目标名"));
    }

    #[test]
    fn inferred_edge_needs_evidence() {
        let dir = workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                Node::file("src/b.rs"),
                node("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                node("src/b.rs::helper", NodeKind::Function, "src/b.rs", 1),
                node("src/b.rs::other", NodeKind::Function, "src/b.rs", 5),
            ],
            vec![call_edge(
                "src/a.rs::caller",
                "src/b.rs::helper",
                Confidence::Inferred,
                "src/a.rs",
                2,
            )],
        );
        // helper 全图唯一 → unique_name
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.by_evidence.get("unique_name"), Some(&1));
        assert_eq!(report.explained, 1);

        // 跨 crate、名字又不唯一、也没有导入 → 无法解释。
        // (同一 crate 内不需要 import,Rust 侧算可达;这里故意跨 crate。)
        let mut graph = graph;
        graph.add_node(node(
            "crates/other/src/lib.rs::helper",
            NodeKind::Function,
            "crates/other/src/lib.rs",
            7,
        ));
        graph.add_node(node(
            "crates/other/src/lib.rs::caller",
            NodeKind::Function,
            "crates/other/src/lib.rs",
            9,
        ));
        fs::create_dir_all(dir.path().join("crates/other/src")).unwrap();
        fs::write(
            dir.path().join("crates/other/src/lib.rs"),
            "fn caller() {
    helper();
}
",
        )
        .unwrap();
        graph.add_edge(call_edge(
            "crates/other/src/lib.rs::caller",
            "src/b.rs::helper",
            Confidence::Inferred,
            "crates/other/src/lib.rs",
            2,
        ));
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        // 同 crate 那条算 imported(同 crate 不需要 import),跨 crate 那条才无法解释。
        assert_eq!(report.by_evidence.get("imported"), Some(&1));
        assert_eq!(report.by_evidence.get("unexplained"), Some(&1));
        assert_eq!(report.explained, 1);
        assert_eq!(report.issues.len(), 1);
        assert!(
            report.issues[0].reason.contains("无法用唯一名"),
            "reason={:?}",
            report.issues
        );
    }

    #[test]
    fn qualified_free_function_is_identity_evidence() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("crates/a/src")).unwrap();
        fs::write(
            dir.path().join("crates/a/src/lib.rs"),
            "pub fn caller() { b::run(); }\n",
        )
        .unwrap();
        let graph = Graph::from_parts(
            vec![
                Node::file("crates/a/src/lib.rs"),
                Node::file("crates/b/src/lib.rs"),
                Node::file("crates/c/src/lib.rs"),
                node(
                    "crates/a/src/lib.rs::caller",
                    NodeKind::Function,
                    "crates/a/src/lib.rs",
                    1,
                ),
                node(
                    "crates/b/src/lib.rs::run",
                    NodeKind::Function,
                    "crates/b/src/lib.rs",
                    1,
                ),
                node(
                    "crates/c/src/lib.rs::run",
                    NodeKind::Function,
                    "crates/c/src/lib.rs",
                    1,
                ),
            ],
            vec![call_edge(
                "crates/a/src/lib.rs::caller",
                "crates/b/src/lib.rs::run",
                Confidence::Inferred,
                "crates/a/src/lib.rs",
                1,
            )],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.by_evidence.get("qualified"), Some(&1));
        assert_eq!(report.explained, 1);
    }

    #[test]
    fn facade_reexport_is_the_same_import_evidence_as_linking() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("crates/a/src")).unwrap();
        fs::write(
            dir.path().join("crates/a/src/lib.rs"),
            "use b::run;\npub fn caller() { run(); }\n",
        )
        .unwrap();
        let import = |src: &str, dst: &str, file: &str| Edge {
            src: format!("file:{src}"),
            dst: format!("file:{dst}"),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some(file.into()),
            line: 1,
            scope: karta_model::graph::EdgeScope::Production,
            provenance: karta_model::graph::Provenance::StaticNormalized,
        };
        let graph = Graph::from_parts(
            vec![
                Node::file("crates/a/src/lib.rs"),
                Node::file("crates/b/src/lib.rs"),
                Node::file("crates/b/src/run.rs"),
                Node::file("crates/c/src/run.rs"),
                node(
                    "crates/a/src/lib.rs::caller",
                    NodeKind::Function,
                    "crates/a/src/lib.rs",
                    2,
                ),
                node(
                    "crates/b/src/run.rs::run",
                    NodeKind::Function,
                    "crates/b/src/run.rs",
                    1,
                ),
                node(
                    "crates/c/src/run.rs::run",
                    NodeKind::Function,
                    "crates/c/src/run.rs",
                    1,
                ),
            ],
            vec![
                import(
                    "crates/a/src/lib.rs",
                    "crates/b/src/lib.rs",
                    "crates/a/src/lib.rs",
                ),
                import(
                    "crates/b/src/lib.rs",
                    "crates/b/src/run.rs",
                    "crates/b/src/lib.rs",
                ),
                call_edge(
                    "crates/a/src/lib.rs::caller",
                    "crates/b/src/run.rs::run",
                    Confidence::Inferred,
                    "crates/a/src/lib.rs",
                    2,
                ),
            ],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.by_evidence.get("imported"), Some(&1));
        assert_eq!(report.explained, 1);
    }

    #[test]
    fn missing_source_is_not_counted() {
        let dir = workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                node("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                node("src/a.rs::gone", NodeKind::Function, "src/a.rs", 1),
            ],
            vec![call_edge(
                "src/a.rs::caller",
                "src/a.rs::gone",
                Confidence::Extracted,
                "src/missing.rs",
                3,
            )],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.checked, 0, "读不到源码的边不算核对过");
        assert_eq!(report.unreadable, vec!["src/missing.rs".to_string()]);
        assert_eq!(report.location_precision(), 1.0);
    }

    #[test]
    fn path_traversal_is_not_read() {
        let dir = workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                node("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                node("src/a.rs::gone", NodeKind::Function, "src/a.rs", 1),
            ],
            vec![call_edge(
                "src/a.rs::caller",
                "src/a.rs::gone",
                Confidence::Extracted,
                "../outside.rs",
                1,
            )],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.checked, 0);
        assert_eq!(report.unreadable, vec!["../outside.rs".to_string()]);
    }

    #[test]
    fn max_edges_limits_the_audit() {
        let dir = workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                node("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                node("src/a.rs::one", NodeKind::Function, "src/a.rs", 1),
                node("src/a.rs::two", NodeKind::Function, "src/a.rs", 1),
            ],
            vec![
                call_edge(
                    "src/a.rs::caller",
                    "src/a.rs::one",
                    Confidence::Extracted,
                    "src/a.rs",
                    2,
                ),
                call_edge(
                    "src/a.rs::caller",
                    "src/a.rs::two",
                    Confidence::Extracted,
                    "src/a.rs",
                    2,
                ),
            ],
        );
        let options = AuditOptions {
            max_edges: 1,
            ..Default::default()
        };
        assert_eq!(audit(&graph, dir.path(), &options).checked, 1);
    }

    #[test]
    fn has_field_is_audited_with_type_identity_rules() {
        let dir = workspace();
        fs::write(
            dir.path().join("src/model.rs"),
            "struct Order {\n    items: Vec<Item>,\n}\nstruct Item;\n",
        )
        .unwrap();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/model.rs"),
                node("src/model.rs::Order", NodeKind::Struct, "src/model.rs", 1),
                node("src/model.rs::Item", NodeKind::Struct, "src/model.rs", 4),
            ],
            vec![Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "src/model.rs::Order".into(),
                dst: "src/model.rs::Item".into(),
                relation: Relation::HasField,
                confidence: Confidence::Inferred,
                file: Some("src/model.rs".into()),
                line: 2,
            }],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.checked, 1);
        assert_eq!(report.located, 1);
        assert_eq!(report.explained, 1);
        assert_eq!(report.by_evidence.get("unique_name"), Some(&1));
        assert_eq!(report.by_relation["has_field"].checked, 1);
    }

    // ---- 跨端规范节点(端点 / 表)的审计口径 -------------------------------

    /// 一个"前端 + 后端"工作区:`web/src/api/client.ts` 调 `/api/users/${id}`。
    fn cross_boundary_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("web/src/api")).unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("web/src/api/client.ts"),
            "async function load(id: string) {\n  return this.request(`/api/users/${id}`);\n}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("src/repo.rs"),
            "fn load() {\n    sql(\"SELECT * FROM \\\"Users\\\" WHERE id = ?\");\n}\n",
        )
        .unwrap();
        dir
    }

    fn canonical_node(id: &str, label: &str, kind: NodeKind, file: &str, line: u32) -> Node {
        Node {
            id: id.to_string(),
            label: label.to_string(),
            kind,
            file: file.to_string(),
            line,
            end_line: line,
            signature: None,
            language: None,
            doc: None,
            deprecated: false,
        }
    }

    #[test]
    fn default_options_audit_cross_boundary_relations() {
        for relation in [
            Relation::CallsEndpoint,
            Relation::HandledBy,
            Relation::ReadsTable,
            Relation::WritesTable,
            Relation::ForeignKey,
        ] {
            assert!(
                AuditOptions::default().relations.contains(&relation),
                "默认审计必须覆盖 {}",
                relation.as_str()
            );
        }
    }

    #[test]
    fn normalized_endpoint_path_is_located_from_template_literal() {
        let dir = cross_boundary_workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("web/src/api/client.ts"),
                node(
                    "web/src/api/client.ts::load",
                    NodeKind::Function,
                    "web/src/api/client.ts",
                    1,
                ),
                canonical_node(
                    "endpoint:http:GET:/api/users/{param}",
                    "GET /api/users/{param}",
                    NodeKind::ApiEndpoint,
                    "src/api.rs",
                    40,
                ),
            ],
            vec![Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "web/src/api/client.ts::load".into(),
                dst: "endpoint:http:GET:/api/users/{param}".into(),
                relation: Relation::CallsEndpoint,
                confidence: Confidence::Inferred,
                file: Some("web/src/api/client.ts".into()),
                line: 2,
            }],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.checked, 1);
        assert_eq!(
            report.located, 1,
            "归一化后的 /api/users/{{param}} 要能对上源码里的 ${{id}}: {:?}",
            report.issues
        );
        assert_eq!(report.explained, 1, "规范 ID 精确汇合本身就是身份证据");
        assert_eq!(report.by_evidence.get("unique_name"), Some(&1));
        assert_eq!(report.by_relation["calls_endpoint"].located, 1);
    }

    #[test]
    fn endpoint_path_mismatch_is_reported() {
        let dir = cross_boundary_workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("web/src/api/client.ts"),
                node(
                    "web/src/api/client.ts::load",
                    NodeKind::Function,
                    "web/src/api/client.ts",
                    1,
                ),
                canonical_node(
                    "endpoint:http:GET:/api/orders/{param}",
                    "GET /api/orders/{param}",
                    NodeKind::ApiEndpoint,
                    "src/api.rs",
                    40,
                ),
            ],
            vec![Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "web/src/api/client.ts::load".into(),
                dst: "endpoint:http:GET:/api/orders/{param}".into(),
                relation: Relation::CallsEndpoint,
                confidence: Confidence::Inferred,
                file: Some("web/src/api/client.ts".into()),
                line: 2,
            }],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.located, 0, "路径不同的端点不能被判成已核实");
        assert_eq!(report.issues.len(), 1);
        assert!(report.issues[0].reason.contains("没有出现目标名"));
    }

    #[test]
    fn endpoint_prefix_must_end_on_a_path_boundary() {
        let dir = cross_boundary_workspace();
        // 源码里只有 `/api/usersX`,不该被 `/api/users` 前缀误判成命中。
        fs::write(
            dir.path().join("web/src/api/client.ts"),
            "async function load() {\n  return this.request(`/api/usersX/1`);\n}\n",
        )
        .unwrap();
        let graph = Graph::from_parts(
            vec![
                Node::file("web/src/api/client.ts"),
                node(
                    "web/src/api/client.ts::load",
                    NodeKind::Function,
                    "web/src/api/client.ts",
                    1,
                ),
                canonical_node(
                    "endpoint:http:GET:/api/users",
                    "GET /api/users",
                    NodeKind::ApiEndpoint,
                    "src/api.rs",
                    40,
                ),
            ],
            vec![Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "web/src/api/client.ts::load".into(),
                dst: "endpoint:http:GET:/api/users".into(),
                relation: Relation::CallsEndpoint,
                confidence: Confidence::Inferred,
                file: Some("web/src/api/client.ts".into()),
                line: 2,
            }],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.located, 0, "前缀后接单词字符不算命中");
    }

    #[test]
    fn table_edges_match_quoted_and_case_folded_names() {
        let dir = cross_boundary_workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/repo.rs"),
                node("src/repo.rs::load", NodeKind::Function, "src/repo.rs", 1),
                canonical_node(
                    "table:users",
                    "users",
                    NodeKind::DbTable,
                    "db/schema.sql",
                    3,
                ),
            ],
            vec![Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "src/repo.rs::load".into(),
                dst: "table:users".into(),
                relation: Relation::ReadsTable,
                confidence: Confidence::Inferred,
                file: Some("src/repo.rs".into()),
                line: 2,
            }],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(
            report.located, 1,
            r#"FROM "Users" 要能对上 table:users: {:?}"#,
            report.issues
        );
        assert_eq!(report.by_relation["reads_table"].checked, 1);
        assert_eq!(report.explained, 1);
    }

    #[test]
    fn table_edges_reject_partial_word_matches() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/repo.rs"),
            "fn load() {\n    sql(\"SELECT * FROM users_archive\");\n}\n",
        )
        .unwrap();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/repo.rs"),
                node("src/repo.rs::load", NodeKind::Function, "src/repo.rs", 1),
                canonical_node(
                    "table:users",
                    "users",
                    NodeKind::DbTable,
                    "db/schema.sql",
                    3,
                ),
            ],
            vec![Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "src/repo.rs::load".into(),
                dst: "table:users".into(),
                relation: Relation::ReadsTable,
                confidence: Confidence::Inferred,
                file: Some("src/repo.rs".into()),
                line: 2,
            }],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.located, 0, "users_archive 不是 users");
        assert_eq!(report.issues.len(), 1);
    }

    #[test]
    fn wildcard_reexport_file_target_matches_the_forwarded_module_name() {
        let graph = Graph::from_parts(vec![Node::file("src/date.rs")], Vec::new());
        let edge = Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:src/lib.rs".into(),
            dst: "file:src/date.rs".into(),
            relation: Relation::References,
            confidence: Confidence::Extracted,
            file: Some("src/lib.rs".into()),
            line: 1,
        };
        assert!(locate(&graph, &edge, &["pub use date::*;".to_string()], 1));
        assert!(
            !locate(&graph, &edge, &["pub use other::*;".to_string()], 1),
            "文件目标只认实际转发的模块名，不认 `.rs` 展示名或别的模块"
        );
    }

    #[test]
    fn ordinary_symbols_keep_the_strict_label_match() {
        // 放宽只对规范节点生效:普通符号仍按 label 原串核对。
        let dir = workspace();
        let graph = Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                node("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                node("src/b.rs::helper", NodeKind::Function, "src/b.rs", 1),
            ],
            vec![call_edge(
                "src/a.rs::caller",
                "src/b.rs::helper",
                Confidence::Extracted,
                "src/a.rs",
                1,
            )],
        );
        let strict = AuditOptions {
            line_window: 0,
            ..AuditOptions::default()
        };
        let report = audit(&graph, dir.path(), &strict);
        assert_eq!(report.located, 0, "第 1 行没有 helper 字样");
        assert_eq!(report.issues.len(), 1);

        // 同一个文件里的普通调用仍然照旧命中。
        let relaxed = AuditOptions::default();
        assert_eq!(audit(&graph, dir.path(), &relaxed).located, 1);
    }

    #[test]
    fn handled_by_edge_is_explained_by_handler_identity() {
        // 端点 → 处理方:起点是语言无关的规范节点,处理函数唯一即可解释。
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("crates/server/src")).unwrap();
        fs::write(
            dir.path().join("crates/server/src/api.rs"),
            "impl Bridge {\n    fn arch(&self) {}\n}\n",
        )
        .unwrap();
        let graph = Graph::from_parts(
            vec![
                Node::file("crates/server/src/api.rs"),
                canonical_node(
                    "endpoint:http:GET:/api/view/arch",
                    "GET /api/view/arch",
                    NodeKind::ApiEndpoint,
                    "crates/server/src/api.rs",
                    1,
                ),
                node(
                    "crates/server/src/api.rs::Bridge::arch",
                    NodeKind::Method,
                    "crates/server/src/api.rs",
                    2,
                ),
            ],
            vec![Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "endpoint:http:GET:/api/view/arch".into(),
                dst: "crates/server/src/api.rs::Bridge::arch".into(),
                relation: Relation::HandledBy,
                confidence: Confidence::Inferred,
                file: Some("crates/server/src/api.rs".into()),
                line: 2,
            }],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.checked, 1);
        assert_eq!(report.located, 1, "行里出现了处理函数名");
        assert_eq!(
            report.explained, 1,
            "处理函数全图唯一就是身份证据: {:?}",
            report.issues
        );
        assert_eq!(report.by_evidence.get("unique_name"), Some(&1));
        assert_eq!(report.by_relation["handled_by"].checked, 1);
    }

    #[test]
    fn ambiguous_handler_is_not_explained() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("crates/server/src")).unwrap();
        fs::write(
            dir.path().join("crates/server/src/api.rs"),
            "fn dispatch() {\n    arch();\n}\n",
        )
        .unwrap();
        let graph = Graph::from_parts(
            vec![
                Node::file("crates/server/src/api.rs"),
                canonical_node(
                    "endpoint:http:GET:/api/view/arch",
                    "GET /api/view/arch",
                    NodeKind::ApiEndpoint,
                    "crates/server/src/api.rs",
                    1,
                ),
                // 两个同名处理函数、都不在端点文件里,也没有 import 关系。
                node(
                    "crates/a/src/h.rs::arch",
                    NodeKind::Function,
                    "crates/a/src/h.rs",
                    3,
                ),
                node(
                    "crates/b/src/h.rs::arch",
                    NodeKind::Function,
                    "crates/b/src/h.rs",
                    4,
                ),
            ],
            vec![Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "endpoint:http:GET:/api/view/arch".into(),
                dst: "crates/a/src/h.rs::arch".into(),
                relation: Relation::HandledBy,
                confidence: Confidence::Inferred,
                file: Some("crates/server/src/api.rs".into()),
                line: 2,
            }],
        );
        let report = audit(&graph, dir.path(), &AuditOptions::default());
        assert_eq!(report.explained, 0, "同名处理函数不能被解释成唯一身份");
        assert_eq!(report.by_evidence.get("unexplained"), Some(&1));
    }
}
