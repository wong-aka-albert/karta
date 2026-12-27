//! 链接阶段:把解析器留下的未解析引用落成 `INFERRED` 边。
//!
//! 本文件包含:
//! - [`LinkStats`] —解析结果计数(落边 / 多义丢弃 / 无候选 / 占位物化);
//! - [`Linker`] —按名字索引候选节点,单条引用的解析;
//! - [`link_into`] / [`link_into_detailed`] —按整批引用落边;
//! - [`link_detailed_by_file`] / [`link_with`] / [`link_with_prelinked`] —同一套规则,
//!   额外按引用文件分账(增量会话的局部重链复用后两个);
//! - [`prelink_event_channels`] —事件通道物化预扫(全引用级,增量会话单独复用)。
//!
//! 解析顺序(每一步都必须唯一,否则进入下一步):
//! 1. 名字命中且节点种类相容的候选只有一个 → 落边;
//! 2. 有限定路径时,用限定路径的最后一段收窄候选;
//! 3. 用调用方文件 `imports` 边指向的文件收窄候选;
//! 4. 仍然多义 → **丢弃并计数**,绝不按"第一个匹配"或"度数最高"猜。
//!
//! 跨端规范引用(`endpoint:` / `table:` / `event:`)走另一条通道:按**完整 ID 精确汇合**,
//! 不受语言隔离限制。HTTP 客户端调用在精确 ID 没有定义时,再按 `method` + 归一化段序列
//! 查**全仓**路由 Trie([`crate::route`]):`GET /users/42` 因此能连到别的文件里定义的
//! `GET /users/{param}`(静态段最多者优先,同精度多义直接丢弃、不挑一个)。
//! 两条通道都没有定义时由本模块确定性物化占位节点,保证 `Graph::validate()` 零悬空边、
//! 契约漂移与隐式表都能被看见。
//!
//! 本模块不知道任何语言语法:它只认"名字 + 限定路径 + 文件级导入"这三样东西,
//! 语言相关性留在各语言解析器里。

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::extract::{
    EVENT_ID_PREFIX, UNRESOLVED_ENDPOINT_SIGNATURE, UnresolvedRef, canonical_node,
    canonical_placeholder_signature, canonical_ref_kind, http_endpoint_parts,
};
use crate::route::{RouteMatch, RouteTrie, Segments};
use karta_model::graph::{Graph, Node, NodeId, NodeKind, Provenance, Relation, same_scope};

/// 一次链接的完整产出:[`LinkStats`] 计数 + 没连上的引用明细。
#[derive(Debug, Default, Clone)]
pub struct LinkOutcome {
    /// 计数摘要。
    pub stats: LinkStats,
    /// 没能落成边的引用(多义/无候选/源节点缺失),按输入顺序。
    pub dropped: Vec<UnresolvedRef>,
}

/// 链接结果计数。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LinkStats {
    /// 落成边的引用数。
    pub resolved: usize,
    /// 多义(有候选但不唯一)被丢弃的引用数。
    pub ambiguous: usize,
    /// 没有任何候选被丢弃的引用数。
    pub missing: usize,
    /// 为缺失的规范目标物化占位节点的次数(契约漂移 + 隐式表)。
    pub materialized: usize,
}

impl LinkStats {
    /// 被丢弃的引用总数。
    pub fn dropped(&self) -> usize {
        self.ambiguous + self.missing
    }
}

/// 一个候选:构造时把解析要用的字段一次取好。
///
/// 为什么不在 `resolve` 里现查图:一条引用要反复判断候选的种类/文件/语言,
/// 每次 `graph.node()` 再加"按文件找语言"的全图扫描会让链接阶段变成平方级
/// (实测 1.9k 文件的 Rust 仓库要 17 s)。
#[derive(Debug, Clone)]
struct Candidate {
    id: NodeId,
    kind: NodeKind,
    file: String,
    language: Option<String>,
}

/// 按名字索引候选节点的解析器。
///
/// 候选表在构造时按节点 ID 排序,保证同一张图上的解析结果稳定。
///
/// 增量重链(`crate::session` 的 Phase 2)依赖 [`Linker::refresh_files`] 按文件局部更新
/// 候选表:只需重建脏文件自己的符号桶,不必对整仓重新 `Linker::new`。
#[derive(Debug, Default, Clone)]
pub struct Linker {
    /// 展示名 → 候选(按 ID 排序)。
    by_label: HashMap<String, Vec<Candidate>>,
    /// 文件 → 它贡献过的展示名(局部刷新时先摘除旧候选)。
    by_file: BTreeMap<String, BTreeSet<String>>,
    /// 文件 → 语言(文件节点没有语言,取该文件里符号节点上的语言)。
    file_languages: HashMap<String, Option<String>>,
    /// workspace 内 crate 名(`-` 归一成 `_`)→ crate 根目录。
    ///
    /// 用来把函数体里的**内联全限定路径**(`halo_plugin::policy::validate_permissions(...)`)
    /// 锚到 crate 根:这类调用没有 `use`,拿不到"被导入文件"的证据,只能靠 crate 名。
    crates: Vec<(String, String)>,
    /// 全仓 HTTP 路由索引(method 分桶段 Trie):跨文件参数路由的汇合依据。
    http_routes: HttpRoutes,
}

/// 全图候选表(`Linker`)的构建次数。
///
/// 只作诊断与回归门禁用:Phase 2 局部重链**不允许**让它增长(增长说明退化成了全链)。
static LINKER_BUILDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 全图候选表已构建的次数(进程内累计)。
pub fn linker_build_count() -> usize {
    LINKER_BUILDS.load(std::sync::atomic::Ordering::Relaxed)
}

impl Linker {
    /// 从已有图(节点已全部加入)构造候选表;文件节点不参与。
    pub fn new(graph: &Graph) -> Self {
        LINKER_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut by_label: HashMap<String, Vec<Candidate>> = HashMap::new();
        let mut by_file: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut file_languages: HashMap<String, Option<String>> = HashMap::new();
        let mut crates: Vec<(String, String)> = Vec::new();
        // 全仓路由索引的原料:图里**真实定义**的 HTTP 端点(建表时再按 ID 排序)。
        let mut endpoints: Vec<&Node> = Vec::new();
        for node in graph.nodes() {
            // 文件不是候选;规范中间节点按完整 ID 精确汇合,不进名字表,
            // 否则一个 `endpoint:http:GET:/x` 的展示名会污染同名候选。
            if node.kind == NodeKind::File {
                if let Some((name, src_root)) = crate_root_dir(&node.file) {
                    crates.push((name, src_root));
                }
                continue;
            }
            if node.kind.is_canonical() {
                if node.kind == NodeKind::ApiEndpoint {
                    endpoints.push(node);
                }
                continue;
            }
            if node.language.is_some() {
                file_languages
                    .entry(node.file.clone())
                    .or_insert_with(|| node.language.clone());
            }
            by_label
                .entry(node.label.clone())
                .or_default()
                .push(Candidate {
                    id: node.id.clone(),
                    kind: node.kind,
                    file: node.file.clone(),
                    language: node.language.clone(),
                });
            by_file
                .entry(node.file.clone())
                .or_default()
                .insert(node.label.clone());
        }
        for candidates in by_label.values_mut() {
            candidates.sort_by(|left, right| left.id.cmp(&right.id));
        }
        crates.sort();
        crates.dedup();
        // `Graph::nodes()` 不承诺顺序:先按 ID 排序,同一归一 pattern 有多份定义时
        // 取字典序最小的那个 —— 同一张图索引两次必须得到同一张路由表。
        endpoints.sort_by(|left, right| left.id.cmp(&right.id));
        Self {
            by_label,
            by_file,
            file_languages,
            crates,
            http_routes: HttpRoutes::from_endpoints(&endpoints),
        }
    }

    /// 按文件局部刷新候选表(增量重链用):先摘掉这些文件的旧候选,再按当前图重建。
    ///
    /// 前提(由调用方的等价守卫保证):文件集合、规范中间节点定义集合与 `crates` 推导
    /// 依据(文件节点)都没变——所以 `crates` 与 `http_routes` 无需重建;这里只更新
    /// 符号候选桶与 `file_languages`。`placeholders`/派生节点都是规范中间节点,不进
    /// 名字表,因此链接期新增它们也不会让候选表失效。
    pub fn refresh_files(&mut self, graph: &Graph, files: &BTreeSet<String>) {
        if files.is_empty() {
            return;
        }
        for file in files {
            self.file_languages.remove(file);
            let Some(labels) = self.by_file.remove(file) else {
                continue;
            };
            for label in labels {
                let Some(candidates) = self.by_label.get_mut(&label) else {
                    continue;
                };
                candidates.retain(|candidate| candidate.file != *file);
                if candidates.is_empty() {
                    self.by_label.remove(&label);
                }
            }
        }
        let mut touched: BTreeSet<String> = BTreeSet::new();
        for node in graph.nodes() {
            if !files.contains(&node.file)
                || node.kind == NodeKind::File
                || node.kind.is_canonical()
            {
                continue;
            }
            if node.language.is_some() {
                self.file_languages
                    .entry(node.file.clone())
                    .or_insert_with(|| node.language.clone());
            }
            self.by_label
                .entry(node.label.clone())
                .or_default()
                .push(Candidate {
                    id: node.id.clone(),
                    kind: node.kind,
                    file: node.file.clone(),
                    language: node.language.clone(),
                });
            self.by_file
                .entry(node.file.clone())
                .or_default()
                .insert(node.label.clone());
            touched.insert(node.label.clone());
        }
        for label in touched {
            if let Some(candidates) = self.by_label.get_mut(&label) {
                candidates.sort_by(|left, right| left.id.cmp(&right.id));
            }
        }
    }

    /// 已登记的候选文件数(诊断用)。
    pub fn indexed_file_count(&self) -> usize {
        self.by_file.len()
    }

    /// 限定路径首段是 workspace 内的 crate 名时,把剩余段当模块路径去对候选文件。
    ///
    /// 函数体里的内联全限定调用没有 `use`,拿不到"被导入文件"的证据:
    /// `halo_plugin::policy::validate_permissions(...)` 以前整类落不了边,
    /// `impact` 会漏掉真实调用方。这里用 crate 名锚定,并要求**模块路径逐段相等**
    /// (剩余段只允许多出最后一段,那是类型/函数名本身),所以 `std::error::Error`
    /// 之类的路径不会被错锚到站内同名模块。
    fn crate_qualified(&self, file: &str, qualifier: &str) -> bool {
        if self.crates.is_empty() {
            return false;
        }
        let mut segments = qualifier
            .split("::")
            .map(str::trim)
            .filter(|segment| !segment.is_empty());
        let Some(first) = segments.next() else {
            return false;
        };
        let rest: Vec<&str> = segments.collect();
        let Some((_, dir)) = self.crates.iter().find(|(name, _)| name == first) else {
            return false;
        };
        let Some(rel) = file.strip_prefix(dir.as_str()) else {
            return false;
        };
        let Some(rel) = rel.strip_prefix('/') else {
            return false;
        };
        let Some(module) = module_segments(rel) else {
            return false;
        };
        rest.len() >= module.len() && rest[..module.len()] == module[..]
    }

    /// 限定路径是否能在**调用方可达的模块**中找到候选。
    ///
    /// 两条独立规则：
    /// - 绝对 crate 名路径（`halo_plugin::policy::…`）由 [`Self::crate_qualified`] 锚定 workspace crate；
    /// - Rust 相对路径（`crate::query::…` / `self::…` / `super::…`）按调用方与候选所在源码根、
    ///   文件模块路径逐段比对，不依赖调用方是否先写了 `use`。内联 `crate::query::Bar` 字段类型
    ///   与 `crate::query::parse_date()` 调用都必须走这条事实。
    fn qualified_reachable(&self, caller: &str, candidate: &Candidate, qualifier: &str) -> bool {
        self.crate_qualified(&candidate.file, qualifier)
            || rust_relative_qualified(caller, candidate, qualifier)
    }

    /// 解析一条引用:唯一命中返回目标 ID,否则返回 `None` 并计入统计。
    pub fn resolve(
        &self,
        graph: &Graph,
        reference: &UnresolvedRef,
        stats: &mut LinkStats,
    ) -> Option<NodeId> {
        let Some(candidates) = self.by_label.get(&reference.name) else {
            stats.missing += 1;
            return None;
        };
        let caller_language = self
            .file_languages
            .get(&reference.file)
            .and_then(|language| language.clone());
        let mut matches: Vec<&Candidate> = candidates
            .iter()
            .filter(|candidate| {
                accepts(
                    reference.relation,
                    candidate.kind,
                    !reference.qualifier.is_empty(),
                )
                // 语言隔离:Go 的 `time.Duration` 不该连到 TS 里同名的 `Duration`。
                && language_compatible(caller_language.as_deref(), candidate.language.as_deref())
            })
            .collect();
        if matches.is_empty() {
            stats.missing += 1;
            return None;
        }
        let imported = imported_files(graph, &reference.file);

        // 静态 receiver 方法调用只接受同 owner 的 Method；多义时不得借 import 猜一个。
        if let Some(owner) = reference.method_owner.as_deref() {
            let narrowed: Vec<&Candidate> = matches
                .into_iter()
                .filter(|candidate| {
                    candidate.kind == NodeKind::Method
                        && scope_tail(&candidate.id, &candidate.file) == Some(owner)
                        && (karta_model::graph::same_scope(
                            &reference.file,
                            &candidate.file,
                            caller_language.as_deref(),
                            candidate.language.as_deref(),
                        ) || imported.reaches(&candidate.file))
                })
                .collect();
            if narrowed.len() == 1 {
                stats.resolved += 1;
                return Some(narrowed[0].id.clone());
            }
            if narrowed.is_empty() {
                stats.missing += 1;
            } else {
                stats.ambiguous += 1;
            }
            return None;
        }

        // 无限定调用:名字唯一**且够得着**才落边。
        //
        // 「够得着」= 同文件 / 同包(Go、Java)/ 同 crate(Rust),或被本文件的 import
        // 覆盖。名字唯一但两者都不满足时,说明这是**外部同名类型**:例如
        // `use sqlparser::ast::Query;` 之后引用 `Query`,图里恰好只有站内某个
        // `struct Query`;连上去会造出一条跨 crate 的假依赖。宁可丢边也不猜。
        if matches.len() == 1 && reference.qualifier.is_empty() {
            let candidate = matches[0];
            let reachable = karta_model::graph::same_scope(
                &reference.file,
                &candidate.file,
                caller_language.as_deref(),
                candidate.language.as_deref(),
            ) || imported.reaches(&candidate.file);
            if reachable {
                stats.resolved += 1;
                return Some(candidate.id.clone());
            }
            stats.missing += 1;
            return None;
        }

        // 限定调用先按作用域尾段收窄,再要求"够得着";够不着的说明是外部同名类型,
        // 宁可丢边也不猜(`w.Write()` 之于 `io.Writer`)。
        if !reference.qualifier.is_empty() {
            match narrow_by_qualifier(
                &matches,
                &reference.qualifier,
                &reference.file,
                caller_language.as_deref(),
                &imported,
                self,
            ) {
                Narrowed::Matched(narrowed) => matches = narrowed,
                Narrowed::Unreachable => {
                    stats.ambiguous += 1;
                    return None;
                }
                Narrowed::NoMatch => {
                    // 尾段对不上任何作用域。此时**只允许靠导入关系确认**,并且限定段
                    // 必须就是那个文件自己的模块名:`paths::go_import_dirs` 里的 `paths`
                    // 对应 `src/paths.rs`(模块不是类型,不在作用域里)。
                    // 只要"被 import 覆盖"不够——`fmt::Errorf` 的文件也 import 了别的
                    // 有 `Errorf` 的文件,那会连错。
                    let narrowed: Vec<&Candidate> = matches
                        .iter()
                        .copied()
                        .filter(|candidate| {
                            (imported.covers(&candidate.file)
                                && file_module_matches(&candidate.file, &reference.qualifier))
                                || self.qualified_reachable(
                                    &reference.file,
                                    candidate,
                                    &reference.qualifier,
                                )
                        })
                        .collect();
                    if narrowed.len() == 1 {
                        stats.resolved += 1;
                        return Some(narrowed[0].id.clone());
                    }
                    stats.ambiguous += 1;
                    return None;
                }
            }
            if matches.len() == 1 {
                stats.resolved += 1;
                return Some(matches[0].id.clone());
            }
        }

        if imported.is_usable() {
            // 显式导入优先；只有直接候选为空时才展开门面重导出，避免 glob 抢走明确绑定。
            let narrowed: Vec<&Candidate> = matches
                .iter()
                .copied()
                .filter(|candidate| imported.covers(&candidate.file))
                .collect();
            if !narrowed.is_empty() {
                matches = narrowed;
            } else if !imported.re_exports.is_empty() {
                let reexported: Vec<&Candidate> = matches
                    .iter()
                    .copied()
                    .filter(|candidate| imported.re_exports.contains(&candidate.file.as_str()))
                    .collect();
                if !reexported.is_empty() {
                    matches = reexported;
                }
            }
        }
        if matches.len() == 1 {
            stats.resolved += 1;
            return Some(matches[0].id.clone());
        }
        stats.ambiguous += 1;
        None
    }
}

/// 批量解析:把引用落成边并加入图。
///
/// 端点不存在的引用(例如引用了没被索引的文件)计为 `missing`,不入图。
///
/// 跨端规范引用(`calls_endpoint`/`reads_table`/`writes_table`/`foreign_key` 且目标
/// 是 `endpoint:`/`table:` 完整 ID)按 ID 精确汇合、跳过语言隔离;图里还没有该节点时
/// 现场物化占位节点(`unresolved_endpoint`/`implicit_table`)再落边。
pub fn link_into(graph: &mut Graph, references: &[UnresolvedRef]) -> LinkStats {
    link_into_detailed(graph, references).stats
}

/// 链接并回传**没连上的引用**([`LinkOutcome::dropped`])。
///
/// 为什么不是"引用总数 - 已解析数":调用方要按文件统计盲区,必须知道**哪一条**
/// 没连上,不能只拿计数去猜。
pub fn link_into_detailed(graph: &mut Graph, references: &[UnresolvedRef]) -> LinkOutcome {
    let linked = link_detailed_by_file(graph, references);
    LinkOutcome {
        stats: linked.stats,
        dropped: linked.dropped,
    }
}

/// 单文件的链接计数与盲区明细。
#[derive(Debug, Default, Clone)]
pub struct FileLinkReport {
    /// 该文件引用落成的计数。
    pub stats: LinkStats,
    /// 该文件没能落成边的引用(多义/无候选/源节点缺失)。
    pub dropped: Vec<UnresolvedRef>,
}

/// 逐文件分账的链接结果。
///
/// [`LinkByFile::by_file`] 的计数之和恒等于 [`LinkByFile::stats`],唯一例外是
/// [`LinkByFile::unanchored`]:事件通道物化是**链接前的全局预扫**,它的计数不归属
/// 任何单个文件。局部重链(增量会话)按文件复用旧账,必须把这部分单独带上。
#[derive(Debug, Default, Clone)]
pub struct LinkByFile {
    /// 全部计数。
    pub stats: LinkStats,
    /// 全部没落成边的引用,按输入顺序。
    pub dropped: Vec<UnresolvedRef>,
    /// 按引用文件分账的计数与盲区。
    pub by_file: BTreeMap<String, FileLinkReport>,
    /// 事件通道物化预扫产生的计数(不含在 `by_file` 里)。
    pub unanchored: LinkStats,
}

/// 与 [`link_into_detailed`] **同一套规则**的链接,额外按引用文件分账。
///
/// 只多做一次"当前分组"的账簿快照,不改写任何解析分支:局部重链因此可以逐文件复用
/// 旧计数,而不必复制一份链接规则。引用必须按 `file` 聚集(索引与会话都按文件顺序
/// 产出引用);同一文件出现在不连续位置时,分账仍会把它们累加进同一个格子。
pub fn link_detailed_by_file(graph: &mut Graph, references: &[UnresolvedRef]) -> LinkByFile {
    let linker = Linker::new(graph);
    link_with(&linker, graph, references)
}

/// 用**调用方提供的候选表**完成链接(增量重链入口)。
///
/// 与 [`link_detailed_by_file`] 的解析分支逐字相同,区别只在候选表从哪来:
/// 局部重链传 [`Linker::refresh_files`] 更新过的缓存表,全链传 [`Linker::new`]。
///
/// 会先跑一次事件通道物化预扫(全引用级)。调用方若已经用
/// [`prelink_event_channels`] 对**全部**引用跑过,应改用 [`link_with_prelinked`],
/// 否则同一批畸形事件 ID 会被计两次 `missing`。
pub fn link_with(linker: &Linker, graph: &mut Graph, references: &[UnresolvedRef]) -> LinkByFile {
    let unanchored = prelink_event_channels(graph, references);
    link_with_inner(linker, graph, references, unanchored)
}

/// 与 [`link_with`] 完全同规则,但**跳过**事件通道预扫。
///
/// 只给"已经对全部引用跑过 [`prelink_event_channels`]"的增量路径用:预扫是跨文件
/// 全局计数,局部重链若只按子集再扫一遍,`manifest.link.missing` 就会偏离全量。
pub fn link_with_prelinked(
    linker: &Linker,
    graph: &mut Graph,
    references: &[UnresolvedRef],
) -> LinkByFile {
    link_with_inner(linker, graph, references, LinkStats::default())
}

/// 链接主体:按引用文件分账 + 汇总计数。
fn link_with_inner(
    linker: &Linker,
    graph: &mut Graph,
    references: &[UnresolvedRef],
    unanchored: LinkStats,
) -> LinkByFile {
    let mut stats = LinkStats::default();
    let mut dropped: Vec<UnresolvedRef> = Vec::new();
    let mut by_file: BTreeMap<String, FileLinkReport> = BTreeMap::new();
    // 事件通道物化预扫的计数是全局的:分账从零开始,两边互不污染。
    stats.materialized += unanchored.materialized;
    stats.missing += unanchored.missing;
    let mut group = LinkStats::default();
    let mut group_file: Option<&str> = None;
    for reference in references {
        // 引用按文件聚集:换文件时把上一组的账结掉。
        if group_file != Some(reference.file.as_str()) {
            if let Some(file) = group_file {
                credit(&mut by_file, file, group);
                stats.resolved += group.resolved;
                stats.ambiguous += group.ambiguous;
                stats.missing += group.missing;
                stats.materialized += group.materialized;
            }
            group = LinkStats::default();
            group_file = Some(reference.file.as_str());
        }
        if graph.node(&reference.src).is_none() {
            group.missing += 1;
            record_drop(&mut by_file, &reference.file, reference);
            dropped.push(reference.clone());
            continue;
        }
        let resolved = match canonical_reference_kind(reference) {
            Some(kind) => linker.resolve_canonical(graph, kind, reference, &mut group),
            // 订阅边的目标允许直接写**消费者节点 ID**(内联回调没有可解析的名字),
            // 命中就落边,没命中再退回普通符号解析。
            None if reference.relation == Relation::SubscribesEvent
                && graph.node(&reference.name).is_some() =>
            {
                group.resolved += 1;
                Some(reference.name.clone())
            }
            None => linker.resolve(graph, reference, &mut group),
        };
        match resolved {
            Some(dst) if dst != reference.src => {
                let provenance = resolved_provenance(graph, reference, &dst);
                let mut edge = reference.into_edge(dst);
                if edge.provenance == Provenance::HeuristicAst {
                    edge.provenance = provenance;
                }
                graph.add_edge(edge);
            }
            // 解析到自己(自递归)不连边,但也**不算**盲区:目标是确定的。
            Some(_) => {}
            None => {
                record_drop(&mut by_file, &reference.file, reference);
                dropped.push(reference.clone());
            }
        }
    }
    if let Some(file) = group_file {
        credit(&mut by_file, file, group);
        stats.resolved += group.resolved;
        stats.ambiguous += group.ambiguous;
        stats.missing += group.missing;
        stats.materialized += group.materialized;
    }
    LinkByFile {
        stats,
        dropped,
        by_file,
        unanchored,
    }
}

/// 把一组的计数记到某个文件账上。
fn credit(by_file: &mut BTreeMap<String, FileLinkReport>, file: &str, group: LinkStats) {
    let entry = by_file.entry(file.to_string()).or_default();
    entry.stats.resolved += group.resolved;
    entry.stats.ambiguous += group.ambiguous;
    entry.stats.missing += group.missing;
    entry.stats.materialized += group.materialized;
}

/// 记一条盲区明细。
fn record_drop(
    by_file: &mut BTreeMap<String, FileLinkReport>,
    file: &str,
    reference: &UnresolvedRef,
) {
    by_file
        .entry(file.to_string())
        .or_default()
        .dropped
        .push(reference.clone());
}

/// 为源码里出现的事件通道物化占位节点(只补缺失的),并计入 `stats`。
///
/// 锚点确定性:优先取**字典序最小的发布方** `file:line`;没有发布方时取字典序最小的
/// 消费方。这样孤儿消费者也能得到可核实的位置,而增量重建时不会因为文件处理顺序不同
/// 让占位节点在两次构建间漂移。
///
/// 公共入口 [`prelink_event_channels`] 是给增量会话用的:该预扫是**全引用级**的,局部
/// 重链必须对全部引用(而不是只对重链子集)跑一遍,计数才能与全量构建对上。
fn materialize_event_channels(
    graph: &mut Graph,
    references: &[UnresolvedRef],
    stats: &mut LinkStats,
) {
    let mut anchors: BTreeMap<&str, (u8, &str, u32)> = BTreeMap::new();
    for reference in references {
        let (id, rank) = match reference.relation {
            Relation::PublishesEvent => (reference.name.as_str(), 0u8),
            Relation::SubscribesEvent => (reference.src.as_str(), 1u8),
            _ => continue,
        };
        if !id.starts_with(EVENT_ID_PREFIX) || graph.node(id).is_some() {
            continue;
        }
        let candidate = (rank, reference.file.as_str(), reference.line);
        anchors
            .entry(id)
            .and_modify(|current| {
                if candidate < *current {
                    *current = candidate;
                }
            })
            .or_insert(candidate);
    }
    for (id, (_, file, line)) in anchors {
        let Some(node) = canonical_node(
            NodeKind::EventChannel,
            id,
            file,
            line,
            canonical_placeholder_signature(NodeKind::EventChannel),
        ) else {
            stats.missing += 1;
            continue;
        };
        graph.add_node(node);
        stats.materialized += 1;
    }
}

/// 事件通道物化预扫的公共入口(增量会话的局部重链复用同一份实现)。
///
/// 语义与 [`link_with`] 内部的预扫完全一致:按**全部**引用找出"被发布/订阅、但仓库内
/// 没有定义"的事件通道,确定性物化占位节点。返回的 [`LinkStats`] 是全局计数
/// (`materialized`/`missing`),可以整份并进本轮链接摘要。
pub fn prelink_event_channels(graph: &mut Graph, references: &[UnresolvedRef]) -> LinkStats {
    let mut stats = LinkStats::default();
    materialize_event_channels(graph, references, &mut stats);
    stats
}

/// 这条引用是否指向规范中间节点(端点/表/事件通道);是则返回目标节点种类。
///
/// 只有 7 种跨端关系走这条通道:`handled_by` 的目标是处理函数,按普通符号解析。
///
/// 公共口径:增量会话重锚占位节点时要按同一份"哪些引用会跨端精确汇合"规则挑锚点,
/// 复制一份关系表迟早会漂移。
pub fn canonical_reference_kind(reference: &UnresolvedRef) -> Option<NodeKind> {
    match reference.relation {
        Relation::CallsEndpoint
        | Relation::ReadsTable
        | Relation::WritesTable
        | Relation::ForeignKey
        | Relation::PublishesEvent
        | Relation::SubscribesEvent => canonical_ref_kind(&reference.name),
        _ => None,
    }
}

/// 全仓 HTTP 路由索引:method 分桶段 Trie + 归一 pattern → 图里真实端点 ID。
///
/// 只登记 `endpoint:http:<METHOD>:<path>` 且**不是占位**的节点:链接阶段物化出来的
/// 字面量占位(`unresolved_endpoint`)不是路由定义,不能反过来被别的调用命中,
/// 否则"猜不到"会被伪装成"已定义"。
#[derive(Debug, Default, Clone)]
struct HttpRoutes {
    /// 段 Trie:只负责"这条路径最像哪条 pattern"。
    trie: RouteTrie,
    /// method → 归一 pattern → 端点 ID(同一 pattern 多份定义时取字典序最小者)。
    endpoints: BTreeMap<String, BTreeMap<String, String>>,
}

impl HttpRoutes {
    /// 从图里的端点节点(`endpoints` 已按 ID 排序)建只读索引。
    ///
    /// 段归一读不全的路径(`/{id}`、含拼接残片)不进 Trie,它们仍能靠完整 ID 精确汇合。
    fn from_endpoints(endpoints: &[&Node]) -> Self {
        let mut routes = Self::default();
        for node in endpoints {
            if node.signature.as_deref() == Some(UNRESOLVED_ENDPOINT_SIGNATURE) {
                continue;
            }
            let Some((method, path)) = http_endpoint_parts(&node.id) else {
                continue;
            };
            let Some(segments) = Segments::parse(&path) else {
                continue;
            };
            routes.trie.insert(&method, &segments);
            routes
                .endpoints
                .entry(method)
                .or_default()
                .entry(segments.path().to_string())
                .or_insert_with(|| node.id.clone());
        }
        routes
    }

    /// 用调用 ID 里的 method + path 查全仓路由。
    ///
    /// 只有 HTTP 端点 ID 才有候选;`endpoint:rpc:*`/`endpoint:mcp:*` 与读不全的路径
    /// 一律 [`EndpointRoute::Miss`],由调用方按原逻辑物化占位。
    fn lookup(&self, id: &str) -> EndpointRoute {
        let Some((method, path)) = http_endpoint_parts(id) else {
            return EndpointRoute::Miss;
        };
        let Some(segments) = Segments::parse(&path) else {
            return EndpointRoute::Miss;
        };
        match self.trie.match_route(&method, &segments) {
            RouteMatch::Hit(pattern) => self
                .endpoints
                .get(&method)
                .and_then(|patterns| patterns.get(pattern))
                .cloned()
                .map_or(EndpointRoute::Miss, EndpointRoute::Hit),
            RouteMatch::Ambiguous => EndpointRoute::Ambiguous,
            RouteMatch::Miss => EndpointRoute::Miss,
        }
    }
}

/// 全仓路由查询结果。
#[derive(Debug, Clone, PartialEq, Eq)]
enum EndpointRoute {
    /// 命中一条图里**真实存在**的端点 ID(可以是参数路由)。
    Hit(String),
    /// 同精度多义:不挑一个,也不物化占位。
    Ambiguous,
    /// 没有候选:交给占位物化(契约漂移)。
    Miss,
}

impl Linker {
    /// 规范引用解析:已有定义直接落边;HTTP 调用在精确 ID 不存在时先查全仓段 Trie;
    /// 仍然没有定义才确定性物化占位节点。
    ///
    /// 占位节点的 `file:line` 取**引用发生处**,`signature` 标记缺失原因,`language` 为空
    /// (语言无关)。后写入的同 ID 节点(真正的定义方)会覆盖占位,因此增量重建后占位会
    /// 自然消失。
    fn resolve_canonical(
        &self,
        graph: &mut Graph,
        kind: NodeKind,
        reference: &UnresolvedRef,
        stats: &mut LinkStats,
    ) -> Option<NodeId> {
        let id = reference.name.as_str();
        // 旧图里的 HTTP 字面量占位不是定义:新增参数路由后必须允许 Trie 重新汇合,
        // 否则只有全量重建才能摆脱旧占位。其它规范占位仍按既有精确 ID 复用。
        let stale_http_placeholder = graph.node(id).is_some_and(|existing| {
            reference.relation == Relation::CallsEndpoint
                && kind == NodeKind::ApiEndpoint
                && existing.kind == kind
                && existing.signature.as_deref() == Some(UNRESOLVED_ENDPOINT_SIGNATURE)
        });
        if let Some(existing) = graph.node(id) {
            if existing.kind != kind {
                // 同一 ID 被别种节点占用(外部导入图的脏数据):宁可不连。
                stats.ambiguous += 1;
                return None;
            }
            if !stale_http_placeholder {
                stats.resolved += 1;
                return Some(id.to_string());
            }
        }
        // 精确 ID 不存在(或只是旧 HTTP 占位):客户端调用先在**全仓** method 分桶段 Trie 里按段汇合,
        // 于是 `GET /users/42` 能连到别的文件定义的 `GET /users/{param}`。
        // 表读写/外键/事件/RPC 与之前一致:精确 ID 不存在就是不存在,没有段级回退。
        if reference.relation == Relation::CallsEndpoint && kind == NodeKind::ApiEndpoint {
            match self.http_routes.lookup(id) {
                EndpointRoute::Hit(target) => {
                    stats.resolved += 1;
                    return Some(target);
                }
                // 同精度多义:绝不挑一个,也不物化字面量占位——占位是"定义了但没连上"的
                // 证据,拿它冒充"已解析的定义"会把猜不到伪装成事实。
                EndpointRoute::Ambiguous => {
                    stats.ambiguous += 1;
                    return None;
                }
                EndpointRoute::Miss => {}
            }
        }
        // Trie 也没有候选时保留旧占位及其原锚点,不要把每次增量重建都计成新物化。
        if stale_http_placeholder {
            stats.resolved += 1;
            return Some(id.to_string());
        }
        // 占位节点的 `file:line` 取引用发生处,签名标记缺失原因;ID 派生不出展示名说明
        // 引用本身是坏数据,按"无候选"丢弃,不造无从核实的节点。
        let Some(node) = canonical_node(
            kind,
            id,
            &reference.file,
            reference.line,
            canonical_placeholder_signature(kind),
        ) else {
            stats.missing += 1;
            return None;
        };
        graph.add_node(node);
        stats.resolved += 1;
        stats.materialized += 1;
        Some(id.to_string())
    }
}

/// 两个符号是否可能有关系:语言不同就不可能(跨语言 FFI 不建模)。
///
/// 只有一边有语言(外部导入的节点)时放行,保持宽容。
fn language_compatible(caller: Option<&str>, target: Option<&str>) -> bool {
    match (caller, target) {
        (Some(caller), Some(target)) => caller == target,
        _ => true,
    }
}

/// 关系与目标节点种类是否相容;不相容说明是另一个实体的同名符号。
///
/// `qualified` 表示引用带了限定路径:只有 `Type::name(...)` 这种写法才可能是关联
/// 函数/方法;不带限定的 `name()` 只可能是自由函数(方法调用需要 receiver)。
fn accepts(relation: Relation, kind: NodeKind, qualified: bool) -> bool {
    match relation {
        Relation::Calls => match kind {
            NodeKind::Function => true,
            NodeKind::Method => qualified,
            _ => false,
        },
        Relation::References => matches!(
            kind,
            NodeKind::Struct
                | NodeKind::Enum
                | NodeKind::Trait
                | NodeKind::TypeAlias
                | NodeKind::Module
                | NodeKind::Const
                | NodeKind::Static
                | NodeKind::Macro
        ),
        Relation::HasField => matches!(
            kind,
            NodeKind::Struct | NodeKind::Enum | NodeKind::Trait | NodeKind::TypeAlias
        ),
        Relation::Implements | Relation::Inherits => kind == NodeKind::Trait,
        // 跨端中间节点只能按完整 ID 汇合(见 `canonical_reference_kind`),
        // 按名字解析到这里说明解析器给错了目标,丢弃而不是连到同名符号。
        Relation::CallsEndpoint
        | Relation::ReadsTable
        | Relation::WritesTable
        | Relation::ForeignKey => kind.is_canonical(),
        // 端点 → 处理方:处理函数可能是自由函数,也常是方法(`Bridge::api`),
        // 解析器只知道绑定名,所以两种都接受;多义仍由候选唯一性挡住。
        // 处理方是**文件**时请直接产出 `handled_by` 边(文件节点不在名字候选表里)。
        Relation::HandledBy => matches!(kind, NodeKind::Function | NodeKind::Method),
        _ => true,
    }
}

/// 用限定路径的最后一段去匹配候选的作用域末尾(忽略 `crate`/`self`/`super`/`Self`)。
///
/// **可达性**:光名字对上不足以落边。`w.Write()` 里的 `w` 是 `io.Writer`(外部接口),
/// 本地可能正好有个 `Writer` 类型带 `Write` 方法——按名字猜就会连错。所以候选必须
/// 在"调用方够得着"的地方:同文件、同包/同 crate,或者被调用方 import 了。
/// 一个都够不着说明这个类型来自没被索引的外部包,丢弃。
fn narrow_by_qualifier<'a>(
    matches: &[&'a Candidate],
    qualifier: &str,
    caller: &str,
    caller_language: Option<&str>,
    imported: &Imported<'_>,
    linker: &Linker,
) -> Narrowed<'a> {
    let mut segments: Vec<&str> = qualifier
        .split("::")
        .map(str::trim)
        .filter(|segment| !matches!(*segment, "" | "crate" | "self" | "super" | "Self"))
        .collect();
    let Some(last) = segments.pop() else {
        return Narrowed::NoMatch;
    };
    let narrowed: Vec<&'a Candidate> = matches
        .iter()
        .copied()
        .filter(|candidate| {
            scope_tail(&candidate.id, &candidate.file).is_some_and(|tail| tail == last)
        })
        .collect();
    if narrowed.is_empty() {
        return Narrowed::NoMatch;
    }
    let reachable: Vec<&'a Candidate> = narrowed
        .iter()
        .copied()
        .filter(|candidate| {
            imported.reaches(&candidate.file)
                || same_scope(
                    caller,
                    &candidate.file,
                    caller_language,
                    candidate.language.as_deref(),
                )
                || linker.qualified_reachable(caller, candidate, qualifier)
        })
        .collect();
    if reachable.is_empty() {
        return Narrowed::Unreachable;
    }
    Narrowed::Matched(reachable)
}

/// 限定名收窄的结果。
enum Narrowed<'a> {
    /// 收窄后的候选(非空)。
    Matched(Vec<&'a Candidate>),
    /// 没有候选的作用域尾段是这个名字:限定名可能是模块路径,交给下一步。
    NoMatch,
    /// 有同名作用域,但调用方够不着:说明是外部同名类型。
    Unreachable,
}

/// 取节点 ID 的作用域最后一段:`a.rs::Agent::run` → `Agent`;自由函数无作用域。
fn scope_tail<'a>(id: &'a str, file: &str) -> Option<&'a str> {
    let scope = id.strip_prefix(file)?.strip_prefix("::")?;
    let (parent, _) = scope.rsplit_once("::")?;
    parent.rsplit("::").next()
}

/// 调用方文件导入的东西:具体文件 + 包目录。
///
/// Java/Go 的导入是包级的(见 `add_edge_or_prune`),所以"导入"既可能是文件,也可能是
/// 一个目录前缀;收窄时两者都算被导入。
pub struct Imported<'a> {
    files: Vec<&'a str>,
    directories: Vec<&'a str>,
    /// 被导入的 `mod.rs` 门面**再导出**的文件(`pub use` 一层)。
    re_exports: Vec<&'a str>,
}

impl Imported<'_> {
    fn is_usable(&self) -> bool {
        !self.files.is_empty() || !self.directories.is_empty()
    }

    /// 某个文件是否属于"被导入"的范围。
    fn covers(&self, file: &str) -> bool {
        self.files.contains(&file)
            || self.directories.iter().any(|directory| {
                // `dir:.` 是工作区根包:只覆盖直接位于根下的文件,不能吞掉子目录。
                if *directory == "." {
                    !file.contains('/')
                } else {
                    file.strip_prefix(directory)
                        .is_some_and(|rest| rest.starts_with('/'))
                }
            })
    }

    /// 包含**再导出**之后的可达范围:用于"名字唯一 → 至少够得着"的判断。
    ///
    /// 只放宽到门面文件的一层 `pub use`,不做传递闭包:传递会把"导入了 `services/mod.rs`"
    /// 变成"能看见 services 下所有文件",多义引用会被错误地收窄成唯一。
    pub fn reaches(&self, file: &str) -> bool {
        self.covers(file) || self.re_exports.contains(&file)
    }
}

/// 文件是 crate 根(`*/src/lib.rs`、`*/src/main.rs`、仓库根 `lib.rs`)时返回
/// (crate 名, crate 源码根目录)。仓库根的 `lib.rs` 没有 crate 名,返回 `None`。
///
/// `crates/halo-plugin/src/lib.rs` → ("halo_plugin", "crates/halo-plugin/src")。
fn crate_root_dir(file: &str) -> Option<(String, String)> {
    let dir = file
        .strip_suffix("/src/lib.rs")
        .or_else(|| file.strip_suffix("/src/main.rs"))?;
    let name = dir.rsplit('/').next()?.replace('-', "_");
    if name.is_empty() {
        return None;
    }
    Some((name, format!("{dir}/src")))
}

/// 候选文件相对 crate 根的模块路径段(去掉 `mod`/文件名)。
///
/// `policy.rs` → ["policy"];`controller/mod.rs` → ["controller"];
/// `controller/traits.rs` → ["controller", "traits"]。
fn module_segments(rel: &str) -> Option<Vec<&str>> {
    let stem = rel.strip_suffix(".rs")?;
    let mut parts: Vec<&str> = stem.split('/').filter(|part| !part.is_empty()).collect();
    if matches!(parts.last(), Some(&"mod") | Some(&"lib") | Some(&"main")) {
        parts.pop();
    }
    Some(parts)
}

/// Rust 文件所属的源码根：`crates/a/src/query.rs` → `crates/a/src`，`src/a.rs` → `src`。
fn rust_source_root(file: &str) -> Option<&str> {
    if let Some(position) = file.rfind("/src/") {
        return Some(&file[..position + "/src".len()]);
    }
    file.starts_with("src/").then_some("src")
}

/// 限定路径以 Rust 相对关键字开头时，按源码根与模块段判断候选是否可达。
///
/// `qualifier` 是目标所在父路径（字段 `crate::query::Bar` 的限定为 `crate::query`；
/// 关联调用 `crate::query::Bar::new` 的限定为 `crate::query::Bar`）。候选文件的模块路径
/// 必须完全等于目标路径；关联项允许最后多一段且该段等于候选的 owner 类型。
fn rust_relative_qualified(caller: &str, candidate: &Candidate, qualifier: &str) -> bool {
    let Some(caller_root) = rust_source_root(caller) else {
        return false;
    };
    let Some(candidate_root) = rust_source_root(&candidate.file) else {
        return false;
    };
    if caller_root != candidate_root {
        return false;
    }
    let Some(caller_rel) = caller
        .strip_prefix(caller_root)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    let Some(candidate_rel) = candidate
        .file
        .strip_prefix(candidate_root)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    let (Some(caller_module), Some(candidate_module)) =
        (module_segments(caller_rel), module_segments(candidate_rel))
    else {
        return false;
    };
    let mut segments = qualifier
        .split("::")
        .map(str::trim)
        .filter(|segment| !segment.is_empty());
    let Some(first) = segments.next() else {
        return false;
    };
    let mut target: Vec<&str> = match first {
        "crate" => Vec::new(),
        "self" => caller_module,
        "super" => {
            let mut base = caller_module;
            if base.pop().is_none() {
                return false;
            }
            while segments.clone().next() == Some("super") {
                segments.next();
                if base.pop().is_none() {
                    return false;
                }
            }
            base
        }
        _ => return false,
    };
    target.extend(segments);
    if target.len() < candidate_module.len()
        || target[..candidate_module.len()] != candidate_module[..]
    {
        return false;
    }
    match target.len() - candidate_module.len() {
        0 => true,
        1 => {
            let owner = target[candidate_module.len()];
            scope_tail(&candidate.id, &candidate.file) == Some(owner)
        }
        _ => false,
    }
}

/// 文件自己的模块名是不是这个限定段:`src/paths.rs` → `paths`,
/// `src/paths/mod.rs` → `paths`,`models/db/log.go` → `db` 或 `log`。
///
/// 只看最后两段(文件名、所在目录):模块路径不会再往深处套。
fn file_module_matches(file: &str, qualifier: &str) -> bool {
    let name = qualifier.rsplit("::").next().unwrap_or(qualifier);
    if name.is_empty() {
        return false;
    }
    let stem = file.rsplit_once('.').map_or(file, |(head, _)| head);
    let mut parts: Vec<&str> = stem.split('/').collect();
    // `mod.rs` / `index.ts`:模块名取所在目录。
    if matches!(parts.last(), Some(&"mod") | Some(&"index")) {
        parts.pop();
    }
    parts.iter().rev().take(2).any(|part| *part == name)
}

pub fn imported_files<'a>(graph: &'a Graph, file: &str) -> Imported<'a> {
    let mut files: Vec<&str> = Vec::new();
    let mut directories: Vec<&str> = Vec::new();
    for edge in graph.out_edges(&format!("file:{file}")) {
        if edge.relation != Relation::Imports {
            continue;
        }
        if let Some(target) = edge.dst.strip_prefix("dir:") {
            directories.push(target);
        } else if let Some(target) = edge.dst.strip_prefix("file:") {
            files.push(target);
        }
    }
    // 门面重导出按工作列表求不动点：Rust `mod.rs`/crate 入口、JS/TS `index.*`、
    // Python `__init__.py`。只有直接候选为空时才使用这些间接文件（见调用方），
    // 并设置明确轮次上限，循环 glob 不会导致无限遍历。
    let mut re_exports: Vec<&str> = Vec::new();
    let mut visited: BTreeSet<&str> = files.iter().copied().collect();
    let mut queue: VecDeque<&str> = files.iter().copied().collect();
    let mut rounds = 0usize;
    let max_rounds = graph.node_count().saturating_add(2);
    while let Some(facade) = queue.pop_front() {
        rounds += 1;
        if rounds > max_rounds {
            break;
        }
        if !is_reexport_facade(facade) {
            continue;
        }
        for edge in graph.out_edges(&format!("file:{facade}")) {
            if edge.relation != Relation::Imports {
                continue;
            }
            if let Some(inner) = edge.dst.strip_prefix("file:")
                && inner != file
                && visited.insert(inner)
            {
                re_exports.push(inner);
                queue.push_back(inner);
            }
        }
    }
    files.sort_unstable();
    files.dedup();
    directories.sort_unstable();
    directories.dedup();
    re_exports.sort_unstable();
    re_exports.dedup();
    Imported {
        files,
        directories,
        re_exports,
    }
}

/// 是否为允许传播重导出的模块门面，而非任意普通源码文件。
fn is_reexport_facade(file: &str) -> bool {
    matches!(
        file.rsplit('/').next().unwrap_or(file),
        "mod.rs"
            | "lib.rs"
            | "main.rs"
            | "index.ts"
            | "index.tsx"
            | "index.js"
            | "index.jsx"
            | "index.mjs"
            | "index.cjs"
            | "__init__.py"
    )
}

/// 根据最终命中证据标注来源精度；调用方显式给出的更高/更低精度不被覆盖。
fn resolved_provenance(graph: &Graph, reference: &UnresolvedRef, dst: &str) -> Provenance {
    if let Some(kind) = canonical_reference_kind(reference)
        && let Some(target) = graph.node(dst)
    {
        if target.signature.as_deref() != canonical_placeholder_signature(kind) {
            return Provenance::ContractAnchored;
        }
        return Provenance::StaticNormalized;
    }
    let Some(target) = graph.node(dst) else {
        return Provenance::HeuristicAst;
    };
    let imported = imported_files(graph, &reference.file);
    if imported.reaches(&target.file)
        || !reference.qualifier.is_empty()
        || reference.file == target.file
    {
        Provenance::StaticNormalized
    } else {
        Provenance::HeuristicAst
    }
}

#[cfg(test)]
mod dropped_tests {
    use super::*;
    use karta_model::graph::{Node, NodeKind};

    fn graph_with_run() -> Graph {
        let mut graph = Graph::new();
        graph.add_node(Node {
            id: "src/lib.rs::run".into(),
            label: "run".into(),
            kind: NodeKind::Function,
            file: "src/lib.rs".into(),
            line: 1,
            end_line: 3,
            signature: None,
            language: Some("rust".into()),
            doc: None,
            deprecated: false,
        });
        graph.add_node(Node {
            id: "src/lib.rs::target".into(),
            label: "target".into(),
            kind: NodeKind::Function,
            file: "src/lib.rs".into(),
            line: 5,
            end_line: 7,
            signature: None,
            language: Some("rust".into()),
            doc: None,
            deprecated: false,
        });
        graph
    }

    fn reference(name: &str, line: u32) -> UnresolvedRef {
        UnresolvedRef {
            scope: Default::default(),
            provenance: Default::default(),
            src: "src/lib.rs::run".into(),
            relation: Relation::Calls,
            name: name.into(),
            qualifier: String::new(),
            method_owner: None,
            file: "src/lib.rs".into(),
            line,
        }
    }

    #[test]
    fn dropped_lists_only_references_without_an_edge() {
        // 同一文件里:一条能连上(`target`),两条连不上(不存在 / 源不在图里)。
        let mut graph = graph_with_run();
        let ok = reference("target", 2);
        let missing = reference("nowhere", 2);
        let mut orphan = reference("target", 3);
        orphan.src = "src/lib.rs::ghost".into();
        let outcome = link_into_detailed(&mut graph, &[ok, missing.clone(), orphan.clone()]);
        assert_eq!(outcome.stats.resolved, 1);
        assert_eq!(outcome.stats.missing, 2);
        assert_eq!(outcome.dropped, vec![missing, orphan]);
        // 连上的那条确实落成了边(置信度由链接阶段判定,这里只看端点)。
        assert!(
            graph
                .edges()
                .iter()
                .any(|edge| edge.src == "src/lib.rs::run"
                    && edge.dst == "src/lib.rs::target"
                    && edge.relation == Relation::Calls)
        );
    }

    /// 逐文件分账必须与聚合计数一致:局部重链按文件复用旧账,靠的就是这条不变量。
    #[test]
    fn per_file_accounting_sums_to_the_aggregate() {
        let mut graph = graph_with_run();
        graph.add_node(Node {
            id: "src/app.rs::boot".into(),
            label: "boot".into(),
            kind: NodeKind::Function,
            file: "src/app.rs".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: Some("rust".into()),
            doc: None,
            deprecated: false,
        });
        let mut other = reference("target", 4);
        other.src = "src/app.rs::boot".into();
        other.file = "src/app.rs".into();
        let missing = reference("nowhere", 2);
        let mut orphan = reference("target", 3);
        orphan.src = "src/app.rs::ghost".into();
        orphan.file = "src/app.rs".into();
        let references = vec![reference("target", 2), missing, other, orphan];

        let linked = link_detailed_by_file(&mut graph, &references);
        let by_file_total: usize = linked.by_file.values().map(|r| r.stats.resolved).sum();
        assert_eq!(linked.stats.resolved, by_file_total);
        assert_eq!(linked.stats.resolved, 2);
        // 两条无候选(一条名字不存在、一条源节点不在图里)按各自文件分账。
        assert_eq!(linked.stats.missing, 2);
        assert_eq!(linked.dropped.len(), 2);
        assert_eq!(
            linked
                .by_file
                .get("src/lib.rs")
                .map(|report| (report.stats.resolved, report.dropped.len())),
            Some((1, 1))
        );
        assert_eq!(
            linked
                .by_file
                .get("src/app.rs")
                .map(|report| (report.stats.resolved, report.dropped.len())),
            Some((1, 1))
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::graph::{Confidence, Edge, EdgeScope, Node};

    fn symbol(id: &str, kind: NodeKind, file: &str, line: u32) -> Node {
        symbol_in(id, kind, file, line, "rust")
    }

    fn symbol_in(id: &str, kind: NodeKind, file: &str, line: u32, language: &str) -> Node {
        Node {
            id: id.to_string(),
            label: id.rsplit("::").next().unwrap_or(id).to_string(),
            kind,
            file: file.to_string(),
            line,
            end_line: line,
            signature: None,
            language: Some(language.to_string()),
            doc: None,
            deprecated: false,
        }
    }

    fn call(src: &str, name: &str, qualifier: &str, file: &str) -> UnresolvedRef {
        UnresolvedRef {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.to_string(),
            relation: Relation::Calls,
            name: name.to_string(),
            qualifier: qualifier.to_string(),
            method_owner: None,
            file: file.to_string(),
            line: 7,
        }
    }

    fn method_call(src: &str, name: &str, owner: &str, file: &str) -> UnresolvedRef {
        let mut reference = call(src, name, owner, file);
        reference.method_owner = Some(owner.to_string());
        reference
    }

    fn base_graph() -> Graph {
        Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                Node::file("src/b.rs"),
                Node::file("src/c.rs"),
                symbol("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                symbol("src/a.rs::shared", NodeKind::Function, "src/a.rs", 3),
                symbol("src/b.rs::helper", NodeKind::Function, "src/b.rs", 5),
            ],
            Vec::new(),
        )
    }

    #[test]
    fn method_owner_links_only_the_unique_cross_file_method() {
        let caller = "crates/app/src/api/a.rs::Bridge::outer";
        let target = "crates/app/src/api/b.rs::Bridge::inner";
        let mut graph = Graph::from_parts(
            vec![
                Node::file("crates/app/src/api/a.rs"),
                Node::file("crates/app/src/api/b.rs"),
                Node::file("crates/app/src/api/c.rs"),
                Node::file("crates/app/src/api/d.rs"),
                Node::file("crates/app/src/api/e.rs"),
                symbol(caller, NodeKind::Method, "crates/app/src/api/a.rs", 1),
                symbol(target, NodeKind::Method, "crates/app/src/api/b.rs", 3),
                symbol(
                    "crates/app/src/api/c.rs::Other::inner",
                    NodeKind::Method,
                    "crates/app/src/api/c.rs",
                    5,
                ),
                symbol(
                    "crates/app/src/api/d.rs::inner",
                    NodeKind::Function,
                    "crates/app/src/api/d.rs",
                    7,
                ),
                symbol(
                    "crates/app/src/api/e.rs::Bridge::inner",
                    NodeKind::Function,
                    "crates/app/src/api/e.rs",
                    9,
                ),
            ],
            Vec::new(),
        );
        let stats = link_into(
            &mut graph,
            &[method_call(
                caller,
                "inner",
                "Bridge",
                "crates/app/src/api/a.rs",
            )],
        );
        assert_eq!(stats.resolved, 1);
        let calls: Vec<_> = graph
            .out_edges(caller)
            .filter(|edge| edge.relation == Relation::Calls)
            .collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].dst, target);
        assert_eq!(calls[0].confidence, Confidence::Inferred);
        assert_eq!(calls[0].file.as_deref(), Some("crates/app/src/api/a.rs"));
    }

    #[test]
    fn method_owner_ambiguity_never_uses_imports_to_guess() {
        let caller = "crates/app/src/c.rs::Bridge::outer";
        let left = "crates/app/src/a.rs::Bridge::dup";
        let right = "crates/app/src/b.rs::Bridge::dup";
        let mut graph = Graph::from_parts(
            vec![
                Node::file("crates/app/src/a.rs"),
                Node::file("crates/app/src/b.rs"),
                Node::file("crates/app/src/c.rs"),
                symbol(caller, NodeKind::Method, "crates/app/src/c.rs", 1),
                symbol(left, NodeKind::Method, "crates/app/src/a.rs", 3),
                symbol(right, NodeKind::Method, "crates/app/src/b.rs", 5),
            ],
            vec![Edge {
                src: "file:crates/app/src/c.rs".into(),
                dst: "file:crates/app/src/a.rs".into(),
                relation: Relation::Imports,
                confidence: Confidence::Extracted,
                file: Some("crates/app/src/c.rs".into()),
                line: 1,
                scope: EdgeScope::Production,
                provenance: Provenance::HeuristicAst,
            }],
        );
        let stats = link_into(
            &mut graph,
            &[method_call(caller, "dup", "Bridge", "crates/app/src/c.rs")],
        );
        assert_eq!(stats.resolved, 0);
        assert_eq!(stats.ambiguous, 1);
        assert!(
            graph
                .out_edges(caller)
                .all(|edge| edge.relation != Relation::Calls)
        );
    }

    #[test]
    fn inline_crate_qualified_call_resolves_without_use() {
        // 函数体里的 `halo_plugin::policy::validate_permissions(...)`:没有 `use`,
        // 靠 crate 名锚定 + 模块路径逐段相等落边(以前整类丢失,impact 漏调用方)。
        let mut graph = Graph::from_parts(
            vec![
                Node::file("crates/app/src/x.rs"),
                Node::file("crates/halo-plugin/src/lib.rs"),
                Node::file("crates/halo-plugin/src/policy.rs"),
                symbol(
                    "crates/app/src/x.rs::caller",
                    NodeKind::Function,
                    "crates/app/src/x.rs",
                    1,
                ),
                symbol(
                    "crates/halo-plugin/src/policy.rs::validate_permissions",
                    NodeKind::Function,
                    "crates/halo-plugin/src/policy.rs",
                    5,
                ),
            ],
            Vec::new(),
        );
        let stats = link_into(
            &mut graph,
            &[call(
                "crates/app/src/x.rs::caller",
                "validate_permissions",
                "halo_plugin::policy",
                "crates/app/src/x.rs",
            )],
        );
        assert_eq!(stats.resolved, 1);
        let targets: Vec<&str> = graph
            .out_edges("crates/app/src/x.rs::caller")
            .map(|edge| edge.dst.as_str())
            .collect();
        assert_eq!(
            targets,
            ["crates/halo-plugin/src/policy.rs::validate_permissions"]
        );
    }

    #[test]
    fn crate_qualified_requires_the_module_path_to_match() {
        // 首段不是 workspace crate(`std`)、或模块段对不上(`policy` vs `storage`),
        // 都不能借这条规则落边——否则就是按名字瞎猜。
        let mut graph = Graph::from_parts(
            vec![
                Node::file("crates/app/src/x.rs"),
                Node::file("crates/halo-plugin/src/lib.rs"),
                Node::file("crates/halo-plugin/src/policy.rs"),
                symbol(
                    "crates/app/src/x.rs::caller",
                    NodeKind::Function,
                    "crates/app/src/x.rs",
                    1,
                ),
                symbol(
                    "crates/halo-plugin/src/policy.rs::validate_permissions",
                    NodeKind::Function,
                    "crates/halo-plugin/src/policy.rs",
                    5,
                ),
            ],
            Vec::new(),
        );
        for qualifier in [
            "std::policy",
            "halo_plugin::storage",
            "other_plugin::policy",
        ] {
            let stats = link_into(
                &mut graph,
                &[call(
                    "crates/app/src/x.rs::caller",
                    "validate_permissions",
                    qualifier,
                    "crates/app/src/x.rs",
                )],
            );
            assert_eq!(
                stats.resolved, 0,
                "限定路径 `{qualifier}` 不该落边:{stats:?}"
            );
        }
        assert_eq!(graph.out_edges("crates/app/src/x.rs::caller").count(), 0);
    }

    #[test]
    fn mod_facade_reexport_makes_the_definition_reachable() {
        // `use halo_core::controller::{Reconciler}` 的落点是 `controller/mod.rs`,
        // 而 `Reconciler` 定义在 `controller/traits.rs`(mod.rs 里是 `pub use traits::*`)。
        // 只看直接导入会把 8 个 `impl Reconciler for …` 全部丢掉。
        let mut graph = Graph::from_parts(
            vec![
                Node::file("crates/app/src/controller.rs"),
                Node::file("crates/core/src/controller/mod.rs"),
                Node::file("crates/core/src/controller/traits.rs"),
                symbol(
                    "crates/app/src/controller.rs::AttachmentReconciler",
                    NodeKind::Struct,
                    "crates/app/src/controller.rs",
                    3,
                ),
                symbol(
                    "crates/core/src/controller/traits.rs::Reconciler",
                    NodeKind::Trait,
                    "crates/core/src/controller/traits.rs",
                    5,
                ),
            ],
            Vec::new(),
        );
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:crates/app/src/controller.rs".into(),
            dst: "file:crates/core/src/controller/mod.rs".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("crates/app/src/controller.rs".into()),
            line: 5,
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:crates/core/src/controller/mod.rs".into(),
            dst: "file:crates/core/src/controller/traits.rs".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("crates/core/src/controller/mod.rs".into()),
            line: 3,
        });
        let reference = UnresolvedRef {
            scope: Default::default(),
            provenance: Default::default(),
            src: "crates/app/src/controller.rs::AttachmentReconciler".into(),
            relation: Relation::Implements,
            name: "Reconciler".into(),
            qualifier: String::new(),
            method_owner: None,
            file: "crates/app/src/controller.rs".into(),
            line: 12,
        };
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 1, "再导出不可见:{stats:?}");
        let targets: Vec<&str> = graph
            .out_edges("crates/app/src/controller.rs::AttachmentReconciler")
            .map(|edge| edge.dst.as_str())
            .collect();
        assert_eq!(
            targets,
            ["crates/core/src/controller/traits.rs::Reconciler"]
        );
    }

    #[test]
    fn unique_name_becomes_inferred_edge() {
        let mut graph = base_graph();
        let stats = link_into(
            &mut graph,
            &[call("src/a.rs::caller", "helper", "", "src/a.rs")],
        );
        assert_eq!(
            stats,
            LinkStats {
                resolved: 1,
                ..Default::default()
            }
        );
        let edge = graph
            .out_edges("src/a.rs::caller")
            .find(|edge| edge.relation == Relation::Calls)
            .expect("inferred edge");
        assert_eq!(edge.dst, "src/b.rs::helper");
        assert_eq!(edge.confidence, Confidence::Inferred);
        assert_eq!(edge.line, 7);
    }

    #[test]
    fn ambiguous_without_import_is_dropped() {
        let mut graph = base_graph();
        graph.add_node(symbol(
            "src/c.rs::helper",
            NodeKind::Function,
            "src/c.rs",
            9,
        ));
        let stats = link_into(
            &mut graph,
            &[call("src/a.rs::caller", "helper", "", "src/a.rs")],
        );
        assert_eq!(
            stats,
            LinkStats {
                ambiguous: 1,
                ..Default::default()
            }
        );
        assert_eq!(graph.out_edges("src/a.rs::caller").count(), 0);
    }

    #[test]
    fn import_narrows_ambiguous_name() {
        let mut graph = base_graph();
        graph.add_node(symbol(
            "src/c.rs::helper",
            NodeKind::Function,
            "src/c.rs",
            9,
        ));
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:src/a.rs".into(),
            dst: "file:src/c.rs".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("src/a.rs".into()),
            line: 2,
        });
        let stats = link_into(
            &mut graph,
            &[call("src/a.rs::caller", "helper", "", "src/a.rs")],
        );
        assert_eq!(stats.resolved, 1);
        let targets: Vec<&str> = graph
            .out_edges("src/a.rs::caller")
            .map(|edge| edge.dst.as_str())
            .collect();
        assert_eq!(targets, ["src/c.rs::helper"]);
    }

    #[test]
    fn qualifier_narrows_ambiguous_name() {
        let mut graph = base_graph();
        graph.add_node(symbol(
            "src/c.rs::Agent::helper",
            NodeKind::Method,
            "src/c.rs",
            9,
        ));
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:src/a.rs".into(),
            dst: "file:src/c.rs".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("src/a.rs".into()),
            line: 1,
        });
        let reference = call("src/a.rs::caller", "helper", "crate::c::Agent", "src/a.rs");
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 1);
        let targets: Vec<&str> = graph
            .out_edges("src/a.rs::caller")
            .map(|edge| edge.dst.as_str())
            .collect();
        assert_eq!(targets, ["src/c.rs::Agent::helper"]);
    }

    #[test]
    fn qualifier_from_external_type_is_dropped() {
        // `w.Write()` 里的 `w` 是外部接口 `io.Writer`:本地恰好有个 Writer.Write,
        // 但那不是它的实现。够不着(不同目录、没被导入)就不能落边。
        let mut graph = Graph::new();
        graph.add_node(symbol(
            "cmd/hook.go::cmd::write",
            NodeKind::Function,
            "cmd/hook.go",
            3,
        ));
        graph.add_node(symbol(
            "modules/zstd/zstd.go::zstd::Writer::Write",
            NodeKind::Method,
            "modules/zstd/zstd.go",
            9,
        ));
        let reference = call("cmd/hook.go::cmd::write", "Write", "Writer", "cmd/hook.go");
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 0, "猜出来的边比缺边更糟");
        assert!(graph.out_edges("cmd/hook.go::cmd::write").next().is_none());
    }

    #[test]
    fn cross_language_name_match_is_rejected() {
        // Go 的 `time.Duration` 不该连到 TS 里同名的 `Duration`(实测 gitea 上出现过)。
        let mut graph = Graph::new();
        graph.add_node(symbol_in(
            "pkg/app/x.go::app::run",
            NodeKind::Function,
            "pkg/app/x.go",
            3,
            "go",
        ));
        graph.add_node(symbol_in(
            "web/src/time.ts::Duration",
            NodeKind::TypeAlias,
            "web/src/time.ts",
            9,
            "typescript",
        ));
        let reference = call("pkg/app/x.go::app::run", "Duration", "", "pkg/app/x.go");
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 0, "跨语言同名不是同一个符号");
        assert!(graph.out_edges("pkg/app/x.go::app::run").next().is_none());
    }

    #[test]
    fn external_package_call_is_dropped() {
        // `fmt.Errorf(...)`:本仓没有 `fmt` 包,不能连到本仓同名的 `Errorf`。
        let mut graph = Graph::new();
        graph.add_node(symbol_in(
            "models/log.go::models::save",
            NodeKind::Function,
            "models/log.go",
            3,
            "go",
        ));
        graph.add_node(symbol_in(
            "models/log.go::models::Errorf",
            NodeKind::Function,
            "models/log.go",
            20,
            "go",
        ));
        graph.add_node(symbol_in(
            "models/db/log.go::db::Errorf",
            NodeKind::Function,
            "models/db/log.go",
            11,
            "go",
        ));
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:models/log.go".into(),
            dst: "file:models/db/log.go".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("models/log.go".into()),
            line: 1,
        });
        let reference = call(
            "models/log.go::models::save",
            "Errorf",
            "fmt",
            "models/log.go",
        );
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 0, "外部包的同名函数不是本仓的");
        assert!(
            graph
                .out_edges("models/log.go::models::save")
                .next()
                .is_none()
        );
    }

    #[test]
    fn same_package_qualifier_resolves() {
        // Go/Java 的同包类型不需要 import:同目录即够得着。
        let mut graph = Graph::new();
        graph.add_node(symbol_in(
            "pkg/app/x.go::app::run",
            NodeKind::Function,
            "pkg/app/x.go",
            3,
            "go",
        ));
        graph.add_node(symbol_in(
            "pkg/app/store.go::app::Store::Save",
            NodeKind::Method,
            "pkg/app/store.go",
            9,
            "go",
        ));
        let reference = call("pkg/app/x.go::app::run", "Save", "Store", "pkg/app/x.go");
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 1);
        let targets: Vec<&str> = graph
            .out_edges("pkg/app/x.go::app::run")
            .map(|edge| edge.dst.as_str())
            .collect();
        assert_eq!(targets, ["pkg/app/store.go::app::Store::Save"]);
    }

    #[test]
    fn package_import_narrows_to_its_files() {
        // Java/Go 的导入指向包节点 `dir:<path>`:收窄时按目录前缀算。
        let mut graph = Graph::new();
        graph.add_node(Node::file("cmd/hook.go"));
        graph.add_node(Node::file("modules/zstd/zstd.go"));
        graph.add_node(Node::file("modules/other/other.go"));
        graph.add_node(symbol(
            "cmd/hook.go::cmd::write",
            NodeKind::Function,
            "cmd/hook.go",
            3,
        ));
        graph.add_node(symbol(
            "modules/zstd/zstd.go::zstd::Encode",
            NodeKind::Function,
            "modules/zstd/zstd.go",
            9,
        ));
        graph.add_node(symbol(
            "modules/other/other.go::other::Encode",
            NodeKind::Function,
            "modules/other/other.go",
            9,
        ));
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:cmd/hook.go".into(),
            dst: "dir:modules/zstd".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("cmd/hook.go".into()),
            line: 1,
        });
        let stats = link_into(
            &mut graph,
            &[call("cmd/hook.go::cmd::write", "Encode", "", "cmd/hook.go")],
        );
        assert_eq!(stats.resolved, 1);
        let targets: Vec<&str> = graph
            .out_edges("cmd/hook.go::cmd::write")
            .map(|edge| edge.dst.as_str())
            .collect();
        assert_eq!(targets, ["modules/zstd/zstd.go::zstd::Encode"]);
    }

    #[test]
    fn package_import_makes_qualified_call_reachable() {
        let mut graph = Graph::new();
        graph.add_node(Node::file("pkg/app/app.go"));
        graph.add_node(Node::file("pkg/util/util.go"));
        graph.add_node(symbol_in(
            "pkg/app/app.go::app::Run",
            NodeKind::Function,
            "pkg/app/app.go",
            5,
            "go",
        ));
        graph.add_node(symbol_in(
            "pkg/util/util.go::util::Helper",
            NodeKind::Function,
            "pkg/util/util.go",
            3,
            "go",
        ));
        graph.add_node(Node {
            id: "dir:pkg/util".into(),
            label: "util".into(),
            kind: NodeKind::Module,
            file: "pkg/util/".into(),
            line: 0,
            end_line: 0,
            signature: None,
            language: None,
            doc: None,
            deprecated: false,
        });
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:pkg/app/app.go".into(),
            dst: "dir:pkg/util".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("pkg/app/app.go".into()),
            line: 3,
        });
        let reference = call(
            "pkg/app/app.go::app::Run",
            "Helper",
            "util",
            "pkg/app/app.go",
        );
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(
            stats,
            LinkStats {
                resolved: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn kind_mismatch_is_not_a_candidate() {
        let mut graph = base_graph();
        graph.add_node(symbol("src/c.rs::helper", NodeKind::Struct, "src/c.rs", 9));
        // 调用只认 function/method,结构体同名不算候选。
        let stats = link_into(
            &mut graph,
            &[call("src/a.rs::caller", "helper", "", "src/a.rs")],
        );
        assert_eq!(stats.resolved, 1, "结构体同名不应抢走调用候选");
    }

    #[test]
    fn missing_target_is_counted_and_ignored() {
        let mut graph = base_graph();
        let stats = link_into(
            &mut graph,
            &[call("src/a.rs::caller", "nowhere", "", "src/a.rs")],
        );
        assert_eq!(
            stats,
            LinkStats {
                missing: 1,
                ..Default::default()
            }
        );
        assert_eq!(graph.edge_count(), 0);
    }

    #[test]
    fn unknown_source_is_counted() {
        let mut graph = base_graph();
        let stats = link_into(
            &mut graph,
            &[call("src/a.rs::ghost", "helper", "", "src/a.rs")],
        );
        assert_eq!(stats.missing, 1);
        assert_eq!(graph.edge_count(), 0);
    }

    #[test]
    fn unqualified_call_never_matches_a_method() {
        // 只有方法叫 helper:无限定的 `helper()` 不可能是它的调用。
        let mut graph = Graph::from_parts(
            vec![
                Node::file("src/a.rs"),
                Node::file("src/c.rs"),
                symbol("src/a.rs::caller", NodeKind::Function, "src/a.rs", 1),
                symbol("src/c.rs::Agent::helper", NodeKind::Method, "src/c.rs", 9),
            ],
            Vec::new(),
        );
        let stats = link_into(
            &mut graph,
            &[call("src/a.rs::caller", "helper", "", "src/a.rs")],
        );
        assert_eq!(
            stats,
            LinkStats {
                missing: 1,
                ..Default::default()
            }
        );
        assert_eq!(graph.out_edges("src/a.rs::caller").count(), 0);
    }

    #[test]
    fn qualified_call_may_match_a_method() {
        let mut graph = base_graph();
        graph.add_node(symbol(
            "src/c.rs::Agent::helper",
            NodeKind::Method,
            "src/c.rs",
            9,
        ));
        // 真实 Rust 里要先 `use c::Agent;` 才写得出 `Agent::helper()`。
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:src/a.rs".into(),
            dst: "file:src/c.rs".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("src/a.rs".into()),
            line: 1,
        });
        let reference = call("src/a.rs::caller", "helper", "crate::c::Agent", "src/a.rs");
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 1);
    }

    #[test]
    fn rust_relative_crate_qualifiers_resolve_by_module_path_without_use_edges() {
        let model = "crates/app/src/model.rs";
        let query = "crates/app/src/query.rs";
        let other = "crates/other/src/query.rs";
        let mut graph = Graph::from_parts(
            vec![
                Node::file(model),
                Node::file(query),
                Node::file(other),
                symbol(
                    "crates/app/src/model.rs::SymbolBars",
                    NodeKind::Struct,
                    model,
                    10,
                ),
                symbol("crates/app/src/query.rs::Bar", NodeKind::Struct, query, 4),
                symbol(
                    "crates/app/src/query.rs::parse_date",
                    NodeKind::Function,
                    query,
                    8,
                ),
                symbol("crates/other/src/query.rs::Bar", NodeKind::Struct, other, 4),
            ],
            Vec::new(),
        );
        let field = UnresolvedRef {
            relation: Relation::HasField,
            ..call(
                "crates/app/src/model.rs::SymbolBars",
                "Bar",
                "crate::query",
                model,
            )
        };
        let date_call = call(
            "crates/app/src/model.rs::SymbolBars",
            "parse_date",
            "crate::query",
            model,
        );
        let stats = link_into(&mut graph, &[field, date_call]);
        assert_eq!(stats.resolved, 2, "{stats:?}");
        let targets: BTreeSet<&str> = graph
            .out_edges("crates/app/src/model.rs::SymbolBars")
            .map(|edge| edge.dst.as_str())
            .collect();
        assert!(targets.contains("crates/app/src/query.rs::Bar"));
        assert!(targets.contains("crates/app/src/query.rs::parse_date"));
        assert!(
            !targets.contains("crates/other/src/query.rs::Bar"),
            "crate:: 相对路径不得越过调用方源码根"
        );
        assert!(
            graph.out_edges(&format!("file:{model}")).next().is_none(),
            "解析不依赖伪造 use 边"
        );
    }

    #[test]
    fn bare_module_qualifier_resolves_through_imports() {
        let mut graph = base_graph();
        // `paths` 是模块名,不是类型:作用域尾段对不上,只能靠 `use crate::paths;` 的边确认。
        graph.add_node(symbol(
            "src/paths.rs::dir_of",
            NodeKind::Function,
            "src/paths.rs",
            4,
        ));
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "file:src/a.rs".into(),
            dst: "file:src/paths.rs".into(),
            relation: Relation::Imports,
            confidence: Confidence::Extracted,
            file: Some("src/a.rs".into()),
            line: 1,
        });
        let reference = call("src/a.rs::caller", "dir_of", "paths", "src/a.rs");
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 1);
    }

    #[test]
    fn bare_module_qualifier_without_import_stays_unlinked() {
        let mut graph = base_graph();
        graph.add_node(symbol(
            "src/paths.rs::dir_of",
            NodeKind::Function,
            "src/paths.rs",
            4,
        ));
        // 没有 imports 边就等于是外部模块(`fmt::write`),按名字连就是猜。
        let reference = call("src/a.rs::caller", "dir_of", "fmt", "src/a.rs");
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 0);
        assert_eq!(stats.ambiguous, 1);
    }

    #[test]
    fn reference_relation_prefers_type_kinds() {
        let mut graph = base_graph();
        graph.add_node(symbol("src/c.rs::Agent", NodeKind::Struct, "src/c.rs", 4));
        let reference = UnresolvedRef {
            relation: Relation::References,
            ..call("src/a.rs::caller", "Agent", "", "src/a.rs")
        };
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 1);
        assert_eq!(
            graph
                .out_edges("src/a.rs::caller")
                .next()
                .map(|edge| edge.relation),
            Some(Relation::References)
        );
    }

    #[test]
    fn has_field_only_links_unique_types_and_drops_ambiguity() {
        let mut graph = base_graph();
        graph.add_node(symbol("src/a.rs::Order", NodeKind::Struct, "src/a.rs", 2));
        graph.add_node(symbol("src/b.rs::Item", NodeKind::Struct, "src/b.rs", 4));
        graph.add_node(symbol("src/c.rs::Item", NodeKind::Function, "src/c.rs", 8));
        let reference = UnresolvedRef {
            relation: Relation::HasField,
            ..call("src/a.rs::Order", "Item", "", "src/a.rs")
        };
        let stats = link_into(&mut graph, std::slice::from_ref(&reference));
        assert_eq!(stats.resolved, 1, "同名函数不能参与字段类型链接");
        let edge = graph
            .out_edges("src/a.rs::Order")
            .find(|edge| edge.relation == Relation::HasField)
            .expect("字段组合边");
        assert_eq!(edge.dst, "src/b.rs::Item");

        graph.add_node(symbol("src/c.rs::Item", NodeKind::Struct, "src/c.rs", 12));
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.ambiguous, 1, "多个类型候选必须丢弃");
        assert_eq!(
            graph
                .out_edges("src/a.rs::Order")
                .filter(|edge| edge.relation == Relation::HasField)
                .count(),
            1,
            "多义重试不能新增猜测边"
        );
    }

    // ---- 跨端规范引用 -----------------------------------------------------

    /// 一条跨端规范引用(客户端 → 端点 / 函数 → 表)。
    fn canonical_ref(
        src: &str,
        relation: Relation,
        name: &str,
        file: &str,
        line: u32,
    ) -> UnresolvedRef {
        UnresolvedRef {
            scope: Default::default(),
            provenance: Default::default(),
            src: src.to_string(),
            relation,
            name: name.to_string(),
            qualifier: String::new(),
            method_owner: None,
            file: file.to_string(),
            line,
        }
    }

    fn endpoint_node(id: &str, file: &str, line: u32, language: &str) -> Node {
        Node {
            id: id.to_string(),
            label: crate::extract::endpoint_label_from_id(id).unwrap_or_else(|| id.to_string()),
            kind: NodeKind::ApiEndpoint,
            file: file.to_string(),
            line,
            end_line: line,
            signature: Some("GET handler".into()),
            language: Some(language.to_string()),
            doc: None,
            deprecated: false,
        }
    }

    #[test]
    fn calls_endpoint_crosses_language_isolation() {
        // 前端 TS 调 Rust 后端:语言隔离必须让路给完整 ID 汇合。
        let mut graph = Graph::new();
        graph.add_node(Node::file("web/src/api/client.ts"));
        graph.add_node(Node::file("crates/server/src/api.rs"));
        graph.add_node(symbol_in(
            "web/src/api/client.ts::HttpClient::arch",
            NodeKind::Method,
            "web/src/api/client.ts",
            12,
            "typescript",
        ));
        graph.add_node(endpoint_node(
            "endpoint:http:GET:/api/view/arch",
            "crates/server/src/api.rs",
            40,
            "rust",
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::HttpClient::arch",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/api/view/arch",
            "web/src/api/client.ts",
            12,
        );
        let stats = link_into(&mut graph, &[reference]);

        assert_eq!(
            stats,
            LinkStats {
                resolved: 1,
                ..Default::default()
            }
        );
        assert_eq!(stats.materialized, 0, "已有定义就用定义,不物化占位");
        let edge = graph
            .out_edges("web/src/api/client.ts::HttpClient::arch")
            .find(|edge| edge.relation == Relation::CallsEndpoint)
            .expect("跨端调用边");
        assert_eq!(edge.dst, "endpoint:http:GET:/api/view/arch");
        assert_eq!(edge.confidence, Confidence::Inferred);
        assert_eq!(edge.file.as_deref(), Some("web/src/api/client.ts"));
        assert_eq!(edge.line, 12);
        assert!(graph.validate().is_empty(), "占位/定义必须闭合");
    }

    // ---- 跨文件参数路由(全仓段 Trie) -------------------------------------

    /// 前端调用方节点(TS 方法)。
    fn client_node(id: &str, file: &str, line: u32) -> Node {
        symbol_in(id, NodeKind::Function, file, line, "typescript")
    }

    #[test]
    fn cross_file_call_links_to_parameter_endpoint() {
        // 后端在 api.rs 定义 `GET /users/{param}`,前端在别的文件用具体 id 调用:
        // 精确 ID 不存在,必须由全仓段 Trie 汇合到真实端点,而不是物化字面量占位。
        let mut graph = Graph::new();
        graph.add_node(Node::file("web/src/api/client.ts"));
        graph.add_node(Node::file("crates/server/src/api.rs"));
        graph.add_node(endpoint_node(
            "endpoint:http:GET:/users/{param}",
            "crates/server/src/api.rs",
            40,
            "rust",
        ));
        graph.add_node(client_node(
            "web/src/api/client.ts::load_user",
            "web/src/api/client.ts",
            12,
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::load_user",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/users/42",
            "web/src/api/client.ts",
            12,
        );
        let stats = link_into(&mut graph, &[reference]);

        assert_eq!(
            stats,
            LinkStats {
                resolved: 1,
                ..Default::default()
            }
        );
        assert_eq!(stats.materialized, 0, "命中真实定义就不许物化占位");
        let edge = graph
            .out_edges("web/src/api/client.ts::load_user")
            .find(|edge| edge.relation == Relation::CallsEndpoint)
            .expect("跨端调用边");
        assert_eq!(edge.dst, "endpoint:http:GET:/users/{param}");
        assert_eq!(edge.confidence, Confidence::Inferred);
        assert_eq!(edge.file.as_deref(), Some("web/src/api/client.ts"));
        assert_eq!(edge.line, 12);
        assert!(
            graph.node("endpoint:http:GET:/users/42").is_none(),
            "字面量占位不能出现: {:?}",
            graph.node("endpoint:http:GET:/users/42")
        );
        assert!(graph.validate().is_empty(), "占位/定义必须闭合");
    }

    #[test]
    fn static_route_wins_over_parameter_route() {
        // 静态段最多的 pattern 优先:`/users/me` 落到静态端点,`/users/42` 落到参数端点。
        let mut graph = Graph::new();
        for id in [
            "endpoint:http:GET:/users/me",
            "endpoint:http:GET:/users/{param}",
        ] {
            graph.add_node(endpoint_node(id, "crates/server/src/api.rs", 10, "rust"));
        }
        graph.add_node(client_node(
            "web/src/api/client.ts::load_me",
            "web/src/api/client.ts",
            20,
        ));
        graph.add_node(client_node(
            "web/src/api/client.ts::load_one",
            "web/src/api/client.ts",
            30,
        ));
        let references = [
            canonical_ref(
                "web/src/api/client.ts::load_me",
                Relation::CallsEndpoint,
                "endpoint:http:GET:/users/me",
                "web/src/api/client.ts",
                20,
            ),
            canonical_ref(
                "web/src/api/client.ts::load_one",
                Relation::CallsEndpoint,
                "endpoint:http:GET:/users/42",
                "web/src/api/client.ts",
                30,
            ),
        ];
        let stats = link_into(&mut graph, &references);

        assert_eq!(stats.resolved, 2);
        let dst = |src: &str| {
            graph
                .out_edges(src)
                .find(|edge| edge.relation == Relation::CallsEndpoint)
                .map(|edge| edge.dst.clone())
        };
        assert_eq!(
            dst("web/src/api/client.ts::load_me").as_deref(),
            Some("endpoint:http:GET:/users/me")
        );
        assert_eq!(
            dst("web/src/api/client.ts::load_one").as_deref(),
            Some("endpoint:http:GET:/users/{param}")
        );
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn route_fallback_never_borrows_another_method() {
        // 只有 POST 参数路由:GET 调用不能借道,仍按原逻辑物化占位。
        let mut graph = Graph::new();
        graph.add_node(endpoint_node(
            "endpoint:http:POST:/users/{param}",
            "crates/server/src/api.rs",
            10,
            "rust",
        ));
        graph.add_node(client_node(
            "web/src/api/client.ts::load_one",
            "web/src/api/client.ts",
            30,
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::load_one",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/users/42",
            "web/src/api/client.ts",
            30,
        );
        let stats = link_into(&mut graph, &[reference]);

        assert_eq!(stats.resolved, 1);
        assert_eq!(stats.materialized, 1, "没有 GET 路由就该物化占位");
        let edge = graph
            .out_edges("web/src/api/client.ts::load_one")
            .find(|edge| edge.relation == Relation::CallsEndpoint)
            .expect("跨端调用边");
        assert_eq!(
            edge.dst, "endpoint:http:GET:/users/42",
            "GET 不能连到 POST 路由上"
        );
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn route_fallback_requires_the_same_segment_count() {
        // 参数段只吃一段:`/users/42/posts` 不是 `/users/{param}`,也不能凑成假匹配。
        let mut graph = Graph::new();
        graph.add_node(endpoint_node(
            "endpoint:http:GET:/users/{param}",
            "crates/server/src/api.rs",
            10,
            "rust",
        ));
        graph.add_node(client_node(
            "web/src/api/client.ts::load_posts",
            "web/src/api/client.ts",
            30,
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::load_posts",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/users/42/posts",
            "web/src/api/client.ts",
            30,
        );
        let stats = link_into(&mut graph, &[reference]);

        assert_eq!(stats.materialized, 1, "段数不同就该按盲区物化占位");
        let edge = graph
            .out_edges("web/src/api/client.ts::load_posts")
            .find(|edge| edge.relation == Relation::CallsEndpoint)
            .expect("跨端调用边");
        assert_eq!(edge.dst, "endpoint:http:GET:/users/42/posts");
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn route_fallback_honours_trailing_wildcards() {
        // 尾段通配吃剩下的全部段(至少一段):Axum `/*rest` 这类兜底路由要能接住。
        let mut graph = Graph::new();
        graph.add_node(endpoint_node(
            "endpoint:http:GET:/api/*rest",
            "crates/server/src/api.rs",
            10,
            "rust",
        ));
        graph.add_node(client_node(
            "web/src/api/client.ts::call_api",
            "web/src/api/client.ts",
            30,
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::call_api",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/api/users/42",
            "web/src/api/client.ts",
            30,
        );
        let stats = link_into(&mut graph, &[reference]);

        assert_eq!(stats.resolved, 1);
        assert_eq!(stats.materialized, 0);
        let edge = graph
            .out_edges("web/src/api/client.ts::call_api")
            .find(|edge| edge.relation == Relation::CallsEndpoint)
            .expect("跨端调用边");
        assert_eq!(edge.dst, "endpoint:http:GET:/api/*rest");
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn route_fallback_refuses_same_specificity_ties() {
        // `/a/{p}/x` 与 `/a/x/{p}` 同精度:不挑一个,也不物化字面量占位冒充已定义定义。
        let mut graph = Graph::new();
        for id in [
            "endpoint:http:GET:/a/{param}/x",
            "endpoint:http:GET:/a/x/{param}",
        ] {
            graph.add_node(endpoint_node(id, "crates/server/src/api.rs", 10, "rust"));
        }
        graph.add_node(client_node(
            "web/src/api/client.ts::call_a",
            "web/src/api/client.ts",
            30,
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::call_a",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/a/x/x",
            "web/src/api/client.ts",
            30,
        );
        let outcome = link_into_detailed(&mut graph, std::slice::from_ref(&reference));

        assert_eq!(outcome.stats.ambiguous, 1, "多义要计数成 ambiguous");
        assert_eq!(outcome.stats.resolved, 0);
        assert_eq!(outcome.stats.materialized, 0, "多义不许物化占位");
        assert_eq!(outcome.dropped, vec![reference]);
        assert!(
            graph
                .out_edges("web/src/api/client.ts::call_a")
                .all(|edge| edge.relation != Relation::CallsEndpoint),
            "多义不能落边"
        );
        assert!(
            graph.node("endpoint:http:GET:/a/x/x").is_none(),
            "多义时不能把字面量占位伪装成已解析定义"
        );
        // 只有一条能命中时不构成多义。
        let reference = canonical_ref(
            "web/src/api/client.ts::call_a",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/a/x/y",
            "web/src/api/client.ts",
            30,
        );
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.resolved, 1);
        let edge = graph
            .out_edges("web/src/api/client.ts::call_a")
            .find(|edge| edge.relation == Relation::CallsEndpoint)
            .expect("唯一命中的跨端调用边");
        assert_eq!(edge.dst, "endpoint:http:GET:/a/x/{param}");
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn route_fallback_ignores_placeholders_as_definitions() {
        // 旧一轮链接物化出来的字面量占位不是路由定义:不能反过来让别的调用命中它。
        let mut graph = Graph::new();
        let mut placeholder = endpoint_node(
            "endpoint:http:GET:/users/{param}",
            "web/src/api/client.ts",
            5,
            "typescript",
        );
        placeholder.signature = Some(crate::extract::UNRESOLVED_ENDPOINT_SIGNATURE.to_string());
        graph.add_node(placeholder);
        graph.add_node(client_node(
            "web/src/api/client.ts::load_one",
            "web/src/api/client.ts",
            30,
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::load_one",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/users/42",
            "web/src/api/client.ts",
            30,
        );
        let stats = link_into(&mut graph, &[reference]);

        // 占位端点不是定义 → 没有可汇合的路由 → 按原逻辑物化自己的占位。
        assert_eq!(stats.materialized, 1);
        let edge = graph
            .out_edges("web/src/api/client.ts::load_one")
            .find(|edge| edge.relation == Relation::CallsEndpoint)
            .expect("跨端调用边");
        assert_eq!(edge.dst, "endpoint:http:GET:/users/42");
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn route_fallback_does_not_let_stale_literal_placeholder_win() {
        let literal = "endpoint:http:GET:/users/42";
        let parameter = "endpoint:http:GET:/users/{param}";
        let mut graph = Graph::new();
        graph.add_node(endpoint_node(parameter, "server/src/routes.rs", 8, "rust"));
        let mut stale = endpoint_node(literal, "web/src/api/client.ts", 12, "typescript");
        stale.signature = Some(crate::extract::UNRESOLVED_ENDPOINT_SIGNATURE.to_string());
        graph.add_node(stale);
        graph.add_node(client_node(
            "web/src/api/client.ts::load_one",
            "web/src/api/client.ts",
            30,
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::load_one",
            Relation::CallsEndpoint,
            literal,
            "web/src/api/client.ts",
            30,
        );

        let outcome = link_into_detailed(&mut graph, &[reference]);
        assert_eq!(outcome.stats.resolved, 1);
        assert_eq!(outcome.stats.materialized, 0);
        let edge = graph
            .out_edges("web/src/api/client.ts::load_one")
            .find(|edge| edge.relation == Relation::CallsEndpoint)
            .expect("旧占位不能抢占新参数路由");
        assert_eq!(edge.dst, parameter);
    }

    #[test]
    fn missing_endpoint_is_materialized_as_contract_drift() {
        let mut graph = Graph::new();
        graph.add_node(Node::file("web/src/api/client.ts"));
        graph.add_node(symbol_in(
            "web/src/api/client.ts::HttpClient::arch",
            NodeKind::Method,
            "web/src/api/client.ts",
            12,
            "typescript",
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::HttpClient::arch",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/api/view/arch",
            "web/src/api/client.ts",
            12,
        );
        let stats = link_into(&mut graph, &[reference]);

        assert_eq!(stats.resolved, 1);
        assert_eq!(stats.materialized, 1);
        let placeholder = graph
            .node("endpoint:http:GET:/api/view/arch")
            .expect("缺定义要物化占位");
        assert_eq!(placeholder.kind, NodeKind::ApiEndpoint);
        assert_eq!(
            placeholder.signature.as_deref(),
            Some("unresolved_endpoint")
        );
        assert_eq!(placeholder.label, "GET /api/view/arch");
        assert_eq!(placeholder.file, "web/src/api/client.ts");
        assert_eq!(placeholder.line, 12);
        assert_eq!(placeholder.language, None, "规范节点语言无关");
        assert!(graph.validate().is_empty(), "占位节点必须闭合悬空边");
    }

    #[test]
    fn missing_table_is_materialized_as_implicit_table() {
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/repo.rs"));
        graph.add_node(symbol(
            "src/repo.rs::load_orders",
            NodeKind::Function,
            "src/repo.rs",
            8,
        ));
        let references = [
            canonical_ref(
                "src/repo.rs::load_orders",
                Relation::ReadsTable,
                "table:orders",
                "src/repo.rs",
                9,
            ),
            canonical_ref(
                "src/repo.rs::load_orders",
                Relation::WritesTable,
                "table:orders",
                "src/repo.rs",
                10,
            ),
        ];
        let stats = link_into(&mut graph, &references);

        assert_eq!(stats.resolved, 2);
        assert_eq!(stats.materialized, 1, "同一张表只物化一次");
        let table = graph.node("table:orders").expect("隐式表占位");
        assert_eq!(table.kind, NodeKind::DbTable);
        assert_eq!(table.signature.as_deref(), Some("implicit_table"));
        assert_eq!(table.label, "orders");
        let relations: Vec<Relation> = graph
            .out_edges("src/repo.rs::load_orders")
            .map(|edge| edge.relation)
            .collect();
        assert_eq!(relations, [Relation::ReadsTable, Relation::WritesTable]);
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn real_definition_replaces_placeholder_on_rebuild() {
        // 第一次索引:只有调用方 → 占位。
        let mut first = Graph::new();
        first.add_node(symbol_in(
            "web/src/api/client.ts::HttpClient::arch",
            NodeKind::Method,
            "web/src/api/client.ts",
            12,
            "typescript",
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::HttpClient::arch",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/api/view/arch",
            "web/src/api/client.ts",
            12,
        );
        link_into(&mut first, std::slice::from_ref(&reference));
        assert_eq!(
            first
                .node("endpoint:http:GET:/api/view/arch")
                .and_then(|node| node.signature.clone())
                .as_deref(),
            Some("unresolved_endpoint")
        );

        // 第二次索引:后端路由文件进来了,同 ID 定义覆盖占位。
        let mut second = first.clone();
        second.add_node(endpoint_node(
            "endpoint:http:GET:/api/view/arch",
            "crates/server/src/api.rs",
            40,
            "rust",
        ));
        let stats = link_into(&mut second, std::slice::from_ref(&reference));
        assert_eq!(stats.resolved, 1);
        assert_eq!(stats.materialized, 0);
        let node = second
            .node("endpoint:http:GET:/api/view/arch")
            .expect("定义节点");
        assert_eq!(node.file, "crates/server/src/api.rs");
        assert_eq!(node.line, 40);
        assert_ne!(node.signature.as_deref(), Some("unresolved_endpoint"));
    }

    #[test]
    fn removal_of_definition_falls_back_to_placeholder() {
        // 定义方（后端路由）被删掉后，重建阶段必须重新物化占位，不能留着悬空边。
        let mut graph = Graph::new();
        graph.add_node(Node::file("web/src/api/client.ts"));
        graph.add_node(symbol_in(
            "web/src/api/client.ts::HttpClient::arch",
            NodeKind::Method,
            "web/src/api/client.ts",
            12,
            "typescript",
        ));
        let reference = canonical_ref(
            "web/src/api/client.ts::HttpClient::arch",
            Relation::CallsEndpoint,
            "endpoint:http:GET:/api/view/arch",
            "web/src/api/client.ts",
            12,
        );
        let stats = link_into(&mut graph, &[reference]);
        assert_eq!(stats.materialized, 1);
        assert_eq!(
            graph
                .node("endpoint:http:GET:/api/view/arch")
                .map(|node| node.kind),
            Some(NodeKind::ApiEndpoint)
        );
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn duplicate_canonical_references_share_one_placeholder() {
        let mut graph = Graph::new();
        graph.add_node(symbol_in(
            "web/src/a.ts::a",
            NodeKind::Function,
            "web/src/a.ts",
            3,
            "typescript",
        ));
        graph.add_node(symbol_in(
            "web/src/b.ts::b",
            NodeKind::Function,
            "web/src/b.ts",
            4,
            "typescript",
        ));
        let id = "endpoint:http:POST:/api/items";
        let references = [
            canonical_ref(
                "web/src/a.ts::a",
                Relation::CallsEndpoint,
                id,
                "web/src/a.ts",
                5,
            ),
            canonical_ref(
                "web/src/b.ts::b",
                Relation::CallsEndpoint,
                id,
                "web/src/b.ts",
                6,
            ),
            // 完全重复的一条:边靠 Graph 去重,节点不会再物化。
            canonical_ref(
                "web/src/a.ts::a",
                Relation::CallsEndpoint,
                id,
                "web/src/a.ts",
                5,
            ),
        ];
        let stats = link_into(&mut graph, &references);

        assert_eq!(stats.resolved, 3);
        assert_eq!(stats.materialized, 1);
        assert_eq!(
            graph
                .out_edges("web/src/a.ts::a")
                .filter(|edge| edge.relation == Relation::CallsEndpoint)
                .count(),
            1
        );
        assert_eq!(
            graph
                .in_edges(id)
                .filter(|edge| edge.relation == Relation::CallsEndpoint)
                .count(),
            2
        );
        let placeholder = graph.node(id).expect("占位节点");
        assert_eq!(placeholder.file, "web/src/a.ts", "先到先得,确定性");
    }

    #[test]
    fn canonical_relation_without_id_prefix_is_dropped() {
        // 关系是跨端的,目标却是裸名字:宁可不连,也不猜。
        let mut graph = Graph::new();
        graph.add_node(symbol(
            "src/a.rs::caller",
            NodeKind::Function,
            "src/a.rs",
            1,
        ));
        graph.add_node(symbol(
            "src/b.rs::helper",
            NodeKind::Function,
            "src/b.rs",
            1,
        ));
        let stats = link_into(
            &mut graph,
            &[canonical_ref(
                "src/a.rs::caller",
                Relation::CallsEndpoint,
                "helper",
                "src/a.rs",
                2,
            )],
        );
        assert_eq!(stats.resolved, 0);
        assert_eq!(stats.missing, 1);
        assert_eq!(graph.edge_count(), 0);
    }

    #[test]
    fn foreign_key_links_child_to_parent_tables() {
        let mut graph = Graph::new();
        graph.add_node(Node {
            id: "table:orders".into(),
            label: "orders".into(),
            kind: NodeKind::DbTable,
            file: "db/schema.sql".into(),
            line: 3,
            end_line: 3,
            signature: Some("id: bigint PK".into()),
            language: None,
            doc: None,
            deprecated: false,
        });
        let reference = canonical_ref(
            "table:orders",
            Relation::ForeignKey,
            "table:users",
            "db/schema.sql",
            4,
        );
        let stats = link_into(&mut graph, &[reference]);

        assert_eq!(stats.resolved, 1);
        assert_eq!(stats.materialized, 1, "父表没定义也要物化,便于标记缺失");
        let edge = graph
            .out_edges("table:orders")
            .find(|edge| edge.relation == Relation::ForeignKey)
            .expect("外键边");
        assert_eq!(edge.dst, "table:users");
        // 方向必须单向:父表不反向指向子表,否则 impact 会绕圈。
        assert_eq!(graph.out_edges("table:users").count(), 0);
        assert!(graph.validate().is_empty());
    }

    #[test]
    fn handled_by_links_endpoint_to_handler() {
        let mut graph = Graph::new();
        graph.add_node(Node::file("crates/server/src/api.rs"));
        graph.add_node(endpoint_node(
            "endpoint:http:GET:/api/view/arch",
            "crates/server/src/api.rs",
            40,
            "rust",
        ));
        graph.add_node(symbol(
            "crates/server/src/api.rs::Bridge::arch",
            NodeKind::Method,
            "crates/server/src/api.rs",
            120,
        ));
        let reference = canonical_ref(
            "endpoint:http:GET:/api/view/arch",
            Relation::HandledBy,
            "arch",
            "crates/server/src/api.rs",
            41,
        );
        let stats = link_into(&mut graph, &[reference]);

        assert_eq!(stats.resolved, 1);
        let edge = graph
            .out_edges("endpoint:http:GET:/api/view/arch")
            .find(|edge| edge.relation == Relation::HandledBy)
            .expect("端点 → 处理方");
        assert_eq!(edge.dst, "crates/server/src/api.rs::Bridge::arch");
        // 方向反了会让 trace_paths 在前端走不到后端。
        assert_eq!(
            graph
                .out_edges("crates/server/src/api.rs::Bridge::arch")
                .count(),
            0
        );
    }

    #[test]
    fn canonical_node_kind_conflict_is_not_linked() {
        let mut graph = Graph::new();
        graph.add_node(symbol(
            "src/a.rs::caller",
            NodeKind::Function,
            "src/a.rs",
            1,
        ));
        // 同一个 ID 被错误地当成函数节点(外部导入图脏数据):不连。
        graph.add_node(symbol(
            "endpoint:http:GET:/api/x",
            NodeKind::Function,
            "src/a.rs",
            9,
        ));
        let stats = link_into(
            &mut graph,
            &[canonical_ref(
                "src/a.rs::caller",
                Relation::CallsEndpoint,
                "endpoint:http:GET:/api/x",
                "src/a.rs",
                2,
            )],
        );
        assert_eq!(stats.resolved, 0);
        assert_eq!(stats.ambiguous, 1);
        assert_eq!(graph.edge_count(), 0);
    }

    #[test]
    fn malformed_canonical_id_is_dropped_without_materializing() {
        // `endpoint:http:GET` 派生不出展示名:不连、也不造无从核实的节点。
        let mut graph = Graph::new();
        graph.add_node(symbol(
            "src/a.rs::caller",
            NodeKind::Function,
            "src/a.rs",
            1,
        ));
        let stats = link_into(
            &mut graph,
            &[canonical_ref(
                "src/a.rs::caller",
                Relation::CallsEndpoint,
                "endpoint:http:GET",
                "src/a.rs",
                2,
            )],
        );
        assert_eq!(stats.resolved, 0);
        assert_eq!(stats.missing, 1);
        assert_eq!(stats.materialized, 0);
        assert_eq!(graph.node_count(), 1);
        assert_eq!(graph.edge_count(), 0);
    }
}
