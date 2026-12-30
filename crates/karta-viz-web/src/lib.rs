//! 纯计算 WASM 接口：内存图、查询与视图投影。
//!
//! [`VizEngine`] 接收图与可选清单 JSON，不读磁盘、不启动窗口、不依赖 Bevy；
//! 所有返回字符串都是 JSON，由 TypeScript `JSON.parse` 解码。
//!
//! 视图面与 Bridge 对齐:领域治理、事件流、导出(`export_diagram`)与 arch 草案
//! (`arch_draft`) 都是纯内存计算,离线可用。规则文件由宿主解析成 `ArchSpec` JSON 传进来;
//! WASM 依赖树里没有 `toml`,这里只生成 TOML 文本草案,不解析 TOML。
//!
//! 业务流(`flow`)与 Bridge 共用 `karta_view::BusinessFlowView`:宿主可把 CLI 预构的
//! `flow-snapshots.json` 原文交给 [`VizEngine::load_flow_snapshot`],命中入口返回
//! `cached_snapshot`;没有快照时透明降级为 `degraded_summary_only`。快照只是 JSON 数据,
//! WASM 端仍然零文件系统、零解析器依赖。
//! 包体大小只作为观测指标打印,不再是硬门禁(见 `web/scripts/build-wasm.mjs`)。

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::path::Path;

use karta_analysis::flow::FlowOptions;
use karta_analysis::{
    AnalysisMode, QueryOptions, SymbolQuery, resolve_target, search, symbol_context, symbol_tree,
    trace_paths,
};
use karta_index::{GraphFile, IndexManifest, IndexStatus};
use karta_model::{Graph, NodeKind, Relation};
use karta_view::{
    ArchDomain, ArchDomainKind, ArchInitOptions, ArchSpec, BusinessFlowView, ContractOptions,
    ContributingOptions, DataModelOptions, DomainAssignment, DomainEngineOptions, DomainOptions,
    EventsOptions, ExportFormat, ExportRequest, ExportView, ExportViewOptions, FlowSnapshotBundle,
    HierarchyTreeMode, IncrementalDomainCache, TreemapOptions, arch_init_draft, architecture_view,
    audit_overlay, business_flow_view, butterfly_view, contracts_view_with_context,
    contributing_view, contributing_view_with_spec, data_model_view_with_context,
    domain_alignment_view_scoped, domain_model_view_with_spec, dsm_view, enrich_flow_entry_facts,
    events_view, export_view, human_patch, impact_overlay, treemap_view_with_spec,
};
use serde::de::DeserializeOwned;
use wasm_bindgen::prelude::*;

/// 一份纯内存图的可复用查询引擎。
#[wasm_bindgen]
pub struct VizEngine {
    graph_file: GraphFile,
    graph: Graph,
    manifest: IndexManifest,
    /// 领域发现的增量缓存（亲和矩阵 + PPR 稀疏状态 + 全量投影）。
    ///
    /// WASM 是单线程，`RefCell` 是这里唯一需要的内部可变性：`domains`/`alignment` 的
    /// 首次全量结果建立缓存，`recomputeDomainIncremental` 只在其上做 ACL 局部更新。
    domain_cache: RefCell<Option<IncrementalDomainCache>>,
    /// CLI 预构的 ICFG 快照包（可离线注入）；命中入口时 `flow()` 返回 `cached_snapshot`。
    ///
    /// 快照是纯 JSON 数据，WASM 端不因此获得任何文件系统能力。
    flow_snapshots: RefCell<Option<FlowSnapshotBundle>>,
}

#[wasm_bindgen]
impl VizEngine {
    /// 加载 `graph.json` 与可选 `manifest.json`。
    #[wasm_bindgen(constructor)]
    pub fn new(graph_json: &str, manifest_json: Option<String>) -> Result<VizEngine, JsValue> {
        let graph_file: GraphFile = serde_json::from_str(graph_json).map_err(js_error)?;
        let manifest = manifest_json
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(serde_json::from_str)
            .transpose()
            .map_err(js_error)?
            .unwrap_or_else(|| IndexManifest::empty(Path::new(&graph_file.root), "unknown"));
        let graph = graph_file.to_graph().map_err(js_error)?;
        Ok(Self {
            graph_file,
            graph,
            manifest,
            domain_cache: RefCell::new(None),
            flow_snapshots: RefCell::new(None),
        })
    }

    /// 状态与覆盖度。
    pub fn status(&self) -> Result<String, JsValue> {
        to_json(IndexStatus::from_parts(&self.graph, Some(&self.manifest)))
    }

    /// 符号搜索。
    pub fn search(
        &self,
        query: &str,
        kind: Option<String>,
        limit: usize,
    ) -> Result<String, JsValue> {
        let kind = kind
            .as_deref()
            .filter(|kind| !kind.is_empty())
            .map(NodeKind::from_token);
        if kind == Some(NodeKind::Unknown) {
            return Err(JsValue::from_str("未知节点 kind"));
        }
        to_json(
            serde_json::json!({"hits": search(&self.graph, &SymbolQuery {
                text: query.to_string(),
                kind,
                limit: limit.clamp(1, 100),
            })}),
        )
    }

    /// 路径端点的物理目录树；按目录 / 文件逐层读取，不依赖架构投影。
    pub fn symbol_tree(&self, path: Option<String>) -> Result<String, JsValue> {
        to_json(symbol_tree(&self.graph, path.as_deref()))
    }

    /// 分层架构图。
    pub fn arch(&self, options_json: &str) -> Result<String, JsValue> {
        to_json(architecture_view(
            &self.graph,
            &parse_or_default(options_json)?,
        ))
    }

    /// 业务流视图:加载过快照且入口命中时返回 `cached_snapshot`,否则纯内存降级投影。
    ///
    /// 入口不再限制为函数/方法:HTTP/RPC/MCP 端点与事件通道同样可以展开;
    /// 解析不到的类型也返回 `degraded_summary_only` 视图而不是抛错,由前端横幅解释。
    pub fn flow(&self, entry: Option<String>, options_json: &str) -> Result<String, JsValue> {
        let options: FlowOptions = parse_or_default(options_json)?;
        let entry = entry
            .as_deref()
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| resolve_target(&self.graph, entry).map_err(js_error))
            .transpose()?;
        if let Some(entry) = entry.as_deref()
            && let Some(mut view) = self.snapshot_view(entry)
        {
            let guard = self.flow_snapshots.borrow();
            enrich_flow_entry_facts(
                &mut view,
                &self.graph,
                &options.filters,
                guard.as_ref().filter(|bundle| bundle.is_current_schema()),
            );
            return to_json(view);
        }
        let mut view = business_flow_view(&self.graph, entry.as_ref(), &options);
        {
            let guard = self.flow_snapshots.borrow();
            enrich_flow_entry_facts(
                &mut view,
                &self.graph,
                &options.filters,
                guard.as_ref().filter(|bundle| bundle.is_current_schema()),
            );
        }
        let snapshots = self.snapshot_entry_count();
        let outdated = self.has_outdated_flow_snapshots();
        let outdated_hint = "流程快照版本过旧（schema < 2），默认请求不命中旧快照；已回退现场口径，请重新生成批快照";
        if entry.is_none() {
            if snapshots > 0 {
                view.upgrade_hint = Some(format!(
                    "已装载 {snapshots} 个预构 ICFG 快照;选择入口后直接命中 cached_snapshot"
                ));
            } else if outdated {
                view.upgrade_hint = Some(outdated_hint.into());
            }
        } else if outdated {
            view.upgrade_hint = Some(outdated_hint.into());
        } else if view.upgrade_hint.is_none() {
            view.upgrade_hint = Some(
                "没有该入口的预构快照;运行 `karta index --flow-snapshots` 并加载产出后可离线查看完整分支"
                    .into(),
            );
        }
        to_json(view)
    }

    /// 装载预构 ICFG 快照:快照包与单视图都接受,无法识别时保持无快照(宽容降级)。
    ///
    /// 返回 `{"loaded": bool, "views": n, "error"?: 原因}`:`loaded` 只在真的装进了至少一个
    /// 入口视图时为 `true`,无效 JSON 不会谎报成功;失败时同时清空旧快照,避免 `flow()`
    /// 继续命中上一份过期数据。WASM 侧不接触磁盘,快照由宿主读成文本传入。
    pub fn load_flow_snapshot(&self, snapshot: &str) -> Result<String, JsValue> {
        let parsed = parse_flow_snapshot(snapshot);
        let status = match &parsed {
            Ok(bundle) => serde_json::json!({"loaded": true, "views": bundle.views.len()}),
            Err(reason) => serde_json::json!({"loaded": false, "views": 0, "error": reason}),
        };
        *self.flow_snapshots.borrow_mut() = parsed.ok();
        to_json(status)
    }

    /// 从已装载快照里取入口视图,并把分析口径改成 `cached_snapshot`。
    fn snapshot_view(&self, entry: &str) -> Option<BusinessFlowView> {
        let guard = self.flow_snapshots.borrow();
        let bundle = guard.as_ref().filter(|bundle| bundle.is_current_schema())?;
        let mut view = bundle.views.get(entry).cloned()?;
        view.analysis_mode = AnalysisMode::CachedSnapshot;
        Some(view)
    }

    /// 已装载且可命中的当前 schema 快照入口数量。
    fn snapshot_entry_count(&self) -> usize {
        self.flow_snapshots
            .borrow()
            .as_ref()
            .filter(|bundle| bundle.is_current_schema())
            .map_or(0, |bundle| bundle.views.len())
    }

    /// 是否残留旧 schema 快照：可反序列化，但默认请求绝不静默命中。
    fn has_outdated_flow_snapshots(&self) -> bool {
        self.flow_snapshots
            .borrow()
            .as_ref()
            .is_some_and(|bundle| !bundle.is_current_schema() && !bundle.views.is_empty())
    }

    /// 全局或指定作用域的领域模型。
    ///
    /// DOMAIN L3 复用 `domain_cache` 最近一次 `domains`/`alignment` 建立的 `ArchSpec`，
    /// 使 `domain_id` 按配置域归属过滤在 WASM 离线模式同样生效；缓存缺失时回退无 spec。
    pub fn domain(&self, options_json: &str) -> Result<String, JsValue> {
        let options: DomainOptions = parse_or_default(options_json)?;
        let spec = self
            .domain_cache
            .borrow()
            .as_ref()
            .and_then(|cache| cache.spec().cloned());
        to_json(domain_model_view_with_spec(
            &self.graph,
            spec.as_ref(),
            &options,
        ))
    }

    /// 接口契约与跨端通信图;纯内存投影,不读源码或制品。
    pub fn contracts(&self, options_json: &str) -> Result<String, JsValue> {
        let options: ContractOptions = parse_or_default(options_json)?;
        let spec = self
            .domain_cache
            .borrow()
            .as_ref()
            .and_then(|cache| cache.spec().cloned());
        let effects = self
            .graph
            .flow_index
            .as_ref()
            .map(|flow| &flow.effect_summary);
        to_json(contracts_view_with_context(
            &self.graph,
            effects,
            spec.as_ref(),
            &options,
        ))
    }

    /// 数据模型与表读写所有权图;纯内存投影,不读 `.sql`/ORM 文件,也不解析 SQL。
    pub fn data_model(&self, options_json: &str) -> Result<String, JsValue> {
        let options: DataModelOptions = parse_or_default(options_json)?;
        let spec = self
            .domain_cache
            .borrow()
            .as_ref()
            .and_then(|cache| cache.spec().cloned());
        let effects = self
            .graph
            .flow_index
            .as_ref()
            .map(|flow| &flow.effect_summary);
        to_json(data_model_view_with_context(
            &self.graph,
            effects,
            spec.as_ref(),
            &options,
        ))
    }

    /// 按过滤器、树模式与原始边 ID 展开无损证据树。
    ///
    /// 逻辑域树模式优先复用 `domain_cache` 的 `ArchSpec`，让 WASM 能解析
    /// `domain:<id>` / `dock:<id>` 端点并展示配置的域显示名；无缓存 spec 时退化为无 spec。
    pub fn contributing(
        &self,
        src: &str,
        dst: &str,
        options_json: &str,
    ) -> Result<String, JsValue> {
        let options: ContributingOptions = parse_or_default(options_json)?;
        let view = if options.tree_mode == HierarchyTreeMode::LogicalDomain {
            let spec = self
                .domain_cache
                .borrow()
                .as_ref()
                .and_then(|cache| cache.spec().cloned());
            contributing_view_with_spec(&self.graph, spec.as_ref(), src, dst, &options)
        } else {
            contributing_view(&self.graph, src, dst, &options)
        };
        to_json(view)
    }

    /// 焦点蝴蝶流。
    pub fn butterfly(&self, target: Option<String>, options_json: &str) -> Result<String, JsValue> {
        let target = target
            .as_deref()
            .filter(|target| !target.is_empty())
            .map(|target| resolve_target(&self.graph, target).map_err(js_error))
            .transpose()?;
        to_json(butterfly_view(
            &self.graph,
            target.as_ref(),
            &parse_or_default(options_json)?,
        ))
    }

    /// 两点路径子图。
    pub fn path(
        &self,
        from: &str,
        to: &str,
        depth: usize,
        limit: usize,
        relations_json: &str,
    ) -> Result<String, JsValue> {
        let from = resolve_target(&self.graph, from).map_err(js_error)?;
        let to = resolve_target(&self.graph, to).map_err(js_error)?;
        let relations: Vec<Relation> = if relations_json.trim().is_empty() {
            vec![Relation::Calls]
        } else {
            serde_json::from_str(relations_json).map_err(js_error)?
        };
        to_json(trace_paths(
            &self.graph,
            &from,
            &to,
            &relations,
            &QueryOptions {
                // 0 = 不限跳数；正整数上限由 core 统一收紧。
                depth,
                limit: limit.clamp(1, 200),
                ..QueryOptions::default()
            },
        ))
    }

    /// DSM 矩阵。
    pub fn dsm(&self, options_json: &str) -> Result<String, JsValue> {
        to_json(dsm_view(&self.graph, &parse_or_default(options_json)?))
    }

    /// 异步事件流:发布方 → 通道 → 消费方三段投影。
    pub fn events(&self, options_json: &str) -> Result<String, JsValue> {
        let options: EventsOptions = parse_or_default(options_json)?;
        to_json(events_view(&self.graph, &options))
    }

    /// 双视角文件指标 Treemap；可选第二个参数为 ArchSpec JSON 或 `null`。
    pub fn treemap(
        &self,
        options_json: &str,
        spec_json: Option<String>,
    ) -> Result<String, JsValue> {
        let spec =
            parse_optional_arch_spec(spec_json.as_deref().unwrap_or("null")).map_err(js_error)?;
        let options: TreemapOptions = parse_or_default(options_json)?;
        to_json(treemap_view_with_spec(
            &self.graph,
            &self.graph_file,
            spec.as_ref(),
            &options,
        ))
    }

    /// 文件级领域治理投影。
    pub fn domains(&self, spec_json: &str, options_json: &str) -> Result<String, JsValue> {
        let spec = parse_optional_arch_spec(spec_json).map_err(js_error)?;
        let options = parse_domain_options(options_json)?;
        let mut guard = self.domain_cache.borrow_mut();
        let cache = guard.get_or_insert_with(|| {
            IncrementalDomainCache::new(&self.graph, spec.as_ref(), &options)
        });
        to_json(cache.sync(&self.graph, spec.as_ref(), &options))
    }

    /// 纯内存生成 `karta.arch.toml` 草案：与 Bridge 返回同形状的
    /// `{ content, modules, format: "toml" }`，缺省值来自 `ArchInitOptions::default()`。
    pub fn arch_draft(&self, options_json: &str) -> Result<String, JsValue> {
        let options: ArchInitOptions = parse_or_default(options_json)?;
        let draft = arch_init_draft(&self.graph, &options);
        to_json(serde_json::json!({
            "content": draft,
            "modules": draft.lines().filter(|line| line.starts_with("[domains.")).count(),
            "format": "toml",
        }))
    }

    /// 物理—逻辑 Alluvial 投影；`options_json.scope` 可选，用于按目录作用域下钻。
    pub fn alignment(&self, spec_json: &str, options_json: &str) -> Result<String, JsValue> {
        let spec = parse_optional_arch_spec(spec_json).map_err(js_error)?;
        let (options, scope) = parse_alignment_options(options_json)?;
        let mut guard = self.domain_cache.borrow_mut();
        let cache = guard.get_or_insert_with(|| {
            IncrementalDomainCache::new(&self.graph, spec.as_ref(), &options)
        });
        let view = cache.sync(&self.graph, spec.as_ref(), &options);
        to_json(domain_alignment_view_scoped(view, scope.as_deref()))
    }

    /// 纯内存 MDL/人工补丁；最终 TOML Diff 由 TypeScript 渲染。
    pub fn preview_mdl_patch(
        &self,
        spec_json: &str,
        assignments_json: &str,
    ) -> Result<String, JsValue> {
        // 即使补丁生成不需要配置，也先校验输入，避免离线预览与 Bridge 口径分叉。
        let _ = parse_optional_arch_spec(spec_json).map_err(js_error)?;
        let assignments: Vec<DomainAssignment> =
            serde_json::from_str(assignments_json).map_err(js_error)?;
        to_json(human_patch(&assignments))
    }

    /// 审计改派后的 Worker 重算；只修改内存 ArchSpec，不触碰 localStorage 或磁盘。
    ///
    /// 走增量路径：命中缓存时只把改派文件的 pin/seed/locked 写回缓存 PPR 状态，跑
    /// `incremental_recompute_around` 的 ≤3 跳残差推送，再做局部重投影；缓存不适用
    /// （参数/结构/解锁改派/换图）时明确回退全量。
    #[wasm_bindgen(js_name = recomputeDomainIncremental)]
    pub fn recompute_domain_incremental(
        &self,
        spec_json: &str,
        assignments_json: &str,
        options_json: &str,
    ) -> Result<String, JsValue> {
        let mut spec = parse_optional_arch_spec(spec_json)
            .map_err(js_error)?
            .unwrap_or_default();
        let assignments: Vec<DomainAssignment> =
            serde_json::from_str(assignments_json).map_err(js_error)?;
        apply_assignments_to_spec(&mut spec, &assignments).map_err(js_error)?;
        let options = parse_domain_options(options_json)?;
        let mut guard = self.domain_cache.borrow_mut();
        // 首次调用（此前没取过 domains/alignment）直接按改派后的 spec 建立缓存，只算一次。
        let cache = guard
            .get_or_insert_with(|| IncrementalDomainCache::new(&self.graph, Some(&spec), &options));
        to_json(cache.reassign(&self.graph, &spec, &options))
    }

    /// 导出:Mermaid / D2 / LikeC4。
    ///
    /// 入参是 `{ view, format, focus?, to?, scope?, mode?, reduce?, expand?, topic_prefix?,
    /// depth?, hops_in?, hops_out?, max_nodes?, max_edges?, title? }`。`reflexion` 视图需要
    /// 宿主解析好的 `ArchSpec`,这个入口没有 spec 参数,所以返回明确错误;离线规则视图随
    /// [`VizEngine::domains`](Self::domains) 的投影读取。
    pub fn export_diagram(&self, request_json: &str) -> Result<String, JsValue> {
        let (view, request, options) = parse_export_args(request_json).map_err(js_error)?;
        let document = export_view(
            &self.graph,
            &self.graph_file,
            view,
            &request,
            &options,
            None,
        )
        .map_err(js_error)?;
        to_json(document)
    }

    /// Audit Lens；纯 WASM 模式不读取源码，只返回图内覆盖与诊断事实。
    pub fn audit(&self) -> Result<String, JsValue> {
        to_json(audit_overlay(&self.graph, &self.graph_file, &self.manifest))
    }

    /// Blast Radius。
    pub fn impact(
        &self,
        targets_json: &str,
        depth: usize,
        limit: usize,
    ) -> Result<String, JsValue> {
        let targets: Vec<String> = serde_json::from_str(targets_json).map_err(js_error)?;
        let mut resolved = Vec::new();
        for target in targets {
            resolved.push(resolve_target(&self.graph, &target).map_err(js_error)?);
        }
        to_json(impact_overlay(&self.graph, &resolved, depth, limit))
    }

    /// 单个符号的三栏上下文。
    pub fn context(
        &self,
        target: &str,
        hops_in: usize,
        hops_out: usize,
        limit: usize,
    ) -> Result<String, JsValue> {
        let target = resolve_target(&self.graph, target).map_err(js_error)?;
        to_json(symbol_context(
            &self.graph,
            &target,
            hops_in,
            hops_out,
            &QueryOptions {
                depth: hops_in.max(hops_out).max(1),
                limit,
                ..QueryOptions::default()
            },
        ))
    }
}

/// `export_diagram` 的入参:与 TypeScript `ExportParams` 一一对应。
#[derive(Debug, serde::Deserialize)]
struct ExportArgs {
    view: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    focus: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    reduce: bool,
    #[serde(default)]
    expand: Vec<String>,
    #[serde(default)]
    topic_prefix: Option<String>,
    #[serde(default)]
    depth: usize,
    #[serde(default)]
    hops_in: usize,
    #[serde(default)]
    hops_out: usize,
    #[serde(default)]
    max_nodes: usize,
    #[serde(default)]
    max_edges: usize,
}

/// 解析导出参数(纯字符串错误,原生单测可覆盖;`JsValue` 只在 wasm 侧构造)。
fn parse_export_args(
    request_json: &str,
) -> Result<(ExportView, ExportRequest, ExportViewOptions), String> {
    let args: ExportArgs = serde_json::from_str(request_json).map_err(|error| error.to_string())?;
    let view = ExportView::from_token(&args.view).ok_or_else(|| {
        format!(
            "未知视图 {};支持 architecture/flow/domain/butterfly/path/dsm/treemap/contracts/data_model/reflexion/events",
            args.view
        )
    })?;
    let format = ExportFormat::from_token(args.format.as_deref().unwrap_or("mermaid"))
        .ok_or("format 只支持 mermaid / d2 / likec4")?;
    let request = ExportRequest {
        format,
        title: args.title,
        max_nodes: if args.max_nodes == 0 {
            300
        } else {
            args.max_nodes
        },
        max_edges: if args.max_edges == 0 {
            800
        } else {
            args.max_edges
        },
    };
    let options = ExportViewOptions {
        focus: args.focus,
        to: args.to,
        scope: args.scope,
        mode: args.mode,
        reduce: args.reduce,
        expand: args.expand,
        topic_prefix: args.topic_prefix,
        depth: if args.depth == 0 { 4 } else { args.depth },
        hops_in: if args.hops_in == 0 { 2 } else { args.hops_in },
        hops_out: if args.hops_out == 0 { 2 } else { args.hops_out },
    };
    Ok((view, request, options))
}

fn parse_or_default<T: DeserializeOwned + Default>(text: &str) -> Result<T, JsValue> {
    if text.trim().is_empty() {
        Ok(T::default())
    } else {
        serde_json::from_str(text).map_err(js_error)
    }
}

/// 宽容解析预构 ICFG 快照:先按 `FlowSnapshotBundle`,再按无 schema 的 `{views:{...}}`,
/// 最后按单个 `BusinessFlowView`(键取其 `entry.id`)。识别不了就返回原因(引擎保持无快照)。
fn parse_flow_snapshot(text: &str) -> Result<FlowSnapshotBundle, &'static str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("快照内容为空");
    }
    if let Ok(bundle) = serde_json::from_str::<FlowSnapshotBundle>(trimmed)
        && !bundle.views.is_empty()
    {
        return Ok(bundle);
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|_| "快照不是合法 JSON")?;
    if let Some(views) = value.get("views").and_then(serde_json::Value::as_object) {
        let mut bundle = FlowSnapshotBundle::default();
        for (key, raw) in views {
            let Ok(view) = serde_json::from_value::<BusinessFlowView>(raw.clone()) else {
                continue;
            };
            bundle.views.insert(key.clone(), view);
        }
        return if bundle.views.is_empty() {
            Err("快照包 views 里没有可识别的 BusinessFlowView")
        } else {
            Ok(bundle)
        };
    }
    let Ok(view) = serde_json::from_value::<BusinessFlowView>(value) else {
        return Err("快照既不是 FlowSnapshotBundle 也不是 BusinessFlowView");
    };
    let entry = view
        .entry
        .as_ref()
        .map(|entry| entry.id.clone())
        .ok_or("单视图快照缺少 entry.id,无法确定入口键")?;
    let mut bundle = FlowSnapshotBundle::default();
    bundle.views.insert(entry, view);
    Ok(bundle)
}

fn parse_domain_options(text: &str) -> Result<DomainEngineOptions, JsValue> {
    if text.trim().is_empty() {
        return Ok(DomainEngineOptions::default());
    }
    let value: serde_json::Value = serde_json::from_str(text).map_err(js_error)?;
    let mut options: DomainEngineOptions =
        serde_json::from_value(value.clone()).map_err(js_error)?;
    if let Some(hide_tests) = value
        .get("filters")
        .and_then(|filters| filters.get("hide_tests"))
        .and_then(serde_json::Value::as_bool)
    {
        options.include_tests = !hide_tests;
    }
    if let Some(extracted_only) = value
        .get("filters")
        .and_then(|filters| filters.get("extracted_only"))
        .and_then(serde_json::Value::as_bool)
    {
        options.exact_only = extracted_only;
    }
    Ok(options)
}

/// Alluvial 选项在领域引擎选项之外额外接受可选 `scope`（空/`null` 表示全局）。
fn parse_alignment_options(text: &str) -> Result<(DomainEngineOptions, Option<String>), JsValue> {
    let options = parse_domain_options(text)?;
    if text.trim().is_empty() {
        return Ok((options, None));
    }
    let value: serde_json::Value = serde_json::from_str(text).map_err(js_error)?;
    let scope = match value.get("scope") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(scope)) => Some(scope.clone()),
        Some(_) => return Err(JsValue::from_str("alignment scope 必须是字符串或 null")),
    };
    Ok((options, scope))
}

fn parse_optional_arch_spec(spec_json: &str) -> Result<Option<ArchSpec>, String> {
    if spec_json.trim().is_empty() || spec_json.trim() == "null" {
        Ok(None)
    } else {
        parse_arch_spec(spec_json).map(Some)
    }
}

fn apply_assignments_to_spec(
    spec: &mut ArchSpec,
    assignments: &[DomainAssignment],
) -> Result<(), String> {
    for assignment in assignments {
        let file = assignment.file.trim().replace('\\', "/");
        let target = assignment.target.trim();
        if file.is_empty() || target.is_empty() {
            return Err("改派文件与目标域不能为空".to_string());
        }
        for domain in &mut spec.domains {
            domain.pinned_files.retain(|pinned| pinned != &file);
        }
        let index = match spec.domains.iter().position(|domain| domain.id == target) {
            Some(index) => index,
            None => {
                let kind = if matches!(target, "shared_kernel" | "shared_contract" | "infra") {
                    ArchDomainKind::Open
                } else {
                    ArchDomainKind::Closed
                };
                spec.domains.push(ArchDomain {
                    id: target.to_string(),
                    label: target.to_string(),
                    kind,
                    ..ArchDomain::default()
                });
                spec.domains.len() - 1
            }
        };
        if assignment.locked.unwrap_or(true) {
            spec.domains[index].pinned_files.push(file);
        } else {
            spec.domains[index].include_globs.push(file);
        }
    }
    spec.normalize();
    spec.rebuild_allow_rules();
    if !spec.domains.is_empty() {
        let problems = spec.validate();
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
    }
    Ok(())
}

/// 宿主/前端给的 `ArchSpec` JSON:先归一化再结构校验。
///
/// 用纯 `String` 错误是为了能在原生 `cargo test` 里直接断言(构造 `JsValue` 只在 wasm32 可用)。
fn parse_arch_spec(spec_json: &str) -> Result<ArchSpec, String> {
    let mut spec: ArchSpec = serde_json::from_str(spec_json).map_err(|error| error.to_string())?;
    spec.normalize();
    spec.rebuild_allow_rules();
    let problems = spec.validate();
    if !problems.is_empty() {
        return Err(format!(
            "karta.arch.toml 校验失败:\n{}",
            problems.join("\n")
        ));
    }
    Ok(spec)
}

fn to_json<T: serde::Serialize>(value: T) -> Result<String, JsValue> {
    serde_json::to_string(&value).map_err(js_error)
}

#[cfg(test)]
impl VizEngine {
    /// 只测试用：读取领域增量缓存计数（不进入 WASM 导出面，也不进 JSON 合约）。
    fn domain_cache_stats(&self) -> Option<karta_view::IncrementalStats> {
        self.domain_cache
            .borrow()
            .as_ref()
            .map(|cache| cache.stats())
    }

    /// 只测试用：最近一次领域重算走的路径。
    fn domain_cache_mode(&self) -> Option<karta_view::RecomputeMode> {
        self.domain_cache
            .borrow()
            .as_ref()
            .map(|cache| cache.mode())
    }
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_projects_in_memory_graph() {
        let graph = Graph::new();
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(
            &serde_json::to_string(&file).unwrap(),
            Some(serde_json::to_string(&IndexManifest::empty(Path::new(""), "none")).unwrap()),
        )
        .unwrap();
        let arch: serde_json::Value = serde_json::from_str(&engine.arch("").unwrap()).unwrap();
        assert!(arch["nodes"].is_array());
        let tree: serde_json::Value =
            serde_json::from_str(&engine.symbol_tree(None).unwrap()).unwrap();
        assert_eq!(tree["entries"].as_array().map(Vec::len), Some(0));
        let status: serde_json::Value = serde_json::from_str(&engine.status().unwrap()).unwrap();
        assert_eq!(status["state"], "ready");
        let domains: serde_json::Value =
            serde_json::from_str(&engine.domains("null", "").unwrap()).unwrap();
        assert_eq!(domains["domains"].as_array().map(Vec::len), Some(0));
        assert_eq!(domains["dock"].as_array().map(Vec::len), Some(4));
        let alignment: serde_json::Value =
            serde_json::from_str(&engine.alignment("null", "").unwrap()).unwrap();
        assert_eq!(alignment["ribbons"].as_array().map(Vec::len), Some(0));
        let treemap: serde_json::Value =
            serde_json::from_str(&engine.treemap("", None).unwrap()).unwrap();
        assert_eq!(treemap["total_files"], 0);
        let patch: serde_json::Value =
            serde_json::from_str(&engine.preview_mdl_patch("null", "[]").unwrap()).unwrap();
        assert_eq!(patch["domains"].as_array().map(Vec::len), Some(0));
        let recomputed: serde_json::Value = serde_json::from_str(
            &engine
                .recompute_domain_incremental("null", "[]", "")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(recomputed["domains"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn contracts_reuse_cached_spec_and_same_graph_flow_effects() {
        use karta_model::{Confidence, Edge, Node};
        let mut graph = Graph::new();
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "endpoint:http:GET:/api/orders".into(),
            label: "GET /api/orders".into(),
            kind: NodeKind::ApiEndpoint,
            file: "src/api.rs".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: Some("rust".into()),
        });
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "src/api.rs::orders".into(),
            label: "orders".into(),
            kind: NodeKind::Function,
            file: "src/api.rs".into(),
            line: 2,
            end_line: 2,
            signature: Some("fn orders() -> Vec<Order>".into()),
            language: Some("rust".into()),
        });
        graph.add_edge(Edge {
            src: "endpoint:http:GET:/api/orders".into(),
            dst: "src/api.rs::orders".into(),
            relation: Relation::HandledBy,
            confidence: Confidence::Extracted,
            file: Some("src/api.rs".into()),
            line: 1,
            scope: Default::default(),
            provenance: Default::default(),
        });
        graph.set_flow_index(Some(karta_model::effects::FlowIndex {
            effect_summary: karta_model::effects::EffectSummaryTable {
                summaries: std::collections::BTreeMap::from([(
                    "src/api.rs::orders".into(),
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
                resource_scopes: Vec::new(),
            },
            ..Default::default()
        }));
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        engine
            .domains(
                r#"{"version":2,"mode":"allowlist","domains":[{"id":"api","kind":"closed","include_globs":["src/**"]}]}"#,
                "",
            )
            .unwrap();
        let view: serde_json::Value = serde_json::from_str(&engine.contracts("").unwrap()).unwrap();
        assert_eq!(view["endpoints"][0]["domain_id"], "api");
        assert_eq!(view["groups"][0]["id"], "contract-group:domain:api");
        assert_eq!(
            view["endpoints"][0]["effects"]["reads_tables"][0]["resource"],
            "orders"
        );
        assert_eq!(
            view["endpoints"][0]["handler_signatures"][0],
            "fn orders() -> Vec<Order>"
        );
    }

    #[test]
    fn butterfly_serializes_side_aware_edges_in_memory() {
        use karta_model::{Confidence, Edge, Node, NodeKind, Relation};

        let mut graph = Graph::new();
        for id in ["src/lib.rs::focus", "src/lib.rs::shared"] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.to_string(),
                label: id.to_string(),
                kind: NodeKind::Function,
                file: "src/lib.rs".to_string(),
                line: 1,
                end_line: 1,
                signature: None,
                language: Some("rust".to_string()),
            });
        }
        for (src, dst) in [
            ("src/lib.rs::shared", "src/lib.rs::focus"),
            ("src/lib.rs::focus", "src/lib.rs::shared"),
        ] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: src.to_string(),
                dst: dst.to_string(),
                relation: Relation::Calls,
                confidence: Confidence::Extracted,
                file: Some("src/lib.rs".to_string()),
                line: 2,
            });
        }
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let view: serde_json::Value = serde_json::from_str(
            &engine
                .butterfly(
                    Some("src/lib.rs::focus".to_string()),
                    r#"{"hops_in":1,"hops_out":1,"limit":50}"#,
                )
                .unwrap(),
        )
        .unwrap();

        assert_eq!(view["nodes"].as_array().map(Vec::len), Some(3));
        assert!(view["edges"].as_array().is_some_and(|edges| {
            edges
                .iter()
                .any(|edge| edge["src_side"] == "inbound" && edge["dst_side"] == "focus")
                && edges
                    .iter()
                    .any(|edge| edge["src_side"] == "focus" && edge["dst_side"] == "outbound")
        }));
    }

    #[test]
    fn alignment_forwards_optional_scope_to_projection() {
        use karta_model::Node;

        let mut graph = Graph::new();
        for path in ["web/src/api/a.ts", "web/src/views/flow/b.ts"] {
            graph.add_node(Node::file_with_meta(path, 10, Some("typescript")));
        }
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();

        let global: serde_json::Value =
            serde_json::from_str(&engine.alignment("null", "").unwrap()).unwrap();
        assert!(global["scope"].is_null());
        assert_eq!(global["left_nodes"][0]["id"], "top_dir:web");

        let scoped: serde_json::Value = serde_json::from_str(
            &engine
                .alignment("null", r#"{"scope":"/web/src/"}"#)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(scoped["scope"], "web/src");
        let left_ids = scoped["left_nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|node| node["id"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(left_ids, vec!["dir:web/src/api", "dir:web/src/views"]);
        assert_eq!(
            scoped["left_nodes"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|node| node["file_count"].as_u64())
                .sum::<u64>(),
            2
        );
    }

    /// 从治理投影 JSON 里取文件的最终归属 ID。
    fn domain_of_json(view: &serde_json::Value, file: &str) -> Option<String> {
        let groups = view["domains"]
            .as_array()?
            .iter()
            .chain(view["dock"].as_array()?.iter());
        for group in groups {
            for entry in group["files"].as_array().into_iter().flatten() {
                if entry["file"] == file {
                    return entry["domain_id"].as_str().map(str::to_string);
                }
            }
        }
        None
    }

    #[test]
    fn incremental_recompute_reuses_domain_cache_and_moves_reassigned_file() {
        use karta_model::{Confidence, Edge, Node};
        use karta_view::RecomputeMode;

        // 两个域 + 一条链 + 一个孤立文件：改派孤立文件，邻域结论完全稳定。
        let mut graph = Graph::new();
        for path in ["alpha/a.rs", "alpha/b.rs", "alpha/c.rs", "gamma/solo.rs"] {
            graph.add_node(Node::file_with_meta(path, 10, Some("rust")));
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("{path}::run"),
                label: "run".into(),
                kind: NodeKind::Function,
                file: path.into(),
                line: 1,
                end_line: 2,
                signature: None,
                language: Some("rust".into()),
            });
        }
        for (src, dst) in [("alpha/a.rs", "alpha/b.rs"), ("alpha/b.rs", "alpha/c.rs")] {
            graph.add_edge(Edge {
                src: format!("{src}::run"),
                dst: format!("{dst}::run"),
                relation: Relation::Calls,
                confidence: Confidence::Extracted,
                file: Some(src.into()),
                line: 2,
                scope: Default::default(),
                provenance: Default::default(),
            });
        }
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();

        let spec = r#"{"version":2,"mode":"allowlist","domains":[
            {"id":"billing","label":"Billing","include_globs":["billing/**"],"exclude_globs":[],"pinned_files":["alpha/a.rs"]},
            {"id":"shipping","label":"Shipping","include_globs":["shipping/**"],"exclude_globs":[]}
        ],"forbid":[]}"#;

        // 首次 domains 建立缓存；alignment 命中同一份，不再全量重算。
        let base: serde_json::Value =
            serde_json::from_str(&engine.domains(spec, "").unwrap()).unwrap();
        assert_eq!(engine.domain_cache_stats().map(|stats| stats.full), Some(1));
        let alignment: serde_json::Value =
            serde_json::from_str(&engine.alignment(spec, "").unwrap()).unwrap();
        assert!(alignment["ribbons"].is_array());
        assert_eq!(
            engine.domain_cache_stats().map(|stats| stats.full),
            Some(1),
            "alignment 必须复用 domains 建立的缓存"
        );
        assert_eq!(
            domain_of_json(&base, "gamma/solo.rs").as_deref(),
            Some("unassigned")
        );

        // 审计改派：根目录孤立文件 → shipping，走 ACL 局部更新。
        let assignments = r#"[{"file":"gamma/solo.rs","target":"shipping"}]"#;
        let recomputed: serde_json::Value = serde_json::from_str(
            &engine
                .recompute_domain_incremental(spec, assignments, "")
                .unwrap(),
        )
        .unwrap();
        let stats = engine.domain_cache_stats().expect("缓存必须已建立");
        assert_eq!(stats.full, 1, "正常改派不得回退全量");
        assert_eq!(stats.incremental, 1);
        assert_eq!(stats.acl_files, 1);
        assert_eq!(stats.moved_files, 1);
        assert_eq!(engine.domain_cache_mode(), Some(RecomputeMode::Incremental));
        assert_eq!(
            domain_of_json(&recomputed, "gamma/solo.rs").as_deref(),
            Some("shipping")
        );
        // 其余文件不受影响，总数守恒。
        assert_eq!(
            domain_of_json(&recomputed, "alpha/b.rs"),
            domain_of_json(&base, "alpha/b.rs")
        );
        assert_eq!(
            engine.domain_cache_mode(),
            Some(RecomputeMode::Incremental),
            "命中路径必须留在增量分支"
        );

        // 再用原始 spec 请求 domains：pin 与缓存不同 ⇒ 明确回退全量并回到基线。
        let again: serde_json::Value =
            serde_json::from_str(&engine.domains(spec, "").unwrap()).unwrap();
        assert_eq!(
            engine.domain_cache_stats().map(|stats| stats.full),
            Some(2),
            "pin 不同的请求必须全量重建"
        );
        assert_eq!(
            domain_of_json(&again, "gamma/solo.rs").as_deref(),
            Some("unassigned")
        );

        // filters/options 变化同样必须失效。
        let filtered: serde_json::Value = serde_json::from_str(
            &engine
                .domains(spec, r#"{"filters":{"hide_tests":true}}"#)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(filtered["domains"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            engine.domain_cache_stats().map(|stats| stats.full),
            Some(3),
            "filters 变化必须失效缓存"
        );
    }

    #[test]
    fn wasm_domains_contributing_and_domain_l3_share_cached_spec() {
        use karta_model::{Confidence, Edge, Node, Provenance};

        let mut graph = Graph::new();
        for file in [
            "controllers/order.rs",
            "services/order.rs",
            "controllers/billing.rs",
            "services/billing.rs",
        ] {
            graph.add_node(Node::file_with_meta(file, 20, Some("rust")));
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: format!("{file}::run"),
                label: "run".into(),
                kind: NodeKind::Function,
                file: file.into(),
                line: 1,
                end_line: 2,
                signature: None,
                language: Some("rust".into()),
            });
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
        let typed = |src: &str, dst: &str, relation: Relation, confidence: Confidence| Edge {
            src: format!("{src}::run"),
            dst: format!("{dst}::run"),
            relation,
            confidence,
            file: Some(src.into()),
            line: 5,
            scope: Default::default(),
            provenance: if confidence == Confidence::Inferred {
                Provenance::HeuristicAst
            } else {
                Provenance::StaticNormalized
            },
        };
        graph.add_edge(Edge {
            src: "controllers/order.rs::OrderController".into(),
            dst: "services/order.rs::OrderService".into(),
            relation: Relation::HasField,
            confidence: Confidence::Extracted,
            file: Some("controllers/order.rs".into()),
            line: 4,
            scope: Default::default(),
            provenance: Provenance::StaticNormalized,
        });
        graph.add_edge(Edge {
            src: "controllers/billing.rs::BillingController".into(),
            dst: "services/billing.rs::BillingService".into(),
            relation: Relation::HasField,
            confidence: Confidence::Extracted,
            file: Some("controllers/billing.rs".into()),
            line: 4,
            scope: Default::default(),
            provenance: Provenance::StaticNormalized,
        });
        graph.add_edge(typed(
            "controllers/order.rs",
            "controllers/billing.rs",
            Relation::Calls,
            Confidence::Extracted,
        ));
        graph.add_edge(typed(
            "services/order.rs",
            "controllers/billing.rs",
            Relation::Calls,
            Confidence::Inferred,
        ));
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let spec = r#"{"version":2,"mode":"allowlist","domains":[
            {"id":"order","label":"Order","include_globs":[],"exclude_globs":[],"pinned_files":["controllers/order.rs","services/order.rs"]},
            {"id":"billing","label":"Billing","include_globs":[],"exclude_globs":[],"pinned_files":["controllers/billing.rs","services/billing.rs"]}
        ],"forbid":[]}"#;

        let domains: serde_json::Value =
            serde_json::from_str(&engine.domains(spec, "").unwrap()).unwrap();
        assert_eq!(domains["domains"].as_array().map(Vec::len), Some(2));
        // Step 3：WASM domains() 与 HTTP /api/view/domains 同步输出单文件展开数据与内部结构边。
        assert!(domains["file_symbols"].is_array());
        assert!(domains["symbol_edges"].is_array());
        let file_edges = domains["file_edges"].as_array().expect("file_edges 数组");
        let extracted = file_edges
            .iter()
            .find(|edge| {
                edge["src"] == "controllers/order.rs" && edge["dst"] == "controllers/billing.rs"
            })
            .expect("Extracted 跨域文件边");
        assert_eq!(extracted["relations"]["calls"], 1);
        assert_eq!(extracted["inferred_ref_count"], 0);
        assert_eq!(extracted["boundary_violation"], false);
        let inferred = file_edges
            .iter()
            .find(|edge| {
                edge["src"] == "services/order.rs" && edge["dst"] == "controllers/billing.rs"
            })
            .expect("Inferred 跨域文件边");
        assert_eq!(inferred["relations"]["calls"], 1);
        assert_eq!(inferred["inferred_ref_count"], 1);

        // filters.extracted_only 通过 WASM parse_domain_options 生效。
        let exact: serde_json::Value = serde_json::from_str(
            &engine
                .domains(spec, r#"{"filters":{"extracted_only":true}}"#)
                .unwrap(),
        )
        .unwrap();
        assert!(
            exact["file_edges"]
                .as_array()
                .is_some_and(|edges| edges.iter().all(|edge| {
                    !(edge["src"] == "services/order.rs" && edge["dst"] == "controllers/billing.rs")
                })),
            "exact_only 过滤后不得保留 Inferred 文件边: {}",
            exact["file_edges"]
        );
        assert!(
            exact["file_edges"]
                .as_array()
                .is_some_and(|edges| edges.iter().any(|edge| {
                    edge["src"] == "controllers/order.rs" && edge["dst"] == "controllers/billing.rs"
                }))
        );

        // 复用 domains 建立的缓存 spec，解析 domain:<id> 端点并展示显示名。
        let evidence: serde_json::Value = serde_json::from_str(
            &engine
                .contributing(
                    "domain:order",
                    "domain:billing",
                    r#"{"tree_mode":"logical_domain"}"#,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(evidence["total"], 2);
        assert_eq!(evidence["packages"][0]["id"], "Order → Billing");
        assert_eq!(evidence["packages"][0]["src_package"], "Order");
        assert_eq!(evidence["packages"][0]["dst_package"], "Billing");
        assert_eq!(
            evidence["packages"][0]["file_pairs"]
                .as_array()
                .map(Vec::len),
            Some(2)
        );

        let exact_evidence: serde_json::Value = serde_json::from_str(
            &engine
                .contributing(
                    "domain:order",
                    "domain:billing",
                    r#"{"tree_mode":"logical_domain","filters":{"extracted_only":true}}"#,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(exact_evidence["total"], 1);

        let file_evidence: serde_json::Value = serde_json::from_str(
            &engine
                .contributing(
                    "file:controllers/order.rs",
                    "file:controllers/billing.rs",
                    r#"{"tree_mode":"logical_domain"}"#,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(file_evidence["total"], 1);
        assert_eq!(
            file_evidence["packages"][0]["file_pairs"][0]["src_file"],
            "controllers/order.rs"
        );
        assert_eq!(
            file_evidence["packages"][0]["file_pairs"][0]["dst_file"],
            "controllers/billing.rs"
        );

        // DOMAIN L3：domain() 复用缓存 spec 按业务域文件集合过滤。
        let model: serde_json::Value =
            serde_json::from_str(&engine.domain(r#"{"domain_id":"order"}"#).unwrap()).unwrap();
        assert_eq!(model["domain_id"], "order");
        assert!(model["scope"].is_null());
        let ids: Vec<&str> = model["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .filter_map(|node| node["id"].as_str())
            .collect();
        assert_eq!(ids.len(), 2, "只返回 order 域内类型: {ids:?}");
        assert!(ids.contains(&"controllers/order.rs::OrderController"));
        assert!(ids.contains(&"services/order.rs::OrderService"));
        assert!(ids.iter().all(|id| !id.contains("billing")));
        let mut containers: Vec<&str> = model["containers"]
            .as_array()
            .expect("containers")
            .iter()
            .filter_map(|container| container["path"].as_str())
            .collect();
        containers.sort_unstable();
        assert_eq!(
            containers,
            vec!["controllers/order.rs", "services/order.rs"]
        );

        // 没有缓存时直接调用 domain() 回退无 spec：未知域为空集，绝不猜目录。
        let fresh = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let unknown: serde_json::Value = serde_json::from_str(
            &fresh
                .domain(r#"{"domain_id":"missing-domain-xyz"}"#)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(unknown["domain_id"], "missing-domain-xyz");
        assert_eq!(unknown["nodes"].as_array().map(Vec::len), Some(0));
        assert_eq!(unknown["total_type_count"], 0);
    }

    #[test]
    fn engine_projects_flow_and_domain_without_host_services() {
        use karta_model::{Confidence, Edge, Node};

        let mut graph = Graph::new();
        for (id, label, kind, line) in [
            ("src/main.rs::main", "main", NodeKind::Function, 1),
            ("src/lib.rs::run", "run", NodeKind::Function, 1),
            ("src/lib.rs::Order", "Order", NodeKind::Struct, 3),
            ("src/lib.rs::Item", "Item", NodeKind::Struct, 7),
        ] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: label.into(),
                kind,
                file: id.split("::").next().unwrap_or_default().into(),
                line,
                end_line: line + 1,
                signature: Some(format!("pub {label}")),
                language: Some("rust".into()),
            });
        }
        for (src, dst, relation) in [
            ("src/main.rs::main", "src/lib.rs::run", Relation::Calls),
            ("src/lib.rs::Order", "src/lib.rs::Item", Relation::HasField),
        ] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: src.into(),
                dst: dst.into(),
                relation,
                confidence: Confidence::Extracted,
                file: Some(src.split("::").next().unwrap_or_default().into()),
                line: 2,
            });
        }
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let candidates: serde_json::Value =
            serde_json::from_str(&engine.flow(None, "").unwrap()).unwrap();
        assert_eq!(candidates["candidates"][0]["label"], "main");
        let flow: serde_json::Value = serde_json::from_str(
            &engine
                .flow(Some("main".into()), "{\"max_depth\":4}")
                .unwrap(),
        )
        .unwrap();
        // Phase 3:统一 BusinessFlowView;无 CFG/快照时显式降级。
        assert_eq!(flow["analysis_mode"], "degraded_summary_only");
        assert_eq!(flow["entry"]["label"], "main");
        assert!(
            flow["icfg_nodes"]
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(|node| node["label"] == "run")),
            "降级视图也要投影跨过程调用节点: {flow}"
        );
        assert!(
            flow["outcome_matrix"].is_null(),
            "统一视图不输出旧 steps: {flow}"
        );
        assert_eq!(flow["steps"], serde_json::Value::Null);
        let domain: serde_json::Value = serde_json::from_str(&engine.domain("").unwrap()).unwrap();
        assert_eq!(domain["edges"][0]["kind"], "has_field");
        assert_eq!(domain["fallback_from_references"], false);
    }

    #[test]
    fn flow_uses_loaded_snapshot_and_degrades_without_one() {
        use karta_model::{Confidence, Edge, Node};

        let mut graph = Graph::new();
        graph.add_node(Node::file("src/main.rs"));
        for (id, label, line) in [
            ("src/main.rs::main", "main", 1),
            ("src/main.rs::run", "run", 5),
        ] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: label.into(),
                kind: NodeKind::Function,
                file: "src/main.rs".into(),
                line,
                end_line: line + 1,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "src/main.rs::main".into(),
            dst: "src/main.rs::run".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("src/main.rs".into()),
            line: 2,
        });
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();

        // 单视图 JSON:宽容识别,键取 entry.id。
        let single = serde_json::json!({
            "analysis_mode": "full_icfg",
            "entry": {
                "id": "src/main.rs::main",
                "label": "main",
                "kind": "function",
                "entry_kind": "binary_main",
                "file": "src/main.rs",
                "line": 1,
                "group": "src",
                "reachable_groups": 1,
                "out_degree": 1
            },
            "decision_tree": [{"id": "snapshot", "label": "snapshot tree"}]
        });
        let status: serde_json::Value =
            serde_json::from_str(&engine.load_flow_snapshot(&single.to_string()).unwrap()).unwrap();
        assert_eq!(status["loaded"], true, "{status}");
        assert_eq!(status["views"], 1, "{status}");
        let flow: serde_json::Value =
            serde_json::from_str(&engine.flow(Some("main".into()), "").unwrap()).unwrap();
        assert_eq!(flow["analysis_mode"], "cached_snapshot");
        assert_eq!(flow["decision_tree"][0]["id"], "snapshot");

        // 快照包里没有的入口:回到降级口径,并给出升级提示。
        let other: serde_json::Value =
            serde_json::from_str(&engine.flow(Some("run".into()), "").unwrap()).unwrap();
        assert_eq!(other["analysis_mode"], "degraded_summary_only");
        assert!(other["upgrade_hint"].is_string());

        // 无法识别的内容:不 panic、不残留旧快照,并且如实报告失败原因(不能谎报 loaded)。
        let status: serde_json::Value =
            serde_json::from_str(&engine.load_flow_snapshot("not json").unwrap()).unwrap();
        assert_eq!(status["loaded"], false);
        assert_eq!(status["views"], 0);
        assert!(
            status["error"]
                .as_str()
                .is_some_and(|error| !error.is_empty()),
            "{status}"
        );
        // 空文本同样如实报错。
        let status: serde_json::Value =
            serde_json::from_str(&engine.load_flow_snapshot("   ").unwrap()).unwrap();
        assert_eq!(status["loaded"], false);
        assert_eq!(status["views"], 0);
        assert!(status["error"].is_string(), "{status}");
        let flow: serde_json::Value =
            serde_json::from_str(&engine.flow(Some("main".into()), "").unwrap()).unwrap();
        assert_eq!(flow["analysis_mode"], "degraded_summary_only");

        // 带新版 schema 的快照包同样能装载。
        let bundle = serde_json::json!({
            "schema": 2,
            "views": {
                "src/main.rs::main": {
                    "analysis_mode": "full_icfg",
                    "entry": {"id": "src/main.rs::main", "label": "main", "kind": "function", "entry_kind": "binary_main", "file": "src/main.rs", "line": 1, "group": "src", "reachable_groups": 1, "out_degree": 1},
                    "decision_tree": [{"id": "bundle", "label": "bundle tree"}]
                }
            }
        });
        let status: serde_json::Value =
            serde_json::from_str(&engine.load_flow_snapshot(&bundle.to_string()).unwrap()).unwrap();
        assert_eq!(status["loaded"], true);
        assert_eq!(status["views"], 1, "{status}");
        // 成功装载时不带 error 字段(前端据此区分「装载成功」与「识别失败」)。
        assert!(status.get("error").is_none(), "{status}");
        let flow: serde_json::Value =
            serde_json::from_str(&engine.flow(Some("main".into()), "").unwrap()).unwrap();
        assert_eq!(flow["decision_tree"][0]["id"], "bundle");

        // schema < 2 的旧快照仍可反序列化，但默认请求不得静默命中，必须回落并提示重建。
        let old_bundle = serde_json::json!({
            "schema": 1,
            "views": {
                "src/main.rs::main": {
                    "analysis_mode": "full_icfg",
                    "entry": {"id": "src/main.rs::main", "label": "main", "kind": "function", "entry_kind": "binary_main", "file": "src/main.rs", "line": 1, "group": "src", "reachable_groups": 1, "out_degree": 1},
                    "decision_tree": [{"id": "stale-old-schema", "label": "stale tree"}]
                }
            }
        });
        let status: serde_json::Value =
            serde_json::from_str(&engine.load_flow_snapshot(&old_bundle.to_string()).unwrap())
                .unwrap();
        assert_eq!(status["loaded"], true, "{status}");
        let flow: serde_json::Value =
            serde_json::from_str(&engine.flow(Some("main".into()), "").unwrap()).unwrap();
        assert_ne!(flow["analysis_mode"], "cached_snapshot", "{flow}");
        assert_ne!(
            flow["decision_tree"][0]["id"], "stale-old-schema",
            "旧 schema 快照不得被默认请求静默命中"
        );
        assert!(
            flow["upgrade_hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("过旧") && hint.contains("重新生成")),
            "{flow}"
        );
        let overview: serde_json::Value =
            serde_json::from_str(&engine.flow(None, "").unwrap()).unwrap();
        assert!(
            overview["upgrade_hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("过旧"))
        );

        // views 里全是无法识别的条目:同样是失败,不能因为「有 views 键」就报 success。
        let broken = serde_json::json!({"schema": 2, "views": {"src/main.rs::main": 3}});
        let status: serde_json::Value =
            serde_json::from_str(&engine.load_flow_snapshot(&broken.to_string()).unwrap()).unwrap();
        assert_eq!(status["loaded"], false, "{status}");
        assert_eq!(status["views"], 0, "{status}");
        assert!(status["error"].is_string(), "{status}");
    }

    #[test]
    fn arch_and_dsm_support_scope_and_unlimited_matrix() {
        use karta_model::{Confidence, Edge, Node};

        let mut graph = Graph::new();
        for path in ["src/a/one.rs", "src/b/two.rs", "deploy/run.sh"] {
            graph.add_node(Node::file_with_meta(path, 10, Some("rust")));
        }
        for (id, label, file) in [
            ("src/a/one.rs::one", "one", "src/a/one.rs"),
            ("src/b/two.rs::two", "two", "src/b/two.rs"),
        ] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: label.into(),
                kind: NodeKind::Function,
                file: file.into(),
                line: 1,
                end_line: 2,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "src/a/one.rs::one".into(),
            dst: "src/b/two.rs::two".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("src/a/one.rs".into()),
            line: 3,
        });

        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let arch: serde_json::Value =
            serde_json::from_str(&engine.arch("{\"scope\":\"src\"}").unwrap()).unwrap();
        assert_eq!(arch["scope"], "src");
        let ids: Vec<&str> = arch["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"group:src/a") && ids.contains(&"group:src/b"));
        assert!(!ids.iter().any(|id| id.contains("deploy")));
        assert!(arch["nodes"][0]["direct_child_count"].is_number());

        let dsm: serde_json::Value = serde_json::from_str(
            &engine
                .dsm("{\"granularity\":\"directory\",\"scope\":\"src\",\"limit\":0}")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(dsm["scope"], "src");
        let mut item_ids: Vec<&str> = dsm["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect();
        item_ids.sort_unstable();
        assert_eq!(item_ids, vec!["dir:src/a", "dir:src/b"]);
        assert_eq!(dsm["truncated"], false);
    }

    #[test]
    fn engine_projects_contracts_purely_in_memory() {
        use karta_index::{UNRESOLVED_ENDPOINT_SIGNATURE, endpoint_label_from_id};
        use karta_model::{Confidence, Edge, Node, Relation};
        use karta_view::{ContractHealth, ContractProtocol, contracts_view};

        let mut graph = Graph::new();
        let endpoints = [
            (
                "endpoint:http:GET:/api/view/arch",
                "server/api.rs",
                10,
                None,
            ),
            (
                "endpoint:http:POST:/api/missing",
                "web/src/api/client.ts",
                40,
                Some(UNRESOLVED_ENDPOINT_SIGNATURE),
            ),
            ("endpoint:mcp:query_contracts", "server/tools.rs", 20, None),
        ];
        for (id, file, line, signature) in endpoints {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: endpoint_label_from_id(id).unwrap_or_default(),
                kind: NodeKind::ApiEndpoint,
                file: file.into(),
                line,
                end_line: line,
                signature: signature.map(str::to_string),
                language: None,
            });
        }
        for (id, label, file, line) in [
            (
                "web/src/api/client.ts::arch",
                "arch",
                "web/src/api/client.ts",
                38,
            ),
            ("server/api.rs::api", "api", "server/api.rs", 12),
        ] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: label.into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line,
                signature: Some(format!("fn {label}()")),
                language: Some("rust".into()),
            });
        }
        for (src, dst, relation, file, line) in [
            (
                "web/src/api/client.ts::arch",
                "endpoint:http:GET:/api/view/arch",
                Relation::CallsEndpoint,
                "web/src/api/client.ts",
                39,
            ),
            (
                "web/src/api/client.ts::arch",
                "endpoint:http:POST:/api/missing",
                Relation::CallsEndpoint,
                "web/src/api/client.ts",
                41,
            ),
            (
                "endpoint:http:GET:/api/view/arch",
                "server/api.rs::api",
                Relation::HandledBy,
                "server/api.rs",
                11,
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

        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let view: serde_json::Value = serde_json::from_str(&engine.contracts("").unwrap()).unwrap();
        assert_eq!(view["summary"]["total_endpoints"], 3);
        assert_eq!(view["summary"]["connected_count"], 1);
        assert_eq!(
            view["summary"]["dangling_client_count"], 1,
            "占位端点=契约漂移"
        );
        assert_eq!(view["summary"]["orphan_server_count"], 1);
        assert_eq!(view["truncated"], false);
        assert_eq!(view["endpoints"][0]["protocol"], "http");
        assert_eq!(view["parties"][0]["side"], "client");

        // 纯内存口径:options_json 就是 ContractOptions,与宿主解析无关。
        let filtered: serde_json::Value = serde_json::from_str(
            &engine
                .contracts("{\"protocols\":[\"mcp\"],\"scope\":\"server\"}")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(filtered["summary"]["total_endpoints"], 1);
        assert_eq!(filtered["endpoints"][0]["protocol"], "mcp");

        // 与直接调用核心投影逐字节一致:WASM 只做 JSON 适配,不加自己的口径。
        let direct = contracts_view(
            &engine.graph,
            &ContractOptions {
                protocols: vec![ContractProtocol::Mcp],
                scope: Some("server".into()),
                ..ContractOptions::default()
            },
        );
        assert_eq!(direct.endpoints[0].health, ContractHealth::OrphanServer);
        assert_eq!(
            engine
                .contracts("{\"protocols\":[\"mcp\"],\"scope\":\"server\"}")
                .unwrap(),
            serde_json::to_string(&direct).unwrap()
        );
    }

    #[test]
    fn engine_projects_data_model_purely_in_memory() {
        use karta_index::table_id;
        use karta_model::{Confidence, Edge, Node};
        use karta_view::DataViewMode;

        let mut graph = Graph::new();
        let mut add_table = |name: &str, file: &str, line: u32, signature: Option<&str>| {
            let id = table_id(name).expect("表 ID");
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.clone(),
                label: name.to_string(),
                kind: NodeKind::DbTable,
                file: file.into(),
                line,
                end_line: line,
                signature: signature.map(str::to_string),
                language: None,
            });
            id
        };
        let orders = add_table(
            "orders",
            "db/migrations/001_init.sql",
            3,
            Some("id: bigint PK"),
        );
        let users = add_table(
            "users",
            "db/migrations/001_init.sql",
            9,
            Some("id: bigint PK, email: text"),
        );
        let legacy = add_table(
            "legacy_events",
            "web/src/api/client.ts",
            20,
            Some("implicit_table"),
        );
        for (id, label, file, line) in [
            (
                "crates/orders/src/repo.rs::create",
                "create",
                "crates/orders/src/repo.rs",
                12,
            ),
            (
                "crates/billing/src/sync.rs::sync",
                "sync",
                "crates/billing/src/sync.rs",
                30,
            ),
            (
                "crates/reporting/src/report.rs::emit",
                "emit",
                "crates/reporting/src/report.rs",
                40,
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
                orders.as_str(),
                Relation::WritesTable,
                "crates/orders/src/repo.rs",
                13,
            ),
            (
                "crates/billing/src/sync.rs::sync",
                orders.as_str(),
                Relation::WritesTable,
                "crates/billing/src/sync.rs",
                31,
            ),
            (
                "crates/orders/src/repo.rs::create",
                legacy.as_str(),
                Relation::WritesTable,
                "crates/orders/src/repo.rs",
                14,
            ),
            (
                "crates/reporting/src/report.rs::emit",
                legacy.as_str(),
                Relation::WritesTable,
                "crates/reporting/src/report.rs",
                41,
            ),
            (
                orders.as_str(),
                users.as_str(),
                Relation::ForeignKey,
                "db/migrations/001_init.sql",
                5,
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

        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();
        let view: serde_json::Value =
            serde_json::from_str(&engine.data_model("").unwrap()).unwrap();
        assert_eq!(view["mode"], "ownership");
        assert_eq!(view["summary"]["total_tables"], 3);
        assert_eq!(view["summary"]["shared_write_count"], 2);
        assert_eq!(view["summary"]["implicit_count"], 1);
        assert_eq!(view["tables"][0]["id"], "table:orders");
        assert_eq!(view["tables"][1]["id"], "table:legacy_events");
        assert_eq!(view["tables"][1]["is_shared_write"], true);
        assert_eq!(view["truncated"], false);

        // 纯内存口径:options_json 就是 DataModelOptions,与宿主解析无关。
        let filtered: serde_json::Value = serde_json::from_str(
            &engine
                .data_model("{\"mode\":\"erd\",\"focus_table\":\"users\",\"erd_hops\":1}")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(filtered["mode"], "erd");
        assert_eq!(filtered["focus_table"], "table:users");
        assert_eq!(filtered["parties"].as_array().map(Vec::len), Some(0));
        assert_eq!(filtered["edges"].as_array().map(Vec::len), Some(1));

        // 与直接调用核心投影逐字节一致:WASM 只做 JSON 适配,不加自己的口径。
        let options = "{\"mode\":\"erd\",\"focus_table\":\"users\",\"erd_hops\":1}";
        let direct = data_model_view_with_context(
            &engine.graph,
            engine
                .graph
                .flow_index
                .as_ref()
                .map(|flow| &flow.effect_summary),
            None,
            &DataModelOptions {
                mode: DataViewMode::Erd,
                focus_table: Some("users".into()),
                erd_hops: 1,
                ..DataModelOptions::default()
            },
        );
        assert_eq!(direct.tables[0].id, "table:users");
        assert_eq!(
            engine.data_model(options).unwrap(),
            serde_json::to_string(&direct).unwrap()
        );
    }

    #[test]
    fn domains_take_host_parsed_spec_and_report_rule_states() {
        use karta_model::{Confidence, Edge, Node};

        let mut graph = Graph::new();
        for (id, file, line) in [
            ("a/src/lib.rs::run", "a/src/lib.rs", 3),
            ("b/src/lib.rs::call", "b/src/lib.rs", 7),
        ] {
            graph.add_node(Node::file(file));
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: id.rsplit("::").next().unwrap_or(id).into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line,
                signature: None,
                language: Some("rust".into()),
            });
        }
        graph.add_edge(Edge {
            scope: Default::default(),
            provenance: Default::default(),
            src: "a/src/lib.rs::run".into(),
            dst: "b/src/lib.rs::call".into(),
            relation: Relation::Calls,
            confidence: Confidence::Extracted,
            file: Some("a/src/lib.rs".into()),
            line: 4,
        });
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();

        // 宿主给的 ArchSpec:allowlist 下 a → b 没被允许,应判违规。
        let spec = r#"{"version":2,"mode":"allowlist","domains":[
            {"id":"a","label":"A","include_globs":["a/**"],"exclude_globs":[]},
            {"id":"b","label":"B","include_globs":["b/**"],"exclude_globs":[]}
        ],"forbid":[]}"#;
        let view: serde_json::Value =
            serde_json::from_str(&engine.domains(spec, "").unwrap()).unwrap();
        assert_eq!(view["reflexion"]["summary"]["divergent_count"], 1);
        assert_eq!(view["reflexion"]["edges"][0]["state"], "divergent");
        assert_eq!(
            view["reflexion"]["modules"].as_array().map(Vec::len),
            Some(2)
        );

        // 大写关系名先归一化再判定(宿主与前端粘贴的 TOML 都可能带大小写)。
        let allowed = r#"{"version":2,"mode":"allowlist","domains":[
            {"id":"a","label":"A","include_globs":["a/**"],"exclude_globs":[],"allowed_dependencies":[{"target":"b","relations":["CALLS"]}]},
            {"id":"b","label":"B","include_globs":["b/**"],"exclude_globs":[]}
        ],"forbid":[]}"#;
        let parsed = parse_arch_spec(allowed).unwrap();
        assert_eq!(parsed.allow[0].relations, vec!["calls".to_string()]);
        let view: serde_json::Value =
            serde_json::from_str(&engine.domains(allowed, "").unwrap()).unwrap();
        assert_eq!(view["reflexion"]["summary"]["divergent_count"], 0);

        // 结构错误的配置在入口就被拒(未声明模块的规则),不会带病算出一张图。
        let broken = allowed.replace("\"target\":\"b\"", "\"target\":\"missing\"");
        let error = parse_arch_spec(&broken).expect_err("未声明模块必须报错");
        assert!(error.contains("missing"), "{error}");

        // 非法 spec JSON 也是错误,不静默当成空规则。
        assert!(parse_arch_spec("{").is_err());
    }

    #[test]
    fn arch_draft_uses_shared_defaults_and_returns_bridge_shape() {
        use karta_model::{Node, NodeKind};

        let mut graph = Graph::new();
        for (path, id, name) in [
            ("a/src/lib.rs", "a/src/lib.rs::run", "run"),
            ("a/tests/it.rs", "a/tests/it.rs::checks", "checks"),
        ] {
            graph.add_node(Node::file_with_meta(path, 12, Some("rust")));
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: name.into(),
                kind: NodeKind::Function,
                file: path.into(),
                line: 1,
                end_line: 2,
                signature: None,
                language: Some("rust".into()),
            });
        }
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();

        let defaults = ArchInitOptions::default();
        assert!(defaults.hide_tests, "三端草案默认隐藏测试");
        let draft = arch_init_draft(&graph, &defaults);
        let empty: serde_json::Value =
            serde_json::from_str(&engine.arch_draft("").unwrap()).unwrap();
        assert_eq!(empty["content"], draft);
        assert_eq!(empty["format"], "toml");
        assert!(
            empty["modules"]
                .as_u64()
                .is_some_and(|modules| modules >= 1)
        );
        assert!(
            serde_json::from_str::<ArchInitOptions>(r#"{"max_modules":7}"#)
                .unwrap()
                .hide_tests,
            "局部 JSON 缺省字段仍取 ArchInitOptions::default()"
        );
        let explicit_defaults: serde_json::Value =
            serde_json::from_str(&engine.arch_draft(r#"{"hide_tests":true}"#).unwrap()).unwrap();
        assert_eq!(explicit_defaults["content"], draft);

        let with_tests = arch_init_draft(
            &graph,
            &ArchInitOptions {
                hide_tests: false,
                ..ArchInitOptions::default()
            },
        );
        assert_ne!(with_tests, draft, "hide_tests=false 必须真的纳入测试文件");
        assert!(!draft.contains("a/tests/it.rs"));
    }

    #[test]
    fn export_diagram_renders_every_wired_view() {
        use karta_model::{Confidence, Edge, Node};

        // 最小图:一个文件 + 发布方/消费方 + 一条事件通道,足够验证导出链路。
        let mut graph = Graph::new();
        graph.add_node(Node::file("src/lib.rs"));
        for (id, file, line) in [
            ("src/lib.rs::send", "src/lib.rs", 4),
            ("src/lib.rs::handle", "src/lib.rs", 9),
        ] {
            graph.add_node(Node {
                doc: None,
                deprecated: false,
                id: id.into(),
                label: id.rsplit("::").next().unwrap_or(id).into(),
                kind: NodeKind::Function,
                file: file.into(),
                line,
                end_line: line,
                signature: None,
                language: Some("rust".into()),
            });
        }
        graph.add_node(Node {
            doc: None,
            deprecated: false,
            id: "event:kafka:order.created".into(),
            label: "kafka:order.created".into(),
            kind: NodeKind::EventChannel,
            file: "docs/asyncapi.json".into(),
            line: 3,
            end_line: 3,
            signature: None,
            language: None,
        });
        for (src, dst, relation, line) in [
            (
                "src/lib.rs::send",
                "event:kafka:order.created",
                Relation::PublishesEvent,
                6,
            ),
            (
                "event:kafka:order.created",
                "src/lib.rs::handle",
                Relation::SubscribesEvent,
                10,
            ),
        ] {
            graph.add_edge(Edge {
                scope: Default::default(),
                provenance: Default::default(),
                src: src.into(),
                dst: dst.into(),
                relation,
                confidence: Confidence::Extracted,
                file: Some("src/lib.rs".into()),
                line,
            });
        }
        let file = GraphFile::from_graph(&graph, "");
        let engine = VizEngine::new(&serde_json::to_string(&file).unwrap(), None).unwrap();

        let events = engine
            .export_diagram("{\"view\":\"events\",\"format\":\"mermaid\"}")
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&events).unwrap();
        assert_eq!(parsed["format"], "mermaid");
        assert_eq!(parsed["view"], "events");
        assert!(
            parsed["content"]
                .as_str()
                .unwrap_or_default()
                .starts_with("%% karta export"),
            "{}",
            parsed["content"]
        );

        let d2 = engine
            .export_diagram("{\"view\":\"events\",\"format\":\"d2\",\"max_nodes\":1}")
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&d2).unwrap();
        assert_eq!(parsed["node_count"], 1);
        assert_eq!(parsed["truncated"], true);

        // 反射导出需要宿主解析好的 TOML:导出器明确报错,不返回空图。
        let (view, request, options) =
            parse_export_args("{\"view\":\"reflexion\",\"format\":\"mermaid\"}").unwrap();
        let error = export_view(
            &engine.graph,
            &engine.graph_file,
            view,
            &request,
            &options,
            None,
        )
        .unwrap_err();
        assert!(error.contains("arch.toml"), "{error}");
        // 未知视图/格式同样是错误,不是默认值。
        assert!(
            parse_export_args("{\"view\":\"nope\"}")
                .unwrap_err()
                .contains("未知视图")
        );
        assert!(
            parse_export_args("{\"view\":\"events\",\"format\":\"svg\"}")
                .unwrap_err()
                .contains("format 只支持")
        );
    }
}
