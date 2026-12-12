//! 逻辑反射图:架构规则 `ArchSpec`、无依赖路径匹配与四态反射。
//!
//! 本文件包含:
//! - [`ArchMode`]/[`ArchModule`]/[`ArchRule`]/[`ArchSpec`] —纯数据规则模型
//!   (TOML 解析在主机层,核心只接收结构体);
//! - [`glob_match`] —60 行纯 Rust 段级路径匹配(`**`/`*`/`?`),不引入 `globset`/`regex`;
//! - [`ReflexionState`]/[`ReflexionOptions`]/[`ReflexionModule`]/[`ReflexionEdge`]/
//!   [`AbsentRule`]/[`UnmappedFile`]/[`ReflexionSummary`]/[`ReflexionView`] —输出形状;
//! - [`reflexion_view`] —把跨逻辑模块依赖归入 `Convergent`/`Divergent`/`Absent`/`Unmapped`;
//! - [`arch_init_draft`] —基于确定性聚类生成可提交的 `karta.arch.toml` 草案;
//! - [`ProposedCheckRequest`]/[`ProposedVerdict`]/[`ProposedCheckResult`] 与
//!   [`check_proposed_dependency`] —Agent 动笔前的拟议依赖预检(合规判定 + 成环告警
//!   + 合法替代端口推荐),纯计算、零磁盘 I/O。
//!
//! 语义口径:
//! - 模块归属按 `[[modules]]` 声明顺序**最先匹配**(先查 `exclude` 再查 `include`),
//!   被多个模块同时命中的文件记入 `warnings.overlapping_modules`;
//! - `allowlist` 模式下未声明 `[[allow]]` 的跨模块依赖一律 `Divergent`;
//!   命中 `[[forbid]]` 的关系无论模式如何都是 `Divergent`(带 `reason`);
//! - `Absent` 只由 `[[allow]]` 推导:规则允许但当前图里没有任何真实边;
//! - `Unmapped` 是通过过滤但不属于任何模块的文件;
//! - 每条 `Divergent` 都带真实源码 `file:line` 证据,不生成无出处的告警。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::cluster::{ClusterOptions, cluster_view};
use super::{FilterOptions, group_of};
use crate::graph::{Graph, NodeKind, Relation};
use crate::query::PathEdge;

/// 支持的配置版本。
pub const ARCH_SPEC_VERSION: u32 = 1;
/// 默认规则文件名。
pub const ARCH_SPEC_FILE: &str = "karta.arch.toml";
/// 默认边预算。
pub const DEFAULT_REFLEXION_LIMIT: usize = 200;
/// `allowlist` 模式下未声明依赖时的**固定** reason。
///
/// 下游(SARIF 规则分类等)要精确区分"命中 `[[forbid]]`"与"allowlist 未授权",
/// 而 `[[forbid]].reason` 是用户自定义文本——用 `contains("allowlist")` 会误判。
pub const ALLOWLIST_VIOLATION_REASON: &str = "allowlist 模式下未在 [[allow]] 声明";
/// 默认每个模块列出的文件数。
pub const DEFAULT_MODULE_FILES: usize = 20;
/// 默认未归档文件列表上限。
pub const DEFAULT_UNMAPPED_LIMIT: usize = 200;

/// 规则模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchMode {
    /// 只允许 `[[allow]]` 声明过的跨模块依赖(推荐)。
    #[default]
    Allowlist,
    /// 默认放行,只拦截 `[[forbid]]`。
    Denylist,
}

/// 逻辑模块。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ArchModule {
    /// 稳定模块 ID(规则里的 `from`/`to`)。
    pub id: String,
    /// 展示名;缺省用 `id`。
    pub label: String,
    /// 归属文件 glob(支持 `**`/`*`/`?`)。
    pub include: Vec<String>,
    /// 排除 glob(优先于 `include` 判定)。
    pub exclude: Vec<String>,
}

impl ArchModule {
    /// 展示名(缺省回落到 id)。
    pub fn display_label(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.id
        } else {
            &self.label
        }
    }

    /// 文件是否属于本模块:先 `exclude`,再 `include`。
    pub fn matches(&self, file: &str) -> bool {
        if self.exclude.iter().any(|pattern| glob_match(pattern, file)) {
            return false;
        }
        self.include.iter().any(|pattern| glob_match(pattern, file))
    }
}

/// 一条 `[[allow]]`/`[[forbid]]` 规则。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ArchRule {
    /// 起点模块 ID;`*` 表示任意。
    pub from: String,
    /// 终点模块 ID;`*` 表示任意(仅 `[[forbid]]` 允许)。
    pub to: String,
    /// 只匹配这些关系(空 = 全部)。
    pub relations: Vec<String>,
    /// 违规原因(`[[forbid]]` 用)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ArchRule {
    /// 关系是否命中本规则(空列表 = 全部)。
    pub fn accepts(&self, relation: Relation) -> bool {
        if self.relations.is_empty() {
            return true;
        }
        let token = relation.as_str();
        self.relations.iter().any(|entry| entry == token)
    }
}

/// 架构规则全集。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ArchSpec {
    /// 配置版本(当前只支持 1)。
    pub version: u32,
    /// 规则模式。
    pub mode: ArchMode,
    /// 逻辑模块(声明顺序即归属优先级)。
    pub modules: Vec<ArchModule>,
    /// 允许的跨模块依赖。
    pub allow: Vec<ArchRule>,
    /// 禁止的跨模块依赖。
    pub forbid: Vec<ArchRule>,
}

impl Default for ArchSpec {
    fn default() -> Self {
        Self {
            version: ARCH_SPEC_VERSION,
            mode: ArchMode::Allowlist,
            modules: Vec::new(),
            allow: Vec::new(),
            forbid: Vec::new(),
        }
    }
}

impl ArchSpec {
    /// 归属规范化:关系 token 小写去重排序,便于同一份配置产生逐字节一致的输出。
    pub fn normalize(&mut self) {
        for rule in self.allow.iter_mut().chain(self.forbid.iter_mut()) {
            for relation in &mut rule.relations {
                *relation = relation.trim().to_ascii_lowercase();
            }
            rule.relations.sort();
            rule.relations.dedup();
            rule.from = rule.from.trim().to_string();
            rule.to = rule.to.trim().to_string();
        }
        for module in &mut self.modules {
            module.id = module.id.trim().to_string();
            module.include = module
                .include
                .iter()
                .map(|pattern| pattern.trim().to_string())
                .filter(|pattern| !pattern.is_empty())
                .collect();
            module.exclude = module
                .exclude
                .iter()
                .map(|pattern| pattern.trim().to_string())
                .filter(|pattern| !pattern.is_empty())
                .collect();
        }
    }

    /// 结构校验:返回全部问题(空 = 通过)。
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.version != ARCH_SPEC_VERSION {
            problems.push(format!(
                "version 必须为 {ARCH_SPEC_VERSION},当前为 {}",
                self.version
            ));
        }
        if self.modules.is_empty() {
            problems.push("至少需要一个 [[modules]](id + include)".to_string());
        }
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for (index, module) in self.modules.iter().enumerate() {
            if module.id.trim().is_empty() {
                problems.push(format!("第 {} 个 [[modules]] 缺少 id", index + 1));
            } else if !ids.insert(module.id.trim()) {
                problems.push(format!("模块 id 重复:{}", module.id));
            }
            if module.include.is_empty() {
                problems.push(format!("模块 {} 缺少 include", module.id));
            }
        }
        let known = |id: &str| id == "*" || ids.contains(id);
        for (index, rule) in self.allow.iter().enumerate() {
            let label = format!("第 {} 条 [[allow]]", index + 1);
            if rule.from.trim().is_empty() || rule.to.trim().is_empty() {
                problems.push(format!("{label} 缺少 from/to"));
                continue;
            }
            if rule.from == "*" || rule.to == "*" {
                problems.push(format!("{label} 不允许通配 from/to(无法判定 Absent)"));
            }
            if !known(rule.from.trim()) {
                problems.push(format!("{label} 的 from 指向未声明模块:{}", rule.from));
            }
            if !known(rule.to.trim()) {
                problems.push(format!("{label} 的 to 指向未声明模块:{}", rule.to));
            }
            for relation in &rule.relations {
                if relation_token(relation).is_none() {
                    problems.push(format!("{label} 含未知关系:{relation}"));
                }
            }
        }
        for (index, rule) in self.forbid.iter().enumerate() {
            let label = format!("第 {} 条 [[forbid]]", index + 1);
            if rule.from.trim().is_empty() || rule.to.trim().is_empty() {
                problems.push(format!("{label} 缺少 from/to"));
                continue;
            }
            if !known(rule.from.trim()) {
                problems.push(format!("{label} 的 from 指向未声明模块:{}", rule.from));
            }
            if !known(rule.to.trim()) {
                problems.push(format!("{label} 的 to 指向未声明模块:{}", rule.to));
            }
            for relation in &rule.relations {
                if relation_token(relation).is_none() {
                    problems.push(format!("{label} 含未知关系:{relation}"));
                }
            }
        }
        problems
    }

    /// 不阻断加载的提醒(被前一条规则完全覆盖的重复规则)。
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        for (index, rule) in self.allow.iter().enumerate() {
            // 同一对模块可以按关系分拆成多条 [[allow]](白名单按关系粒度判定),
            // 只有「后一条被前一条完全覆盖」才算重复。
            let covered = self.allow[..index].iter().any(|previous| {
                previous.from == rule.from
                    && previous.to == rule.to
                    && (previous.relations.is_empty()
                        || rule
                            .relations
                            .iter()
                            .all(|relation| previous.relations.contains(relation)))
            });
            if covered {
                warnings.push(format!(
                    "重复的 [[allow]]:{} → {}(后一条被前一条完全覆盖)",
                    rule.from, rule.to
                ));
            }
        }
        warnings
    }

    /// 文件命中的全部模块(用于重叠告警)。
    pub fn matching_modules<'a>(&'a self, file: &str) -> Vec<&'a ArchModule> {
        self.modules
            .iter()
            .filter(|module| module.matches(file))
            .collect()
    }

    /// 文件归属的模块(声明顺序最先匹配)。
    pub fn module_of<'a>(&'a self, file: &str) -> Option<&'a ArchModule> {
        self.modules.iter().find(|module| module.matches(file))
    }

    /// 按 ID 找模块。
    pub fn module(&self, id: &str) -> Option<&ArchModule> {
        self.modules.iter().find(|module| module.id == id)
    }
}

/// 关系 token 的严格解析(只接受规范短名,不做别名宽容)。
pub fn relation_token(token: &str) -> Option<Relation> {
    let normalized = token.trim().to_ascii_lowercase();
    [
        Relation::Contains,
        Relation::Calls,
        Relation::References,
        Relation::HasField,
        Relation::Imports,
        Relation::Implements,
        Relation::Inherits,
        Relation::Uses,
        Relation::Defines,
        Relation::CallsEndpoint,
        Relation::HandledBy,
        Relation::ReadsTable,
        Relation::WritesTable,
        Relation::ForeignKey,
        Relation::PublishesEvent,
        Relation::SubscribesEvent,
    ]
    .into_iter()
    .find(|relation| relation.as_str() == normalized)
}

/// 段级 glob 匹配:`**` 跨零或多级目录,`*` 匹配段内任意串,`?` 匹配单个字符。
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern = pattern.replace('\\', "/");
    let path = path.replace('\\', "/");
    let pattern = pattern
        .strip_prefix("./")
        .unwrap_or(pattern.as_str())
        .trim_start_matches('/');
    let path = path.strip_prefix("./").unwrap_or(path.as_str());
    if pattern.is_empty() || pattern.len() > 512 || path.len() > 4096 {
        return false;
    }
    let pattern_segments: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let path_segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match_segments(&pattern_segments, &path_segments)
}

fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    // 迭代 + 单一回溯点:遇到 `**` 记下位置,失配时只让它多吃一段。
    // 递归版本在 `**/**/**/…` 这种模式上会指数级展开。
    let (mut p, mut s) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while s < path.len() {
        if p < pattern.len() && pattern[p] == "**" {
            star = Some((p, s));
            p += 1;
        } else if p < pattern.len() && match_segment(pattern[p], path[s]) {
            p += 1;
            s += 1;
        } else if let Some((star_p, star_s)) = star {
            p = star_p + 1;
            s = star_s + 1;
            star = Some((star_p, star_s + 1));
        } else {
            return false;
        }
    }
    // 路径已走完:剩下的模式段必须都是 `**`(可以匹配零段)。
    pattern
        .get(p..)
        .is_some_and(|rest| rest.iter().all(|segment| *segment == "**"))
}

fn match_segment(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    match_chars(&pattern, &text)
}

fn match_chars(pattern: &[char], text: &[char]) -> bool {
    // 段内同样是「迭代 + 回溯点」:`*` 只保留最后一段待扩展的位置。
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, t));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if let Some((star_p, star_t)) = star {
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    pattern
        .get(p..)
        .is_some_and(|rest| rest.iter().all(|ch| *ch == '*'))
}

/// 四态反射。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReflexionState {
    /// 设计意图与实际代码一致。
    Convergent,
    /// 架构违规(禁止边或 allowlist 未声明依赖)。
    Divergent,
    /// 规则允许但代码里不存在(文档过期)。
    Absent,
    /// 未归档文件。
    Unmapped,
}

/// 反射视图选项。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ReflexionOptions {
    /// 降噪与边过滤。
    pub filters: FilterOptions,
    /// 作用域(模块 ID 或文件路径前缀)。
    pub scope: Option<String>,
    /// 只返回违规边(用于 CI/agent 快速定位)。
    pub violations_only: bool,
    /// 边预算(1..=2000)。
    pub limit: usize,
    /// 每个模块最多列出的文件数。
    pub max_files: usize,
    /// 未归档文件列表上限。
    pub max_unmapped: usize,
}

impl Default for ReflexionOptions {
    fn default() -> Self {
        Self {
            filters: FilterOptions {
                hide_tests: true,
                ..FilterOptions::default()
            },
            scope: None,
            violations_only: false,
            limit: DEFAULT_REFLEXION_LIMIT,
            max_files: DEFAULT_MODULE_FILES,
            max_unmapped: DEFAULT_UNMAPPED_LIMIT,
        }
    }
}

impl ReflexionOptions {
    fn clamped_limit(&self) -> usize {
        if self.limit == 0 {
            DEFAULT_REFLEXION_LIMIT
        } else {
            self.limit.clamp(1, 2_000)
        }
    }

    fn clamped_unmapped(&self) -> usize {
        if self.max_unmapped == 0 {
            DEFAULT_UNMAPPED_LIMIT
        } else {
            self.max_unmapped.clamp(1, 2_000)
        }
    }
}

/// 逻辑模块输出。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReflexionModule {
    /// 模块 ID。
    pub id: String,
    /// 展示名。
    pub label: String,
    /// 归属文件数。
    pub file_count: usize,
    /// 符号数。
    pub symbol_count: usize,
    /// 真实 LOC 汇总。
    pub loc: u64,
    /// 列出文件(受 `max_files` 限制,按路径升序)。
    pub files: Vec<String>,
    /// include glob(便于 UI 展示归属口径)。
    pub include: Vec<String>,
}

/// 一条跨模块反射边。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReflexionEdge {
    /// 起点模块 ID。
    pub src: String,
    /// 终点模块 ID。
    pub dst: String,
    /// 状态(`Convergent`/`Divergent`)。
    pub state: ReflexionState,
    /// 去重后的原始引用数。
    pub ref_count: usize,
    /// 按关系分类的计数。
    pub relation_counts: BTreeMap<String, usize>,
    /// 最多 10 条可定位证据。
    pub sample_callsites: Vec<PathEdge>,
    /// 违规原因(`Divergent` 时有值)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// 规则允许但代码里不存在的边(文档过期)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AbsentRule {
    /// 起点模块 ID。
    pub from: String,
    /// 终点模块 ID。
    pub to: String,
    /// 规则限定的关系(空 = 全部)。
    pub relations: Vec<String>,
    /// 规则自带的原因(可选)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// 未归档文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnmappedFile {
    /// 工作区相对路径。
    pub file: String,
    /// 物理分组。
    pub group: String,
    /// 关联的跨文件依赖数(用于排序,不改变归属)。
    pub link_count: usize,
}

/// 反射汇总。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReflexionSummary {
    /// 模块数。
    pub module_count: usize,
    /// 参与匹配的文件总数。
    pub file_count: usize,
    /// 已归档文件数。
    pub mapped_files: usize,
    /// 未归档文件数。
    pub unmapped_files: usize,
    /// 跨模块一致边数。
    pub convergent_count: usize,
    /// 跨模块违规边数。
    pub divergent_count: usize,
    /// 其中由 `[[forbid]]` 命中的数量。
    pub forbidden_count: usize,
    /// 缺失/过期规则数。
    pub absent_count: usize,
    /// `[[allow]]` 规则数。
    pub allow_rules: usize,
    /// `[[forbid]]` 规则数。
    pub forbid_rules: usize,
}

/// 逻辑反射视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReflexionView {
    /// 模块(声明顺序)。
    pub modules: Vec<ReflexionModule>,
    /// 跨模块边(按 src/dst 稳定排序;`violations_only` 时只留 `Divergent`)。
    pub edges: Vec<ReflexionEdge>,
    /// 缺失规则。
    pub absent_rules: Vec<AbsentRule>,
    /// 未归档文件(最多 `max_unmapped` 条)。
    pub unmapped_files: Vec<UnmappedFile>,
    /// 汇总(始终是过滤后、限量前的完整口径)。
    pub summary: ReflexionSummary,
    /// 配置级提醒(重叠模块、未知模块引用等)。
    pub warnings: Vec<String>,
    /// 边是否被预算截断。
    pub truncated: bool,
}

/// 计算逻辑反射投影。
pub fn reflexion_view(graph: &Graph, spec: &ArchSpec, options: &ReflexionOptions) -> ReflexionView {
    let mut warnings = spec.warnings();
    let files: Vec<String> = {
        let mut files: Vec<String> = graph
            .nodes()
            .filter(|node| node.kind == NodeKind::File && options.filters.allows_node(node))
            .map(|node| node.file.clone())
            .collect();
        files.sort();
        files.dedup();
        files
    };

    // 归属映射与重叠告警。
    let mut module_of_file: BTreeMap<String, String> = BTreeMap::new();
    let mut overlapping: BTreeSet<String> = BTreeSet::new();
    for file in &files {
        let matches = spec.matching_modules(file);
        if matches.len() > 1 {
            overlapping.insert(file.clone());
        }
        if let Some(first) = matches.first() {
            module_of_file.insert(file.clone(), first.id.clone());
        }
    }
    for file in &overlapping {
        let ids: Vec<&str> = spec
            .matching_modules(file)
            .into_iter()
            .map(|module| module.id.as_str())
            .collect();
        warnings.push(format!(
            "文件 {file} 同时命中多个模块({}),按声明顺序归入第一个",
            ids.join(", ")
        ));
    }

    // 文件级依赖 → 模块级聚合。
    let links = super::arch::dependency_links(graph, &options.filters);
    type ReflexionProjection = (Vec<PathEdge>, BTreeMap<String, usize>);
    let mut aggregated: BTreeMap<(String, String), ReflexionProjection> = BTreeMap::new();
    let mut link_counts: BTreeMap<String, usize> = BTreeMap::new();
    for link in &links {
        *link_counts.entry(link.src_file.clone()).or_insert(0) += 1;
        *link_counts.entry(link.dst_file.clone()).or_insert(0) += 1;
        let (Some(src), Some(dst)) = (
            module_of_file.get(&link.src_file),
            module_of_file.get(&link.dst_file),
        ) else {
            continue;
        };
        if src == dst {
            continue;
        }
        let entry = aggregated.entry((src.clone(), dst.clone())).or_default();
        *entry
            .1
            .entry(link.evidence.relation.as_str().to_string())
            .or_insert(0) += 1;
        entry.0.push(link.evidence.clone());
    }

    let mut edges: Vec<ReflexionEdge> = Vec::new();
    let mut divergent = 0usize;
    let mut forbidden_edges = 0usize;
    let mut convergent = 0usize;
    for ((src, dst), (mut samples, relation_counts)) in aggregated {
        let relations: Vec<Relation> = relation_counts
            .keys()
            .filter_map(|token| relation_token(token))
            .collect();
        let forbidden = spec.forbid.iter().find(|rule| {
            let from_matches = rule.from == src || rule.from == "*";
            let to_matches = rule.to == dst || rule.to == "*";
            from_matches && to_matches && relations.iter().any(|relation| rule.accepts(*relation))
        });
        let (state, reason) = if let Some(rule) = forbidden {
            forbidden_edges += 1;
            (
                ReflexionState::Divergent,
                Some(
                    rule.reason
                        .clone()
                        .unwrap_or_else(|| format!("命中 [[forbid]]:{} → {}", rule.from, rule.to)),
                ),
            )
        } else if spec.mode == ArchMode::Allowlist {
            // 白名单按「关系粒度」收口:这条聚合边上出现的每一种关系都必须被某条 [[allow]]
            // 覆盖。只要求「命中任意一条」会把同方向夹带的未授权关系一起放行。
            let allowed = !relations.is_empty()
                && relations.iter().all(|relation| {
                    spec.allow
                        .iter()
                        .any(|rule| rule.from == src && rule.to == dst && rule.accepts(*relation))
                });
            if allowed {
                (ReflexionState::Convergent, None)
            } else {
                (
                    ReflexionState::Divergent,
                    Some(ALLOWLIST_VIOLATION_REASON.to_string()),
                )
            }
        } else {
            (ReflexionState::Convergent, None)
        };
        if state == ReflexionState::Divergent {
            divergent += 1;
        } else {
            convergent += 1;
        }
        samples.sort_by(super::arch::compare_evidence);
        samples.dedup();
        let ref_count = relation_counts.values().sum();
        samples.truncate(10);
        edges.push(ReflexionEdge {
            src,
            dst,
            state,
            ref_count,
            relation_counts,
            sample_callsites: samples,
            reason,
        });
    }
    edges.sort_by(|left, right| {
        left.src
            .cmp(&right.src)
            .then_with(|| left.dst.cmp(&right.dst))
    });

    // Absent:规则允许但当前图里没有任何真实边。
    let mut absent_rules: Vec<AbsentRule> = Vec::new();
    for rule in &spec.allow {
        if rule.from == "*" || rule.to == "*" {
            continue;
        }
        if spec.module(&rule.from).is_none() || spec.module(&rule.to).is_none() {
            continue;
        }
        // 按关系粒度判 Absent:同一对模块被拆成多条关系规则时,每条各自判定,
        // 一条落地不会把另一条也当成「已实现」。
        let realized = edges.iter().any(|edge| {
            edge.src == rule.from
                && edge.dst == rule.to
                && edge.relation_counts.keys().any(|token| {
                    relation_token(token).is_some_and(|relation| rule.accepts(relation))
                })
        });
        if realized {
            continue;
        }
        absent_rules.push(AbsentRule {
            from: rule.from.clone(),
            to: rule.to.clone(),
            relations: rule.relations.clone(),
            reason: rule.reason.clone(),
        });
    }
    absent_rules.sort_by(|left, right| {
        left.from
            .cmp(&right.from)
            .then_with(|| left.to.cmp(&right.to))
    });
    absent_rules.dedup_by(|left, right| {
        left.from == right.from && left.to == right.to && left.relations == right.relations
    });

    // 模块输出。
    let symbol_counts = super::arch::symbol_counts(graph, &options.filters);
    let loc_of: BTreeMap<&str, u64> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File)
        .map(|node| (node.file.as_str(), u64::from(node.end_line)))
        .collect();
    let mut files_by_module: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    for (file, module) in &module_of_file {
        files_by_module
            .entry(module.as_str())
            .or_default()
            .push(file);
    }
    let scope = options
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|scope| !scope.is_empty());
    let modules: Vec<ReflexionModule> = spec
        .modules
        .iter()
        .filter(|module| match scope {
            None => true,
            Some(scope) => {
                module.id == scope
                    || module.id.starts_with(scope)
                    || files_by_module
                        .get(module.id.as_str())
                        .is_some_and(|files| files.iter().any(|file| file.starts_with(scope)))
            }
        })
        .map(|module| {
            let mut members: Vec<&String> = files_by_module
                .get(module.id.as_str())
                .cloned()
                .unwrap_or_default();
            members.sort();
            let files: Vec<String> = members
                .iter()
                .take(options.max_files.max(1))
                .map(|file| (*file).clone())
                .collect();
            ReflexionModule {
                id: module.id.clone(),
                label: module.display_label().to_string(),
                file_count: members.len(),
                symbol_count: members
                    .iter()
                    .map(|file| symbol_counts.get(*file).copied().unwrap_or(0))
                    .sum(),
                loc: members
                    .iter()
                    .map(|file| loc_of.get(file.as_str()).copied().unwrap_or(0))
                    .sum(),
                files,
                include: module.include.clone(),
            }
        })
        .collect();
    let visible_modules: BTreeSet<&str> = modules.iter().map(|module| module.id.as_str()).collect();

    if let Some(scope) = scope {
        edges.retain(|edge| {
            (visible_modules.contains(edge.src.as_str())
                || visible_modules.contains(edge.dst.as_str()))
                && (edge.src.starts_with(scope)
                    || edge.dst.starts_with(scope)
                    || visible_modules.contains(edge.src.as_str())
                        && visible_modules.contains(edge.dst.as_str()))
        });
    }

    // 未归档文件。
    let mut unmapped_all: Vec<UnmappedFile> = files
        .iter()
        .filter(|file| !module_of_file.contains_key(*file))
        .filter(|file| scope.is_none_or(|scope| file.starts_with(scope)))
        .map(|file| UnmappedFile {
            file: file.clone(),
            group: group_of(file),
            link_count: link_counts.get(file).copied().unwrap_or(0),
        })
        .collect();
    unmapped_all.sort_by(|left, right| {
        right
            .link_count
            .cmp(&left.link_count)
            .then_with(|| left.file.cmp(&right.file))
    });
    let unmapped_count = unmapped_all.len();
    unmapped_all.truncate(options.clamped_unmapped());

    // 汇总在过滤/截断前计算。
    let summary = ReflexionSummary {
        module_count: spec.modules.len(),
        file_count: files.len(),
        mapped_files: module_of_file.len(),
        unmapped_files: unmapped_count,
        convergent_count: convergent,
        divergent_count: divergent,
        forbidden_count: forbidden_edges,
        absent_count: absent_rules.len(),
        allow_rules: spec.allow.len(),
        forbid_rules: spec.forbid.len(),
    };

    if options.violations_only {
        edges.retain(|edge| edge.state == ReflexionState::Divergent);
        absent_rules.clear();
    }
    let limit = options.clamped_limit();
    let truncated = edges.len() > limit;
    edges.truncate(limit);

    ReflexionView {
        modules,
        edges,
        absent_rules,
        unmapped_files: unmapped_all,
        summary,
        warnings,
        truncated,
    }
}

/// `arch init` 选项。
#[derive(Debug, Clone, PartialEq)]
pub struct ArchInitOptions {
    /// 聚类参数(分辨率、最小域、隐藏测试等)。
    pub cluster: ClusterOptions,
    /// 最多生成多少个模块。
    pub max_modules: usize,
    /// 最多生成多少条 `[[allow]]`。
    pub max_rules: usize,
}

impl Default for ArchInitOptions {
    fn default() -> Self {
        Self {
            cluster: ClusterOptions {
                filters: FilterOptions {
                    hide_tests: true,
                    ..FilterOptions::default()
                },
                ..ClusterOptions::default()
            },
            max_modules: 40,
            max_rules: 400,
        }
    }
}

fn toml_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// 模块 ID 归一:小写、非字母数字折成 `_`,去首尾与重复下划线。
fn slug(raw: &str) -> String {
    let mut slug = String::new();
    for character in raw.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.ends_with('_') {
            slug.push('_');
        }
    }
    let trimmed = slug.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "module".to_string()
    } else {
        trimmed
    }
}

/// 文件集的公共目录(逐段前缀);空表示跨顶层目录。
fn common_directory(files: &[String]) -> Option<String> {
    let mut common: Option<Vec<&str>> = None;
    for file in files {
        let mut parts: Vec<&str> = file.split('/').collect();
        parts.pop();
        common = Some(match common {
            None => parts,
            Some(previous) => previous
                .into_iter()
                .zip(parts)
                .take_while(|(left, right)| left == right)
                .map(|(left, _)| left)
                .collect(),
        });
    }
    let parts = common?;
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// 泛化目录段:公共前缀只到这一层时不生成 glob(会吞掉整个仓库/全部 crate)。
const BROAD_PREFIXES: &[&str] = &["crates", "plugins", "web", "src", "packages", "pkg"];

/// 生成 `karta.arch.toml` 草案:模块来自确定性聚类,allow 来自真实跨域边。
///
/// 输出完全确定:同一张图两次运行逐字节一致。
pub fn arch_init_draft(graph: &Graph, options: &ArchInitOptions) -> String {
    let cluster = cluster_view(graph, &options.cluster);
    let mut lines: Vec<String> = vec![
        "# karta.arch.toml — 由 `karta arch init` 基于当前依赖图自动生成。".to_string(),
        "# 修改 [[modules]] 的 include/exclude 来定义逻辑模块;mode = \"allowlist\" 时".to_string(),
        "# 任何未在 [[allow]] 声明的跨模块依赖都会判为 Divergent(`karta arch check` 非 0)。"
            .to_string(),
        "# 生成口径:确定性加权 Leiden 聚类 + 真实跨域依赖边;没有 LLM 参与命名。".to_string(),
        String::new(),
        format!("version = {ARCH_SPEC_VERSION}"),
        "mode = \"allowlist\"".to_string(),
        String::new(),
    ];
    let max_modules = options.max_modules.clamp(1, 200);
    let clusters: Vec<&super::cluster::ClusterNode> =
        cluster.clusters.iter().take(max_modules).collect();
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let mut module_ids: BTreeMap<&str, String> = BTreeMap::new();
    for (index, node) in clusters.iter().enumerate() {
        let base = slug(node.dominant_group.rsplit('/').next().unwrap_or("module"));
        let mut id = base.clone();
        let mut suffix = 2;
        while !ids.insert(id.clone()) {
            id = format!("{base}_{suffix}");
            suffix += 1;
        }
        module_ids.insert(node.id.as_str(), id.clone());
        let mut files: Vec<String> = node.files.iter().map(|file| file.file.clone()).collect();
        files.sort();
        let include: Vec<String> = match common_directory(&files) {
            Some(directory)
                if directory.split('/').count() >= 2
                    && !BROAD_PREFIXES
                        .contains(&directory.rsplit('/').next().unwrap_or_default()) =>
            {
                vec![format!("{directory}/**")]
            }
            _ => files.clone(),
        };
        lines.push("[[modules]]".to_string());
        lines.push(format!("id = \"{}\"", toml_escape(&id)));
        lines.push(format!("label = \"{}\"", toml_escape(&node.label)));
        lines.push(format!(
            "include = [{}]",
            include
                .iter()
                .map(|pattern| format!("\"{}\"", toml_escape(pattern)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        if index + 1 < clusters.len() {
            lines.push(String::new());
        }
    }
    lines.push(String::new());
    lines.push(
        "# 初始 [[allow]]:当前已经存在的跨域依赖(按依赖权重降序,最多 max_rules 条)".to_string(),
    );
    let mut rules: Vec<(&str, &str)> = cluster
        .edges
        .iter()
        .filter_map(|edge| {
            let src = module_ids.get(edge.src.as_str())?;
            let dst = module_ids.get(edge.dst.as_str())?;
            Some((src.as_str(), dst.as_str()))
        })
        .collect();
    rules.sort();
    rules.dedup();
    let max_rules = options.max_rules.clamp(1, 2_000);
    let total_rules = rules.len();
    rules.truncate(max_rules);
    for (src, dst) in rules {
        lines.push(String::new());
        lines.push("[[allow]]".to_string());
        lines.push(format!("from = \"{}\"", toml_escape(src)));
        lines.push(format!("to = \"{}\"", toml_escape(dst)));
    }
    if total_rules > max_rules {
        lines.push(format!(
            "# TRUNCATED: 还有 {} 条跨域依赖未生成,可用 --max-rules 提高上限",
            total_rules - max_rules
        ));
    }
    lines.push(String::new());
    lines.push(format!(
        "# 聚类快照:{} 个域 / {} 个文件 / 模块度 {:.4} / 分辨率 {:.2}",
        cluster.summary.cluster_count,
        cluster.summary.file_count,
        cluster.summary.modularity,
        cluster.summary.resolution
    ));
    lines.join("\n")
}

/// 拟议依赖预检输入:Agent 正准备引入的模块/文件依赖。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedCheckRequest {
    /// 起点:模块 ID(如 `"web"`)或工作区相对文件路径(如 `"web/src/App.tsx"`)。
    pub from: String,
    /// 终点:模块 ID 或工作区相对文件路径。
    pub to: String,
    /// 可选拟议关系;缺省视为架构层通用依赖。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<Relation>,
}

/// 拟议依赖判定结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposedVerdict {
    /// 未违背规则(可能仍会成环,看 `creates_module_cycle`)。
    Allowed,
    /// 命中 `[[forbid]]`。
    DeniedByForbid,
    /// `allowlist` 模式下没有对应 `[[allow]]`。
    DeniedByAllowlist,
    /// 两端属于同一模块:模块内部依赖默认放行。
    SameModule,
    /// 有一端没命中任何 `[[modules]]`(写错路径或模块没声明)。
    UnmappedEndpoint,
}

/// 拟议依赖预检结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedCheckResult {
    /// 判定结论。
    pub verdict: ProposedVerdict,
    /// 解析出的起点模块 ID。
    pub from_module: Option<String>,
    /// 解析出的终点模块 ID。
    pub to_module: Option<String>,
    /// 拟议关系 token(回显,便于调用方核对)。
    pub relation: Option<String>,
    /// 若允许这段跨模块边,是否会在模块级图上形成有向环。
    pub creates_module_cycle: bool,
    /// 人类可读判定理由。
    pub reason: String,
    /// 起点模块当前允许依赖的全部合法目标模块 ID(确定性升序)。
    pub allowed_targets: Vec<String>,
    /// 被拒时给出的合法中转模块(最多 3 个,确定性升序)。
    pub suggested_bridges: Vec<String>,
}

/// 最多列出几个中转模块建议。
const MAX_SUGGESTED_BRIDGES: usize = 3;

/// 把一个入参解析成模块 ID:先按 ID 精确匹配,再按 `[[modules]]` 声明顺序做 glob 归属。
fn resolve_module_endpoint(spec: &ArchSpec, input: &str) -> Option<String> {
    let normalized = input.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    if let Some(module) = spec.modules.iter().find(|module| module.id == normalized) {
        return Some(module.id.clone());
    }
    spec.modules
        .iter()
        .find(|module| module.matches(&normalized))
        .map(|module| module.id.clone())
}

/// 规则是否允许 `from → to` 这条拟议依赖(只看规则,不看当前图)。
fn pair_allowed(spec: &ArchSpec, from: &str, to: &str, relation: Option<Relation>) -> bool {
    let forbids = |rule: &ArchRule| {
        (rule.from == from || rule.from == "*")
            && (rule.to == to || rule.to == "*")
            && relation.is_none_or(|relation| rule.accepts(relation))
    };
    if spec.forbid.iter().any(forbids) {
        return false;
    }
    match spec.mode {
        ArchMode::Denylist => true,
        ArchMode::Allowlist => spec.allow.iter().any(|rule| {
            rule.from == from
                && rule.to == to
                && relation.is_none_or(|relation| rule.accepts(relation))
        }),
    }
}

/// 当前图的模块级有向邻接表(基于 `reflexion_view` 的跨模块边,自环不计)。
fn module_adjacency(graph: &Graph, spec: &ArchSpec) -> BTreeMap<String, BTreeSet<String>> {
    let options = ReflexionOptions {
        // 与 `ReflexionOptions::default()` 同口径:测试代码的跨模块边不参与成环判定,
        // 否则一条测试夹具就能把 `creates_module_cycle` 误报成 true。
        filters: FilterOptions {
            hide_tests: true,
            ..FilterOptions::default()
        },
        // 成环判定要看全量边,不能吃默认 200 条预算。
        limit: 2_000,
        ..ReflexionOptions::default()
    };
    let view = reflexion_view(graph, spec, &options);
    let mut adjacency: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in &view.edges {
        if edge.src != edge.dst {
            adjacency
                .entry(edge.src.clone())
                .or_default()
                .insert(edge.dst.clone());
        }
    }
    adjacency
}

/// 邻接表上 `start` 能否有向到达 `target`(BFS + 有序集合,确定性遍历)。
fn reaches(adjacency: &BTreeMap<String, BTreeSet<String>>, start: &str, target: &str) -> bool {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut queue: VecDeque<&str> = VecDeque::new();
    queue.push_back(start);
    seen.insert(start);
    while let Some(node) = queue.pop_front() {
        for next in adjacency.get(node).into_iter().flatten() {
            if next == target {
                return true;
            }
            if seen.insert(next.as_str()) {
                queue.push_back(next.as_str());
            }
        }
    }
    false
}

/// 拟议依赖预检:动笔前判定 `from → to` 是否违背架构规则、是否会成环,并给出合法替代。
///
/// 纯函数(只读内存图 + 规则),`wasm32` 下同样可用;判据与 [`reflexion_view`] 一致:
/// `[[forbid]]` 优先于模式,`allowlist` 下未声明的跨模块依赖一律拒绝。
pub fn check_proposed_dependency(
    graph: &Graph,
    spec: &ArchSpec,
    request: &ProposedCheckRequest,
) -> ProposedCheckResult {
    let from_module = resolve_module_endpoint(spec, &request.from);
    let to_module = resolve_module_endpoint(spec, &request.to);
    let relation = request.relation;
    let mut result = ProposedCheckResult {
        verdict: ProposedVerdict::UnmappedEndpoint,
        from_module: from_module.clone(),
        to_module: to_module.clone(),
        relation: relation.map(|relation| relation.as_str().to_string()),
        creates_module_cycle: false,
        reason: String::new(),
        allowed_targets: Vec::new(),
        suggested_bridges: Vec::new(),
    };
    let (Some(from), Some(to)) = (from_module, to_module) else {
        result.reason = match (&result.from_module, &result.to_module) {
            (None, Some(_)) => format!(
                "起点 `{}` 没命中任何 [[modules]];用模块 ID 或已归档的文件路径重试",
                request.from
            ),
            (Some(_), None) => format!(
                "终点 `{}` 没命中任何 [[modules]];用模块 ID 或已归档的文件路径重试",
                request.to
            ),
            _ => format!(
                "起点 `{}` 与终点 `{}` 都没命中任何 [[modules]];用模块 ID 或已归档的文件路径重试",
                request.from, request.to
            ),
        };
        return result;
    };

    if from == to {
        result.verdict = ProposedVerdict::SameModule;
        result.reason = format!("{from} 内部依赖,模块级规则不约束");
        return result;
    }

    // 起点当前允许依赖的全部目标(确定性升序)。
    let mut allowed_targets: BTreeSet<String> = BTreeSet::new();
    match spec.mode {
        ArchMode::Allowlist => {
            for rule in &spec.allow {
                if rule.from != from || !relation.is_none_or(|relation| rule.accepts(relation)) {
                    continue;
                }
                if pair_allowed(spec, &from, &rule.to, relation) {
                    allowed_targets.insert(rule.to.clone());
                }
            }
        }
        ArchMode::Denylist => {
            for module in &spec.modules {
                if module.id != from && pair_allowed(spec, &from, &module.id, relation) {
                    allowed_targets.insert(module.id.clone());
                }
            }
        }
    }
    result.allowed_targets = allowed_targets.into_iter().collect();

    // 成环判定:当前图里是否已存在 `to → … → from`。
    let adjacency = module_adjacency(graph, spec);
    result.creates_module_cycle = reaches(&adjacency, &to, &from);

    let forbidden = spec.forbid.iter().find(|rule| {
        (rule.from == from || rule.from == "*")
            && (rule.to == to || rule.to == "*")
            && relation.is_none_or(|relation| rule.accepts(relation))
    });
    if let Some(rule) = forbidden {
        result.verdict = ProposedVerdict::DeniedByForbid;
        result.reason = rule.reason.clone().unwrap_or_else(|| {
            let relation = relation
                .map(|relation| format!(" [{}]", relation.as_str()))
                .unwrap_or_default();
            format!("[[forbid]] 明确禁止 {} → {}{relation}", rule.from, rule.to)
        });
        result.suggested_bridges = suggested_bridges(spec, &from, &to, relation);
        return result;
    }

    if spec.mode == ArchMode::Allowlist
        && !spec.allow.iter().any(|rule| {
            rule.from == from
                && rule.to == to
                && relation.is_none_or(|relation| rule.accepts(relation))
        })
    {
        result.verdict = ProposedVerdict::DeniedByAllowlist;
        result.reason = format!(
            "allowlist 模式下没有声明 {from} → {to} 的 [[allow]];先加规则或改走合法中转模块"
        );
        result.suggested_bridges = suggested_bridges(spec, &from, &to, relation);
        return result;
    }

    result.verdict = ProposedVerdict::Allowed;
    result.reason = if result.creates_module_cycle {
        format!("未违背规则,但会在模块级形成循环依赖:{to} → {from} 已有可达回路")
    } else {
        format!("规则允许 {from} → {to}")
    };
    result
}

/// 合法中转模块:同时满足 `from → mid` 与 `mid → to` 的模块 ID(升序,最多 3 个)。
fn suggested_bridges(
    spec: &ArchSpec,
    from: &str,
    to: &str,
    relation: Option<Relation>,
) -> Vec<String> {
    spec.modules
        .iter()
        .map(|module| module.id.clone())
        .filter(|mid| mid != from && mid != to)
        .filter(|mid| {
            pair_allowed(spec, from, mid, relation) && pair_allowed(spec, mid, to, relation)
        })
        // 声明顺序不是确定性顺序:先收进有序集合再取前 N 个。
        .collect::<BTreeSet<String>>()
        .into_iter()
        .take(MAX_SUGGESTED_BRIDGES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Confidence, Edge, Node};

    fn file(path: &str) -> Node {
        Node::file(path)
    }

    fn link(src: &str, dst: &str, relation: Relation, line: u32) -> Edge {
        Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: format!("file:{src}"),
            dst: format!("file:{dst}"),
            relation,
            confidence: Confidence::Extracted,
            file: Some(src.to_string()),
            line,
        }
    }

    fn spec(mode: ArchMode) -> ArchSpec {
        ArchSpec {
            version: 1,
            mode,
            modules: vec![
                ArchModule {
                    id: "core".into(),
                    label: "核心".into(),
                    include: vec!["crates/core/**".into()],
                    exclude: vec!["crates/core/tests/**".into()],
                },
                ArchModule {
                    id: "web".into(),
                    label: "工作台".into(),
                    include: vec!["web/**".into()],
                    exclude: Vec::new(),
                },
                ArchModule {
                    id: "server".into(),
                    label: "Bridge".into(),
                    include: vec!["crates/server/**".into()],
                    exclude: Vec::new(),
                },
            ],
            allow: vec![ArchRule {
                from: "web".into(),
                to: "server".into(),
                relations: vec!["calls_endpoint".into()],
                reason: None,
            }],
            forbid: vec![ArchRule {
                from: "core".into(),
                to: "*".into(),
                relations: Vec::new(),
                reason: Some("core 不得依赖宿主".into()),
            }],
        }
    }

    #[test]
    fn glob_matcher_supports_double_star_segment_and_question() {
        assert!(glob_match("crates/**", "crates/a/src/lib.rs"));
        assert!(glob_match("crates/*/src/lib.rs", "crates/a/src/lib.rs"));
        assert!(!glob_match("crates/*/lib.rs", "crates/a/src/lib.rs"));
        assert!(glob_match("**/tests/**", "crates/a/tests/it.rs"));
        assert!(glob_match("**/tests/**", "tests/it.rs"));
        assert!(glob_match("src/?.rs", "src/a.rs"));
        assert!(!glob_match("src/?.rs", "src/ab.rs"));
        assert!(glob_match("crates/**/mod.rs", "crates/a/src/orders/mod.rs"));
        assert!(!glob_match("crates/a/**", "crates/ab/src/lib.rs"));
    }

    #[test]
    fn glob_matcher_stays_linear_on_pathological_patterns() {
        // 多通配符 + 长路径:递归回溯版会指数级展开,迭代版必须瞬间返回。
        let pattern = "**/*a*a*a*a*a*a*a*a*a*a*b";
        let path = "x/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(!glob_match(pattern, path));
        assert!(glob_match("**/*a*a*b", "x/aaab"));
        assert!(glob_match("**/**/**/lib.rs", "a/b/c/lib.rs"));
        assert!(!glob_match("**/**/**/lib.rs", "a/b/c/main.rs"));
    }

    #[test]
    fn spec_validation_reports_structural_problems() {
        let mut broken = spec(ArchMode::Allowlist);
        broken.version = 9;
        broken.modules[1].id = "core".into();
        broken.modules[2].include.clear();
        broken.allow.push(ArchRule {
            from: "ghost".into(),
            to: "core".into(),
            relations: vec!["not_a_relation".into()],
            reason: None,
        });
        let problems = broken.validate();
        assert!(problems.iter().any(|problem| problem.contains("version")));
        assert!(problems.iter().any(|problem| problem.contains("重复")));
        assert!(problems.iter().any(|problem| problem.contains("include")));
        assert!(problems.iter().any(|problem| problem.contains("ghost")));
        assert!(problems.iter().any(|problem| problem.contains("未知关系")));
        assert!(spec(ArchMode::Allowlist).validate().is_empty());
    }

    #[test]
    fn module_matching_prefers_declaration_order_and_exclude() {
        let spec = spec(ArchMode::Allowlist);
        assert_eq!(
            spec.module_of("web/src/App.tsx").map(|m| m.id.as_str()),
            Some("web")
        );
        assert_eq!(
            spec.module_of("crates/core/src/lib.rs")
                .map(|m| m.id.as_str()),
            Some("core")
        );
        assert!(spec.module_of("crates/core/tests/it.rs").is_none());
        assert!(spec.module_of("docs/design.md").is_none());
    }

    #[test]
    fn allowlist_marks_undeclared_dependencies_divergent_with_evidence() {
        let mut graph = Graph::new();
        for path in [
            "crates/core/src/lib.rs",
            "crates/server/src/api.rs",
            "web/src/client.ts",
        ] {
            graph.add_node(file(path));
        }
        graph.add_edge(link(
            "web/src/client.ts",
            "crates/server/src/api.rs",
            Relation::CallsEndpoint,
            12,
        ));
        graph.add_edge(link(
            "crates/server/src/api.rs",
            "crates/core/src/lib.rs",
            Relation::Calls,
            40,
        ));
        let view = reflexion_view(
            &graph,
            &spec(ArchMode::Allowlist),
            &ReflexionOptions::default(),
        );
        assert_eq!(view.summary.divergent_count, 1);
        assert_eq!(view.summary.convergent_count, 1);
        let divergent = view
            .edges
            .iter()
            .find(|edge| edge.state == ReflexionState::Divergent)
            .expect("违规边");
        assert_eq!(
            (divergent.src.as_str(), divergent.dst.as_str()),
            ("server", "core")
        );
        assert!(divergent.reason.is_some());
        assert_eq!(divergent.sample_callsites[0].line, 40);
        let forbidden = view
            .edges
            .iter()
            .find(|edge| edge.src == "web")
            .expect("web 边");
        assert_eq!(forbidden.state, ReflexionState::Convergent);
    }

    #[test]
    fn allowlist_checks_every_relation_on_an_allowed_pair() {
        let mut graph = Graph::new();
        for path in ["web/src/client.ts", "crates/server/src/api.rs"] {
            graph.add_node(file(path));
        }
        // 同一方向:一条 `[[allow]]` 声明过的 calls_endpoint,加上一条没声明的 imports。
        graph.add_edge(link(
            "web/src/client.ts",
            "crates/server/src/api.rs",
            Relation::CallsEndpoint,
            12,
        ));
        graph.add_edge(link(
            "web/src/client.ts",
            "crates/server/src/api.rs",
            Relation::Imports,
            3,
        ));
        let view = reflexion_view(
            &graph,
            &spec(ArchMode::Allowlist),
            &ReflexionOptions::default(),
        );
        assert_eq!(view.edges.len(), 1, "{:#?}", view.edges);
        assert_eq!(
            view.edges[0].state,
            ReflexionState::Divergent,
            "同方向夹带未授权关系也算违规:{}",
            view.edges[0]
                .reason
                .clone()
                .unwrap_or_else(|| "<无原因>".to_string())
        );
        assert!(view.edges[0].relation_counts.contains_key("imports"));

        // 同一对模块按关系分拆成两条 [[allow]] 是合法写法:不该报重复,也不该互相掩盖 Absent。
        let mut split = spec(ArchMode::Allowlist);
        split.allow = vec![
            ArchRule {
                from: "web".into(),
                to: "server".into(),
                relations: vec!["calls_endpoint".into()],
                reason: None,
            },
            ArchRule {
                from: "web".into(),
                to: "server".into(),
                relations: vec!["imports".into()],
                reason: None,
            },
        ];
        assert!(split.warnings().is_empty(), "{:?}", split.warnings());
        let view = reflexion_view(&graph, &split, &ReflexionOptions::default());
        assert_eq!(view.summary.divergent_count, 0, "{:#?}", view.edges);
        assert_eq!(view.summary.absent_count, 0, "{:#?}", view.absent_rules);
    }

    #[test]
    fn denylist_only_reports_forbidden_edges() {
        let mut graph = Graph::new();
        for path in ["crates/core/src/lib.rs", "crates/server/src/api.rs"] {
            graph.add_node(file(path));
        }
        graph.add_edge(link(
            "crates/core/src/lib.rs",
            "crates/server/src/api.rs",
            Relation::Calls,
            7,
        ));
        let view = reflexion_view(
            &graph,
            &spec(ArchMode::Denylist),
            &ReflexionOptions::default(),
        );
        assert_eq!(view.summary.divergent_count, 1);
        let edge = &view.edges[0];
        assert_eq!(edge.reason.as_deref(), Some("core 不得依赖宿主"));
    }

    #[test]
    fn absent_and_unmapped_are_reported_honestly() {
        let mut graph = Graph::new();
        for path in [
            "crates/server/src/api.rs",
            "docs/tool.rs",
            "crates/core/src/lib.rs",
        ] {
            graph.add_node(file(path));
        }
        graph.add_edge(link(
            "crates/server/src/api.rs",
            "crates/core/src/lib.rs",
            Relation::Calls,
            3,
        ));
        let view = reflexion_view(
            &graph,
            &spec(ArchMode::Allowlist),
            &ReflexionOptions::default(),
        );
        // web → server 规则没有真实边。
        assert_eq!(view.summary.absent_count, 1);
        assert_eq!(view.absent_rules[0].from, "web");
        assert_eq!(view.absent_rules[0].to, "server");
        // docs/tool.rs 不属于任何模块。
        assert_eq!(view.summary.unmapped_files, 1);
        assert_eq!(view.unmapped_files[0].file, "docs/tool.rs");
        assert_eq!(view.unmapped_files[0].group, "docs");
        assert_eq!(view.summary.mapped_files, 2);
    }

    #[test]
    fn violations_only_filters_edges_but_keeps_summary() {
        let mut graph = Graph::new();
        for path in [
            "crates/core/src/lib.rs",
            "crates/server/src/api.rs",
            "web/src/client.ts",
        ] {
            graph.add_node(file(path));
        }
        graph.add_edge(link(
            "web/src/client.ts",
            "crates/server/src/api.rs",
            Relation::CallsEndpoint,
            1,
        ));
        graph.add_edge(link(
            "crates/server/src/api.rs",
            "crates/core/src/lib.rs",
            Relation::Calls,
            2,
        ));
        let view = reflexion_view(
            &graph,
            &spec(ArchMode::Allowlist),
            &ReflexionOptions {
                violations_only: true,
                ..ReflexionOptions::default()
            },
        );
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].state, ReflexionState::Divergent);
        assert_eq!(view.summary.convergent_count, 1);
    }

    #[test]
    fn relation_filters_gate_forbid_rules() {
        let mut graph = Graph::new();
        for path in ["crates/core/src/lib.rs", "crates/server/src/api.rs"] {
            graph.add_node(file(path));
        }
        graph.add_edge(link(
            "crates/core/src/lib.rs",
            "crates/server/src/api.rs",
            Relation::WritesTable,
            9,
        ));
        let mut spec = spec(ArchMode::Allowlist);
        spec.forbid[0].relations = vec!["writes_table".into()];
        let view = reflexion_view(&graph, &spec, &ReflexionOptions::default());
        assert_eq!(view.summary.forbidden_count, 1);
        assert_eq!(view.edges[0].reason.as_deref(), Some("core 不得依赖宿主"));
    }

    #[test]
    fn arch_init_draft_is_deterministic_toml() {
        let mut graph = Graph::new();
        for path in [
            "crates/core/src/lib.rs",
            "crates/core/src/graph.rs",
            "crates/web/src/api.rs",
            "crates/web/src/client.rs",
        ] {
            graph.add_node(file(path));
        }
        for index in 0..2 {
            let left = if index == 0 {
                "crates/core/src/lib.rs"
            } else {
                "crates/core/src/graph.rs"
            };
            let right = if index == 0 {
                "crates/web/src/api.rs"
            } else {
                "crates/web/src/client.rs"
            };
            graph.add_edge(link(left, right, Relation::Imports, index as u32 + 1));
        }
        graph.add_edge(link(
            "crates/core/src/lib.rs",
            "crates/core/src/graph.rs",
            Relation::Calls,
            5,
        ));
        let options = ArchInitOptions::default();
        let first = arch_init_draft(&graph, &options);
        let second = arch_init_draft(&graph, &options);
        assert_eq!(first, second);
        assert!(first.contains("version = 1"));
        assert!(first.contains("mode = \"allowlist\""));
        assert!(first.contains("[[modules]]"));
        assert!(first.contains("[[allow]]"));
        // 草案必须能被解析回等价结构。
        let parsed = crate::view::arch_toml::parse_arch_spec(&first).expect("草案可解析");
        assert!(parsed.validate().is_empty());
        assert!(parsed.modules.len() >= 2);
    }

    /// 拟议预检夹具:`b → a` 已存在,`c` 是 a/b 之间的合法中转。
    fn proposed_graph() -> Graph {
        let mut graph = Graph::new();
        for path in ["a/src/x.rs", "b/src/y.rs", "c/src/z.rs"] {
            graph.add_node(Node::file_with_meta(path, 10, Some("rust")));
        }
        for (id, label, file, line) in [
            ("a/src/x.rs::from_a", "from_a", "a/src/x.rs", 2u32),
            ("b/src/y.rs::from_b", "from_b", "b/src/y.rs", 2),
            ("c/src/z.rs::from_c", "from_c", "c/src/z.rs", 2),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind: crate::graph::NodeKind::Function,
                file: file.into(),
                line,
                end_line: line + 1,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        // 现状:b 依赖 a。于是"拟议 a → b"会闭合一条 a → b → a 的回路。
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "b/src/y.rs::from_b".into(),
            dst: "a/src/x.rs::from_a".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("b/src/y.rs".into()),
            line: 5,
        });
        graph
    }

    fn proposed_spec(forbid_a_to_b: bool) -> ArchSpec {
        let module = |id: &str| ArchModule {
            id: id.into(),
            include: vec![format!("{id}/**")],
            ..ArchModule::default()
        };
        let rule = |from: &str, to: &str| ArchRule {
            from: from.into(),
            to: to.into(),
            ..ArchRule::default()
        };
        ArchSpec {
            version: ARCH_SPEC_VERSION,
            mode: ArchMode::Allowlist,
            modules: vec![module("a"), module("b"), module("c")],
            allow: if forbid_a_to_b {
                vec![rule("a", "b"), rule("c", "b"), rule("a", "c")]
            } else {
                vec![rule("c", "b"), rule("a", "c")]
            },
            forbid: if forbid_a_to_b {
                vec![ArchRule {
                    from: "a".into(),
                    to: "b".into(),
                    // 只约束 calls:imports 走 allowlist 判定,用来验证关系粒度。
                    relations: vec!["calls".into()],
                    reason: Some("禁止 a 依赖 b".into()),
                }]
            } else {
                Vec::new()
            },
        }
    }

    fn propose(
        graph: &Graph,
        spec: &ArchSpec,
        from: &str,
        to: &str,
        relation: Option<Relation>,
    ) -> ProposedCheckResult {
        check_proposed_dependency(
            graph,
            spec,
            &ProposedCheckRequest {
                from: from.into(),
                to: to.into(),
                relation,
            },
        )
    }

    #[test]
    fn proposed_dependency_detects_forbid_allowlist_cycle_and_bridges() {
        let graph = proposed_graph();
        let spec = proposed_spec(false);

        // 1) 模块 ID 输入 + allowlist 允许。
        let allowed = propose(&graph, &spec, "a", "c", Some(Relation::Calls));
        assert_eq!(allowed.verdict, ProposedVerdict::Allowed, "{allowed:?}");
        assert_eq!(allowed.from_module.as_deref(), Some("a"));
        assert_eq!(allowed.to_module.as_deref(), Some("c"));
        assert_eq!(allowed.allowed_targets, vec!["c".to_string()]);
        assert!(!allowed.creates_module_cycle);
        assert!(allowed.suggested_bridges.is_empty());

        // 2) 文件路径输入同样解析到模块。
        let by_file = propose(&graph, &spec, "a/src/x.rs", "c/src/z.rs", None);
        assert_eq!(by_file.verdict, ProposedVerdict::Allowed, "{by_file:?}");
        assert_eq!(by_file.from_module.as_deref(), Some("a"));
        assert_eq!(by_file.to_module.as_deref(), Some("c"));

        // 3) allowlist 拒绝 + 推荐合法中转 c。
        let denied = propose(&graph, &spec, "b", "c", None);
        assert_eq!(
            denied.verdict,
            ProposedVerdict::DeniedByAllowlist,
            "{denied:?}"
        );
        assert!(denied.reason.contains("allowlist"), "{}", denied.reason);
        // 这份规则里没有 b 开头的 [[allow]],连合法中转都没有:如实留空,不编造建议。
        assert!(denied.suggested_bridges.is_empty(), "{denied:?}");
        assert!(!denied.creates_module_cycle);

        // 4) forbid 优先于模式:即使 allowlist 声明了 a → b 也要拒。
        let forbidding = proposed_spec(true);
        let forbidden = propose(&graph, &forbidding, "a", "b", None);
        assert_eq!(
            forbidden.verdict,
            ProposedVerdict::DeniedByForbid,
            "{forbidden:?}"
        );
        assert_eq!(forbidden.reason, "禁止 a 依赖 b");
        assert_eq!(forbidden.suggested_bridges, vec!["c".to_string()]);
        // 5) 关系粒度:forbid 只约束 calls,imports 走 allowlist 放行;
        //    放行同时因为当前图已有 b → a 而报出成环告警。
        let cycle = propose(&graph, &forbidding, "a", "b", Some(Relation::Imports));
        assert_eq!(cycle.verdict, ProposedVerdict::Allowed, "{cycle:?}");
        assert!(cycle.creates_module_cycle, "{cycle:?}");
        assert!(cycle.reason.contains("循环依赖"), "{}", cycle.reason);
        // forbid 不限定关系时同一对边直接拒(calls 命中).
        let restricted = propose(&graph, &forbidding, "a", "b", Some(Relation::Calls));
        assert_eq!(restricted.verdict, ProposedVerdict::DeniedByForbid);

        // 6) 两端同模块:放行。
        let same = propose(&graph, &spec, "a/src/x.rs", "a/src/other.rs", None);
        assert_eq!(same.verdict, ProposedVerdict::SameModule, "{same:?}");
        assert!(!same.creates_module_cycle);

        // 7) 未归档端点:说清楚是哪一端没命中。
        let unmapped = propose(&graph, &spec, "a", "d", None);
        assert_eq!(unmapped.verdict, ProposedVerdict::UnmappedEndpoint);
        assert!(unmapped.reason.contains("`d`"), "{}", unmapped.reason);
        let both = propose(&graph, &spec, "x", "y", None);
        assert_eq!(both.verdict, ProposedVerdict::UnmappedEndpoint);
        assert!(both.reason.contains("都没命中"), "{}", both.reason);
    }
    /// 拟议预检第二组夹具:模块声明顺序与字母序相反,反方向边只存在于测试文件。
    fn propose_spec_descending() -> ArchSpec {
        let module = |id: &str| ArchModule {
            id: id.into(),
            include: vec![format!("{id}/**")],
            ..ArchModule::default()
        };
        let rule = |from: &str, to: &str| ArchRule {
            from: from.into(),
            to: to.into(),
            ..ArchRule::default()
        };
        ArchSpec {
            version: ARCH_SPEC_VERSION,
            mode: ArchMode::Allowlist,
            // 声明顺序故意是 z → a,用来验证中转建议按字母序而不是声明顺序输出。
            modules: vec![
                module("z_mid"),
                module("a_mid"),
                module("web"),
                module("core"),
            ],
            allow: vec![
                rule("web", "z_mid"),
                rule("z_mid", "core"),
                rule("web", "a_mid"),
                rule("a_mid", "core"),
            ],
            forbid: vec![ArchRule {
                from: "web".into(),
                to: "core".into(),
                relations: Vec::new(),
                reason: Some("前端不得直接调用核心".into()),
            }],
        }
    }

    fn propose_graph_with_test_only_reverse_edge() -> Graph {
        let mut graph = Graph::new();
        for path in ["web/src/app.ts", "core/src/lib.rs"] {
            graph.add_node(Node::file_with_meta(path, 10, Some("rust")));
        }
        // 反方向边只出现在测试文件里:隐藏测试时不该被算进模块可达图。
        graph.add_node(Node::file_with_meta(
            "core/tests/back_test.rs",
            10,
            Some("rust"),
        ));
        for (id, label, file, line) in [
            ("web/src/app.ts::caller", "caller", "web/src/app.ts", 2u32),
            ("core/src/lib.rs::run", "run", "core/src/lib.rs", 2),
            (
                "core/tests/back_test.rs::back",
                "back",
                "core/tests/back_test.rs",
                2,
            ),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind: crate::graph::NodeKind::Function,
                file: file.into(),
                line,
                end_line: line + 1,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "core/tests/back_test.rs::back".into(),
            dst: "web/src/app.ts::caller".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("core/tests/back_test.rs".into()),
            line: 5,
        });
        graph
    }

    #[test]
    fn proposed_dependency_ignores_test_only_edges_and_sorts_bridges() {
        let graph = propose_graph_with_test_only_reverse_edge();
        let spec = propose_spec_descending();
        let result = propose(&graph, &spec, "web", "core", None);

        // 测试文件里的 core → web 不该把 `web → core` 误判成环。
        assert_eq!(
            result.verdict,
            ProposedVerdict::DeniedByForbid,
            "{result:?}"
        );
        assert!(
            !result.creates_module_cycle,
            "测试代码的跨模块边不该参与成环判定: {result:?}"
        );
        // 中转建议按模块 ID 升序,而不是按 [[modules]] 声明顺序(z_mid 在前)。
        assert_eq!(
            result.suggested_bridges,
            vec!["a_mid".to_string(), "z_mid".to_string()],
            "{result:?}"
        );
    }
}
