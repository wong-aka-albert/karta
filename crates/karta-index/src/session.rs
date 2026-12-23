//! 内存增量同步会话：`docs/realtime-sync-plan.md` 的 Phase 1 与 Phase 2。
//!
//! 本文件包含:
//! - [`IncrementalSession`] —纯内存、无锁、无异步的增量索引会话;
//! - [`CachedFragment`] —逐文件分片缓存(戳 + 节点 + 确定边 + 未解析引用 + 挂载 + 流程事实);
//! - [`SessionSync`] —一轮同步的发布快照与账目(图、清单、盲区、重链文件、回退原因);
//! - [`SessionFallback`] —Phase 2 局部守卫未通过时如实上报的全链原因;
//! - [`CochangeRefresh`]/[`IncrementalSession::refresh_cochange`] —**唯一**会启动 Git 的入口。
//!
//! 三段语义:
//! 1. **普通同步零 Git、零图/清单磁盘往返**:图与清单只存在于内存(`Arc<Graph>` +
//!    `IndexManifest`),同步不读也不写 `graph.json`/`manifest.json`,也不跑 `git log`;
//!    共变快照沿用上一次([`IncrementalSession::synchronize`] 绝不采集)。宿主在
//!    `.git/HEAD`/`.git/logs/HEAD` 变化时显式调用
//!    [`IncrementalSession::refresh_cochange`],只有它才采集并更新当前图。
//! 2. **热同步只解析脏文件**:未变文件的节点/边/引用来自 [`CachedFragment`],
//!    盘上只做脏文件的 `metadata` + 一致性读。
//! 3. **`增量 == 全量`**:全链回退与 [`crate::index`] 的全量装配共用同一批公共装配函数
//!    ([`crate::mount::collect`]/[`crate::mount::apply_fragment`]/
//!    [`crate::link::link_with`]/[`crate::link::prelink_event_channels`]/
//!    [`karta_model::hierarchy::HierarchyModel::assemble`]/
//!    [`karta_model::effects::FlowIndex::build`]),链接规则只有一份(`link.rs`)。
//!
//! Phase 2 的局部重链有严格等价守卫(见 [`IncrementalSession::synchronize`] 的文档)。
//! 任一条件不能证明等价就回退**内存全链**:仍然零图/清单磁盘往返、只解析脏文件,
//! 只是链接重跑全部引用。
//!
//! 与 [`crate::index`] 的分工:索引负责"发现 + 落盘";本模块负责"发现结果已在内存里时
//! 的增量装配"。两边共用**同一批**装配函数([`crate::index::directory_files`]/
//! [`crate::index::add_edge_or_prune`]/[`crate::index::resolve_module_imports`]/
//! [`crate::index::apply_manifest_model`]/[`crate::index::suppress_relative_imports_at`]),
//! 包节点、模块说明符解析、`ManifestDep` 与物理层级都只有一份口径。
//!
//! 注入 [`ManifestProvider`] 时(生产 CLI 就注入 `StaticManifestProvider`):
//! - **全链**:扫描 → `provider.load` → 缓存清单模型 → [`crate::index::resolve_module_imports`];
//! - **热同步**:不再 `load`/`resolve_modules`。文件集合、工程清单内容与 imports 引用都被
//!   守卫锁住时,提供器派生的 `Imports` 边是"清单模型 + 模块说明符"的纯函数,直接继承;
//!   `ExactCompiler` 覆盖相对候选的语义用继承边重建 `compiler_sites` 后走同一份抑制逻辑;
//!   `ManifestDep` 由缓存的清单模型重放(纯数据,无 I/O)。
//!
//! 已知边界(实现取舍,不是未完成项):
//! - **占位节点锚点按全量口径重锚**:局部重链会按"全量链接会选中的第一条引用"重写占位
//!   节点的 `file`(`line` 与全量同样取那条引用),所以差分校验里的 `node.file` 不会漂移。
//! - **事件通道物化预扫是全局的**:局部重链对**全部**引用重跑一遍该预扫(只产物化/计数,
//!   不重解符号),因此 `manifest.link.missing/materialized` 与全量构建逐项相等。
//! - **每次发布都会重建整张图**(节点/确定边的克隆成本与图规模同阶):`Graph` 没有删除
//!   节点的 API,局部优化的收益集中在"只重解一小组引用",不在图结构复制本身。
//! - **候选表(`Linker`)常驻内存**:Phase 2 靠它跳过整仓 `by_label`/路由 Trie 重建,
//!   代价是一份(节点 ID, 种类, 文件, 语言)的候选副本;`Linker::new` 只在全链发生,
//!   回归测试用 [`crate::link::linker_build_count`] 守住这一点。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::panic;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use crate::extract::{
    ArtifactFileKind, ArtifactRegistry, ExtractorRegistry, FileFragment, Language,
    ManifestFileKind, Mount, SourceFile, UnresolvedRef, canonical_node,
    canonical_placeholder_signature, merge_fragment,
};
use crate::index::{
    CancelToken, ConsistentSource, IndexCache, IndexManifest, IndexOptions, IndexResult,
    IndexStats, LanguageCoverage, LinkSummary, ManifestProvider, ScanOutcome, content_hash,
    read_source_consistent, scan_files,
};
use crate::link::{
    FileLinkReport, LinkStats, Linker, canonical_reference_kind, link_with, link_with_prelinked,
    prelink_event_channels,
};
use crate::manifest::FileStamp;
use crate::mount::MountTable;
use crate::store::GraphFile;
use karta_model::cochange::CochangeSnapshot;
use karta_model::effects::FlowIndex;
use karta_model::error::{KartaError, Result};
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeKind, Provenance, Relation};
use karta_model::hierarchy::{HierarchyModel, ManifestModel};
use karta_model::io_util::{display_path, now_ms};
use karta_model::pipeline::FlowFileFacts;

/// 脏文件占比上限(百分比):Phase 2 只在"脏文件 < 5%"时启用。
const LOCAL_RELINK_MAX_PERCENT: usize = 5;

/// 受影响引用方占比上限(百分比):超过一半就没有局部重链的收益了。
const LOCAL_RELINK_MAX_AFFECTED_PERCENT: usize = 50;

/// Phase 2 局部重链被拒绝时如实上报的原因。
///
/// 每个原因都对应一条**无法在局部证明等价**的事实:命中即回退内存全链,绝不猜。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFallback {
    /// 会话还没有可复用的分片(首次同步,或刚从磁盘缓存恢复)。
    Initial,
    /// 宿主声明了结构变更(工程清单、忽略规则、目录口径等)。
    StructuralChange,
    /// 宿主要求全量对账(`full_rescan`)。
    FullRescan,
    /// 文件集合有新增或删除(含脏路径已从磁盘消失)。
    FileSetChanged,
    /// 脏文件或受影响引用方占比过高。
    DirtyRatio,
    /// 路由挂载事实变化(端点前缀可能整体改写)。
    MountsChanged,
    /// 规范中间节点(端点/表/事件通道)定义集合变化。
    CanonicalDefinitionsChanged,
    /// 脏文件的 `imports` 引用变化(索引期模块解析无法在局部证明等价)。
    ImportsShifted,
    /// 有清单提供器却没有可复用的清单模型(状态被外部清空):只能回全链加载。
    ///
    /// 注入提供器本身**不再**是回退原因:provider 模式的普通编辑同样走 Phase 2。
    ManifestProvider,
    /// 上一代符号候选表(`Linker`)不可复用:局部重链无法证明等价,回退内存全链。
    ///
    /// 触发场景:上一次装配失败(候选表随快照一起被丢弃)或从磁盘缓存恢复的会话。
    /// `dir:` 包节点由提供器派生边在**候选表建好之后**重放,所以"候选表缺失"这条路
    /// 不能退化成现场 `Linker::new`(那会漏索引包节点),只能重建整张候选表。
    LinkerUnavailable,
}

impl SessionFallback {
    /// 人类可读的原因(可直接进响应信封与日志)。
    pub fn reason(self) -> &'static str {
        match self {
            Self::Initial => "会话没有可复用的内存分片,本轮全量装配",
            Self::StructuralChange => "结构变更(工程清单/忽略规则),本轮全量装配",
            Self::FullRescan => "宿主请求全量对账,本轮全量装配",
            Self::FileSetChanged => "文件集合有增删,本轮全量装配",
            Self::DirtyRatio => "脏文件/受影响引用方占比过高,局部重链收益不足",
            Self::MountsChanged => "路由挂载事实变化,端点前缀可能整体改写",
            Self::CanonicalDefinitionsChanged => "端点/表/事件定义集合变化,占位与路由需要重解",
            Self::ImportsShifted => "imports 引用变化,索引期模块解析无法局部证明等价",
            Self::ManifestProvider => "清单模型缺失,本轮全链加载后才能局部重链",
            Self::LinkerUnavailable => "上一代符号候选表不可复用,本轮内存全链重建",
        }
    }
}

impl std::fmt::Display for SessionFallback {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.reason())
    }
}

/// 一轮同步的发布快照。
///
/// 图与清单都是 `Arc`:宿主克隆快照是 O(1),并发查询期间新快照不会改写在读的那一份。
#[derive(Debug, Clone)]
pub struct SessionSync {
    /// 本轮图(已 `validate()` + `seal()`)。
    pub graph: Arc<Graph>,
    /// 本轮清单(文件戳/链接摘要/覆盖度/挂载/流程事实与全量构建同口径)。
    pub manifest: Arc<IndexManifest>,
    /// 链接阶段的**全部**引用(链接输入;宿主落盘时随图一起写)。
    pub unresolved: Arc<[UnresolvedRef]>,
    /// 链接阶段**没能落成边**的引用(盲区真值)。
    pub dropped: Arc<[UnresolvedRef]>,
    /// 本轮重新链接的文件(Phase 2 的 `A`;全链时是全部文件)。
    pub relinked_files: Vec<String>,
    /// 本轮重新解析的文件。
    pub parsed_files: Vec<String>,
    /// 本轮从索引集合里消失的文件。
    pub removed_files: Vec<String>,
    /// 本轮复用内存分片的文件数。
    pub reused_files: usize,
    /// 是否走了 Phase 2 局部重链。
    pub used_local_relink: bool,
    /// 全链原因;`None` 表示本轮真的走了局部重链(或没有任何变化)。
    pub fallback: Option<SessionFallback>,
    /// 触发局部重链的符号名集合(空 = 函数体编辑早截断)。
    pub affected_labels: Vec<String>,
    /// 是否命中"函数体编辑早截断"(符号签名没变,只有 `D` 自身需要重链)。
    pub early_cutoff: bool,
    /// 本轮**读取或解析失败**的文件(工作区相对路径,排序稳定)。
    ///
    /// 失败是"本轮没看见",不是"没有变化":宿主必须把这些路径回推自己的脏集
    /// (CLI 的 `DirtyTracker`),否则忙写/独占锁窗口里的更新可能被静默吞掉。
    /// 会话同时把这些文件的旧戳标成 `racy`(绝不标成"已稳定"),让围栏下次强制
    /// 读盘比对内容;但回推脏路径才是收敛的保证。
    ///
    /// 工程清单读取失败也记在这里(旧戳同样标 `racy`):清单是包层级/模块解析的输入,
    /// 静默按"内容未变"处理会让图永久停在旧模型上。
    pub failed_paths: Vec<String>,
    /// 本轮读盘时观测到**文件仍在写入**的路径(排序稳定)。
    ///
    /// 口径与 [`crate::index`] 全量构建一致:按"最后一次读到的字节"建索引(哪怕半成品),
    /// 新戳标 `racy` 并在下次检查强制复核——绝不退回更旧的分片。宿主应把这些路径回推
    /// 脏集,让下一轮在写入平静后收敛到最终内容。
    pub unstable_paths: Vec<String>,
    /// 单调递增的发布代数;同一份快照重复使用不推进。
    pub generation: u64,
}

impl SessionSync {
    /// 拆成索引结果(给需要落盘的宿主)。
    ///
    /// 深拷贝图与清单;热路径上的查询应该直接用 [`SessionSync::graph`] 的 `Arc`。
    pub fn into_result(self) -> IndexResult {
        IndexResult {
            graph: (*self.graph).clone(),
            manifest: (*self.manifest).clone(),
            unresolved: self.unresolved.to_vec(),
            dropped: self.dropped.to_vec(),
        }
    }
}

/// 一次显式 Git 共变刷新的结果。
#[derive(Debug, Clone, Default)]
pub struct CochangeRefresh {
    /// 新的共变快照;`None` = 样本不足、仓库不可用或采集降级(共变通道关闭)。
    pub snapshot: Option<CochangeSnapshot>,
    /// 采集过程的非致命警告。
    pub warnings: Vec<String>,
    /// 是否已经把新快照写进当前图(没有可发布快照时为 `false`)。
    pub published: bool,
    /// 刷新后的发布代数(未发布时保持原值)。
    pub generation: u64,
}

/// 一次共变采集的原始结果。
///
/// 把 Git 的返回值先归类再决定状态,是为了让"失败必须保留旧证据"这条纪律可单测:
/// [`karta_model::cochange::collect_cochange`] 只能从外部进程拿结果,瞬态错误难以稳定复现。
#[derive(Debug, Clone)]
enum CochangeAttempt {
    /// 采集成功且有快照。
    Snapshot(CochangeSnapshot),
    /// 采集成功但没有可用证据(不是仓库、样本不足):共变通道按全量构建口径关闭。
    Unavailable,
    /// 采集失败(瞬态 Git/IO 错误):必须保留上一份成功快照。
    Failed,
}

/// 采集 Git 共变所需的**纯数据**输入。
///
/// 存在的意义是控制反转(B4):宿主可以在**不持**`IncrementalSession`/后端锁的情况下
/// 调 [`collect_cochange_inputs`] 跑 `git log`,之后再用
/// [`IncrementalSession::apply_cochange`] 在短锁内落地。`files` 是当前文件集合的独立
/// 克隆,采集期间会话继续同步也不会读到半更新的集合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CochangeInputs {
    /// 规范化工作区根(绝对路径)。
    pub root: PathBuf,
    /// 采集时的已索引文件集合(工作区相对路径,`/` 分隔)。
    pub files: BTreeSet<String>,
    /// Git 采集窗口天数(未 clamp;采集函数自己按 `1..=540` 收窄)。
    pub window_days: u32,
}

/// 按 [`CochangeInputs`] 采集共变快照(公共的"跑 Git"入口)。
///
/// 返回语义:
/// - `Ok(Some(snapshot))`:采集成功且有证据;
/// - `Ok(None)`:采集成功但**没有证据**(不是 Git 仓库、样本不足、`git` 不可执行等),
///   降级原因写进 `warnings`——全量构建的口径是"共变通道关闭";
/// - `Err(error)`:采集过程异常(读管道/IO 失败),宿主应把错误原样交给
///   [`IncrementalSession::apply_cochange`],让旧证据保留。
///
/// 本函数只读文件系统并启动 `git`,不碰会话状态。
pub fn collect_cochange_inputs(
    inputs: &CochangeInputs,
    warnings: &mut Vec<String>,
) -> Result<Option<CochangeSnapshot>> {
    karta_model::cochange::collect_cochange(
        &inputs.root,
        &inputs.files,
        inputs.window_days,
        warnings,
    )
}

/// 采集结果如何落到会话状态(纯函数:不碰文件系统、不碰外部进程)。
///
/// 只有"成功"或"成功但没有证据"才允许改变状态;失败一律保留旧快照。
fn resolve_cochange_attempt(
    previous: Option<&CochangeSnapshot>,
    attempt: &CochangeAttempt,
) -> Option<CochangeSnapshot> {
    match attempt {
        CochangeAttempt::Snapshot(snapshot) => Some(snapshot.clone()),
        CochangeAttempt::Unavailable => None,
        CochangeAttempt::Failed => previous.cloned(),
    }
}

/// 逐文件缓存的分片。
///
/// 存的是**原始**抽取结果(端点还是本地路径,没有挂载前缀):装配每轮都从原始分片重放
/// 一次前缀,所以缓存不会被"上一轮的前缀"污染,也就不需要"剥旧前缀"的启发式。
#[derive(Debug, Clone)]
pub struct CachedFragment {
    stamp: Option<FileStamp>,
    fragment: FileFragment,
    /// 该文件是否真的跑过解析器(清单覆盖度口径与全量构建一致)。
    extracted: bool,
    /// 非文件符号签名:`id → (label, kind, language)`,Phase 2 判"函数体编辑"。
    symbols: BTreeMap<String, SymbolSignature>,
    /// 本文件引用的目标名集合(局部重链的倒排表原料)。
    refs: BTreeSet<String>,
}

impl CachedFragment {
    /// 空分片(文件还没解析过)。
    fn empty() -> Self {
        Self {
            stamp: None,
            fragment: FileFragment::default(),
            extracted: false,
            symbols: BTreeMap::new(),
            refs: BTreeSet::new(),
        }
    }

    /// 该文件的原始分片。
    pub fn fragment(&self) -> &FileFragment {
        &self.fragment
    }

    /// 该文件的文件戳。
    pub fn stamp(&self) -> Option<&FileStamp> {
        self.stamp.as_ref()
    }

    /// 该文件的非文件符号签名个数。
    pub fn symbol_count(&self) -> usize {
        self.symbols.len()
    }

    /// 该文件引用的目标名集合。
    pub fn refs(&self) -> &BTreeSet<String> {
        &self.refs
    }
}

/// 非文件符号的等价签名;`line`/`end_line`/`signature` 变化不算符号变化(函数体编辑)。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SymbolSignature {
    label: String,
    kind: NodeKind,
    language: Option<String>,
}

/// 扫描期的结构性元数据(整目录剪枝/保留/排除统计),跨轮保留。
#[derive(Debug, Default, Clone)]
struct ScanMeta {
    pruned_dirs: Vec<String>,
    kept_dirs: Vec<String>,
    excluded_files: usize,
    restored_files: usize,
    truncated: bool,
}

/// 一次挂载解算的结果。
struct MountAssembly {
    by_file: BTreeMap<String, Vec<Mount>>,
    table: MountTable,
    stats: crate::mount::MountStats,
    warnings: Vec<String>,
}

/// 已发布的内存快照(会话内部状态)。
///
/// 引用表也走 `Arc`:热同步发布新快照时只是克隆指针,不再为几十万条引用做一次深拷贝。
struct PublishedState {
    graph: Arc<Graph>,
    manifest: Arc<IndexManifest>,
    unresolved: Arc<[UnresolvedRef]>,
    dropped: Arc<[UnresolvedRef]>,
    by_file: BTreeMap<String, FileLinkReport>,
    unanchored: LinkStats,
    mounts: BTreeMap<String, Vec<Mount>>,
    /// 上一轮经清单提供器解析模块说明符时剪掉的边数(局部重链按同一口径继承)。
    provider_pruned: usize,
    /// 与快照同代的符号候选表(Phase 2 局部重链按脏文件局部刷新它,不重建全图)。
    linker: Option<Linker>,
}

/// 一轮收集到的工程清单戳。
struct ManifestStamps {
    /// 当前清单戳(读取失败的项保留旧戳并标 `racy`)。
    stamps: BTreeMap<String, FileStamp>,
    /// 本轮**读取失败**的清单路径(即使保留了旧戳也必须如实上报)。
    failed: BTreeSet<String>,
}

/// 扫描并入的可回滚账目(取消或解析失败时原样放回)。
struct ScanDelta {
    /// 本轮从索引集合里消失的文件。
    removed: Vec<String>,
    /// 被摘掉的分片(含倒排表登记信息)。
    fragments: Vec<(String, CachedFragment)>,
    previous_file_set: BTreeSet<String>,
    previous_manifest_paths: Vec<String>,
    previous_manifest_stamps: BTreeMap<String, FileStamp>,
    previous_manifest_failures: BTreeSet<String>,
    previous_scan_meta: ScanMeta,
}

/// 本轮解析/提交的增量变化(内部账目)。
#[derive(Debug, Default)]
struct AppliedChanges {
    /// 内容确实变了、需要重链的文件。
    changed: Vec<String>,
    /// 重新解析过的文件。
    parsed: Vec<String>,
    /// 复用内存分片的文件数。
    reused: usize,
    /// 读取/解析失败的文件(稳定读失败保留旧分片;半写读失败丢弃旧分片;两者旧戳都标 `racy`)。
    failed_paths: BTreeSet<String>,
    /// 读到写入中快照的文件(按最新内容索引,新戳已标 `racy`)。
    unstable_paths: BTreeSet<String>,
    /// 解析期非致命警告。
    warnings: Vec<String>,
    /// 提交前的旧分片(失败回滚用)。
    before: BTreeMap<String, Option<CachedFragment>>,
}

impl AppliedChanges {
    /// 本轮增量统计。
    fn stats(&self, files: usize, removed: usize) -> IndexStats {
        IndexStats {
            files,
            parsed: self.parsed.len(),
            reused: self.reused,
            removed,
            failed: self.failed_paths.len(),
        }
    }
}

/// Phase 2 局部重链计划。
struct PartialPlan<'a> {
    /// 需要重链的文件 `A = D ∪ 引用受影响标签的文件`。
    relinked: &'a BTreeSet<String>,
    /// 上一轮已发布快照:继承非 `A` 的 `INFERRED` 边、盲区与逐文件计数。
    carried: &'a PublishedState,
    /// 上一代的符号候选表:只按脏文件局部刷新(不重建全图 `by_label`/路由 Trie)。
    ///
    /// **必填**:缺候选表时局部重链无法证明等价(提供器派生的 `dir:` 包节点在候选表
    /// 建好之后才被重放),调用方必须在构造计划之前回退
    /// [`SessionFallback::LinkerUnavailable`]。
    linker: Linker,
    /// 本轮脏文件(局部刷新的范围)。
    changed: &'a [String],
}

/// 单文件解析请求(把"上一轮戳 + 是否强制内容复核"收在一起,避免参数继续膨胀)。
struct ParseRequest<'a> {
    root: &'a Path,
    relative: &'a str,
    extractors: &'a ExtractorRegistry,
    artifacts: &'a ArtifactRegistry,
    previous: Option<&'a FileStamp>,
    sync_started_ms: u64,
    cancel: Option<&'a CancelToken>,
    /// 宿主显式声明该路径刚被写过:跳过 `(size, mtime)` 快捷,强制读盘比哈希。
    force_content: bool,
    /// 单文件读取上限(与 [`IndexOptions::max_file_bytes`] 同口径)。
    max_file_bytes: u64,
}

/// 单文件解析结果。
enum ParseOutcome {
    /// 内容/元数据没变:复用内存分片,只更新戳。
    Reused {
        stamp: FileStamp,
        /// 这次读盘不稳(看见了写入中的快照):新戳已标 `racy`,宿主应回推脏路径。
        unstable: bool,
    },
    /// 没有可用解析器:只有文件节点。
    Unparsed { stamp: FileStamp, unstable: bool },
    /// 解析成功。
    Parsed {
        stamp: FileStamp,
        fragment: Box<FileFragment>,
        warnings: Vec<String>,
        unstable: bool,
    },
    /// 读取/解析失败:稳定读失败保留旧分片;半写读失败**丢弃**旧分片。
    ///
    /// 两种失败都把旧戳标 `racy` 并进 `failed_paths`,下次同步重试。
    Failed { warning: String, unstable: bool },
    /// 看见取消信号。
    Cancelled,
}

/// 内存增量索引会话。
///
/// 生命周期:构造([`IncrementalSession::new`] / 从磁盘缓存恢复
/// [`IncrementalSession::load`]) → 宿主把文件系统事件折算成脏路径集合 → 查询前调
/// [`IncrementalSession::synchronize`] 拿新快照。会话自己不加锁:调用方保证串行
/// `synchronize`(单飞屏障由宿主实现),读侧只克隆 `Arc`。
pub struct IncrementalSession {
    root: PathBuf,
    root_display: String,
    options: IndexOptions,
    extractors: Arc<ExtractorRegistry>,
    artifacts: Arc<ArtifactRegistry>,
    provider: Option<Arc<dyn ManifestProvider>>,
    extractor_names: String,
    fragments: BTreeMap<String, CachedFragment>,
    refs_by_label: BTreeMap<String, BTreeSet<String>>,
    file_set: BTreeSet<String>,
    manifest_paths: Vec<String>,
    manifest_stamps: BTreeMap<String, FileStamp>,
    /// 本轮读盘失败的工程清单(旧戳已标 `racy`,路径必须回传宿主并在下一轮重试)。
    manifest_failures: BTreeSet<String>,
    scan_meta: ScanMeta,
    /// 缓存清单模型;`None` = 还没跑过全链加载(`provider.load`)。
    manifest_model: Option<ManifestModel>,
    /// 清单模型的非致命警告(包缺失等),随清单一起发布。
    manifest_model_warnings: Vec<String>,
    published: Option<PublishedState>,
    cochange: Option<CochangeSnapshot>,
    cochange_warnings: Vec<String>,
    generation: u64,
}

impl IncrementalSession {
    /// 新建空会话(第一次 [`IncrementalSession::synchronize`] 会全量扫描 + 解析)。
    ///
    /// 共享句柄用 `Arc`:解析器装配一次,避免每次同步重建注册表。构造本身不扫描磁盘,
    /// 也**不采集** Git 共变(要共变就显式调 [`IncrementalSession::refresh_cochange`])。
    pub fn new(
        root: impl AsRef<Path>,
        options: IndexOptions,
        extractors: Arc<ExtractorRegistry>,
        artifacts: Arc<ArtifactRegistry>,
        provider: Option<Arc<dyn ManifestProvider>>,
    ) -> Result<Self> {
        let root = fs::canonicalize(root.as_ref()).map_err(|error| KartaError::Index {
            path: root.as_ref().to_path_buf(),
            message: format!("无法解析工作区根: {error}"),
        })?;
        if !root.is_dir() {
            return Err(KartaError::Index {
                path: root,
                message: "工作区根不是目录".into(),
            });
        }
        let root_display = display_path(&root);
        let mut extractor_names: Vec<String> = extractors
            .languages()
            .iter()
            .map(|language| language.as_str().to_string())
            .collect();
        extractor_names.extend(
            artifacts
                .names()
                .iter()
                .map(|name| format!("artifact:{name}")),
        );
        if let Some(provider) = provider.as_ref() {
            extractor_names.push(format!("manifest:{}", provider.name()));
        }
        let extractor_names = if extractor_names.is_empty() {
            "none".to_string()
        } else {
            extractor_names.join(",")
        };
        Ok(Self {
            root,
            root_display,
            options,
            extractors,
            artifacts,
            provider,
            extractor_names,
            fragments: BTreeMap::new(),
            refs_by_label: BTreeMap::new(),
            file_set: BTreeSet::new(),
            manifest_paths: Vec::new(),
            manifest_stamps: BTreeMap::new(),
            manifest_failures: BTreeSet::new(),
            scan_meta: ScanMeta::default(),
            manifest_model: None,
            manifest_model_warnings: Vec::new(),
            published: None,
            cochange: None,
            cochange_warnings: Vec::new(),
            generation: 0,
        })
    }

    /// 从磁盘缓存(`graph.json` + `manifest.json`)恢复会话。
    ///
    /// 恢复的是**发布快照**(查询可立即使用)与文件戳;**不**恢复逐文件分片——磁盘格式
    /// 只有合并后的图,分片级信息(原始端点、未解析引用的归属)已不可逆。因此第一次
    /// [`IncrementalSession::synchronize`] 必然回退**全链**并把每个文件重新解析一遍
    /// (没有分片就没有"内容哈希没变"的可比对象,也没有候选表可复用)。
    ///
    /// 口径(`root`/`extractor`/`extractor_version`)不一致的缓存会被忽略(当成空会话),
    /// 由第一次同步重新建立。
    pub fn load(
        root: impl AsRef<Path>,
        options: IndexOptions,
        extractors: Arc<ExtractorRegistry>,
        artifacts: Arc<ArtifactRegistry>,
        provider: Option<Arc<dyn ManifestProvider>>,
        cache: IndexCache,
    ) -> Result<Self> {
        let IndexCache {
            graph,
            manifest,
            warnings,
        } = cache;
        let mut session = Self::new(root, options, extractors, artifacts, provider)?;
        let (Some(graph), Some(manifest)) = (graph, manifest) else {
            return Ok(session);
        };
        if manifest.root != session.root_display
            || manifest.extractor != session.extractor_names
            || manifest.extractor_version != crate::manifest::EXTRACTOR_VERSION
            || graph.root != session.root_display
        {
            return Ok(session);
        }
        let mut graph = graph;
        graph.warnings.extend(warnings);
        let published = PublishedState {
            graph: Arc::new(graph.to_graph()?),
            manifest: Arc::new(manifest.clone()),
            unresolved: Arc::from(graph.unresolved.clone()),
            dropped: Arc::from(graph.dropped.clone()),
            // 磁盘缓存没有逐文件链接账簿:局部重链不可用,首次同步必然命中全链守卫。
            by_file: BTreeMap::new(),
            unanchored: LinkStats::default(),
            mounts: manifest.mounts.clone(),
            provider_pruned: 0,
            linker: None,
        };
        session.file_set = manifest.files.keys().cloned().collect();
        session.manifest_paths = manifest.manifests.keys().cloned().collect();
        session.manifest_stamps = manifest.manifests.clone();
        session.cochange = published.graph.cochange.clone();
        session.published = Some(published);
        Ok(session)
    }

    /// [`IncrementalSession::load`] 的同义入口(宿主两种叫法都常见)。
    pub fn from_cache(
        root: impl AsRef<Path>,
        options: IndexOptions,
        extractors: Arc<ExtractorRegistry>,
        artifacts: Arc<ArtifactRegistry>,
        provider: Option<Arc<dyn ManifestProvider>>,
        cache: IndexCache,
    ) -> Result<Self> {
        Self::load(root, options, extractors, artifacts, provider, cache)
    }

    /// 从已加载的图文件与清单恢复会话;语义与 [`IncrementalSession::load`] 完全一致。
    pub fn from_parts(
        root: impl AsRef<Path>,
        options: IndexOptions,
        extractors: Arc<ExtractorRegistry>,
        artifacts: Arc<ArtifactRegistry>,
        provider: Option<Arc<dyn ManifestProvider>>,
        graph: GraphFile,
        manifest: IndexManifest,
    ) -> Result<Self> {
        Self::load(
            root,
            options,
            extractors,
            artifacts,
            provider,
            IndexCache {
                graph: Some(graph),
                manifest: Some(manifest),
                warnings: Vec::new(),
            },
        )
    }

    /// 工作区根(规范化绝对路径)。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 当前工作区根展示路径(`/` 分隔)。
    pub fn root_display(&self) -> &str {
        &self.root_display
    }

    /// 当前图快照;首次成功同步前为 `None`。
    pub fn graph(&self) -> Option<Arc<Graph>> {
        self.published
            .as_ref()
            .map(|state| Arc::clone(&state.graph))
    }

    /// 当前清单快照;首次成功同步前为 `None`。
    pub fn manifest(&self) -> Option<Arc<IndexManifest>> {
        self.published
            .as_ref()
            .map(|state| Arc::clone(&state.manifest))
    }

    /// 当前盲区引用(链接阶段没落成边的那些)。
    pub fn dropped(&self) -> &[UnresolvedRef] {
        self.published
            .as_ref()
            .map_or(&[][..], |state| &state.dropped[..])
    }

    /// 当前全部引用(链接阶段的输入)。
    pub fn unresolved(&self) -> &[UnresolvedRef] {
        self.published
            .as_ref()
            .map_or(&[][..], |state| &state.unresolved[..])
    }

    /// 当前发布代数;每发布一次快照 +1。
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 当前共变快照(最近一次显式刷新或从缓存恢复的结果)。
    pub fn cochange(&self) -> Option<&CochangeSnapshot> {
        self.cochange.as_ref()
    }

    /// 已索引的文件集合(工作区相对路径)。
    pub fn file_set(&self) -> &BTreeSet<String> {
        &self.file_set
    }

    /// 逐文件分片缓存(诊断/热集分析用)。
    pub fn cached_fragment(&self, relative: &str) -> Option<&CachedFragment> {
        self.fragments.get(relative)
    }

    /// 当前发布快照(不做任何同步);没有快照时 `None`。
    pub fn current(&self) -> Option<SessionSync> {
        self.current_sync(None).ok()
    }

    /// 把宿主给的事件路径归一成工作区相对路径。
    ///
    /// 接受绝对路径、`./a/b.rs`、反斜杠分隔(`a\b.rs`)与 Windows 扩展长度前缀
    /// (`\\?\C:\repo\a.rs` / `\\?\UNC\server\share\a.rs`);落在工作区外或就是根本身返回 `None`。
    ///
    /// 归一纪律:
    /// - 绝对路径必须**按路径段**落在工作区内(`C:/repo2/a.rs` 不会被 `C:/repo` 误裁成
    ///   `2/a.rs`);Windows 上根前缀的比较大小写不敏感(盘符/目录名的大小写来自不同 API);
    /// - 逐段按 [`Component`] 校验,`..`(`ParentDir`)、根/盘符前缀一律拒绝——但合法文件名
    ///   `src/foo..bar.rs` 不受影响(`..` 只作为整段才拒绝);
    /// - 结果统一 `/` 分隔、无 `./`/空段。
    pub fn normalize_path(&self, path: &str) -> Option<String> {
        let cleaned = normalize_display_path(path);
        let relative = if Path::new(&cleaned).is_absolute() {
            strip_display_prefix(&self.root_display, &cleaned)?
        } else {
            cleaned.as_str()
        };
        let mut parts: Vec<&str> = Vec::new();
        for component in Path::new(relative).components() {
            match component {
                Component::Normal(part) => {
                    let part = part.to_str()?;
                    if part.is_empty() {
                        return None;
                    }
                    parts.push(part);
                }
                // `.` 段归一掉(开头的 `./` 与中间的 `a/./b` 都算)。
                Component::CurDir => {}
                // `..`、根、盘符前缀:一律拒绝,绝不把事件路径解析到工作区外。
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        if parts.is_empty() {
            return None;
        }
        Some(parts.join("/"))
    }

    /// **显式**刷新 Git 共变快照(`collect_cochange_inputs` + `apply_cochange` 的 wrapper)。
    ///
    /// 宿主的看守线程在 `.git/HEAD`、`.git/logs/HEAD` 变化时(或静默期异步)调用它:
    /// 采集成功后写进会话,并**就地更新当前图**的 `cochange` 通道(图是 `Arc`,共享时
    /// 这一次会深拷贝一份再整体替换,不做原地修改)。
    ///
    /// 降级纪律(瞬时 Git 错误绝不能把已有证据清空):
    /// - 采集成功且有快照 → 替换并发布;
    /// - 采集成功但样本不足/不是仓库 → 共变通道关闭(与全量构建同口径)并发布;
    /// - 采集**失败**(瞬态 Git/IO 错误)→ **保留上一份成功快照**,只把原因写进 `warnings`,
    ///   `published = false`(当前图不动,宿主下次再试)。
    ///
    /// [`IncrementalSession::synchronize`] 永远不会调用本方法:普通同步原样保留旧共变,
    /// 热路径不碰 Git。需要"锁外跑 Git"的宿主应该改用
    /// [`IncrementalSession::cochange_inputs`] + [`collect_cochange_inputs`] +
    /// [`IncrementalSession::apply_cochange`] 三段式(本方法就是它的直连版本)。
    pub fn refresh_cochange(&mut self) -> Result<CochangeRefresh> {
        let inputs = self.cochange_inputs();
        let mut warnings: Vec<String> = Vec::new();
        // 采集失败要保留旧证据:错误原样交给落地口,由纯状态机决定"保留"。
        let result =
            collect_cochange_inputs(&inputs, &mut warnings).map_err(|error| error.to_string());
        self.apply_cochange_with_warnings(result, warnings)
    }

    /// 采集共变所需的纯数据输入(**不启动进程、不读盘**)。
    ///
    /// 典型用法(CLI B4):在锁外取一份输入 → 锁外 `collect_cochange_inputs` →
    /// 重新取锁后 [`IncrementalSession::apply_cochange`]。`files` 是独立克隆,
    /// 采集期间会话同步不会让输入集合半更新。
    pub fn cochange_inputs(&self) -> CochangeInputs {
        CochangeInputs {
            root: self.root.clone(),
            files: self.file_set.clone(),
            window_days: self.options.git_window_days,
        }
    }

    /// 把一次**外部采集**的结果应用到当前图(短锁内;绝不启动外部进程、绝不读盘)。
    ///
    /// 这是宿主在锁外跑完 `git log` 之后的落地口,语义与
    /// [`IncrementalSession::refresh_cochange`] 完全一致:
    /// - `Ok(Some(snapshot))`:成功且有证据 → 替换并发布(代数 +1);
    /// - `Ok(None)`:成功但无证据(不是仓库/样本不足)→ 共变通道关闭(与全量构建同口径),
    ///   内容变化时发布;
    /// - `Err(message)`:采集失败 → **保留上一份成功快照**,只把原因写进 `warnings`,
    ///   `published = false`(当前图不动,宿主下次再试)。
    ///
    /// 只有共变内容真的变了才发布:同一份快照重复 apply 不推进代数。
    pub fn apply_cochange(
        &mut self,
        result: std::result::Result<Option<CochangeSnapshot>, String>,
    ) -> Result<CochangeRefresh> {
        self.apply_cochange_with_warnings(result, Vec::new())
    }

    /// 与 [`IncrementalSession::apply_cochange`] 相同,额外带上**采集阶段的警告**。
    ///
    /// 锁外采集的宿主应该用这个入口:[`collect_cochange_inputs`] 产生的降级原因
    /// (Git 不可用、忽略规则读取失败等)与落地结果一起进 [`CochangeRefresh::warnings`],
    /// 不会因为采集发生在锁外而丢失。
    pub fn apply_cochange_with_warnings(
        &mut self,
        result: std::result::Result<Option<CochangeSnapshot>, String>,
        mut warnings: Vec<String>,
    ) -> Result<CochangeRefresh> {
        let attempt = match result {
            Ok(Some(snapshot)) => CochangeAttempt::Snapshot(snapshot),
            Ok(None) => CochangeAttempt::Unavailable,
            Err(message) => {
                warnings.push(format!(
                    "Git 共变采集异常({message})，共变通道自动降级，索引继续"
                ));
                CochangeAttempt::Failed
            }
        };
        self.apply_cochange_attempt(attempt, warnings)
    }

    /// 采集结果落地(纯状态机:不碰文件系统、不碰外部进程)。
    fn apply_cochange_attempt(
        &mut self,
        attempt: CochangeAttempt,
        warnings: Vec<String>,
    ) -> Result<CochangeRefresh> {
        let before = self.cochange.clone();
        let after = resolve_cochange_attempt(before.as_ref(), &attempt);
        let changed = after != before;
        self.cochange = after.clone();
        self.cochange_warnings = warnings.clone();
        let mut refresh = CochangeRefresh {
            snapshot: after,
            warnings,
            published: false,
            generation: self.generation,
        };
        if !changed {
            // 降级(失败保留旧快照)或结果与当前一致:当前图无需重写。
            return Ok(refresh);
        }
        let Some(published) = self.published.take() else {
            return Ok(refresh);
        };
        let PublishedState {
            graph,
            manifest,
            unresolved,
            dropped,
            by_file,
            unanchored,
            mounts,
            provider_pruned,
            linker,
        } = published;
        // 共变是图的一部分,只能整体替换:先复制一份(去掉旧共变),再写新快照。
        let mut graph = (*graph).clone();
        graph.set_cochange(self.cochange.clone());
        let mut manifest = (*manifest).clone();
        manifest.warnings.extend(refresh.warnings.iter().cloned());
        self.generation += 1;
        self.published = Some(PublishedState {
            graph: Arc::new(graph),
            manifest: Arc::new(manifest),
            unresolved,
            dropped,
            by_file,
            unanchored,
            mounts,
            provider_pruned,
            linker,
        });
        refresh.published = true;
        refresh.generation = self.generation;
        Ok(refresh)
    }

    /// 同步一轮:把脏文件合并进内存快照并发布。
    ///
    /// 参数:
    /// - `dirty_paths`:宿主监听到的脏路径(工作区相对或绝对均可)。热路径假定这个集合
    ///   **完整**——漏报的改动只能靠 `structural_dirty`/`full_rescan` 兜底。集合里的路径
    ///   一律**强制内容复核**(跳过 `(size, mtime)` 快捷),同滴答等字节覆写不会漏检;
    /// - `structural_dirty`:工程清单、忽略规则、目录口径等结构性输入变过;
    /// - `full_rescan`:强制全量对账(`refresh` 工具与外部批量切换分支);
    /// - `cancel`:取消信号;置位后本轮放弃,上一份快照原样保留。
    ///
    /// 全链(扫描 + 重跑全部链接)发生在:首次同步、文件增删、结构变更(`structural_dirty`
    /// 或工程清单内容变化)、`full_rescan`。
    ///
    /// 否则尝试 Phase 2 局部重链,守卫(全部满足才走局部路径):
    /// 1. 文件集合无增删(脏路径都必须仍是已索引文件,且未超过单文件上限);
    /// 2. 脏文件占比 < 5%;
    /// 3. 路由挂载事实不变;
    /// 4. 脏文件的规范中间节点(端点/表/事件)定义 ID 集合不变——按当前挂载前缀重放后比较;
    /// 5. 脏文件的 `imports` 引用签名(含行号)与 `Imports` 确定边**完整签名**不变:目标决定
    ///    `dir:` 包节点(包节点参与同名候选),行号是提供器派生边与"精确覆盖相对候选"的
    ///    锚点——行号平移会让锚点失效,必须回全链重解;
    /// 6. 工程清单内容(戳)不变;有清单提供器时清单模型必须已经缓存;
    /// 7. 上一代符号候选表可复用(丢失时回退 [`SessionFallback::LinkerUnavailable`])。
    ///
    /// 局部重链:比较脏文件变更前后的**非文件符号签名** `(id, label, kind, language)`
    /// 求受影响标签与**完整节点 ID**。两者都为空即"函数体编辑早截断"(只有 `D` 自己
    /// 重链);否则反查倒排表求 `A = D ∪ { 引用了任一受影响标签/ID 的文件 }`(完整 ID 反查
    /// 覆盖 `SubscribesEvent` 按节点 ID 直连的场景),撤销 `A` 来源的旧 `INFERRED` 边并对
    /// `A` 的引用重跑链接。其余文件的 `INFERRED` 边、盲区与逐文件计数原样复用。
    ///
    /// 本轮**绝不**读取或写入 `graph.json`/`manifest.json`,也**绝不**启动 `git`。
    ///
    /// 结果的三种"没有新代"形态(代数不推进,但内容必须如实回报):
    /// - 脏路径都是元数据抖动:新戳会并入已发布清单([`SessionSync::manifest`] 是最新的);
    /// - 读取/解析失败:[`SessionSync::failed_paths`] 非空,稳定读失败保留旧分片、旧戳标
    ///   `racy`;半写读失败**丢弃**旧分片(与全量构建的 `recover = stable` 同口径);
    /// - 读到写入中的半写快照:[`SessionSync::unstable_paths`] 非空,新戳标 `racy`。
    ///
    /// 真正的失败(取消、装配校验不过)返回 `Err`:上一份快照与上一轮分片原样保留。
    pub fn synchronize(
        &mut self,
        dirty_paths: &BTreeSet<String>,
        structural_dirty: bool,
        full_rescan: bool,
        cancel: Option<CancelToken>,
    ) -> Result<SessionSync> {
        let mut options = self.options.clone();
        options.cancel = cancel;
        let dirty: Vec<String> = dirty_paths
            .iter()
            .filter_map(|path| self.normalize_path(path))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        // 本轮显式声明的脏路径一律强制内容复核(同戳等字节覆写只能靠读盘哈希发现)。
        let forced: BTreeSet<String> = dirty.iter().cloned().collect();
        let full = full_rescan
            || structural_dirty
            || self.fragments.is_empty()
            || self.published.is_none();
        if full {
            let fallback = if self.fragments.is_empty() || self.published.is_none() {
                SessionFallback::Initial
            } else if structural_dirty {
                SessionFallback::StructuralChange
            } else {
                SessionFallback::FullRescan
            };
            return self.synchronize_full(&options, fallback, &forced);
        }
        self.synchronize_hot(&options, &dirty)
    }

    //---------------------------------------------------------------- 全链回退

    /// 首次同步、结构变更、全量对账与文件增删的**全链**。
    ///
    /// 注入清单提供器时也走这里:`provider.load` 只在全链加载一次并缓存清单模型,
    /// 模块说明符解析交给 [`crate::index::resolve_module_imports`](唯一口径)。
    ///
    /// 回滚纪律(M2):扫描并入了文件集合/分片、清单模型被重新加载——其中任一步(提供器
    /// 加载、解析、取消、装配校验)失败,都必须把 `file_set`、`fragments`、
    /// `manifest_paths`、`manifest_stamps`、`scan_meta`、`manifest_model` 全部放回原样,
    /// 绝不留下"文件集合已更新但发布快照还是旧的"的半更新状态。
    fn synchronize_full(
        &mut self,
        options: &IndexOptions,
        fallback: SessionFallback,
        force_content: &BTreeSet<String>,
    ) -> Result<SessionSync> {
        let sync_started_ms = now_ms();
        let scan = scan_files(&self.root, options)?;
        let delta = self.apply_scan(&scan, force_content)?;
        let saved_model = self.manifest_model.clone();
        let saved_model_warnings = self.manifest_model_warnings.clone();
        let outcome =
            self.synchronize_full_inner(options, sync_started_ms, &scan, &delta, force_content);
        match outcome {
            Ok(sync) => Ok(SessionSync {
                fallback: Some(fallback),
                ..sync
            }),
            Err(error) => {
                // 整轮回滚:清单模型 → 扫描并账 → 分片改动。
                self.manifest_model = saved_model;
                self.manifest_model_warnings = saved_model_warnings;
                self.undo_scan(&delta);
                Err(error)
            }
        }
    }

    /// [`IncrementalSession::synchronize_full`] 的装配主体:失败时由调用方整轮回滚。
    fn synchronize_full_inner(
        &mut self,
        options: &IndexOptions,
        sync_started_ms: u64,
        scan: &ScanOutcome,
        delta: &ScanDelta,
        force_content: &BTreeSet<String>,
    ) -> Result<SessionSync> {
        // 清单模型与工程清单内容同生共死:全链时重新解析并缓存。
        if let Some(provider) = self.provider.clone() {
            let mut model = provider.load(&self.root, &scan.manifests)?;
            model.normalize();
            let mut warnings = model.warnings.clone();
            warnings.sort();
            self.manifest_model_warnings = warnings;
            self.manifest_model = Some(model);
        }
        let files: Vec<String> = self.file_set.iter().cloned().collect();
        let parsed = self.parse_paths(
            &files,
            sync_started_ms,
            options.cancel.as_ref(),
            force_content,
        )?;
        let mut changes = self.commit(parsed);
        // 清单读取失败与文件解析失败同口径:原因进清单警告,路径进 `failed_paths`,
        // 宿主下一轮会把它重新推成脏路径(清单旧戳已标 `racy`,届时强制重读)。
        changes.warnings.extend(self.manifest_failure_warnings());
        match self.assemble_and_publish(&changes, delta.removed.clone()) {
            Ok(mut sync) => {
                if !self.manifest_failures.is_empty() {
                    sync.failed_paths = self.failed_paths_with_manifests(&changes.failed_paths);
                }
                Ok(sync)
            }
            Err(error) => {
                // 装配失败:分片先回滚(扫描并账由调用方整体回滚)。
                self.rollback(&changes);
                Err(error)
            }
        }
    }

    //---------------------------------------------------------------- 热路径

    /// 普通编辑:只解析脏文件,并在守卫通过时走 Phase 2 局部重链。
    fn synchronize_hot(&mut self, options: &IndexOptions, dirty: &[String]) -> Result<SessionSync> {
        let forced: BTreeSet<String> = dirty.iter().cloned().collect();
        // 0) 工程清单只 stat(内容没动就不读):内容一变,包层级/模块解析/ManifestDep
        //    都可能变,必须回全链并重新加载清单模型。
        //
        //    宿主显式声明的脏路径一律强制内容复核(H4):同 `(size, mtime)` 的等字节改写
        //    只能靠读盘哈希发现。只有内存在这里刷新基线——全链提交才会把新戳写进
        //    `published.manifest`;取消/失败不会留下半更新的清单状态。
        let manifests = self.collect_manifest_stamps(&forced);
        // 清单读取失败绝不静默复用旧戳:旧戳已标 `racy`(下一轮强制重读),路径进
        // `failed_paths` 让宿主回推脏集——与文件解析失败同口径。
        self.manifest_failures = manifests.failed;
        if manifest_content_differs(&manifests.stamps, &self.manifest_stamps) {
            return self.synchronize_full(options, SessionFallback::StructuralChange, &forced);
        }
        // 内容没变(只有 `mtime` 抖动或复核通过):把新戳并入内部基线,否则每次查询都会
        // 为同一份清单再读一遍盘(无限重读)。
        self.manifest_stamps = manifests.stamps;
        let manifest_warnings = self.manifest_failure_warnings();
        if self.provider.is_some() && self.manifest_model.is_none() {
            // 防御:有提供器却没有清单模型(状态被外部清空),只能回全链加载。
            return self.synchronize_full(options, SessionFallback::ManifestProvider, &forced);
        }
        // 1) 脏路径分类:已索引文件 / 已删除 / 新增 / 与图无关(忽略)。
        let mut candidates: Vec<String> = Vec::new();
        let mut file_set_changed = false;
        for path in dirty {
            // 存在性按 `scan_files(follow_links = false)` 的口径判:符号链接(文件本身或
            // 必要祖先)一律不算"存在",绝不跟随到工作区外。
            let exists = self.live_file(path);
            if self.file_set.contains(path) {
                if exists {
                    candidates.push(path.clone());
                } else {
                    file_set_changed = true;
                }
            } else if exists
                && ManifestFileKind::from_path(path).is_some()
                && !self.manifest_stamps.contains_key(path)
            {
                // 新建工程清单(H4):`is_indexable` 不认清单,但包层级/模块解析会因此变化,
                // 必须回全链让 `scan_files` 重新发现它。已经在基线里的清单走下面的
                // 内容复核(同 `(size, mtime)` 也只能靠读盘发现)。
                //
                // `exists` 必须先判:已删除/从未存在的清单路径(编辑器自动补全、宿主回推的
                // 陈旧脏路径)不是结构变化,否则每次无关查询都会被它拖进全链。
                file_set_changed = true;
            } else if exists && is_indexable(path, &self.options) {
                file_set_changed = true;
            }
        }
        // 已索引文件膨胀超过单文件上限:全量扫描会把它排除,只有回全链才能与全量一致。
        if !file_set_changed && candidates.iter().any(|path| self.file_over_limit(path)) {
            file_set_changed = true;
        }
        if file_set_changed {
            // 增删意味着文件集合、包目录与路由解析都可能变:交给全链(仍只解析脏文件)。
            return self.synchronize_full(options, SessionFallback::FileSetChanged, &forced);
        }
        if candidates.is_empty() {
            // 没有影响图的事件(被忽略的路径、目录事件、编辑器临时文件):原样返回。
            // 只并清单戳(可能带新 `racy`),不复制整张文件戳表(文件戳没有任何变化)。
            let mut sync = self.refresh_published_stamps(false, &manifest_warnings)?;
            sync.failed_paths = self.failed_paths_with_manifests(&BTreeSet::new());
            return Ok(sync);
        }

        // 2) 解析脏文件(内容没变的走哈希短路,只更新戳)。
        let sync_started_ms = now_ms();
        let parsed = self.parse_paths(
            &candidates,
            sync_started_ms,
            options.cancel.as_ref(),
            &forced,
        )?;
        let changes = self.commit(parsed);
        if changes.changed.is_empty() {
            // 脏路径都是 mtime 抖动/忙写窗口:分片与链接都没变,代数不动。但
            // - 新戳(含 `racy`)必须并入已发布清单(H2:否则围栏永远比对失败);
            // - 失败/不稳定路径必须如实回报宿主(H1:失败不是"没有变化")。
            let mut warnings = changes.warnings.clone();
            warnings.extend(manifest_warnings);
            let mut sync = self.refresh_published_stamps(true, &warnings)?;
            sync.failed_paths = self.failed_paths_with_manifests(&changes.failed_paths);
            sync.unstable_paths = changes.unstable_paths.iter().cloned().collect();
            return Ok(sync);
        }

        // 3) 守卫 + 装配。上一轮快照先移出来,避免 `&mut self` 与 `&PublishedState` 冲突。
        let mounts = self.resolve_mounts();
        let mut warnings = changes.warnings.clone();
        warnings.extend(manifest_warnings);
        let stats = changes.stats(self.file_set.len(), 0);
        let Some(mut carried) = self.published.take() else {
            return self.synchronize_full(options, SessionFallback::Initial, &forced);
        };
        // 候选表按值移交(避免每次同步深拷贝整仓 `by_label`);装配失败时只能丢弃它,
        // 下一轮按 [`SessionFallback::LinkerUnavailable`] 回退内存全链重建一次。
        let previous_linker = carried.linker.take();
        let guard = if previous_linker.is_some() {
            self.check_guard(&changes, &mounts, &carried)
        } else {
            // M3:上一代候选表丢失。局部重链要在**重放提供器派生边之后**才建候选表
            // (`dir:` 包节点是 `add_edge_or_prune` 的产物),所以这里不能现场 `Linker::new`,
            // 只能如实回退内存全链(全链先解析模块说明符,再建候选表)。
            Err(SessionFallback::LinkerUnavailable)
        };
        let (affected, _, _) = self.affected_symbols(&changes);
        let early_cutoff = affected.is_empty();
        let relinked = guard.as_ref().ok().cloned();
        let assembled = match relinked.as_ref() {
            Some(relinked) => {
                // 守卫只在候选表存在时通过;这里把"计划必须拿到候选表"的约束显式化。
                // 真走到这条分支也绝不丢快照(先把 carried 放回去再报错)。
                let Some(linker) = previous_linker else {
                    self.published = Some(carried);
                    return Err(KartaError::InvalidGraph(
                        "局部重链计划缺少符号候选表".into(),
                    ));
                };
                self.assemble(
                    warnings,
                    mounts,
                    Some(PartialPlan {
                        relinked,
                        carried: &carried,
                        linker,
                        changed: &changes.changed,
                    }),
                    stats,
                    false,
                )
            }
            // 回退内存全链:模块说明符要现场重解(imports/规范定义可能已经变了)。
            None => self.assemble(warnings, mounts, None, stats, true),
        };
        match assembled {
            Ok(published) => {
                let mut sync = self.publish_state(published);
                sync.used_local_relink = relinked.is_some();
                sync.fallback = guard.err();
                sync.affected_labels = affected.into_iter().collect();
                sync.early_cutoff = early_cutoff;
                sync.parsed_files = changes.parsed.clone();
                sync.reused_files = changes.reused;
                sync.failed_paths = self.failed_paths_with_manifests(&changes.failed_paths);
                sync.unstable_paths = changes.unstable_paths.iter().cloned().collect();
                if let Some(relinked) = relinked {
                    sync.relinked_files = relinked.into_iter().collect();
                }
                Ok(sync)
            }
            Err(error) => {
                // 装配失败:分片回滚 + 上一份快照原样放回,绝不发布半成品。
                self.rollback(&changes);
                self.published = Some(carried);
                Err(error)
            }
        }
    }

    /// 该工作区相对路径当前是否是可安全读取的普通文件(不跟随符号链接)。
    fn live_file(&self, relative: &str) -> bool {
        is_live_file(&self.root, relative)
    }

    /// 已索引文件是否已超过单文件上限(全量扫描会排除它)。
    fn file_over_limit(&self, relative: &str) -> bool {
        file_metadata(&self.root.join(relative))
            .is_some_and(|(size, _, _)| size > self.options.max_file_bytes)
    }

    /// 快照原样返回,但把本轮复核出的新戳并入**已发布清单**(不推进代数、不重新装配)。
    ///
    /// H2:`touch` 或 `racy` 窗过后复核内容未变时,分片与链接都没变——但已发布清单里的
    /// 戳还是旧的。不合并的话宿主围栏每次查询都会拿旧戳比对磁盘、判定"仍然脏",
    /// 于是每轮都重读同一个文件,永不收敛。
    ///
    /// `refresh_files` 为 `false` 时只并工程清单戳:常规查询路径不该为此复制整张文件戳表。
    ///
    /// `warnings` 是本轮的非致命诊断(读取失败/半写);相同的文本不会重复追加以免
    /// 失败路径每轮把清单撑大。
    fn refresh_published_stamps(
        &mut self,
        refresh_files: bool,
        warnings: &[String],
    ) -> Result<SessionSync> {
        let Some(mut published) = self.published.take() else {
            // 还没有快照:调用方(空脏集查询)按"没有可用快照"报错。
            return self.current_sync(None);
        };
        let files = refresh_files.then(|| self.collect_stamps());
        let files_changed = files
            .as_ref()
            .is_some_and(|files| *files != published.manifest.files);
        let manifests_changed = self.manifest_stamps != published.manifest.manifests;
        let mut fresh_warnings: Vec<String> = Vec::new();
        for warning in warnings {
            if !published.manifest.warnings.contains(warning) && !fresh_warnings.contains(warning) {
                fresh_warnings.push(warning.clone());
            }
        }
        if !files_changed && !manifests_changed && fresh_warnings.is_empty() {
            self.published = Some(published);
            return self.current_sync(None);
        }
        // 清单是 `Arc`:并发读可能还持有旧快照,这里只能整份复制后替换,不能原地改。
        let mut manifest = (*published.manifest).clone();
        if let Some(files) = files {
            manifest.files = files;
        }
        manifest.manifests = self.manifest_stamps.clone();
        manifest.warnings.extend(fresh_warnings);
        published.manifest = Arc::new(manifest);
        self.published = Some(published);
        self.current_sync(None)
    }

    /// 计算局部重链的 `A` 并校验全部等价守卫。
    ///
    /// 返回 `Err(原因)` 时调用方必须回退内存全链。
    fn check_guard(
        &self,
        changes: &AppliedChanges,
        mounts: &MountAssembly,
        published: &PublishedState,
    ) -> std::result::Result<BTreeSet<String>, SessionFallback> {
        // 2) 脏文件占比 < 5%。
        let total = self.file_set.len().max(1);
        if changes.changed.len() * 100 >= total * LOCAL_RELINK_MAX_PERCENT {
            return Err(SessionFallback::DirtyRatio);
        }
        // 3) 挂载事实与上一轮完全一致。
        if mounts.by_file != published.mounts {
            return Err(SessionFallback::MountsChanged);
        }
        // 4)(5) 逐脏文件:规范定义集合与 imports 引用集合都不能变。
        for file in &changes.changed {
            let previous = changes.before.get(file).and_then(|old| old.as_ref());
            let current = self.fragments.get(file);
            let previous_fragment = previous.map(|cached| &cached.fragment);
            let current_fragment = current.map(|cached| &cached.fragment);
            let previous_canonical = canonical_definition_ids(previous_fragment, &mounts.table);
            let current_canonical = canonical_definition_ids(current_fragment, &mounts.table);
            if previous_canonical != current_canonical {
                return Err(SessionFallback::CanonicalDefinitionsChanged);
            }
            if import_set(previous_fragment) != import_set(current_fragment) {
                return Err(SessionFallback::ImportsShifted);
            }
            // `Imports` 确定边的**完整签名**(目标/置信度/来源/行号)也不能变:目录目标会
            // 派生 `dir:` 包节点,而包节点参与同名候选(局部重链复用上一代候选表);
            // 行号是提供器派生边与"精确覆盖相对候选"的锚点,行号平移就必须全链重解。
            if import_edge_signatures(previous_fragment) != import_edge_signatures(current_fragment)
            {
                return Err(SessionFallback::ImportsShifted);
            }
        }
        let (_, relinked) = self.affected_relink(changes);
        if relinked.len() * 100 >= total * LOCAL_RELINK_MAX_AFFECTED_PERCENT {
            return Err(SessionFallback::DirtyRatio);
        }
        Ok(relinked)
    }

    /// `affected_labels` + 需要重链的文件集合 `A`。
    ///
    /// B5:`SubscribesEvent` 允许把目标写成**完整节点 ID**(内联回调没有可解析的名字),
    /// 所以反查倒排表时除了受影响的短名,还要用被修改/删除符号的**完整 ID** 再查一遍
    /// (倒排表登记的正是 `UnresolvedRef::name`)。漏了这一步,事件处理器被删/改时
    /// 发出方文件不会重链,旧边会被当成"可继承边"留在图里,甚至从旧图复活死节点。
    fn affected_relink(&self, changes: &AppliedChanges) -> (BTreeSet<String>, BTreeSet<String>) {
        let (affected, ids, early_cutoff) = self.affected_symbols(changes);
        let mut relinked: BTreeSet<String> = changes.changed.iter().cloned().collect();
        if !early_cutoff {
            for key in affected.iter().chain(ids.iter()) {
                if let Some(files) = self.refs_by_label.get(key) {
                    relinked.extend(files.iter().cloned());
                }
            }
        }
        relinked.retain(|file| self.file_set.contains(file));
        (affected, relinked)
    }

    /// 比较脏文件的非文件符号签名,返回 `(受影响标签, 受影响完整 ID, 是否早截断)`。
    ///
    /// 完整 ID 集合与标签集合同源:一个符号被增/删/改签名时,它的 `id` 也要参与反查
    /// (见 [`IncrementalSession::affected_relink`])。
    fn affected_symbols(
        &self,
        changes: &AppliedChanges,
    ) -> (BTreeSet<String>, BTreeSet<String>, bool) {
        let empty: BTreeMap<String, SymbolSignature> = BTreeMap::new();
        let mut labels: BTreeSet<String> = BTreeSet::new();
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for file in &changes.changed {
            let before = changes
                .before
                .get(file)
                .and_then(|old| old.as_ref())
                .map_or(&empty, |old| &old.symbols);
            let after = self
                .fragments
                .get(file)
                .map_or(&empty, |current| &current.symbols);
            for (id, signature) in before {
                match after.get(id) {
                    Some(current) if current == signature => {}
                    Some(current) => {
                        // 同一个 ID 换了名字/种类/语言:新旧两个标签都可能被引用。
                        labels.insert(signature.label.clone());
                        labels.insert(current.label.clone());
                        ids.insert(id.clone());
                    }
                    None => {
                        labels.insert(signature.label.clone());
                        ids.insert(id.clone());
                    }
                }
            }
            for (id, signature) in after {
                if !before.contains_key(id) {
                    labels.insert(signature.label.clone());
                    ids.insert(id.clone());
                }
            }
        }
        let early_cutoff = labels.is_empty() && ids.is_empty();
        (labels, ids, early_cutoff)
    }

    //---------------------------------------------------------------- 装配

    /// 装配并发布(全链):分片 → 图 → 清单 → 校验 → 封存。
    fn assemble_and_publish(
        &mut self,
        changes: &AppliedChanges,
        removed: Vec<String>,
    ) -> Result<SessionSync> {
        let mounts = self.resolve_mounts();
        let stats = changes.stats(self.file_set.len(), removed.len());
        let warnings = changes.warnings.clone();
        match self.assemble(warnings, mounts, None, stats, true) {
            Ok(published) => {
                let mut sync = self.publish_state(published);
                sync.parsed_files = changes.parsed.clone();
                sync.reused_files = changes.reused;
                sync.removed_files = removed;
                sync.failed_paths = changes.failed_paths.iter().cloned().collect();
                sync.unstable_paths = changes.unstable_paths.iter().cloned().collect();
                Ok(sync)
            }
            Err(error) => {
                self.rollback(changes);
                Err(error)
            }
        }
    }

    /// 用当前分片装配一份新快照(只读 `self` 的分片,不修改发布状态)。
    ///
    /// 与 [`crate::index`] 的装配步骤一一对应:文件节点 → 挂载前缀重放 → 节点/确定边 →
    /// 目录包节点 → 模块说明符解析(全链)→ 链接(全链或局部)→ 清单装配 → 物理层级 →
    /// 校验 → 共变 → 流程事实 → 封存。模块解析、包目录、包边与 `ManifestDep` 都调用
    /// [`crate::index`] 的同一批装配函数,口径只有一份。
    fn assemble(
        &self,
        warnings: Vec<String>,
        mounts: MountAssembly,
        partial: Option<PartialPlan<'_>>,
        stats: IndexStats,
        // 是否现场解析模块说明符(全链 true;局部重链继承上一轮结果,false)。
        resolve_modules_now: bool,
    ) -> Result<PublishedState> {
        let mut warnings = warnings;
        warnings.extend(self.cochange_warnings.iter().cloned());
        warnings.extend(mounts.warnings.iter().cloned());
        warnings.extend(self.manifest_model_warnings.iter().cloned());
        let mut graph = Graph::new();
        for relative in &self.file_set {
            let lines = self
                .fragments
                .get(relative)
                .and_then(|cached| cached.stamp())
                .map_or(1, |stamp| stamp.lines);
            let language = Language::from_path(relative)
                .map(Language::as_str)
                .or_else(|| Language::code_tag(relative));
            graph.add_node(Node::file_with_meta(relative, lines, language));
        }
        // 注入清单提供器时,工程清单本身也是图里的文件节点(与索引构建同口径)。
        if self.provider.is_some() {
            for relative in &self.manifest_paths {
                graph.add_node(Node::file(relative));
            }
        }
        let files: Vec<String> = self.file_set.iter().cloned().collect();
        let directory_files = crate::index::directory_files(&files);
        let no_previous = MountTable::default();
        let mut pruned_edges = 0usize;
        let mut references: Vec<UnresolvedRef> = Vec::new();
        let mut flow_facts: BTreeMap<String, FlowFileFacts> = BTreeMap::new();
        for relative in &self.file_set {
            let Some(cached) = self.fragments.get(relative) else {
                continue;
            };
            let rewritten = if has_endpoints(&cached.fragment) && !mounts.table.is_empty() {
                let mut fragment = cached.fragment.clone();
                crate::mount::apply_fragment(&mut fragment, &no_previous, &mounts.table);
                Some(fragment)
            } else {
                None
            };
            let fragment = rewritten.as_ref().unwrap_or(&cached.fragment);
            for node in &fragment.nodes {
                let mut node = node.clone();
                if node.file.is_empty() {
                    node.file = relative.clone();
                }
                graph.add_node(node);
            }
            for edge in &fragment.edges {
                let mut edge = edge.clone();
                if edge.file.is_none() {
                    edge.file = Some(relative.clone());
                }
                pruned_edges += crate::index::add_edge_or_prune(&mut graph, edge, &directory_files);
            }
            if !fragment.flow_facts.is_empty() {
                flow_facts.insert(relative.clone(), fragment.flow_facts.clone());
            }
            references.extend(fragment.unresolved.iter().cloned());
        }
        // 模块说明符解析只走索引期提供器:全链时现场解析(绝对路径由文件集合还原,
        // 与扫描结果同序),局部重链时继承上一轮结果(见 `relink_subset`)。
        // 两者都必须在符号链接之前完成。
        let mut provider_pruned = 0usize;
        if let Some(provider) = self.provider.as_deref()
            && resolve_modules_now
        {
            let manifests: Vec<PathBuf> = self
                .manifest_paths
                .iter()
                .map(|relative| self.root.join(relative))
                .collect();
            let source_files: Vec<PathBuf> = self
                .file_set
                .iter()
                .map(|relative| self.root.join(relative))
                .collect();
            provider_pruned = crate::index::resolve_module_imports(
                crate::index::ModuleResolveContext {
                    provider,
                    root: &self.root,
                    manifests: &manifests,
                    source_files: &source_files,
                },
                &references,
                &mut graph,
                &directory_files,
                &mut warnings,
            );
        }
        // Imports 引用承载原始模块说明符,只走索引期解析器,不能按符号名猜。
        let link_references: Vec<UnresolvedRef> = references
            .iter()
            .filter(|reference| reference.relation != Relation::Imports)
            .cloned()
            .collect();
        let incremental = partial.is_some();
        let (link, linker) = match partial {
            None => {
                // 全链:重建整仓候选表(唯一允许 `Linker::new` 的路径)。
                let linker = Linker::new(&graph);
                let linked = link_with(&linker, &mut graph, &link_references);
                (
                    SubsetLink {
                        by_file: linked.by_file,
                        unanchored: linked.unanchored,
                        dropped: linked.dropped,
                        stats: linked.stats,
                        provider_pruned: 0,
                    },
                    Some(linker),
                )
            }
            Some(plan) => {
                let PartialPlan {
                    relinked,
                    carried,
                    mut linker,
                    changed,
                } = plan;
                // 局部:只对脏文件刷新候选桶(文件集与规范定义/包节点集合都由守卫锁住)。
                let dirty_files: BTreeSet<String> = changed.iter().cloned().collect();
                linker.refresh_files(&graph, &dirty_files);
                let subset = relink_subset(
                    &mut graph,
                    &link_references,
                    relinked,
                    carried,
                    &self.file_set,
                    &directory_files,
                    &linker,
                )?;
                (subset, Some(linker))
            }
        };
        let by_file = link.by_file;
        let unanchored = link.unanchored;
        let dropped = link.dropped;
        let mut link_stats = link.stats;
        provider_pruned += link.provider_pruned;
        if incremental {
            // 物化计数与最终图里的占位节点一一对应,与链接顺序无关:局部重链直接数图。
            link_stats.materialized = materialized_placeholders(&graph);
        }
        // 清单依赖边(包层级入口)在链接之后按缓存的清单模型重建:纯数据函数,局部重链
        // 也能得到与全量构建完全一致的结果,不必继承上一轮的边。
        let manifest_model = self.manifest_model();
        if self.provider.is_some() {
            crate::index::apply_manifest_model(
                &mut graph,
                &manifest_model,
                &self.manifest_paths,
                &mut warnings,
            );
        }
        graph.set_hierarchy(HierarchyModel::assemble(&graph, &manifest_model).units);
        for facts in flow_facts.values_mut() {
            facts.normalize();
        }
        let problems = graph.validate();
        if !problems.is_empty() {
            return Err(KartaError::InvalidGraph(problems.join("; ")));
        }
        if let Some(cochange) = self.cochange.clone() {
            graph.set_cochange(Some(cochange));
        }
        let coverage = self.coverage();
        let mut manifest = IndexManifest::new(&self.root, self.extractor_names.clone());
        manifest.files = self.collect_stamps();
        manifest.manifests = self.manifest_stamps.clone();
        manifest.link = LinkSummary {
            pruned_edges: pruned_edges + provider_pruned,
            ..LinkSummary::from(link_stats)
        };
        manifest.stats = stats;
        manifest.coverage = coverage;
        manifest.mounts = mounts.by_file.clone();
        manifest.flow_facts = flow_facts.clone();
        manifest.pruned_dirs = self.scan_meta.pruned_dirs.clone();
        manifest.kept_dirs = self.scan_meta.kept_dirs.clone();
        manifest.excluded_files = self.scan_meta.excluded_files;
        manifest.restored_files = self.scan_meta.restored_files;
        if self.scan_meta.truncated {
            manifest.warnings.push(format!(
                "文件数超过上限 {},索引已截断",
                self.options.max_files
            ));
        }
        push_diagnostic_warnings(&mut manifest.warnings, &manifest.link, &manifest.coverage);
        if mounts.stats.rewritten > 0 || mounts.stats.unknown > 0 {
            manifest.warnings.push(format!(
                "路由前缀:{} 个端点按挂载前缀重写(新增 {} 个、前缀不明 {} 个、目标未解析 {} 个)",
                mounts.stats.rewritten,
                mounts.stats.duplicated,
                mounts.stats.unknown,
                mounts.stats.unresolved_targets
            ));
        }
        manifest.warnings.extend(warnings);
        graph.set_flow_index(Some(FlowIndex::build(&graph, flow_facts)));
        // 装配完成:回收与边数等量的去重集,之后只读查询。
        graph.seal();
        Ok(PublishedState {
            graph: Arc::new(graph),
            manifest: Arc::new(manifest),
            unresolved: Arc::from(references),
            dropped: Arc::from(dropped),
            by_file,
            unanchored,
            mounts: mounts.by_file,
            provider_pruned,
            linker,
        })
    }

    /// 当前生效的清单模型(没有注入提供器时是空模型)。
    fn manifest_model(&self) -> ManifestModel {
        self.manifest_model.clone().unwrap_or_default()
    }

    //---------------------------------------------------------------- 状态维护

    /// 扫描结果并入会话:文件集合、挂载口径元数据与工程清单戳。
    ///
    /// `force_content` 是本轮**显式声明**的脏路径:等长改写 + 还原 `mtime` 只能靠读盘
    /// 哈希发现,清单戳刷新也必须尊重它(H4)。
    ///
    /// 返回可回滚账目:解析被取消/失败时用 [`IncrementalSession::undo_scan`] 原样放回。
    fn apply_scan(
        &mut self,
        scan: &ScanOutcome,
        force_content: &BTreeSet<String>,
    ) -> Result<ScanDelta> {
        let mut files: BTreeSet<String> = BTreeSet::new();
        for path in &scan.files {
            files.insert(relative_path(&self.root, path)?);
        }
        let mut manifests: Vec<String> = Vec::new();
        for path in &scan.manifests {
            manifests.push(relative_path(&self.root, path)?);
        }
        let removed: Vec<String> = self.file_set.difference(&files).cloned().collect();
        let mut delta = ScanDelta {
            removed: removed.clone(),
            fragments: Vec::new(),
            previous_file_set: self.file_set.clone(),
            previous_manifest_paths: self.manifest_paths.clone(),
            previous_manifest_stamps: self.manifest_stamps.clone(),
            previous_manifest_failures: self.manifest_failures.clone(),
            previous_scan_meta: self.scan_meta.clone(),
        };
        for relative in &removed {
            if let Some(cached) = self.fragments.remove(relative) {
                self.unindex_refs(relative, &cached.refs);
                delta.fragments.push((relative.clone(), cached));
            }
        }
        self.file_set = files;
        self.manifest_paths = manifests;
        self.scan_meta = ScanMeta {
            pruned_dirs: scan.pruned_dirs.clone(),
            kept_dirs: scan.kept_dirs.clone(),
            excluded_files: scan.excluded_files,
            restored_files: scan.restored_files,
            truncated: scan.truncated,
        };
        self.refresh_manifest_stamps(force_content);
        Ok(delta)
    }

    /// 撤销一次 [`IncrementalSession::apply_scan`](取消或解析失败时用)。
    fn undo_scan(&mut self, delta: &ScanDelta) {
        for (relative, cached) in &delta.fragments {
            self.index_refs(relative, &cached.refs);
            self.fragments.insert(relative.clone(), cached.clone());
        }
        self.file_set = delta.previous_file_set.clone();
        self.manifest_paths = delta.previous_manifest_paths.clone();
        self.manifest_stamps = delta.previous_manifest_stamps.clone();
        self.manifest_failures = delta.previous_manifest_failures.clone();
        self.scan_meta = delta.previous_scan_meta.clone();
    }

    /// 提交工程清单戳(`Cargo.toml`/`package.json`/… ):`apply_scan` 之后调用。
    fn refresh_manifest_stamps(&mut self, force_content: &BTreeSet<String>) {
        let collected = self.collect_manifest_stamps(force_content);
        self.manifest_stamps = collected.stamps;
        self.manifest_failures = collected.failed;
    }

    /// 按当前清单路径收集戳(不修改会话状态)。
    ///
    /// 只 stat;只有元数据与旧戳不符、落在竞态窗内、或是宿主**显式声明的脏路径**
    /// (`force_content`,同 `(size, mtime)` 的等字节改写只能靠读盘发现)才读盘比哈希。
    ///
    /// 两条诚实纪律:
    /// - 清单路径必须先过 [`IncrementalSession::live_file`]:清单被换成符号链接时**绝不**
    ///   跟随到工作区外读内容(`scan_files` 的 `follow_links(false)` 同样不认它);
    /// - 读取失败时保留旧戳(清单暂时读不到不该让热路径每次查询都全链重扫),但必须把
    ///   旧戳标 `racy` 并记进 [`ManifestStamps::failed`]——绝不静默当成"内容没变",
    ///   下一轮 `needs_content_check` 会强制重读。
    fn collect_manifest_stamps(&self, force_content: &BTreeSet<String>) -> ManifestStamps {
        let started = now_ms();
        let mut stamps: BTreeMap<String, FileStamp> = BTreeMap::new();
        let mut failed: BTreeSet<String> = BTreeSet::new();
        for relative in &self.manifest_paths {
            // 符号链接(文件本身或任一必要祖先)不是清单:不 stat、不读、更不跟随。
            if !self.live_file(relative) {
                continue;
            }
            let path = self.root.join(relative);
            let Some((size, mtime_ms, mtime_subms_ns)) = file_metadata(&path) else {
                continue;
            };
            let previous = self.manifest_stamps.get(relative);
            if !force_content.contains(relative)
                && let Some(previous) = previous
                && !previous.needs_content_check(started)
                && previous.matches_metadata(size, mtime_ms, mtime_subms_ns)
                && !previous.hash.is_empty()
            {
                stamps.insert(relative.clone(), previous.clone());
                continue;
            }
            let Ok(read) = read_source_consistent(&path) else {
                failed.insert(relative.clone());
                if let Some(previous) = previous {
                    // 留着旧戳只为不把"读不到"误判成"内容变了",但必须标 racy 并如实上报。
                    let mut stamp = previous.clone();
                    stamp.racy = true;
                    stamps.insert(relative.clone(), stamp);
                }
                continue;
            };
            let hash = content_hash(&read.bytes);
            let mut stamp = FileStamp::new(read.size, read.mtime_ms, hash, 0);
            stamp.mtime_subms_ns = read.mtime_subms_ns;
            stamp.racy = read.racy;
            stamps.insert(relative.clone(), stamp);
        }
        ManifestStamps { stamps, failed }
    }

    /// 汇总写进清单的文件戳。
    fn collect_stamps(&self) -> BTreeMap<String, FileStamp> {
        let mut stamps = BTreeMap::new();
        for relative in &self.file_set {
            if let Some(stamp) = self
                .fragments
                .get(relative)
                .and_then(|cached| cached.stamp())
            {
                stamps.insert(relative.clone(), stamp.clone());
            }
        }
        stamps
    }

    /// 本轮清单读取失败的诊断文本(与 [`SessionSync::failed_paths`] 同一批路径)。
    fn manifest_failure_warnings(&self) -> Vec<String> {
        self.manifest_failures
            .iter()
            .map(|relative| {
                format!("{relative}: 本轮读取失败,已标 racy 等下一轮复核(不按内容未变处理)")
            })
            .collect()
    }

    /// 失败路径并集:文件级失败 ∪ 清单读取失败(排序稳定,宿主按它回推脏集)。
    fn failed_paths_with_manifests(&self, files: &BTreeSet<String>) -> Vec<String> {
        files
            .union(&self.manifest_failures)
            .cloned()
            .collect::<Vec<_>>()
    }

    /// 从全部分片的挂载事实解算前缀表与重写统计。
    fn resolve_mounts(&self) -> MountAssembly {
        let mut mounts: Vec<Mount> = Vec::new();
        for cached in self.fragments.values() {
            mounts.extend(cached.fragment.mounts.iter().cloned());
        }
        let (by_file, table, warnings) =
            crate::mount::collect(&mounts, &BTreeMap::new(), &HashSet::new(), &self.file_set);
        let no_previous = MountTable::default();
        let mut stats = crate::mount::MountStats::default();
        if !table.is_empty() {
            for cached in self.fragments.values() {
                if !has_endpoints(&cached.fragment) {
                    continue;
                }
                let mut fragment = cached.fragment.clone();
                let applied = crate::mount::apply_fragment(&mut fragment, &no_previous, &table);
                stats.rewritten += applied.rewritten;
                stats.duplicated += applied.duplicated;
                stats.unknown += applied.unknown;
                stats.unresolved_targets += applied.unresolved_targets;
            }
        }
        MountAssembly {
            by_file,
            table,
            stats,
            warnings,
        }
    }

    /// 按语言统计覆盖度;口径与索引构建一致(复用文件也算"抽取过")。
    ///
    /// 每个进 `file_set` 的文件都计入 `files`——包括本轮读取/解析失败、还没有分片的文件。
    /// 全量构建也会把"扫描到了但没抽到符号"的文件算进覆盖度(M4):漏计会让"查询没结果"
    /// 看起来像"仓库里没有这种语言"。
    fn coverage(&self) -> BTreeMap<String, LanguageCoverage> {
        let mut coverage: BTreeMap<String, LanguageCoverage> = BTreeMap::new();
        for relative in &self.file_set {
            let tag = Language::from_path(relative)
                .map(|language| language.as_str().to_string())
                .or_else(|| Language::code_tag(relative).map(str::to_string))
                .or_else(|| {
                    ArtifactFileKind::from_path(relative).map(|kind| kind.as_str().to_string())
                });
            let Some(language) = tag else {
                continue;
            };
            let entry = coverage.entry(language).or_default();
            entry.files += 1;
            let Some(cached) = self.fragments.get(relative) else {
                continue;
            };
            let parsed_by_language = Language::from_path(relative)
                .is_some_and(|language| self.extractors.get(language).is_some());
            let parsed_by_artifact = ArtifactFileKind::from_path(relative).is_some();
            if cached.extracted && (parsed_by_language || parsed_by_artifact) {
                entry.extracted += 1;
            }
        }
        coverage
    }

    /// 解析一批文件(可并行;输出顺序固定为输入顺序)。
    fn parse_paths(
        &self,
        paths: &[String],
        sync_started_ms: u64,
        cancel: Option<&CancelToken>,
        force_content: &BTreeSet<String>,
    ) -> Result<Vec<(String, ParseOutcome)>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let threads = effective_threads(self.options.threads, paths.len());
        let root = self.root.as_path();
        let extractors = self.extractors.as_ref();
        let artifacts = self.artifacts.as_ref();
        let fragments = &self.fragments;
        let force = force_content;
        let max_file_bytes = self.options.max_file_bytes;
        if threads <= 1 {
            let mut outcomes = Vec::with_capacity(paths.len());
            for relative in paths {
                let previous = fragments.get(relative).and_then(|cached| cached.stamp());
                let outcome = parse_one(ParseRequest {
                    root,
                    relative,
                    extractors,
                    artifacts,
                    previous,
                    sync_started_ms,
                    cancel,
                    force_content: force_content.contains(relative),
                    max_file_bytes,
                });
                if matches!(outcome, ParseOutcome::Cancelled) {
                    return Err(KartaError::Cancelled);
                }
                outcomes.push((relative.clone(), outcome));
            }
            return Ok(outcomes);
        }
        let chunk = paths.len().div_ceil(threads).max(1);
        let mut outcomes: Vec<(String, ParseOutcome)> = Vec::with_capacity(paths.len());
        std::thread::scope(|scope| {
            let handles: Vec<_> = paths
                .chunks(chunk)
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut local = Vec::with_capacity(chunk.len());
                        for relative in chunk {
                            let previous =
                                fragments.get(relative).and_then(|cached| cached.stamp());
                            let outcome = parse_one(ParseRequest {
                                root,
                                relative,
                                extractors,
                                artifacts,
                                previous,
                                sync_started_ms,
                                cancel,
                                force_content: force.contains(relative),
                                max_file_bytes,
                            });
                            local.push((relative.clone(), outcome));
                        }
                        local
                    })
                })
                .collect();
            for handle in handles {
                // 线程崩溃只影响那一批:没有新结果的文号保持旧分片,下次同步重试。
                if let Ok(chunk) = handle.join() {
                    outcomes.extend(chunk);
                }
            }
        });
        if outcomes
            .iter()
            .any(|(_, outcome)| matches!(outcome, ParseOutcome::Cancelled))
        {
            return Err(KartaError::Cancelled);
        }
        Ok(outcomes)
    }

    /// 把解析结果提交进分片缓存与倒排表,返回本轮变化账目。
    ///
    /// 失败纪律(H1),与 [`crate::index`] 的 `recover = stable` **逐项对齐**:
    /// 1. 路径一律进 `failed_paths`(宿主据此回推脏集);
    /// 2. 旧戳一律标成 `racy`——绝不把"没读到"当成"已稳定",否则围栏的
    ///    `(size, mtime)` 快捷会把忙写窗口里的更新永久判成"无变化";
    /// 3. **稳定读**失败才允许保留旧分片(更可能是解析器问题,丢掉已有符号更糟);
    ///    半写读失败**不得**复用更旧的分片——那会把刚写进去的符号静默藏起来,
    ///    所以清空该文件的分片(只留文件节点与标了 `racy` 的旧戳),并把这次
    ///    "符号消失"记进变更账目,让依赖方重链、图里如实少这些符号。
    fn commit(&mut self, outcomes: Vec<(String, ParseOutcome)>) -> AppliedChanges {
        let mut changes = AppliedChanges::default();
        for (relative, outcome) in outcomes {
            match outcome {
                ParseOutcome::Cancelled => {}
                ParseOutcome::Reused { stamp, unstable } => {
                    if let Some(cached) = self.fragments.get_mut(&relative) {
                        cached.stamp = Some(stamp);
                    }
                    if unstable {
                        changes.unstable_paths.insert(relative);
                    }
                    changes.reused += 1;
                }
                ParseOutcome::Unparsed { stamp, unstable } => {
                    let before = self.fragments.insert(
                        relative.clone(),
                        CachedFragment {
                            stamp: Some(stamp),
                            ..CachedFragment::empty()
                        },
                    );
                    if let Some(previous) = before.as_ref() {
                        self.unindex_refs(&relative, &previous.refs);
                    }
                    if unstable {
                        changes.unstable_paths.insert(relative.clone());
                    }
                    record_change(&mut changes, relative, before);
                }
                ParseOutcome::Parsed {
                    stamp,
                    fragment,
                    warnings,
                    unstable,
                } => {
                    let fragment = *fragment;
                    let cached = CachedFragment {
                        stamp: Some(stamp),
                        symbols: symbols_of(&fragment),
                        refs: refs_of(&fragment),
                        extracted: true,
                        fragment,
                    };
                    let before = self.fragments.insert(relative.clone(), cached);
                    if let Some(previous) = before.as_ref() {
                        self.unindex_refs(&relative, &previous.refs.clone());
                    }
                    if let Some(current) = self.fragments.get(&relative) {
                        let refs = current.refs.clone();
                        self.index_refs(&relative, &refs);
                    }
                    changes.warnings.extend(warnings);
                    if unstable {
                        changes.unstable_paths.insert(relative.clone());
                    }
                    record_change(&mut changes, relative, before);
                }
                ParseOutcome::Failed { warning, unstable } => {
                    changes.failed_paths.insert(relative.clone());
                    changes.warnings.push(warning);
                    if unstable {
                        changes.unstable_paths.insert(relative.clone());
                        // 半写读失败:丢弃更旧的分片(与全量构建的 `recover == false` 同口径)。
                        self.drop_stale_fragment(&relative, &mut changes);
                    } else {
                        // 稳定读失败:保留旧分片,但旧戳不是"已稳定"的证据:
                        // 标 racy,让围栏下次强制读盘复核。
                        self.mark_cached_racy(&relative);
                    }
                }
            }
        }
        changes
    }

    /// 把该文件的旧戳标 `racy`(没有分片时是 no-op)。
    fn mark_cached_racy(&mut self, relative: &str) {
        if let Some(stamp) = self
            .fragments
            .get_mut(relative)
            .and_then(|cached| cached.stamp.as_mut())
        {
            stamp.racy = true;
        }
    }

    /// 半写失败:清空更旧的分片,只留文件节点与标了 `racy` 的旧戳,并记账让依赖方重链。
    ///
    /// 旧戳同时**清空内容哈希**:否则下一轮 [`parse_one`] 会因为"内容哈希没变"直接返回
    /// [`ParseOutcome::Reused`],让这份空分片永久顶替文件里真实存在的符号。空哈希是
    /// 本仓"没有可信内容戳"的既有标记(围栏遇到它一律按变化处理,见
    /// [`crate::manifest::FileStamp::needs_content_check`] 的调用方)。
    ///
    /// 没有旧分片时是 no-op(本来就没有"更旧的分片"可复用)。
    fn drop_stale_fragment(&mut self, relative: &str, changes: &mut AppliedChanges) {
        let Some(previous) = self.fragments.get(relative).cloned() else {
            return;
        };
        // 空分片本来就没有"更旧的分片"可复用:重复半写失败不必每轮都发布一代空图。
        let lost_symbols = !previous.fragment.nodes.is_empty()
            || !previous.fragment.edges.is_empty()
            || !previous.fragment.unresolved.is_empty()
            || !previous.refs.is_empty();
        self.unindex_refs(relative, &previous.refs);
        let mut cleared = CachedFragment {
            stamp: previous.stamp.clone(),
            ..CachedFragment::empty()
        };
        if let Some(stamp) = cleared.stamp.as_mut() {
            stamp.racy = true;
            stamp.hash.clear();
        }
        self.fragments.insert(relative.to_string(), cleared);
        if lost_symbols {
            record_change(changes, relative.to_string(), Some(previous));
        }
    }

    /// 倒排表登记:文件引用了哪些目标名。
    fn index_refs(&mut self, file: &str, refs: &BTreeSet<String>) {
        for label in refs {
            self.refs_by_label
                .entry(label.clone())
                .or_default()
                .insert(file.to_string());
        }
    }

    /// 倒排表撤销。
    fn unindex_refs(&mut self, file: &str, refs: &BTreeSet<String>) {
        for label in refs {
            if let Some(files) = self.refs_by_label.get_mut(label) {
                files.remove(file);
                if files.is_empty() {
                    self.refs_by_label.remove(label);
                }
            }
        }
    }

    /// 装配失败时把本轮改动的分片与倒排表恢复原样。
    fn rollback(&mut self, changes: &AppliedChanges) {
        for (file, previous) in &changes.before {
            if let Some(current) = self.fragments.remove(file) {
                self.unindex_refs(file, &current.refs);
            }
            if let Some(previous) = previous {
                self.index_refs(file, &previous.refs);
                self.fragments.insert(file.clone(), previous.clone());
            }
        }
    }

    /// 发布新快照并推进代数。
    fn publish_state(&mut self, published: PublishedState) -> SessionSync {
        self.generation += 1;
        let sync = SessionSync {
            graph: Arc::clone(&published.graph),
            manifest: Arc::clone(&published.manifest),
            unresolved: Arc::clone(&published.unresolved),
            dropped: Arc::clone(&published.dropped),
            relinked_files: self.file_set.iter().cloned().collect(),
            parsed_files: Vec::new(),
            removed_files: Vec::new(),
            reused_files: 0,
            used_local_relink: false,
            fallback: None,
            affected_labels: Vec::new(),
            early_cutoff: false,
            failed_paths: Vec::new(),
            unstable_paths: Vec::new(),
            generation: self.generation,
        };
        self.published = Some(published);
        sync
    }

    /// 当前快照(没有变化时原样返回,代数不推进)。
    fn current_sync(&self, fallback: Option<SessionFallback>) -> Result<SessionSync> {
        let Some(published) = self.published.as_ref() else {
            return Err(KartaError::Index {
                path: self.root.clone(),
                message: "会话还没有可用快照".into(),
            });
        };
        Ok(SessionSync {
            graph: Arc::clone(&published.graph),
            manifest: Arc::clone(&published.manifest),
            unresolved: Arc::clone(&published.unresolved),
            dropped: Arc::clone(&published.dropped),
            relinked_files: Vec::new(),
            parsed_files: Vec::new(),
            removed_files: Vec::new(),
            reused_files: self.file_set.len(),
            used_local_relink: false,
            fallback,
            affected_labels: Vec::new(),
            early_cutoff: false,
            failed_paths: Vec::new(),
            unstable_paths: Vec::new(),
            generation: self.generation,
        })
    }
}

/// 记一条"文件分片变了"的账目。
fn record_change(changes: &mut AppliedChanges, relative: String, before: Option<CachedFragment>) {
    changes.before.insert(relative.clone(), before);
    changes.changed.push(relative.clone());
    changes.parsed.push(relative);
}

/// 解析单个文件:元数据短路 → 一致性读 → 内容戳 → (制品抽取 | AST 抽取 + 制品补充)。
///
/// 竞态纪律与 [`crate::index`] 一致:旧戳 `racy` 或 `mtime` 仍在
/// [`crate::manifest::RACY_WINDOW_MS`] 窗内时必须读盘比对内容哈希,绝不靠
/// `(size, mtime)` 短路。读取上限也与全量扫描一致(超过
/// [`IndexOptions::max_file_bytes`] 的文件根本不会进 `file_set`)。
///
/// 读取之后的解析主体在 [`parse_read`]:把"一致性读的结论"作为输入,半写(读不稳)的
/// 三个分支才能被确定性单测覆盖。
fn parse_one(request: ParseRequest<'_>) -> ParseOutcome {
    let ParseRequest {
        root,
        relative,
        extractors,
        artifacts,
        previous,
        sync_started_ms,
        cancel,
        force_content,
        max_file_bytes,
    } = request;
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return ParseOutcome::Cancelled;
    }
    let path = root.join(relative);
    let metadata = file_metadata(&path);
    // 宿主显式声明"这个路径刚被写过"时,同戳等字节覆写靠 `(size, mtime)` 是发现不了的:
    // 跳过元数据快捷,强制读盘比内容哈希(哈希一致仍复用分片,不重新抽取语义)。
    //
    // `lines == 0` 只有在 0 字节文件上成立(如 Python 的 `__init__.py`):它们没有符号,
    // 也不该为了确认"还是空的"每次读盘。旧清单缺 LOC 时仍要读一次补齐。
    if !force_content
        && let Some(previous) = previous
        && !previous.needs_content_check(sync_started_ms)
        && !previous.hash.is_empty()
        && (previous.lines > 0 || previous.size == 0)
        && let Some((size, mtime_ms, mtime_subms_ns)) = metadata
        && previous.matches_metadata(size, mtime_ms, mtime_subms_ns)
    {
        return ParseOutcome::Reused {
            stamp: previous.clone(),
            unstable: false,
        };
    }
    // 上限守卫:读盘前先按元数据拒绝,避免把超大文件整份读进内存。全量扫描会把这种
    // 文件排除出 `file_set`,这里只是脏路径分类与读取之间的竞态兜底(宿主下一轮会对账)。
    if let Some((size, _, _)) = metadata
        && size > max_file_bytes
    {
        return ParseOutcome::Failed {
            warning: format!(
                "{relative}: 超过单文件上限 {max_file_bytes} 字节,本轮不读取(等待全量对账)"
            ),
            unstable: false,
        };
    }
    match read_source_consistent(&path) {
        Ok(read) => parse_read(
            ParseRead {
                relative,
                extractors,
                artifacts,
                previous,
                cancel,
            },
            read,
        ),
        Err(error) => ParseOutcome::Failed {
            warning: format!("{relative}: 读取失败: {error}"),
            unstable: false,
        },
    }
}

/// [`parse_one`] 读取成功之后的解析主体(纯输入:字节与一致性结论已经拿到)。
struct ParseRead<'a> {
    relative: &'a str,
    extractors: &'a ExtractorRegistry,
    artifacts: &'a ArtifactRegistry,
    previous: Option<&'a FileStamp>,
    cancel: Option<&'a CancelToken>,
}

/// 半写纪律(H1):`read.stable == false` 说明看见的是写入中的快照。此时与全量构建
/// 同口径处理——按**最后一次读到的字节**建索引并把新戳标 `racy`(绝不退回更旧的分片),
/// 同时把路径交给 `unstable_paths`,让宿主回推脏路径、下一轮在写入平静后收敛。
///
/// 解析**失败**时口径同样跟 [`crate::index`] 的 `recover = stable` 走:
/// - 稳定读失败 → 允许回退旧分片(`unstable = false`,旧戳标 `racy`);
/// - 半写读失败 → 不回退旧分片(`unstable = true`,分片由 [`IncrementalSession::commit`] 清空),
///   警告里明说"本轮不回退旧分片"。
fn parse_read(request: ParseRead<'_>, read: ConsistentSource) -> ParseOutcome {
    let ParseRead {
        relative,
        extractors,
        artifacts,
        previous,
        cancel,
    } = request;
    // 半写提示的判定口径只有一份(与 `crate::index` 相同):`stable` 为假才追加说明。
    let stable = read.stable;
    let unstable = !stable;
    let (source, lossy) = read.decode();
    let lines = u32::try_from(source.lines().count()).unwrap_or(u32::MAX);
    let hash = content_hash(source.as_bytes());
    let mut stamp = FileStamp::new(read.size, read.mtime_ms, hash.clone(), lines);
    stamp.mtime_subms_ns = read.mtime_subms_ns;
    // 读不稳必须强制下次复核:新戳永不标成"已稳定"。
    stamp.racy = read.racy || unstable;
    // 内容没变(mtime 抖动/回拨):跳过抽取,只更新戳。
    if let Some(previous) = previous
        && !previous.hash.is_empty()
        && previous.hash == hash
    {
        return ParseOutcome::Reused { stamp, unstable };
    }
    let mut warnings: Vec<String> = Vec::new();
    if lossy {
        warnings.push(format!("{relative}: 不是合法 UTF-8,已按替换字符解码后解析"));
    }
    if unstable {
        warnings.push(format!(
            "{relative}: 读取期间文件仍在写入,本轮按最后一次读到的内容索引并标记 racy"
        ));
    }
    let Some(language) = Language::from_path(relative) else {
        // 独立的非 AST 制品文件(.sql/.proto/.prisma/OpenAPI JSON)。
        if let Some((extractor, _kind)) = artifacts.artifact_for(relative) {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return ParseOutcome::Cancelled;
            }
            let name = extractor.name();
            let outcome = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                extractor.extract_artifact(relative, &source)
            }));
            return match outcome {
                Ok(Ok(fragment)) => ParseOutcome::Parsed {
                    stamp,
                    fragment: Box::new(fragment),
                    warnings,
                    unstable,
                },
                Ok(Err(error)) => {
                    parse_failed(relative, &format!("制品解析失败({name}): {error}"), stable)
                }
                Err(_) => {
                    parse_failed(relative, &format!("制品解析器 {name} panic,已隔离"), stable)
                }
            };
        }
        return ParseOutcome::Unparsed { stamp, unstable };
    };
    let Some(extractor) = extractors.get(language) else {
        return ParseOutcome::Unparsed { stamp, unstable };
    };
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return ParseOutcome::Cancelled;
    }
    let source_file = SourceFile {
        path: relative,
        source: &source,
        language,
    };
    // 解析器 panic 不能拖垮整次同步(§13 panic 隔离)。
    match panic::catch_unwind(panic::AssertUnwindSafe(|| extractor.extract(&source_file))) {
        Ok(Ok(fragment)) => {
            let fragment = enrich_source(fragment, &source_file, artifacts, &mut warnings);
            ParseOutcome::Parsed {
                stamp,
                fragment: Box::new(fragment),
                warnings,
                unstable,
            }
        }
        Ok(Err(error)) => parse_failed(relative, &format!("解析失败: {error}"), stable),
        Err(_) => parse_failed(relative, "解析器 panic,已隔离", stable),
    }
}

/// "读取成功但解析失败"的结果(半写场景的措辞与全量构建同一份)。
fn parse_failed(relative: &str, detail: &str, stable: bool) -> ParseOutcome {
    ParseOutcome::Failed {
        warning: format!(
            "{relative}: {detail}{}",
            crate::index::half_written_note(stable)
        ),
        unstable: !stable,
    }
}

/// 串行跑制品解析器的源码补充扫描(失败/panic 只记警告,保住主语言分片)。
fn enrich_source(
    mut fragment: FileFragment,
    file: &SourceFile<'_>,
    artifacts: &ArtifactRegistry,
    warnings: &mut Vec<String>,
) -> FileFragment {
    for extractor in artifacts.extractors() {
        let name = extractor.name();
        let outcome = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            extractor.enrich_source(file, &fragment)
        }));
        match outcome {
            Ok(Ok(extra)) => merge_fragment(&mut fragment, extra),
            Ok(Err(error)) => {
                warnings.push(format!("{}: 制品补充扫描失败({name}): {error}", file.path))
            }
            Err(_) => warnings.push(format!("{}: 制品补充扫描 {name} panic,已隔离", file.path)),
        }
    }
    fragment
}

/// 局部重链的产物:逐文件账目 + 全局计数 + 盲区 + 无法分账的预扫计数。
struct SubsetLink {
    by_file: BTreeMap<String, FileLinkReport>,
    unanchored: LinkStats,
    dropped: Vec<UnresolvedRef>,
    stats: LinkStats,
    /// 继承下来的提供器剪枝计数(全链路径由现场模块解析给出)。
    provider_pruned: usize,
}

/// 局部重链:继承非 `A` 的 `INFERRED` 边与计数,只对 `A` 的引用重跑链接。
///
/// 提供器派生的 `Imports` 边(`ExactCompiler`/`StaticNormalized`)不是分片事实,而是
/// (清单模型, 模块说明符)的纯函数:文件集、清单与 imports 引用都被守卫锁住时原样继承,
/// **不再调用** `resolve_modules`;`ExactCompiler` 的覆盖语义用继承边重建
/// `compiler_sites` 后交给同一份 [`crate::index::suppress_relative_imports_at`]。
///
/// B5/M1 的两条硬纪律:
/// 1. 继承边的端点**只允许**是新图里已有的节点,或上一轮物化的**规范占位节点**
///    (`kind.is_canonical()` + 占位签名)。普通源码符号节点绝不从旧图拷回——那会把
///    已删除的符号连死边一起复活,破坏 `增量 == 全量`;
/// 2. 事件通道物化预扫是**全引用级**的,这里对全部引用重跑一遍,并把占位节点按全量
///    口径重锚(`file`/`line` 与全量链接一致),`unanchored.missing` 因此不再沿用旧账。
fn relink_subset(
    graph: &mut Graph,
    references: &[UnresolvedRef],
    relinked: &BTreeSet<String>,
    carried: &PublishedState,
    file_set: &BTreeSet<String>,
    directory_files: &BTreeMap<String, Vec<String>>,
    linker: &Linker,
) -> Result<SubsetLink> {
    // 1) 上一轮链接物化的派生节点(端点/表/事件占位、事件通道)不在分片里,
    //    被继承边引用到的必须先补回图上,否则会留下悬空边。
    let carried_edges: Vec<Edge> = carried
        .graph
        .edges()
        .iter()
        .filter(|edge| edge.confidence == Confidence::Inferred)
        .filter(|edge| {
            edge.file
                .as_ref()
                .is_some_and(|file| !relinked.contains(file))
        })
        .cloned()
        .collect();
    // 1b) 清单提供器派生的 `Imports` 边(`ExactCompiler`/`StaticNormalized`)不是分片事实:
    //     文件集、清单与 imports 引用都被守卫锁住时它们是纯函数,原样继承。用
    //     `add_edge_or_prune` 重建,包节点与其 `contains` 边因此与全量构建一致。
    //
    //     识别口径:imports 关系 + 提取置信度 + **非** `HeuristicAst` 来源。分片自己的
    //     `Imports` 边由解析器产出(来源缺省 `HeuristicAst`),每轮都会从新分片重放,不能
    //     当成提供器事实继承。
    let carried_provider: Vec<Edge> = carried
        .graph
        .edges()
        .iter()
        .filter(|edge| is_provider_import(edge))
        .cloned()
        .collect();
    let mut compiler_sites: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for edge in &carried_provider {
        crate::index::add_edge_or_prune(graph, edge.clone(), directory_files);
        if edge.provenance == Provenance::ExactCompiler {
            compiler_sites
                .entry(edge.src.clone())
                .or_default()
                .insert(edge.line);
        }
    }
    // 1c) 事件通道物化预扫按**全部引用**重跑(与全量链接同一份实现):
    //     新增的畸形事件 ID 必须计入 `missing`,占位锚点也必须按全量口径选。
    let unanchored = prelink_event_channels(graph, references);
    // 1d) 继承边的缺失端点:只允许恢复上一轮物化的规范占位节点。
    let mut needed: BTreeSet<&str> = BTreeSet::new();
    for edge in &carried_edges {
        if graph.node(&edge.src).is_none() {
            needed.insert(edge.src.as_str());
        }
        if graph.node(&edge.dst).is_none() {
            needed.insert(edge.dst.as_str());
        }
    }
    for id in needed {
        let Some(node) = carried.graph.node(id) else {
            return Err(KartaError::InvalidGraph(format!(
                "局部重链:继承边端点 {id} 在上一代图里也不存在"
            )));
        };
        if !is_placeholder_node(node) {
            // 普通源码符号/真实定义节点不在新图 = 上一轮产物已不适用。绝不从旧图拷回
            // (那会复活已删除的符号),交给宿主保留上一份快照。
            return Err(KartaError::InvalidGraph(format!(
                "局部重链:继承边端点 {id} 不在新图中,且不是可继承的规范占位节点"
            )));
        }
        graph.add_node(node.clone());
    }
    // 1e) `ExactCompiler` 覆盖相对候选:用继承边重建同一份 `compiler_sites`,
    //     调用索引里同一份抑制逻辑(口径不复制)。
    crate::index::suppress_relative_imports_at(graph, &compiler_sites);
    // 2) 只重链 `A` 的引用(与全链同一套链接规则)。事件通道预扫已经跑过,
    //    这里跳过重复预扫,避免同一批坏 ID 被计两次 `missing`。
    let subset: Vec<UnresolvedRef> = references
        .iter()
        .filter(|reference| relinked.contains(&reference.file))
        .cloned()
        .collect();
    // 候选表由调用方给出:局部重链是"刷新过的上一代表",不是重新扫全图建的。
    // 事件通道预扫在上面对全部引用跑过,这里用跳过预扫的入口避免重复计数。
    let linked = link_with_prelinked(linker, graph, &subset);
    // 3) 占位节点按全量口径重锚(`file` 不再随"上一轮谁先物化"漂移)。
    reanchor_placeholders(graph, references);
    // 4) 继承非 `A` 的 `INFERRED` 边。端点必须齐全:缺一个都说明上一轮产物已不适用,
    //    宁可直接失败让宿主保留上一快照,也不发布一张悄悄少了边的图。
    for edge in &carried_edges {
        if graph.node(&edge.src).is_none() || graph.node(&edge.dst).is_none() {
            return Err(KartaError::InvalidGraph(format!(
                "局部重链:继承边 {} -[{}]-> {} 的端点不在新图中",
                edge.src,
                edge.relation.as_str(),
                edge.dst
            )));
        }
        graph.add_edge(edge.clone());
    }
    // 5) 逐文件计数:非 `A` 沿用上一轮账目,`A` 用本轮结果。
    let mut by_file: BTreeMap<String, FileLinkReport> = BTreeMap::new();
    let mut stats = LinkStats::default();
    let mut dropped: Vec<UnresolvedRef> = Vec::new();
    for file in file_set {
        let report = if relinked.contains(file) {
            linked.by_file.get(file).cloned().unwrap_or_default()
        } else {
            carried.by_file.get(file).cloned().unwrap_or_default()
        };
        stats.resolved += report.stats.resolved;
        stats.ambiguous += report.stats.ambiguous;
        stats.missing += report.stats.missing;
        stats.materialized += report.stats.materialized;
        dropped.extend(report.dropped.iter().cloned());
        by_file.insert(file.clone(), report);
    }
    // 事件通道物化的边界计数是全引用级的:用本轮重跑的结果,不沿用旧账(M1)。
    stats.missing += unanchored.missing;
    stats.materialized += unanchored.materialized;
    Ok(SubsetLink {
        by_file,
        unanchored,
        dropped,
        stats,
        provider_pruned: carried.provider_pruned,
    })
}

/// 这条边是否是**清单提供器派生**的 `Imports` 事实(而不是分片自己产出的候选边)。
fn is_provider_import(edge: &Edge) -> bool {
    edge.confidence == Confidence::Extracted
        && edge.relation == Relation::Imports
        && edge.provenance != Provenance::HeuristicAst
}

/// 该节点是否是"链接阶段确定性物化"的规范占位节点(端点/表/事件通道)。
///
/// 只有它们可以被局部重链从上一代图里继承:真实定义来自分片,普通源码符号来自分片,
/// 从旧图拷回任何非占位节点都可能复活已删除的符号。
fn is_placeholder_node(node: &Node) -> bool {
    node.kind.is_canonical()
        && canonical_placeholder_signature(node.kind)
            .is_some_and(|signature| node.signature.as_deref() == Some(signature))
}

/// 把图里的规范占位节点重锚到**全量链接会选中**的位置。
///
/// 全量构建里占位节点的位置由链接顺序唯一决定:
/// - 事件通道:字典序最小的发布方(`(0, file, line)`),没有发布方取最小消费方;
/// - 端点/表:按 `references` 顺序第一条真正走到解析的引用(`src` 必须已存在)。
///
/// 局部重链只重跑 `A` 的引用,占位既可能来自继承(旧锚点)、也可能由后面的引用先物化,
/// 所以这里统一按全量口径重写 `file`/`line`。`Graph::add_node` 同 ID 覆盖,不需要删除 API。
fn reanchor_placeholders(graph: &mut Graph, references: &[UnresolvedRef]) {
    let mut placeholders: BTreeMap<String, NodeKind> = BTreeMap::new();
    for node in graph.nodes() {
        if is_placeholder_node(node) {
            placeholders.insert(node.id.clone(), node.kind);
        }
    }
    if placeholders.is_empty() {
        return;
    }
    // 事件通道与端点/表用两套锚点规则(与 `materialize_event_channels`/`resolve_canonical`
    // 完全一致),分开收集。
    let mut events: BTreeMap<String, (u8, String, u32)> = BTreeMap::new();
    let mut plain: BTreeMap<String, (String, u32)> = BTreeMap::new();
    for reference in references {
        match reference.relation {
            Relation::PublishesEvent | Relation::SubscribesEvent => {
                let (id, rank) = if reference.relation == Relation::PublishesEvent {
                    (reference.name.as_str(), 0u8)
                } else {
                    // 订阅引用的 `src` 就是通道本身——它由预扫物化,所以这里一定已存在。
                    (reference.src.as_str(), 1u8)
                };
                if !placeholders.contains_key(id) {
                    continue;
                }
                let candidate = (rank, reference.file.clone(), reference.line);
                events
                    .entry(id.to_string())
                    .and_modify(|current| {
                        if candidate < *current {
                            *current = candidate.clone();
                        }
                    })
                    .or_insert(candidate);
            }
            _ => {
                let Some(kind) = canonical_reference_kind(reference) else {
                    continue;
                };
                if placeholders.get(reference.name.as_str()) != Some(&kind) {
                    continue;
                }
                // 与 `link_with` 同口径:源节点缺失的引用根本不会走到解析。
                if graph.node(&reference.src).is_none() {
                    continue;
                }
                plain
                    .entry(reference.name.clone())
                    .or_insert((reference.file.clone(), reference.line));
            }
        }
    }
    let mut anchors: BTreeMap<String, (String, u32)> = plain;
    for (id, (_, file, line)) in events {
        anchors.insert(id, (file, line));
    }
    for (id, (file, line)) in anchors {
        let Some(kind) = placeholders.get(&id).copied() else {
            continue;
        };
        let unchanged = graph
            .node(&id)
            .is_some_and(|node| node.file == file && node.line == line && node.end_line == line);
        if unchanged {
            continue;
        }
        let Some(node) = canonical_node(
            kind,
            &id,
            &file,
            line,
            canonical_placeholder_signature(kind),
        ) else {
            continue;
        };
        graph.add_node(node);
    }
}

/// 最终图里物化出来的占位节点数。
///
/// 每个占位节点在链接期只被物化一次(先命中 `existing` 的引用不再计数),所以
/// "占位节点个数"与全量链接的 `materialized` 计数完全相等,且与链接顺序无关。
fn materialized_placeholders(graph: &Graph) -> usize {
    graph
        .nodes()
        .filter(|node| {
            node.kind.is_canonical()
                && node.signature.as_deref()
                    == crate::extract::canonical_placeholder_signature(node.kind)
        })
        .count()
}

/// 非文件符号签名表。
///
/// 口径与 [`Linker::new`] 的候选表**逐项对齐**(M4):文件节点不是候选;规范中间节点
/// (端点/表/事件)按完整 ID 精确汇合、不进名字表;其余节点(含 `NodeKind::Unknown`
/// 兜底种类)都是可被名字引用命中的候选,必须参与符号变更比较。
fn symbols_of(fragment: &FileFragment) -> BTreeMap<String, SymbolSignature> {
    fragment
        .nodes
        .iter()
        .filter(|node| node.kind != NodeKind::File && !node.kind.is_canonical())
        .map(|node| {
            (
                node.id.clone(),
                SymbolSignature {
                    label: node.label.clone(),
                    kind: node.kind,
                    language: node.language.clone(),
                },
            )
        })
        .collect()
}

/// 本文件引用的目标名集合。
fn refs_of(fragment: &FileFragment) -> BTreeSet<String> {
    fragment
        .unresolved
        .iter()
        .map(|reference| reference.name.clone())
        .collect()
}

/// 分片里是否带端点(只有带端点时才需要重放挂载前缀)。
fn has_endpoints(fragment: &FileFragment) -> bool {
    fragment
        .nodes
        .iter()
        .any(|node| node.kind == NodeKind::ApiEndpoint)
}

/// 分片的规范中间节点(端点/表/事件)定义 ID 集合。
///
/// 前缀也算身份:同一个注册点在挂载变化后会变成另一个 ID,所以这里按**当前**挂载表
/// 重放一遍再比较,守卫因此也能覆盖"挂载没变但端点归属函数变了"的情形。
fn canonical_definition_ids(
    fragment: Option<&FileFragment>,
    table: &MountTable,
) -> BTreeSet<String> {
    let Some(fragment) = fragment else {
        return BTreeSet::new();
    };
    let rewritten = if has_endpoints(fragment) && !table.is_empty() {
        let mut copy = fragment.clone();
        crate::mount::apply_fragment(&mut copy, &MountTable::default(), table);
        Some(copy)
    } else {
        None
    };
    let fragment = rewritten.as_ref().unwrap_or(fragment);
    fragment
        .nodes
        .iter()
        .filter(|node| node.kind.is_canonical())
        .map(|node| node.id.clone())
        .collect()
}

/// 分片里 `Imports` 确定边的**完整签名**:目标、置信度、来源与行号。
///
/// 目录目标会派生 `dir:` 包节点,而包节点是符号候选(`NodeKind::Module`)与 `contains`
/// 边的所有者:目标集合不变,局部重链才能安全复用上一代候选表。行号是提供器派生边的
/// 锚点、也决定"精确目标覆盖相对候选"的位置——行号平移就必须回全链重解,所以它是签名
/// 的一部分,不是可以忽略的运行元数据。
fn import_edge_signatures(
    fragment: Option<&FileFragment>,
) -> BTreeSet<(String, u32, Confidence, Provenance)> {
    let Some(fragment) = fragment else {
        return BTreeSet::new();
    };
    fragment
        .edges
        .iter()
        .filter(|edge| edge.relation == Relation::Imports)
        .map(|edge| {
            (
                edge.dst.clone(),
                edge.line,
                edge.confidence,
                edge.provenance,
            )
        })
        .collect()
}

/// `imports` 引用签名集合(`(src, name, qualifier, provenance, line)`)。
fn import_set(fragment: Option<&FileFragment>) -> BTreeSet<(String, String, String, String, u32)> {
    let Some(fragment) = fragment else {
        return BTreeSet::new();
    };
    fragment
        .unresolved
        .iter()
        .filter(|reference| reference.relation == Relation::Imports)
        .map(|reference| {
            (
                reference.src.clone(),
                reference.name.clone(),
                reference.qualifier.clone(),
                format!("{:?}", reference.provenance),
                // 行号是清单提供器派生边的锚点(也决定"精确目标覆盖相对候选"的位置):
                // 行号平移就无法复用上一轮的解析结果,必须回全链重解。
                reference.line,
            )
        })
        .collect()
}

/// 诊断警告:覆盖度缺口、多义丢弃与占位物化(与索引的措辞保持一致)。
fn push_diagnostic_warnings(
    warnings: &mut Vec<String>,
    link: &LinkSummary,
    coverage: &BTreeMap<String, LanguageCoverage>,
) {
    let uncovered: Vec<String> = coverage
        .iter()
        .filter(|(_, entry)| entry.extracted < entry.files)
        .map(|(language, entry)| format!("{language}({}/{} 文件)", entry.extracted, entry.files))
        .collect();
    if !uncovered.is_empty() {
        warnings.push(format!(
            "以下语言有文件但未抽取符号,查询空结果不代表不存在: {}",
            uncovered.join(", ")
        ));
    }
    if link.ambiguous > 0 {
        warnings.push(format!(
            "{} 条跨文件引用多义,按设计丢弃(可改用完整路径或缩小工作区)",
            link.ambiguous
        ));
    }
    if link.materialized > 0 {
        warnings.push(format!(
            "{} 个跨端规范目标(端点/表/事件)在仓库内没有定义,已物化为占位节点(契约漂移或隐式表)",
            link.materialized
        ));
    }
}

/// 元数据三元组 `(size, mtime_ms, mtime_subms_ns)`;取不到时 `None`。
fn file_metadata(path: &Path) -> Option<(u64, u64, u32)> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    Some((
        metadata.len(),
        duration.as_millis() as u64,
        duration.subsec_nanos() % 1_000_000,
    ))
}

/// 路径归一:工作区相对(`/` 分隔)。
fn relative_path(root: &Path, path: &Path) -> Result<String> {
    let relative = path.strip_prefix(root).map_err(|_| KartaError::Index {
        path: path.to_path_buf(),
        message: "路径不在工作区根内".into(),
    })?;
    Ok(relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/"))
}

/// 展示路径的**路径段边界**前缀剥离。
///
/// - 只做字面前缀比较会把 `C:/repo2/a.rs` 在 `C:/repo` 上裁成 `2/a.rs`(H3),这里要求
///   前缀之后紧跟 `/`(或正好等于前缀);
/// - Windows 上根前缀按**大小写不敏感**比较:同一个目录的盘符/路径段大小写可能来自不同
///   系统 API(`fs::canonicalize` 与 watcher 事件),大小写敏感会把合法路径判成界外。
///   其余平台保持敏感。
fn strip_display_prefix<'a>(display_root: &str, path: &'a str) -> Option<&'a str> {
    // 展示根可能带尾 `/`(驱动器根 `C:/`、文件系统根 `/`):去掉后再做段边界比较。
    let root = display_root.trim_end_matches('/');
    if root.is_empty() {
        // 根就是 `/`(或空串):前者直接剥前导 `/`,后者没有可剥的前缀。
        return if display_root.is_empty() {
            None
        } else {
            path.strip_prefix('/')
        };
    }
    // 前缀比较必须等长:大小写折叠只涉及 ASCII(`eq_ignore_ascii_case`),字节长度不变,
    // 因此剥掉 `root.len()` 字节后的剩余部分仍是合法 `&str` 切片。
    let head = path.get(..root.len())?;
    if !prefix_matches(head, root) {
        return None;
    }
    let rest = path.get(root.len()..)?;
    let rest = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\'))?;
    Some(rest)
}

/// 路径前缀相等判定:Windows 大小写不敏感,其余平台敏感。
fn prefix_matches(head: &str, root: &str) -> bool {
    if cfg!(windows) {
        head.eq_ignore_ascii_case(root)
    } else {
        head == root
    }
}

/// 统一分隔符并剥掉 Windows 扩展长度前缀(`\\?\` / `\\?\UNC\`)。
///
/// 宿主(Windows 原生 watcher、`fs::canonicalize`、部分 shell)给出的路径常带 `\\?\`:
/// 不剥掉它,`//?/C:/repo/a.rs` 既不可能按段落落在工作区内,也无法与
/// [`IncrementalSession::root_display`] 比较。
fn normalize_display_path(path: &str) -> String {
    let unified = path.replace('\\', "/");
    if let Some(rest) = unified.strip_prefix("//?/") {
        // `\\?\UNC\server\share\...` 的普通形式是 `//server/share/...`。
        if let Some(unc) = rest.strip_prefix("UNC/") {
            return format!("//{unc}");
        }
        return rest.to_string();
    }
    if let Some(rest) = unified.strip_prefix("//./") {
        // `\\.\`(设备命名空间)在普通文件路径上是 `C:\...` 的等价写法。
        return rest.to_string();
    }
    unified
}

/// 该工作区相对路径当前是否是**可安全读取的普通文件**。
///
/// 口径与 [`scan_files`] 的 `follow_links(false)` 一致(H3):
/// - 文件本身是符号链接 → 拒绝(绝不跟随到工作区外的目标);
/// - 任一必要祖先目录是符号链接 → 拒绝(`src/linkdir/a.rs` 不能因为父目录是链接就被读);
/// - 不是普通文件(目录、设备、FIFO…)→ 拒绝。
fn is_live_file(root: &Path, relative: &str) -> bool {
    let mut current = root.to_path_buf();
    let components: Vec<Component<'_>> = Path::new(relative).components().collect();
    let Some((last, ancestors)) = components.split_last() else {
        return false;
    };
    for component in ancestors {
        let Component::Normal(part) = component else {
            return false;
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => return false,
            Ok(metadata) if metadata.is_dir() => {}
            // 祖先不存在/不是目录:文件不可能存在。
            _ => return false,
        }
    }
    let Component::Normal(part) = last else {
        return false;
    };
    current.push(part);
    fs::symlink_metadata(&current).is_ok_and(|metadata| metadata.is_file())
}

/// 工程清单的**内容**是否变过(只比内容哈希与清单集合,不比 `(mtime, racy)`)。
///
/// 戳的元数据抖动不算语义变化;集合变化(新建/删除清单)算。
fn manifest_content_differs(
    fresh: &BTreeMap<String, FileStamp>,
    previous: &BTreeMap<String, FileStamp>,
) -> bool {
    if fresh.len() != previous.len() {
        return true;
    }
    fresh.iter().any(|(relative, stamp)| {
        !previous
            .get(relative)
            .is_some_and(|old| old.hash == stamp.hash)
    })
}

/// 该路径是否可能进图(语言可识别或制品可认领)。
fn is_indexable(relative: &str, options: &IndexOptions) -> bool {
    if ArtifactFileKind::from_path(relative).is_some() {
        return true;
    }
    match Language::from_path(relative) {
        Some(language) => options.languages.contains(&language),
        None => {
            options.languages.contains(&Language::Other) && Language::code_tag(relative).is_some()
        }
    }
}

/// 实际线程数:0 = 按 CPU 数自动,且不超过文件数。
fn effective_threads(requested: usize, jobs: usize) -> usize {
    let requested = if requested == 0 {
        std::thread::available_parallelism().map_or(1, |count| count.get())
    } else {
        requested
    };
    requested.clamp(1, jobs.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(valid_commits: usize) -> CochangeSnapshot {
        CochangeSnapshot {
            valid_commits,
            ..CochangeSnapshot::default()
        }
    }

    fn empty_session(root: &Path) -> IncrementalSession {
        IncrementalSession::new(
            root,
            IndexOptions {
                threads: 1,
                collect_cochange: false,
                ..IndexOptions::default()
            },
            Arc::new(ExtractorRegistry::new()),
            Arc::new(ArtifactRegistry::new()),
            None,
        )
        .expect("会话")
    }

    /// 瞬时 Git 失败绝不能把已有共变证据清空(降级语义的单测 seam)。
    #[test]
    fn transient_git_failure_keeps_the_last_successful_snapshot() {
        let previous = snapshot(51);
        assert_eq!(
            resolve_cochange_attempt(Some(&previous), &CochangeAttempt::Failed),
            Some(previous.clone()),
            "采集失败必须保留上一份成功快照"
        );
        assert_eq!(
            resolve_cochange_attempt(None, &CochangeAttempt::Failed),
            None
        );
    }

    /// 只有"成功但没有证据"才允许关闭共变通道;成功的新快照直接替换。
    #[test]
    fn unavailable_clears_and_success_replaces() {
        let previous = snapshot(51);
        assert_eq!(
            resolve_cochange_attempt(Some(&previous), &CochangeAttempt::Unavailable),
            None
        );
        let fresh = snapshot(60);
        assert_eq!(
            resolve_cochange_attempt(Some(&previous), &CochangeAttempt::Snapshot(fresh.clone())),
            Some(fresh)
        );
    }

    /// 前缀剥离必须按路径段边界,且要能吃下带尾 `/` 的展示根(`C:/`、`/`)。
    #[test]
    fn strip_display_prefix_requires_segment_boundary() {
        assert_eq!(
            strip_display_prefix("C:/repo", "C:/repo/src/a.rs"),
            Some("src/a.rs")
        );
        assert_eq!(
            strip_display_prefix("C:/repo", "C:/repo2/a.rs"),
            None,
            "`C:/repo2` 不能被 `C:/repo` 裁成 `2/...`"
        );
        assert_eq!(strip_display_prefix("C:/repo", "C:/repo"), None);
        assert_eq!(strip_display_prefix("C:/", "C:/a.rs"), Some("a.rs"));
        assert_eq!(strip_display_prefix("/", "/a.rs"), Some("a.rs"));
        assert_eq!(strip_display_prefix("", "a.rs"), None);
    }

    /// H3:`normalize_path` 必须按**路径段**判 `..`,绝对前缀要有 `/` 边界。
    #[test]
    fn normalize_path_respects_component_boundaries() {
        let dir = tempfile::tempdir().expect("临时目录");
        let session = empty_session(dir.path());
        let root = session.root_display().to_string();

        assert_eq!(
            session.normalize_path("src/foo..bar.rs").as_deref(),
            Some("src/foo..bar.rs"),
            "合法文件名里的 `..` 不能被误杀"
        );
        assert_eq!(session.normalize_path("src/../etc/passwd"), None);
        assert_eq!(
            session.normalize_path("a/./b.rs").as_deref(),
            Some("a/b.rs")
        );
        assert_eq!(
            session.normalize_path("./src/a.rs").as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            session.normalize_path("src\\a.rs").as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            session
                .normalize_path(&format!("{root}/src/a.rs"))
                .as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            session.normalize_path(&format!("{root}2/a.rs")),
            None,
            "前缀必须按段边界剥离,`C:/repo2/a.rs` 不能被 `C:/repo` 裁成 `2/a.rs`"
        );
        assert_eq!(session.normalize_path(&root), None, "根本身不是文件");
    }

    /// H3:Windows 扩展长度前缀(`\\?\` / `\\?\UNC\` / `\\.\`)必须先剥掉再归一。
    #[test]
    fn normalize_display_path_strips_verbatim_prefixes() {
        assert_eq!(
            normalize_display_path(r"\\?\C:\repo\src\a.rs"),
            "C:/repo/src/a.rs"
        );
        assert_eq!(
            normalize_display_path(r"\\?\UNC\server\share\src\a.rs"),
            "//server/share/src/a.rs"
        );
        assert_eq!(normalize_display_path(r"\\.\C:\repo\a.rs"), "C:/repo/a.rs");
        assert_eq!(normalize_display_path("src\\a.rs"), "src/a.rs");
        assert_eq!(normalize_display_path("src/a.rs"), "src/a.rs");
        assert_eq!(
            normalize_display_path(r"\\?\C:/repo/a.rs"),
            "C:/repo/a.rs",
            "已经用 `/` 分隔的扩展前缀同样要剥"
        );
    }

    /// H3:根前缀大小写只在 Windows 上不敏感;段边界在任何平台都必须成立。
    #[test]
    fn strip_display_prefix_case_sensitivity_follows_platform() {
        if cfg!(windows) {
            assert_eq!(
                strip_display_prefix("C:/repo", "c:/REPO/src/a.rs"),
                Some("src/a.rs"),
                "Windows 上盘符/目录名大小写来自不同 API,必须大小写不敏感"
            );
            assert_eq!(
                strip_display_prefix("C:/repo", "C:/REPO2/a.rs"),
                None,
                "大小写不敏感不能牺牲段边界"
            );
        } else {
            assert_eq!(
                strip_display_prefix("C:/repo", "c:/repo/src/a.rs"),
                None,
                "其余平台保持大小写敏感"
            );
        }
    }

    /// H3:宿主给的 `\\?\` 绝对路径与大小写不同的根都必须能归一到工作区相对路径。
    #[cfg(windows)]
    #[test]
    fn normalize_path_accepts_verbatim_prefix_and_root_case() {
        let dir = tempfile::tempdir().expect("临时目录");
        let session = empty_session(dir.path());
        let root = session.root_display().to_string();
        assert_eq!(
            session
                .normalize_path(&format!(r"\\?\{}\src\a.rs", root))
                .as_deref(),
            Some("src/a.rs"),
            "`\\\\?\\` 前缀的绝对路径必须能进工作区"
        );
        assert_eq!(
            session
                .normalize_path(&format!(r"\\?\{}\src\a.rs", root.to_uppercase()))
                .as_deref(),
            Some("src/a.rs"),
            "大小写不同的根同样必须能进工作区"
        );
    }

    /// H1:失败必须记进 `failed_paths` 并把旧戳标 `racy`;半写必须记进 `unstable_paths`。
    #[test]
    fn commit_exposes_failed_and_unstable_paths() {
        let dir = tempfile::tempdir().expect("临时目录");
        fs::write(dir.path().join("a.rs"), "fn a\n").expect("写入源码");
        let mut session = empty_session(dir.path());
        let sync = session
            .synchronize(&BTreeSet::new(), false, false, None)
            .expect("首次同步");
        assert!(sync.failed_paths.is_empty());
        assert!(sync.unstable_paths.is_empty());

        let changes = session.commit(vec![(
            "a.rs".to_string(),
            ParseOutcome::Failed {
                warning: "注入的读取失败".to_string(),
                unstable: false,
            },
        )]);
        assert_eq!(
            changes.failed_paths.iter().cloned().collect::<Vec<_>>(),
            vec!["a.rs".to_string()]
        );
        assert_eq!(changes.stats(1, 0).failed, 1);
        assert!(
            session
                .cached_fragment("a.rs")
                .and_then(|cached| cached.stamp())
                .is_some_and(|stamp| stamp.racy),
            "失败必须把旧戳标 racy,绝不能当已稳定"
        );

        let previous = session
            .cached_fragment("a.rs")
            .and_then(|cached| cached.stamp())
            .cloned()
            .expect("旧戳");
        let changes = session.commit(vec![(
            "a.rs".to_string(),
            ParseOutcome::Reused {
                stamp: FileStamp {
                    racy: true,
                    ..previous
                },
                unstable: true,
            },
        )]);
        assert!(changes.unstable_paths.contains("a.rs"));
        assert!(changes.failed_paths.is_empty());
    }

    /// 每个文件产出 `<path>::f` 一个函数节点(带一条 `Contains` 边),用来构造
    /// "有旧分片可以被半写失败错误复用"的场景。
    struct OneSymbol;

    impl crate::extract::Extractor for OneSymbol {
        fn language(&self) -> Language {
            Language::Rust
        }

        fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
            let id = format!("{}::f", file.path);
            let mut fragment = FileFragment::default();
            fragment.nodes.push(Node {
                id: id.clone(),
                label: "f".into(),
                kind: NodeKind::Function,
                file: file.path.to_string(),
                line: 1,
                end_line: 1,
                signature: Some("fn f".into()),
                language: Some("rust".into()),
                doc: None,
                deprecated: false,
            });
            fragment.edges.push(Edge {
                src: format!("file:{}", file.path),
                dst: id,
                relation: Relation::Contains,
                confidence: Confidence::Extracted,
                file: None,
                line: 1,
                scope: Default::default(),
                provenance: Default::default(),
            });
            Ok(fragment)
        }
    }

    fn session_with_one_symbol_extractor(root: &Path) -> IncrementalSession {
        let mut extractors = ExtractorRegistry::new();
        extractors.register(Box::new(OneSymbol));
        IncrementalSession::new(
            root,
            IndexOptions {
                threads: 1,
                collect_cochange: false,
                ..IndexOptions::default()
            },
            Arc::new(extractors),
            Arc::new(ArtifactRegistry::new()),
            None,
        )
        .expect("会话")
    }

    /// 注入失败的制品解析器(R2-H3 的两类警告断言用)。
    struct FailingArtifact {
        panics: bool,
    }

    impl crate::extract::ArtifactExtractor for FailingArtifact {
        fn name(&self) -> &'static str {
            "failing-artifact"
        }

        fn detect_artifact(&self, path: &str) -> Option<ArtifactFileKind> {
            path.ends_with(".sql").then_some(ArtifactFileKind::Sql)
        }

        fn extract_artifact(&self, _path: &str, _source: &str) -> Result<FileFragment> {
            if self.panics {
                panic!("注入的制品解析器 panic");
            }
            Err(KartaError::InvalidGraph("注入的制品解析失败".into()))
        }

        fn enrich_source(
            &self,
            _file: &SourceFile<'_>,
            _existing: &FileFragment,
        ) -> Result<FileFragment> {
            Ok(FileFragment::default())
        }
    }

    fn failing_artifacts(panics: bool) -> ArtifactRegistry {
        let mut artifacts = ArtifactRegistry::new();
        artifacts.register(Box::new(FailingArtifact { panics }));
        artifacts
    }

    /// 人工构造一份"一致性读结论"(读取窗口的不稳无法在测试里稳定复现)。
    fn synthetic_read(source: &str, stable: bool) -> ConsistentSource {
        ConsistentSource {
            bytes: source.as_bytes().to_vec(),
            size: source.len() as u64,
            mtime_ms: now_ms(),
            mtime_subms_ns: 0,
            stable,
            racy: !stable,
            attempts: 1,
        }
    }

    /// R2-H3:`half_written_note` 的入参必须是 `stable`,不是反转后的 `unstable`。
    ///
    /// 反转会把排查引向错误方向:稳定读失败多一句"文件仍在写入",而真正的半写失败
    /// 反而缺了"本轮不回退旧分片"的关键提示。
    #[test]
    fn parse_failure_warnings_use_stable_polarity() {
        let stable = parse_failed("src/a.rs", "解析失败: boom", true);
        let half_written = parse_failed("src/a.rs", "解析失败: boom", false);
        match stable {
            ParseOutcome::Failed { warning, unstable } => {
                assert!(!unstable, "稳定读失败必须是 recover 允许的失败");
                assert!(
                    !warning.contains("仍在写入"),
                    "稳定读失败不该附带半写提示: {warning}"
                );
            }
            _ => panic!("必须是失败结果"),
        }
        match half_written {
            ParseOutcome::Failed { warning, unstable } => {
                assert!(unstable, "半写读失败必须标不稳(不回退旧分片)");
                assert!(
                    warning.contains("仍在写入") && warning.contains("不回退旧分片"),
                    "半写失败必须带与全量构建同一句提示: {warning}"
                );
            }
            _ => panic!("必须是失败结果"),
        }
    }

    /// R2-H3:稳定失败**不得**附带半写提示;半写失败必须附带,且制品 panic 分支同样如此。
    #[test]
    fn parse_read_reports_half_written_failure_without_recovery_hint_for_stable_reads() {
        let extractors = ExtractorRegistry::new();
        let artifacts = failing_artifacts(false);
        let read = |artifacts: &ArtifactRegistry, stable: bool| {
            parse_read(
                ParseRead {
                    relative: "db/schema.sql",
                    extractors: &extractors,
                    artifacts,
                    previous: None,
                    cancel: None,
                },
                synthetic_read("CREATE TABLE t (id INT);", stable),
            )
        };

        match read(&artifacts, true) {
            ParseOutcome::Failed { warning, unstable } => {
                assert!(!unstable, "稳定读失败允许回退旧分片");
                assert!(
                    warning.contains("制品解析失败") && !warning.contains("仍在写入"),
                    "稳定读失败不该有半写提示: {warning}"
                );
            }
            _ => panic!("必须是失败结果"),
        }
        match read(&artifacts, false) {
            ParseOutcome::Failed { warning, unstable } => {
                assert!(unstable, "半写读失败必须标不稳");
                assert!(
                    warning.contains("制品解析失败") && warning.contains("不回退旧分片"),
                    "半写失败必须带不回退提示: {warning}"
                );
            }
            _ => panic!("必须是失败结果"),
        }

        // 制品解析器 panic 分支(review 指出的遗漏调用点)同样按 `stable` 决定提示。
        let panicking = failing_artifacts(true);
        match read(&panicking, false) {
            ParseOutcome::Failed { warning, unstable } => {
                assert!(unstable);
                assert!(
                    warning.contains("panic,已隔离") && warning.contains("不回退旧分片"),
                    "半写 + 制品 panic 必须带不回退提示: {warning}"
                );
            }
            _ => panic!("必须是失败结果"),
        }
        match read(&panicking, true) {
            ParseOutcome::Failed { warning, unstable } => {
                assert!(!unstable);
                assert!(
                    warning.contains("panic,已隔离") && !warning.contains("仍在写入"),
                    "稳定读 + 制品 panic 不该有半写提示: {warning}"
                );
            }
            _ => panic!("必须是失败结果"),
        }
    }

    /// H1 残留:半写解析失败**不得**保留旧分片(与 `index.rs` 的 `recover = stable` 同口径)。
    ///
    /// 稳定读失败则相反:保留旧分片(解析器问题不该让已有符号凭空消失),旧戳标 `racy`。
    #[test]
    fn half_written_commit_drops_the_stale_fragment_and_stable_commit_keeps_it() {
        let dir = tempfile::tempdir().expect("临时目录");
        fs::write(dir.path().join("a.rs"), "fn a\n").expect("写入源码");
        let mut session = session_with_one_symbol_extractor(dir.path());
        let initial = session
            .synchronize(&BTreeSet::new(), false, false, None)
            .expect("首次同步");
        assert!(initial.graph.node("a.rs::f").is_some());

        // 半写读失败:更旧的分片必须丢弃,依赖方必须重链,戳必须标 racy 且不再可信。
        let changes = session.commit(vec![(
            "a.rs".to_string(),
            ParseOutcome::Failed {
                warning: "注入的半写解析失败".to_string(),
                unstable: true,
            },
        )]);
        assert!(changes.failed_paths.contains("a.rs"));
        assert!(changes.unstable_paths.contains("a.rs"));
        assert!(
            changes.changed.contains(&"a.rs".to_string()),
            "丢弃分片必须记成变更,否则依赖方不会重链"
        );
        let cached = session
            .cached_fragment("a.rs")
            .expect("文件节点仍需分片条目");
        assert!(
            cached.fragment().nodes.is_empty(),
            "半写失败绝不能复用更旧的分片"
        );
        assert_eq!(cached.symbol_count(), 0);
        assert!(cached.refs().is_empty());
        let stamp = cached.stamp().expect("旧戳");
        assert!(stamp.racy, "半写失败必须标 racy");
        assert!(
            stamp.hash.is_empty(),
            "旧戳的内容哈希必须清掉,否则下一轮会把空分片当'内容没变'复用"
        );

        // 下一轮:宿主按 `failed_paths` 回推脏路径 → 哈希不可信 → 强制重读重解析。
        let recovered = session
            .synchronize(&BTreeSet::from(["a.rs".to_string()]), false, false, None)
            .expect("恢复同步");
        assert!(recovered.graph.node("a.rs::f").is_some(), "符号必须回来");

        // 稳定读失败:保留旧分片,只把旧戳标 racy。
        let changes = session.commit(vec![(
            "a.rs".to_string(),
            ParseOutcome::Failed {
                warning: "注入的稳定解析失败".to_string(),
                unstable: false,
            },
        )]);
        assert!(changes.failed_paths.contains("a.rs"));
        assert!(changes.unstable_paths.is_empty());
        assert!(changes.changed.is_empty(), "稳定失败保留旧分片,不算变更");
        let cached = session.cached_fragment("a.rs").expect("旧分片");
        assert!(
            !cached.fragment().nodes.is_empty(),
            "稳定失败必须保留旧分片"
        );
        assert!(
            cached.stamp().is_some_and(|stamp| stamp.racy),
            "稳定失败同样必须标 racy"
        );
    }

    /// 模拟"清单内容读不了"(权限拒绝/独占锁),返回的守卫析构即恢复。
    #[cfg(unix)]
    struct ReadDenial(PathBuf);

    #[cfg(unix)]
    impl Drop for ReadDenial {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o644));
        }
    }

    #[cfg(unix)]
    fn deny_content_read(path: &Path) -> Option<ReadDenial> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).ok()?;
        // root 或忽略权限的文件系统上读仍会成功:此时构造不出该场景。
        if fs::read(path).is_ok() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
            return None;
        }
        Some(ReadDenial(path.to_path_buf()))
    }

    #[cfg(windows)]
    type ReadDenial = fs::File;

    /// Windows 上用 `share_mode(0)` 独占句柄:元数据仍可读(`GetFileAttributesEx`),
    /// 内容读取被拒绝(`ERROR_SHARING_VIOLATION`)。
    #[cfg(windows)]
    fn deny_content_read(path: &Path) -> Option<ReadDenial> {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .ok()
    }

    #[cfg(not(any(unix, windows)))]
    type ReadDenial = ();

    #[cfg(not(any(unix, windows)))]
    fn deny_content_read(_path: &Path) -> Option<ReadDenial> {
        None
    }

    /// 把文件的 `mtime` 拨回 `seconds` 秒前(制造"元数据变了,必须重读内容"的触发条件)。
    fn age_file(path: &Path, seconds: u64) {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("打开文件");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds);
        file.set_modified(old).expect("设置 mtime");
    }

    /// H1 残留:清单读取失败绝不静默复用旧戳——标 `racy`、进 `failed_paths`、下一轮重试。
    #[test]
    fn manifest_read_failure_marks_racy_and_reports_the_path() {
        let dir = tempfile::tempdir().expect("临时目录");
        fs::create_dir_all(dir.path().join("src")).expect("创建目录");
        fs::write(dir.path().join("src/a.rs"), "fn a\n").expect("写入源码");
        let manifest = "Cargo.toml";
        let body = "[package]\nname = \"demo\"\n";
        fs::write(dir.path().join(manifest), body).expect("写入清单");
        let mut session = empty_session(dir.path());
        let initial = session
            .synchronize(&BTreeSet::new(), false, false, None)
            .expect("首次同步");
        assert_eq!(
            initial
                .manifest
                .manifests
                .get(manifest)
                .map(|stamp| stamp.hash.clone()),
            Some(content_hash(body.as_bytes())),
            "首次同步必须采到清单内容戳"
        );
        // 清单一被改写就必须重读内容(这里改 `mtime` 代替写内容:下一步要把文件锁住)。
        age_file(&dir.path().join(manifest), 120);

        let Some(_denial) = deny_content_read(&dir.path().join(manifest)) else {
            eprintln!("跳过:当前环境无法构造'元数据可读但内容读不了'的清单");
            return;
        };
        let sync = session
            .synchronize(&BTreeSet::new(), false, false, None)
            .expect("清单读取失败不该让同步整体失败");
        assert_eq!(
            sync.fallback, None,
            "清单读不到不是'内容变了',不该放大成整仓全链"
        );
        assert_eq!(
            sync.generation, initial.generation,
            "只标 racy 不换图:代数不动"
        );
        assert_eq!(
            sync.failed_paths,
            vec![manifest.to_string()],
            "清单读取失败必须回传宿主(不能静默当'内容没变')"
        );
        assert!(
            sync.manifest
                .warnings
                .iter()
                .any(|warning| warning.contains(manifest) && warning.contains("读取失败")),
            "失败原因必须可见: {:?}",
            sync.manifest.warnings
        );
        assert!(
            sync.manifest
                .manifests
                .get(manifest)
                .is_some_and(|stamp| stamp.racy),
            "旧戳必须标 racy,下一轮才会强制重读"
        );

        drop(_denial);
        let retried = session
            .synchronize(&BTreeSet::new(), false, false, None)
            .expect("恢复后的重试");
        assert!(
            retried.failed_paths.is_empty(),
            "清单恢复可读后失败必须清掉: {:?}",
            retried.failed_paths
        );
        assert_eq!(
            retried
                .manifest
                .manifests
                .get(manifest)
                .map(|stamp| stamp.hash.clone()),
            Some(content_hash(body.as_bytes())),
            "重试成功后内容戳必须是真的"
        );
        assert_eq!(
            retried.generation, initial.generation,
            "清单戳复核成功同样不该换图"
        );
    }

    /// H3:清单被换成符号链接时绝不跟随(否则会读工作区外内容并当成自己的清单)。
    #[test]
    fn manifest_symlink_is_not_followed_when_collecting_stamps() {
        let outside = tempfile::tempdir().expect("外部目录");
        let outside_body = "[package]\nname = \"outside\"\n";
        fs::write(outside.path().join("Cargo.toml"), outside_body).expect("外部清单");
        let dir = tempfile::tempdir().expect("临时目录");
        fs::create_dir_all(dir.path().join("src")).expect("创建目录");
        fs::write(dir.path().join("src/a.rs"), "fn a\n").expect("写入源码");
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"inside\"\n",
        )
        .expect("写入清单");
        let mut session = empty_session(dir.path());
        let initial = session
            .synchronize(&BTreeSet::new(), false, false, None)
            .expect("首次同步");
        assert!(initial.manifest.manifests.contains_key("Cargo.toml"));

        fs::remove_file(dir.path().join("Cargo.toml")).expect("删除清单");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(
            outside.path().join("Cargo.toml"),
            dir.path().join("Cargo.toml"),
        )
        .is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(
            outside.path().join("Cargo.toml"),
            dir.path().join("Cargo.toml"),
        )
        .is_ok();
        if !linked {
            eprintln!("跳过:当前环境无法创建文件符号链接");
            return;
        }
        let sync = session
            .synchronize(&BTreeSet::new(), false, false, None)
            .expect("清单符号链接");
        assert_eq!(
            sync.fallback,
            Some(SessionFallback::StructuralChange),
            "清单变成符号链接是结构变化(全量扫描不再认它)"
        );
        assert!(
            !sync
                .manifest
                .manifests
                .values()
                .any(|stamp| stamp.hash == content_hash(outside_body.as_bytes())),
            "绝不能把工作区外的链接目标读成清单内容"
        );
        assert!(
            !sync.manifest.manifests.contains_key("Cargo.toml"),
            "符号链接不是清单,不该留在清单戳里"
        );
    }

    /// H3:0 字节文件命中元数据快捷(不再为"确认还是空的"读盘)。
    ///
    /// 用 Windows 独占句柄构造"读必定失败":命中快捷即证明没有读盘。
    #[cfg(windows)]
    #[test]
    fn zero_byte_file_takes_the_metadata_shortcut() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().expect("临时目录");
        let path = dir.path().join("empty.rs");
        fs::write(&path, "").expect("写入空文件");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("打开文件")
            .set_modified(old)
            .expect("设置 mtime");
        let duration = fs::metadata(&path)
            .expect("元数据")
            .modified()
            .expect("mtime")
            .duration_since(UNIX_EPOCH)
            .expect("时间");
        let mut stamp = FileStamp::new(0, duration.as_millis() as u64, content_hash(b""), 0);
        stamp.mtime_subms_ns = duration.subsec_nanos() % 1_000_000;
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .expect("独占打开");
        let registry = ExtractorRegistry::new();
        let artifacts = ArtifactRegistry::new();
        let outcome = parse_one(ParseRequest {
            root: dir.path(),
            relative: "empty.rs",
            extractors: &registry,
            artifacts: &artifacts,
            previous: Some(&stamp),
            sync_started_ms: now_ms(),
            cancel: None,
            force_content: false,
            max_file_bytes: 1024,
        });
        assert!(
            matches!(
                outcome,
                ParseOutcome::Reused {
                    unstable: false,
                    ..
                }
            ),
            "0 字节文件必须走元数据快捷(读盘会因独占锁失败)"
        );
    }
}
