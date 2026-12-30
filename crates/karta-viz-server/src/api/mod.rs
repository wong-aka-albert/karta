//! HTTP 路由门面；业务逻辑按领域收于子模块。

mod arch_spec;
mod domains;
mod export;
mod flow;
mod overlay;
mod params;
mod system;
mod views_arch;
mod views_boundaries;

#[cfg(test)]
mod tests;

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot};

use self::params::Query;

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
            let mut response = match self.api(&snapshot, method, target, body, if_match) {
                Ok(response) => response,
                Err(error) => error.response(),
            };
            // 同代响应头：前端据此按代失效三投影缓存与展开态，绝不依赖客户端对象引用变化。
            response.generation = Some(snapshot.generation);
            return response;
        }
        if method != "GET" {
            return ApiError::new(405, "静态资源只支持 GET").response();
        }
        match self.static_resource(target) {
            Ok(response) => response,
            Err(error) => error.response(),
        }
    }

    // 直转分支始终保持单行，静态契约提取按完整 RHS 绑定具名 handler。
    #[rustfmt::skip]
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
            ("GET", "/api/status") => self.get_status(snapshot),
            ("GET", "/api/search") => self.get_search(snapshot, &query),
            ("GET", "/api/symbol-tree") => self.get_symbol_tree(snapshot, &query),
            ("GET", "/api/view/arch") => self.get_view_arch(snapshot, &query),
            ("GET", "/api/view/flow") => self.get_view_flow(snapshot, &query),
            ("POST", "/api/view/flow/batch-snapshots") => self.post_view_flow_batch_snapshots(snapshot, body),
            ("GET", "/api/view/domain") => self.get_view_domain(snapshot, &query),
            ("GET", "/api/view/contracts") => self.get_view_contracts(snapshot, &query),
            ("GET", "/api/view/data") => self.get_view_data(snapshot, &query),
            ("GET", "/api/view/contributing") => self.get_view_contributing(snapshot, &query),
            ("GET", "/api/view/butterfly") => self.get_view_butterfly(snapshot, &query),
            ("GET", "/api/view/path") => self.get_view_path(snapshot, &query),
            ("GET", "/api/view/dsm") => self.get_view_dsm(snapshot, &query),
            ("GET", "/api/view/treemap") => self.get_view_treemap(snapshot, &query),
            ("GET", "/api/view/domains") => self.get_view_domains(snapshot, &query),
            ("GET", "/api/view/alignment") => self.get_view_alignment(snapshot, &query),
            ("GET", "/api/arch/spec") => self.get_arch_spec(),
            ("POST", "/api/arch/spec/preview-diff") => self.post_arch_spec_preview_diff(body),
            ("PUT", "/api/arch/spec") => self.put_arch_spec(body, if_match),
            ("GET", "/api/view/events") => self.get_view_events(snapshot, &query),
            ("GET", "/api/export") => self.get_export(snapshot, &query),
            ("GET", "/api/overlay/audit") => self.get_overlay_audit(snapshot),
            ("POST", "/api/overlay/impact") => self.post_overlay_impact(snapshot, body),
            ("GET", "/api/git-diff") => self.get_git_diff(&query),
            ("GET", "/api/arch/draft") => self.get_arch_draft(snapshot, &query),
            ("GET", "/api/source") => self.get_source(snapshot, &query),
            _ => Err(ApiError::new(404, "未知 API 或方法")),
        }
    }
}
