//! 接口契约、数据模型与事件入口。

use karta_view::{
    ContractGroupBy, ContractHealth, ContractOptions, ContractProtocol, ContractSignalFilter,
    DEFAULT_CONTRACT_LIMIT, DEFAULT_DATA_LIMIT, DEFAULT_ERD_HOPS, DataModelOptions, DataViewMode,
    EventBroker, EventChannelHealth, EventsOptions, contracts_view_with_context,
    data_model_view_with_context, events_view,
};

use crate::bridge::{ApiError, ApiResponse, Bridge, VizSnapshot};

use super::params::{Query, filters};

impl Bridge {
    pub(super) fn get_view_contracts(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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
                filters: filters(query, defaults.filters)?,
                protocols: protocols(query)?,
                health: health(query)?,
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

    pub(super) fn get_view_data(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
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
                filters: filters(query, defaults.filters)?,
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

    pub(super) fn get_view_events(
        &self,
        snapshot: &VizSnapshot,
        query: &Query,
    ) -> Result<ApiResponse, ApiError> {
        let defaults = EventsOptions::default();
        let view = events_view(
            &snapshot.graph,
            &EventsOptions {
                filters: filters(query, defaults.filters)?,
                brokers: event_brokers(query)?,
                health: event_health(query)?,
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
