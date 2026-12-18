//! 查询与索引状态类 MCP 工具实现(11 个)。
//!
//! 本文件包含(按工具名):
//! - [`find_symbol`] —符号/ID/路径模糊查找;
//! - [`walk`] —`callers` / `callees` 共用的多跳邻域遍历;
//! - [`trace_path`] —起点到终点的预算化有向路径;
//! - [`impact`] —一个或多个目标的反向影响面;
//! - [`symbol_context`] —单符号双向多关系上下文 + 本文件未解析盲区;
//! - [`code_map`] —按分组预算化的仓库地图(纯文本);
//! - [`graph_stats`] —图统计;
//! - [`import_cycles`] —文件级循环导入;
//! - [`status`] —索引状态;
//! - [`refresh`] —强制同步(纯静态图回退磁盘重载)并返回状态。
//!
//! 这些函数只读内存图与 `GraphService` 已持有的清单,不读磁盘源码;
//! 入口契约(`definitions` / `call` / 分发臂)留在 `tools.rs`,
//! 共享辅助(`hints` / `add_notes` / `graph` / `resolve` / `json_text` / `ui_json_text` /
//! 参数读取)也在 `tools.rs`,这里只做实现。

use std::collections::{BTreeSet, HashSet};

use karta_analysis::{
    CallSite, ContextSide, DEFAULT_IMPACT_RELATIONS, QueryOptions, SymbolQuery, callees, callers,
    code_map as core_code_map, impact_many, import_cycles as core_import_cycles, search,
    symbol_context as core_symbol_context, trace_paths,
};
use karta_model::{Graph, Node, NodeKind, Relation};
use serde_json::{Value, json};

use crate::micro;
use crate::service::{GraphService, SyncMode};

use super::{
    EnvelopeContext, QueryContext, ResponseFormat, ToolError, WalkDirection, add_notes,
    attach_envelope, graph, hints, json_text, optional_usize, parse_format, required_str, resolve,
    stale_hints, ui_json_text, unresolved_sample,
};

/// `detailed` 模式给已序列化的命中条目补定义范围与语言(全部来自图内节点)。
fn annotate_detailed(graph: &Graph, entries: &mut [Value]) {
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        let Some(node) = graph.node(&id) else {
            continue;
        };
        let Some(object) = entry.as_object_mut() else {
            continue;
        };
        object.insert("end_line".into(), json!(node.end_line));
        if let Some(language) = &node.language {
            object.insert("language".into(), json!(language));
        }
    }
}

/// 生产代码优先的稳定排序键:测试代码排在后面(`false < true`),桶内保持原顺序。
///
/// 必须按**真实节点**判定:只构造文件节点会丢掉 `site.id`,Rust 同文件内联的
/// `#[cfg(test)] mod tests`(`file::tests::case`)就识别不出来,会被当成生产代码排在前面。
fn production_key(graph: &Graph, site: &CallSite) -> bool {
    graph.node(&site.id).map_or_else(
        || Node::file(&site.node_file).is_test_heuristic(),
        Node::is_test_heuristic,
    )
}

/// `detailed` 模式下把目标文件的未解析引用样本挂进结果。
fn attach_unresolved_refs(qctx: &QueryContext<'_>, result: &mut Value, file: Option<&str>) {
    let Some(file) = file.filter(|file| !file.is_empty()) else {
        return;
    };
    let refs = unresolved_sample(qctx, file, 10);
    if refs.is_empty() {
        return;
    }
    if let Some(object) = result.as_object_mut() {
        object.insert("unresolved_refs".into(), Value::Array(refs));
    }
}

pub(super) fn find_symbol(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let text = required_str(args, "query")?;
    let kind = args
        .get("kind")
        .and_then(Value::as_str)
        .map(NodeKind::from_token)
        .filter(|kind| *kind != NodeKind::Unknown);
    let limit = optional_usize(args, "limit", 20).clamp(1, 100);
    let graph = graph(qctx)?;
    let hits = search(
        &graph,
        &SymbolQuery {
            text: text.to_string(),
            kind,
            limit,
        },
    );
    let mut result = json!({ "hits": hits });
    // 空结果,或者只按**文件名**命中(该语言没有解析器):都要把口径说清楚。
    let file_only = !hits.is_empty() && hits.iter().all(|hit| hit.kind == NodeKind::File);
    if hits.is_empty() || file_only {
        add_notes(&mut result, &hints(qctx, file_only, None));
    }
    attach_envelope(
        qctx,
        &mut result,
        EnvelopeContext {
            zero_callers: false,
            target_file: None,
            target_lang: None,
        },
    );
    Ok(json_text(result))
}

pub(super) fn walk(
    qctx: &QueryContext<'_>,
    args: &Value,
    direction: WalkDirection,
) -> Result<Value, ToolError> {
    let symbol = required_str(args, "symbol")?;
    let depth = optional_usize(args, "depth", 1);
    let limit = optional_usize(args, "limit", 30);
    let format = parse_format(args)?;
    let graph = graph(qctx)?;
    let target = resolve(&graph, symbol)?;
    let options = QueryOptions {
        depth,
        limit,
        ..Default::default()
    };
    let mut sites = match direction {
        WalkDirection::Callers => callers(&graph, &target, &options),
        WalkDirection::Callees => callees(&graph, &target, &options),
    };
    // 生产代码优先:测试里的调用方排在后面,桶内保持 core 原有的深度/文件/行顺序。
    sites.sort_by_key(|site| production_key(&graph, site));
    let target_node = graph.node(&target);
    let target_file = target_node
        .map(|node| node.file.as_str())
        .filter(|file| !file.is_empty());
    let target_lang = target_node.and_then(|node| node.language.as_deref());
    let mut site_values = json!(sites);
    if format == ResponseFormat::Detailed
        && let Some(entries) = site_values.as_array_mut()
    {
        annotate_detailed(&graph, entries);
    }
    let mut result = json!({ "target": target, "sites": site_values });
    if sites.is_empty() {
        let mut notes = hints(qctx, false, target_lang);
        if let Some(file) = graph
            .node(&target)
            .map(|n| n.file.as_str())
            .filter(|f| !f.is_empty())
        {
            let unresolved = qctx.unresolved_in_file(file);
            if !unresolved.is_empty() {
                notes.push(format!(
                    "所在文件 {file} 存在 {} 条未解析/多义引用,空结果建议配合 grep/read 核实",
                    unresolved.len()
                ));
            }
        }
        add_notes(&mut result, &notes);
    } else if sites.len() >= limit {
        add_notes(
            &mut result,
            &[format!(
                "结果已到上限 {limit} 条,可能还有更多;加大 limit 再看"
            )],
        );
    }
    if format == ResponseFormat::Detailed {
        attach_unresolved_refs(qctx, &mut result, target_file);
    }
    attach_envelope(
        qctx,
        &mut result,
        EnvelopeContext {
            zero_callers: direction == WalkDirection::Callers && sites.is_empty(),
            target_file,
            target_lang,
        },
    );
    Ok(ui_json_text(
        match direction {
            WalkDirection::Callers => "callers",
            WalkDirection::Callees => "callees",
        },
        args,
        &graph,
        &result,
    ))
}

pub(super) fn trace_path(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let from = required_str(args, "from")?;
    let to = required_str(args, "to")?;
    let depth = optional_usize(args, "depth", 4).clamp(1, 4);
    let limit = optional_usize(args, "limit", 50).clamp(1, 200);
    let relations = match args.get("relations") {
        None | Some(Value::Null) => vec![Relation::Calls],
        Some(Value::Array(values)) if values.is_empty() => vec![Relation::Calls],
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(Relation::from_token)
                    .ok_or_else(|| ToolError::invalid("relations 必须是字符串数组"))
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(ToolError::invalid("relations 必须是字符串数组")),
    };
    let graph = graph(qctx)?;
    // 两端都走统一解析器；多义时原样透出 AMBIGUOUS 候选，绝不按同名猜测。
    let from = resolve(&graph, from)?;
    let to = resolve(&graph, to)?;
    let traced = trace_paths(
        &graph,
        &from,
        &to,
        &relations,
        &QueryOptions {
            depth,
            limit,
            ..Default::default()
        },
    );
    let mut value = json!(traced);
    if value["paths"].as_array().is_some_and(Vec::is_empty) {
        let lang = graph.node(&from).and_then(|n| n.language.as_deref());
        add_notes(&mut value, &hints(qctx, false, lang));
    }
    attach_envelope(
        qctx,
        &mut value,
        EnvelopeContext {
            zero_callers: false,
            target_file: graph
                .node(&from)
                .map(|node| node.file.as_str())
                .filter(|file| !file.is_empty()),
            target_lang: graph.node(&from).and_then(|node| node.language.as_deref()),
        },
    );
    Ok(ui_json_text("trace_path", args, &graph, &value))
}

pub(super) fn impact(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let mut targets: Vec<String> = Vec::new();
    if let Some(target) = args.get("target").and_then(Value::as_str) {
        targets.push(target.to_string());
    }
    if let Some(values) = args.get("targets").and_then(Value::as_array) {
        for value in values {
            let Some(target) = value.as_str() else {
                return Err(ToolError::invalid("targets 必须是字符串数组"));
            };
            targets.push(target.to_string());
        }
    }
    if targets.is_empty() {
        return Err(ToolError::invalid("缺少 target 或 targets"));
    }
    let depth = optional_usize(args, "depth", 2);
    let limit = optional_usize(args, "limit", 50);
    let format = parse_format(args)?;
    let hide_tests = args
        .get("hide_tests")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let relations: Vec<Relation> = args
        .get("relations")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(Relation::from_token)
                .collect::<Vec<_>>()
        })
        .filter(|relations| !relations.is_empty())
        .unwrap_or_else(|| DEFAULT_IMPACT_RELATIONS.to_vec());
    let graph = graph(qctx)?;
    let mut resolved = Vec::with_capacity(targets.len());
    for target in &targets {
        resolved.push(resolve(&graph, target)?);
    }
    let mut result = impact_many(
        &graph,
        &resolved,
        &relations,
        &QueryOptions {
            depth,
            limit,
            ..Default::default()
        },
    );
    if hide_tests {
        result
            .sites
            .retain(|site| !graph.node(&site.id).is_some_and(Node::is_test_heuristic));
        result
            .files
            .retain(|file| !Node::file(&file.file).is_test_heuristic());
    }
    // 生产代码优先:测试调用方排在后面,桶内保持 core 原有的排序。
    result
        .sites
        .sort_by_key(|site| production_key(&graph, site));
    let target_files: BTreeSet<&str> = resolved
        .iter()
        .filter_map(|id| graph.node(id).map(|node| node.file.as_str()))
        .filter(|file| !file.is_empty())
        .collect();
    let unresolved_in_targets: usize = target_files
        .iter()
        .map(|file| qctx.unresolved_in_file(file).len())
        .sum();
    let mut value = json!(result);
    if unresolved_in_targets > 0
        && let Some(object) = value.as_object_mut()
    {
        object.insert("unresolved_in_targets".into(), json!(unresolved_in_targets));
    }
    if format == ResponseFormat::Detailed
        && let Some(entries) = value.get_mut("sites").and_then(Value::as_array_mut)
    {
        annotate_detailed(&graph, entries);
    }
    let site_count = value
        .get("sites")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let target_lang = resolved
        .first()
        .and_then(|id| graph.node(id))
        .and_then(|node| node.language.as_deref());
    if site_count == 0 {
        add_notes(&mut value, &hints(qctx, false, target_lang));
    } else if site_count >= limit {
        add_notes(
            &mut value,
            &[format!(
                "结果已到上限 {limit} 条,可能还有更多;加大 limit 再看"
            )],
        );
    }
    let files_empty = value
        .get("files")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    if format == ResponseFormat::Detailed {
        let file = resolved
            .first()
            .and_then(|id| graph.node(id))
            .map(|node| node.file.clone())
            .filter(|file| !file.is_empty());
        attach_unresolved_refs(qctx, &mut value, file.as_deref());
    }
    attach_envelope(
        qctx,
        &mut value,
        EnvelopeContext {
            zero_callers: files_empty,
            target_file: resolved
                .first()
                .and_then(|id| graph.node(id))
                .map(|node| node.file.as_str())
                .filter(|file| !file.is_empty()),
            target_lang,
        },
    );
    Ok(ui_json_text("impact", args, &graph, &value))
}

pub(super) fn symbol_context(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let symbol = required_str(args, "symbol")?;
    let hops_in = optional_usize(args, "hops_in", 1).min(2);
    let hops_out = optional_usize(args, "hops_out", 1).min(2);
    let hide_tests = args
        .get("hide_tests")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = optional_usize(args, "limit", 40).clamp(1, 100);
    let format = parse_format(args)?;
    let relation_filter: Option<HashSet<Relation>> = match args.get("relations") {
        None | Some(Value::Null) => None,
        Some(Value::Array(values)) if values.is_empty() => None,
        Some(Value::Array(values)) => Some(
            values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(Relation::from_token)
                        .ok_or_else(|| ToolError::invalid("relations 必须是字符串数组"))
                })
                .collect::<Result<HashSet<_>, _>>()?,
        ),
        Some(_) => return Err(ToolError::invalid("relations 必须是字符串数组")),
    };
    let graph = graph(qctx)?;
    let target = resolve(&graph, symbol)?;
    let ctx = core_symbol_context(
        &graph,
        &target,
        hops_in,
        hops_out,
        &QueryOptions {
            depth: hops_in.max(hops_out).max(1),
            limit: limit.saturating_mul(2).clamp(20, 200),
            ..Default::default()
        },
    );
    let focus = ctx
        .nodes
        .iter()
        .find(|node| node.id == target)
        .ok_or_else(|| ToolError::not_found(format!("未找到符号: {target}")))?;
    let node_map: std::collections::BTreeMap<&str, &karta_analysis::ContextNode> = ctx
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();

    #[derive(Clone)]
    struct SideEntry {
        is_test: bool,
        depth: usize,
        relation: Relation,
        id: String,
        call_line: u32,
        json: Value,
    }

    let make_entry = |peer_id: &str, edge: &karta_analysis::PathEdge| -> Option<SideEntry> {
        let peer_node = graph.node(peer_id)?;
        let is_test = peer_node.is_test_heuristic();
        if hide_tests && is_test {
            return None;
        }
        let depth = node_map.get(peer_id).map_or(1, |n| n.depth.max(1));
        let mut entry = json!({
            "id": peer_node.id,
            "label": peer_node.label,
            "kind": peer_node.kind,
            "file": peer_node.file,
            "line": peer_node.line,
            "depth": depth,
            "relation": edge.relation,
            "confidence": edge.confidence,
            "call_line": edge.line,
        });
        if let Some(call_file) = edge.file.as_deref()
            && call_file != peer_node.file
            && let Some(obj) = entry.as_object_mut()
        {
            obj.insert("call_file".into(), json!(call_file));
        }
        Some(SideEntry {
            is_test,
            depth,
            relation: edge.relation,
            id: peer_node.id.clone(),
            call_line: edge.line,
            json: entry,
        })
    };

    let mut inbound: Vec<SideEntry> = Vec::new();
    let mut outbound: Vec<SideEntry> = Vec::new();
    for edge in &ctx.edges {
        if let Some(allowed) = &relation_filter
            && !allowed.contains(&edge.relation)
        {
            continue;
        }
        if edge.src == edge.dst {
            continue;
        }
        let is_in = edge.dst == target
            || node_map
                .get(edge.src.as_str())
                .is_some_and(|n| n.side == ContextSide::Inbound);
        if is_in && let Some(item) = make_entry(&edge.src, edge) {
            inbound.push(item);
        }
        let is_out = edge.src == target
            || node_map
                .get(edge.dst.as_str())
                .is_some_and(|n| n.side == ContextSide::Outbound);
        if is_out && let Some(item) = make_entry(&edge.dst, edge) {
            outbound.push(item);
        }
    }
    let sort_entries = |list: &mut Vec<SideEntry>| {
        list.sort_by(|left, right| {
            left.is_test
                .cmp(&right.is_test)
                .then_with(|| left.depth.cmp(&right.depth))
                .then_with(|| left.relation.as_str().cmp(right.relation.as_str()))
                .then_with(|| left.id.cmp(&right.id))
                .then_with(|| left.call_line.cmp(&right.call_line))
        });
    };
    sort_entries(&mut inbound);
    sort_entries(&mut outbound);
    let mut truncated = ctx.truncated;
    if inbound.len() > limit {
        inbound.truncate(limit);
        truncated = true;
    }
    if outbound.len() > limit {
        outbound.truncate(limit);
        truncated = true;
    }

    let unresolved = qctx.unresolved_in_file(&focus.file);
    let mut target_obj = json!({
        "id": focus.id,
        "label": focus.label,
        "kind": focus.kind,
        "file": focus.file,
        "line": focus.line,
        "end_line": focus.end_line,
        "in_degree": focus.in_degree,
        "out_degree": focus.out_degree,
    });
    if let Some(obj) = target_obj.as_object_mut() {
        if let Some(sig) = &focus.signature {
            obj.insert("signature".into(), json!(sig));
        }
        if let Some(scope) = &focus.parent_scope {
            obj.insert("parent_scope".into(), json!(scope));
        }
    }
    let mut result = json!({
        "target": target_obj,
        "inbound": inbound.into_iter().map(|item| item.json).collect::<Vec<_>>(),
        "outbound": outbound.into_iter().map(|item| item.json).collect::<Vec<_>>(),
        "truncated": truncated,
    });
    if !unresolved.is_empty()
        && let Some(obj) = result.as_object_mut()
    {
        let sample: Vec<Value> = unresolved
            .iter()
            .take(5)
            .map(|u| {
                json!({
                    "name": u.name,
                    "relation": u.relation,
                    "line": u.line,
                })
            })
            .collect();
        obj.insert(
            "unresolved_in_file".into(),
            json!({ "count": unresolved.len(), "sample": sample }),
        );
    }
    if format == ResponseFormat::Detailed {
        for side in ["inbound", "outbound"] {
            if let Some(entries) = result.get_mut(side).and_then(Value::as_array_mut) {
                annotate_detailed(&graph, entries);
            }
        }
        attach_unresolved_refs(qctx, &mut result, Some(focus.file.as_str()));
    }
    let zero_callers = result
        .get("inbound")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    let target_lang = graph.node(&target).and_then(|n| n.language.as_deref());
    // 有入边 = 这次查询拿到了实质上下文:只保留过期提醒,不广播语言覆盖率缺口。
    let notes = if zero_callers {
        hints(qctx, false, target_lang)
    } else {
        stale_hints(qctx)
    };
    add_notes(&mut result, &notes);
    attach_envelope(
        qctx,
        &mut result,
        EnvelopeContext {
            zero_callers,
            target_file: Some(focus.file.as_str()).filter(|file| !file.is_empty()),
            target_lang,
        },
    );
    Ok(json_text(result))
}

pub(super) fn code_map(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let budget = optional_usize(args, "budget", 1_200);
    let graph = graph(qctx)?;
    let map = core_code_map(&graph, budget);
    let value = serde_json::to_value(&map).map_err(ToolError::internal)?;
    Ok(micro::attach_text(
        "code_map",
        args,
        &graph,
        &value,
        map.render(),
    ))
}

pub(super) fn graph_stats(qctx: &QueryContext<'_>) -> Result<Value, ToolError> {
    let graph = graph(qctx)?;
    let mut stats = serde_json::to_value(graph.stats()).map_err(ToolError::internal)?;
    attach_envelope(
        qctx,
        &mut stats,
        EnvelopeContext {
            zero_callers: false,
            target_file: None,
            target_lang: None,
        },
    );
    Ok(json_text(stats))
}

pub(super) fn import_cycles(qctx: &QueryContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let max = optional_usize(args, "max", 20);
    let graph = graph(qctx)?;
    let cycles = core_import_cycles(&graph, max);
    let mut value = json!({ "cycles": cycles });
    attach_envelope(
        qctx,
        &mut value,
        EnvelopeContext {
            zero_callers: false,
            target_file: None,
            target_lang: None,
        },
    );
    Ok(json_text(value))
}

pub(super) fn status(qctx: &QueryContext<'_>) -> Result<Value, ToolError> {
    let mut status = serde_json::to_value(qctx.status()).map_err(ToolError::internal)?;
    attach_envelope(
        qctx,
        &mut status,
        EnvelopeContext {
            zero_callers: false,
            target_file: None,
            target_lang: None,
        },
    );
    Ok(json_text(status))
}

/// `refresh`:有同步器时强制同步、纯静态图回退磁盘重载;随后按**新发布的那一代**挂信封。
///
/// 这是唯一不使用读前上下文(`QueryContext`)的工具:`sync_mode` 由 `tools::call` 校验后
/// 忽略(刷新必然强制),`changed_files` 只校验类型。刷新产出的**同一份**快照与遥测被
/// 复用于状态体与信封,不会二次读取而丢掉当次降级原因。
pub(super) fn refresh(service: &GraphService, _args: &Value) -> Result<Value, ToolError> {
    let (snapshot, telemetry) = service
        .refresh_with_telemetry()
        .map_err(ToolError::internal)?;
    let qctx = QueryContext::new(service, snapshot, telemetry, SyncMode::Strict);
    let mut status = serde_json::to_value(qctx.status()).map_err(ToolError::internal)?;
    attach_envelope(
        &qctx,
        &mut status,
        EnvelopeContext {
            zero_callers: false,
            target_file: None,
            target_lang: None,
        },
    );
    Ok(json_text(status))
}
