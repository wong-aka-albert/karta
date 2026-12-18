//! 架构规则模型、纯路径匹配与逻辑反射计算。
//!
//! 本模块只消费图模型与文件级依赖扫描，不依赖领域引擎或 `view/mod.rs`；
//! 领域引擎与反射下游共享这里的规则/反射类型，依赖方向单向。

use std::collections::{BTreeMap, BTreeSet};

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};

use karta_analysis::query::PathEdge;
use karta_model::filter::FilterOptions;
use karta_model::graph::{Graph, NodeKind, Relation};
use karta_model::hierarchy::group_of;

use super::file_graph::{compare_evidence, dependency_links};
use super::graph_util::symbol_counts;

/// 支持的配置版本。v1 配置没有兼容层，加载时必须显式迁移。
pub const ARCH_SPEC_VERSION: u32 = 2;
/// 默认规则文件名。
pub const ARCH_SPEC_FILE: &str = "karta.arch.toml";
/// 默认边预算。
pub const DEFAULT_REFLEXION_LIMIT: usize = 200;
/// `allowlist` 模式下未声明依赖时的**固定** reason。
///
/// 下游(SARIF 规则分类等)要精确区分"命中 `[[forbid]]`"与"allowlist 未授权",
/// 而 `[[forbid]].reason` 是用户自定义文本——用 `contains("allowlist")` 会误判。
/// 文案对齐 v2 配置：授权写在各域的 `allowed_dependencies`。
pub const ALLOWLIST_VIOLATION_REASON: &str = "allowlist 模式下未在 allowed_dependencies 声明";
/// 默认每个模块列出的文件数。
pub const DEFAULT_MODULE_FILES: usize = 20;
/// 默认未归档文件列表上限。
pub const DEFAULT_UNMAPPED_LIMIT: usize = 200;

/// 规则模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchMode {
    /// 只允许 `allowed_dependencies` 声明过的跨域依赖(推荐)。
    #[default]
    Allowlist,
    /// 默认放行,只拦截 `[[forbid]]`。
    Denylist,
}

/// 领域类型：闭合业务域或可被任意域依赖的开放底座。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchDomainKind {
    /// 普通业务域。
    #[default]
    Closed,
    /// `SharedKernel` / `Infra` 等开放底座。
    Open,
}

/// 自动发现算法的权重与分辨率；全部有稳定默认值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscoveryConfig {
    /// 结构亲和通道权重。
    pub struct_weight: f64,
    /// 稀疏词法通道权重。
    pub lexical_weight: f64,
    /// Git 共变通道权重。
    pub cochange_weight: f64,
    /// 共变时间衰减半衰期。
    pub cochange_half_life_days: u32,
    /// SArF Dedication 扇入衰减指数。
    pub sarf_beta: f64,
    /// PPR 重启概率。
    pub ppr_alpha: f64,
    /// Leiden CPM 分辨率。
    pub leiden_gamma: f64,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            struct_weight: 0.55,
            lexical_weight: 0.25,
            cochange_weight: 0.20,
            cochange_half_life_days: 180,
            sarf_beta: 1.0,
            ppr_alpha: 0.25,
            leiden_gamma: 0.05,
        }
    }
}

/// 表、路由和事件主题等业务资产锚点。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DomainAnchors {
    /// 规范表名或表族。
    pub tables: Vec<String>,
    /// HTTP 路由前缀。
    pub route_prefixes: Vec<String>,
    /// 事件主题或前缀。
    pub topics: Vec<String>,
}

/// 一条领域出边授权，支持字符串与对象两种 TOML 写法。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum AllowedDepSpec {
    /// `"core"` 或 `"order::api"`。
    Name(String),
    /// `{ target = "order::api", relations = ["calls"] }`。
    Detailed {
        /// 目标域，可附 `::api` 封装约束。
        target: String,
        /// 空数组表示全部关系。
        #[serde(default)]
        relations: Vec<String>,
    },
}

impl Serialize for AllowedDepSpec {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut state = serializer.serialize_struct("AllowedDepSpec", 2)?;
        state.serialize_field("target", self.target())?;
        state.serialize_field("relations", &self.relations())?;
        state.end()
    }
}

impl Default for AllowedDepSpec {
    fn default() -> Self {
        Self::Name(String::new())
    }
}

impl AllowedDepSpec {
    /// 目标文本（可能带 `::api`）。
    pub fn target(&self) -> &str {
        match self {
            Self::Name(target) | Self::Detailed { target, .. } => target,
        }
    }

    /// 授权关系。
    pub fn relations(&self) -> &[String] {
        match self {
            Self::Name(_) => &[],
            Self::Detailed { relations, .. } => relations,
        }
    }

    /// 是否仅允许访问目标域的导出门面。
    pub fn api_only(&self) -> bool {
        self.target()
            .rsplit_once("::")
            .is_some_and(|(base, suffix)| !base.is_empty() && suffix == "api")
    }

    /// 去掉 `::api` 后的目标域 ID。
    pub fn target_domain(&self) -> &str {
        self.target()
            .strip_suffix("::api")
            .unwrap_or_else(|| self.target())
    }

    /// 是否接受指定关系。
    pub fn accepts(&self, relation: Relation) -> bool {
        self.relations().is_empty()
            || self
                .relations()
                .iter()
                .any(|entry| entry == relation.as_str())
    }
}

/// 一个有序业务域声明。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchDomain {
    /// 从 `[domains.<id>]` 表名注入的稳定 ID。
    pub id: String,
    /// 展示名；缺省用 `id`。
    pub label: String,
    /// 闭合业务域或开放底座。
    pub kind: ArchDomainKind,
    /// P0 不可覆盖的归属种子。
    pub locked: bool,
    /// 归属文件 glob。
    #[serde(alias = "include")]
    pub include_globs: Vec<String>,
    /// 排除 glob（精确 `pinned_files` 除外）。
    #[serde(alias = "exclude")]
    pub exclude_globs: Vec<String>,
    /// 精确工作区相对路径，优先于所有 glob。
    pub pinned_files: Vec<String>,
    /// 对外门面 glob，供 `::api` 授权与泄露检测使用。
    pub exported_api_globs: Vec<String>,
    /// 显式业务资产锚点。
    pub anchors: DomainAnchors,
    /// 当前域允许依赖的目标。
    pub allowed_dependencies: Vec<AllowedDepSpec>,
}

impl ArchDomain {
    /// 展示名(缺省回落到 id)。
    pub fn display_label(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.id
        } else {
            &self.label
        }
    }

    /// 文件是否由本域精确锁定。
    pub fn pins(&self, file: &str) -> bool {
        let file = file.replace('\\', "/");
        self.pinned_files
            .iter()
            .any(|pinned| pinned.replace('\\', "/") == file)
    }

    /// 文件是否属于本域：精确 pin 优先，其次先 exclude 再 include。
    pub fn matches(&self, file: &str) -> bool {
        if self.pins(file) {
            return true;
        }
        if self
            .exclude_globs
            .iter()
            .any(|pattern| glob_match(pattern, file))
        {
            return false;
        }
        self.include_globs
            .iter()
            .any(|pattern| glob_match(pattern, file))
    }

    /// 是否属于显式对外 API 门面。
    pub fn is_exported_api(&self, file: &str) -> bool {
        self.exported_api_globs
            .iter()
            .any(|pattern| glob_match(pattern, file))
    }
}

/// 旧 Rust API 名称保留为类型别名；配置格式的 v1 已彻底移除。
pub type ArchModule = ArchDomain;

/// 同时接受 TOML 的 `[domains.<id>]` 映射与 JSON 的有序数组。
fn deserialize_domains<'de, D>(deserializer: D) -> std::result::Result<Vec<ArchDomain>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum DomainInput {
        Map(BTreeMap<String, ArchDomain>),
        List(Vec<ArchDomain>),
    }
    let domains = match DomainInput::deserialize(deserializer)? {
        DomainInput::Map(map) => map
            .into_iter()
            .map(|(id, mut domain)| {
                domain.id = id;
                domain
            })
            .collect(),
        DomainInput::List(domains) => domains,
    };
    Ok(domains)
}

/// 一条内部授权投影或 `[[forbid]]` 规则。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// 架构规则全集。只有 `domains` / `discovery` / `forbid` 会进入配置与 JSON 合约。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchSpec {
    /// 配置版本(当前只支持 2)。
    pub version: u32,
    /// 规则模式。
    pub mode: ArchMode,
    /// 领域发现参数。
    pub discovery: DiscoveryConfig,
    /// 逻辑域(声明顺序即 glob 重叠仲裁顺序)。
    #[serde(deserialize_with = "deserialize_domains")]
    pub domains: Vec<ArchDomain>,
    /// 旧 Rust 调用方使用的非 API 授权投影；TOML/JSON 均不读写此字段。
    ///
    /// `parse_arch_spec` 会从 `allowed_dependencies` 重建它，核心算法则同时读取
    /// v2 领域授权与开放域语义。保留该投影可避免破坏基线等既有内部 API。
    #[serde(skip)]
    pub allow: Vec<ArchRule>,
    /// 禁止的跨域依赖。
    pub forbid: Vec<ArchRule>,
}

impl Default for ArchSpec {
    fn default() -> Self {
        Self {
            version: ARCH_SPEC_VERSION,
            mode: ArchMode::Allowlist,
            discovery: DiscoveryConfig::default(),
            domains: Vec::new(),
            allow: Vec::new(),
            forbid: Vec::new(),
        }
    }
}

impl ArchSpec {
    /// 规范化关系、路径与锚点；不改变领域声明顺序。
    pub fn normalize(&mut self) {
        for rule in self.allow.iter_mut().chain(self.forbid.iter_mut()) {
            normalize_rule(rule);
        }
        for domain in &mut self.domains {
            domain.id = domain.id.trim().to_string();
            domain.label = domain.label.trim().to_string();
            normalize_patterns(&mut domain.include_globs);
            normalize_patterns(&mut domain.exclude_globs);
            normalize_patterns(&mut domain.pinned_files);
            normalize_patterns(&mut domain.exported_api_globs);
            normalize_patterns(&mut domain.anchors.tables);
            normalize_patterns(&mut domain.anchors.route_prefixes);
            normalize_patterns(&mut domain.anchors.topics);
            for dependency in &mut domain.allowed_dependencies {
                let target = dependency.target().trim().to_string();
                match dependency {
                    AllowedDepSpec::Name(name) => *name = target,
                    AllowedDepSpec::Detailed {
                        target: slot,
                        relations,
                    } => {
                        *slot = target;
                        normalize_relations(relations);
                    }
                }
            }
        }
        self.discovery.leiden_gamma = self.discovery.leiden_gamma.clamp(0.01, 0.5);
    }

    /// 从 v2 非 API 授权重建旧的内部只读投影。
    pub fn rebuild_allow_rules(&mut self) {
        self.allow = self
            .domains
            .iter()
            .flat_map(|domain| {
                domain
                    .allowed_dependencies
                    .iter()
                    .filter(|dependency| !dependency.api_only())
                    .map(|dependency| ArchRule {
                        from: domain.id.clone(),
                        to: dependency.target_domain().to_string(),
                        relations: dependency.relations().to_vec(),
                        reason: None,
                    })
            })
            .collect();
    }

    /// 结构校验：一次性返回版本、域、目标与关系问题。
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.version != ARCH_SPEC_VERSION {
            problems.push(format!(
                "version 必须为 {ARCH_SPEC_VERSION}，当前为 {}；请迁移到 [domains.<id>] + allowed_dependencies，v1 不再兼容",
                self.version
            ));
        }
        if self.domains.is_empty() {
            problems.push("至少需要一个 [domains.<id>]".to_string());
        }
        // 先收集完整 ID 集，再检查授权，允许声明顺序中的前向引用。
        let ids: BTreeSet<&str> = self
            .domains
            .iter()
            .map(|domain| domain.id.trim())
            .filter(|id| !id.is_empty())
            .collect();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for domain in &self.domains {
            if domain.id.trim().is_empty() {
                problems.push("存在缺少 id 的领域".to_string());
            } else if !seen.insert(domain.id.trim()) {
                problems.push(format!("领域 id 重复:{}", domain.id));
            }
            if domain.include_globs.is_empty()
                && domain.pinned_files.is_empty()
                && domain.kind != ArchDomainKind::Open
            {
                problems.push(format!(
                    "领域 {} 缺少 include_globs/pinned_files",
                    domain.id
                ));
            }
            for dependency in &domain.allowed_dependencies {
                let target = dependency.target_domain();
                if target.is_empty() || !ids.contains(target) {
                    problems.push(format!(
                        "领域 {} 的 allowed_dependencies 指向未声明目标:{}",
                        domain.id, target
                    ));
                }
                for relation in dependency.relations() {
                    if relation_token(relation).is_none() {
                        problems.push(format!(
                            "领域 {} → {} 含未知关系:{relation}",
                            domain.id, target
                        ));
                    }
                }
            }
        }
        let known = |id: &str| id == "*" || ids.contains(id);
        for (index, rule) in self.allow.iter().enumerate() {
            let label = format!("第 {} 条内部授权", index + 1);
            if !known(rule.from.trim()) || !known(rule.to.trim()) {
                problems.push(format!(
                    "{label} 指向未声明领域:{} → {}",
                    rule.from, rule.to
                ));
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
                problems.push(format!("{label} 的 from 指向未声明领域:{}", rule.from));
            }
            if !known(rule.to.trim()) {
                problems.push(format!("{label} 的 to 指向未声明领域:{}", rule.to));
            }
            for relation in &rule.relations {
                if relation_token(relation).is_none() {
                    problems.push(format!("{label} 含未知关系:{relation}"));
                }
            }
        }
        let discovery = &self.discovery;
        for (name, value) in [
            ("struct_weight", discovery.struct_weight),
            ("lexical_weight", discovery.lexical_weight),
            ("cochange_weight", discovery.cochange_weight),
            ("sarf_beta", discovery.sarf_beta),
        ] {
            if !value.is_finite() || value < 0.0 {
                problems.push(format!("discovery.{name} 必须是有限非负数"));
            }
        }
        if !discovery.ppr_alpha.is_finite() || !(0.0..=1.0).contains(&discovery.ppr_alpha) {
            problems.push("discovery.ppr_alpha 必须位于 0..=1".to_string());
        }
        if discovery.cochange_half_life_days == 0 {
            problems.push("discovery.cochange_half_life_days 必须大于 0".to_string());
        }
        problems
    }

    /// 不阻断加载的重复授权提醒。
    pub fn warnings(&self) -> Vec<String> {
        let rules = self.explicit_rules();
        let mut warnings = Vec::new();
        for (index, rule) in rules.iter().enumerate() {
            let covered = rules[..index].iter().any(|previous| {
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
                    "重复的 allowed_dependencies:{} → {}(后一条被前一条覆盖)",
                    rule.from, rule.to
                ));
            }
        }
        warnings
    }

    /// 显式授权（含 `::api`，目标投影为基础域 ID）。
    pub fn explicit_rules(&self) -> Vec<ArchRule> {
        let mut rules = self.allow.clone();
        for domain in &self.domains {
            for dependency in &domain.allowed_dependencies {
                let rule = ArchRule {
                    from: domain.id.clone(),
                    to: dependency.target_domain().to_string(),
                    relations: dependency.relations().to_vec(),
                    reason: dependency
                        .api_only()
                        .then(|| "仅限 exported API".to_string()),
                };
                if dependency.api_only()
                    || !rules.iter().any(|existing| {
                        existing.from == rule.from
                            && existing.to == rule.to
                            && existing.relations == rule.relations
                    })
                {
                    rules.push(rule);
                }
            }
        }
        rules
    }

    /// 模块级拟议检查是否允许（`::api` 在这里只校验目标存在）。
    pub fn allows_dependency(&self, from: &str, to: &str, relation: Relation) -> bool {
        if self
            .allow
            .iter()
            .any(|rule| rule.from == from && rule.to == to && rule.accepts(relation))
            || self
                .domain(to)
                .is_some_and(|domain| domain.kind == ArchDomainKind::Open)
        {
            return true;
        }
        self.domain(from).is_some_and(|domain| {
            domain
                .allowed_dependencies
                .iter()
                .any(|dependency| dependency.target_domain() == to && dependency.accepts(relation))
        })
    }

    /// 文件级校验：`::api` 授权不能访问目标域内部文件。
    pub fn allows_file_dependency(
        &self,
        from: &str,
        to: &str,
        target_file: &str,
        relation: Relation,
    ) -> bool {
        if self
            .allow
            .iter()
            .any(|rule| rule.from == from && rule.to == to && rule.accepts(relation))
            || self
                .domain(to)
                .is_some_and(|domain| domain.kind == ArchDomainKind::Open)
        {
            return true;
        }
        let Some(source) = self.domain(from) else {
            return false;
        };
        source.allowed_dependencies.iter().any(|dependency| {
            dependency.target_domain() == to
                && dependency.accepts(relation)
                && (!dependency.api_only()
                    || self
                        .domain(to)
                        .is_some_and(|target| target.is_exported_api(target_file)))
        })
    }

    /// 是否存在接受该关系的 API 限定授权。
    pub fn allows_api_dependency(&self, from: &str, to: &str, relation: Relation) -> bool {
        self.domain(from).is_some_and(|domain| {
            domain.allowed_dependencies.iter().any(|dependency| {
                dependency.api_only()
                    && dependency.target_domain() == to
                    && dependency.accepts(relation)
            })
        })
    }

    /// 是否存在针对目标域的 API 限定授权。
    pub fn has_api_rule(&self, from: &str, to: &str) -> bool {
        self.domain(from).is_some_and(|domain| {
            domain
                .allowed_dependencies
                .iter()
                .any(|dependency| dependency.api_only() && dependency.target_domain() == to)
        })
    }

    /// 文件命中的全部领域（用于重叠告警）。
    pub fn matching_domains(&self, file: &str) -> Vec<&ArchDomain> {
        self.domains
            .iter()
            .filter(|domain| domain.matches(file))
            .collect()
    }

    /// 旧命名别名。
    pub fn matching_modules(&self, file: &str) -> Vec<&ArchDomain> {
        self.matching_domains(file)
    }

    /// 文件归属：跨域精确 pin 优先，其余按声明顺序最先匹配。
    pub fn domain_of(&self, file: &str) -> Option<&ArchDomain> {
        self.domains
            .iter()
            .find(|domain| domain.pins(file))
            .or_else(|| self.domains.iter().find(|domain| domain.matches(file)))
    }

    /// 旧命名别名。
    pub fn module_of(&self, file: &str) -> Option<&ArchDomain> {
        self.domain_of(file)
    }

    /// 按 ID 找领域。
    pub fn domain(&self, id: &str) -> Option<&ArchDomain> {
        self.domains.iter().find(|domain| domain.id == id)
    }

    /// 旧命名别名。
    pub fn module(&self, id: &str) -> Option<&ArchDomain> {
        self.domain(id)
    }
}

fn normalize_relations(relations: &mut Vec<String>) {
    for relation in relations.iter_mut() {
        *relation = relation.trim().to_ascii_lowercase();
    }
    relations.sort();
    relations.dedup();
}

fn normalize_rule(rule: &mut ArchRule) {
    normalize_relations(&mut rule.relations);
    rule.from = rule.from.trim().to_string();
    rule.to = rule.to.trim().to_string();
}

fn normalize_patterns(patterns: &mut Vec<String>) {
    for pattern in patterns.iter_mut() {
        *pattern = pattern.trim().replace('\\', "/");
    }
    patterns.retain(|pattern| !pattern.is_empty());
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
        Relation::ManifestDep,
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
    /// `allowed_dependencies` 规则数。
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

    // 重叠告警枚举全部命中项；真实归属统一走 ArchSpec::domain_of，确保跨域 pin 全局优先。
    let mut module_of_file: BTreeMap<String, String> = BTreeMap::new();
    let mut overlapping: BTreeSet<String> = BTreeSet::new();
    for file in &files {
        if spec.matching_modules(file).len() > 1 {
            overlapping.insert(file.clone());
        }
        if let Some(domain) = spec.domain_of(file) {
            module_of_file.insert(file.clone(), domain.id.clone());
        }
    }
    for file in &overlapping {
        let ids: Vec<&str> = spec
            .matching_modules(file)
            .into_iter()
            .map(|module| module.id.as_str())
            .collect();
        let assigned = module_of_file.get(file).map_or("未归档", String::as_str);
        warnings.push(format!(
            "文件 {file} 同时命中多个领域({})，按全局 pin 优先、其后声明顺序归入 {assigned}",
            ids.join(", ")
        ));
    }

    // 文件级依赖 → 模块级聚合。
    let links = dependency_links(graph, &options.filters);
    type ReflexionProjection = (
        Vec<PathEdge>,
        BTreeMap<String, usize>,
        BTreeSet<(String, String)>,
    );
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
        entry.2.insert((
            link.evidence.relation.as_str().to_string(),
            link.dst_file.clone(),
        ));
    }

    let mut edges: Vec<ReflexionEdge> = Vec::new();
    let mut divergent = 0usize;
    let mut forbidden_edges = 0usize;
    let mut convergent = 0usize;
    for ((src, dst), (mut samples, relation_counts, targets)) in aggregated {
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
            // 每个「关系 + 目标文件」都必须被授权；仅放行聚合边会掩盖夹带的内部访问。
            let allowed = !targets.is_empty()
                && targets.iter().all(|(token, target_file)| {
                    relation_token(token).is_some_and(|relation| {
                        spec.allows_file_dependency(&src, &dst, target_file, relation)
                            || (spec.allows_api_dependency(&src, &dst, relation)
                                && spec.domain(&dst).is_some_and(|target| {
                                    // 显式 exported_api_globs 是唯一门面边界；只有未配置时才回退语言约定。
                                    target.exported_api_globs.is_empty()
                                        && is_public_facade(target_file)
                                }))
                    })
                });
            if allowed {
                (ReflexionState::Convergent, None)
            } else {
                let reason = if spec.has_api_rule(&src, &dst) {
                    format!("{src} 仅获准依赖 {dst}::api，实际访问了未导出的内部文件")
                } else {
                    ALLOWLIST_VIOLATION_REASON.to_string()
                };
                (ReflexionState::Divergent, Some(reason))
            }
        } else {
            (ReflexionState::Convergent, None)
        };
        if state == ReflexionState::Divergent {
            divergent += 1;
        } else {
            convergent += 1;
        }
        samples.sort_by(compare_evidence);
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
    let explicit_rules = spec.explicit_rules();
    for rule in &explicit_rules {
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
    let symbol_counts = symbol_counts(graph, &options.filters);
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
        .domains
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
                include: module.include_globs.clone(),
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
        module_count: spec.domains.len(),
        file_count: files.len(),
        mapped_files: module_of_file.len(),
        unmapped_files: unmapped_count,
        convergent_count: convergent,
        divergent_count: divergent,
        forbidden_count: forbidden_edges,
        absent_count: absent_rules.len(),
        allow_rules: explicit_rules.len(),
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

/// 语言级公开门面路径约定。调用方还需满足跨域生产入边（显式 glob 除外）。
pub(crate) fn is_public_facade(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if lower.ends_with(".proto") || matches!(name, "openapi.yaml" | "openapi.yml" | "openapi.json")
    {
        return true;
    }
    if matches!(
        name,
        "lib.rs" | "__init__.py" | "index.ts" | "index.tsx" | "index.js" | "index.jsx"
    ) {
        return true;
    }
    if matches!(name, "mod.rs" | "index.mts" | "index.cts") {
        return true;
    }
    if (lower.ends_with(".h") || lower.ends_with(".hh") || lower.ends_with(".hpp"))
        && lower.split('/').any(|segment| segment == "include")
    {
        return true;
    }
    if lower.ends_with(".go") {
        return !is_private_path(&lower);
    }
    if lower.ends_with(".java") {
        return !is_private_path(&lower);
    }
    false
}

pub(crate) fn is_private_path(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    segments.contains(&"internal")
        || lower.contains(".internal.")
        || segments.contains(&"private")
        || lower
            .rsplit('/')
            .next()
            .is_some_and(|name| name.starts_with('_') && name != "__init__.py")
}
