//! `.proto`(Protobuf IDL)轻量词法扫描:`package`、`service` 与 `rpc`。
//!
//! 本文件包含:
//! - [`extract`] —`.proto` 源码 → 端点分片;
//! - [`tokenize`] —跳过注释/字符串/数字的最小词法器;
//! - `package`/`service`/`rpc` 的作用域跟踪。
//!
//! 只认静态声明:`rpc` 必须落在某个 `service` 花括号里,服务端方法名必须紧跟
//! `rpc`,任何读不全的声明都跳过。不做 import 解析、不做字段/消息建模(2A 不需要)。

use karta_index::{FileFragment, rpc_endpoint_id};

use crate::support::builder::Builder;
use crate::support::text;

/// 一个词法单元。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    /// 标识符/数字之外的关键字串(`package`/`service`/`rpc` 等)。
    Word,
    /// 单字符标点。
    Punct(char),
}

/// 带行号的词法单元。
#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    kind: TokenKind,
    line: u32,
}

impl Token<'_> {
    fn is_word(&self, word: &str) -> bool {
        self.kind == TokenKind::Word && self.text == word
    }

    fn is_punct(&self, punct: char) -> bool {
        self.kind == TokenKind::Punct(punct)
    }
}

/// 解析一个 `.proto` 文件。
pub(crate) fn extract(path: &str, source: &str) -> FileFragment {
    let tokens = tokenize(source);
    let mut builder = Builder::new(path, &[]);
    let package = package_name(&tokens);
    let mut depth = 0usize;
    let mut service: Option<(String, usize)> = None;
    let mut pending_service: Option<String> = None;
    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens[index];
        if token.is_word("service") {
            if let Some(next) = tokens.get(index + 1)
                && next.kind == TokenKind::Word
            {
                pending_service = Some(next.text.to_string());
                index += 1;
            }
        } else if token.is_punct('{') {
            depth += 1;
            if let Some(name) = pending_service.take() {
                service = Some((name, depth));
            }
        } else if token.is_punct('}') {
            if service.as_ref().is_some_and(|(_, body)| depth <= *body) {
                service = None;
            }
            depth = depth.saturating_sub(1);
        } else if token.is_word("rpc")
            && let Some(service) = service.as_ref()
            && let Some(next) = tokens.get(index + 1)
            && next.kind == TokenKind::Word
        {
            let qualified = if package.is_empty() {
                service.0.clone()
            } else {
                format!("{package}.{}", service.0)
            };
            if let Some(id) = rpc_endpoint_id(&qualified, next.text) {
                let details = rpc_details(&tokens, index, source);
                builder.endpoint_with_meta(
                    &id,
                    next.line,
                    details.signature.as_deref(),
                    details.doc.as_deref(),
                    details.deprecated,
                );
            }
            index += 1;
        }
        index += 1;
    }
    builder.finish()
}

/// 单个 `rpc` 声明提取到的元数据。
#[derive(Debug, Default)]
struct RpcDetails {
    /// `(Req) -> Resp`(忽略 `stream` 修饰,读不全返回 `None`)。
    signature: Option<String>,
    /// 紧邻 `rpc` 上方连续 `//` 注释的首行。
    doc: Option<String>,
    /// `rpc` 块内显式写了 `option deprecated = true;`。
    deprecated: bool,
}

/// 从词法单元流里解析一个 `rpc` 的签名、块内废弃选项与上方注释。
fn rpc_details(tokens: &[Token<'_>], rpc_index: usize, source: &str) -> RpcDetails {
    let rpc_line = tokens.get(rpc_index).map_or(0, |token| token.line);
    let mut details = RpcDetails {
        doc: proto_doc_above(source, rpc_line),
        ..RpcDetails::default()
    };
    if !tokens
        .get(rpc_index + 2)
        .is_some_and(|token| token.is_punct('('))
    {
        return details;
    }
    let open_in_index = rpc_index + 2;
    let Some(close_in) = matching_paren(tokens, open_in_index) else {
        return details;
    };
    let input = rpc_type(&tokens[open_in_index + 1..close_in]);
    let mut cursor = close_in + 1;
    if !tokens
        .get(cursor)
        .is_some_and(|token| token.is_word("returns"))
    {
        return details;
    }
    cursor += 1;
    if !tokens.get(cursor).is_some_and(|token| token.is_punct('(')) {
        return details;
    }
    let Some(close_out) = matching_paren(tokens, cursor) else {
        return details;
    };
    let output = rpc_type(&tokens[cursor + 1..close_out]);
    if let (Some(input), Some(output)) = (input, output) {
        details.signature = Some(format!("({input}) -> {output}"));
    }
    cursor = close_out + 1;
    if !tokens.get(cursor).is_some_and(|token| token.is_punct('{')) {
        return details;
    }
    let mut depth = 1usize;
    let mut index = cursor + 1;
    while let Some(token) = tokens.get(index) {
        if token.is_punct('{') {
            depth += 1;
        } else if token.is_punct('}') {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                break;
            }
        } else if depth == 1
            && token.is_word("option")
            && tokens
                .get(index + 1)
                .is_some_and(|next| next.is_word("deprecated"))
            && tokens.get(index + 2).is_some_and(|next| next.is_punct('='))
            && tokens
                .get(index + 3)
                .is_some_and(|next| next.is_word("true"))
            && tokens.get(index + 4).is_some_and(|next| next.is_punct(';'))
        {
            details.deprecated = true;
        }
        index += 1;
    }
    details
}

/// 从 `open` 处的 `(` 找到配对的 `)` 下标。
fn matching_paren(tokens: &[Token<'_>], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.is_punct('(') {
            depth += 1;
        } else if token.is_punct(')') {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

/// 解析 `(stream? Type)` 括号内部的类型名;忽略 `stream` 关键字,读不全返回 `None`。
fn rpc_type(tokens: &[Token<'_>]) -> Option<String> {
    let mut tokens = tokens;
    if tokens.first().is_some_and(|token| token.is_word("stream")) {
        tokens = &tokens[1..];
    }
    if tokens.is_empty() {
        return None;
    }
    let mut name = String::new();
    for token in tokens {
        match token.kind {
            TokenKind::Word => name.push_str(token.text),
            TokenKind::Punct('.') => name.push('.'),
            TokenKind::Punct(_) => return None,
        }
    }
    let trimmed = name.trim_matches('.');
    (!trimmed.is_empty()).then(|| name.clone())
}

/// 取 `line` 正上方紧邻的连续 `//` 注释首行。
fn proto_doc_above(source: &str, line: u32) -> Option<String> {
    if line <= 1 {
        return None;
    }
    let lines: Vec<&str> = source.lines().collect();
    let mut index = usize::try_from(line - 2).ok()?;
    let mut collected: Vec<String> = Vec::new();
    while let Some(rest) = lines
        .get(index)
        .and_then(|line| line.trim_start().strip_prefix("//"))
    {
        collected.push(rest.trim_start_matches('/').trim().to_string());
        let Some(previous) = index.checked_sub(1) else {
            break;
        };
        index = previous;
    }
    collected.reverse();
    text::first_line_doc(&collected.join("\n"))
}

/// 取第一个 `package a.b.c;` 的包名;没有或读不全返回空串。
fn package_name(tokens: &[Token<'_>]) -> String {
    for (index, token) in tokens.iter().enumerate() {
        if !token.is_word("package") {
            continue;
        }
        let mut name = String::new();
        let mut cursor = index + 1;
        while let Some(next) = tokens.get(cursor) {
            if next.is_punct(';') {
                return name;
            }
            if next.kind != TokenKind::Word && !next.is_punct('.') {
                return String::new();
            }
            if next.is_punct('.') {
                name.push('.');
            } else {
                name.push_str(next.text);
            }
            cursor += 1;
        }
        return String::new();
    }
    String::new()
}

/// 最小词法器:跳过 `//`/`/* */` 注释、字符串与数字,只留下词与标点。
fn tokenize(source: &str) -> Vec<Token<'_>> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    let mut line = 1u32;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\n' {
            line = line.saturating_add(1);
            index += 1;
            continue;
        }
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index < bytes.len() {
                if bytes[index] == b'\n' {
                    line = line.saturating_add(1);
                }
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    index += 2;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if byte == b'"' || byte == b'\'' {
            let quote = byte;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    index += 2;
                    continue;
                }
                if bytes[index] == b'\n' {
                    line = line.saturating_add(1);
                }
                if bytes[index] == quote {
                    index += 1;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            if let Some(text) = source.get(start..index) {
                tokens.push(Token {
                    text,
                    kind: TokenKind::Word,
                    line,
                });
            }
            continue;
        }
        if byte.is_ascii_digit() {
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'.' | b'_'))
            {
                index += 1;
            }
            continue;
        }
        let ch = source.get(index..).and_then(|rest| rest.chars().next());
        let Some(ch) = ch else {
            break;
        };
        if index + ch.len_utf8() <= bytes.len() {
            tokens.push(Token {
                text: source.get(index..index + ch.len_utf8()).unwrap_or(""),
                kind: TokenKind::Punct(ch),
                line,
            });
        }
        index += ch.len_utf8();
    }
    tokens
}
