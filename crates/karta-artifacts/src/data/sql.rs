//! SQL AST 事实收集:DDL、外键、DML 读写与 CTE 作用域。
//!
//! 本文件包含:
//! - [`SqlFacts`] —一次解析得到的表定义、外键、读表与写表事实(全部排序去重);
//! - [`TableDef`]/[`TableUse`]/[`ForeignKeyFact`] —单条事实;
//! - [`analyze`] —按「GenericDialect 为主,PostgreSQL/MySQL/SQLite 保守回退」的
//!   顺序解析;整体失败时按分号切分逐条重试,单条坏 SQL 不拖垮整个脚本;
//! - [`signature`] —`CREATE TABLE` 的前 8 列 `name: type PK/FK` 摘要;
//! - 递归收集器 —`Query`/`SetExpr`/`TableFactor`/`Expr` 子查询、CTE 名排除、
//!   `INSERT … SELECT` 同时写目标/读来源。
//!
//! 纪律:
//! - **只按 AST 事实产出**:动态表名、`TableFactor::Function`、CTE 别名一律跳过;
//! - **行号取表标识符真实出现处**(TokenWithSpan 的 span),取不到才回退到语句行;
//! - 列/表级 `REFERENCES` 与 `ALTER TABLE … ADD FOREIGN KEY` 都产出
//!   子表 → 父表事实,不产节点(节点只由 `CREATE TABLE` 定义方产出);
//! - 所有事实都用 `BTreeMap`/`BTreeSet` 去重排序,不依赖 `HashMap` 迭代顺序。

use std::collections::{BTreeMap, BTreeSet};

use sqlparser::ast::{
    AlterTableOperation, BinaryOperator, ColumnDef, ColumnOption, Expr, FromTable, FunctionArg,
    FunctionArgExpr, FunctionArguments, IndexColumn, Join, JoinConstraint, JoinOperator,
    ObjectName, OnConflictAction, OnInsert, Query, Select, SetExpr, Spanned, Statement,
    TableConstraint, TableFactor, TableObject, TableWithJoins, UpdateTableFromKind,
};
use sqlparser::dialect::{GenericDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
use sqlparser::parser::Parser;

use karta_index::{canonical_table_name, table_id};

/// 列摘要与结构化列共用的单表上限（放宽自旧的 8 列）。
pub(crate) const MAX_DATA_COLUMNS: usize = 20;

/// 一张表的结构化列事实（仅 schema 定义可产出）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ColumnFact {
    pub name: String,
    pub ty: String,
    pub primary_key: bool,
    pub foreign_key: bool,
    pub ordinal: u32,
    pub total_columns: u32,
    pub line: u32,
}

/// 一张表的定义事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableDef {
    /// 规范表 ID(`table:<name>`)。
    pub id: String,
    /// 定义所在行(表标识符真实出现处)。
    pub line: u32,
    /// 前 20 列摘要（超出附 `+N 列`）；没有列定义时为 `None`。
    pub signature: Option<String>,
    /// 结构化列（最多 [`MAX_DATA_COLUMNS`] 列，`total_columns` 保留真实总数）。
    pub columns: Vec<ColumnFact>,
}

/// 一次读/写表事实。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TableUse {
    /// 规范表 ID(`table:<name>`)。
    pub id: String,
    /// 表标识符真实出现行。
    pub line: u32,
}

/// 一条子表 → 父表外键事实。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ForeignKeyFact {
    /// 子表规范 ID。
    pub child: String,
    /// 父表规范 ID。
    pub parent: String,
    /// 子表外键列（列级/表级声明中的真实列名）。
    pub source_column: Option<String>,
    /// 父表被引用列（`REFERENCES parent(col)` 的 col）。
    pub target_column: Option<String>,
    /// 父表标识符(`REFERENCES <parent>`)真实出现行。
    pub line: u32,
}

/// 源码 SQL `JOIN … ON` 中一组等值列绑定。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct JoinFact {
    pub src_table: String,
    pub dst_table: String,
    pub source_column: String,
    pub target_column: String,
    pub line: u32,
}

/// 一次 SQL 解析得到的全部事实。
#[derive(Debug, Default, Clone)]
pub(crate) struct SqlFacts {
    /// 表定义(按 ID 排序,同 ID 保留最早定义)。
    pub tables: Vec<TableDef>,
    /// 外键(去重排序)。
    pub foreign_keys: Vec<ForeignKeyFact>,
    /// SQL JOIN 等值列事实(去重排序)。
    pub joins: Vec<JoinFact>,
    /// 读表(去重排序)。
    pub reads: Vec<TableUse>,
    /// 写表(去重排序)。
    pub writes: Vec<TableUse>,
    /// 是否至少解析成功了一条语句(整份或分片);全失败时调用方应明确报错。
    pub parsed: bool,
}

/// 解析并收集一段 SQL 的全部事实。
///
/// 整个脚本解析失败时才逐条重试:迁移脚本里常混着厂商专有存储过程,一条坏
/// 语句不应该让整份 DDL 归零。逐条路径只收成功解析的那几条。
pub(crate) fn analyze(source: &str) -> SqlFacts {
    // Windows 编辑器（含 PowerShell 重定向、部分 MySQL 导出）常写入 UTF-8 BOM；
    // sqlparser 会把 \u{feff} 当成首条语句的一部分，导致第一段 `CREATE TABLE` 解析失败而
    // 退化成"只有读写、没有定义"的隐式表。BOM 只占首行零宽位置，剥掉不改变任何行号。
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut facts = FactsBuilder::default();
    if let Some(statements) = parse_any(source) {
        let context = Context {
            text: source,
            base_line: 1,
        };
        for statement in &statements {
            collect_statement(statement, &context, &mut facts, &BTreeSet::new());
        }
        return facts.finish(true);
    }
    let mut parsed = false;
    for chunk in split_chunks(source) {
        let Some(statements) = parse_any(chunk.text) else {
            continue;
        };
        parsed = true;
        let context = Context {
            text: chunk.text,
            base_line: chunk.base_line,
        };
        for statement in &statements {
            collect_statement(statement, &context, &mut facts, &BTreeSet::new());
        }
    }
    facts.finish(parsed)
}

/// 按方言顺序尝试解析;先成功者生效,避免多方言重复产出。
fn parse_any(source: &str) -> Option<Vec<Statement>> {
    if let Ok(statements) = Parser::parse_sql(&GenericDialect {}, source) {
        return Some(statements);
    }
    if let Ok(statements) = Parser::parse_sql(&PostgreSqlDialect {}, source) {
        return Some(statements);
    }
    if let Ok(statements) = Parser::parse_sql(&MySqlDialect {}, source) {
        return Some(statements);
    }
    if let Ok(statements) = Parser::parse_sql(&SQLiteDialect {}, source) {
        return Some(statements);
    }
    None
}

/// 逐条收集时的累加器(去重 + 稳定排序)。
#[derive(Default)]
struct FactsBuilder {
    tables: BTreeMap<String, TableDef>,
    foreign_keys: BTreeSet<ForeignKeyFact>,
    joins: BTreeSet<JoinFact>,
    reads: BTreeSet<TableUse>,
    writes: BTreeSet<TableUse>,
}

impl FactsBuilder {
    fn finish(self, parsed: bool) -> SqlFacts {
        SqlFacts {
            tables: self.tables.into_values().collect(),
            foreign_keys: self.foreign_keys.into_iter().collect(),
            joins: self.joins.into_iter().collect(),
            reads: self.reads.into_iter().collect(),
            writes: self.writes.into_iter().collect(),
            parsed,
        }
    }

    fn table(&mut self, def: TableDef) {
        self.tables.entry(def.id.clone()).or_insert(def);
    }

    fn foreign_key(
        &mut self,
        child: &str,
        parent: &str,
        source_column: Option<&str>,
        target_column: Option<&str>,
        line: u32,
    ) {
        if child == parent {
            // 自引用外键没有可落的有向边(核心链接阶段跳过自环),不制造死引用。
            return;
        }
        self.foreign_keys.insert(ForeignKeyFact {
            child: child.to_string(),
            parent: parent.to_string(),
            source_column: source_column.map(str::to_string),
            target_column: target_column.map(str::to_string),
            line,
        });
    }

    fn join(&mut self, fact: JoinFact) {
        if fact.src_table == fact.dst_table {
            return;
        }
        self.joins.insert(fact);
    }

    fn read(&mut self, use_fact: TableUse) {
        self.reads.insert(use_fact);
    }

    fn write(&mut self, use_fact: TableUse) {
        self.writes.insert(use_fact);
    }
}

/// 一次收集的行号上下文。
struct Context<'a> {
    /// 本次解析的 SQL 文本(整份脚本或单个分片)。
    text: &'a str,
    /// `text` 第一行在原始文件里的绝对行号(分片回退时 > 1)。
    base_line: u32,
}

impl Context<'_> {
    /// 绝对行号 = 分片起始行 + 语句内相对行 - 1。
    fn span_line(&self, span: sqlparser::tokenizer::Span) -> Option<u32> {
        if span.start.line == 0 {
            return None;
        }
        let relative = u32::try_from(span.start.line).ok()?;
        Some(self.base_line.saturating_add(relative.saturating_sub(1)))
    }

    /// 表/列标识符的真实行;span 为空时在本次解析文本里按整词回退查找。
    fn name_line(&self, name: &ObjectName, fallback: u32) -> u32 {
        if let Some(line) = self.span_line(name.span()) {
            return line;
        }
        last_ident(name)
            .and_then(|needle| self.search_line(&needle, fallback))
            .unwrap_or(fallback)
    }

    /// 从绝对行 `from_line` 起按整词搜索,返回绝对行。
    fn search_line(&self, needle: &str, from_line: u32) -> Option<u32> {
        let skip = usize::try_from(from_line.saturating_sub(self.base_line)).unwrap_or(0);
        for (index, text) in self.text.split('\n').enumerate().skip(skip) {
            if contains_word(text, needle) {
                let offset = u32::try_from(index).unwrap_or(u32::MAX);
                return Some(self.base_line.saturating_add(offset));
            }
        }
        None
    }
}

/// 大小写不敏感、按标识符边界匹配。
fn contains_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let haystack_lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    let mut start = 0usize;
    while let Some(offset) = haystack_lower[start..].find(&needle_lower) {
        let at = start + offset;
        let before = haystack_lower[..at].chars().next_back();
        let after = haystack_lower[at + needle_lower.len()..].chars().next();
        let boundary = |c: Option<char>| {
            c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        };
        if boundary(before) && boundary(after) {
            return true;
        }
        start = at + needle_lower.len();
    }
    false
}

/// `ObjectName` 的最后一段标识符文本。
fn last_ident(name: &ObjectName) -> Option<String> {
    name.0
        .last()
        .and_then(|part| part.as_ident())
        .map(|ident| ident.value.clone())
}

/// 规范表名:取最后一段标识符,交给核心 helper 折叠引号/schema。
fn canonical_name(name: &ObjectName) -> Option<String> {
    let raw = last_ident(name).unwrap_or_else(|| name.to_string());
    canonical_table_name(&raw)
}

/// 规范表 ID + 规范名;无法规范化时返回 `None`。
fn canonical_id(name: &ObjectName) -> Option<(String, String)> {
    let short = canonical_name(name)?;
    let id = table_id(&short)?;
    Some((id, short))
}

/// 按语句种类收集事实。
fn collect_statement(
    statement: &Statement,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
    ctes: &BTreeSet<String>,
) {
    match statement {
        Statement::CreateTable(create) => {
            let created = if create.temporary || create.external {
                None
            } else {
                canonical_id(&create.name)
            };
            if let Some((id, _short)) = created.as_ref() {
                let line = context.name_line(&create.name, statement_line(statement, context));
                facts.table(TableDef {
                    id: id.clone(),
                    line,
                    signature: table_signature(&create.columns, &create.constraints),
                    columns: collect_columns(
                        &create.columns,
                        &create.constraints,
                        context,
                        statement_line(statement, context),
                    ),
                });
                collect_create_table_keys(
                    id,
                    &create.columns,
                    &create.constraints,
                    context,
                    statement_line(statement, context),
                    facts,
                );
            }
            if let Some(query) = &create.query {
                collect_query(query, ctes, context, facts);
            }
        }
        Statement::AlterTable {
            name, operations, ..
        } => {
            let Some((child, _)) = canonical_id(name) else {
                return;
            };
            let fallback = statement_line(statement, context);
            for operation in operations {
                match operation {
                    AlterTableOperation::AddConstraint { constraint, .. } => {
                        collect_table_constraint_fk(&child, constraint, context, fallback, facts);
                    }
                    AlterTableOperation::AddColumn { column_def, .. } => {
                        collect_column_fk(&child, column_def, context, fallback, facts);
                    }
                    _ => {}
                }
            }
        }
        Statement::Insert(insert) => {
            if let TableObject::TableName(name) = &insert.table
                && let Some((id, _short)) = canonical_id(name)
            {
                let line = context.name_line(name, statement_line(statement, context));
                facts.write(TableUse { id, line });
            }
            if let Some(source) = &insert.source {
                collect_query(source, ctes, context, facts);
            }
            for assignment in &insert.assignments {
                collect_expr(&assignment.value, ctes, context, facts);
            }
            match &insert.on {
                Some(OnInsert::DuplicateKeyUpdate(assignments)) => {
                    for assignment in assignments {
                        collect_expr(&assignment.value, ctes, context, facts);
                    }
                }
                Some(OnInsert::OnConflict(conflict)) => {
                    if let OnConflictAction::DoUpdate(update) = &conflict.action {
                        for assignment in &update.assignments {
                            collect_expr(&assignment.value, ctes, context, facts);
                        }
                        if let Some(selection) = &update.selection {
                            collect_expr(selection, ctes, context, facts);
                        }
                    }
                }
                _ => {}
            }
        }
        Statement::Update {
            table,
            assignments,
            from,
            selection,
            ..
        } => {
            collect_write_relation(table, context, statement_line(statement, context), facts);
            for join in &table.joins {
                collect_table_factor(
                    &join.relation,
                    UseKind::Read,
                    ctes,
                    context,
                    statement_line(statement, context),
                    facts,
                );
            }
            if let Some(from) = from {
                let tables = match from {
                    UpdateTableFromKind::BeforeSet(tables)
                    | UpdateTableFromKind::AfterSet(tables) => tables,
                };
                for table in tables {
                    collect_table_with_joins(table, UseKind::Read, ctes, context, facts);
                }
            }
            for assignment in assignments {
                collect_expr(&assignment.value, ctes, context, facts);
            }
            if let Some(selection) = selection {
                collect_expr(selection, ctes, context, facts);
            }
        }
        Statement::Delete(delete) => {
            let fallback = statement_line(statement, context);
            let targets: &[TableWithJoins] = match &delete.from {
                FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables) => tables,
            };
            for table in targets {
                collect_table_with_joins(table, UseKind::Write, ctes, context, facts);
            }
            if let Some(using) = &delete.using {
                for table in using {
                    collect_table_with_joins(table, UseKind::Read, ctes, context, facts);
                }
            }
            if let Some(selection) = &delete.selection {
                collect_expr(selection, ctes, context, facts);
            }
            for name in &delete.tables {
                // MySQL 多表删除:显式列表里的表是删除目标。
                if let Some((id, _)) = canonical_id(name) {
                    let line = context.name_line(name, fallback);
                    facts.write(TableUse { id, line });
                }
            }
        }
        Statement::Merge { table, source, .. } => {
            let fallback = statement_line(statement, context);
            collect_write_table_factor(table, context, fallback, facts);
            collect_table_factor(source, UseKind::Read, ctes, context, fallback, facts);
        }
        Statement::Truncate { table_names, .. } => {
            let fallback = statement_line(statement, context);
            for target in table_names {
                if let Some((id, _)) = canonical_id(&target.name) {
                    let line = context.name_line(&target.name, fallback);
                    facts.write(TableUse { id, line });
                }
            }
        }
        Statement::Query(query) => collect_query(query, ctes, context, facts),
        Statement::CreateView { query, .. } => collect_query(query, ctes, context, facts),
        _ => {}
    }
}

/// UPDATE 的写目标:只取第一个基表,JOIN/FROM 里的表另算读。
fn collect_write_relation(
    table: &TableWithJoins,
    context: &Context<'_>,
    fallback: u32,
    facts: &mut FactsBuilder,
) {
    collect_write_table_factor(&table.relation, context, fallback, facts);
}

/// 只把「真实基表」写成写事实;子查询/表函数不猜。
fn collect_write_table_factor(
    factor: &TableFactor,
    context: &Context<'_>,
    fallback: u32,
    facts: &mut FactsBuilder,
) {
    match factor {
        TableFactor::Table { name, args, .. } if args.is_none() => {
            if let Some((id, _)) = canonical_id(name) {
                let line = context.name_line(name, fallback);
                facts.write(TableUse { id, line });
            }
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => collect_write_table_factor(&table_with_joins.relation, context, fallback, facts),
        _ => {}
    }
}

/// 读/写方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UseKind {
    Read,
    Write,
}

/// 收集 `FROM`/`JOIN` 组合：照旧收集读写，同时从 `ON` 等值条件提取列级 JOIN 事实。
fn collect_table_with_joins(
    table: &TableWithJoins,
    kind: UseKind,
    ctes: &BTreeSet<String>,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
) {
    let fallback = context.base_line;
    collect_table_factor(&table.relation, kind, ctes, context, fallback, facts);
    let mut aliases: BTreeMap<String, (String, String)> = BTreeMap::new();
    register_factor_alias(&table.relation, &mut aliases, ctes);
    for join in &table.joins {
        register_factor_alias(&join.relation, &mut aliases, ctes);
        collect_join(join, ctes, context, facts);
        if let JoinConstraint::On(expr) = join_constraint(join) {
            collect_join_on(expr, &aliases, context, facts);
        }
    }
}

/// 记住表因子可用的限定符：显式别名优先，同时保留物理表名（`schema.table` 的最后一段）。
fn register_factor_alias(
    factor: &TableFactor,
    aliases: &mut BTreeMap<String, (String, String)>,
    ctes: &BTreeSet<String>,
) {
    match factor {
        TableFactor::Table {
            name, alias, args, ..
        } => {
            if args.is_some() {
                return;
            }
            let Some((id, short)) = canonical_id(name) else {
                return;
            };
            if ctes.contains(&short) {
                return;
            }
            if let Some(alias) = alias {
                aliases.insert(
                    alias.name.value.to_ascii_lowercase(),
                    (id.clone(), short.clone()),
                );
            }
            aliases
                .entry(short.to_ascii_lowercase())
                .or_insert((id.clone(), short.clone()));
            aliases.insert(id.clone(), (id, short));
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            register_factor_alias(&table_with_joins.relation, aliases, ctes);
        }
        TableFactor::Pivot { table, .. }
        | TableFactor::Unpivot { table, .. }
        | TableFactor::MatchRecognize { table, .. } => register_factor_alias(table, aliases, ctes),
        _ => {}
    }
}

fn join_constraint(join: &Join) -> &JoinConstraint {
    match &join.join_operator {
        JoinOperator::Join(c)
        | JoinOperator::Inner(c)
        | JoinOperator::Left(c)
        | JoinOperator::LeftOuter(c)
        | JoinOperator::Right(c)
        | JoinOperator::RightOuter(c)
        | JoinOperator::FullOuter(c)
        | JoinOperator::Semi(c)
        | JoinOperator::LeftSemi(c)
        | JoinOperator::RightSemi(c)
        | JoinOperator::Anti(c)
        | JoinOperator::LeftAnti(c)
        | JoinOperator::RightAnti(c)
        | JoinOperator::StraightJoin(c)
        | JoinOperator::AsOf { constraint: c, .. } => c,
        JoinOperator::CrossJoin | JoinOperator::CrossApply | JoinOperator::OuterApply => {
            &JoinConstraint::None
        }
    }
}

type AliasScope = BTreeMap<String, (String, String)>;

/// 在一段 `ON` 表达式里递归找 `a.col = b.col`；只认能由当前 FROM/JOIN 别名解析的两侧。
fn collect_join_on(
    expr: &Expr,
    aliases: &AliasScope,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
) {
    match expr {
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => {
            if let (Some((src, src_col)), Some((dst, dst_col))) = (
                resolve_column(left, aliases),
                resolve_column(right, aliases),
            ) && src != dst
            {
                let line = context.span_line(expr.span()).unwrap_or(context.base_line);
                facts.join(JoinFact {
                    src_table: src,
                    dst_table: dst,
                    source_column: src_col,
                    target_column: dst_col,
                    line,
                });
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_join_on(left, aliases, context, facts);
            collect_join_on(right, aliases, context, facts);
        }
        Expr::Nested(inner) => collect_join_on(inner, aliases, context, facts),
        _ => {}
    }
}

/// 将 `alias.column`（或 `schema.table.column`）解析到真实表 ID 与列名；无别名不猜。
fn resolve_column(expr: &Expr, aliases: &AliasScope) -> Option<(String, String)> {
    let parts = match expr {
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => parts,
        _ => return None,
    };
    let column = parts.last()?.value.clone();
    let qualifier = parts.get(parts.len() - 2)?.value.to_ascii_lowercase();
    let (table_id, _) = aliases.get(&qualifier)?;
    Some((table_id.clone(), column))
}

/// JOIN 的右表恒为读取。
fn collect_join(
    join: &Join,
    ctes: &BTreeSet<String>,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
) {
    collect_table_factor(
        &join.relation,
        UseKind::Read,
        ctes,
        context,
        context.base_line,
        facts,
    );
}

/// 收集一个表因子(基表/派生表/嵌套连接)。
fn collect_table_factor(
    factor: &TableFactor,
    kind: UseKind,
    ctes: &BTreeSet<String>,
    context: &Context<'_>,
    fallback: u32,
    facts: &mut FactsBuilder,
) {
    match factor {
        TableFactor::Table { name, args, .. } => {
            if args.is_some() {
                // `FROM generate_series(…)` 之类的表函数不是物理表。
                return;
            }
            let Some((id, short)) = canonical_id(name) else {
                return;
            };
            if ctes.contains(&short) {
                // CTE 别名是本次查询的临时结果,不是物理表;它内部的真实源表由
                // `collect_query` 单独递归收集。
                return;
            }
            let line = context.name_line(name, fallback);
            match kind {
                UseKind::Read => facts.read(TableUse { id, line }),
                UseKind::Write => facts.write(TableUse { id, line }),
            }
        }
        TableFactor::Derived { subquery, .. } => {
            collect_query(subquery, ctes, context, facts);
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            collect_table_factor(
                &table_with_joins.relation,
                kind,
                ctes,
                context,
                fallback,
                facts,
            );
            for join in &table_with_joins.joins {
                collect_join(join, ctes, context, facts);
            }
        }
        TableFactor::Pivot { table, .. }
        | TableFactor::Unpivot { table, .. }
        | TableFactor::MatchRecognize { table, .. } => {
            collect_table_factor(table, kind, ctes, context, fallback, facts);
        }
        _ => {}
    }
}

/// 收集查询:先登记本层 CTE 名,再递归 CTE 体与主体。
fn collect_query(
    query: &Query,
    outer_ctes: &BTreeSet<String>,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
) {
    let mut ctes = outer_ctes.clone();
    if let Some(with) = &query.with {
        for cte in &with.cte_tables {
            if let Some(short) = canonical_table_name(&cte.alias.name.value) {
                ctes.insert(short);
            }
        }
        for cte in &with.cte_tables {
            collect_query(&cte.query, &ctes, context, facts);
        }
    }
    collect_set_expr(&query.body, &ctes, context, facts);
}

/// 收集集合表达式(SELECT / 子查询 / UNION / INSERT-SELECT 等)。
fn collect_set_expr(
    body: &SetExpr,
    ctes: &BTreeSet<String>,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
) {
    match body {
        SetExpr::Select(select) => collect_select(select, ctes, context, facts),
        SetExpr::Query(query) => collect_query(query, ctes, context, facts),
        SetExpr::SetOperation { left, right, .. } => {
            collect_set_expr(left, ctes, context, facts);
            collect_set_expr(right, ctes, context, facts);
        }
        SetExpr::Insert(statement) | SetExpr::Update(statement) | SetExpr::Delete(statement) => {
            collect_statement(statement, context, facts, ctes);
        }
        SetExpr::Table(table) => {
            let Some(name) = &table.table_name else {
                return;
            };
            let raw = match &table.schema_name {
                Some(schema) => format!("{schema}.{name}"),
                None => name.clone(),
            };
            let Some(short) = canonical_table_name(&raw) else {
                return;
            };
            if ctes.contains(&short) {
                return;
            }
            if let Some(id) = table_id(&short) {
                facts.read(TableUse {
                    id,
                    line: context.base_line,
                });
            }
        }
        SetExpr::Values(_) => {}
    }
}

/// 收集单条 SELECT。
fn collect_select(
    select: &Select,
    ctes: &BTreeSet<String>,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
) {
    for table in &select.from {
        collect_table_with_joins(table, UseKind::Read, ctes, context, facts);
    }
    for item in &select.projection {
        if let Some(expr) = select_item_expr(item) {
            collect_expr(expr, ctes, context, facts);
        }
    }
    if let Some(selection) = &select.selection {
        collect_expr(selection, ctes, context, facts);
    }
    if let Some(having) = &select.having {
        collect_expr(having, ctes, context, facts);
    }
    if let Some(qualify) = &select.qualify {
        collect_expr(qualify, ctes, context, facts);
    }
}

/// SELECT 投影里的表达式(通配符没有子查询)。
fn select_item_expr(item: &sqlparser::ast::SelectItem) -> Option<&Expr> {
    match item {
        sqlparser::ast::SelectItem::UnnamedExpr(expr) => Some(expr),
        sqlparser::ast::SelectItem::ExprWithAlias { expr, .. } => Some(expr),
        _ => None,
    }
}

/// 递归表达式里的子查询(WHERE/HAVING/投影/函数参数都可能藏 FROM)。
fn collect_expr(
    expr: &Expr,
    ctes: &BTreeSet<String>,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
) {
    match expr {
        Expr::Subquery(query) => collect_query(query, ctes, context, facts),
        Expr::Exists { subquery, .. } => collect_query(subquery, ctes, context, facts),
        Expr::InSubquery { expr, subquery, .. } => {
            collect_expr(expr, ctes, context, facts);
            collect_query(subquery, ctes, context, facts);
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_expr(left, ctes, context, facts);
            collect_expr(right, ctes, context, facts);
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Nested(expr)
        | Expr::Cast { expr, .. }
        | Expr::IsNull(expr)
        | Expr::IsNotNull(expr) => collect_expr(expr, ctes, context, facts),
        Expr::Between {
            expr, low, high, ..
        } => {
            collect_expr(expr, ctes, context, facts);
            collect_expr(low, ctes, context, facts);
            collect_expr(high, ctes, context, facts);
        }
        Expr::InList { expr, list, .. } => {
            collect_expr(expr, ctes, context, facts);
            for item in list {
                collect_expr(item, ctes, context, facts);
            }
        }
        Expr::Like { expr, pattern, .. }
        | Expr::ILike { expr, pattern, .. }
        | Expr::SimilarTo { expr, pattern, .. }
        | Expr::RLike { expr, pattern, .. } => {
            collect_expr(expr, ctes, context, facts);
            collect_expr(pattern, ctes, context, facts);
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(operand) = operand {
                collect_expr(operand, ctes, context, facts);
            }
            for when in conditions {
                collect_expr(&when.condition, ctes, context, facts);
                collect_expr(&when.result, ctes, context, facts);
            }
            if let Some(else_result) = else_result {
                collect_expr(else_result, ctes, context, facts);
            }
        }
        Expr::Tuple(items) => {
            for item in items {
                collect_expr(item, ctes, context, facts);
            }
        }
        Expr::Function(function) => collect_function_args(&function.args, ctes, context, facts),
        _ => {}
    }
}

/// 函数参数里的子查询(`COALESCE((SELECT …), 0)` 等)。
fn collect_function_args(
    args: &FunctionArguments,
    ctes: &BTreeSet<String>,
    context: &Context<'_>,
    facts: &mut FactsBuilder,
) {
    match args {
        FunctionArguments::None => {}
        FunctionArguments::Subquery(query) => collect_query(query, ctes, context, facts),
        FunctionArguments::List(list) => {
            for arg in &list.args {
                let arg_expr = match arg {
                    FunctionArg::Named { arg, .. } | FunctionArg::ExprNamed { arg, .. } => arg,
                    FunctionArg::Unnamed(arg) => arg,
                };
                if let FunctionArgExpr::Expr(expr) = arg_expr {
                    collect_expr(expr, ctes, context, facts);
                }
            }
        }
    }
}

/// `CREATE TABLE` 的列级与表级外键（保留源列/目标列绑定）。
fn collect_create_table_keys(
    child: &str,
    columns: &[ColumnDef],
    constraints: &[TableConstraint],
    context: &Context<'_>,
    fallback: u32,
    facts: &mut FactsBuilder,
) {
    for column in columns {
        collect_column_fk(child, column, context, fallback, facts);
    }
    for constraint in constraints {
        collect_table_constraint_fk(child, constraint, context, fallback, facts);
    }
}

/// 列级 `REFERENCES <parent>(<column>)`。
fn collect_column_fk(
    child: &str,
    column: &ColumnDef,
    context: &Context<'_>,
    fallback: u32,
    facts: &mut FactsBuilder,
) {
    for option in &column.options {
        if let ColumnOption::ForeignKey {
            foreign_table,
            referred_columns,
            ..
        } = &option.option
            && let Some((parent, _)) = canonical_id(foreign_table)
        {
            let line = context.name_line(foreign_table, fallback);
            let target = referred_columns.first().map(|ident| ident.value.as_str());
            facts.foreign_key(
                child,
                &parent,
                Some(column.name.value.as_str()),
                target,
                line,
            );
        }
    }
}

/// 表级 `FOREIGN KEY (<columns>) REFERENCES <parent>(<columns>)`。
fn collect_table_constraint_fk(
    child: &str,
    constraint: &TableConstraint,
    context: &Context<'_>,
    fallback: u32,
    facts: &mut FactsBuilder,
) {
    if let TableConstraint::ForeignKey {
        columns,
        foreign_table,
        referred_columns,
        ..
    } = constraint
        && let Some((parent, _)) = canonical_id(foreign_table)
    {
        let line = context.name_line(foreign_table, fallback);
        if columns.is_empty() {
            facts.foreign_key(child, &parent, None, None, line);
            return;
        }
        for (index, column) in columns.iter().enumerate() {
            let target = referred_columns
                .get(index)
                .map(|ident| ident.value.as_str());
            facts.foreign_key(child, &parent, Some(column.value.as_str()), target, line);
        }
    }
}

/// 收集结构化列（最多 [`MAX_DATA_COLUMNS`] 列；真实总数写入每行 `total_columns`）。
fn collect_columns(
    columns: &[ColumnDef],
    constraints: &[TableConstraint],
    context: &Context<'_>,
    fallback: u32,
) -> Vec<ColumnFact> {
    let Some((primary, foreign)) = column_flags(columns, constraints) else {
        return Vec::new();
    };
    let total = u32::try_from(columns.len()).unwrap_or(u32::MAX);
    columns
        .iter()
        .take(MAX_DATA_COLUMNS)
        .enumerate()
        .map(|(index, column)| {
            let lower = column.name.value.to_ascii_lowercase();
            ColumnFact {
                name: column.name.value.clone(),
                ty: normalize_type(&column.data_type.to_string()),
                primary_key: primary.contains(&lower),
                foreign_key: foreign.contains(&lower),
                ordinal: u32::try_from(index).unwrap_or(u32::MAX),
                total_columns: total,
                line: context.span_line(column.span()).unwrap_or(fallback),
            }
        })
        .collect()
}

/// 列级/表级 PK、FK 列名集合（统一小写比较）。
fn column_flags(
    columns: &[ColumnDef],
    constraints: &[TableConstraint],
) -> Option<(BTreeSet<String>, BTreeSet<String>)> {
    if columns.is_empty() {
        return None;
    }
    let mut primary: BTreeSet<String> = BTreeSet::new();
    let mut foreign: BTreeSet<String> = BTreeSet::new();
    for column in columns {
        for option in &column.options {
            match &option.option {
                ColumnOption::Unique { is_primary, .. } if *is_primary => {
                    insert_lower(&mut primary, &column.name.value);
                }
                ColumnOption::ForeignKey { .. } => {
                    insert_lower(&mut foreign, &column.name.value);
                }
                _ => {}
            }
        }
    }
    for constraint in constraints {
        match constraint {
            TableConstraint::PrimaryKey { columns, .. } => {
                for column in columns {
                    if let Some(name) = index_column_name(column) {
                        insert_lower(&mut primary, &name);
                    }
                }
            }
            TableConstraint::ForeignKey { columns, .. } => {
                for column in columns {
                    insert_lower(&mut foreign, &column.value);
                }
            }
            _ => {}
        }
    }
    Some((primary, foreign))
}

/// `CREATE TABLE` 的列摘要:前 20 列 `name: type PK/FK`，超出附 `+N 列`。
fn table_signature(columns: &[ColumnDef], constraints: &[TableConstraint]) -> Option<String> {
    let (primary, foreign) = column_flags(columns, constraints)?;
    let total = columns.len();
    let columns: Vec<String> = columns
        .iter()
        .take(MAX_DATA_COLUMNS)
        .map(|column| {
            let mut text = format!(
                "{}: {}",
                column.name.value,
                normalize_type(&column.data_type.to_string())
            );
            if primary.contains(&column.name.value.to_ascii_lowercase()) {
                text.push_str(" PK");
            }
            if foreign.contains(&column.name.value.to_ascii_lowercase()) {
                text.push_str(" FK");
            }
            text
        })
        .collect();
    let mut summary = columns.join(", ");
    let shown = columns.len();
    if total > shown {
        summary.push_str(&format!(" (+{} 列)", total - shown));
    }
    Some(summary)
}

/// 主键/外键列名统一按小写比较。
fn insert_lower(set: &mut BTreeSet<String>, name: &str) {
    set.insert(name.to_ascii_lowercase());
}

/// 索引列名(只认简单标识符)。
fn index_column_name(column: &IndexColumn) -> Option<String> {
    match &column.column.expr {
        Expr::Identifier(ident) => Some(ident.value.clone()),
        Expr::CompoundIdentifier(parts) => parts.last().map(|ident| ident.value.clone()),
        _ => None,
    }
}

/// 类型摘要:小写、空白收敛、限长,保证签名稳定可读。
fn normalize_type(raw: &str) -> String {
    let mut normalized = String::new();
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = !normalized.is_empty();
            continue;
        }
        if pending_space && !normalized.is_empty() {
            normalized.push(' ');
        }
        pending_space = false;
        normalized.push(ch.to_ascii_lowercase());
        if normalized.chars().count() >= 40 {
            normalized.push('…');
            break;
        }
    }
    if normalized.is_empty() {
        "unknown".to_string()
    } else {
        normalized
    }
}

/// 语句自身的起始行(span 缺失时退到本次解析起点)。
fn statement_line(statement: &Statement, context: &Context<'_>) -> u32 {
    context
        .span_line(statement.span())
        .unwrap_or(context.base_line)
}

/// 单个 SQL 分片。
struct Chunk<'a> {
    text: &'a str,
    base_line: u32,
}

/// 按顶层分号切分;单引号/双引号/反引号与注释里的分号不算分隔符。
fn split_chunks(source: &str) -> Vec<Chunk<'_>> {
    let bytes = source.as_bytes();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    let mut newlines = 0u32;
    let mut chunk_newlines = 0u32;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                newlines = newlines.saturating_add(1);
                index += 1;
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    if bytes[index] == b'\n' {
                        newlines = newlines.saturating_add(1);
                    }
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            b'\'' | b'"' | b'`' => {
                let quote = bytes[index];
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index += 2;
                    } else if bytes[index] == quote {
                        index += 1;
                        break;
                    } else {
                        if bytes[index] == b'\n' {
                            newlines = newlines.saturating_add(1);
                        }
                        index += 1;
                    }
                }
            }
            b';' => {
                let text = source.get(start..=index).unwrap_or("");
                if !text.trim().is_empty() {
                    chunks.push(Chunk {
                        text,
                        base_line: chunk_newlines.saturating_add(1),
                    });
                }
                index += 1;
                start = index;
                chunk_newlines = newlines;
            }
            _ => {
                index += 1;
            }
        }
    }
    let text = source.get(start..).unwrap_or("");
    if !text.trim().is_empty() {
        chunks.push(Chunk {
            text,
            base_line: chunk_newlines.saturating_add(1),
        });
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads(facts: &SqlFacts) -> Vec<(&str, u32)> {
        facts
            .reads
            .iter()
            .map(|item| (item.id.as_str(), item.line))
            .collect()
    }

    fn writes(facts: &SqlFacts) -> Vec<(&str, u32)> {
        facts
            .writes
            .iter()
            .map(|item| (item.id.as_str(), item.line))
            .collect()
    }

    #[test]
    fn create_table_produces_definition_and_column_foreign_keys() {
        let source = "CREATE TABLE users (\n  id BIGINT PRIMARY KEY,\n  org_id BIGINT REFERENCES orgs(id),\n  email TEXT\n);\n";
        let facts = analyze(source);
        assert_eq!(facts.tables.len(), 1);
        let table = &facts.tables[0];
        assert_eq!(table.id, "table:users");
        assert_eq!(table.line, 1);
        assert_eq!(
            table.signature.as_deref(),
            Some("id: bigint PK, org_id: bigint FK, email: text")
        );
        assert_eq!(facts.foreign_keys.len(), 1);
        assert_eq!(facts.foreign_keys[0].child, "table:users");
        assert_eq!(facts.foreign_keys[0].parent, "table:orgs");
        assert_eq!(facts.foreign_keys[0].line, 3);
    }

    #[test]
    fn unparseable_sql_is_reported_as_unparsed() {
        let facts = analyze("!!! definitely not sql !!!");
        assert!(!facts.parsed);
        assert!(facts.tables.is_empty());
        assert!(analyze("CREATE TABLE t (id INT);").parsed);
    }

    #[test]
    fn utf8_bom_does_not_swallow_the_first_create_table() {
        // Windows 侧常见带 BOM 的迁移脚本：首条 DDL 必须仍然产出真实表定义，
        // 而不是退化成只有读写、没有定义的隐式表。
        let source = "\u{feff}CREATE TABLE orders (\n  id BIGINT PRIMARY KEY,\n  user_id BIGINT REFERENCES users(id)\n);\n\nINSERT INTO orders (id, user_id) VALUES (1, 2);\n";
        let facts = analyze(source);
        assert!(facts.parsed);
        assert_eq!(facts.tables.len(), 1);
        assert_eq!(facts.tables[0].id, "table:orders");
        assert_eq!(facts.tables[0].line, 1);
        assert_eq!(
            facts.writes,
            vec![TableUse {
                id: "table:orders".into(),
                line: 6
            }]
        );
    }

    #[test]
    fn table_signature_keeps_first_twenty_columns_and_reports_overflow() {
        let cols: Vec<String> = (1..=23).map(|i| format!("c{i} INT")).collect();
        let source = format!("CREATE TABLE wide ({});", cols.join(", "));
        let facts = analyze(&source);
        let signature = facts.tables[0].signature.as_deref().expect("签名");
        assert!(signature.contains("c20: int"), "{signature}");
        assert!(!signature.contains("c21:"), "{signature}");
        assert!(signature.contains("+3 列"), "{signature}");
        assert_eq!(facts.tables[0].columns.len(), 20);
        assert_eq!(facts.tables[0].columns[0].total_columns, 23);
    }

    #[test]
    fn joins_keep_alias_qualified_column_bindings_and_real_line() {
        let source = "SELECT o.id, p.sku
FROM orders o
JOIN order_items oi ON oi.order_id = o.id
JOIN products p ON p.id = oi.product_id;";
        let facts = analyze(source);
        let pairs: Vec<(&str, &str, &str, &str, u32)> = facts
            .joins
            .iter()
            .map(|j| {
                (
                    j.src_table.as_str(),
                    j.dst_table.as_str(),
                    j.source_column.as_str(),
                    j.target_column.as_str(),
                    j.line,
                )
            })
            .collect();
        assert!(
            pairs.contains(&("table:order_items", "table:orders", "order_id", "id", 3)),
            "{pairs:?}"
        );
        assert!(
            pairs.contains(&("table:products", "table:order_items", "id", "product_id", 4)),
            "{pairs:?}"
        );
    }

    #[test]
    fn table_level_and_alter_foreign_keys_are_both_collected() {
        let source = "\
CREATE TABLE orders (
  id BIGINT PRIMARY KEY,
  user_id BIGINT,
  CONSTRAINT fk_user FOREIGN KEY (user_id) REFERENCES users(id)
);
ALTER TABLE order_lines
  ADD CONSTRAINT fk_order FOREIGN KEY (order_id) REFERENCES orders(id);
";
        let facts = analyze(source);
        let pairs: Vec<(&str, &str, u32)> = facts
            .foreign_keys
            .iter()
            .map(|key| (key.child.as_str(), key.parent.as_str(), key.line))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("table:order_lines", "table:orders", 7),
                ("table:orders", "table:users", 4),
            ]
        );
    }

    #[test]
    fn insert_select_writes_target_and_reads_sources() {
        let source = "INSERT INTO archive (id, tenant_id)\nSELECT id, tenant_id FROM live_users WHERE tenant_id = 7;\n";
        let facts = analyze(source);
        assert_eq!(writes(&facts), vec![("table:archive", 1)]);
        assert_eq!(reads(&facts), vec![("table:live_users", 2)]);
    }

    #[test]
    fn update_set_subquery_still_reads_its_source() {
        let facts =
            analyze("UPDATE users SET org_id = (SELECT id FROM orgs LIMIT 1) WHERE id = 1;");
        assert_eq!(writes(&facts), vec![("table:users", 1)]);
        assert_eq!(reads(&facts), vec![("table:orgs", 1)]);
    }

    #[test]
    fn update_with_join_writes_only_the_target_and_reads_joined_tables() {
        let source = "\
UPDATE accounts a
JOIN plans p ON p.id = a.plan_id
SET a.active = 1
WHERE p.name = 'pro';
";
        let facts = analyze(source);
        assert_eq!(writes(&facts), vec![("table:accounts", 1)]);
        assert_eq!(reads(&facts), vec![("table:plans", 2)]);
    }

    #[test]
    fn cte_names_are_not_tables_but_their_sources_are_read() {
        let source = "\
WITH recent AS (
  SELECT * FROM orders WHERE created_at > now()
), totals AS (
  SELECT customer_id, COUNT(*) FROM recent GROUP BY customer_id
)
SELECT c.name, t.total
FROM customers c
JOIN totals t ON t.customer_id = c.id;
";
        let facts = analyze(source);
        assert_eq!(
            reads(&facts),
            vec![("table:customers", 7), ("table:orders", 2)]
        );
        assert!(!facts.reads.iter().any(|item| item.id == "table:recent"));
        assert!(!facts.reads.iter().any(|item| item.id == "table:totals"));
    }

    #[test]
    fn derived_table_alias_is_not_a_table() {
        let source = "SELECT x.id FROM (SELECT id FROM events) AS x;";
        let facts = analyze(source);
        assert_eq!(reads(&facts), vec![("table:events", 1)]);
    }

    #[test]
    fn subquery_in_where_and_function_is_collected() {
        let source = "SELECT * FROM users WHERE id IN (SELECT user_id FROM sessions) AND EXISTS (SELECT 1 FROM audit_logs);";
        let facts = analyze(source);
        assert_eq!(
            reads(&facts),
            vec![
                ("table:audit_logs", 1),
                ("table:sessions", 1),
                ("table:users", 1),
            ]
        );
    }

    #[test]
    fn chunk_fallback_keeps_good_statements() {
        let source = "\
CREATE TABLE good (id BIGINT PRIMARY KEY);
CREATE PROCEDURE broken AS $$ SELECT 1; $$;
INSERT INTO audit (id) VALUES (1);
";
        let facts = analyze(source);
        assert_eq!(facts.tables.len(), 1);
        assert_eq!(facts.tables[0].id, "table:good");
        assert_eq!(writes(&facts), vec![("table:audit", 3)]);
    }
}
