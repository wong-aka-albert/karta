//! 全部视图的统一导出入口。

use karta_view::{ExportFormat, ExportRequest, ExportView, ExportViewOptions, export_view};

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot};

use super::params::{Query, non_empty};

impl Bridge {
    pub(super) fn get_export(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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
            focus: non_empty(query, "focus"),
            to: non_empty(query, "to"),
            scope: non_empty(query, "scope"),
            mode: non_empty(query, "mode"),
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
            topic_prefix: non_empty(query, "topic_prefix"),
            depth: query.usize("depth", 4)?,
            hops_in: query.usize("hops_in", 2)?,
            hops_out: query.usize("hops_out", 2)?,
        };
        let spec = if view == ExportView::Reflexion {
            self.current_spec()?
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
}
