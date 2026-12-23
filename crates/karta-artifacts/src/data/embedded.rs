//! 源码嵌入式 SQL:字面量扫描 → SQL 动词预筛 → 占位符归一化 → AST 校验。
//!
//! 本文件包含:
//! - [`LiteralSpan`]/[`literals`] —按语言扫描普通/raw/triple/模板字符串,保留真实行号;
//! - [`db_calls`] —识别可核实的数据库调用上下文(方法调用、sqlx 宏、
//!   `diesel::sql_query` 这类带模块限定的自由函数);
//! - [`normalize_placeholders`] —把 `$1`/`?`/`:name`/`%(name)s`/`%s`/`@p0` 换成 `0`;
//! - [`looks_like_sql`] —SQL 动词边界预筛;
//! - [`scan`] —把通过三段门禁的字面量交给 [`super::sql`] 解析,只落读/写表引用。
//!
//! 为什么要有上下文门禁:日志/提示文案里出现 `select item from list` 时,它**恰好**
//! 是一条合法 SQL;只看 `sqlparser` 能不能解析就会造出 `item`/`list` 两张幽灵表。
//! 所以字面量必须同时是「已知数据库调用的直接字符串参数」或「sqlx 宏参数」才提取。
//!
//! 动态 SQL 的字符串拼接、`format!(…)` 参数、未闭合/跨行占位一律丢弃:拿不到表名
//! 就不猜,宁可漏边。`{}`/`${…}` 这类**值占位**会归一成 `0`:静态表名仍能识别,
//! 出现在表位置的占位会变成非法标识符,由 SQL 解析器自然否决。

use karta_index::SourceFile;
use karta_model::{DataRelationKind, Language};

use super::sql::{self};
use crate::support::builder::Builder;
use crate::support::mask;
use crate::support::text;

/// 一个字符串字面量:内容(不解转义)、字节范围与真实起始行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiteralSpan {
    /// 字面量内容(引号之间;模板串保留 `${…}` 原文)。
    pub value: String,
    /// 起始字节(含 `r`/`b`/`f` 等前缀)。
    pub start: usize,
    /// 结束字节(闭引号之后)。
    pub end: usize,
    /// 起始行(1 基)。
    pub line: u32,
}

/// 一个疑似数据库调用点(参数左括号位置即可定位实参)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DbCall {
    /// 参数左括号下标。
    open: usize,
}

/// 扫描一段(已遮蔽注释的)源码里的全部字符串字面量。
pub(crate) fn literals(language: Language, text: &str) -> Vec<LiteralSpan> {
    let mut found = Vec::new();
    let mut index = 0usize;
    let mut line = 1u32;
    while index < text.len() {
        if language == Language::Rust
            && text.as_bytes().get(index) == Some(&b'\'')
            && let Some(end) = rust_char_literal(text, index)
        {
            // Rust 字符字面量 `'\"'` 里的引号不是字符串起点;跳过整个字符字面量。
            index = end;
            continue;
        }
        let parsed = match language {
            Language::Rust => rust_literal(text, index),
            Language::Python => python_literal(text, index),
            Language::TypeScript | Language::JavaScript => js_literal(text, index),
            _ => None,
        };
        if let Some((start, value_start, value_end, end)) = parsed {
            let value = text.get(value_start..value_end).unwrap_or("").to_string();
            found.push(LiteralSpan {
                value,
                start,
                end,
                line,
            });
            line = line.saturating_add(
                u32::try_from(text.get(index..end).unwrap_or("").matches('\n').count())
                    .unwrap_or(u32::MAX),
            );
            index = end;
            continue;
        }
        let ch = text
            .get(index..)
            .and_then(|rest| rest.chars().next())
            .unwrap_or('\0');
        if ch == '\n' {
            line = line.saturating_add(1);
        }
        index = index.saturating_add(ch.len_utf8().max(1));
    }
    found
}

/// 识别 Rust 字符字面量(`'a'`、`'\n'`、`'"'`),返回结束后下标。
///
/// 生命周期(`'a` 后面没有闭引号)返回 `None`,按普通代码继续扫描。
fn rust_char_literal(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let mut cursor = start + 1;
    match bytes.get(cursor)? {
        b'\\' => {
            cursor += 1;
            if bytes.get(cursor) == Some(&b'u') && bytes.get(cursor + 1) == Some(&b'{') {
                let rest = text.get(cursor + 2..)?;
                let end = rest.find('}')?;
                cursor += 2 + end + 1;
            } else {
                let ch = text.get(cursor..)?.chars().next()?;
                cursor += ch.len_utf8();
            }
        }
        b'\'' => return None,
        b'\n' => return None,
        _ => {
            let ch = text.get(cursor..)?.chars().next()?;
            cursor += ch.len_utf8();
        }
    }
    (bytes.get(cursor) == Some(&b'\'')).then_some(cursor + 1)
}

/// Rust 字面量:`"…"`、`b"…"`、`r"…"`、`r#"…"#`、`br#"…"#`。
fn rust_literal(text: &str, start: usize) -> Option<(usize, usize, usize, usize)> {
    let bytes = text.as_bytes();
    match *bytes.get(start)? {
        b'"' => quoted(text, start, start, b'"', true),
        b'b' | b'c' => {
            if let Some((content_start, content_end, end)) = mask::rust_raw_string(bytes, start) {
                return Some((start, content_start, content_end, end));
            }
            if bytes.get(start + 1) == Some(&b'"') {
                quoted(text, start, start + 1, b'"', true)
            } else {
                None
            }
        }
        b'r' => {
            let (content_start, content_end, end) = mask::rust_raw_string(bytes, start)?;
            Some((start, content_start, content_end, end))
        }
        _ => None,
    }
}

/// Python 字面量:`"…"`/`'…'`/三引号,允许 `r`/`b`/`u`/`f` 前缀。
fn python_literal(text: &str, start: usize) -> Option<(usize, usize, usize, usize)> {
    let bytes = text.as_bytes();
    let mut cursor = start;
    let mut prefix = String::new();
    while prefix.len() < 2 {
        let byte = *bytes.get(cursor)?;
        if byte.is_ascii_alphabetic()
            && matches!(byte.to_ascii_lowercase(), b'r' | b'b' | b'u' | b'f')
        {
            prefix.push(byte.to_ascii_lowercase() as char);
            cursor += 1;
        } else {
            break;
        }
    }
    let prefix_ok = matches!(
        prefix.as_str(),
        "" | "r" | "b" | "u" | "f" | "br" | "rb" | "fr" | "rf"
    );
    if !prefix_ok {
        return None;
    }
    let quote = *bytes.get(cursor)?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let triple = bytes.get(cursor..cursor + 3) == Some([quote, quote, quote].as_slice());
    if triple {
        let terminator = [quote, quote, quote];
        let content_start = cursor + 3;
        let end = find_bytes(bytes, content_start, &terminator)?;
        return Some((start, content_start, end, end + 3));
    }
    quoted(text, start, cursor, quote, false)
}

/// JS/TS 字面量:`"…"`/`'…'`/`` `…` ``(模板串可跨行)。
fn js_literal(text: &str, start: usize) -> Option<(usize, usize, usize, usize)> {
    let bytes = text.as_bytes();
    match *bytes.get(start)? {
        b'"' | b'\'' => quoted(text, start, start, bytes[start], false),
        b'`' => {
            let mut index = start + 1;
            while index < bytes.len() {
                match bytes[index] {
                    b'\\' => index += 2,
                    b'`' => return Some((start, start + 1, index, index + 1)),
                    _ => index += 1,
                }
            }
            None
        }
        _ => None,
    }
}

/// 单行引号字符串(允许反斜杠转义,不跨行)。
fn quoted(
    text: &str,
    start: usize,
    quote_index: usize,
    quote: u8,
    allow_newline: bool,
) -> Option<(usize, usize, usize, usize)> {
    let bytes = text.as_bytes();
    let mut index = quote_index + 1;
    let value_start = index;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            byte if byte == quote => return Some((start, value_start, index, index + 1)),
            b'\n' if !allow_newline => return None,
            _ => index += 1,
        }
    }
    None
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

/// 找出可核实的数据库调用点;字符串内部不会被误当成调用。
fn db_calls(
    language: Language,
    code: &str,
    literals: &[LiteralSpan],
    source_has_sqlalchemy: bool,
) -> Vec<DbCall> {
    let bytes = code.as_bytes();
    let mut calls = Vec::new();
    let mut index = 0usize;
    let mut literal_index = 0usize;
    while index < bytes.len() {
        if let Some(literal) = literals.get(literal_index) {
            if index >= literal.end {
                literal_index += 1;
                continue;
            }
            if index >= literal.start {
                index = literal.end;
                literal_index += 1;
                continue;
            }
        }
        let byte = bytes[index];
        if byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$') {
            let Some((name, end)) = text::read_ident(code, index) else {
                index += 1;
                continue;
            };
            let receiver = text::receiver_before(code, index);
            let mut cursor = skip_space(code, end);
            let mut is_macro = false;
            if bytes.get(cursor) == Some(&b'!') {
                is_macro = true;
                cursor = skip_space(code, cursor + 1);
            }
            if bytes.get(cursor) == Some(&b'<')
                && let Some(after) = text::skip_generic_args(code, cursor)
            {
                cursor = skip_space(code, after);
            } else if bytes.get(cursor..cursor + 2) == Some(b"::")
                && bytes.get(cursor + 2) == Some(&b'<')
                && let Some(after) = text::skip_generic_args(code, cursor + 2)
            {
                cursor = skip_space(code, after);
            }
            if bytes.get(cursor) == Some(&b'(')
                && is_db_context(
                    language,
                    name,
                    receiver.as_deref(),
                    is_macro,
                    source_has_sqlalchemy,
                )
            {
                calls.push(DbCall { open: cursor });
            }
            index = end;
            continue;
        }
        index += char_len(code, index);
    }
    calls
}

/// 若 `index` 正好是某个字面量起点,返回它的结束下标。
fn literal_end_at(literals: &[LiteralSpan], index: usize) -> Option<usize> {
    literals
        .binary_search_by_key(&index, |literal| literal.start)
        .ok()
        .map(|position| literals[position].end)
}

/// 调用上下文判定(见文件头注释)。
fn is_db_context(
    language: Language,
    name: &str,
    receiver: Option<&str>,
    is_macro: bool,
    source_has_sqlalchemy: bool,
) -> bool {
    match language {
        Language::Rust => {
            if is_macro {
                return SQLX_MACROS.contains(&name)
                    && receiver.is_none_or(|module| module.starts_with("sqlx"));
            }
            let Some(module) = receiver else {
                return RUST_FREE.contains(&name);
            };
            let Some(head) = module.split("::").next() else {
                return false;
            };
            if DB_MODULES.contains(&head) {
                return RUST_DB_NAMES.contains(&name);
            }
            RUST_METHODS.contains(&name)
        }
        Language::TypeScript | Language::JavaScript => {
            receiver.is_some() && JS_METHODS.contains(&name)
        }
        Language::Python => {
            if receiver.is_some() {
                PY_METHODS.contains(&name)
            } else {
                name == "text" && source_has_sqlalchemy
            }
        }
        _ => false,
    }
}

/// sqlx 编译期 SQL 宏。
const SQLX_MACROS: &[&str] = &[
    "query",
    "query_as",
    "query_scalar",
    "query_unchecked",
    "query_file",
    "query_file_as",
];

/// 可核实的 Rust 数据库模块限定。
const DB_MODULES: &[&str] = &[
    "sqlx",
    "diesel",
    "rusqlite",
    "tokio_postgres",
    "postgres",
    "sqlite",
    "mysql",
    "sea_orm",
];

/// 带模块限定的 Rust 自由函数/关联函数。
const RUST_DB_NAMES: &[&str] = &[
    "query",
    "query_as",
    "query_scalar",
    "query_row",
    "query_map",
    "execute",
    "execute_batch",
    "batch_execute",
    "prepare",
    "prepare_cached",
    "simple_query",
    "sql_query",
    "raw_sql",
    "fetch",
    "fetch_all",
    "fetch_one",
];

/// 无模块限定的 Rust 自由函数:名字足够专一才接受。
const RUST_FREE: &[&str] = &["sql_query", "raw_sql"];

/// Rust 方法调用上的 SQL 参数。
const RUST_METHODS: &[&str] = &[
    "query",
    "query_as",
    "query_scalar",
    "query_row",
    "query_map",
    "query_with",
    "query_as_with",
    "query_scalar_with",
    "execute",
    "execute_batch",
    "batch_execute",
    "prepare",
    "prepare_cached",
    "simple_query",
    "fetch",
    "fetch_all",
    "fetch_one",
    "fetch_optional",
    "fetch_many",
    "sql_query",
    "raw_sql",
    "insert",
    "update",
    "delete",
];

/// JS/TS 常见数据库客户端的 SQL 入口。
const JS_METHODS: &[&str] = &[
    "query",
    "execute",
    "raw",
    "fetch",
    "fetchAll",
    "fetchOne",
    "all",
    "get",
    "run",
    "exec",
    "prepare",
    "batch",
    "statement",
    "$queryRaw",
    "$queryRawUnsafe",
    "$executeRaw",
    "$executeRawUnsafe",
    "insert",
    "update",
    "delete",
];

/// Python DB-API / SQLAlchemy 的 SQL 入口。
const PY_METHODS: &[&str] = &[
    "execute",
    "executemany",
    "executescript",
    "fetchall",
    "fetchone",
    "fetchmany",
    "query",
    "scalar",
    "scalars",
    "raw",
    "exec_driver_sql",
    "insert",
    "update",
    "delete",
];

/// 扫描并产出嵌入式 SQL 的读写表引用。
pub(crate) fn scan(file: &SourceFile<'_>, code: &str, builder: &mut Builder<'_>) {
    let literals = literals(file.language, code);
    if literals.is_empty() {
        return;
    }
    let source_has_sqlalchemy = code.to_ascii_lowercase().contains("sqlalchemy");
    for call in db_calls(file.language, code, &literals, source_has_sqlalchemy) {
        let Some(close) = close_paren(code, call.open, &literals) else {
            continue;
        };
        for span in split_args(code, call.open, close, &literals) {
            let Some(literal) = literal_arg(code, span, &literals) else {
                continue;
            };
            let Some(sql_text) = prepare(&literal.value) else {
                continue;
            };
            apply_sql(&sql_text, literal, builder);
        }
    }
}

/// 把通过门禁的 SQL 落成读写引用(定义/外键在嵌入式上下文一律不产)。
fn apply_sql(sql_text: &str, literal: &LiteralSpan, builder: &mut Builder<'_>) {
    let facts = sql::analyze(sql_text);
    let base_line = literal.line;
    for read in facts.reads {
        let line = base_line.saturating_add(read.line.saturating_sub(1));
        builder.read_table(&read.id, line);
    }
    for write in facts.writes {
        let line = base_line.saturating_add(write.line.saturating_sub(1));
        builder.write_table(&write.id, line);
    }
    for join in facts.joins {
        let line = base_line.saturating_add(join.line.saturating_sub(1));
        builder.data_relation(
            DataRelationKind::SqlJoin,
            &join.src_table,
            &join.dst_table,
            Some(&join.source_column),
            Some(&join.target_column),
            line,
        );
    }
}

/// 三段门禁:转义还原 → 动词预筛 → 占位符归一化。
fn prepare(value: &str) -> Option<String> {
    // 先把源码语言的转义还原成 SQL 能解析的文本:`\n`/`\t` 变空格、续行保留换行。
    // 只增删反斜杠、不改换行数量,AST 行号仍能映射回真实物理行。
    let unescaped = unescape_sql_literal(value)?;
    if !looks_like_sql(&unescaped) {
        return None;
    }
    let normalized = normalize_placeholders(&unescaped)?;
    // 归一化后必须仍像一条 SQL 语句;防止占位符替换把提示语"修"成 SQL。
    looks_like_sql(&normalized).then_some(normalized)
}

/// 还原字符串字面量里的常见转义,返回可直接交给 SQL 解析器的文本。
///
/// - `\n`/`\t`/`\r` 这类转义在源码里只占一行,换成空格,避免多出物理行;
/// - 续行(`\` + 真换行)保留换行,只去掉反斜杠;
/// - `\0`/`\u{…}`/`\xNN` 无法静态还原,整条丢弃(宁可漏边);
/// - 其他未知转义去掉反斜杠、保留字符,避免把 SQL 解析器绊倒。
fn unescape_sql_literal(value: &str) -> Option<String> {
    let mut output = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        let Some(next) = chars.next() else {
            output.push('\\');
            break;
        };
        match next {
            '\\' => output.push('\\'),
            '"' => output.push('"'),
            '\'' => output.push('\''),
            'n' | 't' | 'r' => output.push(' '),
            '\n' => {
                output.push(' ');
                output.push('\n');
            }
            '\r' => {
                output.push(' ');
                output.push('\r');
                if chars.peek() == Some(&'\n') {
                    output.push(chars.next()?);
                }
            }
            '0' | 'u' | 'x' => return None,
            other => {
                output.push(' ');
                output.push(other);
            }
        }
    }
    Some(output)
}

/// 去掉前导空白与 SQL 注释后,判断首个关键字是否 SQL 语句动词。
fn looks_like_sql(value: &str) -> bool {
    let mut rest = value.trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("--") {
            rest = after.split_once('\n').map_or("", |(_, tail)| tail);
            rest = rest.trim_start();
            continue;
        }
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, tail)| tail);
            rest = rest.trim_start();
            continue;
        }
        break;
    }
    let word: String = rest
        .chars()
        .take_while(|ch| ch.is_ascii_alphabetic())
        .collect();
    if word.is_empty() {
        return false;
    }
    let after = rest.get(word.len()..).unwrap_or("");
    let boundary = after
        .chars()
        .next()
        .is_some_and(|ch| ch.is_whitespace() || ch == '(');
    boundary
        && matches!(
            word.to_ascii_uppercase().as_str(),
            "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "WITH"
        )
}

/// 归一化常见驱动占位符:`{}`/`${…}` 也换成 `0`。
///
/// 只有无法安全还原的形态返回 `None`:dollar-quoted `$$…$$`、未闭合/跨行花括号。
/// 只替换、不增删换行,保证 AST span 的行号还能映射回源码真实行。
pub(crate) fn normalize_placeholders(sql: &str) -> Option<String> {
    let bytes = sql.as_bytes();
    let mut output = String::with_capacity(sql.len());
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => {
                let close = brace_close(sql, index)?;
                output.push('0');
                index = close + 1;
            }
            b'}' => return None,
            b'$' => match bytes.get(index + 1).copied() {
                // Dollar-quoted 字符串:内容不可静态拆分,保守丢弃。
                Some(b'$') => return None,
                // JavaScript 模板 / 字符串格式化 `${name}`。
                Some(b'{') => {
                    let close = brace_close(sql, index + 1)?;
                    output.push('0');
                    index = close + 1;
                }
                Some(next) if next.is_ascii_digit() => {
                    output.push('0');
                    index += 2;
                    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                        index += 1;
                    }
                }
                Some(next) if is_ident_start(next) => {
                    output.push('0');
                    index += 2;
                    while bytes.get(index).is_some_and(|b| is_ident_char(*b)) {
                        index += 1;
                    }
                }
                _ => {
                    output.push('$');
                    index += 1;
                }
            },
            b'?' => {
                output.push('0');
                index += 1;
                while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                    index += 1;
                }
            }
            b'%' => match bytes.get(index + 1).copied() {
                Some(b'(') => {
                    let close_offset = sql.get(index + 2..).and_then(|rest| rest.find(')'))?;
                    let close = index + 2 + close_offset;
                    if matches!(
                        bytes.get(close + 1).copied(),
                        Some(b's' | b'd' | b'i' | b'f')
                    ) {
                        output.push('0');
                        index = close + 2;
                    } else {
                        output.push('%');
                        index += 1;
                    }
                }
                Some(b's' | b'd') => {
                    output.push('0');
                    index += 2;
                }
                _ => {
                    output.push('%');
                    index += 1;
                }
            },
            b':' => {
                if bytes.get(index + 1) == Some(&b':') {
                    output.push(':');
                    output.push(':');
                    index += 2;
                } else if bytes.get(index + 1).is_some_and(|b| is_ident_start(*b)) {
                    output.push('0');
                    index += 2;
                    while bytes.get(index).is_some_and(|b| is_ident_char(*b)) {
                        index += 1;
                    }
                } else {
                    output.push(':');
                    index += 1;
                }
            }
            b'@' if bytes.get(index + 1).is_some_and(|b| is_ident_start(*b)) => {
                output.push('0');
                index += 2;
                while bytes.get(index).is_some_and(|b| is_ident_char(*b)) {
                    index += 1;
                }
            }
            byte => {
                let ch = sql
                    .get(index..)
                    .and_then(|rest| rest.chars().next())
                    .unwrap_or(byte as char);
                output.push(ch);
                index += ch.len_utf8();
            }
        }
    }
    Some(output)
}

/// 从 `{` 起找配对 `}`;占位内容跨行时返回 `None`(会破坏行号映射)。
fn brace_close(sql: &str, open: usize) -> Option<usize> {
    if sql.as_bytes().get(open) != Some(&b'{') {
        return None;
    }
    let close = open + 1 + sql.get(open + 1..)?.find('}')?;
    if sql.get(open..close)?.contains('\n') {
        return None;
    }
    Some(close)
}

/// 占位符名首字符。
fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

/// 占位符名后续字符。
fn is_ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// 与 `open` 处 `(` 配对的 `)`;跳过字符串字面量里的括号。
fn close_paren(code: &str, open: usize, literals: &[LiteralSpan]) -> Option<usize> {
    if code.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        if let Some(end) = literal_end_at(literals, index) {
            index = end;
            continue;
        }
        match bytes[index] {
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
            _ => index += char_len(code, index),
        }
    }
    None
}

/// 顶层逗号切分参数;字符串字面量里的逗号不算分隔符。
fn split_args(
    code: &str,
    open: usize,
    close: usize,
    literals: &[LiteralSpan],
) -> Vec<(usize, usize)> {
    let bytes = code.as_bytes();
    let mut spans = Vec::new();
    let mut start = open + 1;
    let mut depth = 0usize;
    let mut index = open + 1;
    while index < close {
        if let Some(end) = literal_end_at(literals, index) {
            index = end;
            continue;
        }
        match bytes[index] {
            b'(' | b'[' | b'{' => {
                depth += 1;
                index += 1;
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b',' if depth == 0 => {
                push_span(code, start, index, &mut spans);
                start = index + 1;
                index += 1;
            }
            _ => index += char_len(code, index),
        }
    }
    push_span(code, start, close, &mut spans);
    spans
}

/// 追加一个去空白的参数区间。
fn push_span(code: &str, start: usize, end: usize, spans: &mut Vec<(usize, usize)>) {
    let span = code.get(start..end).map_or((start, end), |raw| {
        let leading = raw.len().saturating_sub(raw.trim_start().len());
        let trailing = raw.trim_end().len();
        (start + leading, start + trailing)
    });
    if span.0 < span.1 {
        spans.push(span);
    }
}

/// 参数必须**整个**是一个字符串字面量(允许 Rust 的 `&` 引用前缀)。
fn literal_arg<'a>(
    code: &str,
    span: (usize, usize),
    literals: &'a [LiteralSpan],
) -> Option<&'a LiteralSpan> {
    let raw = code.get(span.0..span.1)?;
    let mut offset = span.0 + raw.len().saturating_sub(raw.trim_start().len());
    let mut rest = raw.trim();
    if let Some(after) = rest.strip_prefix('&') {
        offset += 1;
        rest = after.trim_start();
        offset += after.len().saturating_sub(rest.len());
    }
    let end = offset.checked_add(rest.len())?;
    let literal = literals
        .binary_search_by_key(&offset, |literal| literal.start)
        .ok()
        .map(|position| &literals[position])?;
    (literal.end == end).then_some(literal)
}

/// 跳过 ASCII 空白(注释已在 `mask_comments` 阶段清空)。
fn skip_space(code: &str, mut index: usize) -> usize {
    let bytes = code.as_bytes();
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    index
}

/// 当前字节处的字符长度(非法/末尾按 1 计)。
fn char_len(text: &str, index: usize) -> usize {
    text.get(index..)
        .and_then(|rest| rest.chars().next())
        .map_or(1, char::len_utf8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_normalized_without_changing_lines() {
        let sql = "SELECT *\nFROM users\nWHERE id = $1 AND org = :org\n  AND name = %(name)s AND x = %s AND y = ?";
        let normalized = normalize_placeholders(sql).expect("可归一化");
        assert_eq!(normalized.matches('\n').count(), sql.matches('\n').count());
        assert!(!normalized.contains("$1"));
        assert!(!normalized.contains(":org"));
        assert!(!normalized.contains("%(name)s"));
        assert!(!normalized.contains("%s"));
        assert!(!normalized.contains('?'));
    }

    #[test]
    fn postgres_casts_survive_normalization() {
        let normalized =
            normalize_placeholders("SELECT id::text FROM users WHERE id = $1").expect("可归一化");
        assert!(normalized.contains("id::text"));
        assert!(normalized.contains("= 0"));
    }

    #[test]
    fn dynamic_placeholders_are_normalized_or_rejected() {
        assert_eq!(
            normalize_placeholders("SELECT * FROM {table}").as_deref(),
            Some("SELECT * FROM 0")
        );
        assert_eq!(
            normalize_placeholders("SELECT * FROM users WHERE name = '${name}'").as_deref(),
            Some("SELECT * FROM users WHERE name = '0'")
        );
        assert!(normalize_placeholders("SELECT $$body$$").is_none());
        assert!(normalize_placeholders("SELECT * FROM {unclosed").is_none());
        assert!(normalize_placeholders("SELECT {\n} FROM t").is_none());
    }

    #[test]
    fn escaped_newlines_are_flattened_without_adding_lines() {
        let flattened = prepare("SELECT id\\nFROM users").expect("转义换行可解析");
        assert!(!flattened.contains('\n'), "{flattened}");
        let continued = prepare(
            r"SELECT id \
FROM users",
        )
        .expect("续行可解析");
        assert_eq!(continued.matches('\n').count(), 1, "{continued}");
        assert!(prepare("SELECT \\x41 FROM users").is_none());
    }

    #[test]
    fn verb_prefilter_rejects_prose_and_non_sql() {
        assert!(looks_like_sql("SELECT * FROM users"));
        assert!(looks_like_sql("  /* c */ insert into t values (1)"));
        assert!(!looks_like_sql("selected item from list"));
        assert!(!looks_like_sql("log: select item from list"));
        assert!(!looks_like_sql("UPDATE"));
    }

    #[test]
    fn rust_literals_include_raw_and_byte_strings() {
        let code = "let a = r#\"SELECT * FROM a\"#; let b = b\"x\";";
        let literals = literals(Language::Rust, code);
        assert_eq!(literals.len(), 2);
        assert_eq!(literals[0].value, "SELECT * FROM a");
        assert_eq!(literals[1].value, "x");
    }

    #[test]
    fn rust_char_literal_quote_does_not_start_a_string() {
        let code = "let quote = '\"'; let sql = \"SELECT * FROM users\";";
        let literals = literals(Language::Rust, code);
        assert_eq!(literals.len(), 1);
        assert_eq!(literals[0].value, "SELECT * FROM users");
    }

    #[test]
    fn python_triple_quoted_literal_keeps_line_numbers() {
        let code = "def f():\n    q = \"\"\"\nSELECT *\nFROM users\n\"\"\"\n";
        let literals = literals(Language::Python, code);
        assert_eq!(literals.len(), 1);
        assert_eq!(literals[0].line, 2);
    }

    #[test]
    fn js_template_literal_is_scanned() {
        let code = "const q = `SELECT * FROM users WHERE id = ${id}`;";
        let literals = literals(Language::TypeScript, code);
        assert_eq!(literals.len(), 1);
        assert!(literals[0].value.contains("${id}"));
    }
}
