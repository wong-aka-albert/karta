//! 多语言 SQL/ORM 端到端夹具（组装层集成测试）:索引 → 表定义/外键/读写边 → verify/audit。
//!
//! 本文件随跨语言联调测试收口在 `karta-cli/tests/`，`karta-artifacts` 不再反向
//! 依赖 `karta-rust` / `karta-js` / `karta-python` 作为测试夹具。
//!
//! 本文件包含:
//! - [`fixture_files`] —`.sql` DDL/迁移、Diesel、Prisma、SQLAlchemy、Rust/TS/Python
//!   嵌入式 SQL、CTE、动态 SQL、日志与普通 JSON 的完整夹具;
//! - [`index_fixture`] —写入临时工作区并走生产注册表索引;
//! - 三个测试:覆盖与身份、audit 位置/身份 100%、误报与确定性。
//!
//! 夹具全部用内联字符串写在临时目录里,仓库本身不会出现 `.sql`/`.prisma` 文件,
//! 因此 `karta index .` 不会因为测试夹具凭空多出数据表。

use std::collections::BTreeSet;

use karta_analysis::{AuditOptions, audit};
use karta_index::{ExtractorRegistry, IndexOptions};
use karta_model::hierarchy::group_of;
use karta_model::{Graph, NodeKind, Relation};
use tempfile::TempDir;

/// 生产同款语言注册表。
fn language_registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    registry.register(Box::new(karta_rust::RustExtractor::new()));
    for extractor in karta_js::extractors() {
        registry.register(extractor);
    }
    registry.register(Box::new(karta_python::PythonExtractor::new()));
    registry
}

/// 夹具:(工作区相对路径, 内容)。
fn fixture_files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "db/migrations/001_init.sql",
            r#"
CREATE TABLE orgs (
  id BIGINT PRIMARY KEY,
  name TEXT NOT NULL
);

CREATE TABLE users (
  id BIGINT PRIMARY KEY,
  org_id BIGINT REFERENCES orgs(id),
  email TEXT NOT NULL
);

CREATE TABLE orders (
  id BIGINT PRIMARY KEY,
  user_id BIGINT,
  org_id BIGINT,
  total NUMERIC(10, 2),
  CONSTRAINT fk_orders_user FOREIGN KEY (user_id) REFERENCES users(id),
  CONSTRAINT fk_orders_org FOREIGN KEY (org_id) REFERENCES orgs(id)
);

CREATE TABLE invoices (
  id BIGINT PRIMARY KEY,
  org_id BIGINT
);
ALTER TABLE invoices ADD CONSTRAINT fk_invoices_org FOREIGN KEY (org_id) REFERENCES orgs(id);

-- 注释里的 DDL 不能造表
-- CREATE TABLE ghost_table (id BIGINT);
"#,
        ),
        (
            "db/migrations/002_seed.sql",
            r#"
INSERT INTO orgs (id, name)
SELECT id, name FROM legacy_orgs WHERE active = 1;

-- 迁移注释里的 SQL 不能造表
-- SELECT * FROM ghost_source;

UPDATE users SET email = lower(email) WHERE id = 1;
DELETE FROM orders WHERE id = 1;
TRUNCATE TABLE audit_trail;
MERGE INTO user_stats AS s
USING (SELECT user_id, COUNT(*) AS n FROM users GROUP BY user_id) AS u
ON s.user_id = u.user_id
WHEN MATCHED THEN UPDATE SET n = u.n
WHEN NOT MATCHED THEN INSERT (user_id, n) VALUES (u.user_id, u.n);

WITH recent AS (
  SELECT id FROM orders WHERE id > 10
)
SELECT id FROM recent;
"#,
        ),
        (
            "db/migrations/003_sqlite.sql",
            r#"
CREATE TABLE `audit_trail` (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  message TEXT NOT NULL
);
"#,
        ),
        (
            "crates/app/src/schema.rs",
            r##"
diesel::table! {
    users (id) {
        id -> BigInt,
        org_id -> BigInt,
        email -> Text,
    }
}

diesel::joinable!(orders -> users (user_id));
"##,
        ),
        (
            "crates/app/src/handlers.rs",
            r##"
use diesel::prelude::*;
use crate::schema::users;

pub fn load_user(conn: &mut PgConnection) -> QueryResult<Vec<User>> {
    users::table.filter(users::id.gt(0)).load::<User>(conn)
}

pub fn rename_user(conn: &mut PgConnection) -> QueryResult<usize> {
    diesel::update(users).set(users::email.eq("x")).execute(conn)
}

pub fn load_settings(settings: &Settings) -> Vec<String> {
    settings.load("config")
}
"##,
        ),
        (
            "prisma/schema.prisma",
            r#"
model Account {
  id     Int     @id
  name   String
  orders Order[]
  @@map("accounts")
}

model Order {
  id        Int     @id
  accountId Int
  account   Account @relation(fields: [accountId], references: [id])
}
"#,
        ),
        (
            "models/sqlalchemy_models.py",
            r#"
from sqlalchemy import Column, ForeignKey, Integer, String, text
from sqlalchemy.orm import declarative_base

Base = declarative_base()

class Customer(Base):
    __tablename__ = "customers"

    id = Column(Integer, primary_key=True)
    org_id = Column(Integer, ForeignKey("orgs.id"), nullable=False)
    email = Column(String(120))

def list_customers(cursor, session):
    cursor.execute("SELECT id, email FROM customers WHERE org_id = :org_id", {"org_id": 1})
    cursor.execute("SELECT * FROM %(table)s" % {"table": "customers"})
    session.execute(text("SELECT id FROM customers WHERE id = :id"), {"id": 1})
    print("select item from list")

def list_triple(cursor):
    cursor.execute(
        """
SELECT id
FROM customers
WHERE id = :id
""",
        {"id": 1},
    )
"#,
        ),
        (
            "orders/service.rs",
            r##"
use sqlx::PgPool;

pub async fn record(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO shared_events (id, kind) VALUES ($1, $2)")
        .bind(1)
        .execute(pool)
        .await?;
    sqlx::query("SELECT id, total FROM orders WHERE user_id = $1")
        .fetch_all(pool)
        .await?;
    sqlx::query!(r#"SELECT id FROM orders WHERE id = $1"#)
        .fetch_optional(pool)
        .await?;
    // 日志文本即使能被解析成 SQL 也不能造表
    println!("select item from list");
    let _ = "select item from list";
    Ok(())
}

pub async fn list_accounts(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query(
        r#"
SELECT id
FROM accounts
WHERE id = $1
"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(())
}
"##,
        ),
        (
            "billing/service.rs",
            r#"
use sqlx::PgPool;

pub async fn settle(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO shared_events (id, kind) VALUES ($1, $2)")
        .bind(2)
        .execute(pool)
        .await?;
    Ok(())
}
"#,
        ),
        (
            "web/src/report.ts",
            r#"
export async function loadReport(pool: Db) {
  const rows = await pool.query(
    "SELECT id, total FROM orders WHERE user_id = $1",
    [1],
  );
  console.log("select item from list");
  return rows;
}
"#,
        ),
        (
            "web/src/legacy.js",
            r#"
export async function legacyRows(db) {
  return db.query('SELECT id FROM orders WHERE id = ?', [1]);
}
"#,
        ),
        (
            "web/src/logs.ts",
            r#"
export function describe(item: string) {
  console.log("select item from list");
  return `SELECT * FROM ${item}`;
}
"#,
        ),
        (
            "web/src/dynamic.ts",
            r#"
export async function dynamic(pool: Db, table: string) {
  const first = await pool.query(`SELECT * FROM ${table}`);
  const second = await pool.query("SELECT * FROM " + table);
  return [first, second];
}
"#,
        ),
        (
            "config/app.json",
            r#"{"query": "select item from list", "from": "ghost_source"}"#,
        ),
    ]
}

/// 索引夹具,返回临时目录(保活)与图。
fn index_fixture() -> (TempDir, Graph, String) {
    let dir = tempfile::tempdir().expect("临时目录");
    for (path, contents) in fixture_files() {
        let target = dir.path().join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("创建夹具目录");
        }
        std::fs::write(&target, contents).expect("写入夹具");
    }
    let options = IndexOptions {
        threads: 1,
        ..IndexOptions::default()
    };
    let (graph, manifest) =
        karta_artifacts::build_index(dir.path(), &options, &language_registry()).expect("索引夹具");
    (dir, graph, manifest.extractor)
}

/// 一条边的紧凑表示(位置可选为空)。
fn edge_tuple(edge: &karta_model::Edge) -> (String, String, &'static str, String, u32) {
    (
        edge.src.clone(),
        edge.dst.clone(),
        edge.relation.as_str(),
        edge.file.clone().unwrap_or_default(),
        edge.line,
    )
}

/// 某关系的全部边(排序,供确定性与断言使用)。
fn edges_of(graph: &Graph, relation: Relation) -> Vec<(String, String, &'static str, String, u32)> {
    let mut edges: Vec<_> = graph
        .edges()
        .iter()
        .filter(|edge| edge.relation == relation)
        .map(edge_tuple)
        .collect();
    edges.sort();
    edges
}

/// 是否存在指定 src/dst 的边。
fn has_edge(graph: &Graph, src: &str, dst: &str, relation: Relation) -> bool {
    graph
        .edges()
        .iter()
        .any(|edge| edge.src == src && edge.dst == dst && edge.relation == relation)
}

/// 指向某张表的边(用于检查误报)。
fn edges_to(graph: &Graph, dst: &str) -> Vec<(String, String, &'static str, String, u32)> {
    let mut edges: Vec<_> = graph
        .edges()
        .iter()
        .filter(|edge| edge.dst == dst)
        .map(edge_tuple)
        .collect();
    edges.sort();
    edges
}

/// 表节点的签名。
fn table_signature(graph: &Graph, id: &str) -> Option<String> {
    graph
        .node(id)
        .filter(|node| node.kind == NodeKind::DbTable)
        .and_then(|node| node.signature.clone())
}

#[test]
fn sql_orm_and_embedded_sql_are_extracted_with_real_lines() {
    let (_dir, graph, extractor) = index_fixture();
    assert!(
        extractor.contains("artifact:contracts") && extractor.contains("artifact:data"),
        "清单必须登记两个制品提取器: {extractor}"
    );

    // --- .sql DDL:节点、签名、主键/外键摘要 ---
    let users = table_signature(&graph, "table:users").expect("users 定义");
    assert!(users.contains("id: bigint PK"), "{users}");
    assert!(users.contains("org_id: bigint FK"), "{users}");
    let orders = table_signature(&graph, "table:orders").expect("orders 定义");
    assert!(orders.contains("user_id: bigint FK"), "{orders}");
    assert!(orders.contains("org_id: bigint FK"), "{orders}");
    assert!(graph.node("table:invoices").is_some(), "ALTER TABLE 目标表");
    assert!(
        graph.node("table:audit_trail").is_some(),
        "SQLite 方言回退必须解析反引号/AUTOINCREMENT"
    );

    // --- 外键:列级、表级、ALTER、Diesel joinable、Prisma @relation、SQLAlchemy ---
    for (child, parent) in [
        ("table:users", "table:orgs"),
        ("table:orders", "table:users"),
        ("table:orders", "table:orgs"),
        ("table:invoices", "table:orgs"),
        ("table:customers", "table:orgs"),
        ("table:order", "table:accounts"),
    ] {
        assert!(
            has_edge(&graph, child, parent, Relation::ForeignKey),
            "缺少外键 {child} -> {parent}"
        );
    }

    // --- .sql 迁移 DML:src 固定为文件节点 ---
    let seed = "file:db/migrations/002_seed.sql";
    assert!(has_edge(&graph, seed, "table:orgs", Relation::WritesTable));
    assert!(has_edge(
        &graph,
        seed,
        "table:legacy_orgs",
        Relation::ReadsTable
    ));
    assert!(has_edge(&graph, seed, "table:users", Relation::WritesTable));
    assert!(has_edge(&graph, seed, "table:users", Relation::ReadsTable));
    assert!(has_edge(
        &graph,
        seed,
        "table:orders",
        Relation::WritesTable
    ));
    assert!(has_edge(&graph, seed, "table:orders", Relation::ReadsTable));
    assert!(has_edge(
        &graph,
        seed,
        "table:user_stats",
        Relation::WritesTable
    ));
    // CTE 名不是物理表,CTE 内的真实源表仍识别。
    assert!(graph.node("table:recent").is_none());
    assert!(edges_to(&graph, "table:recent").is_empty());

    // --- Diesel 精确读写:`.load` 读、`update` 写;普通 `Settings::load` 不产边 ---
    assert!(has_edge(
        &graph,
        "crates/app/src/handlers.rs::load_user",
        "table:users",
        Relation::ReadsTable
    ));
    assert!(has_edge(
        &graph,
        "crates/app/src/handlers.rs::rename_user",
        "table:users",
        Relation::WritesTable
    ));
    assert!(
        !edges_of(&graph, Relation::ReadsTable)
            .iter()
            .any(|edge| edge.0.contains("load_settings")),
        "普通同名 `.load` 不得当成 Diesel 查询"
    );

    // --- 嵌入式 SQL:owner 挂最内层函数,行号是真实字面量行 ---
    assert!(has_edge(
        &graph,
        "orders/service.rs::record",
        "table:shared_events",
        Relation::WritesTable
    ));
    assert!(has_edge(
        &graph,
        "orders/service.rs::record",
        "table:orders",
        Relation::ReadsTable
    ));
    assert!(has_edge(
        &graph,
        "orders/service.rs::list_accounts",
        "table:accounts",
        Relation::ReadsTable
    ));
    assert!(has_edge(
        &graph,
        "billing/service.rs::settle",
        "table:shared_events",
        Relation::WritesTable
    ));
    assert!(has_edge(
        &graph,
        "web/src/report.ts::loadReport",
        "table:orders",
        Relation::ReadsTable
    ));
    assert!(has_edge(
        &graph,
        "models/sqlalchemy_models.py::list_customers",
        "table:customers",
        Relation::ReadsTable
    ));
    assert!(has_edge(
        &graph,
        "models/sqlalchemy_models.py::list_triple",
        "table:customers",
        Relation::ReadsTable
    ));
    assert!(has_edge(
        &graph,
        "web/src/legacy.js::legacyRows",
        "table:orders",
        Relation::ReadsTable
    ));

    // raw string 里的表必须落在真实物理行上(FROM accounts 那一行)。
    let accounts_edge = edges_of(&graph, Relation::ReadsTable)
        .into_iter()
        .find(|edge| edge.1 == "table:accounts")
        .expect("accounts 读边");
    let source = fixture_files()
        .into_iter()
        .find(|(path, _)| *path == "orders/service.rs")
        .map(|(_, source)| source)
        .expect("orders/service.rs");
    let line = source
        .split('\n')
        .nth(accounts_edge.4.saturating_sub(1) as usize)
        .unwrap_or("");
    assert!(
        line.contains("accounts"),
        "证据行应为 `FROM accounts`:{line:?}"
    );

    // --- 隐式表:只有读写、没有 DDL/ORM 定义 ---
    assert_eq!(
        table_signature(&graph, "table:shared_events").as_deref(),
        Some("implicit_table"),
        "缺定义的共享表必须由 core 物化"
    );
    assert_eq!(
        table_signature(&graph, "table:legacy_orgs").as_deref(),
        Some("implicit_table")
    );
    assert_eq!(
        table_signature(&graph, "table:user_stats").as_deref(),
        Some("implicit_table")
    );

    // --- SharedWrite 数据基础:两个顶层分组写同一张表 ---
    let mut writer_groups: BTreeSet<String> = BTreeSet::new();
    for edge in edges_of(&graph, Relation::WritesTable) {
        if edge.1 != "table:shared_events" {
            continue;
        }
        let file = graph
            .node(&edge.0)
            .map(|node| node.file.clone())
            .unwrap_or_default();
        writer_groups.insert(group_of(&file));
    }
    assert_eq!(
        writer_groups,
        BTreeSet::from(["billing".to_string(), "orders".to_string()]),
        "两个顶层分组共写 shared_events,供 DataModel SharedWrite 使用"
    );
}

#[test]
fn data_edges_pass_position_and_identity_audit() {
    let (dir, graph, _extractor) = index_fixture();
    let options = AuditOptions {
        relations: vec![
            Relation::ReadsTable,
            Relation::WritesTable,
            Relation::ForeignKey,
        ],
        max_edges: 0,
        line_window: 2,
    };
    let report = audit(&graph, dir.path(), &options);
    assert!(report.checked >= 15, "核对边数过少: {}", report.checked);
    assert!(
        report.issues.is_empty(),
        "数据关系审计问题: {:?}",
        report.issues
    );
    assert_eq!(
        report.location_precision(),
        1.0,
        "reads/writes/foreign_key 位置精度必须 100%"
    );
    assert_eq!(
        report.explained_ratio(),
        1.0,
        "reads/writes/foreign_key 身份可解释率必须 100%"
    );
    assert_eq!(
        report.by_evidence.get("unique_name").copied().unwrap_or(0),
        report.checked,
        "规范节点边应全部由完整 ID 身份解释: {:?}",
        report.by_evidence
    );
    assert_eq!(report.by_evidence.get("unexplained"), None);
    for relation in ["reads_table", "writes_table", "foreign_key"] {
        assert!(
            report.by_relation.contains_key(relation),
            "审计必须覆盖 {relation}: {:?}",
            report.by_relation.keys().collect::<Vec<_>>()
        );
    }
}

#[test]
fn logs_comments_json_and_dynamic_sql_do_not_create_ghost_tables() {
    let (_dir, graph, _extractor) = index_fixture();
    for ghost in [
        "table:item",
        "table:list",
        "table:ghost_table",
        "table:ghost_source",
        "table:table",
        "table:unknown",
        "table:settings",
        "table:recent",
        "table:0",
        "table:s",
        "table:u",
        "table:x",
    ] {
        assert!(graph.node(ghost).is_none(), "幽灵表节点不该出现: {ghost}");
        assert!(
            edges_to(&graph, ghost).is_empty(),
            "幽灵表边不该出现: {ghost}"
        );
    }
    // 动态 SQL 的目标表 `table` 不能从模板串/拼接里猜出来。
    assert!(
        graph.node("table:accounts").is_some(),
        "动态 SQL 不影响静态表"
    );
}

#[test]
fn extraction_is_deterministic_across_runs() {
    let (_first_dir, first, first_extractor) = index_fixture();
    let (_second_dir, second, second_extractor) = index_fixture();
    assert_eq!(first_extractor, second_extractor);
    let mut first_nodes: Vec<String> = first.nodes().map(|node| node.id.clone()).collect();
    let mut second_nodes: Vec<String> = second.nodes().map(|node| node.id.clone()).collect();
    first_nodes.sort();
    second_nodes.sort();
    assert_eq!(first_nodes, second_nodes);
    for relation in [
        Relation::ReadsTable,
        Relation::WritesTable,
        Relation::ForeignKey,
    ] {
        assert_eq!(
            edges_of(&first, relation),
            edges_of(&second, relation),
            "{relation:?} 边顺序/内容必须确定"
        );
    }
}

#[test]
fn embedded_fixtures_do_not_create_tables_when_tests_are_indexed() {
    // 夹具都是内联字符串，随本集成测试位于组装层 `tests/` 目录：直接索引该目录，
    // 验证测试夹具里的 SQL/Diesel/Prisma 文本在自举扫描中不会变成真实表
    // （只读仓内文件，不写仓库 `.karta/`）。
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let options = IndexOptions {
        threads: 1,
        ..IndexOptions::default()
    };
    let (graph, _manifest) =
        karta_artifacts::build_index(&root, &options, &language_registry()).expect("自举索引");
    let tables: Vec<&str> = graph
        .nodes()
        .filter(|node| node.kind == NodeKind::DbTable)
        .map(|node| node.id.as_str())
        .collect();
    assert!(tables.is_empty(), "集成测试夹具不得造出数据表: {tables:?}");
    for relation in [
        Relation::ReadsTable,
        Relation::WritesTable,
        Relation::ForeignKey,
    ] {
        assert!(
            edges_of(&graph, relation).is_empty(),
            "{relation:?} 不得来自测试夹具"
        );
    }
}
