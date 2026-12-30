//! 业务流视图与预构快照。

use std::collections::BTreeSet;

use karta_analysis::flow::{FlowLaneGranularity, FlowOptions};
use karta_analysis::{AnalysisMode, IcfgBuildOptions, build_business_icfg};
use karta_view::{
    BusinessFlowView, FlowSnapshotBundle, business_flow_view, business_flow_view_from_icfg,
    enrich_flow_entry_facts, is_business_entry_kind,
};
use serde_json::Value;

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot, flow_source_stale_warning};

use super::params::{Query, filters, non_empty};

/// 单次批量快照请求的入口上限,防止一个请求把整仓入口全构一遍。
const MAX_BATCH_SNAPSHOT_ENTRIES: usize = 64;

/// 业务流分析口径;`auto` 先命中快照、再按需构建完整 ICFG。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SnapshotMode {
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

pub(super) fn snapshot_mode(query: &Query) -> Result<SnapshotMode, ApiError> {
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
pub(super) fn expanded_fn_ids(query: &Query) -> BTreeSet<String> {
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
pub(super) fn snapshot_generation_options() -> FlowOptions {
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
pub(super) fn snapshot_options_compatible(
    options: &FlowOptions,
    expanded: &BTreeSet<String>,
) -> bool {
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
pub(super) fn snapshot_skip_reason(compatible: bool, stale: bool) -> Option<&'static str> {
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
pub(super) fn flow_options(query: &Query) -> Result<FlowOptions, ApiError> {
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
    /// `GET /api/view/flow`:入口可以是 HTTP/RPC/MCP 端点、事件通道或函数/方法。
    ///
    /// 参数:`entry`(也接受 `endpoint`/`event`/`function` 别名)、`expanded`(逗号分隔的
    /// 函数 ID,强制展开纯工具节点)、`include_callers`(端点入口串联前端调用方)、
    /// `max_depth`/`max_steps`/`max_nodes`/`max_visited` 与 `filters`、`snapshot_mode=auto|cached|full|degraded`。
    ///
    /// `snapshot_mode` 缺省为 `auto`:命中预构快照**只发生在**请求口径与快照生成口径一致、
    /// 且源码没有 stale 时;传入任何预算/过滤/展开参数都会改为现场构建(见
    /// [`snapshot_options_compatible`]),不会出现「参数被旧快照屏蔽」。
    pub(super) fn get_view_flow(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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
        let mut view = self.build_flow_view(snapshot, entry.as_deref(), &options, &expanded, mode);
        enrich_flow_entry_facts(
            &mut view,
            &snapshot.graph,
            &options.filters,
            snapshot.flow_snapshot_bundle(),
        );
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
            } else if snapshot.has_outdated_flow_snapshots() {
                view.upgrade_hint =
                    Some("流程快照版本过旧，默认请求不命中；重新生成批快照可恢复缓存".into());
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
            } else if snapshot.has_outdated_flow_snapshots() {
                view.upgrade_hint =
                    Some("流程快照版本过旧，已现场构建；重新生成批快照可恢复缓存".into());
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
        } else if snapshot.has_outdated_flow_snapshots() {
            view.upgrade_hint =
                Some("流程快照版本过旧，已现场构建；重新生成批快照可恢复缓存".into());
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
    pub(super) fn post_view_flow_batch_snapshots(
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
}
