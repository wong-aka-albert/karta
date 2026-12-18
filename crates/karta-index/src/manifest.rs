//! 纯数据索引清单与状态类型；磁盘加载/保存仅在 `fs` 特性下编译。
//!
//! 本文件包含 [`FileStamp`]、[`RACY_WINDOW_MS`]、[`IndexManifest`]、[`LanguageCoverage`]、
//! [`IndexStats`]、[`LinkSummary`]、[`StaleReport`] 与 [`IndexStatus`]。WASM 可直接反序列化
//! 这些类型，不需要文件发现、源码读取或 `ignore` 依赖。

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use karta_model::graph::Graph;
use karta_model::io_util::{display_path, now_ms};
#[cfg(feature = "fs")]
use karta_model::{KartaError, Result};

/// 解析器语义版本；抽取规则变化时递增。
pub const EXTRACTOR_VERSION: u32 = 13;

/// 粗时钟竞态窗（毫秒）。
///
/// 文件 `mtime` 与本次同步起点的距离不足一窗时，`(size, mtime)` 相同**不**代表内容
/// 相同：同一系统时钟滴答内的等字节原地覆写不会改变 `mtime`，只比元数据会永久漏检。
/// 25 ms 同时覆盖 Linux `HZ=100` 的 10 ms 与 Windows NTFS 的 15.6 ms 刷新周期。
pub const RACY_WINDOW_MS: u64 = 25;

/// 单文件戳：增量判断与真实 LOC 的最小持久化单元。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    /// 文件大小（字节）。
    pub size: u64,
    /// 修改时间（毫秒）。
    pub mtime_ms: u64,
    /// `mtime` 毫秒以下的纳秒余数（0..999_999），消除毫秒截断损失。
    ///
    /// 旧清单没有该字段，缺省 0；它只提高判定精度，不改变 schema 版本。旧清单（余数恒为
    /// 0）遇到真实余数非 0 的文件时，首次检查会按元数据变化处理，触发一次重建补齐精度。
    #[serde(default)]
    pub mtime_subms_ns: u32,
    /// 内容戳（FNV-1a 64）。
    #[serde(default)]
    pub hash: String,
    /// 真实行数；旧清单缺省为 0。
    #[serde(default)]
    pub lines: u32,
    /// 上次同步时文件落在粗时钟竞态窗内（或读到写入中的半成品）时为 `true`。
    ///
    /// 置位的条目在下次检查里跳过 `(size, mtime)` 短路、强制读盘比对内容哈希；只有
    /// 「本轮读盘复核过、且已离开竞态窗」才允许清回 `false`，绝不静默洗掉未复核的标记。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub racy: bool,
}

impl FileStamp {
    /// 构造一份不含竞态标记（`racy = false`、亚毫秒余数为 0）的戳。
    ///
    /// 供宿主/测试构造戳用；真实索引路径会把亚毫秒余数与竞态标记一起写满。
    pub fn new(size: u64, mtime_ms: u64, hash: impl Into<String>, lines: u32) -> Self {
        Self {
            size,
            mtime_ms,
            mtime_subms_ns: 0,
            hash: hash.into(),
            lines,
            racy: false,
        }
    }

    /// 元数据是否与该戳完全一致（含亚毫秒余数）。
    pub fn matches_metadata(&self, size: u64, mtime_ms: u64, mtime_subms_ns: u32) -> bool {
        self.size == size && self.mtime_ms == mtime_ms && self.mtime_subms_ns == mtime_subms_ns
    }

    /// 记录时刻 `mtime_ms` 与参照时刻 `reference_ms` 的距离是否不足 [`RACY_WINDOW_MS`]。
    ///
    /// 未来时间戳（时钟回拨、文件系统漂移）一律算在窗内：宁可多读一次盘。
    pub fn in_racy_window(mtime_ms: u64, reference_ms: u64) -> bool {
        mtime_ms.saturating_add(RACY_WINDOW_MS) >= reference_ms
    }

    /// 本次检查是否必须读盘比对内容哈希（不能只信 `(size, mtime)`）。
    pub fn needs_content_check(&self, reference_ms: u64) -> bool {
        self.racy || Self::in_racy_window(self.mtime_ms, reference_ms)
    }

    /// 算一份新戳的竞态标记：读盘不稳（看见写入中的快照）或仍处竞态窗即 `true`。
    pub fn racy_flag(mtime_ms: u64, reference_ms: u64, read_stable: bool) -> bool {
        !read_stable || Self::in_racy_window(mtime_ms, reference_ms)
    }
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
    pub flow_facts: BTreeMap<String, karta_model::pipeline::FlowFileFacts>,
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
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let manifest: Self = serde_json::from_str(&text)?;
        if manifest.schema != MANIFEST_SCHEMA_VERSION {
            return Err(KartaError::Unsupported(format!(
                "清单 schema {} 与本版本 {} 不一致",
                manifest.schema, MANIFEST_SCHEMA_VERSION
            )));
        }
        Ok(manifest)
    }

    /// 原子写盘。
    #[cfg(feature = "fs")]
    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        karta_model::io_util::write_json_atomic(path, self)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stamp(racy: bool) -> FileStamp {
        FileStamp {
            size: 12,
            mtime_ms: 1_000,
            mtime_subms_ns: 250,
            hash: "0123456789abcdef".into(),
            lines: 3,
            racy,
        }
    }

    #[test]
    fn old_schema_one_manifest_defaults_new_fields() {
        // 旧清单只有 size + mtime + hash + lines：新字段必须带默认值静默补齐。
        let text = serde_json::to_string(&json!({
            "schema": 1,
            "extractor": "none",
            "root": "old-root",
            "generated_at_ms": 7,
            "files": { "src/lib.rs": { "size": 12, "mtime_ms": 34 } }
        }))
        .expect("旧清单序列化");
        let manifest: IndexManifest = serde_json::from_str(&text).expect("旧清单必须能反序列化");
        let stamp = &manifest.files["src/lib.rs"];
        assert_eq!(stamp.mtime_subms_ns, 0);
        assert_eq!(stamp.hash, "");
        assert_eq!(stamp.lines, 0);
        assert!(!stamp.racy, "旧清单不能被凭空标成竞态");
        assert_eq!(manifest.schema, MANIFEST_SCHEMA_VERSION);
    }

    #[test]
    fn racy_false_is_skipped_and_schema_stays_one() {
        let clean = serde_json::to_value(stamp(false)).expect("序列化");
        assert!(
            clean.get("racy").is_none(),
            "racy=false 不该写进清单: {clean}"
        );
        let racy = serde_json::to_value(stamp(true)).expect("序列化");
        assert_eq!(racy["racy"], json!(true));

        let dir = Path::new("/repo");
        let manifest = IndexManifest::empty(dir, "none");
        let value = serde_json::to_value(&manifest).expect("清单序列化");
        assert_eq!(value["schema"], json!(1));
    }

    #[test]
    fn racy_window_covers_coarse_clock_ticks() {
        // 刚好一窗(含边界)都算竞态。
        assert!(FileStamp::in_racy_window(1_000, 1_024));
        assert!(FileStamp::in_racy_window(1_000, 1_025));
        assert!(!FileStamp::in_racy_window(1_000, 1_026));
        // 未来时间戳(时钟回拨)必须算竞态,不能因为"晚了"就跳过复核。
        assert!(FileStamp::in_racy_window(2_000, 1_000));
        // 早于纪元缺省 0 的戳与当前时刻相距很远,不误报。
        assert!(!FileStamp::in_racy_window(0, 1_000));

        let clean = FileStamp {
            mtime_ms: 1_000,
            ..stamp(false)
        };
        assert!(
            !clean.needs_content_check(5_000),
            "老文件且未标 racy:可走元数据短路"
        );
        assert!(clean.needs_content_check(1_010), "落在竞态窗:必须核对内容");
        assert!(
            stamp(true).needs_content_check(5_000),
            "racy 标记本身强制复核"
        );
    }

    #[test]
    fn racy_flag_only_clears_after_verified_read_outside_window() {
        assert!(
            !FileStamp::racy_flag(1_000, 5_000, true),
            "已复核且离窗:可清除"
        );
        assert!(
            FileStamp::racy_flag(1_000, 1_010, true),
            "已复核但仍在窗:保留"
        );
        assert!(
            FileStamp::racy_flag(1_000, 5_000, false),
            "读不稳的时候任何时候都必须保留"
        );
    }

    #[test]
    fn matches_metadata_includes_submillisecond_remainder() {
        let stamp = stamp(false);
        assert!(stamp.matches_metadata(12, 1_000, 250));
        assert!(!stamp.matches_metadata(13, 1_000, 250));
        assert!(!stamp.matches_metadata(12, 1_001, 250));
        assert!(
            !stamp.matches_metadata(12, 1_000, 251),
            "同一毫秒内的不同纳秒余数也算元数据变化"
        );
        assert_eq!(FileStamp::new(1, 2, "h", 4).mtime_subms_ns, 0);
    }
}
