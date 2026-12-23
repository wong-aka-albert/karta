//! `karta-index`:提取协议、文件发现、链接、增量会话与图持久化。
//!
//! 本 crate 单向依赖 [`karta_model`]，只按需暴露提取协议、链接与索引持久化 API；
//! 模型结构由各消费方直接从 `karta_model` 导入。它不依赖分析或投影层。启用 `fs`
//! 特性时才编译文件发现、增量会话与落盘相关模块。

#![forbid(unsafe_code)]

pub mod extract;
#[cfg(feature = "fs")]
pub mod index;
pub mod link;
pub mod manifest;
pub mod mount;
pub mod route;
#[cfg(feature = "fs")]
pub mod session;
pub mod store;

pub use extract::{
    ArtifactExtractor, ArtifactFileKind, ArtifactRegistry, ENDPOINT_ID_PREFIX, EVENT_BROKERS,
    EVENT_ID_PREFIX, Extractor, ExtractorRegistry, FileFragment, IMPLICIT_TABLE_SIGNATURE,
    ManifestFileKind, ModuleResolution, Mount, SourceFile, TABLE_ID_PREFIX,
    UNRESOLVED_ENDPOINT_SIGNATURE, UNRESOLVED_EVENT_SIGNATURE, UnresolvedRef,
    canonical_event_broker, canonical_event_topic, canonical_http_path, canonical_label,
    canonical_node, canonical_node_with_meta, canonical_placeholder_signature, canonical_ref_kind,
    canonical_table_name, endpoint_label_from_id, event_channel_id, event_label_from_id,
    event_topic_from_id, http_endpoint_id, http_endpoint_parts, mcp_endpoint_id, merge_fragment,
    normalize_http_method, rpc_endpoint_id, table_id, table_label_from_id,
};
pub use extract::{
    DeclaredItem, FragmentBuilder, LocalBindings, QualifierPolicy, dir_of, make_symbol_id,
    strip_quotes,
};
#[cfg(feature = "fs")]
pub use index::{
    CancelToken, ConsistentSource, IndexCache, IndexOptions, IndexResult, ManifestProvider,
    ScanOutcome, build_index, build_index_cached, build_index_cached_with_artifacts,
    build_index_cached_with_artifacts_and_manifests, build_index_with_artifacts, content_hash,
    detect_stale, read_source_consistent, scan_files,
};
pub use link::{
    FileLinkReport, LinkByFile, LinkOutcome, LinkStats, Linker, canonical_reference_kind,
    link_detailed_by_file, link_into, link_into_detailed, link_with, link_with_prelinked,
    linker_build_count, prelink_event_channels,
};
pub use manifest::{
    EXTRACTOR_VERSION, FileStamp, IndexManifest, IndexState, IndexStats, IndexStatus,
    LanguageCoverage, LinkSummary, RACY_WINDOW_MS, StaleReport,
};
pub use route::{RouteMatch, RouteTrie, Segments};
#[cfg(feature = "fs")]
pub use session::{
    CachedFragment, CochangeInputs, CochangeRefresh, IncrementalSession, SessionFallback,
    SessionSync, collect_cochange_inputs,
};
pub use store::{GraphFile, SCHEMA_VERSION, display_path};
