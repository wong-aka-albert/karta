//! 业务流命令: `karta flow` 与 `karta index --flow-snapshots` 的宿主装配。
//!
//! 本文件包含:
//! - [`FlowMode`] —CLI 输出形态(`decision_tree` / `outcome_matrix` / `side_effects` / `full_json`);
//! - [`run`] —解析入口、按需构建 ICFG 或降级,按形态打到 stdout;
//! - [`write_snapshots`] —索引后对所有 HTTP/RPC/MCP 端点与事件通道预构视图,原子写
//!   `flow-snapshots.json`(与图文件同目录);
//! - 私有格式化辅助与原子写(只在本 crate 打印/写盘)。
//!
//! 边界:本文件不做图算法,也不实现 CFG 降级;决策树与终态投影都调 `karta_view`,
//! 源码读取走 [`karta_viz_server::WorkspaceSourceReader`](路径逃逸/超限文件都被拒绝)。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use karta_analysis::flow::FlowOptions;
use karta_analysis::{
    AnalysisMode, CfgExtractorRegistry, IcfgBuildOptions, LazyCfgCache, build_business_icfg,
    resolve_target,
};
use karta_index::{GraphFile, IndexManifest, display_path};
use karta_model::{Graph, NodeKind};
use karta_view::{
    BusinessFlowView, FlowSnapshotBundle, business_flow_view, business_flow_view_from_icfg,
    decision_tree_text, is_business_entry_kind,
};
use karta_viz_server::{FLOW_SNAPSHOT_FILE, WorkspaceSourceReader, flow_source_stale_warning};

/// 一次 `--flow-snapshots` 最多覆盖多少入口,避免极端仓把索引后处理拖成分钟级。
const MAX_SNAPSHOT_ENTRIES: usize = 512;

/// `karta flow --mode` 的输出形态;token 与 MCP `entry_flow.mode` 保持一致。
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(crate) enum FlowMode {
    /// 缩进决策树 + 终态矩阵(默认)。
    #[value(name = "decision_tree")]
    DecisionTree,
    /// 只打终态矩阵。
    #[value(name = "outcome_matrix")]
    OutcomeMatrix,
    /// 只打副作用切片。
    #[value(name = "side_effects")]
    SideEffects,
    /// 完整 `BusinessFlowView` JSON。
    #[value(name = "full_json")]
    FullJson,
}

/// `karta flow`:无 entry 时列候选,有 entry 时展开业务流。
pub(crate) fn run(
    graph_path: &Path,
    entry: Option<&str>,
    mode: FlowMode,
    max_depth: usize,
    include_callers: bool,
    root_override: Option<PathBuf>,
    registry: &CfgExtractorRegistry,
) -> Result<(), Box<dyn std::error::Error>> {
    let file = GraphFile::load(graph_path)?;
    let root = match root_override {
        Some(root) => root,
        None if !file.root.is_empty() => PathBuf::from(&file.root),
        None => infer_root(graph_path),
    };
    let graph = file.to_graph()?;
    let manifest = IndexManifest::load(&graph_path.with_file_name("manifest.json")).ok();
    let options = FlowOptions {
        max_depth: max_depth.clamp(1, 8),
        include_callers,
        ..FlowOptions::default()
    };
    let reader = WorkspaceSourceReader::with_defaults(&root);
    let cache = LazyCfgCache::default();

    let Some(token) = entry else {
        let view = business_flow_view(&graph, None, &options);
        print_candidates(&view);
        return Ok(());
    };

    let id = resolve_target(&graph, token)?;
    let Some(node) = graph.node(&id) else {
        return Err(format!("入口不存在: {token}").into());
    };
    if !is_business_entry_kind(node.kind) {
        return Err("入口必须是 HTTP/RPC/MCP 端点、事件通道或函数/方法".into());
    }
    let expanded = BTreeSet::new();
    let mut view = if registry.is_empty() {
        business_flow_view(&graph, Some(&id), &options)
    } else {
        let icfg = build_business_icfg(
            &graph,
            &id,
            &IcfgBuildOptions {
                flow: options.clone(),
                expanded_fn_ids: expanded,
            },
            registry,
            &reader,
            &cache,
        );
        business_flow_view_from_icfg(&graph, &id, &options, icfg, AnalysisMode::FullIcfg)
    };
    view.source_stale_warning = manifest
        .as_ref()
        .and_then(|manifest| flow_source_stale_warning(manifest, &reader, &view));
    if let Some(warning) = &view.source_stale_warning {
        eprintln!("warning: {warning}");
    }
    print_view(&view, mode)?;
    Ok(())
}

/// 索引后处理:为每个端点/事件通道预构业务流视图并原子写快照包。
pub(crate) fn write_snapshots(
    graph: &Graph,
    root: &Path,
    graph_path: &Path,
    registry: &CfgExtractorRegistry,
    options: &FlowOptions,
) -> Result<usize, Box<dyn std::error::Error>> {
    let reader = WorkspaceSourceReader::with_defaults(root);
    let cache = LazyCfgCache::default();
    let mut targets: Vec<&str> = graph
        .nodes()
        .filter(|node| matches!(node.kind, NodeKind::ApiEndpoint | NodeKind::EventChannel))
        .map(|node| node.id.as_str())
        .collect();
    targets.sort_unstable();
    let total = targets.len();
    let mut bundle = FlowSnapshotBundle::default();
    for id in targets.into_iter().take(MAX_SNAPSHOT_ENTRIES) {
        let view = if registry.is_empty() {
            business_flow_view(graph, Some(&id.to_string()), options)
        } else {
            let icfg = build_business_icfg(
                graph,
                id,
                &IcfgBuildOptions {
                    flow: options.clone(),
                    expanded_fn_ids: BTreeSet::new(),
                },
                registry,
                &reader,
                &cache,
            );
            business_flow_view_from_icfg(
                graph,
                &id.to_string(),
                options,
                icfg,
                AnalysisMode::FullIcfg,
            )
        };
        bundle.views.insert(id.to_string(), view);
    }
    let path = graph_path.with_file_name(FLOW_SNAPSHOT_FILE);
    write_snapshot_atomic(&path, &bundle)?;
    if total > MAX_SNAPSHOT_ENTRIES {
        eprintln!(
            "warning: 端点/事件通道共 {} 个,只预构前 {} 个;其余入口仍可运行时展开",
            total, MAX_SNAPSHOT_ENTRIES
        );
    }
    println!(
        "预构业务流快照: {} 个入口 -> {}",
        bundle.views.len(),
        display_path(&path)
    );
    Ok(bundle.views.len())
}

/// 无 entry:列出按 `EntryKind` 置顶的候选(API/事件在前,函数入口在后)。
fn print_candidates(view: &BusinessFlowView) {
    if view.candidates.is_empty() {
        println!("(没有发现业务入口;可显式传函数/方法 ID 试试)");
        return;
    }
    println!("业务入口候选 ({}):", view.candidates.len());
    for candidate in &view.candidates {
        println!(
            "  {:<16} {:<32} {}:{}  {}",
            entry_kind_token(candidate.entry_kind),
            candidate.label,
            candidate.file,
            candidate.line,
            candidate.id
        );
    }
    println!("(把候选 ID 作为 entry 传入以展开业务流;`--mode` 选择输出形态)");
}

fn entry_kind_token(kind: karta_model::EntryKind) -> String {
    // 复用 core 的 serde snake_case token,避免 CLI 重抄枚举映射。
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn analysis_mode_token(mode: AnalysisMode) -> String {
    serde_json::to_value(mode)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn print_view(view: &BusinessFlowView, mode: FlowMode) -> Result<(), Box<dyn std::error::Error>> {
    match mode {
        FlowMode::DecisionTree => {
            print_header(view);
            let tree = decision_tree_text(view);
            if tree.trim().is_empty() {
                println!("(没有可投影的分支)");
            } else {
                print!("{tree}");
            }
            print_outcomes(view);
            print_notes(view);
        }
        FlowMode::OutcomeMatrix => {
            print_header(view);
            print_outcomes(view);
            print_notes(view);
        }
        FlowMode::SideEffects => {
            print_header(view);
            print_side_effects(view);
            print_notes(view);
        }
        FlowMode::FullJson => {
            println!("{}", serde_json::to_string_pretty(view)?);
        }
    }
    Ok(())
}

fn print_header(view: &BusinessFlowView) {
    let entry = view
        .entry
        .as_ref()
        .map(|entry| format!("{} ({})", entry.label, entry.id))
        .unwrap_or_else(|| "(无入口)".into());
    println!("入口: {entry}");
    println!("分析口径: {}", analysis_mode_token(view.analysis_mode));
    if view.truncated {
        println!(
            "已截断: {}",
            view.truncate_reason.as_deref().unwrap_or("预算上限")
        );
    }
}

fn print_outcomes(view: &BusinessFlowView) {
    if view.outcomes.is_empty() {
        println!("\n终态矩阵: (无可达终态)");
        return;
    }
    println!("\n终态矩阵 ({}):", view.outcomes.len());
    for outcome in &view.outcomes {
        let guards: Vec<String> = outcome
            .guards
            .iter()
            .map(|clause| clause.join(" && "))
            .filter(|clause| !clause.is_empty())
            .collect();
        let mut line = format!(
            "  {} {}{}",
            outcome.http_status,
            outcome.outcome_label,
            if outcome.is_early_exit {
                " [early_exit]"
            } else {
                ""
            }
        );
        if !guards.is_empty() {
            line.push_str(&format!("  when {}", guards.join(" | ")));
        }
        if !outcome.reads.is_empty() {
            line.push_str(&format!("  reads={}", outcome.reads.join(",")));
        }
        if !outcome.writes.is_empty() {
            line.push_str(&format!("  writes={}", outcome.writes.join(",")));
        }
        if !outcome.effects.is_empty() {
            let effects: Vec<String> = outcome
                .effects
                .iter()
                .map(|effect| effect.signature())
                .collect();
            line.push_str(&format!("  effects={}", effects.join(",")));
        }
        println!("{line}");
    }
}

fn print_side_effects(view: &BusinessFlowView) {
    let nodes: Vec<&karta_analysis::IcfgNode> = view
        .side_effect_slice
        .nodes
        .iter()
        .filter(|node| !node.effects.is_empty())
        .collect();
    if nodes.is_empty() {
        println!("\n副作用切片: (没有可投影的读写)");
        return;
    }
    println!("\n副作用切片 ({}):", nodes.len());
    for node in nodes {
        let effects: Vec<String> = node
            .effects
            .iter()
            .map(|effect| effect.signature())
            .collect();
        println!(
            "  {}:{}  {}  [{}]",
            node.file,
            node.line,
            node.label,
            effects.join(", ")
        );
    }
}

fn print_notes(view: &BusinessFlowView) {
    if let Some(hint) = &view.upgrade_hint {
        println!("\n提示: {hint}");
    }
    if let Some(warning) = &view.source_stale_warning {
        println!("\n过期提示: {warning}");
    }
}

/// 从图文件路径推断源码根:认 `<root>/.karta/graph.json`,否则用父目录。
fn infer_root(graph_path: &Path) -> PathBuf {
    let Some(parent) = graph_path.parent() else {
        return PathBuf::from(".");
    };
    if parent.file_name().is_some_and(|name| name == ".karta") {
        return parent
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
    }
    if parent.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        parent.to_path_buf()
    }
}

/// 原子写快照包:先写临时文件并 `sync_all`,再替换目标(失败保留原文件)。
fn write_snapshot_atomic(
    path: &Path,
    bundle: &FlowSnapshotBundle,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(bundle)?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&json)?;
        file.sync_all()?;
    }
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}
