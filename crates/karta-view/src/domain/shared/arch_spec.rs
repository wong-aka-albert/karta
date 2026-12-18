//! 架构规则模型、纯路径匹配与逻辑反射计算。
//!
//! 本模块只消费图模型与文件级依赖扫描，不依赖领域引擎或任何门面文件；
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
    /// 可选父域 ID；缺省表示顶层域。保持表名与 ID 稳定，只改变逻辑层级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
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

/// `::api` 门面边界判定结果（从叶子域沿 `parent` 链上溯到目标祖先）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiSurfaceCheck {
    /// 链上存在显式 `exported_api_globs` 且命中目标文件。
    Matched,
    /// 链上存在显式 `exported_api_globs` 但未命中（拒绝访问）。
    Rejected,
    /// 链上皆未显式配置 `exported_api_globs`（允许回退语言级门面约定）。
    Unconfigured,
}

/// 逻辑域轻层级索引：按需从 `&[ArchDomain]` 构造，不落盘、不序列化。
///
/// 缺失父节点不会被当作有效祖先；所有上溯方法都带 visited 防护，即使输入未校验
/// 也不会因自指/环而死循环。
pub struct DomainTree<'a> {
    by_id: BTreeMap<&'a str, &'a ArchDomain>,
    children: BTreeMap<&'a str, Vec<&'a str>>,
}

impl<'a> DomainTree<'a> {
    /// 构建索引；忽略空 ID，仅把指向已声明域的 parent 计入 children。
    pub fn build(domains: &'a [ArchDomain]) -> Self {
        let mut by_id = BTreeMap::new();
        for domain in domains {
            if !domain.id.trim().is_empty() {
                by_id.insert(domain.id.as_str(), domain);
            }
        }
        let mut children = BTreeMap::<&'a str, Vec<&'a str>>::new();
        for domain in domains {
            let Some(parent) = domain.parent.as_deref() else {
                continue;
            };
            if by_id.contains_key(parent) && parent != domain.id.as_str() {
                children.entry(parent).or_default().push(domain.id.as_str());
            }
        }
        Self { by_id, children }
    }

    /// 已知节点 ID 对应的领域引用。
    pub fn get(&self, id: &str) -> Option<&'a ArchDomain> {
        self.by_id.get(id).copied()
    }

    /// 有效父域（父节点必须已在本次构建的领域集合中）。
    pub fn parent(&self, id: &str) -> Option<&'a str> {
        let domain = self.by_id.get(id)?;
        let parent = domain.parent.as_deref()?;
        (parent != id && self.by_id.contains_key(parent)).then_some(parent)
    }

    /// 根到该域的边数；根节点为 0，未知 ID 也按 0 处理，环上溯有 visited 防护。
    pub fn depth(&self, id: &str) -> usize {
        let mut depth = 0usize;
        let mut current = id;
        let mut visited = BTreeSet::new();
        while visited.insert(current) {
            let Some(parent) = self.parent(current) else {
                break;
            };
            depth += 1;
            current = parent;
        }
        depth
    }

    /// 是否存在直接子域。
    pub fn has_children(&self, id: &str) -> bool {
        self.children
            .get(id)
            .is_some_and(|children| !children.is_empty())
    }

    /// 沿 parent 链上溯到根；无父/未知 ID 返回自身，环上有 visited 防护。
    pub fn root_of<'b>(&'b self, id: &'b str) -> &'b str {
        let mut current = match self.by_id.get(id) {
            Some(domain) => domain.id.as_str(),
            None => return id,
        };
        let mut visited = BTreeSet::new();
        while visited.insert(current) {
            let Some(parent) = self.parent(current) else {
                break;
            };
            current = parent;
        }
        current
    }

    /// `id` 是否位于 `ancestor` 子树内（含自身）。
    pub fn in_subtree(&self, id: &str, ancestor: &str) -> bool {
        if id == ancestor {
            return true;
        }
        let mut current = id;
        let mut visited = BTreeSet::new();
        while visited.insert(current) {
            let Some(parent) = self.parent(current) else {
                return false;
            };
            if parent == ancestor {
                return true;
            }
            current = parent;
        }
        false
    }

    /// 两域是否处于同一祖孙链（用于区分“子域细化”与“跨分支重叠”）。
    pub fn is_same_lineage(&self, a: &str, b: &str) -> bool {
        self.in_subtree(a, b) || self.in_subtree(b, a)
    }

    /// 按“叶子域 → 沿 parent 链上溯至 target（含 target）”顺序检查显式导出 API 门面。
    ///
    /// 遇到的第一个非空 `exported_api_globs` 即作出 Matched/Rejected 决定；整条链
    /// 都没配置时返回 `Unconfigured`，交调用方回退语言门面约定。
    pub fn api_surface_result(
        &self,
        leaf_id: &str,
        target_ancestor: &str,
        file: &str,
    ) -> ApiSurfaceCheck {
        let mut current = leaf_id;
        let mut visited = BTreeSet::new();
        while visited.insert(current) {
            let Some(domain) = self.by_id.get(current).copied() else {
                break;
            };
            if !domain.exported_api_globs.is_empty() {
                return if domain.is_exported_api(file) {
                    ApiSurfaceCheck::Matched
                } else {
                    ApiSurfaceCheck::Rejected
                };
            }
            if current == target_ancestor {
                break;
            }
            let Some(parent) = self.parent(current) else {
                break;
            };
            current = parent;
        }
        ApiSurfaceCheck::Unconfigured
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
            domain.parent = domain
                .parent
                .as_deref()
                .map(str::trim)
                .filter(|parent| !parent.is_empty())
                .map(str::to_string);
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
        let raw_parents: BTreeMap<&str, &str> = self
            .domains
            .iter()
            .filter_map(|domain| {
                let id = domain.id.trim();
                let parent = domain.parent.as_deref()?.trim();
                (!id.is_empty() && !parent.is_empty()).then_some((id, parent))
            })
            .collect();
        let parent_ids: BTreeSet<&str> = raw_parents
            .iter()
            .filter(|(child, parent)| child != parent && ids.contains(*parent))
            .map(|(_, parent)| *parent)
            .collect();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for domain in &self.domains {
            let id = domain.id.trim();
            if id.is_empty() {
                problems.push("存在缺少 id 的领域".to_string());
            } else if !seen.insert(id) {
                problems.push(format!("领域 id 重复:{}", domain.id));
            }
            if let Some(parent) = domain
                .parent
                .as_deref()
                .map(str::trim)
                .filter(|parent| !parent.is_empty())
            {
                if parent == id {
                    problems.push(format!("领域 {id} 的 parent 不能指向自身"));
                } else if !ids.contains(parent) {
                    problems.push(format!("领域 {id} 的 parent 指向未声明领域:{parent}"));
                } else if !id.is_empty() {
                    let mut current = id;
                    let mut visited = BTreeSet::new();
                    while let Some(next) = raw_parents.get(current).copied() {
                        if next == id || !visited.insert(next) {
                            problems.push(format!("领域 {id} 的 parent 链存在环"));
                            break;
                        }
                        current = next;
                    }
                }
            }
            if domain.include_globs.is_empty()
                && domain.pinned_files.is_empty()
                && domain.kind != ArchDomainKind::Open
                && !parent_ids.contains(id)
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

    /// 不阻断加载的重复授权、层级与纯容器提醒。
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
        let tree = DomainTree::build(&self.domains);
        for domain in &self.domains {
            let depth = tree.depth(&domain.id);
            if depth > 3 {
                warnings.push(format!(
                    "领域 {} 的层级深度为 {depth}，建议保持 2–3 层以维持视图可读性",
                    domain.id
                ));
            }
            if domain.include_globs.is_empty()
                && domain.pinned_files.is_empty()
                && tree.has_children(&domain.id)
                && !domain.allowed_dependencies.is_empty()
            {
                warnings.push(format!(
                    "领域 {} 是纯分组容器，allowed_dependencies 不会自动被子域继承",
                    domain.id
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
    ///
    /// `allowed_dependencies` 只对声明它的来源域自身生效（不向下继承）；目标域
    /// 按 `DomainTree::in_subtree` 展开到整个子树。
    pub fn allows_dependency(&self, from: &str, to: &str, relation: Relation) -> bool {
        let tree = DomainTree::build(&self.domains);
        if self.allow.iter().any(|rule| {
            rule.from == from
                && (rule.to == "*" || tree.in_subtree(to, &rule.to))
                && rule.accepts(relation)
        }) || self
            .domain(to)
            .is_some_and(|domain| domain.kind == ArchDomainKind::Open)
        {
            return true;
        }
        self.domain(from).is_some_and(|domain| {
            domain.allowed_dependencies.iter().any(|dependency| {
                dependency.accepts(relation) && tree.in_subtree(to, dependency.target_domain())
            })
        })
    }

    /// 文件级校验：`::api` 授权不能访问目标域内部文件。
    ///
    /// 源域自身的 `allowed_dependencies` 决定目标子树；目标带 `::api` 时通过
    /// `DomainTree::api_surface_result` 从叶子域向目标祖先上溯显式导出 glob，
    /// 整条链未配置时才回退语言级公开门面约定。
    pub fn allows_file_dependency(
        &self,
        from: &str,
        to: &str,
        target_file: &str,
        relation: Relation,
    ) -> bool {
        let tree = DomainTree::build(&self.domains);
        if self.allow.iter().any(|rule| {
            rule.from == from
                && (rule.to == "*" || tree.in_subtree(to, &rule.to))
                && rule.accepts(relation)
        }) || self
            .domain(to)
            .is_some_and(|domain| domain.kind == ArchDomainKind::Open)
        {
            return true;
        }
        let Some(source) = self.domain(from) else {
            return false;
        };
        source.allowed_dependencies.iter().any(|dependency| {
            if !dependency.accepts(relation) || !tree.in_subtree(to, dependency.target_domain()) {
                return false;
            }
            if !dependency.api_only() {
                return true;
            }
            match tree.api_surface_result(to, dependency.target_domain(), target_file) {
                ApiSurfaceCheck::Matched => true,
                ApiSurfaceCheck::Rejected => false,
                ApiSurfaceCheck::Unconfigured => is_public_facade(target_file),
            }
        })
    }

    /// 是否存在接受该关系、且目标落在目标域子树内的 API 限定授权。
    pub fn allows_api_dependency(&self, from: &str, to: &str, relation: Relation) -> bool {
        let tree = DomainTree::build(&self.domains);
        self.domain(from).is_some_and(|domain| {
            domain.allowed_dependencies.iter().any(|dependency| {
                dependency.api_only()
                    && tree.in_subtree(to, dependency.target_domain())
                    && dependency.accepts(relation)
            })
        })
    }

    /// 是否存在针对目标域（或其祖先目标）的 API 限定授权。
    pub fn has_api_rule(&self, from: &str, to: &str) -> bool {
        let tree = DomainTree::build(&self.domains);
        self.domain(from).is_some_and(|domain| {
            domain.allowed_dependencies.iter().any(|dependency| {
                dependency.api_only() && tree.in_subtree(to, dependency.target_domain())
            })
        })
    }

    /// 文件命中的全部领域（用于重叠告警；同支细化在反射侧不再告警）。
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

    /// 文件归属：全局精确 pin 优先，其后最深 locked 命中、最深 matches 命中，
    /// 同深度按声明顺序取先声明者。
    ///
    /// 返回唯一胜出域（即使多个未锁定域同时匹配，也不保留多候选列表）：领域引擎种子、
    /// 增量锁定判定与 reflexion 归属检查共用这一结论，避免不同管线对同一文件各认一个主域。
    pub fn domain_of(&self, file: &str) -> Option<&ArchDomain> {
        if let Some(pinned) = self.domains.iter().find(|domain| domain.pins(file)) {
            return Some(pinned);
        }
        let tree = DomainTree::build(&self.domains);
        let deepest_matching = |locked_only: bool| -> Option<&ArchDomain> {
            let mut best: Option<(&ArchDomain, usize)> = None;
            for domain in &self.domains {
                if locked_only && !domain.locked {
                    continue;
                }
                if !domain.matches(file) {
                    continue;
                }
                let depth = tree.depth(&domain.id);
                if best.is_none_or(|(_, best_depth)| depth > best_depth) {
                    best = Some((domain, depth));
                }
            }
            best.map(|(domain, _)| domain)
        };
        deepest_matching(true).or_else(|| deepest_matching(false))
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

/// 无损规则求值结果：不含作用域筛选、违规筛选或展示预算截断。
///
/// 领域投影、成环判定、CLI 门禁与 SARIF 都消费这一层的事实；只有面向界面的
/// [`ReflexionView`] 才经过 [`ReflexionEvaluation::into_view`] 做预算投影。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflexionEvaluation {
    /// 全部声明模块及其完整文件成员（未按 `max_files` 截断）。
    pub modules: Vec<ReflexionModule>,
    /// 全量跨模块边，按 `(src, dst)` 确定性升序。
    pub edges: Vec<ReflexionEdge>,
    /// 全量缺失/过期规则。
    pub absent_rules: Vec<AbsentRule>,
    /// 全部未归档文件，按 `(link_count 降序, file 升序)` 排序。
    pub unmapped_files: Vec<UnmappedFile>,
    /// 由过滤后的图算出的完整汇总。
    pub summary: ReflexionSummary,
    /// 配置级与归属重叠提醒。
    pub warnings: Vec<String>,
}

/// `(src, dst)` → `(规则状态, 违规原因)` 的稳定映射类型。
pub type ReflexionEdgeStates = BTreeMap<(String, String), (ReflexionState, Option<String>)>;

impl ReflexionEvaluation {
    /// 稳定的 `(src, dst)` → 规则状态/原因映射，供治理画布给聚合边判态。
    pub fn edge_states(&self) -> ReflexionEdgeStates {
        self.edges
            .iter()
            .map(|edge| {
                (
                    (edge.src.clone(), edge.dst.clone()),
                    (edge.state, edge.reason.clone()),
                )
            })
            .collect()
    }

    /// 转为不含边预算的规则视图，供 CLI 门禁、基线、SARIF 消费全量边。
    pub fn into_unbounded_view(self, max_files: usize, max_unmapped: usize) -> ReflexionView {
        let max_files = max_files.max(1);
        let max_unmapped = max_unmapped.max(1);
        let modules = self
            .modules
            .into_iter()
            .map(|mut module| {
                module.files.truncate(max_files);
                module
            })
            .collect();
        let mut unmapped_files = self.unmapped_files;
        unmapped_files.truncate(max_unmapped);
        ReflexionView {
            modules,
            edges: self.edges,
            absent_rules: self.absent_rules,
            unmapped_files,
            summary: self.summary,
            warnings: self.warnings,
            truncated: false,
        }
    }

    /// 展示预算投影：仅在此层应用作用域、违规过滤与预算截断。
    pub fn into_view(self, options: &ReflexionOptions) -> ReflexionView {
        let scope = options
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|scope| !scope.is_empty());
        let mut modules: Vec<ReflexionModule> = self
            .modules
            .into_iter()
            .filter(|module| match scope {
                None => true,
                Some(scope) => {
                    module.id == scope
                        || module.id.starts_with(scope)
                        || module.files.iter().any(|file| file.starts_with(scope))
                }
            })
            .collect();
        let visible_modules: BTreeSet<String> =
            modules.iter().map(|module| module.id.clone()).collect();

        let mut edges = self.edges;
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

        let mut absent_rules = self.absent_rules;
        if options.violations_only {
            edges.retain(|edge| edge.state == ReflexionState::Divergent);
            absent_rules.clear();
        }
        // 展示预算吃紧时先保留违规；同态内仍按 (src, dst) 确定性排序。
        edges.sort_by(|left, right| {
            let left_priority = usize::from(left.state != ReflexionState::Divergent);
            let right_priority = usize::from(right.state != ReflexionState::Divergent);
            left_priority
                .cmp(&right_priority)
                .then_with(|| left.src.cmp(&right.src))
                .then_with(|| left.dst.cmp(&right.dst))
        });
        let limit = options.clamped_limit();
        let truncated = edges.len() > limit;
        edges.truncate(limit);

        let max_files = options.max_files.max(1);
        for module in &mut modules {
            module.files.truncate(max_files);
        }
        let mut unmapped_files: Vec<UnmappedFile> = self
            .unmapped_files
            .into_iter()
            .filter(|file| scope.is_none_or(|scope| file.file.starts_with(scope)))
            .collect();
        unmapped_files.truncate(options.clamped_unmapped());

        ReflexionView {
            modules,
            edges,
            absent_rules,
            unmapped_files,
            summary: self.summary,
            warnings: self.warnings,
            truncated,
        }
    }
}

/// 无损求值：按给定过滤口径计算完整模块、全量边、缺失规则与未归档文件。
pub fn evaluate_reflexion(
    graph: &Graph,
    spec: &ArchSpec,
    filters: &FilterOptions,
) -> ReflexionEvaluation {
    let mut warnings = spec.warnings();
    let tree = DomainTree::build(&spec.domains);
    let files: Vec<String> = {
        let mut files: Vec<String> = graph
            .nodes()
            .filter(|node| node.kind == NodeKind::File && filters.allows_node(node))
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
        let matches = spec.matching_modules(file);
        // 同一父链上的父子覆盖是合法细化，只有跨分支重叠才告警。
        let cross_branch = matches.iter().enumerate().any(|(index, left)| {
            matches[index + 1..]
                .iter()
                .any(|right| !tree.is_same_lineage(&left.id, &right.id))
        });
        if cross_branch {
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
            "文件 {file} 同时命中多个领域({})，按全局 pin 优先、最深 locked/matches 与声明顺序归入 {assigned}",
            ids.join(", ")
        ));
    }

    // 文件级依赖 → 模块级聚合。
    let links = dependency_links(graph, filters);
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
            let from_matches = rule.from == "*" || tree.in_subtree(&src, &rule.from);
            let to_matches = rule.to == "*" || tree.in_subtree(&dst, &rule.to);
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
            // `allows_file_dependency` 已统一处理父链上溯与 Unconfigured 的语言门面回退。
            let allowed = !targets.is_empty()
                && targets.iter().all(|(token, target_file)| {
                    relation_token(token).is_some_and(|relation| {
                        spec.allows_file_dependency(&src, &dst, target_file, relation)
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
                && tree.in_subtree(&edge.dst, &rule.to)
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
    let symbol_counts = symbol_counts(graph, filters);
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
    let modules: Vec<ReflexionModule> = spec
        .domains
        .iter()
        .map(|module| {
            let mut members: Vec<&String> = files_by_module
                .get(module.id.as_str())
                .cloned()
                .unwrap_or_default();
            members.sort();
            let files: Vec<String> = members.iter().map(|file| (*file).clone()).collect();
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

    // 未归档文件：完整保留，由展示投影决定是否按作用域与预算裁剪。
    let mut unmapped_all: Vec<UnmappedFile> = files
        .iter()
        .filter(|file| !module_of_file.contains_key(*file))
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

    let summary = ReflexionSummary {
        module_count: spec.domains.len(),
        file_count: files.len(),
        mapped_files: module_of_file.len(),
        unmapped_files: unmapped_all.len(),
        convergent_count: convergent,
        divergent_count: divergent,
        forbidden_count: forbidden_edges,
        absent_count: absent_rules.len(),
        allow_rules: explicit_rules.len(),
        forbid_rules: spec.forbid.len(),
    };

    ReflexionEvaluation {
        modules,
        edges,
        absent_rules,
        unmapped_files: unmapped_all,
        summary,
        warnings,
    }
}

/// 计算逻辑反射的展示投影（无损求值后按 [`ReflexionOptions`] 做预算裁剪）。
pub fn reflexion_view(graph: &Graph, spec: &ArchSpec, options: &ReflexionOptions) -> ReflexionView {
    evaluate_reflexion(graph, spec, &options.filters).into_view(options)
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

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, Node};

    fn domain(id: &str, parent: Option<&str>, globs: &[&str]) -> ArchDomain {
        ArchDomain {
            id: id.into(),
            label: id.into(),
            parent: parent.map(str::to_string),
            include_globs: globs.iter().map(|glob| (*glob).to_string()).collect(),
            ..ArchDomain::default()
        }
    }

    fn built(mut spec: ArchSpec) -> ArchSpec {
        spec.normalize();
        spec.rebuild_allow_rules();
        spec
    }

    #[test]
    fn domain_tree_resolves_parent_depth_subtree_and_lineage() {
        let domains = vec![
            domain("root", None, &["root/**"]),
            domain("child", Some("root"), &["root/child/**"]),
            domain("leaf", Some("child"), &["root/child/leaf/**"]),
            domain("sibling", Some("root"), &["root/sibling/**"]),
            domain("orphan", Some("missing"), &["orphan/**"]),
        ];
        let tree = DomainTree::build(&domains);
        assert_eq!(tree.parent("child"), Some("root"));
        assert_eq!(tree.parent("orphan"), None, "缺失父节点不生效");
        assert_eq!(tree.depth("root"), 0);
        assert_eq!(tree.depth("leaf"), 2);
        assert_eq!(tree.root_of("leaf"), "root");
        assert_eq!(tree.root_of("missing"), "missing");
        assert!(tree.has_children("root"));
        assert!(tree.has_children("child"));
        assert!(!tree.has_children("leaf"));
        assert!(tree.in_subtree("leaf", "root"));
        assert!(tree.in_subtree("leaf", "leaf"));
        assert!(!tree.in_subtree("leaf", "sibling"));
        assert!(tree.is_same_lineage("child", "leaf"));
        assert!(tree.is_same_lineage("leaf", "root"));
        assert!(!tree.is_same_lineage("leaf", "sibling"));
    }

    #[test]
    fn domain_tree_api_surface_climbs_parents_and_child_override_wins() {
        let mut root = domain("root", None, &["root/**"]);
        root.exported_api_globs = vec!["root/api/**".into()];
        let mut child = domain("child", Some("root"), &["root/child/**"]);
        child.exported_api_globs = vec!["root/child/api/**".into()];
        let leaf = domain("leaf", Some("child"), &["root/child/leaf/**"]);
        let plain = domain("plain", Some("root"), &["root/plain/**"]);
        let plain_leaf = domain("plain_leaf", Some("plain"), &["root/plain/leaf/**"]);
        let domains = vec![root, child, leaf, plain, plain_leaf];
        let tree = DomainTree::build(&domains);

        assert_eq!(
            tree.api_surface_result("leaf", "root", "root/child/api/x.ts"),
            ApiSurfaceCheck::Matched
        );
        assert_eq!(
            tree.api_surface_result("leaf", "root", "root/child/internal/x.ts"),
            ApiSurfaceCheck::Rejected,
            "子域显式配置后不得回退到父域或语言约定"
        );
        assert_eq!(
            tree.api_surface_result("plain_leaf", "root", "root/api/x.ts"),
            ApiSurfaceCheck::Matched,
            "子域未配置时沿父链继承"
        );
        let plain_domains = vec![
            domain("plain", None, &["plain/**"]),
            domain("plain_leaf", Some("plain"), &["plain/leaf/**"]),
        ];
        let plain_tree = DomainTree::build(&plain_domains);
        assert_eq!(
            plain_tree.api_surface_result("plain_leaf", "plain", "plain/leaf/x.go"),
            ApiSurfaceCheck::Unconfigured
        );
    }

    #[test]
    fn validate_rejects_bad_parents_and_allows_pure_group_containers() {
        let valid = built(ArchSpec {
            domains: vec![
                domain("core", None, &[]),
                domain("model", Some("core"), &["crates/model/**"]),
            ],
            ..ArchSpec::default()
        });
        assert!(valid.validate().is_empty(), "{:?}", valid.validate());

        let missing_parent = built(ArchSpec {
            domains: vec![domain("child", Some("ghost"), &["child/**"])],
            ..ArchSpec::default()
        });
        assert!(
            missing_parent
                .validate()
                .iter()
                .any(|problem| problem.contains("parent") && problem.contains("ghost"))
        );

        let self_parent = built(ArchSpec {
            domains: vec![domain("selfish", Some("selfish"), &["selfish/**"])],
            ..ArchSpec::default()
        });
        assert!(
            self_parent
                .validate()
                .iter()
                .any(|problem| problem.contains("自身"))
        );

        let cyclic = built(ArchSpec {
            domains: vec![
                domain("a", Some("b"), &["a/**"]),
                domain("b", Some("c"), &["b/**"]),
                domain("c", Some("a"), &["c/**"]),
            ],
            ..ArchSpec::default()
        });
        assert!(
            cyclic
                .validate()
                .iter()
                .any(|problem| problem.contains("parent 链存在环"))
        );

        let empty_without_children = built(ArchSpec {
            domains: vec![domain("empty", None, &[])],
            ..ArchSpec::default()
        });
        assert!(
            empty_without_children
                .validate()
                .iter()
                .any(|problem| problem.contains("缺少 include_globs/pinned_files"))
        );
    }

    #[test]
    fn warnings_report_deep_hierarchy_and_pure_container_allowances() {
        let mut container = domain("root", None, &[]);
        container.allowed_dependencies = vec![AllowedDepSpec::Name("leaf4".into())];
        let mut spec = ArchSpec {
            domains: vec![
                container,
                domain("leaf1", Some("root"), &["a/**"]),
                domain("leaf2", Some("leaf1"), &["b/**"]),
                domain("leaf3", Some("leaf2"), &["c/**"]),
                domain("leaf4", Some("leaf3"), &["d/**"]),
            ],
            ..ArchSpec::default()
        };
        spec.normalize();
        spec.rebuild_allow_rules();
        let warnings = spec.warnings();
        assert!(warnings.iter().any(|warning| warning.contains("层级深度")));
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("纯分组容器") && warning.contains("不会自动"))
        );
        assert!(spec.validate().is_empty(), "{:?}", spec.validate());
    }

    #[test]
    fn domain_of_uses_pin_then_deepest_locked_then_deepest_match_then_declaration_order() {
        // 扁平声明顺序：先声明者胜。
        let flat = built(ArchSpec {
            domains: vec![
                domain("first", None, &["src/**"]),
                domain("second", None, &["src/**"]),
            ],
            ..ArchSpec::default()
        });
        assert_eq!(
            flat.domain_of("src/a.rs").map(|d| d.id.as_str()),
            Some("first")
        );

        // 同分支：更深的 matches 命中胜过先声明的父域。
        let deeper = built(ArchSpec {
            domains: vec![
                domain("parent", None, &["src/**"]),
                domain("child", Some("parent"), &["src/child/**"]),
            ],
            ..ArchSpec::default()
        });
        assert_eq!(
            deeper.domain_of("src/child/a.rs").map(|d| d.id.as_str()),
            Some("child")
        );

        // 最深 locked 命中优先于更深但非 locked 的 matches。
        let mut locked_parent = domain("locked_parent", None, &["src/**"]);
        locked_parent.locked = true;
        let locked_vs_match = built(ArchSpec {
            domains: vec![
                locked_parent,
                domain("unlocked_child", Some("locked_parent"), &["src/child/**"]),
            ],
            ..ArchSpec::default()
        });
        assert_eq!(
            locked_vs_match
                .domain_of("src/child/a.rs")
                .map(|d| d.id.as_str()),
            Some("locked_parent")
        );

        // 多个 locked 命中时取最深；精确 pin 全局优先于任意 locked 父域。
        let mut locked_root = domain("root", None, &["src/**"]);
        locked_root.locked = true;
        let mut locked_child = domain("child", Some("root"), &["src/child/**"]);
        locked_child.locked = true;
        let mut pin = domain("pin", None, &[]);
        pin.pinned_files = vec!["src/child/special.rs".into()];
        let deepest_locked = built(ArchSpec {
            domains: vec![locked_root, locked_child, pin],
            ..ArchSpec::default()
        });
        assert_eq!(
            deepest_locked
                .domain_of("src/child/a.rs")
                .map(|d| d.id.as_str()),
            Some("child")
        );
        assert_eq!(
            deepest_locked
                .domain_of("src/child/special.rs")
                .map(|d| d.id.as_str()),
            Some("pin")
        );
    }

    #[test]
    fn rules_expand_target_subtree_but_never_inherit_source_allowances() {
        let mut parent = domain("parent", None, &["parent/**"]);
        parent.allowed_dependencies = vec![AllowedDepSpec::Name("target".into())];
        let child = domain("child", Some("parent"), &["parent/child/**"]);
        let target = domain("target", None, &[]);
        let mut target_leaf = domain("target_leaf", Some("target"), &["target/leaf/**"]);
        target_leaf.exported_api_globs = vec!["target/api/**".into()];
        let target_leaf_for_api = target_leaf.clone();
        let spec = built(ArchSpec {
            domains: vec![parent, child, target, target_leaf],
            ..ArchSpec::default()
        });

        assert!(spec.allows_dependency("parent", "target_leaf", Relation::Imports));
        assert!(!spec.allows_dependency("child", "target_leaf", Relation::Imports));
        assert!(spec.allows_file_dependency(
            "parent",
            "target_leaf",
            "target/leaf/internal.rs",
            Relation::Imports
        ));

        let mut api_source = domain("api_source", None, &["api/**"]);
        api_source.allowed_dependencies = vec![
            AllowedDepSpec::Name("target::api".into()),
            AllowedDepSpec::Name("independent::api".into()),
        ];
        let mut independent_target = domain("independent", None, &[]);
        independent_target.exported_api_globs = vec!["indep/api/**".into()];
        let independent_leaf = domain("indep_leaf", Some("independent"), &["indep/leaf/**"]);
        let api_spec = built(ArchSpec {
            domains: vec![
                api_source,
                domain("target", None, &[]),
                target_leaf_for_api,
                independent_target,
                independent_leaf,
            ],
            ..ArchSpec::default()
        });
        assert!(api_spec.allows_file_dependency(
            "api_source",
            "target_leaf",
            "target/api/x.rs",
            Relation::Imports
        ));
        assert!(!api_spec.allows_file_dependency(
            "api_source",
            "target_leaf",
            "target/leaf/internal.rs",
            Relation::Imports
        ));
        assert!(api_spec.allows_file_dependency(
            "api_source",
            "indep_leaf",
            "indep/api/public.rs",
            Relation::Imports
        ));
        assert!(!api_spec.allows_file_dependency(
            "api_source",
            "indep_leaf",
            "indep/leaf/internal/private.rs",
            Relation::Imports
        ));
    }

    #[test]
    fn reflexion_expands_forbid_tree_and_absent_target_subtree() {
        let mut rust = domain("rust", Some("parsers"), &["crates/rust/**"]);
        rust.allowed_dependencies = vec![AllowedDepSpec::Name("core".into())];
        let spec = built(ArchSpec {
            domains: vec![
                domain("core", None, &[]),
                domain("model", Some("core"), &["crates/model/**"]),
                domain("parsers", None, &[]),
                rust,
                domain("js", Some("parsers"), &["crates/js/**"]),
            ],
            forbid: vec![ArchRule {
                from: "parsers".into(),
                to: "parsers".into(),
                relations: Vec::new(),
                reason: Some("解析器平权".into()),
            }],
            ..ArchSpec::default()
        });
        let make_edge = |src: &str, dst: &str| Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: format!("file:{src}"),
            dst: format!("file:{dst}"),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some(src.to_string()),
            line: 1,
        };
        let mut graph = Graph::new();
        for path in [
            "crates/rust/src/lib.rs",
            "crates/model/src/lib.rs",
            "crates/js/src/index.ts",
        ] {
            graph.add_node(Node::file(path));
        }
        graph.add_edge(make_edge(
            "crates/rust/src/lib.rs",
            "crates/model/src/lib.rs",
        ));
        graph.add_edge(make_edge(
            "crates/rust/src/lib.rs",
            "crates/js/src/index.ts",
        ));
        let view = reflexion_view(&graph, &spec, &ReflexionOptions::default());
        let edge = |src: &str, dst: &str| {
            view.edges
                .iter()
                .find(|edge| edge.src == src && edge.dst == dst)
                .expect("reflexion edge")
        };
        assert_eq!(edge("rust", "model").state, ReflexionState::Convergent);
        assert!(
            !view
                .absent_rules
                .iter()
                .any(|rule| rule.from == "rust" && rule.to == "core"),
            "rust → core 由 rust → model 真实边落地，不得误报 Absent"
        );
        let forbidden = edge("rust", "js");
        assert_eq!(forbidden.state, ReflexionState::Divergent);
        assert_eq!(forbidden.reason.as_deref(), Some("解析器平权"));
    }

    /// 201 条跨模块边：前 200 条按字典序为正常边，最后一条才被 forbid 命中。
    fn over_budget_graph() -> (Graph, ArchSpec) {
        let mut graph = Graph::new();
        let mut domains = vec![domain("a", None, &["a/**"])];
        graph.add_node(Node::file_with_meta("a/src/lib.rs", 10, Some("rust")));
        for index in 0..201 {
            let id = format!("m{index:03}");
            let path = format!("{id}/src/lib.rs");
            let glob = format!("{id}/**");
            domains.push(domain(&id, None, &[glob.as_str()]));
            graph.add_node(Node::file_with_meta(&path, 10, Some("rust")));
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: "file:a/src/lib.rs".into(),
                dst: format!("file:{path}"),
                relation: Relation::Imports,
                confidence: Confidence::Extracted,
                file: Some("a/src/lib.rs".into()),
                line: 1,
            });
        }
        let spec = built(ArchSpec {
            mode: ArchMode::Denylist,
            domains,
            forbid: vec![ArchRule {
                from: "a".into(),
                to: "m200".into(),
                relations: Vec::new(),
                reason: Some("第 201 条边也必须被审计".into()),
            }],
            ..ArchSpec::default()
        });
        (graph, spec)
    }

    #[test]
    fn full_evaluation_reports_violation_beyond_display_budget_and_projection_keeps_it_first() {
        let (graph, spec) = over_budget_graph();
        let filters = FilterOptions::default();
        let evaluation = evaluate_reflexion(&graph, &spec, &filters);

        assert_eq!(evaluation.edges.len(), 201);
        assert_eq!(evaluation.summary.convergent_count, 200);
        assert_eq!(evaluation.summary.divergent_count, 1);
        let tail = evaluation.edges.last().expect("第 201 条边");
        assert_eq!((tail.src.as_str(), tail.dst.as_str()), ("a", "m200"));
        assert_eq!(tail.state, ReflexionState::Divergent);
        let states = evaluation.edge_states();
        assert_eq!(
            states
                .get(&("a".to_string(), "m200".to_string()))
                .map(|(state, _)| *state),
            Some(ReflexionState::Divergent)
        );
        assert_eq!(
            evaluation
                .into_unbounded_view(usize::MAX, usize::MAX)
                .edges
                .len(),
            201,
            "CLI / SARIF 消费的无界视图不得丢第 201 条违规"
        );

        let projected = reflexion_view(&graph, &spec, &ReflexionOptions::default());
        assert!(projected.truncated);
        assert_eq!(projected.edges.len(), 200);
        assert_eq!(
            (
                projected.edges[0].src.as_str(),
                projected.edges[0].dst.as_str(),
                projected.edges[0].state
            ),
            ("a", "m200", ReflexionState::Divergent),
            "预算截断必须先保留违规边"
        );
        assert_eq!(projected.summary.divergent_count, 1);
    }
}
