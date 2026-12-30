//! `Bridge` 状态载体、快照发布与工作区源码安全读取。
//!
//! HTTP 路由在 `api`,监听循环在 `server`;本模块是它们的下层叶子,不反向依赖上层。

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, SystemTime};

use karta_analysis::{CfgExtractorRegistry, LazyCfgCache, SourceReader, SourceSlice};
use karta_index::{
    GraphFile, IndexManifest, IndexOptions, SCHEMA_VERSION, UnresolvedRef, display_path,
};
use karta_model::{Graph, KartaError, Language};
use karta_view::{
    ArchSpec, BusinessFlowView, FlowSnapshotBundle, IncrementalDomainCache, find_arch_spec,
    parse_arch_spec, sha256_hex,
};
use serde::Serialize;
use thiserror::Error;

/// 已完成内容协商的 HTTP 响应。
pub struct ApiResponse {
    /// HTTP 状态码。
    pub status: u16,
    /// MIME 类型。
    pub content_type: String,
    /// 响应体。
    pub body: Vec<u8>,
    /// 产出该响应的同代图快照代号；静态资源无代号。
    pub(crate) generation: Option<u64>,
}

impl ApiResponse {
    pub(crate) fn json<T: Serialize>(status: u16, value: T) -> Self {
        match serde_json::to_vec(&value) {
            Ok(body) => Self {
                status,
                content_type: "application/json; charset=utf-8".into(),
                body,
                generation: None,
            },
            Err(error) => Self {
                status: 500,
                content_type: "application/json; charset=utf-8".into(),
                body: format!("{{\"error\":\"{error}\"}}").into_bytes(),
                generation: None,
            },
        }
    }

    pub(crate) fn bytes(status: u16, content_type: String, body: Vec<u8>) -> Self {
        Self {
            status,
            content_type,
            body,
            generation: None,
        }
    }
}

/// HTTP API 的统一错误响应，与状态载体同属下层，供各路由模块共享。
#[derive(Debug)]
pub(crate) struct ApiError {
    pub(crate) status: u16,
    pub(crate) message: String,
}

impl ApiError {
    pub(crate) fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub(crate) fn response(self) -> ApiResponse {
        ApiResponse::json(
            self.status,
            serde_json::json!({"error": {"status": self.status, "message": self.message}}),
        )
    }
}

/// 预构 ICFG 快照文件名(与 `graph.json` 同目录,由 `karta index --flow-snapshots` 产出)。
pub const FLOW_SNAPSHOT_FILE: &str = "flow-snapshots.json";

/// 与 `graph.json` 同目录的索引清单文件名。
pub const MANIFEST_FILE: &str = "manifest.json";

/// 文件 mtime 距装载时刻不超过该窗口时,stat 戳不足以证明内容未变(同滴答/粗粒度时间戳),
/// 必须再用内容 FNV-1a 核对。窗口外只做 `metadata` 比较,不读文件内容。
const RACY_WINDOW: Duration = Duration::from_secs(2);

/// 热重载失败后同一磁盘戳的最短重试间隔:损坏/半写文件不会让每个请求都完整读盘解析,
/// 又能在写入方完成后很快恢复。
const RELOAD_RETRY_BACKOFF: Duration = Duration::from_millis(500);

/// 成对读取(seqlock)的窗口重试次数:窗口内磁盘还在换提交时整段重读,绝不解析半对。
pub(crate) const PAIR_READ_ATTEMPTS: u32 = 3;

/// 一轮换代最多重来几次:解析完成后的最终成对复核发现磁盘又换了提交时,整轮重来
/// (解析很贵,所以只给一次额外机会)。
const LOAD_ATTEMPTS: u32 = 2;

/// 单文件 FNV-1a 64 内容戳,与 `karta_view` 清单里的 `FileStamp::hash` 同一算法。
///
/// 两边必须逐字节一致,否则「磁盘 hash 与 manifest 不同」会把未改动的文件误报成过期。
pub fn fnv1a64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// 工作区源码的安全只读实现。
///
/// 安全边界(任一条不满足都不返回源码):
/// - 只接受工作区相对路径:空串、绝对路径、盘符、`..` 与根前缀一律拒绝;
/// - 目标文件必须 `fs::canonicalize` 后仍在 canonical 根内(符号链接逃逸被拦);
/// - 单文件超过 [`IndexOptions::max_file_bytes`] 直接跳过,不整文件读进内存。
///
/// 根目录可以此刻不存在(服务先起来、索引稍后再建):读源码返回 `Ok(None)`,
/// 不把「还没索引」伪装成路径逃逸错误。
pub struct WorkspaceSourceReader {
    root: PathBuf,
    max_file_bytes: u64,
}

impl WorkspaceSourceReader {
    /// 用显式根与单文件上限构造。
    pub fn new(root: impl Into<PathBuf>, max_file_bytes: u64) -> Self {
        Self {
            root: root.into(),
            max_file_bytes: max_file_bytes.max(1),
        }
    }

    /// 用 [`IndexOptions`] 的默认单文件上限构造。
    pub fn with_defaults(root: impl Into<PathBuf>) -> Self {
        Self::new(root, IndexOptions::default().max_file_bytes)
    }

    /// 工作区根(未规范化,可能与调用方传入的一致)。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 单文件上限(字节)。
    pub fn max_file_bytes(&self) -> u64 {
        self.max_file_bytes
    }

    /// 只计算内容戳(FNV-1a 64),供过期检测使用;不把源码留在内存里。
    pub fn digest(&self, rel_path: &str) -> Option<String> {
        let (_, bytes) = self.load(rel_path).ok().flatten()?;
        Some(fnv1a64_hex(&bytes))
    }

    /// 工作区相对路径 → 绝对路径;任何逃逸/绝对前缀都返回 `None`。
    fn relative(rel_path: &str) -> Option<PathBuf> {
        let normalized = rel_path.trim().replace('\\', "/");
        if normalized.is_empty()
            || normalized.starts_with('/')
            || normalized.as_bytes().get(1) == Some(&b':')
            || Path::new(&normalized).is_absolute()
        {
            return None;
        }
        let mut relative = PathBuf::new();
        for component in Path::new(&normalized).components() {
            match component {
                Component::Normal(part) => relative.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        (!relative.as_os_str().is_empty()).then_some(relative)
    }

    /// 校验并读取字节;不接受工作区外文件,超限文件返回 `Ok(None)`。
    fn load(&self, rel_path: &str) -> karta_model::Result<Option<(String, Vec<u8>)>> {
        let relative = Self::relative(rel_path)
            .ok_or_else(|| KartaError::Unsupported(format!("拒绝不安全的源码路径: {rel_path}")))?;
        let Ok(root) = fs::canonicalize(&self.root) else {
            return Ok(None);
        };
        let canonical = match fs::canonicalize(root.join(&relative)) {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(KartaError::Io(error)),
        };
        if !canonical.starts_with(&root) {
            return Err(KartaError::Unsupported(format!(
                "源码路径逃逸工作区: {rel_path}"
            )));
        }
        if !canonical.is_file() {
            return Ok(None);
        }
        let metadata = fs::metadata(&canonical)?;
        if metadata.len() > self.max_file_bytes {
            return Ok(None);
        }
        let bytes = fs::read(&canonical)?;
        // metadata 与 read 之间文件可能变大:再核一次,绝不把超限内容喂给解析器。
        if bytes.len() as u64 > self.max_file_bytes {
            return Ok(None);
        }
        Ok(Some((relative.to_string_lossy().replace('\\', "/"), bytes)))
    }
}

impl SourceReader for WorkspaceSourceReader {
    fn read_source(&self, rel_path: &str) -> karta_model::Result<Option<SourceSlice>> {
        let Some((path, bytes)) = self.load(rel_path)? else {
            return Ok(None);
        };
        Ok(Some(SourceSlice {
            hash: fnv1a64_hex(&bytes),
            language: Language::from_path(&path).unwrap_or(Language::Other),
            source: String::from_utf8_lossy(&bytes).into_owned(),
            path,
        }))
    }
}

/// 依据清单内容戳判断业务流涉及的源文件是否在索引后被改动。
///
/// 只有「清单登记过、且内容戳与磁盘不同(或文件已不可读)」才提示;没有清单时静默,
/// 避免把"还没索引"误报成过期。宿主(CLI/Bridge)共用同一份口径。
pub fn flow_source_stale_warning(
    manifest: &IndexManifest,
    reader: &WorkspaceSourceReader,
    view: &BusinessFlowView,
) -> Option<String> {
    if manifest.files.is_empty() {
        return None;
    }
    let mut files: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for node in &view.icfg_nodes {
        if !node.file.is_empty() {
            files.insert(node.file.as_str());
        }
    }
    let mut changed: Vec<&str> = Vec::new();
    for file in files {
        let Some(stamp) = manifest.files.get(file) else {
            continue;
        };
        if stamp.hash.is_empty() {
            continue;
        }
        match reader.digest(file) {
            Some(hash) if hash == stamp.hash => {}
            // 内容戳不同、文件已删除或超限:都按过期提示,不假装最新。
            _ => changed.push(file),
        }
    }
    if changed.is_empty() {
        return None;
    }
    let sample: Vec<&str> = changed.iter().take(3).copied().collect();
    let more = changed.len().saturating_sub(sample.len());
    Some(format!(
        "源文件在索引后已改动: {}{};当前业务流可能与磁盘不一致,请重新运行 `karta index`",
        sample.join(", "),
        if more > 0 {
            format!(" 等 {} 个文件", changed.len())
        } else {
            String::new()
        }
    ))
}

/// 与磁盘原文绑定的架构配置缓存。
///
/// 只有磁盘原文的 SHA-256 与缓存一致时才复用，因此外部改动会在下一次读取时立即失效，
/// 不会拿旧配置回答视图请求。
pub(crate) struct CachedArchSpec {
    /// 缓存对应的 `karta.arch.toml` 原文 SHA-256（文件缺失时为 `new`）。
    pub(crate) sha256: String,
    /// 已解析并规范化后的配置。
    pub(crate) spec: ArchSpec,
}

/// 单个索引产物的磁盘戳:廉价 `metadata` 签名 + 装载时的内容 FNV-1a 64。
///
/// `hash` 只在装载/racy 校验时计算,平时为 `None`;热路径只做 `metadata` 比较。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DiskStamp {
    pub(crate) exists: bool,
    pub(crate) len: u64,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) hash: Option<String>,
}

impl DiskStamp {
    /// 只读 `metadata` 的廉价磁盘戳(不读文件内容)。
    fn stat(path: &Path) -> Self {
        match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => Self {
                exists: true,
                len: metadata.len(),
                modified: metadata.modified().ok(),
                hash: None,
            },
            _ => Self::default(),
        }
    }

    /// 补上内容 FNV-1a 64;文件不可读时保持 `None`。
    fn with_hash(mut self, path: &Path) -> Self {
        if self.exists {
            self.hash = fs::read(path).ok().map(|bytes| fnv1a64_hex(&bytes));
        }
        self
    }

    /// 「新增/删除/长度/mtime」四元组是否一致;不含内容戳。
    fn same_meta(&self, other: &Self) -> bool {
        self.exists == other.exists && self.len == other.len && self.modified == other.modified
    }

    /// 文件 mtime 距装载时刻不足 [`RACY_WINDOW`] 时,普通 stat 不足以判定内容未变。
    ///
    /// mtime 在装载时刻之后(时钟回拨/未来时间戳)按 racy 处理,宁可多读一次内容。
    fn is_racy(&self, loaded_at: SystemTime) -> bool {
        match self.modified {
            Some(modified) => loaded_at
                .duration_since(modified)
                .map_or(true, |elapsed| elapsed <= RACY_WINDOW),
            None => false,
        }
    }
}

/// 一代快照对应的三个索引产物磁盘戳(图、清单、流程快照)。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SnapshotStamps {
    pub(crate) graph: DiskStamp,
    pub(crate) manifest: DiskStamp,
    pub(crate) flow: DiskStamp,
}

impl SnapshotStamps {
    fn same_meta(&self, other: &Self) -> bool {
        self.graph.same_meta(&other.graph)
            && self.manifest.same_meta(&other.manifest)
            && self.flow.same_meta(&other.flow)
    }
}

/// 只含 `metadata` 的当前磁盘戳集合(失败退避比较用)。
fn stat_stamps(graph_path: &Path, manifest_path: &Path, flow_path: &Path) -> SnapshotStamps {
    SnapshotStamps {
        graph: DiskStamp::stat(graph_path),
        manifest: DiskStamp::stat(manifest_path),
        flow: DiskStamp::stat(flow_path),
    }
}

/// 失败退避使用的指纹:只给提交标记 `manifest.json` 补内容 FNV-1a,图与流程快照只记 metadata。
///
/// 半提交后清单可能在同一 mtime 滴答、同一长度内补齐,只比较 metadata 会把已经完成的
/// 新提交误当成「同一失败」而继续退避;反过来,图与流程快照的字节永远不是提交判据,
/// 在退避检查里整份读盘算哈希只会让每个请求多付一次与产物体积成正比的 I/O
/// (见 [`Bridge::in_reload_backoff`])。
fn stat_stamps_with_manifest_hash(
    graph_path: &Path,
    manifest_path: &Path,
    flow_path: &Path,
) -> SnapshotStamps {
    SnapshotStamps {
        graph: DiskStamp::stat(graph_path),
        manifest: DiskStamp::stat(manifest_path).with_hash(manifest_path),
        flow: DiskStamp::stat(flow_path),
    }
}

/// 退避复核的最后一步:metadata 已经相同,只剩提交标记的内容要比。
///
/// 两侧都有内容戳时以内容戳为真值:同一 mtime 滴答、同一长度内补齐的新清单会被认成
/// **新提交**并立即放行。任一侧读不到清单内容时无法证明换过提交,按同一失败处理
/// (最多再退避一个 [`RELOAD_RETRY_BACKOFF`]),不让「读不到」把每个请求都灌进换代流程。
fn same_failure_marker(recorded: &DiskStamp, current: &DiskStamp) -> bool {
    if recorded.exists != current.exists {
        return false;
    }
    match (&recorded.hash, &current.hash) {
        (Some(recorded), Some(current)) => recorded == current,
        _ => true,
    }
}

/// 记录到快照里的新磁盘戳是否**换了一代内容**。
///
/// 有内容 FNV-1a 戳时以内容戳为唯一真值:把上一代产物原样重写回磁盘(mtime/长度能变)
/// 不算换代,既不会误以为要重新解析整图,也不会把「恢复上一代」当成错误。
/// 缺内容戳(文件缺失/读不到)时退回 metadata 比较。
fn stamp_content_changed(old: &DiskStamp, new: &DiskStamp) -> bool {
    match (&old.hash, &new.hash) {
        (Some(old), Some(new)) => old != new,
        _ => !old.same_meta(new),
    }
}

/// 稳定读取一个产物的失败原因。
enum StableReadError {
    /// 文件不存在。
    Missing,
    /// 读取窗口内被改写(半写或换提交):重来一次可能就稳了,不能当成内容。
    Unstable,
    /// 真正的 I/O 失败。
    Io(String),
}

impl StableReadError {
    /// 面向用户的说明(带上产物路径)。
    fn message(&self, path: &Path) -> String {
        match self {
            Self::Missing => format!("{} 不存在", display_path(path)),
            Self::Unstable => format!("{} 在读取过程中被改写,请稍后重试", display_path(path)),
            Self::Io(error) => format!("{} 读取失败: {error}", display_path(path)),
        }
    }
}

/// 读取一个产物的稳定字节:读前读后 `metadata` 必须一致,否则视为半写并让调用方重试。
fn read_stable_file(path: &Path) -> Result<(Vec<u8>, DiskStamp), StableReadError> {
    let before = DiskStamp::stat(path);
    if !before.exists {
        return Err(StableReadError::Missing);
    }
    let bytes = fs::read(path).map_err(|error| StableReadError::Io(error.to_string()))?;
    let after = DiskStamp::stat(path);
    if !before.same_meta(&after) || after.len != bytes.len() as u64 {
        return Err(StableReadError::Unstable);
    }
    let hash = fnv1a64_hex(&bytes);
    Ok((
        bytes,
        DiskStamp {
            hash: Some(hash),
            ..after
        },
    ))
}

/// 可选产物(`manifest.json` 可能不存在)的稳定读取;不存在返回 `Ok(None)`。
fn read_optional_stable(path: &Path) -> Result<Option<(Vec<u8>, DiskStamp)>, StableReadError> {
    match read_stable_file(path) {
        Ok(read) => Ok(Some(read)),
        Err(StableReadError::Missing) => Ok(None),
        Err(error) => Err(error),
    }
}

/// 读取必存在的产物;「窗口内被改写」单独分流成可重试的 `Unstable`。
fn read_stable_required(path: &Path, product: &str) -> Result<(Vec<u8>, DiskStamp), LoadFailure> {
    match read_stable_file(path) {
        Ok(read) => Ok(read),
        Err(StableReadError::Unstable) => Err(LoadFailure::Unstable(format!(
            "{product} 在读取过程中被改写"
        ))),
        Err(error) => Err(LoadFailure::Fatal(format!(
            "读取 {product} 失败: {}",
            error.message(path)
        ))),
    }
}

/// 读取可缺失的产物(清单);不存在 = `Ok(None)`。
fn read_stable_optional(
    path: &Path,
    product: &str,
) -> Result<Option<(Vec<u8>, DiskStamp)>, LoadFailure> {
    match read_optional_stable(path) {
        Ok(read) => Ok(read),
        Err(StableReadError::Unstable) => Err(LoadFailure::Unstable(format!(
            "{product} 在读取过程中被改写"
        ))),
        Err(error) => Err(LoadFailure::Fatal(format!(
            "读取 {product} 失败: {}",
            error.message(path)
        ))),
    }
}

/// 读一次成对窗口的最小单位:清单读前戳、图字节、清单读后戳、图复核戳。
fn read_window_once(
    graph_path: &Path,
    manifest_path: &Path,
    probe: Option<&PairReadProbe>,
) -> Result<WindowReads, LoadFailure> {
    run_pair_read_probe(probe, PairReadStage::BeforeManifest);
    let manifest_before = read_stable_optional(manifest_path, MANIFEST_FILE)?;
    run_pair_read_probe(probe, PairReadStage::BeforeGraph);
    let graph = read_stable_required(graph_path, "graph.json")?;
    run_pair_read_probe(probe, PairReadStage::AfterGraph);
    let manifest_after = read_stable_optional(manifest_path, MANIFEST_FILE)?;
    let graph_after = DiskStamp::stat(graph_path);
    run_pair_read_probe(probe, PairReadStage::AfterManifest);
    Ok(WindowReads {
        manifest_before,
        graph,
        manifest_after,
        graph_after,
    })
}

/// 把一次窗口读取拼成 [`IndexPairRead`] 并判定窗口是否合上。
fn pair_from_window(reads: WindowReads) -> (IndexPairRead, bool) {
    let window = PairWindow {
        manifest_before: reads
            .manifest_before
            .as_ref()
            .map(|(_, stamp)| stamp.clone()),
        graph: reads.graph.1.clone(),
        manifest_after: reads
            .manifest_after
            .as_ref()
            .map(|(_, stamp)| stamp.clone()),
        graph_after: reads.graph_after,
    };
    let sealed = window.sealed();
    let (graph_bytes, graph_stamp) = reads.graph;
    let (manifest_bytes, manifest_stamp) = match reads.manifest_after {
        Some((bytes, stamp)) => (Some(bytes), stamp),
        None => (None, DiskStamp::default()),
    };
    (
        IndexPairRead {
            graph_bytes,
            graph_stamp,
            manifest_bytes,
            manifest_stamp,
        },
        sealed,
    )
}

/// 成对读盘(seqlock):尽量合窗,最多重试 [`PAIR_READ_ATTEMPTS`] 次。
///
/// 合窗时图与清单必然同代;一次都没合上时返回**最后一次**读取并标 `sealed = false`
/// (调用方决定是拒绝换代还是显式标未提交)。读不稳(文件正在被原地写)则报错。
fn read_pair_windows(
    graph_path: &Path,
    manifest_path: &Path,
    probe: Option<&PairReadProbe>,
) -> Result<PairReadOutcome, LoadFailure> {
    let mut unstable = format!("graph.json/{MANIFEST_FILE} 的读取窗口内磁盘仍在换提交");
    let mut last_unsealed: Option<IndexPairRead> = None;
    for _round in 0..PAIR_READ_ATTEMPTS {
        let reads = match read_window_once(graph_path, manifest_path, probe) {
            Ok(reads) => reads,
            Err(LoadFailure::Unstable(message)) => {
                unstable = message;
                continue;
            }
            Err(error) => return Err(error),
        };
        let (pair, sealed) = pair_from_window(reads);
        if sealed {
            return Ok(PairReadOutcome { pair, sealed });
        }
        unstable = format!("graph.json/{MANIFEST_FILE} 在读取窗口内被换过提交");
        last_unsealed = Some(pair);
    }
    match last_unsealed {
        Some(pair) => Ok(PairReadOutcome {
            pair,
            sealed: false,
        }),
        None => Err(LoadFailure::Unstable(format!(
            "{unstable}(已重试 {PAIR_READ_ATTEMPTS} 次)"
        ))),
    }
}

/// 只有窗口真的合上才返回一对产物(热重载用;合不上就报可重试的 `Unstable`)。
fn read_sealed_pair(
    graph_path: &Path,
    manifest_path: &Path,
    probe: Option<PairReadProbe>,
) -> Result<IndexPairRead, LoadFailure> {
    let outcome = read_pair_windows(graph_path, manifest_path, probe.as_ref())?;
    if !outcome.sealed {
        return Err(LoadFailure::Unstable(format!(
            "graph.json/{MANIFEST_FILE} 在读取窗口内被换过提交(已重试 {PAIR_READ_ATTEMPTS} 次)"
        )));
    }
    Ok(outcome.pair)
}

/// 把装载失败换成 [`BridgeError`](启动装载的出口)。
fn load_failure_to_bridge_error(failure: LoadFailure) -> BridgeError {
    let message = match failure {
        LoadFailure::Fatal(message) | LoadFailure::Unstable(message) => message,
    };
    BridgeError::Index(message)
}

/// 从**已成对读到的字节**解析图文件;校验口径与 [`GraphFile::load`] 一致。
///
/// 必须从这一轮读到的字节解析,而不是事后再 `load` 一次:否则记录下来的磁盘戳与实际
/// 入库的字节可能来自不同提交,首代就成了撕裂对。
fn parse_graph_file(bytes: &[u8]) -> Result<GraphFile, BridgeError> {
    let graph_file: GraphFile = serde_json::from_slice(bytes).map_err(KartaError::from)?;
    if graph_file.schema != SCHEMA_VERSION {
        return Err(BridgeError::Core(KartaError::Unsupported(format!(
            "图 schema {} 与本版本 {SCHEMA_VERSION} 不一致",
            graph_file.schema
        ))));
    }
    Ok(graph_file)
}

/// 从**已成对读到的字节**解析清单;校验口径与 [`IndexManifest::load`] 一致。
fn parse_manifest_bytes(bytes: &[u8]) -> Result<IndexManifest, String> {
    let manifest: IndexManifest =
        serde_json::from_slice(bytes).map_err(|error| format!("JSON 解析失败: {error}"))?;
    let expected = karta_index::manifest::MANIFEST_SCHEMA_VERSION;
    if manifest.schema != expected {
        return Err(format!(
            "清单 schema {} 与本版本 {expected} 不一致",
            manifest.schema
        ));
    }
    Ok(manifest)
}

/// 成对读取的窗口观测:`manifest_before → graph → manifest_after → graph_after`。
///
/// 这是「读取窗口内磁盘没有换提交」的判据:`manifest.json` 是索引提交标记,窗口两端
/// 必须逐字节相同;图在读完到复核之间 metadata 未变。图字节被读到的时刻因此被同一份
/// 清单夹住,不可能出现「B 的图 + C 的清单」。
#[derive(Debug, Clone)]
pub(crate) struct PairWindow {
    pub(crate) manifest_before: Option<DiskStamp>,
    pub(crate) graph: DiskStamp,
    pub(crate) manifest_after: Option<DiskStamp>,
    pub(crate) graph_after: DiskStamp,
}

impl PairWindow {
    /// 窗口合上了:清单前后内容一致(或前后都不存在),且图读完后未再变。
    pub(crate) fn sealed(&self) -> bool {
        let manifest_stable = match (&self.manifest_before, &self.manifest_after) {
            (None, None) => true,
            (Some(before), Some(after)) => {
                before.exists && after.exists && before.hash.is_some() && before.hash == after.hash
            }
            _ => false,
        };
        manifest_stable && self.graph.same_meta(&self.graph_after)
    }
}

/// 一次成对读取的产物:图与清单字节来自同一个安静窗口。
struct IndexPairRead {
    graph_bytes: Vec<u8>,
    /// 含内容 FNV-1a 戳。
    graph_stamp: DiskStamp,
    /// 清单不存在时为 `None`。
    manifest_bytes: Option<Vec<u8>>,
    /// 含内容 FNV-1a 戳;清单不存在时为 [`DiskStamp::default`]。
    manifest_stamp: DiskStamp,
}

/// 一次窗口读到的四份观测(清单、图、清单、图复核)。
struct WindowReads {
    manifest_before: Option<(Vec<u8>, DiskStamp)>,
    graph: (Vec<u8>, DiskStamp),
    manifest_after: Option<(Vec<u8>, DiskStamp)>,
    graph_after: DiskStamp,
}

/// 一次成对读取的结果(补上窗口是否真的合上)。
struct PairReadOutcome {
    pair: IndexPairRead,
    /// 窗口合上了:图与清单来自同一个安静窗口,可以当作一整对。
    sealed: bool,
}

/// 成对读取的插入点(测试用):让「窗口内被换提交」可确定性地复现。
///
/// 生产构建里没有任何探针注册,判定只是一次 `None` 检查。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PairReadStage {
    /// 窗口起点、读清单之前。
    BeforeManifest,
    /// 读完窗口起点清单、读图之前。
    BeforeGraph,
    /// 读完图、重读清单之前。
    AfterGraph,
    /// 读完窗口终点清单、合窗前。
    AfterManifest,
}

/// 成对读取探针(参数:窗口插入点)。测试注入,生产恒为 `None`。
pub(crate) type PairReadProbe = Arc<dyn Fn(PairReadStage) + Send + Sync>;

/// 在探针插入点跑一次回调(没有探针时什么都不做)。
fn run_pair_read_probe(probe: Option<&PairReadProbe>, stage: PairReadStage) {
    if let Some(probe) = probe {
        probe(stage);
    }
}

/// 换代装载的失败分类。
enum LoadFailure {
    /// 读取窗口内磁盘还在换提交:这一份已经过期,重来可能成功(不算磁盘损坏)。
    Unstable(String),
    /// 磁盘内容确定但不可用(损坏/schema 不符/半提交/root 不符):保留上一代并诚实报错。
    Fatal(String),
}

/// 装载 `flow-snapshots.json`;缺失/损坏都降级为 `None`,并返回诚实的提示。
fn load_flow_bundle(path: &Path) -> (Option<Arc<FlowSnapshotBundle>>, Option<String>) {
    let Ok(bytes) = fs::read(path) else {
        return (None, None);
    };
    match serde_json::from_slice::<FlowSnapshotBundle>(&bytes) {
        Ok(bundle) if !bundle.views.is_empty() => (Some(Arc::new(bundle)), None),
        Ok(_) => (None, Some(format!("{FLOW_SNAPSHOT_FILE} 为空,已忽略"))),
        Err(error) => (
            None,
            Some(format!("{FLOW_SNAPSHOT_FILE} 解析失败: {error}")),
        ),
    }
}

/// 单一不可变发布代:图、清单、未解析盲区、流程快照与磁盘戳同生共死。
///
/// 所有字段只在构造时写入,发布后不再修改;API 请求克隆一次 `Arc` 即可在整段处理里
/// 看到同一代数据,不可能出现「新图 + 旧清单」或「新图 + 旧流程快照」的撕裂读。
pub struct VizSnapshot {
    pub(crate) generation: u64,
    /// 已解析的图文件(含 `dropped` 盲区与 `unresolved` 输入)。
    pub(crate) graph_file: Arc<GraphFile>,
    pub(crate) graph: Arc<Graph>,
    pub(crate) manifest: Arc<IndexManifest>,
    /// 规范化工作区根;与 [`Bridge::root`] 恒等(换代时校验)。
    pub(crate) root: PathBuf,
    pub(crate) flow_snapshots: Option<Arc<FlowSnapshotBundle>>,
    pub(crate) stamps: SnapshotStamps,
    /// 本代装载时刻,用于 racy 窗口判定。
    pub(crate) loaded_at: SystemTime,
    /// 装载时 `manifest.json` 是否存在(空清单回退时状态要诚实)。
    pub(crate) manifest_present: bool,
    /// 启动时看到的图比清单新(可能撞上索引提交窗口):下一次 API 请求必须重试换代。
    pub(crate) pair_uncommitted: bool,
    /// `flow-snapshots.json` 损坏/为空时的原因;`None` = 没有快照文件或装载成功。
    pub(crate) flow_snapshot_error: Option<String>,
    /// 没有清单时使用空清单的提示。
    pub(crate) manifest_warning: Option<String>,
}

impl VizSnapshot {
    /// 单调递增的发布代号(每次成功换代 +1)。
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 规范工作区根。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 图文件(含 `dropped`/`unresolved`)。
    pub fn graph_file(&self) -> &GraphFile {
        &self.graph_file
    }

    /// 已封存的只读图。
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// 与图同代装载的索引清单。
    pub fn manifest(&self) -> &IndexManifest {
        &self.manifest
    }

    /// 链接阶段丢弃的引用(盲区真值),与图同代。
    pub fn dropped(&self) -> &[UnresolvedRef] {
        &self.graph_file.dropped
    }

    /// 可用的当代表流程快照包；旧 schema 只可反序列化，不能静默命中。
    pub fn flow_snapshot_bundle(&self) -> Option<&FlowSnapshotBundle> {
        self.flow_snapshots
            .as_deref()
            .filter(|bundle| bundle.is_current_schema())
    }

    /// 是否装载了可解析但版本过旧的流程快照。
    pub fn has_outdated_flow_snapshots(&self) -> bool {
        self.flow_snapshots
            .as_deref()
            .is_some_and(|bundle| !bundle.is_current_schema() && !bundle.views.is_empty())
    }

    /// 本代可用的预构快照数量。
    pub fn flow_snapshot_count(&self) -> usize {
        self.flow_snapshot_bundle()
            .map_or(0, |bundle| bundle.views.len())
    }

    /// 按规范入口 ID 取预构视图;快照包内的 `analysis_mode` 由调用方改写。
    pub fn flow_snapshot(&self, entry: &str) -> Option<BusinessFlowView> {
        self.flow_snapshot_bundle()
            .and_then(|bundle| bundle.views.get(entry).cloned())
    }

    /// 只替换流程快照(嵌入宿主经 [`Bridge::set_flow_snapshots`] 注入),图与清单原样复用。
    fn with_flow(&self, flow: Option<Arc<FlowSnapshotBundle>>, flow_stamp: DiskStamp) -> Self {
        Self {
            generation: self.generation.saturating_add(1),
            graph_file: Arc::clone(&self.graph_file),
            graph: Arc::clone(&self.graph),
            manifest: Arc::clone(&self.manifest),
            root: self.root.clone(),
            flow_snapshots: flow,
            stamps: SnapshotStamps {
                graph: self.stamps.graph.clone(),
                manifest: self.stamps.manifest.clone(),
                flow: flow_stamp,
            },
            loaded_at: SystemTime::now(),
            manifest_present: self.manifest_present,
            pair_uncommitted: self.pair_uncommitted,
            flow_snapshot_error: None,
            manifest_warning: self.manifest_warning.clone(),
        }
    }

    /// 内容一字节没变、只有磁盘戳变了:全部 `Arc` 复用,只刷新记录戳并增代。
    ///
    /// 磁盘被原样重写(恢复上一代产物)时必须走这里:否则记录戳永远对不上磁盘,
    /// 每次请求都要重读整图,退化成「永久重载」。
    fn refreshed(&self, stamps: SnapshotStamps) -> Self {
        Self {
            generation: self.generation.saturating_add(1),
            graph_file: Arc::clone(&self.graph_file),
            graph: Arc::clone(&self.graph),
            manifest: Arc::clone(&self.manifest),
            root: self.root.clone(),
            flow_snapshots: self.flow_snapshots.clone(),
            stamps,
            loaded_at: SystemTime::now(),
            manifest_present: self.manifest_present,
            pair_uncommitted: false,
            flow_snapshot_error: self.flow_snapshot_error.clone(),
            manifest_warning: self.manifest_warning.clone(),
        }
    }
}

/// 最近一次热重载失败:同一磁盘戳的重试退避与 `/api/status` 的诚实状态。
#[derive(Debug)]
struct ReloadFailure {
    message: String,
    stamps: SnapshotStamps,
    /// 登记失败时仍在服务的发布代号。
    ///
    /// `/api/status` 只在它与响应快照同代时报告错误:响应里的图数据、`generation`
    /// 与 `hot_reload` 状态必须同源,不能出现「上一代的错误 + 这一代的代号」。
    generation: u64,
    at: Instant,
}

/// 热重载失败登记(与快照分锁,避免状态写影响读路径)。
#[derive(Debug, Default)]
pub(crate) struct ReloadState {
    failure: Option<ReloadFailure>,
}

/// `/api/status` 用的失败视图(读锁内克隆,不在锁内读盘)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReloadFailureView {
    /// 失败属于哪一代。
    pub(crate) generation: u64,
    pub(crate) message: String,
    pub(crate) age_ms: u64,
}

/// 退避判定需要的失败指纹:读锁内只克隆它,清单内容哈希在锁外算。
#[derive(Debug, Clone)]
struct FailureFingerprint {
    stamps: SnapshotStamps,
    at: Instant,
}

/// Bridge 启动或运行错误。
#[derive(Debug, Error)]
pub enum BridgeError {
    /// 图、清单或源码 I/O。
    #[error(transparent)]
    Core(#[from] KartaError),
    /// 工作区与静态资源 I/O。
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// 索引产物装载失败(graph.json/manifest.json 缺失、损坏或启动读取窗口不稳定)。
    #[error("{0}")]
    Index(String),
    /// HTTP 服务错误。
    #[error("HTTP 服务失败: {0}")]
    Http(String),
}

/// 已加载的只读工作区。
pub struct Bridge {
    /// `graph.json` 的规范路径;`None` = [`Bridge::from_parts`] 的静态嵌入,不热重载。
    pub(crate) graph_path: Option<PathBuf>,
    /// `flow-snapshots.json` 路径(与图同目录)。
    pub(crate) flow_path: PathBuf,
    /// 规范工作区根,打开后不可变。
    pub(crate) root: PathBuf,
    pub(crate) static_dir: Option<PathBuf>,
    /// 显式 `--allow-write` 才允许修改根目录 karta.arch.toml。
    pub(crate) allow_write: bool,
    /// 写回串行化：把 If-Match 校验、原子替换与内存配置更新放进同一临界区，
    /// 同一份 `If-Match` 的并发写回只有一个能成功，其余必须收到 412。
    pub(crate) arch_write: Mutex<()>,
    /// 与磁盘原文 SHA-256 绑定的配置缓存；读取侧发现外部改动会立即重建。
    pub(crate) arch_spec: RwLock<Option<CachedArchSpec>>,
    /// 领域引擎增量缓存：与 WASM `VizEngine` 共用同一实现。`/api/view/domains` 与
    /// `/api/view/alignment` 首次建立中间事实，后续同口径不同 `scope` 下钻直接复用投影。
    pub(crate) domain_cache: Mutex<Option<IncrementalDomainCache>>,
    /// 可选的 CFG 降级器注册表；宿主不注入时为 `None`，业务流走纯摘要降级。
    pub(crate) cfg_extractors: Option<Arc<CfgExtractorRegistry>>,
    /// 按 `(源码内容戳, fn_id)` 复用的有界 CFG 片段缓存;内容戳键保证跨代安全。
    pub(crate) cfg_cache: LazyCfgCache,
    /// 全 API 共用的安全源码读取器(路径逃逸/大小上限都收敛在这里)。
    pub(crate) source_reader: WorkspaceSourceReader,
    /// 单一发布口:一次读锁克隆即锁定整代图数据。
    pub(crate) snapshot: RwLock<Arc<VizSnapshot>>,
    /// 换代串行化,避免并发请求重复读盘解析同一代产物。
    pub(crate) reload_lock: Mutex<()>,
    /// 最近一次换代失败(与快照分离,读路径不受影响)。
    pub(crate) reload_state: RwLock<ReloadState>,
    /// 测试用成对读取探针:在窗口的固定插入点注入一次动作(生产构建不存在)。
    #[cfg(test)]
    pub(crate) pair_read_probe: Mutex<Option<PairReadProbe>>,
}

/// [`Bridge::assemble`] 的首代装载输入(图、清单、路径与磁盘戳上下文)。
struct AssembleInputs {
    graph_file: GraphFile,
    manifest: IndexManifest,
    static_dir: Option<PathBuf>,
    root: PathBuf,
    /// 磁盘图路径；`None` = `from_parts` 静态嵌入。
    graph_path: Option<PathBuf>,
    flow_path: PathBuf,
    manifest_present: bool,
    manifest_warning: Option<String>,
    /// 图与清单的磁盘戳:启动时来自成对读取(与被解析的字节一一对应),
    /// `from_parts` 静态嵌入时为默认值。
    graph_stamp: DiskStamp,
    manifest_stamp: DiskStamp,
    /// 启动读取窗口没能合上:首代只能显式标未提交,由下一次请求按热重载纠正。
    startup_unstable: bool,
}

impl Bridge {
    /// 每次读取都按磁盘原文 SHA-256 校验内存缓存，外部修改立即失效。
    pub(crate) fn current_spec(&self) -> Result<Option<ArchSpec>, ApiError> {
        let Some(path) = find_arch_spec(&self.root) else {
            self.clear_spec()?;
            return Ok(None);
        };
        let text =
            fs::read_to_string(&path).map_err(|error| ApiError::new(400, error.to_string()))?;
        let sha256 = sha256_hex(text.as_bytes());
        if let Some(spec) = self.cached_spec(&sha256)? {
            return Ok(Some(spec));
        }
        let spec = parse_arch_spec(&text).map_err(|error| ApiError::new(400, error.to_string()))?;
        self.store_spec(&sha256, spec.clone())?;
        Ok(Some(spec))
    }

    /// 命中缓存的前提是磁盘原文 SHA-256 完全一致，因此外部改动不会被旧配置掩盖。
    fn cached_spec(&self, sha256: &str) -> Result<Option<ArchSpec>, ApiError> {
        let slot = self
            .arch_spec
            .read()
            .map_err(|_| ApiError::new(500, "架构配置读写锁已中毒"))?;
        Ok(slot
            .as_ref()
            .filter(|cached| cached.sha256 == sha256)
            .map(|cached| cached.spec.clone()))
    }

    pub(crate) fn store_spec(&self, sha256: &str, spec: ArchSpec) -> Result<(), ApiError> {
        self.arch_spec
            .write()
            .map(|mut slot| {
                *slot = Some(CachedArchSpec {
                    sha256: sha256.to_string(),
                    spec,
                });
            })
            .map_err(|_| ApiError::new(500, "架构配置读写锁已中毒"))
    }

    fn clear_spec(&self) -> Result<(), ApiError> {
        self.arch_spec
            .write()
            .map(|mut slot| *slot = None)
            .map_err(|_| ApiError::new(500, "架构配置读写锁已中毒"))
    }

    /// 从图文件打开 Bridge；缺清单时使用空清单，不让旧图无法浏览。
    ///
    /// 启动装载与热重载共用同一把 seqlock([`read_pair_windows`]):先在窗口起点读一次
    /// `manifest.json`、再读 `graph.json`、最后重读 `manifest.json` 并复核图未再变。
    /// 合窗时首代的图与清单必然同代;窗口一直合不上时**不**假装已提交,而是把首代标成
    /// `pair_uncommitted`,由下一次 API 请求按热重载路径重新校验并纠正。
    ///
    /// 这里记录 `graph.json` 的规范路径,后续每个 API 入口都据此惰性热重载。
    pub fn open(graph_path: &Path, dev_ui: Option<PathBuf>) -> Result<Self, BridgeError> {
        Self::open_with_reader(graph_path, dev_ui, None)
    }

    /// 启动装载的实现(测试注入成对读取探针,生产构建恒为 `None`)。
    fn open_with_reader(
        graph_path: &Path,
        dev_ui: Option<PathBuf>,
        probe: Option<&PairReadProbe>,
    ) -> Result<Self, BridgeError> {
        let graph_path = fs::canonicalize(graph_path).unwrap_or_else(|_| graph_path.to_path_buf());
        let manifest_path = graph_path.with_file_name(MANIFEST_FILE);
        // 成对读盘:窗口合不上就重读;始终合不上时保留最后一次读到的整对但标未提交。
        let outcome = read_pair_windows(&graph_path, &manifest_path, probe)
            .map_err(load_failure_to_bridge_error)?;
        let pair = outcome.pair;
        // 图只能从**这一轮成对读到的字节**解析:否则记录的磁盘戳与真正入库的字节不是同一次提交。
        let graph_file = parse_graph_file(&pair.graph_bytes)?;
        let inferred_root = graph_path
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let root = if graph_file.root.is_empty() {
            inferred_root
        } else {
            PathBuf::from(&graph_file.root)
        };
        let root = fs::canonicalize(root)?;
        let (manifest, manifest_present, manifest_warning) = match pair.manifest_bytes.as_deref() {
            Some(bytes) => match parse_manifest_bytes(bytes) {
                Ok(manifest) => (manifest, true, None),
                Err(error) => (
                    IndexManifest::new(&root, "unknown"),
                    true,
                    Some(format!(
                        "{MANIFEST_FILE} 解析失败({error});已降级为空清单,下一次成功热重载会校正"
                    )),
                ),
            },
            None => (
                IndexManifest::new(&root, "unknown"),
                false,
                Some(format!(
                    "{MANIFEST_FILE} 不存在;使用空清单,统计与新鲜度不可用"
                )),
            ),
        };
        let static_dir = dev_ui.or_else(|| {
            let dist = root.join("web/dist");
            dist.is_dir().then_some(dist)
        });
        let flow_path = graph_path.with_file_name(FLOW_SNAPSHOT_FILE);
        Self::assemble(AssembleInputs {
            graph_file,
            manifest,
            static_dir,
            root,
            graph_path: Some(graph_path),
            flow_path,
            manifest_present,
            manifest_warning,
            graph_stamp: pair.graph_stamp,
            manifest_stamp: pair.manifest_stamp,
            startup_unstable: !outcome.sealed,
        })
    }

    /// 测试用:用指定探针打开 Bridge(只在启动的成对读取里插入动作)。
    #[cfg(test)]
    pub(crate) fn open_with_probe(
        graph_path: &Path,
        dev_ui: Option<PathBuf>,
        probe: Option<PairReadProbe>,
    ) -> Result<Self, BridgeError> {
        Self::open_with_reader(graph_path, dev_ui, probe.as_ref())
    }

    /// 从已有产物构造（嵌入与测试使用）。
    ///
    /// 没有磁盘图路径,因此不参与热重载;流程快照仍按 `<root>/.karta/flow-snapshots.json`
    /// 装载一次(与旧行为一致)。
    pub fn from_parts(
        graph_file: GraphFile,
        manifest: IndexManifest,
        static_dir: Option<PathBuf>,
    ) -> Result<Self, BridgeError> {
        let root = fs::canonicalize(&graph_file.root)?;
        let flow_path = root.join(".karta").join(FLOW_SNAPSHOT_FILE);
        Self::assemble(AssembleInputs {
            graph_file,
            manifest,
            static_dir,
            root,
            graph_path: None,
            flow_path,
            manifest_present: false,
            manifest_warning: None,
            graph_stamp: DiskStamp::default(),
            manifest_stamp: DiskStamp::default(),
            startup_unstable: false,
        })
    }

    /// 组装首代快照与运行时配置(图/清单/流程快照同批装载)。
    fn assemble(inputs: AssembleInputs) -> Result<Self, BridgeError> {
        let AssembleInputs {
            mut graph_file,
            manifest,
            static_dir,
            root,
            graph_path,
            flow_path,
            manifest_present,
            manifest_warning,
            graph_stamp,
            manifest_stamp,
            startup_unstable,
        } = inputs;
        let graph = graph_file.to_graph()?;
        graph_file.root = display_path(&root);
        let static_dir = static_dir
            .map(fs::canonicalize)
            .transpose()?
            .filter(|path| path.is_dir());
        let arch_spec = find_arch_spec(&root).and_then(|path| {
            let text = fs::read_to_string(&path).ok()?;
            let sha256 = sha256_hex(text.as_bytes());
            let spec = parse_arch_spec(&text).ok()?;
            Some(CachedArchSpec { sha256, spec })
        });
        let source_reader = WorkspaceSourceReader::with_defaults(&root);
        // 启动窗口没合上 = 首代的图与清单可能不是同一次提交:必须显式按「未提交」处理,
        // 让第一次请求走热重载路径重新成对校验(旧行为只按 mtime 判,会漏掉撕裂对)。
        let pair_uncommitted = startup_unstable
            || (manifest_present && graph_is_newer_than_manifest(&graph_stamp, &manifest_stamp));
        let mut manifest_warning = manifest_warning;
        if pair_uncommitted {
            manifest_warning = Some(if startup_unstable {
                format!(
                    "启动读取窗口内 graph.json/{MANIFEST_FILE} 被换过提交;已按未提交处理,下一次 API 请求会重新校验并纠正"
                )
            } else {
                format!(
                    "{MANIFEST_FILE} 比 graph.json 旧;启动时装载的清单可能属于上一轮索引,下一次成功热重载会校正"
                )
            });
        }
        let flow_stamp = DiskStamp::stat(&flow_path).with_hash(&flow_path);
        let (flow_snapshots, flow_snapshot_error) = load_flow_bundle(&flow_path);
        let snapshot = VizSnapshot {
            generation: 1,
            graph_file: Arc::new(graph_file),
            graph: Arc::new(graph),
            manifest: Arc::new(manifest),
            root: root.clone(),
            flow_snapshots,
            stamps: SnapshotStamps {
                graph: graph_stamp,
                manifest: manifest_stamp,
                flow: flow_stamp,
            },
            loaded_at: SystemTime::now(),
            manifest_present,
            pair_uncommitted,
            flow_snapshot_error,
            manifest_warning,
        };
        Ok(Self {
            graph_path,
            flow_path,
            root,
            static_dir,
            allow_write: false,
            arch_write: Mutex::new(()),
            arch_spec: RwLock::new(arch_spec),
            domain_cache: Mutex::new(None),
            cfg_extractors: None,
            cfg_cache: LazyCfgCache::default(),
            source_reader,
            snapshot: RwLock::new(Arc::new(snapshot)),
            reload_lock: Mutex::new(()),
            reload_state: RwLock::new(ReloadState::default()),
            #[cfg(test)]
            pair_read_probe: Mutex::new(None),
        })
    }

    /// 注入全语言 CFG 降级器；注入后业务流可在有源码时返回 `full_icfg`。
    pub fn with_cfg_extractors(mut self, registry: Arc<CfgExtractorRegistry>) -> Self {
        self.cfg_extractors = Some(registry);
        self
    }

    /// 显式开启局部架构配置写回；默认 false。
    pub fn with_allow_write(mut self, allow: bool) -> Self {
        self.allow_write = allow;
        self
    }

    /// 工作区规范根路径。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 记录的 `graph.json` 路径;`None` 表示静态嵌入(不热重载)。
    pub fn graph_path(&self) -> Option<&Path> {
        self.graph_path.as_deref()
    }

    /// 当前发布代号。
    pub fn generation(&self) -> u64 {
        self.snapshot().generation
    }

    /// 只测试用：最近一次领域缓存命中路径（`Full` = 重建，`Incremental` = 复用/局部更新）。
    #[cfg(test)]
    pub(crate) fn domain_cache_mode(&self) -> Option<karta_view::RecomputeMode> {
        self.domain_cache
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|cache| cache.mode()))
    }

    /// 当前发布代(单次读锁克隆;调用方应只读这一份)。
    pub(crate) fn snapshot(&self) -> Arc<VizSnapshot> {
        match self.snapshot.read() {
            Ok(guard) => Arc::clone(&guard),
            Err(poisoned) => Arc::clone(&poisoned.into_inner()),
        }
    }

    /// 发布一代新快照。
    ///
    /// 写锁 poison 与读锁同策略:恢复内部值继续发布,而不是静默丢弃这次换代
    /// (静默丢弃会让磁盘上的新代永远装不进来,状态还停在 `ready`)。
    fn publish_snapshot(&self, next: Arc<VizSnapshot>) {
        let mut guard = match self.snapshot.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = next;
    }

    /// 换代串行锁:poison 说明上一个持有者 panic 过;换代的可变状态都在
    /// `snapshot`/`reload_state` 两把锁里各自保证一致,直接继续即可,不能让后续
    /// 请求永久失败。
    fn lock_reload(&self) -> MutexGuard<'_, ()> {
        match self.reload_lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 失败登记读锁(poison 恢复,与发布侧同策略)。
    fn reload_state_read(&self) -> RwLockReadGuard<'_, ReloadState> {
        match self.reload_state.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 失败登记写锁(poison 恢复)。
    fn reload_state_write(&self) -> RwLockWriteGuard<'_, ReloadState> {
        match self.reload_state.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// API 入口的惰性热重载:先按磁盘戳判断,必要时装载并一次发布新一代。
    ///
    /// 磁盘戳未变时只多三次 `metadata`(racy 窗口内再加两次内容读),不解析任何产物;
    /// 换代失败保留上一代,状态由 [`Bridge::reload_failure`] 诚实暴露。
    pub(crate) fn current_snapshot(&self) -> Arc<VizSnapshot> {
        let snapshot = self.snapshot();
        let Some(graph_path) = self.graph_path.as_deref() else {
            return snapshot;
        };
        if !snapshot.pair_uncommitted && self.change_kind(&snapshot, graph_path).is_none() {
            // 磁盘回到已发布代:上一次失败已经被磁盘恢复本身驳回,不能让它把状态
            // 永久钉在 `error`。只清本代登记的失败:别的代登记的失败仍然成立
            // (响应 `/api/status` 也只会报告与本代同代的失败)。
            self.clear_reload_failure_for(snapshot.generation);
            return snapshot;
        }
        self.reload(snapshot, graph_path)
    }

    /// 已装载且可命中的当前 schema 预构快照数量。
    pub fn flow_snapshot_count(&self) -> usize {
        self.snapshot().flow_snapshot_count()
    }

    /// 是否装载了可解析但版本过旧、不会被默认请求命中的流程快照。
    pub fn has_outdated_flow_snapshots(&self) -> bool {
        self.snapshot().has_outdated_flow_snapshots()
    }

    /// 按规范入口 ID 取预构视图(快照包内的原始 `analysis_mode` 由调用方改写)。
    pub fn flow_snapshot(&self, entry: &str) -> Option<BusinessFlowView> {
        self.snapshot().flow_snapshot(entry)
    }

    /// 替换内存里的快照包(嵌入宿主与测试用;传 `None` 清空)。
    ///
    /// 图与清单仍复用当前代(`Arc` 不变),只增代发布一次;流程快照磁盘戳同步刷新,
    /// 不会因为内联注入而在下一次请求里被误判成一次热重载。
    pub fn set_flow_snapshots(&self, bundle: Option<FlowSnapshotBundle>) {
        // 与热重载共用换代锁:并发注入时不会把刚发布的新一代图/清单覆盖回旧代。
        let _guard = self.lock_reload();
        let current = self.snapshot();
        let flow_stamp = DiskStamp::stat(&self.flow_path).with_hash(&self.flow_path);
        let next = Arc::new(current.with_flow(bundle.map(Arc::new), flow_stamp));
        self.publish_snapshot(next);
        self.cfg_cache.clear();
    }

    /// 最近一次换代失败(与代次绑定);`None` = 没登记失败。
    ///
    /// 调用方必须用 [`ReloadFailureView::generation`] 与响应快照的代号比对后再报告,
    /// 这样 `hot_reload` 状态与响应里的图数据同源。
    pub(crate) fn reload_failure(&self) -> Option<ReloadFailureView> {
        let state = self.reload_state_read();
        let failure = state.failure.as_ref()?;
        Some(ReloadFailureView {
            generation: failure.generation,
            message: failure.message.clone(),
            age_ms: failure.at.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        })
    }

    /// 清掉失败登记:成功发布新一代之后调用(新代与旧代的失败无关)。
    fn clear_reload_failure(&self) {
        let mut state = self.reload_state_write();
        state.failure = None;
    }

    /// 只清掉**属于这一代**的失败登记。
    ///
    /// 「磁盘已回到已发布代」的快路径只能清本代登记的失败:并发换代后另一代登记的失败
    /// 仍然成立,顺手抹掉会让 `/api/status` 从此漏报真正的换代错误。
    fn clear_reload_failure_for(&self, generation: u64) {
        let recorded = self
            .reload_state_read()
            .failure
            .as_ref()
            .map(|f| f.generation);
        if recorded != Some(generation) {
            return;
        }
        let mut state = self.reload_state_write();
        // 复查:拿到写锁前登记可能已经换成别的代(锁外判定 + 锁内复查的顺序不变式)。
        if state.failure.as_ref().map(|failure| failure.generation) == Some(generation) {
            state.failure = None;
        }
    }

    /// 登记一次换代失败(带当前磁盘指纹,供同一指纹的退避使用)。
    fn record_reload_failure(&self, failure: ReloadFailure) {
        let mut state = self.reload_state_write();
        state.failure = Some(failure);
    }

    /// 退避判定需要的失败指纹:读锁内只克隆,不读盘。
    fn failure_fingerprint(&self) -> Option<FailureFingerprint> {
        let state = self.reload_state_read();
        let failure = state.failure.as_ref()?;
        Some(FailureFingerprint {
            stamps: failure.stamps.clone(),
            at: failure.at,
        })
    }

    /// 图/清单/流程快照中谁变了:图与清单「成对变化」才是可发布的提交。
    fn change_kind(&self, snapshot: &VizSnapshot, graph_path: &Path) -> Option<ChangeKind> {
        let manifest_path = graph_path.with_file_name(MANIFEST_FILE);
        let graph_now = DiskStamp::stat(graph_path);
        let manifest_now = DiskStamp::stat(&manifest_path);
        let flow_now = DiskStamp::stat(&self.flow_path);
        let graph_changed = stamp_touched(
            &snapshot.stamps.graph,
            &graph_now,
            graph_path,
            snapshot.loaded_at,
        );
        let manifest_changed = stamp_touched(
            &snapshot.stamps.manifest,
            &manifest_now,
            &manifest_path,
            snapshot.loaded_at,
        );
        let flow_changed = stamp_touched(
            &snapshot.stamps.flow,
            &flow_now,
            &self.flow_path,
            snapshot.loaded_at,
        );
        match (graph_changed, manifest_changed, flow_changed) {
            (false, false, false) => None,
            (false, false, true) => Some(ChangeKind::FlowOnly),
            (true, true, _) => Some(ChangeKind::Pair),
            (true, false, _) => Some(ChangeKind::GraphOnly),
            (false, true, _) => Some(ChangeKind::ManifestOnly),
        }
    }

    /// 同一磁盘指纹刚失败过:在退避窗口内不再重读重解析。
    ///
    /// 判定分两步:**先比 metadata**(图/清单/流程快照的存在性 + 长度 + mtime),不同就是
    /// 新产物或新提交,立刻尝试;**再复核提交标记的内容**(只有 `manifest.json`)。
    ///
    /// 内容复核只做清单、不做图,是这里的关键:
    /// - `manifest.json` 是索引提交标记,它的内容变化足以说明磁盘上有一次新提交,所以
    ///   「同一 mtime 滴答、同一长度内补齐的新对」必须被立即识别,不能继续退避;
    /// - 图与流程快照的字节**不是**提交判据:清单没变就说明这一对新产物还没提交完成,
    ///   此时整份读 `graph.json` 算哈希换不来任何可发布的新代,只会让退避窗内的**每个**
    ///   请求都多付一次与图体积成正比的读盘 + 哈希(损坏的大图能把延迟拖到秒级)。
    ///
    /// 读锁只克隆失败指纹,清单内容哈希在**锁外**算:退避判定不能拖住其它读/写
    /// `reload_state` 的请求。
    pub(crate) fn in_reload_backoff(&self, graph_path: &Path) -> bool {
        let Some(failure) = self.failure_fingerprint() else {
            return false;
        };
        if failure.at.elapsed() >= RELOAD_RETRY_BACKOFF {
            return false;
        }
        let manifest_path = graph_path.with_file_name(MANIFEST_FILE);
        // metadata 不同 = 新提交(或产物被删/换),立刻尝试;相同才值得复核清单内容。
        let current = stat_stamps(graph_path, &manifest_path, &self.flow_path);
        if !failure.stamps.same_meta(&current) {
            return false;
        }
        let manifest_now = current.manifest.clone().with_hash(&manifest_path);
        same_failure_marker(&failure.stamps.manifest, &manifest_now)
    }

    /// 串行换代:等锁后双检,成功则一次发布,失败保留上一代并登记诚实错误。
    fn reload(&self, current: Arc<VizSnapshot>, graph_path: &Path) -> Arc<VizSnapshot> {
        // 快路径:同一磁盘指纹刚失败过,等锁前就先退避,别让每个请求都挤进换代锁。
        if self.in_reload_backoff(graph_path) {
            return current;
        }
        let _guard = self.lock_reload();
        // 双检 1:等锁期间别的请求可能已经发布新一代。
        let latest = self.snapshot();
        if !latest.pair_uncommitted && self.change_kind(&latest, graph_path).is_none() {
            // 磁盘已经回到当前代:上一次失败不再成立(只清本代登记的失败)。
            self.clear_reload_failure_for(latest.generation);
            return latest;
        }
        // 双检 2:等锁期间另一个请求可能刚登记了同一磁盘指纹的失败,必须复查退避,
        // 否则并发请求会在退避窗口里反复读盘解析同一份损坏产物。
        if self.in_reload_backoff(graph_path) {
            return latest;
        }
        match self.load_generation(&latest, graph_path) {
            Ok(Some(next)) => {
                let next = Arc::new(next);
                self.publish_snapshot(Arc::clone(&next));
                // 换代即清理 CFG 片段缓存:虽然键里含源码内容戳,清空仍能让旧代图内摘要
                // 立即退休,避免跨代累积。
                self.cfg_cache.clear();
                self.clear_reload_failure();
                next
            }
            // 磁盘内容与已发布代一致(把上一代产物原样重写回来):不是错误。
            Ok(None) => {
                self.clear_reload_failure();
                latest
            }
            Err(message) => {
                let manifest_path = graph_path.with_file_name(MANIFEST_FILE);
                self.record_reload_failure(ReloadFailure {
                    message,
                    // 指纹只带清单内容:退避复核绝不整图读盘(见 `in_reload_backoff`)。
                    stamps: stat_stamps_with_manifest_hash(
                        graph_path,
                        &manifest_path,
                        &self.flow_path,
                    ),
                    // 失败时继续服务的是 `latest`;状态与这一代绑定,`/api/status` 才能
                    // 保证 `generation` 与 `hot_reload` 同源。
                    generation: latest.generation,
                    at: Instant::now(),
                });
                latest
            }
        }
    }

    /// 装载一代新产物:成对读盘 + 解析 + 最终成对复核,全部通过才返回新代。
    ///
    /// 任何一步失败都返回错误(调用方保留上一代),绝不返回半新半旧的数据。
    fn load_generation(
        &self,
        old: &VizSnapshot,
        graph_path: &Path,
    ) -> Result<Option<VizSnapshot>, String> {
        let manifest_path = graph_path.with_file_name(MANIFEST_FILE);
        for attempt in 0..LOAD_ATTEMPTS {
            let last_attempt = attempt + 1 == LOAD_ATTEMPTS;
            match self.load_generation_attempt(old, graph_path, &manifest_path) {
                Ok(next) => return Ok(next),
                Err(LoadFailure::Fatal(message)) => return Err(message),
                // 解析期间磁盘又换了提交:这一份已经过期,整轮重来而不是发布撕裂/过期对。
                Err(LoadFailure::Unstable(message)) => {
                    if last_attempt {
                        return Err(format!(
                            "{message};已复核重试 {LOAD_ATTEMPTS} 次,保留上一代快照"
                        ));
                    }
                }
            }
        }
        // `LOAD_ATTEMPTS` 是正数:最后一次循环一定会返回,这里只为让函数保持完整。
        Err(format!(
            "graph.json/{MANIFEST_FILE} 成对复核未通过;保留上一代快照"
        ))
    }

    /// 单轮装载:先成对读盘(seqlock),再按内容戳判定提交形态,最后解析并用
    /// `verify_pair_after_parse` 复核解析期间没有再换提交。
    fn load_generation_attempt(
        &self,
        old: &VizSnapshot,
        graph_path: &Path,
        manifest_path: &Path,
    ) -> Result<Option<VizSnapshot>, LoadFailure> {
        let pair = self.read_index_pair(graph_path, manifest_path)?;
        let flow_stamp = DiskStamp::stat(&self.flow_path).with_hash(&self.flow_path);
        let graph_changed = stamp_content_changed(&old.stamps.graph, &pair.graph_stamp);
        let manifest_changed = stamp_content_changed(&old.stamps.manifest, &pair.manifest_stamp);
        let flow_changed = stamp_content_changed(&old.stamps.flow, &flow_stamp);

        if !graph_changed && !manifest_changed && !flow_changed {
            // 启动时撞上提交窗口且磁盘一直没变:按错误退避,避免每个请求都重解析整张图。
            if old.pair_uncommitted
                && pair.manifest_stamp.exists
                && graph_is_newer_than_manifest(&pair.graph_stamp, &pair.manifest_stamp)
            {
                return Err(LoadFailure::Fatal(format!(
                    "启动时 graph.json 比 {MANIFEST_FILE} 新(索引未提交完成);保留可读的上一代,等待清单落盘"
                )));
            }
            let stamps = SnapshotStamps {
                graph: pair.graph_stamp,
                manifest: pair.manifest_stamp,
                flow: flow_stamp,
            };
            if !old.pair_uncommitted && stamps == old.stamps {
                return Ok(None);
            }
            // 磁盘戳变了(例如把上一代产物原样重写回去),或者启动时读到的那一对本来
            // 就没能合窗:复用全部 `Arc` 换成**已验证**的一代(顺带清掉未提交标记),
            // 否则每个请求都会因为「未提交」或戳不同再重读一遍整图。
            return Ok(Some(old.refreshed(stamps)));
        }

        // 索引是「先 graph.json 后 manifest.json」两次原子替换;清单存在过又消失 =
        // 替换窗口(或被外部删除)。保上一代并诚实报告,不拿空清单冒充统计。
        if !pair.manifest_stamp.exists && old.stamps.manifest.exists {
            return Err(LoadFailure::Fatal(format!(
                "{MANIFEST_FILE} 暂时不存在(可能正在被原子替换);保留上一代快照"
            )));
        }

        // ---- 图:只有字节真的换代才解析;否则整份复用旧 `Arc` ----
        let (graph_file, graph) = if graph_changed {
            let mut graph_file: GraphFile = serde_json::from_slice(&pair.graph_bytes)
                .map_err(|error| LoadFailure::Fatal(format!("解析 graph.json 失败: {error}")))?;
            let graph = graph_file
                .to_graph()
                .map_err(|error| LoadFailure::Fatal(format!("graph.json 无法构建图: {error}")))?;
            self.check_product_root("graph.json", &graph_file.root)?;
            graph_file.root = display_path(&self.root);
            (Arc::new(graph_file), Arc::new(graph))
        } else {
            (Arc::clone(&old.graph_file), Arc::clone(&old.graph))
        };

        // ---- 提交校验:图变了但清单没变 = 索引尚未提交 ----
        //
        // 例外:上一代是启动时**没能合窗**的那一对,它的记录戳本来就不可信(图可能是更早
        // 一次提交的字节),此时以 mtime 写序校验为准,由下面的 `graph_is_newer_than_manifest`
        // 决定能不能发布;这样第一次请求就能把撕裂的启动代纠正成真正的整对。
        if !old.pair_uncommitted && graph_changed && !manifest_changed && old.stamps.manifest.exists
        {
            return Err(LoadFailure::Fatal(format!(
                "graph.json 已更新但 {MANIFEST_FILE} 未更新(索引可能尚未提交);保留上一代快照"
            )));
        }
        // `manifest.json` 是提交标记:所有 Karta 写入方都先写 graph.json、后写 manifest.json。
        // 图比清单新 = 只提交了一半(或写序相反),继续服务上一代整对产物。
        //
        // 反过来「只有清单变了、图字节没变」是**合法提交**:同一次编辑可能只改了注释/
        // 函数体,图内容与上一代逐字节相同,只有清单落盘;此时复用旧图发布新清单。
        if pair.manifest_stamp.exists
            && graph_is_newer_than_manifest(&pair.graph_stamp, &pair.manifest_stamp)
        {
            return Err(LoadFailure::Fatal(format!(
                "graph.json 比 {MANIFEST_FILE} 新(索引可能只提交了一半);保留上一代快照"
            )));
        }

        // ---- 清单:与图同代装载;文件存在但解析失败 = 失败,不静默换成空清单 ----
        let (manifest, manifest_warning) = if manifest_changed {
            match pair.manifest_bytes.as_deref() {
                Some(bytes) => {
                    let manifest: IndexManifest =
                        serde_json::from_slice(bytes).map_err(|error| {
                            LoadFailure::Fatal(format!("解析 manifest.json 失败: {error}"))
                        })?;
                    let expected = karta_index::manifest::MANIFEST_SCHEMA_VERSION;
                    if manifest.schema != expected {
                        return Err(LoadFailure::Fatal(format!(
                            "manifest schema {} 与本版本 {expected} 不一致;保留上一代快照",
                            manifest.schema
                        )));
                    }
                    self.check_product_root("manifest.json", &manifest.root)?;
                    (Arc::new(manifest), None)
                }
                None => (
                    Arc::new(IndexManifest::new(&self.root, "unknown")),
                    Some(format!(
                        "{MANIFEST_FILE} 不存在;使用空清单,统计与新鲜度不可用"
                    )),
                ),
            }
        } else {
            (Arc::clone(&old.manifest), old.manifest_warning.clone())
        };

        // ---- 流程快照随代重载;损坏只降级为 None,不阻断图/清单发布 ----
        let (flow_snapshots, flow_snapshot_error) = if flow_changed {
            load_flow_bundle(&self.flow_path)
        } else {
            (old.flow_snapshots.clone(), old.flow_snapshot_error.clone())
        };

        // ---- 解析完成后的最终成对复核:期间又被提交就不能发布这一份 ----
        self.verify_pair_after_parse(graph_path, manifest_path, &pair)?;

        let manifest_present = pair.manifest_stamp.exists;
        Ok(Some(VizSnapshot {
            generation: old.generation.saturating_add(1),
            graph_file,
            graph,
            manifest,
            root: self.root.clone(),
            flow_snapshots,
            // 记录**这一轮读到的**磁盘戳:内容没变的产物也刷新 metadata,否则下一次
            // 请求会因为戳不同再走一遍读盘。
            stamps: SnapshotStamps {
                graph: pair.graph_stamp,
                manifest: pair.manifest_stamp,
                flow: flow_stamp,
            },
            loaded_at: SystemTime::now(),
            manifest_present,
            pair_uncommitted: false,
            flow_snapshot_error,
            manifest_warning,
        }))
    }

    /// 成对读盘(seqlock):只有窗口真的合上才返回,供热重载使用。
    ///
    /// 合不上就整段重读(有界):绝不把「图读了 B、清单读了 C」的撕裂对交给解析器。
    fn read_index_pair(
        &self,
        graph_path: &Path,
        manifest_path: &Path,
    ) -> Result<IndexPairRead, LoadFailure> {
        read_sealed_pair(graph_path, manifest_path, self.probe_handle())
    }

    /// 测试探针句柄(生产构建编译期恒为 `None`)。
    #[cfg(test)]
    fn probe_handle(&self) -> Option<PairReadProbe> {
        let guard = match self.pair_read_probe.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.clone()
    }

    #[cfg(not(test))]
    fn probe_handle(&self) -> Option<PairReadProbe> {
        None
    }

    /// 解析完成后的最终成对复核:解析期间磁盘若又被提交,这一份已经过期,不能发布。
    ///
    /// 清单(提交标记)用内容戳比,图用 metadata 比:图已经整份读过一次,这里再整份读
    /// 一遍只为算哈希不值得;成对性的强保证来自读取窗口两端清单逐字节相同。
    fn verify_pair_after_parse(
        &self,
        graph_path: &Path,
        manifest_path: &Path,
        pair: &IndexPairRead,
    ) -> Result<(), LoadFailure> {
        if !pair.graph_stamp.same_meta(&DiskStamp::stat(graph_path)) {
            return Err(LoadFailure::Unstable(
                "graph.json 在解析期间被改写".to_string(),
            ));
        }
        let manifest_now = read_stable_optional(manifest_path, MANIFEST_FILE)?;
        let unchanged = match (&pair.manifest_bytes, &manifest_now) {
            (Some(_), Some((_, stamp))) => {
                stamp.exists
                    && pair.manifest_stamp.hash.is_some()
                    && stamp.hash == pair.manifest_stamp.hash
            }
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            return Err(LoadFailure::Unstable(
                "manifest.json 在解析期间被改写".to_string(),
            ));
        }
        Ok(())
    }

    /// 校验产物里的 `root` 与本 Bridge 已打开的根一致。
    ///
    /// 非空 `root` **无法 `canonicalize`**(本机不存在、权限不足、路径非法)时必须拒绝:
    /// 这种时候无法证明新产物指向同一个工作区,放行等于让来源不明的工作区接管源码读取
    /// 与路径解析。只有字段为空(老产物/嵌入图)才跳过校验。
    fn check_product_root(&self, product: &str, root: &str) -> Result<(), LoadFailure> {
        if root.trim().is_empty() {
            return Ok(());
        }
        match fs::canonicalize(root) {
            Ok(candidate) if candidate == self.root => Ok(()),
            Ok(_) => Err(LoadFailure::Fatal(format!(
                "新 {product} 的 root 与 Bridge 已打开的根不一致;拒绝热重载(保留上一代)"
            ))),
            Err(error) => Err(LoadFailure::Fatal(format!(
                "新 {product} 的 root `{root}` 无法规范化({error});无法确认与 Bridge 根一致,拒绝热重载(保留上一代)"
            ))),
        }
    }

    /// 测试用:注入成对读取探针,在窗口的固定插入点模拟「写入方在窗口内换提交」。
    #[cfg(test)]
    pub(crate) fn set_pair_read_probe(&self, probe: Option<PairReadProbe>) {
        let mut guard = match self.pair_read_probe.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = probe;
    }

    /// 测试用:直接登记一条换代失败(带当前磁盘指纹),用于验证退避与状态代次一致性。
    #[cfg(test)]
    pub(crate) fn force_reload_failure(&self, message: &str, generation: u64) {
        let Some(graph_path) = self.graph_path.clone() else {
            return;
        };
        let manifest_path = graph_path.with_file_name(MANIFEST_FILE);
        self.record_reload_failure(ReloadFailure {
            message: message.to_string(),
            stamps: stat_stamps_with_manifest_hash(&graph_path, &manifest_path, &self.flow_path),
            generation,
            at: Instant::now(),
        });
    }
}

/// `graph.json` 是否比 `manifest.json` 新:后者是索引提交标记,必须最后落盘。
fn graph_is_newer_than_manifest(graph: &DiskStamp, manifest: &DiskStamp) -> bool {
    match (graph.modified, manifest.modified) {
        (Some(graph_time), Some(manifest_time)) => graph_time > manifest_time,
        _ => false,
    }
}

/// 一次性磁盘戳是否相对快照发生变化(racy 窗口内用内容戳兜底)。
fn stamp_touched(
    recorded: &DiskStamp,
    current: &DiskStamp,
    path: &Path,
    loaded_at: SystemTime,
) -> bool {
    if !recorded.same_meta(current) {
        return true;
    }
    if !recorded.is_racy(loaded_at) {
        return false;
    }
    match fs::read(path) {
        Ok(bytes) => recorded.hash.as_deref() != Some(fnv1a64_hex(&bytes).as_str()),
        // 读不到内容时按「可能变化」处理,交给换代流程给出诚实错误。
        Err(_) => recorded.exists || current.exists,
    }
}

/// 磁盘变化形态;只有 `Pair`/`FlowOnly`(以及无清单仓库的图更新)可以发布。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangeKind {
    /// 图与清单都变了:一次索引提交。
    Pair,
    /// 只有流程快照变了:图与清单复用,只换流程快照。
    FlowOnly,
    /// 只有图变了:清单存在时视为未提交,清单从未存在时用空清单。
    GraphOnly,
    /// 只有清单变了:合法的「图字节未变」提交(复用旧图);图比清单新时仍拒绝。
    ManifestOnly,
}

#[cfg(test)]
mod pair_window_tests {
    use super::*;

    /// 构造一个内容戳已知的磁盘戳。
    fn stamp(len: u64, modified_ms: u64, hash: &str) -> DiskStamp {
        DiskStamp {
            exists: true,
            len,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_millis(modified_ms)),
            hash: Some(hash.to_string()),
        }
    }

    /// 窗口内提交了 C(图读了 B、清单读了 C):必须判为没合上,不能发布 B/C 撕裂对。
    #[test]
    fn window_rejects_commit_that_lands_inside_the_read_window() {
        let window = PairWindow {
            manifest_before: Some(stamp(120, 1_000, "manifest_b")),
            graph: stamp(900, 900, "graph_b"),
            manifest_after: Some(stamp(140, 1_200, "manifest_c")),
            graph_after: stamp(900, 900, "graph_b"),
        };
        assert!(
            !window.sealed(),
            "窗口内换了清单必须整段重读,不能把 (graph_B, manifest_C) 交给解析器"
        );
    }

    /// 同 mtime 滴答、同长度、仅内容不同的清单替换也必须判出来(不能只比 metadata)。
    #[test]
    fn window_rejects_same_meta_manifest_swap() {
        let window = PairWindow {
            manifest_before: Some(stamp(140, 1_000, "manifest_b")),
            graph: stamp(900, 900, "graph_b"),
            manifest_after: Some(stamp(140, 1_000, "manifest_c")),
            graph_after: stamp(900, 900, "graph_b"),
        };
        assert!(!window.sealed(), "同 metadata 不同内容同样是换提交");
    }

    /// 图在读完到合窗之间又被替换(metadata 变了)也不算合上。
    #[test]
    fn window_rejects_graph_rewritten_after_its_read() {
        let window = PairWindow {
            manifest_before: Some(stamp(120, 1_000, "manifest_b")),
            graph: stamp(900, 900, "graph_b"),
            manifest_after: Some(stamp(120, 1_000, "manifest_b")),
            graph_after: stamp(901, 1_100, "graph_c"),
        };
        assert!(!window.sealed());
    }

    /// 清单在窗口里从无到有、从有到无,都不能拿「缺失」当稳定。
    #[test]
    fn window_rejects_manifest_appearing_or_disappearing() {
        let appeared = PairWindow {
            manifest_before: None,
            graph: stamp(900, 900, "graph_b"),
            manifest_after: Some(stamp(120, 1_000, "manifest_b")),
            graph_after: stamp(900, 900, "graph_b"),
        };
        assert!(!appeared.sealed());
        let disappeared = PairWindow {
            manifest_before: Some(stamp(120, 1_000, "manifest_b")),
            graph: stamp(900, 900, "graph_b"),
            manifest_after: None,
            graph_after: stamp(900, 900, "graph_b"),
        };
        assert!(!disappeared.sealed());
    }

    /// 安静的窗口(清单与图都没被换)才是可以解析的一对;没有清单的仓库同理。
    #[test]
    fn quiet_window_is_sealed() {
        let window = PairWindow {
            manifest_before: Some(stamp(120, 1_000, "manifest_b")),
            graph: stamp(900, 900, "graph_b"),
            manifest_after: Some(stamp(120, 1_000, "manifest_b")),
            graph_after: stamp(900, 900, "graph_b"),
        };
        assert!(window.sealed());
        let no_manifest = PairWindow {
            manifest_before: None,
            graph: stamp(900, 900, "graph_b"),
            manifest_after: None,
            graph_after: stamp(900, 900, "graph_b"),
        };
        assert!(no_manifest.sealed(), "没有清单的仓库窗口稳定即合上");
    }

    /// 换代判据以内容戳为真值:同字节重写(恢复上一代)不算换代,缺内容戳退回 metadata。
    #[test]
    fn stamp_content_is_the_truth_for_new_commits() {
        let old = stamp(10, 1_000, "hash_a");
        assert!(!stamp_content_changed(&old, &stamp(10, 2_000, "hash_a")));
        assert!(stamp_content_changed(&old, &stamp(10, 1_000, "hash_b")));
        assert!(stamp_content_changed(&old, &stamp(11, 2_000, "hash_b")));
        assert!(!stamp_content_changed(&old, &old));
        let no_hash = DiskStamp {
            exists: true,
            len: 10,
            modified: old.modified,
            hash: None,
        };
        assert!(!stamp_content_changed(
            &no_hash,
            &stamp(10, 1_000, "hash_a")
        ));
        assert!(stamp_content_changed(&no_hash, &stamp(11, 1_000, "hash_a")));
    }
}

/// 退避指纹的纯逻辑测试:判定只看「metadata + 提交标记内容」,图字节不参与。
#[cfg(test)]
mod backoff_tests {
    use super::*;

    /// 构造一个内容戳已知的磁盘戳。
    fn stamp(len: u64, modified_ms: u64, hash: Option<&str>) -> DiskStamp {
        DiskStamp {
            exists: true,
            len,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_millis(modified_ms)),
            hash: hash.map(str::to_string),
        }
    }

    /// 一个完整的失败指纹:图/流程快照只有 metadata,清单带内容戳。
    fn failure_fingerprint() -> SnapshotStamps {
        SnapshotStamps {
            graph: stamp(9_000, 900, None),
            manifest: stamp(120, 1_000, Some("manifest_b")),
            flow: DiskStamp::default(),
        }
    }

    /// 同一 mtime 滴答、同一长度内补齐的清单 = 一次新提交,必须立刻放行而不是继续退避。
    #[test]
    fn same_tick_manifest_rewrite_is_a_new_commit() {
        let recorded = stamp(120, 1_000, Some("manifest_b"));
        assert!(same_failure_marker(
            &recorded,
            &stamp(120, 1_000, Some("manifest_b"))
        ));
        assert!(
            !same_failure_marker(&recorded, &stamp(120, 1_000, Some("manifest_c"))),
            "metadata 相同但清单内容不同:这是新提交,不能继续退避"
        );
    }

    /// 图与流程快照只比 metadata:图字节变了但 metadata 相同不算新提交(不整图读盘)。
    #[test]
    fn graph_content_is_not_part_of_the_backoff_fingerprint() {
        let recorded = failure_fingerprint();
        // 图长度/mtime 变了 = 新产物,立刻尝试。
        let mut resized = recorded.clone();
        resized.graph = stamp(9_001, 900, None);
        assert!(!recorded.same_meta(&resized));
        let mut retouched = recorded.clone();
        retouched.graph = stamp(9_000, 1_100, None);
        assert!(!recorded.same_meta(&retouched));
        // 图 metadata 完全一致:不读整图也能判定「同一失败」。
        let mut same_graph = recorded.clone();
        same_graph.graph.hash = Some("图内容戳根本不参与退避判定".to_string());
        assert!(recorded.same_meta(&same_graph));
        assert!(same_failure_marker(
            &recorded.manifest,
            &same_graph.manifest
        ));
        // 清单内容变了才是新提交。
        let mut new_manifest = recorded.clone();
        new_manifest.manifest = stamp(120, 1_000, Some("manifest_c"));
        assert!(recorded.same_meta(&new_manifest));
        assert!(!same_failure_marker(
            &recorded.manifest,
            &new_manifest.manifest
        ));
    }

    /// 没有清单(或读不到清单内容)时:缺失 = 同一份「没有提交标记」状态,继续退避。
    #[test]
    fn absent_or_unreadable_manifest_stays_backoff() {
        let missing = DiskStamp::default();
        assert!(same_failure_marker(&missing, &DiskStamp::default()));
        // 记录侧读不到内容(存在但无 hash):无法证明换过提交,按同一失败处理。
        let unreadable = stamp(120, 1_000, None);
        assert!(same_failure_marker(&unreadable, &stamp(120, 1_000, None)));
        // 清单从无到有/从有到无:存在性不同就是新提交。
        assert!(!same_failure_marker(
            &missing,
            &stamp(120, 1_000, Some("a"))
        ));
        assert!(!same_failure_marker(
            &stamp(120, 1_000, Some("a")),
            &missing
        ));
    }
}
