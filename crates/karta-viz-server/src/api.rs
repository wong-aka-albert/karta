//! Bridge 路由、查询参数、静态资源和源码路径边界。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use karta_analysis::flow::{FlowLaneGranularity, FlowOptions};
use karta_analysis::{
    AnalysisMode, IcfgBuildOptions, QueryOptions, SymbolQuery, build_business_icfg, resolve_target,
    search, symbol_tree, trace_paths,
};
use karta_index::{IndexStatus, detect_stale, display_path};
use karta_model::filter::FilterOptions;
use karta_model::{KartaError, NodeKind, Provenance, Relation};
use karta_view::{
    ARCH_SPEC_FILE, ArchInitOptions, ArchOptions, ArchSpec, BusinessFlowView, ButterflyOptions,
    ContractGroupBy, ContractHealth, ContractOptions, ContractProtocol, ContractSignalFilter,
    ContributingOptions, DEFAULT_CONTRACT_LIMIT, DEFAULT_DATA_LIMIT, DEFAULT_ERD_HOPS,
    DataModelOptions, DataViewMode, DomainAssignment, DomainEngineOptions, DomainGovernanceView,
    DomainOptions, DsmGranularity, DsmOptions, DsmSequencing, EventBroker, EventChannelHealth,
    EventsOptions, ExportFormat, ExportRequest, ExportView, ExportViewOptions, FlowSnapshotBundle,
    HierarchyTreeMode, IncrementalDomainCache, TreemapMode, TreemapOptions,
    apply_arch_patch_atomic, arch_init_draft, architecture_view_with_spec, audit_overlay,
    business_flow_view, business_flow_view_from_icfg, butterfly_view, contracts_view_with_context,
    contributing_view_with_spec, data_model_view_with_context, domain_alignment_view_scoped,
    domain_model_view_with_spec, dsm_view, events_view, export_view, find_arch_spec, human_patch,
    impact_overlay, is_business_entry_kind, load_arch_spec, parse_arch_spec, preview_arch_patch,
    sha256_hex, treemap_view_with_spec,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::bridge::{ApiResponse, Bridge, CachedArchSpec, VizSnapshot, flow_source_stale_warning};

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

/// 单次批量快照请求的入口上限,防止一个请求把整仓入口全构一遍。
const MAX_BATCH_SNAPSHOT_ENTRIES: usize = 64;

/// 业务流分析口径;`auto` 先命中快照、再按需构建完整 ICFG。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotMode {
    /// 快照优先,其次完整 ICFG,最后降级。
    ///
    /// 「快照优先」有前提:请求口径必须与快照生成口径一致,且源码没有在索引后改动;
    /// 否则直接走现场构建,绝不让用户参数或源码刷新静默失效。
    Auto,
    /// 只用预构快照;缺失时降级并给升级提示(参数/stale 偏差写进 `upgrade_hint`)。
    Cached,
    /// 强制现场构建完整 ICFG(没有降级器时降级)。
    Full,
    /// 只用图内摘要,不构建 ICFG。
    Degraded,
}

fn snapshot_mode(query: &Query) -> Result<SnapshotMode, ApiError> {
    match query
        .get("snapshot_mode")
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .unwrap_or("auto")
    {
        "auto" => Ok(SnapshotMode::Auto),
        "cached" => Ok(SnapshotMode::Cached),
        "full" => Ok(SnapshotMode::Full),
        "degraded" => Ok(SnapshotMode::Degraded),
        other => Err(ApiError::new(
            400,
            format!("snapshot_mode 仅支持 auto/cached/full/degraded;收到 {other}"),
        )),
    }
}

/// `expanded=a::b,c::d`(也接受逗号重复参数)→ 强制展开的函数 ID 集合。
fn expanded_fn_ids(query: &Query) -> BTreeSet<String> {
    query
        .get("expanded")
        .into_iter()
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

/// 预构 ICFG 快照的**生成口径**。
///
/// `POST /api/view/flow/batch-snapshots` 固定用这份选项 + 空 `expanded` 构建快照，
/// 因此它也是「请求参数与快照内容一致」的唯一判定基准：快照包里没有记录生成选项，
/// 只能拿请求口径去比默认口径。
fn snapshot_generation_options() -> FlowOptions {
    FlowOptions::default()
}

/// 请求口径是否能复用预构快照。
///
/// 判据只覆盖**真正会改变快照内容**的参数:`max_depth`/`max_steps`/`max_nodes`/`max_visited`
/// (预算)、`include_callers`(串联前端发起函数)、`hide_tests`(测试过滤)、`expanded`(强制展开
/// 纯工具节点)、`lane_granularity`/`collapse_*`(泳道与折叠口径)。任一偏离快照生成口径就必须
/// 现场构建——否则等于静默丢弃用户参数。
///
/// `filters.relations`/`extracted_only`/`include_type_only`/`include_build_dev`/`min_provenance`
/// **不参与判定**:ICFG 与快照投影不读它们(只有纯摘要降级路径读),把它们算成偏差只会让
/// 前端默认请求(`relations=calls`)永远命中不到快照,而视图内容其实一模一样。
/// `FlowOptions` 没有 `PartialEq`,这里逐字段比较。
fn snapshot_options_compatible(options: &FlowOptions, expanded: &BTreeSet<String>) -> bool {
    let base = snapshot_generation_options();
    expanded.is_empty()
        && options.filters.hide_tests == base.filters.hide_tests
        && options.lane_granularity == base.lane_granularity
        && options.max_depth == base.max_depth
        && options.max_steps == base.max_steps
        && options.max_nodes == base.max_nodes
        && options.max_visited == base.max_visited
        && options.collapse_same_lane == base.collapse_same_lane
        && options.collapse_fanout_over == base.collapse_fanout_over
        && options.include_callers == base.include_callers
}

/// `snapshot_mode=auto` 命中快照却**不能**交付时的原因；没有偏差返回 `None`。
fn snapshot_skip_reason(compatible: bool, stale: bool) -> Option<&'static str> {
    match (compatible, stale) {
        (true, false) => None,
        (false, false) => Some(
            "请求参数与快照生成口径不一致(max_depth/max_steps/max_nodes/include_callers/hide_tests/expanded 等)",
        ),
        (true, true) => Some("源码在索引后已改动,快照代表的是索引时的代码"),
        (false, true) => Some("请求参数与快照生成口径不一致,且源码在索引后已改动"),
    }
}

/// 业务流查询串 → [`FlowOptions`];默认口径与 core 的 `FlowOptions::default()` 一致。
fn flow_options(query: &Query) -> Result<FlowOptions, ApiError> {
    let base = FlowOptions::default();
    let granularity = match query.get("granularity").unwrap_or("group") {
        "group" => FlowLaneGranularity::Group,
        "file" => FlowLaneGranularity::File,
        _ => return Err(ApiError::new(400, "granularity 仅支持 group/file")),
    };
    Ok(FlowOptions {
        filters: filters(query, base.filters)?,
        lane_granularity: granularity,
        max_depth: query.usize("max_depth", base.max_depth)?,
        max_steps: query.usize("max_steps", base.max_steps)?,
        max_nodes: query.usize("max_nodes", base.max_nodes)?,
        max_visited: query.usize("max_visited", base.max_visited)?,
        collapse_same_lane: query.flag("collapse_same_lane"),
        collapse_fanout_over: query.usize("collapse_fanout_over", base.collapse_fanout_over)?,
        include_callers: query.flag_or("include_callers", base.include_callers),
    })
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
            // 全请求只克隆一次快照:图、清单、盲区与流程快照锁定在同一代,绝不跨锁/跨代混读。
            // 惰性热重载也发生在这里(路由前),所有 API 入口共用同一口径。
            let snapshot = self.current_snapshot();
            return match self.api(&snapshot, method, target, body, if_match) {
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
        snapshot: &VizSnapshot,
        method: &str,
        target: &str,
        body: &str,
        if_match: Option<&str>,
    ) -> Result<ApiResponse, ApiError> {
        let (path, raw_query) = target.split_once('?').unwrap_or((target, ""));
        let query = Query::parse(raw_query)?;
        match (method, path) {
            ("GET", "/api/status") => {
                let mut status = IndexStatus::from_parts(&snapshot.graph, Some(&snapshot.manifest));
                status.root = display_path(&snapshot.root);
                status.stale = detect_stale(
                    &snapshot.root,
                    &karta_index::IndexOptions::default(),
                    &snapshot.manifest,
                )
                .ok();
                // 热重载状态必须诚实:失败时仍服务上一代,但 state/error 明确写出来。
                let mut body = serde_json::to_value(&status)
                    .map_err(|error| ApiError::new(500, format!("状态序列化失败: {error}")))?;
                if let Some(object) = body.as_object_mut() {
                    object.insert("hot_reload".into(), self.hot_reload_status(snapshot));
                }
                Ok(ApiResponse::json(200, body))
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
                    &snapshot.graph,
                    &SymbolQuery {
                        text: query.required("q")?.to_string(),
                        kind,
                        limit: query.usize("limit", 20)?.clamp(1, 100),
                    },
                );
                Ok(ApiResponse::json(200, json!({"hits": hits})))
            }
            ("GET", "/api/symbol-tree") => Ok(ApiResponse::json(
                200,
                symbol_tree(&snapshot.graph, query.get("path")),
            )),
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
                    &snapshot.graph,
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
            ("GET", "/api/view/flow") => self.flow_view(snapshot, &query),
            ("POST", "/api/view/flow/batch-snapshots") => self.flow_batch_snapshots(snapshot, body),
            ("GET", "/api/view/domain") => {
                let defaults = FilterOptions {
                    hide_tests: true,
                    ..FilterOptions::default()
                };
                let spec = self.current_spec()?;
                let view = domain_model_view_with_spec(
                    &snapshot.graph,
                    spec.as_ref(),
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
                        domain_id: query
                            .get("domain_id")
                            .map(str::trim)
                            .filter(|id| !id.is_empty())
                            .map(str::to_string),
                        files: query
                            .get("files")
                            .map(|raw| {
                                raw.split(',')
                                    .map(str::trim)
                                    .filter(|file| !file.is_empty())
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    },
                );
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/contracts") => {
                let defaults = ContractOptions::default();
                let group_by = match query.get("group_by").unwrap_or("domain") {
                    "domain" => ContractGroupBy::Domain,
                    "route_file" => ContractGroupBy::RouteFile,
                    "path" => ContractGroupBy::Path,
                    "table" => ContractGroupBy::Table,
                    other => {
                        return Err(ApiError::new(
                            400,
                            format!("group_by 仅支持 domain/route_file/path/table，收到 {other}"),
                        ));
                    }
                };
                let signal = match query.get("signal").filter(|value| !value.is_empty()) {
                    None => None,
                    Some("dangling") => Some(ContractSignalFilter::Dangling),
                    Some("read_write") => Some(ContractSignalFilter::ReadWrite),
                    Some("overlap") => Some(ContractSignalFilter::Overlap),
                    Some("cross_domain") => Some(ContractSignalFilter::CrossDomain),
                    Some("unused") => Some(ContractSignalFilter::Unused),
                    Some("deprecated") => Some(ContractSignalFilter::Deprecated),
                    Some(other) => {
                        return Err(ApiError::new(400, format!("未知契约诊断信号 {other}")));
                    }
                };
                let spec = self.current_spec()?;
                let effects = snapshot
                    .graph
                    .flow_index
                    .as_ref()
                    .map(|flow| &flow.effect_summary);
                let view = contracts_view_with_context(
                    &snapshot.graph,
                    effects,
                    spec.as_ref(),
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
                        group_by,
                        signal,
                        group: query
                            .get("group")
                            .map(str::trim)
                            .filter(|group| !group.is_empty())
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
                let spec = self.current_spec()?;
                let effects = snapshot
                    .graph
                    .flow_index
                    .as_ref()
                    .map(|flow| &flow.effect_summary);
                let view = data_model_view_with_context(
                    &snapshot.graph,
                    effects,
                    spec.as_ref(),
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
                    &snapshot.graph,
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
                    .map(|target| self.resolve(snapshot, target))
                    .transpose()?;
                let defaults = FilterOptions {
                    relations: vec![Relation::Calls],
                    ..FilterOptions::default()
                };
                let view = butterfly_view(
                    &snapshot.graph,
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
                let from = self.resolve(snapshot, query.required("from")?)?;
                let to = self.resolve(snapshot, query.required("to")?)?;
                let view = trace_paths(
                    &snapshot.graph,
                    &from,
                    &to,
                    &query.relations(vec![Relation::Calls]),
                    &QueryOptions {
                        // 路径默认不限跳数；0 的语义由 core trace_paths 统一实现。
                        depth: query.usize("depth", 0)?,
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
                    &snapshot.graph,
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
                    &snapshot.graph,
                    &snapshot.graph_file,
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
                let options = domain_options(&query)?;
                let view = self.cached_domain_view(snapshot, &options)?;
                Ok(ApiResponse::json(200, view))
            }
            ("GET", "/api/view/alignment") => {
                let options = domain_options(&query)?;
                let view = self.cached_domain_view(snapshot, &options)?;
                let scope = non_empty(&query, "scope");
                Ok(ApiResponse::json(
                    200,
                    domain_alignment_view_scoped(&view, scope.as_deref()),
                ))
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
            ("GET", "/api/view/events") => {
                let defaults = EventsOptions::default();
                let view = events_view(
                    &snapshot.graph,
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
                    let root = Path::new(&snapshot.graph_file.root);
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
                    &snapshot.graph,
                    &snapshot.graph_file,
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
                audit_overlay(&snapshot.graph, &snapshot.graph_file, &snapshot.manifest),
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
                    match self.resolve(snapshot, target) {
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
                    impact_overlay(&snapshot.graph, &targets, depth, limit),
                ))
            }
            ("GET", "/api/git-diff") => Ok(ApiResponse::json(200, self.git_diff(&query)?)),
            ("GET", "/api/arch/draft") => {
                // 草案只读生成:不写磁盘,由用户复制或 `karta arch init` 落盘。
                let defaults = ArchInitOptions::default();
                let options = ArchInitOptions {
                    hide_tests: query.flag_or("hide_tests", defaults.hide_tests),
                    max_modules: query.usize("max_modules", defaults.max_modules)?,
                    max_rules: query.usize("max_rules", defaults.max_rules)?,
                };
                let draft = arch_init_draft(&snapshot.graph, &options);
                Ok(ApiResponse::json(
                    200,
                    json!({
                        "content": draft,
                        "modules": draft.lines().filter(|line| line.starts_with("[domains.")).count(),
                        "format": "toml",
                    }),
                ))
            }
            ("GET", "/api/source") => self.source(snapshot, &query),
            _ => Err(ApiError::new(404, "未知 API 或方法")),
        }
    }

    /// `/api/status` 的 `hot_reload` 段:哪一代、是否保持静态、最近一次换代失败原因。
    ///
    /// 热重载失败时服务继续读上一代(可读),但这里必须 `state: "error"` 并给出原因,
    /// 不让用户把旧图当成磁盘现状。失败状态只在与**本响应这一代**同代时报告:
    /// `generation`、图数据与 `hot_reload` 全部来自同一份 [`VizSnapshot`](crate::bridge::VizSnapshot),
    /// 不会出现「旧代的错误 + 新代的代号」这种跨锁撕裂。
    fn hot_reload_status(&self, snapshot: &VizSnapshot) -> Value {
        let failure = self
            .reload_failure()
            .filter(|failure| failure.generation == snapshot.generation);
        let state = if failure.is_some() {
            "error"
        } else if self.graph_path.is_some() {
            "ready"
        } else {
            "static"
        };
        json!({
            "enabled": self.graph_path.is_some(),
            "generation": snapshot.generation,
            "state": state,
            "graph_path": self.graph_path.as_deref().map(display_path),
            "manifest_present": snapshot.manifest_present,
            "pair_uncommitted": snapshot.pair_uncommitted,
            "manifest_warning": snapshot.manifest_warning,
            "flow_snapshots": snapshot.flow_snapshot_count(),
            "flow_snapshot_error": snapshot.flow_snapshot_error,
            "error": failure.as_ref().map(|failure| failure.message.clone()),
            "error_age_ms": failure.as_ref().map(|failure| failure.age_ms),
        })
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

    /// 复用领域引擎增量缓存：同一图代、spec 与参数直接返回缓存投影；
    /// 下钻只改变 `scope`，不再重复 2 秒级的三通道亲和 + PPR + 投影。
    fn cached_domain_view(
        &self,
        snapshot: &VizSnapshot,
        options: &DomainEngineOptions,
    ) -> Result<DomainGovernanceView, ApiError> {
        let spec = self.current_spec()?;
        let mut guard = self
            .domain_cache
            .lock()
            .map_err(|_| ApiError::new(500, "领域缓存锁已中毒"))?;
        if let Some(cache) = guard.as_mut() {
            return Ok(cache.sync(&snapshot.graph, spec.as_ref(), options).clone());
        }
        let cache = IncrementalDomainCache::new(&snapshot.graph, spec.as_ref(), options);
        let view = cache.view().clone();
        *guard = Some(cache);
        Ok(view)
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

    fn resolve(&self, snapshot: &VizSnapshot, value: &str) -> Result<String, ApiError> {
        resolve_target(&snapshot.graph, value)
            .map_err(|error| ApiError::new(400, error.to_string()))
    }

    /// `GET /api/view/flow`:入口可以是 HTTP/RPC/MCP 端点、事件通道或函数/方法。
    ///
    /// 参数:`entry`(也接受 `endpoint`/`event`/`function` 别名)、`expanded`(逗号分隔的
    /// 函数 ID,强制展开纯工具节点)、`include_callers`(端点入口串联前端调用方)、
    /// `max_depth`/`max_steps`/`max_nodes`/`max_visited` 与 `filters`、`snapshot_mode=auto|cached|full|degraded`。
    ///
    /// `snapshot_mode` 缺省为 `auto`:命中预构快照**只发生在**请求口径与快照生成口径一致、
    /// 且源码没有 stale 时;传入任何预算/过滤/展开参数都会改为现场构建(见
    /// [`snapshot_options_compatible`]),不会出现「参数被旧快照屏蔽」。
    fn flow_view(&self, snapshot: &VizSnapshot, query: &Query) -> Result<ApiResponse, ApiError> {
        let options = flow_options(query)?;
        let mode = snapshot_mode(query)?;
        let expanded = expanded_fn_ids(query);
        let requested = ["entry", "endpoint", "event", "function"]
            .into_iter()
            .find_map(|key| non_empty(query, key));
        let entry = match requested {
            Some(token) => Some(self.resolve_entry(snapshot, &token)?),
            None => None,
        };
        let view = self.build_flow_view(snapshot, entry.as_deref(), &options, &expanded, mode);
        Ok(ApiResponse::json(200, view))
    }

    /// 解析入口并核对它确实是业务入口(端点/事件通道/函数/方法)。
    fn resolve_entry(&self, snapshot: &VizSnapshot, token: &str) -> Result<String, ApiError> {
        let id = self.resolve(snapshot, token)?;
        match snapshot.graph.node(&id).map(|node| node.kind) {
            Some(kind) if is_business_entry_kind(kind) => Ok(id),
            Some(_) => Err(ApiError::new(
                400,
                "entry 必须是 HTTP/RPC/MCP 端点、事件通道或函数/方法",
            )),
            None => Err(ApiError::new(400, format!("入口不存在: {token}"))),
        }
    }

    /// 快照优先、其次按需 ICFG、最后纯摘要降级;任何路径都不返回整张图。
    ///
    /// `auto` 复用预构快照的条件是「请求口径 == 快照生成口径」且「源码没 stale」;
    /// 任一不满足就按请求参数现场构建,并把原因写进 `upgrade_hint`。
    fn build_flow_view(
        &self,
        snapshot: &VizSnapshot,
        entry: Option<&str>,
        options: &FlowOptions,
        expanded: &BTreeSet<String>,
        mode: SnapshotMode,
    ) -> BusinessFlowView {
        let Some(entry) = entry else {
            let mut view = business_flow_view(&snapshot.graph, None, options);
            let snapshots = snapshot.flow_snapshot_count();
            if snapshots > 0 {
                view.upgrade_hint = Some(format!(
                    "已装载 {snapshots} 个预构 ICFG 快照;传入 entry 命中后返回 cached_snapshot"
                ));
            }
            return view;
        };
        // 预构快照能不能用,取决于「请求口径 == 快照生成口径」且「源码没在索引后改动」。
        let compatible = snapshot_options_compatible(options, expanded);
        let cached = matches!(mode, SnapshotMode::Auto | SnapshotMode::Cached)
            .then(|| snapshot.flow_snapshot(entry))
            .flatten();
        // `auto` 下跳过快照的原因;必须写进 `upgrade_hint`,不让用户参数或源码刷新静默失效。
        let mut snapshot_skip: Option<&'static str> = None;
        if let Some(mut view) = cached {
            view.analysis_mode = AnalysisMode::CachedSnapshot;
            view.source_stale_warning = self.flow_stale_warning(snapshot, &view);
            let skip = snapshot_skip_reason(compatible, view.source_stale_warning.is_some());
            if mode == SnapshotMode::Cached {
                // 显式 `cached`:用户点名要预构快照,偏差只写进提示,不偷偷换成实时构建。
                if let Some(reason) = skip {
                    view.upgrade_hint = Some(format!(
                        "{reason};显式 snapshot_mode=cached 仍返回预构快照,传 snapshot_mode=full 可现场构建"
                    ));
                }
                return view;
            }
            if skip.is_none() {
                return view;
            }
            snapshot_skip = skip;
        }
        let use_live = matches!(mode, SnapshotMode::Auto | SnapshotMode::Full)
            && self
                .cfg_extractors
                .as_deref()
                .is_some_and(|registry| !registry.is_empty());
        if use_live && let Some(registry) = self.cfg_extractors.as_deref() {
            let icfg = build_business_icfg(
                &snapshot.graph,
                entry,
                &IcfgBuildOptions {
                    flow: options.clone(),
                    expanded_fn_ids: expanded.clone(),
                },
                registry,
                &self.source_reader,
                &self.cfg_cache,
            );
            let mut view = business_flow_view_from_icfg(
                &snapshot.graph,
                &entry.to_string(),
                options,
                icfg,
                AnalysisMode::FullIcfg,
            );
            view.source_stale_warning = self.flow_stale_warning(snapshot, &view);
            if let Some(reason) = snapshot_skip {
                view.upgrade_hint = Some(format!("本次未复用预构快照(已按请求口径构建):{reason}"));
            }
            return view;
        }
        let mut view = business_flow_view(&snapshot.graph, Some(&entry.to_string()), options);
        view.source_stale_warning = self.flow_stale_warning(snapshot, &view);
        if mode == SnapshotMode::Cached {
            view.upgrade_hint = Some(
                "没有该入口的预构快照;生成 `.karta/flow-snapshots.json` 或注入 CFG 降级器后可升级"
                    .into(),
            );
        } else if let Some(reason) = snapshot_skip {
            // 降级视图同样要说清「为什么没用快照」,否则用户会以为快照丢了。
            view.upgrade_hint = Some(format!(
                "本次未复用预构快照(已按请求口径构建);注入 CFG 降级器可升级为 full_icfg:{reason}"
            ));
        }
        view
    }

    /// 依据 manifest 内容戳判断 ICFG 涉及的源文件是否在索引后被改动。
    ///
    /// 「源文件改动」这条路绝不静默:命中时把文件样本写进 `source_stale_warning`,
    /// 让 agent 知道当前分支可能已经不是磁盘上的代码。
    fn flow_stale_warning(
        &self,
        snapshot: &VizSnapshot,
        view: &BusinessFlowView,
    ) -> Option<String> {
        flow_source_stale_warning(&snapshot.manifest, &self.source_reader, view)
    }

    /// `POST /api/view/flow/batch-snapshots`:一次为多个入口生成预构快照包。
    fn flow_batch_snapshots(
        &self,
        snapshot: &VizSnapshot,
        body: &str,
    ) -> Result<ApiResponse, ApiError> {
        let request: Value = serde_json::from_str(body)
            .map_err(|error| ApiError::new(400, format!("请求体不是合法 JSON: {error}")))?;
        let entries = match request.get("entries") {
            Some(Value::Array(values)) => values,
            Some(_) => return Err(ApiError::new(400, "entries 必须是字符串数组")),
            None => return Err(ApiError::new(400, "缺少参数 entries")),
        };
        if entries.is_empty() {
            return Err(ApiError::new(400, "entries 不能为空"));
        }
        if entries.len() > MAX_BATCH_SNAPSHOT_ENTRIES {
            return Err(ApiError::new(
                400,
                format!("entries 最多 {MAX_BATCH_SNAPSHOT_ENTRIES} 个"),
            ));
        }
        // 快照一律按「生成口径」构建:命中缓存的判定(docs 见 `snapshot_options_compatible`)也以它为准。
        let options = snapshot_generation_options();
        let expanded = BTreeSet::new();
        let mut bundle = FlowSnapshotBundle::default();
        for value in entries {
            let token = value
                .as_str()
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .ok_or_else(|| ApiError::new(400, "entries 元素必须是非空字符串"))?;
            let id = self.resolve_entry(snapshot, token)?;
            // 批量生成快照时强制现场构建(不把已有快照再抄一遍);没有降级器则降级。
            let view =
                self.build_flow_view(snapshot, Some(&id), &options, &expanded, SnapshotMode::Full);
            bundle.views.insert(id, view);
        }
        Ok(ApiResponse::json(200, bundle))
    }

    fn source(&self, snapshot: &VizSnapshot, query: &Query) -> Result<ApiResponse, ApiError> {
        let file = query.required("file")?.replace('\\', "/");
        let relative = safe_relative(&file)?;
        let candidate = snapshot.root.join(&relative);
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

    fn git_diff(&self, query: &Query) -> Result<Value, ApiError> {
        let baseline = query.get("baseline").map_or("unstaged", str::trim);
        let range = match baseline {
            "" | "unstaged" => None,
            "head" => Some("HEAD".to_string()),
            "range" => {
                let base = query.required("base")?;
                let head = query.required("head")?;
                if !safe_git_revision(base) || !safe_git_revision(head) {
                    return Err(ApiError::new(400, "base/head 不是合法的 git 修订版本"));
                }
                Some(format!("{base}..{head}"))
            }
            _ => {
                return Err(ApiError::new(
                    400,
                    "baseline 必须是 unstaged / head / range",
                ));
            }
        };
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(display_path(&self.root))
            .args(["diff", "--name-only", "-z"]);
        if let Some(spec) = range.as_deref() {
            command.arg(spec);
        }
        let output = command.output();
        let Ok(output) = output else {
            return Ok(json!({"files": [], "available": false}));
        };
        if !output.status.success() {
            return Ok(json!({"files": [], "available": false}));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut files: Vec<String> = text
            .split('\0')
            .filter(|file| !file.is_empty())
            .map(|file| file.replace('\\', "/"))
            .collect();
        files.sort();
        files.dedup();
        Ok(json!({"files": files, "available": true}))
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

/// git 修订版本白名单（作为独立 argv 传入 `git diff`，绝不经过 shell）：
/// 允许分支/标签/SHA/`HEAD~3`/`@{...}`，拒绝选项注入、空格与范围拼接符 `..`。
fn safe_git_revision(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && !value.starts_with('-')
        && !value.contains("..")
        && value.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(
                    ch,
                    '/' | '_' | '-' | '.' | '~' | '^' | '@' | '{' | '}' | '+'
                )
        })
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

/// 领域引擎参数：消费过滤口径里的 `hide_tests` 与 `extracted_only`，其余保持默认。
///
/// 与 WASM `parse_domain_options` 同口径，避免 Bridge 与离线模式在同一份查询串下给出不同文件集。
fn domain_options(query: &Query) -> Result<DomainEngineOptions, ApiError> {
    let filters = filters(query, FilterOptions::default())?;
    Ok(DomainEngineOptions {
        include_tests: !filters.hide_tests,
        exact_only: filters.extracted_only,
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

    use karta_index::{GraphFile, IndexManifest, LanguageCoverage, UnresolvedRef};
    use karta_model::{Confidence, Edge, Graph, Node, NodeKind, Relation};
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn git_diff_revision_whitelist_rejects_options_and_ranges() {
        for valid in [
            "HEAD",
            "main",
            "origin/main",
            "v1.2.3",
            "HEAD~2",
            "HEAD^",
            "abc123",
            "feature/x@{1}",
        ] {
            assert!(safe_git_revision(valid), "{valid} 应合法");
        }
        for invalid in [
            "",
            "-c",
            "--output=/tmp/x",
            "a..b",
            "HEAD..main",
            "a b",
            "a;rm",
            "a\nb",
            "a:b",
        ] {
            assert!(!safe_git_revision(invalid), "{invalid} 应被拒绝");
        }
    }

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
                doc: None,
                deprecated: false,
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
                doc: None,
                deprecated: false,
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
            doc: None,
            deprecated: false,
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
    fn domain_view_filters_by_domain_id_and_domains_view_honours_extracted_only() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join(ARCH_SPEC_FILE),
            "version = 2\nmode = \"allowlist\"\n\
             [domains.order]\nlabel = \"Order\"\nlocked = true\npinned_files = [\"controllers/order.rs\", \"services/order.rs\"]\n\
             [domains.billing]\nlabel = \"Billing\"\nlocked = true\npinned_files = [\"controllers/billing.rs\", \"services/billing.rs\"]\n",
        )
        .unwrap();
        let mut graph = Graph::new();
        for file in [
            "controllers/order.rs",
            "services/order.rs",
            "controllers/billing.rs",
            "services/billing.rs",
        ] {
            graph.add_node(Node::file_with_meta(file, 20, Some("rust")));
        }
        for (file, name, line) in [
            ("controllers/order.rs", "OrderController", 3),
            ("services/order.rs", "OrderService", 7),
            ("controllers/billing.rs", "BillingController", 3),
            ("services/billing.rs", "BillingService", 7),
        ] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("{file}::{name}"),
                label: name.into(),
                kind: NodeKind::Struct,
                file: file.into(),
                line,
                end_line: line + 2,
                signature: Some(format!("struct {name}")),
                language: Some("rust".into()),
            });
        }
        let field_edge = |src: &str, dst: &str, confidence: Confidence, line: u32| Edge {
            src: src.to_string(),
            dst: dst.to_string(),
            relation: Relation::HasField,
            confidence,
            file: Some(src.split("::").next().unwrap_or(src).into()),
            line,
            scope: Default::default(),
            provenance: Default::default(),
        };
        for (src, dst, confidence, line) in [
            (
                "controllers/order.rs::OrderController",
                "services/order.rs::OrderService",
                Confidence::Extracted,
                4,
            ),
            (
                "controllers/order.rs::OrderController",
                "services/order.rs::OrderService",
                Confidence::Inferred,
                5,
            ),
            (
                "controllers/billing.rs::BillingController",
                "services/billing.rs::BillingService",
                Confidence::Extracted,
                4,
            ),
        ] {
            graph.add_edge(field_edge(src, dst, confidence, line));
        }
        let root = fs::canonicalize(directory.path()).unwrap();
        let graph_file = GraphFile::from_parts(&graph, &display_path(&root), vec![]);
        let manifest = IndexManifest::new(&root, "rust");
        let bridge = Bridge::from_parts(graph_file, manifest, None).unwrap();

        let response = bridge.handle("GET", "/api/view/domain?domain_id=order", "");
        assert_eq!(response.status, 200);
        let view: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(view["domain_id"], "order");
        assert!(view["scope"].is_null());
        let ids: Vec<&str> = view["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|node| node["id"].as_str())
            .collect();
        assert_eq!(ids.len(), 2, "只返回 order 域类型: {ids:?}");
        assert!(ids.contains(&"controllers/order.rs::OrderController"));
        assert!(ids.contains(&"services/order.rs::OrderService"));
        assert!(ids.iter().all(|id| !id.contains("billing")));
        let mut containers: Vec<&str> = view["containers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|container| container["path"].as_str())
            .collect();
        containers.sort_unstable();
        assert_eq!(
            containers,
            vec!["controllers/order.rs", "services/order.rs"]
        );

        let missing = bridge.handle("GET", "/api/view/domain?domain_id=missing", "");
        assert_eq!(missing.status, 200);
        let missing: Value = serde_json::from_slice(&missing.body).unwrap();
        assert_eq!(missing["domain_id"], "missing");
        assert_eq!(missing["nodes"].as_array().map(Vec::len), Some(0));

        let find_edge = |view: &Value| -> Value {
            view["file_edges"]
                .as_array()
                .unwrap()
                .iter()
                .find(|edge| {
                    edge["src"] == "controllers/order.rs" && edge["dst"] == "services/order.rs"
                })
                .cloned()
                .expect("order 文件边")
        };
        let defaults = bridge.handle("GET", "/api/view/domains", "");
        assert_eq!(defaults.status, 200);
        let defaults: Value = serde_json::from_slice(&defaults.body).unwrap();
        let edge = find_edge(&defaults);
        assert_eq!(edge["ref_count"], 2);
        assert_eq!(edge["relations"]["has_field"], 2);
        assert_eq!(edge["inferred_ref_count"], 1);
        assert_eq!(edge["boundary_violation"], false);

        let exact = bridge.handle("GET", "/api/view/domains?extracted_only=true", "");
        assert_eq!(exact.status, 200);
        let exact: Value = serde_json::from_slice(&exact.body).unwrap();
        let edge = find_edge(&exact);
        assert_eq!(edge["ref_count"], 1);
        assert_eq!(edge["relations"]["has_field"], 1);
        assert_eq!(edge["inferred_ref_count"], 0);
    }

    #[test]
    fn alignment_view_defaults_to_hiding_tests_and_honours_hide_tests() {
        let (_directory, bridge) = domain_filter_fixture();
        let hidden = bridge.handle("GET", "/api/view/alignment", "");
        assert_eq!(hidden.status, 200);
        let hidden: Value = serde_json::from_slice(&hidden.body).unwrap();
        assert_eq!(alignment_file_count(&hidden), 1);
        assert!(hidden["scope"].is_null(), "缺省 scope 应为全局顶层口径");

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
    fn alignment_view_honours_scope_and_groups_next_level() {
        let (_directory, bridge) = domain_filter_fixture();
        let global = bridge.handle("GET", "/api/view/alignment", "");
        assert_eq!(global.status, 200);
        let global: Value = serde_json::from_slice(&global.body).unwrap();
        assert_eq!(global["left_nodes"][0]["id"], "package:crates/a");

        let scoped = bridge.handle("GET", "/api/view/alignment?scope=crates/a", "");
        assert_eq!(scoped.status, 200);
        let scoped: Value = serde_json::from_slice(&scoped.body).unwrap();
        assert_eq!(scoped["scope"], "crates/a");
        assert_eq!(alignment_file_count(&scoped), 1);
        assert_eq!(
            scoped["left_nodes"].as_array().map(|nodes| nodes
                .iter()
                .map(|node| (
                    node["id"].as_str().unwrap_or_default(),
                    node["label"].as_str().unwrap_or_default(),
                    node["kind"].as_str().unwrap_or_default(),
                ))
                .collect::<Vec<_>>()),
            Some(vec![("dir:crates/a/src", "src", "directory")])
        );
        assert_eq!(scoped["ribbons"][0]["left_id"], "dir:crates/a/src");
        assert_eq!(scoped["left_nodes"][0]["file_count"], 1);

        let deeper = bridge.handle("GET", "/api/view/alignment?scope=crates%2Fa%2Fsrc", "");
        assert_eq!(deeper.status, 200);
        let deeper: Value = serde_json::from_slice(&deeper.body).unwrap();
        assert_eq!(deeper["scope"], "crates/a/src");
        assert_eq!(deeper["left_nodes"][0]["id"], "file:crates/a/src/main.rs");
        assert_eq!(deeper["left_nodes"][0]["label"], "main.rs");
        assert_eq!(deeper["left_nodes"][0]["kind"], "file");
        assert_eq!(alignment_file_count(&deeper), 1);

        let missing = bridge.handle("GET", "/api/view/alignment?scope=crates/absent", "");
        assert_eq!(missing.status, 200);
        let missing: Value = serde_json::from_slice(&missing.body).unwrap();
        assert_eq!(missing["scope"], "crates/absent");
        assert_eq!(alignment_file_count(&missing), 0);
        assert_eq!(missing["ribbons"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn alignment_scopes_reuse_cached_domain_projection_and_spec_edit_invalidates() {
        let (directory, bridge) = domain_filter_fixture();
        let path = directory.path().join(ARCH_SPEC_FILE);
        fs::write(
            &path,
            "version = 2\nmode = \"allowlist\"\n[domains.alpha]\ninclude_globs = [\"crates/a/**\"]\n",
        )
        .unwrap();

        let global = bridge.handle("GET", "/api/view/alignment", "");
        assert_eq!(global.status, 200);
        assert_eq!(
            bridge.domain_cache_mode(),
            Some(karta_view::RecomputeMode::Full),
            "首个对齐请求建立领域缓存"
        );

        // 下钻只改变 scope：必须复用同一份治理投影，不再重复领域发现全量计算。
        let scoped = bridge.handle("GET", "/api/view/alignment?scope=crates%2Fa", "");
        assert_eq!(scoped.status, 200);
        let scoped: Value = serde_json::from_slice(&scoped.body).unwrap();
        assert_eq!(alignment_file_count(&scoped), 1);
        assert_eq!(
            bridge.domain_cache_mode(),
            Some(karta_view::RecomputeMode::Incremental),
            "scope 下钻必须命中缓存"
        );

        // `/api/view/domains` 与 alignment 共享同一份缓存投影。
        let domains = bridge.handle("GET", "/api/view/domains", "");
        assert_eq!(domains.status, 200);
        let domains: Value = serde_json::from_slice(&domains.body).unwrap();
        assert_eq!(domains["domains"][0]["id"], "alpha");
        assert_eq!(
            bridge.domain_cache_mode(),
            Some(karta_view::RecomputeMode::Incremental)
        );

        // 外部修改配置后不能继续用旧缓存：sync 重建并返回新域。
        fs::write(
            &path,
            "version = 2\nmode = \"allowlist\"\n[domains.beta]\ninclude_globs = [\"crates/a/**\"]\n",
        )
        .unwrap();
        let changed = bridge.handle("GET", "/api/view/domains", "");
        assert_eq!(changed.status, 200);
        let changed: Value = serde_json::from_slice(&changed.body).unwrap();
        assert_eq!(changed["domains"][0]["id"], "beta");
        assert_eq!(
            bridge.domain_cache_mode(),
            Some(karta_view::RecomputeMode::Full),
            "配置结构变化必须失效重建"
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
            ("GET", "/api/arch/draft", ""),
            // 追加在末尾:下标断言与顺序绑定,新端点不许挤动已有响应。
            ("GET", "/api/view/events?limit=10", ""),
            ("GET", "/api/export?view=events&format=mermaid", ""),
            ("GET", "/api/symbol-tree", ""),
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
        assert!(responses[4]["nodes"].as_array().is_some_and(
            |nodes| !nodes.is_empty() && nodes.iter().all(|node| node["side"] != "inbound")
        ));
        assert!(responses[4]["edges"].as_array().is_some_and(|edges| {
            !edges.is_empty()
                && edges
                    .iter()
                    .all(|edge| edge["src_side"] == "focus" && edge["dst_side"] == "outbound")
        }));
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
        assert!(
            responses[16]["content"].as_str().is_some_and(
                |content| content.contains("[domains.") && content.contains("version = 2")
            ),
            "{}",
            responses[16]
        );
        assert!(responses[16]["modules"].as_u64().is_some_and(|n| n > 0));
        assert_eq!(responses[16]["format"], "toml");
        assert!(responses[19]["entries"].as_array().is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry["entry_kind"] == "directory" && entry["path"] == "crates")
        }));

        let (flow_status, flow) = request(
            address,
            "GET",
            "/api/view/flow?entry=main&granularity=file&max_depth=4",
            "",
        );
        assert_eq!(flow_status, 200);
        assert_eq!(flow["entry"]["label"], "main");
        // 没注入 CFG 降级器时必须是显式降级,并给出升级提示。
        assert_eq!(flow["analysis_mode"], "degraded_summary_only");
        assert!(flow["upgrade_hint"].is_string(), "{flow}");
        assert!(
            flow["icfg_nodes"]
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(|node| {
                    node["fn_id"] == "crates/b/src/lib.rs::run" || node["label"] == "run"
                })),
            "降级视图仍然要投影跨过程调用节点: {flow}"
        );
        assert!(
            flow["icfg_edges"]
                .as_array()
                .is_some_and(|edges| !edges.is_empty()),
            "降级视图要有可核实的 call 边: {flow}"
        );
        assert_eq!(flow["source_stale_warning"], Value::Null);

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
        assert_eq!(
            all["groups"]
                .as_array()
                .map(|groups| {
                    groups
                        .iter()
                        .filter_map(|group| group["summary"]["total_endpoints"].as_u64())
                        .sum::<u64>()
                })
                .unwrap_or_default(),
            4,
            "Bridge 必须返回完整全景分组"
        );
        let (group_status, group) = request(
            address,
            "GET",
            "/api/view/contracts?group_by=path&group=contract-group%3Ahttp%3A%2Fapi",
            "",
        );
        assert_eq!(group_status, 200, "{group}");
        assert_eq!(group["total_count"], 2);
        assert!(group["endpoints"].as_array().is_some_and(|endpoints| {
            endpoints.iter().all(|endpoint| {
                endpoint["path"]
                    .as_str()
                    .is_some_and(|path| path.starts_with("/api"))
            })
        }));
        assert_eq!(
            group["groups"]
                .as_array()
                .map(|groups| {
                    groups
                        .iter()
                        .filter_map(|item| item["summary"]["total_endpoints"].as_u64())
                        .sum::<u64>()
                })
                .unwrap_or_default(),
            4,
            "下钻后仍返回完整分组，便于恢复全景"
        );
        // 异常优先，再按协议/路径稳定排序。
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
                "endpoint:rpc:demo.Api/Ping",
                "endpoint:mcp:query_contracts",
                "endpoint:http:GET:/api/view/arch",
            ]
        );
        assert_eq!(all["endpoints"][0]["health"], "dangling_client");
        assert_eq!(all["endpoints"][0]["signature"], "unresolved_endpoint");
        assert_eq!(all["endpoints"][3]["health"], "connected");
        assert_eq!(all["endpoints"][3]["caller_count"], 1);
        assert_eq!(all["endpoints"][3]["handler_count"], 1);
        assert_eq!(all["endpoints"][3]["domain_id"], "api");
        assert_eq!(all["endpoints"][3]["test_caller_count"], 1);
        assert_eq!(all["endpoints"][3]["handler_signatures"][0], "fn api()");
        assert_eq!(
            all["endpoints"][3]["effects"]["reads_tables"][0]["resource"],
            "orders"
        );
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
        assert_eq!(
            anonymous["endpoints"]
                .as_array()
                .and_then(|endpoints| {
                    endpoints
                        .iter()
                        .find(|endpoint| endpoint["id"] == "endpoint:http:GET:/api/view/arch")
                })
                .and_then(|endpoint| endpoint["caller_count"].as_u64()),
            Some(2),
            "异常优先后仍须按端点 ID 校验参与方，不能依赖旧下标"
        );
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
        fs::write(
            dir.path().join("karta.arch.toml"),
            "version = 2\n[domains.api]\ninclude_globs = [\"crates/api/**\"]\n",
        )
        .unwrap();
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
                doc: None,
                deprecated: false,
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
                doc: None,
                deprecated: false,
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
                scope: if file.contains("/tests/") {
                    karta_model::graph::EdgeScope::Test
                } else {
                    karta_model::graph::EdgeScope::Production
                },
                provenance: Default::default(),
                file: Some(file.into()),
                line,
            });
        }
        graph.set_flow_index(Some(karta_model::effects::FlowIndex {
            effect_summary: karta_model::effects::EffectSummaryTable {
                summaries: std::collections::BTreeMap::from([(
                    "crates/api/src/api.rs::Bridge::api".to_string(),
                    karta_model::effects::CompactEffectSummary {
                        symbol_id: 0,
                        must_bits: 1 << karta_model::pipeline::EffectKind::DbRead.bit(),
                        may_bits: 0,
                        mutated_params: 0,
                        tx_flags: 0,
                        scc_id: 0,
                        is_pure_utility: false,
                        resource_range: (0, 1),
                    },
                )]),
                resource_pool: vec!["db_read:orders".into()],
                resource_modalities: vec![karta_model::effects::EffectModality::Must],
            },
            ..Default::default()
        }));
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
                doc: None,
                deprecated: false,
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
                doc: None,
                deprecated: false,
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
                doc: None,
                deprecated: false,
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

    /// 业务流夹具:HTTP 端点 → 处理函数 → 存取函数,外加一条事件通道。
    ///
    /// 清单里故意给 `handler.rs` 写错内容戳,用来验证 `source_stale_warning`。
    fn flow_fixture_parts() -> (TempDir, Graph, IndexManifest) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("crates/api/src")).unwrap();
        let handler_file = "crates/api/src/handler.rs";
        let store_file = "crates/api/src/store.rs";
        let handler_source = "pub fn handle() {\n    load();\n}\n";
        let store_source = "pub fn load() {}\n";
        fs::write(dir.path().join(handler_file), handler_source).unwrap();
        fs::write(dir.path().join(store_file), store_source).unwrap();

        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta(handler_file, 3, Some("rust")));
        graph.add_node(Node::file_with_meta(store_file, 1, Some("rust")));
        for (id, label, kind, file, line) in [
            (
                "endpoint:http:GET:/api/orders",
                "/api/orders",
                NodeKind::ApiEndpoint,
                handler_file,
                1,
            ),
            (
                "event:kafka:order.created",
                "kafka:order.created",
                NodeKind::EventChannel,
                handler_file,
                1,
            ),
            (
                "crates/api/src/handler.rs::handle",
                "handle",
                NodeKind::Function,
                handler_file,
                1,
            ),
            (
                "crates/api/src/store.rs::load",
                "load",
                NodeKind::Function,
                store_file,
                1,
            ),
            (
                "crates/api/src/handler.rs::Order",
                "Order",
                NodeKind::Struct,
                handler_file,
                1,
            ),
        ] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: label.into(),
                kind,
                file: file.into(),
                line,
                end_line: line + 1,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        for (src, dst, relation, file, line) in [
            (
                "endpoint:http:GET:/api/orders",
                "crates/api/src/handler.rs::handle",
                Relation::HandledBy,
                handler_file,
                1,
            ),
            (
                "event:kafka:order.created",
                "crates/api/src/handler.rs::handle",
                Relation::SubscribesEvent,
                handler_file,
                2,
            ),
            (
                "crates/api/src/handler.rs::handle",
                "crates/api/src/store.rs::load",
                Relation::Calls,
                handler_file,
                2,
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
        let mut manifest = IndexManifest::new(&root, "rust");
        manifest.files.insert(
            handler_file.into(),
            karta_index::FileStamp {
                size: handler_source.len() as u64,
                mtime_ms: 1,
                // 故意写错:磁盘内容戳一定与它不同。
                hash: "0000000000000000".into(),
                lines: 3,
                ..karta_index::FileStamp::default()
            },
        );
        manifest.files.insert(
            store_file.into(),
            karta_index::FileStamp {
                size: store_source.len() as u64,
                mtime_ms: 1,
                hash: crate::bridge::fnv1a64_hex(store_source.as_bytes()),
                lines: 1,
                ..karta_index::FileStamp::default()
            },
        );
        (dir, graph, manifest)
    }

    fn flow_fixture() -> (TempDir, Bridge) {
        let (dir, graph, manifest) = flow_fixture_parts();
        let root = fs::canonicalize(dir.path()).unwrap();
        let graph_file = GraphFile::from_parts(&graph, &display_path(&root), Vec::new());
        let bridge = Bridge::from_parts(graph_file, manifest, None).unwrap();
        (dir, bridge)
    }

    #[test]
    fn flow_api_serves_endpoint_event_and_function_entries() {
        let (_dir, bridge) = flow_fixture();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();

        for (path, expected_entry) in [
            (
                "/api/view/flow?entry=endpoint:http:GET:/api/orders",
                "endpoint:http:GET:/api/orders",
            ),
            (
                "/api/view/flow?event=event:kafka:order.created",
                "event:kafka:order.created",
            ),
            (
                "/api/view/flow?function=crates/api/src/handler.rs::handle",
                "crates/api/src/handler.rs::handle",
            ),
        ] {
            let (status, view) = request(address, "GET", path, "");
            assert_eq!(status, 200, "{path}: {view}");
            assert_eq!(view["entry"]["id"], expected_entry, "{path}");
            assert_eq!(view["analysis_mode"], "degraded_summary_only");
            assert!(
                view["icfg_nodes"]
                    .as_array()
                    .is_some_and(|nodes| nodes.iter().any(|node| {
                        node["label"] == "load"
                            || node["fn_id"] == "crates/api/src/handler.rs::handle"
                    })),
                "{path} 应投影处理链: {view}"
            );
            assert_eq!(view["truncated"], false);
            assert!(view["outcomes"].is_array());
            assert!(view["sequence_events"].is_array());
            assert!(view["side_effect_slice"]["nodes"].is_array());
            // 清单里 handler.rs 的内容戳与磁盘不同:必须显式提示过期。
            assert!(
                view["source_stale_warning"]
                    .as_str()
                    .is_some_and(|warning| warning.contains("handler.rs")),
                "{path} 缺少源码过期提示: {view}"
            );
        }

        // 结构体不是业务入口:明确 400,而不是空视图。
        let (status, invalid) = request(address, "GET", "/api/view/flow?entry=Order", "");
        assert_eq!(status, 400, "{invalid}");
        assert!(
            invalid["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("HTTP/RPC/MCP")),
            "{invalid}"
        );

        // 未知 snapshot_mode:400,不静默按 auto 处理。
        let (status, invalid) = request(
            address,
            "GET",
            "/api/view/flow?entry=crates/api/src/handler.rs::handle&snapshot_mode=bogus",
            "",
        );
        assert_eq!(status, 400);
        assert!(
            invalid["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("snapshot_mode")),
            "{invalid}"
        );

        // 未知入口:400 并说清是哪个 token。
        let (status, invalid) = request(address, "GET", "/api/view/flow?entry=ghost_entry", "");
        assert_eq!(status, 400, "{invalid}");
    }

    /// 把一份「只有一棵快照节点的视图」写进 `<root>/.karta/flow-snapshots.json`。
    ///
    /// 快照节点的 `file` 固定指向 `crates/api/src/handler.rs`,这样清单内容戳写错时
    /// `source_stale_warning`(以及 `auto` 的 stale 判定)都会命中。
    fn write_flow_snapshot(dir: &TempDir, entry: &str) {
        write_flow_bundle(dir, entry, "snapshot::entry");
    }

    /// 按入口写单视图快照包;`node_id` 让不同代快照内容可辨识(热重载测试用)。
    fn write_flow_bundle(dir: &TempDir, entry: &str, node_id: &str) {
        let mut bundle = FlowSnapshotBundle::default();
        let mut view = BusinessFlowView {
            analysis_mode: AnalysisMode::FullIcfg,
            entry: Some(karta_analysis::flow::EntryCandidate {
                id: entry.into(),
                label: "/api/orders".into(),
                kind: NodeKind::ApiEndpoint,
                entry_kind: karta_model::EntryKind::HttpEndpoint,
                file: "crates/api/src/handler.rs".into(),
                line: 1,
                group: "crates".into(),
                signature: None,
                reachable_groups: 1,
                out_degree: 1,
            }),
            ..BusinessFlowView::default()
        };
        view.icfg_nodes.push(karta_analysis::IcfgNode {
            id: node_id.into(),
            label: node_id.into(),
            file: "crates/api/src/handler.rs".into(),
            line: 1,
            ..karta_analysis::IcfgNode::default()
        });
        view.decision_tree.push(karta_view::DecisionTreeNode {
            id: node_id.into(),
            label: node_id.into(),
            ..karta_view::DecisionTreeNode::default()
        });
        bundle.views.insert(entry.into(), view);
        fs::create_dir_all(dir.path().join(".karta")).unwrap();
        fs::write(
            dir.path()
                .join(".karta")
                .join(crate::bridge::FLOW_SNAPSHOT_FILE),
            serde_json::to_vec(&bundle).unwrap(),
        )
        .unwrap();
    }

    /// 用同一份图重新构造 Bridge:快照文件只在这个时刻被装载。
    fn flow_snapshot_bridge(dir: &TempDir, graph: &Graph, manifest: IndexManifest) -> Bridge {
        let root = fs::canonicalize(dir.path()).unwrap();
        Bridge::from_parts(
            GraphFile::from_parts(graph, &display_path(&root), Vec::new()),
            manifest,
            None,
        )
        .unwrap()
    }

    #[test]
    fn snapshot_compatibility_tracks_every_request_option() {
        let compatible = |query: &str| {
            let parsed = Query::parse(query).unwrap();
            snapshot_options_compatible(&flow_options(&parsed).unwrap(), &expanded_fn_ids(&parsed))
        };
        // 缺省 / 显式写回默认值:与快照生成口径一致,可以复用快照。
        assert!(compatible(""));
        assert!(compatible(
            "max_depth=6&max_steps=120&max_nodes=180&max_visited=5000&include_callers=true&hide_tests=true&granularity=group&collapse_fanout_over=25"
        ));
        // 前端默认请求(`state/params.ts` 的 `flowParams`)逐字照抄:必须命中快照。
        // `relations=calls`/`extracted_only=false` 不参与判定——ICFG 投影不读这些过滤位。
        assert!(compatible(
            "hide_tests=true&extracted_only=false&relations=calls&max_depth=6&max_nodes=180&include_callers=true&show_pure=false"
        ));
        // 真正会改变快照内容的参数:偏离默认就判为不兼容,改走现场构建。
        for query in [
            "max_depth=5",
            "max_steps=60",
            "max_nodes=100",
            "max_visited=4000",
            "include_callers=false",
            "hide_tests=false",
            "granularity=file",
            "collapse_same_lane=1",
            "collapse_fanout_over=5",
            "expanded=crates/api/src/handler.rs::handle",
        ] {
            assert!(!compatible(query), "{query} 必须判为与快照口径不兼容");
        }
    }

    #[test]
    fn flow_api_serves_cached_snapshot_from_workspace_file() {
        let (dir, graph, _manifest) = flow_fixture_parts();
        let entry = "endpoint:http:GET:/api/orders";
        write_flow_snapshot(&dir, entry);
        let root = fs::canonicalize(dir.path()).unwrap();
        let bridge = flow_snapshot_bridge(&dir, &graph, IndexManifest::new(&root, "rust"));
        assert_eq!(bridge.flow_snapshot_count(), 1);
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();
        let (status, view) = request(
            address,
            "GET",
            "/api/view/flow?entry=endpoint:http:GET:/api/orders",
            "",
        );
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["analysis_mode"], "cached_snapshot");
        assert_eq!(view["icfg_nodes"][0]["id"], "snapshot::entry");
        assert_eq!(view["decision_tree"][0]["id"], "snapshot::entry");
        // 显式要求现场 ICFG 但宿主没注入降级器:退回降级,不假装有快照。
        let (status, live) = request(
            address,
            "GET",
            "/api/view/flow?entry=endpoint:http:GET:/api/orders&snapshot_mode=full",
            "",
        );
        assert_eq!(status, 200);
        assert_eq!(live["analysis_mode"], "degraded_summary_only");
    }

    #[test]
    fn flow_auto_snapshot_yields_to_request_options() {
        let (dir, graph, _manifest) = flow_fixture_parts();
        let entry = "endpoint:http:GET:/api/orders";
        write_flow_snapshot(&dir, entry);
        let root = fs::canonicalize(dir.path()).unwrap();
        let bridge = flow_snapshot_bridge(&dir, &graph, IndexManifest::new(&root, "rust"));
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();
        let base = "/api/view/flow?entry=endpoint:http:GET:/api/orders";

        // 缺省口径:命中快照。
        let (status, view) = request(address, "GET", base, "");
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["analysis_mode"], "cached_snapshot");

        // 前端默认请求(`state/params.ts::flowParams` 的完整查询串):同样命中快照。
        // 这条断言守住 P1-HOST-1 的另一半——收紧缓存条件不能把 UI 的常规路径打死。
        let ui = "hide_tests=true&extracted_only=false&relations=calls&max_depth=6&max_nodes=180&include_callers=true&show_pure=false";
        let (status, from_ui) = request(address, "GET", &format!("{base}&{ui}"), "");
        assert_eq!(status, 200, "{from_ui}");
        assert_eq!(
            from_ui["analysis_mode"], "cached_snapshot",
            "前端默认口径必须继续命中快照: {from_ui}"
        );

        // 用户传入任何预算/过滤/展开参数:快照不得再屏蔽它们,必须现场构建并说明原因。
        for drift in [
            "max_depth=3",
            "max_steps=20",
            "max_nodes=40",
            "max_visited=1000",
            "include_callers=false",
            "hide_tests=false",
            "expanded=crates/api/src/handler.rs::handle",
        ] {
            let (status, view) = request(address, "GET", &format!("{base}&{drift}"), "");
            assert_eq!(status, 200, "{drift}: {view}");
            assert_ne!(
                view["analysis_mode"], "cached_snapshot",
                "{drift} 被预构快照屏蔽了: {view}"
            );
            assert!(
                !view["icfg_nodes"]
                    .as_array()
                    .is_some_and(|nodes| nodes.iter().any(|node| node["id"] == "snapshot::entry")),
                "{drift} 仍是快照内容: {view}"
            );
            assert!(
                view["upgrade_hint"]
                    .as_str()
                    .is_some_and(|hint| hint.contains("未复用预构快照")),
                "{drift} 缺少跳过快照的原因: {view}"
            );
        }

        // 显式 `cached` 是用户点名要预构快照:仍交付快照,但把参数偏差写进提示。
        let (status, explicit) = request(
            address,
            "GET",
            &format!("{base}&snapshot_mode=cached&max_nodes=40"),
            "",
        );
        assert_eq!(status, 200, "{explicit}");
        assert_eq!(explicit["analysis_mode"], "cached_snapshot");
        assert!(
            explicit["upgrade_hint"].as_str().is_some_and(
                |hint| hint.contains("请求参数") && hint.contains("snapshot_mode=full")
            ),
            "{explicit}"
        );
    }

    #[test]
    fn flow_auto_skips_stale_snapshot_but_explicit_cached_keeps_it() {
        let (dir, graph, manifest) = flow_fixture_parts();
        let entry = "endpoint:http:GET:/api/orders";
        write_flow_snapshot(&dir, entry);
        // 夹具里的 `handler.rs` 内容戳故意写错 → 快照涉及的文件已 stale。
        let bridge = flow_snapshot_bridge(&dir, &graph, manifest);
        assert_eq!(bridge.flow_snapshot_count(), 1);
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();
        let base = "/api/view/flow?entry=endpoint:http:GET:/api/orders";

        // `auto`:源码已改动,不能拿索引时的快照冒充磁盘现状。
        let (status, view) = request(address, "GET", base, "");
        assert_eq!(status, 200, "{view}");
        assert_ne!(view["analysis_mode"], "cached_snapshot", "{view}");
        assert!(
            view["source_stale_warning"]
                .as_str()
                .is_some_and(|warning| warning.contains("handler.rs")),
            "{view}"
        );
        assert!(
            view["upgrade_hint"].as_str().is_some_and(
                |hint| hint.contains("未复用预构快照") && hint.contains("索引后已改动")
            ),
            "{view}"
        );

        // 显式 `cached`:仍给快照(用户知情的降级),但过期与偏差都要留在响应里。
        let (status, explicit) =
            request(address, "GET", &format!("{base}&snapshot_mode=cached"), "");
        assert_eq!(status, 200, "{explicit}");
        assert_eq!(explicit["analysis_mode"], "cached_snapshot");
        assert!(
            explicit["source_stale_warning"]
                .as_str()
                .is_some_and(|warning| warning.contains("handler.rs")),
            "{explicit}"
        );
        assert!(
            explicit["upgrade_hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("索引后已改动")),
            "{explicit}"
        );
    }

    #[test]
    fn batch_flow_snapshots_builds_bundle_and_caps_entries() {
        let (_dir, bridge) = flow_fixture();
        let server = bridge.spawn(0).unwrap();
        let address = server.local_addr();
        let (status, bundle) = request(
            address,
            "POST",
            "/api/view/flow/batch-snapshots",
            "{\"entries\":[\"endpoint:http:GET:/api/orders\",\"event:kafka:order.created\"]}",
        );
        assert_eq!(status, 200, "{bundle}");
        assert_eq!(bundle["schema"], 1);
        assert_eq!(
            bundle["views"]["endpoint:http:GET:/api/orders"]["entry"]["id"],
            "endpoint:http:GET:/api/orders"
        );
        assert_eq!(
            bundle["views"]["event:kafka:order.created"]["entry"]["kind"],
            "event_channel"
        );

        let too_many: Vec<String> = (0..65).map(|index| format!("entry_{index}")).collect();
        let body = serde_json::json!({"entries": too_many}).to_string();
        let (status, invalid) = request(address, "POST", "/api/view/flow/batch-snapshots", &body);
        assert_eq!(status, 400);
        assert!(
            invalid["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("64")),
            "{invalid}"
        );

        let (status, _) = request(
            address,
            "POST",
            "/api/view/flow/batch-snapshots",
            "{\"entries\":[]}",
        );
        assert_eq!(status, 400);
        let (status, _) = request(
            address,
            "POST",
            "/api/view/flow/batch-snapshots",
            "{\"entries\":\"endpoint:http:GET:/api/orders\"}",
        );
        assert_eq!(status, 400);
    }

    #[test]
    fn workspace_source_reader_rejects_escape_and_oversize() {
        use karta_analysis::SourceReader;

        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        let source = "pub fn run() {}\n";
        fs::write(dir.path().join("src/a.rs"), source).unwrap();
        let reader = crate::bridge::WorkspaceSourceReader::with_defaults(dir.path());
        let slice = reader
            .read_source("src/a.rs")
            .expect("工作区内文件可读")
            .expect("文件存在");
        assert_eq!(slice.path, "src/a.rs");
        assert_eq!(slice.hash, crate::bridge::fnv1a64_hex(source.as_bytes()));
        assert_eq!(slice.language, karta_model::Language::Rust);
        assert_eq!(slice.source, source);
        assert_eq!(
            reader.digest("src/a.rs").as_deref(),
            Some(slice.hash.as_str())
        );

        for escape in [
            "../outside.rs",
            "src/../../outside.rs",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "",
        ] {
            assert!(reader.read_source(escape).is_err(), "{escape} 必须被拒绝");
        }
        // 缺失文件是"没有源码",不是逃逸错误。
        assert!(matches!(reader.read_source("src/missing.rs"), Ok(None)));

        // 单个文件超过上限:跳过,绝不读完再解析。
        let tight = crate::bridge::WorkspaceSourceReader::new(dir.path(), 4);
        assert!(matches!(tight.read_source("src/a.rs"), Ok(None)));

        // 符号链接指向工作区外:必须报错(Windows 无权限创建时跳过)。
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret.rs");
        fs::write(&outside_file, "fn secret() {}\n").unwrap();
        let link = dir.path().join("src/link.rs");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside_file, &link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&outside_file, &link);
        if linked.is_ok() {
            assert!(
                reader.read_source("src/link.rs").is_err(),
                "符号链接逃逸必须被拒绝"
            );
        }
    }

    /// 解析一次 API 响应体;`handle` 是 crate 内部入口,与 HTTP 服务共用同一条路由。
    fn api_json(bridge: &Bridge, method: &str, target: &str, body: &str) -> (u16, Value) {
        let response = bridge.handle(method, target, body);
        (
            response.status,
            serde_json::from_slice(&response.body).expect("JSON 响应"),
        )
    }

    /// 按 `karta index` 的落盘顺序把 (图, 清单) 原子写到 `<dir>/.karta/`:
    /// 先 `graph.json` 后 `manifest.json`,热重载据此后置的清单判定一次提交。
    fn write_index_pair(dir: &TempDir, graph: &Graph, manifest: &IndexManifest) {
        write_graph_file(dir, graph);
        write_manifest_file(dir, manifest);
    }

    /// 只写 `graph.json`(模拟索引提交窗口的前半程)。
    fn write_graph_file(dir: &TempDir, graph: &Graph) {
        write_graph_at(&dir.path().join(".karta"), graph);
    }

    /// 往指定 `.karta` 目录写 `graph.json`(路径版,供测试探针在别的线程/闭包里使用)。
    fn write_graph_at(karta: &Path, graph: &Graph) {
        fs::create_dir_all(karta).unwrap();
        let root = fs::canonicalize(karta.parent().unwrap()).unwrap();
        let graph_file = GraphFile::from_parts(graph, &display_path(&root), Vec::new());
        let graph_path = karta.join("graph.json");
        let mut attempts = 0;
        while let Err(error) = graph_file.save_atomic(&graph_path) {
            attempts += 1;
            assert!(
                attempts < 40,
                "写 {} 失败: {error}",
                display_path(&graph_path)
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// 只写 `manifest.json`(模拟索引提交窗口的后半程/提交标记)。
    fn write_manifest_file(dir: &TempDir, manifest: &IndexManifest) {
        write_manifest_at(&dir.path().join(".karta"), manifest);
    }

    /// 往指定 `.karta` 目录写 `manifest.json`(路径版)。
    fn write_manifest_at(karta: &Path, manifest: &IndexManifest) {
        fs::create_dir_all(karta).unwrap();
        let manifest_path = karta.join("manifest.json");
        let mut attempts = 0;
        while let Err(error) = manifest.save_atomic(&manifest_path) {
            attempts += 1;
            assert!(
                attempts < 40,
                "写 {} 失败: {error}",
                display_path(&manifest_path)
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// 把文件的 mtime 显式设成已知值(用于复现「同一 mtime 滴答落盘」)。
    fn set_modified(path: &Path, modified: std::time::SystemTime) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
    }

    /// 把 `target` 的 mtime 设成与 `reference` 完全相同。
    fn force_same_mtime(target: &Path, reference: &Path) {
        let modified = fs::metadata(reference).unwrap().modified().unwrap();
        set_modified(target, modified);
    }

    /// 把字节直接写到 `path` 并强制 mtime(用于构造「同 metadata、不同内容」的产物)。
    fn write_bytes_at(path: &Path, bytes: &[u8], modified: std::time::SystemTime) {
        fs::write(path, bytes).unwrap();
        set_modified(path, modified);
    }

    /// 清单的序列化字节(`serde_json` 口径,字段顺序固定)。
    fn manifest_json(manifest: &IndexManifest) -> Vec<u8> {
        serde_json::to_vec(manifest).unwrap()
    }

    /// 用 `kept_dirs` 里的填充串把清单补到与 `reference` 逐字节等长。
    ///
    /// 用于复现「同一 mtime 滴答、**同一长度**」下内容不同的两份清单:此时 metadata 完全
    /// 相同,只有内容戳能把后一份认成一次新提交。
    fn pad_manifest_to_match(manifest: &mut IndexManifest, reference: &[u8]) {
        // `,"kept_dirs":[""]` 的固定开销,填充串只增加净内容长度。
        const OVERHEAD: usize = ",\"kept_dirs\":[\"\"]".len();
        let base = manifest_json(manifest).len();
        let pad = reference
            .len()
            .checked_sub(base + OVERHEAD)
            .expect("参照清单比待补齐清单还短,无法构造等长对");
        manifest.kept_dirs = vec!["x".repeat(pad)];
        assert_eq!(
            manifest_json(manifest).len(),
            reference.len(),
            "补齐后两份清单必须逐字节等长"
        );
    }

    /// 真实落盘的热重载夹具:节点数、清单 `extractor` 与覆盖率逐代可区分。
    fn hot_reload_parts(
        dir: &TempDir,
        symbols: &[&str],
        extractor: &str,
    ) -> (Graph, IndexManifest) {
        let source = "pub fn alpha() {}\n";
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.rs"), source).unwrap();
        let mut graph = Graph::new();
        graph.add_node(Node::file_with_meta("src/lib.rs", 1, Some("rust")));
        for symbol in symbols {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("src/lib.rs::{symbol}"),
                label: (*symbol).into(),
                kind: NodeKind::Function,
                file: "src/lib.rs".into(),
                line: 1,
                end_line: 2,
                signature: Some(format!("pub fn {symbol}()")),
                language: Some("rust".into()),
            });
        }
        let root = fs::canonicalize(dir.path()).unwrap();
        let mut manifest = IndexManifest::new(&root, extractor);
        manifest.files.insert(
            "src/lib.rs".into(),
            karta_index::FileStamp {
                size: source.len() as u64,
                hash: crate::bridge::fnv1a64_hex(source.as_bytes()),
                lines: 1,
                ..karta_index::FileStamp::default()
            },
        );
        manifest.coverage.insert(
            "rust".into(),
            LanguageCoverage {
                files: symbols.len(),
                extracted: symbols.len(),
            },
        );
        (graph, manifest)
    }

    fn hit_ids(body: &Value) -> Vec<String> {
        body["hits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|hit| hit["id"].as_str().map(str::to_string))
            .collect()
    }

    /// 真实重写 `graph.json` + `manifest.json` 后,下一次 API 必须看到新节点。
    #[test]
    fn hot_reload_publishes_rewritten_graph_and_manifest_on_next_api() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();
        assert_eq!(bridge.generation(), 1);
        assert_eq!(
            bridge.graph_path().map(display_path),
            Some(display_path(&fs::canonicalize(&graph_path).unwrap()))
        );

        let (status, first) = api_json(&bridge, "GET", "/api/search?q=alpha&limit=10", "");
        assert_eq!(status, 200, "{first}");
        assert!(hit_ids(&first).iter().any(|id| id == "src/lib.rs::alpha"));
        let (_, missing) = api_json(&bridge, "GET", "/api/search?q=beta&limit=10", "");
        assert!(!hit_ids(&missing).iter().any(|id| id == "src/lib.rs::beta"));

        // 第二代:图与清单一起重写(真实 save_atomic)。
        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["alpha", "beta"], "gen_b");
        write_index_pair(&dir, &graph_b, &manifest_b);
        let (status, second) = api_json(&bridge, "GET", "/api/search?q=beta&limit=10", "");
        assert_eq!(status, 200, "{second}");
        assert!(
            hit_ids(&second).iter().any(|id| id == "src/lib.rs::beta"),
            "下一次 API 必须看到新图节点: {second}"
        );
        assert!(
            bridge.generation() >= 2,
            "重写产物后必须发布新一代,实际 {}",
            bridge.generation()
        );

        // 图与清单必须同代:节点数来自新图,extractor 来自新清单。
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["nodes"], 3, "新图 1 文件 + alpha + beta: {state}");
        assert_eq!(state["extractor"], "gen_b", "清单必须与图同代: {state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert_eq!(state["hot_reload"]["generation"], bridge.generation());
        assert_eq!(state["hot_reload"]["manifest_present"], true);
        assert_eq!(state["hot_reload"]["enabled"], true);
    }

    /// 损坏的新图不能换掉上一代:服务保持可读,`/api/status` 必须诚实报错;修复后自动恢复。
    #[test]
    fn corrupt_new_graph_keeps_previous_snapshot_and_reports_error() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();

        // 半写/损坏的新图(JSON 不完整)。
        fs::write(&graph_path, b"{\"schema\":4,\"nodes\":[").unwrap();
        let (status, hits) = api_json(&bridge, "GET", "/api/search?q=alpha&limit=10", "");
        assert_eq!(status, 200, "换代失败时必须继续可读: {hits}");
        assert!(
            hit_ids(&hits).iter().any(|id| id == "src/lib.rs::alpha"),
            "上一代图不能被清空: {hits}"
        );

        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["nodes"], 2, "仍是上一代图: {state}");
        assert_eq!(state["extractor"], "gen_a", "仍是上一代清单: {state}");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        assert_eq!(state["hot_reload"]["generation"], 1, "{state}");
        assert!(
            state["hot_reload"]["error"]
                .as_str()
                .is_some_and(|error| error.contains("graph.json")),
            "错误必须点名损坏的产物: {state}"
        );

        // 修复:合法的新一代图 + 清单,下一次请求恢复 ready 并看到新节点。
        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["gamma"], "gen_b");
        write_index_pair(&dir, &graph_b, &manifest_b);
        let (status, hits) = api_json(&bridge, "GET", "/api/search?q=gamma&limit=10", "");
        assert_eq!(status, 200, "{hits}");
        assert!(
            hit_ids(&hits).iter().any(|id| id == "src/lib.rs::gamma"),
            "修复后必须装载新图: {hits}"
        );
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert!(
            state["hot_reload"]["generation"].as_u64().unwrap_or(0) >= 2,
            "{state}"
        );
        assert_eq!(state["extractor"], "gen_b", "{state}");
    }

    /// `flow-snapshots.json` 随代重载:新一代图/清单/快照一起发布,旧代快照不能残留。
    #[test]
    fn hot_reload_swaps_flow_snapshots_with_generation() {
        let (dir, graph_a, manifest_a) = flow_fixture_parts();
        write_index_pair(&dir, &graph_a, &manifest_a);
        write_flow_bundle(&dir, "endpoint:http:GET:/api/orders", "snapshot::a");
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();
        assert_eq!(bridge.flow_snapshot_count(), 1);
        let (status, view) = api_json(
            &bridge,
            "GET",
            "/api/view/flow?entry=endpoint:http:GET:/api/orders&snapshot_mode=cached",
            "",
        );
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["icfg_nodes"][0]["id"], "snapshot::a");

        // 第二代:新增端点 /api/invoices,清单同步换代,快照包只含新入口。
        let handler = "crates/api/src/handler.rs";
        let mut graph_b = graph_a.clone();
        graph_b.add_node(Node {
            doc: None,
            deprecated: false,
            id: "endpoint:http:GET:/api/invoices".into(),
            label: "/api/invoices".into(),
            kind: NodeKind::ApiEndpoint,
            file: handler.into(),
            line: 1,
            end_line: 2,
            signature: Some("fn invoice()".into()),
            language: Some("rust".into()),
        });
        graph_b.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "endpoint:http:GET:/api/invoices".into(),
            dst: "crates/api/src/handler.rs::handle".into(),
            relation: Relation::HandledBy,
            confidence: Confidence::Extracted,
            file: Some(handler.into()),
            line: 1,
        });
        let root = fs::canonicalize(dir.path()).unwrap();
        let manifest_b = IndexManifest::new(&root, "rust-b");
        write_index_pair(&dir, &graph_b, &manifest_b);
        write_flow_bundle(&dir, "endpoint:http:GET:/api/invoices", "snapshot::b");
        assert_eq!(bridge.flow_snapshot_count(), 1, "未换代前仍是旧代快照包");

        let (status, view) = api_json(
            &bridge,
            "GET",
            "/api/view/flow?entry=endpoint:http:GET:/api/invoices&snapshot_mode=cached",
            "",
        );
        assert_eq!(status, 200, "{view}");
        assert_eq!(
            view["analysis_mode"], "cached_snapshot",
            "新一代快照必须跟随新图发布: {view}"
        );
        assert_eq!(view["icfg_nodes"][0]["id"], "snapshot::b", "{view}");

        // 旧入口已不在新快照包里:显式 cached 也只能降级,并说清原因。
        let (status, old) = api_json(
            &bridge,
            "GET",
            "/api/view/flow?entry=endpoint:http:GET:/api/orders&snapshot_mode=cached",
            "",
        );
        assert_eq!(status, 200, "{old}");
        assert_ne!(
            old["analysis_mode"], "cached_snapshot",
            "旧代快照不得残留: {old}"
        );
        assert!(
            old["upgrade_hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("没有该入口的预构快照")),
            "{old}"
        );

        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["flow_snapshots"], 1, "{state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert_eq!(state["extractor"], "rust-b", "{state}");

        // 只重写 flow-snapshots.json(图/清单不动):流程快照也应换代,图与清单复用。
        write_flow_bundle(&dir, "endpoint:http:GET:/api/orders", "snapshot::c");
        let (status, view) = api_json(
            &bridge,
            "GET",
            "/api/view/flow?entry=endpoint:http:GET:/api/orders&snapshot_mode=cached",
            "",
        );
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["analysis_mode"], "cached_snapshot", "{view}");
        assert_eq!(view["icfg_nodes"][0]["id"], "snapshot::c", "{view}");
    }

    /// 真实 HTTP 服务也走同一条惰性热重载入口(server 只转发,不绕过快照)。
    #[test]
    fn hot_reload_is_visible_through_http_server() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let server = Bridge::open(&graph_path, None).unwrap().spawn(0).unwrap();
        let address = server.local_addr();

        let (status, hits) = request(address, "GET", "/api/search?q=alpha&limit=10", "");
        assert_eq!(status, 200, "{hits}");
        assert!(hit_ids(&hits).iter().any(|id| id == "src/lib.rs::alpha"));

        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["delta"], "gen_b");
        write_index_pair(&dir, &graph_b, &manifest_b);
        let (status, hits) = request(address, "GET", "/api/search?q=delta&limit=10", "");
        assert_eq!(status, 200, "{hits}");
        assert!(
            hit_ids(&hits).iter().any(|id| id == "src/lib.rs::delta"),
            "运行中的 HTTP 服务下一次请求必须看到新一代: {hits}"
        );
        let (status, state) = request(address, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert!(
            state["hot_reload"]["generation"].as_u64().unwrap_or(0) >= 2,
            "{state}"
        );
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
    }

    /// 启动时撞上索引提交窗口(图已落盘、清单未落盘):先诚实标注/可读,清单落盘后自动校正。
    #[test]
    fn half_committed_pair_at_open_is_corrected_after_manifest_lands() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["alpha", "beta"], "gen_b");
        // 只写图,模拟索引尚未提交清单。
        write_graph_file(&dir, &graph_b);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();

        // 启动代是半对:状态必须标注,不能假装 ready。
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["hot_reload"]["pair_uncommitted"], true, "{state}");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        assert!(
            state["hot_reload"]["error"]
                .as_str()
                .is_some_and(|error| error.contains("manifest.json")),
            "{state}"
        );

        // 清单落盘:下一次请求装载完整新代,半对标记清除,新节点可见。
        write_manifest_file(&dir, &manifest_b);
        let (status, hits) = api_json(&bridge, "GET", "/api/search?q=beta&limit=10", "");
        assert_eq!(status, 200, "{hits}");
        assert!(
            hit_ids(&hits).iter().any(|id| id == "src/lib.rs::beta"),
            "清单落盘后必须装载新代: {hits}"
        );
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["pair_uncommitted"], false, "{state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert_eq!(state["extractor"], "gen_b", "{state}");
        assert!(
            state["hot_reload"]["generation"].as_u64().unwrap_or(0) >= 2,
            "{state}"
        );
    }

    /// 删除 graph.json 后仍可读上一代并诚实报错;重新落盘后下一次请求恢复。
    #[test]
    fn deleted_graph_keeps_previous_snapshot_then_reloads_on_restore() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();

        fs::remove_file(&graph_path).unwrap();
        let (status, hits) = api_json(&bridge, "GET", "/api/search?q=alpha&limit=10", "");
        assert_eq!(status, 200, "文件消失时必须继续可读上一代: {hits}");
        assert!(hit_ids(&hits).iter().any(|id| id == "src/lib.rs::alpha"));
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        assert!(
            state["hot_reload"]["error"]
                .as_str()
                .is_some_and(|error| error.contains("graph.json")),
            "{state}"
        );

        // 重新落盘新一代:删除 → 新增的变化必须被下一次请求捕获。
        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["omega"], "gen_b");
        write_index_pair(&dir, &graph_b, &manifest_b);
        let (status, hits) = api_json(&bridge, "GET", "/api/search?q=omega&limit=10", "");
        assert_eq!(status, 200, "{hits}");
        assert!(
            hit_ids(&hits).iter().any(|id| id == "src/lib.rs::omega"),
            "重新落盘后必须装载新图: {hits}"
        );
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert!(
            state["hot_reload"]["generation"].as_u64().unwrap_or(0) >= 2,
            "{state}"
        );
    }

    /// 并发请求 + 持续重写:任一响应里的图节点、清单 `extractor` 与覆盖率必须同代。
    ///
    /// 写入侧故意在 `graph.json` 与 `manifest.json` 之间留 40 ms「只提交了一半」的窗口
    /// (真实索引也是两次原子替换),并让读者在窗口内持续请求:任何「新图 + 旧清单」的
    /// 半代发布都会被这里抓住;正确的实现必须继续服务上一代整对产物。
    ///
    /// 写入侧每轮还会等每个读者在「整对已提交」的状态上再完成两次请求:第二次请求必然
    /// 在清单落盘之后**开始**,所以每个读者都能在每一代已提交的状态上采样。「两代都
    /// 观测到」因此不再依赖调度运气(慢机器/高负载下读者被饿死不会把断言拖成偶发失败),
    /// 断言本身仍然只验证「有没有撕裂」。
    #[test]
    fn concurrent_requests_never_see_torn_graph_and_manifest() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Barrier, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["alpha", "beta", "gamma"], "gen_b");
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();

        // 每一代的可辨识指纹:节点数 = 1 文件节点 + 符号数,覆盖率 files = 符号数。
        let fingerprint = |value: &Value| -> (u64, String, u64) {
            (
                value["nodes"].as_u64().expect("nodes"),
                value["extractor"].as_str().expect("extractor").to_string(),
                value["coverage"]["rust"]["files"]
                    .as_u64()
                    .expect("coverage"),
            )
        };
        let observed: Mutex<BTreeMap<(u64, String, u64), usize>> = Mutex::new(BTreeMap::new());
        let observed = &observed;
        let bridge = &bridge;
        let stop = AtomicBool::new(false);
        let stop = &stop;
        // 读者数:写入侧的每轮等待按这个数逐个推进。
        const READERS: usize = 3;
        // 每个读者各自完成的请求数(写入侧据此等待,而不是靠 sleep 猜调度)。
        let progress: Vec<AtomicUsize> = (0..READERS).map(|_| AtomicUsize::new(0)).collect();
        let progress = &progress;
        let barrier = Barrier::new(READERS + 1);
        let barrier = &barrier;
        let dir = &dir;
        std::thread::scope(|scope| {
            let writer = scope.spawn(move || {
                barrier.wait();
                for round in 0..10 {
                    // 一半提交窗口:图已换代、清单仍是上一代 → 必须保留上一代整对产物。
                    if round % 2 == 0 {
                        write_graph_file(dir, &graph_b);
                    } else {
                        write_graph_file(dir, &graph_a);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    // 另一半:清单落盘,一次提交完成,下一次 API 才能看到新整对。
                    if round % 2 == 0 {
                        write_manifest_file(dir, &manifest_b);
                    } else {
                        write_manifest_file(dir, &manifest_a);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    // 等每个读者在**清单落盘之后**再开始一次请求:读者的进度计数在请求发出
                    // 前自增,所以计数前进就说明有一次请求在提交完成之后才开始采样。有界等待,
                    // 读者真的卡死时由断言报错,而不是在这里挂住。
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    for counter in progress {
                        let target = counter.load(Ordering::Acquire).saturating_add(1);
                        while counter.load(Ordering::Acquire) < target {
                            if std::time::Instant::now() >= deadline {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                    }
                }
                stop.store(true, Ordering::Release);
            });
            for counter in progress {
                scope.spawn(move || {
                    barrier.wait();
                    let mut last_generation = 0_u64;
                    let mut reads = 0_usize;
                    while !stop.load(Ordering::Acquire) {
                        // 先登记「这次请求即将发出」:写入侧据此确认读者一定在清单落盘之后
                        // 才开始采样(而不是在提交窗口里发出、只读到半对)。
                        counter.fetch_add(1, Ordering::Release);
                        let (status, body) = api_json(bridge, "GET", "/api/status", "");
                        assert_eq!(status, 200, "{body}");
                        let fingerprint = fingerprint(&body);
                        let consistent = matches!(
                            fingerprint,
                            (2, ref extractor, 1) if extractor == "gen_a"
                        ) || matches!(
                            fingerprint,
                            (4, ref extractor, 3) if extractor == "gen_b"
                        );
                        assert!(
                            consistent,
                            "图与清单跨代撕裂(节点/清单/覆盖率来自不同代): {body}"
                        );
                        let generation = body["hot_reload"]["generation"]
                            .as_u64()
                            .expect("hot_reload.generation");
                        assert!(
                            generation >= last_generation,
                            "发布代号必须单调: {generation} < {last_generation}"
                        );
                        last_generation = generation;
                        reads += 1;
                        observed
                            .lock()
                            .expect("观测表")
                            .entry(fingerprint)
                            .and_modify(|count| *count += 1)
                            .or_insert(1);
                    }
                    assert!(reads > 0, "读者必须在写入期间至少完成一次请求");
                });
            }
            writer.join().expect("写入线程");
        });
        let observed = observed.lock().expect("观测表");
        assert!(
            observed
                .keys()
                .any(|(_, extractor, _)| extractor == "gen_a"),
            "必须观测到上一代: {observed:?}"
        );
        assert!(
            observed
                .keys()
                .any(|(_, extractor, _)| extractor == "gen_b"),
            "必须观测到新一代(说明读取确实跨越了提交窗口): {observed:?}"
        );
    }

    /// 读取窗口内落地的提交 C:必须整段重读,绝不发布「B 的图 + C 的清单」撕裂对。
    ///
    /// 用成对读取探针把提交 C 精确插进「读完 graph.json、还没重读 manifest.json」这一瞬间,
    /// 不依赖线程调度:没有窗口校验的实现会拿 graph_B 配 manifest_C 发布。
    #[test]
    fn commit_landing_inside_read_window_never_publishes_torn_pair() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();

        // 磁盘先出现一代 B(合法提交,读者还没装载),B 的图有 2 个符号。
        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["alpha", "beta"], "gen_b");
        write_index_pair(&dir, &graph_b, &manifest_b);
        // 窗口内再落地一代 C:C 的图有 3 个符号、清单 extractor 是 gen_c。
        let (graph_c, manifest_c) = hot_reload_parts(&dir, &["alpha", "beta", "gamma"], "gen_c");

        let probe_karta = dir.path().join(".karta");
        let fired = Arc::new(AtomicBool::new(false));
        let probe_fired = Arc::clone(&fired);
        bridge.set_pair_read_probe(Some(Arc::new(
            move |stage: crate::bridge::PairReadStage| {
                if stage == crate::bridge::PairReadStage::AfterGraph
                    && !probe_fired.swap(true, Ordering::SeqCst)
                {
                    write_graph_at(&probe_karta, &graph_c);
                    write_manifest_at(&probe_karta, &manifest_c);
                }
            },
        )));

        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert!(
            fired.load(Ordering::SeqCst),
            "探针必须在读取窗口内真的落地了提交 C"
        );
        // 撕裂对会是「B 的图(3 节点)+ C 的清单(gen_c)」;正确实现整段重读后一定是 C/C。
        assert_eq!(
            state["nodes"], 4,
            "发布的图必须来自最新提交 C(1 文件 + 3 符号),不能是 B: {state}"
        );
        assert_eq!(state["extractor"], "gen_c", "清单必须是 C 的: {state}");
        assert_eq!(
            state["coverage"]["rust"]["files"], 3,
            "覆盖率指纹也必须与图同代: {state}"
        );
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert_eq!(state["hot_reload"]["pair_uncommitted"], false, "{state}");
        assert!(
            state["hot_reload"]["generation"].as_u64().unwrap_or(0) >= 2,
            "{state}"
        );

        // 后续请求看到的是同一份稳定快照(没有残留的半对/错误)。
        let (_, again) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(again["nodes"], 4, "{again}");
        assert_eq!(again["extractor"], "gen_c", "{again}");
        assert_eq!(again["hot_reload"]["state"], "ready", "{again}");
    }

    /// 合法提交:图字节与戳都没变,只有 `manifest.json` 落盘(同 mtime 滴答内改写)。
    ///
    /// 必须复用旧图发布新清单,不能当成「清单变了但图没变 = 撕裂」而拒绝。
    #[test]
    fn same_tick_manifest_only_commit_publishes_and_reuses_graph() {
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let manifest_path = dir.path().join(".karta").join("manifest.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();
        let first = bridge.snapshot();
        assert_eq!(first.generation(), 1);

        // 本轮编辑只动了注释:图与上一代逐字节相同,只有清单内容不同。
        let root = fs::canonicalize(dir.path()).unwrap();
        let mut manifest_b = IndexManifest::new(&root, "gen_b");
        manifest_b.files = manifest_a.files.clone();
        manifest_b.coverage.insert(
            "rust".into(),
            LanguageCoverage {
                files: 5,
                extracted: 5,
            },
        );
        write_manifest_file(&dir, &manifest_b);
        // 同 mtime 滴答落盘:manifest 不比 graph 新,顺序校验不能把合法提交挡成半提交。
        force_same_mtime(&manifest_path, &graph_path);

        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["extractor"], "gen_b", "新清单必须发布: {state}");
        assert_eq!(state["coverage"]["rust"]["files"], 5, "{state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert_eq!(state["hot_reload"]["error"], Value::Null, "{state}");
        assert!(
            state["hot_reload"]["generation"].as_u64().unwrap_or(0) >= 2,
            "{state}"
        );

        let second = bridge.snapshot();
        assert!(second.generation() > first.generation(), "{state}");
        assert!(
            Arc::ptr_eq(&first.graph, &second.graph),
            "图字节没变就必须复用同一份 graph(不重复解析)"
        );
        assert!(Arc::ptr_eq(&first.graph_file, &second.graph_file));
        assert!(
            !Arc::ptr_eq(&first.manifest, &second.manifest),
            "清单必须换成新的"
        );
        assert_eq!(second.manifest.extractor, "gen_b");
        assert_eq!(
            second.stamps.graph.hash, first.stamps.graph.hash,
            "复用旧图时内容戳不能变"
        );

        // 记录戳刷新后,后续请求不再反复换代。
        let generation = bridge.generation();
        let (_, steady) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(steady["extractor"], "gen_b", "{steady}");
        assert_eq!(
            bridge.generation(),
            generation,
            "戳已刷新,不应该每次请求都重新装载"
        );
    }

    /// R2-M4:退避复核只比 metadata + **提交标记内容**,绝不整图读盘;
    /// 同一 mtime 滴答内补齐的清单必须被立即识别成新提交(不能一直退避)。
    #[test]
    fn reload_backoff_skips_whole_graph_read_and_detects_same_tick_manifest_commit() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let karta = dir.path().join(".karta");
        let graph_path = karta.join("graph.json");
        let manifest_path = karta.join("manifest.json");
        // 产物落在 racy 窗口(2 s)之外:普通 stat 就足以判定「没变」,断言里不会混进
        // 「racy 兜底本来就要读内容」的那一次读盘。
        let graph_mtime = std::time::SystemTime::now() - std::time::Duration::from_secs(30);
        let manifest_mtime = std::time::SystemTime::now() - std::time::Duration::from_secs(20);
        set_modified(&graph_path, graph_mtime);
        set_modified(&manifest_path, manifest_mtime);
        let graph_bytes = fs::read(&graph_path).unwrap();
        assert_eq!(graph_bytes[0], b'{', "graph.json 必须是 JSON 对象");
        let bridge = Bridge::open(&graph_path, None).unwrap();
        assert_eq!(bridge.generation(), 1);

        // 1) 让换代真的失败一次:清单 `root` 指向不存在的目录(图本身完全合法)。
        let root = fs::canonicalize(dir.path()).unwrap();
        let missing_root = display_path(&dir.path().join("workspace-does-not-exist-at-all"));
        let mut broken_manifest = IndexManifest::new(&root, "gen_ok");
        broken_manifest.root = missing_root;
        let broken_bytes = manifest_json(&broken_manifest);
        write_bytes_at(&manifest_path, &broken_bytes, manifest_mtime);
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        let failure = bridge.reload_failure().expect("换代失败必须登记");
        assert_eq!(failure.generation, 1, "失败必须绑定仍在服务的那一代");
        let failure_message = failure.message.clone();
        assert!(
            failure_message.contains("manifest.json") && failure_message.contains("root"),
            "失败必须点名清单的 root: {failure_message}"
        );
        // 把退避窗口起点钉在此刻:下面的断言只验证判定逻辑,不受上一个请求耗时影响。
        bridge.force_reload_failure(&failure_message, failure.generation);

        // 2) 图被换成**等长、同 mtime、内容损坏**的字节。退避判定若整图读盘,就会看到
        //    内容变了 → 放行 → 报「解析 graph.json 失败」;正确实现只比 metadata,继续退避。
        let mut corrupt_graph = graph_bytes.clone();
        corrupt_graph[0] = b'[';
        write_bytes_at(&graph_path, &corrupt_graph, graph_mtime);
        assert!(
            bridge.in_reload_backoff(&graph_path),
            "同 metadata + 同清单内容 = 同一失败;退避判定不得因为读了图内容而放行"
        );
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        assert_eq!(
            state["hot_reload"]["error"], failure_message,
            "退避窗内必须保留原失败,不能因为读图内容改判: {state}"
        );
        assert_eq!(state["hot_reload"]["generation"], 1, "{state}");
        assert_eq!(state["nodes"], 2, "必须继续服务上一代图: {state}");

        // 3) 同一 mtime 滴答、**同一长度**内补齐清单(= 一次真正的新提交):立即放行。
        //    图还原成上一代字节(metadata 不变),清单换成合法 root 的等长字节。
        write_bytes_at(&graph_path, &graph_bytes, graph_mtime);
        let mut fixed_manifest = IndexManifest::new(&root, "gen_ok");
        pad_manifest_to_match(&mut fixed_manifest, &broken_bytes);
        let fixed_bytes = manifest_json(&fixed_manifest);
        assert_ne!(fixed_bytes, broken_bytes, "内容必须真的不同");
        write_bytes_at(&manifest_path, &fixed_bytes, manifest_mtime);
        assert!(
            !bridge.in_reload_backoff(&graph_path),
            "同一 mtime 滴答内补齐的清单是新提交,必须立刻放行而不是继续退避"
        );
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["extractor"], "gen_ok", "新清单必须发布: {state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert_eq!(state["hot_reload"]["error"], Value::Null, "{state}");
        assert!(
            state["hot_reload"]["generation"].as_u64().unwrap_or(0) >= 2,
            "补齐清单后必须换代: {state}"
        );
        assert_eq!(state["nodes"], 2, "图字节没变就必须复用上一代图: {state}");

        // 4) 记录戳刷新后稳定下来:后续请求不再反复换代。
        let generation = bridge.generation();
        let (_, steady) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(steady["extractor"], "gen_ok", "{steady}");
        assert_eq!(bridge.generation(), generation, "{steady}");
    }

    /// 非空 `root` 无法 `canonicalize` 时必须拒绝换代,不能因为 `Err` 就跳过根校验。
    #[test]
    fn non_empty_root_that_cannot_be_canonicalized_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let manifest_path = dir.path().join(".karta").join("manifest.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();
        // 本机上不存在的目录:canonicalize 必然返回 Err。
        let missing_root = display_path(&dir.path().join("workspace-does-not-exist"));

        // (a) 图的 root 不可解析。
        let graph_b = GraphFile::from_parts(&graph_a, &missing_root, Vec::new());
        graph_b.save_atomic(&graph_path).unwrap();
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "换代失败仍要可读: {state}");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        assert_eq!(state["hot_reload"]["generation"], 1, "{state}");
        let error = state["hot_reload"]["error"].as_str().unwrap_or_default();
        assert!(
            error.contains("root") && error.contains("graph.json"),
            "必须点名不可解析的 root: {state}"
        );
        assert_eq!(state["extractor"], "gen_a", "必须保留上一代: {state}");

        // (b) 清单的 root 不可解析(图换回合法、与上一代逐字节相同)。
        write_graph_file(&dir, &graph_a);
        let root = fs::canonicalize(dir.path()).unwrap();
        let mut manifest_b = IndexManifest::new(&root, "gen_b");
        manifest_b.root = missing_root;
        write_manifest_file(&dir, &manifest_b);
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        let error = state["hot_reload"]["error"].as_str().unwrap_or_default();
        assert!(
            error.contains("root") && error.contains("manifest.json"),
            "必须点名不可解析的 root: {state}"
        );
        assert_eq!(state["extractor"], "gen_a", "必须保留上一代清单: {state}");
        assert!(manifest_path.is_file(), "拒绝的是清单内容,不是清单文件本身");
    }

    /// 退避期间的失败必须在「磁盘恢复上一代」或「成功发布新代」后清零,不能永久停在 error。
    #[test]
    fn reload_failure_clears_when_disk_recovers_or_new_commit_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let original = fs::read(&graph_path).unwrap();
        let original_mtime = fs::metadata(&graph_path).unwrap().modified().unwrap();
        let bridge = Bridge::open(&graph_path, None).unwrap();

        // 1) 损坏的新图:保留上一代 + 诚实报错。
        fs::write(&graph_path, b"{\"schema\":4,\"nodes\":[").unwrap();
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        assert_eq!(state["hot_reload"]["generation"], 1, "{state}");
        assert_eq!(state["nodes"], 2, "必须继续服务上一代: {state}");

        // 2) 磁盘被原样恢复上一代(逐字节 + 同 mtime):不是错误,失败必须清零。
        fs::write(&graph_path, &original).unwrap();
        set_modified(&graph_path, original_mtime);
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(
            state["hot_reload"]["state"], "ready",
            "恢复上一代后必须清掉失败: {state}"
        );
        assert_eq!(state["hot_reload"]["error"], Value::Null, "{state}");
        assert_eq!(state["nodes"], 2, "仍是上一代图: {state}");

        // 3) 再次损坏 → 再恢复成「同内容不同戳」也必须清失败(内容戳才是真值)。
        fs::write(&graph_path, b"{\"schema\":4,\"nodes\":[").unwrap();
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        fs::write(&graph_path, &original).unwrap();
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(
            state["hot_reload"]["state"], "ready",
            "同字节重写不算换代,但必须清失败: {state}"
        );
        assert_eq!(state["hot_reload"]["error"], Value::Null, "{state}");

        // 4) 成功发布新一代同样清失败。
        fs::write(&graph_path, b"{\"schema\":4,\"nodes\":[").unwrap();
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["state"], "error", "{state}");
        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["beta"], "gen_b");
        write_index_pair(&dir, &graph_b, &manifest_b);
        let (_, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert_eq!(state["hot_reload"]["error"], Value::Null, "{state}");
        assert_eq!(state["extractor"], "gen_b", "{state}");
        assert!(state["nodes"].as_u64().unwrap_or(0) >= 2, "{state}");
    }

    /// `hot_reload` 段必须与**同一份响应快照**同代:别的代登记的失败不能算到这一代头上。
    #[test]
    fn hot_reload_status_is_bound_to_the_response_generation() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();
        let snapshot = bridge.snapshot();

        // 属于「下一代」的失败:本次响应的这一代没有失败过,不能报 error。
        bridge.force_reload_failure("属于下一代的失败", snapshot.generation() + 1);
        let status = bridge.hot_reload_status(&snapshot);
        assert_eq!(status["generation"], snapshot.generation());
        assert_eq!(status["state"], "ready", "{status}");
        assert_eq!(status["error"], Value::Null, "{status}");

        // 同一份失败改成属于当前代:必须如实报告,代号仍是响应快照的代号。
        bridge.force_reload_failure("本代换代失败", snapshot.generation());
        let status = bridge.hot_reload_status(&snapshot);
        assert_eq!(status["generation"], snapshot.generation());
        assert_eq!(status["state"], "error", "{status}");
        assert_eq!(status["error"], "本代换代失败", "{status}");
        assert!(
            status["error_age_ms"].as_u64().is_some(),
            "错误年龄必须与同一份失败一起给出: {status}"
        );
    }

    /// 磁盘恢复快路径只能清**本代**登记的失败:不能把另一代的失败顺手抹掉
    /// (那会让仍然成立的换代错误从此在 `/api/status` 上消失)。
    #[test]
    fn disk_recovery_fast_path_keeps_failure_registered_for_another_generation() {
        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");
        let bridge = Bridge::open(&graph_path, None).unwrap();
        let snapshot = bridge.snapshot();

        // 一条属于「下一代」的失败(例如并发换代之后才登记的失败)。
        bridge.force_reload_failure("属于下一代的失败", snapshot.generation() + 1);
        // 磁盘没有任何变化:本次请求走「磁盘已回到已发布代」的快路径。
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        let failure = bridge
            .reload_failure()
            .expect("另一代登记的失败不能被磁盘恢复快路径顺手抹掉");
        assert_eq!(
            failure.generation,
            snapshot.generation() + 1,
            "失败必须仍绑定原来那一代"
        );
        assert_eq!(failure.message, "属于下一代的失败");

        // 本代登记的失败则必须被清掉:磁盘确实回到了已发布代的字节。
        bridge.force_reload_failure("本代换代失败", snapshot.generation());
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert!(
            bridge.reload_failure().is_none(),
            "本代登记的失败在磁盘恢复后必须清掉"
        );
    }

    /// 启动装载(`Bridge::open`)也走成对读取:窗口内落地的提交不能被当成「已提交的撕裂首代」。
    ///
    /// 旧实现是「先 `GraphFile::load`、后 `IndexManifest::load`」:探针在两步之间落地一代
    /// B 时,首代就是「A 的图 + B 的清单」,而且 `pair_uncommitted` 按 mtime 判为 false,
    /// 于是撕裂对会被当作 committed 一直服务到下一次写入。
    #[test]
    fn startup_commit_inside_open_window_never_becomes_committed_torn_pair() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");

        // 启动读窗口内落地的一代 B:图 2 个符号、清单 extractor = gen_b。
        let (graph_b, manifest_b) = hot_reload_parts(&dir, &["alpha", "beta"], "gen_b");
        let probe_karta = dir.path().join(".karta");
        let fired = Arc::new(AtomicBool::new(false));
        let probe_fired = Arc::clone(&fired);
        let probe = Arc::new(move |stage: crate::bridge::PairReadStage| {
            if stage == crate::bridge::PairReadStage::AfterGraph
                && !probe_fired.swap(true, Ordering::SeqCst)
            {
                write_graph_at(&probe_karta, &graph_b);
                write_manifest_at(&probe_karta, &manifest_b);
            }
        });

        let bridge = Bridge::open_with_probe(&graph_path, None, Some(probe)).unwrap();
        assert!(
            fired.load(Ordering::SeqCst),
            "探针必须在启动读窗口内真的落地了新提交"
        );

        let snapshot = bridge.snapshot();
        assert_eq!(snapshot.generation, 1);
        assert!(
            !snapshot.pair_uncommitted,
            "重读合窗后首代是完整的一对,不该再标未提交"
        );
        // 撕裂首代会是「A 的图(1 文件 + alpha = 2 节点)+ B 的清单(gen_b)」。
        assert_eq!(
            snapshot.graph().nodes().count(),
            3,
            "启动首代的图必须来自 B(1 文件 + alpha + beta),不能是 A"
        );
        assert_eq!(snapshot.manifest.extractor, "gen_b", "清单必须是 B 的");

        // 第一次请求也不该再换代或报错:首代已经是 B/B 整对。
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["nodes"], 3, "{state}");
        assert_eq!(state["extractor"], "gen_b", "{state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert_eq!(state["hot_reload"]["pair_uncommitted"], false, "{state}");
        assert_eq!(state["hot_reload"]["generation"], 1, "{state}");
    }

    /// 启动读窗口一直合不上:首代必须显式标未提交,并由下一次请求按热重载纠正成整对。
    #[test]
    fn startup_window_that_never_seals_is_marked_uncommitted_and_corrected() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let (graph_a, manifest_a) = hot_reload_parts(&dir, &["alpha"], "gen_a");
        write_index_pair(&dir, &graph_a, &manifest_a);
        let graph_path = dir.path().join(".karta").join("graph.json");

        // 每次「读完图、还没重读清单」都再落一代:启动的每一次重试都合不上窗。
        let names = ["alpha", "beta", "gamma", "delta"];
        let mut commits = Vec::new();
        for extra in 1..=crate::bridge::PAIR_READ_ATTEMPTS as usize {
            let symbols: Vec<&str> = names.iter().copied().take(1 + extra).collect();
            commits.push(hot_reload_parts(&dir, &symbols, &format!("gen_{extra}")));
        }
        let last_nodes = commits.last().unwrap().0.nodes().count();
        let last_extractor = commits.last().unwrap().1.extractor.clone();

        let probe_karta = dir.path().join(".karta");
        let round = Arc::new(AtomicUsize::new(0));
        let probe_round = Arc::clone(&round);
        let probe_commits = Arc::new(commits);
        let probe = Arc::new(move |stage: crate::bridge::PairReadStage| {
            if stage != crate::bridge::PairReadStage::AfterGraph {
                return;
            }
            let index = probe_round.fetch_add(1, Ordering::SeqCst);
            let Some((graph, manifest)) = probe_commits.get(index) else {
                return;
            };
            write_graph_at(&probe_karta, graph);
            write_manifest_at(&probe_karta, manifest);
        });

        let bridge = Bridge::open_with_probe(&graph_path, None, Some(probe)).unwrap();
        assert_eq!(
            round.load(Ordering::SeqCst),
            crate::bridge::PAIR_READ_ATTEMPTS as usize,
            "启动必须把成对读取重试用完才放弃合窗"
        );
        let snapshot = bridge.snapshot();
        assert!(
            snapshot.pair_uncommitted,
            "合不上窗的启动代必须显式标未提交,不能当作 committed 的首代"
        );
        assert_eq!(snapshot.generation, 1);

        // 第一次请求就纠正:成对重读后发布真正同代的一整对,未提交标记随之清掉。
        let (status, state) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["nodes"], last_nodes, "{state}");
        assert_eq!(state["extractor"], last_extractor, "{state}");
        assert_eq!(state["hot_reload"]["pair_uncommitted"], false, "{state}");
        assert_eq!(state["hot_reload"]["state"], "ready", "{state}");
        assert!(
            state["hot_reload"]["generation"].as_u64().unwrap_or(0) >= 2,
            "纠正必须发布新一代: {state}"
        );

        // 稳定下来:再请求一次不应再换代。
        let generation = bridge.generation();
        let (_, again) = api_json(&bridge, "GET", "/api/status", "");
        assert_eq!(again["nodes"], last_nodes, "{again}");
        assert_eq!(bridge.generation(), generation, "{again}");
    }
}
