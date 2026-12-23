//! OpenAPI / Swagger JSON:顶层 `paths` 的路由键与 HTTP 方法键。
//!
//! 本文件包含:
//! - [`extract`] —白名单 OpenAPI/Swagger JSON → 端点分片;
//! - [`locate_path_line`] —从 JSON 文本里定位路由键的真实行号;
//! - [`signature_of`] —把参数/请求体/响应合成为紧凑出入参 `signature`;
//! - [`doc_of`] —`summary`/`description` 首行进 `doc`;
//! - `deprecated: true` 透传为节点废弃标记。
//!
//! 只读 `paths` 一层:`servers`/`basePath` 前缀、`$ref` 展开、YAML、schema 校验都不做
//! (2A 只认"能静态核实的路由键 + 方法键")。所有节点 `file:line` 指向路由键所在行。

use karta_index::{FileFragment, http_endpoint_id};
use karta_model::{KartaError, Result};
use serde_json::Value;

use crate::support::builder::Builder;
use crate::support::methods::standard_method;
use crate::support::text;

/// 单文件上限:OpenAPI 文档再大也不该拖垮索引。
const MAX_OPENAPI_BYTES: usize = 4 * 1024 * 1024;

/// 解析一个白名单 OpenAPI/Swagger JSON 文件。
pub(crate) fn extract(path: &str, source: &str) -> Result<FileFragment> {
    if source.len() > MAX_OPENAPI_BYTES {
        return Err(KartaError::Unsupported(format!(
            "{path}: OpenAPI 文档超过 {} 字节上限,已跳过",
            MAX_OPENAPI_BYTES
        )));
    }
    let document: Value = serde_json::from_str(source)?;
    let mut builder = Builder::new(path, &[]);
    let Some(paths) = document.get("paths").and_then(Value::as_object) else {
        return Ok(builder.finish());
    };
    let physical: Vec<&str> = text::lines(source).map(|(_, line)| line).collect();
    let mut entries: Vec<(&String, &Value)> = paths.iter().collect();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    for (raw_path, item) in entries {
        let Some(line) = locate_path_line(&physical, raw_path) else {
            continue;
        };
        let Some(operations) = item.as_object() else {
            continue;
        };
        let mut operations: Vec<(&'static str, &Value)> = operations
            .iter()
            .filter_map(|(method, operation)| {
                standard_method(method).map(|normalized| (normalized, operation))
            })
            .collect();
        operations.sort_by_key(|(method, _)| *method);
        for (method, operation) in operations {
            let Some(id) = http_endpoint_id(method, raw_path) else {
                continue;
            };
            let signature = signature_of(&document, operation);
            let doc = doc_of(operation);
            let deprecated = operation.get("deprecated").and_then(Value::as_bool) == Some(true);
            builder.endpoint_with_meta(&id, line, signature.as_deref(), doc.as_deref(), deprecated);
        }
    }
    Ok(builder.finish())
}

/// 从 JSON 文本里找到路由键 `"<raw_path>":` 的首个出现行(1 基)。
///
/// 找不到就跳过这条路径:宁缺一个端点,也不给一个无法核实的行号。
fn locate_path_line(physical: &[&str], raw_path: &str) -> Option<u32> {
    let needle = format!("\"{raw_path}\"");
    for (index, line) in physical.iter().enumerate() {
        let Some(at) = line.find(&needle) else {
            continue;
        };
        let after = line.get(at + needle.len()..).unwrap_or("").trim_start();
        if after.starts_with(':') {
            return Some(u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX));
        }
    }
    None
}

/// `summary`(优先)或 `description` 的首行进 `doc`;都没有返回 `None`,不编造描述。
fn doc_of(operation: &Value) -> Option<String> {
    for key in ["summary", "description"] {
        if let Some(raw) = operation.get(key).and_then(Value::as_str)
            && let Some(doc) = text::first_line_doc(raw)
        {
            return Some(doc);
        }
    }
    None
}

/// 合成节点 `signature`。
///
/// - 有参数/请求体/响应 schema 时输出紧凑出入参,如 `(id: string, body: CreatePostReq) -> 200 PostResp`;
///   有 `operationId` 时保留为前缀:`createPost (body: CreatePostReq) -> 201 PostResp`;
/// - 完全没有结构化出入参时保留原有 `operationId - summary` / `summary` 口径,不编造类型。
fn signature_of(document: &Value, operation: &Value) -> Option<String> {
    let operation_id = operation
        .get("operationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    if let Some(io) = io_signature(document, operation) {
        return Some(match operation_id {
            Some(id) => format!("{id} {io}"),
            None => io,
        });
    }
    legacy_signature(operation)
}

/// 原有的 `operationId` / `summary` 合成口径(仅在无结构化出入参时使用)。
fn legacy_signature(operation: &Value) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for key in ["operationId", "summary"] {
        if let Some(text) = operation
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            parts.push(text);
        }
    }
    (!parts.is_empty()).then(|| parts.join(" - "))
}

/// 从 `parameters`、`requestBody.content.*.schema`、`responses.*.content.*.schema` 合成出入参。
fn io_signature(document: &Value, operation: &Value) -> Option<String> {
    let mut inputs: Vec<String> = Vec::new();
    if let Some(parameters) = operation.get("parameters").and_then(Value::as_array) {
        for parameter in parameters {
            let parameter = resolve_local_ref(document, parameter);
            let Some(name) = parameter
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            let ty = parameter.get("schema").and_then(schema_type_name);
            inputs.push(match ty {
                Some(ty) => format!("{name}: {ty}"),
                None => name.to_string(),
            });
        }
    }
    if let Some(request_body) = operation.get("requestBody") {
        let request_body = resolve_local_ref(document, request_body);
        if let Some(ty) = content_schema_name(request_body.get("content")) {
            inputs.push(format!("body: {ty}"));
        }
    }
    let mut outputs: Vec<String> = Vec::new();
    if let Some(responses) = operation.get("responses").and_then(Value::as_object) {
        let mut entries: Vec<(&String, &Value)> = responses.iter().collect();
        entries.sort_by(|left, right| left.0.cmp(right.0));
        for (status, response) in entries {
            let response = resolve_local_ref(document, response);
            let Some(ty) = content_schema_name(response.get("content")) else {
                continue;
            };
            outputs.push(format!("{} {}", status.trim(), ty));
        }
    }
    if inputs.is_empty() && outputs.is_empty() {
        return None;
    }
    let list = format!("({})", inputs.join(", "));
    Some(if outputs.is_empty() {
        list
    } else {
        format!("{list} -> {}", outputs.join(", "))
    })
}

/// 从 `content` 里取首个(优先 `application/json`)媒体类型的 `schema` 类型名。
fn content_schema_name(content: Option<&Value>) -> Option<String> {
    let content = content?.as_object()?;
    if content.is_empty() {
        return None;
    }
    let chosen = ["application/json", "*/*"]
        .into_iter()
        .find_map(|media| content.get(media))
        .or_else(|| {
            let mut entries: Vec<(&String, &Value)> = content.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            entries.first().map(|(_, value)| *value)
        })?;
    schema_type_name(chosen.get("schema")?)
}

/// 从 schema 对象提取紧凑类型名:`$ref` 最后一段 → `title` → `type` 原名。
fn schema_type_name(schema: &Value) -> Option<String> {
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str)
        && let Some(name) = reference
            .rsplit('/')
            .next()
            .map(str::trim)
            .filter(|name| !name.is_empty())
    {
        return Some(name.to_string());
    }
    if let Some(title) = schema
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        return Some(title.to_string());
    }
    schema
        .get("type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|ty| !ty.is_empty())
        .map(str::to_string)
}

/// 跟随文档内本地 `$ref`(`#/components/...`);读不全或循环时保留当前值,不猜。
fn resolve_local_ref<'a>(document: &'a Value, value: &'a Value) -> &'a Value {
    let mut current = value;
    for _ in 0..8 {
        let Some(reference) = current.get("$ref").and_then(Value::as_str) else {
            return current;
        };
        let Some(pointer) = reference.strip_prefix('#') else {
            return current;
        };
        let Some(next) = document.pointer(pointer) else {
            return current;
        };
        current = next;
    }
    current
}
