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
  dataModelLayoutOptions,
  erdLayoutGraph,
  ownershipLayoutGraph,
} from "./dataModelGraph";
import { extractElkLayout } from "./routes";
import type { LayoutPosition } from "./types";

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

interface TestRect { x: number; y: number; width: number; height: number }

function absoluteRect(positions: Record<string, LayoutPosition>, id: string): TestRect {
  const position = positions[id];
  if (!position) throw new Error(`缺少布局节点 ${id}`);
  let x = position.x;
  let y = position.y;
  let parent = position.parent;
  while (parent) {
    const owner = positions[parent];
    if (!owner) throw new Error(`缺少父容器 ${parent}`);
    x += owner.x;
    y += owner.y;
    parent = owner.parent;
  }
  return { x, y, width: position.width, height: position.height };
}

function pointDistanceToRect(point: { x: number; y: number }, rect: TestRect): number {
  const dx = Math.max(rect.x - point.x, 0, point.x - (rect.x + rect.width));
  const dy = Math.max(rect.y - point.y, 0, point.y - (rect.y + rect.height));
  return Math.hypot(dx, dy);
}

function expectLeavesInsideAndDisjoint(rects: TestRect[], parentPairs: Array<[TestRect, TestRect]> = []): void {
  for (const [child, parent] of parentPairs) {
    expect(child.x).toBeGreaterThanOrEqual(parent.x - 0.5);
    expect(child.y).toBeGreaterThanOrEqual(parent.y - 0.5);
    expect(child.x + child.width).toBeLessThanOrEqual(parent.x + parent.width + 0.5);
    expect(child.y + child.height).toBeLessThanOrEqual(parent.y + parent.height + 0.5);
  }
  for (let i = 0; i < rects.length; i += 1) {
    for (let j = i + 1; j < rects.length; j += 1) {
      const a = rects[i]!;
      const b = rects[j]!;
      const overlapX = Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x);
      const overlapY = Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y);
      expect(overlapX > 0.5 && overlapY > 0.5, `叶卡重叠: ${JSON.stringify([a, b])}`).toBe(false);
    }
  }
}

describe("数据模型方向布局（真实 ELK + 绝对坐标路由）", () => {
  it("dataModelLayoutOptions 设方向且不改默认 RIGHT 常量", () => {
    const original = { ...DATA_MODEL_LAYOUT_OPTIONS };
    const down = dataModelLayoutOptions("DOWN");
    const right = dataModelLayoutOptions("RIGHT");
    expect(down["elk.direction"]).toBe("DOWN");
    expect(right["elk.direction"]).toBe("RIGHT");
    expect(down).not.toBe(DATA_MODEL_LAYOUT_OPTIONS);
    down["elk.spacing.nodeNode"] = "999";
    expect(DATA_MODEL_LAYOUT_OPTIONS).toEqual(original);
    expect(DATA_MODEL_LAYOUT_OPTIONS["elk.direction"]).toBe("RIGHT");
  });

  for (const direction of ["RIGHT", "DOWN"] as const) {
    it(`ownership ${direction}：业务模块段完整在数据表段${direction === "RIGHT" ? "左" : "上"}侧，卡不重叠、路由端点贴边框`, async () => {
      const isolatedParty = party("writer", {
        id: "crates/billing/src/lib.rs::orphan_writer",
        container_id: "container:crates/billing",
      });
      const view = sampleView({ parties: [reader, writer, isolatedParty] });
      const graph = ownershipLayoutGraph(view);
      expect(graph.children?.map((child) => child.id)).toHaveLength(4);
      expect(graph.edges).toHaveLength(3);
      const laidOut = await new ELK().layout(graph, { layoutOptions: dataModelLayoutOptions(direction) });
      const { positions, edges } = extractElkLayout(laidOut);
      const column = absoluteRect(positions, DATA_TABLE_COLUMN_ID);
      const modules = view.containers.map((item) => absoluteRect(positions, dataContainerKey(item.id)));
      for (const module of modules) {
        if (direction === "RIGHT") expect(module.x + module.width).toBeLessThanOrEqual(column.x + 0.5);
        else expect(module.y + module.height).toBeLessThanOrEqual(column.y + 0.5);
      }

      const partyIds = [...new Set(view.parties.map((item) => dataPartyKey(item)))];
      const tableIds = view.tables.map((item) => item.id);
      const leafRects = [...partyIds, ...tableIds].map((id) => absoluteRect(positions, id));
      const pairs: Array<[TestRect, TestRect]> = [];
      for (const item of view.parties) {
        const child = absoluteRect(positions, dataPartyKey(item));
        const parent = absoluteRect(positions, dataContainerKey(item.container_id));
        pairs.push([child, parent]);
      }
      for (const item of view.tables) {
        pairs.push([absoluteRect(positions, item.id), column]);
      }
      expectLeavesInsideAndDisjoint(leafRects, pairs);

      const modelEdges = graph.edges ?? [];
      expect(Object.keys(edges).sort()).toEqual(modelEdges.map((edge) => edge.id).sort());
      for (const edge of modelEdges) {
        const route = edges[edge.id]!;
        const source = edge.sources?.[0] ?? "";
        const target = edge.targets?.[0] ?? "";
        expect(route.points.length).toBeGreaterThanOrEqual(2);
        expect(pointDistanceToRect(route.points[0]!, absoluteRect(positions, source))).toBeLessThan(1);
        expect(pointDistanceToRect(route.points.at(-1)!, absoluteRect(positions, target))).toBeLessThan(1);
        // 正向首段沿当前分层主轴推进，与 Handle 的 source 方位一致。
        const next = route.points[1]!;
        if (direction === "RIGHT") expect(next.x).toBeGreaterThanOrEqual(route.points[0]!.x - 0.5);
        else expect(next.y).toBeGreaterThanOrEqual(route.points[0]!.y - 0.5);
      }
    });

    it(`ERD ${direction}：外键沿主轴分层且 sections 与节点绝对坐标一致`, async () => {
      const view = sampleView({ mode: "erd" });
      const graph = erdLayoutGraph(view);
      const laidOut = await new ELK().layout(graph, { layoutOptions: dataModelLayoutOptions(direction) });
      const { positions, edges } = extractElkLayout(laidOut);
      expectLeavesInsideAndDisjoint(view.tables.map((item) => absoluteRect(positions, item.id)));
      const fk = graph.edges?.[0];
      expect(fk?.id).toBe("e2");
      const route = edges[fk!.id]!;
      const source = absoluteRect(positions, fk!.sources![0]!);
      const target = absoluteRect(positions, fk!.targets![0]!);
      expect(pointDistanceToRect(route.points[0]!, source)).toBeLessThan(1);
      expect(pointDistanceToRect(route.points.at(-1)!, target)).toBeLessThan(1);
      const start = route.points[0]!;
      const end = route.points.at(-1)!;
      if (direction === "RIGHT") {
        expect(start.x).toBeCloseTo(source.x + source.width, 0);
        expect(end.x).toBeCloseTo(target.x, 0);
        expect(start.x).toBeLessThan(end.x);
      } else {
        expect(start.y).toBeCloseTo(source.y + source.height, 0);
        expect(end.y).toBeCloseTo(target.y, 0);
        expect(start.y).toBeLessThan(end.y);
      }
    });
  }
});