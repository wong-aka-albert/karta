//! 极薄的 tree-sitter 原语层(库,不是框架)。
//!
//! 本文件只提供七件事:解析、取具名子节点、1 基行号、结束行、读文本、
//! 读可选文本、抽单行签名。**没有**遍历骨架、没有语言判断、没有任何 grammar 依赖——
//! 语法常量由各语言 crate 自己传进来。
//!
//! 纪律(见 `docs/lang-extractors-split-plan.md` §0):
//! - 只依赖 `karta-model` 与 `tree-sitter`;
//! - 不得出现语言名、AST 节点种类字符串或 `karta_model::Language` 分支;
//! - 非测试源码 ≤ 250 行。

#![forbid(unsafe_code)]

use karta_model::{KartaError, Result};
use tree_sitter::Parser;

pub use tree_sitter::{Language as TsLanguage, Node as TsNode, Tree};

/// 用调用方传入的 grammar 解析单段源码;失败返回 [`KartaError::Unsupported`]。
pub fn parse(grammar: TsLanguage, path: &str, source: &str) -> Result<Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&grammar)
        .map_err(|error| KartaError::Unsupported(format!("{path}: 语法加载失败: {error:?}")))?;
    parser.parse(source, None).ok_or_else(|| {
        KartaError::Unsupported(format!("{path}: tree-sitter 无法解析(源码为空或超出限制)"))
    })
}

/// 节点的全部具名子节点。
pub fn named_children<'tree>(node: TsNode<'tree>) -> Vec<TsNode<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

/// 节点起始行(1 基)。
pub fn line_of(node: TsNode<'_>) -> u32 {
    node.start_position().row as u32 + 1
}

/// 节点结束行(1 基,至少等于起始行)。
pub fn end_line_of(node: TsNode<'_>) -> u32 {
    (node.end_position().row as u32 + 1).max(line_of(node))
}

/// 读取节点源码文本并 trim,非 UTF-8 或空串返回 `None`。
pub fn text_opt(node: TsNode<'_>, source: &str) -> Option<String> {
    let text = text_of(node, source);
    (!text.is_empty()).then_some(text)
}

/// 读取节点源码文本并 trim,失败返回空串。
pub fn text_of(node: TsNode<'_>, source: &str) -> String {
    node.utf8_text(source.as_bytes())
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 抽取单行签名。
///
/// 取 `node` 起点到 `value`/`node` 的 `body` 字段(无 body 则到节点末尾)的源码,
/// 折叠成单行后按 `max_chars` 收口:
/// - `Some(160)`:超出时截断并追加 `"..."`,并且无 body 时在首个 `{` / `;` 处收口
///   (JS/TS/Py/Cpp/Java/Go 当前口径);
/// - `None`:不截断、不在 `;` 处收口,只折叠空白并去掉尾随 `{`
///   (Rust 当前口径,`fn f();` 的签名就是 `fn f();`)。
pub fn signature_of(
    node: TsNode<'_>,
    value: Option<TsNode<'_>>,
    source: &str,
    max_chars: Option<usize>,
) -> Option<String> {
    let start = node.start_byte();
    let body_start = value
        .and_then(|val| {
            val.child_by_field_name("body")
                .map(|body| body.start_byte())
        })
        .or_else(|| {
            node.child_by_field_name("body")
                .map(|body| body.start_byte())
        });
    let mut end = body_start
        .unwrap_or_else(|| node.end_byte())
        .min(source.len());
    if start >= end {
        return None;
    }
    if body_start.is_none()
        && max_chars.is_some()
        && let Some(offset) = source.get(start..end)?.find(['{', ';'])
    {
        end = start + offset;
    }
    single_line(source.get(start..end)?, max_chars)
}

/// 折叠空白成单行并按上限截断(纯文本,便于不依赖 grammar 单测)。
fn single_line(header: &str, max_chars: Option<usize>) -> Option<String> {
    let header = header.trim();
    if header.is_empty() {
        return None;
    }
    let collapsed = header.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some(max) = max_chars else {
        return Some(collapsed.trim_end_matches('{').trim().to_string());
    };
    let mut chars = collapsed.chars();
    let limited: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        Some(format!("{limited}..."))
    } else {
        Some(limited)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_whitespace_and_keeps_full_header() {
        assert_eq!(
            single_line("fn f(\n    a: u32,\n) -> u32", None).as_deref(),
            Some("fn f( a: u32, ) -> u32")
        );
    }

    #[test]
    fn none_keeps_trailing_semicolon_and_trims_brace() {
        assert_eq!(single_line("fn f();", None).as_deref(), Some("fn f();"));
        assert_eq!(single_line("fn f() {", None).as_deref(), Some("fn f()"));
    }

    #[test]
    fn some_limits_and_marks_truncation() {
        let long = "function f(aaaaaaaaaa, bbbbbbbbbb, cccccccccc)";
        let out = single_line(long, Some(10)).unwrap_or_default();
        assert_eq!(out, "function f...");
        assert_eq!(single_line("short", Some(10)).as_deref(), Some("short"));
    }

    #[test]
    fn empty_header_is_none() {
        assert!(single_line("   \n\t ", Some(10)).is_none());
        assert!(single_line("", None).is_none());
    }
}
