//! 纯数据索引清单与状态类型；磁盘加载/保存仅在 `fs` 特性下编译。
//!
//! 本文件包含 [`FileStamp`]、[`IndexManifest`]、[`LanguageCoverage`]、[`IndexStats`]、
//! [`LinkSummary`]、[`StaleReport`] 与 [`IndexStatus`]。WASM 可直接反序列化这些类型，
//! 不需要文件发现、源码读取或 `ignore` 依赖。

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::graph::Graph;
use crate::store::{display_path, now_ms};

/// 解析器语义版本；抽取规则变化时递增。
pub const EXTRACTOR_VERSION: u32 = 13;

/// 单文件戳：增量判断与真实 LOC 的最小持久化单元。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    /// 文件大小（字节）。
    pub size: u64,
    /// 修改时间（毫秒）。
    pub mtime_ms: u64,
    /// 内容戳（FNV-1a 64）。
    #[serde(default)]
    pub hash: String,
    /// 真实行数；旧清单缺省为 0。
    #[serde(default)]
    pub lines: u32,
}

/// 单个语言的抽取覆盖度。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageCoverage {
    /// 代码文件数。
    pub files: usize,
    /// 实际抽到符号的文件数。
    pub extracted: usize,
}

/// 一次索引的增量统计。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexStats {
    /// 扫描文件数。
    pub files: usize,
    /// 重新解析数。
    pub parsed: usize,
    /// 复用数。
    pub reused: usize,
    /// 删除数。
    pub removed: usize,
    /// 失败数。
    pub failed: usize,
}

/// 链接阶段摘要。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkSummary {
    /// 成功链接数。
    pub resolved: usize,
    /// 多义丢弃数。
    pub ambiguous: usize,
    /// 无候选数。
    pub missing: usize,
    /// 悬空边丢弃数。
    pub pruned_edges: usize,
    /// 跨端规范目标缺失时物化的占位节点数（契约漂移 + 隐式表）。
    #[serde(default)]
    pub materialized: usize,
}

impl From<crate::link::LinkStats> for LinkSummary {
    fn from(stats: crate::link::LinkStats) -> Self {
        Self {
            resolved: stats.resolved,
            ambiguous: stats.ambiguous,
            missing: stats.missing,
            pruned_edges: 0,
            materialized: stats.materialized,
        }
    }
}

/// 清单文件自己的 schema 版本。
///
/// 与图文件版本**分开**:图文件加 `dropped` 这类语义字段时要拒掉旧图,但清单只要
/// 新增字段都带默认值就仍然兼容,没必要跟着一起失效。
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// 索引清单；新增字段都带默认值以保持 schema 1 兼容。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexManifest {
    /// schema 版本。
    pub schema: u32,
    /// 抽取器集合。
    pub extractor: String,
    /// 解析器语义版本。
    #[serde(default)]
    pub extractor_version: u32,
    /// 工作区根展示路径。
    pub root: String,
    /// 生成时间。
    pub generated_at_ms: u64,
    /// 文件戳。
    pub files: BTreeMap<String, FileStamp>,
    /// 工程清单文件戳（Cargo.toml / package.json / tsconfig.json / go.mod / compile_commands.json 等）。
    ///
    /// 用于 `detect_stale` 感知清单变更，并在增量构建时决定是否必须失效缓存重算跨文件模块解析与包层级。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub manifests: BTreeMap<String, FileStamp>,
    /// 链接摘要。
    #[serde(default)]
    pub link: LinkSummary,
    /// 增量统计。
    #[serde(default)]
    pub stats: IndexStats,
    /// 按语言覆盖度。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub coverage: BTreeMap<String, LanguageCoverage>,
    /// 非致命警告。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// 整目录剪枝记录。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pruned_dirs: Vec<String>,
    /// 按证据保留的目录。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_dirs: Vec<String>,
    /// 排除模式忽略的文件数。
    #[serde(default)]
    pub excluded_files: usize,
    /// 被 Git 跟踪状态恢复的文件数。
    #[serde(default)]
    pub restored_files: usize,
    /// 按文件记录的路由挂载事实(`.nest(prefix, routes::public::router())`)。
    ///
    /// 挂载点常在**另一个文件**里(halo-rs:`lib.rs` 挂载、`routes/*/mod.rs` 注册),
    /// 端点前缀要等全图合并后才算,所以这份事实必须跨增量复用持久化。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mounts: BTreeMap<String, Vec<crate::extract::Mount>>,
    /// 未改文件的流程事实；与 mounts 一样按路径持久化并在合并后统一派生 FlowIndex。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub flow_facts: BTreeMap<String, crate::pipeline::FlowFileFacts>,
}

impl IndexManifest {
    /// 新建空清单并记录当前时间。
    pub fn new(root: &Path, extractor: impl Into<String>) -> Self {
        let mut manifest = Self::empty(root, extractor);
        manifest.generated_at_ms = now_ms();
        manifest
    }

    /// 新建生成时间为 0 的空清单；适用于无系统时钟的纯 WASM 环境。
    pub fn empty(root: &Path, extractor: impl Into<String>) -> Self {
        Self {
            schema: MANIFEST_SCHEMA_VERSION,
            extractor: extractor.into(),
            extractor_version: EXTRACTOR_VERSION,
            root: display_path(root),
            generated_at_ms: 0,
            files: BTreeMap::new(),
            manifests: BTreeMap::new(),
            link: LinkSummary::default(),
            stats: IndexStats::default(),
            coverage: BTreeMap::new(),
            pruned_dirs: Vec::new(),
            kept_dirs: Vec::new(),
            excluded_files: 0,
            restored_files: 0,
            mounts: BTreeMap::new(),
            flow_facts: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    /// 从磁盘加载。
    #[cfg(feature = "fs")]
    pub fn load(path: &Path) -> crate::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let manifest: Self = serde_json::from_str(&text)?;
        if manifest.schema != MANIFEST_SCHEMA_VERSION {
            return Err(crate::KartaError::Unsupported(format!(
                "清单 schema {} 与本版本 {} 不一致",
                manifest.schema, MANIFEST_SCHEMA_VERSION
            )));
        }
        Ok(manifest)
    }

    /// 原子写盘。
    #[cfg(feature = "fs")]
    pub fn save_atomic(&self, path: &Path) -> crate::Result<()> {
        crate::store::write_json_atomic(path, self)
    }

    /// 文件数。
    pub fn file_count(&self) -> usize {
        self.files.len()
    }
}

/// 过期检测结果。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleReport {
    /// 修改或新增数。
    pub changed: usize,
    /// 删除数。
    pub removed: usize,
    /// 最多五条样例。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample: Vec<String>,
}

impl StaleReport {
    /// 是否存在口径变化。
    pub fn is_stale(&self) -> bool {
        self.changed + self.removed > 0
    }
}

/// 索引可用状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexState {
    /// 可用。
    Ready,
    /// 缺失。
    Missing,
    /// 加载失败。
    Failed,
}

/// 给宿主与诊断叠加层的状态快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexStatus {
    /// 状态。
    pub state: IndexState,
    /// 工作区根。
    pub root: String,
    /// 文件数。
    pub files: usize,
    /// 节点数。
    pub nodes: usize,
    /// 边数。
    pub edges: usize,
    /// 生成时间。
    pub generated_at_ms: u64,
    /// 抽取器集合。
    pub extractor: String,
    /// 链接摘要。
    #[serde(default)]
    pub link: LinkSummary,
    /// 增量统计。
    #[serde(default)]
    pub stats: IndexStats,
    /// 覆盖度。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub coverage: BTreeMap<String, LanguageCoverage>,
    /// 新鲜度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<StaleReport>,
    /// 警告。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// 整目录剪枝记录。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pruned_dirs: Vec<String>,
    /// 保留目录记录。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_dirs: Vec<String>,
    /// 排除文件数。
    #[serde(default)]
    pub excluded_files: usize,
    /// 恢复文件数。
    #[serde(default)]
    pub restored_files: usize,
}

impl IndexStatus {
    /// 从图和清单组装状态。
    pub fn from_parts(graph: &Graph, manifest: Option<&IndexManifest>) -> Self {
        let stats = graph.stats();
        Self {
            state: IndexState::Ready,
            root: manifest
                .map(|manifest| manifest.root.clone())
                .unwrap_or_default(),
            files: stats.files,
            nodes: stats.nodes,
            edges: stats.edges,
            generated_at_ms: manifest.map_or(0, |manifest| manifest.generated_at_ms),
            extractor: manifest
                .map(|manifest| manifest.extractor.clone())
                .unwrap_or_else(|| "unknown".into()),
            link: manifest.map(|manifest| manifest.link).unwrap_or_default(),
            stats: manifest.map(|manifest| manifest.stats).unwrap_or_default(),
            coverage: manifest
                .map(|manifest| manifest.coverage.clone())
                .unwrap_or_default(),
            stale: None,
            warnings: manifest
                .map(|manifest| manifest.warnings.clone())
                .unwrap_or_default(),
            pruned_dirs: manifest
                .map(|manifest| manifest.pruned_dirs.clone())
                .unwrap_or_default(),
            kept_dirs: manifest
                .map(|manifest| manifest.kept_dirs.clone())
                .unwrap_or_default(),
            excluded_files: manifest.map_or(0, |manifest| manifest.excluded_files),
            restored_files: manifest.map_or(0, |manifest| manifest.restored_files),
        }
    }

    /// 加载失败状态。
    pub fn failed(root: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            state: IndexState::Failed,
            root: root.into(),
            files: 0,
            nodes: 0,
            edges: 0,
            generated_at_ms: 0,
            extractor: "none".into(),
            link: LinkSummary::default(),
            stats: IndexStats::default(),
            coverage: BTreeMap::new(),
            stale: None,
            warnings: vec![message.into()],
            pruned_dirs: Vec::new(),
            kept_dirs: Vec::new(),
            excluded_files: 0,
            restored_files: 0,
        }
    }

    /// 缺失状态。
    pub fn missing(root: impl Into<String>) -> Self {
        Self {
            state: IndexState::Missing,
            root: root.into(),
            files: 0,
            nodes: 0,
            edges: 0,
            generated_at_ms: 0,
            extractor: "none".into(),
            link: LinkSummary::default(),
            stats: IndexStats::default(),
            coverage: BTreeMap::new(),
            stale: None,
            warnings: Vec::new(),
            pruned_dirs: Vec::new(),
            kept_dirs: Vec::new(),
            excluded_files: 0,
            restored_files: 0,
        }
    }
}
