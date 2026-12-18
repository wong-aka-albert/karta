//! MCP 工具契约:`tools/list` 注册表 + 分发器匹配臂。
//!
//! 本文件包含:
//! - [`scan`] —Rust 源文件里的 MCP 工具契约扫描;
//! - [`registered_names`] —`"name": "<tool>"` 形式的注册名;
//! - [`dispatch_arms`] —`"<tool>" => …` 形式的分发臂(含具名处理函数)。
//!
//! 判定口径(必须同时满足,避免把普通字符串当工具):
//! 1. 文件里出现 `inputSchema` 或 `tools/list`,说明这是 MCP 工具注册/协议文件;
//! 2. 工具名既出现在 `"name": "<tool>"` 注册表里,又出现在 `"<tool>" =>` 分发臂里;
//! 3. 工具名符合 MCP 常见标识符形态(小写字母开头,只含小写字母/数字/`_`/`-`/`.`)。
//!
//! 只取交集意味着"只注册未分发"或"只写了一个字符串"都不会产出端点;同名工具重复
//! 注册时按首次出现行去重,永远一个 `endpoint:mcp:<name>`。

use std::collections::BTreeMap;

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
    let mut registered: BTreeMap<String, u32> = BTreeMap::new();
    let mut dispatched: BTreeMap<String, (u32, Option<String>)> = BTreeMap::new();
    for (line, text) in text::lines(file.source) {
        let trimmed = text.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        for name in registered_names(text) {
            registered.entry(name).or_insert(line);
        }
        for (name, handler) in dispatch_arms(text) {
            dispatched.entry(name).or_insert((line, handler));
        }
    }
    for (name, line) in registered {
        let Some((arm_line, handler)) = dispatched.get(&name) else {
            continue;
        };
        let Some(id) = mcp_endpoint_id(&name) else {
            continue;
        };
        builder.endpoint(&id, line, None);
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

/// 一行里所有 `"name": "<tool>"` 的注册名。
fn registered_names(line: &str) -> Vec<String> {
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
                names.push(literal.value);
            }
        }
        index = at.saturating_add(KEY.len());
    }
    names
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
