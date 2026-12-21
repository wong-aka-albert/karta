//! MCP Apps 工具元数据与有界微视图投影。

use std::collections::BTreeSet;

use karta_model::Graph;
use serde_json::{Value, json};

use crate::{protocol, resources};

/// 声明微视图能力的工具。
pub const UI_TOOLS: [&str; 5] = ["code_map", "callers", "callees", "impact", "trace_path"];
const MAX_NODES: usize = 20;
const MAX_EDGES: usize = 40;

/// `tools/list` 的 MCP Apps 元数据。
pub fn definition_meta() -> Value {
    json!({ "ui": { "resourceUri": resources::MICRO_VIEW_URI } })
}

/// 保持 `content[0].text` 不变，只添加结构化微视图结果。
pub fn attach_text(name: &str, args: &Value, graph: &Graph, value: &Value, text: String) -> Value {
    attach(
        protocol::text_result(text, false),
        payload(name, args, graph, value),
    )
}

fn attach(mut result: Value, payload: Value) -> Value {
    if let Some(object) = result.as_object_mut() {
        object.insert("structuredContent".into(), payload);
        object.insert("_meta".into(), definition_meta());
    }
    result
}

fn payload(name: &str, args: &Value, graph: &Graph, value: &Value) -> Value {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut seen = BTreeSet::new();
    let mut truncated = value["truncated"].as_bool().unwrap_or(false);

    match name {
        "callers" | "callees" => {
            if let Some(target) = value["target"].as_str() {
                push_graph_node(graph, target, 0, "focus", &mut nodes, &mut seen);
            }
            let sites = value["sites"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            truncated |= sites.len() >= MAX_NODES;
            for site in sites.iter().take(MAX_NODES.saturating_sub(nodes.len())) {
                let Some(id) = site["id"].as_str() else {
                    continue;
                };
                let depth = site["depth"].as_u64().unwrap_or(1) as usize;
                let side = if name == "callers" {
                    "inbound"
                } else {
                    "outbound"
                };
                push_value_node(site, depth, side, &mut nodes, &mut seen);
                if let Some(target) = value["target"].as_str() {
                    let (src, dst) = if name == "callers" {
                        (id, target)
                    } else {
                        (target, id)
                    };
                    push_edge(src, dst, site, &mut edges);
                }
            }
        }
        "impact" => {
            let targets = value["targets"]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![value["target"].clone()]);
            for target in targets.iter().filter_map(Value::as_str).take(MAX_NODES) {
                push_graph_node(graph, target, 0, "focus", &mut nodes, &mut seen);
            }
            let sites = value["sites"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            truncated |= sites.len() + nodes.len() > MAX_NODES;
            for site in sites.iter().take(MAX_NODES.saturating_sub(nodes.len())) {
                let Some(id) = site["id"].as_str() else {
                    continue;
                };
                push_value_node(
                    site,
                    site["depth"].as_u64().unwrap_or(1) as usize,
                    "inbound",
                    &mut nodes,
                    &mut seen,
                );
                if let Some(target) = targets.iter().find_map(Value::as_str) {
                    push_edge(id, target, site, &mut edges);
                }
            }
        }
        "trace_path" => {
            let source_nodes = value["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            truncated |= source_nodes.len() > MAX_NODES;
            for node in source_nodes.iter().take(MAX_NODES) {
                push_value_node(node, 0, "focus", &mut nodes, &mut seen);
            }
            let source_edges = value["edges"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            for edge in source_edges {
                if edges.len() >= MAX_EDGES {
                    truncated = true;
                    break;
                }
                let (Some(src), Some(dst)) = (edge["src"].as_str(), edge["dst"].as_str()) else {
                    continue;
                };
                if seen.contains(src) && seen.contains(dst) {
                    push_edge(src, dst, edge, &mut edges);
                }
            }
        }
        "code_map" => {
            'groups: for group in value["groups"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
                for entry in group["top"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
                    if nodes.len() >= MAX_NODES {
                        truncated = true;
                        break 'groups;
                    }
                    push_value_node(entry, 0, "hub", &mut nodes, &mut seen);
                }
            }
        }
        _ => {}
    }

    json!({
        "version": 1,
        "kind": name,
        "title": format!("karta · {name}"),
        "budget": { "maxNodes": MAX_NODES, "maxEdges": MAX_EDGES },
        "truncated": truncated,
        "nodes": nodes,
        "edges": edges,
        "recipe": recipe(name, args, value),
    })
}

fn push_graph_node(
    graph: &Graph,
    id: &str,
    depth: usize,
    side: &str,
    nodes: &mut Vec<Value>,
    seen: &mut BTreeSet<String>,
) {
    if nodes.len() >= MAX_NODES || !seen.insert(id.to_string()) {
        return;
    }
    if let Some(node) = graph.node(id) {
        nodes.push(json!({
            "id": node.id,
            "label": node.label,
            "kind": node.kind,
            "file": node.file,
            "line": node.line,
            "depth": depth,
            "side": side,
        }));
    }
}

fn push_value_node(
    value: &Value,
    depth: usize,
    side: &str,
    nodes: &mut Vec<Value>,
    seen: &mut BTreeSet<String>,
) {
    if nodes.len() >= MAX_NODES {
        return;
    }
    let Some(id) = value["id"].as_str() else {
        return;
    };
    if !seen.insert(id.to_string()) {
        return;
    }
    nodes.push(json!({
        "id": id,
        "label": value["label"].as_str().unwrap_or(id),
        "kind": value["kind"].as_str().unwrap_or("unknown"),
        "file": value["file"].as_str().or_else(|| value["node_file"].as_str()).unwrap_or(""),
        "line": value["line"].as_u64().or_else(|| value["node_line"].as_u64()).unwrap_or(0),
        "depth": depth,
        "side": side,
    }));
}

fn push_edge(src: &str, dst: &str, evidence: &Value, edges: &mut Vec<Value>) {
    if edges.len() >= MAX_EDGES {
        return;
    }
    edges.push(json!({
        "src": src,
        "dst": dst,
        "relation": evidence["relation"].as_str().unwrap_or("calls"),
        "confidence": evidence["confidence"].as_str().unwrap_or("EXTRACTED"),
        "file": evidence["file"].as_str().or_else(|| evidence["call_file"].as_str()),
        "line": evidence["line"].as_u64().or_else(|| evidence["call_line"].as_u64()).unwrap_or(0),
    }));
}

fn recipe(name: &str, args: &Value, value: &Value) -> Value {
    let focus = value["target"].as_str();
    let default_depth = if name == "trace_path" { 4 } else { 1 };
    let depth = args["depth"].as_u64().unwrap_or(default_depth);
    let relations = args["relations"].clone();
    json!({
        // 路径查询已并入符号关系；这里携带 ViewRecipe 对象，不再复活独立 v=path 入口。
        "view": if name == "impact" { "architecture" } else { "butterfly" },
        "exploreMode": if name == "trace_path" { "path" } else { "neighborhood" },
        "focus": focus,
        "from": if name == "trace_path" { value["from"].as_str() } else { None },
        "to": if name == "trace_path" { value["to"].as_str() } else { None },
        "expanded": [],
        "filters": {
            "hide_tests": false,
            "extracted_only": false,
            "relations": if relations.is_array() { relations } else { json!(["calls", "references", "imports", "implements", "inherits", "uses"]) },
        },
        "reduce": false,
        "typeOnly": false,
        "audit": false,
        "impact": name == "impact",
        "hopsIn": if name == "callers" { depth } else { 1 },
        "hopsOut": if name == "callees" { depth } else { 1 },
        "pathDepth": if name == "trace_path" { depth } else { 0 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use karta_model::{Node, NodeKind};

    #[test]
    fn micro_payload_is_bounded_and_text_is_unchanged() {
        let mut graph = Graph::new();
        graph.add_node(Node {
            id: "a".into(),
            label: "a".into(),
            kind: NodeKind::Function,
            file: "a.rs".into(),
            line: 1,
            end_line: 1,
            signature: None,
            language: None,
        });
        let value = json!({"target":"a","sites":(0..100).map(|index| json!({"id":format!("n{index}"),"label":"n","kind":"function","node_file":"n.rs","node_line":index,"depth":1})).collect::<Vec<_>>()});
        let result = attach_text(
            "callers",
            &json!({"depth":1}),
            &graph,
            &value,
            "original text".into(),
        );
        assert_eq!(result["content"][0]["text"], "original text");
        assert_eq!(
            result["_meta"]["ui"]["resourceUri"],
            resources::MICRO_VIEW_URI
        );
        assert!(
            result["structuredContent"]["nodes"]
                .as_array()
                .map(Vec::len)
                .is_some_and(|len| len <= MAX_NODES)
        );
        assert!(
            result["structuredContent"]["edges"]
                .as_array()
                .map(Vec::len)
                .is_some_and(|len| len <= MAX_EDGES)
        );
        assert_eq!(result["structuredContent"]["truncated"], true);
    }

    #[test]
    fn trace_path_recipe_opens_the_unified_symbol_relation_path_mode() {
        let traced = recipe(
            "trace_path",
            &json!({"depth": 3}),
            &json!({"from": "src/a.rs::a", "to": "src/b.rs::b"}),
        );
        assert_eq!(traced["view"], "butterfly");
        assert_eq!(traced["exploreMode"], "path");
        assert_eq!(traced["from"], "src/a.rs::a");
        assert_eq!(traced["to"], "src/b.rs::b");
        assert_eq!(traced["pathDepth"], 3);

        let default_trace = recipe("trace_path", &json!({}), &json!({"from": "a", "to": "b"}));
        assert_eq!(
            default_trace["pathDepth"], 4,
            "与 trace_path 工具默认深度一致"
        );
        let callers = recipe("callers", &json!({}), &json!({"target": "a"}));
        assert_eq!(callers["view"], "butterfly");
        assert_eq!(callers["exploreMode"], "neighborhood");
        assert_eq!(callers["pathDepth"], 0, "邻域配方不携带旧路径默认状态");
    }
}
