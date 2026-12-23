import { describe, expect, it } from "vitest";
import type { ViewFilters } from "../../api/types";
import { defaultRecipe, type ViewRecipe } from "../../state/recipe";
import { dataModelLayoutGraph } from "../../layout/dataModelGraph";
import { richDataModelFixture, richErdFixture } from "./fixtures";
import {
  dataParseOptionsDirty,
  dataSliceFilters,
  parseTableColumns,
  recipeWithDataImplicitOnly,
  recipeWithDataSearch,
  recipeWithDataSharedWrites,
  resetDataParseOptions,
  resolveFocusTable,
  sliceDataModelView,
  tableForeignKeys,
  tableWritersAndReaders,
  visibleDataTables,
} from "./dataModelSlice";

function sliceWith(overrides: Partial<Parameters<typeof dataSliceFilters>[0]> = {}) {
  const recipe = { ...defaultRecipe(), view: "data_model" as const, ...overrides };
  return sliceDataModelView(richDataModelFixture, dataSliceFilters(recipe));
}

describe("数据模型纯前端切片（图、目录、计数同口径，不伪造 core 事实）", () => {
  it("夹具本身是非空且各表风险特征真实可区分", () => {
    expect(richDataModelFixture.tables).toHaveLength(5);
    expect(richDataModelFixture.edges).toHaveLength(12);
    expect(richDataModelFixture.parties.length).toBeGreaterThan(0);
    expect(dataModelLayoutGraph(richDataModelFixture).edges?.length).toBe(12);
  });

  it("按表名搜索：目录与图切片用同一函数，summary 与切到的表一致", () => {
    // order_items 只含下划线单数词干，搜索精确表名命中它自己；orders 同时经写方路径 orders.ts 命中 audit_logs。
    const byExactTable = sliceWith({ dataSearch: "order_items" });
    expect(byExactTable.tables.map((t) => t.id)).toEqual(["table:order_items"]);

    const recipe = { ...defaultRecipe(), dataSearch: "ORDERS" };
    const filters = dataSliceFilters(recipe);
    const sliced = sliceDataModelView(richDataModelFixture, filters);
    const visible = visibleDataTables(richDataModelFixture, filters);
    expect(sliced.tables.map((t) => t.id)).toEqual(["table:orders", "table:audit_logs"]);
    expect(visible.map((t) => t.id)).toEqual(sliced.tables.map((t) => t.id));
    expect(sliced.summary.total_tables).toBe(2);
    expect(sliced.summary.shared_write_count).toBe(2);
    expect(sliced.summary.foreign_key_count).toBe(0);
    // 两端表未同时保留的外键绝不进入切片
    expect(sliced.edges.filter((e) => e.relation === "foreign_key")).toHaveLength(0);
    // 每个参与方都来自 core 原投影，没有新造节点/边
    const originalPartyIds = new Set(richDataModelFixture.parties.map((p) => `${p.side}|${p.id}`));
    for (const party of sliced.parties) expect(originalPartyIds.has(`${party.side}|${party.id}`)).toBe(true);
    const slicedPartyKeys = new Set(sliced.parties.map((p) => `${p.side}|${p.id}`));
    for (const edge of sliced.edges) {
      if (edge.relation === "foreign_key") continue;
      const side = edge.relation === "reads_table" ? "reader" : "writer";
      expect(slicedPartyKeys.has(`${side}|${edge.src}`)).toBe(true);
    }
    // 布局图输入非空且与切片同源
    const elk = dataModelLayoutGraph(sliced);
    const tableColumn = elk.children?.find((child) => child.id === "data:table-column");
    expect(tableColumn?.children?.map((child) => child.id)).toEqual(["table:orders", "table:audit_logs"]);
  });

  it("按列名搜索：匹配括号带逗号的列类型，不串到其它表", () => {
    const byType = sliceWith({ dataSearch: "numeric(10,2)" });
    expect(byType.tables.map((t) => t.id)).toEqual(["table:orders"]);
    const byColumn = sliceWith({ dataSearch: "email" });
    expect(byColumn.tables.map((t) => t.id)).toEqual(["table:users"]);
    expect(byColumn.summary).toMatchObject({ total_tables: 1, read_only_count: 1, shared_write_count: 0 });
  });

  it("按读/写函数搜索：匹配真实相连读写方 label/id，支持大小写不敏感与多词 AND", () => {
    const byWriter = sliceWith({ dataSearch: "SUBMITORDER" });
    expect(byWriter.tables.map((t) => t.id)).toEqual(["table:orders"]);
    // createOrder 同时写 orders 和 audit_logs，两表都能被搜到
    const byCrossWriter = sliceWith({ dataSearch: "createOrder" });
    expect(byCrossWriter.tables.map((t) => t.id)).toEqual(["table:orders", "table:audit_logs"]);
    // 读者函数也能定位表
    const byReader = sliceWith({ dataSearch: "listUsers" });
    expect(byReader.tables.map((t) => t.id)).toEqual(["table:users"]);
    // 多词 AND：同一表或读写函数语料共同命中
    const byTokens = sliceWith({ dataSearch: "orders submitOrder" });
    expect(byTokens.tables.map((t) => t.id)).toEqual(["table:orders"]);
  });

  it("搜索零命中时切片表/方/边/容器全为空，summary 全为 0，不渲染悬空计数", () => {
    const sliced = sliceWith({ dataSearch: "no_such_table_or_column_zzz" });
    expect(sliced.tables).toEqual([]);
    expect(sliced.parties).toEqual([]);
    expect(sliced.containers).toEqual([]);
    expect(sliced.edges).toEqual([]);
    expect(sliced.summary).toEqual({
      total_tables: 0,
      shared_write_count: 0,
      implicit_count: 0,
      single_owner_count: 0,
      read_only_count: 0,
      foreign_key_count: 0,
    });
  });

  it("隐式表切片：保留全部隐式表（含非共写的 idempotency_keys），重算容器计数", () => {
    const sliced = sliceWith({ dataImplicitOnly: true });
    expect(sliced.tables.map((t) => t.id)).toEqual(["table:audit_logs", "table:idempotency_keys"]);
    expect(sliced.summary).toMatchObject({
      total_tables: 2,
      implicit_count: 2,
      shared_write_count: 1, // audit_logs 同时也是共写表：重算自真实表标记
    });
    expect(sliced.tables.every((t) => t.is_implicit)).toBe(true);
    expect(sliced.containers.every((c) => c.table_count > 0 && c.party_count > 0)).toBe(true);
    // 原容器 billing 在完整投影里有 3 方；切片后 billing 只剩写 audit_logs 的方，party_count 随之重算
    const billing = sliced.containers.find((c) => c.id === "container:billing");
    expect(billing).toBeDefined();
    expect(billing!.party_count).toBeLessThan(3);
  });

  it("无筛选时原样返回原投影引用；core 已按 shared_writes_only 过滤时切片幂等", () => {
    const identity = sliceDataModelView(richDataModelFixture, dataSliceFilters(defaultRecipe()));
    expect(identity).toBe(richDataModelFixture);
    const coreFiltered = { ...richDataModelFixture, tables: richDataModelFixture.tables.filter((t) => t.is_shared_write) };
    const sliced = sliceDataModelView(coreFiltered, dataSliceFilters({ ...defaultRecipe(), dataSharedWritesOnly: true }));
    expect(sliced.tables.map((t) => t.id)).toEqual(["table:orders", "table:audit_logs"]);
  });

  it("ERD 搜索只收窄目录，画布保留焦点与 core 返回的完整真实 FK 邻域", () => {
    const filters = dataSliceFilters({ dataSearch: "users", dataImplicitOnly: false, dataSharedWritesOnly: false });
    const sliced = sliceDataModelView(richErdFixture, filters);
    expect(sliced.tables.map((t) => t.id)).toEqual(["table:orders", "table:order_items", "table:users"]);
    expect(visibleDataTables(richErdFixture, filters).map((t) => t.id)).toEqual(["table:orders", "table:users"]);
    expect(sliced.edges.every((e) => e.relation === "foreign_key")).toBe(true);
    expect(sliced.summary.foreign_key_count).toBe(3);
    expect(sliced.parties).toEqual([]);
  });

  it("ERD 以 users 为焦点时目录只列命中项，画布保留 orders/order_items 及全部真实 FK", () => {
    const filters = dataSliceFilters({ dataSearch: "users", dataImplicitOnly: false, dataSharedWritesOnly: false });
    const focusUsers = { ...richErdFixture, focus_table: "table:users" };
    const sliced = sliceDataModelView(focusUsers, filters);
    expect(visibleDataTables(focusUsers, filters).map((table) => table.id)).toEqual(["table:users"]);
    expect(sliced.tables.map((table) => table.id)).toEqual(["table:orders", "table:order_items", "table:users"]);
    expect(sliced.edges).toHaveLength(3);
    expect(sliced.edges.every((edge) => edge.relation === "foreign_key")).toBe(true);
    expect(sliced.summary.total_tables).toBe(3);
    expect(sliced.summary.foreign_key_count).toBe(3);
  });

  it("焦点解析：显式焦点被切片排除时不擅自换表；裸表名可解析；ERD 回退 core focus_table", () => {
    expect(resolveFocusTable(richDataModelFixture, "orders")?.id).toBe("table:orders");
    expect(resolveFocusTable(richDataModelFixture, "table:missing")).toBeNull();
    expect(resolveFocusTable(richDataModelFixture, null)).toBeNull();
    expect(resolveFocusTable(richErdFixture, null)?.id).toBe("table:orders");
    const implicitSlice = sliceWith({ dataImplicitOnly: true });
    expect(resolveFocusTable(implicitSlice, "table:orders")).toBeNull();
  });
});

describe("表档案事实派生", () => {
  it("列摘要按括号深度切分：numeric(10,2) 不被误拆成两列", () => {
    const orders = richDataModelFixture.tables[0]!;
    const columns = parseTableColumns(orders);
    expect(columns).toEqual(["id: bigint PK", "amount: numeric(10,2)", "customer_id: bigint FK"]);
    expect(parseTableColumns(richDataModelFixture.tables[2]!)).toEqual([]);
  });

  it("同一函数写多张表时，表档案里的 file:line 精确对应该表的那条写边", () => {
    const orders = richDataModelFixture.tables[0]!;
    const auditLogs = richDataModelFixture.tables[2]!;
    const orderWriters = tableWritersAndReaders(richDataModelFixture, orders).writers;
    const auditWriters = tableWritersAndReaders(richDataModelFixture, auditLogs).writers;
    expect(orderWriters.find((e) => e.party.label === "createOrder")?.site).toEqual({
      file: "src/billing/orders.ts", line: 44,
    });
    expect(auditWriters.find((e) => e.party.label === "createOrder")?.site).toEqual({
      file: "src/billing/orders.ts", line: 48,
    });
    expect(tableWritersAndReaders(richDataModelFixture, auditLogs).readers).toEqual([]);
  });

  it("外键邻接区分出向（指向父表）与入向（子表引用本表）", () => {
    const ordersFk = tableForeignKeys(richDataModelFixture, richDataModelFixture.tables[0]!);
    expect(ordersFk.map((item) => [item.direction, item.neighborLabel])).toEqual([
      ["out", "users"],
      ["in", "order_items"],
    ]);
    expect(tableForeignKeys(richDataModelFixture, richDataModelFixture.tables[3]!)).toEqual([]);
  });
});

describe("搜索、风险互斥与解析选项配方辅助", () => {
  it("两枚风险芯片互斥：开启一枚关闭另一枚，关闭自身不影响另一枚", () => {
    const base: ViewRecipe = { ...defaultRecipe(), dataImplicitOnly: false, dataSharedWritesOnly: false };
    const sharedOn = recipeWithDataSharedWrites(base, true);
    expect(sharedOn).toMatchObject({ dataSharedWritesOnly: true, dataImplicitOnly: false });

    const implicitOnFromShared = recipeWithDataImplicitOnly(sharedOn, true);
    expect(implicitOnFromShared).toMatchObject({ dataImplicitOnly: true, dataSharedWritesOnly: false });

    const sharedOnFromImplicit = recipeWithDataSharedWrites(implicitOnFromShared, true);
    expect(sharedOnFromImplicit).toMatchObject({ dataSharedWritesOnly: true, dataImplicitOnly: false });

    const offOnlySelf = recipeWithDataSharedWrites(base, false);
    expect(offOnlySelf).toMatchObject({ dataSharedWritesOnly: false, dataImplicitOnly: false });
  });

  it("纯前端搜索字段不进入 dataSliceFilters 之外的 core 语义，且 dataSliceFilters 处理互斥优先级", () => {
    const recipe = recipeWithDataSearch(defaultRecipe(), "  orders  ");
    expect(recipe.dataSearch).toBe("  orders  ");
    const both = dataSliceFilters({ ...recipe, dataSharedWritesOnly: true, dataImplicitOnly: true });
    expect(both.sharedWritesOnly).toBe(false);
    expect(both.implicitOnly).toBe(true);
  });

  it("解析选项 dirty 只由排除测试/精确连线决定；重置保留搜索与焦点", () => {
    const filters: ViewFilters = { ...defaultRecipe().filters, extracted_only: false };
    expect(dataParseOptionsDirty(defaultRecipe(), filters)).toBe(false);
    expect(dataParseOptionsDirty({ ...defaultRecipe(), dataSearch: "orders", dataImplicitOnly: true }, filters)).toBe(false);
    expect(dataParseOptionsDirty({ ...defaultRecipe(), dataHideTests: false }, filters)).toBe(true);

    const recipe: ViewRecipe = {
      ...defaultRecipe(),
      dataHideTests: false,
      dataSearch: "orders",
      dataFocusTable: "table:orders",
      dataImplicitOnly: true,
    };
    const dirtyFilters = { ...filters, extracted_only: true };
    const reset = resetDataParseOptions(recipe, dirtyFilters);
    expect(reset.recipe.dataHideTests).toBe(true);
    expect(reset.filters.extracted_only).toBe(false);
    expect(reset.recipe.dataSearch).toBe("orders");
    expect(reset.recipe.dataFocusTable).toBe("table:orders");
    expect(reset.recipe.dataImplicitOnly).toBe(true);
  });
});
