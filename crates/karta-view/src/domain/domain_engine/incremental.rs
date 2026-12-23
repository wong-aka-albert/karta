//! 领域发现的增量缓存：复用三通道亲和与 PPR 稀疏状态，审计改派只做 ACL 局部更新。
//!
//! 全量管线 [`super::compute_domains_with_spec`] 每次都重建结构/词法/共变三通道亲和、跑
//! 若干轮稀疏 PPR、再做护栏与角色分类。审计队列里改派一个文件没有必要付出这份代价，
//! 但“省掉前半段”不等于“另写一套投影”：两套口径迟早会漂移。
//!
//! 因此本模块把全量管线显式切成两段并缓存前半段（[`DomainEngineSession`]）：
//!
//! - **中间事实**（缓存）：三通道亲和 `AffinityData`、锚点、基线域字典、文件级耦合边与
//!   `PprState`（含融合矩阵）。这层是全图重算的真正开销所在；
//! - **投影层**（复用同一实现重跑）：归属候选、孤儿接纳、护栏、测试继承、角色、文件事实、
//!   域分组、域间边与审计队列，全部由 engine 的 `project_state` 现算。
//!
//! 一次改派的动作序列：
//! 1. 把改派文件的 pin 位移动写成 `ppr.seeds` / `ppr.locked`（独热种子 + 吸收态）；
//! 2. 跑 [`incremental_recompute_around`] 做 ≤3 跳 ACL 残差推送，只改 `ppr.scores`；
//! 3. 用缓存中间事实重跑投影层：改派点与邻域的 `DomainFile`、置信度、margin、entropy、
//!    secondary、conflict、域分组、不稳定度、异味、指标、域间边与审计条目全部按新得分刷新。
//!
//! 命中条件（结构键）：同一张图（文件字典 + 边数签名）、同一份生效参数（含 `[discovery]`
//! 覆盖）、同一份 `ArchSpec` 结构——即除 `pinned_files` 外逐字段相等。未命中时明确回退
//! 全量管线（解锁改派、结构/参数变化、换图都走这条路径），并重建缓存。
//!
//! 与全量结果的差异只来自 ACL 的截断本身（>3 跳的得分仍是旧值），投影层不再引入第二处
//! 近似。刻意不做的事：不新增依赖、不读盘/TOML/时钟、不引入随机源；所有字典都是
//! [`BTreeMap`]/[`BTreeSet`]，同一输入的输出与插入顺序无关。
//!
//! 成本口径（1500 文件 / 30 域的 release 基准）：全量管线约 163ms，命中 ACL 约 60ms。
//! 前者省掉的是三通道亲和（结构矩阵 + 稀疏 TF-IDF + 共变）与 25 轮 PPR；剩下的主要是
//! 投影层里的 `reflexion_view` 与逐文件事实重建，它们与全量走的是同一份实现。

use std::collections::{BTreeMap, BTreeSet};

use karta_model::graph::{Graph, NodeKind};

use super::engine::{DomainEngineSession, compute_domain_session};
use super::ppr::incremental_recompute_around;
use super::types::{DomainEngineOptions, DomainGovernanceView, PprState};
use crate::domain::shared::arch_spec::ArchSpec;

/// 一次重算实际走的路径。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecomputeMode {
    /// 命中缓存：只跑 ACL 残差推送 + 投影层重算，未重建三通道亲和。
    Incremental,
    /// 未命中缓存：整条管线全量重算。
    Full,
}

/// 增量命中统计；只用于测试与观测，不进入任何 JSON 合约。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct IncrementalStats {
    /// 全量管线执行次数。
    pub full: u32,
    /// 局部增量执行次数。
    pub incremental: u32,
    /// 累计走 ACL 残差推送的文件数。
    pub acl_files: u32,
    /// 累计在投影里改了归属的文件数。
    pub moved_files: u32,
}

/// 领域发现增量缓存。
///
/// 生命周期与 `VizEngine` 一致：首次 `domains`/`alignment` 建立缓存，之后同一份 spec
/// 结构下的审计改派都走 [`Self::reassign`]。
pub struct IncrementalDomainCache {
    /// 建立缓存时的 `ArchSpec`（含当时的 pin）。
    spec: Option<ArchSpec>,
    /// 生效参数（`spec.discovery` 已覆盖）。
    options: DomainEngineOptions,
    /// 图签名：换图必须整体失效。
    signature: u64,
    /// 缓存的中间事实 + 治理投影会话。
    session: DomainEngineSession,
    /// 命中统计。
    stats: IncrementalStats,
    /// 最近一次路径。
    mode: RecomputeMode,
}

impl IncrementalDomainCache {
    /// 全量计算一次并固化缓存。
    pub fn new(graph: &Graph, spec: Option<&ArchSpec>, options: &DomainEngineOptions) -> Self {
        Self {
            spec: spec.cloned(),
            options: effective_options(options, spec),
            signature: graph_signature(graph),
            session: compute_domain_session(graph, spec, options),
            stats: IncrementalStats {
                full: 1,
                ..IncrementalStats::default()
            },
            mode: RecomputeMode::Full,
        }
    }

    /// 缓存的治理投影。
    pub fn view(&self) -> &DomainGovernanceView {
        &self.session.view
    }

    /// 建立缓存（或最近一次改派）时使用的 `ArchSpec` 只读引用。
    ///
    /// 供 WASM 侧下钻证据树与域内类型模型复用同一份配置域归属，避免重算口径分叉。
    pub fn spec(&self) -> Option<&ArchSpec> {
        self.spec.as_ref()
    }

    /// 缓存的稀疏 PPR 状态（测试可据此断言融合矩阵被复用）。
    pub fn ppr(&self) -> &PprState {
        &self.session.state.ppr
    }

    /// 命中统计。
    pub fn stats(&self) -> IncrementalStats {
        self.stats
    }

    /// 最近一次重算走的路径。
    pub fn mode(&self) -> RecomputeMode {
        self.mode
    }

    /// 确保缓存精确对应当前输入：命中直接复用，仅 pin 位移时走 ACL，其余全量重建。
    pub fn sync(
        &mut self,
        graph: &Graph,
        spec: Option<&ArchSpec>,
        options: &DomainEngineOptions,
    ) -> &DomainGovernanceView {
        let signature = graph_signature(graph);
        if self.same_inputs(signature, spec, options) {
            self.mode = RecomputeMode::Incremental;
            return &self.session.view;
        }
        // 只有 pin 位移（图、参数、spec 结构都不变）时同样走 ACL：审计改派之后前端
        // 再用原始 spec 取一次 domains/alignment 就落在这条路径上。
        if let Some(spec_now) = spec
            && self.compatible(signature, spec_now, options)
            && self.apply_pin_moves(graph, spec_now, options).is_some()
        {
            self.commit(signature, spec_now, options);
            return &self.session.view;
        }
        self.rebuild(graph, spec, options)
    }

    /// 审计改派：命中结构键就只更新 pin/seed/locked 并跑 ACL + 投影，否则回退全量。
    ///
    /// `spec_after` 是应用改派后的 `ArchSpec`；与缓存 spec 的差异只允许出现在
    /// `pinned_files` 上，且被改派的文件必须仍然被显式锁定（pin 或 `locked && matches`）。
    pub fn reassign(
        &mut self,
        graph: &Graph,
        spec_after: &ArchSpec,
        options: &DomainEngineOptions,
    ) -> &DomainGovernanceView {
        let signature = graph_signature(graph);
        if !self.compatible(signature, spec_after, options) {
            return self.rebuild(graph, Some(spec_after), options);
        }
        match self.apply_pin_moves(graph, spec_after, options) {
            Some(()) => {
                self.commit(signature, spec_after, options);
                &self.session.view
            }
            None => self.rebuild(graph, Some(spec_after), options),
        }
    }

    /// 记录一次成功的增量步。
    fn commit(&mut self, signature: u64, spec: &ArchSpec, options: &DomainEngineOptions) {
        self.spec = Some(spec.clone());
        self.options = effective_options(options, Some(spec));
        self.signature = signature;
        self.stats.incremental = self.stats.incremental.saturating_add(1);
        self.mode = RecomputeMode::Incremental;
    }

    /// 全量重建缓存。
    fn rebuild(
        &mut self,
        graph: &Graph,
        spec: Option<&ArchSpec>,
        options: &DomainEngineOptions,
    ) -> &DomainGovernanceView {
        self.spec = spec.cloned();
        self.options = effective_options(options, spec);
        self.signature = graph_signature(graph);
        self.session = compute_domain_session(graph, spec, options);
        self.stats.full = self.stats.full.saturating_add(1);
        self.mode = RecomputeMode::Full;
        &self.session.view
    }

    /// 输入是否与缓存逐字段一致（含 pin）。
    fn same_inputs(
        &self,
        signature: u64,
        spec: Option<&ArchSpec>,
        options: &DomainEngineOptions,
    ) -> bool {
        self.signature == signature
            && self.options == effective_options(options, spec)
            && self.spec == spec.cloned()
    }

    /// 结构键是否与缓存一致：除 `pinned_files` 外逐字段相等。
    fn compatible(
        &self,
        signature: u64,
        spec_after: &ArchSpec,
        options: &DomainEngineOptions,
    ) -> bool {
        self.signature == signature
            && self.options == effective_options(options, Some(spec_after))
            && self.structure_equal(spec_after)
    }

    /// 去掉 pin 后比较 spec 结构；无 spec 的缓存不能承接带 spec 的改派。
    fn structure_equal(&self, spec_after: &ArchSpec) -> bool {
        let Some(before) = self.spec.as_ref() else {
            return false;
        };
        if before == spec_after {
            return true;
        }
        let mut left = before.clone();
        let mut right = spec_after.clone();
        for spec in [&mut left, &mut right] {
            for domain in &mut spec.domains {
                domain.pinned_files.clear();
            }
        }
        left == right
    }

    /// 把 pin 位移写成 seed/locked 增量，跑 ACL 后重跑投影层。
    ///
    /// 返回 `None` 表示必须回退全量（解锁改派、域下标错位等本地无法精确重建的情况）。
    fn apply_pin_moves(
        &mut self,
        graph: &Graph,
        spec_after: &ArchSpec,
        options: &DomainEngineOptions,
    ) -> Option<()> {
        let changed_files = {
            let before = self.spec.as_ref()?;
            pin_changes(before, spec_after)
        };
        if changed_files.is_empty() {
            // pin 没变：缓存里的投影就是本次结果，不落任何数值更新。
            return Some(());
        }
        let mut acl_targets = Vec::<u32>::new();
        for file in &changed_files {
            let Some(node) = file_index(&self.session.state.ppr.files, file) else {
                // 图里没有这个文件：pin 只影响配置文件本身，PPR 状态不变。
                continue;
            };
            let Some(domain) = locked_domain(spec_after, file) else {
                // 解锁后要还原 glob + 锚点种子，本地无法精确重建，回退全量。
                return None;
            };
            if self.session.state.ppr.domains.get(domain)
                != Some(&spec_after.domains.get(domain)?.id)
            {
                return None;
            }
            // 全量管线口径：显式 pin 或 locked 命中 ⇒ 独热种子 + 吸收态。
            self.session.state.ppr.seeds[node] = BTreeMap::from([(domain, 1.0)]);
            self.session.state.ppr.locked[node] = Some(domain);
            acl_targets.push(node as u32);
        }
        if acl_targets.is_empty() {
            return Some(());
        }
        // 只更新受影响的稀疏得分：融合矩阵与既有分布都直接复用。
        incremental_recompute_around(&acl_targets, &mut self.session.state.ppr);
        self.stats.acl_files = self
            .stats
            .acl_files
            .saturating_add(u32::try_from(acl_targets.len()).unwrap_or(u32::MAX));
        // 投影层复用全量实现：邻域归属、置信度与全部聚合都由新得出现算。
        let before = domain_snapshot(&self.session.view);
        self.session.reproject(graph, Some(spec_after), options);
        let after = domain_snapshot(&self.session.view);
        let moved = after
            .iter()
            .filter(|(file, domain)| before.get(*file) != Some(*domain))
            .count();
        self.stats.moved_files = self
            .stats
            .moved_files
            .saturating_add(u32::try_from(moved).unwrap_or(u32::MAX));
        Some(())
    }
}

/// 归属快照：文件 → `domain_id`，用于统计一次改派真正挪动了多少文件。
fn domain_snapshot(view: &DomainGovernanceView) -> BTreeMap<String, String> {
    view.domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .chain(view.dock.iter().flat_map(|group| group.files.iter()))
        .map(|file| (file.file.clone(), file.domain_id.clone()))
        .collect()
}

/// 生效参数：`ArchSpec.discovery` 覆盖调用方参数，与全量管线一致。
fn effective_options(
    options: &DomainEngineOptions,
    spec: Option<&ArchSpec>,
) -> DomainEngineOptions {
    let mut options = options.clone();
    if let Some(spec) = spec {
        options.discovery = spec.discovery.clone();
    }
    options
}

/// 图签名：文件节点集合与边数的稳定哈希，只用于“换图必须失效”的护栏。
fn graph_signature(graph: &Graph) -> u64 {
    let mut files = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::File)
        .map(|node| node.file.as_str())
        .collect::<Vec<_>>();
    files.sort_unstable();
    files.dedup();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for file in files {
        for byte in file.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        // 路径分隔哨兵：避免 ["ab","c"] 与 ["a","bc"] 拼出同一个签名。
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^ u64::try_from(graph.edges().len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// 显式 pin 的归属：文件 → 声明顺序里第一个 pin 它的域下标。
fn pinned_domains(spec: &ArchSpec) -> BTreeMap<String, usize> {
    let mut pins = BTreeMap::<String, usize>::new();
    for (index, domain) in spec.domains.iter().enumerate() {
        for file in &domain.pinned_files {
            let file = file.trim().replace('\\', "/");
            if file.is_empty() {
                continue;
            }
            pins.entry(file).or_insert(index);
        }
    }
    pins
}

/// pin 位移的文件集合：两份 spec 的 pin 归属不完全相同的文件。
fn pin_changes(before: &ArchSpec, after: &ArchSpec) -> Vec<String> {
    let previous = pinned_domains(before);
    let current = pinned_domains(after);
    let mut changed = BTreeSet::<String>::new();
    for (file, domain) in &current {
        if previous.get(file) != Some(domain) {
            changed.insert(file.clone());
        }
    }
    for file in previous.keys() {
        if !current.contains_key(file) {
            changed.insert(file.clone());
        }
    }
    changed.into_iter().collect()
}

/// 与全量 `ArchSpec::domain_of` 同一优先级：全局 pin > 最深 locked > 最深 matches > 声明序。
/// 仅当统一胜出域能形成吸收态（显式 pin 或 locked 命中）时返回它在 `spec.domains` 的下标；
/// 否则返回 `None` 让调用方回退全量，绝不按声明顺序先到先得地锁到父域。
fn locked_domain(spec: &ArchSpec, file: &str) -> Option<usize> {
    let domain = spec.domain_of(file)?;
    if !(domain.pins(file) || domain.locked) {
        return None;
    }
    spec.domains
        .iter()
        .position(|candidate| candidate.id == domain.id)
}

/// 文件字典下标；字典是稳定排序的，兜底查找只为容忍历史字典顺序与路径分隔符差异。
fn file_index(files: &[String], file: &str) -> Option<usize> {
    files
        .binary_search_by(|candidate| candidate.as_str().cmp(file))
        .ok()
        .or_else(|| files.iter().position(|candidate| candidate == file))
        .or_else(|| {
            files
                .iter()
                .position(|candidate| candidate.replace('\\', "/") == file)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::domain_engine::{DomainProvenanceTier, compute_domains_with_spec};
    use crate::domain::shared::arch_spec::{ArchDomain, ArchDomainKind};
    use karta_model::graph::{Confidence, Edge, EdgeScope, Node, Provenance, Relation};

    /// 单向链：`alpha/a.rs → alpha/b.rs → … → alpha/g.rs`。
    const CHAIN: [&str; 7] = [
        "alpha/a.rs",
        "alpha/b.rs",
        "alpha/c.rs",
        "alpha/d.rs",
        "alpha/e.rs",
        "alpha/f.rs",
        "alpha/g.rs",
    ];

    /// 与任何边都不相连的孤立文件：用于验证“邻域稳定时局部投影 == 全量”。
    const SOLO: &str = "gamma/solo.rs";

    fn file_node(path: &str) -> Node {
        Node::file_with_meta(path, 10, Some("rust"))
    }

    fn symbol_node(path: &str) -> Node {
        Node {
            doc: None,
            deprecated: false,
            id: format!("{path}::run"),
            label: "run".into(),
            kind: NodeKind::Function,
            file: path.into(),
            line: 1,
            end_line: 2,
            signature: None,
            language: Some("rust".into()),
        }
    }

    fn call_edge(src: &str, dst: &str) -> Edge {
        Edge {
            src: format!("{src}::run"),
            dst: format!("{dst}::run"),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(src.into()),
            line: 2,
            scope: EdgeScope::Production,
            provenance: Provenance::StaticNormalized,
        }
    }

    fn chain_graph() -> Graph {
        let mut graph = Graph::new();
        for file in CHAIN {
            graph.add_node(file_node(file));
            graph.add_node(symbol_node(file));
        }
        for pair in CHAIN.windows(2) {
            graph.add_edge(call_edge(pair[0], pair[1]));
        }
        graph
    }

    /// 两个闭合域：`billing` 锁定 `alpha/a.rs`，`shipping` 初始无 pin。
    fn spec_with(pins: &[(&str, &str)]) -> ArchSpec {
        let mut spec = ArchSpec {
            domains: vec![
                ArchDomain {
                    id: "billing".into(),
                    label: "Billing".into(),
                    kind: ArchDomainKind::Closed,
                    include_globs: vec!["billing/**".into()],
                    pinned_files: vec!["alpha/a.rs".into()],
                    ..ArchDomain::default()
                },
                ArchDomain {
                    id: "shipping".into(),
                    label: "Shipping".into(),
                    kind: ArchDomainKind::Closed,
                    include_globs: vec!["shipping/**".into()],
                    ..ArchDomain::default()
                },
            ],
            ..ArchSpec::default()
        };
        for (file, domain) in pins {
            for candidate in &mut spec.domains {
                candidate.pinned_files.retain(|pinned| pinned != file);
                if candidate.id == *domain {
                    candidate.pinned_files.push((*file).to_string());
                }
            }
        }
        spec.normalize();
        spec.rebuild_allow_rules();
        spec
    }

    fn domain_of<'a>(view: &'a DomainGovernanceView, file: &str) -> Option<&'a str> {
        view.domains
            .iter()
            .flat_map(|domain| domain.files.iter())
            .chain(view.dock.iter().flat_map(|group| group.files.iter()))
            .find(|entry| entry.file == file)
            .map(|entry| entry.domain_id.as_str())
    }

    fn file_facts<'a>(view: &'a DomainGovernanceView, file: &str) -> Option<&'a crate::DomainFile> {
        view.domains
            .iter()
            .flat_map(|domain| domain.files.iter())
            .chain(view.dock.iter().flat_map(|group| group.files.iter()))
            .find(|entry| entry.file == file)
    }

    fn files_in<'a>(view: &'a DomainGovernanceView, id: &str) -> Vec<&'a str> {
        view.domains
            .iter()
            .find(|domain| domain.id == id)
            .map(|domain| domain.files.iter().map(|file| file.file.as_str()).collect())
            .unwrap_or_default()
    }

    /// 文件当前落在哪个 Dock 分组。
    fn dock_of<'a>(view: &'a DomainGovernanceView, file: &str) -> Option<&'a str> {
        view.dock
            .iter()
            .find(|group| group.files.iter().any(|entry| entry.file == file))
            .map(|group| group.id.as_str())
    }

    fn projected_files(view: &DomainGovernanceView) -> usize {
        view.domains
            .iter()
            .map(|domain| domain.file_count)
            .sum::<usize>()
            + view
                .dock
                .iter()
                .map(|group| group.files.len())
                .sum::<usize>()
    }

    fn ppr_index(cache: &IncrementalDomainCache, file: &str) -> usize {
        cache
            .ppr()
            .files
            .iter()
            .position(|candidate| candidate == file)
            .expect("文件字典必须包含链上的文件")
    }

    #[test]
    fn reassignment_reuses_cache_and_propagates_to_neighborhood() {
        let graph = chain_graph();
        let options = DomainEngineOptions::default();
        let base = spec_with(&[]);
        let mut cache = IncrementalDomainCache::new(&graph, Some(&base), &options);
        assert_eq!(cache.mode(), RecomputeMode::Full);
        assert_eq!(cache.stats().full, 1);
        let fused_before = cache.ppr().fused.clone();
        // 三通道亲和的分配地址：命中 ACL 时它必须原地不动（不允许重建）。
        let structural_ptr = cache.session.state.data.structural.as_ptr();
        let structural_before = cache.session.state.data.structural.clone();
        let lexical_ptr = cache.session.state.data.lexical.as_ptr();
        let scores_before = cache.ppr().scores.clone();
        let before_files = projected_files(cache.view());
        let neighbor_before = file_facts(cache.view(), "alpha/c.rs")
            .cloned()
            .expect("邻域文件必须在投影里");

        // 审计改派：把 alpha/b.rs 从 billing 改派到 shipping（正常审计路径 = 加 pin）。
        let spec_after = spec_with(&[("alpha/b.rs", "shipping")]);
        let view = cache.reassign(&graph, &spec_after, &options).clone();

        assert_eq!(
            cache.mode(),
            RecomputeMode::Incremental,
            "正常改派必须命中 ACL"
        );
        assert_eq!(cache.stats().full, 1, "命中缓存不得再跑全量管线");
        assert_eq!(cache.stats().incremental, 1);
        assert_eq!(cache.stats().acl_files, 1);
        assert!(cache.stats().moved_files >= 1);
        // 复用的是同一份三通道融合矩阵（亲和矩阵没有重建）。
        assert_eq!(cache.ppr().fused, fused_before, "亲和矩阵必须复用");
        assert_eq!(
            cache.session.state.data.structural.as_ptr(),
            structural_ptr,
            "三通道亲和不得重建"
        );
        assert_eq!(cache.session.state.data.lexical.as_ptr(), lexical_ptr);
        assert_eq!(cache.session.state.data.structural, structural_before);
        assert!(
            !cache.session.state.data.structural.is_empty(),
            "结构通道必须是有内容的缓存，而不是空壳"
        );
        // 改派点得分是独热，旧域被撤销。
        assert_eq!(
            cache.ppr().scores[ppr_index(&cache, "alpha/b.rs")],
            vec![(1, 1.0)]
        );
        assert_eq!(domain_of(&view, "alpha/b.rs"), Some("shipping"));
        assert_eq!(projected_files(&view), before_files, "文件守恒");

        // 邻域必须可见地被 ACL 改变：c 是 1 跳邻居，其归属/得分分布随之刷新。
        let neighbor_after = file_facts(&view, "alpha/c.rs").cloned().expect("邻域文件");
        assert_ne!(
            neighbor_before, neighbor_after,
            "邻域 DomainFile 必须反映局部传播"
        );
        assert_eq!(neighbor_after.domain_id, "shipping");
        assert_ne!(
            neighbor_after.provenance_tier,
            DomainProvenanceTier::ExplicitRule,
            "邻域不是显式规则，不能被当成 pin"
        );

        // 3 跳内（b/c/d）与相应全量重算结论一致，>3 跳才开始分叉（ACL 截断口径）。
        let full = compute_domains_with_spec(&graph, Some(&spec_after), &options);
        for file in ["alpha/b.rs", "alpha/c.rs", "alpha/d.rs"] {
            assert_eq!(
                domain_of(&view, file),
                domain_of(&full.view, file),
                "{file} 在 3 跳内应与全量一致"
            );
        }
        for far in ["alpha/f.rs", "alpha/g.rs"] {
            let index = ppr_index(&cache, far);
            assert_eq!(
                cache.ppr().scores[index],
                scores_before[index],
                "{far} 超出 3 跳，不得被残差推送改写"
            );
        }
        // 域间边按新归属重聚合。
        let pairs = view
            .edges
            .iter()
            .map(|edge| (edge.src.as_str(), edge.dst.as_str(), edge.ref_count))
            .collect::<Vec<_>>();
        assert!(
            pairs.contains(&("billing", "shipping", 1)),
            "改派点入口边必须变成跨域边:{pairs:?}"
        );
    }

    #[test]
    fn locked_child_declared_after_parent_stays_deepest_in_incremental_sync_and_reassign() {
        // 父域声明在 locked 子域之前且两者匹配同一文件：撤销 pin 后统一口径应落到最深子域 shipping，
        // 不能被旧的“声明顺序首个 locked 命中”锁到父域 platform。
        let mut graph = Graph::new();
        graph.add_node(file_node("alpha/a.rs"));
        graph.add_node(symbol_node("alpha/a.rs"));
        let options = DomainEngineOptions::default();
        let parent = ArchDomain {
            id: "platform".into(),
            label: "Platform".into(),
            kind: ArchDomainKind::Closed,
            locked: true,
            include_globs: vec!["alpha/**".into()],
            ..ArchDomain::default()
        };
        let child = ArchDomain {
            id: "shipping".into(),
            label: "Shipping".into(),
            kind: ArchDomainKind::Closed,
            parent: Some("platform".into()),
            locked: true,
            include_globs: vec!["alpha/**".into()],
            ..ArchDomain::default()
        };
        let billing = ArchDomain {
            id: "billing".into(),
            label: "Billing".into(),
            kind: ArchDomainKind::Closed,
            pinned_files: vec!["alpha/a.rs".into()],
            ..ArchDomain::default()
        };
        let mut before = ArchSpec {
            domains: vec![parent, child, billing],
            ..ArchSpec::default()
        };
        before.normalize();
        before.rebuild_allow_rules();
        let mut after = before.clone();
        for domain in &mut after.domains {
            if domain.id == "billing" {
                domain.pinned_files.clear();
            }
        }
        after.normalize();
        after.rebuild_allow_rules();

        let full = compute_domains_with_spec(&graph, Some(&after), &options);
        assert_eq!(domain_of(&full.view, "alpha/a.rs"), Some("shipping"));

        let mut sync_cache = IncrementalDomainCache::new(&graph, Some(&before), &options);
        assert_eq!(domain_of(sync_cache.view(), "alpha/a.rs"), Some("billing"));
        let synced = sync_cache.sync(&graph, Some(&after), &options).clone();
        assert_eq!(
            sync_cache.mode(),
            RecomputeMode::Incremental,
            "撤销 pin 应命中 ACL 增量路径"
        );
        assert_eq!(domain_of(&synced, "alpha/a.rs"), Some("shipping"));
        assert_same_projection(&synced, &full.view);

        let mut reassign_cache = IncrementalDomainCache::new(&graph, Some(&before), &options);
        let reassigned = reassign_cache.reassign(&graph, &after, &options).clone();
        assert_eq!(
            reassign_cache.mode(),
            RecomputeMode::Incremental,
            "同一结构键下的改派应命中 ACL 增量路径"
        );
        assert_eq!(domain_of(&reassigned, "alpha/a.rs"), Some("shipping"));
        assert_same_projection(&reassigned, &full.view);
    }

    /// 逐格比较局部投影与全量重算：归属、分组聚合、指标、跨域边与审计队列。
    fn assert_same_projection(left: &DomainGovernanceView, right: &DomainGovernanceView) {
        for file in CHAIN.iter().copied().chain(std::iter::once(SOLO)) {
            assert_eq!(domain_of(left, file), domain_of(right, file), "{file} 归属");
        }
        assert_eq!(left.domains.len(), right.domains.len());
        for (left, right) in left.domains.iter().zip(right.domains.iter()) {
            assert_eq!(left.id, right.id);
            assert_eq!(left.file_count, right.file_count, "{} 文件数", left.id);
            assert_eq!(left.loc, right.loc, "{} LOC", left.id);
            assert_eq!(left.instability, right.instability, "{} 不稳定度", left.id);
            assert_eq!(left.smells, right.smells, "{} 异味", left.id);
            assert_eq!(
                left.files.iter().map(|file| &file.file).collect::<Vec<_>>(),
                right
                    .files
                    .iter()
                    .map(|file| &file.file)
                    .collect::<Vec<_>>(),
                "{} 成员顺序",
                left.id
            );
        }
        assert_eq!(left.metrics, right.metrics);
        assert_eq!(
            left.edges
                .iter()
                .map(|edge| (&edge.src, &edge.dst, edge.ref_count, edge.state))
                .collect::<Vec<_>>(),
            right
                .edges
                .iter()
                .map(|edge| (&edge.src, &edge.dst, edge.ref_count, edge.state))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            left.audit_queue
                .iter()
                .map(|item| (&item.assignment.file, &item.reasons))
                .collect::<Vec<_>>(),
            right
                .audit_queue
                .iter()
                .map(|item| (&item.assignment.file, &item.reasons))
                .collect::<Vec<_>>(),
            "审计队列必须按新归属重算"
        );
        assert_eq!(left.truncated, right.truncated);
    }

    #[test]
    fn local_reassignment_matches_full_projection_when_neighborhood_is_stable() {
        // 改派与任何边都不相连的孤立文件：邻域结论完全稳定，局部投影应与全量逐格一致
        // （同时也覆盖“从 Unassigned Dock 挪进业务域”这条路径）。
        let mut graph = chain_graph();
        graph.add_node(file_node(SOLO));
        graph.add_node(symbol_node(SOLO));
        let options = DomainEngineOptions::default();
        let mut cache = IncrementalDomainCache::new(&graph, Some(&spec_with(&[])), &options);
        assert_eq!(dock_of(cache.view(), SOLO), Some("unassigned"));
        let spec_after = spec_with(&[(SOLO, "shipping")]);
        cache.reassign(&graph, &spec_after, &options);
        assert_eq!(cache.mode(), RecomputeMode::Incremental);
        let full = compute_domains_with_spec(&graph, Some(&spec_after), &options);
        assert_same_projection(cache.view(), &full.view);
        assert_eq!(domain_of(cache.view(), SOLO), Some("shipping"));
        assert_eq!(domain_of(&full.view, SOLO), Some("shipping"));
        assert_eq!(files_in(cache.view(), "shipping"), vec![SOLO]);
    }

    #[test]
    fn reassignment_to_open_domain_lands_in_shared_dock() {
        let mut graph = chain_graph();
        graph.add_node(file_node(SOLO));
        graph.add_node(symbol_node(SOLO));
        let options = DomainEngineOptions::default();
        let mut spec = spec_with(&[]);
        spec.domains.push(ArchDomain {
            id: "infra_shared".into(),
            label: "Infra".into(),
            kind: ArchDomainKind::Open,
            include_globs: vec!["infra/**".into()],
            ..ArchDomain::default()
        });
        spec.normalize();
        spec.rebuild_allow_rules();
        let mut cache = IncrementalDomainCache::new(&graph, Some(&spec), &options);
        assert_eq!(dock_of(cache.view(), SOLO), Some("unassigned"));
        let mut after = spec.clone();
        after.domains[2].pinned_files.push(SOLO.to_string());
        after.normalize();
        after.rebuild_allow_rules();
        cache.reassign(&graph, &after, &options);
        assert_eq!(cache.mode(), RecomputeMode::Incremental);
        // 开放域按 ID 语义落到 Infra Dock，与全量管线一致。
        assert_eq!(domain_of(cache.view(), SOLO), Some("infra"));
        assert_eq!(dock_of(cache.view(), SOLO), Some("infra"));
        let full = compute_domains_with_spec(&graph, Some(&after), &options);
        assert_eq!(domain_of(&full.view, SOLO), Some("infra"));
        assert_same_projection(cache.view(), &full.view);
    }

    #[test]
    fn batch_reassignment_applies_every_pinned_file() {
        // 审计队列一次确认多条改派时，ArchSpec 会同时带上多个 pin。
        let mut graph = chain_graph();
        graph.add_node(file_node(SOLO));
        graph.add_node(symbol_node(SOLO));
        let options = DomainEngineOptions::default();
        let mut cache = IncrementalDomainCache::new(&graph, Some(&spec_with(&[])), &options);
        let spec_after = spec_with(&[("alpha/b.rs", "shipping"), (SOLO, "shipping")]);
        let view = cache.reassign(&graph, &spec_after, &options).clone();
        assert_eq!(cache.mode(), RecomputeMode::Incremental);
        assert_eq!(cache.stats().acl_files, 2, "两个改派点都必须进 ACL");
        assert_eq!(domain_of(&view, "alpha/b.rs"), Some("shipping"));
        assert_eq!(domain_of(&view, SOLO), Some("shipping"));
        let full = compute_domains_with_spec(&graph, Some(&spec_after), &options);
        for file in ["alpha/b.rs", SOLO] {
            assert_eq!(
                domain_of(&view, file),
                domain_of(&full.view, file),
                "{file} 改派结论必须与全量一致"
            );
        }
    }

    #[test]
    fn repeated_reassignment_without_pin_change_is_free() {
        let graph = chain_graph();
        let options = DomainEngineOptions::default();
        let mut cache = IncrementalDomainCache::new(&graph, Some(&spec_with(&[])), &options);
        let spec_after = spec_with(&[("alpha/b.rs", "shipping")]);
        let first = cache.reassign(&graph, &spec_after, &options).clone();
        let second = cache.reassign(&graph, &spec_after, &options).clone();
        assert_eq!(cache.stats().full, 1);
        assert_eq!(cache.stats().incremental, 2);
        assert_eq!(cache.stats().acl_files, 1, "同一 pin 不应重复推送");
        assert_eq!(first, second);
    }

    #[test]
    fn options_and_structure_changes_fall_back_to_full() {
        let graph = chain_graph();
        let options = DomainEngineOptions::default();
        let mut cache = IncrementalDomainCache::new(&graph, Some(&spec_with(&[])), &options);
        let spec_after = spec_with(&[("alpha/b.rs", "shipping")]);

        // 1) 参数变化（等价于前端换 filters / options）：必须全量。
        let mut other = options.clone();
        other.max_iterations = 7;
        cache.reassign(&graph, &spec_after, &other);
        assert_eq!(cache.mode(), RecomputeMode::Full, "参数变化必须失效缓存");
        assert_eq!(cache.stats().full, 2);

        // 2) spec 结构变化（新增域）：必须全量。
        let mut restructured = spec_after.clone();
        restructured.domains.push(ArchDomain {
            id: "infra_ops".into(),
            label: "Infra".into(),
            kind: ArchDomainKind::Open,
            include_globs: vec!["ops/**".into()],
            ..ArchDomain::default()
        });
        restructured.normalize();
        cache.reassign(&graph, &restructured, &options);
        assert_eq!(cache.mode(), RecomputeMode::Full, "结构变化必须失效缓存");

        // 3) 撤销 pin（文件解锁）：本地无法还原 glob/锚点种子，必须全量。
        cache.reassign(&graph, &spec_with(&[]), &options);
        assert_eq!(cache.mode(), RecomputeMode::Full, "解锁改派必须回退全量");

        // 4) 换图：文件字典不同，缓存不得串图。
        let mut other_graph = chain_graph();
        other_graph.add_node(file_node("alpha/h.rs"));
        other_graph.add_node(symbol_node("alpha/h.rs"));
        other_graph.add_edge(call_edge("alpha/g.rs", "alpha/h.rs"));
        let mut cache = IncrementalDomainCache::new(&graph, Some(&spec_with(&[])), &options);
        cache.reassign(&other_graph, &spec_after, &options);
        assert_eq!(cache.mode(), RecomputeMode::Full, "换图必须失效缓存");
    }

    #[test]
    fn sync_after_reassignment_returns_to_base_pins() {
        let graph = chain_graph();
        let options = DomainEngineOptions::default();
        let base = spec_with(&[]);
        let mut cache = IncrementalDomainCache::new(&graph, Some(&base), &options);
        cache.reassign(&graph, &spec_with(&[("alpha/b.rs", "shipping")]), &options);
        assert_eq!(domain_of(cache.view(), "alpha/b.rs"), Some("shipping"));
        // 前端又用原始 spec 请求 domains：撤销 pin = 解锁，必须回到全量口径。
        let view = cache.sync(&graph, Some(&base), &options).clone();
        assert_eq!(cache.mode(), RecomputeMode::Full);
        assert_eq!(cache.stats().full, 2);
        assert_eq!(domain_of(&view, "alpha/b.rs"), Some("billing"));
        // 同名 spec 再请求一次是纯命中，不再重算。
        cache.sync(&graph, Some(&base), &options);
        assert_eq!(cache.mode(), RecomputeMode::Incremental);
        assert_eq!(cache.stats().full, 2);
        // 只是把 pin 换成另一个仍锁定目标：同样命中 ACL，不重建三通道。
        let repinned = spec_with(&[("alpha/b.rs", "billing")]);
        let view = cache.sync(&graph, Some(&repinned), &options).clone();
        assert_eq!(cache.mode(), RecomputeMode::Incremental);
        assert_eq!(cache.stats().full, 2);
        assert_eq!(domain_of(&view, "alpha/b.rs"), Some("billing"));
        assert_eq!(files_in(&view, "billing").len(), CHAIN.len());
    }
}
