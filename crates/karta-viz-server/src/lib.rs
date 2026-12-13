//! 本地只读 HTTP Bridge:图状态、十六类 API、静态资源与源码安全读取。
//!
//! [`Bridge`] 只持有已加载的图、清单和规范化根路径；路由计算在 `api`，同步
//! `tiny_http` 运行在 `server`。服务仅绑定 IPv4 回环地址，不执行被索引仓库代码。

#![forbid(unsafe_code)]

mod api;
mod server;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use karta_core::{
    ArchSpec, Graph, GraphFile, IndexManifest, KartaError, display_path, find_arch_spec,
    parse_arch_spec, sha256_hex,
};
use thiserror::Error;

pub use api::ApiResponse;
pub use server::ServerHandle;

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
        Self::from_parts(graph_file, manifest, static_dir)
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
        Ok(Self {
            graph_file,
            graph,
            manifest,
            root,
            static_dir,
            allow_write: false,
            arch_write: Mutex::new(()),
            arch_spec: RwLock::new(arch_spec),
        })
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

    /// 仅绑定 `127.0.0.1`；`port=0` 自动选择空闲端口并阻塞服务。
    pub fn serve(self, port: u16) -> Result<(), BridgeError> {
        server::serve(self, port)
    }

    /// 在后台线程启动；调用方可用 [`ServerHandle::wait`] 阻塞或让 Drop 关闭。
    pub fn spawn(self, port: u16) -> Result<ServerHandle, BridgeError> {
        server::spawn(self, port)
    }
}
