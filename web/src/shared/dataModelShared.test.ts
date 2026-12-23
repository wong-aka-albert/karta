import { describe, expect, it } from "vitest";
import { defaultRecipe } from "../state/recipe";
import {
  columnCount,
  dataTableRisks,
  dataTableSecondaryRisks,
  dataEdgeLabel,
  dataEdgeVisual,
  dataEmptyState,
  dataSliceFilters,
  findDataTable,
  isCoopRelation,
  isExplicitRelation,
  mergedTableParties,
  ownershipStatusLabel,
  relatedDataSlice,
  sliceDataModelView,
  tableColumns,
  tableRelationEdges,
  visibleDataTables,
} from "./dataModelShared";
import { richDataModelFixture } from "../state/dataModelFixture";

describe("数据模型 v2 纯函数口径", () => {
  it("标签精简为读/写/读·写/FK/JOIN/同事务/协同 · N 函数，不再输出旧后缀", () => {
    expect(dataEdgeLabel({ relation: "reads_table" })).toBe("读");
    expect(dataEdgeLabel({ relation: "writes_table" })).toBe("写");
    expect(dataEdgeLabel({ relation: "reads_table" }, true)).toBe("读·写");
    expect(dataEdgeLabel({ relation: "foreign_key", confidence: "INFERRED" })).toBe("FK");
    expect(dataEdgeLabel({ relation: "sql_join", confidence: "INFERRED" })).toBe("JOIN");
    expect(dataEdgeLabel({ relation: "co_transaction", confidence: "INFERRED" })).toBe("同事务");
    expect(dataEdgeLabel({
      relation: "co_access",
      confidence: "INFERRED",
      evidence: [
        { function: "a", file: "a.ts", line: 1 },
        { function: "b", file: "b.ts", line: 2 },
      ],
    })).toBe("协同 · 2 函数");
    const labels = ["reads_table", "writes_table", "foreign_key", "sql_join", "co_transaction", "co_access"]
      .map((relation) => dataEdgeLabel({ relation: relation as never }));
    for (const old of ["依赖", "外键", "·推断"]) {
      expect(labels.join(" ")).not.toContain(old);
    }
  });

  it("边样式：FK 绿实线、JOIN 蓝实线、协同中性虚线、写橙实线、读蓝虚线", () => {
    expect(dataEdgeVisual({ relation: "foreign_key", confidence: "EXTRACTED" })).toMatchObject({ stroke: "var(--data-fk)", strokeWidth: 1.8 });
    expect(dataEdgeVisual({ relation: "foreign_key", confidence: "EXTRACTED" }).strokeDasharray).toBeUndefined();
    expect(dataEdgeVisual({ relation: "sql_join", confidence: "EXTRACTED" })).toMatchObject({ stroke: "var(--data-read)", strokeWidth: 1.8 });
    expect(dataEdgeVisual({ relation: "co_transaction", confidence: "INFERRED" }).strokeDasharray).toBeDefined();
    expect(dataEdgeVisual({ relation: "co_access", confidence: "INFERRED" }).stroke).toBe("var(--text-muted)");
    expect(dataEdgeVisual({ relation: "writes_table", confidence: "EXTRACTED" }).stroke).toBe("var(--data-write)");
    expect(dataEdgeVisual({ relation: "reads_table", confidence: "INFERRED" })).toMatchObject({ stroke: "var(--data-read)", opacity: 0.86 });
  });

  it("结构化列优先 core 字段；旧图按签名回退；隐式表不伪造列", () => {
    const orders = richDataModelFixture.tables[0]!;
    expect(tableColumns(orders).map((column) => column.name)).toEqual(["id", "amount", "customer_id"]);
    expect(tableColumns(orders)[0]).toMatchObject({ primary_key: true });
    expect(tableColumns(orders)[2]).toMatchObject({ foreign_key: true });
    const legacy = {
      columns_summary: "id: bigint PK, amount: numeric(10,2), user_id: bigint FK, note: text (+3 列)",
      is_implicit: false,
    };
    expect(tableColumns(legacy)).toEqual([
      { name: "id", ty: "bigint", primary_key: true, foreign_key: false },
      { name: "amount", ty: "numeric(10,2)", primary_key: false, foreign_key: false },
      { name: "user_id", ty: "bigint", primary_key: false, foreign_key: true },
      { name: "note", ty: "text", primary_key: false, foreign_key: false },
    ]);
    expect(columnCount(orders)).toBe(3);
    expect(tableColumns({ is_implicit: true, columns_summary: "fake: int PK" })).toEqual([]);
    expect(columnCount({ is_implicit: true, columns_summary: "fake: int PK" })).toBe(0);
  });

  it("搜索 + 风险芯片同时作用于目录/L1；高风险置顶且互斥", () => {
    const filters = dataSliceFilters({ dataSearch: "createOrder", dataImplicitOnly: false, dataSharedWritesOnly: false });
    const visible = visibleDataTables(richDataModelFixture, filters);
    expect(visible.some((table) => table.label === "orders")).toBe(true);
    expect(visible.every((table) => table.label !== "users" || table.read_count > 0)).toBe(true);
    const shared = visibleDataTables(richDataModelFixture, dataSliceFilters({ dataSearch: "", dataImplicitOnly: false, dataSharedWritesOnly: true }));
    expect(shared.map((table) => table.label)).toEqual(["audit_logs", "orders"]);
    const implicit = visibleDataTables(richDataModelFixture, dataSliceFilters({ dataSearch: "", dataImplicitOnly: true, dataSharedWritesOnly: true }));
    expect(implicit.map((table) => table.label)).toEqual(["audit_logs", "idempotency_keys"]);
    const sliced = sliceDataModelView(richDataModelFixture, { search: "", implicitOnly: false, sharedWritesOnly: true });
    expect(sliced.tables.map((table) => table.label)).toEqual(["audit_logs", "orders"]);
    expect(sliced.summary.total_tables).toBe(2);
    expect(sliced.edges.every((edge) => edge.relation === "reads_table" || edge.relation === "writes_table" || sliced.tables.some((table) => table.id === edge.src) && sliced.tables.some((table) => table.id === edge.dst))).toBe(true);
    expect(richDataModelFixture.tables).toHaveLength(5);
    expect(richDataModelFixture.summary).toMatchObject({ sql_join_count: 1, co_transaction_count: 1, co_access_count: 1 });
  });

  it("风险微标与所有权状态去重：同一语义在单张卡片/表档案头最多出现一次", () => {
    const orders = richDataModelFixture.tables[0]!;
    const legacy = richDataModelFixture.tables[2]!;
    const idem = richDataModelFixture.tables[3]!;
    const single = richDataModelFixture.tables[4]!;
    expect(orders.ownership_status).toBe("shared_write");
    expect(dataTableSecondaryRisks(orders)).toEqual([]);
    expect(dataTableSecondaryRisks(idem)).toEqual([]);
    expect(dataTableSecondaryRisks(single)).toEqual([]);
    expect(legacy.ownership_status).toBe("implicit_only");
    expect(dataTableSecondaryRisks(legacy).map((risk) => risk.kind)).toEqual(["shared_write"]);
    expect(dataTableRisks(orders).map((risk) => risk.kind)).toEqual(["shared_write"]);
  });

  it("同函数既读又写合并一张卡并保留左右两侧位置", () => {
    const entries = mergedTableParties(richDataModelFixture, richDataModelFixture.tables[0]!);
    const checkout = entries.filter((entry) => entry.group === "checkout");
    expect(checkout).toHaveLength(2);
    expect(checkout.find((entry) => entry.party.label === "loadOrder")?.sides).toEqual(["reader"]);
    expect(entries.find((entry) => entry.party.label === "createOrder")).toMatchObject({
      sides: ["writer"],
      writer: { site: { file: "src/billing/orders.ts", line: 44 } },
    });
    const merged = {
      ...richDataModelFixture,
      parties: [
        ...richDataModelFixture.parties,
        { side: "writer" as const, container_id: "container:checkout", id: "src/checkout/orders.ts::loadOrder", label: "loadOrder", kind: "function" as const, file: "src/checkout/orders.ts", line: 60, site_line: 76 },
      ],
      edges: [
        ...richDataModelFixture.edges,
        { src: "src/checkout/orders.ts::loadOrder", dst: "table:orders", relation: "writes_table" as const, confidence: "EXTRACTED" as const, file: "src/checkout/orders.ts", line: 76 },
      ],
    };
    const both = mergedTableParties(merged, merged.tables[0]!).find((entry) => entry.party.label === "loadOrder")!;
    expect(both.sides.sort()).toEqual(["reader", "writer"]);
    expect(both.reader?.site.line).toBe(62);
    expect(both.writer?.site.line).toBe(76);
  });

  it("显式关联与业务协同分组：out 在前，FK/JOIN/同事务/协同分别可辨", () => {
    const orders = findDataTable(richDataModelFixture.tables, "orders")!;
    const relations = tableRelationEdges(richDataModelFixture, orders);
    expect(relations.explicit.map((item) => item.edge.relation)).toEqual(["foreign_key", "sql_join", "foreign_key"]);
    expect(relations.explicit[0]!.direction).toBe("out");
    expect(relations.explicit[0]!.edge).toMatchObject({ source_column: "customer_id", target_column: "id" });
    expect(relations.coop.map((item) => item.edge.relation)).toEqual(["co_transaction", "co_access"]);
    expect(relations.coop[0]!.edge.evidence?.[0]).toMatchObject({ label: "createOrder", file: "src/billing/orders.ts", line: 44 });
    expect(isExplicitRelation({ relation: "sql_join" })).toBe(true);
    expect(isCoopRelation({ relation: "co_access" })).toBe(true);
    expect(isCoopRelation({ relation: "foreign_key" })).toBe(false);
  });

  it("L3 关联切片 1 跳/2 跳；隐式缺列不伪造，风险状态文案稳定", () => {
    const one = relatedDataSlice(richDataModelFixture, "table:orders", 1);
    expect(one.focus?.label).toBe("orders");
    expect(one.related.map((item) => item.table.label)).toEqual(["order_items", "users"]);
    // 协同对端表可被协同卡片取真实表名，但不混入显式关联表列。
    expect(one.tables.map((table) => table.label)).toEqual(["orders", "audit_logs", "idempotency_keys", "order_items", "users"]);
    expect(one.tables.every((table) => table == null || typeof table.id === "string")).toBe(true);
    expect(one.coopEdges.map((edge) => edge.relation)).toEqual(["co_transaction", "co_access"]);
    // users 只有入向 FK，因此从 orders 一跳可达；二跳仍包含同一切片内的 users/order_items。
    const two = relatedDataSlice(richDataModelFixture, "table:orders", 2);
    expect(two.related.length).toBeGreaterThanOrEqual(one.related.length);
    expect(one.tables.find((table) => table.label === "audit_logs")?.columns).toBeUndefined();
    expect(ownershipStatusLabel("shared_write")).toBe("多域共写");
    expect(ownershipStatusLabel("implicit_only")).toBe("隐式表");
  });

  it("诚实空态区分无源/过滤为空；非空投影返回 null", () => {
    const base = defaultRecipe();
    expect(dataEmptyState(richDataModelFixture, base)).toBeNull();
    const empty = { ...richDataModelFixture, tables: [], total_count: 0, hints: ["当前工作区没有扫描到数据库表: 支持 .sql"] };
    expect(dataEmptyState(empty, base)?.kind).toBe("no_source");
    expect(dataEmptyState(empty, base)?.sources.length).toBeGreaterThan(0);
    const filtered = { ...empty, hints: ["全部被 filters 排除"] };
    expect(dataEmptyState(filtered, base)?.kind).toBe("filtered");
  });
});
