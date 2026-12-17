import { describe, expect, it } from "vitest";
import type {
  DataModelEdge,
  DataModelView,
  DataPartyNode,
  DataTableNode,
  Relation,
} from "../api/types";
import { defaultRecipe } from "../state/recipe";
import { HARD_NODE_BUDGET } from "./expansion";
import {
  DATA_MODEL_EDGE_BUDGET,
  DATA_MODEL_NODE_BUDGET,
  DATA_SOURCES,
  dataActiveNodeCount,
  dataBudgetAssessment,
  dataContainerKey,
  dataEdgeLabel,
  dataEdgeLinks,
  dataEdgeTitle,
  dataEdgeVisual,
  dataEmptyState,
  dataPartyKey,
  dataPartySite,
  dataTableKey,
  dataTableRisks,
  dataTableUsage,
  hasDataFilters,
  inspectorFromDataParty,
  inspectorFromTable,
  mergeDataParties,
  ownershipStatusLabel,
  pathEdgeFromDataEdge,
} from "./dataModelShared";

function table(overrides: Partial<DataTableNode> = {}): DataTableNode {
  return {
    id: "table:orders",
    label: "orders",
    ownership_status: "single_owner",
    file: "db/migrations/001_init.sql",
    line: 12,
    signature: "id: bigint PK, user_id: bigint FK",
    columns_summary: "id: bigint PK, user_id: bigint FK",
    is_implicit: false,
    is_shared_write: false,
    read_count: 2,
    write_count: 1,
    writer_groups: ["crates/orders"],
    reader_groups: ["crates/reports"],
    foreign_key_out_count: 1,
    foreign_key_in_count: 0,
    degree: 4,
    hop: 0,
    container_id: "container:db",
    group: "db",
    ...overrides,
  };
}

function party(overrides: Partial<DataPartyNode> = {}): DataPartyNode {
  return {
    side: "writer",
    container_id: "container:crates/orders",
    id: "crates/orders/src/lib.rs::save_order",
    label: "save_order",
    kind: "function",
    file: "crates/orders/src/lib.rs",
    line: 40,
    site_line: 57,
    ...overrides,
  };
}

function edge(overrides: Partial<DataModelEdge> = {}): DataModelEdge {
  return {
    src: "crates/orders/src/lib.rs::save_order",
    dst: "table:orders",
    relation: "writes_table",
    confidence: "EXTRACTED",
    file: "crates/orders/src/lib.rs",
    line: 57,
    ...overrides,
  };
}

function view(overrides: Partial<DataModelView> = {}): DataModelView {
  return {
    mode: "ownership",
    erd_hops: 1,
    summary: {
      total_tables: 1,
      shared_write_count: 0,
      implicit_count: 0,
      single_owner_count: 1,
      read_only_count: 0,
      foreign_key_count: 0,
    },
    containers: [],
    tables: [table()],
    parties: [],
    edges: [],
    truncated: false,
    total_count: 1,
    hints: [],
    ...overrides,
  };
}

const reader = party({
  side: "reader",
  container_id: "container:crates/reports",
  id: "crates/reports/src/lib.rs::load_orders",
  label: "load_orders",
  file: "crates/reports/src/lib.rs",
  line: 20,
  site_line: 31,
});

const writer = party();

const readEdge = edge({
  src: reader.id,
  relation: "reads_table",
  file: "crates/reports/src/lib.rs",
  line: 31,
});

const writeEdge = edge();

const parentTable = table({ id: "table:users", label: "users" });

const foreignKey = edge({
  src: "table:orders",
  dst: "table:users",
  relation: "foreign_key",
  file: "db/migrations/001_init.sql",
  line: 14,
});

/** core 的真实口径字符串；测试直接复用，避免前端自造措辞。 */
const EMPTY_GRAPH_HINT =
  "当前工作区没有扫描到数据库表:支持 .sql DDL/迁移、Diesel schema.rs、Prisma .prisma、"
  + "SQLAlchemy 模型与源码嵌入式 SQL 的读写;索引时需要制品提取器(data)参与。";
const HIDDEN_TABLES_HINT =
  "索引里扫描到了数据库表,但全部被 filters 排除(例如 hide_tests);请放宽过滤条件后重试。";

describe("数据表风险徽章", () => {
  it("隐式 + 多域共写同时成立时两条风险都要出现，不能因枚举优先级丢一个", () => {
    const risks = dataTableRisks(table({
      is_implicit: true,
      is_shared_write: true,
      ownership_status: "implicit_only",
      writer_groups: ["crates/orders", "crates/billing"],
      read_count: 3,
    }));
    expect(risks.map((risk) => risk.kind)).toEqual(["shared_write", "implicit"]);
    expect(risks[0]?.label).toBe("⚠ 多域共写（2 域）");
    expect(risks[0]?.title).toContain("crates/orders");
    expect(risks[1]?.label).toBe("隐式表·无DDL/ORM");
  });

  it("shared_write 状态与 is_shared_write 一致时只标一次共写", () => {
    const risks = dataTableRisks(table({
      ownership_status: "shared_write",
      is_shared_write: true,
      writer_groups: ["crates/a", "crates/b", "crates/c"],
    }));
    expect(risks.map((risk) => risk.kind)).toEqual(["shared_write"]);
    expect(risks[0]?.label).toBe("⚠ 多域共写（3 域）");
  });

  it("read_only 且 read_count=0 才是「仅定义·未发现读写」，普通只读不标", () => {
    const definitionOnly = dataTableRisks(table({
      ownership_status: "read_only",
      read_count: 0,
      write_count: 0,
      writer_groups: [],
      reader_groups: [],
    }));
    expect(definitionOnly.map((risk) => risk.kind)).toEqual(["definition_only"]);
    expect(definitionOnly[0]?.label).toBe("仅定义·未发现读写");

    const readOnly = dataTableRisks(table({
      ownership_status: "read_only",
      read_count: 4,
      write_count: 0,
      writer_groups: [],
    }));
    expect(readOnly).toEqual([]);
    // 健康表单域持有：没有任何风险徽章。
    expect(dataTableRisks(table())).toEqual([]);
  });

  it("状态文案与读写摘要是纯函数给出的稳定口径", () => {
    expect(ownershipStatusLabel("single_owner")).toBe("单域持有");
    expect(ownershipStatusLabel("read_only")).toBe("只读");
    expect(ownershipStatusLabel("shared_write")).toBe("多域共写");
    expect(ownershipStatusLabel("implicit_only")).toBe("隐式表");
    expect(dataTableUsage(table({ read_count: 3, write_count: 2 })))
      .toBe("读 3 / 写 2 · 写入分组 1");
  });
});

describe("边选择", () => {
  it("所有权模式：读/写边按侧解析到参与方节点，外键按表解析", () => {
    const links = dataEdgeLinks(view({
      mode: "ownership",
      tables: [table(), parentTable],
      parties: [reader, writer],
      edges: [readEdge, writeEdge, foreignKey],
    }));
    expect(links.map((link) => [link.id, link.source, link.target, link.edge.relation])).toEqual([
      ["e0", dataPartyKey(reader), "table:orders", "reads_table"],
      ["e1", dataPartyKey(writer), "table:orders", "writes_table"],
      ["e2", "table:orders", "table:users", "foreign_key"],
    ]);
    // 同一容器里同一个函数既读又写：合并成一张卡，写侧优先作为主参与方。
    const touch = { container_id: "container:crates/orders", id: "crates/orders/src/lib.rs::touch_orders" };
    const merged = mergeDataParties([
      { ...writer, ...touch, side: "reader" },
      { ...writer, ...touch, side: "writer" },
    ]);
    expect(merged).toHaveLength(1);
    expect(merged[0]?.sides).toEqual(["reader", "writer"]);
    expect(merged[0]?.primary.side).toBe("writer");
    // 不同业务模块里的同名函数仍然是两张卡。
    expect(dataPartyKey({ container_id: "container:crates/reports", id: touch.id }))
      .not.toBe(dataPartyKey({ container_id: "container:crates/orders", id: touch.id }));
  });

  it("ERD 模式只保留外键：读写边与参与方都不进入", () => {
    const links = dataEdgeLinks(view({
      mode: "erd",
      tables: [table(), parentTable],
      parties: [reader, writer],
      edges: [readEdge, writeEdge, foreignKey],
    }));
    expect(links.map((link) => [link.source, link.target])).toEqual([["table:orders", "table:users"]]);
    // core 在 ERD 下本来就不输出 parties：即使传了也不会被画出来。
    expect(dataEdgeLinks(view({ mode: "erd", tables: [table()], parties: [writer], edges: [writeEdge] })))
      .toEqual([]);
  });

  it("端点不在本次投影里的边被丢弃，不会画出悬空线", () => {
    const links = dataEdgeLinks(view({
      tables: [table()],
      parties: [writer],
      edges: [
        writeEdge,
        edge({ src: "crates/missing/src/lib.rs::ghost" }),
        { ...foreignKey, dst: "table:missing" },
        { ...writeEdge, relation: "calls" as Relation },
      ],
    }));
    expect(links.map((link) => link.id)).toEqual(["e0"]);
  });

  it("节点 ID 命名空间：表复用规范 ID，容器加稳定前缀", () => {
    expect(dataTableKey(table())).toBe("table:orders");
    expect(dataTableKey("table:users")).toBe("table:users");
    expect(dataContainerKey("container:crates/orders")).toBe("module:container:crates/orders");
  });
});

describe("边样式与证据", () => {
  it("写边醒目实线、读边青蓝虚线、外键独立空心箭头；推断边不改线型", () => {
    const writes = dataEdgeVisual({ relation: "writes_table", confidence: "EXTRACTED" });
    expect(writes.stroke).toBe("var(--data-write)");
    expect(writes.strokeWidth).toBeGreaterThan(2);
    expect(writes.strokeDasharray).toBeUndefined();
    expect(writes.arrow).toBe("filled");

    const reads = dataEdgeVisual({ relation: "reads_table", confidence: "EXTRACTED" });
    expect(reads.stroke).toBe("var(--data-read)");
    expect(reads.strokeDasharray).toBe("7 4");
    expect(reads.strokeWidth).toBeLessThan(writes.strokeWidth);

    const inferred = dataEdgeVisual({ relation: "writes_table", confidence: "INFERRED" });
    expect(inferred.strokeDasharray).toBeUndefined();
    expect(inferred.opacity).toBeLessThan(1);

    expect(dataEdgeVisual({ relation: "foreign_key", confidence: "EXTRACTED" }).arrow).toBe("hollow");
    expect(dataEdgeLabel({ relation: "writes_table", confidence: "EXTRACTED" })).toBe("写");
    expect(dataEdgeLabel({ relation: "reads_table", confidence: "INFERRED" })).toBe("读·推断");
    expect(dataEdgeLabel({ relation: "foreign_key", confidence: "EXTRACTED" })).toBe("FK");
  });

  it("表定位 DDL/ORM、参与方优先读写发生处、外键边定位定义处", () => {
    const withSite = view({
      edges: [{ ...writeEdge, file: "crates/orders/src/db.rs", line: 63 }],
    });
    expect(inspectorFromTable(table())).toMatchObject({
      id: "table:orders",
      kind: "db_table",
      file: "db/migrations/001_init.sql",
      line: 12,
      signature: "id: bigint PK, user_id: bigint FK",
    });
    // 边上的 file:line 才是真实读写处，优先级高于节点定义位置。
    expect(dataPartySite(withSite, writer)).toEqual({
      file: "crates/orders/src/db.rs",
      line: 63,
    });
    expect(inspectorFromDataParty(withSite, writer)).toMatchObject({
      id: writer.id,
      kind: "function",
      file: "crates/orders/src/db.rs",
      line: 63,
      end_line: 63,
    });
    // 没有边时退回 site_line，再退回定义行。
    expect(dataPartySite(view({ edges: [] }), writer))
      .toEqual({ file: writer.file, line: writer.site_line });
    expect(dataPartySite(view({ edges: [] }), { ...writer, site_line: 0 }))
      .toEqual({ file: writer.file, line: writer.line });

    expect(pathEdgeFromDataEdge(foreignKey)).toEqual({
      src: "table:orders",
      dst: "table:users",
      relation: "foreign_key",
      confidence: "EXTRACTED",
      file: "db/migrations/001_init.sql",
      line: 14,
    });
    expect(dataEdgeTitle(foreignKey)).toContain("db/migrations/001_init.sql:14");
    const { file: _file, ...withoutFile } = writeEdge;
    expect(dataEdgeTitle(withoutFile)).not.toContain("undefined");
    expect(pathEdgeFromDataEdge(withoutFile)).not.toHaveProperty("file");
  });
});

describe("空态口径", () => {
  const recipe = defaultRecipe();

  it("本仓没有数据库模型：诚实空态列出受支持数据源，并保留 core hints", () => {
    const state = dataEmptyState(
      { hints: [EMPTY_GRAPH_HINT], total_count: 0, tables: [] },
      recipe,
    );
    expect(state?.kind).toBe("no_source");
    expect(state?.title).toBe("当前工作区未扫描到数据库 DDL、ORM Schema 或表读写操作");
    expect(state?.sources).toEqual(DATA_SOURCES);
    expect(state?.sources).toHaveLength(5);
    expect(state?.sources.join(" ")).toContain("Diesel");
    expect(state?.sources.join(" ")).toContain("Prisma");
    expect(state?.sources.join(" ")).toContain("SQLAlchemy");
    expect(state?.sources.join(" ")).toContain(".sql");
    expect(state?.sources.join(" ")).toContain("嵌入式 SQL");
    expect(state?.hints).toEqual([EMPTY_GRAPH_HINT]);
  });

  it("有表但被筛选排除：另一套文案，且不再列数据源", () => {
    const state = dataEmptyState(
      { hints: [HIDDEN_TABLES_HINT], total_count: 0, tables: [] },
      { ...recipe, dataScope: "crates/a", dataSharedWritesOnly: true },
    );
    expect(state?.kind).toBe("filtered");
    expect(state?.title).toBe("当前筛选条件下没有匹配的数据表");
    expect(state?.title).not.toContain("未扫描到数据库");
    expect(state?.detail).toContain("crates/a");
    expect(state?.detail).toContain("仅多域共写");
    expect(state?.sources).toEqual([]);
    expect(state?.hints).toEqual([HIDDEN_TABLES_HINT]);
  });

  it("焦点表不存在时显示核心 hints（含候选），不擅自换表", () => {
    const hints = [
      "焦点表 table:ghosts 不在索引里;当前图共有 3 张表。",
      "可选表: table:orders, table:users",
    ];
    const state = dataEmptyState(
      { hints, total_count: 0, tables: [] },
      { ...recipe, dataFocusTable: "table:ghosts" },
    );
    expect(state?.kind).toBe("focus_missing");
    expect(state?.title).toContain("table:ghosts");
    expect(state?.detail).toContain("绝不会擅自换成另一张表");
    expect(state?.hints).toEqual(hints);
    expect(state?.sources).toEqual([]);
  });

  it("有内容时返回 null；筛选判定只看数据模型自己的字段", () => {
    expect(dataEmptyState(view(), recipe)).toBeNull();
    expect(hasDataFilters(recipe)).toBe(false);
    expect(hasDataFilters({ ...recipe, dataFocusTable: "table:orders" })).toBe(true);
    expect(hasDataFilters({ ...recipe, dataScope: "web" })).toBe(true);
    expect(hasDataFilters({ ...recipe, dataSharedWritesOnly: true })).toBe(true);
    // 空白字符串不算筛选。
    expect(hasDataFilters({ ...recipe, dataScope: "   " })).toBe(false);
  });
});

describe("预算护栏", () => {
  it("软护栏以上给 warn（可仍然渲染），硬护栏以上才拒绝布局，正常规模放行", () => {
    const softOver = Array.from({ length: DATA_MODEL_NODE_BUDGET + 1 }, (_, index) => table({
      id: `table:t${index}`,
      label: `t${index}`,
    }));
    const warned = dataBudgetAssessment(view({ tables: softOver }));
    expect(warned.status).toBe("warn");
    expect(warned.message).toContain(`建议上限 ${DATA_MODEL_NODE_BUDGET}`);
    expect(warned.message).toContain("仍以当前规模渲染");

    // 读写合一的同一函数只算一张参与方卡：计数必须与布局/画布去重同口径。
    const sameFunction = [party({ side: "reader" }), party({ side: "writer" })];
    // 1 表 + 1 张合并卡 + 0 模块容器 + 1 表列容器。
    expect(dataActiveNodeCount(view({ tables: [table()], parties: sameFunction }))).toBe(3);

    const hardOver = Array.from({ length: HARD_NODE_BUDGET + 1 }, (_, index) => table({
      id: `table:t${index}`,
      label: `t${index}`,
    }));
    const blocked = dataBudgetAssessment(view({ tables: hardOver }));
    expect(blocked.status).toBe("block");
    expect(blocked.message).toContain(`硬护栏 ${HARD_NODE_BUDGET}`);

    // 边只有软护栏：core 侧已在 MAX_DATA_EDGES(=4,000) 封顶，这里超 2,000 只提示不拦停。
    const edges = Array.from({ length: DATA_MODEL_EDGE_BUDGET + 1 }, (_, index) => edge({
      src: `crates/x::f${index}`,
    }));
    const edgeWarn = dataBudgetAssessment(view({ edges }));
    expect(edgeWarn.status).toBe("warn");
    expect(edgeWarn.message).toContain("表关系边");

    // 节点与边同时超软护栏：两条提示都保留，收窄建议不重复。
    const both = dataBudgetAssessment(view({ tables: softOver, edges }));
    expect(both.status).toBe("warn");
    expect(both.message).toContain("活跃节点");
    expect(both.message).toContain("表关系边");
    expect(both.message?.match(/可仍以当前规模渲染/g)).toHaveLength(1);

    expect(dataBudgetAssessment(view()).status).toBe("allow");
    // ERD 只有表节点；所有权还要算表列容器、参与方与模块容器。
    expect(dataActiveNodeCount(view({ mode: "erd", tables: [table()], parties: [writer] }))).toBe(1);
    expect(dataActiveNodeCount(view({
      mode: "ownership",
      tables: [table(), parentTable],
      parties: [reader, writer],
      containers: [
        {
          id: "container:crates/orders",
          label: "orders",
          path: "crates/orders",
          table_count: 1,
          read_table_count: 0,
          write_table_count: 1,
          shared_write_count: 0,
          party_count: 1,
        },
      ],
    }))).toBe(6);
  });
});