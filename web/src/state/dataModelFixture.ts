/**
 * 数据模型视图的**非空**测试夹具（仅供 Vitest 使用，不接入生产 DataClient、不在 UI 注入演示数据）。
 *
 * 覆盖真实业务场景：
 * - 多域共写表 `orders`（billing / checkout 两个写入分组）；
 * - 纯只读表 `users`（只有读方，无写方）；
 * - 同时隐式且多域共写的表 `audit_logs`（无 `columns_summary`，验证双风险同屏）；
 * - 仅隐式但不共写的表 `idempotency_keys`（隐式芯片独立于共写芯片）；
 * - 普通单域表 `order_items`（外键指向 orders 与 users）；
 * - 真实读写函数边、外键边、`file:line` 与读/写发生行（`site_line`）。
 */

import type { DataModelView } from "../api/types";

export const richDataModelFixture: DataModelView = {
  mode: "ownership",
  erd_hops: 1,
  summary: {
    total_tables: 5,
    shared_write_count: 2,
    implicit_count: 2,
    single_owner_count: 1,
    read_only_count: 1,
    foreign_key_count: 3,
    sql_join_count: 1,
    co_transaction_count: 1,
    co_access_count: 1,
  },
  containers: [
    {
      id: "container:billing", label: "billing", path: "billing", table_count: 3,
      read_table_count: 0, write_table_count: 3, shared_write_count: 2, party_count: 3,
    },
    {
      id: "container:checkout", label: "checkout", path: "checkout", table_count: 2,
      read_table_count: 1, write_table_count: 2, shared_write_count: 1, party_count: 3,
    },
    {
      id: "container:ops", label: "ops", path: "ops", table_count: 1,
      read_table_count: 0, write_table_count: 1, shared_write_count: 1, party_count: 1,
    },
    {
      id: "container:reports", label: "reports", path: "reports", table_count: 1,
      read_table_count: 1, write_table_count: 0, shared_write_count: 0, party_count: 1,
    },
  ],
  tables: [
    {
      id: "table:orders", label: "orders", ownership_status: "shared_write",
      file: "db/migrations/001_orders.sql", line: 12,
      signature: "id: bigint PK, amount: numeric(10,2), customer_id: bigint FK",
      columns_summary: "id: bigint PK, amount: numeric(10,2), customer_id: bigint FK",
      columns: [
        { name: "id", ty: "bigint", primary_key: true, foreign_key: false },
        { name: "amount", ty: "numeric(10,2)", primary_key: false, foreign_key: false },
        { name: "customer_id", ty: "bigint", primary_key: false, foreign_key: true },
      ],
      column_count: 3,
      is_implicit: false, is_shared_write: true, read_count: 2, write_count: 2,
      writer_groups: ["billing", "checkout"], reader_groups: ["checkout"],
      foreign_key_out_count: 1, foreign_key_in_count: 1, degree: 6, hop: 0,
      container_id: "container:orders", group: "orders",
    },
    {
      id: "table:users", label: "users", ownership_status: "read_only",
      file: "src/models/user.rs", line: 4, signature: "id: bigint PK, email: varchar(255)",
      columns_summary: "id: bigint PK, email: varchar(255)",
      columns: [
        { name: "id", ty: "bigint", primary_key: true, foreign_key: false },
        { name: "email", ty: "varchar(255)", primary_key: false, foreign_key: false },
      ],
      column_count: 2,
      is_implicit: false, is_shared_write: false, read_count: 1, write_count: 0,
      writer_groups: [], reader_groups: ["reports"],
      foreign_key_out_count: 0, foreign_key_in_count: 2, degree: 3, hop: 1,
      container_id: "container:users", group: "users",
    },
    {
      id: "table:audit_logs", label: "audit_logs", ownership_status: "implicit_only",
      file: "src/ops/audit.ts", line: 9, signature: "implicit_table",
      is_implicit: true, is_shared_write: true, read_count: 0, write_count: 3,
      writer_groups: ["billing", "ops"], reader_groups: [],
      foreign_key_out_count: 0, foreign_key_in_count: 0, degree: 3, hop: 0,
      container_id: "container:audit_logs", group: "audit_logs",
    },
    {
      id: "table:idempotency_keys", label: "idempotency_keys", ownership_status: "implicit_only",
      file: "src/checkout/cache.ts", line: 6, signature: "implicit_table",
      is_implicit: true, is_shared_write: false, read_count: 1, write_count: 1,
      writer_groups: ["checkout"], reader_groups: ["billing"],
      foreign_key_out_count: 0, foreign_key_in_count: 0, degree: 1, hop: 0,
      container_id: "container:idempotency_keys", group: "idempotency_keys",
    },
    {
      id: "table:order_items", label: "order_items", ownership_status: "single_owner",
      file: "db/migrations/002_order_items.sql", line: 1,
      signature: "id: bigint PK, order_id: bigint FK, user_id: bigint FK, sku: text",
      columns_summary: "id: bigint PK, order_id: bigint FK, user_id: bigint FK, sku: text",
      columns: [
        { name: "id", ty: "bigint", primary_key: true, foreign_key: false },
        { name: "order_id", ty: "bigint", primary_key: false, foreign_key: true },
        { name: "user_id", ty: "bigint", primary_key: false, foreign_key: true },
        { name: "sku", ty: "text", primary_key: false, foreign_key: false },
      ],
      column_count: 4,
      is_implicit: false, is_shared_write: false, read_count: 0, write_count: 1,
      writer_groups: ["billing"], reader_groups: [],
      foreign_key_out_count: 2, foreign_key_in_count: 0, degree: 3, hop: 1,
      container_id: "container:order_items", group: "order_items",
    },
  ],
  parties: [
    {
      side: "writer", container_id: "container:billing", id: "src/billing/orders.ts::createOrder",
      label: "createOrder", kind: "function", file: "src/billing/orders.ts", line: 40, site_line: 44,
    },
    {
      side: "writer", container_id: "container:checkout", id: "src/checkout/orders.ts::submitOrder",
      label: "submitOrder", kind: "function", file: "src/checkout/orders.ts", line: 70, site_line: 75,
    },
    {
      side: "reader", container_id: "container:reports", id: "src/reports/users.ts::listUsers",
      label: "listUsers", kind: "function", file: "src/reports/users.ts", line: 12, site_line: 18,
    },
    {
      side: "writer", container_id: "container:ops", id: "src/ops/audit.ts::writeAudit",
      label: "writeAudit", kind: "function", file: "src/ops/audit.ts", line: 8, site_line: 9,
    },
    {
      side: "writer", container_id: "container:billing", id: "src/billing/audit.ts::recordBillingAudit",
      label: "recordBillingAudit", kind: "function", file: "src/billing/audit.ts", line: 20, site_line: 22,
    },
    {
      side: "writer", container_id: "container:checkout", id: "src/checkout/cache.ts::lockKey",
      label: "lockKey", kind: "function", file: "src/checkout/cache.ts", line: 5, site_line: 6,
    },
    {
      side: "writer", container_id: "container:billing", id: "src/billing/items.ts::insertLine",
      label: "insertLine", kind: "function", file: "src/billing/items.ts", line: 30, site_line: 33,
    },
    {
      side: "reader", container_id: "container:checkout", id: "src/checkout/orders.ts::loadOrder",
      label: "loadOrder", kind: "function", file: "src/checkout/orders.ts", line: 60, site_line: 62,
    },
  ],
  edges: [
    {
      src: "src/billing/orders.ts::createOrder", dst: "table:orders", relation: "writes_table",
      confidence: "EXTRACTED", file: "src/billing/orders.ts", line: 44,
    },
    {
      src: "src/checkout/orders.ts::submitOrder", dst: "table:orders", relation: "writes_table",
      confidence: "EXTRACTED", file: "src/checkout/orders.ts", line: 75,
    },
    {
      src: "src/ops/audit.ts::writeAudit", dst: "table:audit_logs", relation: "writes_table",
      confidence: "EXTRACTED", file: "src/ops/audit.ts", line: 9,
    },
    {
      src: "src/billing/audit.ts::recordBillingAudit", dst: "table:audit_logs", relation: "writes_table",
      confidence: "EXTRACTED", file: "src/billing/audit.ts", line: 22,
    },
    {
      src: "src/checkout/cache.ts::lockKey", dst: "table:idempotency_keys", relation: "writes_table",
      confidence: "EXTRACTED", file: "src/checkout/cache.ts", line: 6,
    },
    {
      src: "src/billing/items.ts::insertLine", dst: "table:order_items", relation: "writes_table",
      confidence: "EXTRACTED", file: "src/billing/items.ts", line: 33,
    },
    {
      src: "src/billing/orders.ts::createOrder", dst: "table:audit_logs", relation: "writes_table",
      confidence: "INFERRED", file: "src/billing/orders.ts", line: 48,
    },
    {
      src: "src/reports/users.ts::listUsers", dst: "table:users", relation: "reads_table",
      confidence: "EXTRACTED", file: "src/reports/users.ts", line: 18,
    },
    {
      src: "src/checkout/orders.ts::loadOrder", dst: "table:orders", relation: "reads_table",
      confidence: "EXTRACTED", file: "src/checkout/orders.ts", line: 62,
    },
    {
      src: "src/billing/orders.ts::createOrder", dst: "table:idempotency_keys", relation: "reads_table",
      confidence: "EXTRACTED", file: "src/billing/orders.ts", line: 43,
    },
    {
      src: "table:orders", dst: "table:users", relation: "foreign_key",
      confidence: "EXTRACTED", file: "db/migrations/001_orders.sql", line: 18,
      source_column: "customer_id", target_column: "id",
    },
    {
      src: "table:order_items", dst: "table:orders", relation: "foreign_key",
      confidence: "EXTRACTED", file: "db/migrations/002_order_items.sql", line: 6,
      source_column: "order_id", target_column: "id",
    },
    {
      src: "table:order_items", dst: "table:users", relation: "foreign_key",
      confidence: "EXTRACTED", file: "db/migrations/002_order_items.sql", line: 9,
      source_column: "user_id", target_column: "id",
    },
    {
      src: "table:orders", dst: "table:order_items", relation: "sql_join",
      confidence: "EXTRACTED", file: "src/checkout/reporting.ts", line: 22,
      source_column: "id", target_column: "order_id",
    },
    {
      src: "table:orders", dst: "table:audit_logs", relation: "co_transaction",
      confidence: "INFERRED", file: "src/billing/orders.ts", line: 44,
      transaction_entry: "src/billing/orders.ts::createOrder",
      evidence: [{ function: "src/billing/orders.ts::createOrder", label: "createOrder", file: "src/billing/orders.ts", line: 44 }],
    },
    {
      src: "table:orders", dst: "table:idempotency_keys", relation: "co_access",
      confidence: "INFERRED", file: "src/billing/orders.ts", line: 43,
      evidence: [{ function: "src/billing/orders.ts::createOrder", label: "createOrder", file: "src/billing/orders.ts", line: 43 }],
    },
  ],
  truncated: false,
  total_count: 5,
  hints: [],
};

/** 局部 ERD 投影夹具：`orders` 为 0 跳焦点，`order_items`/`users` 为 1 跳邻域（无读写参与方）。 */
export const richErdFixture: DataModelView = {
  mode: "erd",
  focus_table: "table:orders",
  erd_hops: 1,
  summary: {
    total_tables: 3,
    shared_write_count: 1,
    implicit_count: 0,
    single_owner_count: 0,
    read_only_count: 1,
    foreign_key_count: 3,
    sql_join_count: 0,
    co_transaction_count: 0,
    co_access_count: 0,
  },
  containers: [],
  tables: [
    { ...richDataModelFixture.tables[0]!, hop: 0 },
    { ...richDataModelFixture.tables[4]!, hop: 1 },
    { ...richDataModelFixture.tables[1]!, hop: 1 },
  ],
  parties: [],
  edges: richDataModelFixture.edges.filter((edge) => edge.relation === "foreign_key"),
  truncated: false,
  total_count: 3,
  hints: [],
};
