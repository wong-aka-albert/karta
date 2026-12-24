//! 物理/逻辑架构、DSM、Treemap 与调用关系视图。

use karta_analysis::{QueryOptions, trace_paths};
use karta_model::Relation;
use karta_model::filter::FilterOptions;
use karta_view::{
    ArchOptions, ButterflyOptions, ContributingOptions, DsmGranularity, DsmOptions, DsmSequencing,
    HierarchyTreeMode, TreemapMode, TreemapOptions, architecture_view_with_spec, butterfly_view,
    contributing_view_with_spec, dsm_view, treemap_view_with_spec,
};

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot};

use super::params::{Query, filters, non_empty};

impl Bridge {
    pub(super) fn get_view_arch(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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
        let tree_mode = tree_mode(query)?;
        let spec = if tree_mode == HierarchyTreeMode::LogicalDomain {
            self.current_spec()?
        } else {
            None
        };
        let view = architecture_view_with_spec(
            &snapshot.graph,
            spec.as_ref(),
            &ArchOptions {
                filters: filters(query, FilterOptions::default())?,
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

    pub(super) fn get_view_contributing(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        let src = query.required("src")?;
        let dst = query.required("dst")?;
        let tree_mode = tree_mode(query)?;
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
                filters: filters(query, FilterOptions::default())?,
                scope: non_empty(query, "scope"),
                tree_mode,
                edge_ids: edge_ids(query)?,
                limit: query.usize("limit", 100)?.clamp(1, 500),
            },
        );
        Ok(ApiResponse::json(200, view))
    }

    pub(super) fn get_view_butterfly(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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
                filters: filters(query, defaults)?,
                hops_in: query.usize("hops_in", 1)?.min(3),
                hops_out: query.usize("hops_out", 1)?.min(3),
                limit: query.usize("limit", 50)?.clamp(1, 500),
                type_model_only: query.flag("type_only"),
                ..ButterflyOptions::default()
            },
        );
        Ok(ApiResponse::json(200, view))
    }

    pub(super) fn get_view_path(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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

    pub(super) fn get_view_dsm(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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
                filters: filters(query, FilterOptions::default())?,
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

    pub(super) fn get_view_treemap(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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
                filters: filters(query, FilterOptions::default())?,
                mode,
                ..TreemapOptions::default()
            },
        );
        Ok(ApiResponse::json(200, view))
    }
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
