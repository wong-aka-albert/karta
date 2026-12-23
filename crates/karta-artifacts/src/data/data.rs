//! Phase 2B 数据模型提取器:`.sql` DDL/迁移、Prisma、Diesel、SQLAlchemy 与嵌入式 SQL。
//!
//! 本文件包含:
//! - [`DataExtractor`] —`ArtifactExtractor` 实现,注册名 `data`;
//! - [`extract_sql`] —`.sql` 文件 → 表定义/外键/读写引用;
//! - [`enrich_rust`]/[`enrich_python`]/[`enrich_script`] —按语言做源码补充扫描;
//! - [`blank_literals`] —把字符串字面量换成空格(Diesel 宏扫描不能看夹具字符串)。
//!
//! 分工:
//! - [`super::sql`] 只认 AST 事实,不管它是 `.sql` 还是源码字符串;
//! - [`super::embedded`] 负责字面量/DB 调用上下文/占位符;
//! - [`super::orm`] 负责 Diesel/Prisma/SQLAlchemy;
//! - 本文件只做语言分派与 Builder 落盘。
//!
//! 本提取器**不产**任何 AST 节点,也不修改既有分片:返回的节点只有规范 `table:`
//! 定义,`enrich_source` 的读写/外键全部是未解析引用,由链接阶段汇合或物化。

use karta_index::{ArtifactExtractor, ArtifactFileKind, FileFragment, SourceFile};
use karta_model::{DataRelationKind, KartaError, Language, Relation, Result};

use super::embedded::{self, LiteralSpan};
use super::orm::{self};
use super::sql::{self};
use crate::support::builder::Builder;
use crate::support::mask;

/// Phase 2B 数据模型提取器。
///
/// 无状态、可 `Send + Sync`;注册名 `data` 参与增量缓存口径,改名会强制全量重建。
#[derive(Debug, Default, Clone, Copy)]
pub struct DataExtractor;

impl DataExtractor {
    /// 稳定注册名(进清单 `artifact:data`)。
    pub const NAME: &'static str = "data";

    /// 新建提取器。
    pub fn new() -> Self {
        Self
    }
}

impl ArtifactExtractor for DataExtractor {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    /// 只认领 `.sql` 与 `.prisma`;`.proto`/OpenAPI/AsyncAPI 归契约与事件提取器。
    fn detect_artifact(&self, path: &str) -> Option<ArtifactFileKind> {
        match ArtifactFileKind::from_path(path)? {
            ArtifactFileKind::Sql => Some(ArtifactFileKind::Sql),
            ArtifactFileKind::Prisma => Some(ArtifactFileKind::Prisma),
            ArtifactFileKind::Proto
            | ArtifactFileKind::OpenApiJson
            | ArtifactFileKind::AsyncApiJson => None,
        }
    }

    fn extract_artifact(&self, path: &str, source: &str) -> Result<FileFragment> {
        match ArtifactFileKind::from_path(path) {
            Some(ArtifactFileKind::Sql) => extract_sql(path, source),
            Some(ArtifactFileKind::Prisma) => Ok(orm::extract_prisma(path, source)),
            Some(
                ArtifactFileKind::Proto
                | ArtifactFileKind::OpenApiJson
                | ArtifactFileKind::AsyncApiJson,
            ) => Err(KartaError::Unsupported(format!(
                "{path}: 数据提取器不处理契约制品"
            ))),
            None => Err(KartaError::Unsupported(format!("{path}: 不是数据制品文件"))),
        }
    }

    fn enrich_source(
        &self,
        file: &SourceFile<'_>,
        existing: &FileFragment,
    ) -> Result<FileFragment> {
        let mut builder = Builder::new(file.path, &existing.nodes);
        match file.language {
            Language::Rust => enrich_rust(file, &mut builder),
            Language::Python => enrich_python(file, existing, &mut builder),
            Language::TypeScript | Language::JavaScript => enrich_script(file, &mut builder),
            _ => {}
        }
        Ok(builder.finish())
    }
}

/// `.sql` 文件:定义/外键/读写全部以文件节点为读写 src。
fn extract_sql(path: &str, source: &str) -> Result<FileFragment> {
    let facts = sql::analyze(source);
    if !facts.parsed {
        // 全部分片都解析失败:明确报错(文件记 failed + warning),不要用空分片
        // 谎报"已抽取";能解析的迁移脚本仍然走分片回退保留部分事实。
        return Err(KartaError::Unsupported(format!(
            "{path}: 无法解析为 Generic/PostgreSQL/MySQL/SQLite 支持的 SQL"
        )));
    }
    let mut builder = Builder::new(path, &[]);
    for table in facts.tables {
        builder.table_node(&table.id, table.line, table.signature.as_deref());
        for column in &table.columns {
            builder.data_column(
                &table.id,
                &column.name,
                &column.ty,
                column.primary_key,
                column.foreign_key,
                column.ordinal,
                column.total_columns,
                column.line,
            );
        }
    }
    for foreign in facts.foreign_keys {
        builder.foreign_key(&foreign.child, &foreign.parent, foreign.line);
        builder.data_relation(
            DataRelationKind::ForeignKey,
            &foreign.child,
            &foreign.parent,
            foreign.source_column.as_deref(),
            foreign.target_column.as_deref(),
            foreign.line,
        );
    }
    for join in facts.joins {
        builder.data_relation(
            DataRelationKind::SqlJoin,
            &join.src_table,
            &join.dst_table,
            Some(&join.source_column),
            Some(&join.target_column),
            join.line,
        );
    }
    let file_node = format!("file:{path}");
    for read in facts.reads {
        builder.table_ref_from(&file_node, Relation::ReadsTable, &read.id, read.line);
    }
    for write in facts.writes {
        builder.table_ref_from(&file_node, Relation::WritesTable, &write.id, write.line);
    }
    Ok(builder.finish())
}

/// Rust:先遮蔽注释,再分别做「字面量遮蔽后的宏扫描」与「保留字面量的嵌入式 SQL」。
fn enrich_rust(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let comments = mask::mask_comments(Language::Rust, file.source);
    let literals = embedded::literals(Language::Rust, comments.as_ref());
    let code = blank_literals(comments.as_ref(), &literals);
    orm::diesel::scan(&code, builder);
    embedded::scan(file, comments.as_ref(), builder);
}

/// Python:SQLAlchemy 用遮蔽 triple string 的视图,嵌入式 SQL 用保留字面量的视图。
fn enrich_python(file: &SourceFile<'_>, existing: &FileFragment, builder: &mut Builder<'_>) {
    let schema_view = mask::mask(Language::Python, file.source);
    let schema_view = mask::mask_comments(Language::Python, schema_view.as_ref());
    orm::sqlalchemy::scan(file.path, schema_view.as_ref(), &existing.nodes, builder);
    let comments = mask::mask_comments(Language::Python, file.source);
    embedded::scan(file, comments.as_ref(), builder);
}

/// TS/JS:只做嵌入式 SQL(没有本阶段支持的 ORM schema)。
fn enrich_script(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let comments = mask::mask_comments(file.language, file.source);
    embedded::scan(file, comments.as_ref(), builder);
}

/// 把字符串字面量区间替换成空格(保留换行),让宏扫描看不到夹具字符串。
fn blank_literals(source: &str, literals: &[LiteralSpan]) -> String {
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
