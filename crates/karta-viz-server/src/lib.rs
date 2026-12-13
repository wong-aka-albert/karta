//! 本地只读 HTTP Bridge:图状态、十六类 API、静态资源与源码安全读取。
//!
//! [`Bridge`] 只持有已加载的图、清单和规范化根路径；路由计算在 `api`，同步
//! `tiny_http` 运行在 `server`。服务仅绑定 IPv4 回环地址，不执行被索引仓库代码。
//!
//! Phase 3 追加:
//! - [`WorkspaceSourceReader`] 把「工作区相对路径 → 源码切片」收敛成唯一安全入口
//!   (规范化 + 根包含校验 + 单文件上限 + FNV-1a 内容戳);`GET /api/view/flow` 的完整
//!   ICFG 与源码过期检测都只经它读盘;
//! - `Bridge` 可选持有 [`karta_core::CfgExtractorRegistry`] + [`karta_core::LazyCfgCache`]
//!   (宿主经 [`Bridge::with_cfg_extractors`] 注入),把业务流视图从纯摘要降级升级到
//!   `full_icfg`;
//! - 图文件旁的 `flow-snapshots.json` 在启动时装载为 [`karta_core::FlowSnapshotBundle`],
//!   命中入口直接返回 `cached_snapshot`。

#![forbid(unsafe_code)]

mod api;
mod server;

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use karta_core::{
    ArchSpec, BusinessFlowView, CfgExtractorRegistry, FlowSnapshotBundle, Graph, GraphFile,
    IndexManifest, IndexOptions, KartaError, Language, LazyCfgCache, SourceReader, SourceSlice,
    display_path, find_arch_spec, parse_arch_spec, sha256_hex,
};
use thiserror::Error;

pub use api::ApiResponse;
pub use server::ServerHandle;

/// 预构 ICFG 快照文件名(与 `graph.json` 同目录,由 `karta index --flow-snapshots` 产出)。
pub const FLOW_SNAPSHOT_FILE: &str = "flow-snapshots.json";

/// 单文件 FNV-1a 64 内容戳,与 `karta_core` 清单里的 `FileStamp::hash` 同一算法。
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
    fn load(&self, rel_path: &str) -> karta_core::Result<Option<(String, Vec<u8>)>> {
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
    fn read_source(&self, rel_path: &str) -> karta_core::Result<Option<SourceSlice>> {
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

/// Bridge 启动或运行错误。
#[derive(Debug, Error)]
pub enum BridgeError {
    /// 图、清单或源码 I/O。
    #[error(transparent)]
    Core(#[from] KartaError),
    /// 工作区与静态资源 I/O。
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// HTTP 服务错误。
    #[error("HTTP 服务失败: {0}")]
    Http(String),
}

/// 已加载的只读工作区。
pub struct Bridge {
    pub(crate) graph_file: GraphFile,
    pub(crate) graph: Graph,
    pub(crate) manifest: IndexManifest,
    pub(crate) root: PathBuf,
    pub(crate) static_dir: Option<PathBuf>,
    /// 显式 `--allow-write` 才允许修改根目录 karta.arch.toml。
    pub(crate) allow_write: bool,
    /// 写回串行化：把 If-Match 校验、原子替换与内存配置更新放进同一临界区，
    /// 同一份 `If-Match` 的并发写回只有一个能成功，其余必须收到 412。
    pub(crate) arch_write: Mutex<()>,
    /// 与磁盘原文 SHA-256 绑定的配置缓存；读取侧发现外部改动会立即重建。
    pub(crate) arch_spec: RwLock<Option<CachedArchSpec>>,
    /// 可选的 CFG 降级器注册表；宿主不注入时为 `None`，业务流走纯摘要降级。
    pub(crate) cfg_extractors: Option<Arc<CfgExtractorRegistry>>,
    /// 按 `(file_hash, fn_id)` 复用的有界 CFG 片段缓存。
    pub(crate) cfg_cache: LazyCfgCache,
    /// 全 API 共用的安全源码读取器(路径逃逸/大小上限都收敛在这里)。
    pub(crate) source_reader: WorkspaceSourceReader,
    /// 启动时装载的预构 ICFG 快照包；`None` = 没有快照文件或文件不可解析。
    pub(crate) flow_snapshots: RwLock<Option<FlowSnapshotBundle>>,
}

impl Bridge {
    /// 从图文件打开 Bridge；缺清单时使用空清单，不让旧图无法浏览。
    pub fn open(graph_path: &Path, dev_ui: Option<PathBuf>) -> Result<Self, BridgeError> {
        let graph_file = GraphFile::load(graph_path)?;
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
        let manifest = IndexManifest::load(&graph_path.with_file_name("manifest.json"))
            .unwrap_or_else(|_| IndexManifest::new(&root, "unknown"));
        let static_dir = dev_ui.or_else(|| {
            let dist = root.join("web/dist");
            dist.is_dir().then_some(dist)
        });
        let mut bridge = Self::from_parts(graph_file, manifest, static_dir)?;
        bridge.reload_flow_snapshots(graph_path.with_file_name(FLOW_SNAPSHOT_FILE));
        Ok(bridge)
    }

    /// 从已有产物构造（嵌入与测试使用）。
    pub fn from_parts(
        mut graph_file: GraphFile,
        manifest: IndexManifest,
        static_dir: Option<PathBuf>,
    ) -> Result<Self, BridgeError> {
        let root = fs::canonicalize(&graph_file.root)?;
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
        let flow_snapshots =
            read_flow_snapshot_bundle(&root.join(".karta").join(FLOW_SNAPSHOT_FILE));
        Ok(Self {
            graph_file,
            graph,
            manifest,
            root,
            static_dir,
            allow_write: false,
            arch_write: Mutex::new(()),
            arch_spec: RwLock::new(arch_spec),
            cfg_extractors: None,
            cfg_cache: LazyCfgCache::default(),
            source_reader,
            flow_snapshots: RwLock::new(flow_snapshots),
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

    /// 已装载的预构快照数量(0 = 没有快照或全部解析失败)。
    pub fn flow_snapshot_count(&self) -> usize {
        self.flow_snapshots
            .read()
            .map(|guard| guard.as_ref().map_or(0, |bundle| bundle.views.len()))
            .unwrap_or(0)
    }

    /// 按规范入口 ID 取预构视图(快照包内的原始 `analysis_mode` 由调用方改写)。
    pub fn flow_snapshot(&self, entry: &str) -> Option<BusinessFlowView> {
        self.flow_snapshots.read().ok().and_then(|guard| {
            guard
                .as_ref()
                .and_then(|bundle| bundle.views.get(entry).cloned())
        })
    }

    /// 替换内存里的快照包(嵌入宿主与测试用;传 `None` 清空)。
    pub fn set_flow_snapshots(&self, bundle: Option<FlowSnapshotBundle>) {
        if let Ok(mut guard) = self.flow_snapshots.write() {
            *guard = bundle;
        }
    }

    /// 从磁盘装载快照包;文件缺失/损坏时保留 `None`(降级而非报错)。
    fn reload_flow_snapshots(&mut self, path: PathBuf) {
        let bundle = read_flow_snapshot_bundle(&path);
        if let Ok(mut guard) = self.flow_snapshots.write() {
            *guard = bundle;
        }
    }

    /// 仅绑定 `127.0.0.1`；`port=0` 自动选择空闲端口并阻塞服务。
    pub fn serve(self, port: u16) -> Result<(), BridgeError> {
        server::serve(self, port)
    }

    /// 在后台线程启动；调用方可用 [`ServerHandle::wait`] 阻塞或让 Drop 关闭。
    pub fn spawn(self, port: u16) -> Result<ServerHandle, BridgeError> {
        server::spawn(self, port)
    }
}

/// 读取快照包;任何 I/O/JSON 问题都降级为 `None`(视图会明确标注降级原因)。
fn read_flow_snapshot_bundle(path: &Path) -> Option<FlowSnapshotBundle> {
    let text = fs::read_to_string(path).ok()?;
    let bundle: FlowSnapshotBundle = serde_json::from_str(&text).ok()?;
    (!bundle.views.is_empty()).then_some(bundle)
}
