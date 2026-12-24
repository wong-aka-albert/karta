//! 领域模型、领域治理与物理—逻辑对齐视图。

use karta_model::filter::FilterOptions;
use karta_view::{
    DomainEngineOptions, DomainGovernanceView, DomainOptions, IncrementalDomainCache,
    domain_alignment_view_scoped, domain_model_view_with_spec,
};

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot};

use super::params::{Query, filters, non_empty};

impl Bridge {
    pub(super) fn get_view_domain(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        let defaults = FilterOptions {
            hide_tests: true,
            ..FilterOptions::default()
        };
        let spec = self.current_spec()?;
        let view = domain_model_view_with_spec(
            &snapshot.graph,
            spec.as_ref(),
            &DomainOptions {
                filters: filters(query, defaults)?,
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

    pub(super) fn get_view_domains(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        let options = domain_options(query)?;
        let view = self.cached_domain_view(snapshot, &options)?;
        Ok(ApiResponse::json(200, view))
    }

    pub(super) fn get_view_alignment(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        let options = domain_options(query)?;
        let view = self.cached_domain_view(snapshot, &options)?;
        let scope = non_empty(query, "scope");
        Ok(ApiResponse::json(
            200,
            domain_alignment_view_scoped(&view, scope.as_deref()),
        ))
    }

    /// 复用领域引擎增量缓存：同一图代、spec 与参数直接返回缓存投影；
    /// 下钻只改变 `scope`，不再重复三通道亲和 + PPR + 投影。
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
