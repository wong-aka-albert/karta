/**
 * 数据模型 v2 的 ELK 布局输入与行级端口几何。
 *
 * - L1 数据全景唯一形态「纯表关系骨架图」：只放表节点与显式 FK/JOIN 实线；仓库 0 显式关系时
 *   自动以业务协同虚线兜底（受 `extracted_only` 约束）；严禁混入读写函数卡或大容器。
 * - L3 固定 1 跳单表解剖图：左「业务域容器 + 合并读写方」→ 中焦点表 → 右显式关联 / 业务协同卡片。
 *   FK/JOIN 有真实源/目标列时启用 ELK `FIXED_POS` 行级端口；缺列元数据或隐式表降级默认句柄。
 */

import type { ElkNode, ElkPort } from "elkjs/lib/elk-api";
import type {
  DataColumn,
  DataEdgeEvidence,
  DataModelEdge,
  DataModelView,
  DataPartySide,
  DataTableNode,
} from "../api/types";
import {
  columnCount,
  dataContainerKey,
  dataEdgeLabel,
  dataPartyKey,
  isCoopRelation,
  isExplicitRelation,
  mergedTableParties,
  relatedDataSlice,
  tableColumns,
  type DataRelatedSlice,
} from "../shared/dataModelShared";
import { BUSINESS_LAYOUT_OPTIONS } from "./businessGraph";
import type { GraphDirection } from "../shared/graphDirection";

/* ------------------------------- 几何常量 -------------------------------- */

export const L3_TABLE_WIDTH = 300;
export const L3_TABLE_HEADER = 58;
export const L3_ROW_HEIGHT = 24;
export const L3_TABLE_BOTTOM = 8;
export const L3_NEIGHBOR_MAX_COLUMNS = 6;
export const L3_PARTY_WIDTH = 224;
export const L3_PARTY_HEIGHT = 72;
export const L3_COOP_WIDTH = 256;
export const L3_COOP_HEIGHT = 86;
/** 前端合成业务域容器的内边距（与下方 ELK padding 字面量保持一致）。 */
export const L3_DOMAIN_PAD_TOP = 36;
export const L3_DOMAIN_PAD_X = 14;
export const L3_DOMAIN_PAD_BOTTOM = 14;
/** 相邻业务域容器的最小垂直/水平间距。 */
export const L3_DOMAIN_MIN_GAP = 12;
/** ELK 不可见占位节点边长：用于在扁平 partition 0 的相邻域之间额外留白。 */
export const L3_DOMAIN_GAP_SPACER = 16;
export const L3_DOMAIN_PADDING = "[top=36,left=14,bottom=14,right=14]";
export const L1_TABLE_WIDTH = 248;
export const L1_TABLE_HEIGHT = 92;

export type RowPortSide = "left" | "right" | "top" | "bottom";
export type RowPortKind = "source" | "target";

/** 平台 `<RowPortHandles />` 消费的单个行级端口。 */
export interface RowPortHandleSpec {
  id: string;
  type: RowPortKind;
  side: RowPortSide;
  /** left/right 为相对卡片顶部的 y；top/bottom 为相对卡片左侧的 x。 */
  offset: number;
}

export interface L3TablePresentation {
  table: DataTableNode;
  isFocus: boolean;
  /** 画布实际渲染的列（邻表紧凑展示时优先保留 PK 与活跃连线列）。 */
  columns: DataColumn[];
  hiddenCount: number;
  height: number;
}

/** 邻表紧凑列：保留 PK 与活跃 FK/JOIN 列，其余按原顺序补足到 6 列。 */
export function l3TablePresentation(
  table: DataTableNode,
  isFocus: boolean,
  activeColumns: ReadonlySet<string>,
): L3TablePresentation {
  const all = tableColumns(table);
  let displayed = all;
  if (!isFocus && all.length > L3_NEIGHBOR_MAX_COLUMNS) {
    const picked = new Set<number>();
    all.forEach((column, index) => {
      if (column.primary_key || activeColumns.has(column.name.toLowerCase())) picked.add(index);
    });
    for (let index = 0; index < all.length && picked.size < L3_NEIGHBOR_MAX_COLUMNS; index += 1) picked.add(index);
    displayed = [...picked].sort((left, right) => left - right).slice(0, L3_NEIGHBOR_MAX_COLUMNS).map((index) => all[index]!);
  }
  const total = Math.max(columnCount(table), all.length);
  const hiddenCount = Math.max(0, total - displayed.length);
  const rows = Math.max(1, displayed.length);
  return {
    table,
    isFocus,
    columns: displayed,
    hiddenCount,
    height: L3_TABLE_HEADER + rows * L3_ROW_HEIGHT + L3_TABLE_BOTTOM,
  };
}

/** 列在卡片内的中心 y 坐标；列不可见则返回 null（降级默认句柄）。 */
export function l3RowCenterY(columns: readonly DataColumn[], columnName: string): number | null {
  const index = columns.findIndex((column) => column.name.toLowerCase() === columnName.toLowerCase());
  return index < 0 ? null : L3_TABLE_HEADER + index * L3_ROW_HEIGHT + L3_ROW_HEIGHT / 2;
}

function portOffset(columns: readonly DataColumn[], columnName: string, side: RowPortSide): number | null {
  const index = columns.findIndex((column) => column.name.toLowerCase() === columnName.toLowerCase());
  if (index < 0) return null;
  if (side === "left" || side === "right") {
    return L3_TABLE_HEADER + index * L3_ROW_HEIGHT + L3_ROW_HEIGHT / 2;
  }
  return Math.round((L3_TABLE_WIDTH * (index + 1)) / (columns.length + 1));
}

export function rowPortHandleId(tableId: string, kind: RowPortKind, column: string): string {
  return `${tableId}::${kind}::${column.toLowerCase()}`;
}

/* ----------------------------- L3 连接规划 ------------------------------- */

export interface L3ReadWriteMeta {
  sides: DataPartySide[];
  label: string;
  sites: Partial<Record<DataPartySide, { file: string; line: number }>>;
  edge: DataModelEdge;
  partyLabel: string;
  partyKind: string;
}

export interface L3CoopMeta {
  edge: DataModelEdge;
  neighborId: string;
  neighborLabel: string;
  evidence: DataEdgeEvidence[];
  transactionEntry?: string;
}

export interface L3Link {
  id: string;
  source: string;
  target: string;
  relation: DataModelEdge["relation"];
  label: string;
  sourceHandle?: string;
  targetHandle?: string;
  edge?: DataModelEdge;
  readWrite?: L3ReadWriteMeta;
  coop?: L3CoopMeta;
}

/** 左列业务域分组：ELK 中读写方扁平排布，前端按此元数据合成 React Flow 父容器。 */
export interface L3DomainGroup {
  id: string;
  containerId: string;
  partyIds: string[];
}

export interface L3LayoutPlan {
  graph: ElkNode;
  presentations: Map<string, L3TablePresentation>;
  portsByTable: Map<string, RowPortHandleSpec[]>;
  links: L3Link[];
  slice: DataRelatedSlice;
  /** 业务协同卡片节点 ID → 元数据。 */
  coopCards: Map<string, L3CoopMeta>;
  /** 左列业务域容器（按容器 id 排序，成员按模型顺序连续）。 */
  domains: L3DomainGroup[];
}

function portSide(direction: GraphDirection, nodeRank: number, otherRank: number, kind: RowPortKind): RowPortSide {
  if (direction === "RIGHT") {
    if (nodeRank < otherRank) return "right";
    if (nodeRank > otherRank) return "left";
    return kind === "source" ? "right" : "left";
  }
  if (nodeRank < otherRank) return "bottom";
  if (nodeRank > otherRank) return "top";
  return kind === "source" ? "bottom" : "top";
}

function elkPortSide(side: RowPortSide): string {
  switch (side) {
    case "left": return "WEST";
    case "right": return "EAST";
    case "top": return "NORTH";
    case "bottom": return "SOUTH";
  }
}

function elkNodeWithPorts(
  id: string,
  width: number,
  height: number,
  partition: string,
  ports: RowPortHandleSpec[],
): ElkNode {
  const elkPorts: ElkPort[] = ports.map((port) => ({
    id: port.id,
    width: 0,
    height: 0,
    x: port.side === "left" ? 0 : port.side === "right" ? width : port.offset,
    y: port.side === "top" ? 0 : port.side === "bottom" ? height : port.offset,
    layoutOptions: { "elk.port.side": elkPortSide(port.side) },
  }));
  return {
    id,
    width,
    height,
    layoutOptions: {
      "elk.partitioning.partition": partition,
      ...(elkPorts.length > 0 ? { "elk.portConstraints": "FIXED_POS" } : {}),
    },
    ...(elkPorts.length > 0 ? { ports: elkPorts } : {}),
  };
}

/**
 * L3 固定 1 跳三列规划：左列读写方按业务域分组，中列焦点表，右列直接显式关联与业务协同卡片。
 * 行级端口只给两端都有真实列绑定的 FK/JOIN 边启用。
 */
export function buildL3LayoutPlan(
  view: DataModelView,
  slice: DataRelatedSlice,
  direction: GraphDirection,
): L3LayoutPlan {
  const focus = slice.focus;
  const presentations = new Map<string, L3TablePresentation>();
  const portsByTable = new Map<string, RowPortHandleSpec[]>();
  const coopCards = new Map<string, L3CoopMeta>();
  if (!focus) {
    return {
      graph: { id: "root", children: [], edges: [] },
      presentations,
      portsByTable,
      links: [],
      slice,
      coopCards,
      domains: [],
    };
  }
  const rankOf = new Map<string, number>([[focus.id, 1]]);
  for (const item of slice.related) rankOf.set(item.table.id, item.hop + 1);

  const activeColumns = new Map<string, Set<string>>();
  for (const edge of slice.explicitEdges) {
    if (edge.source_column) {
      if (!activeColumns.has(edge.src)) activeColumns.set(edge.src, new Set());
      activeColumns.get(edge.src)!.add(edge.source_column.toLowerCase());
    }
    if (edge.target_column) {
      if (!activeColumns.has(edge.dst)) activeColumns.set(edge.dst, new Set());
      activeColumns.get(edge.dst)!.add(edge.target_column.toLowerCase());
    }
  }
  for (const table of slice.tables) {
    presentations.set(
      table.id,
      l3TablePresentation(table, table.id === focus.id, activeColumns.get(table.id) ?? new Set()),
    );
  }

  const addPort = (tableId: string, spec: RowPortHandleSpec): void => {
    const ports = portsByTable.get(tableId) ?? [];
    if (!ports.some((port) => port.id === spec.id)) ports.push(spec);
    portsByTable.set(tableId, ports);
  };

  // 先为显式边分配行级端口或记录降级。
  const explicitHandles = new Map<string, { sourceHandle?: string; targetHandle?: string }>();
  for (const [index, edge] of slice.explicitEdges.entries()) {
    const src = presentations.get(edge.src);
    const dst = presentations.get(edge.dst);
    const srcColumn = edge.source_column;
    const dstColumn = edge.target_column;
    if (!src || !dst || !srcColumn || !dstColumn) continue;
    const srcRank = rankOf.get(edge.src) ?? 1;
    const dstRank = rankOf.get(edge.dst) ?? 2;
    const srcSide = portSide(direction, srcRank, dstRank, "source");
    const dstSide = portSide(direction, dstRank, srcRank, "target");
    const srcOffset = portOffset(src.columns, srcColumn, srcSide);
    const dstOffset = portOffset(dst.columns, dstColumn, dstSide);
    if (srcOffset === null || dstOffset === null) continue;
    const sourceHandle = rowPortHandleId(edge.src, "source", srcColumn);
    const targetHandle = rowPortHandleId(edge.dst, "target", dstColumn);
    addPort(edge.src, { id: sourceHandle, type: "source", side: srcSide, offset: srcOffset });
    addPort(edge.dst, { id: targetHandle, type: "target", side: dstSide, offset: dstOffset });
    explicitHandles.set(`ex:${index}`, { sourceHandle, targetHandle });
  }

  const links: L3Link[] = [];
  const parties = mergedTableParties(view, focus);
  for (const entry of parties) {
    const sourceNode = dataPartyKey(entry.party);
    const primarySide: DataPartySide = entry.writer ? "writer" : "reader";
    const primary = entry.writer ?? entry.reader;
    if (!primary) continue;
    const sides: DataPartySide[] = [...entry.sides].sort((left, right) => left === "writer" ? -1 : right === "writer" ? 1 : 0);
    const primaryEdge = view.edges.find((edge) => edge.src === primary.party.id && edge.dst === focus.id && edge.relation === (primarySide === "writer" ? "writes_table" : "reads_table"));
    links.push({
      id: `rw:${sourceNode}`,
      source: sourceNode,
      target: focus.id,
      relation: primarySide === "writer" ? "writes_table" : "reads_table",
      label: sides.length === 2 ? "读·写" : primarySide === "writer" ? "写" : "读",
      ...(primaryEdge ? { edge: primaryEdge } : {}),
      readWrite: {
        sides,
        label: sides.length === 2 ? "读·写" : primarySide === "writer" ? "写" : "读",
        sites: {
          ...(entry.reader ? { reader: entry.reader.site } : {}),
          ...(entry.writer ? { writer: entry.writer.site } : {}),
        },
        edge: view.edges.find((edge) => edge.src === primary.party.id && edge.dst === focus.id && edge.relation === (primarySide === "writer" ? "writes_table" : "reads_table")) ?? {
          src: primary.party.id,
          dst: focus.id,
          relation: primarySide === "writer" ? "writes_table" : "reads_table",
          confidence: "INFERRED",
          file: primary.site.file,
          line: primary.site.line,
        },
        partyLabel: primary.party.label,
        partyKind: primary.party.kind,
      },
    });
  }
  slice.explicitEdges.forEach((edge, index) => {
    const id = `ex:${index}`;
    const handles = explicitHandles.get(id);
    links.push({
      id,
      source: edge.src,
      target: edge.dst,
      relation: edge.relation,
      label: dataEdgeLabel(edge),
      ...(handles?.sourceHandle ? { sourceHandle: handles.sourceHandle } : {}),
      ...(handles?.targetHandle ? { targetHandle: handles.targetHandle } : {}),
      edge,
    });
  });
  // 业务协同只挂焦点表：下区每张卡片是一条可回源码的推断关系。
  slice.coopEdges
    .filter((edge) => edge.src === focus.id || edge.dst === focus.id)
    .forEach((edge, index) => {
      const neighborId = edge.src === focus.id ? edge.dst : edge.src;
      const neighbor = slice.tables.find((table) => table.id === neighborId);
      const cardId = `coop:${index}`;
      const meta: L3CoopMeta = {
        edge,
        neighborId,
        neighborLabel: neighbor?.label ?? neighborId.replace(/^table:/, ""),
        evidence: edge.evidence ?? [],
        ...(edge.transaction_entry ? { transactionEntry: edge.transaction_entry } : {}),
      };
      coopCards.set(cardId, meta);
      links.push({
        id: `coop-link:${index}`,
        source: focus.id,
        target: cardId,
        relation: edge.relation,
        label: dataEdgeLabel(edge),
        edge,
        coop: meta,
      });
    });

  // 左列：读写方按业务域连续排在 partition 0；业务域容器由前端按同组节点包围盒合成。
  // 不用 ELK 复合节点：ELK 0.11 在 INCLUDE_CHILDREN + 跨层 FIXED_POS 端口 + partitioning 组合下会崩，
  // 扁平分区 + 前端父容器既保留业务域分组视觉，又让 rw/FK/JOIN 全部有真实正交路由。
  const domainGroups = new Map<string, typeof parties>();
  for (const entry of parties) {
    const bucket = domainGroups.get(entry.containerId) ?? [];
    bucket.push(entry);
    domainGroups.set(entry.containerId, bucket);
  }
  const sortedDomains = [...domainGroups.entries()].sort(([left], [right]) => left.localeCompare(right));
  const domains: L3DomainGroup[] = sortedDomains.map(([containerId, entries]) => ({
    id: dataContainerKey(containerId),
    containerId,
    partyIds: entries.map((entry) => dataPartyKey(entry.party)),
  }));
  // 相邻业务域之间插入不可见占位节点：ELK 节点间距只有 26px，而前端容器还要在上下各包
  // 36px/14px 内边距；占位节点撑开同列成员距离，保证合成后的相邻容器间距 ≥ 12px 零重叠。
  const partyNodes: ElkNode[] = [];
  domains.forEach((domain, domainIndex) => {
    if (domainIndex > 0) {
      partyNodes.push({
        id: `__domain-gap:${domainIndex}`,
        width: L3_DOMAIN_GAP_SPACER,
        height: L3_DOMAIN_GAP_SPACER,
        layoutOptions: { "elk.partitioning.partition": "0" },
      });
    }
    for (const partyId of domain.partyIds) {
      partyNodes.push({
        id: partyId,
        width: L3_PARTY_WIDTH,
        height: L3_PARTY_HEIGHT,
        layoutOptions: { "elk.partitioning.partition": "0" },
      });
    }
  });

  const focusNode = elkNodeWithPorts(
    focus.id,
    L3_TABLE_WIDTH,
    presentations.get(focus.id)!.height,
    "1",
    portsByTable.get(focus.id) ?? [],
  );
  const relatedNodes = slice.related.map((item) => {
    const presentation = presentations.get(item.table.id)!;
    return elkNodeWithPorts(
      item.table.id,
      L3_TABLE_WIDTH,
      presentation.height,
      String(item.hop + 1),
      portsByTable.get(item.table.id) ?? [],
    );
  });
  const coopNodes: ElkNode[] = [...coopCards.entries()].map(([id]) => ({
    id,
    width: L3_COOP_WIDTH,
    height: L3_COOP_HEIGHT,
    layoutOptions: { "elk.partitioning.partition": "2" },
  }));

  const rootEdges: NonNullable<ElkNode["edges"]> = links.map((link) => ({
    id: link.id,
    sources: [link.sourceHandle ?? link.source],
    targets: [link.targetHandle ?? link.target],
  }));

  const graph: ElkNode = {
    id: "root",
    layoutOptions: l3LayoutOptions(direction),
    children: [...partyNodes, focusNode, ...relatedNodes, ...coopNodes],
    edges: rootEdges,
  };
  return { graph, presentations, portsByTable, links, slice, coopCards, domains };
}

/* --------------------------- L1 纯表骨架布局 ----------------------------- */

/** L1 是否使用业务协同虚线兜底：仅当当前可见表没有任何显式 FK/JOIN 且未开启「只看精确连线」。 */
export function overviewCoopFallback(
  view: Pick<DataModelView, "edges" | "summary">,
  extractedOnly = false,
): boolean {
  if (extractedOnly) return false;
  const summaryExplicit = (view.summary.foreign_key_count ?? 0) + (view.summary.sql_join_count ?? 0);
  if (summaryExplicit > 0) return false;
  return !view.edges.some((edge) => isExplicitRelation(edge));
}

/**
 * L1 实际入图的表关系：默认仅显式 FK/JOIN 实线；0 显式关系仓库自动以业务协同虚线兜底。
 * 无论何种情况都只取表间边，不生成读写函数节点。
 */
export function overviewRelationEntries(
  view: Pick<DataModelView, "tables" | "summary" | "edges">,
  extractedOnly = false,
): Array<{ id: string; edge: DataModelEdge }> {
  const placed = new Set(view.tables.map((table) => table.id));
  const coopFallback = overviewCoopFallback(view, extractedOnly);
  return view.edges
    .map((edge, index) => ({ edge, id: `l1:${index}` }))
    .filter(({ edge }) => {
      if (!placed.has(edge.src) || !placed.has(edge.dst)) return false;
      return isExplicitRelation(edge) || (coopFallback && isCoopRelation(edge));
    });
}

/**
 * L1 纯表关系骨架 ELK 输入：唯一形态，只放表节点与可见表间关系边。
 * 严禁混入读写函数或业务域大容器，保证 L1 是干净的“表骨架”。
 */
export function overviewRelationsLayoutGraph(
  view: DataModelView,
  direction: GraphDirection = "RIGHT",
  extractedOnly = false,
): ElkNode {
  const edges = overviewRelationEntries(view, extractedOnly);
  return {
    id: "root",
    layoutOptions: overviewLayoutOptions(direction),
    children: view.tables.map((table) => ({
      id: table.id,
      width: L1_TABLE_WIDTH,
      height: L1_TABLE_HEIGHT,
    })),
    edges: edges.map(({ edge, id }) => ({
      id,
      sources: [edge.src],
      targets: [edge.dst],
    })),
  };
}

/** 兼容入口：L3 固定 1 跳，按三列规划返回 ELK 图。 */
export function l3LayoutGraph(
  view: DataModelView,
  focusId: string | null,
  direction: GraphDirection,
): ElkNode {
  const slice = relatedDataSlice(view, focusId, 1);
  return buildL3LayoutPlan(view, slice, direction).graph;
}

/** L3 三列布局选项：分区强制左→中→右，模型顺序稳定。 */
export function l3LayoutOptions(direction: GraphDirection): Record<string, string> {
  return {
    ...dataModelLayoutOptions(direction),
    "elk.partitioning.activate": "true",
    "elk.hierarchyHandling": "INCLUDE_CHILDREN",
    "elk.spacing.nodeNode": "26",
    "elk.layered.spacing.nodeNodeBetweenLayers": "84",
    "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
    "elk.layered.crossingMinimization.forceNodeModelOrder": "true",
  };
}

/** L1 纯表骨架布局选项。 */
export function overviewLayoutOptions(direction: GraphDirection): Record<string, string> {
  return {
    ...dataModelLayoutOptions(direction),
    "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
    "elk.separateConnectedComponents": "false",
    "elk.spacing.nodeNode": "28",
    "elk.layered.spacing.nodeNodeBetweenLayers": "72",
  };
}

/** 公共分层选项。 */
export function dataModelLayoutOptions(direction: GraphDirection): Record<string, string> {
  return {
    ...BUSINESS_LAYOUT_OPTIONS,
    "elk.direction": direction,
    "elk.edgeRouting": "ORTHOGONAL",
    "elk.layered.spacing.nodeNodeBetweenLayers": "88",
  };
}
