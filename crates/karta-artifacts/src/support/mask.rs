//! 源码遮蔽:把**多行字符串/块注释**的内容替换成空格(保留换行与行号)。
//!
//! 本文件包含:
//! - [`mask`] —按语言选择遮蔽策略,无需遮蔽时返回 `Cow::Borrowed`;
//! - [`mask_comments`] —只遮蔽注释、保留字符串内容(嵌入式 SQL 扫描用);
//! - [`mask_rust`] —Rust 原始字符串(`r"…"`、`r#"…"#`、`br#"…"#`)与嵌套块注释;
//! - [`mask_python`] —Python 三引号字符串;
//! - [`mask_block_comments`] —C 系语言的 `/* … */`。
//!
//! 为什么需要:契约扫描是行级词法而不是完整 AST。测试夹具、文档字符串里常出现
//! `.route("/x", get(h))`、`("GET", "/x") =>` 这类"长得像路由的文本";若不遮蔽,
//! 自举索引会把夹具当成真实端点。遮蔽只动多行结构,单行字符串与模板串保留,
//! 因为那正是 URL/路径参数的来源。
//!
//! [`mask_comments`] 是给数据提取用的另一档:嵌入式 SQL 本身就住在字符串里,
//! 所以只把注释换成空格,字符串(含 Rust raw string、Python 三引号)原样保留。

use std::borrow::Cow;

use karta_model::Language;

/// 遮蔽一个文件的非代码内容。
pub(crate) fn mask(language: Language, source: &str) -> Cow<'_, str> {
    match language {
        Language::Rust => mask_rust(source),
        Language::Python => mask_python(source),
        Language::TypeScript
        | Language::JavaScript
        | Language::Java
        | Language::Go
        | Language::Cpp => mask_block_comments(source),
        _ => Cow::Borrowed(source),
    }
}

/// 只遮蔽注释,保留字符串/模板/原始字符串内容。
///
/// 嵌入式 SQL 提取必须看到字面量正文,所以不能复用 [`mask`](会清空 raw/triple
/// string)。这里按语言把 `//`、`#`、`/* … */` 换成空格,换行与行号完全不变;
/// 字符串内部出现的注释标记不会被误伤。
pub(crate) fn mask_comments(language: Language, source: &str) -> Cow<'_, str> {
    match language {
        Language::Rust => mask_comments_rust(source),
        Language::Python => mask_comments_python(source),
        Language::TypeScript
        | Language::JavaScript
        | Language::Java
        | Language::Go
        | Language::Cpp => mask_comments_c(source),
        _ => Cow::Borrowed(source),
    }
}

/// Rust:`//` 行注释与可嵌套 `/* */` 块注释;字符串/字符字面量/raw string 原样跳过。
fn mask_comments_rust(source: &str) -> Cow<'_, str> {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                let end = source
                    .get(index..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(bytes.len(), |offset| index + offset);
                mask_range(&mut output, index, end);
                index = end;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let start = index;
                let mut depth = 1usize;
                let mut cursor = index + 2;
                while cursor < bytes.len() && depth > 0 {
                    if bytes[cursor] == b'/' && bytes.get(cursor + 1) == Some(&b'*') {
                        depth += 1;
                        cursor += 2;
                    } else if bytes[cursor] == b'*' && bytes.get(cursor + 1) == Some(&b'/') {
                        depth = depth.saturating_sub(1);
                        cursor += 2;
                    } else {
                        cursor += 1;
                    }
                }
                mask_range(&mut output, start, cursor);
                index = cursor;
            }
            b'"' => {
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index += 2;
                    } else if bytes[index] == b'"' {
                        index += 1;
                        break;
                    } else {
                        index += 1;
                    }
                }
            }
            b'\'' => {
                // 字符字面量或生命周期;单引号不跨行。
                index += 1;
                while index < bytes.len() && bytes[index] != b'\n' {
                    if bytes[index] == b'\\' {
                        index += 2;
                    } else if bytes[index] == b'\'' {
                        index += 1;
                        break;
                    } else {
                        index += 1;
                    }
                }
            }
            b'r' | b'b' | b'c' => {
                if let Some((_content_start, _content_end, next)) = rust_raw_string(bytes, index) {
                    index = next;
                } else {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    owned_or_borrowed(source, output)
}

/// Python:`#` 行注释;单行/三引号字符串原样跳过。
fn mask_comments_python(source: &str) -> Cow<'_, str> {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'#' => {
                let end = source
                    .get(index..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(bytes.len(), |offset| index + offset);
                mask_range(&mut output, index, end);
                index = end;
            }
            b'"' | b'\'' => {
                let quote = bytes[index];
                let triple = bytes.get(index..index + 3) == Some([quote, quote, quote].as_slice());
                if triple {
                    let terminator = [quote, quote, quote];
                    index = match find_bytes(bytes, index + 3, &terminator) {
                        Some(end) => end + 3,
                        None => bytes.len(),
                    };
                } else {
                    index += 1;
                    while index < bytes.len() && bytes[index] != b'\n' {
                        if bytes[index] == b'\\' {
                            index += 2;
                        } else if bytes[index] == quote {
                            index += 1;
                            break;
                        } else {
                            index += 1;
                        }
                    }
                }
            }
            _ => index += 1,
        }
    }
    owned_or_borrowed(source, output)
}

/// C 系语言:`//`/`/* */` 注释;单双引号与反引号字符串原样跳过。
fn mask_comments_c(source: &str) -> Cow<'_, str> {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                let end = source
                    .get(index..)
                    .and_then(|rest| rest.find('\n'))
                    .map_or(bytes.len(), |offset| index + offset);
                mask_range(&mut output, index, end);
                index = end;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let end = source
                    .get(index + 2..)
                    .and_then(|rest| rest.find("*/"))
                    .map_or(bytes.len(), |offset| index + 2 + offset + 2);
                mask_range(&mut output, index, end);
                index = end;
            }
            b'"' | b'\'' | b'`' => {
                let quote = bytes[index];
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index += 2;
                    } else if bytes[index] == quote {
                        index += 1;
                        break;
                    } else {
                        index += 1;
                    }
                }
            }
            _ => index += 1,
        }
    }
    owned_or_borrowed(source, output)
}

/// 通用块注释遮蔽(`/* … */`,不嵌套)。
fn mask_block_comments(source: &str) -> Cow<'_, str> {
    let bytes = source.as_bytes();
    let Some(start) = find_block_comment(bytes, 0) else {
        return Cow::Borrowed(source);
    };
    let mut output = bytes.to_vec();
    let mut index = start;
    while let Some(start) = find_block_comment(bytes, index) {
        let Some(offset) = source.get(start + 2..).and_then(|rest| rest.find("*/")) else {
            mask_range(&mut output, start + 2, bytes.len());
            break;
        };
        let end = start + 2 + offset;
        mask_range(&mut output, start + 2, end);
        index = end + 2;
    }
    owned_or_borrowed(source, output)
}

/// 找下一个不在字符串/行注释里的 `/*`。
fn find_block_comment(bytes: &[u8], from: usize) -> Option<usize> {
    let mut index = from;
    while index + 1 < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' => {
                let quote = bytes[index];
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index += 2;
                        continue;
                    }
                    if bytes[index] == quote {
                        index += 1;
                        break;
                    }
                    if bytes[index] == b'\n' {
                        break;
                    }
                    index += 1;
                }
            }
            b'/' if bytes[index + 1] == b'/' => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes[index + 1] == b'*' => return Some(index),
            _ => index += 1,
        }
    }
    None
}

/// Rust:原始字符串与嵌套块注释内容遮蔽。
fn mask_rust(source: &str) -> Cow<'_, str> {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let mut depth = 1usize;
                let mut cursor = index + 2;
                while cursor < bytes.len() && depth > 0 {
                    if bytes[cursor] == b'/' && bytes.get(cursor + 1) == Some(&b'*') {
                        depth += 1;
                        cursor += 2;
                    } else if bytes[cursor] == b'*' && bytes.get(cursor + 1) == Some(&b'/') {
                        depth = depth.saturating_sub(1);
                        cursor += 2;
                    } else {
                        if bytes[cursor] != b'\n' && bytes[cursor] != b'\r' {
                            mask_byte(&mut output, cursor);
                        }
                        cursor += 1;
                    }
                }
                index = cursor;
            }
            b'"' => {
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index += 2;
                    } else if bytes[index] == b'"' {
                        index += 1;
                        break;
                    } else {
                        index += 1;
                    }
                }
            }
            b'\'' => {
                // 字符字面量或生命周期;单引号不跨行。
                index += 1;
                while index < bytes.len() && bytes[index] != b'\n' {
                    if bytes[index] == b'\\' {
                        index += 2;
                    } else if bytes[index] == b'\'' {
                        index += 1;
                        break;
                    } else {
                        index += 1;
                    }
                }
            }
            b'r' | b'b' => {
                if let Some((content_start, content_end, next)) = rust_raw_string(bytes, index) {
                    mask_range(&mut output, content_start, content_end);
                    index = next;
                } else {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    owned_or_borrowed(source, output)
}

/// 识别 `r"…"` / `r#"…"#` / `br#"…"#`;返回 (内容起, 内容止, 结束后)。
pub(crate) fn rust_raw_string(bytes: &[u8], start: usize) -> Option<(usize, usize, usize)> {
    let mut cursor = start;
    if bytes.get(cursor) == Some(&b'b') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'r') {
        return None;
    }
    cursor += 1;
    let mut hashes = 0usize;
    while bytes.get(cursor) == Some(&b'#') {
        hashes += 1;
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let content_start = cursor + 1;
    let mut terminator = vec![b'"'];
    terminator.extend(std::iter::repeat_n(b'#', hashes));
    let end = find_bytes(bytes, content_start, &terminator)?;
    Some((content_start, end, end + terminator.len()))
}

/// Python:三引号字符串内容遮蔽。
fn mask_python(source: &str) -> Cow<'_, str> {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'#' => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'"' | b'\'' => {
                let quote = bytes[index];
                let triple = bytes.get(index..index + 3) == Some([quote, quote, quote].as_slice());
                if triple {
                    let content_start = index + 3;
                    let terminator = [quote, quote, quote];
                    let Some(end) = find_bytes(bytes, content_start, &terminator) else {
                        mask_range(&mut output, content_start, bytes.len());
                        break;
                    };
                    mask_range(&mut output, content_start, end);
                    index = end + 3;
                } else {
                    index += 1;
                    while index < bytes.len() && bytes[index] != b'\n' {
                        if bytes[index] == b'\\' {
                            index += 2;
                        } else if bytes[index] == quote {
                            index += 1;
                            break;
                        } else {
                            index += 1;
                        }
                    }
                }
            }
            _ => index += 1,
        }
    }
    owned_or_borrowed(source, output)
}

/// 在字节流里找一段标记。
fn find_bytes(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    let mut index = from;
    while index + needle.len() <= haystack.len() {
        if haystack.get(index..index + needle.len()) == Some(needle) {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// 把 `[start, end)` 里除换行外的字节替换成空格。
fn mask_range(output: &mut [u8], start: usize, end: usize) {
    let start = start.min(output.len());
    let end = end.min(output.len());
    if start >= end {
        return;
    }
    for byte in &mut output[start..end] {
        if !matches!(*byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
}

/// 单字节遮蔽(保留换行)。
fn mask_byte(output: &mut [u8], index: usize) {
    if let Some(byte) = output.get_mut(index)
        && !matches!(*byte, b'\n' | b'\r')
    {
        *byte = b' ';
    }
}

/// 有改动才重新构造字符串;非法 UTF-8(理论上不会发生)退回原文。
fn owned_or_borrowed(source: &str, output: Vec<u8>) -> Cow<'_, str> {
    match String::from_utf8(output) {
        Ok(masked) if masked == source => Cow::Borrowed(source),
        Ok(masked) => Cow::Owned(masked),
        Err(_) => Cow::Borrowed(source),
    }
}
