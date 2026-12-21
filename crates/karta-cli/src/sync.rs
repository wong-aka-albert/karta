//! 宿主侧的实时同步:`DirtyTracker`(写路径零 I/O)、单飞读屏障、跨平台围栏、
//! 异步合并落盘(`DiskCheckpointer`)与 `notify` 监听。
//!
//! 本文件包含:
//! - [`DirtyTracker`] —事件写路径**只进内存**:去重脏集、64 条热集、`dirty/synced`
//!   代次、`rescan_needed` 与 `structural_dirty`;临时文件/`.karta` 自身产物被过滤,
//!   原子重命名(`RenameMode::To | Both`)的目标**绝不**因同一事件里的临时名被丢掉;
//! - [`is_noise_relative`]/[`is_structural_relative`]/[`is_cochange_relative`] —
//!   与索引口径一致的路径分类(噪声 / 工程清单 / Git 共变证据);
//! - [`LiveFence`] —L0 热集 `stat` + 按平台分级的 L1 围栏(Linux `.sync` cookie、
//!   macOS/Windows≤5k 全量 `stat` + 目录 `mtime`、Windows>5k 热集 + 目录 `mtime`),
//!   以及 L2 兜底 `scan_files` 全量对账;L0 按「清单有无戳 × 磁盘是否存在」四象限判定,
//!   目录参数/不存在的路径/非索引文件都不是变更(绝不毒化热集);"清单里没有、磁盘上
//!   存在"的候选还要过三道证据(整目录剪枝/目录名排除、符号链接逃逸、以及"问过会话
//!   却没被索引"的负缓存),`target/foo.rs`、被忽略的 `gen/foo.rs` 因此不会每次查询都
//!   把会话拖进一次白干的构建;全量对账**无论结果**都刷新目录 `mtime` 基线;
//! - [`DiskCheckpointer`] —单槽最新代,静默 `1.5 s` / 封顶 `10 s` 原子落盘,
//!   `flush()` 供 stdio EOF 退出前同步刷盘,热查询路径**绝不写盘**;
//! - [`SessionBackend`] —聚合 `crate::registry()`(六门语言解析器)、
//!   `karta_artifacts::registry()`(契约/数据/事件制品)、`StaticManifestProvider`
//!   (工程清单/模块解析)与 `karta-index` 的内存
//!   [`IncrementalSession`](karta_index::session::IncrementalSession):前台同步零图/清单
//!   磁盘往返,装配口径与 `karta index` 严格一致;
//! - [`WorkspaceSynchronizer`] —实现 `karta_mcp::service::GraphSynchronizer`:
//!   先过围栏、再单飞增量同步、一次 `publish_snapshot` 发布同代图/清单/盲区;
//! - [`spawn_watcher`] —`notify` 只在本 crate 出现;Windows/macOS 单句柄递归,
//!   Linux 按**目录树**(含启动时已存在的空目录)非递归注册,新建/移入目录时递归补挂
//!   (补挂期间的变更先 `rescan`,由下一次读屏障全量对账兜住);补挂失败一律把监听判为
//!   不可用,新建的 `target/`/`node_modules/` 不占监听配额;**只有**真实目录(不跟随
//!   符号链接)才会被监听,目录在注册瞬间被删/改名(瞬时 `NotFound`)只跳过该目录。
//!   Linux `.sync` cookie 由**事件泵**在把前置事件写进脏集之后确认(绝不在 `notify`
//!   回调里抢跑)。
//!
//! 发布纪律:**图被实质重建过**(`rescan`/`structural`/真的重解析或删除了文件)或两份
//! 清单除 `racy` 外任何查询口径字段不同 ⇒ 必须 `publish` 新图,严禁只把新清单装进围栏
//! (`adopt`)。否则"围栏基线已是新的一代、`GraphService` 还停在旧图"会让后续围栏比对
//! 全部通过,查询永久看到过期图(见 [`stamps_changed`])。代次账本在 `attach` 时对齐
//! 服务的初始代次,干净查询的遥测一律把 `parsed_files`/`removed_files` 归零。
//!
//! Git 共变边界:**前台同步永不跑 `git log`**,后台刷新也**不持** `backend` 锁跑它:
//! 短锁取 [`CochangeInputs`] → 锁外 [`CochangeCollector::collect`] → 短锁
//! `apply_cochange` → 用**源版本守卫**发布。
//! 普通源码编辑沿用内存里已有的共变快照;只有 `.git/HEAD` 或 `.git/logs/HEAD` 变化才置
//! `cochange_dirty`,由后台静默任务(默认 250 ms 去抖、2 s 封顶)刷新并发布新代;
//! 后端不支持两段式时才退回一体化 [`SyncBackend::refresh_cochange`],如实记日志并保留
//! 标记,绝不伪称刷新过。
//!
//! 发布纪律:所有 `publish*` 都经同一把发布锁串行,并校验**源版本**:晚到的旧 `Built`
//! (例如后台共变拿到的旧快照)绝不能覆盖更新的 `run_cycle` 发布,也不能回滚
//! `state`/围栏基线/落盘槽位。`Flight` 用 RAII 守卫收尾:一轮构建 panic 也会清
//! `running`、推进 `cycles`/`last_epoch` 并唤醒所有等待者。
//!
//! 查询提示的两路语义(见 [`HintPaths`]):`QuerySyncHint::target_paths` 是"关注",
//! 只参与 L0 核验;`QuerySyncHint::changed_paths`(工具参数 `changed_files`)是"已知的写",
//! **无条件记脏**并由 core 会话对本轮脏路径强制内容哈希复核,
//! 保证写完 0 ms 即查可见,即使 `(size, mtime)` 被伪造回原值。
//!
//! 后台预热:+事件泵在确有源码/结构脏时 poke 专用线程,静默 [`PREWARM_QUIET`]
//! (封顶 [`PREWARM_MAX_DELAY`])后经**同一个** singleflight 预先同步并发布,让下一次
//! 查询近似 0 ms。等待者发现"正在跑的构建目标代次"落后于当前 `dirty_epoch` 会
//! `CancelToken::cancel()` 它:被取消的一轮**不发布、不清脏、不降级**,由前台接手
//! (见 [`SyncCore::run_singleflight`])。单飞结果分成
//! [`FlightOutcome`]`::{Completed, Coalesced, Preempted, Skipped}`:搭便车合流绝不
//! 消费 [`PREEMPT_BUDGET`],只有真被新写入取消才走预算判断。写事件回调本身依旧零 I/O。
//!
//! 边界:
//! - 本文件不做任何图算法:解析/链接/去重全部在 `karta-index`,这里只做"发现变化 →
//!   调增量构建 → 原子发布 → 延后落盘"的编排;
//! - stdout 只留给 MCP 协议帧,所有诊断走 stderr;
//! - 生产路径零 `unwrap`/`expect`(测试模块除外);锁中毒一律取回内部值继续,
//!   不让一次 panic 把整个同步链路变成永久不可用。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use karta_index::{
    ArtifactFileKind, CancelToken, FileStamp, GraphFile, IndexCache, IndexManifest, IndexOptions,
    ManifestFileKind, ManifestProvider, UnresolvedRef, scan_files,
};
use karta_index::{IncrementalSession, SessionSync};
use karta_mcp::{GraphService, GraphSynchronizer, QuerySyncHint, SyncMode, SyncTelemetry};
use karta_model::{CochangeSnapshot, Graph, KartaError, Language, Result};
use notify::event::RemoveKind;
use notify::{Event, EventKind, RecursiveMode, Watcher};

// ---------------------------------------------------------------------------
// 配置常量
// ---------------------------------------------------------------------------

/// 热集容量:最近编辑过的文件,每次查询都无条件 `stat`(L0)。
pub(crate) const HOT_FILES_CAPACITY: usize = 64;

/// Windows 上"直接并行 `stat` 全部已索引文件"的文件数上限。
///
/// 超过它就走「L0 热集 + 已索引目录 `mtime` + 事件排空」:10k 文件全量 `stat`
/// 在 Windows 上约 50 ms,压不进查询预算。
pub(crate) const WINDOWS_STAT_LIMIT: usize = 5_000;

/// 落盘静默窗口:最后一次快照发布后再安静这么久才写盘。
pub(crate) const CHECKPOINT_QUIET: Duration = Duration::from_millis(1_500);

/// 落盘封顶延迟:持续发布时最迟也要在这个窗口内落一次盘。
pub(crate) const CHECKPOINT_MAX_DELAY: Duration = Duration::from_secs(10);

/// Linux `.sync` cookie 的等待上限:inotify 是 FIFO,正常情况下 `1–3 ms` 就能观测到。
pub(crate) const COOKIE_TIMEOUT: Duration = Duration::from_millis(50);

/// 事件泵的等待片长:既是退出延迟上限,也是"对齐逐目录监听集合"的检查周期。
pub(crate) const WATCH_PUMP_TICK: Duration = Duration::from_millis(250);

/// 单次查询最多追赶几轮(dirty_epoch 在同步期间继续推进时才需要多轮)。
const MAX_CATCHUP_ROUNDS: usize = 8;

/// 被抢占(取消)后,前台最多再花这么久追赶;超时宁可诚实降级也不再抖动。
const PREEMPT_BUDGET: Duration = Duration::from_secs(2);

/// 后台静默预热窗口:事件停手后再安静这么久才在后台预先同步(让下次查询近似 0 ms)。
pub(crate) const PREWARM_QUIET: Duration = Duration::from_millis(250);

/// 预热封顶延迟:持续写入(构建日志、批量脚本)也不能无限推迟一次后台同步。
pub(crate) const PREWARM_MAX_DELAY: Duration = Duration::from_secs(2);

/// 同步目录(相对工作区根):cookie 探针与其它同步期临时文件的落点。
const SYNC_DIR: &str = ".karta/.sync";

/// cookie 文件名前缀(事件回调按它把探针事件分流,绝不进脏集)。
const COOKIE_PREFIX: &str = ".cookie-";

/// 并行 `stat` 的路径数下限:低于它串行更快(线程启动比 `stat` 本身贵)。
const PARALLEL_STAT_MIN: usize = 512;

/// 并行 `stat` 的线程数上限(围栏在查询路径上,不能把机器全占满)。
const PARALLEL_STAT_THREADS: usize = 8;

// ---------------------------------------------------------------------------
// 平台与锁工具
// ---------------------------------------------------------------------------

/// 围栏分级用的平台归类(编译期确定,运行期比较)。
///
/// 变体按 target 各自构造(例如 Windows 只会构造 `Windows`),因此这里允许未构造变体。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Platform {
    /// Linux/Android:`inotify` 非递归 + FIFO cookie 可作同步证明。
    Linux,
    /// macOS/iOS:`FSEvents` 有批处理延迟且不保序,**绝不能**用 cookie 证明同步完成。
    MacOs,
    /// Windows:`ReadDirectoryChangesW` 单句柄递归,`mtime` 刷新粒度 15.6 ms。
    Windows,
    /// 其它 Unix:退化成"全量 stat + 目录 mtime"。
    Other,
}

impl Platform {
    /// 当前编译目标。
    pub(crate) const fn current() -> Self {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            Self::Linux
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            Self::MacOs
        }
        #[cfg(windows)]
        {
            Self::Windows
        }
        #[cfg(not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "macos",
            target_os = "ios",
            windows
        )))]
        {
            Self::Other
        }
    }
}

/// 取互斥锁;中毒(mutex poisoned)时取回内部值继续,不让一次 panic 永久废掉同步。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 取读锁;中毒时取回内部值。
fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 取写锁;中毒时取回内部值。
fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 毫秒耗时(饱和到 `u64`,不 panic)。
fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// 当前毫秒时间戳(与清单口径一致)。
fn now_ms() -> u64 {
    karta_index::store::now_ms()
}

// ---------------------------------------------------------------------------
// 路径规范化与分类
// ---------------------------------------------------------------------------

/// 单个路径分量的比较形态:统一 `/`、去掉 Windows verbatim 前缀。
fn component_text(component: Component<'_>) -> String {
    match component {
        Component::Prefix(prefix) => prefix
            .as_os_str()
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches("//?/")
            .trim_end_matches('/')
            .to_string(),
        _ => component.as_os_str().to_string_lossy().to_string(),
    }
}

/// 两个路径分量是否指同一处(Windows 下忽略大小写)。
fn component_eq(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

/// 词法归一化:拒绝 `..` 逃逸、盘符与空段,返回 `/` 分隔的相对路径。
///
/// 这里**不**碰文件系统:事件路径常常已被删除,`canonicalize` 会失败;安全检查只靠
/// "不含 `..`、不含盘符、非绝对"这三条,配合 [`relative_in_root`] 的分量前缀比对。
fn sanitize_relative(text: &str) -> Option<String> {
    if text.contains('\0') {
        return None;
    }
    let normalized = text.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            // 含 `..` 一律拒绝:事件不该带它,带了就是根外/恶意路径。
            ".." => return None,
            other => {
                // 盘符 / 备用数据流 / UNC 主机名都不该出现在工作区相对路径里。
                if other.contains(':') {
                    return None;
                }
                parts.push(other);
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// 把绝对路径裁成工作区相对路径(根外或含 `..` 返回 `None`)。
///
/// Windows 上事件路径与根可能只有大小写或 verbatim 前缀(`\\?\`)不同,所以先试
/// 字面 `strip_prefix`,失败再按分量逐个比较(分量里保留**原始**大小写,避免把
/// 清单键改小写后查不到)。
pub(crate) fn relative_in_root(root: &Path, path: &Path) -> Option<String> {
    if let Ok(relative) = path.strip_prefix(root) {
        let text = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/");
        if let Some(clean) = sanitize_relative(&text) {
            return Some(clean);
        }
    }
    let root_parts: Vec<String> = root.components().map(component_text).collect();
    let path_parts: Vec<String> = path.components().map(component_text).collect();
    if path_parts.len() <= root_parts.len() {
        return None;
    }
    for (root_part, path_part) in root_parts.iter().zip(path_parts.iter()) {
        if !component_eq(root_part, path_part) {
            return None;
        }
    }
    sanitize_relative(&path_parts[root_parts.len()..].join("/"))
}

/// 索引自身产物与编辑器临时文件:写路径**只**吸收真实源码变更。
///
/// 覆盖:`.karta/`、`.git/`、`~name`/`name~`、`.swp/.swpx/.swo/.swx`、`4913`(Vim 的
/// 可写性探针)、`.tmp/.temp`、`.crswap`、`#autosave#`、`.goutputstream-*`。
pub(crate) fn is_noise_relative(relative: &str) -> bool {
    let mut components = relative.split('/');
    let Some(first) = components.next() else {
        return false;
    };
    // 根级索引/版本库目录:它们的内部变化不是源码变化(cochange 刷新另走清单口径)。
    if first == ".karta" || first == ".git" {
        return true;
    }
    if relative.split('/').any(|part| part == ".karta") {
        return true;
    }
    let Some(name) = relative.rsplit('/').next() else {
        return false;
    };
    if name == "4913" || name.starts_with(COOKIE_PREFIX) {
        return true;
    }
    if name.starts_with(".goutputstream") || name.starts_with(".~") || name.starts_with(".#") {
        return true;
    }
    if name.len() > 1 && name.starts_with('#') && name.ends_with('#') {
        return true;
    }
    [".tmp", ".temp", ".swp", ".swpx", ".swo", ".swx", ".crswap"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || name.ends_with('~')
}

/// 命中工程清单或忽略规则:会改变**整仓**扫描/链接口径,必须置 `structural`。
///
/// 与 `karta-index` 的清单白名单同一口径(`Cargo.toml`/`package.json`/`tsconfig.json`/
/// `go.mod`/`compile_commands.json`/`pom.xml`/`pyproject.toml` 等),外加
/// `.gitignore`/`.gitattributes`/`.kartaignore`。
///
/// 忽略规则文件名按 ASCII 大小写不敏感比对:Windows/macOS 上 `.GITIGNORE` 与
/// `.gitignore` 是同一个文件,git 自己也是这么认的。
pub(crate) fn is_structural_relative(relative: &str) -> bool {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    if [
        ".gitignore",
        ".gitattributes",
        ".gitmodules",
        ".kartaignore",
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
    {
        return true;
    }
    ManifestFileKind::from_path(relative).is_some()
}

/// 这个相对路径是否属于 Git 共变证据(HEAD 或 reflog)。
///
/// 只认这两个入口:
/// - `.git/HEAD`:切分支 / 提交 / rebase / merge 都会改写它;
/// - `.git/logs/HEAD`:reflog 追加,提交与 `reset` 都会推动它。
///
/// 其它 `.git/**`(对象、索引、锁文件)与共变无关,仍是噪声:它们每秒都在变,
/// 记录它们等于给自己制造无意义的后台任务。
pub(crate) fn is_cochange_relative(relative: &str) -> bool {
    relative.eq_ignore_ascii_case(".git/HEAD") || relative.eq_ignore_ascii_case(".git/logs/HEAD")
}

/// 这个相对路径"看起来像"一个会被索引的文件(源码或制品或清单)。
///
/// 只用于**删除事件**的兜底判断:已索引文件删除走脏集(它能精确说明改了谁),
/// 不认识的路径消失(可能是整棵目录被删)才退化成全量对账。
pub(crate) fn is_indexable_like(relative: &str) -> bool {
    Language::from_path(relative).is_some()
        || Language::code_tag(relative).is_some()
        || ArtifactFileKind::from_path(relative).is_some()
        || ManifestFileKind::from_path(relative).is_some()
}

/// `relative` 是否落在某个整目录剪枝项下面(按 `/` 边界比对)。
///
/// 剪枝项来自 `scan_files` 的 `pruned_dirs`(带尾随 `/`),与索引同源。
fn pruned_under(relative: &str, pruned_dirs: &[String]) -> bool {
    pruned_dirs.iter().any(|dir| {
        let dir = dir.trim_end_matches('/');
        !dir.is_empty()
            && (relative == dir
                || (relative.starts_with(dir) && relative.as_bytes().get(dir.len()) == Some(&b'/')))
    })
}

/// `relative` 目录是否在 `scan_files` 的 `kept_dirs` 里(按 `/` 边界比对)。
fn kept_dir(relative: &str, kept_dirs: &[String]) -> bool {
    kept_dirs.iter().any(|kept| {
        let kept = kept.trim_end_matches('/');
        !kept.is_empty()
            && (relative == kept
                || (relative.starts_with(kept)
                    && relative.as_bytes().get(kept.len()) == Some(&b'/')))
    })
}

/// 路径自身或任一祖先是否是符号链接(含逃出工作区的链接)。
///
/// 扫描口径是 `follow_links(false)`:符号链接永远不收录,父级是链接时它的子项
/// 也只是一条指向工作区外的假路径。围栏绝不能把这种路径判成"新增源码"。
fn escapes_via_symlink(root: &Path, relative: &str) -> bool {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
        // `symlink_metadata` 不跟随链接:`escape -> /etc` 一眼就能认出来。
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => return true,
            Ok(_) => {}
            // 不存在的段:交给 `stat_stamp` 的四象限判断,这里不额外报。
            Err(_) => return false,
        }
    }
    false
}

/// 这个路径是否是**真实的**目录(不跟随符号链接)。
///
/// `Path::is_dir()` 会跟随链接:一个 `escape -> /etc` 的符号链接就能让事件泵把
/// 工作区外的目录整棵注册进监听集合。
fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

// ---------------------------------------------------------------------------
// DirtyTracker:写路径只进内存
// ---------------------------------------------------------------------------

/// 一次同步要消费的脏批(同步开始时的快照;之后的新写入留在 tracker 里)。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct DirtyBatch {
    /// 取批时的 `dirty_epoch`;同步完成后用它推进 `synced_epoch`。
    pub epoch: u64,
    /// 本轮需要重新解析/删除对账的工作区相对路径。
    pub paths: BTreeSet<String>,
    /// 需要全量 `scan_files` 对账(溢出、目录增删、显式 rescan、Strict)。
    pub rescan: bool,
    /// 触发 rescan 的原因(日志/telemetry 用)。
    pub rescan_reason: Option<String>,
    /// 工程清单/忽略规则变了:跨文件消歧、模块解析与包层级必须整体重算。
    pub structural: bool,
}

impl DirtyBatch {
    /// 是否真的有事可做(空批 + 无 rescan/structural = 纯确认)。
    pub(crate) fn is_noop(&self) -> bool {
        self.paths.is_empty() && !self.rescan && !self.structural
    }
}

/// 脏集内部状态:所有字段只在 `tracker` 的互斥锁内读写。
#[derive(Debug, Default)]
struct DirtyState {
    /// 路径 → 最近一次记录它的 `dirty_epoch`。
    ///
    /// 用"路径 + 记录代次"而不是裸 `BTreeSet`,是为了在同步期间被再次写入时不丢事件:
    /// `take_batch` 只清掉 ≤ 取批代次的条目,同步期间的新写入带着更高代次留在集合里,
    /// 下一轮追赶一定能看见它们。
    paths: BTreeMap<String, u64>,
    /// 最近编辑的 64 个文件(去重,最新在尾部):L0 每次查询都 `stat` 它们。
    hot: VecDeque<String>,
    /// 需要一次全量 `scan_files` 对账。
    rescan: bool,
    /// 置位 `rescan` 的写路径代次:取批只能清掉 `<= batch.epoch` 的标志。
    rescan_epoch: u64,
    /// 最近一次触发 rescan 的原因。
    rescan_reason: Option<String>,
    /// 工程清单/忽略规则变更过。
    structural: bool,
    /// 置位 `structural` 的写路径代次。
    structural_epoch: u64,
    /// Git 共变证据(HEAD/refs)变了:由**后台**静默任务刷新,**绝不**触发前台同步。
    ///
    /// 它不进 `is_dirty()`:一次 `git commit` 不该让下一次查询去跑 `git log`,也不该
    /// 让前台把整仓重链一遍。前台只是继续用上一份共变快照。
    cochange_dirty: bool,
}

/// 内存脏集:事件回调与同步器之间唯一的写路径交接面。
///
/// 写路径零磁盘 I/O(`fs::metadata` 都不做),只做去重插入与两次原子自增。
#[derive(Debug)]
pub(crate) struct DirtyTracker {
    state: Mutex<DirtyState>,
    /// 写路径代次:每记录一次变化就前进,L0 围栏用它判断"是否必须核验"。
    dirty_epoch: AtomicU64,
    /// 已同步代次:同步成功后推进到取批代次。
    synced_epoch: AtomicU64,
}

impl Default for DirtyTracker {
    fn default() -> Self {
        Self {
            state: Mutex::new(DirtyState::default()),
            dirty_epoch: AtomicU64::new(0),
            synced_epoch: AtomicU64::new(0),
        }
    }
}

impl DirtyTracker {
    /// 新建空 tracker(工作区启动时必然要一次对账,由调用方显式 `require_rescan`)。
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 当前写路径代次(诊断/测试入口:二进制 crate 内没有外部调用方)。
    #[allow(dead_code)]
    pub(crate) fn dirty_epoch(&self) -> u64 {
        self.dirty_epoch.load(Ordering::Acquire)
    }

    /// 已同步代次(诊断/测试入口)。
    #[allow(dead_code)]
    pub(crate) fn synced_epoch(&self) -> u64 {
        self.synced_epoch.load(Ordering::Acquire)
    }

    /// 推进已同步代次(单调,绝不回退)。
    pub(crate) fn mark_synced(&self, epoch: u64) {
        self.synced_epoch.fetch_max(epoch, Ordering::AcqRel);
    }

    /// 是否有待同步的变化。
    pub(crate) fn is_dirty(&self) -> bool {
        let state = lock(&self.state);
        !state.paths.is_empty() || state.rescan || state.structural
    }

    /// 是否被要求全量对账。
    pub(crate) fn rescan_needed(&self) -> bool {
        lock(&self.state).rescan
    }

    /// 是否有结构变更待处理(诊断/测试入口)。
    #[allow(dead_code)]
    pub(crate) fn structural_dirty(&self) -> bool {
        lock(&self.state).structural
    }

    /// Git 共变证据是否需要后台刷新(诊断/测试入口)。
    #[allow(dead_code)]
    pub(crate) fn cochange_dirty(&self) -> bool {
        lock(&self.state).cochange_dirty
    }

    /// 标记共变证据变化。
    ///
    /// **不动** `dirty_epoch`:共变是可选证据通道,一次 `git commit` 不该让查询等一次
    /// 重链,更不该让前台去跑 `git log`。刷新由后台静默任务负责。
    pub(crate) fn mark_cochange_dirty(&self) {
        lock(&self.state).cochange_dirty = true;
    }

    /// 取走"需要刷新共变"的标记(后台任务拿到 `true` 才干活)。
    pub(crate) fn take_cochange_dirty(&self) -> bool {
        let mut state = lock(&self.state);
        std::mem::take(&mut state.cochange_dirty)
    }

    /// 刷新失败时把标记放回去,下一轮后台任务重试(绝不假装刷过)。
    pub(crate) fn restore_cochange_dirty(&self) {
        lock(&self.state).cochange_dirty = true;
    }

    /// 当前脏路径(排序稳定,方便测试与日志)。
    pub(crate) fn dirty_paths(&self) -> Vec<String> {
        lock(&self.state).paths.keys().cloned().collect()
    }

    /// 热集当前内容(最旧在前)。
    pub(crate) fn hot_files(&self) -> Vec<String> {
        lock(&self.state).hot.iter().cloned().collect()
    }

    /// 记录一个真实源码路径(已通过噪声与结构分类)。
    pub(crate) fn record(&self, relative: &str) {
        let mut state = lock(&self.state);
        // 代次分配必须与插入同处锁内,否则慢线程可能带着"已被取批消费"的旧代次
        // 把自己插进去,随即被 `take_batch` 的 retain 清掉(事件静默丢失)。
        let epoch = self.dirty_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        state.paths.insert(relative.to_string(), epoch);
        push_hot(&mut state.hot, relative);
    }

    /// 记录一个结构清单路径:既进脏集,也置 `structural_dirty`。
    pub(crate) fn record_structural(&self, relative: &str) {
        let mut state = lock(&self.state);
        let epoch = self.dirty_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        state.structural = true;
        state.structural_epoch = state.structural_epoch.max(epoch);
        state.paths.insert(relative.to_string(), epoch);
        push_hot(&mut state.hot, relative);
    }

    /// 要求下一次读屏障做全量 `scan_files` 对账。
    ///
    /// 溢出(`need_rescan`)、监听报错、Watcher 不可用、目录增删都走这里:宁可多扫一遍
    /// 全仓,**绝不**静默丢事件。
    pub(crate) fn require_rescan(&self, reason: impl Into<String>) {
        let reason = reason.into();
        let mut state = lock(&self.state);
        let epoch = self.dirty_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        if !state.rescan {
            state.rescan_reason = Some(reason);
        }
        state.rescan = true;
        state.rescan_epoch = state.rescan_epoch.max(epoch);
    }

    /// 取走一批待同步的变化;之后的新写入留在集合里等下一轮。
    pub(crate) fn take_batch(&self) -> DirtyBatch {
        let mut state = lock(&self.state);
        // 与写路径同一把锁:取到的代次一定包含"已经插进集合"的全部路径。
        let epoch = self.dirty_epoch.load(Ordering::Acquire);
        let paths: BTreeSet<String> = state
            .paths
            .iter()
            .filter(|(_, recorded)| **recorded <= epoch)
            .map(|(path, _)| path.clone())
            .collect();
        state.paths.retain(|_, recorded| *recorded > epoch);
        // 只消费取批代次内已经包含的标志；并发置位的新 rescan/structural
        // 带着更高 epoch，必须留给下一轮，不能被旧批顺手清掉。
        let rescan = state.rescan && state.rescan_epoch <= epoch;
        if rescan {
            state.rescan = false;
        }
        let rescan_reason = if rescan {
            state.rescan_reason.take()
        } else {
            None
        };
        let structural = state.structural && state.structural_epoch <= epoch;
        if structural {
            state.structural = false;
        }
        DirtyBatch {
            epoch,
            paths,
            rescan,
            rescan_reason,
            structural,
        }
    }

    /// 同步失败时把整批变化退回(绝不因为一次失败丢掉脏集)。
    pub(crate) fn requeue(&self, batch: &DirtyBatch, reason: &str) {
        let mut state = lock(&self.state);
        let epoch = self.dirty_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        if batch.structural {
            state.structural = true;
            state.structural_epoch = state.structural_epoch.max(epoch);
        }
        if batch.rescan {
            if !state.rescan {
                state.rescan_reason = batch
                    .rescan_reason
                    .clone()
                    .or_else(|| Some(reason.to_string()));
            }
            state.rescan = true;
            state.rescan_epoch = state.rescan_epoch.max(epoch);
        }
        for path in &batch.paths {
            state.paths.insert(path.clone(), epoch);
        }
    }

    /// 把一次围栏核验结果并进脏集。
    ///
    /// 工程清单/忽略规则必须走结构性路由:否则"新建 `Cargo.toml`"只会被当成普通脏
    /// 文件,跨文件消歧与模块解析不会重算。
    fn absorb(&self, report: &FenceReport) {
        for path in &report.changed {
            if is_structural_relative(path) {
                self.record_structural(path);
            } else {
                self.record(path);
            }
        }
    }
}

/// 热集插入:去重并把最新的挪到尾部,超容量从头部淘汰。
fn push_hot(hot: &mut VecDeque<String>, relative: &str) {
    if let Some(index) = hot.iter().position(|item| item == relative) {
        hot.remove(index);
    }
    hot.push_back(relative.to_string());
    while hot.len() > HOT_FILES_CAPACITY {
        hot.pop_front();
    }
}

// ---------------------------------------------------------------------------
// 单飞(singleflight)
// ---------------------------------------------------------------------------

/// 正在跑的一轮同步:等待者据此判断"目标代次是否已落后于当前写入"。
#[derive(Debug)]
struct RunningBuild {
    /// 这一轮要追平的 `dirty_epoch`。
    epoch: u64,
    /// 取消信号:等待者发现目标代次落后时置位,旧构建在文件边界尽快退出。
    cancel: CancelToken,
    /// 是否由后台预热触发(日志/诊断用)。
    background: bool,
}

/// 单飞状态:同一代只允许一个线程真正跑同步,其余线程在 `Condvar` 上合流等待。
#[derive(Debug, Default)]
struct FlightState {
    /// 当前正在跑的构建;`None` = 空闲。
    running: Option<RunningBuild>,
    /// 已经完成的同步轮数(诊断/测试用)。
    cycles: u64,
    /// 最近一轮追平的代次(诊断/测试用)。
    last_epoch: u64,
}

/// `Mutex + Condvar` 单飞协调器(零异步依赖)。
#[derive(Debug, Default)]
struct Flight {
    state: Mutex<FlightState>,
    done: Condvar,
}

/// 一轮构建的 RAII 守卫:`run_cycle` 里任何一步 panic/提前返回都靠它收尾。
///
/// 不这么做的后果很严重:`flight.running` 永久保持 `Some`、`done` 永不广播,
/// 所有等待者与后续每一次查询都会永久阻塞在 `flight.done.wait(...)` 上。
struct FlightGuard<'a> {
    flight: &'a Flight,
    epoch: u64,
}

/// 单飞临界区的结局。
///
/// 必须把「亲自跑完」「搭便车合流」「被新写入抢占」分开:早先统一返回
/// `Ok(None)`,搭便车合流者会被当成抢占而消费 [`PREEMPT_BUDGET`]——一个合法的长
/// 构建(> 2 s)就能让所有并发等待查询误报"同步被连续抢占且已超出追赶预算",
/// 还会顺手置 `require_rescan`。只有**真正被新写入取消**才该走预算判断。
#[derive(Debug)]
enum FlightOutcome {
    /// 本线程亲自跑完了这一轮。
    Completed(CycleOutcome),
    /// 搭便车:别的线程已经把这一代追平(本线程没有构建),不是抢占。
    Coalesced,
    /// 本线程的一轮构建被更新的写入取消(脏集已原样退回),按预算决定是否继续追赶。
    Preempted,
    /// 退出流程里后台预热不再起新的构建(不是抢占,也不降级)。
    Skipped,
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.flight.state);
        state.running = None;
        state.cycles += 1;
        state.last_epoch = self.epoch;
        drop(state);
        self.flight.done.notify_all();
    }
}

impl Flight {
    /// 已完成轮数(测试断言"并发查询只跑一批")。
    #[allow(dead_code)]
    fn cycles(&self) -> u64 {
        lock(&self.state).cycles
    }

    /// 最近一轮追平的代次(诊断/测试用)。
    #[allow(dead_code)]
    fn last_epoch(&self) -> u64 {
        lock(&self.state).last_epoch
    }

    /// 是否正有构建在跑(诊断用)。
    #[allow(dead_code)]
    fn is_running(&self) -> bool {
        lock(&self.state).running.is_some()
    }

    /// 取消当前正在跑的构建(退出时用;不会等待它收尾)。
    fn cancel_running(&self) {
        if let Some(running) = lock(&self.state).running.as_ref() {
            running.cancel.cancel();
        }
    }
}

// ---------------------------------------------------------------------------
// 围栏
// ---------------------------------------------------------------------------

/// 一次查询带来的显式路径提示。
///
/// 两路语义严格不同,**绝不合并**:
/// - `targets`(`QuerySyncHint::target_paths`):"我现在关心这些路径",只参与 L0 核验,
///   元数据没变就不必构建;
/// - `changed`(`QuerySyncHint::changed_paths`,来自工具参数 `changed_files`):"我刚写了
///   这些文件",必须**无条件记脏**并强制一次同步 + 内容哈希复核(即使 `(size, mtime)`
///   与上一代戳完全一致,例如同一时钟滴答的等字节覆写或被伪造的时间戳)。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct HintPaths {
    /// 关注路径(只做 L0 核验)。
    pub targets: Vec<String>,
    /// 显式写入声明(无条件记脏 + 强制复核)。
    pub changed: Vec<String>,
}

/// 围栏核验结论。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FenceReport {
    /// 需要同步的工作区相对路径(改动/新增/删除)。空 = 这代数据仍然可信。
    pub changed: BTreeSet<String>,
    /// 本轮是否执行了 `scan_files` 全量对账(telemetry 的 `fallback_full_rescan`)。
    pub full_rescan: bool,
}

impl FenceReport {
    /// 围栏干净:无需同步。
    pub(crate) fn is_clean(&self) -> bool {
        self.changed.is_empty()
    }
}

/// 围栏入参:一次读取屏障拿到的全部上下文(`dirty/hot/hint` 并集 + 同步模式)。
pub(crate) struct FenceContext<'a> {
    /// 同步模式(Auto/Strict;Snapshot 不会走到这里)。
    pub mode: SyncMode,
    /// 工具参数显式提到的"关注"路径(已规范化)。
    pub target_paths: &'a [String],
    /// 工具参数显式声明的"已写入"路径(已规范化)。
    pub changed_paths: &'a [String],
    /// 当前脏集(围栏复核时它可能已被别的线程清掉,所以单独带上)。
    pub dirty: &'a [String],
    /// 热集。
    pub hot: &'a [String],
    /// tracker 是否已经被要求全量对账。
    pub rescan_needed: bool,
    /// 原生监听是否健康(不健康就只能全量对账:容器/WSL2/NFS 上事件可能完全不触发)。
    pub watcher: bool,
}

/// 围栏契约:真实实现做跨平台核验,测试注入假实现以隔离 OS 行为。
pub(crate) trait Fence: Send + Sync {
    /// 核验一次;返回需要同步的路径(空 = 这代数据可信)。
    fn check(&self, context: &FenceContext<'_>) -> Result<FenceReport>;

    /// 发布新一代后同步围栏基线(清单戳/目录 `mtime`)。
    fn adopt(&self, _manifest: Option<&Arc<IndexManifest>>, _dir_stamps: &BTreeMap<String, u64>) {}
}

// ---------------------------------------------------------------------------
// 构建结果、后端与落盘
// ---------------------------------------------------------------------------

/// 一次增量构建的产物(与 `karta_index::session::SessionSync` 同构,补上计数)。
///
/// 图/清单/盲区都是 `Arc`:会话发布的快照可以直接交给 `GraphService`,热路径零深拷贝。
#[derive(Debug, Clone)]
pub(crate) struct Built {
    /// 新图(已 `validate()` + `seal()`)。
    pub graph: Arc<Graph>,
    /// 新清单。
    pub manifest: Arc<IndexManifest>,
    /// 链接输入(全部引用)。
    pub unresolved: Arc<[UnresolvedRef]>,
    /// 链接输出(盲区真值)。
    pub dropped: Arc<[UnresolvedRef]>,
    /// 本轮重新解析的文件数。
    pub parsed: usize,
    /// 本轮删除的文件数。
    pub removed: usize,
    /// 本轮是否回退到全量装配(core `SessionFallback`;局部重链不可证明等价时必为 `true`)。
    pub full_relink: bool,
    /// 本轮读取/解析失败或仍在写入、必须由下一次查询重试的文件。
    ///
    /// 它们不进当前追赶循环，避免持续忙写把一次查询拖到追赶上限；由宿主放进
    /// deferred 队列，下一次 Auto/Strict 查询开始时再回推脏集。
    pub retry_paths: Vec<String>,
}

/// 一次同步请求(脏批 + 全量对账标记 + 取消信号)。
pub(crate) struct SyncRequest<'a> {
    /// 本轮脏批。
    pub batch: &'a DirtyBatch,
    /// 是否走了全量对账(监听不可用/Strict/溢出)。
    pub full_rescan: bool,
    /// 取消信号(过时的后台/前台构建可被抢终止)。
    pub cancel: &'a CancelToken,
}

/// 增量构建后端(生产实现是 [`SessionBackend`]:聚合 `karta-index` 的内存
/// `IncrementalSession`)。
pub(crate) trait SyncBackend: Send {
    /// 把脏批变成新图/新清单/新盲区(`git log` **绝不在**这条路径上跑)。
    fn rebuild(&mut self, request: &SyncRequest<'_>) -> Result<Built>;

    /// 后端是否支持共变刷新的**两段式**(锁外采集 + 短锁应用)。
    ///
    /// 不支持时 [`SyncCore::refresh_cochange_now`] 只能退化成一体化
    /// [`SyncBackend::refresh_cochange`]:那条路径会在 `backend` 锁内跑 `git log`。
    fn supports_split_cochange(&self) -> bool {
        false
    }

    /// 共变刷新第一段:在**短锁**内取出采集输入(只读内存里已有的索引信息)。
    ///
    /// 默认 `None` = 不支持两段式。
    fn cochange_inputs(&mut self) -> Result<Option<CochangeInputs>> {
        Ok(None)
    }

    /// 共变刷新第三段:在**短锁**内把锁外采集到的结果并进会话。
    ///
    /// 返回 [`CochangeApplied::Published`] 时,宿主用这次调用前的源版本发布这一代;
    /// 期间若有更新的 `rebuild` 落地,发布会因源版本落后被拒绝(旧图绝不覆盖新图)。
    fn apply_cochange(&mut self, collected: CochangeCollected) -> Result<CochangeApplied> {
        // 默认实现如实拒绝:后端不支持两段式时调用方不会走到这里
        // (`supports_split_cochange` 为 `false` 时一律用一体化刷新)。
        match collected.into_core() {
            Ok(_) => Err(KartaError::Index {
                path: PathBuf::new(),
                message: "后端不支持两段式共变刷新".to_string(),
            }),
            Err(reason) => Err(KartaError::Index {
                path: PathBuf::new(),
                message: reason,
            }),
        }
    }

    /// 一体化刷新 Git 共变快照(只有 `.git/HEAD` / `.git/logs/HEAD` 变化才会被调用)。
    ///
    /// **警告**:这条路径在 `backend` 锁内跑 `git log`,只为不支持两段式的后端保留。
    fn refresh_cochange(&mut self) -> Result<CochangeRefresh> {
        Ok(CochangeRefresh::Unsupported)
    }

    /// 后端当前已发布的快照(后台共变刷新后就地更新过图,用它发布新一代)。
    ///
    /// 默认 `None` = 后端不维护内存快照,无需发布。
    fn current_snapshot(&self) -> Option<Built> {
        None
    }
}

/// 共变采集输入(core 的纯数据快照:根 + 文件集合 + 窗口)。
///
/// 由 `karta-index` 提供,宿主在**短锁**内取一份、锁外跑 `git log`、再短锁应用。
pub(crate) use karta_index::session::CochangeInputs;

/// 共变采集结果:锁外跑完 `git log` 的产物(含"不可用/失败"的诚实结论)。
#[derive(Debug, Clone)]
pub(crate) enum CochangeCollected {
    /// 采样成功。
    Snapshot(CochangeSnapshot),
    /// 样本不足 / 不是 Git 仓库:共变通道按 core 语义关闭。
    Unavailable,
    /// Git 不可用或瞬态错误:保留上一份成功快照,只记警告。
    Failed(String),
}

impl CochangeCollected {
    /// 转成 core [`IncrementalSession::apply_cochange`](karta_index::session::IncrementalSession)
    /// 的入参形态(`Ok(None)` = 成功但无证据,`Err` = 采集失败保留旧证据)。
    pub(crate) fn into_core(self) -> std::result::Result<Option<CochangeSnapshot>, String> {
        match self {
            Self::Snapshot(snapshot) => Ok(Some(snapshot)),
            Self::Unavailable => Ok(None),
            Self::Failed(reason) => Err(reason),
        }
    }
}

/// 锁外采集:这一步**绝不**持 `backend` 锁(它是唯一会启动 `git` 的地方)。
pub(crate) fn collect_cochange(inputs: CochangeInputs) -> CochangeCollected {
    let mut warnings: Vec<String> = Vec::new();
    match karta_index::session::collect_cochange_inputs(&inputs, &mut warnings) {
        Ok(Some(snapshot)) => CochangeCollected::Snapshot(snapshot),
        Ok(None) => CochangeCollected::Unavailable,
        Err(error) => CochangeCollected::Failed(if warnings.is_empty() {
            format!("Git 共变采集异常({error})")
        } else {
            warnings.join("; ")
        }),
    }
}

/// 共变采集器:在**锁外**跑昂贵 I/O(唯一会启动 `git` 的地方)。
///
/// 抽成独立对象而不是 `SyncBackend` 的方法,是因为 `SyncBackend` 在 `Mutex` 后面:
/// 只要经它调用,`git log` 就必然落在 `backend` 锁内,前台 `rebuild` 会被整段挡住。
pub(crate) trait CochangeCollector: Send + Sync {
    /// 采集一次 Git 共变证据(允许失败:失败/不可用都必须如实返回)。
    fn collect(&self, inputs: CochangeInputs) -> CochangeCollected;
}

/// 生产采集器:调 `karta_view` 的 `git log` 采样。
#[derive(Debug, Default)]
pub(crate) struct GitCochangeCollector;

impl CochangeCollector for GitCochangeCollector {
    fn collect(&self, inputs: CochangeInputs) -> CochangeCollected {
        collect_cochange(inputs)
    }
}

/// 共变应用结果(短锁内产出)。
#[derive(Debug)]
pub(crate) enum CochangeApplied {
    /// 会话换上含新共变证据的快照:宿主应发布这一代。
    Published(Built),
    /// 没有可发布的变化(结果与当前一致,或按 core 语义降级并保留旧图)。
    Unchanged,
}

/// 一次后台共变刷新尝试的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CochangeRefresh {
    /// 刷新成功:新的共变边数量(`0` = 仓库里没有满足条件的多文件提交)。
    Refreshed(usize),
    /// 后端不支持单独刷新共变(需要整仓重建才能拿到 git 历史)。
    Unsupported,
    /// Git 不可用 / 样本不足:共变通道降级(带人类可读原因)。
    Unavailable(String),
}

// ---------------------------------------------------------------------------
// 后台共变刷新:只由 `.git/HEAD` / `.git/logs/HEAD` 事件驱动
// ---------------------------------------------------------------------------

/// 共变刷新静默窗口:最后一次 HEAD 变化后再安静这么久才跑一次 `git log`。
pub(crate) const COCHANGE_QUIET: Duration = Duration::from_millis(250);

/// 共变刷新封顶延迟:HEAD 被连续推动(批量 rebase)时也不能无限推迟。
pub(crate) const COCHANGE_MAX_DELAY: Duration = Duration::from_secs(2);

/// 共变刷新任务状态。
#[derive(Debug, Default)]
struct CochangeState {
    /// 第一次(本轮)收到 HEAD 变化的时间(封顶用)。
    first_pending_at: Option<Instant>,
    /// 最近一次收到 HEAD 变化的时间(静默窗口用)。
    last_pending_at: Option<Instant>,
    /// 主动退出。
    shutdown: bool,
}

/// 后台共变刷新器:静默去抖后调用后端的 `refresh_cochange`(**绝不在查询路径跑**)。
#[derive(Debug, Default)]
struct CochangeWorker {
    state: Mutex<CochangeState>,
    done: Condvar,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl CochangeWorker {
    /// 起后台线程;持 `Weak<SyncCore>`,不把同步器焊死在活线程上。
    fn spawn(worker: &Arc<Self>, core: &Arc<SyncCore>, quiet: Duration) {
        let worker_ref = Arc::downgrade(worker);
        let core_ref = Arc::downgrade(core);
        match std::thread::Builder::new()
            .name("karta-cochange".to_string())
            .spawn(move || cochange_loop(worker_ref, core_ref, quiet))
        {
            Ok(handle) => *lock(&worker.thread) = Some(handle),
            Err(error) => {
                eprintln!("karta-sync: 无法启动共变刷新线程(共变通道退化为仅构建期): {error}")
            }
        }
    }

    /// 通知:HEAD 变了(静默窗口从这里重新计时)。
    fn poke(&self) {
        let now = Instant::now();
        {
            let mut state = lock(&self.state);
            state.first_pending_at.get_or_insert(now);
            state.last_pending_at = Some(now);
        }
        self.done.notify_all();
    }

    /// 退出并等线程收尾(幂等)。
    fn shutdown(&self) {
        {
            let mut state = lock(&self.state);
            state.shutdown = true;
        }
        self.done.notify_all();
        let handle = lock(&self.thread).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

/// 后台共变线程主循环。
fn cochange_loop(worker: Weak<CochangeWorker>, core: Weak<SyncCore>, quiet: Duration) {
    loop {
        let Some(worker) = worker.upgrade() else {
            return;
        };
        let mut state = lock(&worker.state);
        loop {
            if state.shutdown {
                return;
            }
            let Some(last) = state.last_pending_at else {
                state = worker
                    .done
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                continue;
            };
            let now = Instant::now();
            let first = state.first_pending_at.unwrap_or(last);
            let deadline = (last + quiet).min(first + COCHANGE_MAX_DELAY);
            if now < deadline {
                let (guard, _timeout) = worker
                    .done
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state = guard;
                continue;
            }
            break;
        }
        state.first_pending_at = None;
        state.last_pending_at = None;
        drop(state);
        let Some(core) = core.upgrade() else {
            return;
        };
        core.refresh_cochange_now();
    }
}

// ---------------------------------------------------------------------------
// 后台静默预热(250 ms):让下一次查询近似 0 ms 命中
// ---------------------------------------------------------------------------

/// 预热任务状态。
#[derive(Debug, Default)]
struct PrewarmState {
    /// 第一次收到事件的时间(封顶用)。
    first_pending_at: Option<Instant>,
    /// 最近一次收到事件的时间(静默窗口用)。
    last_pending_at: Option<Instant>,
    /// 主动退出。
    shutdown: bool,
}

/// 后台预热器:事件停手 250 ms 后经**同一个** singleflight 预先同步并发布。
///
/// 它只由事件泵在"确有源码/结构脏"时 [`PrewarmWorker::poke`],**绝不**在 `notify`
/// 回调里做任何工作(回调只把事件塞进通道 + 转发 cookie 序号,零 I/O)。
#[derive(Debug, Default)]
struct PrewarmWorker {
    state: Mutex<PrewarmState>,
    done: Condvar,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl PrewarmWorker {
    /// 起后台线程;持 `Weak<SyncCore>`,不把同步器焊死在活线程上。
    fn spawn(worker: &Arc<Self>, core: &Arc<SyncCore>) {
        let worker_ref = Arc::downgrade(worker);
        let core_ref = Arc::downgrade(core);
        match std::thread::Builder::new()
            .name("karta-prewarm".to_string())
            .spawn(move || prewarm_loop(worker_ref, core_ref))
        {
            Ok(handle) => *lock(&worker.thread) = Some(handle),
            Err(error) => {
                eprintln!("karta-sync: 无法启动后台预热线程(查询仍然逐次同步): {error}")
            }
        }
    }

    /// 通知:有新的源码/结构脏(静默窗口从这里重新计时)。
    fn poke(&self) {
        let now = Instant::now();
        {
            let mut state = lock(&self.state);
            state.first_pending_at.get_or_insert(now);
            state.last_pending_at = Some(now);
        }
        self.done.notify_all();
    }

    /// 退出并等线程收尾(幂等)。
    fn shutdown(&self) {
        {
            let mut state = lock(&self.state);
            state.shutdown = true;
        }
        self.done.notify_all();
        let handle = lock(&self.thread).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

/// 后台预热线程主循环:静默 250 ms(封顶 2 s)后跑一轮后台同步。
fn prewarm_loop(worker: Weak<PrewarmWorker>, core: Weak<SyncCore>) {
    loop {
        let Some(worker) = worker.upgrade() else {
            return;
        };
        {
            let mut state = lock(&worker.state);
            loop {
                if state.shutdown {
                    return;
                }
                let Some(last) = state.last_pending_at else {
                    state = worker
                        .done
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    continue;
                };
                let now = Instant::now();
                let first = state.first_pending_at.unwrap_or(last);
                let deadline = (last + PREWARM_QUIET).min(first + PREWARM_MAX_DELAY);
                if now < deadline {
                    let (guard, _timeout) = worker
                        .done
                        .wait_timeout(state, deadline - now)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    state = guard;
                    continue;
                }
                state.first_pending_at = None;
                state.last_pending_at = None;
                break;
            }
        }
        let Some(core) = core.upgrade() else {
            return;
        };
        if let Err(error) = core.background_sync() {
            eprintln!("karta-sync: 后台预热同步失败(下一次查询会重试): {error}");
        }
    }
}

// ---------------------------------------------------------------------------
// 跨平台围栏
// ---------------------------------------------------------------------------

/// 读一次文件戳:`(size, mtime_ms, mtime 亚毫秒余数)`;目录/不可读返回 `None`。
fn stat_stamp(path: &Path) -> Option<(u64, u64, u32)> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.is_dir() {
        return None;
    }
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    let mtime_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    Some((
        metadata.len(),
        mtime_ms,
        duration.subsec_nanos() % 1_000_000,
    ))
}

/// 目录 `mtime`(纳秒);目录不存在返回 `None`。
fn dir_mtime_ns(path: &Path) -> Option<u64> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    let duration = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX))
}

/// 已索引目录(含各级祖先 + 根)的 `mtime` 快照。
///
/// 目录 `mtime` 只在**目录条目**变化(新建/删除/改名)时改变,写文件内容不会改它,
/// 所以它恰好能补上"全量 `stat` 看不见新增文件"这一块。
pub(crate) fn dir_stamps(root: &Path, manifest: &IndexManifest) -> BTreeMap<String, u64> {
    dir_stamps_for(root, manifest.files.keys().chain(manifest.manifests.keys()))
}

/// 由"参与索引的相对路径"收集各级祖先目录(含根)的 `mtime`。
///
/// 抽成独立函数是为了让**全量对账**能把本轮扫描到的路径(含新建目录)一并算进基线:
/// 只按旧清单算,新建目录的 `mtime` 永远不会进基线,后续写入只能靠每查全扫兜住。
fn dir_stamps_for<'a>(
    root: &Path,
    relatives: impl Iterator<Item = &'a String>,
) -> BTreeMap<String, u64> {
    let mut dirs: BTreeSet<String> = BTreeSet::new();
    dirs.insert(String::new());
    for relative in relatives {
        let mut parts: Vec<&str> = relative.split('/').collect();
        parts.pop();
        while !parts.is_empty() {
            dirs.insert(parts.join("/"));
            parts.pop();
        }
    }
    dirs.into_iter()
        .filter_map(|dir| dir_mtime_ns(&root.join(&dir)).map(|mtime| (dir, mtime)))
        .collect()
}

/// Linux `.sync` cookie 屏障:把"事件队列已经排空到这个点"变成一次可观测的 FIFO 证明。
///
/// **确认点必须在事件泵里**:`notify` 回调只是把事件塞进通道,真正的 `DirtyTracker`
/// 记账发生在 `pump` 线程。若在回调里就确认 cookie,写入刚落地的一次查询会拿到
/// "队列已排空"的假证明,而此前的事件还躺在通道里没进脏集 ⇒ 漏检。
///
/// 共享的是单调 `AtomicU64`(`max` 语义)+ `Condvar` 广播:多个并发等待者各自等
/// 自己的序号,任何人的确认都能推动水位,谁也偷不走别人的 cookie。
#[derive(Debug, Default)]
pub(crate) struct CookieBarrier {
    /// 已由事件泵确认(前置事件已全部进脏集)的最大序号。
    last_observed: AtomicU64,
    /// 水位锁:观察者持它更新水位,等待者持它检查水位并睡在 `done` 上。
    gate: Mutex<()>,
    /// 水位推进广播。
    done: Condvar,
}

impl CookieBarrier {
    /// 事件泵在**处理完**携带该 cookie 的事件后调用。
    pub(crate) fn observe(&self, seq: u64) {
        {
            // 更新水位必须与检查水位同处一把锁:否则等待者可能"检查完→水位推进→睡下"
            // 之间丢掉这次广播,白等到超时。
            let _gate = lock(&self.gate);
            self.last_observed.fetch_max(seq, Ordering::AcqRel);
        }
        self.done.notify_all();
    }

    /// 当前水位(诊断/测试用)。
    #[allow(dead_code)]
    pub(crate) fn observed(&self) -> u64 {
        self.last_observed.load(Ordering::Acquire)
    }

    /// 等到水位追上 `seq`;超时返回 `false`(调用方必须退化成全量对账)。
    fn wait_until(&self, seq: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut gate = lock(&self.gate);
        loop {
            if self.last_observed.load(Ordering::Acquire) >= seq {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _timeout) = self
                .done
                .wait_timeout(gate, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            gate = guard;
        }
    }
}

/// Linux `.sync` cookie 探针:写一个探针文件,等事件泵把它之前的队列排空。
struct CookieProbe {
    /// 探针目录(`<root>/.karta/.sync`)。
    dir: PathBuf,
    /// 单调序号。
    seq: AtomicU64,
    /// 事件泵确认水位。
    barrier: Arc<CookieBarrier>,
}

impl CookieProbe {
    /// 写一个 cookie 并等事件泵确认它(等价于"此前的事件都已进脏集")。
    ///
    /// 返回 `false` 表示"无法证明队列已排空"(目录不可写、超时、泵没在跑):
    /// 调用方**必须**退化成 L2 全量对账,不能把"没观测到"当成"没有变化"。
    fn fence(&self) -> bool {
        self.fence_within(COOKIE_TIMEOUT)
    }

    /// 同 [`Self::fence`]，但由调用方指定等待上限。
    ///
    /// 生产调用固定用 [`COOKIE_TIMEOUT`]；单测在并行负载高的 CI 机器上可放宽，
    /// 避免把线程调度延迟误判成探针失效（超时本身只会退化成全量对账，不影响正确性）。
    fn fence_within(&self, timeout: Duration) -> bool {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        if std::fs::create_dir_all(&self.dir).is_err() {
            return false;
        }
        let path = self.dir.join(format!("{COOKIE_PREFIX}{seq}"));
        if std::fs::write(&path, b"").is_err() {
            return false;
        }
        let observed = self.barrier.wait_until(seq, timeout);
        let _ = std::fs::remove_file(&path);
        observed
    }
}

/// 真实围栏:L0 热集 `stat` + 分级 L1 + L2 `scan_files` 全量对账。
pub(crate) struct LiveFence {
    root: PathBuf,
    options: IndexOptions,
    platform: Platform,
    /// 上一代清单(基线戳)。
    manifest: RwLock<Option<Arc<IndexManifest>>>,
    /// 上一代已索引目录的 `mtime`。
    dir_stamps: RwLock<BTreeMap<String, u64>>,
    /// Linux cookie 探针;其它平台为 `None`(FSEvents/`ReadDirectoryChangesW` 不保序)。
    cookie: Option<CookieProbe>,
    /// 已经"问过会话、会话没有索引"的候选路径 → 当时读到的文件戳。
    ///
    /// 用来堵住 `target/foo.rs`、被 gitignore 的 `gen/foo.rs`、符号链接逃逸这类
    /// 「后缀是可索引的、但扫描口径永远不收录」的路径:同一份内容只判一次新增,
    /// 否则每次查询都会把会话拖进一次全量构建,还把它塞进热集。文件真的变了
    /// (戳变了)或清单文件集合变了(忽略规则改写)就作废重判。
    declined: RwLock<BTreeMap<String, (u64, u64, u32)>>,
}

impl LiveFence {
    /// 新建围栏;`cookie_barrier` 由事件泵在把前置事件写进脏集后推进(Linux 才有)。
    pub(crate) fn new(
        root: PathBuf,
        options: IndexOptions,
        platform: Platform,
        manifest: Option<Arc<IndexManifest>>,
        cookie_barrier: Option<Arc<CookieBarrier>>,
    ) -> Self {
        let stamps = manifest
            .as_deref()
            .map(|manifest| dir_stamps(&root, manifest))
            .unwrap_or_default();
        Self {
            cookie: cookie_barrier.map(|barrier| CookieProbe {
                dir: root.join(SYNC_DIR),
                seq: AtomicU64::new(0),
                barrier,
            }),
            root,
            options,
            platform,
            manifest: RwLock::new(manifest),
            dir_stamps: RwLock::new(stamps),
            declined: RwLock::new(BTreeMap::new()),
        }
    }

    /// L0:逐个 `stat` 候选路径,与清单戳比对。
    ///
    /// 决策按「清单里有没有戳 × 磁盘上存不存在」四象限走:
    /// - 有戳 + 文件消失/变成目录 ⇒ 变化(删除);
    /// - 有戳 + 存在但与戳不符 / 需要内容复核 ⇒ 按戳判定;
    /// - **无戳 + 不存在/是目录 ⇒ 无变化**。`scope: "crates/karta-index"` 这类目录参数、
    ///   `query: "missing/foo.rs"` 这类查不到的路径都不是变更,绝不能进脏集与热集
    ///   (否则以后每次无关查询都要被迫重建 + 落盘);
    /// - 无戳 + 存在 ⇒ 只有真正会被索引的文件(源码/制品/工程清单)才算新增;
    ///   `README.md`、编辑器临时文件之类的非索引文件不是。
    fn diff_paths(
        &self,
        manifest: &IndexManifest,
        paths: &BTreeSet<String>,
        changed: &mut BTreeSet<String>,
    ) {
        let now = now_ms();
        for relative in paths {
            let stamp = manifest
                .files
                .get(relative)
                .or_else(|| manifest.manifests.get(relative));
            let differs = match (stamp, stat_stamp(&self.root.join(relative))) {
                // 已索引文件消失(或从文件变成目录)= 删除。
                (Some(_), None) => true,
                (Some(stamp), Some((size, mtime_ms, subms))) => {
                    if !stamp.matches_metadata(size, mtime_ms, subms) {
                        true
                    } else if stamp.needs_content_check(now) {
                        // `racy` 的含义是“必须读内容复核”，不是“内容一定变了”。
                        // 直接把标记当变更会在 25ms 窗内反复发布空变化代。
                        if stamp.hash.is_empty() {
                            true
                        } else {
                            match karta_index::read_source_consistent(&self.root.join(relative)) {
                                Ok(read) if read.stable => {
                                    let raw = karta_index::content_hash(&read.bytes);
                                    raw != stamp.hash
                                        && karta_index::content_hash(read.decode().0.as_bytes())
                                            != stamp.hash
                                }
                                _ => true,
                            }
                        }
                    } else {
                        false
                    }
                }
                // 清单里没有它:只有**真的会被索引**的路径才算新增。
                (None, Some(stamp)) => self.is_new_indexable(manifest, relative, stamp),
                // 既没索引过、磁盘上也没有(或是个目录):不是变化。
                (None, None) => false,
            };
            if differs {
                changed.insert(relative.clone());
            }
        }
    }

    /// 这个"清单里没有、磁盘上存在"的候选是否是新源码(会真的被索引)。
    ///
    /// 四重证据,缺一不可:
    /// 1. 后缀像源码/制品/工程清单;
    /// 2. 不被当前口径整目录剪枝(`manifest.pruned_dirs`)或目录名排除
    ///    (`IndexOptions::excluded_dirs`,被 `include_dirs`/`kept_dirs` 救回的除外);
    /// 3. 路径(含任意祖先)不是符号链接:扫描口径 `follow_links(false)` 永不收录它;
    /// 4. 不是"已经问过会话、会话没索引"的同一份内容(见 [`LiveFence::declined`])。
    ///
    /// 只做第 1 步(`is_indexable_like`)会让 `target/foo.rs`、被 gitignore 的
    /// `gen/foo.rs` 每次查询都被判成新增:会话永远不会索引它们,热集里却留着它们,
    /// 于是每次无关查询都要白跑一轮全量构建。
    fn is_new_indexable(
        &self,
        manifest: &IndexManifest,
        relative: &str,
        stamp: (u64, u64, u32),
    ) -> bool {
        if !is_indexable_like(relative) {
            return false;
        }
        if self.is_excluded_relative(manifest, relative) {
            return false;
        }
        if escapes_via_symlink(&self.root, relative) {
            return false;
        }
        if read(&self.declined).get(relative) == Some(&stamp) {
            // 同一份内容已经问过会话,会话没有索引它(gitignore/超限/未知语言)。
            return false;
        }
        write(&self.declined).insert(relative.to_string(), stamp);
        true
    }

    /// 这个相对路径是否被**当前口径**确定排除在索引之外。
    ///
    /// 证据来自两处,都与 `scan_files` 同源:
    /// - 上一代清单里的 `pruned_dirs`(整目录剪枝,已扣除 `include_dirs` 救回的目录);
    /// - `IndexOptions::excluded_dirs` 的目录名表(任意层级的同名目录),
    ///   但被 `include_dirs` 显式要求保留、或本次扫描实际保留下来的(`kept_dirs`)
    ///   目录不算排除。
    fn is_excluded_relative(&self, manifest: &IndexManifest, relative: &str) -> bool {
        if pruned_under(relative, &manifest.pruned_dirs) {
            return true;
        }
        if self.options.excluded_dirs.is_empty() {
            return false;
        }
        let parts: Vec<&str> = relative.split('/').collect();
        // 最后一段是文件名:只看目录段。
        let mut prefix = String::new();
        for part in parts.iter().take(parts.len().saturating_sub(1)) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            if kept_dir(&prefix, &manifest.kept_dirs) || self.is_included_dir(&prefix, part) {
                continue;
            }
            let name = prefix.rsplit('/').next().unwrap_or(prefix.as_str());
            if self
                .options
                .excluded_dirs
                .iter()
                .any(|excluded| excluded.eq_ignore_ascii_case(name))
            {
                return true;
            }
        }
        false
    }

    /// `IndexOptions::include_dirs` 是否显式要求保留这个目录(纯目录名或相对路径)。
    fn is_included_dir(&self, relative: &str, name: &str) -> bool {
        self.options.include_dirs.iter().any(|rescued| {
            let rescued = rescued.trim().trim_end_matches('/');
            !rescued.is_empty() && (rescued == name || rescued == relative)
        })
    }

    /// 全量 `stat` 已索引文件(不启动 `git ls-files`,不遍历目录)。
    fn full_stat(&self, manifest: &IndexManifest, changed: &mut BTreeSet<String>) {
        let mut paths: BTreeSet<String> = manifest.files.keys().cloned().collect();
        paths.extend(manifest.manifests.keys().cloned());
        let paths: Vec<String> = paths.into_iter().collect();
        self.stat_paths(manifest, &paths, changed);
    }

    /// 逐个 `stat` 一批路径;集合够大时按 chunk 并行(块之间无依赖,`stat` 是纯读)。
    ///
    /// 并行只对"大仓全量 `stat`"有意义:小集合上线程启动开销比 `stat` 本身更贵。
    fn stat_paths(
        &self,
        manifest: &IndexManifest,
        paths: &[String],
        changed: &mut BTreeSet<String>,
    ) {
        let threads = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1)
            .min(PARALLEL_STAT_THREADS);
        if paths.len() < PARALLEL_STAT_MIN || threads < 2 {
            self.diff_paths(manifest, &paths.iter().cloned().collect(), changed);
            return;
        }
        let chunk = paths.len().div_ceil(threads);
        let collected: Vec<BTreeSet<String>> = std::thread::scope(|scope| {
            let handles: Vec<_> = paths
                .chunks(chunk)
                .map(|chunk| {
                    let chunk: BTreeSet<String> = chunk.iter().cloned().collect();
                    scope.spawn(move || {
                        let mut local = BTreeSet::new();
                        self.diff_paths(manifest, &chunk, &mut local);
                        local
                    })
                })
                .collect();
            handles
                .into_iter()
                // 子线程 panic 不该让围栏 panic:无非少看几条路径,下一次对账会补上。
                .map(|handle| handle.join().unwrap_or_default())
                .collect()
        });
        for local in collected {
            changed.extend(local);
        }
    }

    /// 目录条目是否变过(变了就必须全量对账:全量 `stat` 看不见新增文件)。
    fn dirs_changed(&self) -> bool {
        let stored = read(&self.dir_stamps).clone();
        if stored.is_empty() {
            return false;
        }
        stored
            .iter()
            .any(|(dir, mtime)| dir_mtime_ns(&self.root.join(dir)) != Some(*mtime))
    }

    /// L2:`scan_files` 全量对账(与索引同一口径的 gitignore/语言/排除规则)。
    fn reconcile(&self, manifest: Option<&IndexManifest>, reason: &str) -> Result<FenceReport> {
        eprintln!("karta-sync: 全量对账({reason})");
        let scan = scan_files(&self.root, &self.options)?;
        let mut report = FenceReport {
            changed: BTreeSet::new(),
            full_rescan: true,
        };
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for path in scan.files.iter().chain(scan.manifests.iter()) {
            let Some(relative) = relative_in_root(&self.root, path) else {
                continue;
            };
            if !seen.insert(relative.clone()) {
                continue;
            }
            match manifest {
                Some(manifest) => {
                    let one = BTreeSet::from([relative]);
                    self.diff_paths(manifest, &one, &mut report.changed);
                }
                None => {
                    report.changed.insert(relative);
                }
            }
        }
        if let Some(manifest) = manifest {
            for relative in manifest.files.keys().chain(manifest.manifests.keys()) {
                if !seen.contains(relative) {
                    report.changed.insert(relative.clone());
                }
            }
        }
        // 对账**无论如何**都要刷新目录基线(含本次扫描到的目录)。
        // 否则"在根目录建个 README/编辑器临时文件"改掉目录 `mtime` 后,报告虽为空、
        // 基线却永远停留在旧值 ⇒ 之后每次查询都再跑一遍全量 `scan_files` + `git ls-files`。
        self.refresh_dir_stamps(seen.iter());
        Ok(report)
    }

    /// 用当前磁盘状态重采目录 `mtime` 基线(空结果对账后必须调用)。
    fn refresh_dir_stamps<'a>(&self, relatives: impl Iterator<Item = &'a String>) {
        let stamps = dir_stamps_for(&self.root, relatives);
        *write(&self.dir_stamps) = stamps;
    }
}

impl Fence for LiveFence {
    fn check(&self, context: &FenceContext<'_>) -> Result<FenceReport> {
        let manifest = read(&self.manifest).clone();
        // 1. 显式要求全量对账的分支:Strict、监听溢出/不可用、tracker 已置 rescan。
        if context.mode == SyncMode::Strict {
            return self.reconcile(manifest.as_deref(), "sync_mode=strict");
        }
        if context.rescan_needed {
            return self.reconcile(manifest.as_deref(), "rescan_needed");
        }
        let Some(manifest) = manifest else {
            return self.reconcile(None, "缺少基线清单");
        };
        // 2. L0:脏集 ∪ 查询显式路径 ∪ 热集 ∪ 工程清单 —— 全平台无条件核验。
        let mut candidates: BTreeSet<String> = context.dirty.iter().cloned().collect();
        candidates.extend(context.hot.iter().cloned());
        candidates.extend(context.target_paths.iter().cloned());
        candidates.extend(context.changed_paths.iter().cloned());
        candidates.extend(manifest.manifests.keys().cloned());
        let mut report = FenceReport::default();
        self.diff_paths(&manifest, &candidates, &mut report.changed);
        // 3. 分级 L1。
        match (self.platform, context.watcher) {
            // 没有监听就只能靠全量对账:Container/WSL2/NFS 上事件可能完全不触发。
            (_, false) => return self.reconcile(Some(&manifest), "watcher-unavailable"),
            (Platform::Linux, true) => {
                // inotify 是 FIFO:cookie 被**事件泵**确认,即证明此前的本地事件都已进脏集。
                // 注意确认只说明"队列排空到这一点",排空进来的事件由 `SyncCore::sync`
                // 复查 `tracker.is_dirty()` 兜住(否则当次查询会把它们整批跳过)。
                let healthy = self.cookie.as_ref().is_some_and(CookieProbe::fence);
                if !healthy {
                    return self.reconcile(Some(&manifest), "sync-cookie-unavailable");
                }
            }
            (Platform::MacOs, true) => {
                // FSEvents 有批处理延迟且不保序:并行 stat 已索引文件 + 目录 mtime。
                self.full_stat(&manifest, &mut report.changed);
                if self.dirs_changed() {
                    return self.reconcile(Some(&manifest), "目录条目变化(macOS)");
                }
            }
            (Platform::Windows, true) => {
                // NTFS 时钟 15.6 ms:小仓直接全量 stat;大仓只做热集 + 目录 mtime + 事件。
                if manifest.file_count() <= WINDOWS_STAT_LIMIT {
                    self.full_stat(&manifest, &mut report.changed);
                }
                if self.dirs_changed() {
                    return self.reconcile(Some(&manifest), "目录条目变化(Windows)");
                }
            }
            (Platform::Other, true) => {
                self.full_stat(&manifest, &mut report.changed);
                if self.dirs_changed() {
                    return self.reconcile(Some(&manifest), "目录条目变化");
                }
            }
        }
        Ok(report)
    }

    fn adopt(&self, manifest: Option<&Arc<IndexManifest>>, stamps: &BTreeMap<String, u64>) {
        if let Some(manifest) = manifest {
            let previous = write(&self.manifest).replace(Arc::clone(manifest));
            self.prune_declined(&previous, manifest);
        }
        *write(&self.dir_stamps) = stamps.clone();
    }
}

impl LiveFence {
    /// 发布新清单后清账"会话没索引"的候选缓存。
    ///
    /// 文件集合变了(忽略规则改写、批量增删文件)就整表作废:那次结论只对旧扫描口径
    /// 成立,新纳入的文件必须有机会被重新判成新增;否则只保留**仍然**没被索引的条目。
    fn prune_declined(&self, previous: &Option<Arc<IndexManifest>>, current: &IndexManifest) {
        let files_changed = previous.as_deref().is_none_or(|old| {
            old.files.len() != current.files.len() || !old.files.keys().eq(current.files.keys())
        });
        let mut declined = write(&self.declined);
        if files_changed {
            declined.clear();
            return;
        }
        declined.retain(|path, _| {
            !current.files.contains_key(path) && !current.manifests.contains_key(path)
        });
    }
}

// ---------------------------------------------------------------------------
// DiskCheckpointer:单槽最新代 + 静默合并落盘
// ---------------------------------------------------------------------------

/// 一代待落盘的快照(图 + 清单,同代)。
///
/// 存的是**内存 `Arc`**,不是已序列化的 `GraphFile`:节点/边排序与去重拷贝都放到落盘
/// 线程里做,查询路径只做几次 `Arc` 自增。
#[derive(Debug)]
pub(crate) struct Checkpoint {
    /// 图文件路径。
    pub graph_path: PathBuf,
    /// 清单路径。
    pub manifest_path: PathBuf,
    /// 图里记录的展示根。
    pub root_display: String,
    /// 本轮图(会话快照的 `Arc`,不再深拷贝)。
    pub graph: Arc<Graph>,
    /// 链接输入。
    pub unresolved: Arc<[UnresolvedRef]>,
    /// 盲区真值。
    pub dropped: Arc<[UnresolvedRef]>,
    /// 本轮清单。
    pub manifest: Arc<IndexManifest>,
}

/// 落盘槽:只保留**最新**一代(中间的代直接丢弃,合并落盘)。
#[derive(Debug, Default)]
struct CheckpointSlot {
    pending: Option<Checkpoint>,
    first_pending_at: Option<Instant>,
    last_enqueued_at: Option<Instant>,
    shutdown: bool,
}

/// 落盘线程与调用方共享的状态。
#[derive(Debug)]
struct CheckpointShared {
    slot: Mutex<CheckpointSlot>,
    done: Condvar,
    quiet: Duration,
    max_delay: Duration,
    writes: AtomicU64,
    merged: AtomicU64,
    /// 连续失败次数(永久错误如只读盘不能每次都打日志刷爆 stderr)。
    failures: AtomicU64,
}

/// 异步合并落盘器:热查询只覆盖槽位,真正的磁盘 I/O 全在后台线程。
pub(crate) struct DiskCheckpointer {
    shared: Arc<CheckpointShared>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl DiskCheckpointer {
    /// 新建并启动落盘线程(默认 `1.5 s` 静默 / `10 s` 封顶)。
    pub(crate) fn start() -> Self {
        Self::start_with(CHECKPOINT_QUIET, CHECKPOINT_MAX_DELAY)
    }

    /// 测试/嵌入式入口:自定义静默窗口与封顶延迟。
    pub(crate) fn start_with(quiet: Duration, max_delay: Duration) -> Self {
        let shared = Arc::new(CheckpointShared {
            slot: Mutex::new(CheckpointSlot::default()),
            done: Condvar::new(),
            quiet,
            max_delay,
            writes: AtomicU64::new(0),
            merged: AtomicU64::new(0),
            failures: AtomicU64::new(0),
        });
        let worker_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("karta-checkpoint".to_string())
            .spawn(move || checkpoint_loop(worker_shared));
        let thread = match handle {
            Ok(handle) => Some(handle),
            Err(error) => {
                eprintln!("karta-sync: 无法启动落盘线程(改为退出时同步落盘): {error}");
                None
            }
        };
        Self {
            shared,
            thread: Mutex::new(thread),
        }
    }

    /// 覆盖槽位为最新一代(丢弃尚未落盘的中间代)。
    pub(crate) fn enqueue(&self, checkpoint: Checkpoint) {
        let mut slot = lock(&self.shared.slot);
        if slot.shutdown {
            // 已经进入退出流程:不让这一代悄悄丢掉,直接同步落盘。
            drop(slot);
            if let Err(error) = write_checkpoint(&checkpoint, &self.shared.writes) {
                eprintln!("karta-sync: 退出期间落盘失败: {error}");
            }
            return;
        }
        if slot.pending.replace(checkpoint).is_some() {
            self.shared.merged.fetch_add(1, Ordering::AcqRel);
        }
        let now = Instant::now();
        slot.last_enqueued_at = Some(now);
        slot.first_pending_at.get_or_insert(now);
        drop(slot);
        self.shared.done.notify_all();
    }

    /// 同步刷盘并停线程(stdio EOF 退出前调用;幂等)。
    pub(crate) fn flush(&self) {
        {
            let mut slot = lock(&self.shared.slot);
            slot.shutdown = true;
        }
        self.shared.done.notify_all();
        let handle = lock(&self.thread).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        let pending = {
            let mut slot = lock(&self.shared.slot);
            slot.pending.take()
        };
        if let Some(pending) = pending
            && let Err(error) = write_checkpoint(&pending, &self.shared.writes)
        {
            eprintln!("karta-sync: 退出前最终刷盘失败: {error}");
        }
    }

    /// 已完成落盘次数(测试/诊断用)。
    #[allow(dead_code)]
    pub(crate) fn writes(&self) -> u64 {
        self.shared.writes.load(Ordering::Acquire)
    }

    /// 被合并丢弃的中间代数量(测试/诊断用)。
    #[allow(dead_code)]
    pub(crate) fn merged(&self) -> u64 {
        self.shared.merged.load(Ordering::Acquire)
    }
}

impl Drop for DiskCheckpointer {
    fn drop(&mut self) {
        self.flush();
    }
}

/// 落盘线程主循环:静默窗口到期或封顶延迟到期才写,写的是槽里的最新一代。
fn checkpoint_loop(shared: Arc<CheckpointShared>) {
    loop {
        let pending = {
            let mut slot = lock(&shared.slot);
            loop {
                if slot.shutdown {
                    return;
                }
                if slot.pending.is_none() {
                    slot = shared
                        .done
                        .wait(slot)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    continue;
                }
                let now = Instant::now();
                let last = slot.last_enqueued_at.unwrap_or(now);
                let first = slot.first_pending_at.unwrap_or(now);
                let deadline = (last + shared.quiet).min(first + shared.max_delay);
                if now < deadline {
                    let (guard, _timeout) = shared
                        .done
                        .wait_timeout(slot, deadline - now)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    slot = guard;
                    continue;
                }
                slot.first_pending_at = None;
                break slot.pending.take();
            }
        };
        if let Some(pending) = pending {
            match write_checkpoint(&pending, &shared.writes) {
                Ok(()) => {
                    shared.failures.store(0, Ordering::Release);
                }
                Err(error) => {
                    // 永久错误(只读盘、权限)会一直重试:日志按指数节流,不能每 1.5 s 刷屏。
                    let failures = shared.failures.fetch_add(1, Ordering::AcqRel) + 1;
                    if failures == 1 || failures.is_power_of_two() {
                        eprintln!(
                            "karta-sync: 后台落盘失败(第 {failures} 次,保留该代等待重试): {error}"
                        );
                    }
                    let mut slot = lock(&shared.slot);
                    // 写入期间若已有更新代进槽,只保留更新代；否则把失败代放回去。
                    // 重启静默窗口可避免永久错误在后台形成无睡眠的重试循环。
                    if slot.pending.is_none() {
                        let now = Instant::now();
                        slot.pending = Some(pending);
                        slot.first_pending_at = Some(now);
                        slot.last_enqueued_at = Some(now);
                        drop(slot);
                        shared.done.notify_all();
                    }
                }
            }
        }
    }
}

/// 真正写盘:先在后台线程把内存图拍成 `GraphFile`,再原子写图与清单。
fn write_checkpoint(
    checkpoint: &Checkpoint,
    writes: &AtomicU64,
) -> std::result::Result<(), String> {
    let graph_file = GraphFile::from_parts(
        &checkpoint.graph,
        &checkpoint.root_display,
        checkpoint.unresolved.to_vec(),
    )
    .with_dropped(checkpoint.dropped.to_vec());
    graph_file
        .save_atomic(&checkpoint.graph_path)
        .map_err(|error| format!("图落盘失败(内存图继续服务): {error}"))?;
    checkpoint
        .manifest
        .save_atomic(&checkpoint.manifest_path)
        .map_err(|error| format!("清单落盘失败(图已写入,保留同代任务等待重试): {error}"))?;
    writes.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

// ---------------------------------------------------------------------------
// 增量后端:聚合 core 的内存 IncrementalSession
// ---------------------------------------------------------------------------

/// CLI 侧的构建后端:把 `karta-index` 的 [`IncrementalSession`] 接进同步链路。
///
/// 聚合口径(与 `karta index` / `karta_artifacts::build_index_cached` 完全一致,保证
/// 「增量结果 == 全量结果」):
/// - 语言解析器:`crate::registry()`(六门 provider,按编译特性裁剪);
/// - 制品提取器:`karta_artifacts::registry()`(contracts/data/events);
/// - 静态清单提供器:`StaticManifestProvider`(Cargo.toml/package.json/tsconfig/go.mod/
///   compile_commands.json 的包层级与模块解析)。
///
/// 纪律:
/// - **前台同步绝不启动外部进程**:会话的 `synchronize` 从不采集 Git 共变;
/// - **前台同步绝不读写 `graph.json`/`manifest.json`**:磁盘往返只在
///   [`DiskCheckpointer`] 的后台线程里发生;
/// - 共变只在后台静默任务里刷新:短锁取 [`CochangeInputs`],锁外跑 `git log`,
///   再短锁 [`SyncBackend::apply_cochange`] 落地。
pub(crate) struct SessionBackend {
    session: IncrementalSession,
}

impl SessionBackend {
    /// 用磁盘上一代图/清单恢复会话(缺失也成功,退化成首轮全量)。
    pub(crate) fn open(
        root: PathBuf,
        graph_path: &Path,
        manifest_path: &Path,
        options: IndexOptions,
    ) -> Result<Self> {
        let cache = IndexCache::load(graph_path, manifest_path);
        let extractors = Arc::new(crate::registry());
        let artifacts = Arc::new(karta_artifacts::registry());
        // 清单提供器决定包层级与 TS/Go/C++ 模块解析。core 的全量索引与内存会话共用
        // 同一套装配入口；清单、文件集和 imports 不变时，provider 路径同样允许局部重链。
        let provider: Option<Arc<dyn ManifestProvider>> = Some(Arc::new(
            karta_artifacts::manifests::StaticManifestProvider::new(),
        ));
        let session =
            IncrementalSession::load(&root, options, extractors, artifacts, provider, cache)?;
        Ok(Self { session })
    }

    /// 上一代图里的共变快照(判断共变通道是否启用)。
    pub(crate) fn cochange_snapshot(&self) -> Option<CochangeSnapshot> {
        self.session.cochange().cloned()
    }

    /// 会话当前文件集合(诊断/测试)。
    #[allow(dead_code)]
    pub(crate) fn file_set(&self) -> &BTreeSet<String> {
        self.session.file_set()
    }

    /// 把会话快照转成宿主发布单元(图/清单/盲区都直接复用 `Arc`)。
    ///
    /// 读取/解析失败与仍在写入的文件会进入 `retry_paths`；宿主必须把它们延迟回推
    /// 脏集，下一轮写入平静后再收敛，不能把“本轮没看见”当成“没有变化”。
    fn built(sync: SessionSync) -> Built {
        let mut retry_paths: BTreeSet<String> = sync.failed_paths.into_iter().collect();
        retry_paths.extend(sync.unstable_paths);
        Built {
            parsed: sync.parsed_files.len(),
            removed: sync.removed_files.len(),
            full_relink: sync.fallback.is_some(),
            retry_paths: retry_paths.into_iter().collect(),
            graph: sync.graph,
            manifest: sync.manifest,
            unresolved: sync.unresolved,
            dropped: sync.dropped,
        }
    }
}

impl SyncBackend for SessionBackend {
    fn rebuild(&mut self, request: &SyncRequest<'_>) -> Result<Built> {
        // 脏路径已经在 tracker 里归一化过,这里再交给会话按自己的根口径归一一次。
        // 会话会把本轮 dirty 作为 force_content 集合，同戳写入也不会走元数据短路。
        let sync = self.session.synchronize(
            &request.batch.paths,
            request.batch.structural,
            request.full_rescan || request.batch.rescan,
            Some(request.cancel.clone()),
        )?;
        Ok(Self::built(sync))
    }

    fn refresh_cochange(&mut self) -> Result<CochangeRefresh> {
        let refresh = self.session.refresh_cochange()?;
        match refresh.snapshot {
            Some(snapshot) => Ok(CochangeRefresh::Refreshed(snapshot.pairs.len())),
            // 无 Git / 样本不足:会话已按 core 语义把共变通道降级,这里如实回报原因。
            None => Ok(CochangeRefresh::Unavailable(
                if refresh.warnings.is_empty() {
                    "Git 历史不可用".to_string()
                } else {
                    refresh.warnings.join("; ")
                },
            )),
        }
    }

    /// 两段式共变刷新:`karta-index` 已提供 `cochange_inputs` / `apply_cochange` 这对
    /// 纯数据 seam,所以 `git log` 可以完整地移出 `backend` 锁。
    fn supports_split_cochange(&self) -> bool {
        true
    }

    /// 第一段(短锁):取一份纯数据输入(根 + 文件集合 + 窗口),不启动进程、不读盘。
    fn cochange_inputs(&mut self) -> Result<Option<CochangeInputs>> {
        Ok(Some(self.session.cochange_inputs()))
    }

    /// 第三段(短锁):把锁外采集结果并进会话;只有内容真的变了才产出可发布快照。
    fn apply_cochange(&mut self, collected: CochangeCollected) -> Result<CochangeApplied> {
        let refresh = self.session.apply_cochange(collected.into_core())?;
        if !refresh.published {
            // 结果与当前一致,或按 core 语义降级保留旧图:没有可发布的新代。
            return Ok(CochangeApplied::Unchanged);
        }
        match self.session.current() {
            Some(sync) => Ok(CochangeApplied::Published(Self::built(sync))),
            None => Ok(CochangeApplied::Unchanged),
        }
    }

    fn current_snapshot(&self) -> Option<Built> {
        self.session.current().map(Self::built)
    }
}

// ---------------------------------------------------------------------------
// 同步器配置与内核
// ---------------------------------------------------------------------------

/// 同步器配置。
#[derive(Debug, Clone)]
pub struct SyncConfig {
    /// 工作区根(不必已规范化;`open` 会 `canonicalize`)。
    pub root: PathBuf,
    /// 图文件路径(清单固定放在同目录 `manifest.json`)。
    pub graph_path: PathBuf,
    /// 索引选项(与 `karta index` 同一份口径:排除规则、语言、清单读取)。
    pub options: IndexOptions,
}

impl SyncConfig {
    /// 新建配置。
    pub fn new(
        root: impl Into<PathBuf>,
        graph_path: impl Into<PathBuf>,
        options: IndexOptions,
    ) -> Self {
        Self {
            root: root.into(),
            graph_path: graph_path.into(),
            options,
        }
    }

    /// 清单路径(与图文件同目录)。
    pub fn manifest_path(&self) -> PathBuf {
        self.graph_path.with_file_name("manifest.json")
    }
}

/// 一次发布的结局。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PublishOutcome {
    /// 这一代已经发布:服务快照、宿主账本、围栏基线与落盘槽位同代推进。
    Published,
    /// 源版本落后于已发布的一代:整代被丢弃(旧图绝不覆盖新图,也不回滚基线)。
    Rejected,
}

/// 已发布快照的宿主侧账本(与 MCP 服务那一代同步维护)。
struct CoreState {
    generation: u64,
    /// 这一代对应**会话源状态**版本(每次后端变更在 backend 锁内单调自增)。
    ///
    /// 发布时必须校验:晚到的旧 `Built`(例如后台共变刷新拿到的旧快照)绝不能覆盖
    /// 更新的 `run_cycle` 发布,更不能把清单/围栏/落盘槽位一起回滚。
    source_version: u64,
    manifest: Option<Arc<IndexManifest>>,
    graph: Option<Arc<Graph>>,
    dropped: Arc<[UnresolvedRef]>,
    /// 最近一次**发布**的那一代摘要。
    ///
    /// 干净查询不会再克隆它:请求级遥测由 [`SyncCore::telemetry`] 现算,计数只来自
    /// 本次同步真正发布的那一代构建(否则忙写失败也会把上一轮的 `parsed_files` 报出来)。
    last_sync: SyncTelemetry,
}

/// 一轮同步的产物摘要:用来判断"是否还需要再追赶一轮"。
#[derive(Debug, Default, Clone, Copy)]
struct CycleOutcome {
    /// 本轮是否真的跑了构建。
    built: bool,
    /// 本轮是否**发布**了新一代图。
    ///
    /// 只看"解析了几个文件"不够:`racy` 竞态窗内的元数据复核可能让围栏重复报告
    /// 同一批路径。真正的判据是「这一代图/清单相对上一代是否实质不同」(见
    /// [`stamps_changed`]);只有完全相同的复核结果才允许只 adopt 围栏基线。
    real_change: bool,
    /// 本轮的围栏是否走了全量对账(`scan_files`),用于如实填写 telemetry。
    full_rescan: bool,
    /// 本轮延迟到下一次查询重试的失败/忙写文件数。
    retry_count: usize,
    /// 本轮**真正发布**的那一代的重解析/删除文件数。
    ///
    /// 只在 `real_change` 时有意义:干净查询绝不能把上一轮发布的计数克隆出来冒充
    /// 本次屏障的工作量。
    published_parsed: usize,
    published_removed: usize,
}

impl CycleOutcome {
    /// 这一轮是否"什么也没改":值得立刻停止追赶。
    fn is_noop_build(&self) -> bool {
        !self.built || !self.real_change
    }
}

/// 两代清单之间是否有**真实变化**(决定发布新图,还是只刷新围栏基线)。
///
/// 早先只比对 `batch.paths` 与 `file_count`,会漏掉两类真实重建:
/// 1. `.gitignore`/`.kartaignore` 改写后索引的文件集合换成另一批(文件数不变),
///    脏批里只有 `.gitignore` 自己(它既不在 `files` 也不在 `manifests` 里);
/// 2. 围栏核验之后、`rebuild` 之前被改动的冷文件(不在 `batch.paths`,文件数也没变)。
///
/// 这两种情况下会话都已经换了图,若只 `adopt_refreshed_stamps` 把**新清单**装进围栏而
/// 不发布,`GraphService` 会永久停留在旧图,后续围栏比对全部通过 ⇒ 静默陈旧。
///
/// 因此只要**图被实质重建过**(`rescan`/`structural`/真的重解析或删除了文件),或者
/// 两份清单除 `racy` 外的任何查询口径字段不同,就一律判为真实变化。
fn stamps_changed(
    before: Option<&Arc<IndexManifest>>,
    after: &IndexManifest,
    batch: &DirtyBatch,
    parsed: usize,
    removed: usize,
) -> bool {
    // 没有基线:第一代图必须发布。
    let Some(before) = before else {
        return true;
    };
    // 图被**实质重建**过就严禁走 adopt-only(哪怕两份清单看起来一样):
    // - `rescan`/`structural`:会话跑了整仓 `scan_files`,并发改动可能发生在围栏之后;
    // - `parsed`/`removed` > 0:真的重解析/删除了文件,图内容已经换过。
    if batch.rescan || batch.structural || parsed > 0 || removed > 0 {
        return true;
    }
    // 全清单逐项比对(忽略 `racy`:它只是"下次要读盘复核"的提示)。
    if before.file_count() != after.file_count() {
        return true;
    }
    if !same_stamps(&before.files, &after.files)
        || !same_stamps(&before.manifests, &after.manifests)
    {
        return true;
    }
    // 影响查询口径的清单字段:剪枝/保留目录、挂载事实、流程事实与链接摘要。
    before.pruned_dirs != after.pruned_dirs
        || before.kept_dirs != after.kept_dirs
        || before.mounts != after.mounts
        || before.flow_facts != after.flow_facts
        || before.link != after.link
}

/// 两份文件戳表除 `racy` 外是否逐项相同(键集合、内容戳、元数据戳都比)。
fn same_stamps(before: &BTreeMap<String, FileStamp>, after: &BTreeMap<String, FileStamp>) -> bool {
    if before.len() != after.len() {
        return false;
    }
    before.iter().all(|(path, old)| {
        after.get(path).is_some_and(|new| {
            old.hash == new.hash
                && old.size == new.size
                && old.mtime_ms == new.mtime_ms
                && old.mtime_subms_ns == new.mtime_subms_ns
                && old.lines == new.lines
        })
    })
}

/// 同步器内核:围栏 + 单飞 + 增量后端 + 原子发布 + 异步落盘。
///
/// 与 MCP 类型解耦(只通过 `Weak<GraphService>` 发布),因此可以单测:注入假围栏/
/// 假后端即可验证单飞与脏集语义,不需要真实 OS 事件。
pub(crate) struct SyncCore {
    root: PathBuf,
    root_display: String,
    graph_path: PathBuf,
    manifest_path: PathBuf,
    platform: Platform,
    options: IndexOptions,
    tracker: Arc<DirtyTracker>,
    fence: Box<dyn Fence>,
    backend: Mutex<Box<dyn SyncBackend>>,
    /// 会话源状态版本:每次后端变更(重建/共变应用)在 `backend` 锁内自增。
    source_version: AtomicU64,
    /// 发布串行锁:服务快照、宿主账本、围栏基线、落盘槽位必须同代整体推进。
    publish_gate: Mutex<()>,
    checkpointer: DiskCheckpointer,
    flight: Flight,
    state: RwLock<CoreState>,
    service: RwLock<Weak<GraphService>>,
    watcher_available: AtomicBool,
    /// 已进入退出流程:后台预热不再起新的构建。
    shutting_down: AtomicBool,
    /// Linux cookie 屏障(其它平台为 `None`):由事件泵确认,围栏据此证明队列排空。
    cookie_barrier: Option<Arc<CookieBarrier>>,
    /// 共变采集器:锁外跑 `git log`(绝不在 `backend` 锁内)。
    cochange_collector: Arc<dyn CochangeCollector>,
    /// 事件泵线程句柄 + 退出标志:`flush()` 必须能停掉它。
    ///
    /// 泵线程若持强 `Arc<SyncCore>` 且阻塞在 `recv()` 上,同步器就永远退不掉
    /// (watcher、脏集、图内存一起泄漏到进程退出)。
    watcher_thread: Mutex<Option<WatcherThread>>,
    /// 逐目录监听集合待对齐(目录事件 / 全量对账 / 发布新清单时置位)。
    watch_dirs_dirty: AtomicBool,
    cochange_worker: Arc<CochangeWorker>,
    /// 后台静默预热(250 ms)。
    prewarm: Arc<PrewarmWorker>,
    /// 本轮读取失败/仍在写入、等待下一次查询重试的路径。
    ///
    /// 与 `DirtyTracker` 分开存放：不参与当前追赶循环，避免持续忙写把单个查询拖到
    /// 上限；下一次 Auto/Strict 查询开始时才提升为普通脏路径。
    pending_retry: Mutex<BTreeSet<String>>,
    cochange_enabled: bool,
    cochange_unsupported_reported: AtomicBool,
    builds: AtomicU64,
    /// 被抢占后的追赶预算(生产 [`PREEMPT_BUDGET`])。
    preempt_budget: Duration,
}

/// 事件泵线程句柄与退出开关。
#[derive(Debug)]
struct WatcherThread {
    shutdown: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<()>,
}

impl WatcherThread {
    /// 置退出标志并等线程收尾(泵每 [`WATCH_PUMP_TICK`] 检查一次)。
    fn shutdown(self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = self.handle.join();
    }
}

/// 组装同步器内核所需的全部部件(生产与测试共用;测试注入假围栏/假后端/短落盘窗口)。
pub(crate) struct CoreParts {
    /// 规范化后的工作区根。
    pub root: PathBuf,
    /// 展示用根路径。
    pub root_display: String,
    /// 图文件路径。
    pub graph_path: PathBuf,
    /// 清单路径。
    pub manifest_path: PathBuf,
    /// 平台归类(围栏分级)。
    pub platform: Platform,
    /// 索引选项(与 `karta index` 同一份口径;Linux 目录集合兜底扫描要用)。
    pub options: IndexOptions,
    /// 脏集。
    pub tracker: Arc<DirtyTracker>,
    /// 围栏实现。
    pub fence: Box<dyn Fence>,
    /// 增量构建后端。
    pub backend: Box<dyn SyncBackend>,
    /// 异步落盘器。
    pub checkpointer: DiskCheckpointer,
    /// 上一代清单(若有)。
    pub manifest: Option<Arc<IndexManifest>>,
    /// Linux cookie 屏障(其它平台为 `None`)。
    pub cookie_barrier: Option<Arc<CookieBarrier>>,
    /// 共变采集器(锁外跑 `git log`;测试可注入假实现)。
    pub cochange_collector: Arc<dyn CochangeCollector>,
    /// 共变通道是否启用。
    pub cochange_enabled: bool,
    /// 被抢占后前台还能继续追赶多久(生产用 [`PREEMPT_BUDGET`];测试可注入短预算)。
    pub preempt_budget: Duration,
}

impl SyncCore {
    /// 组装内核(生产与测试共用)。
    pub(crate) fn assemble(parts: CoreParts) -> Arc<Self> {
        Arc::new(Self {
            root: parts.root,
            root_display: parts.root_display,
            graph_path: parts.graph_path,
            manifest_path: parts.manifest_path,
            platform: parts.platform,
            options: parts.options,
            tracker: parts.tracker,
            fence: parts.fence,
            backend: Mutex::new(parts.backend),
            source_version: AtomicU64::new(0),
            publish_gate: Mutex::new(()),
            checkpointer: parts.checkpointer,
            flight: Flight::default(),
            state: RwLock::new(CoreState {
                generation: 0,
                source_version: 0,
                manifest: parts.manifest,
                graph: None,
                dropped: Arc::from(Vec::new()),
                last_sync: SyncTelemetry::default(),
            }),
            service: RwLock::new(Weak::<GraphService>::new()),
            watcher_available: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            cookie_barrier: parts.cookie_barrier,
            cochange_collector: parts.cochange_collector,
            watcher_thread: Mutex::new(None),
            watch_dirs_dirty: AtomicBool::new(true),
            cochange_worker: Arc::new(CochangeWorker::default()),
            prewarm: Arc::new(PrewarmWorker::default()),
            pending_retry: Mutex::new(BTreeSet::new()),
            cochange_enabled: parts.cochange_enabled,
            cochange_unsupported_reported: AtomicBool::new(false),
            builds: AtomicU64::new(0),
            preempt_budget: parts.preempt_budget,
        })
    }

    /// 绑定 MCP 服务(只持 `Weak`,不形成 `Arc<GraphService>` ↔ 同步器循环)。
    ///
    /// 同时把本地代次账本对齐到服务的初始代次([`GraphService::open`] 从 `1` 开始)。
    /// 不对齐的话,首次 `publish` 之前的遥测会带着 `generation = 0` 返回,被服务侧的
    /// [`same_generation_telemetry`](karta_mcp::GraphService) 判成"不是这一代"而丢弃,
    /// 于是首查的 `degraded_reason`/`sync_ms` 被上一代的空摘要盖掉(忙写被伪报 ready)。
    fn attach(&self, service: &Arc<GraphService>) {
        let generation = service.snapshot().generation;
        *write(&self.service) = Arc::downgrade(service);
        let mut state = write(&self.state);
        if state.generation == 0 {
            state.generation = generation;
            state.last_sync = SyncTelemetry::untouched(generation);
        }
    }

    /// 当前已绑定服务(不存在说明宿主已退出,发布退化为纯本机账本)。
    fn service(&self) -> Option<Arc<GraphService>> {
        read(&self.service).upgrade()
    }

    /// 把本轮读取失败/仍在写入的路径延迟到下一次查询。
    ///
    /// 不立刻 `tracker.record`：那会让当前查询继续追赶同一个忙写文件，持续写入时
    /// 直接撞上追赶上限。deferred 路径不计入 `is_dirty()`；下一次 Auto/Strict 查询
    /// 开始时由 [`SyncCore::promote_pending_retry`] 提升。
    fn defer_retry_paths(&self, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let mut pending = lock(&self.pending_retry);
        pending.extend(paths.iter().cloned());
    }

    /// 下一次同步开始前，把 deferred 失败路径提升为普通脏路径。
    ///
    /// `Snapshot` 模式不会调用它：调用方明确要求读当前旧快照时不应偷偷触发构建。
    fn promote_pending_retry(&self) {
        let pending: Vec<String> = {
            let mut pending = lock(&self.pending_retry);
            if pending.is_empty() {
                return;
            }
            std::mem::take(&mut *pending).into_iter().collect()
        };
        for path in pending {
            if is_structural_relative(&path) {
                self.tracker.record_structural(&path);
            } else {
                self.tracker.record(&path);
            }
        }
    }

    /// 启动后台共变刷新线程与后台预热线程。
    fn start_background_workers(self: &Arc<Self>) {
        CochangeWorker::spawn(&self.cochange_worker, self, COCHANGE_QUIET);
        PrewarmWorker::spawn(&self.prewarm, self);
    }

    /// 原生监听是否健康。
    fn watcher_available(&self) -> bool {
        self.watcher_available.load(Ordering::Acquire)
    }

    /// 更新监听健康状态(不可用时下一次围栏直接走 L2 全量对账)。
    fn set_watcher_available(&self, available: bool) {
        self.watcher_available.store(available, Ordering::Release);
        if !available {
            self.tracker.require_rescan("文件监听不可用");
        }
    }

    /// 当前代次(诊断/测试入口)。
    #[allow(dead_code)]
    fn generation(&self) -> u64 {
        read(&self.state).generation
    }

    /// 已执行的构建批数(测试断言"并发查询只跑一批")。
    #[allow(dead_code)]
    fn builds(&self) -> u64 {
        self.builds.load(Ordering::Acquire)
    }

    /// 把一组原始路径规范化成工作区相对路径(根外/`..`/盘符一律丢弃、去重排序)。
    fn sanitize_path_list(&self, raw: &[String]) -> Vec<String> {
        let mut out: BTreeSet<String> = BTreeSet::new();
        for value in raw {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                continue;
            }
            let path = Path::new(trimmed);
            let relative = if path.is_absolute() {
                relative_in_root(&self.root, path)
            } else {
                sanitize_relative(trimmed)
            };
            if let Some(relative) = relative {
                out.insert(relative);
            }
        }
        out.into_iter().collect()
    }

    /// 解析查询提示:关注路径与显式写入声明分开处理。
    fn sanitize_hints(&self, hint: &QuerySyncHint) -> HintPaths {
        HintPaths {
            targets: self.sanitize_path_list(&hint.target_paths),
            changed: self.sanitize_path_list(&hint.changed_paths),
        }
    }

    /// 把 `changed_files` 声明的写入路径**无条件**记脏。
    ///
    /// 这是"写完 0 ms 即查"的可见性保证:即使 `(size, mtime)` 与上一代戳完全一致
    /// (同一时钟滴答内的等字节覆写、或被伪造的时间戳),本次调用也一定会进构建,
    /// 由 [`SessionBackend`] 的内容哈希复核决定要不要重解析。
    fn record_changed_paths(&self, changed: &[String]) {
        for relative in changed {
            if is_structural_relative(relative) {
                self.tracker.record_structural(relative);
            } else {
                self.tracker.record(relative);
            }
        }
    }

    /// 跑一次围栏核验。
    fn fence_check(&self, mode: SyncMode, hints: &HintPaths) -> Result<FenceReport> {
        let dirty = self.tracker.dirty_paths();
        let hot = self.tracker.hot_files();
        let context = FenceContext {
            mode,
            target_paths: &hints.targets,
            changed_paths: &hints.changed,
            dirty: &dirty,
            hot: &hot,
            rescan_needed: self.tracker.rescan_needed(),
            watcher: self.watcher_available(),
        };
        self.fence.check(&context)
    }

    /// 本次读屏障的遥测摘要。
    ///
    /// 代次取宿主账本(发布过就是新代,没发布就是服务初始代);`parsed_files`/
    /// `removed_files` **只来自本次同步真正发布的那一代构建**——干净/未构建查询一律
    /// 归零,绝不把上一轮发布的计数克隆出来冒充本次的工作量。`retry_count > 0` 表示
    /// 本轮有读取失败/仍在写入的路径被延迟：旧图可查询，但 `freshness` 必须诚实标
    /// stale，不能把“本轮没看见”伪报成 ready。
    fn telemetry(
        &self,
        started: Instant,
        full_rescan: bool,
        retry_count: usize,
        parsed: usize,
        removed: usize,
    ) -> SyncTelemetry {
        SyncTelemetry {
            generation: read(&self.state).generation,
            parsed_files: parsed,
            removed_files: removed,
            sync_ms: elapsed_ms(started),
            // 本次屏障自己的结论:上一代"曾经退化过"不该冒充本次也退化。
            fallback_full_rescan: full_rescan,
            degraded_reason: (retry_count > 0).then(|| {
                format!("{retry_count} 个文件读取失败或仍在写入，下一次查询会在写入平静后重试")
            }),
        }
    }

    /// 查询前读屏障:围栏 → 单飞增量同步 → 原代发布;`Snapshot` 直接返回当前代。
    fn sync(&self, hint: &QuerySyncHint) -> Result<SyncTelemetry> {
        let started = Instant::now();
        if hint.mode == SyncMode::Snapshot {
            return Ok(self.telemetry(started, false, 0, 0, 0));
        }
        let hints = self.sanitize_hints(hint);
        // 上一轮读取失败/忙写路径:从下一次查询开始重试；Snapshot 不触发同步，故不提升。
        self.promote_pending_retry();
        // 显式写入声明:无条件记脏(不做任何节流/元数据短路)。
        self.record_changed_paths(&hints.changed);
        let mut full_rescan = false;
        let mut retry_count = 0usize;
        let mut parsed = 0usize;
        let mut removed = 0usize;
        for round in 0..=MAX_CATCHUP_ROUNDS {
            // 快路径:没有脏集就先核验围栏(每查必验,**绝不**按时间节流跳过)。
            let mut prepared: Option<FenceReport> = None;
            if !self.tracker.is_dirty() {
                let report = self.fence_check(hint.mode, &hints)?;
                full_rescan |= report.full_rescan;
                if report.full_rescan {
                    // 全量对账之后磁盘上可能多了(空)目录:让事件泵补齐监听集合。
                    self.mark_watch_dirs_dirty();
                }
                // 围栏(尤其 Linux cookie)确认期间,事件泵可能刚好把前置事件写进脏集:
                // 此时**绝不能**按 clean 提前返回,否则这批写入会被本次查询整批跳过。
                if report.is_clean() && !self.tracker.is_dirty() {
                    return Ok(self.telemetry(started, full_rescan, retry_count, parsed, removed));
                }
                self.tracker.absorb(&report);
                // 围栏已经给出本轮结论:同一轮里不必再扫一遍(Strict 下能省一次全扫)。
                prepared = Some(report);
            }
            if round == MAX_CATCHUP_ROUNDS {
                // 绝不伪 ready:旧图继续可查询,但这一代必须诚实标降级。
                let reason = "写入持续进行,本轮同步未追平(下一次查询继续收敛)";
                eprintln!("karta-sync: {reason}");
                self.tracker.require_rescan(reason);
                return Err(KartaError::Index {
                    path: self.root.clone(),
                    message: reason.to_string(),
                });
            }
            match self.run_singleflight(hint.mode, &hints, false, prepared.as_ref()) {
                // 这一轮发布的数据与上一代逐项相同(典型:`racy` 竞态窗内的伪变化)。
                // 但若同步期间又来了新的真实写入,必须继续追赶,不能提前宣布完成。
                Ok(FlightOutcome::Completed(outcome)) => {
                    full_rescan |= outcome.full_rescan;
                    retry_count += outcome.retry_count;
                    if outcome.real_change {
                        // 只报告本次同步真正发布的那一代的计数。
                        parsed = outcome.published_parsed;
                        removed = outcome.published_removed;
                    }
                    if outcome.is_noop_build() && !self.tracker.is_dirty() {
                        return Ok(self.telemetry(
                            started,
                            full_rescan,
                            retry_count,
                            parsed,
                            removed,
                        ));
                    }
                }
                // 搭便车合流 / 已无活可干:别的线程把这一代追平了。**不是抢占**,
                // 绝不能消费追赶预算——否则一个合法的长构建就能让并发等待者误报
                // "连续抢占"并顺手置 rescan。
                Ok(FlightOutcome::Coalesced) | Ok(FlightOutcome::Skipped) => {}
                // 被更新的写入抢占(旧构建已取消):只有还在预算内才继续追赶。
                Ok(FlightOutcome::Preempted) => {
                    if !self.should_keep_catching_up(started) {
                        let reason = "同步被连续抢占且已超出追赶预算(下一次查询继续收敛)";
                        eprintln!("karta-sync: {reason}");
                        self.tracker.require_rescan(reason);
                        return Err(KartaError::Index {
                            path: self.root.clone(),
                            message: reason.to_string(),
                        });
                    }
                }
                Err(error) => return Err(error),
            }
        }
        // 循环退出时仍然不干净:同上,诚实降级而不是伪 ready。
        if self.tracker.is_dirty() {
            let reason = "同步循环结束时仍有未同步的写入";
            self.tracker.require_rescan(reason);
            return Err(KartaError::Index {
                path: self.root.clone(),
                message: reason.to_string(),
            });
        }
        Ok(self.telemetry(started, full_rescan, retry_count, parsed, removed))
    }

    /// 被抢占后是否还值得继续追赶(避免取消抖动导致死循环)。
    ///
    /// 只看预算,而且**只**用于真正被新写入取消的那条路径(见 [`FlightOutcome`]):
    /// 等待别人的合法构建跑完、手上已经没活可干是 `Coalesced`,绝不能消费这份预算。
    fn should_keep_catching_up(&self, started: Instant) -> bool {
        started.elapsed() < self.preempt_budget
    }

    /// 单飞临界区:同一代只允许一个线程真正同步,其余线程合流等待后复用结果。
    ///
    /// * 等待者发现"正在跑的构建目标代次"落后于当前 `dirty_epoch` 时,会 `cancel()`
    ///   它并继续等:旧构建尽快退出(不发布、不清脏、不降级),由前台接手最新代;
    /// * `background` 标记本次构建是否由后台预热触发(日志/诊断用);
    /// * `prepared` 是调用方刚做完的围栏结论(同一轮内不必再扫一遍);一旦本线程在
    ///   单飞上等过别的构建,它就是过时信息,必须丢弃重新核验;
    /// * 返回值把「跑完」「搭便车」「被抢占」分开(见 [`FlightOutcome`]):只有真的被
    ///   更新的写入取消才是抢占,搭便车合流绝不能消费追赶预算。
    fn run_singleflight(
        &self,
        mode: SyncMode,
        hints: &HintPaths,
        background: bool,
        prepared: Option<&FenceReport>,
    ) -> Result<FlightOutcome> {
        let (running_epoch, cancel, prepared) = {
            let mut flight = lock(&self.flight.state);
            let mut waited = false;
            loop {
                match flight.running.as_ref() {
                    // 目标代次已过时:让旧构建尽快退出,自己继续等它收尾。
                    Some(running) if running.epoch < self.tracker.dirty_epoch() => {
                        if running.background {
                            eprintln!("karta-sync: 抢占过时的后台预热构建(目标代次落后)");
                        }
                        running.cancel.cancel();
                        waited = true;
                        flight = self
                            .flight
                            .done
                            .wait(flight)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                    Some(_) => {
                        waited = true;
                        flight = self
                            .flight
                            .done
                            .wait(flight)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                    None => break,
                }
            }
            // 退出流程里后台预热不再起新构建(脏集留给下一次进程/前台)。
            if background && self.shutting_down.load(Ordering::Acquire) {
                return Ok(FlightOutcome::Skipped);
            }
            // 等到的那一轮可能已经把这一代追平:不必重复构建,交给外层重新围栏确认。
            if !self.tracker.is_dirty() {
                return Ok(FlightOutcome::Coalesced);
            }
            let epoch = self.tracker.dirty_epoch();
            let cancel = CancelToken::new();
            flight.running = Some(RunningBuild {
                epoch,
                cancel: cancel.clone(),
                background,
            });
            let prepared = if waited { None } else { prepared };
            (epoch, cancel, prepared)
        };
        // RAII 守卫:`run_cycle` 里任何一步 panic 都必须清 running 并广播,
        // 否则所有等待者与后续所有查询会永久阻塞在 `flight.done` 上。
        let guard = FlightGuard {
            flight: &self.flight,
            epoch: running_epoch,
        };
        let result = self.run_cycle(mode, hints, &cancel, prepared);
        drop(guard);
        if background {
            let detail = match &result {
                Ok(_) => format!(
                    "已追平写入代次 {running_epoch},当前发布代次 {}",
                    self.generation()
                ),
                Err(KartaError::Cancelled) => "已让位给前台查询".to_string(),
                Err(error) => format!("失败: {error}"),
            };
            eprintln!("karta-sync: 后台预热结束({detail})");
        }
        match result {
            // 被更新的写入抢占:脏集已经退回,由前台/下一轮接手(绝不在这里降级)。
            Err(KartaError::Cancelled) => Ok(FlightOutcome::Preempted),
            Ok(outcome) => Ok(FlightOutcome::Completed(outcome)),
            Err(error) => Err(error),
        }
    }

    /// 跑一轮同步:围栏结果并入脏批 → 后端构建 → 发布 → 推进 `synced_epoch`。
    fn run_cycle(
        &self,
        mode: SyncMode,
        hints: &HintPaths,
        cancel: &CancelToken,
        prepared: Option<&FenceReport>,
    ) -> Result<CycleOutcome> {
        let cycle_started = Instant::now();
        let report = match prepared {
            Some(report) => report.clone(),
            None => {
                let report = self.fence_check(mode, hints)?;
                self.tracker.absorb(&report);
                report
            }
        };
        let batch = self.tracker.take_batch();
        let full_rescan = report.full_rescan || batch.rescan;
        if report.full_rescan {
            // 全量对账之后,磁盘上可能出现了新的(含空)目录:让事件泵补齐监听集合。
            self.mark_watch_dirs_dirty();
        }
        if batch.is_noop() {
            // 空批也要把"这一代已确认"记下来;`rescan` 为真时围栏已经刷过目录基线。
            self.tracker.mark_synced(batch.epoch);
            return Ok(CycleOutcome {
                full_rescan,
                ..CycleOutcome::default()
            });
        }
        let before = read(&self.state).manifest.clone();
        self.builds.fetch_add(1, Ordering::AcqRel);
        let built = {
            let mut backend = lock(&self.backend);
            let result = backend.rebuild(&SyncRequest {
                batch: &batch,
                full_rescan,
                cancel,
            });
            // 源版本只在 `backend` 锁内自增:它标定"这次产出来自会话的哪一代状态",
            // 发布时据此拒绝晚到的旧快照覆盖更新的发布。
            result.map(|built| (built, self.bump_source_version()))
        };
        match built {
            Ok((built, version)) => {
                let real_change = stamps_changed(
                    before.as_ref(),
                    &built.manifest,
                    &batch,
                    built.parsed,
                    built.removed,
                );
                let retry_paths = built.retry_paths.clone();
                let retry_count = retry_paths.len();
                let published_parsed = built.parsed;
                let published_removed = built.removed;
                let mut published = false;
                if real_change {
                    // 发布不会失败:拒绝发布(源版本落后)不是错误——期间已经有人发布了更新
                    // 的一代,那一代的数据包含了本次重建,旧图绝不能再盖回去。
                    published = self.publish(built, version, cycle_started, full_rescan)
                        == PublishOutcome::Published;
                    if !published {
                        eprintln!(
                            "karta-sync: 本次重建已被更新的一代覆盖(保留第 {} 代)",
                            self.generation()
                        );
                    }
                } else {
                    // 图内容没变，但 core 可能把 `racy` 复核后的新戳合进了已发布清单。
                    // 这不值得发布/写盘，却必须同步围栏基线；否则 `racy` 戳会留在围栏里，
                    // 之后每次查询都重复读盘复核同一个文件。
                    self.adopt_refreshed_stamps(&built.manifest, version);
                }
                // 读取失败/仍在写入的路径延迟到下一次查询；当前响应会自动标 stale。
                self.defer_retry_paths(&retry_paths);
                self.tracker.mark_synced(batch.epoch);
                Ok(CycleOutcome {
                    built: true,
                    real_change: published,
                    full_rescan,
                    retry_count,
                    published_parsed: if published { published_parsed } else { 0 },
                    published_removed: if published { published_removed } else { 0 },
                })
            }
            // 取消:不算失败,但也**不**发布/不标同步。脏集必须原样退回给下一次同步。
            Err(KartaError::Cancelled) => {
                self.tracker.requeue(&batch, "构建被更新的写入抢占");
                Err(KartaError::Cancelled)
            }
            Err(error) => {
                // 其它失败绝不丢脏集:整批退回,下一次查询重试。
                self.tracker.requeue(&batch, &error.to_string());
                Err(error)
            }
        }
    }

    /// 会话源状态版本自增(必须在 `backend` 锁内调用)。
    fn bump_source_version(&self) -> u64 {
        self.source_version.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 图内容未变时只同步围栏的清单基线（不发布、不换代、不写盘）。
    ///
    /// core 的 H2 会在 `racy` 复核通过后就地刷新已发布清单的文件戳；若这些戳不进入
    /// `LiveFence`，围栏仍会看到 `racy=true`，之后每次查询都白读一遍同一文件。这里用
    /// 同一个 `source_version` 守卫防止晚到的旧构建回滚基线。
    fn adopt_refreshed_stamps(&self, manifest: &Arc<IndexManifest>, source_version: u64) {
        let _gate = lock(&self.publish_gate);
        if source_version < read(&self.state).source_version {
            return;
        }
        let stamps = dir_stamps(&self.root, manifest);
        self.fence.adopt(Some(manifest), &stamps);
    }

    /// 发布一代新快照:图/清单/盲区/摘要出自同一次构建,服务侧整替换一次 `Arc`。
    ///
    /// * 全部发布都经 [`SyncCore::publish_gate`] 串行:服务快照、宿主账本、围栏基线与
    ///   落盘槽位必须同代整体推进,并发交错写这四处会造成跨组件撕裂;
    /// * `source_version` 是这次产物对应的会话源状态版本:小于已发布版本 ⇒ **拒绝发布**
    ///   (晚到的旧图绝不能盖掉更新的 `run_cycle` 结果,更不能回滚 state/fence/落盘)。
    ///   返回值必须如实区分这两种结局,日志不能对拒绝也写"已发布"。
    fn publish(
        &self,
        built: Built,
        source_version: u64,
        cycle_started: Instant,
        full_rescan: bool,
    ) -> PublishOutcome {
        let graph = built.graph;
        let manifest = built.manifest;
        let dropped = built.dropped;
        let unresolved = built.unresolved;
        let mut telemetry = SyncTelemetry {
            generation: 0,
            parsed_files: built.parsed,
            removed_files: built.removed,
            sync_ms: elapsed_ms(cycle_started),
            // 围栏走了全量扫描,或会话回退到全量装配,都如实标成"退化到全量"。
            fallback_full_rescan: full_rescan || built.full_relink,
            degraded_reason: None,
        };
        {
            let _gate = lock(&self.publish_gate);
            if source_version < read(&self.state).source_version {
                eprintln!(
                    "karta-sync: 拒绝发布过时的构建(源版本 {source_version} < 已发布),保留更新的一代"
                );
                return PublishOutcome::Rejected;
            }
            let mut generation = read(&self.state).generation.saturating_add(1);
            if let Some(service) = self.service() {
                let snapshot = service.publish_snapshot(
                    self.root_display.clone(),
                    Some(Arc::clone(&graph)),
                    Some(Arc::clone(&manifest)),
                    Arc::clone(&dropped),
                    telemetry.clone(),
                );
                generation = snapshot.generation;
            }
            telemetry.generation = generation;
            let stamps = dir_stamps(&self.root, &manifest);
            {
                let mut state = write(&self.state);
                state.generation = generation;
                state.source_version = source_version;
                state.manifest = Some(Arc::clone(&manifest));
                state.graph = Some(Arc::clone(&graph));
                state.dropped = Arc::clone(&dropped);
                state.last_sync = telemetry;
            }
            self.fence.adopt(Some(&manifest), &stamps);
            // 新清单可能带来新的 `pruned_dirs`(新 target/node_modules 被剪掉):
            // 让 Linux 事件泵按最新口径对齐监听集合。
            self.mark_watch_dirs_dirty();
            // 热路径只覆盖落盘槽位:序列化与磁盘 I/O 全交给后台线程。
            self.checkpointer.enqueue(Checkpoint {
                graph_path: self.graph_path.clone(),
                manifest_path: self.manifest_path.clone(),
                root_display: self.root_display.clone(),
                graph,
                unresolved,
                dropped,
                manifest,
            });
        }
        PublishOutcome::Published
    }

    /// 后台共变刷新:只有 `.git/HEAD` / `.git/logs/HEAD` 变化才会走到这里。
    ///
    /// 纪律:昂贵 I/O(`git log`)**绝不**在 `backend` 锁内跑。后端支持两段式时按
    /// 「短锁取输入 → 无锁采集 → 短锁应用」走;不支持的旧后端才退化成一体化调用
    /// (那条路径会在锁内跑 `git log`,所以如实记一次日志说明)。
    fn refresh_cochange_now(&self) {
        if !self.cochange_enabled {
            let _ = self.tracker.take_cochange_dirty();
            return;
        }
        if !self.tracker.take_cochange_dirty() {
            return;
        }
        if read(&self.state).manifest.is_none() {
            // 还没有一代清单:等构建完成后再刷新(标记放回,不假装刷过)。
            self.tracker.restore_cochange_dirty();
            return;
        }
        let started = Instant::now();
        // 第一段:短锁取出采集输入(只读内存里的文件集合,不跑 git)。
        let inputs = {
            let mut backend = lock(&self.backend);
            if backend.supports_split_cochange() {
                match backend.cochange_inputs() {
                    Ok(inputs) => inputs,
                    Err(error) => {
                        self.tracker.restore_cochange_dirty();
                        eprintln!("karta-sync: 共变采集输入不可用(下一轮重试): {error}");
                        return;
                    }
                }
            } else {
                None
            }
        };
        // 第二段:锁外跑 `git log`(前台查询可以继续用上一代图,绝不被它挡住)。
        let split = inputs.is_some();
        let collected = inputs.map(|inputs| self.cochange_collector.collect(inputs));
        let outcome = match collected {
            Some(collected) => {
                // 瞬态 Git 失败:core 会保留旧证据,但我们要在下一轮重试(不能当成"已刷过")。
                let failed = matches!(collected, CochangeCollected::Failed(_));
                // 第三段:短锁把采集结果并进会话,直接拿到可发布的同代快照。
                let mut backend = lock(&self.backend);
                match backend.apply_cochange(collected) {
                    Ok(CochangeApplied::Published(built)) => {
                        let version = self.bump_source_version();
                        Ok(Some((built, version)))
                    }
                    Ok(CochangeApplied::Unchanged) => {
                        if failed {
                            self.tracker.restore_cochange_dirty();
                        }
                        Ok(None)
                    }
                    Err(error) => Err(error),
                }
            }
            None => {
                let mut backend = lock(&self.backend);
                match backend.refresh_cochange() {
                    Ok(outcome) => {
                        let publishable = matches!(outcome, CochangeRefresh::Refreshed(_));
                        let built = if publishable {
                            backend.current_snapshot()
                        } else {
                            None
                        };
                        let version = self.bump_source_version();
                        self.apply_cochange_outcome(outcome, started);
                        Ok(built.map(|built| (built, version)))
                    }
                    Err(error) => Err(error),
                }
            }
        };
        match outcome {
            Ok(Some((built, version))) => {
                if split {
                    eprintln!("karta-sync: 后台共变已刷新({} ms)", elapsed_ms(started));
                }
                self.publish_cochange(Some(built), version);
            }
            Ok(None) => {}
            Err(error) => {
                self.tracker.restore_cochange_dirty();
                eprintln!("karta-sync: 共变刷新失败(下一轮重试): {error}");
            }
        }
    }

    /// 一体化共变刷新(旧后端)的结果分类处理。
    fn apply_cochange_outcome(&self, outcome: CochangeRefresh, started: Instant) {
        match outcome {
            CochangeRefresh::Refreshed(pairs) => eprintln!(
                "karta-sync: 后台共变已刷新({pairs} 条共变边,{} ms)",
                elapsed_ms(started)
            ),
            CochangeRefresh::Unsupported => {
                self.tracker.restore_cochange_dirty();
                if !self
                    .cochange_unsupported_reported
                    .swap(true, Ordering::AcqRel)
                {
                    eprintln!("karta-sync: 后端不支持单独刷新共变(共变只在构建期采集)");
                }
            }
            CochangeRefresh::Unavailable(reason) => {
                // 会话按 core 语义把共变通道降级(无可发布快照);这里只如实记日志。
                eprintln!("karta-sync: 共变通道暂不可用(共变降级,静态图不受影响): {reason}");
            }
        }
    }

    /// 发布后台共变刷新后的新一代快照。
    ///
    /// 图由 `IncrementalSession` 在刷新里就地换好(整体替换 `Arc`),这里只负责把这一代
    /// 原子发布给服务并排进落盘槽位——**不重链、不跑 git**。`source_version` 是拿快照
    /// 时的会话源版本:若期间前台已经发布了更新的代次,这次发布会被 [`SyncCore::publish`]
    /// 拒绝(旧图绝不覆盖新图,也不回滚 state/fence/落盘)。
    fn publish_cochange(&self, built: Option<Built>, source_version: u64) {
        let Some(built) = built else {
            return;
        };
        if self.service().is_none() {
            return;
        }
        match self.publish(built, source_version, Instant::now(), false) {
            PublishOutcome::Published => eprintln!(
                "karta-sync: 已发布含新共变证据的第 {} 代快照",
                self.generation()
            ),
            // 被源版本守卫拒绝:期间前台已经发布了更新的一代,日志绝不能写"已发布"。
            PublishOutcome::Rejected => eprintln!(
                "karta-sync: 跳过过时的共变快照(已有更新的一代),保留第 {} 代",
                self.generation()
            ),
        }
    }

    /// 后台预热的一次同步:与查询走**同一个** singleflight,不写盘、不降级。
    ///
    /// 失败只记日志(下一次前台查询会重试并如实报错);被前台抢占(`Cancelled`)时
    /// 直接把脏集留给前台,继续等下一次 poke。
    fn background_sync(&self) -> Result<()> {
        let hints = HintPaths::default();
        for _ in 0..MAX_CATCHUP_ROUNDS {
            if self.shutting_down.load(Ordering::Acquire) || !self.tracker.is_dirty() {
                return Ok(());
            }
            match self.run_singleflight(SyncMode::Auto, &hints, true, None)? {
                FlightOutcome::Completed(outcome)
                    if outcome.is_noop_build() && !self.tracker.is_dirty() =>
                {
                    return Ok(());
                }
                _ => {}
            }
        }
        if self.tracker.is_dirty() {
            // 预热没追上(持续写入):不降级、不丢弃,留给前台查询逐次收敛。
            eprintln!("karta-sync: 后台预热未追平,留给前台查询继续");
        }
        Ok(())
    }

    /// 退出前同步刷盘(幂等):stdio EOF / 进程正常结束都该走一次。
    ///
    /// 顺序:先让正在跑的构建尽快退出 → 停事件泵(watcher 随线程退出一起释放)→
    /// 停后台预热 → 停共变刷新 → 同步落盘。所有后台线程都会被 join,进程退出时不留悬线程。
    fn flush(&self) {
        self.shutting_down.store(true, Ordering::Release);
        self.flight.cancel_running();
        // 事件泵持强 `Arc<SyncCore>` 且阻塞在 `recv` 上:不显式停掉它,
        // watcher 句柄、脏集与图内存会一直泄漏到进程退出。
        if let Some(thread) = lock(&self.watcher_thread).take() {
            thread.shutdown();
        }
        self.prewarm.shutdown();
        self.cochange_worker.shutdown();
        self.checkpointer.flush();
    }

    /// 记录事件泵线程句柄(只由 [`spawn_watcher`] 调用;重复启动时先停旧的)。
    fn set_watcher_thread(&self, thread: WatcherThread) {
        if let Some(previous) = lock(&self.watcher_thread).replace(thread) {
            previous.shutdown();
        }
    }

    /// Linux 需要逐目录注册的监听目录集合:工作区下**所有可能含源码的目录**(含空目录)。
    ///
    /// 早先按"上一代清单里文件的祖先目录"算,启动时已存在的空目录(例如
    /// `src/handlers/`)不在其中,之后往里新建文件就永久失明。现在按目录树遍历 + 与
    /// 索引同一口径的剪枝(`target`/`node_modules`/噪声/上一代 `pruned_dirs`)。
    fn watch_dirs(&self) -> Vec<PathBuf> {
        collect_watch_dirs(&self.root, &|relative| self.is_watch_skipped(relative))
    }

    /// 这个相对目录是否**不该**占用监听配额。
    ///
    /// 与索引口径对齐:噪声目录、上一代扫描整目录剪掉的目录、`excluded_dirs` 里的名字
    /// (被 `include_dirs` 显式救回的除外)。新建的 `target/`/`node_modules/` 因此不会被监听。
    fn is_watch_skipped(&self, relative: &str) -> bool {
        if relative.is_empty() {
            // 根永远在集合里:根目录条目变化(新建/删除顶层文件)必须看得见。
            return false;
        }
        if is_noise_relative(relative) {
            return true;
        }
        if self.is_pruned(relative) {
            return true;
        }
        let name = relative.rsplit('/').next().unwrap_or(relative);
        if self.options.include_dirs.iter().any(|rescued| {
            rescued == relative || rescued == name || rescued.trim_end_matches('/') == relative
        }) {
            return false;
        }
        self.options
            .excluded_dirs
            .iter()
            .any(|excluded| excluded.eq_ignore_ascii_case(name))
    }

    /// 监听集合是否有待对齐(目录事件 / 全量对账 / 发布新清单时置位)。
    fn mark_watch_dirs_dirty(&self) {
        self.watch_dirs_dirty.store(true, Ordering::Release);
    }

    /// 取走"监听集合待对齐"标记(事件泵低频消费)。
    fn take_watch_dirs_dirty(&self) -> bool {
        self.watch_dirs_dirty.swap(false, Ordering::AcqRel)
    }

    /// 让逐目录监听集合与当前工作区目录对齐:补挂新增、尽力摘下不再需要的。
    ///
    /// 任何**必须覆盖**的目录补挂失败都要把监听判为不可用(`set_watcher_available(false)`):
    /// 静默丢事件比"每次查询多扫一遍"危险得多。但**瞬时**错误(目录在注册瞬间被
    /// `rm`/`mv` 删掉)只跳过该目录:一次 `rm -rf` 期间的目录消失不该让此后所有查询
    /// 永久退化成全量对账。
    fn sync_watches(
        &self,
        watcher: &mut notify::RecommendedWatcher,
        watched: &mut BTreeSet<PathBuf>,
    ) -> bool {
        let desired: BTreeSet<PathBuf> = self.watch_dirs().into_iter().collect();
        self.align_watches(watcher, watched, &desired)
    }

    /// 把监听集合对齐到给定的目标集合(纯逻辑 + `notify` 调用,可注入目标集合单测)。
    fn align_watches(
        &self,
        watcher: &mut notify::RecommendedWatcher,
        watched: &mut BTreeSet<PathBuf>,
        desired: &BTreeSet<PathBuf>,
    ) -> bool {
        let mut ok = true;
        for dir in desired.difference(watched).cloned().collect::<Vec<_>>() {
            match watcher.watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    watched.insert(dir);
                }
                // 目录在注册那一刻已经不存在(rm/mv 竞态):跳过它,下一次对齐重算。
                Err(error) if watch_failure_is_transient(&error, &dir) => {}
                Err(error) => {
                    eprintln!(
                        "karta-sync: 无法监听目录 {} (后续查询走全量对账): {error}",
                        karta_index::display_path(&dir)
                    );
                    ok = false;
                }
            }
        }
        for dir in watched.difference(desired).cloned().collect::<Vec<_>>() {
            // 尽力:摘下已删除/已被排除的目录(新建的 target/node_modules 不该继续占配额)。
            let _ = watcher.unwatch(&dir);
            watched.remove(&dir);
        }
        if !ok {
            self.set_watcher_available(false);
        }
        ok
    }

    /// 新写入到达:让目标代次已经落后的**后台预热**构建尽快退出(前台接手)。
    ///
    /// 不这么做的话,一次过时的预热会白跑完整一轮(扫描 + 解析),前台只能等它收尾。
    fn cancel_stale_background_build(&self) {
        let dirty = self.tracker.dirty_epoch();
        let stale = {
            let flight = lock(&self.flight.state);
            flight.running.as_ref().and_then(|running| {
                (running.background && running.epoch < dirty).then(|| running.cancel.clone())
            })
        };
        if let Some(cancel) = stale {
            cancel.cancel();
        }
    }

    /// 事件分类与内存记账(纯内存、可单测):返回需要补挂监听的目录。
    ///
    /// 返回目录只有 Linux 会用到(逐目录 `inotify`);其它平台递归监听已覆盖。
    fn absorb_event(&self, event: &Event) -> Vec<PathBuf> {
        let mut new_dirs: Vec<PathBuf> = Vec::new();
        // 溢出:内核已丢掉未读事件,唯一安全动作是下一次查询全量对账。
        if event.need_rescan() {
            self.tracker.require_rescan("监听队列溢出(need_rescan)");
            return new_dirs;
        }
        // cookie 探针:序号先记下,等**本事件其余路径**都记完账后再确认水位。
        // 这样"cookie 被确认"严格等价于"它之前的队列已经全部进脏集"。
        let cookies: Vec<u64> = event
            .paths
            .iter()
            .filter_map(|path| cookie_seq(path))
            .collect();
        // 读事件(打开/关闭)与源码变化无关。
        if !matches!(event.kind, EventKind::Access(_)) {
            for path in &event.paths {
                // 1. cookie 探针文件本身绝不进脏集。
                if cookie_seq(path).is_some() {
                    continue;
                }
                // 2. 根外路径:与本次工作区无关。
                let Some(relative) = relative_in_root(&self.root, path) else {
                    continue;
                };
                // 3. Git 共变证据:只标脏由后台刷新,前台绝不跑 `git log`。
                if is_cochange_relative(&relative) {
                    self.tracker.mark_cochange_dirty();
                    self.cochange_worker.poke();
                    continue;
                }
                // 4. 临时文件/索引自身产物:重命名目标另算,这里只按路径本身过滤。
                // 必须先于目录判断：`.karta` 落盘与 `.git` 对象写入也会产生产物目录事件，
                // 不能反过来要求下一次查询全扫源码。
                if is_noise_relative(&relative) {
                    continue;
                }
                // 5. 本轮索引口径已经整目录剪掉的路径(pruned_dirs 与 scan_files 同源):
                // 扫描永远不收录它,目录与文件事件都可直接丢,不必浪费一次构建。
                if self.is_pruned(&relative) {
                    continue;
                }
                // 6. 有效源码目录:Linux 需要递归补挂监听;条目增删交给全量对账兜住补挂前事件。
                //    只认**真实目录**:`Path::is_dir()` 会跟随符号链接,一条
                //    `escape -> /etc` 的链接就能让事件泵把工作区外整棵目录注册进监听集合。
                if is_real_dir(path) {
                    self.tracker.require_rescan(format!("目录变化: {relative}"));
                    // 新建/移入的目录树:`inotify` 只报父目录里新增的这一层,
                    // 里面的多级子目录必须一次性递归补挂,否则深层编辑永久失明。
                    new_dirs.extend(collect_watch_dirs_from(&self.root, path, &|candidate| {
                        self.is_watch_skipped(candidate)
                    }));
                    continue;
                }
                // 7. 工程清单/忽略规则:整仓消歧与模块解析必须重算。
                if is_structural_relative(&relative) {
                    self.tracker.record_structural(&relative);
                    continue;
                }
                // 8. 已索引文件或看起来像源码的新文件:精确脏路径。
                if self.is_known(&relative) || is_indexable_like(&relative) {
                    self.tracker.record(&relative);
                    continue;
                }
                // 9. 不认识且已经不存在的路径:只有"可能带走了源码"才退化成全量对账。
                // 删一个 `.log`/编辑器临时文件就全扫源码是纯浪费;目录被删(事件明确说
                // 是 Folder,或父目录也没了)才是真的需要重新对账。
                if !path.exists() && self.vanished_needs_rescan(&relative, path, &event.kind) {
                    self.tracker
                        .require_rescan(format!("未知路径消失: {relative}"));
                }
            }
        }
        // 队列已经排空到这个 cookie:此刻它之前的本地事件都已写进 `DirtyTracker`。
        if let Some(barrier) = &self.cookie_barrier {
            for seq in cookies {
                barrier.observe(seq);
            }
        }
        new_dirs
    }

    /// 未知路径消失是否值得一次全量对账。
    ///
    /// 只有三种情况值得:路径本身像会被索引的源码/清单、事件明确说删的是**目录**
    /// (Linux 没有目录 `mtime` 兜底,整棵目录树被删只能靠全扫发现)、或父目录也一起没了。
    /// 单纯的无关文件删除(`.log`、编辑器临时文件)不值得全扫源码。
    fn vanished_needs_rescan(&self, relative: &str, path: &Path, kind: &EventKind) -> bool {
        if is_indexable_like(relative) {
            return true;
        }
        if matches!(kind, EventKind::Remove(RemoveKind::Folder)) {
            return true;
        }
        match path.parent() {
            Some(parent) => !parent.exists(),
            None => true,
        }
    }

    /// 事件回调(监听线程内执行):分类记账 + (Linux)动态补挂新建目录。
    ///
    /// 补挂失败一律把监听判为不可用:静默丢事件会让后续查询看到旧图却报 ready。
    /// 例外是**瞬时**错误(目录在这条事件与补挂之间被删/改名):跳过即可,后面的
    /// tick 会按最新目录树重新对齐。
    fn on_event(
        &self,
        watcher: &mut notify::RecommendedWatcher,
        event: Event,
        watched: &mut BTreeSet<PathBuf>,
    ) {
        let new_dirs = self.absorb_event(&event);
        if !new_dirs.is_empty() {
            // 目录树变了:让事件泵在下一次 tick 做一次完整对齐(含启动时漏掉的空目录)。
            self.mark_watch_dirs_dirty();
        }
        // 只有 Linux 需要逐目录补挂:Windows/macOS 是单句柄递归监听,再补挂子目录
        // 只会重复事件(甚至把"已在监听"当成失败)。
        if self.platform != Platform::Linux {
            return;
        }
        for dir in new_dirs {
            if watched.contains(&dir) {
                continue;
            }
            match watcher.watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    watched.insert(dir);
                }
                Err(error) if watch_failure_is_transient(&error, &dir) => {}
                Err(error) => {
                    eprintln!(
                        "karta-sync: 无法补挂监听 {} (后续查询走全量对账): {error}",
                        karta_index::display_path(&dir)
                    );
                    self.set_watcher_available(false);
                }
            }
        }
    }

    /// 这个相对路径是否落在当前代索引口径整目录剪掉的位置里。
    ///
    /// `pruned_dirs` 由 `scan_files` 产出(已把 `include_dirs` 救回的目录排除在外),
    /// 所以这里与索引口径天然一致,不需要在 CLI 侧重写 `GATED_DIRS` 启发式。
    fn is_pruned(&self, relative: &str) -> bool {
        read(&self.state)
            .manifest
            .as_ref()
            .is_some_and(|manifest| pruned_under(relative, &manifest.pruned_dirs))
    }

    /// 这个相对路径是否在当前代清单里。
    fn is_known(&self, relative: &str) -> bool {
        read(&self.state).manifest.as_ref().is_some_and(|manifest| {
            manifest.files.contains_key(relative) || manifest.manifests.contains_key(relative)
        })
    }
}

/// 目录树遍历:给出**全部**需要逐目录监听的目录(含空目录),按 `skip` 剪枝。
///
/// 纯逻辑 + `read_dir`,不碰 `notify`,因此可以平台无关地单测(见 `watch_dir_walk_*`)。
/// 不跟随符号链接:与 `scan_files` 的 `follow_links(false)` 同口径,避免逃出工作区。
fn collect_watch_dirs(root: &Path, skip: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    collect_watch_dirs_from(root, root, skip)
}

/// 从 `start` 开始的目录树遍历(含 `start` 自身);`root` 只用来算相对路径。
///
/// 只收录**真实目录**:`DirEntry::file_type()` 不跟随链接,弹出的目录再核一次
/// [`is_real_dir`],`start` 本身是符号链接时整棵树都不会被收录(否则
/// `escape -> /etc` 这种链接会把工作区外的目录注册进监听集合)。
fn collect_watch_dirs_from(root: &Path, start: &Path, skip: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![start.to_path_buf()];
    while let Some(dir) = stack.pop() {
        // 相对路径(根外/非法路径直接跳过:它们本就不该被监听);工作区根是空串。
        let relative = if dir == root {
            String::new()
        } else {
            match relative_in_root(root, &dir) {
                Some(relative) => relative,
                None => continue,
            }
        };
        if skip(&relative) || !is_real_dir(&dir) {
            continue;
        }
        out.push(dir.clone());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
    out
}

/// 监听注册失败是否是**瞬时**的(目录在注册那一刻已经不存在)?
///
/// 只有权限不足(`EACCES`)、监听配额耗尽(`ENOSPC`)这类持久错误才值得把整个原生
/// 监听判为不可用:一次 `rm -rf`/`mv` 期间的目录消失被当成"监听坏了",会让此后
/// 每一次查询都永久退化成全量对账。
fn watch_failure_is_transient(error: &notify::Error, dir: &Path) -> bool {
    match &error.kind {
        notify::ErrorKind::PathNotFound | notify::ErrorKind::WatchNotFound => true,
        notify::ErrorKind::Io(io) => io.kind() == std::io::ErrorKind::NotFound,
        // Windows 的 notify 对不存在的目录会落到 Generic；只在这一个兜底分支里
        // 用磁盘核对 NotFound，其它未知错误仍按持久错误降级。
        notify::ErrorKind::Generic(_) => matches!(
            std::fs::symlink_metadata(dir),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        ),
        _ => false,
    }
}

/// cookie 文件名里的序号(不是 cookie 返回 `None`)。
fn cookie_seq(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    name.strip_prefix(COOKIE_PREFIX)?.parse().ok()
}

// ---------------------------------------------------------------------------
// notify 监听(只在本 crate 出现)
// ---------------------------------------------------------------------------

/// 启动文件监听;返回 `false` 表示监听不可用(调用方只记录,不影响服务启动)。
///
/// - Windows/macOS:单句柄 `RecursiveMode::Recursive` + 用户态同口径过滤;
/// - Linux:`NonRecursive` 逐目录注册(只在有效源码目录上占 `inotify` 配额),
///   新建目录事件时动态补挂并把变更先交给全量对账兜住;
/// - Linux 额外非递归监听 `.git` 与 `.git/logs`:源码扫描排除 `.git`,但共变证据
///   (`.git/HEAD` / `.git/logs/HEAD`)必须看得见。
fn spawn_watcher(synchronizer: &Arc<WorkspaceSynchronizer>) -> bool {
    let core = Arc::clone(&synchronizer.core);
    let (event_tx, event_rx) = std::sync::mpsc::channel::<notify::Result<Event>>();
    // 回调**零 I/O、零分派**:只把事件塞进通道。cookie 的确认点在事件泵里
    // (见 `SyncCore::absorb_event`),否则"排队已排空"会在脏集记账之前就被证明。
    let callback = move |result: notify::Result<Event>| {
        // 接收端消失说明 server 已结束。
        let _ = event_tx.send(result);
    };
    let mut watcher = match notify::recommended_watcher(callback) {
        Ok(watcher) => watcher,
        Err(error) => {
            eprintln!("karta-sync: 无法创建文件监听(后续查询走全量对账): {error}");
            core.set_watcher_available(false);
            return false;
        }
    };
    let mut watched: BTreeSet<PathBuf> = BTreeSet::new();
    if !register_initial_watches(&mut watcher, &core, &mut watched) {
        eprintln!("karta-sync: 部分目录无法监听(后续查询走全量对账)");
        core.set_watcher_available(false);
        return false;
    }
    core.set_watcher_available(true);
    let pump_core = Arc::clone(&core);
    let shutdown = Arc::new(AtomicBool::new(false));
    let pump_shutdown = Arc::clone(&shutdown);
    match std::thread::Builder::new()
        .name("karta-watch".to_string())
        .spawn(move || pump(watcher, event_rx, pump_core, watched, pump_shutdown))
    {
        Ok(handle) => {
            core.set_watcher_thread(WatcherThread { shutdown, handle });
            true
        }
        Err(error) => {
            eprintln!("karta-sync: 无法启动监听线程(后续查询走全量对账): {error}");
            core.set_watcher_available(false);
            false
        }
    }
}

/// 初始监听注册:成功返回 `true`;任何必须覆盖的目录失败都返回 `false`。
///
/// `watched` 记录**已经注册成功**的目录,后续对齐只需看差集。
fn register_initial_watches(
    watcher: &mut notify::RecommendedWatcher,
    core: &SyncCore,
    watched: &mut BTreeSet<PathBuf>,
) -> bool {
    if core.platform != Platform::Linux {
        return match watcher.watch(&core.root, RecursiveMode::Recursive) {
            Ok(()) => {
                watched.insert(core.root.clone());
                true
            }
            Err(error) => {
                eprintln!("karta-sync: 无法监听 {}: {error}", core.root_display);
                false
            }
        };
    }
    // cookie 探针目录:没有它就证明不了"事件队列已排空",围栏会退化成全量对账。
    let sync_dir = core.root.join(SYNC_DIR);
    let mut ok = true;
    if std::fs::create_dir_all(&sync_dir).is_err() {
        ok = false;
    } else {
        // 崩溃遗留的探针文件先清掉(它们在磁盘上越积越多,而且永远等不到确认)。
        prune_stale_cookies(&sync_dir);
        if let Err(error) = watcher.watch(&sync_dir, RecursiveMode::NonRecursive) {
            eprintln!("karta-sync: 无法监听 cookie 目录: {error}");
            ok = false;
        }
    }
    // 逐目录注册:含启动时已存在的空目录(否则往里新建文件会永久漏检)。
    ok &= core.sync_watches(watcher, watched);
    // 共变证据:`.git` 不在源码目录集里,但它自己的 HEAD/reflog 必须看得见。
    for extra in [core.root.join(".git"), core.root.join(".git/logs")] {
        if extra.is_dir()
            && let Err(error) = watcher.watch(&extra, RecursiveMode::NonRecursive)
        {
            // 共变只是可选证据通道:监听不到就降级,不影响主图。
            eprintln!(
                "karta-sync: 无法监听 {} (共变刷新退化为按需): {error}",
                karta_index::display_path(&extra)
            );
        }
    }
    if !ok {
        core.tracker.require_rescan("部分目录无法监听");
    }
    ok
}

/// 清掉崩溃遗留的 cookie 探针文件(只删 `.cookie-` 前缀的普通文件)。
fn prune_stale_cookies(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if cookie_seq(&path).is_some() && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// 监听线程主循环:事件只进内存脏集,错误一律升级成 `rescan`。
///
/// 循环用 `recv_timeout` 而非阻塞 `recv`:①`flush()` 要能按 [`WATCH_PUMP_TICK`] 内可控
/// 的延迟停掉线程;②低频对齐逐目录监听集合(新建空目录/全量对账后的目录补齐)。
fn pump(
    mut watcher: notify::RecommendedWatcher,
    events: Receiver<notify::Result<Event>>,
    core: Arc<SyncCore>,
    mut watched: BTreeSet<PathBuf>,
    shutdown: Arc<AtomicBool>,
) {
    loop {
        if shutdown.load(Ordering::Acquire) || core.shutting_down.load(Ordering::Acquire) {
            return;
        }
        match events.recv_timeout(WATCH_PUMP_TICK) {
            Ok(Ok(event)) => {
                core.on_event(&mut watcher, event, &mut watched);
                // 只有"确有源码/结构脏"才唤醒后台预热(共变证据变化不算)。
                if core.tracker.is_dirty() {
                    // 新的写入已经到达:过时的后台预热白跑一轮没有意义,让它让位。
                    core.cancel_stale_background_build();
                    core.prewarm.poke();
                }
            }
            Ok(Err(error)) => {
                eprintln!("karta-sync: 监听报错,下次查询全量对账: {error}");
                core.tracker.require_rescan(format!("监听错误: {error}"));
                core.prewarm.poke();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                core.set_watcher_available(false);
                eprintln!("karta-sync: 文件监听通道断开,后续查询走全量对账");
                return;
            }
        }
        // 目录集合变了(新建/移入目录、全量对账、发布新清单):对齐一次监听集合。
        if core.platform == Platform::Linux && core.take_watch_dirs_dirty() {
            core.sync_watches(&mut watcher, &mut watched);
        }
    }
}

// ---------------------------------------------------------------------------
// 宿主门面
// ---------------------------------------------------------------------------

/// 工作区同步器:CLI 侧实现 `GraphSynchronizer` 的门面。
///
/// 只持 `Weak<GraphService>`(见 [`WorkspaceSynchronizer::attach`]),服务持
/// `Arc<dyn GraphSynchronizer>`,因此不会形成引用循环。
pub struct WorkspaceSynchronizer {
    core: Arc<SyncCore>,
}

impl WorkspaceSynchronizer {
    /// 打开工作区同步器:加载上一代图/清单作内存基线,并置"启动即对账"。
    pub fn open(config: SyncConfig) -> Result<Arc<Self>> {
        let root = std::fs::canonicalize(&config.root).map_err(|error| KartaError::Index {
            path: config.root.clone(),
            message: format!("无法解析工作区根: {error}"),
        })?;
        if !root.is_dir() {
            return Err(KartaError::Index {
                path: root,
                message: "工作区根不是目录".to_string(),
            });
        }
        let manifest_path = config.manifest_path();
        let manifest = IndexManifest::load(&manifest_path).ok().map(Arc::new);
        let platform = Platform::current();
        let tracker = DirtyTracker::new();
        // 后端聚合:语言解析器(crate::registry) + 制品注册表(karta_artifacts::registry)
        // + StaticManifestProvider + core 的内存 IncrementalSession。
        let backend = SessionBackend::open(
            root.clone(),
            &config.graph_path,
            &manifest_path,
            config.options.clone(),
        )?;
        // 共变通道的启用条件:上一代图里带共变证据,或用户显式要求采集。
        let cochange_enabled =
            config.options.collect_cochange || backend.cochange_snapshot().is_some();
        // cookie 通道只有 Linux 会用到,但屏障本身在任何平台都能构造(不需要 cfg)。
        let cookie_barrier =
            (platform == Platform::Linux).then(|| Arc::new(CookieBarrier::default()));
        let fence = Box::new(LiveFence::new(
            root.clone(),
            config.options.clone(),
            platform,
            manifest.clone(),
            cookie_barrier.as_ref().map(Arc::clone),
        ));
        let root_display = karta_index::display_path(&root);
        let core = SyncCore::assemble(CoreParts {
            root,
            root_display,
            graph_path: config.graph_path,
            manifest_path,
            platform,
            options: config.options.clone(),
            tracker: Arc::clone(&tracker),
            fence,
            backend: Box::new(backend),
            checkpointer: DiskCheckpointer::start(),
            manifest,
            cookie_barrier,
            cochange_collector: Arc::new(GitCochangeCollector),
            cochange_enabled,
            preempt_budget: PREEMPT_BUDGET,
        });
        core.start_background_workers();
        // 进程外改动(含停机期间的编辑)必须被看到:第一次读屏障一定走全量对账。
        tracker.require_rescan("启动对账");
        if cochange_enabled {
            // 停机期间可能提交过:后台静默刷新一次共变(仍然不在查询路径)。
            tracker.mark_cochange_dirty();
            core.cochange_worker.poke();
        }
        Ok(Arc::new(Self { core }))
    }

    /// 绑定 MCP 服务:服务侧注入 `Arc<dyn GraphSynchronizer>`,同步器侧只持
    /// `Weak<GraphService>` 回调发布——两个方向都不形成引用循环。
    pub fn attach(self: &Arc<Self>, service: &Arc<GraphService>) {
        // 显式升格成 trait object:两个方向各持一个方向的引用(服务持 Arc<dyn ...>,
        // 同步器持 Weak<GraphService>),因此不会形成引用循环。
        let barrier: Arc<dyn GraphSynchronizer> = self.clone();
        // 先让 core 对齐服务初始代次并建立 Weak 回调，再把屏障暴露给服务：
        // 反序会让并发首查在 generation=0 的 core 上短暂可见。
        self.core.attach(service);
        service.set_synchronizer(barrier);
    }

    /// 启动文件监听(纯优化:失败只记录,查询自动退化成全量对账)。
    pub fn start_watcher(self: &Arc<Self>) -> bool {
        spawn_watcher(self)
    }

    /// stdio EOF 后同步刷盘(幂等)。
    pub fn flush(&self) {
        self.core.flush();
    }

    /// 执行一次读屏障(测试/宿主直接用;语义与 `sync_before_query` 相同)。
    #[allow(dead_code)]
    pub fn sync(&self, hint: &QuerySyncHint) -> Result<SyncTelemetry> {
        self.core.sync(hint)
    }

    /// 当前已发布代次(诊断/测试入口)。
    #[allow(dead_code)]
    pub fn generation(&self) -> u64 {
        self.core.generation()
    }

    /// 已执行的构建批数(诊断入口)。
    pub fn builds(&self) -> u64 {
        self.core.builds()
    }

    /// 已同步到的写入代次(诊断入口:退出日志用它说明"有没有落下未同步的写入")。
    pub fn synced_epoch(&self) -> u64 {
        self.core.tracker.synced_epoch()
    }

    /// 脏集(测试注入 `need_rescan` / 断言分类结果)。
    #[allow(dead_code)]
    pub fn tracker(&self) -> &Arc<DirtyTracker> {
        &self.core.tracker
    }

    /// 同步器内核(测试用)。
    #[allow(dead_code)]
    pub(crate) fn core(&self) -> &Arc<SyncCore> {
        &self.core
    }
}

impl Drop for WorkspaceSynchronizer {
    fn drop(&mut self) {
        self.core.flush();
    }
}

impl GraphSynchronizer for WorkspaceSynchronizer {
    fn sync_before_query(&self, hint: &QuerySyncHint) -> Result<SyncTelemetry> {
        self.core.sync(hint)
    }

    fn force_refresh(&self) -> Result<SyncTelemetry> {
        self.core.sync(&QuerySyncHint {
            target_paths: Vec::new(),
            changed_paths: Vec::new(),
            mode: SyncMode::Strict,
        })
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------
//
// 约定:
// - 脏集/分类/围栏/落盘用**纯单测**(注入假围栏与假后端),不依赖 OS 事件时序;
// - 端到端用**真实** Rust extractor + 临时仓库 + 真实 `GraphService`/`McpServer`,
//   断言"最后一次写入后 0 ms 立即查询"能看到最后写入;
// - 依赖 `karta-index` 尚未落地的内存 `IncrementalSession` 的私有接口一律不进测试。
#[cfg(test)]
mod tests {
    use super::*;
    use karta_mcp::McpServer;
    use notify::EventKind;
    use notify::event::{Flag, ModifyKind, RenameMode};
    use serde_json::{Value, json};
    use std::fs;
    use std::sync::mpsc;

    // -- 测试脚手架 ---------------------------------------------------------

    /// 建一个临时工作区并写入给定文件。
    fn workspace(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("临时目录");
        for (relative, text) in files {
            let path = dir.path().join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("创建父目录");
            }
            fs::write(&path, text).expect("写入文件");
        }
        dir
    }

    /// 刚写入的文件戳处在 `RACY_WINDOW_MS`(25 ms)竞态窗内:围栏测试要等出窗。
    const RACY_SETTLE_MS: u64 = karta_index::manifest::RACY_WINDOW_MS + 5;

    /// 测试等待后台线程/落盘的上限:CI 并行负载下调度或 fsync 可能停顿数百毫秒,给足余量。
    const TEST_WAIT: Duration = Duration::from_secs(15);

    /// 快路径用的查询提示。
    fn hint(mode: SyncMode) -> QuerySyncHint {
        QuerySyncHint {
            target_paths: Vec::new(),
            changed_paths: Vec::new(),
            mode,
        }
    }

    /// 只带"关注路径"(scope/file/targets 之类)的查询提示。
    fn hint_targets(paths: &[&str]) -> QuerySyncHint {
        QuerySyncHint {
            target_paths: paths.iter().map(|path| path.to_string()).collect(),
            changed_paths: Vec::new(),
            mode: SyncMode::Auto,
        }
    }

    /// 带"显式写入声明"(changed_files)的查询提示。
    fn hint_changed(paths: &[&str]) -> QuerySyncHint {
        QuerySyncHint {
            target_paths: Vec::new(),
            changed_paths: paths.iter().map(|path| path.to_string()).collect(),
            mode: SyncMode::Auto,
        }
    }

    /// 可配置的假围栏(隔离 OS 行为);状态在 `Arc` 里,测试可在注入后继续改剧本。
    #[derive(Clone)]
    struct FakeFence {
        report: Arc<Mutex<FenceReport>>,
        adopted_files: Arc<Mutex<Option<usize>>>,
        /// `adopt` 被调用的次数(断言"被拒绝的旧发布绝不回滚围栏基线")。
        adopts: Arc<AtomicU64>,
        /// `check` 被调用的次数(断言 Strict 下同一轮不重复全扫)。
        checks: Arc<AtomicU64>,
        /// 报告只生效一次(之后自动变干净):用于"本轮有变化、下一轮就干净"的剧本。
        once: Arc<AtomicBool>,
        /// 最近一次 `adopt` 进来的清单标记(用 `extractor` 区分代次)。
        adopted_tag: Arc<Mutex<Option<String>>>,
    }

    impl FakeFence {
        fn clean() -> Self {
            Self {
                report: Arc::new(Mutex::new(FenceReport::default())),
                adopted_files: Arc::new(Mutex::new(None)),
                adopts: Arc::new(AtomicU64::new(0)),
                checks: Arc::new(AtomicU64::new(0)),
                once: Arc::new(AtomicBool::new(false)),
                adopted_tag: Arc::new(Mutex::new(None)),
            }
        }

        /// 让围栏永远报告这批路径"变了"(用来构造"永远追不上"的场景)。
        fn set_changed(&self, paths: &[&str]) {
            let mut report = lock(&self.report);
            report.changed = paths.iter().map(|path| path.to_string()).collect();
            report.full_rescan = true;
        }

        /// 只报告一次"变了",之后的核验一律干净。
        fn set_changed_once(&self, paths: &[&str]) {
            self.set_changed(paths);
            self.once.store(true, Ordering::Release);
        }

        fn adopt_count(&self) -> u64 {
            self.adopts.load(Ordering::Acquire)
        }

        fn check_count(&self) -> u64 {
            self.checks.load(Ordering::Acquire)
        }

        fn adopted_tag(&self) -> Option<String> {
            lock(&self.adopted_tag).clone()
        }
    }

    impl Fence for FakeFence {
        fn check(&self, _context: &FenceContext<'_>) -> Result<FenceReport> {
            self.checks.fetch_add(1, Ordering::AcqRel);
            let report = lock(&self.report).clone();
            if report.full_rescan && self.once.swap(false, Ordering::AcqRel) {
                let mut stored = lock(&self.report);
                stored.changed.clear();
                stored.full_rescan = false;
            }
            Ok(report)
        }

        fn adopt(&self, manifest: Option<&Arc<IndexManifest>>, _stamps: &BTreeMap<String, u64>) {
            self.adopts.fetch_add(1, Ordering::AcqRel);
            if let Some(manifest) = manifest {
                *lock(&self.adopted_files) = Some(manifest.file_count());
                *lock(&self.adopted_tag) = Some(manifest.extractor.clone());
            }
        }
    }

    /// 假后端:计数、可延迟、可取消感知、可返回指定的共变刷新结果。
    struct FakeBackend {
        builds: Arc<AtomicU64>,
        refreshes: Arc<AtomicU64>,
        delay: Duration,
        /// 睡眠期间检查取消信号(模拟 core 在文件边界检查 `CancelToken`)。
        cancel_aware: bool,
        /// 每轮的清单戳递增(模拟"每次构建都有真实变化")。
        rise_stamp: bool,
        cochange_result: CochangeRefresh,
        /// 是否支持两段式共变刷新。
        split_cochange: bool,
        /// 每次构建产出的快照(测试要拿旧 `Built` 去试"迟到发布")。
        produced: Arc<Mutex<Vec<Built>>>,
        /// 下一次 `rebuild` 直接 panic(验证 Flight 的 RAII 收尾)。
        panic_next: Arc<AtomicBool>,
        /// 每轮构建返回的读取失败/忙写重试路径(验证 H1 延迟回推)。
        retry_paths: Vec<String>,
        /// 每轮报告的重解析文件数(真实 core 只在内容真的重解析时非零)。
        parsed: usize,
    }

    impl FakeBackend {
        fn new(builds: Arc<AtomicU64>, delay: Duration) -> Self {
            Self {
                builds,
                refreshes: Arc::new(AtomicU64::new(0)),
                delay,
                cancel_aware: false,
                rise_stamp: false,
                cochange_result: CochangeRefresh::Unsupported,
                split_cochange: false,
                produced: Arc::new(Mutex::new(Vec::new())),
                panic_next: Arc::new(AtomicBool::new(false)),
                retry_paths: Vec::new(),
                parsed: 0,
            }
        }

        /// 每轮构建都报告读取失败/忙写路径(验证 H1 延迟回推)。
        fn with_retry_paths(mut self, paths: &[&str]) -> Self {
            self.retry_paths = paths.iter().map(|path| (*path).to_string()).collect();
            self
        }

        /// 每轮都报告"真的重解析了一个文件"(真实 core 只在内容变了时非零)。
        fn with_parsed(mut self, parsed: usize) -> Self {
            self.parsed = parsed;
            self
        }

        /// 构建期间会检查取消信号(用于抢占测试)。
        fn new_cancel_aware(builds: Arc<AtomicU64>, delay: Duration) -> Self {
            Self {
                cancel_aware: true,
                ..Self::new(builds, delay)
            }
        }

        /// 每轮构建都产出不同的清单戳(用于"永远追不上"的追赶上限测试)。
        fn new_with_rising_stamp(builds: Arc<AtomicU64>) -> Self {
            Self {
                rise_stamp: true,
                ..Self::new(builds, Duration::ZERO)
            }
        }

        fn with_refresh(
            builds: Arc<AtomicU64>,
            refreshes: Arc<AtomicU64>,
            result: CochangeRefresh,
        ) -> Self {
            Self {
                builds,
                refreshes,
                delay: Duration::ZERO,
                cancel_aware: false,
                rise_stamp: false,
                cochange_result: result,
                split_cochange: false,
                produced: Arc::new(Mutex::new(Vec::new())),
                panic_next: Arc::new(AtomicBool::new(false)),
                retry_paths: Vec::new(),
                parsed: 0,
            }
        }

        /// 支持两段式共变刷新(第一段给输入、第三段应用锁外采集结果)。
        fn with_split_cochange(builds: Arc<AtomicU64>) -> Self {
            Self {
                split_cochange: true,
                ..Self::new(builds, Duration::ZERO)
            }
        }
    }

    impl SyncBackend for FakeBackend {
        fn rebuild(&mut self, request: &SyncRequest<'_>) -> Result<Built> {
            let round = self.builds.fetch_add(1, Ordering::AcqRel) + 1;
            if self.cancel_aware {
                let deadline = Instant::now() + self.delay;
                while Instant::now() < deadline {
                    if request.cancel.is_cancelled() {
                        return Err(KartaError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            } else if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            if self.panic_next.swap(false, Ordering::AcqRel) {
                panic!("测试注入:构建 panic(验证 Flight 的 RAII 收尾)");
            }
            let mut manifest = IndexManifest::new(Path::new("/tmp/karta-fake"), "fake");
            let size = if self.rise_stamp { round } else { 1 };
            manifest.files.insert(
                "src/lib.rs".to_string(),
                karta_index::FileStamp::new(size, 1, "fake", 1),
            );
            let built = Built {
                graph: Arc::new(Graph::new()),
                manifest: Arc::new(manifest),
                unresolved: Arc::from(Vec::new()),
                dropped: Arc::from(Vec::new()),
                parsed: self.parsed,
                removed: 0,
                full_relink: false,
                retry_paths: self.retry_paths.clone(),
            };
            lock(&self.produced).push(built.clone());
            Ok(built)
        }

        fn refresh_cochange(&mut self) -> Result<CochangeRefresh> {
            self.refreshes.fetch_add(1, Ordering::AcqRel);
            Ok(self.cochange_result.clone())
        }

        fn supports_split_cochange(&self) -> bool {
            self.split_cochange
        }

        fn cochange_inputs(&mut self) -> Result<Option<CochangeInputs>> {
            Ok(Some(CochangeInputs {
                root: PathBuf::from("/tmp/karta-fake"),
                files: BTreeSet::from(["src/lib.rs".to_string()]),
                window_days: 30,
            }))
        }

        fn apply_cochange(&mut self, collected: CochangeCollected) -> Result<CochangeApplied> {
            match collected {
                // 采集到快照就产出一代新图(模拟 core 应用成功)。
                CochangeCollected::Snapshot(_) => {
                    let mut manifest = IndexManifest::new(Path::new("/tmp/karta-fake"), "cochange");
                    manifest.files.insert(
                        "src/lib.rs".to_string(),
                        karta_index::FileStamp::new(1, 1, "fake", 1),
                    );
                    Ok(CochangeApplied::Published(Built {
                        graph: Arc::new(Graph::new()),
                        manifest: Arc::new(manifest),
                        unresolved: Arc::from(Vec::new()),
                        dropped: Arc::from(Vec::new()),
                        parsed: 0,
                        removed: 0,
                        full_relink: false,
                        retry_paths: Vec::new(),
                    }))
                }
                // 不可用/失败:没有可发布的变化(保留旧图)。
                CochangeCollected::Unavailable | CochangeCollected::Failed(_) => {
                    Ok(CochangeApplied::Unchanged)
                }
            }
        }
    }

    /// 组装一个假后端/假围栏的内核(不启动后台共变线程)。
    fn fake_core(
        root: &Path,
        tracker: Arc<DirtyTracker>,
        fence: FakeFence,
        backend: FakeBackend,
        cochange_enabled: bool,
    ) -> Arc<SyncCore> {
        fake_core_with(
            root,
            tracker,
            fence,
            backend,
            cochange_enabled,
            Arc::new(GitCochangeCollector),
        )
    }

    /// 同上,但可注入自定义共变采集器与后端(两段式共变 / 锁外采集测试用)。
    fn fake_core_with(
        root: &Path,
        tracker: Arc<DirtyTracker>,
        fence: FakeFence,
        backend: impl SyncBackend + 'static,
        cochange_enabled: bool,
        collector: Arc<dyn CochangeCollector>,
    ) -> Arc<SyncCore> {
        fake_core_with_budget(
            root,
            tracker,
            fence,
            backend,
            cochange_enabled,
            collector,
            PREEMPT_BUDGET,
        )
    }

    /// 同上,但可注入追赶预算(验证"合法长构建 ≠ 连续抢占")。
    fn fake_core_with_budget(
        root: &Path,
        tracker: Arc<DirtyTracker>,
        fence: impl Fence + 'static,
        backend: impl SyncBackend + 'static,
        cochange_enabled: bool,
        collector: Arc<dyn CochangeCollector>,
        preempt_budget: Duration,
    ) -> Arc<SyncCore> {
        let _ = fs::create_dir_all(root.join(".karta"));
        SyncCore::assemble(CoreParts {
            root: root.to_path_buf(),
            root_display: karta_index::display_path(root),
            graph_path: root.join(".karta/graph.json"),
            manifest_path: root.join(".karta/manifest.json"),
            platform: Platform::Other,
            options: IndexOptions {
                respect_gitignore: false,
                ..IndexOptions::default()
            },
            tracker,
            fence: Box::new(fence),
            backend: Box::new(backend),
            checkpointer: DiskCheckpointer::start_with(
                Duration::from_millis(5),
                Duration::from_millis(50),
            ),
            manifest: None,
            cookie_barrier: None,
            cochange_collector: collector,
            cochange_enabled,
            preempt_budget,
        })
    }

    /// 用**真实**会话后端 + **真实**围栏组装内核,并把围栏固定在「监听健康 + Linux
    /// cookie 已确认」这一级:L0 只核验脏集/热集/提示路径,**不会**因此多跑一次全扫。
    ///
    /// 这是复现 `R2-B1` 那种窗口的必要条件:围栏核验之后、`rebuild` 之前发生的改动
    /// 只能被会话自己的全量扫描看见,围栏的脏批里没有它。
    fn linux_l0_core(
        root: &Path,
        options: IndexOptions,
        barrier: &Arc<CookieBarrier>,
        fence: Box<dyn Fence>,
    ) -> Arc<SyncCore> {
        let graph_path = root.join(".karta/graph.json");
        let manifest_path = root.join(".karta/manifest.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let backend = SessionBackend::open(
            root.to_path_buf(),
            &graph_path,
            &manifest_path,
            options.clone(),
        )
        .expect("打开会话后端");
        let core = SyncCore::assemble(CoreParts {
            root: root.to_path_buf(),
            root_display: karta_index::display_path(root),
            graph_path,
            manifest_path,
            platform: Platform::Linux,
            options,
            tracker: DirtyTracker::new(),
            fence,
            backend: Box::new(backend),
            checkpointer: DiskCheckpointer::start_with(
                Duration::from_millis(5),
                Duration::from_millis(50),
            ),
            manifest: None,
            cookie_barrier: Some(Arc::clone(barrier)),
            cochange_collector: Arc::new(GitCochangeCollector),
            cochange_enabled: false,
            preempt_budget: PREEMPT_BUDGET,
        });
        // 事件泵健康:围栏稳定停在 L0/L1 的 cookie 那级,不会退化成全量对账。
        core.set_watcher_available(true);
        core
    }

    /// cookie 屏障:水位预先推到无穷远 ⇒ 探针立刻确认(等价于"事件泵已排空队列")。
    fn drained_barrier() -> Arc<CookieBarrier> {
        let barrier = Arc::new(CookieBarrier::default());
        barrier.observe(u64::MAX);
        barrier
    }

    /// 测试用:包一层共享句柄,注入内核后仍能检查真实围栏的基线。
    struct SharedFence(Arc<LiveFence>);

    impl Fence for SharedFence {
        fn check(&self, context: &FenceContext<'_>) -> Result<FenceReport> {
            self.0.check(context)
        }

        fn adopt(&self, manifest: Option<&Arc<IndexManifest>>, stamps: &BTreeMap<String, u64>) {
            self.0.adopt(manifest, stamps)
        }
    }

    /// 围栏基线上的文件集合(断言"围栏 adopt 与图代次不互相欺骗")。
    fn fence_files(fence: &LiveFence) -> Option<BTreeSet<String>> {
        read(&fence.manifest)
            .as_ref()
            .map(|manifest| manifest.files.keys().cloned().collect())
    }

    /// 服务快照里的文件集合。
    fn service_files(service: &GraphService) -> Option<BTreeSet<String>> {
        service.snapshot().manifest.as_ref().map(|manifest| {
            manifest
                .files
                .keys()
                .chain(manifest.manifests.keys())
                .cloned()
                .collect()
        })
    }

    /// 图里是否出现某个符号标签。
    fn graph_has(service: &GraphService, label: &str) -> bool {
        service
            .snapshot()
            .graph
            .as_ref()
            .is_some_and(|graph| graph.nodes().any(|node| node.label == label))
    }

    /// 把文件 mtime 刷新到此刻(让清单戳落在 `RACY_WINDOW_MS` 竞态窗内)。
    fn touch_now(path: &Path) {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("打开待刷新文件");
        file.set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::now()))
            .expect("刷新 mtime");
    }

    /// 建一个目录符号链接;平台不允许(Windows 无开发者模式/非管理员)时返回 `false`。
    fn symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    /// 测试用适配器:把裸 [`SyncCore`] 包成 `GraphSynchronizer`。
    struct CoreSynchronizer(Arc<SyncCore>);

    impl GraphSynchronizer for CoreSynchronizer {
        fn sync_before_query(&self, hint: &QuerySyncHint) -> Result<SyncTelemetry> {
            self.0.sync(hint)
        }

        fn force_refresh(&self) -> Result<SyncTelemetry> {
            self.0.sync(&QuerySyncHint {
                target_paths: Vec::new(),
                changed_paths: Vec::new(),
                mode: SyncMode::Strict,
            })
        }
    }

    /// 打开真实工作区(真实 extractor + 真实围栏 + 真实后端)并绑定图服务。
    fn real_workspace(
        dir: &tempfile::TempDir,
        options: IndexOptions,
    ) -> (Arc<WorkspaceSynchronizer>, Arc<GraphService>, PathBuf) {
        let root = dir.path().to_path_buf();
        let graph_path = root.join(".karta").join("graph.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let synchronizer =
            WorkspaceSynchronizer::open(SyncConfig::new(&root, &graph_path, options))
                .expect("打开同步器");
        let service = Arc::new(GraphService::open(&graph_path).expect("打开图服务"));
        synchronizer.attach(&service);
        (synchronizer, service, graph_path)
    }

    /// 调一次 MCP 工具并解析文本 JSON 结果。
    fn tool_payload(server: &McpServer, name: &str, args: Value) -> Value {
        let response = server
            .handle_value(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }))
            .expect("tools/call 必须有响应");
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("工具结果是文本 JSON")
            .to_string();
        serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("工具结果不是 JSON({error}): {text}"))
    }

    /// 命中的符号标签里是否有 `label`。
    fn hits_contain(payload: &Value, label: &str) -> bool {
        payload["hits"]
            .as_array()
            .is_some_and(|hits| hits.iter().any(|hit| hit["label"] == label))
    }

    /// 结果里是否提到某个文件(形状无关的稳健断言)。
    fn mentions(payload: &Value, needle: &str) -> bool {
        serde_json::to_string(payload).is_ok_and(|text| text.contains(needle))
    }

    // -- 路径规范化与分类 ---------------------------------------------------

    #[test]
    fn path_normalization_rejects_escapes_and_normalizes_separators() {
        assert_eq!(
            sanitize_relative("./src//lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        assert_eq!(
            sanitize_relative("src\\lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        assert_eq!(sanitize_relative("a/./b").as_deref(), Some("a/b"));
        // `..` 逃逸、盘符、空串一律拒绝。
        assert_eq!(sanitize_relative("a/../../etc/passwd"), None);
        assert_eq!(sanitize_relative("C:/windows/system32"), None);
        assert_eq!(sanitize_relative("src/a.rs:stream"), None);
        assert_eq!(sanitize_relative(""), None);

        let root = Path::new("C:/repo");
        assert_eq!(
            relative_in_root(root, Path::new("C:/repo/src/lib.rs")).as_deref(),
            Some("src/lib.rs")
        );
        // verbatim 前缀(`\\?\`)是 Windows 概念:Unix 上 `Path` 不解析它,整串会被当成
        // 一个普通相对路径分量,`strip_prefix` 与分量比对都不会命中。这条断言只在
        // Windows 上有意义,Unix 下运行会恒返回 `None`。
        #[cfg(windows)]
        assert_eq!(
            relative_in_root(root, Path::new(r"\\?\C:\repo\src\lib.rs")).as_deref(),
            Some("src/lib.rs")
        );
        // 根外路径不能被"字面父目录名"误判成工作区内。
        assert_eq!(relative_in_root(root, Path::new("C:/other/x.rs")), None);
        assert_eq!(relative_in_root(root, root), None);
    }

    #[test]
    fn noise_structural_and_cochange_classification() {
        for noise in [
            ".karta/graph.json.tmp",
            ".karta/.sync/.cookie-7",
            ".git/index",
            "src/lib.rs.swp",
            "src/lib.rs.swpx",
            "src/lib.rs~",
            "src/4913",
            "src/.goutputstream-abc",
            "src/#autosave#",
            "src/lib.rs.tmp",
        ] {
            assert!(is_noise_relative(noise), "{noise} 应被当成噪声");
        }
        for real in ["src/lib.rs", "Cargo.toml", "README.md", "src/main.ts"] {
            assert!(!is_noise_relative(real), "{real} 不应被当成噪声");
        }

        for structural in [
            "Cargo.toml",
            "package.json",
            "tsconfig.json",
            "go.mod",
            "compile_commands.json",
            "pom.xml",
            "pyproject.toml",
            ".gitignore",
            ".kartaignore",
            "crates/a/Cargo.toml",
        ] {
            assert!(
                is_structural_relative(structural),
                "{structural} 必须置 structural"
            );
        }
        assert!(!is_structural_relative("src/lib.rs"));

        assert!(is_cochange_relative(".git/HEAD"));
        assert!(is_cochange_relative(".git/logs/HEAD"));
        assert!(!is_cochange_relative(".git/index"));
        assert!(!is_cochange_relative("src/head"));
    }

    // -- DirtyTracker -------------------------------------------------------

    #[test]
    fn dirty_tracker_dedupes_hot_set_and_keeps_epoch_tagged_paths() {
        let tracker = DirtyTracker::new();
        for round in 0..100 {
            tracker.record(&format!("src/file_{round}.rs"));
        }
        assert_eq!(tracker.dirty_paths().len(), 100);
        let hot = tracker.hot_files();
        assert_eq!(hot.len(), HOT_FILES_CAPACITY, "热集容量必须封顶 64");
        assert_eq!(hot.last().map(String::as_str), Some("src/file_99.rs"));

        // 重复记录同一条路径:脏集不增,热集里只保留最新位置。
        tracker.record("src/file_99.rs");
        assert_eq!(tracker.dirty_paths().len(), 100);
        assert_eq!(
            tracker
                .hot_files()
                .iter()
                .filter(|item| *item == "src/file_99.rs")
                .count(),
            1
        );

        let batch = tracker.take_batch();
        assert_eq!(batch.paths.len(), 100);
        assert!(!batch.rescan && !batch.structural);
        assert!(tracker.dirty_paths().is_empty(), "取批后脏集清空");
        tracker.mark_synced(batch.epoch);
        assert_eq!(tracker.synced_epoch(), batch.epoch);

        // 同步期间又被写入的路径不能被"清批"吃掉。
        tracker.record("src/file_0.rs");
        assert_eq!(tracker.dirty_paths(), vec!["src/file_0.rs".to_string()]);

        // 结构清单与 rescan 标记。
        tracker.record_structural("Cargo.toml");
        assert!(tracker.structural_dirty());
        tracker.require_rescan("溢出");
        assert!(tracker.rescan_needed());
        let batch = tracker.take_batch();
        assert!(batch.rescan && batch.structural);
        assert_eq!(batch.rescan_reason.as_deref(), Some("溢出"));

        // 失败退回:整批回到脏集,标记不丢。
        tracker.requeue(&batch, "构建失败");
        assert!(tracker.rescan_needed());
        assert!(tracker.structural_dirty());
        assert!(tracker.dirty_paths().contains(&"Cargo.toml".to_string()));
    }

    // -- 事件分类 -----------------------------------------------------------

    #[test]
    fn rename_targets_survive_temp_paths_and_structural_files_mark_dirty() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );

        // 原子保存:`vim` 写 `.swp` 再 rename 覆盖,目标必须保留。
        let event = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
            .add_path(root.join("src/lib.rs.swp"))
            .add_path(root.join("src/lib.rs"));
        assert!(core.absorb_event(&event).is_empty());
        assert_eq!(tracker.dirty_paths(), vec!["src/lib.rs".to_string()]);
        assert!(
            !tracker.hot_files().iter().any(|path| path.contains(".swp")),
            "临时文件绝不进热集"
        );

        // `RenameMode::Both` 携带 from/to:临时名丢弃、目标保留。
        let event = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(root.join("src/lib.rs.tmp"))
            .add_path(root.join("src/lib.rs"));
        core.absorb_event(&event);
        assert_eq!(tracker.dirty_paths(), vec!["src/lib.rs".to_string()]);

        // 临时文件单独出现:完全忽略。
        let event = Event::new(EventKind::Create(notify::event::CreateKind::File))
            .add_path(root.join("src/lib.rs.tmp"));
        core.absorb_event(&event);
        assert_eq!(tracker.dirty_paths(), vec!["src/lib.rs".to_string()]);

        // 工程清单:structural。
        let event =
            Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join("Cargo.toml"));
        core.absorb_event(&event);
        assert!(tracker.structural_dirty());

        // `.git/HEAD` 只标共变,不触发前台同步。
        let mut before = tracker.dirty_paths();
        before.sort();
        let event = Event::new(EventKind::Modify(ModifyKind::Any))
            .add_path(root.join(".git/HEAD"))
            .add_path(root.join(".git/logs/HEAD"));
        core.absorb_event(&event);
        assert!(tracker.cochange_dirty(), "HEAD 变化必须标共变");
        assert_eq!(tracker.dirty_paths(), before, "HEAD 不进脏集");
        assert!(
            !tracker
                .dirty_paths()
                .iter()
                .any(|path| path.starts_with(".git")),
            ".git 产物绝不进脏集"
        );

        // 索引产物、Git 与已剪枝目录的目录事件也必须先过滤：异步 checkpoint
        // 写 `.karta` 不应反过来令下一轮查询 rescan。
        let _ = tracker.take_batch();
        let mut scan_manifest = IndexManifest::new(&root, "test");
        scan_manifest.pruned_dirs = vec!["target/".into()];
        write(&core.state).manifest = Some(Arc::new(scan_manifest));
        for relative in [".karta", ".git", "target"] {
            fs::create_dir_all(root.join(relative)).expect("建噪声目录");
            let event =
                Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join(relative));
            assert!(core.absorb_event(&event).is_empty(), "{relative} 不应补挂");
            assert!(
                !tracker.rescan_needed(),
                "{relative} 目录事件不应触发源码全扫"
            );
        }

        // 新建有效源码目录:先交给全量对账,并返回需要补挂的目录。
        fs::create_dir_all(root.join("src/nested")).expect("建目录");
        let event = Event::new(EventKind::Create(notify::event::CreateKind::Folder))
            .add_path(root.join("src/nested"));
        let dirs = core.absorb_event(&event);
        assert_eq!(dirs, vec![root.join("src/nested")]);
        assert!(tracker.rescan_needed());

        // 溢出:need_rescan 必须置位。
        let tracker = DirtyTracker::new();
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        let event = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        core.absorb_event(&event);
        assert!(tracker.rescan_needed(), "need_rescan 必须升级成全量对账");

        core.flush();
    }

    // -- 单飞 ---------------------------------------------------------------

    #[test]
    fn singleflight_runs_one_build_for_concurrent_queries() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::from_millis(60)),
            false,
        );
        // 一次 burst 之后所有并发查询都该复用同一批构建。
        tracker.record("src/lib.rs");
        let mut handles = Vec::new();
        for _ in 0..8 {
            let core = Arc::clone(&core);
            handles.push(std::thread::spawn(move || core.sync(&hint(SyncMode::Auto))));
        }
        for handle in handles {
            handle.join().expect("线程不应 panic").expect("同步应成功");
        }
        assert_eq!(
            builds.load(Ordering::Acquire),
            1,
            "同代并发查询只能触发一批构建"
        );
        assert_eq!(core.builds(), 1);
        assert!(core.flight.cycles() >= 1);
        assert!(core.generation() >= 1);
        core.flush();
    }

    // -- 落盘 ---------------------------------------------------------------

    #[test]
    fn checkpointer_merges_versions_keeps_quiet_window_and_flushes_latest() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let graph_path = root.join(".karta/graph.json");
        let manifest_path = root.join(".karta/manifest.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");

        // 静默窗与等待上限都给足余量:ubuntu runner 并行跑几十个单测时,
        // 线程调度/落盘可能停顿数百毫秒,太紧的墙钟断言会把慢机器误判成实现错误。
        let quiet = Duration::from_millis(300);
        let checkpointer = DiskCheckpointer::start_with(quiet, Duration::from_secs(5));
        let graph = Arc::new(Graph::new());
        let enqueued = Instant::now();
        for round in 0..5u64 {
            let mut manifest = IndexManifest::new(&root, "test");
            // 用生成时间区分代次,验证最终落盘的是**最新**一代。
            manifest.generated_at_ms = round;
            checkpointer.enqueue(Checkpoint {
                graph_path: graph_path.clone(),
                manifest_path: manifest_path.clone(),
                root_display: karta_index::display_path(&root),
                graph: Arc::clone(&graph),
                unresolved: Arc::from(Vec::new()),
                dropped: Arc::from(Vec::new()),
                manifest: Arc::new(manifest),
            });
        }
        let enqueued_inside_window = enqueued.elapsed() < quiet;
        std::thread::sleep(Duration::from_millis(20));
        if enqueued.elapsed() < quiet {
            assert!(
                !manifest_path.exists(),
                "静默窗口内绝不能写盘(热查询路径零磁盘 I/O)"
            );
        }
        // 等静默窗口到期:5 代应合并成一次(或极少数几次)写盘。
        let deadline = Instant::now() + TEST_WAIT;
        while checkpointer.writes() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            checkpointer.writes() > 0,
            "静默窗口到期后必须落盘(等待上限 {TEST_WAIT:?} 已过)"
        );
        if enqueued_inside_window {
            assert!(checkpointer.merged() >= 1, "中间代必须被合并丢弃");
        }
        checkpointer.flush();
        let manifest = IndexManifest::load(&manifest_path).expect("清单落盘");
        assert_eq!(manifest.generated_at_ms, 4, "落盘必须是最新一代");
        assert!(GraphFile::load(&graph_path).is_ok(), "图必须落盘且可读");
        // flush 幂等。
        checkpointer.flush();
    }

    #[test]
    fn checkpointer_retains_failed_generation_for_exit_flush() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path();
        let blocked = root.join("blocked");
        // 父路径是普通文件:后台第一轮 create_dir_all/写图一定失败。
        fs::write(&blocked, "not a directory").expect("放置阻塞文件");
        let graph_path = blocked.join("graph.json");
        let manifest_path = blocked.join("manifest.json");
        let checkpointer =
            DiskCheckpointer::start_with(Duration::from_millis(20), Duration::from_millis(80));
        checkpointer.enqueue(Checkpoint {
            graph_path: graph_path.clone(),
            manifest_path: manifest_path.clone(),
            root_display: karta_index::display_path(root),
            graph: Arc::new(Graph::new()),
            unresolved: Arc::from(Vec::new()),
            dropped: Arc::from(Vec::new()),
            manifest: Arc::new(IndexManifest::new(root, "retry")),
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(!graph_path.exists(), "阻塞期间不应产生半份图");

        // 故障恢复后,退出 flush 必须拿到后台保留的同代任务并成功写齐两份文件。
        fs::remove_file(&blocked).expect("解除阻塞");
        fs::create_dir_all(&blocked).expect("创建输出目录");
        checkpointer.flush();
        assert!(GraphFile::load(&graph_path).is_ok(), "退出刷盘应补写图");
        assert_eq!(
            IndexManifest::load(&manifest_path)
                .expect("退出刷盘应补写清单")
                .extractor,
            "retry"
        );
    }

    // -- 围栏分级 -----------------------------------------------------------

    #[test]
    fn fence_l0_only_checks_listed_paths_and_strict_reconciles_everything() {
        let dir = workspace(&[
            ("src/hot.rs", "pub fn hot() {}\n"),
            ("src/cold.rs", "pub fn cold() {}\n"),
        ]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let graph_path = root.join(".karta/graph.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let options = IndexOptions::default();
        crate::run_index(&root, &graph_path, &options, true).expect("首轮索引");
        // 刚写的文件戳带有 `racy` 标记(25 ms 竞态窗):等出窗再跑一轮索引把它清掉,
        // 否则围栏按设计会一直要求读盘复核(那是正确行为,只是不适合当"干净基线")。
        std::thread::sleep(Duration::from_millis(RACY_SETTLE_MS));
        crate::run_index(&root, &graph_path, &options, false).expect("清竞态标记");
        let manifest = Arc::new(
            IndexManifest::load(&graph_path.with_file_name("manifest.json")).expect("清单"),
        );
        let fence = LiveFence::new(
            root.clone(),
            options.clone(),
            Platform::Linux,
            Some(Arc::clone(&manifest)),
            None,
        );

        // `racy` 只是“必须读内容复核”：内容没变时不能伪报脏。
        let mut racy = (*manifest).clone();
        if let Some(stamp) = racy.files.get_mut("src/hot.rs") {
            stamp.racy = true;
        }
        let racy = Arc::new(racy);
        let racy_fence = LiveFence::new(
            root.clone(),
            options.clone(),
            Platform::Linux,
            Some(Arc::clone(&racy)),
            None,
        );
        let mut changed = BTreeSet::new();
        racy_fence.diff_paths(
            &racy,
            &BTreeSet::from(["src/hot.rs".to_string()]),
            &mut changed,
        );
        assert!(changed.is_empty(), "racy 但内容相同的文件不应进脏集");

        // 等字节覆写 + 恢复原 mtime：只有 racy 内容复核能发现。
        let hot_path = root.join("src/hot.rs");
        let original = fs::metadata(&hot_path).expect("原元数据");
        let original_modified = original.modified().expect("原 mtime");
        let replacement = b"pub fn hox() {}\n";
        assert_eq!(replacement.len() as u64, original.len(), "测试必须等字节");
        fs::write(&hot_path, replacement).expect("等字节覆写");
        let file = fs::OpenOptions::new()
            .write(true)
            .open(&hot_path)
            .expect("打开改写文件");
        file.set_times(fs::FileTimes::new().set_modified(original_modified))
            .expect("恢复 mtime");
        drop(file);
        let mut changed = BTreeSet::new();
        racy_fence.diff_paths(
            &racy,
            &BTreeSet::from(["src/hot.rs".to_string()]),
            &mut changed,
        );
        assert!(
            changed.contains("src/hot.rs"),
            "同戳等字节覆写必须由内容复核发现"
        );

        // L0:列表里的文件变了就报。
        fs::write(root.join("src/hot.rs"), "pub fn hot_v2() {}\n").expect("改写");
        let mut changed = BTreeSet::new();
        fence.diff_paths(
            &manifest,
            &BTreeSet::from(["src/hot.rs".to_string()]),
            &mut changed,
        );
        assert!(changed.contains("src/hot.rs"));
        // 同一时刻的冷文件没变,L0 不报。
        let mut changed = BTreeSet::new();
        fence.diff_paths(
            &manifest,
            &BTreeSet::from(["src/cold.rs".to_string()]),
            &mut changed,
        );
        assert!(changed.is_empty());

        // 冷文件在"事件丢失"的情况下原地变化:L0 只查列表里的路径,看不见它。
        fs::write(root.join("src/cold.rs"), "pub fn cold_v2() {}\n").expect("改写冷文件");
        let mut changed = BTreeSet::new();
        fence.diff_paths(
            &manifest,
            &BTreeSet::from(["src/hot.rs".to_string()]),
            &mut changed,
        );
        assert!(
            !changed.contains("src/cold.rs"),
            "L0 只核验列表里的路径:没列出来的冷文件绝不能被它发现"
        );

        // Strict:全量对账必须同时发现热/冷两处改动。
        let report = fence
            .check(&FenceContext {
                mode: SyncMode::Strict,
                target_paths: &[],
                changed_paths: &[],
                dirty: &[],
                hot: &[],
                rescan_needed: false,
                watcher: true,
            })
            .expect("全量对账");
        assert!(report.full_rescan);
        assert!(report.changed.contains("src/cold.rs"));
        assert!(report.changed.contains("src/hot.rs"));

        // 删除也要报。
        fs::remove_file(root.join("src/cold.rs")).expect("删除");
        let mut changed = BTreeSet::new();
        fence.diff_paths(
            &manifest,
            &BTreeSet::from(["src/cold.rs".to_string()]),
            &mut changed,
        );
        assert!(changed.contains("src/cold.rs"), "文件消失必须算变化");
    }

    #[test]
    fn fence_uses_directory_mtime_to_catch_new_files() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let graph_path = root.join(".karta/graph.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let options = IndexOptions::default();
        crate::run_index(&root, &graph_path, &options, true).expect("首轮索引");
        std::thread::sleep(Duration::from_millis(RACY_SETTLE_MS));
        crate::run_index(&root, &graph_path, &options, false).expect("清竞态标记");
        let manifest = Arc::new(
            IndexManifest::load(&graph_path.with_file_name("manifest.json")).expect("清单"),
        );
        // Windows 分支:文件数 ≤ 5000 时全量 stat + 目录 mtime(新增文件只能靠目录 mtime)。
        let fence = LiveFence::new(
            root.clone(),
            options.clone(),
            Platform::Windows,
            Some(manifest),
            None,
        );
        // 先确认干净。
        let clean = fence
            .check(&FenceContext {
                mode: SyncMode::Auto,
                target_paths: &[],
                changed_paths: &[],
                dirty: &[],
                hot: &[],
                rescan_needed: false,
                watcher: true,
            })
            .expect("围栏");
        assert!(clean.is_clean(), "刚同步过的仓库必须干净: {clean:?}");

        // 新增文件不改任何已索引文件的 mtime,只有父目录 mtime 会变。
        fs::write(root.join("src/new.rs"), "pub fn new_symbol() {}\n").expect("新增");
        let report = fence
            .check(&FenceContext {
                mode: SyncMode::Auto,
                target_paths: &[],
                changed_paths: &[],
                dirty: &[],
                hot: &[],
                rescan_needed: false,
                watcher: true,
            })
            .expect("围栏");
        assert!(
            report.changed.contains("src/new.rs"),
            "目录 mtime 变化必须升级成全量对账并看见新增文件: {report:?}"
        );
    }

    // -- 端到端:真实 extractor + 真实图服务 ---------------------------------

    #[test]
    fn burst_edits_are_visible_immediately_and_generation_is_monotonic() {
        let dir = workspace(&[
            ("src/lib.rs", "pub fn alpha() {}\n"),
            ("src/other.rs", "pub fn uses_alpha() { alpha(); }\n"),
        ]);
        let root = dir.path().to_path_buf();
        let options = IndexOptions {
            // 临时仓库不是 Git 仓库:关掉 gitignore 以免每次对账都去 spawn `git ls-files`。
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        let (synchronizer, service, _) = real_workspace(&dir, options);
        let server = McpServer::new(Arc::clone(&service));

        // 首轮(空图)必须能一次同步出来。
        let first = synchronizer.sync(&hint(SyncMode::Auto)).expect("首轮同步");
        assert!(first.generation >= 1);
        assert!(
            first.fallback_full_rescan,
            "无监听时第一次读屏障必须全量对账"
        );
        let payload = tool_payload(&server, "find_symbol", json!({ "query": "alpha" }));
        assert!(hits_contain(&payload, "alpha"), "{payload}");
        assert_eq!(payload["freshness"]["state"], "ready");

        // 20 次连改,间隔 10 ms;其间不查询(模拟 AI 连续写码)。
        for round in 0..20 {
            fs::write(
                root.join("src/lib.rs"),
                format!("pub fn target_{round}() {{}}\n"),
            )
            .expect("写 lib");
            fs::write(
                root.join("src/other.rs"),
                format!("pub fn uses_target_{round}() {{ target_{round}(); }}\n"),
            )
            .expect("写 other");
            std::thread::sleep(Duration::from_millis(10));
        }
        // 最后一次写入返回后 0 ms 立即查询(不 sleep)。
        fs::write(root.join("src/lib.rs"), "pub fn omega_20() {}\n").expect("末次写 lib");
        fs::write(
            root.join("src/other.rs"),
            "pub fn use_omega() { omega_20(); }\n",
        )
        .expect("末次写 other");

        let found = tool_payload(&server, "find_symbol", json!({ "query": "omega_20" }));
        assert!(
            hits_contain(&found, "omega_20"),
            "最后一次写入必须立刻可见: {found}"
        );
        assert_eq!(found["freshness"]["state"], "ready");
        let generation_first = found["freshness"]["generation"]
            .as_u64()
            .expect("freshness.generation");

        let called = tool_payload(
            &server,
            "symbol_context",
            json!({ "symbol": "omega_20", "operation": "callers" }),
        );
        assert!(
            mentions(&called, "src/other.rs"),
            "callers 必须看到末次写入的调用点: {called}"
        );
        let generation_second = called["freshness"]["generation"]
            .as_u64()
            .expect("freshness.generation");
        assert!(
            generation_second >= generation_first,
            "generation 必须单调: {generation_first} -> {generation_second}"
        );

        let impact = tool_payload(&server, "impact", json!({ "target": "omega_20" }));
        assert!(
            mentions(&impact, "src/other.rs"),
            "impact 必须看到受影响文件: {impact}"
        );
        // 继续查询不会让代次回退。
        let again = tool_payload(&server, "find_symbol", json!({ "query": "omega_20" }));
        assert!(again["freshness"]["generation"].as_u64().unwrap_or(0) >= generation_second);
    }

    #[test]
    fn atomic_save_rename_and_injected_rescan_converge() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = dir.path().to_path_buf();
        let options = IndexOptions {
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        let (synchronizer, service, _) = real_workspace(&dir, options);
        let server = McpServer::new(Arc::clone(&service));
        synchronizer.sync(&hint(SyncMode::Auto)).expect("首轮同步");
        assert!(hits_contain(
            &tool_payload(&server, "find_symbol", json!({ "query": "alpha" })),
            "alpha"
        ));

        // 原子保存:写临时文件 → rename 覆盖(事件里的临时名必须被丢弃、目标保留)。
        let temp = root.join("src/.lib.rs.atomic");
        fs::write(&temp, "pub fn atomic_saved() {}\n").expect("写临时文件");
        fs::rename(&temp, root.join("src/lib.rs")).expect("rename 覆盖");
        let saved = tool_payload(&server, "find_symbol", json!({ "query": "atomic_saved" }));
        assert!(hits_contain(&saved, "atomic_saved"), "{saved}");

        // 监听溢出/事件丢失:注入 rescan 后,冷文件(没进热集、没被 hint 提到)的改动
        // 也必须被全量对账发现。
        let cold = root.join("src/cold.rs");
        fs::write(&cold, "pub fn cold_v1() {}\n").expect("写冷文件");
        synchronizer
            .sync(&hint(SyncMode::Auto))
            .expect("吸收冷文件");
        // 同尺寸原地改写(不是热集、也不再有任何事件):只有全量对账能看见。
        fs::write(&cold, "pub fn cold_v2() {}\n").expect("改写冷文件");
        synchronizer
            .tracker()
            .require_rescan("测试注入:模拟监听溢出");
        let telemetry = synchronizer
            .sync(&hint(SyncMode::Auto))
            .expect("注入后同步");
        assert!(telemetry.fallback_full_rescan, "rescan 必须是全量对账");
        let found = tool_payload(&server, "find_symbol", json!({ "query": "cold_v2" }));
        assert!(
            hits_contain(&found, "cold_v2"),
            "全量对账必须发现冷文件改动: {found}"
        );
    }

    // -- Git 共变边界 -------------------------------------------------------

    #[test]
    fn source_sync_preserves_cochange_and_never_collects_in_foreground() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = dir.path().to_path_buf();
        let graph_path = root.join(".karta/graph.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let options = IndexOptions {
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        // 先造一份带共变证据的图(等价于用户跑过 `karta index` 采集了 Git 历史)。
        crate::run_index(&root, &graph_path, &options, true).expect("首轮索引");
        let mut file = GraphFile::load(&graph_path).expect("读图");
        file.cochange = Some(karta_model::CochangeSnapshot {
            valid_commits: 7,
            pairs: Vec::new(),
            ..karta_model::CochangeSnapshot::default()
        });
        file.save_atomic(&graph_path).expect("写回图");

        let (synchronizer, service, _) = real_workspace(&dir, options.clone());
        synchronizer.sync(&hint(SyncMode::Auto)).expect("首轮同步");
        let graph = service.snapshot().graph.clone().expect("图");
        assert_eq!(
            graph
                .cochange
                .as_ref()
                .map(|cochange| cochange.valid_commits),
            Some(7),
            "首轮同步也不能丢上一代共变证据"
        );

        // 普通源码编辑(没有 HEAD 变化):共变必须原样保留。
        fs::write(root.join("src/lib.rs"), "pub fn beta() {}\n").expect("改写");
        synchronizer.sync(&hint(SyncMode::Auto)).expect("源码同步");
        let graph = service.snapshot().graph.clone().expect("图");
        let cochange = graph
            .cochange
            .as_ref()
            .expect("普通源码同步必须保留共变快照");
        assert_eq!(cochange.valid_commits, 7);
        assert!(
            service
                .snapshot()
                .graph
                .as_ref()
                .is_some_and(|graph| { graph.nodes().any(|node| node.label == "beta") }),
            "源码改动仍然必须生效"
        );
    }

    #[test]
    fn cochange_refresh_is_background_only_and_never_faked() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let refreshes = Arc::new(AtomicU64::new(0));

        // 后端不支持单独刷新:标记必须放回去,并如实记一次"不支持"。
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::with_refresh(
                Arc::clone(&builds),
                Arc::clone(&refreshes),
                CochangeRefresh::Unsupported,
            ),
            true,
        );
        tracker.record("src/lib.rs");
        core.sync(&hint(SyncMode::Auto)).expect("先有一代清单");
        assert!(!tracker.cochange_dirty());

        // HEAD 变化只标共变,绝不触发前台同步。
        let event = Event::new(EventKind::Modify(ModifyKind::Any))
            .add_path(root.join(".git/HEAD"))
            .add_path(root.join(".git/logs/HEAD"));
        core.absorb_event(&event);
        assert!(tracker.cochange_dirty());
        assert!(!tracker.is_dirty(), "HEAD 变化不能触发前台读屏障");

        // 后台刷新一次:后端被调用,但结果是不支持 ⇒ 标记放回,不能假装刷过。
        core.refresh_cochange_now();
        assert_eq!(refreshes.load(Ordering::Acquire), 1);
        assert!(
            tracker.cochange_dirty(),
            "不支持时标记必须放回去(下一轮重试),不能伪称已刷新"
        );

        // 共变通道未启用:直接清标记,不调用后端。
        let tracker = DirtyTracker::new();
        let refreshes = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::with_refresh(
                Arc::clone(&builds),
                Arc::clone(&refreshes),
                CochangeRefresh::Refreshed(0),
            ),
            false,
        );
        tracker.mark_cochange_dirty();
        core.refresh_cochange_now();
        assert_eq!(refreshes.load(Ordering::Acquire), 0);
        assert!(!tracker.cochange_dirty());
        core.flush();
    }

    #[test]
    fn session_backend_reports_unavailable_cochange_without_git() {
        // 真实会话后端:临时仓库没有 Git ⇒ 刷新必须如实返回 `Unavailable`,不能 panic,
        // 也不能把静态图带坏(会话自己按 core 语义降级共变通道)。
        let dir = workspace(&[(
            "src/lib.rs",
            "pub fn alpha() {}
",
        )]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let graph_path = root.join(".karta/graph.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let options = IndexOptions {
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        crate::run_index(&root, &graph_path, &options, true).expect("首轮索引");
        let mut backend = SessionBackend::open(
            root.clone(),
            &graph_path,
            &graph_path.with_file_name("manifest.json"),
            options,
        )
        .expect("打开会话后端");
        assert!(
            backend.cochange_snapshot().is_none(),
            "无 Git 时不该有共变证据"
        );
        assert!(backend.file_set().contains("src/lib.rs"));
        let outcome = backend.refresh_cochange().expect("采样失败不该 panic");
        assert!(
            matches!(outcome, CochangeRefresh::Unavailable(_)),
            "无 Git 时必须报告不可用: {outcome:?}"
        );
    }

    /// 生产后端的两段式共变 seam:短锁取输入 → 锁外采集 → 短锁应用。
    ///
    /// 临时仓库没有 Git:采集如实降级为 `Unavailable`,应用阶段不得凭空发布一代。
    #[test]
    fn session_backend_split_cochange_seam_degrades_without_git() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let graph_path = root.join(".karta/graph.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let options = IndexOptions {
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        crate::run_index(&root, &graph_path, &options, true).expect("首轮索引");
        let mut backend = SessionBackend::open(
            root.clone(),
            &graph_path,
            &graph_path.with_file_name("manifest.json"),
            options,
        )
        .expect("打开会话后端");
        assert!(
            backend.supports_split_cochange(),
            "生产后端必须支持两段式共变刷新(git log 移出 backend 锁)"
        );
        let inputs = backend
            .cochange_inputs()
            .expect("取采集输入")
            .expect("必须有输入");
        assert_eq!(inputs.root, root);
        assert!(inputs.files.contains("src/lib.rs"));
        // 锁外采集:临时仓库不是 Git 仓库 ⇒ 如实降级。
        let collected = collect_cochange(inputs);
        assert!(
            matches!(collected, CochangeCollected::Unavailable),
            "无 Git 时采集必须报告不可用: {collected:?}"
        );
        // 短锁应用:没有证据 ⇒ 没有可发布的新代(绝不凭空推进代次)。
        let applied = backend.apply_cochange(collected).expect("应用不该失败");
        assert!(
            matches!(applied, CochangeApplied::Unchanged),
            "无证据时不得发布新代"
        );
    }

    #[test]
    fn production_session_backend_uses_local_relink_after_initial_full_sync() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        fs::create_dir_all(root.join("src")).expect("创建 src");
        for index in 0..30 {
            let mut body =
                format!("pub fn symbol_{index}() -> u64 {{\n    let mut value = 0u64;\n");
            for _ in 0..17 {
                body.push_str("    value += 1;\n");
            }
            body.push_str("    value\n}\n");
            fs::write(root.join(format!("src/file_{index:02}.rs")), body).expect("写源码");
        }
        let graph_path = root.join(".karta/graph.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let options = IndexOptions {
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        crate::run_index(&root, &graph_path, &options, true).expect("首轮索引");
        let mut backend = SessionBackend::open(
            root.clone(),
            &graph_path,
            &graph_path.with_file_name("manifest.json"),
            options,
        )
        .expect("打开会话后端");

        // 首次必须全链建立分片与清单模型。
        let initial_batch = DirtyBatch {
            epoch: 1,
            paths: BTreeSet::new(),
            rescan: true,
            rescan_reason: Some("test".into()),
            structural: false,
        };
        let initial = backend
            .rebuild(&SyncRequest {
                batch: &initial_batch,
                full_rescan: true,
                cancel: &CancelToken::new(),
            })
            .expect("首次全链");
        assert!(initial.full_relink, "首次没有分片,必须全链");
        assert_eq!(initial.parsed, 30);

        // 生产路径注入了 StaticManifestProvider；函数体编辑仍必须局部重链。
        fs::write(
            root.join("src/file_00.rs"),
            "pub fn symbol_0() -> u64 {\n    let mut value = 2u64;\n    value\n}\n",
        )
        .expect("改函数体");
        let hot_batch = DirtyBatch {
            epoch: 2,
            paths: BTreeSet::from(["src/file_00.rs".to_string()]),
            rescan: false,
            rescan_reason: None,
            structural: false,
        };
        let hot = backend
            .rebuild(&SyncRequest {
                batch: &hot_batch,
                full_rescan: false,
                cancel: &CancelToken::new(),
            })
            .expect("局部同步");
        assert_eq!(hot.parsed, 1);
        assert!(!hot.full_relink, "provider 路径的函数体编辑不应回退全链");
    }

    // -- 提示路径与快照 -----------------------------------------------------

    #[test]
    fn hint_paths_are_sanitized_and_snapshot_mode_never_syncs() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        let hints = core.sanitize_hints(&QuerySyncHint {
            target_paths: vec![
                "./src/lib.rs".to_string(),
                "src/../etc/passwd".to_string(),
                "C:/windows/x.rs".to_string(),
                "".to_string(),
                root.join("src/main.rs").to_string_lossy().to_string(),
            ],
            changed_paths: vec![
                "./crates/a/src/lib.rs".to_string(),
                "../escape.rs".to_string(),
            ],
            mode: SyncMode::Auto,
        });
        assert_eq!(
            hints.targets,
            vec!["src/lib.rs".to_string(), "src/main.rs".to_string()]
        );
        assert_eq!(hints.changed, vec!["crates/a/src/lib.rs".to_string()]);

        // Snapshot 模式:绝不同步。
        tracker.record("src/lib.rs");
        let telemetry = core.sync(&hint(SyncMode::Snapshot)).expect("快照模式");
        assert_eq!(builds.load(Ordering::Acquire), 0);
        assert_eq!(telemetry.generation, 0);
        assert!(tracker.is_dirty(), "Snapshot 不消费脏集");
        core.flush();
    }

    #[test]
    fn error_channel_disconnect_marks_rescan() {
        // 通道断开(例如监听线程崩溃)必须升级成全量对账,不能静默。
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
        drop(tx);
        // pump 在通道断开时置 rescan 并返回(线程结束)。
        let pump_core = Arc::clone(&core);
        let handle = std::thread::spawn(move || {
            let watcher = notify::recommended_watcher(|_: notify::Result<Event>| {});
            if let Ok(watcher) = watcher {
                // 只验证 `pump` 的断开分支:用空监听句柄即可。
                pump(
                    watcher,
                    rx,
                    pump_core,
                    BTreeSet::new(),
                    Arc::new(AtomicBool::new(false)),
                );
            }
        });
        handle.join().expect("线程");
        assert!(tracker.rescan_needed(), "监听通道断开必须置 rescan_needed");
        core.flush();
    }

    /// `flush()` 必须能停掉事件泵:泵持强 `Arc<SyncCore>` 且阻塞在 `recv` 上会泄漏到进程退出。
    #[test]
    fn pump_stops_on_shutdown_and_flush_joins_it() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        let (_tx, rx) = mpsc::channel::<notify::Result<Event>>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let pump_shutdown = Arc::clone(&shutdown);
        let pump_core = Arc::clone(&core);
        let finished = Arc::new(AtomicBool::new(false));
        let pump_finished = Arc::clone(&finished);
        let watcher =
            notify::recommended_watcher(|_: notify::Result<Event>| {}).expect("空监听句柄");
        let handle = std::thread::spawn(move || {
            pump(watcher, rx, pump_core, BTreeSet::new(), pump_shutdown);
            pump_finished.store(true, Ordering::Release);
        });
        // 泵线程在 tick 内响应退出标志(而不是一直阻塞到进程结束)。
        shutdown.store(true, Ordering::Release);
        let deadline = Instant::now() + TEST_WAIT;
        while !finished.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(finished.load(Ordering::Acquire), "事件泵必须响应退出标志");
        handle.join().expect("泵线程");
        // `flush()` 幂等,且把已登记的泵线程一起收尾。
        core.flush();
        core.flush();
    }

    // -- changed_files / 预热 / 抢占 / 追赶上限 --------------------------------

    /// 只有"关注路径"(scope/file/targets 之类)的查询不该白构建。
    #[test]
    fn scope_only_hints_do_not_build_when_nothing_changed() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        let telemetry = core
            .sync(&hint_targets(&["src/lib.rs", "src/main.rs"]))
            .expect("关注路径查询");
        assert_eq!(
            builds.load(Ordering::Acquire),
            0,
            "元数据没变的关注路径不该触发构建"
        );
        assert_eq!(telemetry.generation, 0);
        assert!(!tracker.is_dirty());

        // 同一路径改由 changed_files 声明:必须构建(无条件记脏)。
        core.sync(&hint_changed(&["src/lib.rs"]))
            .expect("写入声明查询");
        assert_eq!(builds.load(Ordering::Acquire), 1, "写入声明必须触发构建");
        assert!(!tracker.is_dirty(), "构建完成后脏集要清空");
        core.flush();
    }

    /// `changed_files` + 伪造的 `(size, mtime)`:`(size, mtime)` 与清单戳完全一致,
    /// 围栏看不见、会话的元数据短路也会漏,声明写入必须强制读盘复核。
    #[test]
    fn changed_files_sees_through_fabricated_size_and_mtime() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = dir.path().to_path_buf();
        let path = root.join("src/lib.rs");
        let options = IndexOptions {
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        let (synchronizer, service, _) = real_workspace(&dir, options);

        // 清单戳要带 `racy`(刚写过 ⇒ 落在 `RACY_WINDOW_MS` 竞态窗内),后面的"普通查询"
        // 才会强制读盘复核。这里显式把 mtime 刷新到此刻,别指望"文件创建时刻 vs 首轮
        // 扫描时刻"的运气(并行跑测试时那个间隔可能已经超出竞态窗)。
        // 首轮冷启动在满负载 runner 上可能超过 25 ms 竞态窗；拿不到 racy 戳就刷新 mtime
        // 再同步一次（仍走真实扫描链路），直到清单明确带上 racy 标记。
        let mut got_racy = false;
        for attempt in 1..=64 {
            touch_now(&path);
            synchronizer
                .sync(&hint(SyncMode::Auto))
                .unwrap_or_else(|error| panic!("首轮同步(第 {attempt} 次)失败: {error}"));
            got_racy = read(&synchronizer.core().state)
                .manifest
                .as_ref()
                .and_then(|manifest| manifest.files.get("src/lib.rs"))
                .is_some_and(|stamp| stamp.racy);
            if got_racy {
                break;
            }
        }
        assert!(got_racy, "测试前提:首轮清单戳必须带 racy 标记");
        assert!(
            service
                .snapshot()
                .graph
                .as_ref()
                .is_some_and(|graph| graph.nodes().any(|node| node.label == "alpha"))
        );
        // 等出竞态窗:之后的复核只能靠清单戳上的 `racy` 标记,而不是时间窗。
        std::thread::sleep(Duration::from_millis(RACY_SETTLE_MS));
        synchronizer.sync(&hint(SyncMode::Auto)).expect("清竞态窗");
        let builds_before = synchronizer.builds();

        // 等字节换名 + 伪造 mtime:元数据与清单戳逐项相同。
        let original = fs::metadata(&path).expect("元数据");
        let modified = original.modified().expect("mtime");
        fs::write(&path, "pub fn omega() {}\n").expect("等字节改写");
        let file = fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("打开文件");
        file.set_times(std::fs::FileTimes::new().set_modified(modified))
            .expect("伪造 mtime");
        drop(file);
        let after = fs::metadata(&path).expect("元数据");
        assert_eq!(after.len(), original.len(), "测试前提:等字节覆写");
        assert_eq!(
            after.modified().expect("mtime"),
            modified,
            "测试前提:mtime 被伪造回原值"
        );

        // 普通查询(没有写入声明)也已由 racy 内容复核发现:比元数据围栏更强。
        synchronizer.sync(&hint(SyncMode::Auto)).expect("普通查询");
        assert!(
            service
                .snapshot()
                .graph
                .as_ref()
                .is_some_and(|graph| graph.nodes().any(|node| node.label == "omega")),
            "racy 内容复核必须发现同戳等字节覆写"
        );
        assert_eq!(
            synchronizer.builds(),
            builds_before + 1,
            "普通查询发现 racy 内容变化后只跑一批构建"
        );

        // 显式声明写入仍必须无条件进构建;内容已是最新时只确认一代,不重复重解析。
        synchronizer
            .sync(&hint_changed(&["src/lib.rs"]))
            .expect("写入声明查询");
        assert_eq!(
            synchronizer.builds(),
            builds_before + 2,
            "写入声明必须真正跑一次构建"
        );
        let graph = service.snapshot().graph.clone().expect("图");
        assert!(
            graph.nodes().any(|node| node.label == "omega"),
            "changed_files 必须穿透伪造的 (size, mtime)"
        );
        assert!(
            !graph.nodes().any(|node| node.label == "alpha"),
            "旧符号必须消失"
        );
    }

    #[test]
    fn unchanged_recheck_adopts_refreshed_stamps_without_publishing_a_generation() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let fence = FakeFence::clean();
        let probe = fence.clone();
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            fence,
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );

        tracker.record("src/lib.rs");
        let first = core.sync(&hint(SyncMode::Auto)).expect("首次发布");
        let generation = core.generation();
        assert_eq!(probe.adopt_count(), 1, "首次发布必须 adopt 基线");

        // 第二轮的图内容与清单戳都相同：不发布、不换代，但必须把 core 复核后的
        // 稳定戳（尤其 racy 位）同步进围栏，避免每查询重复读盘。
        tracker.record("src/lib.rs");
        let second = core.sync(&hint(SyncMode::Auto)).expect("无变化复核");
        assert_eq!(builds.load(Ordering::Acquire), 2, "仍要跑一次内容复核");
        assert_eq!(core.generation(), generation, "无内容变化不得换代");
        assert_eq!(probe.adopt_count(), 2, "无变化复核也必须刷新围栏基线");
        assert_eq!(first.generation, second.generation);
        core.flush();
    }

    #[test]
    fn failed_paths_defer_to_next_query_without_catchup_spin_or_fake_ready() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let backend =
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO).with_retry_paths(&["src/lib.rs"]);
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            backend,
            false,
        );
        tracker.record("src/lib.rs");

        // 当前查询只构建一轮：失败路径 deferred，不参与本轮追赶。
        let first = core.sync(&hint(SyncMode::Auto)).expect("首次查询");
        assert_eq!(builds.load(Ordering::Acquire), 1, "不能当场空转追赶");
        assert!(!tracker.is_dirty(), "deferred 路径不算当前脏集");
        assert!(
            first.degraded_reason.as_deref().is_some_and(|reason| {
                reason.contains("读取失败") && reason.contains("下一次查询")
            }),
            "读取失败必须诚实降级: {first:?}"
        );
        assert_eq!(
            lock(&core.pending_retry).len(),
            1,
            "失败路径必须进入 deferred 队列"
        );

        // 下一次查询先提升 deferred，再强制复核同一路径；仍然只有一批构建。
        let second = core.sync(&hint(SyncMode::Auto)).expect("下一次查询");
        assert_eq!(builds.load(Ordering::Acquire), 2, "下一次查询必须重试");
        assert!(
            second.degraded_reason.is_some(),
            "后端仍报告失败时不能伪 ready"
        );
        core.flush();
    }

    /// 事件泵 poke 后,后台预热在静默 250 ms 后自己同步;下一次查询近似 0 ms。
    #[test]
    fn prewarm_syncs_quietly_and_the_next_query_reuses_it() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        PrewarmWorker::spawn(&core.prewarm, &core);

        let poked_at = Instant::now();
        tracker.record("src/lib.rs");
        core.prewarm.poke();
        std::thread::sleep(Duration::from_millis(40));
        // 主线程若被慢 runner 卡到静默窗之外,后台合法地开始预热,不能再断言「窗口内」。
        if poked_at.elapsed() < PREWARM_QUIET {
            assert_eq!(
                builds.load(Ordering::Acquire),
                0,
                "静默窗口内不能构建(否则连续写入会反复重链)"
            );
        }

        let mut warmed = false;
        let deadline = Instant::now() + TEST_WAIT;
        while Instant::now() < deadline {
            // `builds` 在 rebuild 之前自增、发布在之后:必须连代次一起等,
            // 否则可能撞进"构建已跑、还没发布"的窗口。
            if builds.load(Ordering::Acquire) > 0 && !tracker.is_dirty() && core.generation() >= 1 {
                warmed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            warmed,
            "静默窗口到期后必须完成后台预热(等待上限 {TEST_WAIT:?} 已过)"
        );
        assert!(core.generation() >= 1, "预热必须发布新一代");

        let builds_after_warm = builds.load(Ordering::Acquire);
        core.sync(&hint(SyncMode::Auto)).expect("预热后的查询");
        assert_eq!(
            builds.load(Ordering::Acquire),
            builds_after_warm,
            "预热过的查询不该再构建(近似 0 ms)"
        );
        core.flush();
    }

    /// 查询发现后台构建的目标代次落后时,必须 `cancel()` 它并自己接手:
    /// 旧构建不发布/不清脏/不降级。
    #[test]
    fn foreground_query_preempts_a_stale_background_build() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new_cancel_aware(Arc::clone(&builds), Duration::from_secs(5)),
            false,
        );
        let service = Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        core.attach(&service);
        service.set_synchronizer(Arc::new(CoreSynchronizer(Arc::clone(&core))));

        // 后台预热开始一轮(epoch E1)。
        tracker.record("src/lib.rs");
        let background = {
            let core = Arc::clone(&core);
            std::thread::spawn(move || {
                core.run_singleflight(SyncMode::Auto, &HintPaths::default(), true, None)
            })
        };
        let mut started = false;
        let deadline = Instant::now() + TEST_WAIT;
        while Instant::now() < deadline {
            if core.flight.is_running() {
                started = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(started, "后台构建必须真的跑起来");

        // 新的写入把 dirty_epoch 推高 ⇒ 前台查询要抢占这轮过时的后台构建。
        tracker.record("src/new.rs");
        let snapshot = service.sync_before_query(&hint(SyncMode::Auto));
        assert_eq!(
            snapshot.freshness_state(),
            "ready",
            "抢占不是失败:服务不能被标降级"
        );
        assert!(snapshot.last_sync.degraded_reason.is_none());
        assert!(snapshot.graph.is_some());
        assert!(!tracker.is_dirty(), "前台接手后必须把脏集追平");
        assert_eq!(
            builds.load(Ordering::Acquire),
            2,
            "后台一轮被取消 + 前台一轮完成"
        );

        let background_result = background.join().expect("线程");
        assert!(
            matches!(background_result, Ok(FlightOutcome::Preempted)),
            "被取消的后台构建必须安静退出(不发布、不报错): {background_result:?}"
        );
        core.flush();
    }

    /// 追赶上限耗尽:绝不伪 ready —— 返回错误/降级,旧图仍可查询。
    #[test]
    fn catch_up_limit_degrades_instead_of_faking_ready() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let fence = FakeFence::clean();
        let fence_handle = fence.clone();
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            fence,
            FakeBackend::new_with_rising_stamp(Arc::clone(&builds)),
            false,
        );
        let service = Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        core.attach(&service);
        service.set_synchronizer(Arc::new(CoreSynchronizer(Arc::clone(&core))));

        // 先成功发布一代(干净围栏 + 一条脏路径)。
        tracker.record("src/lib.rs");
        let snapshot = service.sync_before_query(&hint(SyncMode::Auto));
        assert!(snapshot.graph.is_some(), "首轮必须发布出一代图");

        // 围栏永远报同一个路径 + 每轮清单戳都变 ⇒ 每轮都"有真实变化",直奔上限。
        fence_handle.set_changed(&["src/lib.rs"]);
        let snapshot = service.sync_before_query(&hint(SyncMode::Auto));
        assert_eq!(
            snapshot.freshness_state(),
            "stale",
            "追赶上限必须诚实降级,不能伪 ready"
        );
        let reason = snapshot
            .last_sync
            .degraded_reason
            .as_deref()
            .unwrap_or_default();
        assert!(
            reason.contains("未追平") || reason.contains("未同步"),
            "降级原因必须说清楚: {reason}"
        );
        assert!(snapshot.graph.is_some(), "降级时旧图必须继续可查询");
        assert!(
            tracker.rescan_needed(),
            "追不上时必须留下 rescan,让下一次查询全量对账"
        );
        core.flush();
    }

    // -- B1:目录/不存在/非索引路径不得毒化热集 ------------------------------

    /// `scope: "src"`(目录)、`README.md`(非索引文件)、`missing/foo.rs`(不存在)都只是
    /// "关注",不是变更:连续查询不得构建、不得发布、不得进热集。
    #[test]
    fn directory_readme_and_missing_paths_never_poison_hot_files() {
        let dir = workspace(&[
            ("src/lib.rs", "pub fn alpha() {}\n"),
            ("README.md", "# demo\n"),
        ]);
        let root = dir.path().to_path_buf();
        let options = IndexOptions {
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        let (synchronizer, service, _) = real_workspace(&dir, options);
        let server = McpServer::new(Arc::clone(&service));
        synchronizer.sync(&hint(SyncMode::Auto)).expect("首轮同步");
        std::thread::sleep(Duration::from_millis(RACY_SETTLE_MS));
        synchronizer
            .sync(&hint(SyncMode::Auto))
            .expect("清竞态标记");

        let builds = synchronizer.builds();
        let generation = synchronizer.generation();
        // 排空并停掉落盘线程:之后的任何排队写盘都会同步可见,断言才不含噪声。
        synchronizer.core().checkpointer.flush();
        let writes = synchronizer.core().checkpointer.writes();
        let targets = ["src", "README.md", "missing/foo.rs"];
        for _ in 0..3 {
            let telemetry = synchronizer
                .sync(&hint_targets(&targets))
                .expect("关注路径查询");
            assert_eq!(
                telemetry.generation, generation,
                "目录/非索引/不存在路径绝不能被当成变更"
            );
        }
        assert_eq!(
            synchronizer.builds(),
            builds,
            "关注路径不该触发任何构建(否则每次无关查询都要重建 + 落盘)"
        );
        assert_eq!(synchronizer.generation(), generation, "不该发布新代");
        assert_eq!(
            synchronizer.core().checkpointer.writes(),
            writes,
            "关注路径查询绝不能排队写盘(热查询路径零磁盘 I/O)"
        );
        let hot = synchronizer.tracker().hot_files();
        for target in targets {
            assert!(
                !hot.iter().any(|path| path == target),
                "{target} 绝不能进热集: {hot:?}"
            );
        }
        assert!(!synchronizer.tracker().is_dirty(), "关注路径不该留下脏集");

        // 真实新建源码仍然必须被发现(四象限决策不能把真变化一起吞掉)。
        fs::write(root.join("src/fresh.rs"), "pub fn fresh_symbol() {}\n").expect("新建源码");
        let found = tool_payload(&server, "find_symbol", json!({ "query": "fresh_symbol" }));
        assert!(
            hits_contain(&found, "fresh_symbol"),
            "真实新建源码必须被围栏发现: {found}"
        );
        assert!(synchronizer.builds() > builds, "发现真变化必须真的构建");

        // 已索引文件消失仍然算删除(四象限的另一半)。
        fs::remove_file(root.join("src/fresh.rs")).expect("删除源码");
        let gone = tool_payload(&server, "find_symbol", json!({ "query": "fresh_symbol" }));
        assert!(
            !hits_contain(&gone, "fresh_symbol"),
            "已索引文件删除必须被围栏发现: {gone}"
        );
    }

    /// 大清单的 `full_stat` 走并行 `stat`:结果必须与逐条核验完全一致。
    #[test]
    fn large_full_stat_parallel_branch_agrees_with_sequential() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        fs::create_dir_all(root.join("src")).expect("src");
        let mut manifest = IndexManifest::new(&root, "test");
        for index in 0..600 {
            let relative = format!("src/file_{index:04}.rs");
            fs::write(root.join(&relative), "pub fn f() {}\n").expect("写文件");
            // 故意写一个不匹配的戳(size=0):每个文件都必须被报成变更。
            manifest
                .files
                .insert(relative, karta_index::FileStamp::new(0, 0, "", 1));
        }
        let manifest = Arc::new(manifest);
        let fence = LiveFence::new(
            root.clone(),
            IndexOptions::default(),
            Platform::Other,
            Some(Arc::clone(&manifest)),
            None,
        );
        let mut parallel = BTreeSet::new();
        fence.full_stat(&manifest, &mut parallel);
        assert_eq!(parallel.len(), 600, "并行分支必须报出全部不匹配的路径");
        let mut sequential = BTreeSet::new();
        for relative in manifest.files.keys() {
            let one = BTreeSet::from([relative.clone()]);
            fence.diff_paths(&manifest, &one, &mut sequential);
        }
        assert_eq!(parallel, sequential, "并行结果必须与串行逐条一致");
    }

    // -- B2:cookie 屏障与 L1 复查 -------------------------------------------

    /// 并发等待者各自等自己的序号,任何人的确认都能推动水位(谁也偷不走别人的 cookie)。
    #[test]
    fn cookie_barrier_serves_concurrent_waiters_without_stealing() {
        let barrier = Arc::new(CookieBarrier::default());
        assert!(
            !barrier.wait_until(1, Duration::from_millis(5)),
            "未确认必须超时"
        );
        let waiters: Vec<_> = [3u64, 1, 2]
            .into_iter()
            .map(|seq| {
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || barrier.wait_until(seq, Duration::from_secs(2)))
            })
            .collect();
        std::thread::sleep(Duration::from_millis(20));
        // 只确认最大的那个:水位是 max 语义,所有更小的等待者都该被唤醒。
        barrier.observe(3);
        for waiter in waiters {
            assert!(waiter.join().expect("等待线程"), "并发等待者都必须被唤醒");
        }
        assert_eq!(barrier.observed(), 3);
        // 水位单调:回退的 observe 不能把水位拉低。
        barrier.observe(1);
        assert_eq!(barrier.observed(), 3);
    }

    /// cookie 只在**事件泵**确认后才算数:探针必须真的等到确认(或诚实地超时)。
    #[test]
    fn cookie_probe_confirms_only_after_the_pump_observes_it() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let barrier = Arc::new(CookieBarrier::default());
        // 泵线程:扫到探针文件就确认它的序号(等价于"前置事件已进脏集")。
        let pump_barrier = Arc::clone(&barrier);
        let sync_dir = root.join(SYNC_DIR);
        let pump = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if let Ok(entries) = fs::read_dir(&sync_dir) {
                    for entry in entries.flatten() {
                        if let Some(seq) = cookie_seq(&entry.path()) {
                            pump_barrier.observe(seq);
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let probe = CookieProbe {
            dir: root.join(SYNC_DIR),
            seq: AtomicU64::new(0),
            barrier: Arc::clone(&barrier),
        };
        // ubuntu CI 上多组测试并行，泵线程可能晚于主线程几十毫秒才被调度；
        // 单测给足等待上限，生产路径仍走 `fence()`（COOKIE_TIMEOUT = 50ms）。
        assert!(
            probe.fence_within(Duration::from_secs(5)),
            "泵确认后 cookie 必须算通过"
        );
        pump.join().expect("泵线程");

        // 没有泵确认(超时)⇒ 必须诚实返回 false,让围栏退化成全量对账。
        let silent = CookieProbe {
            dir: root.join(SYNC_DIR),
            seq: AtomicU64::new(100),
            barrier: Arc::new(CookieBarrier::default()),
        };
        assert!(!silent.fence(), "没人确认时必须超时返回 false");
    }

    /// L1 确认期间事件泵把前置事件写进脏集:当次查询绝不能按 clean 返回。
    #[test]
    fn clean_fence_report_with_dirty_tracker_still_builds() {
        struct LateRecordingFence {
            tracker: Arc<DirtyTracker>,
            armed: AtomicBool,
        }

        impl Fence for LateRecordingFence {
            fn check(&self, _context: &FenceContext<'_>) -> Result<FenceReport> {
                // 复刻 Linux cookie 的时序:围栏核验期间,泵把事件写进脏集。
                if self.armed.swap(false, Ordering::AcqRel) {
                    self.tracker.record("src/lib.rs");
                }
                Ok(FenceReport::default())
            }
        }

        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let fence = LateRecordingFence {
            tracker: Arc::clone(&tracker),
            armed: AtomicBool::new(true),
        };
        let core = SyncCore::assemble(CoreParts {
            root: root.clone(),
            root_display: karta_index::display_path(&root),
            graph_path: root.join(".karta/graph.json"),
            manifest_path: root.join(".karta/manifest.json"),
            platform: Platform::Linux,
            options: IndexOptions {
                respect_gitignore: false,
                ..IndexOptions::default()
            },
            tracker: Arc::clone(&tracker),
            fence: Box::new(fence),
            backend: Box::new(FakeBackend::new(Arc::clone(&builds), Duration::ZERO)),
            checkpointer: DiskCheckpointer::start_with(
                Duration::from_millis(5),
                Duration::from_millis(50),
            ),
            manifest: None,
            cookie_barrier: None,
            cochange_collector: Arc::new(GitCochangeCollector),
            cochange_enabled: false,
            preempt_budget: PREEMPT_BUDGET,
        });
        let telemetry = core
            .sync(&hint(SyncMode::Auto))
            .expect("围栏干净但脏集非空");
        assert_eq!(
            builds.load(Ordering::Acquire),
            1,
            "cookie 排空进来的事件必须被当次查询消费,不能按 clean 提前返回"
        );
        assert!(telemetry.generation >= 1);
        assert!(!tracker.is_dirty(), "构建完成后脏集必须清空");
        core.flush();
    }

    // -- B3:Flight 的 RAII 收尾 ---------------------------------------------

    /// `run_cycle` panic 必须清 running、推进 cycles 并唤醒所有等待者,下一查询还能继续。
    #[test]
    fn panicking_cycle_wakes_waiters_and_the_next_query_continues() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        // 给足 2s 的「构建在飞」窗口:慢 runner 上主线程可能晚几百毫秒才被调度。
        let backend = FakeBackend::new(Arc::clone(&builds), Duration::from_secs(2));
        let panic_next = Arc::clone(&backend.panic_next);
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            backend,
            false,
        );
        panic_next.store(true, Ordering::Release);
        tracker.record("src/lib.rs");

        // 构建线程:panic 必须能被 catch_unwind 接住(证明它就是我们注入的那个)。
        let builder_core = Arc::clone(&core);
        let builder = std::thread::spawn(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                builder_core.sync(&hint(SyncMode::Auto))
            }))
        });
        let mut started = false;
        let deadline = Instant::now() + TEST_WAIT;
        while Instant::now() < deadline {
            if core.flight.is_running() {
                started = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(started, "构建必须真的跑起来(否则测不到等待者)");

        // 等待者:同一代合流等待。没有 RAII 收尾的话它会永久阻塞在这里。
        let (tx, rx) = mpsc::channel();
        let waiter_core = Arc::clone(&core);
        std::thread::spawn(move || {
            let result = waiter_core.sync(&hint(SyncMode::Auto));
            let _ = tx.send(result.is_ok());
        });
        let panicked = builder.join().expect("构建线程本身不该让测试 panic");
        assert!(panicked.is_err(), "注入的 panic 必须发生");
        assert!(
            rx.recv_timeout(TEST_WAIT)
                .expect("等待者必须在 panic 后被唤醒"),
            "等待者必须拿到 Ok(围栏干净)"
        );
        assert!(
            !core.flight.is_running(),
            "panic 之后 running 必须被 RAII 守卫清掉"
        );
        assert!(core.flight.cycles() >= 1, "panic 也要推进 cycles");
        assert!(core.flight.last_epoch() >= 1, "panic 也要推进 last_epoch");

        // 下一查询必须还能继续(单飞没有被 panic 永久毒化)。
        tracker.record("src/dirty.rs");
        let generation_before = core.generation();
        core.sync(&hint(SyncMode::Auto)).expect("panic 之后的查询");
        assert!(
            core.generation() > generation_before,
            "panic 之后的查询必须还能发布新一代"
        );
        core.flush();
    }

    // -- B4:发布串行化 / 源版本守卫 / 锁外共变采集 ---------------------------

    /// 晚到的旧 `Built` 绝不能覆盖更新的发布,也不能回滚 state/围栏/落盘槽位。
    #[test]
    fn stale_built_never_overwrites_a_newer_publish() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let fence = FakeFence::clean();
        let fence_handle = fence.clone();
        let backend = FakeBackend::new_with_rising_stamp(Arc::clone(&builds));
        let produced = Arc::clone(&backend.produced);
        let core = fake_core(&root, Arc::clone(&tracker), fence, backend, false);
        let service = Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        core.attach(&service);

        // 第一代(源版本 1,清单里 size=1)。
        tracker.record("src/lib.rs");
        core.sync(&hint(SyncMode::Auto)).expect("首轮");
        let old_version = read(&core.state).source_version;
        let old_built = lock(&produced).first().cloned().expect("首轮产物");
        let adopts_after_first = fence_handle.adopt_count();

        // 第二代(源版本 2,清单里 size=2)。
        tracker.record("src/lib.rs");
        core.sync(&hint(SyncMode::Auto)).expect("二代");
        let new_generation = core.generation();
        assert!(new_generation > 1, "第二代必须推进代次");
        assert_eq!(
            fence_handle.adopted_tag().as_deref(),
            Some("fake"),
            "围栏基线必须跟到最新一代"
        );

        // 迟到的旧发布:必须被源版本守卫拒绝(而不是盖成更高代)。
        assert_eq!(
            core.publish(old_built.clone(), old_version, Instant::now(), false),
            PublishOutcome::Rejected,
            "旧 built 必须被源版本守卫拒绝"
        );
        assert_eq!(
            core.generation(),
            new_generation,
            "旧 built 绝不能被发布成更高代次"
        );
        assert_eq!(
            read(&core.state)
                .manifest
                .as_ref()
                .and_then(|manifest| manifest.files.get("src/lib.rs").map(|stamp| stamp.size)),
            Some(2),
            "宿主账本必须保留更新的一代"
        );
        assert_eq!(
            service
                .snapshot()
                .manifest
                .as_ref()
                .and_then(|manifest| manifest.files.get("src/lib.rs").map(|stamp| stamp.size)),
            Some(2),
            "服务快照必须保留更新的一代"
        );
        assert_eq!(
            fence_handle.adopt_count(),
            adopts_after_first + 1,
            "被拒绝的旧发布绝不能回滚围栏基线"
        );
        assert!(
            service.snapshot().last_sync.degraded_reason.is_none(),
            "拒绝旧发布不是失败:服务绝不能因此被标降级"
        );
        // 落盘槽位也不能被旧图占据:收尾刷盘写出的必须是最新一代。
        core.checkpointer.flush();
        assert_eq!(
            IndexManifest::load(&core.manifest_path)
                .expect("清单落盘")
                .files
                .get("src/lib.rs")
                .map(|stamp| stamp.size),
            Some(2),
            "退出刷盘写出的必须是最新一代,不是迟到的旧图"
        );
        assert_eq!(builds.load(Ordering::Acquire), 2);
        core.flush();
    }

    /// 集成测试用 `git log` 采集器:记录"采集期间 backend 锁是否被别人拿到"。
    struct BlockingCollector {
        entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl CochangeCollector for BlockingCollector {
        fn collect(&self, _inputs: CochangeInputs) -> CochangeCollected {
            self.entered.store(true, Ordering::Release);
            // 必须明显长于下面前台查询的等待上限:若前台真被 backend 锁挡住,
            // 它会一直等到这里超时才返回,从而被 10s 的 recv_timeout 抓住。
            let deadline = Instant::now() + Duration::from_secs(30);
            while !self.release.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            CochangeCollected::Unavailable
        }
    }

    /// `git log` 采集必须在 `backend` 锁外跑:采集被卡住时前台构建照样能完成。
    #[test]
    fn cochange_collection_runs_outside_the_backend_lock() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let collector = BlockingCollector {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        };
        let core = fake_core_with(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::with_split_cochange(Arc::clone(&builds)),
            true,
            Arc::new(collector),
        );
        let service = Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        core.attach(&service);
        // 先有一代清单(共变刷新要求 manifest 存在)。
        tracker.record("src/lib.rs");
        core.sync(&hint(SyncMode::Auto)).expect("首轮");

        // 后台共变刷新进入采集阶段并卡在那里。
        tracker.mark_cochange_dirty();
        let cochange_core = Arc::clone(&core);
        let refreshing = std::thread::spawn(move || cochange_core.refresh_cochange_now());
        let mut started = false;
        let deadline = Instant::now() + TEST_WAIT;
        while Instant::now() < deadline {
            if entered.load(Ordering::Acquire) {
                started = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(started, "采集阶段必须真的跑起来");

        // 采集期间前台查询必须能拿到 backend 锁并完成构建:
        // 采集被卡住(最长 30 s)时前台若还能在 10 s 内返回,就证明 `git log` 不在 backend 锁内。
        let builds_before = builds.load(Ordering::Acquire);
        tracker.record("src/lib.rs");
        let (tx, rx) = mpsc::channel();
        let sync_core = Arc::clone(&core);
        let foreground = std::thread::spawn(move || {
            let result = sync_core.sync(&hint(SyncMode::Auto));
            let _ = tx.send(result.is_ok());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(10))
                .expect("采集期间前台查询必须照常完成(证明 git log 不在 backend 锁内)"),
            "前台查询必须成功"
        );
        foreground.join().expect("前台线程");
        assert_eq!(
            builds.load(Ordering::Acquire),
            builds_before + 1,
            "前台必须真的构建了一轮"
        );

        let generation = core.generation();
        release.store(true, Ordering::Release);
        refreshing.join().expect("刷新线程");
        assert_eq!(
            core.generation(),
            generation,
            "采集结果为不可用:不得凭空发布一代"
        );
        core.flush();
    }

    // -- H5:空结果对账也要刷新目录基线 ---------------------------------------

    /// 在根目录造一个条目,并等到父目录 `mtime` 真的前进。
    ///
    /// 粗粒度时钟的文件系统(WSL2 的 ext4、部分容器 overlayfs)上,连续创建目录条目
    /// 未必会更新父目录 `mtime`;直接"建了文件就断言 mtime 变了"会让用例偶发失败。
    /// 这里先写目标条目,再按需追加探针条目,直到 `mtime` 变化为止。
    fn create_entry_until_mtime_moves(root: &Path, name: &str, content: &str, before: u64) {
        fs::write(root.join(name), content).expect("写条目");
        for attempt in 0..80 {
            if dir_mtime_ns(root) != Some(before) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
            fs::write(root.join(format!("4913-probe-{attempt}")), "").expect("写探针");
        }
        panic!("目录 mtime 在等待窗口内没有前进,无法验证 mtime 分级");
    }

    /// 建一个非索引文件/编辑器临时文件后,只该有**一次**全量对账,之后不得永久全扫。
    #[test]
    fn empty_reconcile_refreshes_dir_baseline_and_stops_repeating() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let graph_path = root.join(".karta/graph.json");
        fs::create_dir_all(graph_path.parent().expect("父目录")).expect("创建 .karta");
        let options = IndexOptions::default();
        crate::run_index(&root, &graph_path, &options, true).expect("首轮索引");
        // 刚写的文件戳带 `racy`:等出窗并再跑一轮,拿到"干净基线"。
        std::thread::sleep(Duration::from_millis(RACY_SETTLE_MS));
        crate::run_index(&root, &graph_path, &options, false).expect("清竞态标记");
        let manifest = Arc::new(
            IndexManifest::load(&graph_path.with_file_name("manifest.json")).expect("清单"),
        );
        let fence = LiveFence::new(
            root.clone(),
            options,
            // 显式指定 Windows:这条路径是「全量 stat + 目录 mtime」,与宿主平台无关。
            // 用 `Platform::current()` 会让 Linux CI 走 cookie 那一级(没有事件泵 ⇒
            // 探针超时 ⇒ 每次查询都全量对账),断言随即必败。
            Platform::Windows,
            Some(manifest),
            None,
        );
        let context = FenceContext {
            mode: SyncMode::Auto,
            target_paths: &[],
            changed_paths: &[],
            dirty: &[],
            hot: &[],
            rescan_needed: false,
            // 监听健康:走"全量 stat + 目录 mtime"这一级(Windows/macOS 的真实口径)。
            watcher: true,
        };
        let clean = fence.check(&context).expect("干净基线");
        assert!(clean.is_clean(), "刚同步过的仓库必须干净: {clean:?}");

        // 非索引文件改变根目录 mtime ⇒ 这一次必须全量对账。
        let stamped = dir_mtime_ns(&root).expect("目录 mtime");
        create_entry_until_mtime_moves(&root, "README.md", "# demo\n", stamped);
        let first = fence.check(&context).expect("对账");
        assert!(
            first.full_rescan,
            "目录条目变化必须升级成全量对账: {first:?}"
        );
        assert!(
            first.is_clean(),
            "README 不是索引文件,不该有变更: {first:?}"
        );
        let second = fence.check(&context).expect("再查");
        assert!(
            !second.full_rescan,
            "空结果对账后必须刷新目录基线,否则每次查询都永久全扫: {second:?}"
        );

        // 编辑器临时文件同理(只影响目录 mtime)。
        let stamped = dir_mtime_ns(&root).expect("目录 mtime");
        create_entry_until_mtime_moves(&root, "4913", "", stamped);
        let third = fence.check(&context).expect("再查");
        assert!(third.full_rescan, "目录 mtime 变了:这次要对账");
        let fourth = fence.check(&context).expect("再查");
        assert!(
            !fourth.full_rescan,
            "第二次之后必须回到增量核验: {fourth:?}"
        );
    }

    // -- H6:Linux 逐目录监听集合 ---------------------------------------------

    /// 目录树遍历:多级嵌套、启动时已存在的空目录都要覆盖,剪枝目录整棵跳过。
    #[test]
    fn watch_dir_walk_covers_nested_empty_dirs_and_skips_pruned_trees() {
        let dir = workspace(&[("src/a/b/c/deep.rs", "pub fn deep() {}\n")]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        fs::create_dir_all(root.join("src/empty/nested")).expect("空目录");
        fs::create_dir_all(root.join("target/debug/deps")).expect("产物目录");
        fs::create_dir_all(root.join("node_modules/pkg/lib")).expect("依赖目录");
        fs::create_dir_all(root.join(".git/objects")).expect("git 目录");
        let dirs = collect_watch_dirs(&root, &|relative| {
            is_noise_relative(relative)
                || relative.split('/').next().is_some_and(|name| {
                    matches!(
                        name,
                        "target" | "node_modules" | "dist" | "build" | "vendor"
                    )
                })
        });
        let relatives: BTreeSet<String> = dirs
            .iter()
            .filter_map(|path| relative_in_root(&root, path))
            .collect();
        assert!(dirs.contains(&root), "根目录必须监听: {relatives:?}");
        assert!(relatives.contains("src/a/b/c"), "多级子目录必须监听");
        assert!(
            relatives.contains("src/empty/nested"),
            "启动时已存在的空目录必须监听(否则往里新建文件永久漏检)"
        );
        for pruned in ["target", "target/debug", "node_modules", ".git"] {
            assert!(
                !relatives
                    .iter()
                    .any(|relative| relative == pruned
                        || relative.starts_with(&format!("{pruned}/"))),
                "{pruned} 不该占用监听配额: {relatives:?}"
            );
        }
    }

    /// `SyncCore::watch_dirs` 用索引口径剪枝:新 target 不监听,空目录照样补上。
    #[test]
    fn core_watch_dirs_skip_new_target_and_keep_empty_dirs() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        fs::create_dir_all(root.join("src/handlers")).expect("空目录");
        fs::create_dir_all(root.join("target/debug")).expect("产物目录");
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            tracker,
            FakeFence::clean(),
            FakeBackend::new(builds, Duration::ZERO),
            false,
        );
        let relatives: BTreeSet<String> = core
            .watch_dirs()
            .iter()
            .filter_map(|path| relative_in_root(&root, path))
            .collect();
        assert!(relatives.contains("src/handlers"), "{relatives:?}");
        assert!(
            !relatives
                .iter()
                .any(|relative| relative.starts_with("target")),
            "新建的 target 不该被监听: {relatives:?}"
        );
        core.flush();
    }

    /// 新建/移入多级目录:一次事件就要递归补挂整棵子树。
    #[test]
    fn new_nested_directory_tree_is_registered_recursively() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        fs::create_dir_all(root.join("src/pkg/a/b")).expect("多级目录");
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(builds, Duration::ZERO),
            false,
        );
        let event = Event::new(EventKind::Create(notify::event::CreateKind::Folder))
            .add_path(root.join("src/pkg"));
        let dirs = core.absorb_event(&event);
        assert!(
            tracker.rescan_needed(),
            "补挂期间的变化必须交给全量对账兜住"
        );
        let relatives: BTreeSet<String> = dirs
            .iter()
            .filter_map(|path| relative_in_root(&root, path))
            .collect();
        for expected in ["src/pkg", "src/pkg/a", "src/pkg/a/b"] {
            assert!(
                relatives.contains(expected),
                "递归补挂必须覆盖 {expected}: {relatives:?}"
            );
        }
        core.flush();
    }

    /// 删除无关文件不该触发全扫;删目录(事件明确说 Folder)才必须全扫。
    #[test]
    fn deleting_non_source_files_does_not_force_a_full_rescan() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        fs::create_dir_all(root.join("src")).expect("src");
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(builds, Duration::ZERO),
            false,
        );
        // 无关文件消失:不认识的扩展名 + 父目录还在 ⇒ 不值得全扫。
        let event =
            Event::new(EventKind::Remove(RemoveKind::File)).add_path(root.join("notes.log"));
        core.absorb_event(&event);
        assert!(
            !tracker.rescan_needed(),
            "删一个 .log 不该让下一次查询全扫源码"
        );
        // 目录被删:Linux 上没有目录 mtime 兜底,必须全扫。
        let event =
            Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(root.join("src/gone"));
        core.absorb_event(&event);
        assert!(tracker.rescan_needed(), "整棵目录被删必须全量对账");
        core.flush();
    }

    /// 全量对账/发布之后必须要求事件泵重新对齐监听集合(补齐新出现的空目录)。
    #[test]
    fn full_rescan_and_publish_ask_the_pump_to_realign_watches() {
        // A) 干净查询:不需要重新对齐。
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            tracker,
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        assert!(core.take_watch_dirs_dirty(), "启动即需要对齐一次");
        core.sync(&hint(SyncMode::Auto)).expect("干净查询");
        assert!(
            !core.take_watch_dirs_dirty(),
            "干净查询不该要求重新对齐监听集合"
        );
        core.flush();

        // B) 有全量对账(并发布)的一轮:必须要求重新对齐。
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let fence = FakeFence::clean();
        let handle = fence.clone();
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            fence,
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        let _ = core.take_watch_dirs_dirty();
        handle.set_changed_once(&["src/lib.rs"]);
        core.sync(&hint(SyncMode::Auto)).expect("有变化的一轮");
        assert!(
            core.take_watch_dirs_dirty(),
            "全量对账/发布之后必须让事件泵补齐目录监听"
        );
        core.flush();
    }

    // -- M5:Strict 不再重复全扫 / 过时预热被取消 ------------------------------

    /// Strict 模式下同一轮只该核验一次围栏(旧实现会多扫一次)。
    #[test]
    fn strict_mode_does_not_rescan_the_same_round_twice() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let fence = FakeFence::clean();
        let handle = fence.clone();
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            fence,
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        handle.set_changed_once(&["src/lib.rs"]);
        core.sync(&hint(SyncMode::Strict)).expect("Strict 同步");
        assert_eq!(
            handle.check_count(),
            2,
            "一次 Strict 查询只该核验两次:本轮(有变化)+ 构建后的收敛确认"
        );
        assert_eq!(builds.load(Ordering::Acquire), 1);
        core.flush();
    }

    /// 新写入到达时必须让目标代次落后的后台预热让位(不再白跑一整轮)。
    #[test]
    fn new_writes_cancel_a_stale_background_prewarm() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new_cancel_aware(Arc::clone(&builds), Duration::from_secs(5)),
            false,
        );
        tracker.record("src/lib.rs");
        let background = {
            let core = Arc::clone(&core);
            std::thread::spawn(move || {
                core.run_singleflight(SyncMode::Auto, &HintPaths::default(), true, None)
            })
        };
        let mut started = false;
        let deadline = Instant::now() + TEST_WAIT;
        while Instant::now() < deadline {
            if core.flight.is_running() {
                started = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(started, "后台预热必须真的跑起来");

        // 新写入把 dirty_epoch 推高 ⇒ 过时的后台预热必须被主动取消。
        tracker.record("src/new.rs");
        core.cancel_stale_background_build();
        let outcome = background.join().expect("后台线程");
        assert!(
            matches!(outcome, Ok(FlightOutcome::Preempted)),
            "被取消的预热必须安静退出: {outcome:?}"
        );
        assert!(tracker.is_dirty(), "取消后的脏集必须留给前台");
        core.flush();
    }

    // -- R2-B1:实质重建绝不能只 adopt 围栏基线 --------------------------------

    /// `.gitignore`/`.kartaignore` 改写后"换一批文件、文件数不变":脏批里只有忽略规则
    /// 自己(既不在 `files` 也不在 `manifests` 里)。旧实现按 `batch.paths` +
    /// `file_count` 判定 ⇒ 判成"没变化" ⇒ 新清单进围栏、`GraphService` 永久停在旧图。
    ///
    /// 这里用 `.kartaignore`(同一套 gitignore 语法,不需要先 `git init`;两者在事件
    /// 分类里都走 `structural`,后续处理完全一致)。
    #[test]
    fn ignore_rewrite_with_same_file_count_publishes_the_new_graph() {
        let dir = workspace(&[
            ("src/a.rs", "pub fn alpha_symbol() {}\n"),
            ("src/b.rs", "pub fn beta_symbol() {}\n"),
            (".kartaignore", "src/b.rs\n"),
        ]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let options = IndexOptions {
            respect_gitignore: true,
            use_ignore_file: true,
            threads: 1,
            ..IndexOptions::default()
        };
        let barrier = drained_barrier();
        let fence = Arc::new(LiveFence::new(
            root.clone(),
            options.clone(),
            Platform::Linux,
            None,
            Some(Arc::clone(&barrier)),
        ));
        let core = linux_l0_core(
            &root,
            options,
            &barrier,
            Box::new(SharedFence(Arc::clone(&fence))),
        );
        let service = Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        core.attach(&service);

        // 首轮:只索引 a.rs(b.rs 被忽略)。
        core.sync(&hint(SyncMode::Auto)).expect("首轮同步");
        assert!(graph_has(&service, "alpha_symbol"));
        assert!(!graph_has(&service, "beta_symbol"), "被忽略的文件不得进图");
        assert_eq!(
            read(&core.state)
                .manifest
                .as_ref()
                .map(|manifest| manifest.file_count()),
            Some(1),
            "测试前提:首轮只索引一个文件"
        );

        // 改写忽略规则:忽略 a.rs、纳入 b.rs。索引的文件数**不变**。
        fs::write(root.join(".kartaignore"), "src/a.rs\n").expect("改写忽略规则");
        // 监听线程的真实路径:忽略规则只置 `structural`(不进 files/manifests)。
        let new_dirs = core.absorb_event(
            &Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join(".kartaignore")),
        );
        assert!(new_dirs.is_empty(), "文件事件不该补挂目录");
        assert!(core.tracker.structural_dirty(), "忽略规则必须走结构性路由");

        let generation_before = core.generation();
        let telemetry = core.sync(&hint(SyncMode::Auto)).expect("忽略规则同步");
        assert!(
            telemetry.generation > generation_before,
            "文件集合换了就必须发布新图: {telemetry:?}"
        );
        assert!(graph_has(&service, "beta_symbol"), "新纳入的文件必须可见");
        assert!(
            !graph_has(&service, "alpha_symbol"),
            "被忽略的旧符号必须消失"
        );
        assert_eq!(
            service.snapshot().generation,
            telemetry.generation,
            "遥测必须属于回答的那一代"
        );

        // 围栏 adopt 与图代次不能互相欺骗:同一代里围栏基线、宿主账本与服务快照
        // 的文件集合必须逐项相同。
        let published: BTreeSet<String> = read(&core.state)
            .manifest
            .as_ref()
            .map(|manifest| manifest.files.keys().cloned().collect())
            .expect("已发布清单");
        assert_eq!(published, BTreeSet::from(["src/b.rs".to_string()]));
        assert_eq!(
            fence_files(&fence),
            Some(published.clone()),
            "围栏基线必须与已发布的图同代"
        );
        assert_eq!(
            service_files(&service),
            Some(published),
            "服务快照必须与围栏基线同代"
        );

        // 之后是稳定态:同代、不再重建。
        let stable = core.generation();
        let builds = core.builds();
        core.sync(&hint(SyncMode::Auto)).expect("跟随查询");
        assert_eq!(core.generation(), stable, "一致的一代不该反复换代");
        assert_eq!(core.builds(), builds, "一致的一代不该重复构建");
        core.flush();
    }

    /// 围栏核验之后、`rebuild` 之前被改动的冷文件:它不在 `batch.paths` 里,文件数
    /// 也没变,但会话的全量扫描已经把它编进新图——必须发布,绝不能只 adopt 基线。
    #[test]
    fn cold_file_changed_after_the_fence_is_published_not_adopted() {
        struct LateWriteFence {
            inner: Arc<LiveFence>,
            path: PathBuf,
            content: &'static str,
            armed: Arc<AtomicBool>,
        }

        impl Fence for LateWriteFence {
            fn check(&self, context: &FenceContext<'_>) -> Result<FenceReport> {
                let report = self.inner.check(context)?;
                if self.armed.swap(false, Ordering::AcqRel) {
                    // 围栏已经回复"干净":此刻的写入只可能被会话自己的全量扫描看见。
                    fs::write(&self.path, self.content).expect("并发写入冷文件");
                }
                Ok(report)
            }

            fn adopt(&self, manifest: Option<&Arc<IndexManifest>>, stamps: &BTreeMap<String, u64>) {
                self.inner.adopt(manifest, stamps);
            }
        }

        let dir = workspace(&[
            ("src/a.rs", "pub fn alpha_symbol() {}\n"),
            ("src/b.rs", "pub fn beta_v1() {}\n"),
        ]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let options = IndexOptions {
            respect_gitignore: false,
            threads: 1,
            ..IndexOptions::default()
        };
        let barrier = drained_barrier();
        let inner = Arc::new(LiveFence::new(
            root.clone(),
            options.clone(),
            Platform::Linux,
            None,
            Some(Arc::clone(&barrier)),
        ));
        let armed = Arc::new(AtomicBool::new(false));
        let fence = LateWriteFence {
            inner: Arc::clone(&inner),
            path: root.join("src/b.rs"),
            content: "pub fn beta_v2_changed_symbol() {}\n",
            armed: Arc::clone(&armed),
        };
        let core = linux_l0_core(&root, options, &barrier, Box::new(fence));
        let service = Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        core.attach(&service);

        core.sync(&hint(SyncMode::Auto)).expect("首轮同步");
        assert!(graph_has(&service, "beta_v1"), "首轮必须索引冷文件");
        let generation_before = core.generation();
        let state_manifest_before = read(&core.state).manifest.clone().expect("首轮清单");

        // 注入 rescan:围栏会跑一次全量对账并回复干净,冷文件的改动发生在它**之后**
        // (不在脏批里,文件数也没变)。
        core.tracker
            .require_rescan("测试注入:rescan 期间并发改动冷文件");
        armed.store(true, Ordering::Release);
        let telemetry = core.sync(&hint(SyncMode::Auto)).expect("rescan 同步");

        assert!(
            telemetry.generation > generation_before,
            "图被实质重建过就必须发布: {telemetry:?}"
        );
        assert!(
            telemetry.parsed_files > 0,
            "本次真的重解析了冷文件,计数必须如实报告: {telemetry:?}"
        );
        assert_eq!(
            service.snapshot().generation,
            telemetry.generation,
            "遥测必须属于回答的那一代"
        );
        assert!(
            graph_has(&service, "beta_v2_changed_symbol"),
            "rescan 期间被改动的冷文件必须出现在新图里"
        );
        assert!(!graph_has(&service, "beta_v1"), "旧符号必须消失");

        // 围栏 adopt 与图代次不能互相欺骗:围栏基线 / 宿主账本 / 服务快照同代。
        let published = read(&core.state).manifest.clone().expect("已发布清单");
        assert_ne!(
            state_manifest_before.files, published.files,
            "宿主账本必须换成新戳"
        );
        let adopted = read(&inner.manifest).clone().expect("围栏基线");
        assert_eq!(
            adopted.files, published.files,
            "围栏基线绝不能跑在已发布的图前面"
        );
        assert_eq!(
            service_files(&service),
            Some(
                published
                    .files
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<String>>()
            ),
            "服务快照必须与围栏基线同代"
        );
        core.flush();
    }

    // -- R2-H2:代次对齐与干净查询的计数归零 -----------------------------------

    /// 服务是代次的唯一权威(`GraphService::open` 从 `1` 开始)。同步器的本地账本
    /// 必须 `attach` 时对齐,否则首次 `publish` 之前的遥测会带着 `generation = 0`
    /// 返回,被服务判成"不是这一代"而改用上一代的空摘要 ⇒ 忙写被伪报 ready。
    #[test]
    fn first_query_keeps_a_degraded_reason_before_any_publish() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO).with_retry_paths(&["src/lib.rs"]),
            false,
        );
        let service = Arc::new(GraphService::from_graph(
            Graph::new(),
            karta_index::display_path(&root),
        ));
        core.attach(&service);
        service.set_synchronizer(Arc::new(CoreSynchronizer(Arc::clone(&core))));
        assert_eq!(
            core.generation(),
            1,
            "attach 必须把本地代次对齐到服务的初始代(1)"
        );
        // 启动时从磁盘载入的上一代清单:首次构建可能判成"无内容变化"只 adopt,
        // 于是首次发布之前本地账本的代次仍是服务初始代。
        let mut initial = IndexManifest::new(Path::new("/tmp/karta-fake"), "fake");
        initial.files.insert(
            "src/lib.rs".to_string(),
            karta_index::FileStamp::new(1, 1, "fake", 1),
        );
        write(&core.state).manifest = Some(Arc::new(initial));

        tracker.record("src/lib.rs");
        let (snapshot, telemetry) = service.sync_before_query_with_telemetry(&hint(SyncMode::Auto));
        assert_eq!(builds.load(Ordering::Acquire), 1, "忙写必须真的重试一次");
        assert_eq!(core.generation(), 1, "无内容变化的复核不得换代");
        assert_eq!(
            telemetry.generation, snapshot.generation,
            "遥测必须属于回答的那一代,不能被 0 代丢弃"
        );
        assert!(
            telemetry.degraded_reason.is_some(),
            "忙写降级原因不能因为 0 代失配被吞掉: {telemetry:?}"
        );
        assert_eq!(
            snapshot.freshness_state_with(&telemetry),
            "stale",
            "忙写期间必须诚实标 stale"
        );
        assert_eq!(
            (telemetry.parsed_files, telemetry.removed_files),
            (0, 0),
            "本次没有重解析/删除,计数必须归零"
        );
        core.flush();
    }

    /// 干净/未构建的查询必须报告 `parsed = removed = 0`,绝不克隆上一轮发布值;
    /// 真正构建过的那一次仍要报告它自己的计数。
    #[test]
    fn clean_queries_zero_the_counts_instead_of_cloning_the_last_publish() {
        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));

        // A) 首查就是干净的(无脏集、围栏干净):代次是服务初始代,计数全零。
        let clean_core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
        );
        let clean_service =
            Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        clean_core.attach(&clean_service);
        let telemetry = clean_core.sync(&hint(SyncMode::Auto)).expect("干净首查");
        assert_eq!(telemetry.generation, 1, "首查没有发布,代次仍是服务的初始代");
        assert_eq!((telemetry.parsed_files, telemetry.removed_files), (0, 0));
        assert!(!telemetry.is_degraded());
        clean_core.flush();

        // B) 一次真的构建(报告重解析 2 个文件)之后,下一次干净查询必须归零。
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO).with_parsed(2),
            false,
        );
        let service = Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        core.attach(&service);
        tracker.record("src/lib.rs");
        let built = core.sync(&hint(SyncMode::Auto)).expect("构建");
        assert_eq!(core.builds(), 1);
        assert_eq!(
            (built.parsed_files, built.removed_files),
            (2, 0),
            "同一次 sync 真的构建过时必须报告该次构建计数"
        );
        assert!(built.generation > 1, "发布后必须换代");

        let clean = core.sync(&hint(SyncMode::Auto)).expect("干净查询");
        assert_eq!(core.builds(), 1, "干净查询不该再构建");
        assert_eq!(
            (clean.parsed_files, clean.removed_files),
            (0, 0),
            "干净查询绝不能克隆上一轮发布的计数"
        );
        assert_eq!(clean.generation, built.generation, "干净查询确认的是同一代");
        core.flush();
    }

    // -- R2-M1:合法长构建 ≠ 连续抢占 -----------------------------------------

    /// 构建耗时远超追赶预算(这里刻意把预算设成 1 ms)时,搭便车的并发等待者
    /// **不能**被误报成"同步被连续抢占且已超出追赶预算",更不能顺手置 rescan。
    ///
    /// 时序靠足够宽的窗口保证:构建线程在 `run_cycle` 里的第一次围栏核验睡 2 s(此时
    /// `flight.running` 已登记、脏批还没取走),等待者在这个窗口内进来合流。
    #[test]
    fn a_long_build_is_not_reported_as_preemption_to_waiters() {
        /// 第一次核验故意变慢:把"构建已在飞、脏批还没取走"的窗口固定下来。
        struct SlowFirstFence {
            inner: FakeFence,
            slow: AtomicBool,
            delay: Duration,
        }

        impl Fence for SlowFirstFence {
            fn check(&self, context: &FenceContext<'_>) -> Result<FenceReport> {
                if self.slow.swap(false, Ordering::AcqRel) {
                    std::thread::sleep(self.delay);
                }
                self.inner.check(context)
            }

            fn adopt(&self, manifest: Option<&Arc<IndexManifest>>, stamps: &BTreeMap<String, u64>) {
                self.inner.adopt(manifest, stamps);
            }
        }

        let dir = tempfile::tempdir().expect("临时目录");
        let root = dir.path().to_path_buf();
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let fence = SlowFirstFence {
            inner: FakeFence::clean(),
            slow: AtomicBool::new(true),
            delay: Duration::from_secs(2),
        };
        let core = fake_core_with_budget(
            &root,
            Arc::clone(&tracker),
            fence,
            FakeBackend::new(Arc::clone(&builds), Duration::ZERO),
            false,
            Arc::new(GitCochangeCollector),
            Duration::from_millis(1),
        );
        let service = Arc::new(GraphService::from_graph(
            Graph::new(),
            karta_index::display_path(&root),
        ));
        core.attach(&service);
        service.set_synchronizer(Arc::new(CoreSynchronizer(Arc::clone(&core))));

        // A:发起一轮合法构建(2 s ≫ 1 ms 预算)。
        tracker.record("src/lib.rs");
        let builder = {
            let core = Arc::clone(&core);
            std::thread::spawn(move || core.sync(&hint(SyncMode::Auto)))
        };
        let mut started = false;
        let deadline = Instant::now() + TEST_WAIT;
        while Instant::now() < deadline {
            if core.flight.is_running() {
                started = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(started, "构建必须真的跑起来");

        // B:并发查询搭便车(期间没有任何新写入 ⇒ 不是抢占)。
        let (snapshot, telemetry) = service.sync_before_query_with_telemetry(&hint(SyncMode::Auto));
        let builder_result = builder.join().expect("构建线程").expect("构建必须成功");

        assert_eq!(
            builds.load(Ordering::Acquire),
            1,
            "合流等待者必须复用同一批构建"
        );
        assert_eq!(
            snapshot.freshness_state_with(&telemetry),
            "ready",
            "合法长构建下的合流不是降级: {telemetry:?}"
        );
        assert!(telemetry.degraded_reason.is_none(), "{telemetry:?}");
        assert!(
            !tracker.rescan_needed(),
            "搭便车合流绝不能置 require_rescan"
        );
        assert_eq!(telemetry.generation, builder_result.generation);
        assert_eq!(telemetry.generation, snapshot.generation);
        core.flush();
    }

    // -- R2-M4(B1):剪枝/忽略/符号链接逃逸的候选绝不毒化热集 ---------------------

    /// `target/foo.rs`(整目录剪枝)、`gen/foo.rs`(被 .gitignore 忽略)、
    /// `escape/foo.rs`(符号链接逃逸)后缀都可索引,但扫描口径永不收录它们。
    /// 它们不得反复被判成"新增"、不得进热集,而**真实**新建源码必须照旧被发现。
    #[test]
    fn pruned_ignored_and_symlinked_candidates_never_poison_hot_files() {
        let dir = workspace(&[
            ("src/lib.rs", "pub fn alpha() {}\n"),
            ("target/debug/foo.rs", "pub fn target_only() {}\n"),
            ("gen/generated.rs", "pub fn generated_only() {}\n"),
            (".kartaignore", "gen/\n"),
        ]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let options = IndexOptions {
            respect_gitignore: true,
            use_ignore_file: true,
            threads: 1,
            ..IndexOptions::default()
        };
        let barrier = drained_barrier();
        let fence = Arc::new(LiveFence::new(
            root.clone(),
            options.clone(),
            Platform::Linux,
            None,
            Some(Arc::clone(&barrier)),
        ));
        let core = linux_l0_core(&root, options, &barrier, Box::new(SharedFence(fence)));
        let service = Arc::new(GraphService::open(root.join(".karta/graph.json")).expect("服务"));
        core.attach(&service);
        core.sync(&hint(SyncMode::Auto)).expect("首轮同步");
        assert!(graph_has(&service, "alpha"));
        assert!(!graph_has(&service, "target_only"));
        assert!(!graph_has(&service, "generated_only"));

        // 剪枝目录的证据来自上一代清单(与 scan_files 同源)。
        let manifest = read(&core.state).manifest.clone().expect("清单");
        assert!(
            manifest
                .pruned_dirs
                .iter()
                .any(|dir| dir.trim_end_matches('/') == "target"),
            "测试前提:target 被整目录剪枝: {:?}",
            manifest.pruned_dirs
        );

        let builds = core.builds();
        let generation = core.generation();
        let targets = ["target/debug/foo.rs", "gen/generated.rs"];
        for _ in 0..3 {
            let telemetry = core.sync(&hint_targets(&targets)).expect("关注路径查询");
            assert_eq!(
                telemetry.generation, generation,
                "剪枝/忽略的候选绝不能被当成变更"
            );
        }
        assert_eq!(core.builds(), builds, "剪枝/忽略的候选不该触发任何构建");
        let hot = core.tracker.hot_files();
        for target in ["target/debug/foo.rs", "gen/generated.rs"] {
            assert!(
                !hot.iter().any(|path| path == target),
                "{target} 绝不能进热集: {hot:?}"
            );
        }

        // 真实新建源码仍然必须被发现(四象限决策不能把真变化一起吞掉)。
        fs::write(root.join("src/fresh.rs"), "pub fn fresh_symbol() {}\n").expect("新建源码");
        core.sync(&hint_targets(&["src/fresh.rs"]))
            .expect("新源码查询");
        assert!(
            graph_has(&service, "fresh_symbol"),
            "真实新建源码必须被围栏发现"
        );
        core.flush();
    }

    /// 符号链接目录不是工作区目录:事件分类不得跟随它补挂监听,判定新增时也不认它。
    #[test]
    fn symlinked_directories_are_never_watched_or_indexed() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let outside = tempfile::tempdir().expect("工作区外目录");
        fs::create_dir_all(outside.path().join("nested")).expect("工作区外子目录");
        fs::write(
            outside.path().join("secret.rs"),
            "pub fn outside_only() {}\n",
        )
        .expect("写外部源码");
        let link = root.join("escape");
        // Windows 上创建符号链接需要开发者模式/管理员:建不出来就跳过符号链接断言
        // (Linux CI 上这条断言一定会跑到)。
        let linked = symlink_dir(outside.path(), &link);

        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(builds, Duration::ZERO),
            false,
        );
        if linked {
            // 目录树遍历不跟随链接:逃出工作区的目录不占监听配额。
            let walked: BTreeSet<String> =
                collect_watch_dirs(&root, &|relative| is_noise_relative(relative))
                    .iter()
                    .filter_map(|path| relative_in_root(&root, path))
                    .collect();
            assert!(
                !walked.iter().any(|relative| relative.starts_with("escape")),
                "符号链接目录不该被监听: {walked:?}"
            );
            // 事件分类不把链接当目录:不判"目录变化",也不递归补挂。
            let event = Event::new(EventKind::Create(notify::event::CreateKind::Folder))
                .add_path(link.clone());
            let new_dirs = core.absorb_event(&event);
            assert!(new_dirs.is_empty(), "符号链接不该补挂监听: {new_dirs:?}");
            assert!(!tracker.rescan_needed(), "符号链接不是工作区目录变化");
            // 判定"新增源码"时也不认逃逸路径。
            assert!(escapes_via_symlink(&root, "escape/secret.rs"));
        }

        // 真实目录仍然照常识别(链接断言被跳过时这条保证覆盖没有退化)。
        fs::create_dir_all(root.join("src/nested")).expect("新建目录");
        let event = Event::new(EventKind::Create(notify::event::CreateKind::Folder))
            .add_path(root.join("src/nested"));
        let new_dirs = core.absorb_event(&event);
        assert_eq!(new_dirs, vec![root.join("src/nested")]);
        assert!(tracker.rescan_needed(), "真实目录变化必须交给全量对账");
        core.flush();
    }

    /// 瞬时目录消失(`rm`/`mv` 竞态)不得永久 `set_watcher_available(false)`;
    /// 只有权限/配额这类持久错误才降级。
    #[test]
    fn transient_directory_disappearance_keeps_the_watcher_usable() {
        let dir = workspace(&[("src/lib.rs", "pub fn alpha() {}\n")]);
        let root = std::fs::canonicalize(dir.path()).expect("规范化");
        let tracker = DirtyTracker::new();
        let builds = Arc::new(AtomicU64::new(0));
        let core = fake_core(
            &root,
            Arc::clone(&tracker),
            FakeFence::clean(),
            FakeBackend::new(builds, Duration::ZERO),
            false,
        );
        core.set_watcher_available(true);
        let mut watcher =
            notify::recommended_watcher(|_: notify::Result<Event>| {}).expect("监听句柄");
        let mut watched = BTreeSet::new();
        let gone = root.join("src/gone");
        // 目标集合里带上一个已经不存在的目录:注册必然失败,但错误是瞬时的。
        let desired = BTreeSet::from([root.clone(), gone.clone()]);
        assert!(
            core.align_watches(&mut watcher, &mut watched, &desired),
            "瞬时目录消失不能被判成监听不可用"
        );
        assert!(core.watcher_available(), "rm/mv 竞态绝不能永久关闭原生监听");
        assert!(!tracker.rescan_needed(), "瞬时失败不该降级成全量对账");
        assert!(!watched.contains(&gone), "不存在的目录不该进监听集合");
        assert!(watched.contains(&root), "存在的目录必须照常补齐");

        // 错误分类:明确的 NotFound（含 Windows Generic 兜底）⇒ 瞬时;权限/配额等 ⇒ 持久。
        let missing = watcher
            .watch(&gone, RecursiveMode::NonRecursive)
            .expect_err("不存在的目录必须注册失败");
        assert!(
            watch_failure_is_transient(&missing, &gone),
            "目录不存在的错误必须判成瞬时: {missing:?}"
        );
        let denied = notify::Error::io(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            .add_path(root.join("src"));
        assert!(
            !watch_failure_is_transient(&denied, &root.join("src")),
            "权限错误必须仍然降级"
        );
        core.flush();
    }
}
