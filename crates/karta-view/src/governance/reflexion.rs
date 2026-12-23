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
//! - 领域归属按 `[domains.<id>]` 的 `pinned_files` 精确优先、其后按声明顺序匹配
//!   `exclude_globs`/`include_globs`，被多个域同时命中的文件记入 `warnings` 的重叠提示;
//! - `allowlist` 模式下未在来源域 `allowed_dependencies` 声明的跨域依赖一律 `Divergent`;
//!   命中 `[[forbid]]` 的关系无论模式如何都是 `Divergent`(带 `reason`);
//! - `Absent` 只由 `allowed_dependencies` 推导:规则允许但当前图里没有任何真实边;
//! - `Unmapped` 是通过过滤但不属于任何领域的文件;
//! - 每条 `Divergent` 都带真实源码 `file:line` 证据,不生成无出处的告警。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::domain::domain_engine::{DomainAssignment, compress_full_assignments, compute_domains};
use crate::domain::shared::arch_spec::{
    ARCH_SPEC_VERSION, ArchDomainKind, ArchMode, ArchRule, ArchSpec, DiscoveryConfig, DomainTree,
    evaluate_reflexion,
};
use karta_model::filter::FilterOptions;
use karta_model::graph::{Graph, Relation};

/// `arch init` 选项：CLI / Bridge / WASM 三端草案生成的单一默认源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchInitOptions {
    /// 是否隐藏测试文件（缺省 `true`，与 CLI / Bridge 草案生成的既有默认口径一致）。
    pub hide_tests: bool,
    /// 最多生成多少个业务域。
    pub max_modules: usize,
    /// 最多生成多少条 `allowed_dependencies`。
    pub max_rules: usize,
}

impl Default for ArchInitOptions {
    fn default() -> Self {
        Self {
            hide_tests: true,
            max_modules: 40,
            max_rules: 400,
        }
    }
}

fn toml_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// 生成 v2 `karta.arch.toml` 草案：五信号归属经 MDL 压缩，授权来自真实跨域边。
///
/// 输出完全确定：同一张图两次运行逐字节一致。
pub fn arch_init_draft(graph: &Graph, options: &ArchInitOptions) -> String {
    let output = compute_domains(
        graph,
        &crate::domain::domain_engine::DomainEngineOptions {
            include_tests: !options.hide_tests,
            ..crate::domain::domain_engine::DomainEngineOptions::default()
        },
    );
    let view = output.view;
    let discovery = DiscoveryConfig::default();
    let mut lines: Vec<String> = vec![
        "# karta.arch.toml — 由五信号领域引擎与 MDL 自动生成。".to_string(),
        "# [domains.<id>] 定义业务域；allowed_dependencies 定义跨域授权。".to_string(),
        "# 未授权依赖会判为 Divergent；开放底座可设置 kind = \"open\"。".to_string(),
        String::new(),
        format!("version = {ARCH_SPEC_VERSION}"),
        "mode = \"allowlist\"".to_string(),
        String::new(),
        "[discovery]".to_string(),
        format!("struct_weight = {}", discovery.struct_weight),
        format!("lexical_weight = {}", discovery.lexical_weight),
        format!("cochange_weight = {}", discovery.cochange_weight),
        format!(
            "cochange_half_life_days = {}",
            discovery.cochange_half_life_days
        ),
        format!("sarf_beta = {}", discovery.sarf_beta),
        format!("ppr_alpha = {}", discovery.ppr_alpha),
        format!("leiden_gamma = {}", discovery.leiden_gamma),
        String::new(),
    ];
    let selected = view
        .domains
        .iter()
        .take(options.max_modules.clamp(1, 200))
        .map(|domain| domain.id.clone())
        .collect::<BTreeSet<_>>();
    let assignments = view
        .domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .map(|file| DomainAssignment {
            file: file.file.clone(),
            target: if selected.contains(&file.domain_id) {
                file.domain_id.clone()
            } else {
                "unassigned".into()
            },
            locked: Some(false),
        })
        .chain(
            view.dock
                .iter()
                .flat_map(|dock| dock.files.iter())
                .map(|file| DomainAssignment {
                    file: file.file.clone(),
                    target: file.domain_id.clone(),
                    locked: Some(false),
                }),
        )
        .collect::<Vec<_>>();
    let patch = compress_full_assignments(&assignments);
    let mut rules = view
        .edges
        .iter()
        .filter(|edge| selected.contains(&edge.src) && selected.contains(&edge.dst))
        .map(|edge| (edge.src.clone(), edge.dst.clone()))
        .collect::<Vec<_>>();
    rules.sort();
    rules.dedup();
    let max_rules = options.max_rules.clamp(1, 2_000);
    let total_rules = rules.len();
    rules.truncate(max_rules);

    for domain in &patch.domains {
        let business = view
            .domains
            .iter()
            .find(|candidate| candidate.id == domain.id);
        let dock = view
            .dock
            .iter()
            .find(|candidate| candidate.id.as_str() == domain.id);
        let label = domain
            .label
            .clone()
            .or_else(|| business.map(|candidate| candidate.label.clone()))
            .or_else(|| dock.map(|candidate| candidate.label.clone()))
            .unwrap_or_else(|| domain.id.clone());
        let kind = domain.kind.unwrap_or(ArchDomainKind::Closed);
        lines.push(format!("[domains.{}]", domain.id));
        lines.push(format!("label = \"{}\"", toml_escape(&label)));
        lines.push(format!(
            "kind = \"{}\"",
            match kind {
                ArchDomainKind::Closed => "closed",
                ArchDomainKind::Open => "open",
            }
        ));
        lines.push(format!("locked = {}", domain.locked.unwrap_or(false)));
        for (key, values) in [
            ("include_globs", domain.include_globs.as_ref()),
            ("exclude_globs", domain.exclude_globs.as_ref()),
            ("pinned_files", domain.pinned_files.as_ref()),
        ] {
            if let Some(values) = values
                && (!values.is_empty() || kind == ArchDomainKind::Closed)
            {
                lines.push(format!(
                    "{key} = [{}]",
                    values
                        .iter()
                        .map(|value| format!("\"{}\"", toml_escape(value)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        let allowed = rules
            .iter()
            .filter(|(source, _)| source == &domain.id)
            .map(|(_, target)| format!("\"{}\"", toml_escape(target)))
            .collect::<Vec<_>>();
        if !allowed.is_empty() {
            lines.push(format!("allowed_dependencies = [{}]", allowed.join(", ")));
        }
        lines.push(String::new());
    }
    if total_rules > max_rules {
        lines.push(format!(
            "# TRUNCATED: 还有 {} 条跨域依赖未生成,可用 --max-rules 提高上限",
            total_rules - max_rules
        ));
    }
    lines.push(format!(
        "# 领域快照:{} 个业务域 / {} 个文件 / V-measure {:.4}",
        selected.len(),
        assignments.len(),
        view.metrics.v_measure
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
    /// `allowlist` 模式下没有对应 `allowed_dependencies`。
    DeniedByAllowlist,
    /// 两端属于同一模块:模块内部依赖默认放行。
    SameModule,
    /// 有一端没命中任何 `[domains.<id>]`(写错路径或模块没声明)。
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

/// 把一个入参解析成领域 ID：先按 ID 精确匹配，再沿用全局 pin 优先的文件归属。
fn resolve_module_endpoint(spec: &ArchSpec, input: &str) -> Option<String> {
    let normalized = input.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    if let Some(module) = spec.domains.iter().find(|module| module.id == normalized) {
        return Some(module.id.clone());
    }
    spec.domain_of(&normalized).map(|module| module.id.clone())
}

/// 规则是否允许 `from → to` 这条拟议依赖(只看规则,不看当前图)。
fn pair_allowed(spec: &ArchSpec, from: &str, to: &str, relation: Option<Relation>) -> bool {
    let tree = DomainTree::build(&spec.domains);
    let forbids = |rule: &ArchRule| {
        (rule.from == "*" || tree.in_subtree(from, &rule.from))
            && (rule.to == "*" || tree.in_subtree(to, &rule.to))
            && relation.is_none_or(|relation| rule.accepts(relation))
    };
    if spec.forbid.iter().any(forbids) {
        return false;
    }
    match spec.mode {
        ArchMode::Denylist => true,
        ArchMode::Allowlist => match relation {
            Some(relation) => spec.allows_dependency(from, to, relation),
            None => {
                spec.domain(to)
                    .is_some_and(|domain| domain.kind == ArchDomainKind::Open)
                    || spec
                        .explicit_rules()
                        .iter()
                        .any(|rule| rule.from == from && tree.in_subtree(to, &rule.to))
            }
        },
    }
}

/// 当前图的模块级有向邻接表(基于全量跨模块边,自环不计)。
fn module_adjacency(graph: &Graph, spec: &ArchSpec) -> BTreeMap<String, BTreeSet<String>> {
    // 与 `ReflexionOptions::default()` 同口径:测试代码的跨模块边不参与成环判定,
    // 否则一条测试夹具就能把 `creates_module_cycle` 误报成 true。
    let filters = FilterOptions {
        hide_tests: true,
        ..FilterOptions::default()
    };
    // 成环判定要看全量边，不受展示预算限制。
    let evaluation = evaluate_reflexion(graph, spec, &filters);
    let mut adjacency: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in &evaluation.edges {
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
                "起点 `{}` 没命中任何 [domains.<id>];用模块 ID 或已归档的文件路径重试",
                request.from
            ),
            (Some(_), None) => format!(
                "终点 `{}` 没命中任何 [domains.<id>];用模块 ID 或已归档的文件路径重试",
                request.to
            ),
            _ => format!(
                "起点 `{}` 与终点 `{}` 都没命中任何 [domains.<id>];用模块 ID 或已归档的文件路径重试",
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
    for domain in &spec.domains {
        if domain.id != from && pair_allowed(spec, &from, &domain.id, relation) {
            allowed_targets.insert(domain.id.clone());
        }
    }
    result.allowed_targets = allowed_targets.into_iter().collect();

    // 成环判定:当前图里是否已存在 `to → … → from`。
    let adjacency = module_adjacency(graph, spec);
    result.creates_module_cycle = reaches(&adjacency, &to, &from);

    let tree = DomainTree::build(&spec.domains);
    let forbidden = spec.forbid.iter().find(|rule| {
        (rule.from == "*" || tree.in_subtree(&from, &rule.from))
            && (rule.to == "*" || tree.in_subtree(&to, &rule.to))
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

    if spec.mode == ArchMode::Allowlist && !pair_allowed(spec, &from, &to, relation) {
        result.verdict = ProposedVerdict::DeniedByAllowlist;
        result.reason = format!(
            "allowlist 模式下没有声明 {from} → {to} 的 allowed_dependencies；先加规则或改走合法中转模块"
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
    spec.domains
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
    use crate::domain::shared::arch_spec::{
        AllowedDepSpec, ArchModule, ReflexionState, glob_match,
    };
    use crate::domain::shared::arch_spec::{ReflexionOptions, reflexion_view};
    use karta_model::graph::NodeKind;
    use karta_model::graph::{Confidence, Edge, Node};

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
            version: ARCH_SPEC_VERSION,
            mode,
            discovery: DiscoveryConfig::default(),
            domains: vec![
                ArchModule {
                    id: "core".into(),
                    label: "核心".into(),
                    include_globs: vec!["crates/core/**".into()],
                    exclude_globs: vec!["crates/core/tests/**".into()],
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "web".into(),
                    label: "工作台".into(),
                    include_globs: vec!["web/**".into()],
                    exclude_globs: Vec::new(),
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "server".into(),
                    label: "Bridge".into(),
                    include_globs: vec!["crates/server/**".into()],
                    exclude_globs: Vec::new(),
                    ..ArchModule::default()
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
        broken.domains[1].id = "core".into();
        broken.domains[2].include_globs.clear();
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
    fn reflexion_uses_global_pin_priority_before_declaration_order() {
        let mut spec = spec(ArchMode::Denylist);
        spec.domains[0].include_globs = vec!["src/**".into()];
        spec.domains[1].pinned_files = vec!["src/pinned.rs".into()];
        let mut graph = Graph::new();
        graph.add_node(file("src/pinned.rs"));
        graph.add_node(file("crates/server/src/caller.rs"));
        graph.add_edge(link(
            "crates/server/src/caller.rs",
            "src/pinned.rs",
            Relation::Calls,
            7,
        ));

        let view = reflexion_view(&graph, &spec, &ReflexionOptions::default());
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].dst, "web", "后声明域的 pin 必须全局优先");
        assert_eq!(
            view.modules
                .iter()
                .find(|module| module.id == "core")
                .map(|module| module.file_count),
            Some(0)
        );
        assert!(view.warnings.iter().any(|warning| {
            warning.contains("src/pinned.rs") && warning.contains("归入 web")
        }));
        let proposed = check_proposed_dependency(
            &graph,
            &spec,
            &ProposedCheckRequest {
                from: "crates/server/src/caller.rs".into(),
                to: "src/pinned.rs".into(),
                relation: Some(Relation::Calls),
            },
        );
        assert_eq!(proposed.to_module.as_deref(), Some("web"));
    }

    #[test]
    fn module_adjacency_keeps_edges_beyond_the_display_budget() {
        let mut graph = Graph::new();
        graph.add_node(file("a/src/lib.rs"));
        let mut modules = vec![ArchModule {
            id: "a".into(),
            include_globs: vec!["a/**".into()],
            ..ArchModule::default()
        }];
        for index in 0..201 {
            let id = format!("m{index:03}");
            let path = format!("{id}/src/lib.rs");
            graph.add_node(file(&path));
            graph.add_edge(link("a/src/lib.rs", &path, Relation::Imports, 1));
            modules.push(ArchModule {
                id,
                include_globs: vec![format!("m{index:03}/**")],
                ..ArchModule::default()
            });
        }
        let spec = ArchSpec {
            domains: modules,
            ..ArchSpec::default()
        };
        let adjacency = module_adjacency(&graph, &spec);
        assert_eq!(adjacency.get("a").map(BTreeSet::len), Some(201));
        assert!(
            adjacency
                .get("a")
                .is_some_and(|targets| targets.contains("m200"))
        );
    }

    #[test]
    fn explicit_exported_api_globs_override_language_facade_fallback() {
        let mut graph = Graph::new();
        graph.add_node(file("web/src/client.ts"));
        graph.add_node(file("crates/server/src/mod.rs"));
        graph.add_edge(link(
            "web/src/client.ts",
            "crates/server/src/mod.rs",
            Relation::Calls,
            11,
        ));
        let mut spec = spec(ArchMode::Allowlist);
        spec.allow.clear();
        let web = &mut spec.domains[1];
        web.allowed_dependencies = vec![AllowedDepSpec::Name("server::api".into())];

        let fallback = reflexion_view(&graph, &spec, &ReflexionOptions::default());
        assert_eq!(fallback.edges[0].state, ReflexionState::Convergent);

        spec.domains[2].exported_api_globs = vec!["crates/server/src/public.rs".into()];
        let restricted = reflexion_view(&graph, &spec, &ReflexionOptions::default());
        assert_eq!(restricted.edges[0].state, ReflexionState::Divergent);
        assert!(
            restricted.edges[0]
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("未导出的内部文件"))
        );

        let mut public_graph = Graph::new();
        public_graph.add_node(file("web/src/client.ts"));
        public_graph.add_node(file("crates/server/src/public.rs"));
        public_graph.add_edge(link(
            "web/src/client.ts",
            "crates/server/src/public.rs",
            Relation::Calls,
            12,
        ));
        let exported = reflexion_view(&public_graph, &spec, &ReflexionOptions::default());
        assert_eq!(exported.edges[0].state, ReflexionState::Convergent);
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
        // 同一方向:一条 `allowed_dependencies` 声明过的 calls_endpoint,加上一条没声明的 imports。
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

        // 同一对模块按关系分拆成两条 allowed_dependencies 是合法写法:不该报重复,也不该互相掩盖 Absent。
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
        for (path, table) in [
            ("crates/core/src/lib.rs", "table:core_records"),
            ("crates/web/src/api.rs", "table:web_records"),
        ] {
            let symbol = format!("{path}::run");
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: symbol.clone(),
                label: "run".into(),
                kind: NodeKind::Function,
                file: path.into(),
                line: 1,
                end_line: 2,
                signature: Some("fn run()".into()),
                language: Some("rust".into()),
            });
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: table.into(),
                label: table.into(),
                kind: NodeKind::DbTable,
                file: "db/schema.sql".into(),
                line: 1,
                end_line: 1,
                signature: None,
                language: Some("sql".into()),
            });
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: symbol,
                dst: table.into(),
                relation: Relation::WritesTable,
                confidence: Confidence::Extracted,
                file: Some(path.into()),
                line: 2,
            });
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
        assert!(first.contains("version = 2"));
        assert!(first.contains("mode = \"allowlist\""));
        assert!(first.contains("[domains."));
        assert!(first.contains("allowed_dependencies"));
        // 草案必须能被解析回等价结构。
        let parsed = crate::governance::arch_toml::parse_arch_spec(&first).expect("草案可解析");
        assert!(parsed.validate().is_empty());
        assert!(parsed.domains.len() >= 2);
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
                doc: None,
                deprecated: false,
                id: id.into(),
                label: label.into(),
                kind: karta_model::graph::NodeKind::Function,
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
            include_globs: vec![format!("{id}/**")],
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
            discovery: DiscoveryConfig::default(),
            domains: vec![module("a"), module("b"), module("c")],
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
        // 这份规则里没有 b 开头的 allowed_dependencies,连合法中转都没有:如实留空,不编造建议。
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
            include_globs: vec![format!("{id}/**")],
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
            discovery: DiscoveryConfig::default(),
            domains: vec![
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
                doc: None,
                deprecated: false,
                id: id.into(),
                label: label.into(),
                kind: karta_model::graph::NodeKind::Function,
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
        // 中转建议按模块 ID 升序,而不是按 [domains.<id>] 声明顺序(z_mid 在前)。
        assert_eq!(
            result.suggested_bridges,
            vec!["a_mid".to_string(), "z_mid".to_string()],
            "{result:?}"
        );
    }

    #[test]
    fn proposed_dependency_expands_forbid_tree_and_allowed_target_subtree_without_source_inheritance()
     {
        let spec = ArchSpec {
            version: ARCH_SPEC_VERSION,
            mode: ArchMode::Allowlist,
            discovery: DiscoveryConfig::default(),
            domains: vec![
                ArchModule {
                    id: "parsers".into(),
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "rust".into(),
                    parent: Some("parsers".into()),
                    include_globs: vec!["rust/**".into()],
                    allowed_dependencies: vec![AllowedDepSpec::Name("core".into())],
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "js".into(),
                    parent: Some("parsers".into()),
                    include_globs: vec!["js/**".into()],
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "rust_sub".into(),
                    parent: Some("rust".into()),
                    include_globs: vec!["rust/sub/**".into()],
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "core".into(),
                    ..ArchModule::default()
                },
                ArchModule {
                    id: "model".into(),
                    parent: Some("core".into()),
                    include_globs: vec!["core/model/**".into()],
                    ..ArchModule::default()
                },
            ],
            allow: Vec::new(),
            forbid: vec![ArchRule {
                from: "parsers".into(),
                to: "parsers".into(),
                relations: Vec::new(),
                reason: Some("解析器平权".into()),
            }],
        };
        let graph = Graph::new();

        let forbidden = propose(&graph, &spec, "rust", "js", Some(Relation::Imports));
        assert_eq!(
            forbidden.verdict,
            ProposedVerdict::DeniedByForbid,
            "{forbidden:?}"
        );
        assert_eq!(forbidden.reason, "解析器平权");

        let allowed = propose(&graph, &spec, "rust", "model", Some(Relation::Imports));
        assert_eq!(allowed.verdict, ProposedVerdict::Allowed, "{allowed:?}");
        assert!(
            allowed
                .allowed_targets
                .iter()
                .any(|target| target == "model"),
            "目标容器 core 应展开到子域 model: {allowed:?}"
        );

        let not_inherited = propose(&graph, &spec, "rust_sub", "model", Some(Relation::Imports));
        assert_eq!(
            not_inherited.verdict,
            ProposedVerdict::DeniedByAllowlist,
            "allowed_dependencies 只对声明来源域生效，不向下继承: {not_inherited:?}"
        );
    }
}
