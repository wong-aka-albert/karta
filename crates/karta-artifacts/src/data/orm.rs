//! ORM Schema 与常见 ORM 精确读写:Diesel、Prisma、SQLAlchemy。
//!
//! 本文件包含:
//! - [`diesel::scan`] —Rust `table!`/`joinable!` 宏(含 `diesel::` 前缀)、
//!   `insert_into`/`update`/`delete` 与 `<table>::table…load()` 的精确读写;
//! - [`prisma::extract`] —`.prisma` 的 `model`/`@@map`/`@relation` 解析;
//! - [`sqlalchemy::scan`] —Python 模型类的 `__tablename__` 与
//!   `ForeignKey("parent.id")`;
//! - [`extract_prisma`] —供 `data.rs` 转发的 Prisma 入口。
//!
//! 纪律:
//! - **定义只由 schema 方产节点**:`table!`/`model`/`__tablename__` 产 `DbTable`;
//!   `joinable!`/`@relation`/`ForeignKey(...)` 只发子表 → 父表引用;
//! - **未知关系不猜**:Prisma 的 `@relation` 只有在字段类型能在同一 schema 里解析成
//!   模型、且 `fields:`/`references:` 都写全时才发;SQLAlchemy 的 `ForeignKey("a.b")`
//!   必须带父表限定;
//! - Diesel 读写要求**静态可映射表名**:`insert_into(users)` 的实参必须是纯标识符
//!   链且命中 `schema::` 导入/同文件 `table!`/`diesel::` 限定;`.load` 只认接收链里
//!   出现 `<table>::table` 的查询,普通同名方法不会误报;
//! - 所有输出按扫描顺序追加,去重由 [`Builder`] 负责,不使用 `HashMap` 迭代。

use std::collections::BTreeSet;

use karta_index::{FileFragment, canonical_table_name, table_id};
use karta_model::{DataRelationKind, Node, NodeKind};

use crate::support::builder::Builder;
use crate::support::text;

/// Diesel `table!` / `joinable!` 与精确读写。
pub(crate) mod diesel {
    use super::*;

    /// 扫描一个 Rust 文件。
    ///
    /// `code` 必须已经遮蔽注释和**所有字符串字面量**(夹具字符串里的 `table!` 不能
    /// 变成真实表);行号与原文一致。
    pub(crate) fn scan(code: &str, builder: &mut Builder<'_>) {
        let known = known_tables(code);
        let context = code.contains("diesel") || !known.is_empty();
        let mut definitions: Vec<Definition> = macro_openings(code, "table")
            .into_iter()
            .filter_map(|open| parse_table_macro(code, open))
            .collect();
        if context {
            scan_joinable(code, builder, &mut definitions);
            scan_writes(code, &known, builder);
            scan_loads(code, builder);
        }
        for definition in &definitions {
            builder.table_node(
                &definition.id,
                definition.line,
                definition.signature.as_deref(),
            );
            for (ordinal, column) in definition.columns.iter().enumerate() {
                builder.data_column(
                    &definition.id,
                    &column.name,
                    &column.ty,
                    column.primary,
                    column.foreign,
                    u32::try_from(ordinal).unwrap_or(u32::MAX),
                    definition.total_columns,
                    definition.line,
                );
            }
        }
    }

    /// Diesel `table!` 的一列（结构化事实）。
    struct ColumnSeed {
        name: String,
        ty: String,
        primary: bool,
        foreign: bool,
    }

    /// 一张 Diesel 表定义。
    struct Definition {
        id: String,
        line: u32,
        signature: Option<String>,
        columns: Vec<ColumnSeed>,
        total_columns: u32,
    }

    /// 收集同一文件里能静态确认的表名:`table!` 定义、`use …schema::…` 与
    /// `schema::<name>::…` 出现处。
    fn known_tables(code: &str) -> BTreeSet<String> {
        let mut known = BTreeSet::new();
        for chunk in code.split('\n') {
            let line = chunk.trim();
            let Some(rest) = line.strip_prefix("use ") else {
                continue;
            };
            let Some(index) = rest.find("schema::") else {
                continue;
            };
            let tail = rest.get(index + "schema::".len()..).unwrap_or("");
            let tail = tail.trim();
            if let Some(after) = tail.strip_prefix('{') {
                let inside = after.split('}').next().unwrap_or(after);
                for item in inside.split(',') {
                    if let Some(name) = first_ident(item) {
                        known.insert(name);
                    }
                }
            } else if let Some(name) = first_ident(tail) {
                known.insert(name);
            }
        }
        let mut index = 0usize;
        while let Some(offset) = code.get(index..).and_then(|rest| rest.find("schema::")) {
            let at = index + offset;
            let after = at + "schema::".len();
            if let Some((name, _end)) = text::read_ident(code, after) {
                known.insert(name.to_string());
            }
            index = after;
        }
        known
    }

    /// 取一段文本开头的一个标识符。
    fn first_ident(text: &str) -> Option<String> {
        let (name, _end) = text::read_ident(text.trim_start(), 0)?;
        Some(name.to_string())
    }

    /// 找到 `<name>!{` / `<name>!(` 的左括号位置。
    fn macro_openings(code: &str, name: &str) -> Vec<usize> {
        let bytes = code.as_bytes();
        let mut openings = Vec::new();
        let mut index = 0usize;
        while index < bytes.len() {
            if bytes[index].is_ascii_alphabetic() || matches!(bytes[index], b'_' | b'$') {
                let Some((ident, end)) = text::read_ident(code, index) else {
                    index += 1;
                    continue;
                };
                if ident == name {
                    let mut cursor = skip_space(code, end);
                    if bytes.get(cursor) == Some(&b'!') {
                        cursor = skip_space(code, cursor + 1);
                        if matches!(bytes.get(cursor), Some(b'{') | Some(b'(')) {
                            openings.push(cursor);
                        }
                    }
                }
                index = end;
                continue;
            }
            index += char_len(code, index);
        }
        openings
    }

    /// 解析 `table! { … }` 主体。
    fn parse_table_macro(code: &str, open: usize) -> Option<Definition> {
        let close = matching(code, open, b'{', b'}')?;
        let body = code.get(open + 1..close)?;
        let mut cursor = skip_space(body, 0);
        // `table! { schema.users (id) { … } }`:取点号路径的最后一段。
        let (mut name, name_end) = text::read_ident(body, cursor)?;
        let mut name_start = cursor;
        cursor = skip_space(body, name_end);
        while body.as_bytes().get(cursor) == Some(&b'.') {
            cursor = skip_space(body, cursor + 1);
            let (segment, segment_end) = text::read_ident(body, cursor)?;
            name = segment;
            name_start = cursor;
            cursor = skip_space(body, segment_end);
        }
        let table = canonical_table_name(name)?;
        let id = table_id(&table)?;
        let line = line_at(code, open + 1 + name_start);
        let mut primary: BTreeSet<String> = BTreeSet::new();
        if body.as_bytes().get(cursor) == Some(&b'(')
            && let Some(pk_close) = matching(body, cursor, b'(', b')')
        {
            let list = body.get(cursor + 1..pk_close).unwrap_or("");
            for item in list.split(',') {
                if let Some(name) = first_ident(item) {
                    primary.insert(name);
                }
            }
            cursor = skip_space(body, pk_close + 1);
        }
        let (signature, columns, total_columns) = if body.as_bytes().get(cursor) == Some(&b'{') {
            matching(body, cursor, b'{', b'}').map_or_else(
                || (None, Vec::new(), 0),
                |columns_close| {
                    parse_columns(body.get(cursor + 1..columns_close).unwrap_or(""), &primary)
                },
            )
        } else {
            (None, Vec::new(), 0)
        };
        Some(Definition {
            id,
            line,
            signature,
            columns,
            total_columns,
        })
    }

    /// 解析 `table!` 的列区:保留前 20 列结构化事实与摘要，超出附 `+N 列`。
    fn parse_columns(
        body: &str,
        primary: &BTreeSet<String>,
    ) -> (Option<String>, Vec<ColumnSeed>, u32) {
        const MAX: usize = crate::data::sql::MAX_DATA_COLUMNS;
        let mut columns: Vec<ColumnSeed> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        let mut total: usize = 0;
        let mut cursor = 0usize;
        while cursor < body.len() {
            cursor = skip_space(body, cursor);
            while body.as_bytes().get(cursor) == Some(&b',') {
                cursor = skip_space(body, cursor + 1);
            }
            if cursor >= body.len() {
                break;
            }
            let Some((name, end)) = text::read_ident(body, cursor) else {
                break;
            };
            cursor = skip_space(body, end);
            if body.get(cursor..cursor + 2) != Some("->") {
                // 不是列定义:跳到下一个逗号,避免死循环。
                cursor = body
                    .get(cursor..)
                    .and_then(|rest| rest.find(','))
                    .map_or(body.len(), |offset| cursor + offset + 1);
                continue;
            }
            cursor = skip_space(body, cursor + 2);
            let type_start = cursor;
            let mut depth = 0usize;
            while cursor < body.len() {
                match body.as_bytes()[cursor] {
                    b'<' => {
                        depth += 1;
                        cursor += 1;
                    }
                    b'>' => {
                        depth = depth.saturating_sub(1);
                        cursor += 1;
                    }
                    b',' if depth == 0 => break,
                    _ => cursor += char_len(body, cursor),
                }
            }
            let raw_type = body.get(type_start..cursor).unwrap_or("");
            let ty = compact_type(raw_type);
            let is_primary = primary.contains(name);
            total += 1;
            if columns.len() < MAX {
                let mut text = format!("{name}: {ty}");
                if is_primary {
                    text.push_str(" PK");
                }
                texts.push(text);
                columns.push(ColumnSeed {
                    name: name.to_string(),
                    ty,
                    primary: is_primary,
                    foreign: false,
                });
            }
        }
        let mut signature = (!texts.is_empty()).then(|| texts.join(", "));
        if total > columns.len()
            && let Some(signature) = signature.as_mut()
        {
            signature.push_str(&format!(" (+{} 列)", total - columns.len()));
        }
        let total_columns = u32::try_from(total).unwrap_or(u32::MAX);
        (signature, columns, total_columns)
    }

    /// 扫描 `joinable!(child -> parent (fk));`。
    fn scan_joinable(code: &str, builder: &mut Builder<'_>, definitions: &mut [Definition]) {
        for open in macro_openings(code, "joinable") {
            let Some(close) = matching(code, open, b'(', b')') else {
                continue;
            };
            let body = code.get(open + 1..close).unwrap_or("");
            let mut cursor = skip_space(body, 0);
            let Some((child_raw, end)) = ident_chain_at(body, cursor) else {
                continue;
            };
            cursor = skip_space(body, end);
            if body.get(cursor..cursor + 2) != Some("->") {
                continue;
            }
            cursor = skip_space(body, cursor + 2);
            let parent_pos = cursor;
            let Some((parent_raw, parent_end)) = ident_chain_at(body, cursor) else {
                continue;
            };
            let (Some(child), Some(parent)) = (
                canonical_table_name(&child_raw),
                canonical_table_name(&parent_raw),
            ) else {
                continue;
            };
            let (Some(child_id), Some(parent_id)) = (table_id(&child), table_id(&parent)) else {
                continue;
            };
            let mut fk_column: Option<String> = None;
            let after_parent = skip_space(body, parent_end);
            if body.as_bytes().get(after_parent) == Some(&b'(')
                && let Some(close) = matching(body, after_parent, b'(', b')')
            {
                let inside = body.get(after_parent + 1..close).unwrap_or("");
                fk_column = first_ident(inside);
            }
            if let Some(column) = fk_column.as_deref()
                && let Some(definition) = definitions.iter_mut().find(|item| item.id == child_id)
                && let Some(target) = definition
                    .columns
                    .iter_mut()
                    .find(|item| item.name.eq_ignore_ascii_case(column))
            {
                target.foreign = true;
            }
            let target_column = definitions
                .iter()
                .find(|item| item.id == parent_id)
                .and_then(|item| item.columns.iter().find(|column| column.primary))
                .map(|column| column.name.clone());
            let line = line_at(code, open + 1 + parent_pos);
            builder.foreign_key(&child_id, &parent_id, line);
            builder.data_relation(
                DataRelationKind::ForeignKey,
                &child_id,
                &parent_id,
                fk_column.as_deref(),
                target_column.as_deref(),
                line,
            );
        }
    }

    /// 读取一段标识符链(`a::b` / `a.b`),返回原文与结束下标。
    fn ident_chain_at(text: &str, start: usize) -> Option<(String, usize)> {
        let (first, mut end) = text::read_ident(text, start)?;
        let mut value = first.to_string();
        loop {
            let cursor = skip_space(text, end);
            let separator = if text.get(cursor..cursor + 2) == Some("::") {
                2
            } else if text.as_bytes().get(cursor) == Some(&b'.') {
                1
            } else {
                break;
            };
            let after = skip_space(text, cursor + separator);
            let Some((segment, next)) = text::read_ident(text, after) else {
                break;
            };
            value.push_str(text.get(cursor..after).unwrap_or(""));
            value.push_str(segment);
            end = next;
        }
        Some((value, end))
    }

    /// Diesel 精确写:`insert_into(<table>)` / `update(<table>)` / `delete(<table>)`。
    fn scan_writes(code: &str, known: &BTreeSet<String>, builder: &mut Builder<'_>) {
        for call in named_calls(code) {
            if !matches!(call.name.as_str(), "insert_into" | "update" | "delete") {
                continue;
            }
            if call
                .receiver
                .as_deref()
                .is_some_and(|receiver| !receiver.starts_with("diesel"))
            {
                // 同名方法一律不认;只接受自由函数或 diesel 限定。
                continue;
            }
            let args = crate::support::text::split_args(code, call.open).unwrap_or_default();
            let Some((start, end)) = args.first().copied() else {
                continue;
            };
            let raw = code.get(start..end).unwrap_or("").trim();
            let raw = raw.strip_prefix('&').unwrap_or(raw).trim();
            let Some((qualifier, name)) = text::ident_chain(raw) else {
                continue;
            };
            // `insert_into(users::table)`：`::table` 是 Diesel 为表生成的静态，
            // 真实表名是它前面的标识符。以前这里会把 `table` 当成表名，导致
            // 每次真实 Diesel 写入都多出一张 `table:table` 隐式表。
            let name = if name == "table" {
                match qualifier.rsplit("::").next() {
                    Some(segment) if !qualifier.is_empty() => segment.to_string(),
                    _ => continue,
                }
            } else {
                name
            };
            let (Some(table), Some(id)) = (canonical_table_name(&name), table_id(&name)) else {
                continue;
            };
            let diesel_qualified = call
                .receiver
                .as_deref()
                .is_some_and(|receiver| receiver.split("::").next() == Some("diesel"));
            let from_schema = qualifier.split("::").any(|segment| segment == "schema");
            if !(diesel_qualified || from_schema || known.contains(&table)) {
                continue;
            }
            let line = line_at(code, start);
            builder.write_table(&id, line);
        }
    }

    /// Diesel 精确读:`<table>::table … .load(...)`,按接收链里的 `::table` 定位。
    fn scan_loads(code: &str, builder: &mut Builder<'_>) {
        for call in named_calls(code) {
            if call.name != "load" {
                continue;
            }
            let boundary = statement_boundary(code, call.name_start);
            let Some(prefix) = code.get(boundary..call.name_start) else {
                continue;
            };
            let mut seen: BTreeSet<String> = BTreeSet::new();
            for (name, offset) in table_markers(prefix) {
                let (Some(_table), Some(id)) = (canonical_table_name(&name), table_id(&name))
                else {
                    continue;
                };
                if seen.insert(id.clone()) {
                    let line = line_at(code, boundary + offset);
                    builder.read_table(&id, line);
                }
            }
        }
    }

    /// `.load` 之前的语句边界(分号/花括号),避免把上一条语句的表带进来。
    fn statement_boundary(code: &str, before: usize) -> usize {
        let bytes = code.as_bytes();
        let mut index = before.min(bytes.len());
        while index > 0 {
            index -= 1;
            if matches!(bytes[index], b';' | b'{' | b'}') {
                return index + 1;
            }
        }
        0
    }

    /// 在接收链里找 `<ident>::table` 标记,返回 (表名, 相对偏移)。
    fn table_markers(text: &str) -> Vec<(String, usize)> {
        let bytes = text.as_bytes();
        let mut markers = Vec::new();
        let mut index = 0usize;
        while index < bytes.len() {
            if bytes[index].is_ascii_alphabetic() || matches!(bytes[index], b'_' | b'$') {
                let Some((ident, end)) = text::read_ident(text, index) else {
                    index += 1;
                    continue;
                };
                let cursor = skip_space(text, end);
                if text.get(cursor..cursor + 2) == Some("::") {
                    let after = skip_space(text, cursor + 2);
                    if text
                        .get(after..)
                        .is_some_and(|rest| rest.starts_with("table"))
                        && text
                            .get(after + "table".len()..)
                            .and_then(|rest| rest.chars().next())
                            .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
                    {
                        markers.push((ident.to_string(), index));
                    }
                }
                index = end;
                continue;
            }
            index += char_len(text, index);
        }
        markers
    }

    /// 一个函数/方法调用点。
    struct Call {
        name: String,
        receiver: Option<String>,
        /// 调用名起始字节(接收链与 `.` 之后)。
        name_start: usize,
        open: usize,
    }

    /// 扫描全部调用点(字符串已遮蔽,无需再跳过字面量)。
    fn named_calls(code: &str) -> Vec<Call> {
        let bytes = code.as_bytes();
        let mut calls = Vec::new();
        let mut index = 0usize;
        while index < bytes.len() {
            if bytes[index].is_ascii_alphabetic() || matches!(bytes[index], b'_' | b'$') {
                let Some((name, end)) = text::read_ident(code, index) else {
                    index += 1;
                    continue;
                };
                let receiver = text::receiver_before(code, index);
                let mut cursor = skip_space(code, end);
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
                if bytes.get(cursor) == Some(&b'(') {
                    calls.push(Call {
                        name: name.to_string(),
                        receiver,
                        name_start: index,
                        open: cursor,
                    });
                }
                index = end;
                continue;
            }
            index += char_len(code, index);
        }
        calls
    }

    /// 跳过空白。
    fn skip_space(text: &str, mut index: usize) -> usize {
        let bytes = text.as_bytes();
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        index
    }

    /// 找配对括号。
    fn matching(text: &str, open: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
        let bytes = text.as_bytes();
        if bytes.get(open) != Some(&open_ch) {
            return None;
        }
        let mut depth = 0usize;
        let mut index = open;
        while index < bytes.len() {
            let byte = bytes[index];
            if byte == open_ch {
                depth += 1;
            } else if byte == close_ch {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            index += char_len(text, index);
        }
        None
    }

    /// 字节偏移对应的真实行号。
    fn line_at(text: &str, offset: usize) -> u32 {
        let end = offset.min(text.len());
        u32::try_from(text.get(..end).unwrap_or("").matches('\n').count())
            .unwrap_or(u32::MAX)
            .saturating_add(1)
    }

    /// 当前字节处的字符长度。
    fn char_len(text: &str, index: usize) -> usize {
        text.get(index..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, char::len_utf8)
    }

    /// 类型摘要:空白收敛、限长。
    fn compact_type(raw: &str) -> String {
        let mut output = String::new();
        let mut pending_space = false;
        for ch in raw.chars() {
            if ch.is_whitespace() {
                pending_space = !output.is_empty();
                continue;
            }
            if pending_space && !output.is_empty() {
                output.push(' ');
            }
            pending_space = false;
            output.push(ch);
            if output.chars().count() >= 40 {
                output.push('…');
                break;
            }
        }
        if output.is_empty() {
            "unknown".to_string()
        } else {
            output
        }
    }
}

/// Prisma `.prisma` Schema 提取。
pub(crate) mod prisma {
    use super::*;

    /// 一个 Prisma 模型。
    struct Model {
        name: String,
        line: u32,
        mapped: Option<(String, u32)>,
        fields: Vec<Field>,
    }

    /// 一个 Prisma 字段。
    struct Field {
        name: String,
        ty: String,
        attrs: String,
        line: u32,
    }

    /// 解析 `.prisma`,产出表定义与外键引用。
    pub(crate) fn extract(path: &str, source: &str) -> FileFragment {
        let models = parse(source);
        let physical: Vec<Option<String>> = models
            .iter()
            .map(|model| {
                model
                    .mapped
                    .as_ref()
                    .and_then(|(name, _)| canonical_table_name(name))
                    .or_else(|| canonical_table_name(&model.name))
            })
            .collect();
        let by_name: std::collections::BTreeMap<&str, (&str, u32)> = models
            .iter()
            .zip(physical.iter())
            .filter_map(|(model, physical)| {
                physical.as_deref().map(|physical| {
                    let line = model.mapped.as_ref().map_or(model.line, |(_, line)| *line);
                    (model.name.as_str(), (physical, line))
                })
            })
            .collect();
        let mut builder = Builder::new(path, &[]);
        for (model, physical) in models.iter().zip(physical.iter()) {
            let Some(physical) = physical.as_deref() else {
                continue;
            };
            let Some(id) = table_id(physical) else {
                continue;
            };
            let fk_columns = relation_columns(model);
            let signature = signature(model, &by_name, &fk_columns);
            let line = model.mapped.as_ref().map_or(model.line, |(_, line)| *line);
            builder.table_node(&id, line, signature.as_deref());
            let scalars: Vec<&Field> = model
                .fields
                .iter()
                .filter(|field| !by_name.contains_key(field.ty.as_str()))
                .collect();
            let total = u32::try_from(scalars.len()).unwrap_or(u32::MAX);
            for (ordinal, field) in scalars
                .iter()
                .take(crate::data::sql::MAX_DATA_COLUMNS)
                .enumerate()
            {
                builder.data_column(
                    &id,
                    &field.name,
                    &field.ty,
                    has_id(&field.attrs),
                    fk_columns.contains(&field.name.to_ascii_lowercase()),
                    u32::try_from(ordinal).unwrap_or(u32::MAX),
                    total,
                    field.line,
                );
            }
            for field in &model.fields {
                if !field.attrs.contains("@relation")
                    || !field.attrs.contains("fields:")
                    || !field.attrs.contains("references:")
                {
                    continue;
                }
                let Some((parent, parent_line)) = by_name.get(field.ty.as_str()).copied() else {
                    continue;
                };
                let Some(parent_id) = table_id(parent) else {
                    continue;
                };
                // 证据行取父表物理定义行(`@@map` 行或 `model` 行):目标名一定出现在
                // 那一行,`verify` 的表名核对才能对着源码成立。
                builder.foreign_key(&id, &parent_id, parent_line);
                let sources = attr_list(&field.attrs, "fields:");
                let targets = attr_list(&field.attrs, "references:");
                for (index, source) in sources.iter().enumerate() {
                    builder.data_relation(
                        DataRelationKind::ForeignKey,
                        &id,
                        &parent_id,
                        Some(source.as_str()),
                        targets.get(index).map(String::as_str),
                        parent_line,
                    );
                }
            }
        }
        builder.finish()
    }

    /// 逐行解析模型;`//` 与 `///` 都当注释剥掉。
    fn parse(source: &str) -> Vec<Model> {
        let mut models: Vec<Model> = Vec::new();
        let mut current: Option<Model> = None;
        for (index, raw) in source.split('\n').enumerate() {
            let line_number = u32::try_from(index).unwrap_or(u32::MAX).saturating_add(1);
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            let line = line.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if current.is_none() {
                if let Some(rest) = line.strip_prefix("model ")
                    && line.ends_with('{')
                {
                    let name = rest.trim().trim_end_matches('{').trim().to_string();
                    if !name.is_empty()
                        && name
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                    {
                        current = Some(Model {
                            name,
                            line: line_number,
                            mapped: None,
                            fields: Vec::new(),
                        });
                    }
                }
                continue;
            }
            let Some(model) = current.as_mut() else {
                continue;
            };
            if line.starts_with('}') {
                if let Some(model) = current.take() {
                    models.push(model);
                }
                continue;
            }
            if line.starts_with("@@map") {
                if let Some(value) = string_after(line, "@@map") {
                    model.mapped = Some((value, line_number));
                }
                continue;
            }
            if line.starts_with("@@") {
                continue;
            }
            if let Some(field) = parse_field(line, line_number) {
                model.fields.push(field);
            }
        }
        if let Some(model) = current {
            models.push(model);
        }
        models.retain(|model| !model.name.is_empty());
        models
    }

    /// 解析 `name Type @attrs…`。
    fn parse_field(line: &str, line_number: u32) -> Option<Field> {
        let (name, rest) = line.split_once(char::is_whitespace)?;
        if !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            return None;
        }
        let rest = rest.trim_start();
        let (raw_type, attrs) = match rest.split_once(char::is_whitespace) {
            Some((raw_type, attrs)) => (raw_type, attrs.trim()),
            None => (rest, ""),
        };
        if raw_type.is_empty() {
            return None;
        }
        let ty = raw_type
            .trim_end_matches('?')
            .trim_end_matches("[]")
            .trim()
            .to_string();
        Some(Field {
            name: name.to_string(),
            ty,
            attrs: attrs.to_string(),
            line: line_number,
        })
    }

    /// 从 `@relation(fields: [...], references: [...])` 取列清单。
    fn attr_list(attrs: &str, key: &str) -> Vec<String> {
        let Some(at) = attrs.find(key) else {
            return Vec::new();
        };
        let tail = attrs.get(at + key.len()..).unwrap_or("");
        let Some(start) = tail.find('[') else {
            return Vec::new();
        };
        let Some(end) = tail.get(start..).and_then(|rest| rest.find(']')) else {
            return Vec::new();
        };
        let list = tail.get(start + 1..start + end).unwrap_or("");
        list.split(',')
            .map(|item| item.trim().trim_matches(['"', '\'']).to_string())
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// 外键列名（小写）。
    fn relation_columns(model: &Model) -> BTreeSet<String> {
        let mut columns = BTreeSet::new();
        for field in &model.fields {
            for name in attr_list(&field.attrs, "fields:") {
                columns.insert(name.to_ascii_lowercase());
            }
        }
        columns
    }

    /// 表签名:标量字段前 20 个,`name: Type PK/FK`，超出附 `+N 列`。
    fn signature(
        model: &Model,
        by_name: &std::collections::BTreeMap<&str, (&str, u32)>,
        fk_columns: &BTreeSet<String>,
    ) -> Option<String> {
        let total = model
            .fields
            .iter()
            .filter(|field| !by_name.contains_key(field.ty.as_str()))
            .count();
        let columns: Vec<String> = model
            .fields
            .iter()
            .filter(|field| !by_name.contains_key(field.ty.as_str()))
            .take(crate::data::sql::MAX_DATA_COLUMNS)
            .map(|field| {
                let mut text = format!("{}: {}", field.name, field.ty);
                if has_id(&field.attrs) {
                    text.push_str(" PK");
                }
                if fk_columns.contains(&field.name.to_ascii_lowercase()) {
                    text.push_str(" FK");
                }
                text
            })
            .collect();
        let shown = columns.len();
        let mut summary = columns.join(", ");
        if total > shown {
            summary.push_str(&format!(" (+{} 列)", total - shown));
        }
        (shown > 0).then_some(summary)
    }

    /// `@id` 属性(按词边界,避免误认同名前缀)。
    fn has_id(attrs: &str) -> bool {
        let mut start = 0usize;
        while let Some(offset) = attrs[start..].find("@id") {
            let at = start + offset;
            let after = attrs[at + "@id".len()..].chars().next();
            if after.is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_')) {
                return true;
            }
            start = at + "@id".len();
        }
        false
    }

    /// 从 `<prefix>` 之后取第一个字符串字面量。
    fn string_after(line: &str, prefix: &str) -> Option<String> {
        let index = line.find(prefix)? + prefix.len();
        let quote = line.get(index..)?.find(['"', '\''])? + index;
        text::read_string_literal(line, quote).map(|literal| literal.value)
    }
}

/// SQLAlchemy 模型提取。
pub(crate) mod sqlalchemy {
    use super::*;

    /// 扫描一个 Python 文件。
    ///
    /// `source` 应已遮蔽三引号字符串与注释(单行 `__tablename__`/`ForeignKey` 字面量
    /// 仍保留);`existing` 是本文件 AST 已产出的节点,用来限定类体范围。
    pub(crate) fn scan(path: &str, source: &str, existing: &[Node], builder: &mut Builder<'_>) {
        let classes: Vec<&Node> = existing
            .iter()
            .filter(|node| {
                node.file == path && node.kind == NodeKind::Struct && node.end_line >= node.line
            })
            .collect();
        let lines: Vec<&str> = source
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect();
        for class in classes {
            let start = usize::try_from(class.line).unwrap_or(0).max(1);
            let end = usize::try_from(class.end_line).unwrap_or(start).max(start);
            let Some((table, table_line, table_index)) = find_table_name(&lines, start, end) else {
                continue;
            };
            let Some(id) = table_id(&table) else {
                continue;
            };
            let mut parsed: Vec<(u32, Column)> = Vec::new();
            for line_number in table_index + 1..=end {
                let Some(line) = lines.get(line_number.saturating_sub(1)) else {
                    continue;
                };
                let Some(column) = parse_column(line) else {
                    continue;
                };
                parsed.push((u32::try_from(line_number).unwrap_or(u32::MAX), column));
            }
            let total = u32::try_from(parsed.len()).unwrap_or(u32::MAX);
            let mut signatures: Vec<String> = Vec::new();
            for (ordinal, (line_number, column)) in parsed.iter().enumerate() {
                if ordinal >= crate::data::sql::MAX_DATA_COLUMNS {
                    break;
                }
                let mut signature = format!("{}: {}", column.name, column.ty);
                if column.primary {
                    signature.push_str(" PK");
                }
                if !column.foreign.is_empty() {
                    signature.push_str(" FK");
                }
                signatures.push(signature);
                builder.data_column(
                    &id,
                    &column.name,
                    &column.ty,
                    column.primary,
                    !column.foreign.is_empty(),
                    u32::try_from(ordinal).unwrap_or(u32::MAX),
                    total,
                    *line_number,
                );
            }
            let mut signature = (!signatures.is_empty()).then(|| signatures.join(", "));
            if parsed.len() > signatures.len()
                && let Some(signature) = signature.as_mut()
            {
                signature.push_str(&format!(" (+{} 列)", parsed.len() - signatures.len()));
            }
            builder.table_node(&id, table_line, signature.as_deref());
            for (line_number, column) in &parsed {
                for (parent, target_column) in &column.foreign {
                    let last = parent.rsplit('.').next().unwrap_or(parent);
                    let Some(parent) = canonical_table_name(last) else {
                        continue;
                    };
                    let Some(parent_id) = table_id(&parent) else {
                        continue;
                    };
                    builder.foreign_key(&id, &parent_id, *line_number);
                    builder.data_relation(
                        DataRelationKind::ForeignKey,
                        &id,
                        &parent_id,
                        Some(&column.name),
                        (!target_column.is_empty()).then_some(target_column.as_str()),
                        *line_number,
                    );
                }
            }
        }
    }

    /// 在类体里找 `__tablename__ = "…"`,返回 (物理表名, 行号, 行下标)。
    fn find_table_name(lines: &[&str], start: usize, end: usize) -> Option<(String, u32, usize)> {
        for line_number in start..=end {
            let line = lines.get(line_number.saturating_sub(1))?;
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("__tablename__") else {
                continue;
            };
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix('=') else {
                continue;
            };
            let rest = rest.trim_start();
            let offset = line.len().saturating_sub(rest.len());
            let literal = text::read_string_literal(line, offset)?;
            let table = canonical_table_name(&literal.value)?;
            return Some((table, u32::try_from(line_number).ok()?, line_number));
        }
        None
    }

    /// 解析一行 `name = Column(Type, …, ForeignKey("parent.col"), …)`。
    struct Column {
        name: String,
        ty: String,
        primary: bool,
        /// `(父表, 被引用列)`；目标列缺失时为空串。
        foreign: Vec<(String, String)>,
    }

    fn parse_column(line: &str) -> Option<Column> {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#')
            || trimmed.starts_with('@')
            || trimmed.starts_with("def ")
            || trimmed.starts_with("class ")
            || trimmed.starts_with("__")
        {
            return None;
        }
        let (name, end) = text::read_ident(trimmed, 0)?;
        let rest = trimmed.get(end..)?.trim_start();
        let rest = rest.strip_prefix('=')?.trim_start();
        let call = ["Column(", "mapped_column("]
            .iter()
            .find(|prefix| rest.starts_with(*prefix))?;
        let inner = rest.get(call.len()..)?;
        let ty = column_type(inner);
        let primary = rest.contains("primary_key") && rest.contains("True");
        let foreign = foreign_refs(rest);
        Some(Column {
            name: name.to_string(),
            ty,
            primary,
            foreign,
        })
    }

    /// `Column(Integer, …)` 的第一个类型参数;`mapped_column` 没有显式类型时返回 unknown。
    fn column_type(inner: &str) -> String {
        let first = inner.split(',').next().unwrap_or("").trim();
        let token: String = first
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.'))
            .collect();
        let token = token.rsplit('.').next().unwrap_or(&token).trim();
        if token.is_empty() || matches!(token, "ForeignKey" | "primary_key" | "nullable") {
            "unknown".to_string()
        } else {
            token.to_string()
        }
    }

    /// 收集 `ForeignKey("parent.col")` 的父表与被引用列。
    fn foreign_refs(text: &str) -> Vec<(String, String)> {
        let mut tables = Vec::new();
        let mut start = 0usize;
        while let Some(offset) = text[start..].find("ForeignKey(") {
            let at = start + offset + "ForeignKey(".len();
            let Some(quote) = text
                .get(at..)
                .and_then(|rest| rest.find(['"', '\'']))
                .map(|offset| at + offset)
            else {
                break;
            };
            let Some(literal) = text::read_string_literal(text, quote) else {
                break;
            };
            if let Some((parent, column)) = literal.value.rsplit_once('.') {
                tables.push((parent.to_string(), column.to_string()));
            }
            start = literal.end;
        }
        tables
    }
}

/// Prisma 入口(供 `data.rs` 转发)。
pub(crate) fn extract_prisma(path: &str, source: &str) -> FileFragment {
    prisma::extract(path, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(source: &str, literals: &[super::super::embedded::LiteralSpan]) -> String {
        let mut bytes = source.as_bytes().to_vec();
        for literal in literals {
            if let Some(range) = bytes.get_mut(literal.start..literal.end) {
                for byte in range {
                    if !matches!(*byte, b'\n' | b'\r') {
                        *byte = b' ';
                    }
                }
            }
        }
        String::from_utf8(bytes).unwrap_or_else(|_| source.to_string())
    }

    fn diesel_fragment(source: &str) -> FileFragment {
        let literals = super::super::embedded::literals(karta_model::Language::Rust, source);
        let code = blank(source, &literals);
        let mut builder = Builder::new("src/schema.rs", &[]);
        diesel::scan(&code, &mut builder);
        builder.finish()
    }

    #[test]
    fn diesel_table_and_joinable_are_extracted() {
        let source = "\
diesel::table! {
    users (id) {
        id -> BigInt,
        org_id -> BigInt,
        email -> Text,
    }
}
diesel::joinable!(orders -> users (user_id));
";
        let fragment = diesel_fragment(source);
        let table = fragment
            .nodes
            .iter()
            .find(|node| node.id == "table:users")
            .expect("users 表");
        assert_eq!(table.line, 2);
        assert_eq!(
            table.signature.as_deref(),
            Some("id: BigInt PK, org_id: BigInt, email: Text")
        );
        let foreign = fragment
            .unresolved
            .iter()
            .find(|reference| reference.relation == karta_model::Relation::ForeignKey)
            .expect("joinable 外键");
        assert_eq!(foreign.src, "table:orders");
        assert_eq!(foreign.name, "table:users");
        assert_eq!(foreign.line, 8);
    }

    #[test]
    fn diesel_writes_and_loads_are_precise() {
        let source = "\
use diesel::prelude::*;
use crate::schema::users;

pub fn store(conn: &mut PgConnection, user: NewUser) -> QueryResult<usize> {
    diesel::insert_into(users).values(&user).execute(conn)?;
    let rows = users::table.filter(users::id.gt(0)).load::<User>(conn)?;
    diesel::update(users).set(users::name.eq(\"x\")).execute(conn)?;
    diesel::delete(users).execute(conn)?;
    Ok(rows.len())
}

pub fn load_config(path: &str) -> Config {
    Config::load(path)
}
";
        let fragment = diesel_fragment(source);
        let writes: Vec<&str> = fragment
            .unresolved
            .iter()
            .filter(|reference| reference.relation == karta_model::Relation::WritesTable)
            .map(|reference| reference.name.as_str())
            .collect();
        assert_eq!(
            writes,
            vec!["table:users", "table:users", "table:users"],
            "只认 insert_into/update/delete(users),Config::load 不产读写"
        );
        let reads: Vec<&str> = fragment
            .unresolved
            .iter()
            .filter(|reference| reference.relation == karta_model::Relation::ReadsTable)
            .map(|reference| reference.name.as_str())
            .collect();
        assert_eq!(reads, vec!["table:users"]);
        let write = fragment
            .unresolved
            .iter()
            .find(|reference| reference.relation == karta_model::Relation::WritesTable)
            .expect("写表");
        assert_eq!(write.line, 5);
        // 单元测试构造器没有 AST 节点,owner 退化为文件节点。
        assert_eq!(write.src, "file:src/schema.rs");
    }

    #[test]
    fn diesel_table_static_resolves_to_the_real_table_name() {
        // 真实 Diesel 写法：insert_into(users::table) / users::table.load()。
        // 之前会把 `::table` 当成表名，产出一张虚假的 `table:table` 隐式表。
        let source = "use diesel::prelude::*;

diesel::table! {
    users (id) {
        id -> BigInt,
    }
}

pub fn sync(conn: &mut PgConnection) -> QueryResult<usize> {
    diesel::insert_into(users::table).values(id.eq(1)).execute(conn)?;
    let rows = users::table.load::<User>(conn)?;
    Ok(rows.len())
}
";
        let fragment = diesel_fragment(source);
        let writes: Vec<&str> = fragment
            .unresolved
            .iter()
            .filter(|reference| reference.relation == karta_model::Relation::WritesTable)
            .map(|reference| reference.name.as_str())
            .collect();
        assert_eq!(writes, vec!["table:users"]);
        let reads: Vec<&str> = fragment
            .unresolved
            .iter()
            .filter(|reference| reference.relation == karta_model::Relation::ReadsTable)
            .map(|reference| reference.name.as_str())
            .collect();
        assert_eq!(reads, vec!["table:users"]);
        assert!(
            fragment
                .unresolved
                .iter()
                .all(|reference| reference.name != "table:table"),
            "绝不能把 ::table 静态当成表名"
        );
    }

    #[test]
    fn diesel_load_without_table_marker_is_ignored() {
        let source = "\
use diesel::prelude::*;
pub fn read(conn: &mut PgConnection) -> QueryResult<Vec<User>> {
    let query = build_query();
    query.load(conn)
}
";
        let fragment = diesel_fragment(source);
        assert!(fragment.unresolved.is_empty());
    }

    #[test]
    fn prisma_models_map_and_relation() {
        let source = "\
model User {
  id    Int    @id @default(autoincrement())
  email String
  posts Post[]
  @@map(\"users\")
}

model Post {
  id       Int  @id
  authorId Int
  author   User @relation(fields: [authorId], references: [id])
}
";
        let fragment = prisma::extract("prisma/schema.prisma", source);
        let user = fragment
            .nodes
            .iter()
            .find(|node| node.id == "table:users")
            .expect("@@map users");
        assert_eq!(user.line, 5);
        assert_eq!(user.signature.as_deref(), Some("id: Int PK, email: String"));
        assert!(fragment.nodes.iter().any(|node| node.id == "table:post"));
        let foreign = fragment
            .unresolved
            .iter()
            .find(|reference| reference.relation == karta_model::Relation::ForeignKey)
            .expect("Post -> User");
        assert_eq!(foreign.src, "table:post");
        assert_eq!(foreign.name, "table:users");
        assert_eq!(foreign.line, 5, "证据行取父表 @@map 定义行");
    }

    #[test]
    fn prisma_unknown_relation_target_is_ignored() {
        let source = "\
model Post {
  id       Int  @id
  authorId Int
  author   Ghost @relation(fields: [authorId], references: [id])
}
";
        let fragment = prisma::extract("prisma/schema.prisma", source);
        assert!(fragment.unresolved.is_empty());
    }

    #[test]
    fn sqlalchemy_tablename_and_foreign_keys_are_extracted() {
        let source = "\
from sqlalchemy import Column, ForeignKey, Integer, String
from sqlalchemy.orm import declarative_base

Base = declarative_base()

class User(Base):
    __tablename__ = \"users\"

    id = Column(Integer, primary_key=True)
    org_id = Column(Integer, ForeignKey(\"orgs.id\"), nullable=False)
    email = Column(String(120))

class Order(Base):
    __tablename__ = \"orders\"

    id = Column(Integer, primary_key=True)
    user_id = Column(Integer, ForeignKey(\"users.id\"), nullable=False)
";
        let class_nodes = vec![
            Node {
                id: "models.py::User".to_string(),
                label: "User".to_string(),
                kind: NodeKind::Struct,
                file: "models.py".to_string(),
                line: 6,
                end_line: 12,
                signature: None,
                language: Some("python".to_string()),
                doc: None,
                deprecated: false,
            },
            Node {
                id: "models.py::Order".to_string(),
                label: "Order".to_string(),
                kind: NodeKind::Struct,
                file: "models.py".to_string(),
                line: 14,
                end_line: 18,
                signature: None,
                language: Some("python".to_string()),
                doc: None,
                deprecated: false,
            },
        ];
        let mut builder = Builder::new("models.py", &class_nodes);
        sqlalchemy::scan("models.py", source, &class_nodes, &mut builder);
        let fragment = builder.finish();
        let user = fragment
            .nodes
            .iter()
            .find(|node| node.id == "table:users")
            .expect("users");
        assert_eq!(user.line, 7);
        assert_eq!(
            user.signature.as_deref(),
            Some("id: Integer PK, org_id: Integer FK, email: String")
        );
        let foreign: Vec<(&str, &str, u32)> = fragment
            .unresolved
            .iter()
            .filter(|reference| reference.relation == karta_model::Relation::ForeignKey)
            .map(|reference| {
                (
                    reference.src.as_str(),
                    reference.name.as_str(),
                    reference.line,
                )
            })
            .collect();
        assert_eq!(
            foreign,
            vec![
                ("table:users", "table:orgs", 10),
                ("table:orders", "table:users", 17),
            ]
        );
    }
}
