//! OpenAPI / Swagger JSON:顶层 `paths` 的路由键与 HTTP 方法键。
//!
//! 本文件包含:
//! - [`extract`] —白名单 OpenAPI/Swagger JSON → 端点分片;
//! - [`locate_path_line`] —从 JSON 文本里定位路由键的真实行号;
//! - [`signature_of`] —把 `operationId`/`summary` 合成节点 `signature`。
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
            let signature = signature_of(operation);
            builder.endpoint(&id, line, signature.as_deref());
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

/// 把 `operationId` / `summary` 合成为节点 `signature`。
///
/// 两个都有时用 ` - ` 连接;都没有返回 `None`(不编造描述)。
fn signature_of(operation: &Value) -> Option<String> {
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
