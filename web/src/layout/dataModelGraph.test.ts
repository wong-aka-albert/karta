import { describe, expect, it } from "vitest";
import ELK from "elkjs/lib/elk.bundled.js";
import type { DataModelView } from "../api/types";
import {
  L1_TABLE_HEIGHT,
  L1_TABLE_WIDTH,
  L3_DOMAIN_MIN_GAP,
  L3_DOMAIN_PAD_BOTTOM,
  L3_DOMAIN_PAD_TOP,
  L3_DOMAIN_PAD_X,
  L3_NEIGHBOR_MAX_COLUMNS,
  L3_PARTY_HEIGHT,
  L3_PARTY_WIDTH,
  L3_TABLE_HEADER,
  L3_TABLE_WIDTH,
  buildL3LayoutPlan,
  l3LayoutOptions,
  l3RowCenterY,
  l3TablePresentation,
  overviewCoopFallback,
  overviewLayoutOptions,
  overviewRelationEntries,
  overviewRelationsLayoutGraph,
} from "./dataModelGraph";
import { extractElkLayout } from "./routes";
import { richDataModelFixture } from "../state/dataModelFixture";
import { relatedDataSlice, tableColumns } from "../shared/dataModelShared";

describe("L1 表关系图：唯一纯表骨架", () => {
  it("只放表节点；默认仅显式 FK/JOIN 实线，不再手动叠加业务协同", () => {
    const explicit = overviewRelationsLayoutGraph(richDataModelFixture);
    expect(explicit.children?.every((node) => node.id.startsWith("table:"))).toBe(true);
    expect(explicit.children).toHaveLength(5);
    expect(explicit.children!.every((node) => node.width === L1_TABLE_WIDTH && node.height === L1_TABLE_HEIGHT)).toBe(true);
    const relations = (explicit.edges ?? []).map((edge) => edge.id);
    expect(relations).toHaveLength(4); // 3 FK + 1 SQL JOIN
    // 严禁把读写函数混入 L1 骨架；也不默认堆放业务协同虚线。
    expect((explicit.edges ?? []).every((edge) => !String(edge.sources?.[0]).includes("::") && !String(edge.targets?.[0]).includes("::"))).toBe(true);
    const options = overviewLayoutOptions("DOWN");
    expect(options["elk.direction"]).toBe("DOWN");
    expect(options["elk.partitioning.activate"]).toBeUndefined();
  });

  it("0 显式关系仓库自动以业务协同虚线兜底，但受只看精确连线约束", () => {
    const noExplicit: DataModelView = {
      ...richDataModelFixture,
      summary: { ...richDataModelFixture.summary, foreign_key_count: 0, sql_join_count: 0 },
      edges: richDataModelFixture.edges.filter((edge) => edge.relation !== "foreign_key" && edge.relation !== "sql_join"),
    };
    const fallback = overviewRelationsLayoutGraph(noExplicit, "RIGHT");
    expect(fallback.edges).toHaveLength(2);
    expect(overviewCoopFallback(noExplicit)).toBe(true);
    expect(overviewCoopFallback(noExplicit, true)).toBe(false);
    const exact = overviewRelationsLayoutGraph(noExplicit, "RIGHT", true);
    expect(exact.edges ?? []).toHaveLength(0);
    // 有显式关系的仓库不自动叠加协同。
    expect(overviewCoopFallback(richDataModelFixture)).toBe(false);
    expect(overviewRelationEntries(richDataModelFixture).map((item) => item.edge.relation)).toEqual([
      "foreign_key", "foreign_key", "foreign_key", "sql_join",
    ]);
  });

  it("真实 ELK 可完成纯表布局并给出每条边的正交路由", async () => {
    const graph = overviewRelationsLayoutGraph(richDataModelFixture);
    const elk = new ELK();
    const laidOut = await elk.layout(graph, { layoutOptions: overviewLayoutOptions("RIGHT") });
    const { positions, edges } = extractElkLayout(laidOut);
    for (const table of richDataModelFixture.tables) expect(positions[table.id]).toBeDefined();
    expect(Object.keys(edges)).toHaveLength(graph.edges?.length ?? 0);
  });
});

describe("L3 三列、行级端口与紧凑列", () => {
  it("焦点展示全部列；邻表最多 6 列且优先保留 PK 与活跃 FK/JOIN 列", () => {
    const wide = {
      ...richDataModelFixture.tables[4]!,
      columns: [
        { name: "c1", ty: "int", primary_key: false, foreign_key: false },
        { name: "c2", ty: "int", primary_key: false, foreign_key: false },
        { name: "c3", ty: "int", primary_key: false, foreign_key: false },
        { name: "id", ty: "bigint", primary_key: true, foreign_key: false },
        { name: "c5", ty: "int", primary_key: false, foreign_key: false },
        { name: "c6", ty: "int", primary_key: false, foreign_key: false },
        { name: "c7", ty: "int", primary_key: false, foreign_key: false },
        { name: "order_id", ty: "bigint", primary_key: false, foreign_key: true },
        { name: "c9", ty: "int", primary_key: false, foreign_key: false },
      ],
      column_count: 9,
    };
    const focus = l3TablePresentation(wide, true, new Set(["order_id"]));
    expect(focus.columns).toHaveLength(9);
    expect(focus.hiddenCount).toBe(0);
    const neighbor = l3TablePresentation(wide, false, new Set(["order_id"]));
    expect(neighbor.columns).toHaveLength(L3_NEIGHBOR_MAX_COLUMNS);
    expect(neighbor.columns.map((column) => column.name)).toContain("id");
    expect(neighbor.columns.map((column) => column.name)).toContain("order_id");
    expect(neighbor.hiddenCount).toBe(3);
    expect(neighbor.columns.map((column) => column.name)).toEqual(["c1", "c2", "c3", "id", "c5", "order_id"]);
    expect(l3RowCenterY(neighbor.columns, "id")).toBe(L3_TABLE_HEADER + 3 * 24 + 12);
    expect(l3RowCenterY(neighbor.columns, "missing")).toBeNull();
  });

  it("L3 规划：左域容器分组读写方、中焦点、右关联；只有 AST 列绑定的 FK/JOIN 启用 FIXED_POS", () => {
    const slice = relatedDataSlice(richDataModelFixture, "table:orders", 1);
    const plan = buildL3LayoutPlan(richDataModelFixture, slice, "RIGHT");
    const ids = plan.graph.children!.map((node) => node.id);
    expect(ids.some((id) => id.startsWith("party:"))).toBe(true);
    expect(plan.domains.map((domain) => domain.id)).toEqual(["domain:container:billing", "domain:container:checkout"]);
    expect(plan.graph.children!.some((node) => node.children?.length)).toBe(false);
    expect(ids).toContain("table:orders");
    expect(ids).toContain("table:users");
    expect(ids).toContain("coop:0");
    expect(plan.links.filter((link) => link.readWrite).length).toBeGreaterThan(0);
    expect(plan.links.find((link) => link.readWrite?.label === "写")?.readWrite?.partyLabel).toBe("createOrder");

    const focusNode = plan.graph.children!.find((node) => node.id === "table:orders")!;
    expect(focusNode.layoutOptions?.["elk.portConstraints"]).toBe("FIXED_POS");
    expect(focusNode.layoutOptions?.["elk.partitioning.partition"]).toBe("1");
    expect(focusNode.ports?.length).toBeGreaterThan(0);
    const ports = plan.portsByTable.get("table:orders")!;
    const fkOrdersUsers = plan.links.find((link) => link.edge?.relation === "foreign_key" && link.edge.src === "table:orders")!;
    expect(fkOrdersUsers.sourceHandle).toBeTruthy();
    const sourcePort = ports.find((port) => port.id === fkOrdersUsers.sourceHandle)!;
    expect(sourcePort.side).toBe("right");
    expect(sourcePort.offset).toBe(l3RowCenterY(tableColumns(richDataModelFixture.tables[0]!), "customer_id"));
    const usersNode = plan.graph.children!.find((node) => node.id === "table:users")!;
    expect(usersNode.ports?.some((port) => port.id === fkOrdersUsers.targetHandle && port.layoutOptions?.["elk.port.side"] === "WEST")).toBe(true);

    // 缺少列元数据/列绑定：诚实降级默认句柄，不伪造 port，也不设置 FIXED_POS。
    const degraded = {
      ...richDataModelFixture,
      tables: richDataModelFixture.tables.map((table) => {
        if (table.id !== "table:users") return table;
        const { columns: _columns, columns_summary: _summary, ...rest } = table;
        return { ...rest, column_count: 0 };
      }),
      edges: richDataModelFixture.edges.map((edge) => {
        if (edge.relation !== "foreign_key" || edge.dst !== "table:users") return edge;
        const { target_column: _target, ...rest } = edge;
        return rest;
      }),
    };
    const degradedPlan = buildL3LayoutPlan(
      degraded,
      relatedDataSlice(degraded, "table:orders", 1),
      "RIGHT",
    );
    const implicitNode = degradedPlan.graph.children!.find((node) => node.id === "table:users")!;
    expect(implicitNode.ports).toBeUndefined();
    expect(implicitNode.layoutOptions?.["elk.portConstraints"]).toBeUndefined();
    expect(degradedPlan.portsByTable.get("table:users")).toBeUndefined();

    // 协同边不进行级端口；它挂在焦点 → 协同卡片上。
    const coopLink = plan.links.find((link) => link.coop)!;
    expect(coopLink.source).toBe("table:orders");
    expect(coopLink.target).toMatch(/^coop:/);
    expect(coopLink.sourceHandle).toBeUndefined();
    expect(coopLink.targetHandle).toBeUndefined();
    expect(plan.coopCards.get(coopLink.target)?.edge.relation).toBe("co_transaction");
  });

  it("方向切换：LR 用左右端口，TB 合法回退上下端口", () => {
    const slice = relatedDataSlice(richDataModelFixture, "table:orders", 1);
    const lr = buildL3LayoutPlan(richDataModelFixture, slice, "RIGHT");
    const tb = buildL3LayoutPlan(richDataModelFixture, slice, "DOWN");
    const lrSides = new Set([...lr.portsByTable.values()].flat().map((port) => port.side));
    const tbSides = new Set([...tb.portsByTable.values()].flat().map((port) => port.side));
    expect([...lrSides].every((side) => side === "left" || side === "right")).toBe(true);
    expect([...tbSides].every((side) => side === "top" || side === "bottom")).toBe(true);
    expect(l3LayoutOptions("DOWN")["elk.direction"]).toBe("DOWN");
    expect(l3LayoutOptions("RIGHT")["elk.partitioning.activate"]).toBe("true");
  });

  it("真实 ELK FIXED_POS 布局：域容器→焦点→关联列有序，显式边路由从行端口出发", async () => {
    const slice = relatedDataSlice(richDataModelFixture, "table:orders", 1);
    const plan = buildL3LayoutPlan(richDataModelFixture, slice, "RIGHT");
    const elk = new ELK();
    const laidOut = await elk.layout(plan.graph, { layoutOptions: l3LayoutOptions("RIGHT") });
    const { positions, edges } = extractElkLayout(laidOut);
    const party = positions[plan.domains[0]!.partyIds[0]!]!;
    const focus = positions["table:orders"]!;
    const users = positions["table:users"]!;
    expect(party.x).toBeLessThan(focus.x);
    expect(focus.x).toBeLessThan(users.x);
    expect(positions["table:orders"]!.width).toBe(L3_TABLE_WIDTH);
    expect(edges[plan.links.find((link) => link.readWrite)!.id]?.points.length).toBeGreaterThanOrEqual(2);
    const fk = plan.links.find((link) => link.edge?.relation === "foreign_key" && link.edge.src === "table:orders")!;
    const route = edges[fk.id];
    expect(route?.points.length).toBeGreaterThanOrEqual(2);
    // 起点应落在焦点卡片行端口坐标附近（ELK route 起点位于卡片边界端口）。
    const expectedY = focus.y + l3RowCenterY(tableColumns(richDataModelFixture.tables[0]!), "customer_id")!;
    expect(Math.abs((route!.points[0]?.y ?? -999) - expectedY)).toBeLessThan(2);

    // 前端合成的业务域容器必须零重叠且相邻间距 ≥ 12px：用与 DataModelView 相同的包围盒公式核对。
    const domainBoxes = plan.domains.map((domain) => {
      const members = domain.partyIds.map((partyId) => positions[partyId]!);
      return {
        left: Math.min(...members.map((member) => member.x)) - L3_DOMAIN_PAD_X,
        right: Math.max(...members.map((member) => member.x + (member.width ?? L3_PARTY_WIDTH))) + L3_DOMAIN_PAD_X,
        top: Math.min(...members.map((member) => member.y)) - L3_DOMAIN_PAD_TOP,
        bottom: Math.max(...members.map((member) => member.y + (member.height ?? L3_PARTY_HEIGHT))) + L3_DOMAIN_PAD_BOTTOM,
      };
    }).sort((left, right) => left.top - right.top);
    expect(domainBoxes).toHaveLength(2);
    for (let index = 1; index < domainBoxes.length; index += 1) {
      const gap = domainBoxes[index]!.top - domainBoxes[index - 1]!.bottom;
      expect(gap).toBeGreaterThanOrEqual(L3_DOMAIN_MIN_GAP);
    }
  });
});

describe("L3 小图预算", () => {
  it("切片只含焦点与可达表，不夹带未关联表", () => {
    const view: DataModelView = {
      ...richDataModelFixture,
      tables: [...richDataModelFixture.tables, {
        ...richDataModelFixture.tables[1]!,
        id: "table:isolated",
        label: "isolated",
      }],
    };
    const slice = relatedDataSlice(view, "table:orders", 1);
    expect(slice.tables.some((table) => table.id === "table:isolated")).toBe(false);
  });
});
