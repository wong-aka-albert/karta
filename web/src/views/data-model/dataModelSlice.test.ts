import { describe, expect, it } from "vitest";
import { defaultRecipe } from "../../state/recipe";
import {
  dataSliceFilters,
  findDataTable,
  mergedTableParties,
  relatedDataSlice,
  sliceDataModelView,
  tableColumns,
  tableRelationEdges,
  visibleDataTables,
} from "./dataModelSlice";
import {
  backToDataOverview,
  dataParseOptionsDirty,
  recipeWithDataDisplay,
  recipeWithDataFocusTable,
  recipeWithDataImplicitOnly,
  recipeWithDataSearch,
  recipeWithDataSharedWrites,
  resetDataModelFilters,
  resetDataParseOptions,
} from "./dataModelSlice";
import { richDataModelFixture } from "../../state/dataModelFixture";

const base = () => ({ ...defaultRecipe(), view: "data_model" as const });

describe("数据模型 v2 前端切片", () => {
  it("同一搜索/风险口径切出目录与 L1；高风险置顶", () => {
    const filters = dataSliceFilters({ dataSearch: "", dataImplicitOnly: false, dataSharedWritesOnly: false });
    expect(visibleDataTables(richDataModelFixture, filters).map((table) => table.label)).toEqual([
      "audit_logs", "orders", "idempotency_keys", "order_items", "users",
    ]);
    const implicit = sliceDataModelView(richDataModelFixture, { search: "", implicitOnly: true, sharedWritesOnly: false });
    expect(implicit.tables.map((table) => table.label)).toEqual(["audit_logs", "idempotency_keys"]);
    expect(implicit.summary.implicit_count).toBe(2);
    expect(implicit.edges.some((edge) => edge.relation === "foreign_key")).toBe(false);
    const identity = sliceDataModelView(richDataModelFixture, filters);
    expect(identity).toBe(richDataModelFixture);
  });

  it("结构化列、合并读写方、关联分组与 1/2 跳切片全部来自 core 投影", () => {
    const orders = findDataTable(richDataModelFixture.tables, "orders")!;
    expect(tableColumns(orders).map((column) => column.name)).toEqual(["id", "amount", "customer_id"]);
    expect(tableColumns(richDataModelFixture.tables[2]!)).toEqual([]);
    const parties = mergedTableParties(richDataModelFixture, orders);
    expect(parties.map((entry) => entry.party.label)).toContain("createOrder");
    expect(parties.map((entry) => entry.party.label)).toContain("loadOrder");
    const relations = tableRelationEdges(richDataModelFixture, orders);
    expect(relations.explicit.some((item) => item.edge.relation === "sql_join" && item.edge.source_column === "id")).toBe(true);
    expect(relations.coop.map((item) => item.edge.relation)).toEqual(["co_transaction", "co_access"]);
    const slice = relatedDataSlice(richDataModelFixture, "table:orders", 1);
    expect(slice.focus?.id).toBe("table:orders");
    expect(slice.related.map((item) => item.table.id)).toContain("table:order_items");
    expect(slice.explicitEdges.every((edge) => edge.relation === "foreign_key" || edge.relation === "sql_join")).toBe(true);
    expect(slice.coopEdges.every((edge) => edge.relation === "co_transaction" || edge.relation === "co_access")).toBe(true);
    expect(relatedDataSlice(richDataModelFixture, "table:missing", 1).focus).toBeNull();
  });

  it("配方写入：搜索/风险互斥/点击表直接进 L3/返回全景/解析抽屉不影响搜索", () => {
    const initial = base();
    expect(recipeWithDataSearch(initial, "orders")).toMatchObject({ dataSearch: "orders", dataDisplay: "overview" });
    expect(recipeWithDataDisplay(initial, "table")).toMatchObject({ dataDisplay: "table" });
    const shared = recipeWithDataSharedWrites(initial, true);
    expect(shared).toMatchObject({ dataSharedWritesOnly: true, dataImplicitOnly: false });
    const implicit = recipeWithDataImplicitOnly(shared, true);
    expect(implicit).toMatchObject({ dataImplicitOnly: true, dataSharedWritesOnly: false });
    const inTable = recipeWithDataFocusTable(recipeWithDataSearch(initial, "orders"), "table:orders");
    expect(inTable).toMatchObject({ dataDisplay: "table", dataFocusTable: "table:orders", dataSearch: "orders" });
    expect(backToDataOverview(inTable)).toMatchObject({
      dataDisplay: "overview", dataFocusTable: null, dataSearch: "orders",
    });
    expect(resetDataModelFilters(inTable)).toMatchObject({ dataSearch: "", dataImplicitOnly: false, dataSharedWritesOnly: false });
    expect(dataParseOptionsDirty({ ...initial, dataHideTests: true, dataSearch: "orders" }, { extracted_only: false })).toBe(false);
    expect(dataParseOptionsDirty({ ...initial, dataHideTests: false }, { extracted_only: false })).toBe(true);
    const reset = resetDataParseOptions({ ...initial, dataHideTests: false, dataSearch: "orders" }, { ...initial.filters, extracted_only: true });
    expect(reset.recipe).toMatchObject({ dataHideTests: true, dataSearch: "orders" });
    expect(reset.filters.extracted_only).toBe(false);
  });
});
