//! Bridge 路由、查询参数、静态资源和源码路径边界。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use karta_core::{
    ARCH_SPEC_FILE, ArchInitOptions, ArchOptions, ArchSpec, ButterflyOptions, ClusterOptions,
    ContractHealth, ContractOptions, ContractProtocol, ContributingOptions, DEFAULT_CONTRACT_LIMIT,
    DEFAULT_DATA_LIMIT, DEFAULT_ERD_HOPS, DEFAULT_MODULE_FILES, DEFAULT_REFLEXION_LIMIT,
    DEFAULT_UNMAPPED_LIMIT, DataModelOptions, DataViewMode, DomainAssignment, DomainEngineOptions,
    DomainOptions, DsmGranularity, DsmOptions, DsmSequencing, EventBroker, EventChannelHealth,
    EventsOptions, ExportFormat, ExportRequest, ExportView, ExportViewOptions, FilterOptions,
    FlowLaneGranularity, FlowOptions, HierarchyTreeMode, IndexStatus, KartaError, NodeKind,
    Provenance, QueryOptions, ReflexionOptions, Relation, SymbolQuery, TreemapMode, TreemapOptions,
    apply_arch_patch_atomic, arch_init_draft, architecture_view_with_spec, audit_overlay,
    butterfly_view, cluster_view, compute_domains_with_spec, contracts_view,
    contributing_view_with_spec, data_model_view, detect_stale, display_path,
    domain_alignment_view, domain_model_view, dsm_view, entry_flow_view, events_view, export_view,
    find_arch_spec, human_patch, impact_overlay, load_arch_spec, parse_arch_spec,
    preview_arch_patch, reflexion_view, resolve_target, search, sha256_hex, trace_paths,
    treemap_view_with_spec,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Bridge, CachedArchSpec};

/// 查询串里的非空字符串参数。
fn non_empty(query: &Query, key: &str) -> Option<String> {
    query
        .get(key)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// 单次 `/api/source` 请求最多返回的行数。
const MAX_SOURCE_WINDOW_LINES: usize = 2_000;

/// 已完成内容协商的 HTTP 响应。
pub struct ApiResponse {
    /// HTTP 状态码。
    pub status: u16,
    /// MIME 类型。
    pub content_type: String,
    /// 响应体。
    pub body: Vec<u8>,
}

impl ApiResponse {
    pub(crate) fn json<T: Serialize>(status: u16, value: T) -> Self {
        match serde_json::to_vec(&value) {
            Ok(body) => Self {
                status,
                content_type: "application/json; charset=utf-8".into(),
                body,
            },
            Err(error) => Self {
                status: 500,
                content_type: "application/json; charset=utf-8".into(),
                body: format!("{{\"error\":\"{error}\"}}").into_bytes(),
            },
        }
    }

    fn bytes(status: u16, content_type: String, body: Vec<u8>) -> Self {
        Self {
            status,
            content_type,
            body,
        }
    }
}

#[derive(Debug)]
struct ApiError {
    status: u16,
    message: String,
}

impl ApiError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn response(self) -> ApiResponse {
        ApiResponse::json(
            self.status,
            json!({"error": {"status": self.status, "message": self.message}}),
        )
    }
}

#[derive(Default)]
struct Query(BTreeMap<String, Vec<String>>);

impl Query {
    fn parse(raw: &str) -> Result<Self, ApiError> {
        let mut values = BTreeMap::new();
        for pair in raw.split('&').filter(|pair| !pair.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode(key)?;
            let value = percent_decode(value)?;
            values.entry(key).or_insert_with(Vec::new).push(value);
        }
        Ok(Self(values))
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .and_then(|values| values.last())
            .map(String::as_str)
    }

    fn required(&self, key: &str) -> Result<&str, ApiError> {
        self.get(key)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::new(400, format!("缺少参数 {key}")))
    }

    fn usize(&self, key: &str, default: usize) -> Result<usize, ApiError> {
        self.get(key)
            .filter(|value| !value.is_empty())
            .map(|value| {
                value
                    .parse::<usize>()
                    .map_err(|_| ApiError::new(400, format!("{key} 必须是非负整数")))
            })
            .unwrap_or(Ok(default))
    }

    fn flag(&self, key: &str) -> bool {
        self.get(key)
            .is_some_and(|value| matches!(value, "1" | "true" | "yes" | "on"))
    }

    fn flag_or(&self, key: &str, default: bool) -> bool {
        self.get(key).map_or(default, |_| self.flag(key))
    }

    fn relations(&self, default: Vec<Relation>) -> Vec<Relation> {
        let Some(raw) = self.get("relations") else {
            return default;
        };
        let relations: Vec<Relation> = raw
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(Relation::from_token)
            .collect();
        if relations.is_empty() {
            default
        } else {
            relations
        }
    }
}

impl Bridge {
    /// 处理一个原始 HTTP 请求；网络适配层只负责转发，不含查询逻辑。
    #[cfg(test)]
    pub(crate) fn handle(&self, method: &str, target: &str, body: &str) -> ApiResponse {
        self.handle_with_headers(method, target, body, None)
    }

    /// 带受控请求头的入口；目前仅消费 `If-Match`。
    pub(crate) fn handle_with_headers(
        &self,
        method: &str,
        target: &str,
        body: &str,
        if_match: Option<&str>,
    ) -> ApiResponse {
        if target.starts_with("/api/") {
            return match self.api(method, target, body, if_match) {
                Ok(response) => response,
                Err(error) => error.response(),
            };
        }
        if method != "GET" {
            return ApiError::new(405, "静态资源只支持 GET").response();
        }
        match self.static_resource(target) {
            Ok(response) => response,
            Err(error) => error.response(),
        }
    }

    fn api(
        &self,
        method: &str,
        target: &str,
        body: &str,
        if_match: Option<&str>,
    ) -> Result<ApiResponse, ApiError> {
        let (path, raw_query) = target.split_once('?').unwrap_or((target, ""));
        let query = Query::parse(raw_query)?;
        match (method, path) {
            ("GET", "/api/status") => {
                let mut status = IndexStatus::from_parts(&self.graph, Some(&self.manifest));
                status.root = display_path(&self.root);
                status.stale = detect_stale(
                    &self.root,
                    &karta_core::IndexOptions::default(),
                    &self.manifest,
                )
                .ok();
                Ok(ApiResponse::json(200, status))
            }
            ("GET", "/api/search") => {
                let kind = query
                    .get("kind")
                    .filter(|kind| !kind.is_empty())
                    .map(NodeKind::from_token);
                if kind == Some(NodeKind::Unknown) {
                    return Err(ApiError::new(400, "未知节点 kind"));
                }
                let hits = search(
                    &self.graph,
                    &SymbolQuery {
                        text: query.required("q")?.to_string(),
                        kind,
                        limit: query.usize("limit", 20)?.clamp(1, 100),
                    },
                );
                Ok(ApiResponse::json(200, json!({"hits": hits})))
            }
            ("GET", "/api/view/arch") => {
                let expanded_containers = query
                    .get("expanded")
                    .into_iter()
                    .flat_map(|value| value.split(','))
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
                    .collect();
                let scope = query
                    .get("scope")
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                let tree_mode = tree_mode(&query)?;
                let spec = if tree_mode == HierarchyTreeMode::LogicalDomain {
                    self.current_spec()?
                } else {
                    None
                };
                let view = architecture_view_with_spec(
                    &self.graph,
                    spec.as_ref(),
                    &ArchOptions {
                        filters: filters(&query, FilterOptions::default())?,
                        expanded_containers,
                        reduce: query.flag("reduce"),
                        expand_cross_edges: query.flag("expand_cross"),
                        scope,
                        tree_mode,
                        inline_samples: query.flag_or("inline_samples", false),
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/flow") => {
                let entry = query
                    .get("entry")
                    .map(str::trim)
                    .filter(|entry| !entry.is_empty())
                    .map(|entry| self.resolve(entry))
                    .transpose()?;
                if let Some(entry) = &entry
                    && self.graph.node(entry).is_some_and(|node| {
                        !matches!(node.kind, NodeKind::Function | NodeKind::Method)
                    })
                {
                    return Err(ApiError::new(400, "entry 必须是函数或方法"));
                }
                let granularity = match query.get("granularity").unwrap_or("group") {
                    "group" => FlowLaneGranularity::Group,
                    "file" => FlowLaneGranularity::File,
                    _ => return Err(ApiError::new(400, "granularity 仅支持 group/file")),
                };
                let defaults = FilterOptions {
                    hide_tests: true,
                    relations: vec![Relation::Calls],
                    ..FilterOptions::default()
                };
                let view = entry_flow_view(
                    &self.graph,
                    entry.as_ref(),
                    &FlowOptions {
                        filters: filters(&query, defaults)?,
                        lane_granularity: granularity,
                        max_depth: query.usize("max_depth", 5)?,
                        max_steps: query.usize("max_steps", 120)?,
                        max_nodes: query.usize("max_nodes", 80)?,
                        max_visited: query.usize("max_visited", 5_000)?,
                        collapse_same_lane: query.flag("collapse_same_lane"),
                        collapse_fanout_over: query.usize("collapse_fanout_over", 25)?,
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/domain") => {
                let defaults = FilterOptions {
                    hide_tests: true,
                    ..FilterOptions::default()
                };
                let view = domain_model_view(
                    &self.graph,
                    &DomainOptions {
                        filters: filters(&query, defaults)?,
                        scope: query
                            .get("scope")
                            .map(str::trim)
                            .filter(|scope| !scope.is_empty())
                            .map(str::to_string),
                        limit: query.usize("limit", 80)?,
                        hide_isolated: query.flag_or("hide_isolated", true),
                        hide_scaffolding: query.flag_or("hide_scaffolding", true),
                        include_signature_refs: query.flag("include_signature_refs"),
                        hide_third_party: query.flag_or("hide_third_party", true),
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/contracts") => {
                let defaults = ContractOptions::default();
                let view = contracts_view(
                    &self.graph,
                    &ContractOptions {
                        filters: filters(&query, defaults.filters)?,
                        protocols: protocols(&query)?,
                        health: health(&query)?,
                        scope: query
                            .get("scope")
                            .map(str::trim)
                            .filter(|scope| !scope.is_empty())
                            .map(str::to_string),
                        path_prefix: query
                            .get("path_prefix")
                            .map(str::trim)
                            .filter(|prefix| !prefix.is_empty())
                            .map(str::to_string),
                        limit: query.usize("limit", DEFAULT_CONTRACT_LIMIT)?,
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/data") => {
                let defaults = DataModelOptions::default();
                let mode = match query
                    .get("mode")
                    .map(str::trim)
                    .filter(|mode| !mode.is_empty())
                    .unwrap_or("ownership")
                {
                    "ownership" => DataViewMode::Ownership,
                    "erd" => DataViewMode::Erd,
                    _ => return Err(ApiError::new(400, "mode 仅支持 ownership/erd")),
                };
                let view = data_model_view(
                    &self.graph,
                    &DataModelOptions {
                        filters: filters(&query, defaults.filters)?,
                        mode,
                        focus_table: query
                            .get("focus_table")
                            .map(str::trim)
                            .filter(|focus| !focus.is_empty())
                            .map(str::to_string),
                        scope: query
                            .get("scope")
                            .map(str::trim)
                            .filter(|scope| !scope.is_empty())
                            .map(str::to_string),
                        shared_writes_only: query.flag("shared_writes_only"),
                        erd_hops: query.usize("erd_hops", DEFAULT_ERD_HOPS)?,
                        limit: query.usize("limit", DEFAULT_DATA_LIMIT)?,
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/contributing") => {
                let src = query.required("src")?;
                let dst = query.required("dst")?;
                let tree_mode = tree_mode(&query)?;
                let spec = if tree_mode == HierarchyTreeMode::LogicalDomain {
                    self.current_spec()?
                } else {
                    None
                };
                let view = contributing_view_with_spec(
                    &self.graph,
                    spec.as_ref(),
                    src,
                    dst,
                    &ContributingOptions {
                        filters: filters(&query, FilterOptions::default())?,
                        scope: non_empty(&query, "scope"),
                        tree_mode,
                        edge_ids: edge_ids(&query)?,
                        limit: query.usize("limit", 100)?.clamp(1, 500),
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/butterfly") => {
                let target = query
                    .get("target")
                    .filter(|target| !target.is_empty())
                    .map(|target| self.resolve(target))
                    .transpose()?;
                let defaults = FilterOptions {
                    relations: vec![Relation::Calls],
                    ..FilterOptions::default()
                };
                let view = butterfly_view(
                    &self.graph,
                    target.as_ref(),
                    &ButterflyOptions {
                        filters: filters(&query, defaults)?,
                        hops_in: query.usize("hops_in", 1)?.min(3),
                        hops_out: query.usize("hops_out", 1)?.min(3),
                        limit: query.usize("limit", 50)?.clamp(1, 500),
                        type_model_only: query.flag("type_only"),
                        ..ButterflyOptions::default()
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/path") => {
                let from = self.resolve(query.required("from")?)?;
                let to = self.resolve(query.required("to")?)?;
                let view = trace_paths(
                    &self.graph,
                    &from,
                    &to,
                    &query.relations(vec![Relation::Calls]),
                    &QueryOptions {
                        depth: query.usize("depth", 4)?.clamp(1, 4),
                        limit: query.usize("limit", 50)?.clamp(1, 200),
                        ..QueryOptions::default()
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/dsm") => {
                let granularity = match query.get("granularity").unwrap_or("group") {
                    "package" => DsmGranularity::Package,
                    "group" => DsmGranularity::Group,
                    "directory" => DsmGranularity::Directory,
                    "file" => DsmGranularity::File,
                    _ => {
                        return Err(ApiError::new(
                            400,
                            "granularity 仅支持 package/group/directory/file",
                        ));
                    }
                };
                let sequencing = match query.get("sequencing").unwrap_or("component_partition") {
                    "component_partition" => DsmSequencing::ComponentPartition,
                    "aeap_banding" => DsmSequencing::AeapBanding,
                    "alap_banding" => DsmSequencing::AlapBanding,
                    _ => {
                        return Err(ApiError::new(
                            400,
                            "sequencing 仅支持 component_partition/aeap_banding/alap_banding",
                        ));
                    }
                };
                let scope = query
                    .get("scope")
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                let view = dsm_view(
                    &self.graph,
                    &DsmOptions {
                        filters: filters(&query, FilterOptions::default())?,
                        granularity,
                        // 默认全量不截断，上限统一由核心 `DSM_MAX_LIMIT` 把控。
                        limit: query.usize("limit", 0)?,
                        scope,
                        sequencing,
                        indirect: query.flag("indirect"),
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/treemap") => {
                let mode = match query.get("mode").unwrap_or("physical") {
                    "physical" | "physical_distribution" => TreemapMode::PhysicalDistribution,
                    "logical" | "logical_domain_hotspot" => TreemapMode::LogicalDomainHotspot,
                    _ => return Err(ApiError::new(400, "mode 仅支持 physical/logical")),
                };
                let spec = self.current_spec()?;
                let view = treemap_view_with_spec(
                    &self.graph,
                    &self.graph_file,
                    spec.as_ref(),
                    &TreemapOptions {
                        filters: filters(&query, FilterOptions::default())?,
                        mode,
                        ..TreemapOptions::default()
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/domains") => {
                let spec = self.current_spec()?;
                let output =
                    compute_domains_with_spec(&self.graph, spec.as_ref(), &domain_options(&query)?);
                Ok(ApiResponse::json(200, output.view))
            }
            ("GET", "/api/view/alignment") => {
                let spec = self.current_spec()?;
                let output =
                    compute_domains_with_spec(&self.graph, spec.as_ref(), &domain_options(&query)?);
                Ok(ApiResponse::json(200, domain_alignment_view(&output.view)))
            }
            ("GET", "/api/arch/spec") => {
                let path = self.root.join(ARCH_SPEC_FILE);
                let (text, spec, sha256) = match fs::read_to_string(&path) {
                    Ok(text) => {
                        let spec = parse_arch_spec(&text)
                            .map_err(|error| ApiError::new(400, error.to_string()))?;
                        let sha256 = sha256_hex(text.as_bytes());
                        (text, spec, sha256)
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        // 零配置仓库也能从审计队列预览/创建首份 v2 文件。
                        (String::new(), ArchSpec::default(), "new".to_string())
                    }
                    Err(error) => {
                        return Err(ApiError::new(
                            500,
                            format!("读取 {ARCH_SPEC_FILE} 失败: {error}"),
                        ));
                    }
                };
                self.store_spec(&sha256, spec.clone())?;
                Ok(ApiResponse::json(
                    200,
                    json!({
                        "toml": text,
                        "spec": spec,
                        "sha256": sha256,
                        "writable": self.allow_write,
                    }),
                ))
            }
            ("POST", "/api/arch/spec/preview-diff") => {
                let assignments = parse_assignments(body)?;
                let patch = human_patch(&assignments);
                let path = self.root.join(ARCH_SPEC_FILE);
                let current = match fs::read_to_string(&path) {
                    Ok(text) => Some(text),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => return Err(ApiError::new(500, error.to_string())),
                };
                let preview = preview_arch_patch(current.as_deref(), &patch)
                    .map_err(|error| ApiError::new(400, error.to_string()))?;
                Ok(ApiResponse::json(200, preview))
            }
            ("PUT", "/api/arch/spec") => {
                if !self.allow_write {
                    return Err(ApiError::new(
                        403,
                        "Bridge 默认只读；请用 `karta viz --allow-write` 显式启动后再写回",
                    ));
                }
                let expected = if_match
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| ApiError::new(428, "缺少 If-Match SHA-256 请求头"))?;
                let assignments = parse_assignments(body)?;
                let patch = human_patch(&assignments);
                let path = self.writable_arch_path()?;
                // 整个「读盘 → If-Match 校验 → 原子替换 → 内存 spec 更新」在同一临界区里完成：
                // 同一份 If-Match 的并发写回只有一个能成功，其余必须拿到 412 而不是各写一遍。
                let _guard = self
                    .arch_write
                    .lock()
                    .map_err(|_| ApiError::new(500, "架构配置写锁已中毒"))?;
                let result =
                    apply_arch_patch_atomic(&path, expected, &patch).map_err(
                        |error| match error {
                            KartaError::PreconditionFailed(_) => {
                                ApiError::new(412, error.to_string())
                            }
                            KartaError::Config(_) => ApiError::new(400, error.to_string()),
                            _ => ApiError::new(500, error.to_string()),
                        },
                    )?;
                self.store_spec(&result.sha256, result.spec.clone())?;
                Ok(ApiResponse::json(200, result))
            }
            ("GET", "/api/view/cluster") => {
                let defaults = ClusterOptions::default();
                let resolution = match query.get("resolution").map(str::trim) {
                    Some(raw) if !raw.is_empty() => raw
                        .parse::<f64>()
                        .map_err(|_| ApiError::new(400, "resolution 必须是数字"))?,
                    _ => defaults.resolution,
                };
                let view = cluster_view(
                    &self.graph,
                    &ClusterOptions {
                        filters: filters(&query, defaults.filters)?,
                        resolution,
                        hide_isolated: query.flag_or("hide_isolated", defaults.hide_isolated),
                        min_cluster_size: query
                            .usize("min_cluster_size", defaults.min_cluster_size)?,
                        max_files: query.usize("max_files", defaults.max_files)?,
                        limit: query.usize("limit", defaults.limit)?,
                        max_iterations: defaults.max_iterations,
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/reflexion") => {
                // 配置文件只从工作区根读取;缺失是正常状态(零配置仓库直接进聚类模式)。
                let Some(path) = find_arch_spec(&self.root) else {
                    return Ok(ApiResponse::json(
                        200,
                        json!({
                            "configured": false,
                            "config_path": ARCH_SPEC_FILE,
                            "view": Value::Null,
                            "error": Value::Null,
                            "hints": [format!(
                                "工作区根没有 {ARCH_SPEC_FILE};先运行 `karta arch init` 生成草案,或继续使用业务域聚类模式"
                            )],
                        }),
                    ));
                };
                let spec =
                    load_arch_spec(&path).map_err(|error| ApiError::new(400, error.to_string()))?;
                let defaults = ReflexionOptions::default();
                let view = reflexion_view(
                    &self.graph,
                    &spec,
                    &ReflexionOptions {
                        filters: filters(&query, defaults.filters)?,
                        scope: query
                            .get("scope")
                            .map(str::trim)
                            .filter(|scope| !scope.is_empty())
                            .map(str::to_string),
                        violations_only: query.flag("violations_only"),
                        limit: query.usize("limit", DEFAULT_REFLEXION_LIMIT)?,
                        max_files: query.usize("max_files", DEFAULT_MODULE_FILES)?,
                        max_unmapped: query.usize("max_unmapped", DEFAULT_UNMAPPED_LIMIT)?,
                    },
                );
                Ok(ApiResponse::json(
                    200,
                    json!({
                        "configured": true,
                        "config_path": ARCH_SPEC_FILE,
                        "view": view,
                        "error": Value::Null,
                        "hints": Vec::<String>::new(),
                    }),
                ))
            }
            ("GET", "/api/view/events") => {
                let defaults = EventsOptions::default();
                let view = events_view(
                    &self.graph,
                    &EventsOptions {
                        filters: filters(&query, defaults.filters)?,
                        brokers: event_brokers(&query)?,
                        health: event_health(&query)?,
                        scope: query
                            .get("scope")
                            .map(str::trim)
                            .filter(|scope| !scope.is_empty())
                            .map(str::to_string),
                        topic_prefix: query
                            .get("topic_prefix")
                            .map(str::trim)
                            .filter(|prefix| !prefix.is_empty())
                            .map(str::to_string),
                        limit: query.usize("limit", defaults.limit)?,
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/export") => {
                let view = ExportView::from_token(query.required("view")?).ok_or_else(|| {
                    ApiError::new(
                        400,
                        "view 只支持 architecture/flow/domain/butterfly/path/dsm/treemap/contracts/data_model/reflexion/events",
                    )
                })?;
                let format = ExportFormat::from_token(query.get("format").unwrap_or("mermaid"))
                    .ok_or_else(|| ApiError::new(400, "format 只支持 mermaid/d2/likec4"))?;
                let request = ExportRequest {
                    format,
                    title: query
                        .get("title")
                        .map(str::trim)
                        .filter(|title| !title.is_empty())
                        .map(str::to_string),
                    max_nodes: query.usize("max_nodes", 300)?,
                    max_edges: query.usize("max_edges", 800)?,
                };
                let options = ExportViewOptions {
                    focus: non_empty(&query, "focus"),
                    to: non_empty(&query, "to"),
                    scope: non_empty(&query, "scope"),
                    mode: non_empty(&query, "mode"),
                    reduce: query.flag("reduce"),
                    expand: query
                        .get("expand")
                        .map(|raw| {
                            raw.split(',')
                                .map(str::trim)
                                .filter(|value| !value.is_empty())
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    topic_prefix: non_empty(&query, "topic_prefix"),
                    depth: query.usize("depth", 4)?,
                    hops_in: query.usize("hops_in", 2)?,
                    hops_out: query.usize("hops_out", 2)?,
                };
                let spec = if view == ExportView::Reflexion {
                    let root = Path::new(&self.graph_file.root);
                    let path = find_arch_spec(root).ok_or_else(|| {
                        ApiError::new(400, "没找到 karta.arch.toml;先 `karta arch init`")
                    })?;
                    Some(load_arch_spec(&path).map_err(|error| {
                        ApiError::new(400, format!("读取规则文件失败: {error}"))
                    })?)
                } else {
                    None
                };
                let document = export_view(
                    &self.graph,
                    &self.graph_file,
                    view,
                    &request,
                    &options,
                    spec.as_ref(),
                )
                .map_err(|error| ApiError::new(400, error))?;
                Ok(ApiResponse::json(200, document))
            }
            ("GET", "/api/overlay/audit") => Ok(ApiResponse::json(
                200,
                audit_overlay(&self.graph, &self.graph_file, &self.manifest),
            )),
            ("POST", "/api/overlay/impact") => {
                let value: Value = serde_json::from_str(body)
                    .map_err(|error| ApiError::new(400, format!("JSON 无效: {error}")))?;
                let values = value
                    .get("targets")
                    .and_then(Value::as_array)
                    .ok_or_else(|| ApiError::new(400, "缺少 targets 字符串数组"))?;
                let mut targets = Vec::new();
                for value in values {
                    let target = value
                        .as_str()
                        .ok_or_else(|| ApiError::new(400, "targets 必须是字符串数组"))?;
                    match self.resolve(target) {
                        Ok(target) => targets.push(target),
                        // git diff 常含未纳入索引的文件；这些文件没有图内波及面。
                        Err(_) if target.starts_with("file:") => continue,
                        Err(error) => return Err(error),
                    }
                }
                let depth = value
                    .get("depth")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize)
                    .unwrap_or(3);
                let limit = value
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize)
                    .unwrap_or(50);
                Ok(ApiResponse::json(
                    200,
                    impact_overlay(&self.graph, &targets, depth, limit),
                ))
            }
            ("GET", "/api/git-diff") => Ok(ApiResponse::json(200, self.git_diff())),
            ("GET", "/api/arch/draft") => {
                // 草案只读生成:不写磁盘,由用户复制或 `karta arch init` 落盘。
                let defaults = ClusterOptions::default();
                let resolution = match query.get("resolution").map(str::trim) {
                    Some(raw) if !raw.is_empty() => raw
                        .parse::<f64>()
                        .map_err(|_| ApiError::new(400, "resolution 必须是数字"))?,
                    _ => defaults.resolution,
                };
                let draft = arch_init_draft(
                    &self.graph,
                    &ArchInitOptions {
                        cluster: ClusterOptions {
                            filters: filters(&query, defaults.filters.clone())?,
                            resolution,
                            min_cluster_size: query
                                .usize("min_cluster_size", defaults.min_cluster_size)?,
                            hide_isolated: true,
                            ..defaults
                        },
                        max_modules: query.usize("max_modules", 40)?,
                        max_rules: query.usize("max_rules", 400)?,
                    },
                );
                Ok(ApiResponse::json(
                    200,
                    json!({
                        "content": draft,
                        "modules": draft.lines().filter(|line| line.starts_with("[domains.")).count(),
                        "format": "toml",
                    }),
                ))
            }
            ("GET", "/api/source") => self.source(&query),
            _ => Err(ApiError::new(404, "未知 API 或方法")),
        }
    }

    /// 每次读取都按磁盘原文 SHA-256 校验内存缓存，外部修改立即失效。
    fn current_spec(&self) -> Result<Option<ArchSpec>, ApiError> {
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

    fn store_spec(&self, sha256: &str, spec: ArchSpec) -> Result<(), ApiError> {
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

    /// 写回目标路径：固定 `<root>/karta.arch.toml`，父目录必须是规范根，文件本身不得是符号链接。
    fn writable_arch_path(&self) -> Result<PathBuf, ApiError> {
        let path = self.root.join(ARCH_SPEC_FILE);
        let root = fs::canonicalize(&self.root)
            .map_err(|error| ApiError::new(500, format!("工作区根不可用: {error}")))?;
        if root != self.root {
            return Err(ApiError::new(403, "工作区根已被替换为符号链接，拒绝写回"));
        }
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(ApiError::new(403, "拒绝通过符号链接写回 karta.arch.toml"));
        }
        Ok(path)
    }

    fn resolve(&self, value: &str) -> Result<String, ApiError> {
        resolve_target(&self.graph, value).map_err(|error| ApiError::new(400, error.to_string()))
    }

    fn source(&self, query: &Query) -> Result<ApiResponse, ApiError> {
        let file = query.required("file")?.replace('\\', "/");
        let relative = safe_relative(&file)?;
        let candidate = self.root.join(&relative);
        let canonical = fs::canonicalize(&candidate).map_err(|error| {
            let status = if error.kind() == std::io::ErrorKind::NotFound {
                404
            } else {
                400
            };
            ApiError::new(status, format!("源码路径无效: {error}"))
        })?;
        if !canonical.starts_with(&self.root) || !canonical.is_file() {
            return Err(ApiError::new(403, "源码路径逃逸工作区或不是文件"));
        }
        let bytes = fs::read(&canonical)
            .map_err(|error| ApiError::new(400, format!("源码读取失败: {error}")))?;
        let text = String::from_utf8_lossy(&bytes);
        let all_lines: Vec<&str> = text.lines().collect();
        let start = query.usize("start", 1)?.max(1);
        let default_end = start.saturating_add(MAX_SOURCE_WINDOW_LINES - 1);
        let requested_end = query.usize("end", default_end)?;
        if requested_end < start {
            return Err(ApiError::new(400, "end 不能小于 start"));
        }
        let end = requested_end.min(default_end);
        let first_index = start.saturating_sub(1).min(all_lines.len());
        let end_index = end.min(all_lines.len()).max(first_index);
        let lines: Vec<Value> = all_lines[first_index..end_index]
            .iter()
            .enumerate()
            .map(|(index, text)| json!({"number": first_index + index + 1, "text": text}))
            .collect();
        let actual_end = if lines.is_empty() {
            first_index
        } else {
            first_index + lines.len()
        };
        let joined = all_lines[first_index..end_index].join("\n");
        Ok(ApiResponse::json(
            200,
            json!({
                "file": relative.to_string_lossy().replace('\\', "/"),
                "start": start,
                "end": actual_end,
                "total_lines": all_lines.len(),
                "truncated": actual_end < all_lines.len(),
                "lines": lines,
                "text": joined,
            }),
        ))
    }

    fn git_diff(&self) -> Value {
        let output = Command::new("git")
            .arg("-C")
            .arg(display_path(&self.root))
            .args(["diff", "--name-only", "-z"])
            .output();
        let Ok(output) = output else {
            return json!({"files": [], "available": false});
        };
        if !output.status.success() {
            return json!({"files": [], "available": false});
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut files: Vec<String> = text
            .split('\0')
            .filter(|file| !file.is_empty())
            .map(|file| file.replace('\\', "/"))
            .collect();
        files.sort();
        files.dedup();
        json!({"files": files, "available": true})
    }

    fn static_resource(&self, target: &str) -> Result<ApiResponse, ApiError> {
        let Some(root) = &self.static_dir else {
            return Ok(ApiResponse::bytes(
                200,
                "text/html; charset=utf-8".into(),
                br#"<!doctype html><meta charset="utf-8"><title>karta</title><main><h1>karta Bridge</h1><p>API ready. Build web/ or pass --dev-ui.</p></main>"#.to_vec(),
            ));
        };
        let raw_path = target.split_once('?').map_or(target, |(path, _)| path);
        let decoded = percent_decode(raw_path)?;
        let trimmed = decoded.trim_start_matches('/');
        let requested = if trimmed.is_empty() {
            "index.html"
        } else {
            trimmed
        };
        let relative = safe_relative(requested)?;
        let mut path = root.join(&relative);
        if !path.is_file() && path.extension().is_none() {
            path = root.join("index.html");
        }
        let canonical =
            fs::canonicalize(&path).map_err(|_| ApiError::new(404, "静态资源不存在"))?;
        if !canonical.starts_with(root) || !canonical.is_file() {
            return Err(ApiError::new(403, "静态资源路径逃逸"));
        }
        let body = fs::read(&canonical)
            .map_err(|error| ApiError::new(500, format!("静态资源读取失败: {error}")))?;
        Ok(ApiResponse::bytes(200, mime(&canonical).to_string(), body))
    }
}

/// `brokers=kafka,bus` → 协议家族过滤;缺省为空(全部),未知值直接 400。
fn event_brokers(query: &Query) -> Result<Vec<EventBroker>, ApiError> {
    let Some(raw) = query.get("brokers") else {
        return Ok(Vec::new());
    };
    let mut brokers = Vec::new();
    for token in raw
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        let broker = EventBroker::from_token(&token.to_ascii_lowercase())
            .ok_or_else(|| ApiError::new(400, "brokers 仅支持 kafka/amqp/nats/redis/bus"))?;
        brokers.push(broker);
    }
    brokers.sort();
    brokers.dedup();
    Ok(brokers)
}

/// `health=connected,unconsumed` → 事件通道健康态过滤;未知值直接 400。
fn event_health(query: &Query) -> Result<Vec<EventChannelHealth>, ApiError> {
    let Some(raw) = query.get("health") else {
        return Ok(Vec::new());
    };
    let mut health = Vec::new();
    for token in raw
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        let state = match token.to_ascii_lowercase().as_str() {
            "connected" => EventChannelHealth::Connected,
            "unconsumed" => EventChannelHealth::Unconsumed,
            "orphan_consumer" => EventChannelHealth::OrphanConsumer,
            _ => {
                return Err(ApiError::new(
                    400,
                    "health 仅支持 connected/unconsumed/orphan_consumer",
                ));
            }
        };
        health.push(state);
    }
    health.sort();
    health.dedup();
    Ok(health)
}

#[derive(Deserialize)]
struct AssignmentsBody {
    assignments: Vec<DomainAssignment>,
}

fn parse_assignments(body: &str) -> Result<Vec<DomainAssignment>, ApiError> {
    let body: AssignmentsBody = serde_json::from_str(body)
        .map_err(|error| ApiError::new(400, format!("改派 JSON 无效: {error}")))?;
    if body.assignments.len() > 10_000 {
        return Err(ApiError::new(400, "单次最多提交 10000 条改派"));
    }
    for assignment in &body.assignments {
        safe_relative(&assignment.file)
            .map_err(|error| ApiError::new(400, format!("非法文件路径: {}", error.message)))?;
        if assignment.target.trim().is_empty() {
            return Err(ApiError::new(400, "改派 target 不能为空"));
        }
    }
    Ok(body.assignments)
}

fn tree_mode(query: &Query) -> Result<HierarchyTreeMode, ApiError> {
    match query.get("tree_mode").unwrap_or("physical") {
        "physical" => Ok(HierarchyTreeMode::Physical),
        "logical_domain" => Ok(HierarchyTreeMode::LogicalDomain),
        _ => Err(ApiError::new(
            400,
            "tree_mode 仅支持 physical/logical_domain",
        )),
    }
}

fn edge_ids(query: &Query) -> Result<Vec<u32>, ApiError> {
    let mut ids = Vec::new();
    for raw in query
        .get("edge_ids")
        .into_iter()
        .flat_map(|value| value.split(','))
    {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let id = raw
            .parse::<u32>()
            .map_err(|_| ApiError::new(400, "edge_ids 必须是逗号分隔的非负整数"))?;
        ids.push(id);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// 领域引擎参数：只消费过滤口径里的 `hide_tests`，其余保持默认。
///
/// 与 WASM `parse_domain_options` 同口径，避免 Bridge 与离线模式在同一份查询串下给出不同文件集。
fn domain_options(query: &Query) -> Result<DomainEngineOptions, ApiError> {
    let filters = filters(query, FilterOptions::default())?;
    Ok(DomainEngineOptions {
        include_tests: !filters.hide_tests,
        ..DomainEngineOptions::default()
    })
}

fn filters(query: &Query, mut defaults: FilterOptions) -> Result<FilterOptions, ApiError> {
    if query.get("hide_tests").is_some() {
        defaults.hide_tests = query.flag("hide_tests");
    }
    if query.get("extracted_only").is_some() {
        defaults.extracted_only = query.flag("extracted_only");
    }
    if query.get("include_type_only").is_some() {
        defaults.include_type_only = query.flag("include_type_only");
    }
    if query.get("include_build_dev").is_some() {
        defaults.include_build_dev = query.flag("include_build_dev");
    }
    if let Some(raw) = query.get("min_provenance") {
        defaults.min_provenance = Some(match raw {
            "exact_compiler" => Provenance::ExactCompiler,
            "contract_anchored" => Provenance::ContractAnchored,
            "static_normalized" => Provenance::StaticNormalized,
            "heuristic_ast" => Provenance::HeuristicAst,
            "speculative" => Provenance::Speculative,
            _ => {
                return Err(ApiError::new(
                    400,
                    "min_provenance 仅支持 exact_compiler/contract_anchored/static_normalized/heuristic_ast/speculative",
                ));
            }
        });
    }
    defaults.relations = query.relations(defaults.relations);
    Ok(defaults)
}

/// `protocols=http,mcp` → 协议过滤;缺省为空(全部),未知协议直接 400。
fn protocols(query: &Query) -> Result<Vec<ContractProtocol>, ApiError> {
    let Some(raw) = query.get("protocols") else {
        return Ok(Vec::new());
    };
    let mut protocols = Vec::new();
    for token in raw
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        let protocol = match token.to_ascii_lowercase().as_str() {
            "http" => ContractProtocol::Http,
            "rpc" => ContractProtocol::Rpc,
            "mcp" => ContractProtocol::Mcp,
            _ => return Err(ApiError::new(400, "protocols 仅支持 http/rpc/mcp")),
        };
        protocols.push(protocol);
    }
    protocols.sort();
    protocols.dedup();
    Ok(protocols)
}

/// `health=connected,dangling_client` → 健康态过滤;缺省为空(全部),未知值直接 400。
fn health(query: &Query) -> Result<Vec<ContractHealth>, ApiError> {
    let Some(raw) = query.get("health") else {
        return Ok(Vec::new());
    };
    let mut health = Vec::new();
    for token in raw
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        let value = match token.to_ascii_lowercase().as_str() {
            "connected" => ContractHealth::Connected,
            "dangling_client" => ContractHealth::DanglingClient,
            "orphan_server" => ContractHealth::OrphanServer,
            _ => {
                return Err(ApiError::new(
                    400,
                    "health 仅支持 connected/dangling_client/orphan_server",
                ));
            }
        };
        health.push(value);
    }
    health.sort();
    health.dedup();
    Ok(health)
}

fn safe_relative(file: &str) -> Result<PathBuf, ApiError> {
    if file.is_empty()
        || file.starts_with('/')
        || Path::new(file).is_absolute()
        || file.as_bytes().get(1) == Some(&b':')
    {
        return Err(ApiError::new(403, "路径必须是工作区内的相对路径"));
    }
    let mut relative = PathBuf::new();
    for component in Path::new(file).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(ApiError::new(403, "路径包含逃逸或绝对前缀"));
            }
        }
    }
    Ok(relative)
}

fn percent_decode(value: &str) -> Result<String, ApiError> {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                output.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = |byte| (byte as char).to_digit(16);
                let Some(high) = hex(bytes[index + 1]) else {
                    return Err(ApiError::new(400, "URL 百分号编码无效"));
                };
                let Some(low) = hex(bytes[index + 2]) else {
                    return Err(ApiError::new(400, "URL 百分号编码无效"));
                };
                output.push(((high << 4) | low) as u8);
                index += 3;
            }
            b'%' => return Err(ApiError::new(400, "URL 百分号编码无效")),
            byte => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(output).map_err(|_| ApiError::new(400, "URL 编码不是 UTF-8"))
}

fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};

    use karta_core::{
        Confidence, Edge, Graph, GraphFile, IndexManifest, LanguageCoverage, Node, NodeKind,
        Relation, UnresolvedRef,
    };
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn provenance_filter_is_parsed_and_validated() {
        let query = Query::parse("min_provenance=static_normalized&include_type_only=1").unwrap();
        let parsed_filters = filters(&query, FilterOptions::default()).unwrap();
        assert_eq!(
            parsed_filters.min_provenance,
            Some(Provenance::StaticNormalized)
        );
        assert!(parsed_filters.include_type_only);
        let invalid = Query::parse("min_provenance=unknown").unwrap();
        assert!(filters(&invalid, FilterOptions::default()).is_err());
    }

    fn fixture() -> (TempDir, Bridge) {
        fixture_with_static(None)
    }

    fn fixture_with_static(static_dir: Option<PathBuf>) -> (TempDir, Bridge) {
        let dir = tempfile::tempdir().unwrap();
        let main = "crates/a/src/main.rs";
        let lib = "crates/b/src/lib.rs";
        fs::create_dir_all(dir.path().join("crates/a/src")).unwrap();
        fs::create_dir_all(dir.path().join("crates/b/src")).unwrap();
        let mut main_source = "fn main() {\n    run();\n}\n".to_string();
        for index in 0..2050 {
            main_source.push_str(&format!("// line {index}\n"));
        }
        fs::write(dir.path().join(main), main_source).unwrap();
        fs::write(dir.path().join(lib), "pub fn run() {}\n").unwrap();

        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta(main, 2053, Some("rust")));
        graph.add_node(Node::file_with_meta(lib, 1, Some("rust")));
        for (id, label, file, line) in [
            ("crates/a/src/main.rs::main", "main", main, 1),
            ("crates/b/src/lib.rs::run", "run", lib, 1),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line + 1,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: format!("file:{file}"),
                dst: id.into(),
                relation: Relation::Contains,
                confidence: Confidence::Extracted,
                file: Some(file.into()),
                line,
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "crates/a/src/main.rs::main".into(),
            dst: "crates/b/src/lib.rs::run".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some(main.into()),
            line: 2,
        });
        for (name, line) in [("Order", 3), ("Item", 7)] {
            graph.add_node(Node {
                id: format!("{lib}::{name}"),
                label: name.into(),
                kind: NodeKind::Struct,
                file: lib.into(),
                line,
                end_line: line + 2,
                signature: Some(format!("pub struct {name}")),
                language: Some("rust".into()),
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: format!("{lib}::Order"),
            dst: format!("{lib}::Item"),
            relation: Relation::HasField,
            confidence: Confidence::Extracted,
            file: Some(lib.into()),
            line: 4,
        });
        let unresolved = UnresolvedRef {
            scope: Default::default(),
            provenance: Default::default(),
            src: "crates/a/src/main.rs::main".into(),
            relation: Relation::Calls,
            name: "missing".into(),
            qualifier: String::new(),
            file: main.into(),
            line: 3,
        };
        let root = fs::canonicalize(dir.path()).unwrap();
        let graph_file = GraphFile::from_parts(&graph, &display_path(&root), vec![unresolved]);
        let mut manifest = IndexManifest::new(&root, "rust");
        manifest.coverage.insert(
            "rust".into(),
            LanguageCoverage {
                files: 2,
                extracted: 2,
            },
        );
        manifest.coverage.insert(
            "ruby".into(),
            LanguageCoverage {
                files: 1,
                extracted: 0,
            },
        );
        let bridge = Bridge::from_parts(graph_file, manifest, static_dir).unwrap();
        (dir, bridge)
    }

    #[test]
    fn arch_write_api_enforces_read_only_etag_and_immediate_reload() {
        let (directory, bridge) = fixture();
        let blank = bridge.handle("GET", "/api/arch/spec", "");
        assert_eq!(blank.status, 200);
        let blank: Value = serde_json::from_slice(&blank.body).unwrap();
        assert_eq!(blank["sha256"], "new");
        assert_eq!(blank["spec"]["version"], 2);
        let config = r#"# 保留这条中文注释
version = 2
mode = "allowlist"
[domains.a]
include_globs = ["crates/a/**"]
[domains.b]
include_globs = ["crates/b/**"]
"#;
        let path = directory.path().join(ARCH_SPEC_FILE);
        fs::write(&path, config).unwrap();
        let body =
            r#"{"assignments":[{"file":"crates/a/src/main.rs","target":"b","locked":true}]}"#;
        let denied = bridge.handle_with_headers("PUT", "/api/arch/spec", body, Some("x"));
        assert_eq!(denied.status, 403);
        let preview = bridge.handle("POST", "/api/arch/spec/preview-diff", body);
        assert_eq!(preview.status, 200);
        let preview_json: Value = serde_json::from_slice(&preview.body).unwrap();
        assert!(
            preview_json["diff"]
                .as_str()
                .unwrap_or("")
                .contains("pinned_files")
        );

        let bridge = bridge.with_allow_write(true);
        let missing = bridge.handle_with_headers("PUT", "/api/arch/spec", body, None);
        assert_eq!(missing.status, 428);
        let stale = bridge.handle_with_headers("PUT", "/api/arch/spec", body, Some("stale"));
        assert_eq!(stale.status, 412);
        let etag = sha256_hex(config.as_bytes());
        let applied = bridge.handle_with_headers("PUT", "/api/arch/spec", body, Some(&etag));
        assert_eq!(
            applied.status,
            200,
            "{}",
            String::from_utf8_lossy(&applied.body)
        );
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("# 保留这条中文注释"));
        assert!(written.contains("pinned_files"));
        let domains = bridge.handle("GET", "/api/view/domains", "");
        assert_eq!(domains.status, 200);
        let view: Value = serde_json::from_slice(&domains.body).unwrap();
        assert!(
            view["domains"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|domain| {
                    domain["id"] == "b"
                        && domain["files"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|file| {
                                file["file"] == "crates/a/src/main.rs"
                                    && file["provenance_tier"] == "explicit_rule"
                            })
                })
        );
        let spec = bridge.handle("GET", "/api/arch/spec", "");
        assert_eq!(spec.status, 200);
        let spec: Value = serde_json::from_slice(&spec.body).unwrap();
        assert_eq!(spec["writable"], true);
        assert_eq!(
            spec["sha256"].as_str(),
            Some(sha256_hex(written.as_bytes()).as_str())
        );
    }

    /// 领域过滤夹具：一个生产文件 + 一个路径启发式的测试文件，用来核对过滤口径。
    fn domain_filter_fixture() -> (TempDir, Bridge) {
        let dir = tempfile::tempdir().unwrap();
        let main = "crates/a/src/main.rs";
        let test = "crates/a/tests/main_test.rs";
        fs::create_dir_all(dir.path().join("crates/a/src")).unwrap();
        fs::create_dir_all(dir.path().join("crates/a/tests")).unwrap();
        fs::write(dir.path().join(main), "fn main() {}\n").unwrap();
        fs::write(dir.path().join(test), "#[test]\nfn works() {}\n").unwrap();

        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta(main, 1, Some("rust")));
        graph.add_node(Node::file_with_meta(test, 2, Some("rust")));
        graph.add_node(Node {
            id: format!("{main}::main"),
            label: "main".into(),
            kind: NodeKind::Function,
            file: main.into(),
            line: 1,
            end_line: 1,
            signature: Some("fn main()".into()),
            language: Some("rust".into()),
        });
        for (src, dst, relation) in [
            (
                format!("file:{main}"),
                format!("{main}::main"),
                Relation::Contains,
            ),
            (
                format!("{main}::main"),
                format!("file:{test}"),
                Relation::References,
            ),
        ] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src,
                dst,
                relation,
                confidence: Confidence::Extracted,
                file: Some(main.into()),
                line: 1,
            });
        }
        let root = fs::canonicalize(dir.path()).unwrap();
        let graph_file = GraphFile::from_parts(&graph, &display_path(&root), vec![]);
        let manifest = IndexManifest::new(&root, "rust");
        let bridge = Bridge::from_parts(graph_file, manifest, None).unwrap();
        (dir, bridge)
    }

    /// 治理视图里的全部文件（业务域 + Dock）。
    fn domain_files(value: &Value) -> Vec<String> {
        value["domains"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(value["dock"].as_array().into_iter().flatten())
            .flat_map(|group| group["files"].as_array().cloned().unwrap_or_default())
            .filter_map(|file| file["file"].as_str().map(str::to_string))
            .collect()
    }

    /// Alluvial 左列文件总数（物理侧守恒口径）。
    fn alignment_file_count(value: &Value) -> u64 {
        value["left_nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|node| node["file_count"].as_u64().unwrap_or(0))
            .sum()
    }

    #[test]
    fn domains_view_defaults_to_hiding_tests_and_honours_hide_tests() {
        let (_directory, bridge) = domain_filter_fixture();
        let hidden = bridge.handle("GET", "/api/view/domains", "");
        assert_eq!(hidden.status, 200);
        let hidden: Value = serde_json::from_slice(&hidden.body).unwrap();
        assert_eq!(
            domain_files(&hidden),
            ["crates/a/src/main.rs"],
            "默认 hide_tests=true：测试文件不得进入领域视图"
        );

        let shown = bridge.handle("GET", "/api/view/domains?hide_tests=false", "");
        assert_eq!(shown.status, 200);
        let shown: Value = serde_json::from_slice(&shown.body).unwrap();
        let files = domain_files(&shown);
        assert!(
            files
                .iter()
                .any(|file| file == "crates/a/tests/main_test.rs"),
            "关闭 hide_tests 后应与 WASM 一样包含测试文件: {files:?}"
        );
    }

    #[test]
    fn alignment_view_defaults_to_hiding_tests_and_honours_hide_tests() {
        let (_directory, bridge) = domain_filter_fixture();
        let hidden = bridge.handle("GET", "/api/view/alignment", "");
        assert_eq!(hidden.status, 200);
        let hidden: Value = serde_json::from_slice(&hidden.body).unwrap();
        assert_eq!(alignment_file_count(&hidden), 1);

        let shown = bridge.handle("GET", "/api/view/alignment?hide_tests=false", "");
        assert_eq!(shown.status, 200);
        let shown: Value = serde_json::from_slice(&shown.body).unwrap();
        assert_eq!(
            alignment_file_count(&shown),
            2,
            "左右两列与 Ribbon 必须同样纳入测试文件"
        );
    }

    #[test]
    fn current_spec_cache_invalidates_on_external_edit_and_deletion() {
        let (directory, bridge) = fixture();
        let path = directory.path().join(ARCH_SPEC_FILE);
        let first = "version = 2\nmode = \"allowlist\"\n[domains.alpha]\ninclude_globs = [\"crates/a/**\"]\n";
        let second = "version = 2\nmode = \"allowlist\"\n[domains.beta]\ninclude_globs = [\"crates/a/**\"]\n";
        fs::write(&path, first).unwrap();
        let spec = bridge.current_spec().unwrap().expect("配置");
        assert_eq!(spec.domains[0].id, "alpha");

        // 外部直接改文件：缓存按原文 SHA-256 失效，绝不能继续回答旧配置。
        fs::write(&path, second).unwrap();
        let spec = bridge.current_spec().unwrap().expect("配置");
        assert_eq!(spec.domains[0].id, "beta");

        // 文件被删掉后回到零配置，缓存不能凭空留下上一份。
        fs::remove_file(&path).unwrap();
        assert!(bridge.current_spec().unwrap().is_none());
    }

    /// 同一份 `If-Match` 的并发写回只能有一个成功：其余必须收到 412，而不是各写一遍。
    #[test]
    fn concurrent_writes_with_the_same_etag_have_exactly_one_winner() {
        use std::sync::{Arc, Barrier};

        let (directory, bridge) = fixture();
        let config = r#"version = 2
mode = "allowlist"
[domains.a]
include_globs = ["crates/a/**"]
[domains.b]
include_globs = ["crates/b/**"]
"#;
        let path = directory.path().join(ARCH_SPEC_FILE);
        fs::write(&path, config).unwrap();
        let bridge = Arc::new(bridge.with_allow_write(true));
        let etag = sha256_hex(config.as_bytes());
        let body = r#"{"assignments":[{"file":"crates/a/src/main.rs","target":"b"}]}"#;
        let barrier = Arc::new(Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let bridge = Arc::clone(&bridge);
                let barrier = Arc::clone(&barrier);
                let etag = etag.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    bridge
                        .handle_with_headers("PUT", "/api/arch/spec", body, Some(&etag))
                        .status
                })
            })
            .collect();
        let statuses: Vec<u16> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(
            statuses.iter().filter(|status| **status == 200).count(),
            1,
            "{statuses:?}"
        );
        assert!(
            statuses.iter().all(|status| matches!(status, 200 | 412)),
            "{statuses:?}"
        );

        // 落盘结果仍是合法 v2 配置，且改派真的生效（旧域不再抢占 pin）。
        let spec = parse_arch_spec(&fs::read_to_string(&path).unwrap()).expect("写回后配置合法");
        assert!(
            spec.domain("b")
                .is_some_and(|domain| domain.pins("crates/a/src/main.rs"))
        );
        assert!(!spec.domain("a").expect("a 域").pins("crates/a/src/main.rs"));
    }

    fn decode_chunked(mut raw: &str) -> String {
        let mut out = String::new();
        loop {
            let (size_line, rest) = raw.split_once("\r\n").expect("chunk size 行");
            let hex_size = size_line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(hex_size, 16).expect("合法十六进制 chunk 长度");
            if size == 0 {
                break;
            }
            let (chunk, after_chunk) = rest.split_at(size);
            out.push_str(chunk);
            raw = after_chunk.strip_prefix("\r\n").expect("chunk 结尾 CRLF");
        }
        out
    }

    fn request(address: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value) {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        stream.flush().unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let (head, raw_body) = raw.split_once("\r\n\r\n").expect("HTTP 响应分节");
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse().ok())
            .expect("HTTP 状态");
        let is_chunked = head.lines().any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
            })
        });
        let decoded = if is_chunked {
            decode_chunked(raw_body)
        } else {
            raw_body.to_string()
        };
        (status, serde_json::from_str(&decoded).expect("JSON 响应"))
    }

    /// 一个读不动的客户端不能把整个只读服务拖死：大响应的写出不得占住顺序服务循环。
    #[test]
    fn stalled_large_response_does_not_block_other_requests() {
        use std::io::{Read as _, Write as _};

        let static_dir = tempfile::tempdir().unwrap();
        // 远超 socket 缓冲区，服务端必须等对端继续读取才能把响应写完。
        fs::write(
            static_dir.path().join("big.json"),
            vec![b'x'; 8 * 1024 * 1024],
        )
        .unwrap();
        let (_workspace, bridge) = fixture_with_static(Some(static_dir.path().to_path_buf()));
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();

        let mut stalled = TcpStream::connect(address).unwrap();
        write!(
            stalled,
            "GET /big.json HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut prefix = [0_u8; 1024];
        stalled.read_exact(&mut prefix).unwrap();
        // 之后不再读取：接收窗口逐渐归零，写出会阻塞在对端身上。

        let (status, _) = request(address, "GET", "/api/status", "");
        assert_eq!(status, 200, "慢客户端的大响应不应阻塞其他请求");
        drop(stalled);
    }

    #[test]
    fn all_bridge_endpoints_serve_real_graph_data() {
        let (_dir, bridge) = fixture();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();
        let requests = [
            ("GET", "/api/status", ""),
            ("GET", "/api/search?q=run&limit=10", ""),
            ("GET", "/api/view/arch?expanded=&reduce=false", ""),
            (
                "GET",
                "/api/view/contributing?src=crates/a&dst=crates/b&limit=10",
                "",
            ),
            (
                "GET",
                "/api/view/butterfly?target=main&hops_in=0&hops_out=1",
                "",
            ),
            (
                "GET",
                "/api/view/path?from=main&to=run&depth=2&limit=10",
                "",
            ),
            ("GET", "/api/view/dsm?hide_tests=false", ""),
            ("GET", "/api/view/treemap", ""),
            ("GET", "/api/overlay/audit", ""),
            (
                "POST",
                "/api/overlay/impact",
                "{\"targets\":[\"run\",\"file:unindexed.txt\"],\"depth\":2,\"limit\":20}",
            ),
            ("GET", "/api/git-diff", ""),
            (
                "GET",
                "/api/source?file=crates/a/src/main.rs&start=1&end=3000",
                "",
            ),
            ("GET", "/api/view/flow?granularity=group", ""),
            ("GET", "/api/view/domain?scope=crates/b&hide_isolated=1", ""),
            ("GET", "/api/view/contracts?limit=10", ""),
            ("GET", "/api/view/data?mode=ownership&limit=10", ""),
            ("GET", "/api/view/cluster?resolution=1", ""),
            ("GET", "/api/view/reflexion", ""),
            ("GET", "/api/arch/draft?resolution=1&min_cluster_size=2", ""),
            // 追加在末尾:下标断言与顺序绑定,新端点不许挤动已有响应。
            ("GET", "/api/view/events?limit=10", ""),
            ("GET", "/api/export?view=events&format=mermaid", ""),
        ];
        let mut responses = Vec::new();
        for (method, path, body) in requests {
            let (status, value) = request(address, method, path, body);
            assert_eq!(status, 200, "{method} {path}: {value}");
            responses.push(value);
        }
        let (status, unindexed) = request(
            address,
            "POST",
            "/api/overlay/impact",
            "{\"targets\":[\"file:unindexed.txt\"],\"depth\":2,\"limit\":20}",
        );
        assert_eq!(status, 200);
        assert_eq!(unindexed["nodes"].as_array().map(Vec::len), Some(0));
        assert_eq!(responses[0]["state"], "ready");
        assert!(responses[0]["coverage"]["rust"].is_object());
        assert_eq!(responses[1]["hits"][0]["label"], "run");
        assert!(
            responses[2]["nodes"]
                .as_array()
                .is_some_and(|nodes| !nodes.is_empty())
        );
        assert_eq!(
            responses[3]["packages"][0]["file_pairs"][0]["callsites"][0]["line"],
            2
        );
        assert!(
            responses[4]["nodes"]
                .as_array()
                .is_some_and(|nodes| !nodes.is_empty())
        );
        assert_eq!(responses[5]["reachable"], true);
        assert_eq!(responses[5]["edges"][0]["file"], "crates/a/src/main.rs");
        assert!(!responses[6]["items"].as_array().unwrap().is_empty());
        assert!(!responses[7]["roots"].as_array().unwrap().is_empty());
        assert_eq!(responses[8]["coverage"]["ruby"]["extracted"], 0);
        assert!(!responses[9]["nodes"].as_array().unwrap().is_empty());
        assert_eq!(responses[10]["available"], false);
        assert_eq!(responses[11]["lines"].as_array().unwrap().len(), 2000);
        assert_eq!(responses[11]["truncated"], true);
        assert_eq!(responses[12]["candidates"][0]["label"], "main");
        assert_eq!(responses[12]["entry"], Value::Null);
        assert_eq!(responses[13]["fallback_from_references"], false);
        assert_eq!(responses[13]["edges"][0]["kind"], "has_field");
        assert_eq!(responses[14]["summary"]["total_endpoints"], 0);
        assert_eq!(responses[15]["summary"]["total_tables"], 0);
        assert_eq!(responses[15]["mode"], "ownership");
        assert_eq!(responses[15]["tables"].as_array().map(Vec::len), Some(0));
        assert!(
            responses[15]["hints"][0]
                .as_str()
                .is_some_and(|hint| hint.contains("没有扫描到数据库表")),
            "无表的仓库要给诚实空态说明"
        );
        assert_eq!(responses[16]["summary"]["file_count"], 2);
        assert_eq!(responses[16]["clusters"].as_array().map(Vec::len), Some(1));
        assert_eq!(responses[16]["clusters"][0]["file_count"], 2);
        // 没有 karta.arch.toml 时是明确的未配置状态,不是 500 / 空视图。
        assert_eq!(responses[17]["configured"], false);
        assert!(
            responses[17]["hints"][0]
                .as_str()
                .is_some_and(|hint| hint.contains("arch init")),
            "{}",
            responses[17]
        );
        assert!(
            responses[18]["content"].as_str().is_some_and(
                |content| content.contains("[domains.") && content.contains("version = 2")
            ),
            "{}",
            responses[18]
        );

        let (flow_status, flow) = request(
            address,
            "GET",
            "/api/view/flow?entry=main&granularity=file&max_depth=4",
            "",
        );
        assert_eq!(flow_status, 200);
        assert_eq!(flow["entry"]["label"], "main");
        assert_eq!(flow["steps"][0]["line"], 2);
        assert_eq!(flow["steps"][0]["cross_lane"], true);

        let (tail_status, tail) = request(
            address,
            "GET",
            "/api/source?file=crates/a/src/main.rs&start=2001&end=3000",
            "",
        );
        assert_eq!(tail_status, 200);
        assert_eq!(tail["lines"].as_array().unwrap().len(), 53);
        assert_eq!(tail["truncated"], false);
        assert_eq!(tail["total_lines"], 2053);
    }

    #[test]
    fn contracts_api_reports_health_and_honours_filters() {
        let (_dir, bridge) = contracts_fixture();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();

        let (status, all) = request(address, "GET", "/api/view/contracts", "");
        assert_eq!(status, 200, "{all}");
        assert_eq!(all["summary"]["total_endpoints"], 4);
        assert_eq!(all["summary"]["connected_count"], 1);
        assert_eq!(all["summary"]["dangling_client_count"], 1);
        assert_eq!(all["summary"]["orphan_server_count"], 2);
        assert_eq!(all["total_count"], 4);
        assert_eq!(all["truncated"], false);
        // 协议(HTTP→RPC→MCP)+ 路径序,稳定可复现。
        let order: Vec<&str> = all["endpoints"]
            .as_array()
            .map(|cards| {
                cards
                    .iter()
                    .filter_map(|card| card["id"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            order,
            vec![
                "endpoint:http:POST:/api/missing",
                "endpoint:http:GET:/api/view/arch",
                "endpoint:rpc:demo.Api/Ping",
                "endpoint:mcp:query_contracts",
            ]
        );
        assert_eq!(all["endpoints"][0]["health"], "dangling_client");
        assert_eq!(all["endpoints"][0]["signature"], "unresolved_endpoint");
        assert_eq!(all["endpoints"][1]["health"], "connected");
        assert_eq!(all["endpoints"][1]["caller_count"], 1);
        assert_eq!(all["endpoints"][1]["handler_count"], 1);
        assert_eq!(all["parties"][0]["side"], "client");
        assert_eq!(all["parties"][0]["container_id"], "container:web");
        let call_edge = all["edges"]
            .as_array()
            .and_then(|edges| {
                edges.iter().find(|edge| {
                    edge["relation"] == "calls_endpoint"
                        && edge["dst"] == "endpoint:http:GET:/api/view/arch"
                })
            })
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(call_edge["line"], 31);
        assert_eq!(call_edge["file"], "web/src/client.ts");
        assert_eq!(call_edge["confidence"], "EXTRACTED");
        let client_groups: Vec<&str> = all["client_groups"]
            .as_array()
            .map(|groups| {
                groups
                    .iter()
                    .filter_map(|group| group["path"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(client_groups, vec!["web"]);
        let server_groups: Vec<&str> = all["server_groups"]
            .as_array()
            .map(|groups| {
                groups
                    .iter()
                    .filter_map(|group| group["path"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(server_groups, vec!["crates/api", "crates/mcp"]);

        // 协议 + 健康态 + 路径前缀同时生效。
        let (status, filtered) = request(
            address,
            "GET",
            "/api/view/contracts?protocols=http&health=connected&path_prefix=/api/view/&limit=10",
            "",
        );
        assert_eq!(status, 200);
        assert_eq!(filtered["summary"]["total_endpoints"], 1);
        assert_eq!(
            filtered["endpoints"][0]["id"],
            "endpoint:http:GET:/api/view/arch"
        );

        // 作用域可落在处理方或真实定义文件上。
        let (status, scoped) = request(address, "GET", "/api/view/contracts?scope=crates/mcp", "");
        assert_eq!(status, 200);
        assert_eq!(scoped["summary"]["total_endpoints"], 1);
        assert_eq!(scoped["endpoints"][0]["id"], "endpoint:mcp:query_contracts");
        assert_eq!(scoped["endpoints"][0]["handler_count"], 1);

        // hide_tests / extracted_only 沿用其它视图的覆盖语义。
        let (_, anonymous) = request(address, "GET", "/api/view/contracts?hide_tests=false", "");
        assert_eq!(anonymous["endpoints"][1]["caller_count"], 2);
        let (_, extracted) = request(address, "GET", "/api/view/contracts?extracted_only=1", "");
        assert_eq!(extracted["summary"]["total_endpoints"], 4);
        let mcp = extracted["endpoints"]
            .as_array()
            .and_then(|cards| {
                cards
                    .iter()
                    .find(|card| card["id"] == "endpoint:mcp:query_contracts")
            })
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(
            mcp["handler_count"], 0,
            "INFERRED 处理边被 extracted_only 丢掉"
        );
        let extracted_servers: Vec<&str> = extracted["server_groups"]
            .as_array()
            .map(|groups| {
                groups
                    .iter()
                    .filter_map(|group| group["path"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(extracted_servers, vec!["crates/api"]);

        // limit 收敛到 10..=200;非法输入明确报错,不静默忽略。
        let (status, clamped) = request(address, "GET", "/api/view/contracts?limit=1", "");
        assert_eq!(status, 200);
        assert_eq!(clamped["total_count"], 4);
        for path in [
            "/api/view/contracts?protocols=ws",
            "/api/view/contracts?health=broken",
            "/api/view/contracts?limit=abc",
        ] {
            let (status, value) = request(address, "GET", path, "");
            assert_eq!(status, 400, "{path} 应报 400: {value}");
        }
        // 只读:契约视图不接受写方法。
        let (status, _) = request(
            address,
            "POST",
            "/api/view/contracts",
            "{\"protocols\":[\"http\"]}",
        );
        assert_eq!(status, 404);
    }

    /// 契约图夹具:覆盖已联通、契约漂移、孤立定义与 RPC 四类端点。
    fn contracts_fixture() -> (TempDir, Bridge) {
        let dir = tempfile::tempdir().unwrap();
        for file in [
            "web/src/client.ts",
            "crates/api/src/api.rs",
            "crates/mcp/src/tools.rs",
            "proto/routes.proto",
            "crates/api/tests/it.rs",
        ] {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "// fixture\n").unwrap();
        }
        let mut graph = Graph::new();
        for (id, file, line, signature) in [
            (
                "endpoint:http:GET:/api/view/arch",
                "crates/api/src/api.rs",
                10,
                None,
            ),
            (
                "endpoint:http:POST:/api/missing",
                "web/src/client.ts",
                40,
                Some("unresolved_endpoint"),
            ),
            ("endpoint:rpc:demo.Api/Ping", "proto/routes.proto", 3, None),
            (
                "endpoint:mcp:query_contracts",
                "crates/mcp/src/tools.rs",
                50,
                None,
            ),
        ] {
            let label = id
                .strip_prefix("endpoint:")
                .unwrap_or(id)
                .split_once(':')
                .map_or(id, |(_, rest)| rest)
                .to_string();
            graph.add_node(Node {
                id: id.into(),
                label,
                kind: NodeKind::ApiEndpoint,
                file: file.into(),
                line,
                end_line: line,
                signature: signature.map(str::to_string),
                language: None,
            });
        }
        for (id, label, kind, file, line) in [
            (
                "web/src/client.ts::HttpClient::arch",
                "arch",
                NodeKind::Method,
                "web/src/client.ts",
                30,
            ),
            (
                "web/src/client.ts::HttpClient::callers",
                "callers",
                NodeKind::Method,
                "web/src/client.ts",
                60,
            ),
            (
                "crates/api/src/api.rs::Bridge::api",
                "api",
                NodeKind::Method,
                "crates/api/src/api.rs",
                12,
            ),
            (
                "crates/mcp/src/tools.rs::query_contracts_tool",
                "query_contracts_tool",
                NodeKind::Function,
                "crates/mcp/src/tools.rs",
                52,
            ),
            (
                "crates/api/tests/it.rs::probe",
                "probe",
                NodeKind::Function,
                "crates/api/tests/it.rs",
                5,
            ),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind,
                file: file.into(),
                line,
                end_line: line,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        for (src, dst, relation, confidence, file, line) in [
            (
                "web/src/client.ts::HttpClient::arch",
                "endpoint:http:GET:/api/view/arch",
                Relation::CallsEndpoint,
                Confidence::Extracted,
                "web/src/client.ts",
                31,
            ),
            (
                "web/src/client.ts::HttpClient::callers",
                "endpoint:http:POST:/api/missing",
                Relation::CallsEndpoint,
                Confidence::Extracted,
                "web/src/client.ts",
                61,
            ),
            (
                "crates/api/tests/it.rs::probe",
                "endpoint:http:GET:/api/view/arch",
                Relation::CallsEndpoint,
                Confidence::Extracted,
                "crates/api/tests/it.rs",
                6,
            ),
            (
                "endpoint:http:GET:/api/view/arch",
                "crates/api/src/api.rs::Bridge::api",
                Relation::HandledBy,
                Confidence::Extracted,
                "crates/api/src/api.rs",
                11,
            ),
            (
                "endpoint:mcp:query_contracts",
                "crates/mcp/src/tools.rs::query_contracts_tool",
                Relation::HandledBy,
                Confidence::Inferred,
                "crates/mcp/src/tools.rs",
                51,
            ),
        ] {
            graph.add_edge(Edge {
                src: src.into(),
                dst: dst.into(),
                relation,
                confidence,
                scope: Default::default(),
                provenance: Default::default(),
                file: Some(file.into()),
                line,
            });
        }
        let root = fs::canonicalize(dir.path()).unwrap();
        let graph_file = GraphFile::from_parts(&graph, &display_path(&root), Vec::new());
        let manifest = IndexManifest::new(&root, "rust");
        let bridge = Bridge::from_parts(graph_file, manifest, None).unwrap();
        (dir, bridge)
    }

    /// 数据模型夹具:多域共写、单域持有、只读、隐式表与外键链。
    fn data_fixture() -> (TempDir, Bridge) {
        let dir = tempfile::tempdir().unwrap();
        for file in [
            "db/migrations/001_init.sql",
            "crates/orders/src/repo.rs",
            "crates/billing/src/sync.rs",
            "crates/reporting/src/report.rs",
            "crates/auth/src/session.rs",
            "web/src/api/client.ts",
        ] {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "-- fixture\n").unwrap();
        }
        let mut graph = Graph::new();
        for (id, label, file, line, signature) in [
            (
                "table:orders",
                "orders",
                "db/migrations/001_init.sql",
                3,
                Some("id: bigint PK, user_id: bigint FK"),
            ),
            (
                "table:order_items",
                "order_items",
                "db/migrations/001_init.sql",
                20,
                Some("id: bigint PK, order_id: bigint FK"),
            ),
            (
                "table:users",
                "users",
                "db/migrations/001_init.sql",
                10,
                Some("id: bigint PK, email: text"),
            ),
            (
                "table:audit_log",
                "audit_log",
                "db/migrations/002_audit.sql",
                4,
                Some("id: bigint PK"),
            ),
            (
                "table:legacy_events",
                "legacy_events",
                "web/src/api/client.ts",
                20,
                Some("implicit_table"),
            ),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind: NodeKind::DbTable,
                file: file.into(),
                line,
                end_line: line,
                signature: signature.map(str::to_string),
                language: None,
            });
        }
        for (id, label, file, line) in [
            (
                "crates/orders/src/repo.rs::create",
                "create",
                "crates/orders/src/repo.rs",
                12,
            ),
            (
                "crates/orders/src/repo.rs::add_item",
                "add_item",
                "crates/orders/src/repo.rs",
                25,
            ),
            (
                "crates/billing/src/sync.rs::sync",
                "sync",
                "crates/billing/src/sync.rs",
                30,
            ),
            (
                "crates/reporting/src/report.rs::totals",
                "totals",
                "crates/reporting/src/report.rs",
                40,
            ),
            (
                "crates/auth/src/session.rs::load",
                "load",
                "crates/auth/src/session.rs",
                5,
            ),
        ] {
            graph.add_node(Node {
                id: id.into(),
                label: label.into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line + 2,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        for (src, dst, relation, file, line) in [
            (
                "crates/orders/src/repo.rs::create",
                "table:orders",
                Relation::WritesTable,
                "crates/orders/src/repo.rs",
                13,
            ),
            (
                "crates/billing/src/sync.rs::sync",
                "table:orders",
                Relation::WritesTable,
                "crates/billing/src/sync.rs",
                31,
            ),
            (
                "crates/reporting/src/report.rs::totals",
                "table:orders",
                Relation::ReadsTable,
                "crates/reporting/src/report.rs",
                41,
            ),
            (
                "crates/orders/src/repo.rs::add_item",
                "table:order_items",
                Relation::WritesTable,
                "crates/orders/src/repo.rs",
                26,
            ),
            (
                "crates/auth/src/session.rs::load",
                "table:users",
                Relation::ReadsTable,
                "crates/auth/src/session.rs",
                6,
            ),
            (
                "crates/reporting/src/report.rs::totals",
                "table:audit_log",
                Relation::ReadsTable,
                "crates/reporting/src/report.rs",
                42,
            ),
            (
                "crates/orders/src/repo.rs::create",
                "table:legacy_events",
                Relation::WritesTable,
                "crates/orders/src/repo.rs",
                14,
            ),
            (
                "crates/reporting/src/report.rs::totals",
                "table:legacy_events",
                Relation::WritesTable,
                "crates/reporting/src/report.rs",
                43,
            ),
            (
                "table:order_items",
                "table:orders",
                Relation::ForeignKey,
                "db/migrations/001_init.sql",
                24,
            ),
            (
                "table:orders",
                "table:users",
                Relation::ForeignKey,
                "db/migrations/001_init.sql",
                7,
            ),
        ] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: src.into(),
                dst: dst.into(),
                relation,
                confidence: Confidence::Extracted,
                file: Some(file.into()),
                line,
            });
        }
        let root = fs::canonicalize(dir.path()).unwrap();
        let graph_file = GraphFile::from_parts(&graph, &display_path(&root), Vec::new());
        let manifest = IndexManifest::new(&root, "rust");
        let bridge = Bridge::from_parts(graph_file, manifest, None).unwrap();
        (dir, bridge)
    }

    #[test]
    fn events_api_serves_three_column_projection_and_filters() {
        let dir = TempDir::new().unwrap();
        let mut graph = Graph::new();
        for (kind, id, file, line) in [
            (
                NodeKind::Function,
                "crates/a/src/publish.rs::send_order",
                "crates/a/src/publish.rs",
                10,
            ),
            (
                NodeKind::Function,
                "crates/b/src/consume.rs::handle_order",
                "crates/b/src/consume.rs",
                20,
            ),
            (
                NodeKind::Function,
                "crates/c/src/consume.rs::on_cancel",
                "crates/c/src/consume.rs",
                30,
            ),
            (
                NodeKind::EventChannel,
                "event:kafka:order.created",
                "docs/asyncapi.json",
                4,
            ),
            (
                NodeKind::EventChannel,
                "event:kafka:order.cancelled",
                "crates/c/src/consume.rs",
                28,
            ),
        ] {
            let mut node = Node {
                id: id.into(),
                label: if kind == NodeKind::EventChannel {
                    "kafka:order.created".into()
                } else {
                    id.rsplit("::").next().unwrap_or(id).to_string()
                },
                kind,
                file: file.into(),
                line,
                end_line: line,
                signature: None,
                language: None,
            };
            if kind == NodeKind::EventChannel {
                node.label = id.strip_prefix("event:").unwrap_or(id).to_string();
            }
            graph.add_node(node);
        }
        for (src, dst, relation, file, line) in [
            (
                "crates/a/src/publish.rs::send_order",
                "event:kafka:order.created",
                Relation::PublishesEvent,
                "crates/a/src/publish.rs",
                12,
            ),
            (
                "event:kafka:order.created",
                "crates/b/src/consume.rs::handle_order",
                Relation::SubscribesEvent,
                "crates/b/src/consume.rs",
                22,
            ),
            (
                "event:kafka:order.cancelled",
                "crates/c/src/consume.rs::on_cancel",
                Relation::SubscribesEvent,
                "crates/c/src/consume.rs",
                32,
            ),
        ] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: src.into(),
                dst: dst.into(),
                relation,
                confidence: Confidence::Extracted,
                file: Some(file.into()),
                line,
            });
        }
        let root = fs::canonicalize(dir.path()).unwrap();
        let graph_file = GraphFile::from_parts(&graph, &display_path(&root), Vec::new());
        let manifest = IndexManifest::new(&root, "rust");
        let bridge = Bridge::from_parts(graph_file, manifest, None).unwrap();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();

        let (status, all) = request(address, "GET", "/api/view/events", "");
        assert_eq!(status, 200, "{all}");
        assert_eq!(all["summary"]["total_channels"], 2);
        assert_eq!(all["summary"]["connected_count"], 1);
        assert_eq!(all["summary"]["orphan_consumer_count"], 1);
        assert_eq!(all["publisher_groups"].as_array().map(Vec::len), Some(1));
        assert_eq!(all["consumer_groups"].as_array().map(Vec::len), Some(2));
        // 通道按 broker → topic 排序:order.cancelled 在 order.created 之前。
        assert_eq!(all["channels"][0]["id"], "event:kafka:order.cancelled");
        assert_eq!(all["channels"][0]["health"], "orphan_consumer");
        assert_eq!(all["channels"][1]["id"], "event:kafka:order.created");
        assert_eq!(all["channels"][1]["health"], "connected");

        let (status, filtered) = request(address, "GET", "/api/view/events?brokers=bus", "");
        assert_eq!(status, 200);
        assert_eq!(filtered["total_count"], 0);
        assert!(
            filtered["hints"][0]
                .as_str()
                .is_some_and(|hint| !hint.is_empty())
        );

        let (status, health) = request(
            address,
            "GET",
            "/api/view/events?health=orphan_consumer",
            "",
        );
        assert_eq!(status, 200);
        assert_eq!(health["total_count"], 1);
        assert_eq!(health["channels"][0]["id"], "event:kafka:order.cancelled");

        let (status, scoped) = request(address, "GET", "/api/view/events?scope=crates/b", "");
        assert_eq!(status, 200);
        assert_eq!(scoped["total_count"], 1);

        for path in [
            "/api/view/events?brokers=sqs",
            "/api/view/events?health=broken",
            "/api/view/events?limit=abc",
        ] {
            let (status, value) = request(address, "GET", path, "");
            assert_eq!(status, 400, "{path}: {value}");
        }
    }

    #[test]
    fn data_api_serves_ownership_and_erd_projections() {
        let (_dir, bridge) = data_fixture();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();

        let (status, all) = request(address, "GET", "/api/view/data", "");
        assert_eq!(status, 200, "{all}");
        assert_eq!(all["mode"], "ownership");
        assert_eq!(all["erd_hops"], 1);
        assert_eq!(all["summary"]["total_tables"], 5);
        assert_eq!(all["summary"]["shared_write_count"], 2);
        assert_eq!(all["summary"]["implicit_count"], 1);
        assert_eq!(all["summary"]["single_owner_count"], 1);
        assert_eq!(all["summary"]["read_only_count"], 2);
        assert_eq!(all["summary"]["foreign_key_count"], 2);
        assert_eq!(all["total_count"], 5);
        assert_eq!(all["truncated"], false);
        let ids: Vec<&str> = all["tables"]
            .as_array()
            .map(|tables| {
                tables
                    .iter()
                    .filter_map(|table| table["id"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            ids,
            vec![
                "table:orders",
                "table:legacy_events",
                "table:order_items",
                "table:users",
                "table:audit_log",
            ],
            "风险优先 + 中心度 + ID,稳定可复现"
        );
        assert_eq!(all["tables"][0]["ownership_status"], "shared_write");
        assert_eq!(all["tables"][1]["ownership_status"], "implicit_only");
        assert_eq!(all["tables"][1]["is_shared_write"], true);
        assert_eq!(all["tables"][1]["signature"], "implicit_table");
        assert!(all["tables"][1].get("columns_summary").is_none());
        assert_eq!(
            all["tables"][0]["columns_summary"],
            "id: bigint PK, user_id: bigint FK"
        );
        assert_eq!(all["tables"][0]["file"], "db/migrations/001_init.sql");
        assert_eq!(all["tables"][0]["line"], 3);
        assert_eq!(
            all["tables"][0]["writer_groups"],
            serde_json::json!(["crates/billing", "crates/orders"])
        );
        // 读/写参与方与容器来自真实边。
        assert_eq!(all["parties"][0]["side"], "reader");
        assert_eq!(all["parties"][0]["site_line"], 6);
        let containers: Vec<&str> = all["containers"]
            .as_array()
            .map(|containers| {
                containers
                    .iter()
                    .filter_map(|container| container["path"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            containers,
            vec![
                "crates/auth",
                "crates/billing",
                "crates/orders",
                "crates/reporting"
            ]
        );
        let write = all["edges"]
            .as_array()
            .and_then(|edges| {
                edges.iter().find(|edge| {
                    edge["relation"] == "writes_table"
                        && edge["src"] == "crates/billing/src/sync.rs::sync"
                })
            })
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(write["dst"], "table:orders");
        assert_eq!(write["line"], 31);
        assert_eq!(write["file"], "crates/billing/src/sync.rs");

        // 局部 ERD:焦点 users 的 2 跳切片,只出外键边。
        let (status, erd) = request(
            address,
            "GET",
            "/api/view/data?mode=erd&focus_table=users&erd_hops=2",
            "",
        );
        assert_eq!(status, 200, "{erd}");
        assert_eq!(erd["mode"], "erd");
        assert_eq!(erd["focus_table"], "table:users");
        assert_eq!(erd["erd_hops"], 2);
        let ids: Vec<&str> = erd["tables"]
            .as_array()
            .map(|tables| {
                tables
                    .iter()
                    .filter_map(|table| table["id"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            ids,
            vec!["table:users", "table:orders", "table:order_items"]
        );
        assert_eq!(erd["tables"][0]["hop"], 0);
        assert_eq!(erd["tables"][2]["hop"], 2);
        assert_eq!(erd["parties"].as_array().map(Vec::len), Some(0));
        assert_eq!(erd["edges"].as_array().map(Vec::len), Some(2));
        assert!(
            erd["edges"]
                .as_array()
                .is_some_and(|edges| edges.iter().all(|edge| edge["relation"] == "foreign_key"))
        );
        // 未指定焦点时自动选共写且中心度最高的表。
        let (status, auto) = request(address, "GET", "/api/view/data?mode=erd", "");
        assert_eq!(status, 200);
        assert_eq!(auto["focus_table"], "table:orders");

        // 过滤参数:scope / shared_writes_only / hide_tests 走统一口径。
        let (status, scoped) = request(address, "GET", "/api/view/data?scope=crates/auth", "");
        assert_eq!(status, 200);
        assert_eq!(scoped["summary"]["total_tables"], 1);
        assert_eq!(scoped["tables"][0]["id"], "table:users");
        let (status, shared) = request(address, "GET", "/api/view/data?shared_writes_only=1", "");
        assert_eq!(status, 200);
        assert_eq!(shared["summary"]["total_tables"], 2);
        assert_eq!(shared["tables"][1]["id"], "table:legacy_events");

        // 焦点不存在:200 + hints(不是任意跳转,也不是 400)。
        let (status, missing) = request(
            address,
            "GET",
            "/api/view/data?mode=erd&focus_table=table:ghosts",
            "",
        );
        assert_eq!(status, 200);
        assert_eq!(missing["tables"].as_array().map(Vec::len), Some(0));
        assert!(
            missing["hints"][0]
                .as_str()
                .is_some_and(|hint| hint.contains("不在索引里")),
            "{missing}"
        );

        // limit 收敛到 10..=200:5 张表不会被 limit=1 截断,但 total_count 仍是完整口径。
        let (status, clamped) = request(address, "GET", "/api/view/data?limit=1", "");
        assert_eq!(status, 200);
        assert_eq!(clamped["total_count"], 5);
        assert_eq!(clamped["truncated"], false);
        assert_eq!(clamped["tables"].as_array().map(Vec::len), Some(5));

        // 参数错误明确报 400,只读路由不接受写方法。
        for path in [
            "/api/view/data?mode=graph",
            "/api/view/data?limit=abc",
            "/api/view/data?erd_hops=abc",
        ] {
            let (status, value) = request(address, "GET", path, "");
            assert_eq!(status, 400, "{path} 应报 400: {value}");
        }
        let (status, _) = request(address, "POST", "/api/view/data", "{\"mode\":\"erd\"}");
        assert_eq!(status, 404);
    }

    #[test]
    fn reflexion_api_reads_workspace_spec_and_reports_four_states() {
        let (dir, bridge) = fixture();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();

        let (status, missing) = request(address, "GET", "/api/view/reflexion", "");
        assert_eq!(status, 200);
        assert_eq!(missing["configured"], false);

        fs::write(
            dir.path().join("karta.arch.toml"),
            r#"
version = 2
mode = "allowlist"

[domains.a]
label = "A"
include_globs = ["crates/a/**"]
allowed_dependencies = ["b"]

[domains.b]
label = "B"
include_globs = ["crates/b/**"]
"#,
        )
        .unwrap();
        let (status, configured) = request(address, "GET", "/api/view/reflexion?limit=10", "");
        assert_eq!(status, 200, "{configured}");
        assert_eq!(configured["configured"], true);
        assert_eq!(configured["view"]["summary"]["convergent_count"], 1);
        assert_eq!(configured["view"]["summary"]["divergent_count"], 0);
        assert_eq!(configured["view"]["summary"]["unmapped_files"], 0);
        assert_eq!(configured["view"]["edges"][0]["src"], "a");
        assert_eq!(configured["view"]["edges"][0]["dst"], "b");
        assert_eq!(
            configured["view"]["edges"][0]["sample_callsites"][0]["line"],
            2
        );

        // 违规规则:同一条真实边命中 forbid → 400 之外的正常 200 + Divergent。
        fs::write(
            dir.path().join("karta.arch.toml"),
            r#"
version = 2
[domains.a]
include_globs = ["crates/a/**"]
[domains.b]
include_globs = ["crates/b/**"]
[[forbid]]
from = "a"
to = "*"
reason = "a 不得依赖别人"
"#,
        )
        .unwrap();
        let (status, divergent) = request(address, "GET", "/api/view/reflexion", "");
        assert_eq!(status, 200, "{divergent}");
        assert_eq!(divergent["view"]["summary"]["divergent_count"], 1);
        assert_eq!(divergent["view"]["edges"][0]["reason"], "a 不得依赖别人");

        // 坏配置要有明确 400,不能 500 或静默空视图。
        fs::write(
            dir.path().join("karta.arch.toml"),
            "version = 2\n[domains.a]\nlabel = \"A\"\n",
        )
        .unwrap();
        let (status, invalid) = request(address, "GET", "/api/view/reflexion", "");
        assert_eq!(status, 400);
        assert!(
            invalid["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("include")),
            "{invalid}"
        );
    }

    #[test]
    fn arch_and_dsm_honor_scope_and_directory_granularity() {
        let (_dir, bridge) = fixture();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();
        let (status, arch) = request(address, "GET", "/api/view/arch?scope=crates", "");
        assert_eq!(status, 200, "{arch}");
        assert_eq!(arch["scope"], "crates");
        let nodes = arch["nodes"].as_array().expect("nodes");
        assert_eq!(nodes.len(), 2, "{arch}");
        assert!(
            nodes.iter().all(|node| node["path"]
                .as_str()
                .is_some_and(|path| path.starts_with("crates/"))),
            "作用域外节点不得出现: {arch}"
        );
        assert_eq!(arch["edges"][0]["src"], "group:crates/a");
        assert_eq!(arch["edges"][0]["dst"], "group:crates/b");
        assert!(
            nodes
                .iter()
                .all(|node| node["direct_child_count"].as_u64().is_some())
        );

        let (status, dsm) = request(
            address,
            "GET",
            "/api/view/dsm?granularity=directory&scope=crates/a&limit=0",
            "",
        );
        assert_eq!(status, 200, "{dsm}");
        assert_eq!(dsm["scope"], "crates/a");
        assert_eq!(dsm["items"][0]["id"], "dir:crates/a/src");
        assert_eq!(dsm["truncated"], false);
        assert_eq!(dsm["total_items"], 1);

        let (status, invalid) = request(address, "GET", "/api/view/dsm?granularity=module", "");
        assert_eq!(status, 400);
        assert!(
            invalid["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("group/directory/file")),
            "{invalid}"
        );
    }

    #[test]
    fn source_rejects_traversal_absolute_and_external_symlink() {
        let (_dir, bridge) = fixture();
        let root = bridge.root().to_path_buf();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();
        for path in [
            "/api/source?file=../../Windows/win.ini",
            "/api/source?file=%2Fetc%2Fpasswd",
            "/api/source?file=C:%2FWindows%2Fwin.ini",
        ] {
            let (status, _) = request(address, "GET", path, "");
            assert!(matches!(status, 400 | 403), "{path} 返回 {status}");
        }

        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret.rs");
        fs::write(&outside_file, "fn secret() {}\n").unwrap();
        let link = root.join("crates/a/src/link.rs");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside_file, &link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&outside_file, &link);
        if linked.is_ok() {
            let (status, _) = request(address, "GET", "/api/source?file=crates/a/src/link.rs", "");
            assert_eq!(status, 403);
        }
    }
}
