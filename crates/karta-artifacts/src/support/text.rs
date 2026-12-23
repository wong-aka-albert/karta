//! 行级词法工具:字符串/模板字面量、参数切分、调用点与逻辑行合并。
//!
//! 本文件包含:
//! - [`lines`] —物理行迭代(1 基行号);
//! - [`logical_lines`] —按括号/模板串平衡合并的多行逻辑行(URL 常在 `(` 的下一行);
//! - [`line_of_offset`] —逻辑行内的字节偏移 → 真实物理行号;
//! - [`Literal`]/[`read_string_literal`] —字符串与模板字面量(模板可跨行);
//! - [`Comments`] —行注释口径(Python 只认 `#`;`//` 在 Python 是整除运算符);
//! - [`CallSite`]/[`calls`]/[`calls_in`] —调用点识别(`recv.method(` 与裸 `fn(`);
//! - [`split_args`]/[`split_args_in`]/[`close_paren`]/[`close_paren_in`]/
//!   [`literal_arg`]/[`string_literals`] —参数与字面量;
//! - [`skip_trivia`]/[`read_ident`]/[`ident_chain`]/[`last_ident_segment`] —标识符辅助。
//!
//! 这里只做"看得见的字符"级判断,不猜语义:读不到完整字面量就返回 `None`,
//! 由调用方保守跳过。所有下标都是字节下标,推进时按 UTF-8 字符边界走。
//!
//! **注释口径**:`calls`/`split_args`/`close_paren`/`skip_trivia` 是不带语言的入口,
//! 只保留 C 系口径(`//` 与 `/* */` 是注释,`#` 不是)。已知语言的源码必须走
//! `*_in(language, …)`:`if n // 2:` 这类 Python 整除运算若按 `//` 注释截断,
//! 同一行的调用点会整条丢失、参数切分直接返回 `None`。

use karta_model::Language;

/// 文档摘要的字符上限(超出时截断并追加 `"..."`)。
pub(crate) const DOC_MAX_CHARS: usize = 160;

/// 取文本首个非空行、折叠空白并按 [`DOC_MAX_CHARS`] 截断。
///
/// OpenAPI `summary`/`description`、MCP 工具 `description` 与 proto `//` 注释都按
/// "首行"口径产出 `doc`;不编造、不跨行摘要。
pub(crate) fn first_line_doc(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let normalized = line.split_whitespace().collect::<Vec<_>>().join(" ");
        return Some(truncate_doc(&normalized));
    }
    None
}

/// 按 [`DOC_MAX_CHARS`] 截断文档摘要。
pub(crate) fn truncate_doc(text: &str) -> String {
    let mut chars = text.chars();
    let limited: String = chars.by_ref().take(DOC_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{limited}...")
    } else {
        limited
    }
}

/// 行注释口径:哪些标记开始一段行注释。
///
/// 必须由调用方按语言显式给出,不能在扫描里猜:Python 的 `//` 是整除运算符,
/// 而 Rust/Go/JS/Java 的 `//` 确实是注释;C 系的 `/* */` 在 Python 里根本不是注释。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Comments {
    /// `//` 开始行注释、`/* … */` 是块注释。
    slash: bool,
    /// `#` 开始行注释(Python)。
    hash: bool,
}

impl Comments {
    /// C 系口径:`//`、`/* */` 是注释,`#` 不是。历史上不带语言的入口就是这个行为。
    pub(crate) const SLASH: Self = Self {
        slash: true,
        hash: false,
    };

    /// 按语言取注释口径。
    pub(crate) fn of(language: Language) -> Self {
        match language {
            Language::Python => Self {
                slash: false,
                hash: true,
            },
            _ => Self::SLASH,
        }
    }

    /// `index` 处若是行注释起点,返回注释结束下标(停在 `\n` 之前;未到行尾则到串尾)。
    fn line_end(self, text: &str, index: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        let starts = match bytes.get(index).copied() {
            Some(b'/') => self.slash && bytes.get(index + 1) == Some(&b'/'),
            Some(b'#') => self.hash,
            _ => return None,
        };
        if !starts {
            return None;
        }
        Some(
            text.get(index..)
                .and_then(|rest| rest.find('\n'))
                .map_or(text.len(), |offset| index + offset),
        )
    }

    /// `index` 处是否有任意一种注释开始。
    fn is_comment_start(self, text: &str, index: usize) -> bool {
        self.line_end(text, index).is_some() || self.block_end(text, index).is_some()
    }

    /// 跳过一个注释,返回其后的下标。
    ///
    /// 块注释返回 `*/` 之后;行注释返回换行之后。注释一直到串尾时返回 `None`
    /// (调用方据此判断"结构已不可闭合",保持保守放弃)。
    fn skip_comment(self, text: &str, index: usize) -> Option<usize> {
        if let Some(end) = self.block_end(text, index) {
            return (end < text.len()).then_some(end);
        }
        let end = self.line_end(text, index)?;
        (end < text.len()).then(|| end.saturating_add(1))
    }

    /// `index` 处若是 `/* … */` 起点,返回块注释结束下标(未闭合则到串尾)。
    fn block_end(self, text: &str, index: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        if !self.slash || bytes.get(index) != Some(&b'/') || bytes.get(index + 1) != Some(&b'*') {
            return None;
        }
        Some(
            text.get(index + 2..)
                .and_then(|rest| rest.find("*/"))
                .map_or(text.len(), |offset| index + 2 + offset + 2),
        )
    }
}

/// 一行源码:1 基行号 + 去掉行尾 CR 的文本。
pub(crate) fn lines(source: &str) -> impl Iterator<Item = (u32, &str)> {
    source.split('\n').enumerate().map(|(index, text)| {
        let line = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
        (line, text.strip_suffix('\r').unwrap_or(text))
    })
}

/// 逻辑行内字节偏移对应的物理行号。
pub(crate) fn line_of_offset(text: &str, base_line: u32, offset: usize) -> u32 {
    let end = offset.min(text.len());
    let extra =
        u32::try_from(text.get(..end).unwrap_or("").matches('\n').count()).unwrap_or(u32::MAX);
    base_line.saturating_add(extra)
}

/// 一条逻辑行最多合并多少物理行(防止畸形源码把整文件拼成一行)。
const MAX_LOGICAL_LINES: usize = 40;

/// 把物理行按括号/模板串平衡合并成逻辑行。
///
/// 跨行调用(`` this.request(\n `/api/x`,\n) ``)必须合并后才能取到第一个参数;
/// 合并只跨"还没闭合"的括号/模板串,闭合即停,避免把相邻语句串起来。
pub(crate) fn logical_lines(source: &str) -> Vec<(u32, String)> {
    let physical: Vec<&str> = source
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let mut logical: Vec<(u32, String)> = Vec::new();
    let mut index = 0usize;
    while index < physical.len() {
        let start = index;
        let mut balance = Balance::new();
        let mut buffer = String::new();
        loop {
            buffer.push_str(physical.get(index).copied().unwrap_or(""));
            balance.advance(physical.get(index).copied().unwrap_or(""));
            index += 1;
            if !balance.is_open()
                || index >= physical.len()
                || index.saturating_sub(start) >= MAX_LOGICAL_LINES
            {
                break;
            }
            buffer.push('\n');
        }
        let line = u32::try_from(start.saturating_add(1)).unwrap_or(u32::MAX);
        logical.push((line, buffer));
    }
    logical
}

/// 一次括号/引号/模板串的扫描状态。
///
/// 只关心"这一行结束后还有没有没闭合的结构",不产出词法单元。
struct Balance {
    modes: Vec<Mode>,
    depth: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 模板串正文(React/TS 的 `` `…` ``)。
    Template,
    /// 模板串里 `${…}` 的表达式(花括号深度单独计)。
    TemplateExpr { braces: usize },
    /// `"`/`'` 字符串。
    Quote(u8),
    /// 块注释。
    BlockComment,
}

impl Balance {
    fn new() -> Self {
        Self {
            modes: Vec::new(),
            depth: 0,
        }
    }

    /// 是否还有没闭合的括号/模板串(需要继续合并下一行)。
    fn is_open(&self) -> bool {
        if self.depth > 0 {
            return true;
        }
        self.modes
            .iter()
            .any(|mode| matches!(mode, Mode::Template | Mode::TemplateExpr { .. }))
    }

    /// 推进一行。
    fn advance(&mut self, line: &str) {
        let bytes = line.as_bytes();
        let mut index = 0usize;
        while index < bytes.len() {
            let byte = bytes[index];
            match self.modes.last().copied() {
                None => match byte {
                    b'/' if bytes.get(index + 1) == Some(&b'/') => return,
                    b'/' if bytes.get(index + 1) == Some(&b'*') => {
                        self.modes.push(Mode::BlockComment);
                        index += 2;
                    }
                    b'"' | b'\'' => {
                        self.modes.push(Mode::Quote(byte));
                        index += 1;
                    }
                    b'`' => {
                        self.modes.push(Mode::Template);
                        index += 1;
                    }
                    b'(' | b'[' => {
                        self.depth += 1;
                        index += 1;
                    }
                    b')' | b']' => {
                        self.depth -= 1;
                        index += 1;
                    }
                    _ => index += char_len(line, index),
                },
                Some(Mode::Template) => match byte {
                    b'\\' => index += char_len(line, index + 1).saturating_add(1),
                    b'`' => {
                        self.modes.pop();
                        index += 1;
                    }
                    b'$' if bytes.get(index + 1) == Some(&b'{') => {
                        self.modes.push(Mode::TemplateExpr { braces: 0 });
                        index += 2;
                    }
                    _ => index += char_len(line, index),
                },
                Some(Mode::TemplateExpr { braces }) => match byte {
                    b'"' | b'\'' => {
                        self.modes.push(Mode::Quote(byte));
                        index += 1;
                    }
                    b'`' => {
                        self.modes.push(Mode::Template);
                        index += 1;
                    }
                    b'{' => {
                        if let Some(Mode::TemplateExpr { braces }) = self.modes.last_mut() {
                            *braces += 1;
                        }
                        index += 1;
                    }
                    b'}' => {
                        if braces == 0 {
                            self.modes.pop();
                        } else if let Some(Mode::TemplateExpr { braces }) = self.modes.last_mut() {
                            *braces = braces.saturating_sub(1);
                        }
                        index += 1;
                    }
                    b'(' | b'[' => {
                        self.depth += 1;
                        index += 1;
                    }
                    b')' | b']' => {
                        self.depth -= 1;
                        index += 1;
                    }
                    _ => index += char_len(line, index),
                },
                Some(Mode::Quote(quote)) => {
                    if byte == b'\\' {
                        index += char_len(line, index + 1).saturating_add(1);
                    } else if byte == quote {
                        self.modes.pop();
                        index += 1;
                    } else {
                        index += char_len(line, index);
                    }
                }
                Some(Mode::BlockComment) => match line.get(index..).unwrap_or("").find("*/") {
                    Some(offset) => {
                        self.modes.pop();
                        index += offset + 2;
                    }
                    None => return,
                },
            }
        }
    }
}

/// 当前字节处的字符长度(非法/末尾按 1 计)。
fn char_len(text: &str, index: usize) -> usize {
    text.get(index..)
        .and_then(|rest| rest.chars().next())
        .map_or(1, char::len_utf8)
}

/// 一个字符串/模板字面量:内容(原样,不解转义)、起始与结束字节下标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Literal {
    /// 字面量内容(引号之间;模板串保留 `${…}` 原文)。
    pub value: String,
    /// 起始下标(指向开引号)。
    pub start: usize,
    /// 结束下标(指向闭引号之后)。
    pub end: usize,
}

/// 读取一个字符串/模板字面量。
///
/// - `"…"`/`'…'` 不跨行:跨行说明是拼出来的或我们认错了,返回 `None`;
/// - `` `…` `` 允许跨行(模板串里的 `${…}` 按嵌套花括号跳过),
///   内容保留 `${…}` 原文,路径归一化时整段参数会变成 `{param}`;
/// - 转义序列原样保留:路径里出现反斜杠会被 `canonical_http_path` 拒绝。
pub(crate) fn read_string_literal(text: &str, start: usize) -> Option<Literal> {
    match *text.as_bytes().get(start)? {
        b'"' | b'\'' => read_quoted(text, start, text.as_bytes()[start]),
        b'`' => read_template(text, start),
        _ => None,
    }
}

/// 单行引号字符串。
fn read_quoted(text: &str, start: usize, quote: u8) -> Option<Literal> {
    let bytes = text.as_bytes();
    let mut index = start + 1;
    let mut value = String::new();
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' {
            value.push('\\');
            let next = text.get(index + 1..)?.chars().next()?;
            value.push(next);
            index += 1 + next.len_utf8();
            continue;
        }
        if byte == quote {
            return Some(Literal {
                value,
                start,
                end: index + 1,
            });
        }
        if byte == b'\n' {
            return None;
        }
        let ch = text.get(index..)?.chars().next()?;
        value.push(ch);
        index += ch.len_utf8();
    }
    None
}

/// 模板串(可跨行)。`${…}` 内部可能有字符串、嵌套模板与花括号。
fn read_template(text: &str, start: usize) -> Option<Literal> {
    #[derive(Clone, Copy)]
    enum Mode {
        Text,
        Expr { braces: usize },
        Quote(u8),
    }
    let bytes = text.as_bytes();
    let mut stack = vec![Mode::Text];
    let mut index = start + 1;
    let mut value = String::new();
    while index < bytes.len() {
        let byte = bytes[index];
        match *stack.last()? {
            Mode::Text => match byte {
                b'\\' => {
                    let next = text.get(index + 1..)?.chars().next()?;
                    value.push('\\');
                    value.push(next);
                    index += 1 + next.len_utf8();
                }
                b'`' => {
                    stack.pop();
                    if stack.is_empty() {
                        return Some(Literal {
                            value,
                            start,
                            end: index + 1,
                        });
                    }
                    value.push('`');
                    index += 1;
                }
                b'$' if bytes.get(index + 1) == Some(&b'{') => {
                    stack.push(Mode::Expr { braces: 0 });
                    value.push('$');
                    value.push('{');
                    index += 2;
                }
                _ => {
                    let ch = text.get(index..)?.chars().next()?;
                    value.push(ch);
                    index += ch.len_utf8();
                }
            },
            Mode::Expr { braces } => match byte {
                b'"' | b'\'' => {
                    stack.push(Mode::Quote(byte));
                    value.push(byte as char);
                    index += 1;
                }
                b'`' => {
                    stack.push(Mode::Text);
                    value.push('`');
                    index += 1;
                }
                b'{' => {
                    if let Some(Mode::Expr { braces }) = stack.last_mut() {
                        *braces += 1;
                    }
                    value.push('{');
                    index += 1;
                }
                b'}' => {
                    value.push('}');
                    index += 1;
                    if braces == 0 {
                        stack.pop();
                    } else if let Some(Mode::Expr { braces }) = stack.last_mut() {
                        *braces = braces.saturating_sub(1);
                    }
                }
                _ => {
                    let ch = text.get(index..)?.chars().next()?;
                    value.push(ch);
                    index += ch.len_utf8();
                }
            },
            Mode::Quote(quote) => {
                if byte == b'\\' {
                    let next = text.get(index + 1..)?.chars().next()?;
                    value.push('\\');
                    value.push(next);
                    index += 1 + next.len_utf8();
                } else {
                    let ch = text.get(index..)?.chars().next()?;
                    value.push(ch);
                    index += ch.len_utf8();
                    if byte == quote {
                        stack.pop();
                    }
                }
            }
        }
    }
    None
}

/// 跳过空白、行注释与块注释(C 系口径:`//` 与 `/* */`)。
pub(crate) fn skip_trivia(text: &str, index: usize) -> usize {
    skip_trivia_with(Comments::SLASH, text, index)
}

fn skip_trivia_with(comments: Comments, text: &str, mut index: usize) -> usize {
    let bytes = text.as_bytes();
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if let Some(end) = comments.line_end(text, index) {
            if end >= bytes.len() {
                return text.len();
            }
            index = end.saturating_add(1);
            continue;
        }
        if let Some(end) = comments.block_end(text, index) {
            if end >= bytes.len() {
                return text.len();
            }
            index = end;
            continue;
        }
        return index;
    }
}

/// 读取一个标识符,返回文本与结束下标。
pub(crate) fn read_ident(text: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let first = *bytes.get(start)?;
    if !(first.is_ascii_alphabetic() || matches!(first, b'_' | b'$')) {
        return None;
    }
    let mut end = start + 1;
    while let Some(byte) = bytes.get(end) {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') {
            end += 1;
        } else {
            break;
        }
    }
    Some((text.get(start..end)?, end))
}

/// 是否为合法标识符(含 `_`/`$`)。
pub(crate) fn is_ident(text: &str) -> bool {
    read_ident(text, 0).is_some_and(|(ident, end)| end == text.len() && ident == text)
}

/// 按顶层逗号切分调用参数,返回去除首尾空白的 `[start, end)` 区间。
///
/// 括号/方括号/花括号与字符串以外的逗号才分隔参数;不闭合返回 `None`。
/// 这是不带语言的入口(C 系注释口径);已知语言请用 [`split_args_in`]。
pub(crate) fn split_args(text: &str, open: usize) -> Option<Vec<(usize, usize)>> {
    split_args_with(Comments::SLASH, text, open)
}

/// 按语言口径切分调用参数:Python 的 `//` 是运算符,不会把参数吞掉。
pub(crate) fn split_args_in(
    language: Language,
    text: &str,
    open: usize,
) -> Option<Vec<(usize, usize)>> {
    split_args_with(Comments::of(language), text, open)
}

fn split_args_with(comments: Comments, text: &str, open: usize) -> Option<Vec<(usize, usize)>> {
    if text.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut depth = 0usize;
    let mut start = open + 1;
    let mut index = open + 1;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'"' | b'\'' | b'`' => {
                let literal = read_string_literal(text, index)?;
                index = literal.end;
            }
            b'/' | b'#' if comments.is_comment_start(text, index) => {
                // 参数列表里的注释只可能"行尾注释 + 换行继续":到串尾还没换行
                // 说明括号不可能再闭合,和以前一样保守放弃。
                index = comments.skip_comment(text, index)?;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                index += 1;
            }
            b')' if depth == 0 => {
                push_span(text, start, index, &mut spans);
                return Some(spans);
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b',' if depth == 0 => {
                push_span(text, start, index, &mut spans);
                start = index + 1;
                index += 1;
            }
            _ => index += char_len(text, index),
        }
    }
    None
}

/// 追加一个非空参数区间。
fn push_span(text: &str, start: usize, end: usize, spans: &mut Vec<(usize, usize)>) {
    let span = text.get(start..end).map_or((start, end), |raw| {
        let leading = raw.len().saturating_sub(raw.trim_start().len());
        let trailing = raw.trim_end().len();
        (start + leading, start + trailing)
    });
    if span.0 < span.1 {
        spans.push(span);
    }
}

/// 找到与 `open` 处 `(` 配对的 `)` 下标(不含嵌套字符串里的括号)。
///
/// 不带语言的入口(C 系注释口径);已知语言请用 [`close_paren_in`]。
pub(crate) fn close_paren(text: &str, open: usize) -> Option<usize> {
    close_paren_with(Comments::SLASH, text, open)
}

/// 按语言口径找配对的 `)`。
pub(crate) fn close_paren_in(language: Language, text: &str, open: usize) -> Option<usize> {
    close_paren_with(Comments::of(language), text, open)
}

fn close_paren_with(comments: Comments, text: &str, open: usize) -> Option<usize> {
    if text.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'"' | b'\'' | b'`' => {
                let literal = read_string_literal(text, index)?;
                index = literal.end;
            }
            b'/' | b'#' if comments.is_comment_start(text, index) => {
                index = comments.skip_comment(text, index)?;
            }
            b'(' => {
                depth += 1;
                index += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                index += 1;
                if depth == 0 {
                    return Some(index - 1);
                }
            }
            _ => index += char_len(text, index),
        }
    }
    None
}

/// 参数区间必须**整段**就是一个字符串字面量(排除 `"/api" + x` 这类拼接)。
pub(crate) fn literal_arg(text: &str, span: (usize, usize)) -> Option<String> {
    let literal = read_string_literal(text, span.0)?;
    (literal.end == span.1).then_some(literal.value)
}

/// 收集一段文本里的全部字符串字面量(跳过注释,C 系口径)。
///
/// 用于 `methods = ["GET", "POST"]`、`RequestMethod` 列表这类小范围枚举;
/// 调用方负责先把范围收窄到关键字之后。已知语言请用 [`string_literals_in`]。
pub(crate) fn string_literals(text: &str) -> Vec<String> {
    collect_string_literals(Comments::SLASH, text)
}

/// 按语言口径收集字符串字面量(Python 的 `//` 不是注释)。
pub(crate) fn string_literals_in(language: Language, text: &str) -> Vec<String> {
    collect_string_literals(Comments::of(language), text)
}

fn collect_string_literals(comments: Comments, text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut values = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' | b'`' => match read_string_literal(text, index) {
                Some(literal) => {
                    values.push(literal.value);
                    index = literal.end;
                }
                None => index += 1,
            },
            b'/' | b'#' if comments.is_comment_start(text, index) => {
                index = comments.skip_comment(text, index).unwrap_or(text.len());
            }
            _ => index += char_len(text, index),
        }
    }
    values
}

/// 一个调用点:`接收者.方法(` 或裸 `函数(`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallSite {
    /// 方法/函数名。
    pub name: String,
    /// 接收链(不含分隔符),如 `this.http`、`axios`、`reqwest::Client`;裸调用为 `None`。
    pub receiver: Option<String>,
    /// 左括号下标。
    pub open: usize,
    /// 调用发生时已经打开的括号层数(切片内相对深度;顶层调用 = 0)。
    pub depth: usize,
}

impl CallSite {
    /// 接收链的最后一段(`this.http` → `http`,`a::b` → `b`)。
    pub(crate) fn receiver_tail(&self) -> Option<&str> {
        self.receiver.as_deref().map(|receiver| {
            receiver
                .rsplit(['.', ':'])
                .next()
                .filter(|tail| !tail.is_empty())
                .unwrap_or(receiver)
        })
    }
}

/// 扫描一行(或一条逻辑行)里的全部调用点(C 系注释口径)。
///
/// 跳过字符串/模板串与注释,所以 JSON 里的 `"get(...)"`、日志文案不会变成调用。
/// 已知语言请用 [`calls_in`]:Python 的 `//` 是整除运算符,不能当注释截断。
pub(crate) fn calls(text: &str) -> Vec<CallSite> {
    scan_calls(Comments::SLASH, text)
}

/// 按语言口径扫描调用点(Python 只把 `#` 当行注释)。
pub(crate) fn calls_in(language: Language, text: &str) -> Vec<CallSite> {
    scan_calls(Comments::of(language), text)
}

fn scan_calls(comments: Comments, text: &str) -> Vec<CallSite> {
    let bytes = text.as_bytes();
    let mut found: Vec<CallSite> = Vec::new();
    let mut index = 0usize;
    let mut depth = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'"' | b'\'' | b'`' => {
                match read_string_literal(text, index) {
                    Some(literal) => index = literal.end,
                    None => index += 1,
                }
                continue;
            }
            b'/' | b'#' if comments.is_comment_start(text, index) => {
                match comments.skip_comment(text, index) {
                    Some(next) => index = next,
                    None => break,
                }
                continue;
            }
            b'(' | b'[' | b'{' => {
                depth = depth.saturating_add(1);
                index += 1;
                continue;
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                index += 1;
                continue;
            }
            _ => {}
        }
        if (byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$'))
            && let Some((name, end)) = read_ident(text, index)
        {
            let mut after = skip_trivia_with(comments, text, end);
            // TS/Rust 泛型实参:`this.request<SourceResponse>(…)`。
            if bytes.get(after) == Some(&b'<')
                && let Some(generic_end) = skip_generic_args(text, after)
            {
                after = skip_trivia_with(comments, text, generic_end);
            }
            if bytes.get(after) == Some(&b'(') {
                found.push(CallSite {
                    name: name.to_string(),
                    receiver: receiver_before(text, index),
                    open: after,
                    depth,
                });
            }
            index = end;
            continue;
        }
        index += char_len(text, index);
    }
    found
}

/// 跳过 `request<SourceResponse>` 这类泛型实参,返回 `>` 之后的下标。
///
/// 只接受类型参数的常见字符;出现 `(`/`;`/`=` 等"表达式"字符或过长就放弃,
/// 避免把 `a < b && c > (d)` 误当成泛型调用。
pub(crate) fn skip_generic_args(text: &str, start: usize) -> Option<usize> {
    if text.as_bytes().get(start) != Some(&b'<') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut index = start;
    while index < bytes.len() && index.saturating_sub(start) <= 200 {
        let byte = bytes[index];
        match byte {
            b'<' => {
                depth += 1;
                index += 1;
            }
            b'>' => {
                depth = depth.saturating_sub(1);
                index += 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ if byte.is_ascii_alphanumeric()
                || byte.is_ascii_whitespace()
                || matches!(
                    byte,
                    b'_' | b'$' | b',' | b'.' | b':' | b'[' | b']' | b'?' | b'|' | b'&' | b'\''
                ) =>
            {
                index += 1;
            }
            _ => return None,
        }
    }
    None
}

/// 从调用名往前读接收链(`.` 或 `::` 分隔);裸调用返回 `None`。
pub(crate) fn receiver_before(text: &str, ident_start: usize) -> Option<String> {
    let mut end = ident_start;
    while end > 0 {
        let ch = text.get(..end)?.chars().next_back()?;
        if ch.is_whitespace() {
            end -= ch.len_utf8();
        } else {
            break;
        }
    }
    let operator = if end >= 2 && text.get(end - 2..end) == Some("::") {
        2
    } else if text.as_bytes().get(end.checked_sub(1)?) == Some(&b'.') {
        1
    } else {
        return None;
    };
    let chain_end = end - operator;
    let mut start = chain_end;
    while start > 0 {
        let ch = text.get(..start)?.chars().next_back()?;
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '.' | ':') {
            start -= ch.len_utf8();
        } else {
            break;
        }
    }
    let chain = text
        .get(start..chain_end)?
        .trim_matches(|c| matches!(c, '.' | ':'))
        .trim_end_matches(['!', '?']);
    (!chain.is_empty()).then(|| chain.to_string())
}

/// 把 `a::b::c` / `a.b.c` 解析成 `(限定路径, 最后一段)`。
///
/// 只接受纯标识符链:含括号/空白/运算符(`move || …`、`Arc::new(h)`)一律 `None`,
/// 交给调用方保守回退,不按表达式猜 handler。
pub(crate) fn ident_chain(text: &str) -> Option<(String, String)> {
    let mut text = text.trim();
    if let Some(index) = text.find("::<") {
        text = text.get(..index)?;
    }
    let text = text.trim_end_matches(['?', '!', ';', ',']).trim();
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return None;
    }
    let parts: Vec<&str> = text.split("::").flat_map(|part| part.split('.')).collect();
    if parts.is_empty() || parts.iter().any(|part| !is_ident(part)) {
        return None;
    }
    let name = parts.last()?.to_string();
    let qualifier = parts.get(..parts.len().saturating_sub(1))?.join("::");
    Some((qualifier, name))
}

/// 取表达式里最后一个标识符段(`api`、`routes()`、`self.router()` → `router`)。
pub(crate) fn last_ident_segment(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches([';', ',']);
    let head = text.split('(').next().unwrap_or(text).trim();
    let last = head.rsplit(['.', ':']).next()?.trim();
    is_ident(last).then(|| last.to_string())
}
