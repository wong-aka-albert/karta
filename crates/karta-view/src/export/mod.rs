//! 确定性工程图导出门面:Mermaid / D2 / LikeC4 分派。
//!
//! 公共模型在 `model`、视图映射与清洗工具在 `common`;本文件只声明子模块、
//! 转出公共 API 并做格式分派，避免渲染子模块反向依赖 `mod.rs` 形成环。

mod common;
mod d2;
mod likec4;
mod mermaid;
mod model;

#[cfg(test)]
mod tests;

pub use model::*;

use karta_model::filter::FilterOptions;

use common::{
    from_architecture, from_butterfly, from_contracts, from_data_model, from_domain, from_dsm,
    from_events, from_flow, from_path, from_reflexion, from_treemap,
};

/// 便捷入口:图 + 视图参数 → 导出文档(三种宿主共用,避免各写一份视图选项)。
///
/// `spec` 只在 `view == Reflexion` 时使用(TOML 解析留在宿主层的 `fs` 特性里);
/// 缺规则文件时返回明确错误,不返回空图。
pub fn export_view(
    graph: &karta_model::graph::Graph,
    graph_file: &karta_index::store::GraphFile,
    view: ExportView,
    request: &ExportRequest,
    options: &ExportViewOptions,
    spec: Option<&crate::governance::ArchSpec>,
) -> Result<ExportDocument, String> {
    use crate::arch::{
        ArchOptions, DsmOptions, TreemapOptions, architecture_view, dsm_view, treemap_view,
    };
    use crate::boundaries::{
        ContractOptions, DataModelOptions, EventsOptions, contracts_view, data_model_view,
        events_view,
    };
    use crate::domain::{DataViewMode, DomainOptions, domain_model_view};
    use crate::flow::{ButterflyOptions, butterfly_view};
    use crate::governance::{ReflexionOptions, reflexion_view};
    use karta_analysis::flow::{FlowOptions, entry_flow_view};
    let filters = FilterOptions::default();
    let document = match view {
        ExportView::Architecture => {
            let view = architecture_view(
                graph,
                &ArchOptions {
                    filters,
                    expanded_containers: options.expand.clone(),
                    reduce: options.reduce,
                    ..ArchOptions::default()
                },
            );
            export(ViewSnapshot::Architecture(&view), request)
        }
        ExportView::Flow => {
            let view = entry_flow_view(
                graph,
                options.focus.as_ref(),
                &FlowOptions {
                    filters,
                    max_depth: options.depth,
                    ..FlowOptions::default()
                },
            );
            export(ViewSnapshot::Flow(&view), request)
        }
        ExportView::Domain => {
            let view = domain_model_view(
                graph,
                &DomainOptions {
                    filters,
                    scope: options.scope.clone(),
                    ..DomainOptions::default()
                },
            );
            export(ViewSnapshot::Domain(&view), request)
        }
        ExportView::Butterfly => {
            let view = butterfly_view(
                graph,
                options.focus.as_ref(),
                &ButterflyOptions {
                    filters,
                    hops_in: options.hops_in,
                    hops_out: options.hops_out,
                    ..ButterflyOptions::default()
                },
            );
            export(ViewSnapshot::Butterfly(&view), request)
        }
        ExportView::Path => {
            let from = options.focus.as_ref().ok_or("path 导出需要 focus(起点)")?;
            let to = options.to.as_ref().ok_or("path 导出需要 to(终点)")?;
            let view = karta_analysis::query::trace_paths(
                graph,
                from,
                to,
                &[karta_model::graph::Relation::Calls],
                &karta_analysis::query::QueryOptions {
                    depth: options.depth,
                    ..karta_analysis::query::QueryOptions::default()
                },
            );
            export(ViewSnapshot::Path(&view), request)
        }
        ExportView::Dsm => {
            let view = dsm_view(graph, &DsmOptions::default());
            export(ViewSnapshot::Dsm(&view), request)
        }
        ExportView::Treemap => {
            let view = treemap_view(graph, graph_file, &TreemapOptions::default());
            export(ViewSnapshot::Treemap(&view), request)
        }
        ExportView::Contracts => {
            let view = contracts_view(graph, &ContractOptions::default());
            export(ViewSnapshot::Contracts(&view), request)
        }
        ExportView::DataModel => {
            let mode = match options.mode.as_deref() {
                None | Some("") | Some("ownership") => DataViewMode::Ownership,
                Some("erd") => DataViewMode::Erd,
                Some(other) => {
                    return Err(format!("未知数据模型模式 `{other}`;支持 ownership / erd"));
                }
            };
            let view = data_model_view(
                graph,
                &DataModelOptions {
                    filters,
                    mode,
                    scope: options.scope.clone(),
                    ..DataModelOptions::default()
                },
            );
            export(ViewSnapshot::DataModel(&view), request)
        }
        ExportView::Reflexion => {
            let spec =
                spec.ok_or("逻辑反射导出需要 karta.arch.toml(用 --spec 指定或先 arch init)")?;
            let view = reflexion_view(
                graph,
                spec,
                &ReflexionOptions {
                    scope: options.scope.clone(),
                    ..ReflexionOptions::default()
                },
            );
            export(ViewSnapshot::Reflexion(&view), request)
        }
        ExportView::Events => {
            // 用 `EventsOptions` 自己的默认降噪(hide_tests:true):Web 视图与导出同一口径,
            // 不能拿 `FilterOptions::default()` 把测试文件重新放回来。
            let view = events_view(
                graph,
                &EventsOptions {
                    scope: options.scope.clone(),
                    topic_prefix: options.topic_prefix.clone(),
                    ..EventsOptions::default()
                },
            );
            export(ViewSnapshot::Events(&view), request)
        }
    };
    Ok(document)
}

/// 导出:视图快照 → DSL 文本。
pub fn export(view: ViewSnapshot<'_>, request: &ExportRequest) -> ExportDocument {
    let mut diagram = match view {
        ViewSnapshot::Architecture(view) => from_architecture(view),
        ViewSnapshot::Flow(view) => from_flow(view),
        ViewSnapshot::Domain(view) => from_domain(view),
        ViewSnapshot::Butterfly(view) => from_butterfly(view),
        ViewSnapshot::Path(view) => from_path(view),
        ViewSnapshot::Dsm(view) => from_dsm(view),
        ViewSnapshot::Treemap(view) => from_treemap(view),
        ViewSnapshot::Contracts(view) => from_contracts(view),
        ViewSnapshot::DataModel(view) => from_data_model(view),
        ViewSnapshot::Reflexion(view) => from_reflexion(view),
        ViewSnapshot::Events(view) => from_events(view),
    };
    if let Some(title) = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        diagram.title = title.to_string();
    }
    diagram.enforce_budget(request.clamped_nodes(), request.clamped_edges());
    let view = view.view();
    let content = match request.format {
        ExportFormat::Mermaid => mermaid::render(&diagram, view, request.format),
        ExportFormat::D2 => d2::render(&diagram, view, request.format),
        ExportFormat::Likec4 => likec4::render(&diagram, view, request.format),
    };
    ExportDocument {
        content,
        format: request.format,
        view,
        truncated: diagram.truncated,
        node_count: diagram.nodes.len(),
        edge_count: diagram.edges.len().max(diagram.messages.len()),
        hints: diagram.hints,
    }
}
