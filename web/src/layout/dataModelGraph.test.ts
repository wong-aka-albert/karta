import { describe, expect, it } from "vitest";
import ELK from "elkjs/lib/elk.bundled.js";
import type {
  DataContainer,
  DataModelEdge,
  DataModelView,
  DataPartyNode,
  DataTableNode,
} from "../api/types";
import {
  DATA_TABLE_COLUMN_ID,
  dataContainerKey,
  dataPartyKey,
} from "../shared/dataModelShared";
import {
  DATA_MODEL_LAYOUT_OPTIONS,
  dataModelLayoutGraph,
  erdLayoutGraph,
  ownershipLayoutGraph,
} from "./dataModelGraph";
import { extractElkLayout } from "./routes";

function table(overrides: Partial<DataTableNode> = {}): DataTableNode {
  return {
    id: "table:orders",
    label: "orders",
    ownership_status: "shared_write",
    file: "db/migrations/001_init.sql",
    line: 12,
    signature: "id: bigint PK, user_id: bigint FK",
    columns_summary: "id: bigint PK, user_id: bigint FK",
    is_implicit: false,
    is_shared_write: true,
    read_count: 1,
    write_count: 2,
    writer_groups: ["crates/orders", "crates/billing"],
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

function party(side: DataPartyNode["side"], overrides: Partial<DataPartyNode> = {}): DataPartyNode {
  const group = side === "reader" ? "crates/reports" : "crates/orders";
  return {
    side,
    container_id: `container:${group}`,
    id: `${group}/src/lib.rs::touch_orders`,
    label: "touch_orders",
    kind: "function",
    file: `${group}/src/lib.rs`,
    line: 40,
    site_line: 57,
    ...overrides,
  };
}

function container(path: string, overrides: Partial<DataContainer> = {}): DataContainer {
  return {
    id: `container:${path}`,
    label: path.split("/").at(-1) ?? path,
    path,
    table_count: 1,
    read_table_count: 0,
    write_table_count: 1,
    shared_write_count: 1,
    party_count: 1,
    ...overrides,
  };
}

const writer = party("writer");
const reader = party("reader");
const users = table({
  id: "table:users",
  label: "users",
  ownership_status: "single_owner",
  is_shared_write: false,
  read_count: 0,
  write_count: 1,
  writer_groups: ["crates/users"],
  reader_groups: [],
  foreign_key_out_count: 0,
  foreign_key_in_count: 1,
});
/** 只有 DDL、没有任何读写方的表:必须留在数据表列里，不能被甩到左侧容器栏。 */
const auditLog = table({
  id: "table:audit_log",
  label: "audit_log",
  ownership_status: "read_only",
  is_shared_write: false,
  read_count: 0,
  write_count: 0,
  writer_groups: [],
  reader_groups: [],
  foreign_key_out_count: 0,
  foreign_key_in_count: 0,
  degree: 0,
});

const readEdge: DataModelEdge = {
  src: reader.id,
  dst: "table:orders",
  relation: "reads_table",
  confidence: "EXTRACTED",
  file: reader.file,
  line: reader.site_line,
};
const writeEdge: DataModelEdge = {
  src: writer.id,
  dst: "table:orders",
  relation: "writes_table",
  confidence: "EXTRACTED",
  file: writer.file,
  line: writer.site_line,
};
const foreignKey: DataModelEdge = {
  src: "table:orders",
  dst: "table:users",
  relation: "foreign_key",
  confidence: "EXTRACTED",
  file: "db/migrations/001_init.sql",
  line: 14,
};

function sampleView(overrides: Partial<DataModelView> = {}): DataModelView {
  return {
    mode: "ownership",
    erd_hops: 1,
    summary: {
      total_tables: 3,
      shared_write_count: 1,
      implicit_count: 0,
      single_owner_count: 1,
      read_only_count: 1,
      foreign_key_count: 1,
    },
    containers: [container("crates/billing"), container("crates/orders"), container("crates/reports")],
    tables: [table(), users, auditLog],
    parties: [reader, writer],
    edges: [readEdge, writeEdge, foreignKey],
    truncated: false,
    total_count: 3,
    hints: [],
    ...overrides,
  };
}

describe("数据模型 ELK 布局输入", () => {
  it("所有权模式：左业务模块容器（含读写方）、右数据表列，边挂在 root", () => {
    const graph = ownershipLayoutGraph(sampleView());
    expect(graph.children?.map((node) => node.id)).toEqual([
      dataContainerKey("container:crates/billing"),
      dataContainerKey("container:crates/orders"),
      dataContainerKey("container:crates/reports"),
      DATA_TABLE_COLUMN_ID,
    ]);
    // 参与方只挂在自己的模块容器里；数据表列装全部表（含没有任何边的 DDL 表）。
    expect(graph.children?.[1]?.children?.map((node) => node.id)).toEqual([dataPartyKey(writer)]);
    expect(graph.children?.[2]?.children?.map((node) => node.id)).toEqual([dataPartyKey(reader)]);
    expect(graph.children?.[3]?.children?.map((node) => node.id)).toEqual([
      "table:orders",
      "table:users",
      "table:audit_log",
    ]);
    expect(graph.edges?.map((edge) => [edge.id, edge.sources, edge.targets])).toEqual([
      ["e0", [dataPartyKey(reader)], ["table:orders"]],
      ["e1", [dataPartyKey(writer)], ["table:orders"]],
      ["e2", ["table:orders"], ["table:users"]],
    ]);
  });

  it("ERD 模式：只有表与外键，不出现模块容器或读写参与方", () => {
    const graph = erdLayoutGraph(sampleView({ mode: "erd", parties: [] }));
    expect(graph.children?.map((node) => node.id)).toEqual([
      "table:orders",
      "table:users",
      "table:audit_log",
    ]);
    expect(graph.edges?.map((edge) => [edge.sources, edge.targets])).toEqual([
      [["table:orders"], ["table:users"]],
    ]);
    // 读写边即使传进 ERD 也不会被画出来。
    const withReadWrite = erdLayoutGraph(sampleView({ mode: "erd" }));
    expect(withReadWrite.edges?.map((edge) => edge.id)).toEqual(["e2"]);
  });

  it("dataModelLayoutGraph 按 mode 分流，两种模式不会共用同一份坐标输入", () => {
    const ownership = dataModelLayoutGraph(sampleView());
    const erd = dataModelLayoutGraph(sampleView({ mode: "erd" }));
    expect(ownership.children?.some((node) => node.id === DATA_TABLE_COLUMN_ID)).toBe(true);
    expect(erd.children?.some((node) => node.id === DATA_TABLE_COLUMN_ID)).toBe(false);
    expect(erd.children).toHaveLength(3);
  });

  it("端点缺失的边不进入布局（不产生悬空线）", () => {
    const graph = ownershipLayoutGraph(sampleView({
      parties: [writer],
      edges: [readEdge, writeEdge, foreignKey],
    }));
    expect(graph.edges?.map((edge) => edge.id)).toEqual(["e1", "e2"]);
  });
});

describe("数据模型真实 ELK 布局", () => {
  it("所有权：容器在左、数据表列在右，读写方落在容器内部", async () => {
    const view = sampleView();
    const laidOut = await new ELK().layout(
      ownershipLayoutGraph(view),
      { layoutOptions: DATA_MODEL_LAYOUT_OPTIONS },
    );
    const extracted = extractElkLayout(laidOut);

    const ordersContainer = extracted.positions[dataContainerKey("container:crates/orders")];
    const reportsContainer = extracted.positions[dataContainerKey("container:crates/reports")];
    const column = extracted.positions[DATA_TABLE_COLUMN_ID];
    expect(ordersContainer).toBeDefined();
    expect(reportsContainer).toBeDefined();
    expect(column).toBeDefined();

    // 分层方向 RIGHT：所有模块容器都排在数据表列左侧。
    for (const side of [ordersContainer!, reportsContainer!]) {
      expect(side.x + side.width).toBeLessThanOrEqual(column!.x + 0.5);
    }

    // 参与方与表都带父容器，sections 已按容器原点转成绝对坐标。
    const writerPosition = extracted.positions[dataPartyKey(writer)];
    const readerPosition = extracted.positions[dataPartyKey(reader)];
    expect(writerPosition).toMatchObject({ parent: dataContainerKey("container:crates/orders") });
    expect(readerPosition).toMatchObject({ parent: dataContainerKey("container:crates/reports") });
    for (const table of view.tables) {
      expect(extracted.positions[table.id]).toMatchObject({ parent: DATA_TABLE_COLUMN_ID });
      const position = extracted.positions[table.id]!;
      expect(position.x).toBeGreaterThanOrEqual(0);
      expect(position.x + position.width).toBeLessThanOrEqual(column!.width + 0.5);
    }

    const writeRoute = extracted.edges.e1;
    const readRoute = extracted.edges.e0;
    const fkRoute = extracted.edges.e2;
    expect(writeRoute?.points.length).toBeGreaterThanOrEqual(2);
    expect(readRoute?.points.length).toBeGreaterThanOrEqual(2);
    expect(fkRoute?.points.length).toBeGreaterThanOrEqual(2);

    // 写边起点在写方容器内、终点落在数据表列的绝对范围内。
    const writeStart = writeRoute!.points[0]!;
    const writeEnd = writeRoute!.points.at(-1)!;
    expect(writeStart.x).toBeGreaterThanOrEqual(ordersContainer!.x + writerPosition!.x);
    const ordersPosition = extracted.positions["table:orders"]!;
    expect(writeEnd.x).toBeGreaterThanOrEqual(column!.x + ordersPosition.x);
  });

  it("ERD：焦点切片内的表都有坐标，外键边有真实路由点", async () => {
    const view = sampleView({ mode: "erd", parties: [] });
    const laidOut = await new ELK().layout(
      erdLayoutGraph(view),
      { layoutOptions: DATA_MODEL_LAYOUT_OPTIONS },
    );
    const extracted = extractElkLayout(laidOut);
    for (const table of view.tables) {
      expect(extracted.positions[table.id]).toBeDefined();
    }
    const route = extracted.edges.e2;
    expect(route?.points.length).toBeGreaterThanOrEqual(2);
    // 外键方向永远是子表 → 父表：起点在 orders 一侧（LEFT 分层的第一列）。
    const start = route!.points[0]!;
    const end = route!.points.at(-1)!;
    expect(start.x).toBeLessThanOrEqual(end.x);
  });
});