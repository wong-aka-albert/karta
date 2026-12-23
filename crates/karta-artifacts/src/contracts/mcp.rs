//! MCP 工具契约:`tools/list` 注册表 + 分发器匹配臂。
//!
//! 本文件包含:
//! - [`scan`] —Rust 源文件里的 MCP 工具契约扫描;
//! - [`registered_names`] —`"name": "<tool>"` 形式的注册名;
//! - [`dispatch_arms`] —`"<tool>" => …` 形式的分发臂(含具名处理函数);
//! - 工具对象的 `description` 首行进 `doc`, `inputSchema.properties` 顶层字段与
//!   `required` 合成 `{ path*, limit, scope }` 形式 `signature`。
//!
//! 判定口径(必须同时满足,避免把普通字符串当工具):
//! 1. 文件里出现 `inputSchema` 或 `tools/list`,说明这是 MCP 工具注册/协议文件;
//! 2. 工具名既出现在 `"name": "<tool>"` 注册表里,又出现在 `"<tool>" =>` 分发臂里;
//! 3. 工具名符合 MCP 常见标识符形态(小写字母开头,只含小写字母/数字/`_`/`-`/`.`)。
//!
//! 只取交集意味着"只注册未分发"或"只写了一个字符串"都不会产出端点;同名工具重复
//! 注册时按首次出现行去重,永远一个 `endpoint:mcp:<name>`。

use std::collections::{BTreeMap, BTreeSet};

use karta_index::{SourceFile, mcp_endpoint_id};
use karta_model::Language;

use crate::support::builder::{Builder, Handler};
use crate::support::text;

/// 扫描一个源码文件里的 MCP 工具契约。
pub(crate) fn scan(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    if file.language != Language::Rust {
        return;
    }
    if !file.source.contains("inputSchema") && !file.source.contains("tools/list") {
        return;
    }
    let line_starts = line_starts(file.source);
    let mut registered: BTreeMap<String, (u32, usize)> = BTreeMap::new();
    let mut dispatched: BTreeMap<String, (u32, Option<String>)> = BTreeMap::new();
    for (line, line_text) in text::lines(file.source) {
        let trimmed = line_text.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        let base = line_starts
            .get(usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX))
            .copied()
            .unwrap_or(0);
        for (name, offset) in registered_names(line_text) {
            let absolute = base.saturating_add(offset);
            registered.entry(name).or_insert((line, absolute));
        }
        for (name, handler) in dispatch_arms(line_text) {
            dispatched.entry(name).or_insert((line, handler));
        }
    }
    for (name, (line, offset)) in registered {
        let Some((arm_line, handler)) = dispatched.get(&name) else {
            continue;
        };
        let Some(id) = mcp_endpoint_id(&name) else {
            continue;
        };
        let (doc, signature) = tool_metadata(file.source, offset);
        builder.endpoint_with_meta(&id, line, signature.as_deref(), doc.as_deref(), false);
        // 分发臂直接调用工具实现时,处理方就是那个函数;否则落到分发器所在函数。
        match handler {
            Some(handler) => builder.handled_by(
                &id,
                *arm_line,
                Handler::Named {
                    qualifier: "",
                    name: handler.as_str(),
                },
            ),
            None => builder.handled_by(&id, *arm_line, Handler::Inline),
        }
    }
}

/// 每行起始字节偏移(按 `\n` 切分,供注册位置回查源码字节下标)。
fn line_starts(source: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut offset = 0usize;
    for line in source.split('\n') {
        starts.push(offset);
        offset = offset.saturating_add(line.len()).saturating_add(1);
    }
    starts
}

/// 一行里所有 `"name": "<tool>"` 的注册名与键在行内的字节偏移。
fn registered_names(line: &str) -> Vec<(String, usize)> {
    const KEY: &str = "\"name\"";
    let mut names = Vec::new();
    let mut index = 0usize;
    while let Some(offset) = line.get(index..).and_then(|rest| rest.find(KEY)) {
        let at = index.saturating_add(offset);
        let mut cursor = skip_spaces(line, at + KEY.len());
        if line.as_bytes().get(cursor) == Some(&b':') {
            cursor = skip_spaces(line, cursor + 1);
            if let Some(literal) = text::read_string_literal(line, cursor)
                && is_tool_name(&literal.value)
            {
                names.push((literal.value, at));
            }
        }
        index = at.saturating_add(KEY.len());
    }
    names
}

// ---- 工具对象元数据(description / inputSchema) ---------------------------

/// 一个对象的顶层字段:键名与值在源码中的字节区间 `[start, end)`。
struct ObjectField {
    key: String,
    value: (usize, usize),
}

/// 读取注册工具对象的 `description` 首行与 `inputSchema` 紧凑签名。
fn tool_metadata(source: &str, offset: usize) -> (Option<String>, Option<String>) {
    let Some(open) = enclosing_object_open(source, offset) else {
        return (None, None);
    };
    let Some(fields) = object_fields(source, open) else {
        return (None, None);
    };
    let description = fields
        .iter()
        .find(|field| field.key == "description")
        .and_then(|field| string_field(source, field.value));
    let doc = description.as_deref().and_then(text::first_line_doc);
    let signature = fields
        .iter()
        .find(|field| field.key == "inputSchema")
        .and_then(|field| input_schema_signature(source, field.value));
    (doc, signature)
}

/// 从 `inputSchema.properties` 顶层字段与 `required` 合成 `{ path*, limit, scope }`。
fn input_schema_signature(source: &str, range: (usize, usize)) -> Option<String> {
    let (start, _) = trim_range(source, range);
    if source.as_bytes().get(start) != Some(&b'{') {
        return None;
    }
    let fields = object_fields(source, start)?;
    let properties = fields.iter().find(|field| field.key == "properties")?;
    let (properties_start, _) = trim_range(source, properties.value);
    if source.as_bytes().get(properties_start) != Some(&b'{') {
        return None;
    }
    let property_fields = object_fields(source, properties_start)?;
    if property_fields.is_empty() {
        return None;
    }
    let required: BTreeSet<String> = fields
        .iter()
        .find(|field| field.key == "required")
        .map(|field| array_strings(source, field.value).into_iter().collect())
        .unwrap_or_default();
    let mut rendered: Vec<String> = Vec::with_capacity(property_fields.len());
    for field in property_fields {
        if required.contains(&field.key) {
            rendered.push(format!("{}*", field.key));
        } else {
            rendered.push(field.key);
        }
    }
    Some(format!("{{ {} }}", rendered.join(", ")))
}

/// 取对象字段里的字符串值(支持 JSON 转义与模板串原文)。
fn string_field(source: &str, range: (usize, usize)) -> Option<String> {
    let (start, end) = trim_range(source, range);
    if start >= end {
        return None;
    }
    let literal = text::read_string_literal(source, start)?;
    if literal.end > end {
        return None;
    }
    let raw = source.get(literal.start..literal.end)?;
    if raw.starts_with('"') {
        return serde_json::from_str::<String>(raw)
            .ok()
            .or(Some(literal.value));
    }
    Some(literal.value)
}

/// 取数组字面量里的字符串元素(按出现顺序)。
fn array_strings(source: &str, range: (usize, usize)) -> Vec<String> {
    let (start, end) = trim_range(source, range);
    if source.as_bytes().get(start) != Some(&b'[') {
        return Vec::new();
    }
    let mut values = Vec::new();
    let mut index = start + 1;
    while index < end {
        index = skip_trivia(source, index, end);
        let Some(byte) = source.as_bytes().get(index).copied() else {
            break;
        };
        if byte == b']' {
            break;
        }
        if byte == b',' {
            index += 1;
            continue;
        }
        if matches!(byte, b'"' | b'\'' | b'`') {
            let Some(literal) = text::read_string_literal(source, index) else {
                break;
            };
            if literal.end > end {
                break;
            }
            let raw = source.get(literal.start..literal.end).unwrap_or("");
            let value = if raw.starts_with('"') {
                serde_json::from_str::<String>(raw).unwrap_or(literal.value)
            } else {
                literal.value
            };
            values.push(value);
            index = literal.end;
            continue;
        }
        index += 1;
    }
    values
}

/// 跳过空白与 `//`/`/* */` 注释。
fn skip_trivia(source: &str, mut index: usize, limit: usize) -> usize {
    let bytes = source.as_bytes();
    loop {
        while index < limit && bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        if index + 1 < limit && bytes[index] == b'/' && bytes[index + 1] == b'/' {
            while index < limit && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if index + 1 < limit && bytes[index] == b'/' && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < limit {
                if bytes[index] == b'*' && bytes[index + 1] == b'/' {
                    index += 2;
                    break;
                }
                index += 1;
            }
            continue;
        }
        return index;
    }
}

/// 去掉区间首尾空白。
fn trim_range(source: &str, (start, end): (usize, usize)) -> (usize, usize) {
    let bytes = source.as_bytes();
    let mut start = start.min(bytes.len());
    let mut end = end.min(bytes.len()).max(start);
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    (start, end)
}

/// 找到包含 `offset` 的最内层 `{` 位置(跳过字符串/注释/字符字面量)。
fn enclosing_object_open(source: &str, offset: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let limit = offset.min(bytes.len());
    let mut stack: Vec<usize> = Vec::new();
    let mut index = 0usize;
    while index < limit {
        let byte = bytes[index];
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            while index < limit && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index + 1 < limit && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(limit);
            continue;
        }
        if byte == b'"' || byte == b'`' {
            index = skip_quoted(source, index).unwrap_or(limit).min(limit);
            continue;
        }
        if byte == b'\'' {
            if bytes.get(index + 1) == Some(&b'\\') || bytes.get(index + 2) == Some(&b'\'') {
                index = (index + 3).min(limit);
            } else {
                index += 1;
            }
            continue;
        }
        if byte == b'{' {
            stack.push(index);
        } else if byte == b'}' {
            stack.pop();
        }
        index += 1;
    }
    stack.last().copied()
}

/// 跳过一个 `"` 或 `` ` `` 引号串,返回闭合引号后的下标。
fn skip_quoted(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let quote = *bytes.get(start)?;
    let mut index = start + 1;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' {
            let next = source.get(index + 1..)?.chars().next()?;
            index += 1 + next.len_utf8();
            continue;
        }
        if byte == quote {
            return Some(index + 1);
        }
        let len = source
            .get(index..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, char::len_utf8);
        index += len;
    }
    None
}

/// 解析 `open` 处 `{ … }` 的顶层字段(键 → 值区间)。
fn object_fields(source: &str, open: usize) -> Option<Vec<ObjectField>> {
    if source.as_bytes().get(open) != Some(&b'{') {
        return None;
    }
    let len = source.len();
    let mut fields = Vec::new();
    let mut cursor = open + 1;
    loop {
        cursor = skip_trivia(source, cursor, len);
        let byte = *source.as_bytes().get(cursor)?;
        if byte == b'}' {
            return Some(fields);
        }
        if byte == b',' {
            cursor += 1;
            continue;
        }
        if byte != b'"' {
            return None;
        }
        let key_literal = text::read_string_literal(source, cursor)?;
        let key = unescape_json_string(&key_literal.value).unwrap_or(key_literal.value);
        cursor = skip_trivia(source, key_literal.end, len);
        if *source.as_bytes().get(cursor)? != b':' {
            return None;
        }
        cursor = skip_trivia(source, cursor + 1, len);
        let value_start = cursor;
        let value_end = scan_value_end(source, cursor)?;
        fields.push(ObjectField {
            key,
            value: (value_start, value_end),
        });
        cursor = value_end;
    }
}

/// 键/短字符串的 JSON 反转义(失败时保留原文)。
fn unescape_json_string(value: &str) -> Option<String> {
    let mut quoted = String::with_capacity(value.len().saturating_add(2));
    quoted.push('"');
    quoted.push_str(value);
    quoted.push('"');
    serde_json::from_str::<String>(&quoted).ok()
}

/// 扫描一个值的结束位置(顶层 `,` 或外层 `}`);嵌套括号与字符串内部不切。
fn scan_value_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut index = start;
    let mut depth = 0i32;
    while index < len {
        let byte = bytes[index];
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            while index < len && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index + 1 < len && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(len);
            continue;
        }
        if byte == b'"' || byte == b'`' {
            index = skip_quoted(source, index)?;
            continue;
        }
        match byte {
            b'{' | b'[' | b'(' => {
                depth += 1;
                index += 1;
            }
            b'}' | b']' | b')' => {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
                index += 1;
            }
            b',' if depth == 0 => return Some(index),
            _ => index += 1,
        }
    }
    Some(len)
}

/// 一行里所有 `"<tool>" => …` 的分发臂名。
fn dispatch_arms(line: &str) -> Vec<(String, Option<String>)> {
    let mut arms = Vec::new();
    let bytes = line.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'"' && bytes[index] != b'\'' {
            index += text_char_len(line, index);
            continue;
        }
        let Some(literal) = text::read_string_literal(line, index) else {
            index += 1;
            continue;
        };
        let after = skip_spaces(line, literal.end);
        if line.get(after..).is_some_and(|rest| rest.starts_with("=>"))
            && is_tool_name(&literal.value)
        {
            let handler = line
                .get(after + 2..)
                .and_then(dispatch_handler)
                .map(|(name, _)| name);
            arms.push((literal.value, handler));
        }
        index = literal.end;
    }
    arms
}

/// 分发臂右侧的具名处理函数(`trace_path_tool(…)` → `trace_path_tool`)。
///
/// 只接受"标识符 + `(`"的形式;闭包/表达式返回 `None`,由调用方回退到分发器。
fn dispatch_handler(rest: &str) -> Option<(String, usize)> {
    let rest = rest.trim_start();
    let (name, end) = text::read_ident(rest, 0)?;
    let after = text::skip_trivia(rest, end);
    (rest.as_bytes().get(after) == Some(&b'(')).then(|| (name.to_string(), after))
}

/// 跳过空格与制表符(物理行内不需要跨行)。
fn skip_spaces(line: &str, mut index: usize) -> usize {
    let bytes = line.as_bytes();
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t' | b'\r') {
        index += 1;
    }
    index
}

/// 工具名形态:小写字母开头,只含小写字母/数字/`_`/`-`/`.`。
fn is_tool_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '-' | '.')
        })
}

/// 当前字节处的字符长度。
fn text_char_len(text: &str, index: usize) -> usize {
    text.get(index..)
        .and_then(|rest| rest.chars().next())
        .map_or(1, char::len_utf8)
}
