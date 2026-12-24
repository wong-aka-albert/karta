//! 文件发现、索引构建与索引清单。
//!
//! 本文件包含:
//! - [`IndexOptions`] —文件上限、大小上限、语言过滤、忽略规则;
//! - [`FileStamp`]/[`IndexManifest`] —逐文件戳(size + mtime + 亚毫秒余数 + 内容戳 + 竞态标记)与索引清单;
//! - [`ConsistentSource`]/[`read_source_consistent`] —读前/读后元数据核验的一致性源码读;
//! - [`IndexCache`]/[`IndexStats`]/[`IndexResult`] —增量重建的输入、统计与输出;
//! - [`ScanOutcome`]/[`scan_files`] —遵守 `.gitignore` 的代码文件发现(含制品白名单);
//! - [`build_index`]/[`build_index_cached`](以及 `*_with_artifacts`)— 发现 →
//!   分片(可复用)→ 合并 → 链接成图;
//! - [`IndexState`]/[`IndexStatus`] —给 MCP `status` 工具用的索引状态。
//!
//! 构建分两段:先把所有文件节点的分片收齐(解析器只有单文件视野),再合并成图并
//! 交给 [`crate::link`] 把跨文件引用落成 `INFERRED` 边。任何悬空边在入图前丢弃并
//! 计数,不把带病图交给查询层。
//!
//! 非 AST 制品(`.sql`/`.proto`/`.prisma`/OpenAPI JSON)走 [`crate::extract::ArtifactExtractor`]:
//! 独立制品文件直接产出分片;普通源码文件先跑主语言 AST,再串行跑 `enrich_source`
//! 把契约/读写分片追加合并。两条路都落在同一个 `FileFragment` 上,因此 `FileStamp`
//! 增量复用逻辑无需特殊分支。
//!
//! 增量:未变文件的节点/边/未解析引用从上一次的图文件里原样复用,变了才重新解析;
//! 链接阶段始终全量重跑,避免"新增同名符号让旧边变成多义"这类陈旧结果。
//!
//! 新鲜度纪律(对抗 AI 高频连改):粗时钟会让同一滴答内的等字节原地覆写不改变
//! `(size, mtime)`,所以只比元数据会永久漏检。清单里 `racy` 置位或 `mtime` 距本轮同步
//! 起点不足 [`crate::manifest::RACY_WINDOW_MS`] 的条目一律读盘比对内容哈希;读盘经
//! [`read_source_consistent`] 做读前/读后元数据核验,看见写入中的半成品时宁可本轮少符号、
//! 标 `racy` 等下次收敛,也绝不退回更旧的缓存。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use std::collections::BTreeSet;

use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::extract::{
    ArtifactExtractor, ArtifactFileKind, ArtifactRegistry, ExtractorRegistry, FileFragment,
    Language, ManifestFileKind, ModuleResolution, Mount, SourceFile, UNRESOLVED_ENDPOINT_SIGNATURE,
    UnresolvedRef, merge_fragment,
};
use crate::link::link_into_detailed;
use crate::store::{GraphFile, SCHEMA_VERSION};
use karta_model::error::{KartaError, Result};
use karta_model::graph::{Confidence, Edge, Graph, Node, NodeKind, Provenance, Relation};
use karta_model::hierarchy::{HierarchyModel, ManifestModel};
use karta_model::io_util::{display_path, is_transient_io, now_ms};

pub use crate::manifest::{
    EXTRACTOR_VERSION, FileStamp, IndexManifest, IndexState, IndexStats, IndexStatus,
    LanguageCoverage, LinkSummary, StaleReport,
};

/// 宿主提供的静态清单解析器；核心只消费其纯数据输出，不反向依赖制品 crate。
pub trait ManifestProvider: Send + Sync {
    /// 稳定名称，参与增量缓存口径。
    fn name(&self) -> &'static str;
    /// 读取本轮扫描出的白名单清单并返回内部包与依赖。
    fn load(&self, root: &Path, manifests: &[PathBuf]) -> Result<ManifestModel>;

    /// 在索引期解析 TS/Go/C++ 等原始模块说明符；默认不处理。
    fn resolve_modules(
        &self,
        _root: &Path,
        _manifests: &[PathBuf],
        _source_files: &[PathBuf],
        _imports: &[UnresolvedRef],
    ) -> Result<Vec<ModuleResolution>> {
        Ok(Vec::new())
    }
}

/// 索引选项。
#[derive(Debug, Clone)]
pub struct IndexOptions {
    /// 最多发现的文件数。
    pub max_files: usize,
    /// 单文件读取上限(字节);超过只记警告,不解析。
    pub max_file_bytes: u64,
    /// 参与索引的语言。
    pub languages: Vec<Language>,
    /// 是否遵守 `.gitignore`/`.git/info/exclude`。
    pub respect_gitignore: bool,
    /// 额外排除的目录名(按目录名精确匹配,任意层级)。
    pub excluded_dirs: Vec<String>,
    /// 额外排除的路径模式(gitignore 语法,相对工作区根)。
    ///
    /// 与 [`IndexOptions::excluded_dirs`] 的分工:目录名适合 `node_modules` 这种
    /// "任何层级都该剪"的;模式适合 `docs/theme/*.js`、`**/*.min.js` 这种按位置/后缀
    /// 排除的。
    pub exclude_patterns: Vec<String>,
    /// 要求保留的目录(目录名或相对路径)。
    ///
    /// 命中的目录**不**按 [`IndexOptions::excluded_dirs`] 剪枝:源码目录恰好叫
    /// `build`/`dist`/`vendor` 时用它救回来。
    pub include_dirs: Vec<String>,
    /// 是否读取 `<root>/.kartaignore`(存在才生效,gitignore 语法)。
    pub use_ignore_file: bool,
    /// 是否额外采集 Git 共变；默认关闭，避免纯内存/嵌入式构建启动外部进程。
    pub collect_cochange: bool,
    /// Git 共变采集窗口天数；采集时限制在 1..=540。
    pub git_window_days: u32,
    /// 并行解析的线程数;0 = 按 CPU 数自动,1 = 串行。
    pub threads: usize,
    /// 取消信号;置位后本轮构建返回 [`KartaError::Cancelled`]。
    pub cancel: Option<CancelToken>,
}

/// 取消信号:置位后本轮构建放弃,调用方保留旧图。
///
/// 只在文件边界检查(解析前),不会打断正在跑的解析;取消的代价最多是"当前文件
/// 白解析一次"。构建被取消时不写任何文件。
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CancelToken {
    /// 新建未置位的信号。
    pub fn new() -> Self {
        Self::default()
    }

    /// 置位(可从任意线程调用)。
    pub fn cancel(&self) {
        self.flag.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// 是否已置位。
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self {
            max_files: 20_000,
            max_file_bytes: 1_048_576,
            languages: vec![
                Language::Rust,
                Language::TypeScript,
                Language::JavaScript,
                Language::Python,
                Language::Go,
                Language::Cpp,
                Language::Java,
                // 认得出是代码、但还没有解析器的文件也要进图(只产文件节点),
                // 否则 `status.coverage` 里连"这个仓库有 3500 个 PHP 文件"都看不到。
                Language::Other,
            ],
            threads: 0,
            cancel: None,
            respect_gitignore: true,
            excluded_dirs: vec![
                ".git".into(),
                ".karta".into(),
                ".venv".into(),
                "target".into(),
                "node_modules".into(),
                "dist".into(),
                "build".into(),
                "vendor".into(),
            ],
            exclude_patterns: Vec::new(),
            include_dirs: Vec::new(),
            use_ignore_file: true,
            collect_cochange: false,
            git_window_days: karta_model::cochange::DEFAULT_COCHANGE_WINDOW_DAYS,
        }
    }
}

/// 增量重建的输入:上一次落盘的图与清单。
#[derive(Debug, Clone, Default)]
pub struct IndexCache {
    /// 上一次的图文件(含节点/边/未解析引用)。
    pub graph: Option<GraphFile>,
    /// 上一次的清单。
    pub manifest: Option<IndexManifest>,
    /// 加载缓存时的非致命问题(缓存损坏会被忽略并全量重建)。
    pub warnings: Vec<String>,
}

impl IndexCache {
    /// 从磁盘读上一次的图与清单;缺失或损坏都退化成"没有缓存"。
    ///
    /// 缓存坏了不该阻断索引:重建是全量且原子的,真正的查询期错误由图加载负责报。
    pub fn load(graph_path: &Path, manifest_path: &Path) -> Self {
        let mut warnings = Vec::new();
        let graph = match GraphFile::load(graph_path) {
            Ok(graph) => Some(graph),
            Err(error) => {
                if !is_missing(&error) {
                    warnings.push(format!("忽略上次的图文件: {error}"));
                }
                None
            }
        };
        let manifest = match IndexManifest::load(manifest_path) {
            Ok(manifest) => Some(manifest),
            Err(error) => {
                if !is_missing(&error) {
                    warnings.push(format!("忽略上次的清单: {error}"));
                }
                None
            }
        };
        Self {
            graph,
            manifest,
            warnings,
        }
    }
}

/// 文件不存在(首次索引)不算缓存问题。
fn is_missing(error: &KartaError) -> bool {
    match error {
        KartaError::NotFound(_) => true,
        KartaError::Io(error) => error.kind() == std::io::ErrorKind::NotFound,
        _ => false,
    }
}

/// 一次构建的产物。
#[derive(Debug, Clone)]
pub struct IndexResult {
    /// 合并后的图。
    pub graph: Graph,
    /// 新清单。
    pub manifest: IndexManifest,
    /// 本次参与链接的**全部**引用(链接输入;调用方应随图一起落盘)。
    pub unresolved: Vec<UnresolvedRef>,
    /// 链接阶段**没能落成边**的引用(盲区真值;调用方应随图一起落盘)。
    pub dropped: Vec<UnresolvedRef>,
}

/// 文件发现结果。
#[derive(Debug, Default, Clone)]
pub struct ScanOutcome {
    /// 命中的代码文件(排序稳定)。
    pub files: Vec<PathBuf>,
    /// 单独发现的工程清单，不进入通用代码/JSON 制品解析管线。
    pub manifests: Vec<PathBuf>,
    /// 被跳过的文件/目录及原因。
    pub skipped: Vec<String>,
    /// 按排除规则整目录剪掉的目录(排序稳定,以 `/` 结尾)。
    ///
    /// 存在的意义是"可追溯":目录名排除表是硬编码的,源码目录恰好叫 `build`
    /// 就会被整棵剪掉。不列出来的话,`status` 上看不出任何异常(索引"成功"、
    /// 覆盖度还是 100%),只有和 `git ls-files` 对数时才会发现少了文件。
    pub pruned_dirs: Vec<String>,
    /// 被排除模式忽略的单个文件数(目录级剪枝不计入这里)。
    pub excluded_files: usize,
    /// 按证据保留下来的目录(原本会被目录名规则剪掉)。
    pub kept_dirs: Vec<String>,
    /// 被隐藏项或 `.gitignore` 跳过、但因为被 git 跟踪而救回来的文件数。
    pub restored_files: usize,
    /// 是否因为 `max_files` 截断。
    pub truncated: bool,
}

/// 发现代码文件。
///
/// 遍历口径:
/// - 遵循 `.gitignore`/`.git/info/exclude`(可关);
/// - 跳过隐藏文件、符号链接、[`IndexOptions::excluded_dirs`];
/// - 只保留能识别语言且在 `options.languages` 里的文件;
/// - 按工作区相对路径排序,保证确定性。
pub fn scan_files(root: &Path, options: &IndexOptions) -> Result<ScanOutcome> {
    let root = fs::canonicalize(root).map_err(|error| KartaError::Index {
        path: root.to_path_buf(),
        message: format!("无法解析工作区根: {error}"),
    })?;
    if !root.is_dir() {
        return Err(KartaError::Index {
            path: root,
            message: "工作区根不是目录".into(),
        });
    }

    let excluded = options.excluded_dirs.clone();
    let include_dirs = options.include_dirs.clone();
    let prune_root = root.clone();
    // filter_entry 要求 `Fn`,所以用锁记录被剪掉的目录(遍历本身是单线程的)。
    let pruned_dirs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let pruned_writer = Arc::clone(&pruned_dirs);

    // 排除模式:`--exclude` 与 `<root>/.kartaignore` 合成一个 gitignore 匹配器。
    let (ignore_matcher, ignore_warnings) = build_ignore_matcher(&root, options)?;
    // 一次 `git ls-files`:门控与 gitignore 的 tracked 豁免都用它。
    // `--no-gitignore` 时忽略规则本来就关着,豁免无事可做,省掉这次调用。
    let tracked_files: Option<Vec<String>> = if options.respect_gitignore {
        git_tracked_files(&root)
    } else {
        None
    };
    let tracked_dirs: Arc<Option<HashSet<String>>> =
        Arc::new(tracked_files.as_deref().map(directories_of));
    let kept_dirs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let kept_writer = Arc::clone(&kept_dirs);

    let mut builder = WalkBuilder::new(&root);
    builder
        .hidden(true)
        .follow_links(false)
        .git_ignore(options.respect_gitignore)
        .git_global(options.respect_gitignore)
        .git_exclude(options.respect_gitignore)
        .parents(options.respect_gitignore)
        .filter_entry({
            let include_dirs = include_dirs.clone();
            let ignore_matcher = ignore_matcher.clone();
            move |entry| {
                if !entry
                    .file_type()
                    .is_some_and(|file_type| file_type.is_dir())
                {
                    return true;
                }
                let name = entry.file_name().to_string_lossy();
                let relative = relative_path(&prune_root, entry.path()).unwrap_or_default();
                // include 优先:用户明确要求保留的目录不做任何默认剪枝。
                if is_included(&relative, &name, &include_dirs) {
                    return true;
                }
                let by_name = excluded.iter().any(|excluded| excluded == name.as_ref());
                let by_pattern = ignore_matcher
                    .as_ref()
                    .is_some_and(|matcher| matcher.matched(entry.path(), true).is_ignore());
                if !by_name && !by_pattern {
                    return true;
                }
                // 用户显式排除(`--exclude` / `.kartaignore`)优先于证据门控:
                // 意图明确时不再看证据,否则用户写了 `--exclude dist/` 也会被
                // "dist 里有 git 跟踪的文件"这条启发式救回来。
                if by_name && !by_pattern && GATED_DIRS.contains(&name.as_ref()) {
                    let (prune, _reason) =
                        gated_decision(entry.path(), &relative, tracked_dirs.as_ref().as_ref());
                    if !prune {
                        if let Ok(mut list) = kept_writer.lock() {
                            list.push(format!("{relative}/"));
                        }
                        return true;
                    }
                }
                if let Ok(mut list) = pruned_writer.lock() {
                    list.push(format!("{relative}/"));
                }
                false
            }
        });

    let mut outcome = ScanOutcome::default();
    for result in builder.build() {
        let Ok(entry) = result else {
            outcome.skipped.push("遍历错误(已跳过)".into());
            continue;
        };
        if !entry
            .file_type()
            .is_some_and(|file_type| file_type.is_file())
        {
            continue;
        }
        let path = entry.path();
        let Ok(relative) = relative_path(&root, path) else {
            outcome
                .skipped
                .push(format!("路径不在根内: {}", display_path(path)));
            continue;
        };
        // 文件级排除模式(`**/*.min.js`、`docs/theme/*.js`)只在这里生效:
        // 目录级的模式在 filter_entry 里已经剪掉了。
        if ignore_matcher
            .as_ref()
            .is_some_and(|matcher| matcher.matched(path, false).is_ignore())
        {
            outcome.excluded_files += 1;
            continue;
        }
        // 清单与代码/制品是三条独立发现通道，通用 JSON 白名单绝不互相放开。
        let is_manifest = ManifestFileKind::from_path(&relative).is_some();
        // 制品文件(.sql/.proto/.prisma/OpenAPI JSON)是独立发现类,由
        // `ArtifactExtractor` 处理;普通代码仍按语言过滤。
        if !is_manifest && !is_indexable(&relative, &options.languages) {
            continue;
        }
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                outcome
                    .skipped
                    .push(format!("{relative}: 无法读取元数据: {error}"));
                continue;
            }
        };
        if metadata.len() > options.max_file_bytes {
            outcome.skipped.push(format!(
                "{relative}: 超过单文件上限 {} 字节",
                options.max_file_bytes
            ));
            continue;
        }
        if !is_manifest && outcome.files.len() >= options.max_files {
            outcome.truncated = true;
            break;
        }
        if is_manifest {
            outcome.manifests.push(path.to_path_buf());
        } else {
            outcome.files.push(path.to_path_buf());
        }
    }
    let mut pruned: Vec<String> = pruned_dirs
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    pruned.sort();
    pruned.dedup();
    outcome.pruned_dirs = pruned;
    let mut kept: Vec<String> = kept_dirs
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    kept.sort();
    kept.dedup();
    outcome.kept_dirs = kept;
    outcome.skipped.extend(ignore_warnings);

    // gitignore 的 tracked 豁免:被 `.gitignore` 忽略、但确实被 git 跟踪的文件
    // 仍是真源码(典型:`.gitignore` 里写了 `*.gen.go` 又把生成物提交了,或者
    // 手滑把源码目录写进了忽略规则)。遍历阶段这些文件根本不会被产出,所以要在
    // 这里按 tracked 列表逐个补回来——只补真正是代码、没被用户显式排除的那些。
    if let Some(tracked) = &tracked_files {
        let mut restored = 0usize;
        let mut seen: HashSet<PathBuf> = outcome.files.iter().cloned().collect();
        for relative in tracked {
            let path = root.join(relative);
            if !path.is_file() {
                continue;
            }
            // 优先级:`--include` > 用户排除 > 豁免。
            // 必须用 `matched_path_or_any_parents`:目录模式(`src/gen/`)只匹配
            // 目录本身,不做父目录推导的话,它下面的文件会被误判成"没被排除"。
            if !path_is_included(relative, &include_dirs)
                && ignore_matcher.as_ref().is_some_and(|matcher| {
                    matcher
                        .matched_path_or_any_parents(&path, false)
                        .is_ignore()
                })
            {
                continue;
            }
            // 默认排除表(以及它的门控)同样优先:node_modules/target 里被跟踪的
            // 文件不该因为"被跟踪"就全捞回来。
            if pruned_below(relative, &outcome.pruned_dirs) {
                continue;
            }
            if !is_indexable(relative, &options.languages) {
                continue;
            }
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if metadata.len() > options.max_file_bytes {
                continue;
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            outcome.files.push(path);
            restored += 1;
        }
        outcome.restored_files = restored;
    }

    outcome.files.sort_by(|left, right| {
        let left = relative_path(&root, left).unwrap_or_default();
        let right = relative_path(&root, right).unwrap_or_default();
        left.cmp(&right)
    });
    outcome.manifests.sort_by(|left, right| {
        let left = relative_path(&root, left).unwrap_or_default();
        let right = relative_path(&root, right).unwrap_or_default();
        left.cmp(&right)
    });
    Ok(outcome)
}

/// 文件是否参与索引:代码语言(受 [`IndexOptions::languages`] 过滤)或白名单制品文件。
///
/// 制品文件(`.sql`/`.proto`/`.prisma`/OpenAPI JSON)是独立发现类,不受 `languages`
/// 过滤:它们的识别完全靠扩展名与文件名白名单(见
/// [`crate::extract::ArtifactFileKind::from_path`]),**绝不**盲扫通用 `.json`。
fn is_indexable(relative: &str, languages: &[Language]) -> bool {
    if ArtifactFileKind::from_path(relative).is_some() {
        return true;
    }
    match Language::from_path(relative) {
        Some(language) => languages.contains(&language),
        // 认得是代码但没有解析器:仍然进图(只有文件节点),这样覆盖度能如实报告。
        None => languages.contains(&Language::Other) && Language::code_tag(relative).is_some(),
    }
}

/// 构建索引(全量):文件节点 + 每个有解析器的语言分片。
///
/// 返回图与清单;非致命问题写进 `manifest.warnings`,不会中断整个索引。
pub fn build_index(
    root: &Path,
    options: &IndexOptions,
    registry: &ExtractorRegistry,
) -> Result<(Graph, IndexManifest)> {
    build_index_cached(root, options, registry, &IndexCache::default())
        .map(|result| (result.graph, result.manifest))
}

/// 构建索引(全量),并接入非 AST 制品解析器。
pub fn build_index_with_artifacts(
    root: &Path,
    options: &IndexOptions,
    registry: &ExtractorRegistry,
    artifacts: &ArtifactRegistry,
) -> Result<(Graph, IndexManifest)> {
    build_index_cached_with_artifacts(root, options, registry, artifacts, &IndexCache::default())
        .map(|result| (result.graph, result.manifest))
}

/// 构建索引,允许复用上一次的分片(不接入制品解析器)。
///
/// 复用条件(任一不满足就全量重建,不做半信半疑的增量):
/// - 清单的 `extractor`(语言集)、`extractor_version`、`root` 与本次一致;
/// - 图文件 `root` 与本次一致;
/// - 工程清单(`Cargo.toml`/`package.json`/`tsconfig.json`/`go.mod`/`compile_commands.json` 等)
///   没有新增、删除或内容变更(允许仅 `mtime` 抖动);
/// - 单文件戳可信(未标 `racy`、`mtime` 已离开 25 ms 竞态窗)且 `size`+`mtime`+亚毫秒余数未变,
///   或读盘后内容戳一致(mtime 抖动/回拨)。
///
/// 未变文件的节点/边/未解析引用直接复用;变了或新出现的文件重新解析。**链接阶段
/// 每次都全量重跑**:新增一个同名符号可能让旧 `INFERRED` 边变成多义,必须重算。
///
/// 单文件解析失败(含 panic)不中断整次构建:有旧分片就保留旧分片,并且**不写新戳**,
/// 下次构建会重试。
pub fn build_index_cached(
    root: &Path,
    options: &IndexOptions,
    registry: &ExtractorRegistry,
    cache: &IndexCache,
) -> Result<IndexResult> {
    let artifacts = ArtifactRegistry::new();
    build_index_cached_with_artifacts(root, options, registry, &artifacts, cache)
}

/// 构建索引,允许复用上一次的分片,并接入非 AST 制品解析器。
///
/// 制品解析器集合参与增量口径:注册的名字进清单 `extractor` 字段,换了解析器就
/// 强制全量重建(否则旧分片会带着上一版契约边赖在图里)。
pub fn build_index_cached_with_artifacts(
    root: &Path,
    options: &IndexOptions,
    registry: &ExtractorRegistry,
    artifacts: &ArtifactRegistry,
    cache: &IndexCache,
) -> Result<IndexResult> {
    build_index_cached_with_artifacts_and_manifests(root, options, registry, artifacts, None, cache)
}

/// 构建索引，并通过宿主注入的静态清单提供器装配包层级与 `ManifestDep`。
pub fn build_index_cached_with_artifacts_and_manifests(
    root: &Path,
    options: &IndexOptions,
    registry: &ExtractorRegistry,
    artifacts: &ArtifactRegistry,
    manifest_provider: Option<&dyn ManifestProvider>,
    cache: &IndexCache,
) -> Result<IndexResult> {
    // 本轮同步起点：竞态窗的参照时刻，必须尽量早取（含扫描耗时更保守）。
    let sync_started_ms = now_ms();
    let root = fs::canonicalize(root).map_err(|error| KartaError::Index {
        path: root.to_path_buf(),
        message: format!("无法解析工作区根: {error}"),
    })?;
    let scan = scan_files(&root, options)?;
    let mut manifest_model = match manifest_provider {
        Some(provider) => provider.load(&root, &scan.manifests)?,
        None => ManifestModel::default(),
    };
    manifest_model.normalize();
    // 增量口径:语言解析器 + 制品解析器名字一起进清单,任一变化都强制全量重建。
    // 没有制品解析器时字符串与旧版本完全一致,旧缓存仍可复用。
    let mut extractor_names: Vec<String> = registry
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
    if let Some(provider) = manifest_provider {
        extractor_names.push(format!("manifest:{}", provider.name()));
    }
    let extractor_names = if extractor_names.is_empty() {
        "none".to_string()
    } else {
        extractor_names.join(",")
    };
    let mut manifest = IndexManifest::new(&root, extractor_names.clone());
    let (manifest_stamps, manifests_unchanged, manifest_stamp_warnings) = collect_manifest_stamps(
        &root,
        &scan.manifests,
        cache.manifest.as_ref().map(|old| &old.manifests),
        sync_started_ms,
    )?;
    manifest.manifests = manifest_stamps;
    manifest.warnings.extend(manifest_stamp_warnings);
    manifest
        .warnings
        .extend(manifest_model.warnings.iter().cloned());
    manifest.warnings.extend(cache.warnings.iter().cloned());
    manifest.warnings.extend(scan.skipped.iter().cloned());
    manifest.pruned_dirs = scan.pruned_dirs.clone();
    manifest.kept_dirs = scan.kept_dirs.clone();
    manifest.excluded_files = scan.excluded_files;
    manifest.restored_files = scan.restored_files;
    if scan.restored_files > 0 {
        manifest.warnings.push(format!(
            "{} 个文件被 .gitignore 忽略但仍被 git 跟踪,已按跟踪状态收录",
            scan.restored_files
        ));
    }
    if scan.excluded_files > 0 {
        manifest
            .warnings
            .push(format!("排除模式忽略了 {} 个文件", scan.excluded_files));
    }
    if !scan.kept_dirs.is_empty() {
        manifest.warnings.push(format!(
            "按证据保留了 {} 个本来会被目录名规则剪掉的目录(见 kept_dirs)",
            scan.kept_dirs.len()
        ));
    }
    if !scan.pruned_dirs.is_empty() {
        manifest.warnings.push(format!(
            "按排除规则整目录跳过了 {} 个目录(见 pruned_dirs;源码目录被误剪可用 include_dirs 加回来)",
            scan.pruned_dirs.len()
        ));
    }
    if scan.truncated {
        manifest
            .warnings
            .push(format!("文件数超过上限 {},索引已截断", options.max_files));
    }

    // 旧状态只有在口径、schema 与工程清单内容均完全一致时才可复用。
    let reuse = manifests_unchanged
        && cache.manifest.as_ref().is_some_and(|old| {
            old.extractor == extractor_names
                && old.extractor_version == EXTRACTOR_VERSION
                && old.root == manifest.root
                && cache.graph.as_ref().is_some_and(|graph| {
                    graph.root == manifest.root && graph.schema == SCHEMA_VERSION
                })
        });
    let old_graph = cache.graph.as_ref().filter(|_| reuse);
    let old_stamps = cache
        .manifest
        .as_ref()
        .filter(|_| reuse)
        .map(|old| &old.files);

    // 逐文件:读 + 解析(可并行)。结果按文件顺序合并,输出与线程数无关。
    let mut files: Vec<String> = Vec::new();
    for path in &scan.files {
        files.push(relative_path(&root, path)?);
    }
    let mut manifest_files = Vec::new();
    for path in &scan.manifests {
        manifest_files.push(relative_path(&root, path)?);
    }
    let processed = process_files(
        &scan.files,
        &files,
        registry,
        artifacts,
        old_stamps,
        sync_started_ms,
        options,
    );
    if processed.cancelled() {
        // 取消即放弃本轮:不写盘,调用方保留旧图。
        return Err(KartaError::Cancelled);
    }
    manifest.warnings.extend(processed.warnings);

    let mut stats = IndexStats::default();
    let mut reused: HashSet<String> = HashSet::new();
    let mut fragments: Vec<(String, FileFragment)> = Vec::new();
    let mut coverage: BTreeMap<String, LanguageCoverage> = BTreeMap::new();
    for outcome in processed.items {
        let (relative, extracted) = match outcome {
            FileOutcome::Reused { relative, stamp } => {
                manifest.files.insert(relative.clone(), stamp);
                reused.insert(relative.clone());
                stats.reused += 1;
                (relative, true)
            }
            FileOutcome::Unparsed { relative, stamp } => {
                manifest.files.insert(relative.clone(), stamp);
                (relative, false)
            }
            FileOutcome::Parsed {
                relative,
                stamp,
                fragment,
                lossy,
                warnings,
            } => {
                if lossy {
                    manifest
                        .warnings
                        .push(format!("{relative}: 不是合法 UTF-8,已按替换字符解码后解析"));
                }
                manifest.warnings.extend(warnings);
                manifest.files.insert(relative.clone(), stamp);
                fragments.push((relative.clone(), *fragment));
                stats.parsed += 1;
                (relative, true)
            }
            FileOutcome::Failed {
                relative,
                warning,
                recover,
            } => {
                manifest.warnings.push(warning);
                stats.failed += 1;
                // 半写文件解析失败时 `recover == false`:宁可这一轮少符号,也不把更旧的
                // 分片冒充成本轮结果(下次检查会因 `racy`/缺少新戳重新读盘)。
                let recovered = recover && reuse_failed(&relative, old_graph, &mut reused);
                if recovered {
                    stats.reused += 1;
                }
                (relative, recovered)
            }
            FileOutcome::Cancelled => return Err(KartaError::Cancelled),
        };
        // 覆盖度:这个语言的代码文件里,有多少真的抽到了符号。
        // 没有解析器的语言用扩展名当标签(php/csharp/ruby…),让"没接入"可见;
        // 制品文件(.prisma/OpenAPI)没有解析器也没有 code_tag,用制品种类当标签。
        let tag = Language::from_path(&relative)
            .map(|language| language.as_str().to_string())
            .or_else(|| Language::code_tag(&relative).map(str::to_string))
            .or_else(|| {
                ArtifactFileKind::from_path(&relative).map(|kind| kind.as_str().to_string())
            });
        if let Some(language) = tag {
            let entry = coverage.entry(language).or_default();
            entry.files += 1;
            let parsed_by_language = Language::from_path(&relative)
                .is_some_and(|language| registry.get(language).is_some());
            let parsed_by_artifact = ArtifactFileKind::from_path(&relative).is_some();
            if extracted && (parsed_by_language || parsed_by_artifact) {
                entry.extracted += 1;
            }
        }
    }

    let seen: HashSet<&str> = files.iter().map(String::as_str).collect();
    if let Some(stamps) = old_stamps {
        stats.removed = stamps
            .keys()
            .filter(|file| !seen.contains(file.as_str()))
            .count();
    }
    stats.files = files.len();

    // 第二段:先放全部节点(链接阶段需要完整的名字表),再放端点齐全的边。
    let mut graph = Graph::new();
    for relative in &files {
        // 文件节点始终由本次清单(必要时回退旧戳)构造，不能因分片复用丢失 LOC。
        let stamp = manifest
            .files
            .get(relative)
            .or_else(|| old_stamps.and_then(|stamps| stamps.get(relative)));
        let lines = stamp.map_or(1, |stamp| stamp.lines);
        let language = Language::from_path(relative)
            .map(|language| language.as_str())
            .or_else(|| Language::code_tag(relative));
        graph.add_node(Node::file_with_meta(relative, lines, language));
    }
    if manifest_provider.is_some() {
        for relative in &manifest_files {
            graph.add_node(Node::file(relative));
        }
    }
    // 路由挂载 → 端点前缀。必须在**合并之前**逐文件重写分片:
    // 两个 router 各自注册 `/posts` 时 ID 相同,合并后就只剩一个节点,
    // `/api/posts` 与 `/apis/console/posts` 再也分不开。
    // 挂载点常与注册点不同文件(halo-rs:`lib.rs` 挂载、`routes/*/mod.rs` 注册),
    // 单文件视野只记事实,这里在全图范围内解出前缀。
    let fragment_mounts: Vec<Mount> = fragments
        .iter()
        .flat_map(|(_, fragment)| fragment.mounts.iter().cloned())
        .collect();
    let file_set: BTreeSet<String> = files.iter().cloned().collect();
    // 旧挂载表只在**复用旧分片**时才有意义:全量重建(`--full`、口径/schema 变化)
    // 没有带前缀的旧端点,再拿旧表去剥前缀会把 `/api/posts` 这类字面路由误剥成 `/posts`。
    let previous_mounts = cache
        .manifest
        .as_ref()
        .filter(|_| old_graph.is_some())
        .map(|manifest| manifest.mounts.clone())
        .unwrap_or_default();
    let (mount_map, mounts, mount_warnings) =
        crate::mount::collect(&fragment_mounts, &previous_mounts, &reused, &file_set);
    manifest.warnings.extend(mount_warnings);
    // 上一次的前缀表要按**全部**旧挂载算,不能按"复用文件"过滤:挂载文件
    // (`lib.rs`)被改了正是需要它的时候,而它自己不算复用文件。
    let previous_files: HashSet<String> = previous_mounts.keys().cloned().collect();
    let previous_table = {
        let (_, table, _) =
            crate::mount::collect(&[], &previous_mounts, &previous_files, &file_set);
        table
    };
    let mut mount_stats = crate::mount::MountStats::default();
    // 本轮重新解析的分片只带本地路径,`previous` 一律传空表:拿旧挂载去剥前缀会
    // 误伤与旧前缀同名的字面路由。复用文件的端点由下面的全图重写处理。
    let no_previous = crate::mount::MountTable::default();
    for (_, fragment) in fragments.iter_mut() {
        let stats = crate::mount::apply_fragment(fragment, &no_previous, &mounts);
        mount_stats.rewritten += stats.rewritten;
        mount_stats.duplicated += stats.duplicated;
        mount_stats.unknown += stats.unknown;
        mount_stats.unresolved_targets += stats.unresolved_targets;
    }
    manifest.mounts = mount_map;

    if let Some(old_graph) = old_graph {
        for node in &old_graph.nodes {
            if node.kind == NodeKind::File || !reused.contains(&node.file) {
                continue;
            }
            // HTTP 占位是上一轮链接的派生物,不是文件抽取事实。路由定义可能已在别的
            // 文件里出现,必须让本轮全仓 Trie 重新判断;直接复用会让旧字面量占位永久
            // 抢占新参数路由,并留下一个假的契约漂移节点。
            if node.kind == NodeKind::ApiEndpoint
                && node.id.starts_with("endpoint:http:")
                && node.signature.as_deref() == Some(UNRESOLVED_ENDPOINT_SIGNATURE)
            {
                continue;
            }
            graph.add_node(node.clone());
        }
    }
    for (relative, fragment) in &fragments {
        for node in &fragment.nodes {
            let mut node = node.clone();
            if node.file.is_empty() {
                node.file = relative.clone();
            }
            graph.add_node(node);
        }
    }

    // 包导入要按目录找文件:预建一次索引,否则每条导入都扫全图节点(大仓上是平方级)。
    let directory_files = directory_files(&files);

    let mut pruned_edges = 0usize;
    if let Some(old_graph) = old_graph {
        for edge in &old_graph.edges {
            // 清单依赖与索引期编译数据库解析出的 Imports 边每次按当前清单重建，避免修改/删除清单后留下陈旧边。
            if edge.relation == Relation::ManifestDep
                || (edge.relation == Relation::Imports
                    && edge.provenance == Provenance::ExactCompiler)
            {
                continue;
            }
            // 只复用解析器产出的确定事实;`INFERRED` 边每次都由链接阶段重算,
            // 否则新增同名符号后旧边会赖在图里。
            if edge.confidence != Confidence::Extracted {
                continue;
            }
            if !edge.file.as_ref().is_some_and(|file| reused.contains(file)) {
                continue;
            }
            if graph.node(&edge.src).is_none() {
                pruned_edges += 1;
                continue;
            }
            pruned_edges += add_edge_or_prune(&mut graph, edge.clone(), &directory_files);
        }
    }
    for (relative, fragment) in &fragments {
        for edge in &fragment.edges {
            let mut edge = edge.clone();
            if edge.file.is_none() {
                edge.file = Some(relative.clone());
            }
            pruned_edges += add_edge_or_prune(&mut graph, edge, &directory_files);
        }
    }

    // 复用文件里的端点来自旧图(已带旧前缀):再跑一遍"剥旧 + 加新",
    // 挂载改动后旧前缀能被正确替换,挂载没变时结果不变(幂等)。
    // 只处理复用文件的端点:本轮重新解析的分片已按当前挂载重写过。
    let (mut graph, graph_stats, mount_rewrites) =
        crate::mount::apply_scoped(&graph, &previous_table, &mounts, Some(&reused));
    mount_stats.rewritten += graph_stats.rewritten;
    mount_stats.duplicated += graph_stats.duplicated;
    mount_stats.unknown += graph_stats.unknown;

    // 引用:复用文件的旧引用 + 本次解析出的新引用;链接阶段全量重跑。
    let mut references: Vec<UnresolvedRef> = Vec::new();
    if let Some(old_graph) = old_graph {
        references.extend(
            old_graph
                .unresolved
                .iter()
                .filter(|reference| reused.contains(&reference.file))
                .cloned(),
        );
    }
    for (_, fragment) in &fragments {
        references.extend(fragment.unresolved.iter().cloned());
    }
    if let Some(provider) = manifest_provider {
        pruned_edges += resolve_module_imports(
            ModuleResolveContext {
                provider,
                root: &root,
                manifests: &scan.manifests,
                source_files: &scan.files,
            },
            &references,
            &mut graph,
            &directory_files,
            &mut manifest.warnings,
        );
    }
    // Imports 引用承载原始模块说明符，只走索引期解析器，不能按符号名猜。
    let link_references: Vec<UnresolvedRef> = references
        .iter()
        .filter(|reference| reference.relation != Relation::Imports)
        .cloned()
        .collect();
    let outcome = link_into_detailed(&mut graph, &link_references);
    let link_stats = outcome.stats;
    if manifest_provider.is_some() {
        apply_manifest_model(
            &mut graph,
            &manifest_model,
            &manifest_files,
            &mut manifest.warnings,
        );
    }
    graph.set_hierarchy(HierarchyModel::assemble(&graph, &manifest_model).units);
    if mount_stats.rewritten > 0 || mount_stats.unknown > 0 {
        manifest.warnings.push(format!(
            "路由前缀:{} 个端点按挂载前缀重写(新增 {} 个、前缀不明 {} 个、目标未解析 {} 个)",
            mount_stats.rewritten,
            mount_stats.duplicated,
            mount_stats.unknown,
            mount_stats.unresolved_targets
        ));
    }
    manifest.link = LinkSummary {
        pruned_edges,
        ..LinkSummary::from(link_stats)
    };
    manifest.stats = stats;
    manifest.coverage = coverage;

    let uncovered: Vec<String> = manifest
        .coverage
        .iter()
        .filter(|(_, coverage)| coverage.extracted < coverage.files)
        .map(|(language, coverage)| {
            format!("{language}({}/{} 文件)", coverage.extracted, coverage.files)
        })
        .collect();
    if !uncovered.is_empty() {
        manifest.warnings.push(format!(
            "以下语言有文件但未抽取符号,查询空结果不代表不存在: {}",
            uncovered.join(", ")
        ));
    }

    // 指向未索引文件的边是路径约定的正常产物(候选文件不存在),只计数不告警。
    if link_stats.ambiguous > 0 {
        manifest.warnings.push(format!(
            "{} 条跨文件引用多义,按设计丢弃(可改用完整路径或缩小工作区)",
            link_stats.ambiguous
        ));
    }
    if link_stats.materialized > 0 {
        manifest.warnings.push(format!(
            "{} 个跨端规范目标(端点/表/事件)在仓库内没有定义,已物化为占位节点(契约漂移或隐式表)",
            link_stats.materialized
        ));
    }

    let problems = graph.validate();
    if !problems.is_empty() {
        return Err(KartaError::InvalidGraph(problems.join("; ")));
    }
    // 共变是独立可选通道：无论外部 Git 失败还是样本不足，都只降级快照，不影响静态图。
    // 每轮都重新计算，不从增量旧图继承，避免文件集合变化后留下陈旧共变证据。
    if options.collect_cochange {
        match karta_model::cochange::collect_cochange(
            &root,
            &file_set,
            options.git_window_days,
            &mut manifest.warnings,
        ) {
            Ok(snapshot) => graph.set_cochange(snapshot),
            Err(error) => {
                graph.set_cochange(None);
                manifest.warnings.push(format!(
                    "Git 共变采集异常({error})，共变通道自动降级，索引继续"
                ));
            }
        }
    }
    // 流程事实按文件复用，派生管道与摘要在合并、挂载和链接全部完成后统一重算。
    // 这样全量与增量共享同一输入集合，输出不依赖本轮哪些文件恰好被重新解析。
    let mut flow_facts = cache
        .manifest
        .as_ref()
        .filter(|_| old_graph.is_some())
        .map(|old| {
            old.flow_facts
                .iter()
                .filter(|(file, _)| reused.contains(file.as_str()))
                .map(|(file, facts)| (file.clone(), facts.clone()))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    for (relative, fragment) in &fragments {
        if !fragment.flow_facts.is_empty() {
            flow_facts.insert(relative.clone(), fragment.flow_facts.clone());
        }
    }
    for (file, facts) in &mut flow_facts {
        // mount_rewrites 来自 apply_scoped 的复用文件节点，只能应用到同一批文件。
        // 当次新解析的分片已由 apply_fragment 同步改写节点和事实，不能再按其他
        // 复用文件的全局端点 ID 映射二次改写。
        if reused.contains(file) {
            // 复用文件的端点 ID 已被全图挂载重写:挂在端点上的中间件/异常映射/拦截器
            // 跟着改 ID,否则 `.nest` 前缀变化后这些事实会指向不存在的端点。
            crate::mount::rewrite_flow_facts(facts, &mount_rewrites);
        }
        facts.normalize();
    }
    manifest.flow_facts = flow_facts.clone();
    graph.set_flow_index(Some(karta_model::effects::FlowIndex::build(
        &graph, flow_facts,
    )));

    // 图已建完并链接封存:回收与边数等量的去重集内存,之后只读查询。
    graph.seal();

    Ok(IndexResult {
        graph,
        manifest,
        unresolved: references,
        dropped: outcome.dropped,
    })
}

/// 模块解析所需的只读索引上下文。
///
/// `pub(crate)`:`crate::session` 的内存装配与全量构建共用同一份模块解析入口,
/// 不复制 `resolve_modules` 的去重与 `ExactCompiler` 覆盖规则。
pub(crate) struct ModuleResolveContext<'a> {
    /// 宿主注入的清单提供器。
    pub(crate) provider: &'a dyn ManifestProvider,
    /// 工作区根(规范化绝对路径)。
    pub(crate) root: &'a Path,
    /// 本轮扫描出的工程清单绝对路径。
    pub(crate) manifests: &'a [PathBuf],
    /// 本轮参与索引的源码绝对路径。
    pub(crate) source_files: &'a [PathBuf],
}

/// 解析原始模块说明符并在符号链接前补上直接文件导入，供后续候选收窄复用。
///
/// `pub(crate)`:内存增量会话复用同一实现(见 [`ModuleResolveContext`])。
pub(crate) fn resolve_module_imports(
    context: ModuleResolveContext<'_>,
    references: &[UnresolvedRef],
    graph: &mut Graph,
    directory_files: &BTreeMap<String, Vec<String>>,
    warnings: &mut Vec<String>,
) -> usize {
    let imports: Vec<UnresolvedRef> = references
        .iter()
        .filter(|reference| reference.relation == Relation::Imports)
        .cloned()
        .collect();
    if imports.is_empty() {
        return 0;
    }
    let resolutions = match context.provider.resolve_modules(
        context.root,
        context.manifests,
        context.source_files,
        &imports,
    ) {
        Ok(resolutions) => resolutions,
        Err(error) => {
            warnings.push(format!("模块说明符索引期解析失败: {error}"));
            return 0;
        }
    };
    let mut pruned = 0usize;
    let mut emitted = BTreeSet::new();
    // 编译器已经给出精确 include 目标的源码位置:相对候选只作兜底,不能再平行计一条边。
    let mut compiler_sites: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for ModuleResolution {
        importer,
        specifier,
        target,
        provenance,
    } in resolutions
    {
        if !safe_module_target(&target)
            || !emitted.insert((importer.clone(), specifier.clone(), target.clone()))
        {
            continue;
        }
        for request in imports
            .iter()
            .filter(|request| request.src == importer && request.name == specifier)
        {
            let pruned_edge = add_edge_or_prune(
                graph,
                Edge {
                    src: importer.clone(),
                    dst: format!("file:{target}"),
                    relation: Relation::Imports,
                    confidence: Confidence::Extracted,
                    file: Some(request.file.clone()),
                    line: request.line,
                    scope: request.scope,
                    provenance,
                },
                directory_files,
            );
            pruned += pruned_edge;
            if pruned_edge == 0 && provenance == Provenance::ExactCompiler {
                compiler_sites
                    .entry(request.src.clone())
                    .or_default()
                    .insert(request.line);
            }
        }
    }
    if !compiler_sites.is_empty() {
        suppress_relative_imports_at(graph, &compiler_sites);
    }
    pruned
}

/// 编译器已给出精确 include 目标时,同一位置的相对候选 `Imports` 边必须让位。
///
/// `pub(crate)`:内存增量会话在局部重链里用继承来的 `ExactCompiler` 边重建同一份
/// `compiler_sites`,再调用这里——保留"精确目标覆盖相对候选"的唯一口径。
pub(crate) fn suppress_relative_imports_at(
    graph: &mut Graph,
    compiler_sites: &BTreeMap<String, BTreeSet<u32>>,
) {
    if compiler_sites.is_empty() {
        return;
    }
    graph.retain_edges(|edge| {
        edge.relation != Relation::Imports
            || edge.provenance == Provenance::ExactCompiler
            || !compiler_sites
                .get(&edge.src)
                .is_some_and(|lines| edge.file.is_some() && lines.contains(&edge.line))
    });
}

/// 工作区根目录的规范目标 token(`karta_artifacts::module_resolver` 的目录型根形态)。
///
/// 目录型目标一律带尾 `/`,根目录没有前缀可写,所以单列 `./`:落到图上归一成稳定包节点
/// `dir:.`,也只接受这**一个**精确形态(其它 `.`/`..` 路径一律拒绝)。
const ROOT_DIRECTORY_TARGET: &str = "./";

/// 目录型目标在 `directory_files` 里的键:工作区根目录(`./` 去掉尾 `/` 的 `.`)对应空串。
fn directory_files_key(directory: &str) -> &str {
    if matches!(directory, "." | ROOT_DIRECTORY_TARGET) {
        ""
    } else {
        directory
    }
}

fn safe_module_target(target: &str) -> bool {
    // 工作区根目录:唯一的合法 `.` 形态,其余 `.`/`..` 段仍然一律拒绝。
    if target == ROOT_DIRECTORY_TARGET {
        return true;
    }
    !target.is_empty()
        && !target.starts_with('/')
        && !target.contains('\\')
        && target
            .split('/')
            .all(|segment| segment.is_empty() || (segment != "." && segment != ".."))
}

/// 将内部包依赖落到可核实的入口文件，并把缺失入口作为非致命警告报告。
///
/// `pub(crate)`:内存增量会话复用同一实现,`ManifestDep` 口径只此一份。
pub(crate) fn apply_manifest_model(
    graph: &mut Graph,
    model: &ManifestModel,
    manifest_files: &[String],
    warnings: &mut Vec<String>,
) {
    let packages: BTreeMap<&str, &karta_model::hierarchy::PackageDescriptor> = model
        .packages
        .iter()
        .map(|package| (package.id.as_str(), package))
        .collect();
    for dependency in &model.dependencies {
        if dependency.src_package == dependency.dst_package {
            continue;
        }
        let (Some(src_package), Some(dst_package)) = (
            packages.get(dependency.src_package.as_str()),
            packages.get(dependency.dst_package.as_str()),
        ) else {
            warnings.push(format!(
                "清单依赖 {} → {} 的目标包不在当前工作区，已跳过",
                dependency.src_package, dependency.dst_package
            ));
            continue;
        };
        let src = package_anchor(graph, src_package, manifest_files);
        let dst = package_anchor(graph, dst_package, manifest_files);
        let (Some(src), Some(dst)) = (src, dst) else {
            warnings.push(format!(
                "清单依赖 {} → {} 缺少可定位的包入口，已跳过",
                dependency.src_package, dependency.dst_package
            ));
            continue;
        };
        graph.add_edge(Edge {
            src: format!("file:{src}"),
            dst: format!("file:{dst}"),
            relation: Relation::ManifestDep,
            confidence: Confidence::Extracted,
            file: Some(src),
            line: 1,
            scope: dependency.scope,
            provenance: Provenance::ExactCompiler,
        });
    }
}

/// 包入口优先级：清单指定入口 → 常见源码入口 → 包清单自身。
fn package_anchor(
    graph: &Graph,
    package: &karta_model::hierarchy::PackageDescriptor,
    manifest_files: &[String],
) -> Option<String> {
    if let Some(entry) = &package.entry_file {
        for candidate in [entry.clone(), join_package_path(&package.root_path, entry)] {
            if graph.node(&format!("file:{candidate}")).is_some() {
                return Some(candidate);
            }
        }
    }
    for entry in [
        "src/lib.rs",
        "src/main.rs",
        "lib.rs",
        "main.rs",
        "index.ts",
        "index.tsx",
        "index.js",
        "src/index.ts",
        "src/index.tsx",
        "src/index.js",
        "src/main.tsx",
        "src/main.ts",
        "__init__.py",
        "mod.go",
    ] {
        let candidate = join_package_path(&package.root_path, entry);
        if graph.node(&format!("file:{candidate}")).is_some() {
            return Some(candidate);
        }
    }
    manifest_files
        .iter()
        .find(|path| {
            let parent = path.rsplit_once('/').map_or("", |(dir, _)| dir);
            parent == package.root_path
        })
        .cloned()
}

fn join_package_path(root: &str, entry: &str) -> String {
    let entry = entry.trim_start_matches(['.', '/']);
    if root.is_empty() || root == "." {
        entry.to_string()
    } else if entry.is_empty() {
        root.to_string()
    } else {
        format!("{root}/{entry}")
    }
}

/// 单文件的处理结果。
enum FileOutcome {
    /// 元数据没变或内容戳一致:复用旧分片。
    Reused {
        /// 工作区相对路径。
        relative: String,
        /// 新戳(内容戳沿用旧的)。
        stamp: FileStamp,
    },
    /// 没有可用解析器:只有文件节点。
    Unparsed {
        /// 工作区相对路径。
        relative: String,
        /// 新戳。
        stamp: FileStamp,
    },
    /// 解析成功。
    Parsed {
        /// 工作区相对路径。
        relative: String,
        /// 新戳。
        stamp: FileStamp,
        /// 解析器产出的分片。
        fragment: Box<FileFragment>,
        /// 源码不是合法 UTF-8(已按替换字符解码)。
        lossy: bool,
        /// 非致命问题(例如制品补充扫描失败);不影响本文件其他分片入图。
        warnings: Vec<String>,
    },
    /// 读取/解析失败(含 panic 隔离):调用方按 `recover` 决定是否回退旧分片。
    Failed {
        /// 工作区相对路径。
        relative: String,
        /// 记入清单的警告文本。
        warning: String,
        /// 是否许可回退旧分片。
        ///
        /// 读取期间文件仍在写入（半写）时为 `false`：半成品解析失败**不得**复用更旧的
        /// 分片，否则会把刚写进去的符号静默藏起来；下一次检查会按 `racy` 重新读盘。
        recover: bool,
    },
    /// 被取消信号打断。
    Cancelled,
}

/// 一批文件的处理结果(保持输入顺序)。
struct ProcessOutcome {
    /// 逐文件结果,顺序与扫描顺序一致。
    items: Vec<FileOutcome>,
    /// 线程级问题(不影响单文件结果合并)。
    warnings: Vec<String>,
}

impl ProcessOutcome {
    /// 串行结果。
    fn from_items(items: Vec<FileOutcome>) -> Self {
        Self {
            items,
            warnings: Vec::new(),
        }
    }

    /// 是否有文件看见了取消信号。
    fn cancelled(&self) -> bool {
        self.items
            .iter()
            .any(|outcome| matches!(outcome, FileOutcome::Cancelled))
    }
}

/// 并行/串行地处理所有文件;合并顺序固定为扫描顺序,保证确定性。
///
/// `sync_started_ms` 是本轮同步起点,用于判定"新落盘文件的 `mtime` 是否还在竞态窗内"。
fn process_files(
    paths: &[PathBuf],
    relatives: &[String],
    registry: &ExtractorRegistry,
    artifacts: &ArtifactRegistry,
    old_stamps: Option<&BTreeMap<String, FileStamp>>,
    sync_started_ms: u64,
    options: &IndexOptions,
) -> ProcessOutcome {
    let threads = effective_threads(options.threads, paths.len());
    let cancel = options.cancel.as_ref();
    if threads <= 1 {
        let items = paths
            .iter()
            .zip(relatives)
            .map(|(path, relative)| {
                process_file(
                    path,
                    relative,
                    registry,
                    artifacts,
                    old_stamps,
                    sync_started_ms,
                    cancel,
                )
            })
            .collect();
        return ProcessOutcome::from_items(items);
    }

    let chunk_size = paths.len().div_ceil(threads).max(1);
    let mut items: Vec<FileOutcome> = Vec::with_capacity(paths.len());
    let mut warnings: Vec<String> = Vec::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = paths
            .chunks(chunk_size)
            .zip(relatives.chunks(chunk_size))
            .map(|(path_chunk, relative_chunk)| {
                scope.spawn(move || {
                    path_chunk
                        .iter()
                        .zip(relative_chunk)
                        .map(|(path, relative)| {
                            process_file(
                                path,
                                relative,
                                registry,
                                artifacts,
                                old_stamps,
                                sync_started_ms,
                                cancel,
                            )
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for handle in handles {
            match handle.join() {
                Ok(chunk) => items.extend(chunk),
                Err(_) => warnings.push("解析线程崩溃,该批文件本轮被跳过".to_string()),
            }
        }
    });
    ProcessOutcome { items, warnings }
}

/// 实际使用的线程数:0 = 按 CPU 数自动,且不超过文件数。
fn effective_threads(requested: usize, jobs: usize) -> usize {
    let requested = if requested == 0 {
        std::thread::available_parallelism().map_or(1, |count| count.get())
    } else {
        requested
    };
    requested.clamp(1, jobs.max(1))
}

/// 处理单个文件:元数据短路 → 一致性读 → 内容戳 → (制品抽取 | AST 抽取 + 制品补充)→ 结果。
///
/// 增量判定纪律：
/// - 只有「旧戳不带 `racy`、`mtime` 已离开 25 ms 竞态窗、`(size, mtime, 亚毫秒余数)` 完全
///   一致且已有 LOC」才允许不读盘直接复用；
/// - 其余情况一律经 [`read_source_consistent`] 读盘比对内容哈希，避免同滴答等字节覆写漏检；
/// - 新戳的 `racy` 由「本轮读得稳不稳」+「`mtime` 是否仍在竞态窗」共同决定。
fn process_file(
    path: &Path,
    relative: &str,
    registry: &ExtractorRegistry,
    artifacts: &ArtifactRegistry,
    old_stamps: Option<&BTreeMap<String, FileStamp>>,
    sync_started_ms: u64,
    cancel: Option<&CancelToken>,
) -> FileOutcome {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return FileOutcome::Cancelled;
    }
    let meta = match metadata_consistent(path) {
        Ok(meta) => meta,
        Err(error) => {
            return FileOutcome::Failed {
                relative: relative.to_string(),
                warning: format!("{relative}: 无法读取元数据: {error}"),
                recover: true,
            };
        }
    };
    let previous = old_stamps.and_then(|stamps| stamps.get(relative));

    // 元数据没变、旧戳可信(不在竞态窗、未标 racy)且已有 LOC:连文件都不读,直接用旧分片。
    // 旧清单缺 LOC 时读一次补齐;racy 条目必须读盘复核后才可能洗掉标记。
    //
    // `lines == 0` 只有在 0 字节文件上成立(如 Python 的 `__init__.py`):它们没有符号,
    // 不该为了确认"还是空的"每次读盘。用 `size == 0` 兜住这个等价类。
    if let Some(previous) = previous
        && !previous.needs_content_check(sync_started_ms)
        && previous.matches_metadata(meta.size, meta.mtime_ms, meta.mtime_subms_ns)
        && (previous.lines > 0 || previous.size == 0)
    {
        return FileOutcome::Reused {
            relative: relative.to_string(),
            stamp: previous.clone(),
        };
    }

    let read = match read_source_consistent(path) {
        Ok(read) => read,
        Err(error) => {
            return FileOutcome::Failed {
                relative: relative.to_string(),
                warning: format!("{relative}: 读取失败: {error}"),
                // 完全读不到时保留旧分片,比把已有符号丢光更接近真相。
                recover: true,
            };
        }
    };
    // 读不稳说明看见的是写入中的半成品:本轮绝不允许回退更旧的分片。
    let stable = read.stable;
    let (source, lossy) = read.decode();
    // LOC 必须与内容戳来自同一次读取,避免为算行数二次读盘。
    let lines = u32::try_from(source.lines().count()).unwrap_or(u32::MAX);
    let hash = content_hash(source.as_bytes());
    let stamp = FileStamp {
        size: read.size,
        mtime_ms: read.mtime_ms,
        mtime_subms_ns: read.mtime_subms_ns,
        hash: hash.clone(),
        lines,
        racy: FileStamp::racy_flag(read.mtime_ms, sync_started_ms, stable),
    };

    // 内容没变(mtime 抖动/回拨):跳过解析,只更新戳；行数沿用本次读取的结果。
    // 走到这里说明已经读盘并比对过哈希,旧的 racy 标记可以被这份新戳安全接管。
    if let Some(previous) = previous
        && !previous.hash.is_empty()
        && previous.hash == hash
    {
        return FileOutcome::Reused {
            relative: relative.to_string(),
            stamp,
        };
    }

    let Some(language) = Language::from_path(relative) else {
        // 独立的非 AST 制品文件(.sql/.proto/.prisma/OpenAPI JSON):
        // 由认领它的制品解析器直接产出分片,同样走 FileStamp 增量复用。
        if let Some((extractor, _kind)) = artifacts.artifact_for(relative) {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return FileOutcome::Cancelled;
            }
            return run_artifact_extractor(extractor, relative, &source, stamp, lossy, stable);
        }
        return FileOutcome::Unparsed {
            relative: relative.to_string(),
            stamp,
        };
    };
    let Some(extractor) = registry.get(language) else {
        return FileOutcome::Unparsed {
            relative: relative.to_string(),
            stamp,
        };
    };

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return FileOutcome::Cancelled;
    }
    let source_file = SourceFile {
        path: relative,
        source: &source,
        language,
    };
    // 解析器 panic 不能拖垮整次索引(§13 panic 隔离)。
    let outcome = panic::catch_unwind(panic::AssertUnwindSafe(|| extractor.extract(&source_file)));
    match outcome {
        Ok(Ok(fragment)) => {
            // 主语言 AST 分片先落地,再让制品解析器串行补充契约/读写分片;
            // 合并只追加(同 ID 节点保留 AST 版本),故增量复用逻辑零改造。
            let (fragment, warnings) = enrich_source_fragment(fragment, &source_file, artifacts);
            FileOutcome::Parsed {
                relative: relative.to_string(),
                stamp,
                fragment: Box::new(fragment),
                lossy,
                warnings,
            }
        }
        Ok(Err(error)) => FileOutcome::Failed {
            relative: relative.to_string(),
            warning: format!("{relative}: 解析失败: {error}{}", half_written_note(stable)),
            recover: stable,
        },
        Err(_) => FileOutcome::Failed {
            relative: relative.to_string(),
            warning: format!(
                "{relative}: 解析器 panic,已隔离{}",
                half_written_note(stable)
            ),
            recover: stable,
        },
    }
}

/// 半写场景的警告后缀：明确告诉调用方本轮没有回退旧分片。
///
/// `pub(crate)`：内存增量会话的半写路径用同一句措辞（警告文本只有一份口径）。
pub(crate) fn half_written_note(stable: bool) -> &'static str {
    if stable {
        ""
    } else {
        "（读取期间文件仍在写入,本轮不回退旧分片,下次检查会重新读盘）"
    }
}

/// 跑一个独立制品文件的抽取;失败或 panic 都只影响这个文件(稳定读时回退旧分片)。
fn run_artifact_extractor(
    extractor: &dyn ArtifactExtractor,
    relative: &str,
    source: &str,
    stamp: FileStamp,
    lossy: bool,
    stable: bool,
) -> FileOutcome {
    let name = extractor.name();
    let outcome = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        extractor.extract_artifact(relative, source)
    }));
    match outcome {
        Ok(Ok(fragment)) => FileOutcome::Parsed {
            relative: relative.to_string(),
            stamp,
            fragment: Box::new(fragment),
            lossy,
            warnings: Vec::new(),
        },
        Ok(Err(error)) => FileOutcome::Failed {
            relative: relative.to_string(),
            warning: format!(
                "{relative}: 制品解析失败({name}): {error}{}",
                half_written_note(stable)
            ),
            recover: stable,
        },
        Err(_) => FileOutcome::Failed {
            relative: relative.to_string(),
            warning: format!(
                "{relative}: 制品解析器 {name} panic,已隔离{}",
                half_written_note(stable)
            ),
            recover: stable,
        },
    }
}

/// 串行跑所有制品解析器的源码补充扫描,并把结果追加合并进 AST 分片。
///
/// 单个解析器失败/panic 只记警告:主语言 AST 结果必须保住,不能因为契约扫描
/// 出错就整文件失败(那会让 `verify` 的覆盖率无谓下降)。
fn enrich_source_fragment(
    mut fragment: FileFragment,
    file: &SourceFile<'_>,
    artifacts: &ArtifactRegistry,
) -> (FileFragment, Vec<String>) {
    let mut warnings: Vec<String> = Vec::new();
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
    (fragment, warnings)
}

/// 解析失败时把旧分片标成"复用";返回是否有旧分片可复用。
fn reuse_failed(
    relative: &str,
    old_graph: Option<&GraphFile>,
    reused: &mut HashSet<String>,
) -> bool {
    let Some(old_graph) = old_graph else {
        return false;
    };
    let has_nodes = old_graph
        .nodes
        .iter()
        .any(|node| node.kind != NodeKind::File && node.file == relative);
    if has_nodes {
        reused.insert(relative.to_string());
    }
    has_nodes
}

/// 目录 → 该目录(含更深层)下所有文件节点 ID;工作区根用空串作键。
///
/// 工作区根目录用空串作键(包节点 `dir:.`),只有直接放在根下的文件属于它。
/// `pub(crate)`:全量构建与内存增量会话共用同一份包目录索引。
pub(crate) fn directory_files(files: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut directory_files: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for relative in files {
        let mut directory = relative.rsplit_once('/').map(|(dir, _)| dir);
        while let Some(current) = directory {
            directory_files
                .entry(current.to_string())
                .or_default()
                .push(format!("file:{relative}"));
            directory = current.rsplit_once('/').map(|(dir, _)| dir);
        }
        if !relative.contains('/') {
            directory_files
                .entry(String::new())
                .or_default()
                .push(format!("file:{relative}"));
        }
    }
    for candidates in directory_files.values_mut() {
        candidates.sort();
        candidates.dedup();
    }
    directory_files
}

/// 加入一条边;端点是目录(`file:dir/`)时改指**包节点**。
///
/// Java 的 `import a.b.C` 与 Go 的 `import "mod/pkg"` 天然是**包/目录**级的,解析器
/// 不可能知道目录里有哪些文件。这里为该目录建一个 `dir:<path>` 节点(种类 `module`),
/// 导入边指向它,再由它 `contains` 目录里的文件。
///
/// 为什么不展开成"每个文件一条导入边":一个 3 千文件的仓库会产生几十万条边、上百 MB
/// 的图,而信息量只是"这个文件依赖那个包"。包节点把边数从 O(文件 × 包内文件) 降到
/// O(导入数),需要文件级信息时(链接收窄、循环导入)再按 `contains` 展开。
///
/// 工作区根包没有前缀可写,解析器用规范 token `./`([`ROOT_DIRECTORY_TARGET`])表示,这里
/// 归一成稳定包节点 `dir:.`(label `.`、file `./`),目录键是空串。
///
/// `pub(crate)`:内存增量会话的装配与局部重链复用同一实现(包节点与 `contains` 边只此一份)。
pub(crate) fn add_edge_or_prune(
    graph: &mut Graph,
    edge: Edge,
    directory_files: &BTreeMap<String, Vec<String>>,
) -> usize {
    if graph.node(&edge.src).is_none() {
        return 1;
    }
    // 解析器写 `file:<dir>/`;增量复用的旧边已经是 `dir:<dir>` 形态,两种都归一成包。
    let directory = edge
        .dst
        .strip_prefix("file:")
        .and_then(|path| path.strip_suffix('/'))
        .or_else(|| {
            edge.dst
                .strip_prefix("dir:")
                .filter(|_| edge.relation == Relation::Imports)
        });
    let Some(directory) = directory else {
        if graph.node(&edge.dst).is_none() {
            return 1;
        }
        graph.add_edge(edge);
        return 0;
    };
    // 工作区根目录(解析器写 `./`,归一后是 `.`)在 `directory_files` 里的键是空串。
    let Some(files) = directory_files.get(directory_files_key(directory)) else {
        return 1;
    };
    if files.is_empty() {
        // 目录下没有任何被索引的文件:第三方包或没索引的模块。
        return 1;
    }
    let directory_id = format!("dir:{directory}");
    if graph.node(&directory_id).is_none() {
        graph.add_node(Node {
            id: directory_id.clone(),
            label: directory
                .rsplit('/')
                .next()
                .unwrap_or(directory)
                .to_string(),
            kind: NodeKind::Module,
            // 工作区根目录是 `./`(不是 `/`,那会和绝对路径撞车)。
            file: format!("{directory}/"),
            line: 0,
            end_line: 0,
            signature: None,
            language: None,
            doc: None,
            deprecated: false,
        });
        for file in files {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: directory_id.clone(),
                dst: file.clone(),
                relation: Relation::Contains,
                confidence: Confidence::Extracted,
                file: None,
                line: 0,
            });
        }
    }
    let mut packaged = edge;
    packaged.dst = directory_id;
    graph.add_edge(packaged);
    0
}

/// 一致性读的总尝试次数（首次 + 3 次退避重试）。
const READ_ATTEMPTS: usize = 4;

/// 一致性读的退避序列（毫秒）。
///
/// Windows 上并发读写/杀毒扫描会短暂锁文件（`ERROR_ACCESS_DENIED`/共享冲突/锁冲突），
/// 而"读前读后元数据不一致"说明还在写；两者共用同一份退避预算，最多 3 次重试。
const READ_BACKOFF_MS: [u64; 3] = [5, 15, 35];

/// 一次"读前/读后元数据核验"读操作的结果。
///
/// 语义：
/// - `stable == true`：读前与读后的 `(len, mtime)` 完全一致，`bytes` 就是磁盘上那一版
///   完整内容；
/// - 文件在被高频改写时可能始终不稳，此时返回**最后一次读到的字节**并置
///   `stable == false, racy == true`：上层按最新内容（哪怕半成品）建索引，绝不退回更旧的
///   缓存，下一次检查凭 `racy` 强制复核并收敛。
///
/// `size` 是 `bytes` 的实际长度，内容哈希就是对这些字节算的（不一定等于复核时磁盘长度）。
#[derive(Debug, Clone)]
pub struct ConsistentSource {
    /// 最后一次读到的原始字节。
    pub bytes: Vec<u8>,
    /// 实际读到的字节数（内容戳的输入）。
    pub size: u64,
    /// 读后元数据里的 `mtime`（毫秒截断）。
    pub mtime_ms: u64,
    /// 读后元数据里 `mtime` 的毫秒以下纳秒余数（0..999_999）。
    pub mtime_subms_ns: u32,
    /// 读前/读后元数据一致：没有观测到读取期间的写入。
    pub stable: bool,
    /// 需要下次强制内容哈希复核：读取不稳，或落点仍在粗时钟竞态窗内。
    pub racy: bool,
    /// 实际尝试次数（首次即成功为 1）。
    pub attempts: u32,
}

impl ConsistentSource {
    /// 按 UTF-8 解码源码。
    ///
    /// 返回 `(文本, 是否有损)`：非法编码（GBK/latin-1 等）按替换字符解码后继续解析。
    /// 为了几个字节就整文件跳过会让"查询没结果"变成假否定，行号也不受影响。
    pub fn decode(&self) -> (String, bool) {
        match std::str::from_utf8(&self.bytes) {
            Ok(text) => (text.to_string(), false),
            Err(_) => (String::from_utf8_lossy(&self.bytes).into_owned(), true),
        }
    }
}

/// 元数据里的 `(len, mtime)` 三元组：读前/读后核验与存戳共用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MetaStamp {
    /// 字节数。
    size: u64,
    /// `mtime` 毫秒截断。
    mtime_ms: u64,
    /// `mtime` 毫秒以下的纳秒余数。
    mtime_subms_ns: u32,
}

/// 取元数据里的 `(size, mtime_ms, mtime_subms_ns)`。
fn meta_stamp(metadata: &fs::Metadata) -> MetaStamp {
    let (mtime_ms, mtime_subms_ns) = mtime_parts(metadata);
    MetaStamp {
        size: metadata.len(),
        mtime_ms,
        mtime_subms_ns,
    }
}

/// 拆出毫秒截断的 `mtime` 与亚毫秒余数；缺失或早于纪元一律 0。
fn mtime_parts(metadata: &fs::Metadata) -> (u64, u32) {
    let Ok(modified) = metadata.modified() else {
        return (0, 0);
    };
    let Ok(duration) = modified.duration_since(UNIX_EPOCH) else {
        return (0, 0);
    };
    (
        duration.as_millis() as u64,
        duration.subsec_nanos() % 1_000_000,
    )
}

/// 读元数据，瞬态锁错误按 [`READ_BACKOFF_MS`] 重试。
fn metadata_consistent(path: &Path) -> std::io::Result<MetaStamp> {
    let mut attempt = 0usize;
    loop {
        match fs::metadata(path) {
            Ok(metadata) => return Ok(meta_stamp(&metadata)),
            Err(error) => {
                if !is_transient_io(&error) || attempt >= READ_BACKOFF_MS.len() {
                    return Err(error);
                }
                std::thread::sleep(std::time::Duration::from_millis(READ_BACKOFF_MS[attempt]));
                attempt += 1;
            }
        }
    }
}

/// 组装一致性读结果。
fn consistent_source(
    bytes: Vec<u8>,
    after: MetaStamp,
    reference_ms: u64,
    stable: bool,
    attempts: u32,
) -> ConsistentSource {
    ConsistentSource {
        size: bytes.len() as u64,
        mtime_ms: after.mtime_ms,
        mtime_subms_ns: after.mtime_subms_ns,
        // 读不稳必须强制下次复核；仍留在竞态窗内同理。
        racy: FileStamp::racy_flag(after.mtime_ms, reference_ms, stable),
        stable,
        bytes,
        attempts,
    }
}

/// 重试用尽时：有字节就交出最后一次读到的快照（标不稳），否则返回最后的错误。
fn finish_unstable(
    last: Option<(Vec<u8>, MetaStamp)>,
    error: std::io::Error,
    reference_ms: u64,
    attempts: u32,
) -> std::io::Result<ConsistentSource> {
    match last {
        Some((bytes, after)) => Ok(consistent_source(
            bytes,
            after,
            reference_ms,
            false,
            attempts,
        )),
        None => Err(error),
    }
}

/// 读源码并做读前/读后元数据核验，替换裸 `fs::read`。
///
/// 1. 读前 `metadata` 记录 `(len, mtime)`；
/// 2. `fs::read` 取字节；Windows 上 `5`/`32`/`33`（拒绝访问/共享冲突/锁冲突）这类瞬态
///    锁错误按 5/15/35 ms 退避重试，最多 3 次；
/// 3. 读后立刻再 `metadata` 核对；不一致说明仍在写入，重读（共用同一份退避预算）；
/// 4. 预算用尽仍活跃写入时，返回**最后一次**读到的字节并标 `stable = false`、
///    `racy = true`——绝不退回更旧的缓存，交给 `racy` 守卫在下次检查收敛。
///
/// `NotFound` 是**确定性**结论（文件已被删除/改名），不是"读取不稳"：即便手里有一份
/// 早先读到的字节，也必须把错误交出去，不能把已消失文件的旧内容当成当前快照。
pub fn read_source_consistent(path: &Path) -> std::io::Result<ConsistentSource> {
    // 参照时刻取"开始读"这一刻：比读完再取更保守（窗更宽），不会把刚落盘的文件当稳。
    let reference_ms = now_ms();
    let mut last: Option<(Vec<u8>, MetaStamp)> = None;
    let mut last_error: Option<std::io::Error> = None;
    for attempt in 0..READ_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(
                READ_BACKOFF_MS[attempt - 1],
            ));
        }
        let attempts = (attempt + 1) as u32;
        let before = match fs::metadata(path) {
            Ok(metadata) => meta_stamp(&metadata),
            Err(error) => {
                if error.kind() == std::io::ErrorKind::NotFound {
                    return Err(error);
                }
                if is_transient_io(&error) && attempt + 1 < READ_ATTEMPTS {
                    last_error = Some(error);
                    continue;
                }
                return finish_unstable(last, error, reference_ms, attempts);
            }
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                if error.kind() == std::io::ErrorKind::NotFound {
                    return Err(error);
                }
                if is_transient_io(&error) && attempt + 1 < READ_ATTEMPTS {
                    last_error = Some(error);
                    continue;
                }
                return finish_unstable(last, error, reference_ms, attempts);
            }
        };
        let after = match fs::metadata(path) {
            Ok(metadata) => meta_stamp(&metadata),
            Err(error) => {
                // 读到一半文件被删掉：上一份字节已经不代表当前内容，NotFound 必须外传。
                if error.kind() == std::io::ErrorKind::NotFound {
                    return Err(error);
                }
                if is_transient_io(&error) && attempt + 1 < READ_ATTEMPTS {
                    last_error = Some(error);
                    continue;
                }
                return finish_unstable(last, error, reference_ms, attempts);
            }
        };
        // 读前读后元数据一致，且读到的长度与复核长度一致，才算一版完整内容。
        let stable = before == after && after.size == bytes.len() as u64;
        if stable {
            return Ok(consistent_source(
                bytes,
                after,
                reference_ms,
                true,
                attempts,
            ));
        }
        last = Some((bytes, after));
    }
    match last {
        Some((bytes, after)) => Ok(consistent_source(
            bytes,
            after,
            reference_ms,
            false,
            READ_ATTEMPTS as u32,
        )),
        None => {
            Err(last_error
                .unwrap_or_else(|| std::io::Error::other("读源码失败，且没有可用的错误信息")))
        }
    }
}

/// 内容戳:64 位 FNV-1a。
///
/// 只用于"内容变没变"的判定,不是安全哈希;碰撞概率与文件规模无关(2^-64 量级),
/// 做增量缓存够用,避免为此引入加密哈希依赖。
pub fn content_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// 采集工程清单文件戳并判断清单集合相对上一次缓存是否内容未变。
///
/// 清单（`Cargo.toml`/`package.json`/`tsconfig.json`/`go.mod`/`compile_commands.json` 等）
/// 会影响包层级、`ManifestDep` 以及索引期跨文件模块解析结果（含 C++ `ExactCompiler` 对相对候选
/// 边的去重）。只有当清单集合与各自内容均未改变时（允许仅 `mtime` 抖动），增量构建才允许复用旧分片。
///
/// 与代码文件同一套竞态纪律：`racy` 条目或 `mtime` 仍在 [`crate::manifest::RACY_WINDOW_MS`] 内的清单必须读盘
/// 比对内容哈希；本轮未经复核的旧 `racy` 也不会被新戳静默洗掉（新戳按复核结果重新计算）。
fn collect_manifest_stamps(
    root: &Path,
    manifest_paths: &[PathBuf],
    old_manifests: Option<&BTreeMap<String, FileStamp>>,
    sync_started_ms: u64,
) -> Result<(BTreeMap<String, FileStamp>, bool, Vec<String>)> {
    let mut current: BTreeMap<String, FileStamp> = BTreeMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut unchanged = old_manifests.is_some();

    for path in manifest_paths {
        let relative = relative_path(root, path)?;
        let meta = match metadata_consistent(path) {
            Ok(meta) => meta,
            Err(error) => {
                warnings.push(format!("{relative}: 无法读取清单元数据: {error}"));
                unchanged = false;
                continue;
            }
        };
        let previous = old_manifests.and_then(|manifests| manifests.get(&relative));

        // 只有旧戳可信(未标 racy、已离开竞态窗)且元数据完全一致才允许不读盘。
        if let Some(previous) = previous
            && !previous.needs_content_check(sync_started_ms)
            && previous.matches_metadata(meta.size, meta.mtime_ms, meta.mtime_subms_ns)
            && !previous.hash.is_empty()
        {
            current.insert(relative, previous.clone());
            continue;
        }

        let read = match read_source_consistent(path) {
            Ok(read) => read,
            Err(error) => {
                warnings.push(format!("{relative}: 读取清单失败: {error}"));
                unchanged = false;
                continue;
            }
        };
        // 清单按原始字节算内容戳(与历史口径一致),不按解码文本。
        let hash = content_hash(&read.bytes);
        let same_content = previous.is_some_and(|previous| {
            !previous.hash.is_empty() && previous.size == read.size && previous.hash == hash
        });
        if !same_content {
            unchanged = false;
        }
        current.insert(
            relative,
            FileStamp {
                size: read.size,
                mtime_ms: read.mtime_ms,
                mtime_subms_ns: read.mtime_subms_ns,
                hash,
                lines: 0,
                racy: FileStamp::racy_flag(read.mtime_ms, sync_started_ms, read.stable),
            },
        );
    }

    if old_manifests.is_none_or(|old| old.len() != current.len()) {
        unchanged = false;
    }

    Ok((current, unchanged, warnings))
}

/// 对比清单与磁盘:索引之后哪些代码文件或工程清单变了。
///
/// 基准判定仍是 `(size, mtime, 亚毫秒余数)`；但两类条目必须额外读盘核对内容哈希：
/// - 上次同步标了 `racy` 的（同滴答等字节覆写无法靠元数据发现）；
/// - `mtime` 距本次检测起点不足 [`crate::manifest::RACY_WINDOW_MS`] 的（刚刚被写过）；
/// - `mtime` 距清单的 `generated_at_ms` 不足一个竞态窗的（老清单可能没写 `racy` 位，
///   这条兜底让"生成清单那一滴答内写入的文件"仍按内容复核）。
///
/// 读不稳时按"已变更"计:宁可多重建一次,也不能把新内容判成新鲜。
pub fn detect_stale(
    root: &Path,
    options: &IndexOptions,
    manifest: &IndexManifest,
) -> Result<StaleReport> {
    // 与索引构建同一口径:`scan_files` 会 canonicalize,这里的相对路径必须按同一个根算,
    // 否则 Windows 上 `\?\` 前缀会让 strip_prefix 失败。
    let root = fs::canonicalize(root).map_err(|error| KartaError::Index {
        path: root.to_path_buf(),
        message: format!("无法解析工作区根: {error}"),
    })?;
    // 参照时刻取检测起点：比逐文件取时间更保守(窗更宽)。
    let reference_ms = now_ms();
    let scan = scan_files(&root, options)?;
    let mut report = StaleReport::default();
    check_stale_entries(
        &root,
        &scan.files,
        &manifest.files,
        &mut report,
        reference_ms,
        manifest.generated_at_ms,
    )?;
    check_stale_entries(
        &root,
        &scan.manifests,
        &manifest.manifests,
        &mut report,
        reference_ms,
        manifest.generated_at_ms,
    )?;
    Ok(report)
}

/// 逐项检查一批已扫描文件相对于持久化戳的修改/新增/删除数。
fn check_stale_entries(
    root: &Path,
    paths: &[PathBuf],
    stamps: &BTreeMap<String, FileStamp>,
    report: &mut StaleReport,
    reference_ms: u64,
    manifest_generated_ms: u64,
) -> Result<()> {
    let mut seen: HashSet<String> = HashSet::new();
    for path in paths {
        let relative = relative_path(root, path)?;
        seen.insert(relative.clone());
        let Ok(meta) = metadata_consistent(path) else {
            continue;
        };
        let changed = match stamps.get(&relative) {
            None => true,
            Some(stamp) => {
                if !stamp.matches_metadata(meta.size, meta.mtime_ms, meta.mtime_subms_ns) {
                    // 元数据已变:与历史口径一致,直接算变更(不读内容)。
                    true
                } else if stamp.needs_content_check(reference_ms)
                    // 老清单没有 `racy` 位时的兜底:文件与清单在同一竞态窗内落盘,
                    // 元数据相同也不能当成"内容相同"。`generated_at_ms == 0` 视为未知
                    // (手工构造的清单),不做兜底以免把全仓退化成逐文件读盘。
                    || (manifest_generated_ms != 0
                        && FileStamp::in_racy_window(stamp.mtime_ms, manifest_generated_ms))
                {
                    // racy 或刚被写过:元数据相同也必须核对内容。
                    match read_source_consistent(path) {
                        Ok(read) => {
                            if !read.stable || stamp.hash.is_empty() {
                                true
                            } else if stamp.hash == content_hash(&read.bytes) {
                                false
                            } else {
                                // 代码文件的戳按"解码后的文本"算(非法编码按替换字符),
                                // 清单的戳按原始字节算,两种口径都要认。
                                stamp.hash != content_hash(read.decode().0.as_bytes())
                            }
                        }
                        Err(_) => true,
                    }
                } else {
                    false
                }
            }
        };
        if changed {
            report.changed += 1;
            if report.sample.len() < 5 {
                report.sample.push(relative);
            }
        }
    }
    report.removed += stamps
        .keys()
        .filter(|file| !seen.contains(file.as_str()))
        .count();
    Ok(())
}

/// 合成排除匹配器:`--exclude` 模式 + `<root>/.kartaignore`。
///
/// 两者用同一套 gitignore 语法;坏模式不致命,记成警告继续——排除规则写错不该
/// 让整个索引失败。
fn build_ignore_matcher(
    root: &Path,
    options: &IndexOptions,
) -> Result<(Option<Gitignore>, Vec<String>)> {
    let mut warnings = Vec::new();
    let mut patterns: Vec<String> = options.exclude_patterns.clone();
    if options.use_ignore_file {
        let path = root.join(".kartaignore");
        if path.is_file() {
            match fs::read_to_string(&path) {
                Ok(text) => patterns.extend(
                    text.lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty() && !line.starts_with('#'))
                        .map(str::to_string),
                ),
                Err(error) => warnings.push(format!(".kartaignore 读取失败,已忽略: {error}")),
            }
        }
    }
    if patterns.is_empty() {
        return Ok((None, warnings));
    }
    let mut builder = GitignoreBuilder::new(root);
    for pattern in &patterns {
        if let Err(error) = builder.add_line(None, pattern) {
            warnings.push(format!("排除模式 {pattern:?} 无法解析,已忽略: {error}"));
        }
    }
    match builder.build() {
        Ok(matcher) => Ok((Some(matcher), warnings)),
        Err(error) => {
            warnings.push(format!("排除规则整体不可用,已忽略: {error}"));
            Ok((None, warnings))
        }
    }
}

/// `--include` 是否覆盖这个目录。
///
/// 两种写法:纯目录名(任意层级同名目录)与相对路径(按 `/` 边界做前缀匹配)。
fn is_included(relative: &str, name: &str, include_dirs: &[String]) -> bool {
    include_dirs.iter().any(|item| {
        let item = item.trim().trim_end_matches('/');
        if item.is_empty() {
            return false;
        }
        if !item.contains('/') {
            return item == name;
        }
        relative == item
            || relative
                .strip_prefix(item)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// 需要"看证据再决定"的目录名。
///
/// `target`/`node_modules` 几乎不可能是源码,保持硬排除;这三个经常被项目拿来
/// 放**真源码**(构建脚本、只在 `dist/` 里提交源码、被 fork 过的 `vendor/`),
/// 一律按名字剪掉会静默丢文件。
const GATED_DIRS: [&str; 3] = ["build", "dist", "vendor"];

/// 产物/依赖副本的标记(只看直接子项,高置信度)。
///
/// CMake 的缓存与生成物、Go vendored 模块清单、Composer 的自动加载文件。
const ARTIFACT_MARKERS: [&str; 6] = [
    "CMakeCache.txt",
    "CMakeFiles",
    "build.ninja",
    ".ninja_log",
    "modules.txt",
    "autoload.php",
];

/// 目录里是否有产物/依赖副本标记。
fn has_artifact_markers(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        ARTIFACT_MARKERS.iter().any(|marker| *marker == name)
    })
}

/// 跑一次 `git -C <dir> <args>`,失败返回 `None`。
///
/// 用 git 的跟踪状态当"这是真源码"的证据:产物和依赖副本一般不进版本库,被跟踪
/// 的 `build/`/`dist/` 里放的多半就是源码。git 不可用(没装、不是仓库、权限不足)
/// 时返回 `None`,上层退回"按名字剪"的旧行为——探不到证据不改变语义。
fn git_output(root: &Path, args: &[&str]) -> Option<String> {
    // Windows 的长路径前缀 `\\?\` git 不认(和 detect_stale 踩过的是同一个坑)。
    let raw = root.to_string_lossy();
    let path = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 被 git 跟踪的文件(工作区相对路径,`/` 分隔,已排序)。
///
/// 一次 `git ls-files` 同时服务两件事:门控(目录里有没有源码)与 gitignore 的
/// tracked 豁免(被 `.gitignore` 忽略但确实被跟踪的文件不该丢)。
fn git_tracked_files(root: &Path) -> Option<Vec<String>> {
    // 工作区根在仓库里的相对位置(根就是仓库根时为空串)。
    let prefix = git_output(root, &["rev-parse", "--show-prefix"])?;
    let prefix = prefix.trim_end_matches(['\r', '\n']).to_string();
    let files = git_output(root, &["ls-files", "-z", "--cached"])?;
    let mut tracked: Vec<String> = files
        .split('\0')
        .filter_map(|file| file.strip_prefix(prefix.as_str()))
        .filter(|relative| !relative.is_empty())
        .map(|relative| relative.replace('\\', "/"))
        .collect();
    tracked.sort();
    tracked.dedup();
    Some(tracked)
}

/// 这些文件所在的目录集合(无尾斜杠),用于门控的 O(1) 判断。
fn directories_of(files: &[String]) -> HashSet<String> {
    let mut dirs = HashSet::new();
    for file in files {
        let mut current = file.as_str();
        while let Some((parent, _)) = current.rsplit_once('/') {
            if !dirs.insert(parent.to_string()) {
                break;
            }
            current = parent;
        }
    }
    dirs
}

/// 门控判断:返回 `(是否剪掉, 原因)`。
///
/// - 有产物标记 → 剪(它是产物);
/// - 目录里有被 git 跟踪的文件 → 保留(它是源码);
/// - 其余(没有 git、或里面没有跟踪文件)→ 剪,和旧行为一致。
fn gated_decision(
    dir: &Path,
    relative: &str,
    tracked_dirs: Option<&HashSet<String>>,
) -> (bool, &'static str) {
    if has_artifact_markers(dir) {
        return (true, "有产物标记");
    }
    match tracked_dirs {
        Some(dirs) if dirs.contains(relative) => (false, "有被 git 跟踪的文件"),
        Some(_) => (true, "没有产物标记,也没有被 git 跟踪的文件"),
        None => (true, "没有产物标记(git 不可用,按目录名剪)"),
    }
}

/// 文件路径是否被 `--include` 覆盖(看它自己与每一层父目录)。
fn path_is_included(relative: &str, include_dirs: &[String]) -> bool {
    let name = relative
        .rsplit_once('/')
        .map(|(_, name)| name)
        .unwrap_or(relative);
    if is_included(relative, name, include_dirs) {
        return true;
    }
    let mut current = relative;
    while let Some((parent, _)) = current.rsplit_once('/') {
        let name = parent
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(parent);
        if is_included(parent, name, include_dirs) {
            return true;
        }
        current = parent;
    }
    false
}

/// 相对路径是否落在某个被剪掉的目录下(`pruned` 里的项以 `/` 结尾)。
fn pruned_below(relative: &str, pruned: &[String]) -> bool {
    pruned.iter().any(|dir| relative.starts_with(dir.as_str()))
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{Extractor, FileFragment, Language, SourceFile};
    use karta_model::graph::{Confidence, Edge, NodeKind, Relation};
    use std::fs;

    struct FakeRust;

    impl Extractor for FakeRust {
        fn language(&self) -> Language {
            Language::Rust
        }

        fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
            let id = format!("{}::run", file.path);
            Ok(FileFragment {
                nodes: vec![karta_model::graph::Node {
                    id: id.clone(),
                    label: "run".into(),
                    kind: NodeKind::Function,
                    file: String::new(),
                    line: 1,
                    end_line: 2,
                    signature: Some("fn run()".into()),
                    language: Some("rust".into()),
                    doc: None,
                    deprecated: false,
                }],
                mounts: Vec::new(),
                edges: vec![Edge {
                    scope: Default::default(),
                    provenance: Default::default(),
                    src: format!("file:{}", file.path),
                    dst: id,
                    relation: Relation::Contains,
                    confidence: Confidence::Extracted,
                    file: None,
                    line: 1,
                }],
                unresolved: Vec::new(),
                ..FileFragment::default()
            })
        }
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("target")).unwrap();
        fs::write(dir.path().join("src/lib.rs"), "fn run() {}\n").unwrap();
        fs::write(dir.path().join("README.md"), "# hi\n").unwrap();
        fs::write(dir.path().join("target/generated.rs"), "fn dead() {}\n").unwrap();
        dir
    }

    /// 排除/包含/门控三条链路的行为锁定。
    mod discovery {
        use super::*;

        fn files_of(outcome: &ScanOutcome, root: &Path) -> Vec<String> {
            outcome
                .files
                .iter()
                .map(|path| {
                    path.strip_prefix(root)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect()
        }

        fn project(entries: &[(&str, &str)]) -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            for (path, contents) in entries {
                let full = dir.path().join(path);
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                fs::write(full, contents).unwrap();
            }
            dir
        }

        #[test]
        fn pruned_dirs_are_reported() {
            let dir = project(&[
                ("src/main.rs", "fn run() {}\n"),
                ("build/core.rs", "fn helper() {}\n"),
                ("target/gen.rs", "fn gen() {}\n"),
            ]);
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let outcome = scan_files(&root, &IndexOptions::default()).unwrap();
            assert_eq!(files_of(&outcome, &root), vec!["src/main.rs"]);
            assert_eq!(
                outcome.pruned_dirs,
                vec!["build/", "target/"],
                "没 git 证据时 build/ 也按名字剪"
            );
            assert!(
                outcome.skipped.is_empty(),
                "剪枝不是错误: {:?}",
                outcome.skipped
            );
        }

        #[test]
        fn include_dirs_rescue_pruned_dirs() {
            let dir = project(&[
                ("src/main.rs", "fn run() {}\n"),
                ("build/core.rs", "fn helper() {}\n"),
            ]);
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let options = IndexOptions {
                include_dirs: vec!["build".into()],
                ..Default::default()
            };
            let outcome = scan_files(&root, &options).unwrap();
            assert_eq!(
                files_of(&outcome, &root),
                vec!["build/core.rs", "src/main.rs"]
            );
            assert!(outcome.pruned_dirs.is_empty());
        }

        #[test]
        fn exclude_patterns_hit_files_and_directories() {
            let dir = project(&[
                ("src/main.rs", "fn run() {}\n"),
                ("docs/theme/bundle.js", "export function a() {}\n"),
                ("legacy/old.rs", "fn old() {}\n"),
            ]);
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let options = IndexOptions {
                exclude_patterns: vec!["docs/theme/*.js".into(), "legacy/".into()],
                ..Default::default()
            };
            let outcome = scan_files(&root, &options).unwrap();
            assert_eq!(files_of(&outcome, &root), vec!["src/main.rs"]);
            assert_eq!(outcome.excluded_files, 1, "单文件排除单独计数");
            assert_eq!(outcome.pruned_dirs, vec!["legacy/"]);
        }

        #[test]
        fn kartaignore_file_is_respected() {
            let dir = project(&[
                ("src/main.rs", "fn run() {}\n"),
                ("vendor_like/dep.rs", "fn dep() {}\n"),
                (".kartaignore", "# 自有用例\nvendor_like/\n"),
            ]);
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let outcome = scan_files(&root, &IndexOptions::default()).unwrap();
            assert_eq!(files_of(&outcome, &root), vec!["src/main.rs"]);
            assert_eq!(outcome.pruned_dirs, vec!["vendor_like/"]);
        }

        /// 测试用的 git 是否可用;不可用时相关用例直接返回(不把环境当失败)。
        fn git_ready() -> bool {
            std::process::Command::new("git")
                .arg("--version")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
        }

        fn git(dir: &Path, args: &[&str]) {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .expect("git 调用失败");
            assert!(status.status.success(), "git {args:?} 失败");
        }

        #[test]
        fn tracked_files_survive_gitignore() {
            if !git_ready() {
                return;
            }
            let dir = project(&[
                (".gitignore", "src/gen/\n"),
                ("src/main.rs", "fn run() {}\n"),
                ("src/gen/a.rs", "fn gen() {}\n"),
            ]);
            let root = std::fs::canonicalize(dir.path()).unwrap();
            git(&root, &["init", "-q", "."]);
            git(&root, &["add", ".gitignore", "src/main.rs"]);
            // 被忽略但强制入库:这正是 tracked 豁免要救的情况。
            git(&root, &["add", "-f", "src/gen/a.rs"]);

            let outcome = scan_files(&root, &IndexOptions::default()).unwrap();
            assert_eq!(
                files_of(&outcome, &root),
                vec!["src/gen/a.rs", "src/main.rs"],
                "被 .gitignore 忽略但被跟踪的文件要救回来"
            );
            assert_eq!(outcome.restored_files, 1);

            // `--no-gitignore`:忽略规则本来就关着,不需要豁免。
            let options = IndexOptions {
                respect_gitignore: false,
                ..Default::default()
            };
            let outcome = scan_files(&root, &options).unwrap();
            assert_eq!(outcome.restored_files, 0);
            assert_eq!(files_of(&outcome, &root).len(), 2);
        }

        #[test]
        fn exemption_yields_to_explicit_exclusion() {
            if !git_ready() {
                return;
            }
            let dir = project(&[
                (".gitignore", "src/gen/\n"),
                (".kartaignore", "src/gen/\n"),
                ("src/main.rs", "fn run() {}\n"),
                ("src/gen/a.rs", "fn gen() {}\n"),
            ]);
            let root = std::fs::canonicalize(dir.path()).unwrap();
            git(&root, &["init", "-q", "."]);
            git(&root, &["add", "."]);
            git(&root, &["add", "-f", "src/gen/a.rs"]);

            let outcome = scan_files(&root, &IndexOptions::default()).unwrap();
            assert_eq!(
                files_of(&outcome, &root),
                vec!["src/main.rs"],
                "用户显式排除优先于 tracked 豁免"
            );
            assert_eq!(outcome.restored_files, 0);
        }

        #[test]
        fn exemption_does_not_revive_pruned_dirs() {
            if !git_ready() {
                return;
            }
            let dir = project(&[
                ("src/main.rs", "fn run() {}\n"),
                ("target/gen.rs", "fn gen() {}\n"),
            ]);
            let root = std::fs::canonicalize(dir.path()).unwrap();
            git(&root, &["init", "-q", "."]);
            git(&root, &["add", "."]);
            let outcome = scan_files(&root, &IndexOptions::default()).unwrap();
            assert_eq!(files_of(&outcome, &root), vec!["src/main.rs"]);
            assert_eq!(outcome.pruned_dirs, vec!["target/"]);
            assert_eq!(outcome.restored_files, 0);
        }

        #[test]
        fn path_inclusion_covers_ancestors() {
            let include = vec!["src/gen".to_string()];
            assert!(path_is_included("src/gen/a.rs", &include));
            assert!(path_is_included("src/gen/deep/a.rs", &include));
            assert!(!path_is_included("src/other/a.rs", &include));
        }

        #[test]
        fn gated_dirs_need_evidence() {
            let dir = project(&[
                ("build/core.rs", "fn helper() {}\n"),
                ("dist/app.js", "export function a() {}\n"),
                ("vendor/modules.txt", "dep\n"),
                ("vendor/dep.go", "package vendor\n"),
            ]);
            let root = std::fs::canonicalize(dir.path()).unwrap();

            // 没有 git,也没有产物标记:按名字剪(旧行为),但要报告。
            let outcome = scan_files(&root, &IndexOptions::default()).unwrap();
            assert!(outcome.files.is_empty());
            assert_eq!(
                outcome.pruned_dirs,
                vec!["build/", "dist/", "vendor/"],
                "无证据时按名字剪"
            );

            // 有产物标记的 vendor 即使被跟踪也要剪。
            let (prune, reason) = gated_decision(&root.join("vendor"), "vendor", None);
            assert!(prune, "有 modules.txt 就是依赖副本: {reason}");

            // 被跟踪的 build/dist:保留。
            let tracked = HashSet::from(["build".to_string(), "dist".to_string()]);
            let (prune, reason) = gated_decision(&root.join("build"), "build", Some(&tracked));
            assert!(!prune, "{reason}");
            let (prune, _) = gated_decision(&root.join("dist"), "dist", Some(&tracked));
            assert!(!prune);
        }

        #[test]
        fn is_included_matches_name_or_path_prefix() {
            let include = vec!["build".into(), "third_party/lib".into()];
            assert!(is_included("a/build", "build", &include));
            assert!(is_included("third_party/lib", "lib", &include));
            assert!(is_included("third_party/lib/inner", "inner", &include));
            assert!(!is_included("third_party/libx", "libx", &include));
            assert!(!is_included("src", "src", &include));
        }
    }

    #[test]
    fn scans_code_files_and_skips_excluded_dirs() {
        let dir = fixture();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let outcome = scan_files(&root, &IndexOptions::default()).unwrap();
        let names: Vec<String> = outcome
            .files
            .iter()
            .map(|path| {
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(names, vec!["src/lib.rs"]);
    }

    #[test]
    fn builds_file_nodes_and_extractor_fragment() {
        let dir = fixture();
        let mut registry = ExtractorRegistry::new();
        registry.register(Box::new(FakeRust));
        let (graph, manifest) =
            build_index(dir.path(), &IndexOptions::default(), &registry).unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(graph.node_count(), 2);
        assert_eq!(graph.edge_count(), 1);
        assert!(graph.node("file:src/lib.rs").is_some());
        assert!(graph.node("src/lib.rs::run").is_some());
        assert_eq!(graph.node("src/lib.rs::run").unwrap().file, "src/lib.rs");
    }

    #[test]
    fn builds_file_nodes_without_extractors() {
        let dir = fixture();
        let registry = ExtractorRegistry::new();
        let (graph, manifest) =
            build_index(dir.path(), &IndexOptions::default(), &registry).unwrap();
        assert_eq!(manifest.extractor, "none");
        assert_eq!(graph.node_count(), 1);
        assert_eq!(graph.edge_count(), 0);
    }

    #[test]
    fn manifest_provider_builds_hierarchy_and_exact_dependencies() {
        struct Provider;
        impl ManifestProvider for Provider {
            fn name(&self) -> &'static str {
                "test"
            }

            fn load(&self, _root: &Path, _paths: &[PathBuf]) -> Result<ManifestModel> {
                Ok(ManifestModel {
                    packages: vec![
                        karta_model::hierarchy::PackageDescriptor {
                            id: "pkg:crates/a".into(),
                            label: "a".into(),
                            root_path: "crates/a".into(),
                            language: Some("rust".into()),
                            entry_file: Some("crates/a/src/lib.rs".into()),
                        },
                        karta_model::hierarchy::PackageDescriptor {
                            id: "pkg:crates/b".into(),
                            label: "b".into(),
                            root_path: "crates/b".into(),
                            language: Some("rust".into()),
                            entry_file: Some("crates/b/src/main.rs".into()),
                        },
                    ],
                    dependencies: vec![karta_model::hierarchy::ManifestDependency {
                        src_package: "pkg:crates/a".into(),
                        dst_package: "pkg:crates/b".into(),
                        scope: karta_model::graph::EdgeScope::Production,
                    }],
                    warnings: Vec::new(),
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        for (path, source) in [
            ("crates/a/src/lib.rs", "pub fn a() {}\n"),
            ("crates/b/src/main.rs", "fn main() {}\n"),
            ("crates/a/Cargo.toml", "[package]\nname='a'\n"),
            ("crates/b/Cargo.toml", "[package]\nname='b'\n"),
        ] {
            let full = dir.path().join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, source).unwrap();
        }
        let result = build_index_cached_with_artifacts_and_manifests(
            dir.path(),
            &IndexOptions::default(),
            &ExtractorRegistry::new(),
            &ArtifactRegistry::new(),
            Some(&Provider),
            &IndexCache::default(),
        )
        .unwrap();
        let dependency = result
            .graph
            .edges()
            .iter()
            .find(|edge| edge.relation == Relation::ManifestDep)
            .expect("清单依赖边");
        assert_eq!(dependency.src, "file:crates/a/src/lib.rs");
        assert_eq!(dependency.dst, "file:crates/b/src/main.rs");
        assert_eq!(dependency.provenance, Provenance::ExactCompiler);
        assert!(result.graph.hierarchy().iter().any(|unit| {
            unit.id == "pkg:crates/a"
                && unit.kind == karta_model::hierarchy::PhysicalUnitKind::Package
        }));
        let file = GraphFile::from_graph(&result.graph, "/repo");
        let restored = file.to_graph().unwrap();
        assert_eq!(restored.hierarchy(), result.graph.hierarchy());
    }

    #[test]
    fn module_resolutions_survive_incremental_reuse() {
        struct ImportExtractor;
        impl Extractor for ImportExtractor {
            fn language(&self) -> Language {
                Language::Rust
            }

            fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
                let unresolved = if file.path == "src/app.rs" {
                    vec![UnresolvedRef {
                        src: "file:src/app.rs".into(),
                        relation: Relation::Imports,
                        name: "@app/util".into(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.into(),
                        line: 1,
                        scope: karta_model::graph::EdgeScope::Production,
                        provenance: Provenance::HeuristicAst,
                    }]
                } else {
                    Vec::new()
                };
                Ok(FileFragment {
                    nodes: Vec::new(),
                    edges: Vec::new(),
                    unresolved,
                    ..FileFragment::default()
                })
            }
        }
        struct Provider;
        impl ManifestProvider for Provider {
            fn name(&self) -> &'static str {
                "resolver-test"
            }

            fn load(&self, _root: &Path, _paths: &[PathBuf]) -> Result<ManifestModel> {
                Ok(ManifestModel::default())
            }

            fn resolve_modules(
                &self,
                _root: &Path,
                _manifests: &[PathBuf],
                _source_files: &[PathBuf],
                imports: &[UnresolvedRef],
            ) -> Result<Vec<ModuleResolution>> {
                Ok(imports
                    .iter()
                    .map(|import| ModuleResolution {
                        importer: import.src.clone(),
                        specifier: import.name.clone(),
                        target: "src/util.rs".into(),
                        provenance: Provenance::StaticNormalized,
                    })
                    .collect())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/app.rs"), "use app::util;\n").unwrap();
        fs::write(dir.path().join("src/util.rs"), "pub fn util() {}\n").unwrap();
        let mut registry = ExtractorRegistry::new();
        registry.register(Box::new(ImportExtractor));
        let build = |cache: &IndexCache| {
            build_index_cached_with_artifacts_and_manifests(
                dir.path(),
                &IndexOptions::default(),
                &registry,
                &ArtifactRegistry::new(),
                Some(&Provider),
                cache,
            )
            .unwrap()
        };
        let first = build(&IndexCache::default());
        let edge = first
            .graph
            .edges()
            .iter()
            .find(|edge| edge.relation == Relation::Imports && edge.src == "file:src/app.rs")
            .expect("索引期解析的直接导入边");
        assert_eq!(edge.dst, "file:src/util.rs");
        assert_eq!(edge.provenance, Provenance::StaticNormalized);
        assert!(first.dropped.is_empty());
        assert!(first.unresolved.iter().any(|reference| {
            reference.relation == Relation::Imports && reference.name == "@app/util"
        }));

        let cache = IndexCache {
            graph: Some(GraphFile::from_parts(
                &first.graph,
                &first.manifest.root,
                first.unresolved.clone(),
            )),
            manifest: Some(first.manifest.clone()),
            warnings: Vec::new(),
        };
        let second = build(&cache);
        assert_eq!(second.manifest.stats.parsed, 0);
        assert_eq!(second.manifest.stats.reused, 2);
        assert!(second.graph.edges().iter().any(|edge| {
            edge.relation == Relation::Imports
                && edge.src == "file:src/app.rs"
                && edge.dst == "file:src/util.rs"
        }));
    }

    #[test]
    fn module_targets_accept_the_root_token_only() {
        assert!(safe_module_target("./"), "工作区根包用 `./` 表示");
        for rejected in ["", ".", "..", "/", "./a", "../a", "a/./b", "a/../b", "\\a"] {
            assert!(!safe_module_target(rejected), "`{rejected}` 不是合法目标");
        }
        assert!(safe_module_target("pkg/util/"));
        assert!(safe_module_target("src/pkg.rs"));
    }

    /// Go 工作区根包:解析器给 `./`,主线落稳定包节点 `dir:.` 并 `contains` 根目录文件。
    #[test]
    fn workspace_root_package_maps_to_stable_dir_node() {
        struct GoImports;
        impl Extractor for GoImports {
            fn language(&self) -> Language {
                Language::Go
            }

            fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
                let unresolved = if file.path == "cmd/main.go" {
                    vec![UnresolvedRef {
                        src: "file:cmd/main.go".into(),
                        relation: Relation::Imports,
                        name: "example.com/app".into(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.into(),
                        line: 3,
                        scope: karta_model::graph::EdgeScope::Production,
                        provenance: Provenance::HeuristicAst,
                    }]
                } else {
                    Vec::new()
                };
                Ok(FileFragment {
                    unresolved,
                    ..FileFragment::default()
                })
            }
        }
        struct RootProvider;
        impl ManifestProvider for RootProvider {
            fn name(&self) -> &'static str {
                "root-package-test"
            }

            fn load(&self, _root: &Path, _paths: &[PathBuf]) -> Result<ManifestModel> {
                Ok(ManifestModel::default())
            }

            fn resolve_modules(
                &self,
                _root: &Path,
                _manifests: &[PathBuf],
                _source_files: &[PathBuf],
                imports: &[UnresolvedRef],
            ) -> Result<Vec<ModuleResolution>> {
                Ok(imports
                    .iter()
                    .map(|import| ModuleResolution {
                        importer: import.src.clone(),
                        specifier: import.name.clone(),
                        target: ROOT_DIRECTORY_TARGET.into(),
                        provenance: Provenance::StaticNormalized,
                    })
                    .collect())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("cmd")).unwrap();
        fs::write(dir.path().join("app.go"), "package app\n").unwrap();
        fs::write(dir.path().join("cmd/main.go"), "package main\n").unwrap();
        let mut registry = ExtractorRegistry::new();
        registry.register(Box::new(GoImports));
        let result = build_index_cached_with_artifacts_and_manifests(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &ArtifactRegistry::new(),
            Some(&RootProvider),
            &IndexCache::default(),
        )
        .unwrap();
        let graph = &result.graph;
        let edge = graph
            .edges()
            .iter()
            .find(|edge| edge.relation == Relation::Imports && edge.src == "file:cmd/main.go")
            .expect("根包导入边");
        assert_eq!(edge.dst, "dir:.", "根包落稳定目录节点");
        assert_eq!(edge.provenance, Provenance::StaticNormalized);
        assert_eq!(edge.line, 3);
        let node = graph.node("dir:.").expect("根包节点");
        assert_eq!(node.kind, NodeKind::Module);
        assert_eq!(node.label, ".");
        assert_eq!(node.file, "./", "根目录形态用 `./`,不是 `/`");
        let contains: Vec<&str> = graph
            .out_edges("dir:.")
            .filter(|edge| edge.relation == Relation::Contains)
            .map(|edge| edge.dst.as_str())
            .collect();
        assert_eq!(
            contains,
            ["file:app.go"],
            "只有根目录下的文件属于根包(空根键)"
        );
        assert!(graph.validate().is_empty(), "图必须自洽");
    }

    #[test]
    fn manifest_roundtrip() {
        let dir = fixture();
        let manifest = IndexManifest::new(dir.path(), "none");
        let path = dir.path().join(".karta/manifest.json");
        manifest.save_atomic(&path).unwrap();
        let loaded = IndexManifest::load(&path).unwrap();
        assert_eq!(loaded.root, manifest.root);
    }

    #[test]
    fn old_manifest_without_lines_deserializes() {
        let dir = fixture();
        let path = dir.path().join("old-manifest.json");
        fs::write(
            &path,
            r#"{
                "schema": 1,
                "extractor": "none",
                "root": "old-root",
                "generated_at_ms": 0,
                "files": {
                    "src/lib.rs": { "size": 12, "mtime_ms": 34 }
                }
            }"#,
        )
        .unwrap();

        let loaded = IndexManifest::load(&path).unwrap();
        assert_eq!(loaded.files["src/lib.rs"].lines, 0);
        assert_eq!(loaded.schema, crate::manifest::MANIFEST_SCHEMA_VERSION);
    }
    // ---- 增量重建 ---------------------------------------------------------

    /// 把一次构建的产物包成下一次构建的缓存。
    fn cache_of(result: &IndexResult, root: &std::path::Path) -> IndexCache {
        // 必须和 `build_index_cached_*` 同口径:`manifest.root` 记的是 `canonicalize`
        // 之后的根,而复用闸门直接比较 `graph.root == manifest.root`。缓存里沿用调用方
        // 的原始根,只在「原始根恰好等于规范根」时才碰巧一致;CI 上 tempdir 不是这样
        // (macOS `/var/…`→`/private/var/…`,Windows 8.3 短名 `RUNNER~1`→`runneradmin`),
        // 于是整套缓存静默失效、所有文件重新解析。
        let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        IndexCache {
            graph: Some(GraphFile::from_parts(
                &result.graph,
                &display_path(&canonical),
                result.unresolved.clone(),
            )),
            manifest: Some(result.manifest.clone()),
            warnings: Vec::new(),
        }
    }

    /// 测试用解析器:每行 `fn <name>` 产出符号,`call <name>` 产出一条未解析调用。
    ///
    /// 用最小脚本格式替代 Rust 语法,把"引用复用 + 全量重链"单独测出来。
    struct Scripted;

    impl Extractor for Scripted {
        fn language(&self) -> Language {
            Language::Rust
        }

        fn extract(&self, file: &SourceFile<'_>) -> Result<FileFragment> {
            let mut fragment = FileFragment::default();
            for (index, line) in file.source.lines().enumerate() {
                let line = line.trim();
                let line_no = index as u32 + 1;
                if let Some(name) = line.strip_prefix("fn ") {
                    fragment.nodes.push(karta_model::graph::Node {
                        id: format!("{}::{}", file.path, name.trim()),
                        label: name.trim().into(),
                        kind: NodeKind::Function,
                        file: file.path.into(),
                        line: line_no,
                        end_line: line_no,
                        signature: None,
                        language: Some("rust".into()),
                        doc: None,
                        deprecated: false,
                    });
                    fragment
                        .flow_facts
                        .raw_effects
                        .push(karta_model::pipeline::RawEffect {
                            fn_id: format!("{}::{}", file.path, name.trim()),
                            kind: karta_model::pipeline::EffectKind::CacheRead,
                            resource: format!("cache:{name}"),
                            file: file.path.into(),
                            line: line_no,
                            ..karta_model::pipeline::RawEffect::default()
                        });
                } else if let Some(name) = line.strip_prefix("call ") {
                    let src = fragment
                        .nodes
                        .first()
                        .map(|node| node.id.clone())
                        .unwrap_or_else(|| format!("file:{}", file.path));
                    fragment.unresolved.push(UnresolvedRef {
                        scope: Default::default(),
                        provenance: Default::default(),
                        src,
                        relation: Relation::Calls,
                        name: name.trim().into(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.into(),
                        line: line_no,
                    });
                }
            }
            Ok(fragment)
        }
    }

    /// 测试用解析器:永远失败。
    struct Failing;

    impl Extractor for Failing {
        fn language(&self) -> Language {
            Language::Rust
        }

        fn extract(&self, _file: &SourceFile<'_>) -> Result<FileFragment> {
            Err(KartaError::Unsupported("故意失败".into()))
        }
    }

    /// 测试用解析器:直接 panic,验证索引层的隔离。
    struct Panicking;

    impl Extractor for Panicking {
        fn language(&self) -> Language {
            Language::Rust
        }

        fn extract(&self, _file: &SourceFile<'_>) -> Result<FileFragment> {
            panic!("解析器炸了")
        }
    }

    fn registry_of(extractor: impl Extractor + 'static) -> ExtractorRegistry {
        let mut registry = ExtractorRegistry::new();
        registry.register(Box::new(extractor));
        registry
    }

    fn scripted_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/a.rs"), "fn a\n").unwrap();
        fs::write(dir.path().join("src/b.rs"), "fn b\n").unwrap();
        fs::write(dir.path().join("src/c.rs"), "fn c\ncall a\n").unwrap();
        dir
    }

    fn has_edge(graph: &Graph, src: &str, relation: Relation, dst: &str) -> bool {
        graph
            .out_edges(src)
            .any(|edge| edge.relation == relation && edge.dst == dst)
    }

    #[test]
    fn cache_survives_non_canonical_root_form() {
        // 复用闸门直接比较 `graph.root == manifest.root`(build_index_cached_* 里的
        // `reuse` 判定)。`manifest.root` 由 `build_index_cached_*` 内部 `canonicalize`
        // 之后写下,而 `cache_of` 用的是调用方给的原始根 —— 两者只在「原始根恰好等于
        // 规范根」时才一致。CI 上 tempdir 不是:macOS 是 `/var/…` → `/private/var/…`,
        // Windows 是 8.3 短名 `RUNNER~1` → `runneradmin`。此时整套缓存静默失效,
        // 所有文件重新解析(CI 上 11 条增量用例齐挂,本地却全过)。
        let dir = scripted_workspace();
        let registry = registry_of(Scripted);
        // 等价但未规范化的根:`..` 会被 `canonicalize` 消掉,`display_path` 不会。
        let alias = dir.path().join("..").join(dir.path().file_name().unwrap());
        assert_ne!(
            display_path(&alias),
            display_path(&std::fs::canonicalize(dir.path()).unwrap()),
            "夹具必须真的构成非规范写法,否则测不到东西"
        );

        // 全程只用这一个写法,和 CI 上「调用方给的 tempdir」一致。
        let first = build_index_cached(
            &alias,
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();
        assert_eq!(first.manifest.stats.parsed, 3);

        let cache = cache_of(&first, &alias);
        let second =
            build_index_cached(&alias, &IndexOptions::default(), &registry, &cache).unwrap();
        assert_eq!(
            second.manifest.stats.parsed, 0,
            "同一目录的非规范写法不该让缓存整体失效"
        );
        assert_eq!(second.manifest.stats.reused, 3);
    }

    #[test]
    fn incremental_rebuild_reuses_unchanged_files() {
        let dir = scripted_workspace();
        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();
        assert!(has_edge(
            &first.graph,
            "src/c.rs::c",
            Relation::Calls,
            "src/a.rs::a"
        ));

        let cache = cache_of(&first, dir.path());
        let second =
            build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache).unwrap();

        assert_eq!(
            second.manifest.stats.parsed, 0,
            "没有文件变化就不该重新解析"
        );
        assert_eq!(second.manifest.stats.reused, 3);
        assert_eq!(second.manifest.stats.removed, 0);
        assert_eq!(second.graph.node_count(), first.graph.node_count());
        assert_eq!(second.graph.edge_count(), first.graph.edge_count());
        assert_eq!(
            serde_json::to_string(&second.graph.flow_index).unwrap(),
            serde_json::to_string(&first.graph.flow_index).unwrap(),
            "未改文件的 FlowFileFacts 复用后，派生流程索引必须字节一致"
        );
        assert!(has_edge(
            &second.graph,
            "src/c.rs::c",
            Relation::Calls,
            "src/a.rs::a"
        ));
    }

    #[test]
    fn incremental_rebuild_reparses_only_changed_file() {
        let dir = scripted_workspace();
        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();

        fs::write(dir.path().join("src/b.rs"), "fn renamed\n").unwrap();
        let cache = cache_of(&first, dir.path());
        let second =
            build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache).unwrap();

        assert_eq!(second.manifest.stats.parsed, 1);
        assert_eq!(second.manifest.stats.reused, 2);
        assert!(second.graph.node("src/b.rs::b").is_none());
        assert!(second.graph.node("src/b.rs::renamed").is_some());
    }

    #[test]
    fn file_loc_survives_incremental_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/a.rs"), "fn a\n// a2\n// a3\n").unwrap();
        fs::write(dir.path().join("src/b.rs"), "fn b\n// b2\n").unwrap();
        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();

        fn file_node<'a>(graph: &'a Graph, path: &str) -> &'a Node {
            graph.node(&format!("file:{path}")).unwrap()
        }
        assert_eq!(file_node(&first.graph, "src/a.rs").end_line, 3);
        assert_eq!(file_node(&first.graph, "src/b.rs").end_line, 2);
        assert_eq!(
            file_node(&first.graph, "src/a.rs").language.as_deref(),
            Some("rust")
        );
        assert_eq!(first.manifest.files["src/a.rs"].lines, 3);
        assert_eq!(first.manifest.files["src/b.rs"].lines, 2);

        fs::write(dir.path().join("src/b.rs"), "fn b\n// b2\ncall a\n// b4\n").unwrap();
        let cache = cache_of(&first, dir.path());
        let second =
            build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache).unwrap();

        assert_eq!(second.manifest.stats.parsed, 1);
        assert_eq!(second.manifest.stats.reused, 1);
        assert_eq!(file_node(&second.graph, "src/a.rs").end_line, 3);
        assert_eq!(file_node(&second.graph, "src/b.rs").end_line, 4);
        assert_eq!(second.manifest.files["src/a.rs"].lines, 3);
        assert_eq!(second.manifest.files["src/b.rs"].lines, 4);
    }

    #[test]
    fn incremental_rebuild_drops_removed_files() {
        let dir = scripted_workspace();
        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();
        assert!(first.graph.node("file:src/b.rs").is_some());

        fs::remove_file(dir.path().join("src/b.rs")).unwrap();
        let cache = cache_of(&first, dir.path());
        let second =
            build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache).unwrap();

        assert_eq!(second.manifest.stats.removed, 1);
        assert!(second.graph.node("file:src/b.rs").is_none());
        assert!(second.graph.node("src/b.rs::b").is_none());
        assert!(!second.manifest.files.contains_key("src/b.rs"));
    }

    #[test]
    fn content_hash_avoids_reparse_when_only_mtime_changes() {
        let dir = scripted_workspace();
        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();
        let mut cache = cache_of(&first, dir.path());
        // 模拟 git checkout 造成的 mtime 抖动:内容没变,时间戳变了。
        let stamp = cache
            .manifest
            .as_mut()
            .unwrap()
            .files
            .get_mut("src/a.rs")
            .unwrap();
        assert!(!stamp.hash.is_empty(), "内容戳应该被写入");
        stamp.mtime_ms = stamp.mtime_ms.wrapping_add(5_000);

        let second =
            build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache).unwrap();
        assert_eq!(second.manifest.stats.parsed, 0);
        assert_eq!(second.manifest.stats.reused, 3);
    }

    /// 把文件的 `mtime` 钉到指定时刻:构造"同 size + 同 mtime"对抗夹具用。
    fn set_mtime(path: &Path, time: std::time::SystemTime) {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("打开文件设置 mtime");
        file.set_modified(time).expect("设置 mtime");
    }

    /// `NotFound` 是确定性结论,必须交出去——即便早先读到过字节,也不能当"当前快照"。
    #[test]
    fn consistent_read_propagates_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let error =
            read_source_consistent(&dir.path().join("gone.rs")).expect_err("缺失文件必须报错");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    /// 老清单没写 `racy` 位时,`generated_at_ms` 必须兜底:与清单同窗落盘的文件仍要复核内容。
    #[test]
    fn detect_stale_falls_back_to_manifest_generated_at() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        let source = dir.path().join("src/a.rs");
        fs::write(&source, "fn alpha\n").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        set_mtime(&source, old);
        let options = IndexOptions::default();
        let (_, mut manifest) =
            build_index(dir.path(), &options, &ExtractorRegistry::new()).expect("索引");
        // 伪造"老清单":元数据一致、`racy = false`、哈希是错的,且 `generated_at_ms`
        // 落在该文件 mtime 的竞态窗内(老版本不会写 `racy` 位)。
        let stamp = manifest.files.get_mut("src/a.rs").expect("文件戳");
        stamp.racy = false;
        stamp.hash = "0123456789abcdef".into();
        manifest.generated_at_ms = stamp.mtime_ms;
        let stale = detect_stale(dir.path(), &options, &manifest).expect("检测");
        assert_eq!(
            stale.changed, 1,
            "generated_at 兜底必须逼出内容复核: {stale:?}"
        );
    }

    /// 0 字节文件命中元数据快捷(不再为"确认还是空的"读盘)。
    ///
    /// 用 Windows 独占句柄构造"读必定失败":命中快捷即证明没有读盘。
    #[cfg(windows)]
    #[test]
    fn zero_byte_file_takes_the_metadata_shortcut() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("empty.rs");
        fs::write(&source, "").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        set_mtime(&source, old);
        let duration = fs::metadata(&source)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap();
        let mut stamps = BTreeMap::new();
        stamps.insert(
            "empty.rs".to_string(),
            FileStamp {
                size: 0,
                mtime_ms: duration.as_millis() as u64,
                mtime_subms_ns: duration.subsec_nanos() % 1_000_000,
                hash: content_hash(b""),
                lines: 0,
                racy: false,
            },
        );
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&source)
            .expect("独占打开");
        let outcome = process_file(
            &source,
            "empty.rs",
            &ExtractorRegistry::new(),
            &ArtifactRegistry::new(),
            Some(&stamps),
            now_ms(),
            None,
        );
        assert!(
            matches!(outcome, FileOutcome::Reused { .. }),
            "0 字节文件必须走元数据快捷(读盘会因独占锁失败)"
        );
    }

    #[test]
    fn consistent_read_returns_stable_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.rs");
        fs::write(&path, "fn alpha\n").unwrap();

        let read = read_source_consistent(&path).expect("一致性读");
        assert!(read.stable, "静止文件必须读到稳定快照");
        assert_eq!(read.attempts, 1);
        assert_eq!(read.size, 9);
        assert_eq!(read.bytes, b"fn alpha\n");
        let (text, lossy) = read.decode();
        assert_eq!(text, "fn alpha\n");
        assert!(!lossy);

        // 非法编码不能被丢弃:按替换字符解码后继续解析(行号与符号不受影响)。
        fs::write(&path, [b"fn ".as_slice(), &[0xff, 0xfe], b"\n"].concat()).unwrap();
        let read = read_source_consistent(&path).expect("一致性读");
        let (text, lossy) = read.decode();
        assert!(lossy, "非法 UTF-8 必须标 lossy");
        assert!(text.contains('\u{fffd}'), "text={text:?}");
    }

    #[test]
    fn consistent_read_reports_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let error = read_source_consistent(&dir.path().join("missing.rs")).expect_err("缺失文件");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn consistent_read_retries_while_writer_is_active() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hot.rs");
        let payload = |round: usize| format!("fn hot{round}\n// {}\n", "x".repeat(round % 37 + 1));
        let payloads: Vec<Vec<u8>> = (0..64).map(|round| payload(round).into_bytes()).collect();
        fs::write(&path, &payloads[0]).unwrap();
        let stop = AtomicBool::new(false);
        let target = path.as_path();

        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                let mut round = 0usize;
                while !stop.load(Ordering::Relaxed) {
                    // 截断后写入(非原子保存)正是要防的半写来源。
                    fs::write(target, &payloads[round % payloads.len()]).expect("写");
                    round += 1;
                }
            });
            for _ in 0..40 {
                let read = read_source_consistent(target).expect("写入中的文件也必须给出内容");
                assert!(
                    (1..=READ_ATTEMPTS as u32).contains(&read.attempts),
                    "attempts={} 越界",
                    read.attempts
                );
                assert_eq!(read.size, read.bytes.len() as u64);
                if read.stable && !read.racy {
                    // 语义保证:稳定的、已离开竞态窗的读必须是某一版完整内容。
                    assert!(
                        payloads.contains(&read.bytes),
                        "稳定读出了半成品: {:?}",
                        String::from_utf8_lossy(&read.bytes)
                    );
                }
            }
            stop.store(true, Ordering::Relaxed);
            writer.join().expect("写线程");
        });
    }

    #[test]
    fn racy_same_size_mtime_still_detects_inplace_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        let source = dir.path().join("src/a.rs");
        fs::write(&source, "fn alpha\n").unwrap();
        // 未来 mtime 让"竞态窗"判定不依赖机器速度:必然落在窗内。
        let stamped = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        set_mtime(&source, stamped);

        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();
        assert!(first.graph.node("src/a.rs::alpha").is_some());
        let stamp = first.manifest.files["src/a.rs"].clone();
        assert!(stamp.racy, "刚写过的文件必须标 racy");
        let meta = metadata_consistent(&source).expect("元数据");
        assert!(
            stamp.matches_metadata(meta.size, meta.mtime_ms, meta.mtime_subms_ns),
            "元数据必须与磁盘完全一致,否则测到的不是 racy 守卫"
        );

        // 等字节原地覆写:size 与 mtime 都不变,只有内容变了。
        fs::write(&source, "fn omega\n").unwrap();
        set_mtime(&source, stamped);
        let meta = metadata_consistent(&source).expect("元数据");
        assert!(stamp.matches_metadata(meta.size, meta.mtime_ms, meta.mtime_subms_ns));

        let second = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &cache_of(&first, dir.path()),
        )
        .unwrap();
        assert_eq!(
            second.manifest.stats.parsed, 1,
            "racy 条目必须跳过元数据短路并读盘复核"
        );
        assert!(
            second.graph.node("src/a.rs::omega").is_some(),
            "同 size + 同 mtime 的原地覆写必须被检出"
        );
        assert!(second.graph.node("src/a.rs::alpha").is_none());
        assert!(second.graph.validate().is_empty());
        assert!(
            second.manifest.files["src/a.rs"].racy,
            "仍在竞态窗内的新戳必须继续标 racy,等下一次读盘复核"
        );
    }

    #[test]
    fn racy_manifest_same_size_mtime_forces_full_rebuild() {
        let dir = scripted_workspace();
        let manifest_path = dir.path().join("Cargo.toml");
        fs::write(
            &manifest_path,
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let stamped = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        set_mtime(&manifest_path, stamped);

        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();
        let first_manifest_stamp = first.manifest.manifests["Cargo.toml"].clone();
        assert!(first_manifest_stamp.racy, "刚写过的清单必须标 racy");
        assert_eq!(first.manifest.stats.parsed, 3);

        // 等字节改写清单(0.1.0 → 0.2.0),mtime 保持不动。
        fs::write(
            &manifest_path,
            "[package]\nname = \"demo\"\nversion = \"0.2.0\"\n",
        )
        .unwrap();
        set_mtime(&manifest_path, stamped);
        let second = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &cache_of(&first, dir.path()),
        )
        .unwrap();

        assert_eq!(
            second.manifest.stats.parsed, 3,
            "清单内容变化必须让全部分片重建"
        );
        assert_eq!(second.manifest.stats.reused, 0);
        assert_ne!(
            second.manifest.manifests["Cargo.toml"].hash, first_manifest_stamp.hash,
            "清单内容戳必须已更新"
        );
    }

    #[test]
    fn detect_stale_rechecks_racy_stamps_by_content() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        let source = dir.path().join("src/a.rs");
        fs::write(&source, "fn alpha\n").unwrap();
        let stamped = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        set_mtime(&source, stamped);
        let (_, manifest) = build_index(
            dir.path(),
            &IndexOptions::default(),
            &ExtractorRegistry::new(),
        )
        .expect("索引");
        assert!(manifest.files["src/a.rs"].racy);

        // 等字节原地覆写,mtime 不变:只比元数据会漏检,racy 必须逼出内容复核。
        fs::write(&source, "fn omega\n").unwrap();
        set_mtime(&source, stamped);
        let stale = detect_stale(dir.path(), &IndexOptions::default(), &manifest).expect("检测");
        assert_eq!(stale.changed, 1, "racy 条目必须靠内容复核检出: {stale:?}");
        assert_eq!(stale.sample, vec!["src/a.rs".to_string()]);
    }

    #[test]
    fn new_ambiguous_symbol_invalidates_previous_inferred_edge() {
        let dir = scripted_workspace();
        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .unwrap();
        assert!(has_edge(
            &first.graph,
            "src/c.rs::c",
            Relation::Calls,
            "src/a.rs::a"
        ));

        // 新增一个同名符号:旧文件的引用被复用,但链接阶段必须重跑并丢掉多义边。
        fs::write(dir.path().join("src/d.rs"), "fn a\n").unwrap();
        let cache = cache_of(&first, dir.path());
        let second =
            build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache).unwrap();

        assert_eq!(second.manifest.stats.parsed, 1, "只有新文件需要解析");
        assert_eq!(second.manifest.stats.reused, 3);
        assert!(
            !has_edge(&second.graph, "src/c.rs::c", Relation::Calls, "src/a.rs::a"),
            "新增同名符号后,旧的 INFERRED 边必须被撤销"
        );
        assert!(second.manifest.link.ambiguous >= 1);
    }

    #[test]
    fn parse_failure_keeps_old_fragment() {
        let dir = scripted_workspace();
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry_of(Scripted),
            &IndexCache::default(),
        )
        .unwrap();

        // 触碰 a.rs 让它必须重解析,但这次解析器报错。
        fs::write(dir.path().join("src/a.rs"), "fn a\nfn broken\n").unwrap();
        let cache = cache_of(&first, dir.path());
        let second = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry_of(Failing),
            &cache,
        )
        .unwrap();

        assert_eq!(second.manifest.stats.failed, 1);
        assert!(
            second.graph.node("src/a.rs::a").is_some(),
            "解析失败要保留旧分片"
        );
        assert!(
            !second.manifest.files.contains_key("src/a.rs"),
            "失败的文件不写新戳,下次构建会重试"
        );
        assert!(
            second
                .manifest
                .warnings
                .iter()
                .any(|warning| warning.contains("解析失败"))
        );
    }

    #[test]
    fn parser_panic_is_isolated_and_keeps_old_fragment() {
        let dir = scripted_workspace();
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry_of(Scripted),
            &IndexCache::default(),
        )
        .unwrap();

        fs::write(dir.path().join("src/a.rs"), "fn a\nfn changed\n").unwrap();
        let cache = cache_of(&first, dir.path());
        let second = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry_of(Panicking),
            &cache,
        )
        .unwrap();

        assert_eq!(second.manifest.stats.failed, 1);
        assert!(second.graph.node("src/a.rs::a").is_some());
        assert!(
            second
                .manifest
                .warnings
                .iter()
                .any(|warning| warning.contains("panic")),
            "panic 要留下明确警告"
        );
    }

    #[test]
    fn different_extractor_set_forces_full_rebuild() {
        let dir = scripted_workspace();
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry_of(Scripted),
            &IndexCache::default(),
        )
        .unwrap();
        let cache = cache_of(&first, dir.path());
        let empty = ExtractorRegistry::new();
        let second =
            build_index_cached(dir.path(), &IndexOptions::default(), &empty, &cache).unwrap();

        assert_eq!(second.manifest.stats.parsed, 0);
        assert_eq!(second.manifest.stats.reused, 0);
        assert_eq!(second.graph.node_count(), 3, "只剩文件节点");
    }

    #[test]
    fn corrupt_cache_falls_back_to_full_build() {
        let dir = scripted_workspace();
        fs::create_dir_all(dir.path().join(".karta")).unwrap();
        fs::write(dir.path().join(".karta/graph.json"), "{ 这不是 JSON").unwrap();
        fs::write(dir.path().join(".karta/manifest.json"), "{ 也不是").unwrap();
        let cache = IndexCache::load(
            &dir.path().join(".karta/graph.json"),
            &dir.path().join(".karta/manifest.json"),
        );
        assert!(cache.graph.is_none());
        assert!(cache.manifest.is_none());
        assert_eq!(cache.warnings.len(), 2);

        let result = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry_of(Scripted),
            &cache,
        )
        .unwrap();
        assert_eq!(result.manifest.stats.parsed, 3);
        assert!(result.graph.node("src/a.rs::a").is_some());
        assert!(
            result
                .manifest
                .warnings
                .iter()
                .any(|warning| warning.contains("忽略上次"))
        );
    }

    #[test]
    fn missing_cache_files_are_silent() {
        let dir = scripted_workspace();
        let cache = IndexCache::load(
            &dir.path().join(".karta/graph.json"),
            &dir.path().join(".karta/manifest.json"),
        );
        assert!(cache.graph.is_none());
        assert!(cache.manifest.is_none());
        assert!(cache.warnings.is_empty(), "首次索引不该有噪声警告");
    }
    // ---- 并发与取消 -------------------------------------------------------

    /// 图的完整指纹(节点 ID + 边四元组,排序后)。
    fn graph_signature(graph: &Graph) -> (Vec<String>, Vec<String>) {
        let mut nodes: Vec<String> = graph.nodes().map(|node| node.id.clone()).collect();
        nodes.sort();
        let mut edges: Vec<String> = graph
            .edges()
            .iter()
            .map(|edge| {
                format!(
                    "{}|{}|{}|{}|{}",
                    edge.src,
                    edge.relation.as_str(),
                    edge.dst,
                    edge.line,
                    edge.confidence.as_str()
                )
            })
            .collect();
        edges.sort();
        (nodes, edges)
    }

    /// 多文件工作区:每个文件一个符号 + 一条引用,足够触发跨文件链接。
    fn parallel_workspace(files: usize) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        for index in 0..files {
            fs::write(
                dir.path().join(format!("src/m{index}.rs")),
                format!("fn item{index}\ncall item{}\n", index + 1),
            )
            .unwrap();
        }
        fs::write(dir.path().join("src/last.rs"), "fn tail\n").unwrap();
        dir
    }

    #[test]
    fn detect_stale_counts_changed_and_removed() {
        let dir = tempfile::tempdir().expect("临时目录");
        std::fs::create_dir_all(dir.path().join("src")).expect("建目录");
        std::fs::write(
            dir.path().join("src/a.rs"),
            "fn a() {}
",
        )
        .expect("写");
        std::fs::write(
            dir.path().join("src/b.rs"),
            "fn b() {}
",
        )
        .expect("写");
        let registry = ExtractorRegistry::new();
        let (_, manifest) =
            build_index(dir.path(), &IndexOptions::default(), &registry).expect("索引");

        let fresh = detect_stale(dir.path(), &IndexOptions::default(), &manifest).expect("检测");
        assert!(!fresh.is_stale(), "刚索引完不该过期: {fresh:?}");

        std::fs::write(
            dir.path().join("src/a.rs"),
            "fn a() {}
fn c() {}
",
        )
        .expect("改写");
        std::fs::write(
            dir.path().join("src/new.rs"),
            "fn new_one() {}
",
        )
        .expect("新增");
        std::fs::remove_file(dir.path().join("src/b.rs")).expect("删除");
        let stale = detect_stale(dir.path(), &IndexOptions::default(), &manifest).expect("检测");
        assert_eq!(stale.changed, 2, "改一个 + 新增一个: {stale:?}");
        assert_eq!(stale.removed, 1, "删了一个: {stale:?}");
        assert_eq!(
            stale.sample,
            vec!["src/a.rs".to_string(), "src/new.rs".to_string()]
        );
    }

    #[test]
    fn parallel_build_matches_serial_build() {
        let dir = parallel_workspace(16);
        let registry = registry_of(Scripted);
        let serial = build_index_cached(
            dir.path(),
            &IndexOptions {
                threads: 1,
                ..Default::default()
            },
            &registry,
            &IndexCache::default(),
        )
        .unwrap();
        let parallel = build_index_cached(
            dir.path(),
            &IndexOptions {
                threads: 4,
                ..Default::default()
            },
            &registry,
            &IndexCache::default(),
        )
        .unwrap();

        assert_eq!(serial.manifest.stats.parsed, 17);
        assert_eq!(parallel.manifest.stats.parsed, 17);
        assert_eq!(
            graph_signature(&serial.graph),
            graph_signature(&parallel.graph),
            "并行构建必须与串行逐节点逐边一致"
        );
        let serial_files: Vec<&String> = serial.manifest.files.keys().collect();
        let parallel_files: Vec<&String> = parallel.manifest.files.keys().collect();
        assert_eq!(serial_files, parallel_files);
    }

    #[test]
    fn cancelled_build_returns_error() {
        let dir = scripted_workspace();
        let token = CancelToken::new();
        token.cancel();
        let error = build_index_cached(
            dir.path(),
            &IndexOptions {
                cancel: Some(token),
                threads: 1,
                ..Default::default()
            },
            &registry_of(Scripted),
            &IndexCache::default(),
        )
        .unwrap_err();
        assert!(matches!(error, KartaError::Cancelled));
    }

    /// 一解析就置位取消信号,模拟宿主中途取消。
    struct Cancelling(CancelToken);

    impl Extractor for Cancelling {
        fn language(&self) -> Language {
            Language::Rust
        }

        fn extract(&self, _file: &SourceFile<'_>) -> Result<FileFragment> {
            self.0.cancel();
            Ok(FileFragment::default())
        }
    }

    #[test]
    fn cancel_during_build_stops_the_whole_run() {
        let dir = scripted_workspace();
        let token = CancelToken::new();
        let error = build_index_cached(
            dir.path(),
            &IndexOptions {
                cancel: Some(token.clone()),
                threads: 1,
                ..Default::default()
            },
            &registry_of(Cancelling(token)),
            &IndexCache::default(),
        )
        .unwrap_err();
        assert!(matches!(error, KartaError::Cancelled));
    }

    #[test]
    fn thread_count_is_clamped_to_file_count() {
        assert_eq!(effective_threads(1, 10), 1);
        assert_eq!(effective_threads(8, 3), 3);
        assert_eq!(effective_threads(0, 1), 1);
        assert!(effective_threads(0, 64) >= 1);
    }

    // ---- 非 AST 制品与源码补充扫描 -----------------------------------------

    /// 测试用制品解析器。
    ///
    /// - `.proto`:`rpc <Method>` 行产出 `endpoint:rpc:svc/<Method>` 端点节点;
    /// - 源码补充扫描:`use_endpoint <id>` 行产出跨端调用引用,`read_table <name>`
    ///   行产出读表引用,`def_table <name>` 行产出表节点(用于验证合并顺序)。
    struct ProtoArtifact;

    impl ArtifactExtractor for ProtoArtifact {
        fn name(&self) -> &'static str {
            "fake-proto"
        }

        fn detect_artifact(&self, path: &str) -> Option<ArtifactFileKind> {
            path.ends_with(".proto").then_some(ArtifactFileKind::Proto)
        }

        fn extract_artifact(&self, path: &str, source: &str) -> Result<FileFragment> {
            let mut fragment = FileFragment::default();
            for (index, line) in source.lines().enumerate() {
                let Some(method) = line.trim().strip_prefix("rpc ") else {
                    continue;
                };
                let line_no = index as u32 + 1;
                let id = format!("endpoint:rpc:svc/{}", method.trim());
                fragment.nodes.push(Node {
                    id: id.clone(),
                    label: method.trim().to_string(),
                    kind: NodeKind::ApiEndpoint,
                    file: path.to_string(),
                    line: line_no,
                    end_line: line_no,
                    signature: None,
                    language: None,
                    doc: None,
                    deprecated: false,
                });
                fragment.edges.push(Edge {
                    scope: Default::default(),
                    provenance: Default::default(),
                    src: format!("file:{path}"),
                    dst: id,
                    relation: Relation::Contains,
                    confidence: Confidence::Extracted,
                    file: Some(path.to_string()),
                    line: line_no,
                });
            }
            Ok(fragment)
        }

        fn enrich_source(
            &self,
            file: &SourceFile<'_>,
            existing: &FileFragment,
        ) -> Result<FileFragment> {
            let owner = existing
                .nodes
                .first()
                .map(|node| node.id.clone())
                .unwrap_or_else(|| format!("file:{}", file.path));
            let mut fragment = FileFragment::default();
            for (index, line) in file.source.lines().enumerate() {
                let line = line.trim();
                let line_no = index as u32 + 1;
                if let Some(name) = line.strip_prefix("use_endpoint ") {
                    fragment.unresolved.push(UnresolvedRef {
                        scope: Default::default(),
                        provenance: Default::default(),
                        src: owner.clone(),
                        relation: Relation::CallsEndpoint,
                        name: name.trim().into(),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.into(),
                        line: line_no,
                    });
                } else if let Some(name) = line.strip_prefix("read_table ") {
                    fragment.unresolved.push(UnresolvedRef {
                        scope: Default::default(),
                        provenance: Default::default(),
                        src: owner.clone(),
                        relation: Relation::ReadsTable,
                        name: format!("table:{}", name.trim()),
                        qualifier: String::new(),
                        method_owner: None,
                        file: file.path.into(),
                        line: line_no,
                    });
                } else if let Some(name) = line.strip_prefix("def_table ") {
                    let id = format!("table:{}", name.trim());
                    fragment.nodes.push(Node {
                        id: id.clone(),
                        label: name.trim().to_string(),
                        kind: NodeKind::DbTable,
                        file: file.path.into(),
                        line: line_no,
                        end_line: line_no,
                        signature: None,
                        language: None,
                        doc: None,
                        deprecated: false,
                    });
                    fragment.edges.push(Edge {
                        scope: Default::default(),
                        provenance: Default::default(),
                        src: format!("file:{}", file.path),
                        dst: id,
                        relation: Relation::Contains,
                        confidence: Confidence::Extracted,
                        file: Some(file.path.into()),
                        line: line_no,
                    });
                }
            }
            Ok(fragment)
        }
    }

    /// 补充扫描永远失败的制品解析器(验证主 AST 结果不被拖垮)。
    struct BrokenEnrich;

    impl ArtifactExtractor for BrokenEnrich {
        fn name(&self) -> &'static str {
            "broken-enrich"
        }

        fn detect_artifact(&self, _path: &str) -> Option<ArtifactFileKind> {
            None
        }

        fn extract_artifact(&self, _path: &str, _source: &str) -> Result<FileFragment> {
            Ok(FileFragment::default())
        }

        fn enrich_source(
            &self,
            _file: &SourceFile<'_>,
            _existing: &FileFragment,
        ) -> Result<FileFragment> {
            Err(KartaError::Unsupported("故意失败".into()))
        }
    }

    fn artifacts_of(extractors: Vec<Box<dyn ArtifactExtractor>>) -> ArtifactRegistry {
        let mut artifacts = ArtifactRegistry::new();
        for extractor in extractors {
            artifacts.register(extractor);
        }
        artifacts
    }

    #[test]
    fn scan_accepts_artifact_whitelist_but_never_plain_json() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("db")).unwrap();
        fs::create_dir_all(dir.path().join("proto")).unwrap();
        fs::create_dir_all(dir.path().join("api")).unwrap();
        fs::write(dir.path().join("db/schema.sql"), "CREATE TABLE users ();\n").unwrap();
        fs::write(
            dir.path().join("proto/routes.proto"),
            "service S { rpc M; }\n",
        )
        .unwrap();
        fs::write(dir.path().join("db/schema.prisma"), "model User {}\n").unwrap();
        fs::write(dir.path().join("api/openapi.json"), "{\"paths\":{}}\n").unwrap();
        fs::write(dir.path().join("api/swagger.json"), "{\"paths\":{}}\n").unwrap();
        fs::write(dir.path().join("api/openapi.v2.json"), "{\"paths\":{}}\n").unwrap();
        // 通用 JSON 一律不扫。
        fs::write(dir.path().join("api/package-lock.json"), "{}").unwrap();
        fs::write(dir.path().join("api/tsconfig.json"), "{}").unwrap();
        fs::write(dir.path().join("api/i18n.json"), "{}").unwrap();
        fs::write(dir.path().join("api/routes.json"), "{}").unwrap();

        let root = std::fs::canonicalize(dir.path()).unwrap();
        let outcome = scan_files(&root, &IndexOptions::default()).unwrap();
        let mut names: Vec<String> = outcome
            .files
            .iter()
            .map(|path| {
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "api/openapi.json",
                "api/openapi.v2.json",
                "api/swagger.json",
                "db/schema.prisma",
                "db/schema.sql",
                "proto/routes.proto",
            ]
        );
    }

    /// 带制品的工作区:`src/app.rs` 调一个由 `.proto` 定义的 RPC。
    fn artifact_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("proto")).unwrap();
        fs::write(
            dir.path().join("src/app.rs"),
            "fn app\nuse_endpoint endpoint:rpc:svc/Find\n",
        )
        .unwrap();
        fs::write(dir.path().join("proto/routes.proto"), "rpc Find\n").unwrap();
        fs::write(dir.path().join("src/other.rs"), "fn other\n").unwrap();
        dir
    }

    #[test]
    fn artifact_fragment_links_across_files_and_reuses_incrementally() {
        let dir = artifact_workspace();
        let registry = registry_of(Scripted);
        let artifacts = artifacts_of(vec![Box::new(ProtoArtifact)]);
        let first = build_index_cached_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &artifacts,
            &IndexCache::default(),
        )
        .unwrap();

        assert!(first.graph.node("file:proto/routes.proto").is_some());
        let endpoint = first
            .graph
            .node("endpoint:rpc:svc/Find")
            .expect("制品产出的端点节点");
        assert_eq!(endpoint.kind, NodeKind::ApiEndpoint);
        assert_eq!(endpoint.file, "proto/routes.proto");
        // 源码补充扫描产出的跨端引用被链接阶段落成边。
        assert!(has_edge(
            &first.graph,
            "src/app.rs::app",
            Relation::CallsEndpoint,
            "endpoint:rpc:svc/Find"
        ));
        assert_eq!(first.manifest.stats.parsed, 3);
        assert!(
            first.manifest.extractor.contains("artifact:fake-proto"),
            "制品解析器要进增量口径: {}",
            first.manifest.extractor
        );

        // 第二次构建:全部复用,制品边与节点都还在(FileStamp 增量覆盖制品分片)。
        let cache = cache_of(&first, dir.path());
        let second = build_index_cached_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &artifacts,
            &cache,
        )
        .unwrap();
        assert_eq!(second.manifest.stats.parsed, 0);
        assert_eq!(second.manifest.stats.reused, 3);
        assert!(second.graph.node("endpoint:rpc:svc/Find").is_some());
        assert!(has_edge(
            &second.graph,
            "src/app.rs::app",
            Relation::CallsEndpoint,
            "endpoint:rpc:svc/Find"
        ));
        assert_eq!(
            graph_signature(&second.graph),
            graph_signature(&first.graph),
            "增量重建结果必须与全量一致"
        );
    }

    #[test]
    fn changing_artifact_extractor_set_forces_full_rebuild() {
        let dir = artifact_workspace();
        let registry = registry_of(Scripted);
        let artifacts = artifacts_of(vec![Box::new(ProtoArtifact)]);
        let first = build_index_cached_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &artifacts,
            &IndexCache::default(),
        )
        .unwrap();
        let cache = cache_of(&first, dir.path());

        let empty = ArtifactRegistry::new();
        let second = build_index_cached_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &empty,
            &cache,
        )
        .unwrap();
        assert_eq!(
            second.manifest.stats.reused, 0,
            "制品解析器集合变了必须全量重建"
        );
        assert!(second.graph.node("endpoint:rpc:svc/Find").is_none());
    }

    #[test]
    fn enrich_merges_into_ast_fragment_without_losing_nodes() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/repo.rs"),
            "fn load_orders\ndef_table orders\nread_table orders\n",
        )
        .unwrap();
        let result = build_index_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry_of(Scripted),
            &artifacts_of(vec![Box::new(ProtoArtifact)]),
        )
        .unwrap();
        let (graph, manifest) = result;

        // AST 节点原样保留。
        let ast_node = graph.node("src/repo.rs::load_orders").expect("AST 节点");
        assert_eq!(ast_node.kind, NodeKind::Function);
        assert_eq!(ast_node.line, 1);
        // 补充扫描产出的表节点与读表边都进了同一张图。
        assert_eq!(
            graph.node("table:orders").map(|node| node.kind),
            Some(NodeKind::DbTable)
        );
        assert!(has_edge(
            &graph,
            "src/repo.rs::load_orders",
            Relation::ReadsTable,
            "table:orders"
        ));
        assert!(graph.validate().is_empty(), "合并后不允许悬空边");
        assert_eq!(manifest.link.materialized, 0, "表节点由补充扫描直接给出");
    }

    #[test]
    fn removed_artifact_definition_falls_back_to_placeholder() {
        let dir = artifact_workspace();
        let registry = registry_of(Scripted);
        let artifacts = artifacts_of(vec![Box::new(ProtoArtifact)]);
        let first = build_index_cached_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &artifacts,
            &IndexCache::default(),
        )
        .unwrap();
        assert_eq!(
            first
                .graph
                .node("endpoint:rpc:svc/Find")
                .map(|node| node.file.clone()),
            Some("proto/routes.proto".to_string())
        );

        // 删掉定义方(.proto):重建必须物化占位,保证 validate 无悬空边。
        fs::remove_file(dir.path().join("proto/routes.proto")).unwrap();
        let cache = cache_of(&first, dir.path());
        let second = build_index_cached_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &artifacts,
            &cache,
        )
        .unwrap();

        let placeholder = second
            .graph
            .node("endpoint:rpc:svc/Find")
            .expect("定义删除后应物化占位节点");
        assert_eq!(
            placeholder.signature.as_deref(),
            Some("unresolved_endpoint"),
            "契约漂移必须能被视图识别"
        );
        assert_eq!(placeholder.file, "src/app.rs");
        assert!(second.graph.validate().is_empty());
        assert_eq!(second.manifest.link.materialized, 1);
        assert!(
            second
                .manifest
                .warnings
                .iter()
                .any(|warning| warning.contains("物化为占位节点")),
            "占位物化要在清单里可追溯: {:?}",
            second.manifest.warnings
        );
    }

    #[test]
    fn incremental_rebuild_does_not_reuse_stale_http_literal_placeholders() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/app.rs"),
            "fn app\nuse_endpoint endpoint:http:GET:/users/42\n",
        )
        .unwrap();
        let registry = registry_of(Scripted);
        let artifacts = artifacts_of(vec![Box::new(ProtoArtifact)]);
        let first = build_index_cached_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &artifacts,
            &IndexCache::default(),
        )
        .unwrap();
        assert_eq!(first.manifest.link.materialized, 1);
        assert!(
            first
                .graph
                .node("endpoint:http:GET:/users/42")
                .is_some_and(|node| {
                    node.signature.as_deref() == Some(UNRESOLVED_ENDPOINT_SIGNATURE)
                })
        );

        let mut cache = cache_of(&first, dir.path());
        // 模拟另一份分片在新一轮带进了参数路由;调用文件本身未变,旧占位仍在缓存里。
        cache.graph.as_mut().expect("缓存图").nodes.push(
            crate::extract::canonical_node(
                NodeKind::ApiEndpoint,
                "endpoint:http:GET:/users/{param}",
                "src/app.rs",
                1,
                None,
            )
            .expect("真实参数端点"),
        );
        let second = build_index_cached_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &artifacts,
            &cache,
        )
        .unwrap();

        assert_eq!(second.manifest.stats.reused, 1, "必须真的走增量复用");
        assert!(
            has_edge(
                &second.graph,
                "src/app.rs::app",
                Relation::CallsEndpoint,
                "endpoint:http:GET:/users/{param}"
            ),
            "旧字面量占位不能抢占新参数路由"
        );
        assert!(
            second.graph.node("endpoint:http:GET:/users/42").is_none(),
            "已有真实路由命中后不能留下假的字面量契约漂移"
        );
        assert_eq!(second.manifest.link.materialized, 0);
        assert!(second.graph.validate().is_empty());
    }

    #[test]
    fn enrich_failure_keeps_ast_fragment_and_warns() {
        let dir = scripted_workspace();
        let result = build_index_with_artifacts(
            dir.path(),
            &IndexOptions::default(),
            &registry_of(Scripted),
            &artifacts_of(vec![Box::new(BrokenEnrich)]),
        )
        .unwrap();
        let (graph, manifest) = result;

        assert_eq!(manifest.stats.failed, 0, "补充扫描失败不算文件解析失败");
        assert!(graph.node("src/a.rs::a").is_some());
        assert!(graph.validate().is_empty());
        assert!(
            manifest
                .warnings
                .iter()
                .any(|warning| warning.contains("制品补充扫描失败")),
            "warnings={:?}",
            manifest.warnings
        );
    }

    #[test]
    fn detect_stale_tracks_manifest_changes_and_removals() {
        let dir = tempfile::tempdir().expect("临时目录");
        fs::create_dir_all(dir.path().join("src")).expect("建目录");
        fs::write(dir.path().join("src/a.rs"), "fn a() {}\n").expect("写源码");
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .expect("写清单");
        let registry = ExtractorRegistry::new();
        let (_, manifest) =
            build_index(dir.path(), &IndexOptions::default(), &registry).expect("索引");
        assert!(manifest.manifests.contains_key("Cargo.toml"));

        let fresh = detect_stale(dir.path(), &IndexOptions::default(), &manifest).expect("检测");
        assert!(!fresh.is_stale(), "刚索引完不该过期: {fresh:?}");

        // 修改清单 + 新增清单（长度变化确保跨文件时间戳粒度下必触发 stale）。
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.2.0\"\nedition = \"2024\"\n",
        )
        .expect("改清单");
        fs::write(
            dir.path().join("tsconfig.json"),
            "{\"compilerOptions\": {}}\n",
        )
        .expect("新增清单");
        let modified = detect_stale(dir.path(), &IndexOptions::default(), &manifest).expect("检测");
        assert_eq!(modified.changed, 2, "修改 + 新增清单都应检出: {modified:?}");
        assert_eq!(modified.removed, 0);
        assert!(
            modified.sample.contains(&"Cargo.toml".to_string())
                && modified.sample.contains(&"tsconfig.json".to_string()),
            "{modified:?}"
        );

        // 重建后删除一个清单，应通过 `removed` 检出。
        let (_, rebuilt) =
            build_index(dir.path(), &IndexOptions::default(), &registry).expect("重建");
        fs::remove_file(dir.path().join("tsconfig.json")).expect("删除清单");
        let removed = detect_stale(dir.path(), &IndexOptions::default(), &rebuilt).expect("检测");
        assert_eq!(removed.changed, 0);
        assert_eq!(removed.removed, 1, "删除清单必须触发 stale: {removed:?}");
    }

    #[test]
    fn manifest_mtime_jitter_keeps_incremental_reuse() {
        let dir = scripted_workspace();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .expect("写清单");
        let registry = registry_of(Scripted);
        let first = build_index_cached(
            dir.path(),
            &IndexOptions::default(),
            &registry,
            &IndexCache::default(),
        )
        .expect("首次索引");
        assert_eq!(first.manifest.stats.parsed, 3);

        // 模拟清单仅 mtime 抖动但内容完全未变：应仍复用未变代码文件并刷新清单 mtime。
        let mut cache = cache_of(&first, dir.path());
        let stamp = cache
            .manifest
            .as_mut()
            .expect("缓存清单")
            .manifests
            .get_mut("Cargo.toml")
            .expect("Cargo.toml 戳");
        stamp.mtime_ms = stamp.mtime_ms.saturating_add(10_000);

        let second = build_index_cached(dir.path(), &IndexOptions::default(), &registry, &cache)
            .expect("增量重建");
        assert_eq!(second.manifest.stats.parsed, 0, "内容未变不该重解析");
        assert_eq!(second.manifest.stats.reused, 3, "未变代码文件应保留复用");
        // 只比内容相关字段:`racy` 是"上次同步时是否在竞态窗"的时序标记,两轮同步起点
        // 不同(且本轮复核后可能已离开窗),不能拿它当内容一致性比较。
        let rebuilt = &second.manifest.manifests["Cargo.toml"];
        let original = &first.manifest.manifests["Cargo.toml"];
        assert_eq!(rebuilt.size, original.size);
        assert_eq!(rebuilt.hash, original.hash);
        assert_eq!(rebuilt.lines, original.lines);
    }
}
