//! 视图、治理与导出类 MCP 工具实现(9 个)。
//!
//! 本文件包含(按工具名):
//! - [`architecture`] —模块/分层拓扑与两模块间精确引用证据;
//! - [`entry_flow`] —业务入口请求生命周期(四形态:决策树/终态矩阵/副作用切片/完整 JSON),
//!   低 Token 格式化辅助为 [`FlowMode`]、[`outcome_matrix`]、[`side_effect_rows`];
//! - [`domain_model`] —预算化领域类型视图;
//! - [`query_contracts`] —接口契约与两端联通/漂移;
//! - [`query_tables`] —数据表读写所有权与外键;
//! - [`query_domain_files`] —共享领域事实源的文件清单与角色摘要;
//! - [`query_architecture_check`] —架构聚类与规则反射违规;
//! - [`query_events`] —事件主题发布/订阅健康度;
//! - [`export_diagram`] —Mermaid/D2/LikeC4 导出。
//!
//! 私有装配辅助(都只读图内字段):
//! - 契约: `MAX_CONTRACT_PARTIES_PER_SIDE`、`push_contract_party`、`contract_protocols`、
//!   `contract_health`;
//! - 数据表: `MAX_TABLE_PARTIES`、`MAX_TABLE_FOREIGN_KEYS`、`parties_by_id`、`table_parties`、
//!   `table_foreign_keys`;
//! - 事件: `event_brokers`、`event_health`。
//!
//! 入口契约与分发臂留在 `tools.rs`;本文件不直接读磁盘源码,也不实现图算法
//! (视图投影一律走 `karta_view::*_view`;业务流 ICFG 的按需源码读取由
//! [`crate::service::GraphService`] 的受控读取器完成)。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use karta_analysis::flow::{FlowLaneGranularity, FlowOptions};
use karta_index::GraphFile;
use karta_model::Relation;
use karta_model::filter::FilterOptions;
use karta_view::{
    ArchOptions, BusinessFlowView, ClusterOptions, ContractHealth, ContractOptions,
    ContractPartyNode, ContractProtocol, ContractSide, ContributingOptions, DataModelEdge,
    DataModelOptions, DataModelView, DataPartyNode, DataTableNode, DataViewMode,
    DomainEngineOptions, DomainOptions, EventBroker, EventChannelHealth, EventSide, EventsOptions,
    ExportFormat, ExportRequest, ExportView, ExportViewOptions, HierarchyTreeMode,
    ProposedCheckRequest, ProposedVerdict, ReflexionOptions, ReflexionState,
    architecture_view_with_spec, business_flow_view, check_proposed_dependency, cluster_view,
    compute_domains_with_spec, contracts_view, contributing_view_with_spec, data_model_view,
    decision_tree_text, domain_model_view, events_view, export_view, find_arch_spec,
    is_business_entry_kind, load_arch_spec, reflexion_view,
};
use serde_json::{Value, json};

use super::{
    QueryContext, ToolError, add_notes, argument_tokens, graph, hints, json_enveloped,
    optional_text, optional_usize, required_str, resolve, stale_hints, strict_text_argument,
};

pub(super) fn architecture(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let src = args
        .get("src")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let dst = args
        .get("dst")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let limit = optional_usize(args, "limit", 50).clamp(1, 200);
    let graph = graph(qctx)?;
    let tree_mode = match args
        .get("tree_mode")
        .and_then(Value::as_str)
        .unwrap_or("physical")
    {
        "physical" => HierarchyTreeMode::Physical,
        "logical_domain" => HierarchyTreeMode::LogicalDomain,
        other => {
            return Err(ToolError::invalid(format!(
                "tree_mode 只接受 physical/logical_domain，收到 {other}"
            )));
        }
    };
    let include_type_only = args
        .get("include_type_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cycle_report = args
        .get("cycle_report")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let hide_tests = args
        .get("hide_tests")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let filters = FilterOptions {
        hide_tests,
        include_type_only,
        ..Default::default()
    };
    let spec = if tree_mode == HierarchyTreeMode::LogicalDomain {
        current_spec(qctx)?
    } else {
        None
    };

    if src.is_some() || dst.is_some() {
        let (Some(src), Some(dst)) = (src, dst) else {
            return Err(ToolError::invalid("src 与 dst 需成对传入"));
        };
        let evidence = contributing_view_with_spec(
            &graph,
            spec.as_ref(),
            src,
            dst,
            &ContributingOptions {
                filters,
                tree_mode,
                limit,
                ..ContributingOptions::default()
            },
        );
        let mut result = json!(evidence);
        let stale_notes = stale_hints(qctx);
        add_notes(&mut result, &stale_notes);
        return Ok(json_enveloped(qctx, result));
    }

    let expanded_containers: Vec<String> = match args.get("expanded") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(|s| s.trim().to_string())
                    .ok_or_else(|| ToolError::invalid("expanded 必须是字符串数组"))
            })
            .collect::<Result<BTreeSet<_>, _>>()?
            .into_iter()
            .collect(),
        Some(_) => return Err(ToolError::invalid("expanded 必须是字符串数组")),
    };
    let reduce = args.get("reduce").and_then(Value::as_bool).unwrap_or(false);
    let view = architecture_view_with_spec(
        &graph,
        spec.as_ref(),
        &ArchOptions {
            filters,
            expanded_containers,
            reduce,
            expand_cross_edges: false,
            scope: None,
            tree_mode,
            inline_samples: false,
        },
    );
    let truncated = view.nodes.len() > limit || view.edges.len() > limit;
    let groups: Vec<Value> = view
        .nodes
        .iter()
        .take(limit)
        .map(|node| {
            json!({
                "id": node.id,
                "label": node.label,
                "path": node.path,
                "kind": node.kind,
                "topo_layer": node.topo_layer,
                "file_count": node.file_count,
                "symbol_count": node.symbol_count,
                "loc": node.loc,
                "in_degree": node.in_degree,
                "out_degree": node.out_degree,
                "has_cycle": node.has_cycle,
            })
        })
        .collect();
    let edges: Vec<Value> = view
        .edges
        .iter()
        .take(limit)
        .map(|edge| {
            let samples: Vec<&karta_analysis::PathEdge> =
                edge.sample_callsites.iter().take(3).collect();
            json!({
                "src": edge.src,
                "dst": edge.dst,
                "raw_ref_count": edge.raw_ref_count,
                "unique_file_pairs": edge.unique_file_pairs,
                "channel_counts": edge.channel_counts,
                "max_provenance": edge.max_provenance,
                "mfas_break_recommended": edge.mfas_break_recommended,
                "relation_counts": edge.relation_counts,
                "is_feedback_cycle": edge.is_feedback_cycle,
                "sample_callsites": samples,
            })
        })
        .collect();
    let isolated_groups: Vec<Value> = view
        .isolated_groups
        .iter()
        .map(|node| {
            json!({
                "path": node.path,
                "file_count": node.file_count,
            })
        })
        .collect();
    let mut result = json!({
        "groups": groups,
        "edges": edges,
        "isolated_groups": isolated_groups,
        "tree_mode": tree_mode,
        "metrics": view.metrics,
        "truncated": truncated,
    });
    if cycle_report {
        result["scc_attributions"] = json!(view.scc_attributions);
        result["mfas_edges"] = json!(view.mfas_edges);
    }
    let stale_notes = stale_hints(qctx);
    add_notes(&mut result, &stale_notes);
    Ok(json_enveloped(qctx, result))
}

/// `entry_flow` 的输出形态:默认只给低 Token 决策树 + 紧凑终态矩阵。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowMode {
    /// 缩进决策树文本 + 紧凑 outcome matrix(默认)。
    DecisionTree,
    /// 只给终态矩阵。
    OutcomeMatrix,
    /// 只给副作用切片。
    SideEffects,
    /// 显式展开完整 `BusinessFlowView`(预算仍由 core 限制)。
    FullJson,
}

/// 单条 outcome 行的守卫/读写/副作用列表上限,避免长链把上下文塞爆。
const MAX_OUTCOME_ROWS: usize = 24;
const MAX_OUTCOME_TERMS: usize = 6;
const MAX_SIDE_EFFECT_NODES: usize = 60;
const MAX_EFFECTS_PER_NODE: usize = 8;

fn flow_mode(args: &Value) -> Result<FlowMode, ToolError> {
    match args
        .get("mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .unwrap_or("decision_tree")
    {
        "decision_tree" => Ok(FlowMode::DecisionTree),
        "outcome_matrix" => Ok(FlowMode::OutcomeMatrix),
        "side_effects" => Ok(FlowMode::SideEffects),
        "full_json" => Ok(FlowMode::FullJson),
        other => Err(ToolError::invalid(format!(
            "mode 只接受 decision_tree/outcome_matrix/side_effects/full_json，收到 {other}"
        ))),
    }
}

/// 参数 → [`FlowOptions`];默认口径与 `FlowOptions::default()` 一致,只是预算更省。
fn flow_options_from_args(args: &Value) -> Result<FlowOptions, ToolError> {
    let lane_granularity = match args
        .get("lane_granularity")
        .and_then(Value::as_str)
        .unwrap_or("group")
    {
        "group" => FlowLaneGranularity::Group,
        "file" => FlowLaneGranularity::File,
        other => {
            return Err(ToolError::invalid(format!(
                "lane_granularity 只接受 group/file，收到 {other}"
            )));
        }
    };
    let hide_tests = args
        .get("hide_tests")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Ok(FlowOptions {
        filters: FilterOptions {
            hide_tests,
            relations: vec![
                Relation::Calls,
                Relation::CallsEndpoint,
                Relation::HandledBy,
                Relation::SubscribesEvent,
            ],
            ..Default::default()
        },
        lane_granularity,
        max_depth: optional_usize(args, "max_depth", 4).clamp(1, 8),
        max_steps: optional_usize(args, "max_steps", 60).clamp(10, 200),
        max_nodes: 80,
        max_visited: 5_000,
        collapse_same_lane: args
            .get("collapse_same_lane")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        collapse_fanout_over: optional_usize(args, "collapse_fanout_over", 25),
        include_callers: args
            .get("include_callers")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    })
}

/// 一条副作用 → 紧凑单值 token(`kind:resource:status`),不倾倒完整结构。
fn effect_token(effect: &karta_analysis::FlowEffect) -> String {
    // 复用 core 的 serde snake_case token,避免在本层重抄一份枚举映射。
    let value = serde_json::to_value(effect).unwrap_or(Value::Null);
    let kind = value["kind"].as_str().unwrap_or("state_mut");
    let status = value["status"].as_str().unwrap_or("pending");
    let resource = value["resource"].as_str().unwrap_or("");
    let mut token = format!("{kind}:{resource}:{status}");
    if effect.tx_escaped {
        token.push_str(":tx_escaped");
    }
    if let Some(risk) = &effect.consistency_risk {
        token.push_str(&format!(":risk={risk}"));
    }
    token
}

fn effect_tokens(effects: &[karta_analysis::FlowEffect], max: usize) -> Vec<String> {
    effects.iter().take(max).map(effect_token).collect()
}

/// 终态矩阵:每行一条可达终态及其守卫 DNF、读写集合与副作用签名。
fn outcome_matrix(view: &BusinessFlowView) -> Vec<Value> {
    view.outcomes
        .iter()
        .take(MAX_OUTCOME_ROWS)
        .map(|outcome| {
            let mut guards: Vec<String> = outcome
                .guards
                .iter()
                .map(|clause| {
                    let terms: Vec<&str> = clause
                        .iter()
                        .take(MAX_OUTCOME_TERMS)
                        .map(String::as_str)
                        .collect();
                    let more = clause.len().saturating_sub(terms.len());
                    format!(
                        "{}{}",
                        terms.join(" && "),
                        if more > 0 {
                            format!(" && …(+{more})")
                        } else {
                            String::new()
                        }
                    )
                })
                .filter(|clause| !clause.is_empty())
                .collect();
            guards.sort();
            guards.dedup();
            json!({
                "status": outcome.http_status,
                "label": outcome.outcome_label,
                "early_exit": outcome.is_early_exit,
                "guards": guards.join(" | "),
                "reads": outcome.reads.iter().take(MAX_OUTCOME_TERMS).collect::<Vec<_>>(),
                "writes": outcome.writes.iter().take(MAX_OUTCOME_TERMS).collect::<Vec<_>>(),
                "effects": effect_tokens(&outcome.effects, MAX_OUTCOME_TERMS),
                "anchor": outcome.early_exit_anchor.as_ref().map(|anchor| json!({
                    "node_id": anchor.node_id,
                    "label": anchor.label,
                    "hops": anchor.hops,
                })),
            })
        })
        .collect()
}

/// 副作用切片:只列带副作用或终态的节点,坐标保留 `file:line` 便于回源码核实。
fn side_effect_rows(view: &BusinessFlowView) -> Vec<Value> {
    view.side_effect_slice
        .nodes
        .iter()
        .filter(|node| {
            !node.effects.is_empty()
                || matches!(
                    node.kind,
                    karta_analysis::IcfgNodeKind::EarlyExit
                        | karta_analysis::IcfgNodeKind::NormalExit
                        | karta_analysis::IcfgNodeKind::ExceptionExit
                        | karta_analysis::IcfgNodeKind::Truncated
                )
        })
        .take(MAX_SIDE_EFFECT_NODES)
        .map(|node| {
            json!({
                "id": node.id,
                "label": node.label,
                "kind": node.kind,
                "file": node.file,
                "line": node.line,
                "status": node.http_status,
                "predicate": node.predicate,
                "effects": effect_tokens(&node.effects, MAX_EFFECTS_PER_NODE),
            })
        })
        .collect()
}

pub(super) fn entry_flow(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let mode = flow_mode(args)?;
    let options = flow_options_from_args(args)?;
    let expanded: BTreeSet<String> = argument_tokens(args, "expanded")?.into_iter().collect();
    let graph = graph(qctx)?;
    let requested = args
        .get("entry")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let Some(requested) = requested else {
        let candidates = business_flow_view(&graph, None, &options).candidates;
        // 完全没有候选入口时,语言覆盖率缺口才是要解释的原因。
        let mut hints = if candidates.is_empty() {
            hints(qctx, false, None)
        } else {
            stale_hints(qctx)
        };
        hints.push(
            "传入 candidates[].id 作为 entry 可展开业务流；HTTP/RPC/MCP 端点与事件通道按 EntryKind 置顶。".into(),
        );
        return Ok(json_enveloped(
            qctx,
            json!({
                "analysis_mode": "degraded_summary_only",
                "candidates": candidates,
                "hints": hints,
            }),
        ));
    };

    let target = resolve(&graph, requested)?;
    let Some(node) = graph.node(&target) else {
        return Err(ToolError::not_found(format!("入口不存在: {requested}")));
    };
    if !is_business_entry_kind(node.kind) {
        return Err(ToolError::invalid(
            "entry_flow 只接受 HTTP/RPC/MCP 端点、事件通道或函数/方法作为入口",
        ));
    }
    let target_lang = node.language.clone();
    let view = qctx
        .business_flow(Some(&target), &options, &expanded)
        .map_err(ToolError::internal)?;
    let mut hints = if view.icfg_nodes.is_empty() {
        hints(qctx, false, target_lang.as_deref())
    } else {
        stale_hints(qctx)
    };
    if let Some(hint) = &view.upgrade_hint {
        hints.push(hint.clone());
    }
    if let Some(warning) = &view.source_stale_warning {
        hints.push(warning.clone());
    }

    let analysis_mode = view.analysis_mode;
    let entry = view.entry.clone();
    let truncated = view.truncated;
    let truncate_reason = view.truncate_reason.clone();
    let upgrade_hint = view.upgrade_hint.clone();
    let source_stale_warning = view.source_stale_warning.clone();
    let payload = match mode {
        FlowMode::DecisionTree => json!({
            "analysis_mode": analysis_mode,
            "entry": entry,
            "decision_tree": decision_tree_text(&view),
            "outcome_matrix": outcome_matrix(&view),
            "truncated": truncated,
            "truncate_reason": truncate_reason,
            "upgrade_hint": upgrade_hint,
            "source_stale_warning": source_stale_warning,
            "hints": hints,
        }),
        FlowMode::OutcomeMatrix => json!({
            "analysis_mode": analysis_mode,
            "entry": entry,
            "outcome_matrix": outcome_matrix(&view),
            "truncated": truncated,
            "truncate_reason": truncate_reason,
            "upgrade_hint": upgrade_hint,
            "source_stale_warning": source_stale_warning,
            "hints": hints,
        }),
        FlowMode::SideEffects => json!({
            "analysis_mode": analysis_mode,
            "entry": entry,
            "side_effects": side_effect_rows(&view),
            "truncated": truncated,
            "truncate_reason": truncate_reason,
            "upgrade_hint": upgrade_hint,
            "source_stale_warning": source_stale_warning,
            "hints": hints,
        }),
        FlowMode::FullJson => {
            let mut value = serde_json::to_value(&view).unwrap_or(Value::Null);
            add_notes(&mut value, &hints);
            value
        }
    };
    Ok(json_enveloped(qctx, payload))
}

pub(super) fn domain_model(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let hide_tests = args
        .get("hide_tests")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let scope = args
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let options = DomainOptions {
        filters: FilterOptions {
            hide_tests,
            // references 同时服务显式签名边和旧索引 fallback；核心决定是否投影。
            relations: vec![
                Relation::HasField,
                Relation::Implements,
                Relation::Inherits,
                Relation::References,
            ],
            ..Default::default()
        },
        scope,
        limit: optional_usize(args, "limit", 50).clamp(10, 150),
        hide_isolated: args
            .get("hide_isolated")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        hide_scaffolding: args
            .get("hide_scaffolding")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        include_signature_refs: args
            .get("include_signature_refs")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        // MCP 输出面保持既有口径：第三方目录降噪只作用于工作台首屏。
        hide_third_party: false,
        domain_id: None,
        files: Vec::new(),
    };
    let graph = graph(qctx)?;
    let view = domain_model_view(&graph, &options);
    let nodes: Vec<Value> = view
        .nodes
        .iter()
        .map(|node| {
            json!({
                "id": node.id,
                "label": node.label,
                "kind": node.kind,
                "role": node.role,
                "file": node.file,
                "line": node.line,
                "end_line": node.end_line,
                "group": node.group,
                "method_count": node.method_count,
                "methods": node.sample_methods,
                "field_out_count": node.field_out_count,
                "impl_count": node.impl_count,
                "in_degree": node.in_degree,
                "out_degree": node.out_degree,
                "is_external_to_scope": node.is_external_to_scope,
            })
        })
        .collect();
    let edges: Vec<Value> = view
        .edges
        .iter()
        .map(|edge| {
            let sample = edge.sample_locations.first();
            let source = graph.node(&edge.src);
            let sample_file = sample
                .and_then(|site| site.file.as_deref())
                .or_else(|| source.map(|node| node.file.as_str()));
            let sample_line = sample
                .map(|site| site.line)
                .filter(|line| *line > 0)
                .or_else(|| source.map(|node| node.line))
                .unwrap_or(0);
            json!({
                "src": edge.src,
                "dst": edge.dst,
                "kind": edge.kind,
                "count": edge.count,
                "confidence": edge.confidence,
                "sample_file": sample_file,
                "sample_line": sample_line,
            })
        })
        .collect();
    let mut hints = stale_hints(qctx);
    if view.fallback_from_references {
        hints.push(
            "索引没有 has_field；本次以 references 降级。请重新 index 后再解释字段组合。".into(),
        );
    }
    if view.truncated {
        hints.push("结果已到 limit；请用 scope 缩小范围或提高 limit。".into());
    }
    if view.nodes.is_empty() && view.scope.is_some() {
        hints.push("scope 未命中任何类型；请使用顶层分组路径，如 crates/karta-view。".into());
    }
    Ok(json_enveloped(
        qctx,
        json!({
            "scope": view.scope,
            "total_type_count": view.total_type_count,
            "truncated": view.truncated,
            "fallback": view.fallback_from_references,
            "nodes": nodes,
            "edges": edges,
            "isolated_count": view.isolated_types.len(),
            "hints": hints,
        }),
    ))
}

/// 单个端点每侧最多返回的参与方数量(紧凑输出预算)。
pub(super) const MAX_CONTRACT_PARTIES_PER_SIDE: usize = 12;

pub(super) fn query_contracts(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let options = ContractOptions {
        filters: FilterOptions {
            hide_tests: args
                .get("hide_tests")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            relations: vec![Relation::CallsEndpoint, Relation::HandledBy],
            ..FilterOptions::default()
        },
        protocols: contract_protocols(args)?,
        health: contract_health(args)?,
        scope: optional_text(args, "scope"),
        path_prefix: optional_text(args, "path_prefix"),
        limit: optional_usize(args, "limit", 40).clamp(10, 200),
    };
    let graph = graph(qctx)?;
    let view = contracts_view(&graph, &options);
    // 参与方按 (id, side) 去重;边与参与方都由核心投影给出,工具不再自己扫图。
    let mut parties: BTreeMap<(&str, ContractSide), &ContractPartyNode> = BTreeMap::new();
    for party in &view.parties {
        parties.insert((party.id.as_str(), party.side), party);
    }
    let mut trimmed = false;
    let mut endpoints = Vec::with_capacity(view.endpoints.len());
    for card in &view.endpoints {
        let mut callers = Vec::new();
        let mut handlers = Vec::new();
        let mut caller_seen: BTreeSet<String> = BTreeSet::new();
        let mut handler_seen: BTreeSet<String> = BTreeSet::new();
        for edge in &view.edges {
            match edge.relation {
                Relation::CallsEndpoint if edge.dst == card.id => push_contract_party(
                    &mut callers,
                    &mut caller_seen,
                    parties
                        .get(&(edge.src.as_str(), ContractSide::Client))
                        .copied(),
                    &mut trimmed,
                ),
                Relation::HandledBy if edge.src == card.id => push_contract_party(
                    &mut handlers,
                    &mut handler_seen,
                    parties
                        .get(&(edge.dst.as_str(), ContractSide::Server))
                        .copied(),
                    &mut trimmed,
                ),
                _ => {}
            }
        }
        endpoints.push(json!({
            "id": card.id,
            "protocol": card.protocol,
            "label": card.label,
            "health": card.health,
            "file": card.file,
            "line": card.line,
            "caller_count": card.caller_count,
            "handler_count": card.handler_count,
            "callers": callers,
            "handlers": handlers,
        }));
    }

    let mut hints = stale_hints(qctx);
    if view.truncated {
        hints.push(format!(
            "结果已到 limit({});请用 protocol/health/path_prefix/scope 缩小范围或提高 limit。",
            options.limit
        ));
    }
    if trimmed {
        hints.push(format!(
            "单端点的调用方/处理方每侧最多列 {MAX_CONTRACT_PARTIES_PER_SIDE} 条;caller_count/handler_count 是去重后的完整数量。"
        ));
    }
    if view.summary.total_endpoints == 0 {
        hints.push(
            "没有匹配的接口契约端点:确认索引包含路由/HTTP 客户端/.proto/MCP 工具注册(需要制品提取器参与索引),或放宽 protocol/health/path_prefix/scope 过滤。"
                .into(),
        );
    }
    if view.summary.dangling_client_count > 0 {
        hints.push(format!(
            "{} 个端点只有调用方(契约漂移):调用侧路径在仓库里找不到对应路由定义,通常是接口改名或删路由后的残留调用。",
            view.summary.dangling_client_count
        ));
    }
    if view.summary.orphan_server_count > 0 {
        hints.push(format!(
            "{} 个端点没有站内调用方:可能是外部消费端或孤立接口,改动前先确认调用方在仓库外。",
            view.summary.orphan_server_count
        ));
    }
    Ok(json_enveloped(
        qctx,
        json!({
            "summary": view.summary,
            "endpoints": endpoints,
            "truncated": view.truncated || trimmed,
            "hints": hints,
        }),
    ))
}

/// 每张表每侧最多列出的读写参与方数量(紧凑输出预算)。
pub(super) const MAX_TABLE_PARTIES: usize = 12;
/// 每张表最多列出的外键数量(紧凑输出预算)。
pub(super) const MAX_TABLE_FOREIGN_KEYS: usize = 12;

/// `query_tables`:数据表读写所有权(+ 可选单表 1 跳外键邻域)。
///
/// 事实全部来自核心投影:所有权用 [`DataViewMode::Ownership`](1 表或多表),
/// 外键邻域用 [`DataViewMode::Erd`](只在 `table` 给出时跑一次,1 跳)。工具只做
/// 紧凑化(去重 / 限量 / 位置平铺),不再自己扫图或补边。
pub(super) fn query_tables(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let table = strict_text_argument(args, "table")?;
    let scope = strict_text_argument(args, "scope")?;
    let shared_writes_only = args
        .get("shared_writes_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let hide_tests = args
        .get("hide_tests")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let limit = optional_usize(args, "limit", 40).clamp(10, 200);
    let graph = graph(qctx)?;
    let options = DataModelOptions {
        filters: FilterOptions {
            hide_tests,
            relations: vec![
                Relation::ReadsTable,
                Relation::WritesTable,
                Relation::ForeignKey,
            ],
            ..FilterOptions::default()
        },
        mode: DataViewMode::Ownership,
        focus_table: table.clone(),
        scope: scope.clone(),
        shared_writes_only,
        erd_hops: 1,
        limit,
    };
    let ownership = data_model_view(&graph, &options);
    // 单表查询额外取 1 跳外键邻域:邻表只用来给外键入口定位,不塞进 tables。
    let neighborhood = table.as_ref().map(|_| {
        data_model_view(
            &graph,
            &DataModelOptions {
                mode: DataViewMode::Erd,
                ..options.clone()
            },
        )
    });
    let mut locations: BTreeMap<&str, &DataTableNode> = BTreeMap::new();
    for node in ownership
        .tables
        .iter()
        .chain(neighborhood.iter().flat_map(|view| view.tables.iter()))
    {
        locations.entry(node.id.as_str()).or_insert(node);
    }
    let fk_edges: &[DataModelEdge] = match &neighborhood {
        Some(view) => &view.edges,
        None => &ownership.edges,
    };
    let parties = parties_by_id(&ownership);

    let mut trimmed = false;
    let mut tables = Vec::with_capacity(ownership.tables.len());
    for node in &ownership.tables {
        let (readers, readers_cut) =
            table_parties(&parties, &ownership.edges, &node.id, Relation::ReadsTable);
        let (writers, writers_cut) =
            table_parties(&parties, &ownership.edges, &node.id, Relation::WritesTable);
        let (foreign_keys, keys_cut) = table_foreign_keys(fk_edges, &locations, &node.id);
        trimmed |= readers_cut || writers_cut || keys_cut;
        tables.push(json!({
            "id": node.id,
            "label": node.label,
            "ownership_status": node.ownership_status,
            "writer_groups": node.writer_groups,
            "readers": readers,
            "writers": writers,
            "foreign_keys": foreign_keys,
            "file": node.file,
            "line": node.line,
        }));
    }

    let truncated =
        ownership.truncated || neighborhood.as_ref().is_some_and(|view| view.truncated) || trimmed;
    let mut hints = stale_hints(qctx);
    for hint in ownership
        .hints
        .iter()
        .chain(neighborhood.iter().flat_map(|view| view.hints.iter()))
    {
        if !hints.contains(hint) {
            hints.push(hint.clone());
        }
    }
    if ownership.summary.total_tables == 0 {
        hints.push(
            "没有匹配的数据表:确认索引包含 .sql DDL/迁移、Diesel/Prisma/SQLAlchemy Schema 或源码嵌入式 SQL 读写(需要制品提取器 data),或放宽 table/scope/shared_writes_only。"
                .into(),
        );
    }
    if truncated {
        hints.push(format!(
            "结果已到 limit({limit});请用 table/scope/shared_writes_only 缩小范围或提高 limit。"
        ));
    }
    if trimmed {
        hints.push(format!(
            "单表每侧最多列 {MAX_TABLE_PARTIES} 个读写方、{MAX_TABLE_FOREIGN_KEYS} 条外键;完整数量看该表的读/写边总数。"
        ));
    }
    if ownership.summary.shared_write_count > 0 {
        hints.push(format!(
            "{} 张表被 2 个及以上顶层业务分组共写:这些模块之间没有调用/导入边也会通过表结构互相波及,改表字段前先看 writer_groups。",
            ownership.summary.shared_write_count
        ));
    }
    if ownership.summary.implicit_count > 0 {
        hints.push(format!(
            "{} 张表只有读写、没有 DDL/ORM 定义(隐式表):迁移里可能出现别的表名或该表由外部系统维护,改动前先确认归属。",
            ownership.summary.implicit_count
        ));
    }
    Ok(json_enveloped(
        qctx,
        json!({
            "summary": {
                "total_tables": ownership.summary.total_tables,
                "shared_write_count": ownership.summary.shared_write_count,
                "implicit_count": ownership.summary.implicit_count,
            },
            "tables": tables,
            "truncated": truncated,
            "hints": hints,
        }),
    ))
}

fn parties_by_id(view: &DataModelView) -> BTreeMap<&str, &DataPartyNode> {
    view.parties
        .iter()
        .map(|party| (party.id.as_str(), party))
        .collect()
}

/// 一张表某一侧的读写参与方(按 ID 去重,`file:line` 取读写发生处)。
fn table_parties(
    parties: &BTreeMap<&str, &DataPartyNode>,
    edges: &[DataModelEdge],
    table: &str,
    relation: Relation,
) -> (Vec<Value>, bool) {
    let mut seen: BTreeMap<&str, &DataModelEdge> = BTreeMap::new();
    for edge in edges {
        if edge.relation == relation && edge.dst == table {
            // 边已由核心投影稳定排序:同一定义保留最靠前的读写处。
            seen.entry(edge.src.as_str()).or_insert(edge);
        }
    }
    let mut list = Vec::with_capacity(seen.len().min(MAX_TABLE_PARTIES));
    let mut trimmed = false;
    for (id, edge) in seen {
        if list.len() >= MAX_TABLE_PARTIES {
            trimmed = true;
            break;
        }
        let party = parties.get(id);
        list.push(json!({
            "id": id,
            "label": party.map_or(id, |party| party.label.as_str()),
            "kind": party.map(|party| party.kind),
            "file": edge.file,
            "line": edge.line,
        }));
    }
    (list, trimmed)
}

/// 一张表的外键入口:对端表的位置 + 外键定义处,方向永远 `父/子` 明确。
fn table_foreign_keys(
    edges: &[DataModelEdge],
    locations: &BTreeMap<&str, &DataTableNode>,
    table: &str,
) -> (Vec<Value>, bool) {
    let mut list = Vec::new();
    let mut trimmed = false;
    for edge in edges {
        if edge.relation != Relation::ForeignKey {
            continue;
        }
        let (other, direction) = if edge.src == table {
            (edge.dst.as_str(), "parent")
        } else if edge.dst == table {
            (edge.src.as_str(), "child")
        } else {
            continue;
        };
        if list.len() >= MAX_TABLE_FOREIGN_KEYS {
            trimmed = true;
            break;
        }
        let location = locations.get(other);
        list.push(json!({
            "id": other,
            "label": location.map_or(other, |node| node.label.as_str()),
            "direction": direction,
            "file": location.map(|node| node.file.clone()),
            "line": location.map(|node| node.line),
            "via_file": edge.file,
            "via_line": edge.line,
        }));
    }
    (list, trimmed)
}

/// 追加一个调用方/处理方,按 ID 去重并受每侧预算约束。
fn push_contract_party(
    list: &mut Vec<Value>,
    seen: &mut BTreeSet<String>,
    party: Option<&ContractPartyNode>,
    trimmed: &mut bool,
) {
    let Some(party) = party else {
        return;
    };
    if !seen.insert(party.id.clone()) {
        return;
    }
    if list.len() >= MAX_CONTRACT_PARTIES_PER_SIDE {
        *trimmed = true;
        return;
    }
    list.push(json!({
        "id": party.id,
        "label": party.label,
        "kind": party.kind,
        "file": party.file,
        "line": party.line,
    }));
}

/// `protocol` 接受单值或数组(与 `impact` 的 target/targets 风格一致)。
fn contract_protocols(args: &Value) -> Result<Vec<ContractProtocol>, ToolError> {
    let mut protocols = Vec::new();
    for token in argument_tokens(args, "protocol")? {
        protocols.push(match token.to_ascii_lowercase().as_str() {
            "http" => ContractProtocol::Http,
            "rpc" => ContractProtocol::Rpc,
            "mcp" => ContractProtocol::Mcp,
            _ => {
                return Err(ToolError::invalid(format!(
                    "protocol 仅支持 http/rpc/mcp;收到 {token}"
                )));
            }
        });
    }
    protocols.sort();
    protocols.dedup();
    Ok(protocols)
}

/// `health` 接受单值或数组,取值与 [`ContractHealth`] 的序列化值一致。
fn contract_health(args: &Value) -> Result<Vec<ContractHealth>, ToolError> {
    let mut health = Vec::new();
    for token in argument_tokens(args, "health")? {
        health.push(match token.to_ascii_lowercase().as_str() {
            "connected" => ContractHealth::Connected,
            "dangling_client" => ContractHealth::DanglingClient,
            "orphan_server" => ContractHealth::OrphanServer,
            _ => {
                return Err(ToolError::invalid(format!(
                    "health 仅支持 connected/dangling_client/orphan_server;收到 {token}"
                )));
            }
        });
    }
    health.sort();
    health.dedup();
    Ok(health)
}

fn current_spec(qctx: &QueryContext<'_>) -> Result<Option<karta_view::ArchSpec>, ToolError> {
    let Some(path) = find_arch_spec(Path::new(&qctx.root())) else {
        return Ok(None);
    };
    load_arch_spec(&path)
        .map(Some)
        .map_err(|error| ToolError::invalid(error.to_string()))
}

/// `query_domain_files`:共享领域事实源的预算化文件清单与角色摘要。
pub(super) fn query_domain_files(
    qctx: &QueryContext<'_>,
    args: &Value,
) -> Result<Value, ToolError> {
    let domain = strict_text_argument(args, "domain")?;
    let include_roles = args
        .get("include_roles")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let include_shared = args
        .get("include_shared")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = optional_usize(args, "limit", 40).clamp(1, 500);
    let graph = graph(qctx)?;
    let spec = current_spec(qctx)?;
    let output = compute_domains_with_spec(&graph, spec.as_ref(), &DomainEngineOptions::default());
    let view = output.view;
    let file_json = |file: &karta_view::DomainFile| {
        let mut value = json!({
            "file": file.file,
            "line": file.line,
            "loc": file.loc,
            "domain_id": file.domain_id,
            "confidence": file.confidence,
            "margin": file.margin,
            "provenance_tier": file.provenance_tier,
            "conflict": file.conflict,
            "encapsulation_leak": file.encapsulation_leak,
            "leak_evidence": file.leak_evidence,
            "signals": file.signals,
        });
        if include_roles && let Some(object) = value.as_object_mut() {
            object.insert("boundary_role".into(), json!(file.boundary_role));
            object.insert("secondary_roles".into(), json!(file.secondary_roles));
            object.insert(
                "mixed_direct_db_access".into(),
                json!(file.mixed_direct_db_access),
            );
        }
        value
    };
    if let Some(domain_id) = domain {
        let business = view.domains.iter().find(|domain| domain.id == domain_id);
        let dock = include_shared
            .then(|| view.dock.iter().find(|dock| dock.id.as_str() == domain_id))
            .flatten();
        let (label, files) = match (business, dock) {
            (Some(domain), _) => (domain.label.clone(), domain.files.clone()),
            (None, Some(dock)) => (dock.label.clone(), dock.files.clone()),
            _ => {
                let mut available = view
                    .domains
                    .iter()
                    .map(|domain| domain.id.clone())
                    .collect::<Vec<_>>();
                if include_shared {
                    available.extend(view.dock.iter().map(|dock| dock.id.as_str().to_string()));
                }
                return Err(ToolError::not_found(format!(
                    "领域 {domain_id} 不存在；可用:{}",
                    available.join(", ")
                )));
            }
        };
        let total = files.len();
        let recommended = files
            .iter()
            .filter(|file| {
                matches!(
                    file.boundary_role,
                    karta_view::DomainBoundaryRole::Entrypoint
                        | karta_view::DomainBoundaryRole::ExportedApi
                )
            })
            .take(5)
            .map(|file| json!({"file": file.file, "line": file.line, "role": file.boundary_role}))
            .collect::<Vec<_>>();
        let files_json = files.iter().take(limit).map(file_json).collect::<Vec<_>>();
        let mut result = json!({
            "domain": {"id": domain_id, "label": label, "file_count": total},
            "files": files_json,
            "recommended_entries": recommended,
            "metrics": view.metrics,
            "truncated": total > limit,
            "warnings": view.warnings,
        });
        add_notes(&mut result, &stale_hints(qctx));
        return Ok(json_enveloped(qctx, result));
    }

    let total = view.domains.len();
    let domains = view
        .domains
        .iter()
        .take(limit)
        .map(|domain| {
            let low_confidence = domain
                .files
                .iter()
                .filter(|file| file.confidence < 0.70)
                .count();
            let leaks = domain
                .files
                .iter()
                .filter(|file| file.encapsulation_leak)
                .count();
            let entries = domain
                .files
                .iter()
                .filter(|file| file.boundary_role == karta_view::DomainBoundaryRole::Entrypoint)
                .take(3)
                .map(|file| json!({"file": file.file, "line": file.line}))
                .collect::<Vec<_>>();
            json!({
                "id": domain.id,
                "label": domain.label,
                "kind": domain.kind,
                "file_count": domain.file_count,
                "loc": domain.loc,
                "smells": domain.smells,
                "instability": domain.instability,
                "low_confidence_files": low_confidence,
                "encapsulation_leaks": leaks,
                "recommended_entries": entries,
            })
        })
        .collect::<Vec<_>>();
    let shared = if include_shared {
        view.dock
            .iter()
            .map(|dock| json!({"id": dock.id, "label": dock.label, "file_count": dock.files.len()}))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut result = json!({
        "domains": domains,
        "shared": shared,
        "metrics": view.metrics,
        "truncated": total > limit,
        "warnings": view.warnings,
    });
    add_notes(&mut result, &stale_hints(qctx));
    Ok(json_enveloped(qctx, result))
}

/// `query_architecture_check`:业务域聚类 / 逻辑反射四态校验。
///
/// 事实全部来自核心投影([`cluster_view`]/[`reflexion_view`]);工具只做紧凑化
/// (去重、限量、位置平铺),规则文件从服务根目录读取(`karta.arch.toml`)。
pub(super) fn query_architecture_check(
    qctx: &QueryContext<'_>,
    args: &Value,
) -> Result<Value, ToolError> {
    let mode = strict_text_argument(args, "mode")?.unwrap_or_else(|| "cluster".to_string());
    if !matches!(mode.as_str(), "cluster" | "reflexion" | "proposed") {
        return Err(ToolError::invalid("mode 仅支持 cluster/reflexion/proposed"));
    }
    let hide_tests = args
        .get("hide_tests")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let limit = optional_usize(args, "limit", 60).clamp(1, 500);
    let filters = FilterOptions {
        hide_tests,
        ..FilterOptions::default()
    };
    let graph = graph(qctx)?;

    if mode == "cluster" {
        let resolution = match args.get("resolution") {
            None | Some(Value::Null) => 1.0,
            Some(value) => value
                .as_f64()
                .ok_or_else(|| ToolError::invalid("resolution 必须是数字"))?,
        };
        let view = cluster_view(
            &graph,
            &ClusterOptions {
                filters,
                resolution,
                hide_isolated: args
                    .get("hide_isolated")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                min_cluster_size: optional_usize(args, "min_cluster_size", 2).clamp(1, 1_000),
                max_files: 12,
                limit,
                max_iterations: 20,
            },
        );
        let clusters: Vec<Value> = view
            .clusters
            .iter()
            .map(|cluster| {
                json!({
                    "id": cluster.id,
                    "label": cluster.label,
                    "file_count": cluster.file_count,
                    "dominant_group": cluster.dominant_group,
                    "cohesion": cluster.cohesion,
                    "coupling": cluster.coupling,
                    "misplaced_count": cluster.misplaced_count,
                    "top_file": cluster.top_file,
                    "files": cluster.files.iter().map(|file| json!({
                        "file": file.file,
                        "weight": file.weight,
                    })).collect::<Vec<_>>(),
                    "misplaced": cluster.misplaced_files.iter().map(|misplaced| json!({
                        "file": misplaced.file,
                        "group": misplaced.group,
                        "to_cluster_weight": misplaced.to_cluster_weight,
                        "to_group_weight": misplaced.to_group_weight,
                        "evidence": misplaced.evidence.iter().map(|edge| json!({
                            "file": edge.file,
                            "line": edge.line,
                            "relation": edge.relation.as_str(),
                        })).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let edges: Vec<Value> = view
            .edges
            .iter()
            .map(|edge| {
                json!({
                    "from": edge.src,
                    "to": edge.dst,
                    "ref_count": edge.ref_count,
                    "relations": edge.relation_counts,
                })
            })
            .collect();
        let mut notes = stale_hints(qctx);
        notes.extend(view.hints.iter().cloned());
        notes.push(
            "标签由路径频次与度中心性派生,不做语义猜测;错位候选只表示「耦合强于自身物理分组」,重构前请核对 evidence 的 file:line。"
                .into(),
        );
        return Ok(json_enveloped(
            qctx,
            json!({
                "mode": "cluster",
                "summary": view.summary,
                "clusters": clusters,
                "edges": edges,
                "isolated_files": view.isolated_files,
                "hints": notes,
            }),
        ));
    }

    let root = qctx.root();

    if mode == "proposed" {
        // 动笔前的拟议依赖预检:一次调用拿到合规判定 + 成环告警 + 合法替代。
        let from = required_str(args, "from")?.to_string();
        let to = required_str(args, "to")?.to_string();
        let relation = match strict_text_argument(args, "relation")? {
            None => None,
            Some(token) => Some(karta_view::relation_token(&token).ok_or_else(|| {
                ToolError::invalid(format!(
                    "未知关系 {token};用 imports/calls/writes_table 等规范短名"
                ))
            })?),
        };
        let Some(path) = find_arch_spec(Path::new(&root)) else {
            return Ok(json_enveloped(
                qctx,
                json!({
                    "mode": "proposed",
                    "configured": false,
                    "config_path": "karta.arch.toml",
                    "request": { "from": from, "to": to },
                    "hints": [format!(
                        "工作区 {root} 没有 karta.arch.toml;先运行 `karta arch init` 生成草案,或改用 mode=\"cluster\""
                    )],
                }),
            ));
        };
        let spec = load_arch_spec(&path).map_err(|error| ToolError::invalid(error.to_string()))?;
        let result =
            check_proposed_dependency(&graph, &spec, &ProposedCheckRequest { from, to, relation });
        let mut notes = stale_hints(qctx);
        match result.verdict {
            ProposedVerdict::Allowed => {
                notes.push("规则允许这条依赖;仍要按 result.reason 核对成环告警。".into())
            }
            ProposedVerdict::SameModule => {
                notes.push("两端同模块:模块级规则不约束,但别绕开更细的分层约束。".into())
            }
            ProposedVerdict::DeniedByForbid | ProposedVerdict::DeniedByAllowlist => {
                if result.suggested_bridges.is_empty() {
                    notes.push(
                        "这条依赖没有合法中转模块:要么改规则(karta.arch.toml),要么改设计。"
                            .into(),
                    );
                } else {
                    notes.push(format!(
                        "可改成经 {} 中转的合法链路,或在规则里显式声明。",
                        result.suggested_bridges.join(" / ")
                    ));
                }
            }
            ProposedVerdict::UnmappedEndpoint => {
                notes.push("端点没命中模块:先 `query_architecture_check`(mode=reflexion) 看 modules 与 unmapped。".into())
            }
        }
        let payload = serde_json::to_value(&result).map_err(ToolError::internal)?;
        let mut payload = payload;
        if let Some(object) = payload.as_object_mut() {
            object.insert("mode".into(), json!("proposed"));
            object.insert("configured".into(), json!(true));
            object.insert("config_path".into(), json!("karta.arch.toml"));
            add_notes(&mut payload, &notes);
        }
        return Ok(json_enveloped(qctx, payload));
    }

    let Some(path) = find_arch_spec(Path::new(&root)) else {
        return Ok(json_enveloped(
            qctx,
            json!({
                "mode": "reflexion",
                "configured": false,
                "config_path": "karta.arch.toml",
                "summary": Value::Null,
                "divergences": [],
                "absent": [],
                "unmapped": [],
                "hints": [format!(
                    "工作区 {root} 没有 karta.arch.toml;先运行 `karta arch init` 生成草案,或改用 mode=\"cluster\""
                )],
            }),
        ));
    };
    let spec = load_arch_spec(&path).map_err(|error| ToolError::invalid(error.to_string()))?;
    let view = reflexion_view(
        &graph,
        &spec,
        &ReflexionOptions {
            filters,
            scope: strict_text_argument(args, "scope")?,
            violations_only: args
                .get("violations_only")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            limit,
            max_files: 8,
            max_unmapped: 100,
        },
    );
    let governance =
        compute_domains_with_spec(&graph, Some(&spec), &DomainEngineOptions::default()).view;
    let domain_files = governance
        .domains
        .iter()
        .flat_map(|domain| domain.files.iter())
        .chain(governance.dock.iter().flat_map(|dock| dock.files.iter()))
        .collect::<Vec<_>>();
    let encapsulation_leaks = domain_files
        .iter()
        .filter(|file| file.encapsulation_leak)
        .take(limit)
        .map(|file| json!({"file": file.file, "domain": file.domain_id, "evidence": file.leak_evidence}))
        .collect::<Vec<_>>();
    let low_confidence = domain_files
        .iter()
        .filter(|file| file.confidence < 0.70 || file.conflict)
        .take(limit)
        .map(|file| {
            json!({
                "file": file.file,
                "domain": file.domain_id,
                "confidence": file.confidence,
                "margin": file.margin,
                "conflict": file.conflict,
            })
        })
        .collect::<Vec<_>>();
    let divergences: Vec<Value> = view
        .edges
        .iter()
        .filter(|edge| edge.state == ReflexionState::Divergent)
        .map(|edge| {
            json!({
                "from": edge.src,
                "to": edge.dst,
                "reason": edge.reason,
                "ref_count": edge.ref_count,
                "relations": edge.relation_counts,
                "evidence": edge.sample_callsites.iter().map(|sample| json!({
                    "file": sample.file,
                    "line": sample.line,
                    "relation": sample.relation.as_str(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let absent: Vec<Value> = view
        .absent_rules
        .iter()
        .map(|rule| json!({"from": rule.from, "to": rule.to, "relations": rule.relations}))
        .collect();
    let unmapped: Vec<Value> = view
        .unmapped_files
        .iter()
        .map(|file| json!({"file": file.file, "group": file.group, "link_count": file.link_count}))
        .collect();
    let mut notes = stale_hints(qctx);
    notes.extend(view.warnings.iter().cloned());
    if view.summary.divergent_count > 0 {
        notes.push(format!(
            "{} 条跨模块依赖违规:逐条核对 evidence 的 file:line,再决定改代码或改规则。",
            view.summary.divergent_count
        ));
    }
    if view.summary.absent_count > 0 {
        notes.push(format!(
            "{} 条 allowed_dependencies 规则在当前图里没有真实边(文档过期或代码已删除)。",
            view.summary.absent_count
        ));
    }
    if view.summary.unmapped_files > 0 {
        notes.push(format!(
            "{} 个文件不在任何模块的 include 范围内:新代码可能逃逸了架构治理。",
            view.summary.unmapped_files
        ));
    }
    if !encapsulation_leaks.is_empty() {
        notes.push(format!(
            "检出 {} 个封装泄露文件；逐条核对 evidence 的跨域 file:line。",
            encapsulation_leaks.len()
        ));
    }
    if !low_confidence.is_empty() {
        notes.push(format!(
            "{} 个低置信/冲突归属样本可用 query_domain_files 继续审计。",
            low_confidence.len()
        ));
    }
    if view.truncated {
        notes.push(format!(
            "结果已到 limit({limit}),请用 scope/violations_only 收窄。"
        ));
    }
    Ok(json_enveloped(
        qctx,
        json!({
            "mode": "reflexion",
            "configured": true,
            "config_path": "karta.arch.toml",
            "summary": view.summary,
            "modules": view.modules,
            "divergences": divergences,
            "absent": absent,
            "unmapped": unmapped,
            "encapsulation_leaks": encapsulation_leaks,
            "low_confidence": low_confidence,
            "domain_metrics": governance.metrics,
            "truncated": view.truncated,
            "hints": notes,
        }),
    ))
}

/// `export_diagram`:把 11 个视图里的任意一个导成 Mermaid / D2 / LikeC4 文本。
///
/// 语义全部来自核心投影与导出器 [`export_view`];工具只做参数适配与预算透传,
/// 返回的 `dsl` 注释头按目标格式使用各自的注释符(Mermaid `%%`、D2 `#`、LikeC4 `//`)。
pub(super) fn export_diagram(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let raw_view = args
        .get("view")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::invalid("export_diagram 需要 view 参数"))?;
    let view = ExportView::from_token(raw_view).ok_or_else(|| {
        ToolError::invalid(format!(
            "未知视图 {raw_view};支持 architecture/flow/domain/butterfly/path/dsm/treemap/contracts/data_model/reflexion/events"
        ))
    })?;
    let raw_format = args
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("mermaid");
    let format = ExportFormat::from_token(raw_format).ok_or_else(|| {
        ToolError::invalid(format!("未知格式 {raw_format};支持 mermaid/d2/likec4"))
    })?;
    let options = ExportViewOptions {
        focus: strict_text_argument(args, "focus")?,
        to: strict_text_argument(args, "to")?,
        scope: strict_text_argument(args, "scope")?,
        mode: strict_text_argument(args, "mode")?,
        reduce: args.get("reduce").and_then(Value::as_bool).unwrap_or(false),
        expand: strict_text_argument(args, "expand")?
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        topic_prefix: strict_text_argument(args, "topic_prefix")?,
        depth: optional_usize(args, "depth", 4).clamp(1, 8),
        hops_in: optional_usize(args, "hops_in", 2).clamp(1, 3),
        hops_out: optional_usize(args, "hops_out", 2).clamp(1, 3),
    };
    let request = ExportRequest {
        format,
        title: strict_text_argument(args, "title")?,
        max_nodes: optional_usize(args, "max_nodes", 300).clamp(1, 300),
        max_edges: optional_usize(args, "max_edges", 800).clamp(1, 800),
    };
    let graph = graph(qctx)?;
    let root = qctx.root();
    let graph_file = GraphFile::from_parts(&graph, &root, Vec::new());
    let spec = if view == ExportView::Reflexion {
        let path = find_arch_spec(Path::new(&root)).ok_or_else(|| {
            ToolError::invalid("逻辑反射导出需要 karta.arch.toml;先运行 `karta arch init`")
        })?;
        Some(load_arch_spec(&path).map_err(|error| ToolError::invalid(error.to_string()))?)
    } else {
        None
    };
    let document = export_view(&graph, &graph_file, view, &request, &options, spec.as_ref())
        .map_err(ToolError::invalid)?;
    Ok(json_enveloped(
        qctx,
        json!({
            "format": document.format.as_str(),
            "view": document.view.as_str(),
            "dsl": document.content,
            "truncated": document.truncated,
            "node_count": document.node_count,
            "edge_count": document.edge_count,
            "hints": document.hints,
        }),
    ))
}

pub(super) fn query_events(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let hide_tests = args
        .get("hide_tests")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let limit = optional_usize(args, "limit", 100).clamp(10, 200);
    let graph = graph(qctx)?;
    let view = events_view(
        &graph,
        &EventsOptions {
            filters: FilterOptions {
                hide_tests,
                relations: vec![Relation::PublishesEvent, Relation::SubscribesEvent],
                ..FilterOptions::default()
            },
            brokers: event_brokers(args)?,
            health: event_health(args)?,
            scope: strict_text_argument(args, "scope")?,
            topic_prefix: strict_text_argument(args, "topic_prefix")?,
            limit,
        },
    );
    let channels: Vec<Value> = view
        .channels
        .iter()
        .map(|channel| {
            json!({
                "id": channel.id,
                "broker": channel.broker.as_str(),
                "topic": channel.topic,
                "label": channel.label,
                "health": channel.health,
                "file": channel.file,
                "line": channel.line,
                "signature": channel.signature,
                "publisher_count": channel.publisher_count,
                "consumer_count": channel.consumer_count,
            })
        })
        .collect();
    let party = |side: EventSide| -> Vec<Value> {
        view.parties
            .iter()
            .filter(|party| party.side == side)
            .map(|party| {
                json!({
                    "id": party.id,
                    "label": party.label,
                    "kind": party.kind.as_str(),
                    "file": party.file,
                    "line": party.line,
                    "container_id": party.container_id,
                })
            })
            .collect()
    };
    let edges: Vec<Value> = view
        .edges
        .iter()
        .map(|edge| {
            json!({
                "from": edge.src,
                "to": edge.dst,
                "relation": edge.relation.as_str(),
                "confidence": edge.confidence.as_str(),
                "file": edge.file,
                "line": edge.line,
            })
        })
        .collect();
    let mut notes = stale_hints(qctx);
    notes.extend(view.hints.iter().cloned());
    if view.summary.orphan_consumer_count > 0 {
        notes.push(format!(
            "{} 个通道只有消费方、没有发布方:可能是外部上游事件,也可能是遗留死订阅。",
            view.summary.orphan_consumer_count
        ));
    }
    if view.summary.unconsumed_count > 0 {
        notes.push(format!(
            "{} 个通道只有发布方、没有消费方:核对是否缺订阅者或事件已废弃。",
            view.summary.unconsumed_count
        ));
    }
    if view.truncated {
        notes.push(format!(
            "结果已到 limit({limit}),请用 broker/health/topic_prefix/scope 收窄。"
        ));
    }
    Ok(json_enveloped(
        qctx,
        json!({
            "summary": view.summary,
            "channels": channels,
            "publishers": party(EventSide::Publisher),
            "consumers": party(EventSide::Consumer),
            "edges": edges,
            "truncated": view.truncated,
            "hints": notes,
        }),
    ))
}

/// `brokers` 接受单值或数组,取值与 [`EventBroker::as_str`] 一致。
fn event_brokers(args: &Value) -> Result<Vec<EventBroker>, ToolError> {
    let mut brokers = Vec::new();
    for token in argument_tokens(args, "broker")? {
        let broker = EventBroker::from_token(&token.to_ascii_lowercase()).ok_or_else(|| {
            ToolError::invalid(format!(
                "broker 仅支持 kafka/amqp/nats/redis/bus;收到 {token}"
            ))
        })?;
        brokers.push(broker);
    }
    brokers.sort();
    brokers.dedup();
    Ok(brokers)
}

/// `health` 接受单值或数组,取值与 [`EventChannelHealth`] 的序列化值一致。
fn event_health(args: &Value) -> Result<Vec<EventChannelHealth>, ToolError> {
    let mut health = Vec::new();
    for token in argument_tokens(args, "health")? {
        health.push(match token.to_ascii_lowercase().as_str() {
            "connected" => EventChannelHealth::Connected,
            "unconsumed" => EventChannelHealth::Unconsumed,
            "orphan_consumer" => EventChannelHealth::OrphanConsumer,
            _ => {
                return Err(ToolError::invalid(format!(
                    "health 仅支持 connected/unconsumed/orphan_consumer;收到 {token}"
                )));
            }
        });
    }
    health.sort();
    health.dedup();
    Ok(health)
}
