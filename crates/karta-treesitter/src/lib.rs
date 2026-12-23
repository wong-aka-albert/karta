//! 极薄的 tree-sitter 原语层(库,不是框架)。
//!
//! 本文件只提供极薄原语:解析、取具名子节点、1 基行号、结束行、读文本、
//! 读可选文本、抽单行签名、字段摘要的紧凑/截断。**没有**遍历骨架、没有语言判断、
//! 没有任何 grammar 依赖——语法常量由各语言 crate 自己传进来。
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

/// 文档摘要的字符上限(超出时截断并追加 `"..."`)。
pub const DOC_MAX_CHARS: usize = 160;

/// 把一段已去掉注释符号的文档文本规范化为单行首句摘要。
///
/// - 取首个非空段落(空行终止;JSDoc/JavaDoc 的 `@tag` 行终止);
/// - 折叠空白后只保留首句(英文 `.`/`!`/`?` 需后接空白或到串尾,中文 `。`/`！`/`？` 直接断句);
/// - 超过 [`DOC_MAX_CHARS`] 字符时截断并追加 `"..."`。
pub fn doc_summary(raw: &str) -> Option<String> {
    let mut paragraph = String::new();
    let mut started = false;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            if started {
                break;
            }
            continue;
        }
        if line.starts_with('@') {
            break;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(line);
        started = true;
    }
    if paragraph.is_empty() {
        return None;
    }
    let normalized = paragraph.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(truncate_doc(first_sentence(&normalized)))
}

/// 取规范化文本的首句(保留句末标点)。
fn first_sentence(text: &str) -> &str {
    for (index, ch) in text.char_indices() {
        if matches!(ch, '。' | '！' | '？') {
            return &text[..index + ch.len_utf8()];
        }
        if matches!(ch, '.' | '!' | '?') {
            let rest = &text[index + ch.len_utf8()..];
            if rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace) {
                return &text[..index + ch.len_utf8()];
            }
        }
    }
    text
}

/// 按 [`DOC_MAX_CHARS`] 截断文档摘要。
fn truncate_doc(text: &str) -> String {
    let mut chars = text.chars();
    let limited: String = chars.by_ref().take(DOC_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{limited}...")
    } else {
        limited
    }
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

/// 折叠空白为单空格;空串或全空白返回 `None`。
pub fn compact_text(text: &str) -> Option<String> {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!compact.is_empty()).then_some(compact)
}

/// 单个字段/变体类型文本:只折叠空白,不截断类型（类型是契约事实,不是展示摘要）。
pub fn compact_type_text(text: &str) -> Option<String> {
    compact_text(text)
}

/// 用 `", "` 连接完整字段/变体片段;空片段丢弃,无内容返回 `None`。
///
/// 不按字符数或字段数裁减:每个真实成员及其类型都原样保留,
/// 不追加人造省略号。展示端的尺寸由完整内容计算。
pub fn join_summary(items: &[String]) -> Option<String> {
    let parts: Vec<&str> = items
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(parts.join(", "))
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
    fn doc_summary_takes_first_sentence_and_stops_at_tags() {
        assert_eq!(
            doc_summary("Returns the user. Extra detail stays out.").as_deref(),
            Some("Returns the user.")
        );
        assert_eq!(
            doc_summary("\n\n第一行说明。第二句不要\n\n第二段").as_deref(),
            Some("第一行说明。")
        );
        assert_eq!(
            doc_summary("Find symbol\n@param query name\nmore").as_deref(),
            Some("Find symbol")
        );
        assert_eq!(doc_summary("   \n@deprecated use new"), None);
        let long = "a".repeat(DOC_MAX_CHARS + 5);
        let summary = doc_summary(&long).unwrap_or_default();
        assert!(summary.ends_with("..."));
        assert_eq!(summary.chars().count(), DOC_MAX_CHARS + 3);
    }

    #[test]
    fn empty_header_is_none() {
        assert!(single_line("   \n\t ", Some(10)).is_none());
        assert!(single_line("", None).is_none());
    }

    #[test]
    fn compact_text_collapses_whitespace() {
        assert_eq!(
            compact_text(" Vec<\n  String ,\n u32 > ").as_deref(),
            Some("Vec< String , u32 >")
        );
        assert_eq!(compact_text(" \n\t "), None);
    }

    #[test]
    fn compact_type_text_keeps_complete_long_type() {
        let long = format!("Vec<Option<{}>>", "类型".repeat(40));
        let out = compact_type_text(&long).unwrap_or_default();
        assert_eq!(out, long);
        assert!(!out.ends_with("..."));
        assert!(!out.contains(char::REPLACEMENT_CHARACTER));
        assert_eq!(compact_type_text("u32").as_deref(), Some("u32"));
    }

    #[test]
    fn join_summary_uses_comma_space_and_none_for_empty() {
        let items = vec!["id: u64".to_string(), "name: String".to_string()];
        assert_eq!(
            join_summary(&items).as_deref(),
            Some("id: u64, name: String")
        );
        assert_eq!(join_summary(&[]), None);
        assert_eq!(join_summary(&["".to_string(), "  ".to_string()]), None);
    }

    #[test]
    fn join_summary_keeps_every_field_without_artificial_ellipsis() {
        let items: Vec<String> = (0..40).map(|i| format!("field_{i:02}: String")).collect();
        let summary = join_summary(&items).unwrap_or_default();
        assert_eq!(summary, items.join(", "));
        assert!(!summary.ends_with("..."));
        for item in &items {
            assert!(summary.contains(item), "missing {item}: {summary}");
        }
    }

    #[test]
    fn join_summary_keeps_oversized_type_and_unicode_intact() {
        let item = format!("blob: Vec<{}>", "数".repeat(300));
        let summary = join_summary(std::slice::from_ref(&item)).unwrap_or_default();
        assert_eq!(summary, item);
        assert!(!summary.contains(char::REPLACEMENT_CHARACTER));
    }
}
