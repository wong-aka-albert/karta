//! `view::data_model` 的单元测试:状态优先级、所有权排序、ERD 切片与预算口径。

use super::*;
use karta_index::extract::{IMPLICIT_TABLE_SIGNATURE, canonical_node};

/// 加一个规范表节点(与制品提取器同口径)。
fn table(graph: &mut Graph, name: &str, file: &str, line: u32, signature: Option<&str>) -> String {
    let id = table_id(name).expect("夹具表名应可归一");
    let node = canonical_node(NodeKind::DbTable, &id, file, line, signature).expect("规范表节点");
    graph.add_node(node);
    id
}

/// 加一个函数节点并返回 ID。
fn symbol(graph: &mut Graph, file: &str, name: &str, line: u32) -> String {
    let id = format!("{file}::{name}");
    graph.add_node(Node {
        doc: None,
        deprecated: false,
        id: id.clone(),
        label: name.to_string(),
        kind: NodeKind::Function,
        file: file.to_string(),
        line,
        end_line: line + 2,
        signature: Some(format!("fn {name}()")),
        language: Some("rust".to_string()),
    });
    id
}

/// 加一个文件节点并返回 ID(迁移脚本这类"文件级读写方")。
fn file_node(graph: &mut Graph, file: &str) -> String {
    graph.add_node(Node::file(file));
    format!("file:{file}")
}

fn edge(graph: &mut Graph, src: &str, dst: &str, relation: Relation, file: &str, line: u32) {
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: src.to_string(),
        dst: dst.to_string(),
        relation,
        confidence: Confidence::Extracted,
        file: Some(file.to_string()),
        line,
    });
}

/// 夹具:6 张表覆盖单域持有/多域共写/只读/未使用/隐式,外加 2 条外键(链 users ← orders ← order_items)。
struct Fixture {
    graph: Graph,
    orders: String,
    order_items: String,
    users: String,
    audit_log: String,
    metrics: String,
    legacy_events: String,
}

fn fixture() -> Fixture {
    let mut graph = Graph::new();
    let orders = table(
        &mut graph,
        "orders",
        "db/migrations/001_init.sql",
        3,
        Some("id: bigint PK, user_id: bigint FK"),
    );
    let order_items = table(
        &mut graph,
        "order_items",
        "db/migrations/001_init.sql",
        20,
        Some("id: bigint PK, order_id: bigint FK"),
    );
    let users = table(
        &mut graph,
        "users",
        "db/migrations/001_init.sql",
        10,
        Some("id: bigint PK, email: text"),
    );
    let audit_log = table(
        &mut graph,
        "audit_log",
        "db/migrations/002_audit.sql",
        4,
        Some("id: bigint PK"),
    );
    let metrics = table(
        &mut graph,
        "metrics",
        "db/migrations/002_audit.sql",
        9,
        Some("id: bigint PK"),
    );
    let legacy_events = table(
        &mut graph,
        "legacy_events",
        "web/src/api/client.ts",
        20,
        Some(IMPLICIT_TABLE_SIGNATURE),
    );

    let create = symbol(&mut graph, "crates/orders/src/repo.rs", "create", 12);
    let add_item = symbol(&mut graph, "crates/orders/src/repo.rs", "add_item", 25);
    let emit = symbol(&mut graph, "crates/orders/src/repo.rs", "emit", 50);
    let load = symbol(&mut graph, "crates/auth/src/session.rs", "load", 5);
    let sync = symbol(&mut graph, "crates/billing/src/sync.rs", "sync", 30);
    let totals = symbol(&mut graph, "crates/reporting/src/report.rs", "totals", 40);
    let dump = symbol(&mut graph, "crates/reporting/src/report.rs", "dump", 60);
    let report_emit = symbol(&mut graph, "crates/reporting/src/report.rs", "emit", 70);
    let user_create = symbol(&mut graph, "crates/users/src/repo.rs", "create", 8);

    // 多域共写:orders 被 crates/orders 与 crates/billing 同时写。
    edge(
        &mut graph,
        &create,
        &orders,
        Relation::WritesTable,
        "crates/orders/src/repo.rs",
        13,
    );
    edge(
        &mut graph,
        &sync,
        &orders,
        Relation::WritesTable,
        "crates/billing/src/sync.rs",
        31,
    );
    edge(
        &mut graph,
        &totals,
        &orders,
        Relation::ReadsTable,
        "crates/reporting/src/report.rs",
        41,
    );
    // 单域持有。
    edge(
        &mut graph,
        &add_item,
        &order_items,
        Relation::WritesTable,
        "crates/orders/src/repo.rs",
        26,
    );
    edge(
        &mut graph,
        &user_create,
        &users,
        Relation::WritesTable,
        "crates/users/src/repo.rs",
        9,
    );
    edge(
        &mut graph,
        &load,
        &users,
        Relation::ReadsTable,
        "crates/auth/src/session.rs",
        6,
    );
    // 只读。
    edge(
        &mut graph,
        &dump,
        &audit_log,
        Relation::ReadsTable,
        "crates/reporting/src/report.rs",
        61,
    );
    // 隐式表 + 多域共写:两条风险都要保留。
    edge(
        &mut graph,
        &emit,
        &legacy_events,
        Relation::WritesTable,
        "crates/orders/src/repo.rs",
        51,
    );
    edge(
        &mut graph,
        &report_emit,
        &legacy_events,
        Relation::WritesTable,
        "crates/reporting/src/report.rs",
        71,
    );
    // 外键:order_items → orders → users。
    edge(
        &mut graph,
        &order_items,
        &orders,
        Relation::ForeignKey,
        "db/migrations/001_init.sql",
        24,
    );
    edge(
        &mut graph,
        &orders,
        &users,
        Relation::ForeignKey,
        "db/migrations/001_init.sql",
        7,
    );

    Fixture {
        graph,
        orders,
        order_items,
        users,
        audit_log,
        metrics,
        legacy_events,
    }
}

fn card<'a>(view: &'a DataModelView, id: &str) -> &'a DataTableNode {
    view.tables
        .iter()
        .find(|table| table.id == id)
        .unwrap_or_else(|| panic!("{id} 应在投影里"))
}

#[test]
fn classifies_single_owner_read_only_shared_write_and_implicit_tables() {
    let fixture = fixture();
    let view = data_model_view(&fixture.graph, &DataModelOptions::default());

    let orders = card(&view, &fixture.orders);
    assert_eq!(orders.ownership_status, TableOwnershipStatus::SharedWrite);
    assert!(orders.is_shared_write);
    assert!(!orders.is_implicit);
    assert_eq!(orders.read_count, 1);
    assert_eq!(orders.write_count, 2);
    assert_eq!(
        orders.writer_groups,
        vec!["crates/billing".to_string(), "crates/orders".to_string()],
        "写入分组按稳定顺序去重"
    );
    assert_eq!(orders.label, "orders");
    assert_eq!(orders.file, "db/migrations/001_init.sql");
    assert_eq!(orders.line, 3);
    assert_eq!(
        orders.signature.as_deref(),
        Some("id: bigint PK, user_id: bigint FK")
    );
    assert_eq!(
        orders.columns_summary.as_deref(),
        Some("id: bigint PK, user_id: bigint FK")
    );
    assert_eq!(orders.foreign_key_out_count, 1);
    assert_eq!(orders.foreign_key_in_count, 1);
    assert_eq!(orders.container_id, "container:db");

    let users = card(&view, &fixture.users);
    assert_eq!(users.ownership_status, TableOwnershipStatus::SingleOwner);
    assert_eq!(users.write_count, 1);
    assert_eq!(users.writer_groups, vec!["crates/users".to_string()]);
    assert_eq!(users.reader_groups, vec!["crates/auth".to_string()]);

    let audit = card(&view, &fixture.audit_log);
    assert_eq!(audit.ownership_status, TableOwnershipStatus::ReadOnly);
    assert_eq!(audit.read_count, 1);
    assert_eq!(audit.write_count, 0);
    assert!(audit.writer_groups.is_empty());

    let legacy = card(&view, &fixture.legacy_events);
    assert_eq!(legacy.ownership_status, TableOwnershipStatus::ImplicitOnly);
    assert_eq!(legacy.signature.as_deref(), Some(IMPLICIT_TABLE_SIGNATURE));
    assert_eq!(legacy.columns_summary, None, "隐式表没有列摘要");

    assert_eq!(
        view.summary,
        DataModelSummary {
            total_tables: 6,
            shared_write_count: 2,
            implicit_count: 1,
            single_owner_count: 2,
            read_only_count: 2,
            foreign_key_count: 2,
            sql_join_count: 0,
            co_transaction_count: 0,
            co_access_count: 0,
        }
    );
    assert_eq!(view.total_count, 6);
    assert!(!view.truncated);
    assert_eq!(view.mode, DataViewMode::Ownership);
    assert_eq!(view.focus_table, None);
    assert!(view.hints.is_empty(), "{:?}", view.hints);
}

#[test]
fn implicit_table_keeps_shared_write_risk_on_every_surface() {
    let fixture = fixture();
    let view = data_model_view(&fixture.graph, &DataModelOptions::default());
    let legacy = card(&view, &fixture.legacy_events);
    // 状态取更高优先的隐式结论,但多域共写的风险不会被吞掉。
    assert_eq!(legacy.ownership_status, TableOwnershipStatus::ImplicitOnly);
    assert!(legacy.is_implicit);
    assert!(legacy.is_shared_write);
    assert_eq!(
        legacy.writer_groups,
        vec!["crates/orders".to_string(), "crates/reporting".to_string()]
    );
    assert_eq!(legacy.write_count, 2);
    // summary 两个维度各自计数,UI 可以同时显示两个徽章。
    assert_eq!(view.summary.shared_write_count, 2);
    assert_eq!(view.summary.implicit_count, 1);
    let shared_ids: Vec<&str> = view
        .tables
        .iter()
        .filter(|table| table.is_shared_write)
        .map(|table| table.id.as_str())
        .collect();
    assert_eq!(
        shared_ids,
        vec![fixture.orders.as_str(), fixture.legacy_events.as_str()]
    );
}

#[test]
fn table_without_any_read_or_write_is_read_only_with_zero_reads() {
    let fixture = fixture();
    let view = data_model_view(&fixture.graph, &DataModelOptions::default());
    let metrics = card(&view, &fixture.metrics);
    // 只有迁移 DDL、业务代码还没用上:没有写入定义就是"无写",按只读处理。
    assert_eq!(metrics.ownership_status, TableOwnershipStatus::ReadOnly);
    assert_eq!(metrics.read_count, 0);
    assert_eq!(metrics.write_count, 0);
    assert!(metrics.reader_groups.is_empty());
    assert_eq!(metrics.columns_summary.as_deref(), Some("id: bigint PK"));
    // 未使用的表排在最后,但不会被藏起来。
    assert_eq!(
        view.tables.last().map(|table| table.id.as_str()),
        Some(fixture.metrics.as_str())
    );
    assert_eq!(view.summary.read_only_count, 2);
}

#[test]
fn ownership_orders_risk_first_then_centrality_then_id() {
    let fixture = fixture();
    let view = data_model_view(&fixture.graph, &DataModelOptions::default());
    let ids: Vec<&str> = view.tables.iter().map(|table| table.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            fixture.orders.as_str(),        // 共写 + 中心度最高
            fixture.legacy_events.as_str(), // 共写(隐式)
            fixture.users.as_str(),         // 单域持有,中心度 3
            fixture.order_items.as_str(),   // 单域持有,中心度 2
            fixture.audit_log.as_str(),     // 只读且有读取方
            fixture.metrics.as_str(),       // 只有定义,没有任何读写
        ],
        "排序必须完全确定"
    );
}

#[test]
fn limit_is_clamped_and_reports_pre_limit_totals() {
    let mut graph = Graph::new();
    for index in 0..25 {
        let name = format!("t{index:02}");
        let id = table(
            &mut graph,
            &name,
            "db/schema.sql",
            1 + index,
            Some("id: bigint PK"),
        );
        let writer = symbol(
            &mut graph,
            &format!("crates/m{index:02}/src/a.rs"),
            "save",
            5,
        );
        edge(
            &mut graph,
            &writer,
            &id,
            Relation::WritesTable,
            &format!("crates/m{index:02}/src/a.rs"),
            6,
        );
    }
    // 其中一张被第二个分组共写:必须排在最前面。
    let shared = table_id("t24").expect("表 ID");
    let other = symbol(&mut graph, "crates/other/src/b.rs", "save", 9);
    edge(
        &mut graph,
        &other,
        &shared,
        Relation::WritesTable,
        "crates/other/src/b.rs",
        10,
    );

    let clamped_small = data_model_view(
        &graph,
        &DataModelOptions {
            limit: 1,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(
        clamped_small.tables.len(),
        MIN_DATA_LIMIT,
        "limit 收敛到 10"
    );
    assert_eq!(clamped_small.total_count, 25, "total_count 是限量前口径");
    assert_eq!(clamped_small.summary.total_tables, 25);
    assert!(clamped_small.truncated);
    assert_eq!(clamped_small.tables[0].id, shared, "共写表优先");
    assert_eq!(
        clamped_small.tables[0].ownership_status,
        TableOwnershipStatus::SharedWrite
    );
    assert!(
        clamped_small
            .hints
            .iter()
            .any(|hint| hint.contains("limit(10)")),
        "截断要说明口径: {:?}",
        clamped_small.hints
    );

    let defaulted = data_model_view(
        &graph,
        &DataModelOptions {
            limit: 0,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(defaulted.tables.len(), 25, "0 落到默认 80");
    assert!(!defaulted.truncated);

    let clamped_large = data_model_view(
        &graph,
        &DataModelOptions {
            limit: 10_000,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(clamped_large.tables.len(), 25);
    assert!(clamped_large.tables.len() <= MAX_DATA_LIMIT);
}

#[test]
fn scope_and_shared_writes_only_filter_tables() {
    let fixture = fixture();
    // scope 命中某表的读/写方位置(orders 被 crates/billing 写)。
    let by_writer = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            scope: Some("crates/billing".into()),
            ..DataModelOptions::default()
        },
    );
    assert_eq!(by_writer.total_count, 1);
    assert_eq!(by_writer.tables[0].id, fixture.orders);
    assert_eq!(by_writer.summary.shared_write_count, 1);

    // scope 命中定义位置(迁移脚本在 db 下):两张表都由它定义。
    let by_definition = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            scope: Some("db".into()),
            ..DataModelOptions::default()
        },
    );
    let ids: Vec<&str> = by_definition
        .tables
        .iter()
        .map(|table| table.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            fixture.orders.as_str(),
            fixture.users.as_str(),
            fixture.order_items.as_str(),
            fixture.audit_log.as_str(),
            fixture.metrics.as_str(),
        ],
        "db 下的 5 张表都进候选(含只有 DDL 的 metrics)"
    );

    // 共写过滤:含"隐式 + 共写"的表。
    let shared_only = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            shared_writes_only: true,
            ..DataModelOptions::default()
        },
    );
    let ids: Vec<&str> = shared_only
        .tables
        .iter()
        .map(|table| table.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![fixture.orders.as_str(), fixture.legacy_events.as_str()]
    );
    assert_eq!(shared_only.summary.total_tables, 2);

    // 前缀按路径段切:`crates/ord` 不该命中 `crates/orders`。
    let unrelated = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            scope: Some("crates/ord".into()),
            ..DataModelOptions::default()
        },
    );
    assert_eq!(unrelated.total_count, 0);
    assert!(unrelated.tables.is_empty());
    assert!(
        unrelated.hints.iter().any(|hint| hint.contains("没有命中")),
        "空结果要说明口径: {:?}",
        unrelated.hints
    );
}

#[test]
fn ownership_lists_party_sides_containers_and_real_edges() {
    let fixture = fixture();
    let view = data_model_view(&fixture.graph, &DataModelOptions::default());
    let parties: Vec<(&DataPartySide, &str, &str)> = view
        .parties
        .iter()
        .map(|party| (&party.side, party.id.as_str(), party.container_id.as_str()))
        .collect();
    assert_eq!(parties.len(), 9, "3 个读取方 + 6 个写入方");
    assert_eq!(
        parties[0],
        (
            &DataPartySide::Reader,
            "crates/auth/src/session.rs::load",
            "container:crates/auth"
        ),
        "读取方按文件/行/ID 稳定排序"
    );
    let groups: Vec<&str> = view
        .containers
        .iter()
        .map(|container| container.path.as_str())
        .collect();
    assert_eq!(
        groups,
        vec![
            "crates/auth",
            "crates/billing",
            "crates/orders",
            "crates/reporting",
            "crates/users"
        ]
    );
    let orders_container = view
        .containers
        .iter()
        .find(|container| container.path == "crates/orders")
        .expect("crates/orders 容器");
    assert_eq!(orders_container.table_count, 3);
    assert_eq!(orders_container.write_table_count, 3);
    assert_eq!(orders_container.read_table_count, 0);
    assert_eq!(orders_container.shared_write_count, 2);
    assert_eq!(orders_container.party_count, 3);
    assert_eq!(orders_container.label, "orders");

    // 边:9 条读写 + 2 条外键,全部带 file:line。
    assert_eq!(view.edges.len(), 11);
    assert!(view.edges.iter().all(|edge| edge.file.is_some()));
    let write = view
        .edges
        .iter()
        .find(|edge| edge.relation == Relation::WritesTable && edge.dst == fixture.orders)
        .expect("orders 的写边");
    assert_eq!(write.src, "crates/billing/src/sync.rs::sync");
    assert_eq!(write.line, 31, "读写边带 SQL/ORM 调用处行号,不是函数定义行");
    let foreign = view
        .edges
        .iter()
        .find(|edge| edge.relation == Relation::ForeignKey && edge.src == fixture.order_items)
        .expect("order_items 的外键边");
    assert_eq!(foreign.dst, fixture.orders, "外键方向永远是子表 → 父表");
    assert_eq!(foreign.line, 24);
}

#[test]
fn party_site_line_is_the_read_write_call_site() {
    let fixture = fixture();
    let view = data_model_view(&fixture.graph, &DataModelOptions::default());
    let load = view
        .parties
        .iter()
        .find(|party| party.id == "crates/auth/src/session.rs::load")
        .expect("users 的读取方");
    assert_eq!(load.line, 5, "节点定义位置");
    assert_eq!(load.site_line, 6, "读写发生处");
    let write = view
        .parties
        .iter()
        .find(|party| party.id == "crates/billing/src/sync.rs::sync")
        .expect("orders 的写入方");
    assert_eq!(write.line, 30);
    assert_eq!(write.site_line, 31);
    assert_eq!(write.container_id, "container:crates/billing");
}

#[test]
fn ownership_focus_is_a_single_table_query() {
    let fixture = fixture();
    let view = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            focus_table: Some("orders".into()),
            ..DataModelOptions::default()
        },
    );
    assert_eq!(view.focus_table.as_deref(), Some(fixture.orders.as_str()));
    assert_eq!(view.tables.len(), 1);
    assert_eq!(view.total_count, 1);
    assert_eq!(view.summary.total_tables, 1);
    assert_eq!(view.summary.shared_write_count, 1);
    assert_eq!(view.edges.len(), 3, "1 读 + 2 写,单表不带外键边");
    assert!(view.edges.iter().all(|edge| edge.dst == fixture.orders));
    assert_eq!(view.parties.len(), 3);
    assert!(view.hints.is_empty(), "{:?}", view.hints);
}

#[test]
fn erd_expands_undirected_foreign_key_neighborhood_one_and_two_hops() {
    let fixture = fixture();
    let one = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("table:users".into()),
            erd_hops: 1,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(one.focus_table.as_deref(), Some(fixture.users.as_str()));
    let ids: Vec<(&str, usize)> = one
        .tables
        .iter()
        .map(|table| (table.id.as_str(), table.hop))
        .collect();
    assert_eq!(
        ids,
        vec![(fixture.users.as_str(), 0), (fixture.orders.as_str(), 1)],
        "1 跳:焦点 + 直接相邻的父/子表"
    );
    assert_eq!(one.edges.len(), 1);
    assert_eq!(one.edges[0].src, fixture.orders);
    assert_eq!(one.edges[0].dst, fixture.users);
    // ERD 不让所有权参与方淹没画布,但读写元数据仍留给 Inspector。
    assert!(one.parties.is_empty());
    assert!(one.containers.is_empty());
    assert!(
        one.edges
            .iter()
            .all(|edge| edge.relation == Relation::ForeignKey)
    );
    assert_eq!(one.tables[0].read_count, 1);
    assert_eq!(one.tables[0].write_count, 1);
    assert_eq!(
        one.tables[0].columns_summary.as_deref(),
        Some("id: bigint PK, email: text")
    );
    assert_eq!(one.summary.total_tables, 6, "summary 是候选池口径");
    assert_eq!(one.total_count, 6);
    assert!(!one.truncated, "切片小于候选池不等于预算截断");

    let two = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("users".into()),
            erd_hops: 2,
            ..DataModelOptions::default()
        },
    );
    let ids: Vec<(&str, usize)> = two
        .tables
        .iter()
        .map(|table| (table.id.as_str(), table.hop))
        .collect();
    assert_eq!(
        ids,
        vec![
            (fixture.users.as_str(), 0),
            (fixture.orders.as_str(), 1),
            (fixture.order_items.as_str(), 2),
        ],
        "2 跳能反向展开到子表的子表"
    );
    assert_eq!(two.erd_hops, 2);
    assert_eq!(two.edges.len(), 2);
    let order_edge = two
        .edges
        .iter()
        .find(|edge| edge.dst == fixture.orders)
        .expect("order_items → orders");
    assert_eq!(
        order_edge.src, fixture.order_items,
        "边方向不因无向展开而反转"
    );

    // 跳数收敛:9 → 2。
    let clamped = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("users".into()),
            erd_hops: 9,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(clamped.erd_hops, MAX_ERD_HOPS);
    let defaulted = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("users".into()),
            erd_hops: 0,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(defaulted.erd_hops, DEFAULT_ERD_HOPS);
    assert_eq!(defaulted.tables.len(), 2);
}

#[test]
fn erd_autofocus_is_deterministic_and_prefers_shared_write_centrality() {
    let fixture = fixture();
    let view = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(
        view.focus_table.as_deref(),
        Some(fixture.orders.as_str()),
        "未指定焦点时选共写且中心度最高的表"
    );
    assert_eq!(view.tables[0].id, fixture.orders);
    assert_eq!(view.tables[0].hop, 0);
    // 同一个图重复投影完全一致(确定性)。
    let again = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(view, again);
}

#[test]
fn erd_unknown_focus_returns_hints_and_empty_projection() {
    let fixture = fixture();
    let view = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("table:ghosts".into()),
            ..DataModelOptions::default()
        },
    );
    assert_eq!(view.focus_table, None, "焦点缺失不能偷偷换一张表");
    assert!(view.tables.is_empty());
    assert!(view.parties.is_empty());
    assert!(view.edges.is_empty());
    assert_eq!(view.total_count, 0);
    assert_eq!(view.summary, DataModelSummary::default());
    assert!(!view.truncated);
    assert!(
        view.hints.iter().any(|hint| hint.contains("不在索引里")),
        "{:?}",
        view.hints
    );
    assert!(
        view.hints.iter().any(|hint| hint.contains("可选表")),
        "{:?}",
        view.hints
    );

    // 归一化失败(带通配/路径字符)也是空投影 + 说明。
    let broken = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("db/**.sql".into()),
            ..DataModelOptions::default()
        },
    );
    assert!(broken.tables.is_empty());
    assert!(
        broken.hints.iter().any(|hint| hint.contains("无法归一")),
        "{:?}",
        broken.hints
    );

    // 焦点表存在但被 scope 排除:说明是过滤问题,不是"表不存在"。
    let filtered = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("users".into()),
            scope: Some("crates/orders".into()),
            ..DataModelOptions::default()
        },
    );
    assert!(filtered.tables.is_empty());
    assert_eq!(filtered.total_count, 0);
    assert!(
        filtered
            .hints
            .iter()
            .any(|hint| hint.contains("被 scope/shared_writes_only 排除")),
        "{:?}",
        filtered.hints
    );
}

#[test]
fn focus_in_test_file_is_explained_as_a_filter_problem() {
    let mut graph = Graph::new();
    let normal = table(&mut graph, "orders", "db/schema.sql", 2, Some("id: int PK"));
    table(
        &mut graph,
        "fixture_orders",
        "crates/orders/tests/fixtures.sql",
        3,
        Some("id: int PK"),
    );
    let by_focus = data_model_view(
        &graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("fixture_orders".into()),
            ..DataModelOptions::default()
        },
    );
    assert!(by_focus.tables.is_empty());
    assert_eq!(by_focus.total_count, 0);
    assert!(
        by_focus
            .hints
            .iter()
            .any(|hint| hint.contains("被 filters/scope/shared_writes_only 排除")),
        "{:?}",
        by_focus.hints
    );
    // 关掉 hide_tests 后同一张表就能当焦点。
    let restored = data_model_view(
        &graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("fixture_orders".into()),
            filters: FilterOptions {
                hide_tests: false,
                ..DataModelOptions::default().filters
            },
            ..DataModelOptions::default()
        },
    );
    assert_eq!(restored.tables.len(), 1);
    assert_eq!(restored.tables[0].id, "table:fixture_orders");

    // 图里只有测试表且被过滤:提示是"全被 filters 排除",不是"没有数据库表"。
    let mut only_test = Graph::new();
    table(
        &mut only_test,
        "fixture_only",
        "crates/a/tests/f.sql",
        1,
        Some("id: int PK"),
    );
    let view = data_model_view(&only_test, &DataModelOptions::default());
    assert!(view.tables.is_empty());
    assert_eq!(view.hints.len(), 1);
    assert!(view.hints[0].contains("全部被 filters 排除"));
    assert_eq!(normal, "table:orders");
}

#[test]
fn focus_accepts_bare_prefixed_and_mixed_case_names() {
    let fixture = fixture();
    let project = |focus: &str| {
        data_model_view(
            &fixture.graph,
            &DataModelOptions {
                focus_table: Some(focus.into()),
                ..DataModelOptions::default()
            },
        )
    };
    let bare = project("orders");
    let prefixed = project("table:orders");
    let mixed = project("table:Orders");
    assert_eq!(bare, prefixed);
    assert_eq!(bare, mixed);
    assert_eq!(bare.tables[0].id, fixture.orders);
}

#[test]
fn scope_limits_erd_candidates_without_exceeding_budget() {
    let fixture = fixture();
    let view = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            scope: Some("crates/auth".into()),
            ..DataModelOptions::default()
        },
    );
    assert_eq!(view.total_count, 1, "scope 先限定候选池");
    assert_eq!(view.tables.len(), 1);
    assert_eq!(view.tables[0].id, fixture.users);
    assert_eq!(view.focus_table.as_deref(), Some(fixture.users.as_str()));
    assert!(
        view.edges.is_empty(),
        "邻域不许越出 scope 候选池: {:?}",
        view.edges
    );
}

#[test]
fn erd_limit_cuts_slice_and_marks_truncated() {
    let mut graph = Graph::new();
    let hub = table(&mut graph, "hub", "db/schema.sql", 1, Some("id: int PK"));
    for index in 0..20 {
        let name = format!("leaf{index:02}");
        let id = table(
            &mut graph,
            &name,
            "db/schema.sql",
            2 + index,
            Some("id: int"),
        );
        edge(
            &mut graph,
            &id,
            &hub,
            Relation::ForeignKey,
            "db/schema.sql",
            100 + index,
        );
    }
    let view = data_model_view(
        &graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("hub".into()),
            limit: 10,
            ..DataModelOptions::default()
        },
    );
    assert_eq!(view.tables.len(), MIN_DATA_LIMIT, "limit 收敛到 10");
    assert_eq!(view.tables[0].id, hub);
    assert!(view.truncated);
    assert!(
        view.hints.iter().any(|hint| hint.contains("limit(10)")),
        "{:?}",
        view.hints
    );
    // 切片内边数受切片大小约束,不会把切片外的边漏进来。
    assert_eq!(view.edges.len(), MIN_DATA_LIMIT - 1);
    assert!(view.edges.iter().all(|edge| edge.dst == hub));
}

#[test]
fn empty_graph_returns_empty_projection_with_honest_hint() {
    let graph = Graph::new();
    for mode in [DataViewMode::Ownership, DataViewMode::Erd] {
        let view = data_model_view(
            &graph,
            &DataModelOptions {
                mode,
                ..DataModelOptions::default()
            },
        );
        assert_eq!(view.mode, mode);
        assert!(view.tables.is_empty());
        assert!(view.parties.is_empty());
        assert!(view.containers.is_empty());
        assert!(view.edges.is_empty());
        assert_eq!(view.summary, DataModelSummary::default());
        assert_eq!(view.total_count, 0);
        assert!(!view.truncated);
        assert_eq!(view.hints.len(), 1);
        assert!(view.hints[0].contains("没有扫描到数据库表"));
    }
}

#[test]
fn hide_tests_and_relation_filters_apply_to_tables() {
    let mut graph = Graph::new();
    let orders = table(&mut graph, "orders", "db/schema.sql", 1, Some("id: int PK"));
    let test_writer = symbol(&mut graph, "crates/orders/tests/it.rs", "write_orders", 9);
    edge(
        &mut graph,
        &test_writer,
        &orders,
        Relation::WritesTable,
        "crates/orders/tests/it.rs",
        10,
    );
    let default_view = data_model_view(&graph, &DataModelOptions::default());
    assert_eq!(default_view.tables.len(), 1);
    assert_eq!(
        default_view.tables[0].write_count, 0,
        "测试写入方默认被过滤"
    );
    assert_eq!(
        default_view.tables[0].ownership_status,
        TableOwnershipStatus::ReadOnly
    );
    let with_tests = data_model_view(
        &graph,
        &DataModelOptions {
            filters: FilterOptions {
                hide_tests: false,
                ..DataModelOptions::default().filters
            },
            ..DataModelOptions::default()
        },
    );
    assert_eq!(with_tests.tables[0].write_count, 1);
    assert_eq!(
        with_tests.tables[0].ownership_status,
        TableOwnershipStatus::SingleOwner
    );
    // 关系过滤:只留 reads_table 时写边整体消失。
    let reads_only = data_model_view(
        &graph,
        &DataModelOptions {
            filters: FilterOptions {
                hide_tests: false,
                relations: vec![Relation::ReadsTable],
                ..DataModelOptions::default().filters
            },
            ..DataModelOptions::default()
        },
    );
    assert_eq!(reads_only.tables[0].write_count, 0);
    assert_eq!(reads_only.edges.len(), 0);
}

#[test]
fn file_level_table_references_stay_supported() {
    // 迁移脚本以文件节点为读写 src(Diesel 之外的常见形态)。
    let mut graph = Graph::new();
    let orders = table(
        &mut graph,
        "orders",
        "db/migrations/001.sql",
        2,
        Some("id: int PK"),
    );
    let migration = file_node(&mut graph, "db/migrations/002_seed.sql");
    edge(
        &mut graph,
        &migration,
        &orders,
        Relation::WritesTable,
        "db/migrations/002_seed.sql",
        4,
    );
    let view = data_model_view(&graph, &DataModelOptions::default());
    assert_eq!(view.tables[0].write_count, 1);
    assert_eq!(view.parties.len(), 1);
    assert_eq!(view.parties[0].kind, NodeKind::File);
    assert_eq!(view.parties[0].file, "db/migrations/002_seed.sql");
    assert_eq!(view.parties[0].line, 1);
}

#[test]
fn read_write_edges_keep_real_confidence() {
    let mut graph = Graph::new();
    let orders = table(&mut graph, "orders", "db/schema.sql", 1, Some("id: int PK"));
    let reader = symbol(&mut graph, "crates/a/src/r.rs", "load", 4);
    graph.add_edge(Edge {
        scope: Default::default(),
        provenance: Default::default(),
        src: reader,
        dst: orders,
        relation: Relation::ReadsTable,
        confidence: Confidence::Inferred,
        file: Some("crates/a/src/r.rs".into()),
        line: 5,
    });
    let view = data_model_view(&graph, &DataModelOptions::default());
    assert_eq!(view.edges.len(), 1);
    assert_eq!(
        view.edges[0].confidence,
        Confidence::Inferred,
        "读写边不得把 INFERRED 伪装成 EXTRACTED"
    );
}

#[test]
fn serializes_to_plan_shaped_json() {
    let fixture = fixture();
    let view = data_model_view(&fixture.graph, &DataModelOptions::default());
    let value = serde_json::to_value(&view).expect("可序列化");
    for key in [
        "mode",
        "erd_hops",
        "summary",
        "containers",
        "tables",
        "parties",
        "edges",
        "truncated",
        "total_count",
        "hints",
    ] {
        assert!(value.get(key).is_some(), "缺少 {key}");
    }
    assert_eq!(value["mode"], "ownership");
    assert_eq!(value["summary"]["total_tables"], 6);
    assert_eq!(value["summary"]["shared_write_count"], 2);
    assert_eq!(value["summary"]["implicit_count"], 1);
    assert!(value.get("focus_table").is_none(), "未指定焦点时不出现该键");
    let orders = &value["tables"][0];
    assert_eq!(orders["id"], "table:orders");
    assert_eq!(orders["label"], "orders");
    assert_eq!(orders["ownership_status"], "shared_write");
    assert_eq!(orders["is_implicit"], false);
    assert_eq!(orders["is_shared_write"], true);
    assert_eq!(
        orders["columns_summary"],
        "id: bigint PK, user_id: bigint FK"
    );
    assert_eq!(orders["file"], "db/migrations/001_init.sql");
    assert_eq!(orders["line"], 3);
    assert_eq!(orders["container_id"], "container:db");
    assert_eq!(value["tables"][1]["ownership_status"], "implicit_only");
    assert_eq!(value["tables"][1]["signature"], IMPLICIT_TABLE_SIGNATURE);
    assert!(value["tables"][1].get("columns_summary").is_none());
    assert_eq!(value["tables"][4]["ownership_status"], "read_only");
    assert_eq!(value["parties"][0]["side"], "reader");
    assert_eq!(value["parties"][0]["kind"], "function");
    assert_eq!(value["parties"][0]["line"], 5);
    assert_eq!(value["parties"][0]["site_line"], 6);
    // 读写边按 src 稳定排序,外键边也在同一条排序里。
    assert_eq!(value["edges"][0]["relation"], "reads_table");
    assert_eq!(value["edges"][0]["file"], "crates/auth/src/session.rs");
    assert_eq!(value["edges"][0]["line"], 6);
    assert!(value["edges"].as_array().is_some_and(|edges| {
        edges
            .iter()
            .any(|edge| edge["relation"] == "foreign_key" && edge["confidence"] == "EXTRACTED")
    }));
    assert_eq!(value["containers"][0]["path"], "crates/auth");

    let erd = data_model_view(
        &fixture.graph,
        &DataModelOptions {
            mode: DataViewMode::Erd,
            focus_table: Some("users".into()),
            ..DataModelOptions::default()
        },
    );
    let value = serde_json::to_value(&erd).expect("可序列化");
    assert_eq!(value["mode"], "erd");
    assert_eq!(value["focus_table"], "table:users");
    assert_eq!(value["erd_hops"], 1);
    assert_eq!(value["tables"][0]["hop"], 0);
    assert_eq!(value["tables"][1]["hop"], 1);
    assert_eq!(value["parties"].as_array().map(Vec::len), Some(0));
}
